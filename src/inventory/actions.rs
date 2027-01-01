pub mod autostart;
mod setup;
use super::*;
pub use setup::{Setup, setup_monitor};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        Threading::{GetExitCodeProcess, WaitForSingleObject},
    },
    UI::Shell::{
        IsUserAnAdmin, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
        SHELLEXECUTEINFOW, ShellExecuteExW,
    },
};

// Keep native error codes intact across the optional, single-action UAC boundary.
type WinResult<T> = Result<T, u32>;

fn message(code: u32) -> String {
    match code {
        ERROR_RETRY => "The entry changed. Refresh and try again.".into(),
        ERROR_CANCELLED => "Administrator approval was cancelled.".into(),
        ERROR_TIMEOUT => {
            "Windows has not confirmed the change. Refresh to check its status.".into()
        }
        ERROR_SERVICE_CANNOT_ACCEPT_CTRL => {
            "This service cannot accept that action right now.".into()
        }
        ERROR_SERVICE_DISABLED => "Windows has disabled this service.".into(),
        ERROR_ACCESS_DENIED => "Windows denied access to this entry.".into(),
        _ => io::Error::from_raw_os_error(code as i32).to_string(),
    }
}

fn check(code: u32) -> WinResult<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(code)
    }
}

fn check_bool(success: i32) -> WinResult<()> {
    if success == 0 {
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

fn writable_key(root: HKEY, path: &str, create: bool) -> WinResult<Key> {
    let path = wide(path);
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY;
    let mut key = null_mut();
    let code = unsafe {
        if create {
            RegCreateKeyExW(
                root,
                path.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                access,
                null(),
                &mut key,
                null_mut(),
            )
        } else {
            RegOpenKeyExW(root, path.as_ptr(), 0, access, &mut key)
        }
    };
    check(code)?;
    Ok(Key(key))
}

fn write_checked<const N: usize>(
    key: &Key,
    name: *const u16,
    kind: u32,
    data: [u8; N],
) -> WinResult<()> {
    check(unsafe { RegSetValueExW(key.0, name, 0, kind, data.as_ptr(), N as u32) })?;
    let mut actual = [0u8; N];
    let mut len = N as u32;
    let mut actual_kind = 0;
    let code = unsafe {
        RegQueryValueExW(
            key.0,
            name,
            null(),
            &mut actual_kind,
            actual.as_mut_ptr(),
            &mut len,
        )
    };
    // A write already succeeded. Do not retry (including via UAC) if Windows
    // or another utility replaced it between the write and this readback.
    if code != ERROR_SUCCESS || actual_kind != kind || len as usize != N || actual != data {
        return Err(ERROR_RETRY);
    }
    Ok(())
}

fn approval_record(
    previous: Option<[u8; 12]>,
    enable: bool,
    timestamp: u64,
) -> WinResult<[u8; 12]> {
    // Preserve Explorer's normal (2/3) and alternate (6/7) state families.
    // An absent approval is enabled. Never rewrite unrecognized flags.
    let flags = match previous {
        None => 2,
        Some(bytes) => u32::from_le_bytes(bytes[..4].try_into().unwrap()),
    };
    if !matches!(flags, 2 | 3 | 6 | 7) {
        return Err(ERROR_INVALID_DATA);
    }
    if explorer_enabled(Some(flags as u8)) == enable {
        return Err(ERROR_RETRY);
    }
    let mut bytes = [0u8; 12];
    bytes[0] = (flags as u8 & !1) | u8::from(!enable);
    if !enable {
        bytes[4..].copy_from_slice(&timestamp.to_le_bytes());
    }
    Ok(bytes)
}

fn change_approval(machine: bool, category: &str, name: &str, enable: bool) -> WinResult<()> {
    let root = if machine {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    };
    set_approval(root, category, name, enable)
}

fn read_approval(root: HKEY, path: &str, name: &str) -> WinResult<Option<[u8; 12]>> {
    let mut previous = [0u8; 12];
    let mut len = previous.len() as u32;
    let code = unsafe {
        RegGetValueW(
            root,
            wide(path).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_BINARY | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            previous.as_mut_ptr().cast(),
            &mut len,
        )
    };
    match code {
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_SUCCESS if len == 12 => Ok(Some(previous)),
        ERROR_SUCCESS | ERROR_MORE_DATA => Err(ERROR_INVALID_DATA),
        _ => Err(code),
    }
}

fn set_approval(root: HKEY, category: &str, name: &str, enable: bool) -> WinResult<()> {
    let path = format!(r"{VERSION}\Explorer\StartupApproved\{category}");
    let key = writable_key(root, &path, true)?;
    let prior = read_approval(root, &path, name)?;
    // FILETIME is measured in 100 ns units since 1601.
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let record = approval_record(
        prior,
        enable,
        116_444_736_000_000_000 + (now.as_nanos() / 100) as u64,
    )?;
    write_checked(&key, wide(name).as_ptr(), REG_BINARY, record)
}

fn package_update(expected: u32, current: u32, enable: bool) -> WinResult<u32> {
    if !matches!(current, 0..=2) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if current != expected || task_enabled(current) == Some(enable) {
        return Err(ERROR_RETRY);
    }
    Ok(if enable { 2 } else { 1 })
}

fn change_package(family: &str, task: &str, expected: u32, enable: bool) -> WinResult<()> {
    if [family, task]
        .iter()
        .any(|id| id.is_empty() || id.contains(['\\', '/', '\0']))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Only the existing task's State value. Never change approval metadata,
    // package manifests, or administrator-managed task states.
    let path = format!(r"{APP_DATA}\{family}\{task}");
    let key = writable_key(HKEY_CURRENT_USER, &path, false)?;
    let mut current = 0u32;
    let mut len = size_of_val(&current) as u32;
    check(unsafe {
        RegGetValueW(
            key.0,
            null(),
            w!("State"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut current as *mut u32).cast(),
            &mut len,
        )
    })?;
    let state = package_update(expected, current, enable)?;
    write_checked(&key, w!("State"), REG_DWORD, state.to_le_bytes())
}

fn change_startup(entry: &Startup, enable: bool) -> WinResult<()> {
    if entry.enabled == enable {
        return Err(ERROR_RETRY);
    }
    match &entry.target {
        StartupTarget::Run { machine, category } => {
            change_approval(*machine, category, &entry.name, enable)
        }
        StartupTarget::Folder { machine, file, .. } => {
            change_approval(*machine, "StartupFolder", file, enable)
        }
        StartupTarget::Packaged {
            family,
            task,
            state,
        } => change_package(family, task, *state, enable),
        StartupTarget::RunOnce => Err(ERROR_NOT_SUPPORTED),
    }
}

// A snapshot identifier, not authorization. Do not copy users' startup commands
// or arguments onto an elevated process command line.
fn fingerprint(entry: &Startup) -> String {
    let mut hasher = DefaultHasher::new();
    entry.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub fn set_startup(entry: &Startup, enable: bool) -> Result<(), String> {
    if !entry.can_toggle() {
        return Err("This startup entry is managed by Windows.".into());
    }
    if !startups()?.contains(entry) {
        return Err(message(ERROR_RETRY));
    }
    match change_startup(entry, enable) {
        Err(ERROR_ACCESS_DENIED) if entry.machine() => {
            let operation = if enable { "enable" } else { "disable" };
            elevate(operation, &fingerprint(entry))
        }
        result => result,
    }
    .map_err(message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

impl ServiceAction {
    fn operation(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }

    fn access(self) -> u32 {
        SERVICE_QUERY_STATUS
            | match self {
                Self::Start => SERVICE_START,
                Self::Stop => SERVICE_STOP,
                Self::Restart => SERVICE_STOP | SERVICE_START | SERVICE_QUERY_CONFIG,
            }
    }
}

fn valid_service(name: &str) -> bool {
    !name.trim().is_empty()
        && name.encode_utf16().count() <= 256
        && !name.contains(['\\', '/', '"'])
        && !name.chars().any(char::is_control)
}

fn open_service(name: &str, action: ServiceAction) -> WinResult<Manager> {
    open_with_access(name, action.access())
}

fn open_with_access(name: &str, access: u32) -> WinResult<Manager> {
    if !valid_service(name) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(unsafe { GetLastError() });
    }
    let manager = Manager(manager);
    // Acquire every necessary right before stopping anything on a restart.
    let name = wide(name);
    let handle = unsafe { OpenServiceW(manager.0, name.as_ptr(), access) };
    if handle.is_null() {
        return Err(unsafe { GetLastError() });
    }
    Ok(Manager(handle))
}

fn status(service: &Manager) -> WinResult<SERVICE_STATUS> {
    let mut state = SERVICE_STATUS::default();
    check_bool(unsafe { QueryServiceStatus(service.0, &mut state) })?;
    Ok(state)
}

fn validate(state: &SERVICE_STATUS, action: ServiceAction) -> WinResult<()> {
    if state.dwServiceType & SERVICE_WIN32 == 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    match action {
        ServiceAction::Start if state.dwCurrentState == SERVICE_STOPPED => Ok(()),
        ServiceAction::Stop | ServiceAction::Restart if state.dwCurrentState == SERVICE_RUNNING => {
            if state.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0 {
                Ok(())
            } else {
                Err(ERROR_SERVICE_CANNOT_ACCEPT_CTRL)
            }
        }
        _ => Err(ERROR_RETRY),
    }
}

fn wait_for(service: &Manager, desired: u32) -> WinResult<()> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let state = status(service)?;
        if state.dwCurrentState == desired {
            return Ok(());
        }
        if state.dwCurrentState == SERVICE_STOPPED {
            return Err(if state.dwWin32ExitCode == 0 {
                ERROR_SERVICE_NOT_ACTIVE
            } else {
                state.dwWin32ExitCode
            });
        }
        if Instant::now() >= deadline {
            return Err(ERROR_TIMEOUT);
        }
        thread::sleep(Duration::from_millis(150));
    }
}

fn start_type(service: &Manager) -> WinResult<u32> {
    let mut buf = vec![
        QUERY_SERVICE_CONFIGW::default();
        8192usize.div_ceil(size_of::<QUERY_SERVICE_CONFIGW>())
    ];
    let mut needed = 0;
    check_bool(unsafe { QueryServiceConfigW(service.0, buf.as_mut_ptr(), 8192, &mut needed) })?;
    Ok(buf[0].dwStartType)
}

fn set_monitor_mode(name: &str, automatic: bool, allow_prompt: bool) -> WinResult<()> {
    if !matches!(name, "TaskEPower" | "TaskENetwork") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let service = match open_with_access(name, SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG) {
        Err(ERROR_ACCESS_DENIED) if allow_prompt => {
            return elevate(
                if automatic {
                    "monitor-auto"
                } else {
                    "monitor-manual"
                },
                name,
            );
        }
        result => result?,
    };
    let mode = if automatic {
        SERVICE_AUTO_START
    } else {
        SERVICE_DEMAND_START
    };
    if start_type(&service)? != mode {
        check_bool(unsafe {
            ChangeServiceConfigW(
                service.0,
                SERVICE_NO_CHANGE,
                mode,
                SERVICE_NO_CHANGE,
                null(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                null(),
            )
        })?;
        if start_type(&service)? != mode {
            return Err(ERROR_RETRY);
        }
    }
    Ok(())
}
pub fn monitor_autostart(name: &str, automatic: bool) -> Result<(), String> {
    set_monitor_mode(name, automatic, true).map_err(message)
}

fn execute(service: Manager, action: ServiceAction) -> WinResult<()> {
    validate(&status(&service)?, action)?;
    if action == ServiceAction::Restart {
        // A disabled service may still be running. Do not stop one we already
        // know Windows cannot start again. QueryServiceConfigW is capped at 8 KiB.
        if start_type(&service)? == SERVICE_DISABLED {
            return Err(ERROR_SERVICE_DISABLED);
        }
    }
    if action != ServiceAction::Start {
        let mut state = SERVICE_STATUS::default();
        check_bool(unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut state) })?;
        wait_for(&service, SERVICE_STOPPED)?;
    }
    if action != ServiceAction::Stop {
        check_bool(unsafe { StartServiceW(service.0, 0, null()) })?;
        wait_for(&service, SERVICE_RUNNING)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorState {
    pub label: &'static str,
    pub running: bool,
    pub can_stop: bool,
    pub stopped: bool,
    pub automatic: Option<bool>,
    pub installed: bool,
    pub update: bool,
}
impl MonitorState {
    pub fn allows(&self, action: ServiceAction) -> bool {
        match action {
            ServiceAction::Start => self.stopped,
            ServiceAction::Stop | ServiceAction::Restart => self.running && self.can_stop,
        }
    }
}
pub fn installed(name: &str) -> bool {
    !matches!(
        open_with_access(name, SERVICE_QUERY_STATUS),
        Err(ERROR_SERVICE_DOES_NOT_EXIST)
    )
}
pub fn monitor_state(name: &str) -> Result<MonitorState, String> {
    match open_with_access(name, SERVICE_QUERY_STATUS).and_then(|handle| status(&handle)) {
        Ok(s) => Ok(MonitorState {
            installed: true,
            update: setup::outdated(name),
            automatic: open_with_access(name, SERVICE_QUERY_CONFIG)
                .and_then(|h| start_type(&h))
                .ok()
                .map(|mode| mode == SERVICE_AUTO_START),
            label: service_status(s.dwCurrentState),
            running: s.dwCurrentState == SERVICE_RUNNING,
            stopped: s.dwCurrentState == SERVICE_STOPPED,
            can_stop: s.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0,
        }),
        Err(ERROR_SERVICE_DOES_NOT_EXIST) => Ok(MonitorState {
            label: "Not installed",
            installed: false,
            update: false,
            automatic: None,
            running: false,
            stopped: false,
            can_stop: false,
        }),
        Err(code) => Err(message(code)),
    }
}

pub fn control_service(name: &str, action: ServiceAction) -> Result<(), String> {
    // Only a failed open can request elevation. Never retry a partial restart.
    match open_service(name, action) {
        Ok(service) => execute(service, action),
        Err(ERROR_ACCESS_DENIED) => elevate(action.operation(), name),
        Err(code) => Err(code),
    }
    .map_err(message)
}

const ADMIN: &str = "--taske-admin";

fn elevate(operation: &str, target: &str) -> WinResult<()> {
    if unsafe { IsUserAnAdmin() } != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    let exe = std::env::current_exe().map_err(|_| ERROR_FILE_NOT_FOUND)?;
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let params = wide(&format!(r#"{ADMIN} {operation} "{target}""#));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: path.as_ptr(),
        lpVerb: w!("runas"),
        lpParameters: params.as_ptr(),
        ..Default::default()
    };
    let com = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    let launched = check_bool(unsafe { ShellExecuteExW(&mut info) });
    if com >= 0 {
        unsafe { CoUninitialize() }
    }
    launched?;
    if info.hProcess.is_null() {
        return Err(ERROR_INVALID_HANDLE);
    }
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 90_000) } {
        WAIT_OBJECT_0 => {
            let mut code = 0;
            check_bool(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
            check(code)
        }
        WAIT_TIMEOUT => Err(ERROR_TIMEOUT),
        _ => Err(unsafe { GetLastError() }),
    }
}

fn elevated_action(operation: &str, target: &str) -> WinResult<()> {
    if let Some(action) = Setup::parse(operation) {
        return setup::perform(action, target);
    }
    let action = match operation {
        "monitor-auto" | "monitor-manual" => {
            return set_monitor_mode(target, operation == "monitor-auto", false);
        }
        "start" => ServiceAction::Start,
        "stop" => ServiceAction::Stop,
        "restart" => ServiceAction::Restart,
        "enable" | "disable" => {
            let mut matches = machine_entries()
                .into_iter()
                .filter(|entry| entry.machine() && fingerprint(entry) == target);
            let entry = matches.next().ok_or(ERROR_RETRY)?;
            if matches.next().is_some() {
                return Err(ERROR_RETRY);
            }
            return change_startup(&entry, operation == "enable");
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    execute(open_service(target, action)?, action)
}

/// Dispatch before the single-instance check. The helper has no GUI, no
/// arbitrary command execution, and no path that requests further elevation.
pub fn admin_main() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != ADMIN {
        return None;
    }
    let op = args.next();
    let target = args.next();
    let result = match (
        op.as_deref().and_then(|v| v.to_str()),
        target.as_deref().and_then(|v| v.to_str()),
        args.next(),
    ) {
        (Some(op), Some(target), None) if unsafe { IsUserAnAdmin() } != 0 => {
            elevated_action(op, target)
        }
        (Some(_), Some(_), None) => Err(ERROR_ELEVATION_REQUIRED),
        _ => Err(ERROR_INVALID_PARAMETER),
    };
    Some(result.err().unwrap_or(ERROR_SUCCESS) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_sets_filetime_and_reenabling_preserves_flag_family() {
        let timestamp = 0x0102_0304_0506_0708;
        let disabled = approval_record(None, false, timestamp).unwrap();
        assert_eq!(&disabled[..4], &[3, 0, 0, 0]);
        assert_eq!(&disabled[4..], &timestamp.to_le_bytes());
        for flag in [2, 6] {
            let mut initial = [0; 12];
            initial[0] = flag;
            let disabled = approval_record(Some(initial), false, timestamp).unwrap();
            assert_eq!(disabled[0], flag + 1);
            assert_eq!(
                approval_record(Some(disabled), true, timestamp),
                Ok(initial)
            );
        }
    }

    #[test]
    fn refuses_unknown_approval_records_and_stale_state() {
        assert_eq!(
            approval_record(Some([0; 12]), true, 0),
            Err(ERROR_INVALID_DATA)
        );
        assert_eq!(approval_record(None, true, 0), Err(ERROR_RETRY));
        let disabled = approval_record(None, false, 1).unwrap();
        assert_eq!(approval_record(Some(disabled), false, 2), Err(ERROR_RETRY));
        assert_eq!(package_update(2, 1, false), Err(ERROR_RETRY));
    }

    #[test]
    fn packaged_tasks_respect_policy_and_user_state() {
        assert_eq!(package_update(0, 0, true), Ok(2));
        assert_eq!(package_update(1, 1, true), Ok(2));
        assert_eq!(package_update(2, 2, false), Ok(1));
        assert_eq!(package_update(3, 3, true), Err(ERROR_NOT_SUPPORTED));
        assert_eq!(package_update(4, 4, false), Err(ERROR_NOT_SUPPORTED));
    }

    #[test]
    fn elevation_identifier_changes_when_command_or_target_changes() {
        let mut row = Startup {
            name: "Example".into(),
            command: "example.exe".into(),
            source: "System".into(),
            enabled: false,
            target: StartupTarget::Run {
                machine: true,
                category: "Run",
            },
        };
        assert!(row.machine() && row.can_toggle());
        let id = fingerprint(&row);
        assert_eq!(id, fingerprint(&row.clone()));
        row.command.push_str(" --other");
        assert_ne!(id, fingerprint(&row));
        row.command = "example.exe".into();
        row.target = StartupTarget::Run {
            machine: true,
            category: "Run32",
        };
        assert_ne!(id, fingerprint(&row));
        row.target = StartupTarget::RunOnce;
        assert!(!row.can_toggle() && !row.machine());
    }

    #[test]
    fn validates_service_names_and_minimal_rights() {
        for op in ["monitor-auto", "monitor-manual"] {
            assert_eq!(
                elevated_action(op, "OtherService"),
                Err(ERROR_INVALID_PARAMETER)
            );
        }
        assert!(valid_service("Example service_12abc"));
        for bad in ["", "  ", "a\0b", "abc\" x", "a\\b", "x/y", "line\nbreak"] {
            assert!(!valid_service(bad));
        }
        assert_eq!(
            ServiceAction::Stop.access(),
            SERVICE_STOP | SERVICE_QUERY_STATUS
        );
        assert_eq!(
            ServiceAction::Start.access(),
            SERVICE_START | SERVICE_QUERY_STATUS
        );
        assert_eq!(
            ServiceAction::Restart.access(),
            SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG
        );
    }

    #[test]
    fn validates_state_before_acting_and_rejects_drivers() {
        let mut state = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: SERVICE_STOPPED,
            ..Default::default()
        };
        assert!(validate(&state, ServiceAction::Start).is_ok());
        assert_eq!(validate(&state, ServiceAction::Restart), Err(ERROR_RETRY));
        state.dwCurrentState = SERVICE_RUNNING;
        assert_eq!(validate(&state, ServiceAction::Start), Err(ERROR_RETRY));
        assert_eq!(
            validate(&state, ServiceAction::Stop),
            Err(ERROR_SERVICE_CANNOT_ACCEPT_CTRL)
        );
        state.dwControlsAccepted = SERVICE_ACCEPT_STOP;
        assert!(validate(&state, ServiceAction::Restart).is_ok());
        state.dwCurrentState = SERVICE_STOP_PENDING;
        assert_eq!(validate(&state, ServiceAction::Stop), Err(ERROR_RETRY));
        state.dwServiceType = SERVICE_KERNEL_DRIVER;
        state.dwCurrentState = SERVICE_STOPPED;
        assert_eq!(
            validate(&state, ServiceAction::Start),
            Err(ERROR_NOT_SUPPORTED)
        );
    }
}
