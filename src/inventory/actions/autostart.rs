//! TaskE's own sign-in entry. No administrator access or service changes.
use super::*;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP: &str = r"Software\TaskE";
const SAVED: &str = "StartupCommand";
const NAME: &str = "TaskE";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Launch,
    Check,
    Set(bool),
}

pub fn apply(action: Action) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = exe.to_str().ok_or("Windows could not read TaskE’s path.")?;
    let command = format!("\"{path}\"");
    if command.encode_utf16().count() > 260 {
        return Err("Move TaskE to a shorter path to use Windows startup.".into());
    }
    update(HKEY_CURRENT_USER, &command, action).map_err(|code| match code {
        ERROR_ALREADY_EXISTS => {
            "Another startup command uses the name TaskE. Check the Autostart tab.".into()
        }
        _ => message(code),
    })
}

fn read(root: HKEY, path: &str, name: &str) -> WinResult<Option<String>> {
    // Run commands are limited to 260 characters, plus the terminating NUL.
    let mut buf = [0u16; 261];
    let mut len = size_of_val(&buf) as u32;
    let code = unsafe {
        RegGetValueW(
            root,
            wide(path).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ | RRF_NOEXPAND | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if code == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(code)?;
    let data = &buf[..len as usize / 2];
    let text = data.strip_suffix(&[0]).ok_or(ERROR_INVALID_DATA)?;
    String::from_utf16(text).map(Some).map_err(|_| ERROR_INVALID_DATA)
}

fn write(root: HKEY, path: &str, name: &str, text: &str) -> WinResult<()> {
    let key = writable_key(root, path, true)?;
    let data = wide(text);
    check(unsafe {
        RegSetValueExW(
            key.0,
            wide(name).as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            size_of_val(data.as_slice()) as u32,
        )
    })?;
    if read(root, path, name)?.as_deref() != Some(text) {
        return Err(ERROR_RETRY);
    }
    Ok(())
}

fn update(root: HKEY, command: &str, action: Action) -> WinResult<bool> {
    let current = read(root, RUN, NAME)?;
    let saved = read(root, APP, SAVED)?;
    // Only migrate a command that we previously registered. Never replace
    // someone else's Run value, including one with extra arguments.
    if let Some(value) = current.as_deref()
        && value != command
        && (value.is_empty() || Some(value) != saved.as_deref())
    {
        return Err(ERROR_ALREADY_EXISTS);
    }

    // Missing preference = first run. Empty string = explicitly switched off.
    // Once registered, a Run entry removed externally stays removed on launch.
    let register = match action {
        Action::Check => false,
        Action::Install => saved.as_deref() != Some(""),
        Action::Launch => saved.is_none() || current.is_some(),
        Action::Set(enabled) => enabled,
    };
    if action == Action::Set(false) {
        if current.is_some() {
            let key = writable_key(root, RUN, false)?;
            if read(root, RUN, NAME)? != current {
                return Err(ERROR_RETRY);
            }
            check(unsafe { RegDeleteValueW(key.0, wide(NAME).as_ptr()) })?;
        }
        write(root, APP, SAVED, "")?;
        return Ok(false);
    }
    if register {
        if current.as_deref() != Some(command) {
            if read(root, RUN, NAME)? != current {
                return Err(ERROR_RETRY);
            }
            write(root, RUN, NAME, command)?;
        }
        if saved.as_deref() != Some(command) {
            write(root, APP, SAVED, command)?;
        }
    } else if current.is_none() {
        return Ok(false);
    }

    // The Autostart tab and Windows Task Manager share this approval. Only
    // an explicit click on Enable may undo a Windows-side disable.
    let path = format!(r"{VERSION}\Explorer\StartupApproved\Run");
    let state = read_approval(root, &path, NAME)?;
    let enabled = explorer_enabled(state.map(|record| record[0]));
    if !enabled && action == Action::Set(true) {
        set_approval(root, "Run", NAME, true)?;
        return Ok(true);
    }
    Ok(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    const ORIGINAL: &str = r#""C:\Apps\TaskE λ\TaskE.exe""#;
    const MOVED: &str = r#""D:\Programs\TaskE.exe""#;

    #[test]
    fn startup_lifecycle_uses_an_isolated_registry_tree() {
        // Every key, including the simulated Explorer approval, lives below
        // a new disposable subkey. Never use the real Run key in unit tests.
        let path = wide(&format!(r"Software\TaskE-startup-test-{}", std::process::id()));
        let mut handle = null_mut();
        let mut disposition = 0;
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                null(),
                &mut handle,
                &mut disposition,
            )
        })
        .unwrap();
        let root = Key(handle);
        assert_eq!(disposition, REG_CREATED_NEW_KEY);

        let apply = |action| update(root.0, ORIGINAL, action);
        let entry = || read(root.0, RUN, NAME).unwrap();
        assert_eq!(apply(Check), Ok(false));
        assert_eq!(entry(), None);
        assert_eq!(apply(Launch), Ok(true));
        assert_eq!(entry().as_deref(), Some(ORIGINAL));
        assert_eq!(apply(Set(false)), Ok(false));
        assert_eq!(apply(Launch), Ok(false));
        assert_eq!(apply(Install), Ok(false));
        assert_eq!(entry(), None);
        assert_eq!(apply(Set(true)), Ok(true));

        set_approval(root.0, "Run", NAME, false).unwrap();
        for action in [Check, Launch, Install] {
            assert_eq!(apply(action), Ok(false));
        }
        assert_eq!(apply(Set(true)), Ok(true));
        assert_eq!(apply(Check), Ok(true));
        assert_eq!(update(root.0, MOVED, Launch), Ok(true));
        assert_eq!(entry().as_deref(), Some(MOVED));

        let key = writable_key(root.0, RUN, false).unwrap();
        check(unsafe { RegDeleteValueW(key.0, wide(NAME).as_ptr()) }).unwrap();
        drop(key);
        assert_eq!(apply(Launch), Ok(false));
        assert_eq!(entry(), None);
        assert_eq!(apply(Set(true)), Ok(true));

        let other = format!("{ORIGINAL} --other");
        write(root.0, RUN, NAME, &other).unwrap();
        for action in [Launch, Install, Set(false), Set(true)] {
            assert_eq!(apply(action), Err(ERROR_ALREADY_EXISTS));
            assert_eq!(entry().as_ref(), Some(&other));
        }
        drop(root);
        check(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr()) }).unwrap();
    }
}
