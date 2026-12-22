use super::*;
use std::io::Write;
use windows_sys::Win32::{
    Security::{Authorization::*, *},
    Storage::FileSystem::{CreateDirectoryW, DELETE},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
    UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles},
};

const POWER: &str = "TaskEPower";
const NETWORK: &str = "TaskENetwork";
const ACCOUNT: &str = r"NT AUTHORITY\LocalService";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Setup {
    Install,
    Update,
    Uninstall,
}
impl Setup {
    pub fn operation(self) -> &'static str {
        match self {
            Self::Install => "install-monitor",
            Self::Update => "update-monitor",
            Self::Uninstall => "remove-monitor",
        }
    }
    pub(super) fn parse(op: &str) -> Option<Self> {
        [Self::Install, Self::Update, Self::Uninstall]
            .into_iter()
            .find(|item| item.operation() == op)
    }
}
fn payload(name: &str) -> WinResult<&'static [u8]> {
    match name {
        POWER => Ok(include_bytes!(concat!(env!("OUT_DIR"), "/TaskEPower.exe"))),
        NETWORK => Ok(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/TaskENetwork.exe"
        ))),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
fn folder(id: &GUID) -> WinResult<PathBuf> {
    let mut p = null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut p) };
    if hr < 0 || p.is_null() {
        return Err(ERROR_PATH_NOT_FOUND);
    }
    let result = PathBuf::from(unsafe { copy_wide(p) });
    unsafe { CoTaskMemFree(p.cast()) };
    Ok(result)
}
fn image(name: &str) -> WinResult<PathBuf> {
    let sub = match name {
        POWER => "TaskE Power",
        NETWORK => "TaskE Network",
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    Ok(folder(&FOLDERID_ProgramFiles)?
        .join(sub)
        .join(format!("{name}.exe")))
}
pub(super) fn outdated(name: &str) -> bool {
    let (Ok(path), Ok(data)) = (image(name), payload(name)) else {
        return false;
    };
    match fs::metadata(&path) {
        Ok(m) if m.len() != data.len() as u64 => true,
        Ok(_) => fs::read(path).is_ok_and(|bytes| bytes != data),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}
fn os(e: io::Error) -> u32 {
    e.raw_os_error().unwrap_or(ERROR_INVALID_DATA as i32) as u32
}
fn user_sid() -> WinResult<String> {
    unsafe {
        let mut token = null_mut();
        check_bool(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let token = OwnedHandle::from_raw_handle(token);
        let mut buf = [0usize; 64];
        let mut size = 0;
        check_bool(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
            &mut size,
        ))?;
        let mut text = null_mut();
        check_bool(ConvertSidToStringSidW(
            (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            &mut text,
        ))?;
        let value = copy_wide(text);
        LocalFree(text.cast());
        Ok(value)
    }
}
fn plain_dir(path: &Path) -> WinResult<()> {
    use std::os::windows::fs::MetadataExt;
    let m = fs::symlink_metadata(path).map_err(os)?;
    if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(())
}
fn create_private(path: &Path, sid: &str, write: bool) -> WinResult<()> {
    let access = if write { "0x1301bf" } else { "GRGX" };
    let acl = wide(&format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;LS)(A;OICI;{access};;;{sid})"
    ));
    let mut sd = null_mut();
    unsafe {
        check_bool(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ))?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let result = check_bool(CreateDirectoryW(
            wide(&path.to_string_lossy()).as_ptr(),
            &sa,
        ));
        LocalFree(sd);
        result
    }
}
fn write_new(path: &Path, data: &[u8]) -> WinResult<()> {
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(os)?;
    f.write_all(data).and_then(|_| f.sync_all()).map_err(os)
}
fn prepare_power(sid: &str) -> WinResult<()> {
    let root = folder(&FOLDERID_ProgramData)?.join(POWER);
    let local = folder(&FOLDERID_LocalAppData)?.join("TaskE");
    let control = root.join("control");
    if !root.exists() {
        create_private(&root, sid, false)?;
    }
    plain_dir(&root)?;
    if !control.exists() {
        create_private(&control, sid, true)?;
    }
    plain_dir(&control)?;
    if !control.join("config.json").exists() {
        let cfg = crate::settings::Preferences::read(&local).power;
        write_new(
            &control.join("config.json"),
            &serde_json::to_vec(&cfg).map_err(|_| ERROR_INVALID_DATA)?,
        )?;
    }
    // Local history is imported only for the initial handoff or a clean
    // standalone interval. Never replace a live journal or an older user's data.
    let target = root.join("power.json");
    if local.join("power.json").is_file()
        && (!target.exists() || local.join("power-local").is_file())
    {
        if root
            .join("samples.log")
            .metadata()
            .is_ok_and(|m| m.len() != 0)
        {
            return Err(ERROR_BUSY);
        }
        let bytes = crate::power::journal::validated_snapshot(&local, &root).map_err(os)?;
        let stage = root.join(format!("import-{}.tmp", std::process::id()));
        write_new(&stage, &bytes)?;
        fs::rename(stage, target).map_err(os)?;
    }
    Ok(())
}
fn expected(name: &str, path: &Path, sid: &str) -> String {
    let suffix = if name == NETWORK {
        format!(" {sid}")
    } else {
        String::new()
    };
    format!(r#""{}"{}"#, path.display(), suffix)
}
fn verify(handle: &Manager, command: &str) -> WinResult<()> {
    let mut buf = vec![
        QUERY_SERVICE_CONFIGW::default();
        8192usize.div_ceil(size_of::<QUERY_SERVICE_CONFIGW>())
    ];
    let mut n = 0;
    unsafe {
        check_bool(QueryServiceConfigW(
            handle.0,
            buf.as_mut_ptr(),
            8192,
            &mut n,
        ))?;
        if buf[0].dwServiceType != SERVICE_WIN32_OWN_PROCESS
            || !copy_wide(buf[0].lpBinaryPathName).eq_ignore_ascii_case(command)
            || !copy_wide(buf[0].lpServiceStartName).eq_ignore_ascii_case(ACCOUNT)
        {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok(())
}
fn start(s: &Manager) -> WinResult<()> {
    check_bool(unsafe { StartServiceW(s.0, 0, null()) })?;
    wait_for(s, SERVICE_RUNNING)?;
    thread::sleep(Duration::from_millis(1500));
    if status(s)?.dwCurrentState != SERVICE_RUNNING {
        return Err(ERROR_SERVICE_NOT_ACTIVE);
    }
    Ok(())
}
fn register(name: &str, cmd: &str) -> WinResult<Manager> {
    let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CREATE_SERVICE) };
    if scm.is_null() {
        return Err(unsafe { GetLastError() });
    }
    let scm = Manager(scm);
    let title = if name == POWER {
        "TaskE Power Monitor"
    } else {
        "TaskE Network Monitor"
    };
    let handle = unsafe {
        CreateServiceW(
            scm.0,
            wide(name).as_ptr(),
            wide(title).as_ptr(),
            SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_QUERY_STATUS | DELETE,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            wide(cmd).as_ptr(),
            null(),
            null_mut(),
            null(),
            wide(ACCOUNT).as_ptr(),
            null(),
        )
    };
    if handle.is_null() {
        return Err(unsafe { GetLastError() });
    }
    let service = Manager(handle);
    let mut actions = [5000, 15000, 60000].map(|ms| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: ms,
    });
    let mut failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86400,
        cActions: 3,
        lpsaActions: actions.as_mut_ptr(),
        ..Default::default()
    };
    let mut flag = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    let setup = unsafe {
        check_bool(ChangeServiceConfig2W(
            handle,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            (&raw mut failure).cast(),
        ))
        .and_then(|_| {
            check_bool(ChangeServiceConfig2W(
                handle,
                SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
                (&raw mut flag).cast(),
            ))
        })
    };
    if let Err(code) = setup.and_then(|_| start(&service)) {
        unsafe { DeleteService(handle) };
        return Err(code);
    }
    Ok(service)
}
pub(super) fn perform(action: Setup, target: &str) -> WinResult<()> {
    let (name, sid) = target.split_once(':').ok_or(ERROR_INVALID_PARAMETER)?;
    let data = payload(name)?;
    if user_sid()? != sid {
        return Err(ERROR_ACCESS_DENIED);
    }
    let path = image(name)?;
    let dir = path.parent().unwrap();
    let command = expected(name, &path, sid);
    let access = SERVICE_QUERY_STATUS
        | SERVICE_QUERY_CONFIG
        | SERVICE_STOP
        | SERVICE_START
        | if action == Setup::Uninstall {
            DELETE
        } else {
            0
        };
    let existing = match open_with_access(name, access) {
        Err(ERROR_SERVICE_DOES_NOT_EXIST) if action == Setup::Install => None,
        Err(e) => return Err(e),
        Ok(_) if action == Setup::Install => return Err(ERROR_SERVICE_EXISTS),
        Ok(h) => {
            verify(&h, &command)?;
            Some(h)
        }
    };
    if !dir.exists() && action == Setup::Install {
        fs::create_dir(dir).map_err(os)?;
    }
    plain_dir(dir)?;
    if path.exists() && !fs::symlink_metadata(&path).map_err(os)?.is_file() {
        return Err(ERROR_ACCESS_DENIED);
    }
    let running = if let Some(h) = &existing {
        match status(h)?.dwCurrentState {
            SERVICE_RUNNING => true,
            SERVICE_STOPPED => false,
            _ => return Err(ERROR_BUSY),
        }
    } else {
        false
    };
    if let Some(h) = &existing
        && running
        && action == Setup::Update
        && start_type(h)? == SERVICE_DISABLED
    {
        return Err(ERROR_SERVICE_DISABLED);
    }
    let stage = dir.join(format!("{}.new", std::process::id()));
    let backup = dir.join(format!("{}.old", std::process::id()));
    if action != Setup::Uninstall {
        if action == Setup::Install && name == POWER {
            prepare_power(sid)?;
        }
        write_new(&stage, data)?;
    }
    let result = (|| {
        if let Some(h) = &existing
            && running
        {
            let mut state = SERVICE_STATUS::default();
            check_bool(unsafe { ControlService(h.0, SERVICE_CONTROL_STOP, &mut state) })?;
            wait_for(h, SERVICE_STOPPED)?;
        }
        let had_file = path.exists();
        if had_file {
            fs::rename(&path, &backup).map_err(os)?;
        }
        let result = match &existing {
            Some(h) if action == Setup::Uninstall => check_bool(unsafe { DeleteService(h.0) }),
            _ => fs::rename(&stage, &path)
                .map_err(os)
                .and_then(|_| match &existing {
                    None => register(name, &command).map(drop),
                    Some(h) if running => start(h),
                    _ => Ok(()),
                }),
        };
        if let Err(code) = result {
            if had_file {
                fs::rename(&backup, &path).map_err(os)?;
            } else if path.exists() {
                fs::remove_file(&path).map_err(os)?;
            }
            return Err(code);
        }
        if had_file {
            let _ = fs::remove_file(&backup);
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&stage);
        if running
            && let Some(h) = &existing
            && status(h).is_ok_and(|st| st.dwCurrentState == SERVICE_STOPPED)
        {
            let _ = start(h);
        }
    }
    result
}
pub fn setup_monitor(name: &str, action: Setup) -> Result<(), String> {
    payload(name).map_err(message)?;
    let target = format!("{name}:{}", user_sid().map_err(message)?);
    if unsafe { IsUserAnAdmin() } != 0 {
        perform(action, &target)
    } else {
        elevate(action.operation(), &target)
    }
    .map_err(message)
}
