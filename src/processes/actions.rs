//! Mutating process actions use one handle from identity verification to completion.
//! A refreshed list or recycled PID must never redirect an action.
use std::{
    ffi::OsString,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, FILETIME,
            HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::Threading::*,
        UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE},
    },
    core::w,
};

pub const DENIED: &str = "Windows denied access to this process.";
const STALE: &str = "The selected process is no longer running.";

fn last_error() -> String {
    let e = std::io::Error::last_os_error();
    match e.raw_os_error().map(|n| n as u32) {
        Some(ERROR_ACCESS_DENIED) => DENIED.into(),
        Some(ERROR_INVALID_PARAMETER) => STALE.into(),
        _ => e.to_string(),
    }
}

fn creation_time(handle: HANDLE) -> Result<u64, String> {
    let [mut start, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    if unsafe { GetProcessTimes(handle, &mut start, &mut exit, &mut kernel, &mut user) } == 0 {
        return Err(last_error());
    }
    Ok((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
}

pub(super) fn open(
    pid: u32,
    created: u64,
    extra: PROCESS_ACCESS_RIGHTS,
) -> Result<OwnedHandle, String> {
    if pid <= 4 || created == 0 {
        return Err("Process identity unavailable.".into());
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | extra, 0, pid) };
    if handle.is_null() {
        return Err(last_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    if creation_time(handle)? != created {
        return Err(STALE.into());
    }
    Ok(process)
}

fn image(process: &OwnedHandle) -> Result<PathBuf, String> {
    let read = |buffer: &mut [u16]| {
        let mut len = buffer.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut len)
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..len as usize])))
    };
    match read(&mut [0u16; 512]) {
        Err(e) if e.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) => {
            read(&mut vec![0u16; 32_768])
        }
        result => result,
    }
    .map_err(|e| e.to_string())
}

pub fn path(pid: u32, created: u64) -> Result<PathBuf, String> {
    image(&open(pid, created, 0)?)
}

/// Recheck the selected identity when the menu command is used. This fallback
/// is for image names only and never grants a handle or control rights.
pub fn reveal(pid: u32, created: u64) -> Result<PathBuf, String> {
    match path(pid, created) {
        Err(error) if pid > 4 && created != 0 && error != STALE => {
            super::paths::listed([(pid, created)], &mut Vec::new())
                .remove(&pid)
                .ok_or(error)
        }
        result => result,
    }
}

// The session helper may still be running from an older, renamed binary.
fn shortcut_pid() -> u32 {
    let mut pid = 0;
    unsafe {
        let hwnd = FindWindowExW(HWND_MESSAGE, null_mut(), w!("TaskE.Shortcuts.v1"), null());
        if !hwnd.is_null() {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
    }
    pid
}

fn protected(pid: u32, helper: u32) -> bool {
    pid <= 4 || pid == std::process::id() || pid == helper
}

fn terminate(process: &OwnedHandle) -> Result<(), String> {
    if image(process)?
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("TaskE.exe"))
    {
        return Err("This process is protected.".into());
    }
    let handle = process.as_raw_handle();
    let mut critical = 0;
    if unsafe { IsProcessCritical(handle, &mut critical) } == 0 {
        return Err(last_error());
    }
    if critical != 0 {
        return Err("Windows requires this process to keep running.".into());
    }
    if unsafe { TerminateProcess(handle, 1) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

fn request_end(pid: u32, created: u64, helper: u32) -> Result<OwnedHandle, String> {
    if protected(pid, helper) {
        return Err("This process is protected.".into());
    }
    let process = open(pid, created, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)?;
    let exited = || unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_OBJECT_0 };
    if exited() {
        return Err(STALE.into());
    }
    if let Err(message) = terminate(&process) {
        // Closing the parent can make another member exit during its checks.
        return Err(if exited() { STALE.into() } else { message });
    }
    Ok(process)
}

const END_TIMEOUT: Duration = Duration::from_secs(2);

fn wait_for_exit(process: OwnedHandle, remaining: Duration) -> Result<(), String> {
    // TerminateProcess queues termination. Always wait on the verified handle.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), remaining.as_millis() as u32) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => Err("Windows is still ending this process.".into()),
        _ => Err(last_error()),
    }
}

pub fn end(pid: u32, created: u64) -> Result<(), String> {
    wait_for_exit(request_end(pid, created, shortcut_pid())?, END_TIMEOUT)
}

#[derive(Debug, Default)]
pub struct GroupOutcome {
    pub ended: usize,
    pub exited: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

impl GroupOutcome {
    fn fail(&mut self, pid: u32, message: String) {
        self.failed += 1;
        self.first_error
            .get_or_insert_with(|| format!("PID {pid} · {message}"));
    }
}

/// Only act on the unique PID and creation-time pairs from the selected
/// snapshot. Never rediscover members by name or include new descendants.
pub fn end_group(targets: &[(u32, u64)]) -> GroupOutcome {
    let mut result = GroupOutcome::default();
    let helper = shortcut_pid();
    let mut pending = Vec::with_capacity(targets.len());
    let start = Instant::now();
    for &(pid, created) in targets {
        match request_end(pid, created, helper) {
            Ok(process) => pending.push((pid, process)),
            Err(message) if message == STALE => result.exited += 1,
            Err(message) => result.fail(pid, message),
        }
    }
    // Share a single deadline. After it expires a zero-time poll still
    // counts subsequent members that have already finished.
    for (pid, process) in pending {
        match wait_for_exit(process, END_TIMEOUT.saturating_sub(start.elapsed())) {
            Ok(()) => result.ended += 1,
            Err(message) => result.fail(pid, message),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::windows::process::CommandExt,
        process::{Child, Command, Stdio},
    };

    #[test]
    fn protects_system_self_and_shortcuts() {
        let helper = 123;
        for pid in [0, 4, std::process::id(), helper] {
            assert!(protected(pid, helper));
        }
        assert!(!protected(125, helper));
    }

    #[test]
    fn never_opens_an_unidentified_process() {
        assert!(path(std::process::id(), 0).is_err());
        assert!(path(4, 1).is_err());
        assert!(reveal(std::process::id(), 0).is_err());
        assert!(reveal(4, 1).is_err());
    }

    #[test]
    #[ignore = "Checks the test process's own Windows identity and read-only image listing"]
    fn details_and_both_path_sources_reject_reused_pids() {
        use super::super::{Details, details, paths};

        let pid = std::process::id();
        let created = creation_time(unsafe { GetCurrentProcess() }).unwrap();
        let stale = created + 1;
        let actual = reveal(pid, created).unwrap();
        let mut scratch = Vec::new();
        let fallback = paths::listed([(pid, created)], &mut scratch);
        assert_eq!(
            fallback[&pid].canonicalize().unwrap(),
            actual.canonicalize().unwrap()
        );
        assert!(paths::listed([(pid, stale)], &mut scratch).is_empty());
        assert_eq!(reveal(pid, stale).unwrap_err(), STALE);
        assert_eq!(details(pid, stale).unwrap_err(), STALE);
        let info: Details = details(pid, created).unwrap();
        assert!(info.command.is_some_and(|s| !s.is_empty()));
        assert!(info.user.is_some_and(|s| !s.is_empty()));
        assert!(info.architecture.is_some());
    }

    #[test]
    fn group_reports_protected_and_unidentified_members() {
        let group = end_group(&[(4, 1), (std::process::id(), 1), (5, 0)]);
        assert_eq!((group.ended, group.exited, group.failed), (0, 0, 3));
        assert!(group.first_error.unwrap().starts_with("PID 4 "));
    }

    struct Disposable(Child);
    impl Drop for Disposable {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Disposable {
        fn exe() -> PathBuf {
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\sort.exe")
        }

        fn spawn() -> Self {
            // sort.exe waits for EOF on our pipe and creates no child processes.
            Self(
                Command::new(Self::exe())
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        }

        fn identity(&self) -> (u32, u64) {
            (self.0.id(), creation_time(self.0.as_raw_handle()).unwrap())
        }
    }

    #[test]
    #[ignore = "Starts and ends only disposable hidden children, preserving a stale PID and an unselected sibling"]
    fn group_ends_only_selected_child_identities() {
        let mut first = Disposable::spawn();
        let mut second = Disposable::spawn();
        let mut recycled = Disposable::spawn();
        let mut unrelated = Disposable::spawn();
        let (pid, created) = recycled.identity();
        let group = end_group(&[first.identity(), (pid, created + 1), second.identity()]);
        assert_eq!(
            (group.ended, group.exited, group.failed),
            (2, 1, 0),
            "{group:?}"
        );
        assert!(group.first_error.is_none());
        assert_eq!(first.0.try_wait().unwrap().unwrap().code(), Some(1));
        assert_eq!(second.0.try_wait().unwrap().unwrap().code(), Some(1));
        assert!(recycled.0.try_wait().unwrap().is_none());
        assert!(unrelated.0.try_wait().unwrap().is_none());
    }

    #[test]
    #[ignore = "Starts and ends only a disposable hidden child process"]
    fn child_path_identity_and_termination() {
        let mut child = Disposable::spawn();
        let (pid, created) = child.identity();
        assert_eq!(
            path(pid, created).unwrap().canonicalize().unwrap(),
            Disposable::exe().canonicalize().unwrap()
        );
        assert_eq!(path(pid, created + 1).unwrap_err(), STALE);
        assert_eq!(end(pid, created + 1).unwrap_err(), STALE);
        assert!(child.0.try_wait().unwrap().is_none());
        end(pid, created).unwrap();
        assert_eq!(child.0.wait().unwrap().code(), Some(1));
    }
}
