//! Native Windows snapshots and user-initiated actions, run on background workers.
mod actions;
pub use actions::{
    MonitorState, ServiceAction, Setup, admin_main, autostart, control_service, installed, monitor_autostart,
    monitor_state, set_startup, setup_monitor,
};

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
        Storage::Packaging::Appx::{
            FindPackagesByPackageFamily, GetPackagePathByFullName, PACKAGE_FILTER_HEAD,
            PACKAGE_FULL_NAME_MAX_LENGTH,
        },
        System::{Com::CoTaskMemFree, Registry::*, Services::*},
        UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup, SHGetKnownFolderPath},
    },
    core::{GUID, w},
};

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Startup {
    pub name: String,
    pub source: String,
    pub command: String,
    pub enabled: bool,
    target: StartupTarget,
}

// Keep control identity separate from display strings. Different entries can
// have the same title, even in the same Startup folder or package.
#[derive(Clone, Debug, PartialEq, Hash)]
enum StartupTarget {
    Run {
        machine: bool,
        category: &'static str,
    },
    Folder {
        machine: bool,
        file: String,
        modified: Option<std::time::SystemTime>,
    },
    Packaged {
        family: String,
        task: String,
        state: u32,
    },
    RunOnce,
}

impl Startup {
    pub fn can_toggle(&self) -> bool {
        !matches!(
            self.target,
            StartupTarget::RunOnce | StartupTarget::Packaged { state: 3 | 4, .. }
        )
    }

    fn machine(&self) -> bool {
        matches!(
            self.target,
            StartupTarget::Run { machine: true, .. } | StartupTarget::Folder { machine: true, .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub name: String,
    pub display: String,
    pub status: &'static str,
    pub pid: u32,
    pub can_stop: bool,
    pub group: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// SAFETY: p must point to a NUL-terminated UTF-16 string for the duration of the call.
unsafe fn copy_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(root: HKEY, path: &str, view: REG_SAM_FLAGS) -> Option<Self> {
        let mut key = null_mut();
        let access = KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS | view;
        let code = unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, access, &mut key) };
        (code == ERROR_SUCCESS).then(|| Self(key))
    }

    fn children(&self) -> impl Iterator<Item = String> + '_ {
        let mut buf = [0u16; 256];
        (0..).map_while(move |index| {
            let mut chars = buf.len() as u32;
            let code = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut chars,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            (code == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..chars as usize]))
        })
    }
}

const VERSION: &str = r"Software\Microsoft\Windows\CurrentVersion";
const APP_DATA: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";

fn approvals(root: HKEY, category: &str) -> Option<Key> {
    Key::open(
        root,
        &format!(r"{VERSION}\Explorer\StartupApproved\{category}"),
        KEY_WOW64_64KEY,
    )
}

fn approved(key: Option<&Key>, name: &str) -> bool {
    let Some(key) = key else { return true };
    let mut bytes = [0u8; 12];
    let mut len = bytes.len() as u32;
    let code = unsafe {
        RegGetValueW(
            key.0,
            null(),
            wide(name).as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            bytes.as_mut_ptr().cast(),
            &mut len,
        )
    };
    explorer_enabled((code == ERROR_SUCCESS && len > 0).then_some(bytes[0]))
}

fn explorer_enabled(state: Option<u8>) -> bool {
    // New entries generally have no approval record yet.
    !matches!(state, Some(3 | 7))
}

fn run_entries(rows: &mut Vec<Startup>, root: HKEY, view: REG_SAM_FLAGS, scope: &str) {
    let category = if view == KEY_WOW64_32KEY {
        "Run32"
    } else {
        "Run"
    };
    let approval = approvals(root, category);
    // Reuse a pair of buffers up to the Windows value-name and command-line limits.
    let mut name = vec![0u16; 16_384];
    let mut command = vec![0u16; 32_768];
    for kind in ["Run", "RunOnce"] {
        let Some(key) = Key::open(root, &format!(r"{VERSION}\{kind}"), view) else {
            continue;
        };
        for index in 0.. {
            let mut chars = name.len() as u32;
            let mut bytes = size_of_val(command.as_slice()) as u32;
            let mut ty = 0;
            let code = unsafe {
                RegEnumValueW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &mut chars,
                    null(),
                    &mut ty,
                    command.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            match code {
                ERROR_MORE_DATA => continue,
                ERROR_SUCCESS => {}
                _ => break,
            }
            if !matches!(ty, REG_SZ | REG_EXPAND_SZ) || chars == 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&name[..chars as usize]);
            let data = &command[..bytes as usize / 2];
            let command = String::from_utf16_lossy(data.split(|&v| v == 0).next().unwrap_or(&[]));
            if command.trim().is_empty() {
                continue;
            }
            rows.push(Startup {
                target: if kind == "RunOnce" {
                    StartupTarget::RunOnce
                } else {
                    StartupTarget::Run {
                        machine: root == HKEY_LOCAL_MACHINE,
                        category,
                    }
                },
                enabled: kind == "RunOnce" || approved(approval.as_ref(), &name),
                source: format!("{scope} · {kind}"),
                command,
                name,
            });
        }
    }
}

fn startup_folder(id: &GUID) -> Option<fs::ReadDir> {
    let mut p = null_mut();
    let status = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut p) };
    let folder = (status >= 0 && !p.is_null()).then(|| unsafe { copy_wide(p) });
    unsafe { CoTaskMemFree(p.cast()) };
    fs::read_dir(folder?).ok()
}

fn folder_entries(rows: &mut Vec<Startup>, root: HKEY, folder: &GUID, scope: &str) {
    let Some(files) = startup_folder(folder) else {
        return;
    };
    let approval = approvals(root, "StartupFolder");
    for file in files.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("desktop.ini") || !file.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        rows.push(Startup {
            enabled: approved(approval.as_ref(), &name),
            name: Path::new(&name)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            source: format!("{scope} · Startup"),
            command: file.path().to_string_lossy().into_owned(),
            target: StartupTarget::Folder {
                machine: root == HKEY_LOCAL_MACHINE,
                file: name,
                modified: file.metadata().and_then(|m| m.modified()).ok(),
            },
        });
    }
}

fn package_path(family: &str) -> Option<PathBuf> {
    // Only the active main package for this user, excluding resource packs.
    let mut count = 1;
    let mut full = null_mut();
    let mut buf = [0u16; PACKAGE_FULL_NAME_MAX_LENGTH as usize + 1];
    let mut len = buf.len() as u32;
    let code = unsafe {
        FindPackagesByPackageFamily(
            wide(family).as_ptr(),
            PACKAGE_FILTER_HEAD,
            &mut count,
            &mut full,
            &mut len,
            buf.as_mut_ptr(),
            null_mut(),
        )
    };
    if code != ERROR_SUCCESS || count != 1 || full.is_null() {
        return None;
    }
    let mut path = vec![0u16; 32_768];
    let mut len = path.len() as u32;
    let code = unsafe { GetPackagePathByFullName(full, &mut len, path.as_mut_ptr()) };
    (code == ERROR_SUCCESS && len > 0)
        .then(|| PathBuf::from(OsString::from_wide(&path[..len as usize - 1])))
}

fn startup_state(family: &Key, id: &str) -> Option<u32> {
    let mut state = 0u32;
    let mut len = size_of_val(&state) as u32;
    let code = unsafe {
        RegGetValueW(
            family.0,
            wide(id).as_ptr(),
            w!("State"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut state as *mut u32).cast(),
            &mut len,
        )
    };
    (code == ERROR_SUCCESS).then_some(state)
}

fn task_enabled(state: u32) -> Option<bool> {
    // Windows.ApplicationModel.StartupTaskState (including policy-enforced values).
    match state {
        2 | 4 => Some(true),
        0 | 1 | 3 => Some(false),
        _ => None,
    }
}

fn packaged_entries(rows: &mut Vec<Startup>) {
    let Some(app_data) = Key::open(HKEY_CURRENT_USER, APP_DATA, 0) else {
        return;
    };
    for family in app_data.children() {
        let Some(key) = Key::open(app_data.0, &family, 0) else {
            continue;
        };
        if !key.children().any(|id| startup_state(&key, &id).is_some()) {
            continue;
        }
        // The state store retains old task IDs after updates. The current manifest
        // determines which ones are still declared and supplies their display names.
        let Some(root) = package_path(&family) else {
            continue;
        };
        let Ok(xml) = fs::read_to_string(root.join("AppxManifest.xml")) else {
            continue;
        };
        manifest_tasks(rows, &xml, &root, &family, |id| startup_state(&key, id));
    }
}

fn manifest_tasks(
    rows: &mut Vec<Startup>,
    xml: &str,
    root: &Path,
    family: &str,
    state: impl Fn(&str) -> Option<u32>,
) {
    let Ok(manifest) = roxmltree::Document::parse(xml) else {
        return;
    };
    for task in manifest
        .descendants()
        .filter(|n| n.has_tag_name("StartupTask"))
    {
        let Some(id) = task.attribute("TaskId") else {
            continue;
        };
        let Some(raw) = state(id) else { continue };
        let Some(enabled) = task_enabled(raw) else {
            continue;
        };
        let fallback = family.split('_').next().unwrap_or(family);
        let name = task
            .attribute("DisplayName")
            .filter(|s| !s.is_empty() && !s.starts_with("ms-resource:"))
            .unwrap_or_else(|| fallback.rsplit('.').next().unwrap_or(fallback));
        let command = task
            .ancestors()
            .find_map(|n| n.attribute("Executable"))
            .map(|exe| root.join(exe).to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{family}!{id}"));
        rows.push(Startup {
            name: name.into(),
            enabled,
            command,
            source: "Packaged app".into(),
            target: StartupTarget::Packaged {
                family: family.into(),
                task: id.into(),
                state: raw,
            },
        });
    }
}

fn machine_entries() -> Vec<Startup> {
    let mut rows = Vec::new();
    run_entries(&mut rows, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "System");
    run_entries(
        &mut rows,
        HKEY_LOCAL_MACHINE,
        KEY_WOW64_32KEY,
        "System (32-bit)",
    );
    folder_entries(
        &mut rows,
        HKEY_LOCAL_MACHINE,
        &FOLDERID_CommonStartup,
        "System",
    );
    rows
}

pub fn startups() -> Result<Vec<Startup>, String> {
    let mut rows = machine_entries();
    // HKCU's Run path is shared by both WOW64 views.
    run_entries(&mut rows, HKEY_CURRENT_USER, KEY_WOW64_64KEY, "User");
    folder_entries(&mut rows, HKEY_CURRENT_USER, &FOLDERID_Startup, "User");
    packaged_entries(&mut rows);
    Ok(rows)
}

fn service_status(state: u32) -> &'static str {
    match state {
        SERVICE_RUNNING => "Running",
        SERVICE_STOPPED => "Stopped",
        SERVICE_PAUSED => "Paused",
        SERVICE_START_PENDING => "Starting",
        SERVICE_STOP_PENDING => "Stopping",
        SERVICE_PAUSE_PENDING => "Pausing",
        SERVICE_CONTINUE_PENDING => "Resuming",
        _ => "Unknown",
    }
}

fn host_group(image: &str) -> &str {
    let image = image.trim_start();
    let Some((exe, args)) = image
        .strip_prefix('"')
        .and_then(|s| s.split_once('"'))
        .or_else(|| image.split_once(char::is_whitespace))
    else {
        return "";
    };
    let base = exe.rsplit('\\').next().unwrap_or_default();
    let mut args = args.split_ascii_whitespace();
    if base.eq_ignore_ascii_case("svchost.exe") && args.any(|s| s.eq_ignore_ascii_case("-k")) {
        return args.next().unwrap_or_default().trim_matches('"');
    }
    ""
}

fn service_group(root: &Key, name: *const u16) -> String {
    let mut image = [0u16; 512];
    let mut bytes = size_of_val(&image) as u32;
    let code = unsafe {
        RegGetValueW(
            root.0,
            name,
            w!("ImagePath"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            null_mut(),
            image.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if code != ERROR_SUCCESS || bytes < 2 {
        return String::new();
    }
    host_group(&String::from_utf16_lossy(&image[..bytes as usize / 2 - 1])).into()
}

struct Manager(SC_HANDLE);

impl Drop for Manager {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

pub fn services() -> Result<Vec<Service>, String> {
    let handle = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ENUMERATE_SERVICE) };
    if handle.is_null() {
        return Err(io::Error::last_os_error().to_string());
    }
    let manager = Manager(handle);
    let root = Key::open(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services", 0);
    // The SCM writes records and their backing strings to the same aligned page.
    let mut page = vec![ENUM_SERVICE_STATUS_PROCESSW::default(); 2048];
    let mut rows = Vec::new();
    let mut resume = 0;
    loop {
        let (mut bytes, mut count) = (0, 0);
        let ok = unsafe {
            EnumServicesStatusExW(
                manager.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                page.as_mut_ptr().cast(),
                size_of_val(page.as_slice()) as u32,
                &mut bytes,
                &mut count,
                &mut resume,
                null(),
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) || count == 0 {
                return Err(error.to_string());
            }
        }
        rows.reserve(count as usize);
        for record in &page[..count as usize] {
            let state = record.ServiceStatusProcess;
            rows.push(Service {
                name: unsafe { copy_wide(record.lpServiceName) },
                display: unsafe { copy_wide(record.lpDisplayName) },
                status: service_status(state.dwCurrentState),
                pid: state.dwProcessId,
                can_stop: state.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0,
                group: root
                    .as_ref()
                    .map(|k| service_group(k, record.lpServiceName))
                    .unwrap_or_default(),
            });
        }
        if ok != 0 {
            return Ok(rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_record_and_packaged_states_have_distinct_encodings() {
        assert!(explorer_enabled(None));
        assert!(explorer_enabled(Some(2)));
        assert!(explorer_enabled(Some(6)));
        assert!(!explorer_enabled(Some(3)));
        assert!(!explorer_enabled(Some(7)));
        assert_eq!(task_enabled(0), Some(false));
        assert_eq!(task_enabled(1), Some(false));
        assert_eq!(task_enabled(2), Some(true));
        assert_eq!(task_enabled(3), Some(false));
        assert_eq!(task_enabled(4), Some(true));
        assert_eq!(task_enabled(99), None);
    }

    #[test]
    fn packaged_tasks_require_a_current_declaration_and_a_state() {
        let xml = r#"<Application xmlns:a="urn:app" Executable="app.exe">
            <a:Extension Executable="helper.exe">
                <a:StartupTask TaskId="current" DisplayName="Notes &amp; Lists"/>
                <a:StartupTask TaskId="no-state"/>
            </a:Extension>
        </Application>"#;
        let mut rows = vec![];
        manifest_tasks(
            &mut rows,
            xml,
            Path::new(r"C:\Apps"),
            "Example.Notes_123",
            |id| match id {
                "current" => Some(1),
                "obsolete" => Some(2),
                _ => None,
            },
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Notes & Lists");
        assert_eq!(rows[0].command, r"C:\Apps\helper.exe");
        assert!(!rows[0].enabled);
    }

    #[test]
    fn status_keeps_transitional_states_distinct() {
        assert_eq!(service_status(SERVICE_RUNNING), "Running");
        assert_eq!(service_status(SERVICE_STOPPED), "Stopped");
        assert_eq!(service_status(SERVICE_STOP_PENDING), "Stopping");
        assert_eq!(service_status(SERVICE_PAUSED), "Paused");
        assert_eq!(service_status(0), "Unknown");
    }

    #[test]
    fn groups_are_specific_to_service_host() {
        assert_eq!(
            host_group(r"%SystemRoot%\system32\svchost.exe -k LocalService -p"),
            "LocalService"
        );
        assert_eq!(
            host_group(r#""C:\Windows NT\System32\SVCHOST.exe" -K "netsvcs""#),
            "netsvcs"
        );
        assert_eq!(host_group("svchost.exe -k"), "");
        assert_eq!(host_group("another-service.exe -k other"), "");
    }
}
