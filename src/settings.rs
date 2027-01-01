use crate::{
    TaskE,
    chart::{ALL, Metric, RANGES},
    history::Retention,
    metrics::Adapter,
    monitor::SPEEDS,
    shortcut,
    ui::*,
};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    General,
    Integration,
    Power,
    Internet,
    Services,
    Updates,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Preferences {
    pub theme: Theme,
    pub auto_updates: bool,
    pub(crate) internet_tab_added: bool,
    pub power: crate::power::Config,
    pub hidden_panels: Vec<crate::power_view::Widget>,
    pub internet_order: Vec<crate::power_view::Widget>,
    pub hidden_adapters: Vec<String>,
    pub rate_bits: bool,
    pub app_limit: usize,
    pub show_breakdown: bool,
    pub power_order: Vec<crate::power_view::Widget>,
    pub top: bool,
    pub(crate) tabs: Vec<crate::Page>,
    pub exe_names: bool,
    pub service_columns: Vec<String>,
    pub startup_columns: Vec<String>,
    pub hidden_widgets: Vec<Metric>,
    pub process_columns: Vec<String>,
    pub column_widths: [Vec<f32>; 3],
    pub order: Vec<Metric>,
    pub gpu_ids: Vec<String>,
    pub step: u8,
    pub retention: Retention,
    pub focused: bool,
    pub selected: Metric,
    pub range: usize,
    pub escape: bool,
    pub custom: Option<u8>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            auto_updates: true,
            internet_tab_added: true,
            power: Default::default(),
            hidden_panels: vec![],
            internet_order: crate::power_view::Widget::INTERNET.to_vec(),
            hidden_adapters: vec![],
            rate_bits: false,
            app_limit: 0,
            show_breakdown: true,
            power_order: crate::power_view::Widget::ALL.to_vec(),
            top: false,
            tabs: crate::TABS.to_vec(),
            exe_names: false,
            service_columns: vec![],
            startup_columns: vec![],
            hidden_widgets: vec![],
            process_columns: Vec::new(),
            column_widths: Default::default(),
            order: ALL.to_vec(),
            gpu_ids: Vec::new(),
            step: 2,
            retention: Retention::default(),
            focused: false,
            selected: Metric::Cpu,
            range: 0,
            escape: false,
            custom: None,
        }
    }
}
use crate::{Page, power_view::Widget};
impl Preferences {
    pub fn panel_order(&self, page: Page) -> &[Widget] {
        if page == Page::Internet {
            &self.internet_order
        } else {
            &self.power_order
        }
    }
    pub fn panel_order_mut(&mut self, page: Page) -> &mut Vec<Widget> {
        if page == Page::Internet {
            &mut self.internet_order
        } else {
            &mut self.power_order
        }
    }
    pub fn reset_panels(&mut self, page: Page) {
        let defaults = if page == Page::Internet {
            &Widget::INTERNET[..]
        } else {
            &Widget::ALL[..]
        };
        *self.panel_order_mut(page) = defaults.to_vec();
        self.hidden_panels.retain(|w| !defaults.contains(w));
    }
    pub fn visible_count(&self, page: Page) -> usize {
        self.panel_order(page)
            .iter()
            .filter(|w| !self.hidden_panels.contains(w))
            .count()
    }

    pub fn read(dir: &Path) -> Self {
        let mut prefs: Self = fs::read(dir.join("settings.json"))
            .ok()
            .and_then(|b| {
                let mut value: serde_json::Value = serde_json::from_slice(&b).ok()?;
                // v0.1 used a single GPU field. Keep the saved widget slot.
                let upgrade = |item: &mut serde_json::Value| {
                    if item == "Gpu" {
                        *item = serde_json::json!({"Gpu":0});
                    }
                };
                if let Some(items) = value.get_mut("order").and_then(|v| v.as_array_mut()) {
                    items.iter_mut().for_each(upgrade);
                }
                if let Some(selected) = value.get_mut("selected") {
                    upgrade(selected);
                }
                if value.get("power").is_none() {
                    if let Some(tabs) = value.get_mut("tabs").and_then(|v| v.as_array_mut()) {
                        tabs.push(serde_json::json!("Power"));
                    }
                }
                if value.get("internet_tab_added").is_none()
                    && let Some(tabs) = value.get_mut("tabs").and_then(|v| v.as_array_mut())
                    && !tabs.contains(&serde_json::json!("Internet"))
                {
                    tabs.push(serde_json::json!("Internet"));
                }
                serde_json::from_value(value).ok()
            })
            .unwrap_or_default();
        if prefs.tabs.is_empty()
            || prefs
                .tabs
                .iter()
                .enumerate()
                .any(|(i, t)| !crate::TABS.contains(t) || prefs.tabs[..i].contains(t))
        {
            prefs.tabs = crate::TABS.to_vec();
        }
        if prefs.range >= RANGES.len() {
            prefs.range = 0
        }
        if !SPEEDS.iter().any(|&(step, _)| step == prefs.step) {
            prefs.step = 2;
        }
        let valid = |m: &Metric| match m {
            Metric::Vram(_) => false,
            Metric::Gpu(i) => *i < 64,
            _ => true,
        };
        if ![Metric::Cpu, Metric::Ram, Metric::Disk, Metric::Network]
            .iter()
            .all(|m| prefs.order.contains(m))
            || prefs.order.len() > 68
            || prefs
                .order
                .iter()
                .enumerate()
                .any(|(i, m)| !valid(m) || prefs.order[..i].contains(m))
        {
            prefs.order = ALL.to_vec();
        }
        if !prefs.order.contains(&prefs.selected) {
            prefs.selected = Metric::Cpu;
        }
        prefs.power.validate();
        if prefs.power_order.len() != crate::power_view::Widget::ALL.len()
            || crate::power_view::Widget::ALL
                .iter()
                .any(|widget| !prefs.power_order.contains(widget))
        {
            prefs.power_order = crate::power_view::Widget::ALL.to_vec();
        }
        if prefs.internet_order.len() != Widget::INTERNET.len()
            || Widget::INTERNET
                .iter()
                .any(|w| !prefs.internet_order.contains(w))
        {
            prefs.internet_order = Widget::INTERNET.to_vec();
        }
        for page in [Page::Internet, Page::Power] {
            if prefs.visible_count(page) == 0 {
                prefs.reset_panels(page);
            }
        }
        prefs.validate_widgets();
        prefs.custom = prefs
            .custom
            .filter(|v| v.is_ascii_uppercase() || v.is_ascii_digit());
        prefs
    }
    pub fn widgets(&self) -> impl Iterator<Item = Metric> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|m| !self.hidden_widgets.contains(m))
    }
    pub fn validate_widgets(&mut self) {
        self.hidden_widgets.retain(|m| self.order.contains(m));
        if self.widgets().next().is_none() {
            self.hidden_widgets.clear();
        }
        if self.hidden_widgets.contains(&self.selected) {
            let first = self.widgets().next().unwrap();
            self.selected = first;
        }
    }
    pub fn sync_adapters(&mut self, adapters: &[Adapter]) {
        if self
            .gpu_ids
            .iter()
            .map(String::as_str)
            .eq(adapters.iter().map(|g| g.id.as_str()))
            && self.order.len() == 4 + adapters.len()
            && (0..adapters.len()).all(|i| self.order.contains(&Metric::Gpu(i)))
        {
            return;
        }
        let remap = |m: Metric| match m {
            Metric::Gpu(i) if !self.gpu_ids.is_empty() => {
                let id = self.gpu_ids.get(i)?;
                adapters.iter().position(|g| &g.id == id).map(Metric::Gpu)
            }
            Metric::Gpu(i) if i >= adapters.len() => None,
            _ => Some(m),
        };
        self.hidden_widgets = self
            .hidden_widgets
            .iter()
            .copied()
            .filter_map(remap)
            .collect();
        self.selected = remap(self.selected).unwrap_or(Metric::Cpu);
        let mut order: Vec<_> = self.order.iter().copied().filter_map(remap).collect();
        for i in 0..adapters.len() {
            if !order.contains(&Metric::Gpu(i)) {
                let pos = order
                    .iter()
                    .rposition(|m| matches!(m, Metric::Gpu(_)))
                    .unwrap_or(0)
                    + 1;
                order.insert(pos, Metric::Gpu(i));
            }
        }
        self.order = order;
        self.validate_widgets();
        self.gpu_ids = adapters.iter().map(|g| g.id.clone()).collect();
    }
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join("settings.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, dir.join("settings.json"))
    }
}

fn setting(
    p: Palette,
    glyph: &'static str,
    title: &'static str,
    sub: &'static str,
    control: impl IntoElement,
) -> Div {
    row()
        .w_full()
        .gap(px(14.))
        .py(px(12.))
        .px(px(18.))
        .min_h(px(59.))
        .flex_shrink_0()
        .child(icon(glyph, 17., p.muted))
        .child(
            col()
                .flex_1()
                .gap(px(4.))
                .child(label(title, 14., p.text))
                .when(!sub.is_empty(), |el| {
                    el.child(div().text_size(px(12.)).text_color(p.muted).child(sub))
                }),
        )
        .child(control)
}
fn block(p: Palette) -> Div {
    col()
        .bg(p.card)
        .border_1()
        .border_color(p.edge)
        .rounded(px(8.))
        .overflow_hidden()
}
pub(crate) fn switch(id: impl Into<ElementId>, on: bool, p: Palette) -> Stateful<Div> {
    row()
        .id(id)
        .flex_shrink_0()
        .cursor_pointer()
        .w(px(40.))
        .h(px(21.))
        .px(px(4.))
        .rounded_full()
        .bg(if on { p.accent } else { p.dim.alpha(0.55) })
        .hover(move |el| {
            el.bg(if on {
                p.accent.alpha(0.85)
            } else {
                p.dim.alpha(0.8)
            })
        })
        .when(on, |el| el.justify_end())
        .when(!on, |el| el.justify_start())
        .child(
            div()
                .size(px(13.))
                .rounded_full()
                .bg(if on { p.base } else { p.text }),
        )
}

impl TaskE {
    fn update_monitor(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
        if self
            .control
            .send(crate::monitor::Request::Config(
                self.prefs.step,
                self.prefs.retention,
            ))
            .is_err()
        {
            self.save_error = true;
        }
    }

    fn history_control(&self, memory: bool, p: Palette, cx: &Context<Self>) -> Div {
        let (id, icon, title, sub, enabled) = if memory {
            (
                "memory-history",
                "ram",
                "Save memory history",
                "RAM and GPU memory",
                self.prefs.retention.memory,
            )
        } else {
            (
                "usage-history",
                "monitor",
                "Save usage history",
                "CPU, GPU, disk and network",
                self.prefs.retention.usage,
            )
        };
        setting(
            p,
            icon,
            title,
            sub,
            switch(id, enabled, p).on_click(cx.listener(move |app, _, _, cx| {
                let keep = &mut app.prefs.retention;
                if memory {
                    keep.memory = !keep.memory;
                } else {
                    keep.usage = !keep.usage;
                }
                app.update_monitor(cx);
            })),
        )
    }

    fn apply_shortcuts(&mut self, escape: bool, custom: Option<u8>, cx: &mut Context<Self>) {
        self.recording = false;
        match shortcut::apply(escape, custom) {
            Ok(()) => {
                self.prefs.escape = escape;
                self.prefs.custom = custom;
                self.shortcut_error = None;
                self.save(cx);
            }
            Err(error) => {
                self.shortcut_error = Some(error);
                cx.notify();
            }
        }
    }

    pub fn record_shortcut(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        if key.key == "escape" {
            self.recording = false;
            cx.notify();
        } else if key.key.len() == 1 && key.key.as_bytes()[0].is_ascii_alphanumeric() {
            self.apply_shortcuts(
                self.prefs.escape,
                Some(key.key.as_bytes()[0].to_ascii_uppercase()),
                cx,
            );
        }
    }

    pub fn settings_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let section = self.settings_section;
        let nav = col()
            .h_full()
            .w(px(164.))
            .flex_shrink_0()
            .p(px(8.))
            .gap(px(3.))
            .border_r_1()
            .border_color(p.edge)
            .children(
                [
                    (Section::General, "General", "sliders"),
                    (Section::Integration, "Integration", "plug"),
                    (Section::Power, "Power", "bolt"),
                    (Section::Internet, "Internet", "network"),
                    (Section::Services, "Services", "services"),
                    (Section::Updates, "Updates", "refresh"),
                ]
                .map(|(value, title, glyph)| {
                    let active = value == section;
                    button(title, p)
                        .h(px(33.))
                        .px(px(10.))
                        .justify_start()
                        .gap(px(10.))
                        .when(active, |el| el.bg(p.active))
                        .child(icon(glyph, 15., if active { p.text } else { p.muted }))
                        .child(label(title, 13., if active { p.text } else { p.muted }))
                        .when(value == Section::Updates && self.updates.available(), |el| {
                            el.child(stretch()).child(dot(p.accent))
                        })
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.settings_section = value;
                            if value == Section::Updates {
                                app.updates.dismiss();
                            }
                            if value == Section::Services {
                                app.refresh_monitors(cx);
                            }
                            if value == Section::Integration {
                                app.refresh_autostart();
                            }
                            app.cancel_power_edit();
                            app.recording = false;
                            cx.notify();
                        }))
                }),
            );
        let heading = match section {
            Section::General => "General",
            Section::Integration => "Integration",
            Section::Power => "Power",
            Section::Internet => "Internet",
            Section::Services => "Services",
            Section::Updates => "Updates",
        };
        let content = col()
            .w_full()
            .max_w(px(852.))
            .gap(px(12.))
            .child(semibold(heading, 23., p.text).mb(px(10.)));
        let content = if section == Section::Updates {
            content.child(self.update_settings(p, cx))
                .child(block(p).child(setting(
                    p, "clock", "Check automatically",
                    "Check GitHub at startup and every 6 hours while TaskE is open.",
                    switch("auto-updates", self.prefs.auto_updates, p)
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.prefs.auto_updates = !app.prefs.auto_updates;
                            app.save(cx);
                            if app.prefs.auto_updates {
                                app.check_updates(cx);
                            }
                        })),
                )))
        } else if section == Section::Services {
            content.child(self.monitor_settings(p, cx))
        } else if section == Section::Power {
            content.child(self.power_settings(p, cx))
        } else if section == Section::Internet {
            let mode = self
                .dashboard
                .state
                .as_ref()
                .and_then(|s| s.lock().ok())
                .map(|s| s.internet.source())
                .unwrap_or("Waiting");

            content.child(
                col()
                    .bg(p.card)
                    .rounded(px(8.))
                    .child(setting(
                        p,
                        "network",
                        "Network service",
                        "The service saves app and adapter totals even when TaskE is closed.",
                        semibold(mode, 13., p.accent),
                    ))
                    .child(setting(
                        p,
                        "network",
                        "Rates in bits per second",
                        "Show Mbps instead of bytes per second.",
                        switch("bits", self.prefs.rate_bits, p).on_click(cx.listener(
                            |app, _, _, cx| {
                                app.prefs.rate_bits = !app.prefs.rate_bits;
                                app.save(cx);
                            },
                        )),
                    ))
                    .child(setting(
                        p,
                        "network",
                        "App breakdown",
                        "Show adapter and unassigned totals under each app.",
                        switch("breakdown", self.prefs.show_breakdown, p).on_click(cx.listener(
                            |app, _, _, cx| {
                                app.prefs.show_breakdown = !app.prefs.show_breakdown;
                                app.save(cx);
                            },
                        )),
                    ))
                    .child(setting(
                        p,
                        "network",
                        "Top apps",
                        "Number of apps shown in the ranking.",
                        segments(p).children(
                            [(5, "5"), (10, "10"), (20, "20"), (0, "All")]
                                .into_iter()
                                .map(|(n, title)| {
                                    segment(("limit", n), self.prefs.app_limit == n, p)
                                        .child(title)
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            app.prefs.app_limit = n;
                                            app.save(cx);
                                        }))
                                }),
                        ),
                    ))
                    .child(setting(
                        p,
                        "network",
                        "Hidden adapters",
                        "Restore all adapter filters without changing history.",
                        button("restore-adapters", p)
                            .px(px(12.))
                            .h(px(30.))
                            .bg(p.pane)
                            .child(format!("Restore ({})", self.prefs.hidden_adapters.len()))
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.prefs.hidden_adapters.clear();
                                app.save(cx);
                            })),
                    )),
            )
        } else if section == Section::Integration {
            let custom = self.prefs.custom;
            let shortcut = if self.recording {
                "Ctrl + Alt + …".into()
            } else if let Some(key) = custom {
                format!("Ctrl + Alt + {}", key as char)
            } else {
                "Set shortcut".into()
            };
            let control = row()
                .gap(px(4.))
                .child(
                    button("capture", p)
                        .px(px(12.))
                        .min_w(px(112.))
                        .h(px(30.))
                        .border_1()
                        .border_color(if self.recording { p.accent } else { p.edge })
                        .bg(p.pane)
                        .child(label(shortcut, 12., p.text))
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.recording = !app.recording;
                            cx.notify();
                        })),
                )
                .when(custom.is_some(), |el| {
                    el.child(
                        button("clear", p)
                            .size(px(30.))
                            .child(icon("close", 14., p.muted))
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.apply_shortcuts(app.prefs.escape, None, cx)
                            })),
                    )
                });
            content
                .child(semibold("Autostart", 13., p.muted))
                .child(block(p).child(setting(
                    p,
                    "power",
                    "Start TaskE with Windows",
                    "Open TaskE when you sign in. Background services have separate settings.",
                    switch("start-with-windows", self.start_with_windows, p)
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.recording = false;
                            app.toggle_autostart(cx);
                        })),
                )))
                .when_some(self.autostart_error.clone(), |el, error| {
                    el.child(div().text_size(px(12.)).text_color(p.alert).child(error))
                })
                .child(semibold("Shortcuts", 13., p.muted).mt(px(12.)))
                .child(block(p)
                    .child(setting(p,"monitor","Open TaskE with Ctrl + Shift + Esc","Use TaskE instead of Task Manager for this shortcut.",
                        switch("escape",self.prefs.escape,p).on_click(cx.listener(|app,_,_,cx|app.apply_shortcuts(!app.prefs.escape,app.prefs.custom,cx)))))
                    .child(div().h(px(1.)).bg(p.edge))
                    .child(setting(p,"keyboard","Custom shortcut",if self.recording{"Press a letter or digit. Esc cancels."}else{"Ctrl + Alt and a letter or digit."},control)))
                .child(div().text_size(px(12.)).text_color(p.muted).child("When enabled, a shortcut helper stays open until sign-out. Monitoring stops when you close TaskE."))
                .when_some(self.shortcut_error.clone(),|el,error|el.child(div().text_size(px(12.)).text_color(p.alert).child(error)))
        } else {
            let dark = self.prefs.theme == Theme::Dark;
            let theme = segments(p).children(
                [
                    (Theme::Light, "Light", "sun"),
                    (Theme::Dark, "Dark", "moon"),
                ]
                .map(|(value, title, glyph)| {
                    let active = self.prefs.theme == value;
                    segment(title, active, p)
                        .child(icon(glyph, 14., if active { p.accent } else { p.muted }))
                        .child(title)
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.prefs.theme = value;
                            app.save(cx);
                        }))
                }),
            );
            let position =
                segments(p).children([(false, "Left"), (true, "Top")].map(|(value, title)| {
                    segment(title, self.prefs.top == value, p)
                        .min_w(px(65.))
                        .child(title)
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.prefs.top = value;
                            app.save(cx);
                        }))
                }));
            let group_names = segments(p).children(
                [(false, "App names"), (true, ".exe names")].map(|(value, title)| {
                    segment(title, self.prefs.exe_names == value, p)
                        .child(title)
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if app.prefs.exe_names != value {
                                app.prefs.exe_names = value;
                                app.refresh_group_names(cx);
                                app.save(cx);
                            }
                        }))
                }),
            );
            let speed = segments(p).children(SPEEDS.map(|(step, label)| {
                segment(("interval", step as usize), self.prefs.step == step, p)
                    .min_w(px(39.))
                    .child(label)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.prefs.step = step;
                        app.update_monitor(cx);
                    }))
            }));
            let folder = button("open-history", p)
                .border_1()
                .border_color(p.edge)
                .h(px(30.))
                .px(px(12.))
                .child(icon("folder", 15., p.muted))
                .child("Open folder")
                .on_click(cx.listener(|app, _, _, cx| cx.open_with_system(&app.dir)));
            content
                .child(semibold("Appearance", 13., p.muted))
                .child(
                    block(p)
                        .child(setting(
                            p,
                            if dark { "moon" } else { "sun" },
                            "Theme",
                            "",
                            theme,
                        ))
                        .child(div().h(px(1.)).bg(p.edge))
                        .child(setting(p, "panel", "Tab position", "", position))
                        .child(div().h(px(1.)).bg(p.edge))
                        .child(setting(p, "processes", "Process groups", "", group_names)),
                )
                .child(semibold("Resource monitor", 13., p.muted).mt(px(12.)))
                .child(
                    block(p)
                    .child(setting(p,"clock","Update speed","",speed))
                    .child(div().h(px(1.)).bg(p.edge))
                    .child(setting(
                        p,
                        "grid",
                        "Widget layout",
                        "In Edit mode, drag widgets or right-click to choose what to show.",
                        button("reset-layout", p).when(!self.editing,|el|el.opacity(0.45).cursor_default())
                            .border_1()
                            .border_color(p.edge)
                            .h(px(30.))
                            .px(px(12.))
                            .child("Reset")
                            .on_click(cx.listener(|app, _, _, cx| {
                                if !app.editing { return; }
                                app.prefs.hidden_widgets.clear();
                                app.prefs.order = ALL.to_vec();
                                app.prefs.sync_adapters(&app.dashboard.hardware.adapters);
                                app.prefs.selected = Metric::Cpu;
                                app.prefs.focused = false;
                                app.save(cx);
                            })),
                    )),
                )
                .child(row().mt(px(9.)).justify_between()
                    .child(semibold("History",13.,p.muted)).child(folder))
                .child(block(p)
                    .child(self.history_control(false,p,cx))
                    .child(div().h(px(1.)).bg(p.edge))
                    .child(self.history_control(true,p,cx)))
                .child(div().text_size(px(12.)).text_color(p.muted)
                    .child("Turning a switch off clears up to 12 hours of saved history for that group. Graphs stay available until you close TaskE."))
                .when(self.dashboard.storage_error,|el|el.child(div().text_size(px(12.)).text_color(p.alert)
                    .child("Couldn’t update history on disk. Check access to the history folder.")))
        };
        row().size_full().child(nav).child(
            col()
                .id("settings-scroll")
                .h_full()
                .flex_1()
                .min_w_0()
                .overflow_y_scroll()
                .items_center()
                .p(px(28.))
                .child(content.flex_shrink_0()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn process_group_names_default_to_apps_and_persist_the_choice() {
        let mut prefs: Preferences = serde_json::from_str(r#"{"top":true}"#).unwrap();
        assert!(prefs.top && !prefs.exe_names);
        for value in [true, false] {
            prefs.exe_names = value;
            let bytes = serde_json::to_vec(&prefs).unwrap();
            let restored: Preferences = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(restored.exe_names, value);
        }
    }

    #[test]
    fn legacy_layout_and_preferences_survive_gpu_changes() {
        use Metric::*;
        let path = std::env::temp_dir().join(format!("taske-v1-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("settings.json"),br#"{"top":true,"order":["Gpu","Ram","Cpu","Disk","Network"],"selected":"Gpu","focused":true,"escape":true,"step":0}"#).unwrap();
        let card = |id: &str| Adapter {
            id: id.into(),
            ..Default::default()
        };
        let mut p = Preferences::read(&path);
        p.sync_adapters(&[card("a"), card("b")]);
        assert!(p.top && p.escape && p.focused && p.auto_updates);
        p.auto_updates = false;
        assert_eq!(p.step, 2);
        assert_eq!(p.order, [Gpu(0), Gpu(1), Ram, Cpu, Disk, Network]);
        p.retention.memory = false;
        p.step = 1;
        p.write(&path).unwrap();
        let mut p = Preferences::read(&path);
        assert!(p.retention.usage && !p.retention.memory && p.step == 1 && !p.auto_updates);
        p.sync_adapters(&[card("b"), card("a")]);
        assert_eq!(p.selected, Gpu(1));
        assert_eq!(p.order, [Gpu(1), Gpu(0), Ram, Cpu, Disk, Network]);
        p.sync_adapters(&[]);
        assert_eq!(p.order, [Ram, Cpu, Disk, Network]);
        assert_eq!(p.selected, Cpu);
        fs::remove_file(path.join("settings.json")).unwrap();
        fs::remove_dir(path).unwrap();
    }
    #[test]
    fn layout_roundtrip_and_validation() {
        let path = std::env::temp_dir().join(format!("taske-prefs-{}", std::process::id()));
        let mut p = Preferences {
            top: true,
            focused: true,
            range: 4,
            theme: Theme::Light,
            ..Default::default()
        };
        p.order.swap(0, 4);
        p.write(&path).unwrap();
        let q = Preferences::read(&path);
        assert!(
            q.top && q.focused && q.range == 4 && q.order == p.order && q.theme == Theme::Light
        );
        p.order[1] = p.order[0];
        p.range = 99;
        p.write(&path).unwrap();
        let r = Preferences::read(&path);
        assert_eq!(r.range, 0);
        assert_eq!(r.order, ALL);
        assert!(!r.escape && r.custom.is_none());
        let _ = fs::remove_file(path.join("settings.json"));
        let _ = fs::remove_dir(path);
    }
}
