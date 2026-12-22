use super::*;
use std::cell::RefCell;

// Reserve legible minimums. Only the space left over is redistributed as the
// window changes size, so widths from a large display also work on a laptop.
pub(super) struct Layout {
    epoch: u64,
    slot: usize,
    pub(super) columns: Vec<(Column, &'static str)>,
    mins: Rc<Vec<f32>>,
    weights: Vec<f32>,
}
impl Layout {
    pub(super) fn new(page: Page, prefs: &crate::Preferences, epoch: u64) -> Self {
        let slot = page.slot();
        let columns = prefs.visible_columns(page);
        let (mins, mut weights): (Vec<_>, Vec<_>) = columns
            .iter()
            .map(|&(c, _)| match (page, c) {
                (Page::Services, Name) => (100., 135.),
                (Page::Services, Status) => (96., 24.),
                (Page::Services, Pid) => (58., 21.),
                (Page::Services, Detail) => (103., 207.),
                (Page::Services, Origin) => (76., 130.),
                (Page::Autostart, Name) => (105., 139.),
                (Page::Autostart, Status) => (96., 24.),
                (Page::Autostart, Origin) => (85., 112.),
                (Page::Autostart, Detail) => (110., 275.),
                (Page::Processes, c) => match c {
                    Name => (115., 163.),
                    Pid => (55., 21.),
                    Cpu | Gpu => (56., 32.),
                    Ram => (73., 48.),
                    Disk => (81., 53.),
                    Network => (90., 59.),
                    Dedicated => (126., 24.),
                    GpuMemory | Shared => (115., 24.),
                    Reads | Writes => (97., 30.),
                    _ => (83., 18.),
                },
                _ => unreachable!(),
            })
            .unzip();
        let saved = &prefs.column_widths[slot];
        if saved.len() == mins.len()
            && saved.iter().all(|n| (0.0..=65536.).contains(n))
            && saved.iter().sum::<f32>() >= 1.
        {
            weights[..saved.len()].copy_from_slice(saved);
        }
        Self {
            epoch,
            slot,
            columns,
            mins: Rc::new(mins),
            weights,
        }
    }

    pub(super) fn moving(&self, column: Column, el: impl IntoElement) -> crate::motion::Slide {
        crate::motion::slide(
            ("column-motion", (self.slot << 8) | column as usize),
            self.epoch,
            el,
        )
    }
    pub(super) fn minimum(&self) -> f32 {
        self.mins.iter().sum::<f32>() + 10.
    }
    pub(super) fn cell(&self, i: usize) -> Div {
        let numeric = self.slot == 0 && self.columns[i].0 != Name;
        row()
            .h_full()
            .min_w_0()
            .flex_basis(px(self.mins[i]))
            .flex_grow(self.weights[i])
            .overflow_hidden()
            .px(px(if numeric { 8. } else { 12. }))
            .when(numeric, |el| el.justify_end())
    }

    pub(super) fn divider(
        &self,
        i: usize,
        widths: Rc<RefCell<Vec<f32>>>,
        p: Palette,
        cx: &Context<TaskE>,
    ) -> Option<Div> {
        if i + 1 == self.mins.len() {
            return None;
        }
        let slot = self.slot;
        let mins = self.mins.clone();
        Some(
            div()
                .absolute()
                .right_0()
                .top_0()
                .h_full()
                .w(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .cursor_col_resize()
                .hover(move |el| el.bg(p.accent.alpha(0.35)))
                .child(div().w(px(1.)).h(relative(0.64)).bg(p.dim.alpha(0.43)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |app, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if e.click_count == 2 {
                            app.prefs.column_widths[slot].clear();
                            app.save(cx);
                            return;
                        }
                        let widths = widths.borrow();
                        if widths.len() == mins.len() {
                            let start = widths
                                .iter()
                                .zip(mins.iter())
                                .map(|(width, min)| (width - min).max(0.))
                                .collect();
                            app.tables.resize = Some(Resize {
                                slot,
                                boundary: i,
                                x: e.position.x,
                                start,
                            });
                            cx.notify();
                        }
                    }),
                ),
        )
    }
}

pub(super) struct Resize {
    slot: usize,
    boundary: usize,
    x: Pixels,
    start: Vec<f32>,
}

impl Resize {
    fn weights(&self, x: Pixels) -> Vec<f32> {
        let mut result = self.start.clone();
        let delta = f32::from(x - self.x);
        let mut remaining = delta.abs();
        // Take space from the nearest neighbor first and stop at each minimum.
        let mut take = |index: usize| {
            let change = remaining.min(result[index]);
            remaining -= change;
            result[index] -= change;
        };
        if delta > 0. {
            (self.boundary + 1..self.start.len()).for_each(&mut take);
            result[self.boundary] += delta - remaining;
        } else {
            (0..=self.boundary).rev().for_each(&mut take);
            result[self.boundary + 1] += -delta - remaining;
        }
        result
    }
}

impl TaskE {
    pub(crate) fn finish_resize(&mut self, cx: &mut Context<Self>) {
        if self.tables.resize.take().is_some() {
            self.save(cx);
        }
    }

    pub(crate) fn resize_overlay(&self, cx: &Context<Self>) -> Option<Div> {
        self.tables.resize.as_ref()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .cursor_col_resize()
                .on_mouse_move(cx.listener(|app, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button != Some(MouseButton::Left) {
                        app.finish_resize(cx);
                    } else if let Some(resize) = &app.tables.resize {
                        app.prefs.column_widths[resize.slot] = resize.weights(e.position.x);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|app, _, _, cx| {
                        app.finish_resize(cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|app, _, _, cx| app.finish_resize(cx)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn divider_respects_both_minimums_and_total_width() {
        let resize = Resize {
            slot: 1,
            boundary: 1,
            x: px(200.),
            start: vec![30., 40., 50., 60.],
        };
        assert_eq!(resize.weights(px(230.)), [30., 70., 20., 60.]);
        assert_eq!(resize.weights(px(350.)), [30., 150., 0., 0.]);
        assert_eq!(resize.weights(px(110.)), [0., 0., 120., 60.]);
        assert_eq!(resize.weights(px(200.)), resize.start);
    }
}

use crate::{Preferences, chart::Metric};
type Columns = Vec<(Column, &'static str)>;
impl Page {
    fn slot(self) -> usize {
        match self {
            Self::Processes => 0,
            Self::Services => 1,
            Self::Autostart => 2,
            _ => unreachable!(),
        }
    }
    fn columns(self) -> &'static [(Column, &'static str)] {
        match self {
            Self::Processes => PROCESSES,
            Self::Services => SERVICES,
            Self::Autostart => STARTUP,
            _ => unreachable!(),
        }
    }
}
impl Preferences {
    fn visible_columns(&self, page: Page) -> Columns {
        let saved = match page {
            Page::Processes => &self.process_columns,
            Page::Services => &self.service_columns,
            Page::Autostart => &self.startup_columns,
            _ => unreachable!(),
        };
        let mut cols = vec![];
        for name in saved {
            if let Some(&pair) = page.columns().iter().find(|(_, n)| *n == name)
                && !cols.contains(&pair)
            {
                cols.push(pair);
            }
        }
        if cols.iter().any(|c| c.0 == Name) {
            cols
        } else if page == Page::Processes {
            PROCESSES[..7].to_vec()
        } else {
            page.columns().to_vec()
        }
    }
    fn store_columns(&mut self, page: Page, cols: Columns) {
        let saved = match page {
            Page::Processes => &mut self.process_columns,
            Page::Services => &mut self.service_columns,
            Page::Autostart => &mut self.startup_columns,
            _ => unreachable!(),
        };
        *saved = cols.into_iter().map(|c| c.1.to_owned()).collect();
    }
}
pub(super) struct DragHeader(pub &'static str, pub Palette);
impl Render for DragHeader {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(self.1.active)
            .p(px(8.))
            .rounded(px(5.))
            .child(semibold(self.0, 12., self.1.text))
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Field(Column),
    Widget(Metric),
    Panel(crate::power_view::Widget),
    Reset,
}
impl TaskE {
    pub(super) fn move_column(&mut self, source: Column, target: Column, cx: &mut Context<Self>) {
        let mut cols = self.prefs.visible_columns(self.page);
        let index = |c| cols.iter().position(|v| v.0 == c);
        if let (Some(a), Some(b)) = (index(source), index(target))
            && a != b
        {
            let item = cols.remove(a);
            cols.insert(b, item);
            let widths = &mut self.prefs.column_widths[self.page.slot()];
            if widths.len() == cols.len() {
                let w = widths.remove(a);
                widths.insert(b, w);
            }
            self.prefs.store_columns(self.page, cols);
            self.tables.get_mut(self.page).column_epoch += 1;
            self.save(cx);
        }
    }
    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let page = self.page;
        if matches!(choice, Choice::Reset) {
            self.tables.dismiss_menu();
        }
        if matches!(page, Page::Internet | Page::Power) {
            let prefs = &mut self.prefs;
            match choice {
                Choice::Reset => prefs.reset_panels(page),
                Choice::Panel(w) if prefs.panel_order(page).contains(&w) => {
                    if prefs.hidden_panels.contains(&w) {
                        prefs.hidden_panels.retain(|v| *v != w);
                    } else if prefs.visible_count(page) > 1 {
                        prefs.hidden_panels.push(w);
                    }
                }
                _ => return,
            }
            self.power.clear_hover();
        } else if page == Page::Monitor {
            let prefs = &mut self.prefs;
            match choice {
                Choice::Widget(m) => {
                    if prefs.hidden_widgets.contains(&m) {
                        prefs.hidden_widgets.retain(|v| *v != m);
                    } else if prefs.widgets().count() > 1 {
                        prefs.hidden_widgets.push(m);
                    }
                }
                Choice::Reset => {
                    prefs.hidden_widgets.clear();
                    prefs.order = crate::chart::ALL.to_vec();
                    prefs.sync_adapters(&self.dashboard.hardware.adapters);
                }
                _ => return,
            }
            prefs.validate_widgets();
            self.dashboard.hover = None;
        } else {
            let mut cols = self.prefs.visible_columns(page);
            let widths = &mut self.prefs.column_widths[page.slot()];
            if widths.len() != cols.len() {
                widths.clear();
            }
            match choice {
                Choice::Reset => {
                    widths.clear();
                    cols.clear();
                }
                Choice::Field(c) => {
                    if let Some(i) = cols.iter().position(|v| v.0 == c) {
                        cols.remove(i);
                        if !widths.is_empty() {
                            widths.remove(i);
                        }
                    } else if let Some(&pair) = page.columns().iter().find(|v| v.0 == c) {
                        cols.push(pair);
                        if !widths.is_empty() {
                            widths.push(30.);
                        }
                    }
                }
                _ => return,
            }
            self.prefs.store_columns(page, cols);
            let table = self.tables.get_mut(page);
            if !self
                .prefs
                .visible_columns(page)
                .iter()
                .any(|v| v.0 == table.sort)
            {
                table.sort_by(Name);
            }
        }
        self.save(cx);
    }
    pub(super) fn column_picker(
        &self,
        at: Point<Pixels>,
        window: &Window,
        p: Palette,
        cx: &Context<Self>,
    ) -> Anchored {
        let mut options = vec![];
        if matches!(self.page, Page::Internet | Page::Power) {
            let visible = self.prefs.visible_count(self.page);
            for &w in self.prefs.panel_order(self.page) {
                let shown = !self.prefs.hidden_panels.contains(&w);
                options.push((
                    Choice::Panel(w),
                    w.title().into(),
                    shown,
                    !shown || visible > 1,
                ));
            }
            options.push((Choice::Reset, "Reset widgets".into(), false, true));
        } else if self.page == Page::Monitor {
            for &m in &self.prefs.order {
                let shown = !self.prefs.hidden_widgets.contains(&m);
                options.push((
                    Choice::Widget(m),
                    m.name(),
                    shown,
                    !shown || self.prefs.widgets().count() > 1,
                ));
            }
            options.push((Choice::Reset, "Reset widgets".into(), false, true));
        } else {
            let cols = self.prefs.visible_columns(self.page);
            for &(c, name) in self.page.columns() {
                options.push((
                    Choice::Field(c),
                    name.to_owned(),
                    cols.iter().any(|v| v.0 == c),
                    c != Name,
                ));
            }
            options.push((Choice::Reset, "Reset columns".into(), false, true));
        }

        let panel = col()
            .id("column-picker")
            .occlude()
            .w(px(196.))
            .max_h(window.viewport_size().height - px(24.))
            .overflow_y_scroll()
            .p(px(5.))
            .rounded(px(8.))
            .shadow_lg()
            .border_1()
            .border_color(p.edge)
            .bg(p.card)
            .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                app.tables.picker = None;
                cx.notify();
            }))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(options.into_iter().enumerate().map(
                |(i, (choice, name, checked, enabled))| {
                    row()
                        .id(("column-option", i))
                        .flex_shrink_0()
                        .h(px(27.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .child(
                            div()
                                .w(px(24.))
                                .when(checked, |el| el.child(icon("check", 14., p.accent))),
                        )
                        .child(label(name, 13., if enabled { p.text } else { p.muted }))
                        .when(enabled, |el| {
                            el.cursor_pointer()
                                .hover(move |e| e.bg(p.hover))
                                .on_click(cx.listener(move |app, _, _, cx| app.choose(choice, cx)))
                        })
                },
            ));
        anchored()
            .position(at)
            .snap_to_window_with_margin(px(8.))
            .child(panel)
    }
}
