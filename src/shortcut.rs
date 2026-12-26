//! A session-only message loop. It has no GPUI window or monitoring worker.
use std::{
    cell::Cell,
    env,
    process::Command,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError, HWND},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub const MAIN_MUTEX: *const u16 = w!("Local\\TaskE.Main.91C84F70");
const ACTIVATE: *const u16 = w!("Local\\TaskE.Activate.91C84F70");
const VERSION: u32 = WM_APP + 3;
const PROTOCOL_VERSION: usize = 3;

// Ask the owning UI thread to activate its own window. The session-local
// event carries no data and auto-resets, coalescing rapid key repeats.
pub fn focus_existing() -> bool {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent},
    };
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, 0, ACTIVATE);
        if event.is_null() {
            return false;
        }
        let sent = SetEvent(event);
        CloseHandle(event);
        sent != 0
    }
}

pub fn activation_requests() -> async_channel::Receiver<Option<super::Page>> {
    use super::Page;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{CreateEventW, INFINITE, WaitForMultipleObjects},
    };
    // Stable identifiers are independent of tab order and display language.
    let routes = [
        (ACTIVATE, None),
        (w!("Local\\LauncheR.TaskE.monitor"), Some(Page::Monitor)),
        (w!("Local\\LauncheR.TaskE.processes"), Some(Page::Processes)),
        (w!("Local\\LauncheR.TaskE.services"), Some(Page::Services)),
        (w!("Local\\LauncheR.TaskE.autostart"), Some(Page::Autostart)),
        (w!("Local\\LauncheR.TaskE.power"), Some(Page::Power)),
        (w!("Local\\LauncheR.TaskE.internet"), Some(Page::Internet)),
        (w!("Local\\LauncheR.TaskE.settings"), Some(Page::Settings)),
    ];
    let events: Vec<_> = routes.into_iter().filter_map(|(name, page)| {
        let raw = unsafe { CreateEventW(null(), 0, 0, name) };
        (!raw.is_null()).then(|| (unsafe { OwnedHandle::from_raw_handle(raw) }, page))
    }).collect();
    let (tx, rx) = async_channel::bounded(8);
    thread::spawn(move || {
        let handles: Vec<_> = events.iter().map(|(h, _)| h.as_raw_handle()).collect();
        loop {
            let code = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
            let Some((_, page)) = events.get((code - WAIT_OBJECT_0) as usize) else { break };
            if tx.send_blocking(*page).is_err() { break; }
        }
    });
    rx
}

fn activate_or_launch() {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{MUTEX_MODIFY_STATE, OpenMutexW},
    };
    if focus_existing() {
        return;
    }
    // Never wait on the keyboard message loop. While the main window is
    // starting, its owner will activate it as soon as the first frame is ready.
    let starting = unsafe { OpenMutexW(MUTEX_MODIFY_STATE, 0, MAIN_MUTEX) };
    if !starting.is_null() {
        unsafe {
            CloseHandle(starting);
        }
        return;
    }
    if let Ok(child) = env::current_exe().and_then(|path| Command::new(path).spawn()) {
        unsafe {
            AllowSetForegroundWindow(child.id());
        }
    }
}

const CLASS: *const u16 = w!("TaskE.Shortcuts.v1");
const CONFIGURE: u32 = WM_APP + 1;
const LAUNCH: u32 = WM_APP + 2;
const OK: isize = 1;
const BUSY: isize = 2;
const RESERVED: isize = 3;

fn helper() -> HWND {
    unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), CLASS, null()) }
}

fn old_helper_version(version: usize) -> bool {
    version < PROTOCOL_VERSION
}

fn valid_key(key: u8) -> bool {
    key.is_ascii_uppercase() || key.is_ascii_digit()
}

/// Reuse the current session's helper, starting it only on an explicit opt-in.
pub fn apply(escape: bool, custom: Option<u8>) -> Result<(), String> {
    if custom.is_some_and(|key| !valid_key(key)) {
        return Err("Choose a letter or digit.".into());
    }
    let mut hwnd = helper();
    // A session helper may predate the direct activation protocol. Retire
    // that version via its normal unregister command before configuring ours.
    if !hwnd.is_null() {
        let mut version = 0;
        let sent = unsafe {
            SendMessageTimeoutW(hwnd, VERSION, 0, 0, SMTO_ABORTIFHUNG, 1000, &mut version)
        };
        if sent == 0 {
            return Err("Shortcut helper did not respond.".into());
        }
        if old_helper_version(version) {
            let mut result = 0;
            let retired = unsafe {
                SendMessageTimeoutW(hwnd, CONFIGURE, 0, 0, SMTO_ABORTIFHUNG, 1500, &mut result)
            };
            hwnd = helper();
            if retired == 0 || !hwnd.is_null() {
                return Err("Could not retire the previous shortcut helper.".into());
            }
        }
    }

    if hwnd.is_null() {
        if !escape && custom.is_none() {
            return Ok(());
        }
        let mut child = env::current_exe()
            .and_then(|path| Command::new(path).arg("--shortcuts").spawn())
            .map_err(|e| e.to_string())?;
        // Only wait during startup. The child exits on its own if the first
        // configuration never arrives, for example if the GUI is closed.
        let deadline = Instant::now() + Duration::from_secs(4);
        while hwnd.is_null() {
            if Instant::now() >= deadline || child.try_wait().map_err(|e| e.to_string())?.is_some()
            {
                return Err("Shortcut helper could not start.".into());
            }
            thread::sleep(Duration::from_millis(15));
            hwnd = helper();
        }
    }
    let mut result = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            CONFIGURE,
            escape as usize,
            custom.unwrap_or(0) as isize,
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            1500,
            &mut result,
        )
    };
    if sent == 0 {
        return Err("Shortcut helper did not respond.".into());
    }
    match result as isize {
        OK => Ok(()),
        BUSY => Err("This shortcut is already in use.".into()),
        RESERVED => Err("Windows could not assign Ctrl+Shift+Esc.".into()),
        _ => Err("Could not change shortcuts.".into()),
    }
}

#[derive(Clone, Copy, Default)]
struct Shortcuts {
    custom: u8, // 0 means off, otherwise also the RegisterHotKey ID
    escape: bool,
    hook: HHOOK,
}

thread_local! {
    static ACTIVE: Cell<Shortcuts> = Cell::default();
    static ESC_HELD: Cell<bool> = const { Cell::new(false) };
}

impl Shortcuts {
    fn configure(&mut self, escape: bool, key: u8) -> isize {
        // Acquire requested bindings before releasing old ones, so a failed
        // change leaves the previous configuration working.
        let add_custom = key != 0 && key != self.custom;
        if add_custom && !register(key, MOD_CONTROL | MOD_ALT) {
            return BUSY;
        }
        if escape && !self.escape && !register(VK_ESCAPE as u8, MOD_CONTROL | MOD_SHIFT) {
            // Some shells already own the Task Manager chord. The fallback
            // is only installed for that exact conflict, never for custom keys.
            if unsafe { GetLastError() } == ERROR_HOTKEY_ALREADY_REGISTERED {
                self.hook = unsafe {
                    SetWindowsHookExW(
                        WH_KEYBOARD_LL,
                        Some(escape_only),
                        GetModuleHandleW(null()),
                        0,
                    )
                };
            }
            if self.hook.is_null() {
                if add_custom {
                    unsafe { UnregisterHotKey(null_mut(), key.into()) };
                }
                return RESERVED;
            }
        }
        if self.custom != 0 && key != self.custom {
            unsafe { UnregisterHotKey(null_mut(), self.custom.into()) };
        }
        if self.escape && !escape {
            if self.hook.is_null() {
                unsafe { UnregisterHotKey(null_mut(), VK_ESCAPE.into()) };
            } else {
                unsafe { UnhookWindowsHookEx(self.hook) };
                self.hook = null_mut();
                ESC_HELD.set(false);
            }
        }
        self.custom = key;
        self.escape = escape;
        OK
    }
}

fn register(key: u8, modifiers: u32) -> bool {
    unsafe { RegisterHotKey(null_mut(), key.into(), modifiers | MOD_NOREPEAT, key.into()) != 0 }
}

// A reserved chord needs to be handled before the shell sees Escape.
// No recording, synthesis or processing of other keystrokes.
unsafe extern "system" fn escape_only(code: i32, msg: usize, data: isize) -> isize {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if event.vkCode == u32::from(VK_ESCAPE) && event.flags & LLKHF_INJECTED == 0 {
            match msg as u32 {
                WM_KEYUP | WM_SYSKEYUP if ESC_HELD.replace(false) => return 1,
                WM_KEYDOWN if ESC_HELD.get() => return 1,
                WM_KEYDOWN => {
                    let down = |key: u16| unsafe { GetAsyncKeyState(key.into()) < 0 };
                    if down(VK_CONTROL)
                        && down(VK_SHIFT)
                        && !down(VK_MENU)
                        && !down(VK_LWIN)
                        && !down(VK_RWIN)
                        && unsafe { PostThreadMessageW(GetCurrentThreadId(), LAUNCH, 0, 0) } != 0
                    {
                        ESC_HELD.set(true);
                        return 1;
                    }
                }
                _ => {}
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, msg, data) }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        VERSION => PROTOCOL_VERSION as isize,
        CONFIGURE => {
            let Ok(key) = u8::try_from(l) else { return 0 };
            if w > 1 || (key != 0 && !valid_key(key)) {
                return 0;
            }
            let mut active = ACTIVE.get();
            let result = active.configure(w != 0, key);
            ACTIVE.set(active);
            unsafe {
                KillTimer(hwnd, 1);
                if !active.escape && active.custom == 0 {
                    DestroyWindow(hwnd);
                }
            }
            result
        }
        WM_TIMER if !ACTIVE.get().escape && ACTIVE.get().custom == 0 => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

pub fn run_if_helper() -> bool {
    if !env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--shortcuts")
    {
        return false;
    }
    if helper().is_null() {
        run();
    }
    true
}

fn run() {
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        lpszClassName: CLASS,
        hInstance: unsafe { GetModuleHandleW(null()) },
        ..Default::default()
    };
    unsafe {
        if RegisterClassW(&class) == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            0,
            CLASS,
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            class.hInstance,
            null(),
        );
        if hwnd.is_null() || SetTimer(hwnd, 1, 8000, None) == 0 {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_HOTKEY || msg.message == LAUNCH {
                activate_or_launch();
            } else {
                DispatchMessageW(&msg);
            }
        }
    }
    ACTIVE.get().configure(false, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_shortcut_helpers_are_replaced_on_next_launch() {
        assert_eq!(PROTOCOL_VERSION, 3);
        assert!([0, 1, 2].into_iter().all(old_helper_version));
        assert!(!old_helper_version(3));
        assert!(!old_helper_version(4));
    }
    #[test]
    fn custom_shortcuts_are_uppercase_letters_or_digits() {
        let valid = (0..=u8::MAX)
            .filter(|&key| valid_key(key))
            .collect::<Vec<_>>();
        assert_eq!(valid, b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    }
}
