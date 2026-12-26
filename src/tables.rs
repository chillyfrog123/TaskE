use crate::{
    Page, TaskE,
    inventory::{self, ServiceAction, Startup},
    metrics::Sample,
    monitor::Request,
    processes::{Metadata, Process, Usage, actions},
    ui::*,
};
use gpui::{prelude::*, *};
mod details;
mod groups;
mod layout;
mod process_list;
use groups::Groups;
use layout::Layout;
use process_list::PROCESSES;
use process_list::{process_header, process_row};
use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Column {
    Name,
    Pid,
    Detail,
    #[default]
    Status,
    Origin,
    Cpu,
    Ram,
    Gpu,
    Disk,
    Network,
    GpuMemory,
    Dedicated,
    Shared,
    Reads,
    Writes,
    Threads,
    Handles,
}

use Column::*;
const STARTUP: &[(Column, &str)] = &[
    (Name, "Name"),
    (Status, "Status"),
    (Origin, "Source"),
    (Detail, "Command"),
];
const SERVICES: &[(Column, &str)] = &[
    (Name, "Name"),
    (Status, "Status"),
    (Pid, "PID"),
    (Detail, "Description"),
    (Origin, "Group"),
];

#[derive(Clone, PartialEq)]
struct Entry {
    name: SharedString,
    detail: SharedString,
    origin: SharedString,
    status: &'static str,
    pid: u32,
    can_stop: bool,
    startup: Option<Arc<Startup>>,
    usage: Option<Usage>,
    meta: Metadata,
    group: Option<Arc<str>>,
}

impl Entry {
    fn active(&self) -> bool {
        matches!(self.status, "Running" | "Enabled")
    }

    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [
                self.name.as_ref(),
                self.detail.as_ref(),
                self.status,
                self.origin.as_ref(),
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(query))
            || self.group.is_none() && self.pid != 0 && self.pid.to_string().contains(query)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    Startup(bool),
    Service(ServiceAction),
    EndTask,
    EndGroup,
    ShowFile,
    CopyCommand,
}

use ServiceAction::{Restart, Start, Stop};

impl Command {
    fn details(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::EndGroup => ("End group", "end-task", "Ending"),
            Self::EndTask => ("End task", "end-task", "Ending"),
            Self::CopyCommand => ("Copy command", "copy", "Copying"),
            Self::ShowFile => ("Open file location", "folder", "Locating"),
            Self::Startup(true) => ("Enable", "power", "Enabling"),
            Self::Startup(false) => ("Disable", "power", "Disabling"),
            Self::Service(Start) => ("Start", "start", "Starting"),
            Self::Service(Stop) => ("Stop", "stop", "Stopping"),
            Self::Service(Restart) => ("Restart", "refresh", "Restarting"),
        }
    }

    fn available(self, entry: &Entry) -> bool {
        if let Some(usage) = entry.usage {
            return usage.created != 0
                && entry.pid > 4
                && match self {
                    Self::ShowFile => true,
                    Self::EndTask => {
                        entry.pid != std::process::id()
                            && !entry.name.eq_ignore_ascii_case("TaskE.exe")
                    }
                    _ => false,
                };
        }
        match (self, &entry.startup) {
            (Self::CopyCommand, Some(_)) => !entry.detail.is_empty(),
            (Self::Startup(enable), Some(s)) => s.can_toggle() && enable != s.enabled,
            (Self::Service(Start), None) => entry.status == "Stopped",
            (Self::Service(Stop | Restart), None) => entry.status == "Running" && entry.can_stop,
            _ => false,
        }
    }

    fn run(self, entry: &Entry) -> Result<Option<std::path::PathBuf>, String> {
        if let Some(usage) = entry.usage {
            return match self {
                Self::EndTask => actions::end(entry.pid, usage.created).map(|_| None),
                Self::ShowFile => actions::reveal(entry.pid, usage.created).map(Some),
                _ => Err("This action is unavailable.".into()),
            };
        }
        match (self, &entry.startup) {
            (Self::Startup(enable), Some(s)) => inventory::set_startup(s, enable),
            (Self::Service(action), None) => inventory::control_service(&entry.name, action),
            _ => Err("This action is unavailable.".into()),
        }
        .map(|_| None)
    }
}

// Keep a snapshot of the exact target. Neither a refresh nor a sort can
// redirect a command to a different entry under the pointer.
struct RowMenu {
    entry: Entry,
    at: Point<Pixels>,
    selected: Option<Command>,
}

impl RowMenu {
    fn commands(&self) -> &'static [Command] {
        match &self.entry.startup {
            Some(s) if !s.can_toggle() => &[Command::CopyCommand],
            Some(s) if s.enabled => &[Command::Startup(false), Command::CopyCommand],
            Some(_) => &[Command::Startup(true), Command::CopyCommand],
            None => &[
                Command::Service(Start),
                Command::Service(Stop),
                Command::Service(Restart),
            ],
        }
    }

    fn cycle(&mut self, forward: bool) {
        let commands = self.commands();
        let mut i = commands
            .iter()
            .position(|&cmd| Some(cmd) == self.selected)
            .unwrap_or(if forward { commands.len() - 1 } else { 0 });
        let step = if forward { 1 } else { commands.len() - 1 };
        for _ in commands {
            i = (i + step) % commands.len();
            if commands[i].available(&self.entry) {
                self.selected = Some(commands[i]);
                return;
            }
        }
    }
}

fn snapshot(page: Page) -> Result<Vec<Entry>, String> {
    if page == Page::Services {
        let services = inventory::services();
        #[cfg(all(test, feature = "ui-tests"))]
        let services = services.or_else(crate::ui_tests::service_fixture);
        Ok(services?
            .into_iter()
            .map(|s| Entry {
                name: s.name.into(),
                pid: s.pid,
                can_stop: s.can_stop,
                detail: s.display.into(),
                status: s.status,
                origin: s.group.into(),
                startup: None,
                usage: None,
                meta: Metadata::default(),
                group: None,
            })
            .collect())
    } else {
        Ok(inventory::startups()?
            .into_iter()
            .map(|s| Entry {
                name: s.name.clone().into(),
                pid: 0,
                can_stop: false,
                detail: s.command.clone().into(),
                status: if s.enabled { "Enabled" } else { "Disabled" },
                origin: s.source.clone().into(),
                meta: Metadata {
                    path: crate::app_icons::startup_path(&s.command).map(Arc::new),
                    ..Default::default()
                },
                startup: Some(Arc::new(s)),
                usage: None,
                group: None,
            })
            .collect())
    }
}

#[derive(Default)]
struct Table {
    groups: Groups,
    matched: usize,
    rows: Vec<Entry>,
    order: Vec<usize>,
    query: String,
    sort: Column,
    sort_epoch: usize,
    sorted_at: Option<std::time::Instant>,
    column_epoch: u64,
    reverse: bool,
    pending: bool,
    revision: u64,
    busy: Option<String>,
    action_error: Option<String>,
    loaded: bool,
    error: Option<String>,
    horizontal: ScrollHandle,
    scroll: UniformListScrollHandle,
    drag: Rc<Cell<Option<Pixels>>>,
}

impl Table {
    fn arrow(&self, column: Column) -> Option<&'static str> {
        if self.sort != column {
            None
        } else if !self.reverse {
            Some("down")
        } else {
            Some("up")
        }
    }

    // Keep the original snapshot in OS order so an unchanged refresh costs
    // one equality test and never resets an in-progress search or scroll.
    fn receive(&mut self, data: Result<Vec<Entry>, String>) -> bool {
        self.pending = false;
        match data {
            Ok(rows)
                if self.loaded
                    && self.error.is_none()
                    && self.rows[..self.rows.len() - self.groups.count()] == rows =>
            {
                return false;
            }
            Err(error) if self.error.as_ref() == Some(&error) => return false,
            Ok(rows) => {
                self.error = None;
                self.rows = rows;
                self.groups.rebuild(&mut self.rows);
                self.reindex(false);
            }
            Err(error) => {
                self.error = Some(error);
                self.order.clear();
            }
        }
        self.loaded = true;
        true
    }

    fn reindex(&mut self, reset: bool) {
        let query = self.query.to_lowercase();
        let rows = &self.rows;
        self.order.clear();
        self.order
            .extend((0..rows.len()).filter(|&i| self.groups.matches(rows, i, &query)));
        // Stable ties stay alphabetical in both directions.
        self.order
            .sort_by_cached_key(|&i| rows[i].name.to_lowercase());
        match self.sort {
            Name if self.reverse => self.order.reverse(),
            Name => {}
            Pid => self.order.sort_by_key(|&i| {
                if self.reverse {
                    !rows[i].pid
                } else {
                    rows[i].pid
                }
            }),
            Status => self
                .order
                .sort_by_key(|&i| (rows[i].active() == self.reverse, rows[i].status)),
            Cpu | Ram | Gpu | Disk | Network | GpuMemory | Dedicated | Shared | Reads | Writes
            | Threads | Handles => {
                // Use raw measurements so e.g. 2 MB/s sorts ahead of 800 KB/s.
                // Keep unavailable readings last in both directions.
                self.order.sort_by(|&a, &b| {
                    let read = |i: usize| rows[i].usage.and_then(|v| self.sort.reading(v));
                    match (read(a), read(b)) {
                        (Some(a), Some(b)) if self.reverse => a.total_cmp(&b),
                        (Some(a), Some(b)) => b.total_cmp(&a),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
            Detail | Origin => {
                let key = |i: usize| {
                    if self.sort == Detail {
                        rows[i].detail.to_lowercase()
                    } else {
                        rows[i].origin.to_lowercase()
                    }
                };
                if self.reverse {
                    self.order
                        .sort_by_cached_key(|&i| std::cmp::Reverse(key(i)));
                } else {
                    self.order.sort_by_cached_key(|&i| key(i));
                }
            }
        }
        self.matched = self
            .order
            .iter()
            .filter(|&&i| rows[i].group.is_none())
            .count();
        self.groups.flatten(rows, &mut self.order);
        if reset {
            self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
    }

    fn sort_by(&mut self, column: Column) {
        self.reverse = self.sort == column && !self.reverse;
        self.sort = column;
        self.sort_epoch += 1;
        self.sorted_at = Some(std::time::Instant::now());
        self.reindex(true);
    }
}

pub struct Tables {
    processes: Table,
    totals: Option<Sample>,
    startup: Table,
    services: Table,
    picker: Option<Point<Pixels>>,
    menu: Option<RowMenu>,
    details: Option<details::ProcessDetails>,
    resize: Option<layout::Resize>,
    copied: Option<SharedString>,
    feedback: Option<Task<()>>,
}

impl Default for Tables {
    fn default() -> Self {
        Self {
            processes: Table {
                sort: Cpu,
                ..Table::default()
            },
            startup: Table::default(),
            services: Table::default(),
            picker: None,
            menu: None,
            details: None,
            resize: None,
            copied: None,
            feedback: None,
            totals: None,
        }
    }
}

impl Tables {
    pub fn set_totals(&mut self, totals: Option<Sample>) {
        self.totals = totals;
    }
    pub fn receive_processes(&mut self, data: Result<Vec<Process>, String>) {
        self.processes.receive(data.map(|rows| {
            rows.into_iter()
                .map(|row| Entry {
                    name: row.name.into(),
                    pid: row.pid,
                    detail: SharedString::default(),
                    origin: SharedString::default(),
                    status: "",
                    can_stop: false,
                    startup: None,
                    usage: Some(row.usage),
                    meta: row.meta,
                    group: None,
                })
                .collect()
        }));
    }
    #[cfg(all(test, feature = "ui-tests"))]
    pub fn process_sort(&self) -> (&'static str, &'static str) {
        let column = self.processes.sort;
        (
            PROCESSES.iter().find(|(c, _)| *c == column).unwrap().1,
            self.processes.arrow(column).unwrap(),
        )
    }

    pub fn details_open(&self) -> bool {
        self.details.is_some()
    }
    pub fn close_details(&mut self) {
        self.details = None;
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub fn first_group_name(&self) -> Option<&str> {
        self.processes
            .rows
            .iter()
            .find(|row| row.group.is_some())
            .map(|row| row.name.as_ref())
    }

    #[cfg(all(test, feature = "ui-tests"))]
    pub fn visible_process_rows(&self) -> usize {
        self.processes.order.len()
    }

    pub fn open_picker(&mut self, at: Point<Pixels>) {
        self.dismiss_menu();
        self.picker = Some(at);
    }
    pub fn dismiss_menu(&mut self) {
        self.picker = None;
        self.menu = None;
    }

    pub fn menu_open(&self) -> bool {
        self.picker.is_some() || self.menu.is_some()
    }

    fn get(&self, page: Page) -> &Table {
        if page == Page::Processes {
            &self.processes
        } else if page == Page::Services {
            &self.services
        } else {
            &self.startup
        }
    }

    fn get_mut(&mut self, page: Page) -> &mut Table {
        if page == Page::Processes {
            &mut self.processes
        } else if page == Page::Services {
            &mut self.services
        } else {
            &mut self.startup
        }
    }
}

impl TaskE {
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.tables.menu_open() {
            self.refresh_table(self.page, cx);
        }
    }

    fn refresh_table(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::Processes {
            if self.page == page && self.control.send(Request::Processes(true)).is_err() {
                self.tables
                    .receive_processes(Err("Process sampling is unavailable.".into()));
                cx.notify();
            }
            return;
        }
        if !matches!(page, Page::Services | Page::Autostart) {
            return;
        }
        let table = self.tables.get_mut(page);
        if table.pending || table.busy.is_some() {
            return;
        }
        table.pending = true;
        let revision = table.revision;
        let task = cx
            .background_executor()
            .spawn(async move { snapshot(page) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |app, cx| {
                let table = app.tables.get_mut(page);
                if table.revision == revision && table.receive(result) && app.page == page {
                    if let Some(menu) = &app.tables.menu
                        && !app.tables.get(page).rows.contains(&menu.entry)
                    {
                        app.tables.dismiss_menu();
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn copy_command(&mut self, value: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
        self.tables.copied = Some(value);
        self.tables.feedback = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1300))
                .await;
            this.update(cx, |app, cx| {
                app.tables.copied = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn perform(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(menu) = self.tables.menu.take() else {
            return;
        };
        let page = self.page;
        let table = self.tables.get_mut(page);
        let entry = menu.entry;
        cx.notify();
        if table.busy.is_some() || !command.available(&entry) {
            return;
        }
        if command == Command::CopyCommand {
            self.copy_command(entry.detail, cx);
            return;
        }
        // Invalidate any snapshot requested before this operation. A fresh
        // one follows even a failure, as a restart can stop halfway through.
        table.revision += 1;
        table.pending = false;
        table.action_error = None;
        let name = entry.name.clone();
        table.busy = Some(format!("{} {name}…", command.details().2));
        let task = cx
            .background_executor()
            .spawn(async move { command.run(&entry) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |app, cx| {
                let table = app.tables.get_mut(page);
                table.busy = None;
                match result {
                    Ok(Some(path)) => cx.reveal_path(&path),
                    Ok(None) => {}
                    Err(message) => table.action_error = Some(format!("{name} · {message}")),
                }
                app.refresh_table(page, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn table_menu(&self, window: &Window, p: Palette, cx: &Context<Self>) -> Option<Anchored> {
        if let Some(at) = self.tables.picker {
            return Some(self.column_picker(at, window, p, cx));
        }
        let menu = self.tables.menu.as_ref()?;
        let managed = menu.entry.startup.as_ref().is_some_and(|s| !s.can_toggle());
        let panel = col()
            .id("row-menu")
            .occlude()
            .w(px(208.))
            .p(px(5.))
            .rounded(px(9.))
            .shadow_lg()
            .border_1()
            .border_color(p.edge)
            .bg(p.card)
            .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                app.tables.dismiss_menu();
                cx.notify();
            }))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        semibold(menu.entry.name.clone(), 12., p.muted)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .mx(px(9.))
                    .my(px(6.))
                    .truncate(),
            )
            .child(div().h(px(1.)).bg(p.edge).mx(px(5.)).mb(px(4.)))
            .when(managed, |el| {
                el.child(
                    label("Managed by Windows", 12., p.muted)
                        .mx(px(9.))
                        .my(px(6.)),
                )
            })
            .children(menu.commands().iter().map(|&cmd| {
                let (title, glyph, _) = cmd.details();
                let enabled = cmd.available(&menu.entry);
                let selected = Some(cmd) == menu.selected;
                row()
                    .id(title)
                    .w_full()
                    .h(px(32.))
                    .gap(px(10.))
                    .px(px(9.))
                    .rounded(px(5.))
                    .when(selected, |el| el.bg(p.active))
                    .when(enabled, |el| {
                        el.cursor_pointer()
                            .hover(move |el| el.bg(p.active))
                            .on_click(cx.listener(move |app, _, _, cx| app.perform(cmd, cx)))
                    })
                    .when(!enabled, |el| el.opacity(0.42))
                    .child(icon(glyph, 15., p.muted))
                    .child(label(title, 13., p.text))
            }));
        let bounds = self
            .tables
            .get(self.page)
            .scroll
            .0
            .borrow()
            .base_handle
            .bounds();
        let right = menu.at.x + px(218.) > bounds.right().min(window.viewport_size().width);
        let bottom = menu.at.y
            + px(54. + if managed { 30. } else { 0. } + 32. * menu.commands().len() as f32)
            > bounds.bottom().min(window.viewport_size().height);
        let anchor = match (right, bottom) {
            (true, true) => Anchor::BottomRight,
            (true, false) => Anchor::TopRight,
            (false, true) => Anchor::BottomLeft,
            (false, false) => Anchor::TopLeft,
        };
        Some(
            anchored()
                .anchor(anchor)
                .position(
                    menu.at
                        + point(
                            px(if right { -2. } else { 2. }),
                            px(if bottom { -2. } else { 2. }),
                        ),
                )
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
    }

    pub fn table_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        if !matches!(
            self.page,
            Page::Services | Page::Autostart | Page::Processes
        ) {
            return;
        }
        if self.tables.picker.take().is_some() {
            cx.notify();
            return;
        }
        if let Some(menu) = self.tables.menu.as_mut() {
            match key.key.as_str() {
                "up" | "down" => menu.cycle(key.key == "down"),
                "enter" => {
                    if let Some(cmd) = menu.selected {
                        self.perform(cmd, cx);
                    }
                }
                _ => self.tables.dismiss_menu(),
            }
            cx.notify();
            return;
        }
        if key.key == "f5" {
            self.refresh(cx);
            return;
        }
        let table = self.tables.get_mut(self.page);
        let mods = key.modifiers;
        if mods.platform || mods.alt {
            return;
        }
        match (mods.control, key.key.as_str()) {
            (_, "escape") | (true, "backspace") => table.query.clear(),
            (false, "backspace") => {
                table.query.pop();
            }
            (true, "v") => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    table.query = text
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(100)
                        .collect();
                }
            }
            (_, "home" | "end" | "pageup" | "pagedown" | "up" | "down") => {
                let handle = table.scroll.0.borrow().base_handle.clone();
                let h = handle.bounds().size.height;
                let offset = handle.offset().y;
                let max = handle.max_offset().y.max(px(0.));
                let y = match key.key.as_str() {
                    "home" => px(0.),
                    "end" => -max,
                    "pageup" => offset + h,
                    "pagedown" => offset - h,
                    "up" => offset + px(34.),
                    _ => offset - px(34.),
                };
                handle.set_offset(point(px(0.), y.clamp(-max, px(0.))));
                cx.notify();
                return;
            }
            (false, _) if table.query.len() < 100 => {
                let c = key.key_char.as_deref().unwrap_or(if key.key == "space" {
                    " "
                } else {
                    &key.key
                });
                if c.chars().count() != 1 || c.chars().any(char::is_control) {
                    return;
                }
                table.query.push_str(c);
            }
            _ => return,
        }
        table.reindex(true);
        cx.notify();
    }

    pub fn table_view(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let page = self.page;
        let services = page == Page::Services;
        let table = self.tables.get(page);
        let processes = page == Page::Processes;

        let filtering = !table.query.is_empty();
        let total = table.rows.len() - table.groups.count();
        let count = if filtering {
            format!("{} / {total}", table.matched)
        } else {
            total.to_string()
        };
        let filter = row()
            .w(px(215.))
            .h(px(32.))
            .gap(px(8.))
            .px(px(10.))
            .rounded(px(7.))
            .bg(p.card)
            .border_1()
            .border_color(if filtering { p.accent } else { p.edge })
            .child(icon("search", 14., p.muted))
            .when_else(
                filtering,
                |el| {
                    el.child(
                        label(table.query.clone(), 13., p.text)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_start(),
                    )
                    .child(
                        button("clear-query", p)
                            .size(px(19.))
                            .child(icon("close", 13., p.muted))
                            .on_click(cx.listener(|app, _, _, cx| {
                                let table = app.tables.get_mut(app.page);
                                table.query.clear();
                                table.reindex(true);
                                cx.notify();
                            })),
                    )
                },
                |el| el.child(label("Type to filter", 13., p.dim)),
            );
        let title = row()
            .gap(px(10.))
            .flex_shrink_0()
            .child(semibold(page.details().0, 22., p.text))
            .when(table.loaded && table.error.is_none(), |el| {
                el.child(label(count, 13., p.muted))
            })
            .when_some(table.busy.clone(), |el, msg| {
                el.child(label(msg, 12., p.accent).max_w(px(235.)).truncate())
            })
            .child(stretch())
            .when(table.horizontal.max_offset().x > px(0.), |el| {
                el.children(
                    [("scroll-left", "‹", 180.), ("scroll-right", "›", -180.)].map(
                        |(id, text, step)| {
                            button(id, p)
                                .size(px(28.))
                                .child(label(text, 20., p.text))
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    let scroll = &app.tables.get(page).horizontal;
                                    scroll.set_offset(point(
                                        (scroll.offset().x + px(step))
                                            .clamp(-scroll.max_offset().x, px(0.)),
                                        px(0.),
                                    ));
                                    cx.notify();
                                }))
                        },
                    ),
                )
            })
            .child(filter)
            .child(
                button("refresh-table", p)
                    .size(px(32.))
                    .child(icon("refresh", 16., p.muted))
                    .on_click(cx.listener(|app, _, _, cx| app.refresh(cx))),
            );
        let layout = Layout::new(page, &self.prefs, table.column_epoch);
        let minimum = layout.minimum();
        let widths = Rc::new(std::cell::RefCell::new(Vec::new()));
        let measured = widths.clone();
        let header = row()
            .when(self.editing, |el| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|app, e: &MouseDownEvent, _, cx| {
                        app.tables.open_picker(e.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            })
            .h(px(if processes { 56. } else { 37. }))
            .flex_shrink_0()
            .pr(px(10.))
            .bg(p.card)
            .border_b_1()
            .border_color(p.edge)
            .on_children_prepainted(move |bounds, _, _| {
                *measured.borrow_mut() = bounds.iter().map(|b| f32::from(b.size.width)).collect();
            })
            .children(
                layout
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, &(column, name))| {
                        let selected = column == table.sort;
                        let base = layout.cell(i);
                        let cell = if processes {
                            process_header(base, column, name, table, self.tables.totals, p)
                        } else {
                            base.id(name)
                                .gap(px(5.))
                                .cursor_pointer()
                                .hover(move |el| el.bg(p.hover))
                                .child(semibold(name, 12., if selected { p.text } else { p.muted }))
                                .when_some(table.arrow(column), |el, arrow| {
                                    el.child(icon(arrow, 14., p.accent))
                                })
                        };
                        let cell = cell
                            .when(self.editing, |cell| {
                                cell.cursor_move()
                                    .on_drag(column, move |_, _, _, cx| {
                                        cx.new(|_| layout::DragHeader(name, p))
                                    })
                                    .drag_over::<Column>(move |el, _, _, _| {
                                        el.bg(p.accent.alpha(0.3))
                                    })
                                    .on_drop(cx.listener(move |app, source: &Column, _, cx| {
                                        app.move_column(*source, column, cx)
                                    }))
                            })
                            .relative()
                            .when(self.editing, |el| {
                                el.children(layout.divider(i, widths.clone(), p, cx))
                            })
                            .when(selected && table.sort_epoch != 0, |el| {
                                let reverse = table.reverse;
                                el.child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .h(px(2.))
                                        .bg(p.accent)
                                        .rounded_full()
                                        .when(reverse, |d| d.right_0())
                                        .when(!reverse, |d| d.left_0())
                                        .with_animation(
                                            ("sort-sweep", table.sort_epoch),
                                            Animation::new(std::time::Duration::from_millis(330)),
                                            |bar, t| {
                                                bar.w(relative(1. - (1. - t).powi(3)))
                                                    .opacity(1. - 0.65 * t * t)
                                            },
                                        ),
                                )
                            })
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.tables.get_mut(page).sort_by(column);
                                cx.notify();
                            }));
                        layout.moving(column, cell)
                    }),
            );
        let body = if table.order.is_empty() || table.error.is_some() {
            let message = table.error.as_deref().unwrap_or(if !table.loaded {
                "Loading…"
            } else if filtering {
                "No matches"
            } else {
                "No entries"
            });
            row()
                .size_full()
                .justify_center()
                .child(label(message.to_string(), 13., p.muted))
        } else {
            let list = uniform_list(
                if processes {
                    "process-list"
                } else if services {
                    "services-list"
                } else {
                    "startup-list"
                },
                table.order.len(),
                cx.processor(move |app, range: Range<usize>, window, cx| {
                    let table = app.tables.get(page);
                    let reverse = table.reverse;
                    let first = range.start;
                    let elapsed = table
                        .sorted_at
                        .map(|start| start.elapsed().as_secs_f32())
                        .filter(|&t| t < 0.29 && !cx.reduce_motion());
                    if elapsed.is_some() {
                        window.request_animation_frame();
                    }
                    range
                        .filter_map(|index| {
                            let table = app.tables.get(page);
                            let &i = table.order.get(index)?;
                            let entry = table.rows[i].clone();
                            let path = entry.meta.path.as_deref().map(|p| p.as_path());
                            let image = if services {
                                icon("settings", 14., p.lines[2]).into_any_element()
                            } else {
                                app.app_icon(path, 17., p, cx)
                            };
                            let active = app.tables.menu.as_ref().is_some_and(|m| m.entry == entry);
                            Some(
                                (if processes {
                                    process_row(
                                        &entry,
                                        i,
                                        &app.tables.processes,
                                        &layout,
                                        image,
                                        p,
                                        cx,
                                    )
                                } else {
                                    let copied = app.tables.copied.as_ref() == Some(&entry.detail);
                                    render_row(
                                        &entry,
                                        i,
                                        &layout.columns,
                                        &layout,
                                        image,
                                        copied,
                                        p,
                                        cx,
                                    )
                                })
                                .when_some(elapsed, |el, time| {
                                    let delay = (index - first).min(18) as f32 * 0.005;
                                    let remaining =
                                        (1. - ((time - delay) / 0.20).clamp(0., 1.)).powi(3);
                                    el.relative()
                                        .top(px(if reverse { -9. } else { 9. } * remaining))
                                        .opacity(1. - 0.38 * remaining)
                                })
                                .when(active, |el| el.bg(p.active))
                                .when(
                                    !app.tables.menu_open()
                                        && !app.tables.details_open()
                                        && app.tables.resize.is_none(),
                                    |el| {
                                        let tip = entry.clone();
                                        el.tooltip(move |_, cx| {
                                            cx.new(|_| RowTip(tip.clone(), p)).into()
                                        })
                                    },
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |app, e: &MouseDownEvent, _, cx| {
                                        if app.page == page && app.tables.get(page).busy.is_none() {
                                            if processes {
                                                let table = &app.tables.processes;
                                                let members = if let Some(key) = &entry.group {
                                                    table
                                                        .groups
                                                        .members(key)
                                                        .iter()
                                                        .map(|&j| table.rows[j].clone())
                                                        .collect()
                                                } else {
                                                    vec![entry.clone()]
                                                };
                                                app.show_process_details(
                                                    entry
                                                        .group
                                                        .as_ref()
                                                        .map(|_| entry.name.clone()),
                                                    members,
                                                    cx,
                                                );
                                                cx.stop_propagation();
                                                return;
                                            }
                                            app.tables.menu = Some(RowMenu {
                                                entry: entry.clone(),
                                                at: e.position,
                                                selected: None,
                                            });
                                            cx.notify();
                                            cx.stop_propagation();
                                        }
                                    }),
                                ),
                            )
                        })
                        .collect()
                }),
            )
            .size_full()
            .track_scroll(&table.scroll);
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(list)
                .child(scrollbar(table, p))
        };
        col()
            .size_full()
            .p(px(22.))
            .gap(px(16.))
            .when(self.tables.menu_open(), |el| {
                el.on_scroll(cx.listener(|app, _, _, cx| {
                    app.tables.dismiss_menu();
                    cx.notify();
                }))
            })
            .child(title)
            .when_some(table.action_error.clone(), |el, error| {
                el.child(
                    row()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .bg(p.card)
                        .border_1()
                        .border_color(p.edge)
                        .rounded(px(7.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(p.alert)
                                .child(error),
                        )
                        .child(
                            button("dismiss-action-error", p)
                                .size(px(22.))
                                .child(icon("close", 14., p.muted))
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.tables.get_mut(page).action_error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                col()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(9.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.edge)
                    .id("columns-scroll")
                    .track_scroll(&table.horizontal)
                    .overflow_x_scroll()
                    .child(
                        col()
                            .size_full()
                            .flex_shrink_0()
                            .min_w(px(minimum))
                            .child(header)
                            .child(body),
                    ),
            )
    }
}

fn render_row(
    entry: &Entry,
    i: usize,
    columns: &[(Column, &str)],
    layout: &Layout,
    image: AnyElement,
    copied: bool,
    p: Palette,
    cx: &Context<TaskE>,
) -> Stateful<Div> {
    let mut image = Some(image);
    row()
        .id(i)
        .h(px(34.))
        .w_full()
        .pr(px(10.))
        .hover(move |el| el.bg(p.hover))
        .children(columns.iter().enumerate().map(|(index, &(column, _))| {
            let value = match column {
                Name => entry.name.clone(),
                Detail => entry.detail.clone(),
                Origin => entry.origin.clone(),
                Status => entry.status.into(),
                Pid if entry.pid != 0 => entry.pid.to_string().into(),
                Pid => SharedString::default(),
                _ => unreachable!("Process column outside the process table"),
            };
            let color = if column == Name || column == Status && entry.active() {
                p.text
            } else {
                p.muted
            };
            let cell = layout
                .cell(index)
                .gap(px(8.))
                .when(column == Name, |el| el.children(image.take()))
                .when(column == Status, |el| {
                    el.child(dot(if entry.active() { p.green } else { p.dim }))
                })
                .child(label(value, 13., color).flex_1().min_w_0().truncate());
            let cell = if column == Detail && entry.startup.is_some() && !entry.detail.is_empty() {
                let command = entry.detail.clone();
                cell.id(("copy-command", i))
                    .cursor_pointer()
                    .hover(move |el| el.bg(p.active))
                    .child(icon(
                        if copied { "check" } else { "copy" },
                        15.,
                        if copied { p.green } else { p.muted },
                    ))
                    .on_click(
                        cx.listener(move |app, _, _, cx| app.copy_command(command.clone(), cx)),
                    )
                    .into_any_element()
            } else {
                cell.into_any_element()
            };
            layout.moving(column, cell)
        }))
}

struct RowTip(Entry, Palette);
impl Render for RowTip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let Self(entry, p) = self;
        let detail = if entry.group.is_some() && entry.name == entry.detail {
            "Click to expand or collapse".into()
        } else if entry.group.is_none() && entry.usage.is_some() {
            format!("PID {}", entry.pid).into()
        } else {
            entry.detail.clone()
        };

        // GPUI measures tooltips with min-content constraints. Resolve the
        // width first so the wrapped command contributes its full height.
        let fields = [
            (entry.name.clone(), 13., FontWeight::SEMIBOLD, p.text, 2),
            (detail, 12., FontWeight::NORMAL, p.muted, 10),
            (entry.origin.clone(), 12., FontWeight::NORMAL, p.dim, 2),
        ];
        let width = fields
            .iter()
            .filter(|(text, ..)| !text.is_empty())
            .map(|(text, size, weight, ..)| {
                let style = TextStyle {
                    font_family: "Segoe UI".into(),
                    font_weight: *weight,
                    ..window.text_style()
                };
                window
                    .text_system()
                    .layout_line(text.clone(), px(*size), &[style.to_run(text.len())], None)
                    .width
                    .ceil()
            })
            .max()
            .unwrap_or_default()
            .min(px(444.));

        col()
            .font_family("Segoe UI")
            .w(width + px(26.))
            .p(px(12.))
            .gap(px(5.))
            .rounded(px(7.))
            .border_1()
            .border_color(p.edge)
            .bg(p.card)
            .shadow_md()
            .children(
                fields
                    .into_iter()
                    .filter(|(text, ..)| !text.is_empty())
                    .map(|(text, size, weight, color, lines)| {
                        div()
                            .w(width)
                            .flex_shrink_0()
                            .text_size(px(size))
                            .font_weight(weight)
                            .text_color(color)
                            .line_height(px(18.))
                            .whitespace_normal()
                            .line_clamp(lines)
                            .text_ellipsis()
                            .child(text)
                    }),
            )
    }
}

fn scrollbar(table: &Table, p: Palette) -> impl IntoElement + use<> {
    let handle = table.scroll.0.borrow().base_handle.clone();
    let drag = table.drag.clone();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let height = bounds.size.height;
            let max = handle.max_offset().y;
            if max <= px(0.) || height <= px(30.) {
                return;
            }
            let thumb = (height * (height / (height + max))).max(px(30.));
            let travel = height - thumb;
            let top = bounds.top() + travel * (-handle.offset().y / max).clamp(0., 1.);
            window.paint_quad(
                fill(
                    Bounds::new(point(bounds.left() + px(2.), top), size(px(5.), thumb)),
                    p.dim.opacity(0.55),
                )
                .corner_radii(px(3.)),
            );
            let scroll = move |y: Pixels, grab: Pixels, window: &mut Window| {
                let fraction = ((y - bounds.top() - grab) / travel).clamp(0., 1.);
                handle.set_offset(point(px(0.), -max * fraction));
                window.refresh();
            };
            let down = drag.clone();
            let jump = scroll.clone();
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                if !phase.bubble() || e.button != MouseButton::Left || !bounds.contains(&e.position)
                {
                    return;
                }
                let y = e.position.y - top;
                let gap = if y >= px(0.) && y <= thumb {
                    y
                } else {
                    thumb * 0.5
                };
                down.set(Some(gap));
                jump(e.position.y, gap, window);
                cx.stop_propagation();
            });
            let moving = drag.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
                if phase.bubble()
                    && e.dragging()
                    && let Some(grab) = moving.get()
                {
                    scroll(e.position.y, grab, window);
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, _| drag.set(None));
        },
    )
    .absolute()
    .right_0()
    .top_0()
    .w(px(10.))
    .h_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn entries() -> Vec<Entry> {
        [
            ("beta", "Enabled", 20),
            ("Alpha", "Disabled", 3),
            ("gamma", "Enabled", 1),
        ]
        .into_iter()
        .map(|(name, status, pid)| Entry {
            name: name.into(),
            status,
            pid,
            can_stop: true,
            detail: "program.exe".into(),
            origin: "User".into(),
            startup: None,
            usage: None,
            meta: Metadata::default(),
            group: None,
        })
        .collect()
    }

    #[cfg(feature = "ui-tests")]
    #[test]
    #[ignore = "Requires Direct3D"]
    fn autostart_tooltip_wraps_before_source() {
        struct Preview(Entity<RowTip>, Rc<Cell<Pixels>>);
        impl Render for Preview {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let height = self.1.clone();
                col()
                    .size_full()
                    .items_start()
                    .p(px(12.))
                    .bg(rgb(0x101012))
                    .child(self.0.clone())
                    .on_children_prepainted(move |bounds, _, _| height.set(bounds[0].size.height))
            }
        }
        let height = Rc::new(Cell::new(px(0.)));
        let observed = height.clone();
        gpui_platform::application().run(move |cx| {
            let open = cx.open_window(WindowOptions {
                show: false,
                focus: false,
                titlebar: Some(TitlebarOptions { appears_transparent: true, ..Default::default() }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(500.), px(240.)), cx))),
                ..Default::default()
            }, move |_, cx| {
                let mut entry = entries().remove(0);
                entry.name = "KDE Connect".into();
                entry.detail = r"C:\Program Files\WindowsApps\KDEe.V.KDEConnect_26.802.6845.0_x64__7vt06qxq7ptv8\bin\kdeconnect-indicator.exe".into();
                entry.origin = "Packaged app".into();
                let tip = cx.new(|_| RowTip(entry, Theme::Dark.colors()));
                cx.new(|_| Preview(tip, observed))
            });
            cx.spawn(async move |cx| {
                let handle = open.await.unwrap();
                cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
                cx.update_window(handle.into(), |_, win, cx| {
                    win.refresh();
                    win.draw(cx).clear(cx);
                    std::fs::create_dir_all("target/ui").unwrap();
                    let image = win.render_to_image().unwrap();
                    assert!(image.width() >= 470);
                    image.save("target/ui/autostart-tooltip.png").unwrap();
                }).unwrap();
                cx.update(|cx| cx.quit());
            }).detach();
        });
        // Four lines minimum (title, two command lines, source) plus gaps and padding.
        assert!(
            height.get() >= px(4. * 18. + 10. + 26.),
            "{:?}",
            height.get()
        );
    }

    #[test]
    fn sort_by_name_status_and_pid() {
        let mut table = Table::default();
        table.receive(Ok(entries()));
        assert_eq!(table.order, [0, 2, 1]);
        assert_eq!(table.arrow(Status), Some("down"));
        table.sort_by(Name);
        assert_eq!(table.arrow(Name), Some("down"));
        assert_eq!(table.order, [1, 0, 2]);
        table.sort_by(Name);
        assert_eq!(table.order, [2, 0, 1]);
        table.sort_by(Status);
        assert_eq!(table.order, [0, 2, 1]);
        table.sort_by(Status);
        assert_eq!(table.order, [1, 0, 2]);
        assert_eq!(table.arrow(Status), Some("up"));
        table.sort_by(Pid);
        assert_eq!(table.order, [2, 1, 0]);
    }

    #[test]
    fn exactly_one_sort_arrow_follows_the_selected_column() {
        for headers in [STARTUP, SERVICES, PROCESSES] {
            let mut table = Table::default();
            for &(column, _) in headers {
                for expected in ["down", "up"] {
                    table.sort_by(column);
                    assert_eq!(table.arrow(column), Some(expected));
                    let visible: Vec<_> = headers
                        .iter()
                        .filter_map(|&(c, _)| table.arrow(c).map(|_| c))
                        .collect();
                    assert_eq!(visible.len(), 1);
                    assert!(visible[0] == table.sort);
                }
            }
        }
    }

    #[test]
    fn service_menu_skips_unavailable_commands_in_both_directions() {
        let mut menu = RowMenu {
            entry: entries().remove(0),
            at: Point::default(),
            selected: None,
        };
        menu.entry.status = "Running";
        assert!(!Command::Startup(true).available(&menu.entry));
        menu.cycle(true);
        assert_eq!(menu.selected, Some(Command::Service(Stop)));
        menu.cycle(true);
        assert_eq!(menu.selected, Some(Command::Service(Restart)));
        menu.cycle(true);
        assert_eq!(menu.selected, Some(Command::Service(Stop)));
        menu.cycle(false);
        assert_eq!(menu.selected, Some(Command::Service(Restart)));
        menu.entry.can_stop = false;
        assert!(!Command::Service(Restart).available(&menu.entry));
        assert!(!Command::Service(Stop).available(&menu.entry));
        menu.entry.status = "Stopped";
        menu.cycle(true);
        assert_eq!(menu.selected, Some(Command::Service(Start)));
        menu.cycle(false);
        assert_eq!(menu.selected, Some(Command::Service(Start)));
        menu.entry.status = "Starting";
        menu.selected = None;
        menu.cycle(false);
        assert_eq!(menu.selected, None);
    }

    #[test]
    fn running_services_first_by_default_and_after_refresh() {
        let mut table = Table::default();
        let mut data = entries();
        data[0].status = "Running";
        data[1].status = "Stopped";
        data[2].status = "Running";
        table.receive(Ok(data.clone()));
        assert_eq!(table.order, [0, 2, 1]);
        data[1].status = "Running";
        table.receive(Ok(data));
        assert_eq!(table.order, [1, 0, 2]);
    }

    #[test]
    fn unchanged_snapshot_does_not_invalidate_filter() {
        let mut table = Table {
            query: "ENAB".into(),
            ..Default::default()
        };
        assert!(table.receive(Ok(entries())));
        assert_eq!(table.order, [0, 2]);
        assert!(!table.receive(Ok(entries())));
        let mut changed = entries();
        changed[0].status = "Disabled";
        assert!(table.receive(Ok(changed)));
        assert_eq!(table.order, [2]);
    }
}
