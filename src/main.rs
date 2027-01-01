#![windows_subsystem = "windows"]
mod app_icons;
mod chart;
mod clocks;
mod dashboard;
mod history;
mod internet;
mod inventory;
mod metrics;
mod monitor;
mod monitor_settings;
mod power;
mod power_view;
mod processes;
mod settings;
mod shortcut;
mod storage;
mod tables;
mod ui;
mod updates;
#[cfg(all(test, feature = "ui-tests"))]
mod ui_tests;

use dashboard::Dashboard;
use gpui::{prelude::*, *};
use inventory::autostart;
use settings::Preferences;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tables::Tables;
use ui::*;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

mod motion;
mod navigation;
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Page {
    Monitor,
    Autostart,
    Services,
    Processes,
    Settings,
    Power,
    Internet,
}
const TABS: [Page; 6] = [
    Page::Monitor,
    Page::Processes,
    Page::Services,
    Page::Autostart,
    Page::Power,
    Page::Internet,
];

impl Page {
    fn details(self) -> (&'static str, &'static str) {
        match self {
            Self::Monitor => ("Resource monitor", "monitor"),
            Self::Autostart => ("Autostart", "power"),
            Self::Services => ("Services", "services"),
            Self::Processes => ("Processes", "processes"),
            Self::Settings => ("Settings", "settings"),
            Self::Internet => ("Internet", "network"),
            Self::Power => ("Power", "bolt"),
        }
    }
}

struct TaskE {
    page: Page,
    editing: bool,
    tab_epoch: u64,
    widget_epoch: u64,
    tab_menu: Option<Point<Pixels>>,
    dashboard: Dashboard,
    tables: Tables,
    icons: app_icons::AppIcons,
    prefs: Preferences,
    control: monitor::Control,
    dir: PathBuf,
    focus: FocusHandle,
    settings_section: settings::Section,
    updates: updates::Updates,
    monitors: [monitor_settings::Monitor; 2],
    power: power_view::PowerView,
    adapter: Option<String>,
    editing_adapters: bool,
    recording: bool,
    start_with_windows: bool,
    autostart_error: Option<String>,
    shortcut_error: Option<String>,
    save_error: bool,
}

impl TaskE {
    fn new(
        dir: PathBuf,
        control: monitor::Control,
        events: async_channel::Receiver<monitor::Shared>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let prefs = Preferences::read(&dir);
        // Also reconcile an old helper when persisted shortcuts are now off.
        // apply does not start a helper unless a binding is requested.
        let shortcut_error = shortcut::apply(prefs.escape, prefs.custom).err();
        cx.spawn_in(window, async move |this, cx| {
            let mut last_services = Instant::now();
            let mut process_list_paused = false;
            while let Ok(state) = events.recv().await {
                if this
                    .update_in(cx, |app, win, cx| {
                        let had_error = app.dashboard.storage_error;
                        let visible = win.is_visible();
                        if app.page == Page::Processes {
                            if visible == process_list_paused {
                                let _ = app.control.send(monitor::Request::Processes(visible));
                                process_list_paused = !visible;
                            }
                        } else {
                            process_list_paused = false;
                        }
                        if app.page == Page::Processes
                            && !app.tables.menu_open()
                            && visible
                            && let Ok(mut data) = state.try_lock()
                            && let Some(rows) = data.processes.take()
                        {
                            app.tables.set_totals(data.latest.as_ref().map(|f| f.base));
                            app.tables.receive_processes(rows);
                            app.refresh_group_names(cx);
                            cx.notify();
                        }
                        app.power.state = Some(state.clone());
                        app.dashboard.receive(state);
                        if !visible {
                            return;
                        }
                        match app.page {
                            Page::Monitor | Page::Power | Page::Internet => cx.notify(),
                            Page::Settings
                                if app.settings_section == settings::Section::Services =>
                            {
                                app.refresh_monitors(cx);
                            }
                            Page::Settings
                                if app.settings_section == settings::Section::Internet
                                    || had_error != app.dashboard.storage_error =>
                            {
                                cx.notify()
                            }
                            Page::Services if last_services.elapsed() >= Duration::from_secs(5) => {
                                last_services = Instant::now();
                                app.refresh(cx);
                            }
                            _ => {}
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let mut app = Self {
            page: prefs.tabs[0],
            editing: false,
            tab_epoch: 0,
            widget_epoch: 0,
            tab_menu: None,
            dashboard: Dashboard::default(),
            prefs,
            control,
            tables: Tables::default(),
            icons: app_icons::AppIcons::default(),
            dir,
            focus,
            settings_section: Default::default(),
            updates: Default::default(),
            monitors: Default::default(),
            adapter: None,
            editing_adapters: false,
            power: Default::default(),
            recording: false,
            start_with_windows: false,
            autostart_error: None,
            shortcut_error,
            save_error: false,
        };
        if !cfg!(test) && !cfg!(debug_assertions) {
            app.update_autostart(autostart::Action::Launch);
        }
        if app.page != Page::Monitor {
            app.refresh(cx);
        }
        if !cfg!(test) {
            app.start_update_checks(cx);
        }
        app
    }

    fn app_icon(
        &mut self,
        path: Option<&std::path::Path>,
        size: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(image) = path.and_then(|path| self.icons.get(path, cx)) {
            img(image).size(px(size)).flex_shrink_0().into_any_element()
        } else {
            icon("processes", size, p.lines[2]).into_any_element()
        }
    }

    fn update_autostart(&mut self, action: autostart::Action) {
        if cfg!(test) {
            return;
        }
        match autostart::apply(action) {
            Ok(enabled) => {
                self.start_with_windows = enabled;
                if action != autostart::Action::Check || enabled {
                    self.autostart_error = None;
                }
            }
            Err(error) => {
                // A registry write may have succeeded before a later step failed.
                if let Ok(enabled) = autostart::apply(autostart::Action::Check) {
                    self.start_with_windows = enabled;
                }
                self.autostart_error = Some(error);
            }
        }
    }

    fn refresh_autostart(&mut self) {
        self.update_autostart(autostart::Action::Check);
    }

    fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        self.update_autostart(autostart::Action::Set(!self.start_with_windows));
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.save_error = self.prefs.write(&self.dir).is_err();
        cx.notify();
    }
    fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        self.editing_adapters = false;
        self.tab_menu = None;
        self.tables.dismiss_menu();
        self.tables.close_details();
        self.finish_resize(cx);
        if self.page == Page::Processes && page != Page::Processes {
            let _ = self.control.send(monitor::Request::Processes(false));
        }
        self.cancel_power_edit();
        self.page = page;
        if page == Page::Settings {
            match self.settings_section {
                settings::Section::Services => self.refresh_monitors(cx),
                settings::Section::Integration => self.refresh_autostart(),
                _ => {}
            }
        }
        self.recording = false;
        self.dashboard.hover = None;
        self.power.clear_hover();
        if matches!(page, Page::Autostart | Page::Services | Page::Processes) {
            self.refresh(cx);
        }
        cx.notify();
    }

    fn tab(&self, page: Page, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let active = page == self.page;
        let (title, glyph) = page.details();
        let top = self.prefs.top;
        let cog = top && page == Page::Settings;
        let color = if active { p.accent } else { p.muted };
        button(("nav", page as usize), p)
            .h(px(34.))
            .px(px(11.))
            .gap(px(10.))
            .rounded(px(7.))
            .when(cog, |el| el.px_0().w(px(34.)))
            .when(!top, |el| el.w_full().justify_start())
            .when(active, |el| el.bg(p.card).border_1().border_color(p.edge))
            .child(icon(glyph, if cog { 17. } else { 16. }, color))
            .when(!cog, |el| {
                el.child(label(
                    title,
                    13.,
                    if active { p.text } else { p.text.alpha(0.86) },
                ))
            })
            .when(page == Page::Settings && self.updates.available(), |el| {
                el.relative().child(dot(p.accent).absolute().top(px(4.)).right(px(4.)))
            })
            .when(self.editing && page != Page::Settings, |el| {
                self.editable_tab(el, page, p, cx)
            })
            .on_click(cx.listener(move |app, _, _, cx| app.navigate(page, cx)))
    }
    fn titlebar(&self, window: &Window, p: Palette, cx: &Context<Self>) -> Div {
        let max = if window.is_maximized() {
            "restore"
        } else {
            "max"
        };
        row()
            .h(px(46.))
            .w_full()
            .flex_shrink_0()
            .pl(px(18.))
            .pr(px(6.))
            .child(
                row()
                    .h_full()
                    .gap(px(8.))
                    .w(px(if self.prefs.top { 82. } else { 174. }))
                    .window_control_area(WindowControlArea::Drag)
                    .child(icon("logo", 22., rgb(0xff923f)))
                    .child(semibold("TaskE", 15., p.text)),
            )
            .when(self.prefs.top, |el| {
                el.child(self.tab(Page::Settings, p, cx))
                    .child(self.edit_button(p, cx))
                    .child(div().mx(px(11.)).w(px(1.)).h(px(18.)).bg(p.edge))
                    .child(row().gap(px(3.)).children(self.prefs.tabs.iter().map(|&t| {
                        motion::slide(
                            ("tab-motion", t as usize),
                            self.tab_epoch,
                            self.tab(t, p, cx),
                        )
                    })))
            })
            .child(
                stretch()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .children(
                [
                    ("min", WindowControlArea::Min),
                    (max, WindowControlArea::Max),
                    ("close", WindowControlArea::Close),
                ]
                .map(|(name, area)| {
                    let close = area == WindowControlArea::Close;
                    row()
                        .id(name)
                        .justify_center()
                        .w(px(36.))
                        .h(px(30.))
                        .rounded(px(5.))
                        .group(name)
                        .hover(move |el| {
                            el.bg(if close { rgb(0xc43b42) } else { p.active })
                                .text_color(if close { rgb(0xffffff) } else { p.text })
                        })
                        .window_control_area(area)
                        .child(icon(name, 14., p.muted).group_hover(name, move |el| {
                            el.text_color(if close { rgb(0xffffff) } else { p.text })
                        }))
                }),
            )
    }

    fn key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &ev.keystroke;
        if self.page == Page::Settings && self.edit_power_key(key, cx) {
            return;
        }
        if key.key == "escape" && self.tab_menu.take().is_some() {
            cx.notify();
            return;
        }
        if self.tables.details_open() {
            if key.key == "escape" {
                self.tables.close_details();
                cx.notify();
            }
            return;
        }
        if key.key == "escape" && self.editing && !self.tables.menu_open() && !self.recording {
            self.editing = false;
            cx.notify();
            return;
        }
        if self.recording {
            self.record_shortcut(key, cx);
            return;
        }
        if key.modifiers.control {
            let page = match key.key.as_str() {
                "1" => self.prefs.tabs.get(0).copied(),
                "2" => self.prefs.tabs.get(1).copied(),
                "3" => self.prefs.tabs.get(2).copied(),
                "4" => self.prefs.tabs.get(3).copied(),
                "5" => self.prefs.tabs.get(4).copied(),
                "," => Some(Page::Settings),
                _ => None,
            };
            if let Some(page) = page {
                self.navigate(page, cx);
                return;
            }
        }
        match self.page {
            Page::Autostart | Page::Services | Page::Processes => self.table_key(key, cx),
            Page::Monitor | Page::Power | Page::Internet
                if key.key == "escape" && self.tables.menu_open() =>
            {
                self.tab_menu = None;
                self.tables.dismiss_menu();
                cx.notify();
            }
            Page::Monitor if key.key == "escape" && self.prefs.focused => {
                self.prefs.focused = false;
                self.dashboard.hover = None;
                self.save(cx);
            }
            _ => {}
        }
    }
}

impl Render for TaskE {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.prefs.theme.colors();
        let top = self.prefs.top;
        let body = match self.page {
            Page::Monitor => self.dashboard_view(p, window, cx),
            Page::Autostart | Page::Services | Page::Processes => self.table_view(p, cx),
            Page::Settings => self.settings_view(p, cx),
            Page::Internet => self.internet_view(p, cx),
            Page::Power => self.power_view(p, window, cx),
        };
        col()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.base)
            .text_color(p.text)
            .font_family("Segoe UI")
            .text_size(px(13.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(self.titlebar(window, p, cx))
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .pr(px(7.))
                    .pb(px(7.))
                    .when(top, |el| el.pl(px(7.)))
                    .when(!top, |el| {
                        el.child(
                            col()
                                .w(px(196.))
                                .h_full()
                                .flex_shrink_0()
                                .px(px(10.))
                                .py(px(6.))
                                .gap(px(4.))
                                .children(self.prefs.tabs.iter().map(|&t| {
                                    motion::slide(
                                        ("tab-motion", t as usize),
                                        self.tab_epoch,
                                        self.tab(t, p, cx),
                                    )
                                }))
                                .child(div().flex_1())
                                .child(self.edit_button(p, cx))
                                .child(self.tab(Page::Settings, p, cx)),
                        )
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .rounded(px(11.))
                            .bg(p.pane)
                            .border_1()
                            .border_color(p.edge)
                            .child(body)
                            .when(self.save_error, |el| {
                                el.child(
                                    label("Couldn’t save preferences", 12., p.alert).mx(px(20.)),
                                )
                            }),
                    ),
            )
            .children(self.update_notice(p, cx))
            .children(self.table_menu(window, p, cx))
            .children(self.resize_overlay(cx))
            .children(self.process_details(p, cx))
            .children(self.navigation_menu(p, cx))
    }
}

// One monitor and history writer per interactive Windows session. A second
// launch (including from the shortcut helper) brings the existing window up.
fn already_open() -> bool {
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, shortcut::MAIN_MUTEX);
        if handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        windows_sys::Win32::Foundation::CloseHandle(handle);
        // The first instance may still be opening its window.
        for _ in 0..80 {
            if shortcut::focus_existing() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }
}

// Only these two existing settings are needed for headless maintenance. Fail
// closed on missing/corrupt settings rather than treating them as disabled.
fn saved_shortcut_bindings(data: &[u8]) -> Option<(bool, Option<u8>)> {
    let prefs: serde_json::Value = serde_json::from_slice(data).ok()?;
    let escape = prefs.get("escape")?.as_bool()?;
    let custom = prefs.get("custom")?;
    let custom = if custom.is_null() {
        None
    } else {
        let key = u8::try_from(custom.as_u64()?).ok()?;
        if !key.is_ascii_uppercase() && !key.is_ascii_digit() { return None; }
        Some(key)
    };
    Some((escape, custom))
}

fn refresh_shortcuts() -> i32 {
    use std::io::Read;
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else { return 2; };
    let Ok(file) = std::fs::File::open(dir.join("TaskE").join("settings.json")) else { return 2; };
    let mut bytes = Vec::new();
    const LIMIT: u64 = 1024 * 1024;
    if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > LIMIT { return 2; }
    let Some((escape, custom)) = saved_shortcut_bindings(&bytes) else { return 2; };
    if shortcut::apply(escape, custom).is_ok() { 0 } else { 1 }
}

#[cfg(test)]
mod maintenance_tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn shortcut_maintenance_reads_only_explicit_valid_existing_bindings() {
        assert_eq!(saved_shortcut_bindings(br#"{"escape":true,"custom":75,"other":123}"#), Some((true, Some(b'K'))));
        assert_eq!(saved_shortcut_bindings(br#"{"escape":false,"custom":null}"#), Some((false, None)));
        for invalid in [br#"{}"#.as_slice(), br#"{"escape":false}"#, br#"{"escape":true,"custom":255}"#, br#"{"escape":1,"custom":null}"#, br#"{"escape":false,"custom":"K"}"#, b"bad"] {
            assert_eq!(saved_shortcut_bindings(invalid), None);
        }
    }
}

fn main() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--install-autostart") {
        if std::env::args_os().nth(2).is_some() {
            std::process::exit(2);
        }
        let result = autostart::apply(autostart::Action::Install);
        std::process::exit(i32::from(result.is_err()));
    }
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--refresh-shortcuts") {
        let code = if std::env::args_os().nth(2).is_some() { 2 } else { refresh_shortcuts() };
        std::process::exit(code);
    }
    if let Some(code) = inventory::admin_main() {
        std::process::exit(code);
    }
    if shortcut::run_if_helper() || already_open() {
        return;
    }
    let requests = shortcut::activation_requests();
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("TaskE");
    gpui_platform::application()
        .with_assets(Icons)
        .run(move |cx: &mut App| {
            let (worker, events) = monitor::Worker::start(dir.clone());
            let control = worker.control.clone();
            let mut worker = Some(worker);
            // The platform also invokes app-quit handlers for Windows session shutdown.
            cx.on_app_quit(move |_| {
                if let Some(worker) = worker.take() {
                    worker.shutdown();
                }
                std::future::ready(())
            })
            .detach();
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let mut dimensions = size(px(1210.), px(804.));
            if let Some(display) = cx.primary_display() {
                let screen = display.bounds().size;
                dimensions.width = dimensions.width.min(screen.width * 0.94);
                dimensions.height = dimensions.height.min(screen.height * 0.89);
            }
            let bounds = Bounds::centered(None, dimensions, cx);
            let open = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(880.), px(620.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("TaskE".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| cx.new(|cx| TaskE::new(dir, control, events, window, cx)),
            );
            cx.spawn(async move |cx| match open.await {
                Ok(handle) => {
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                    while let Ok(page) = requests.recv().await {
                        if handle
                            .update(cx, |app, window, cx| {
                                if let Some(page) = page {
                                    app.editing = false;
                                    app.navigate(page, cx);
                                    app.focus.focus(window, cx);
                                }
                                window.activate_window();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                Err(e) => {
                    let msg: Vec<_> = format!("Couldn’t open TaskE.\n{e}")
                        .encode_utf16()
                        .chain([0])
                        .collect();
                    unsafe {
                        MessageBoxW(
                            std::ptr::null_mut(),
                            msg.as_ptr(),
                            w!("TaskE"),
                            MB_ICONERROR,
                        );
                    }
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
