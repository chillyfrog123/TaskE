use crate::{
    TaskE,
    monitor::{Request, Shared},
    ui::*,
};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub struct PowerView {
    pub state: Option<Shared>,
    pub(super) range: usize,
    pub(super) energy: bool,
    pub(super) component: Option<String>,
    pub(super) hover: Option<f32>,
    layout_epoch: u64,
    selection_epoch: u64,
    drag: Rc<Cell<Option<Widget>>>,
    confirm: bool,
    editing: Option<(usize, String)>,
}
impl PowerView {
    pub fn clear_hover(&mut self) {
        self.hover = None;
    }
    fn select_component(&mut self, component: Option<String>) {
        if self.component != component {
            self.component = component;
            self.selection_epoch += 1;
            self.hover = None;
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Widget {
    Current,
    Average,
    Today,
    Cost,
    Chart,
    Components,
    Usage,
    Received,
    Sent,
    Traffic,
    Live,
    Apps,
}
impl Widget {
    pub const ALL: [Self; 7] = [
        Self::Current,
        Self::Average,
        Self::Today,
        Self::Cost,
        Self::Chart,
        Self::Components,
        Self::Usage,
    ];
    pub const INTERNET: [Self; 5] = [
        Self::Received,
        Self::Sent,
        Self::Traffic,
        Self::Live,
        Self::Apps,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Average => "Average",
            Self::Today => "Today",
            Self::Cost => "Cost today",
            Self::Chart => "Power graph",
            Self::Components => "Component power",
            Self::Received => "Received",
            Self::Sent => "Sent",
            Self::Traffic => "Total",
            Self::Live => "Live traffic",
            Self::Apps => "Top apps",
            Self::Usage => "Energy usage",
        }
    }
    fn columns(self, wide: bool) -> usize {
        match self {
            Self::Current | Self::Average | Self::Today | Self::Cost => 1,
            Self::Chart | Self::Live | Self::Apps => 4,
            Self::Received | Self::Sent | Self::Traffic => 1,
            _ if wide => 2,
            _ => 4,
        }
    }
}
struct DragPower {
    widget: Widget,
    palette: Palette,
    offset: Point<Pixels>,
}
impl Render for DragPower {
    fn render(&mut self, win: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let cursor = win.mouse_position();
        let view = win.viewport_size();
        let x = if cursor.x + px(190.) > view.width {
            -180.
        } else {
            14.
        };
        let y = if cursor.y + px(56.) > view.height {
            -48.
        } else {
            12.
        };
        div().child(
            row()
                .relative()
                .left(self.offset.x + px(x))
                .top(self.offset.y + px(y))
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(p.card)
                .border_1()
                .border_color(p.accent)
                .shadow_lg()
                .child(icon("grip", 16., p.accent))
                .child(label(self.widget.title(), 13., p.text)),
        )
    }
}
const RANGES: [(i64, &str); 7] = [
    (60, "60s"),
    (600, "10m"),
    (1800, "30m"),
    (3600, "1h"),
    (86400, "24h"),
    (7 * 86400, "7d"),
    (30 * 86400, "30d"),
];
fn card(p: Palette) -> Div {
    col()
        .flex_shrink_0()
        .bg(p.card)
        .border_1()
        .border_color(p.edge)
        .rounded(px(8.))
        .p(px(14.))
        .gap(px(8.))
}
fn stat(p: Palette, title: &str, value: String) -> Div {
    card(p)
        .flex_1()
        .min_w_0()
        .child(label(title.to_string(), 12., p.muted))
        .child(semibold(value, 22., p.text))
}
fn watts(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.1} W")
    } else {
        "—".into()
    }
}
impl TaskE {
    fn editable_power_widget(
        &self,
        widget: Widget,
        content: Div,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let drag = self.power.drag.clone();
        let active = drag.get().filter(|_| cx.has_active_drag());
        content
            .id(("power-widget", widget as usize))
            .relative()
            .when(self.editing, |el| {
                el.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|app, e: &MouseDownEvent, _, cx| {
                        app.tables.open_picker(e.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .cursor_move()
                .child(
                    div()
                        .absolute()
                        .top(px(7.))
                        .right(px(7.))
                        .cursor_move()
                        .child(icon("grip", 14., p.dim)),
                )
                .when(active == Some(widget), |el| el.opacity(0.45))
                .drag_over::<Widget>(move |el, _, _, _| el.border_color(p.accent).bg(p.hover))
                .on_drag(widget, move |source, offset, _, cx| {
                    drag.set(Some(*source));
                    cx.new(|_| DragPower {
                        widget: *source,
                        palette: p,
                        offset,
                    })
                })
                .on_drop(cx.listener(move |app, source: &Widget, _, cx| {
                    app.power.drag.set(None);
                    app.power.clear_hover();
                    if app.editing && *source != widget {
                        let order = app.prefs.panel_order_mut(app.page);
                        if let (Some(from), Some(to)) = (
                            order.iter().position(|w| w == source),
                            order.iter().position(|w| *w == widget),
                        ) {
                            let item = order.remove(from);
                            order.insert(to, item);
                            app.power.layout_epoch += 1;
                            app.save(cx);
                        }
                    }
                }))
            })
    }
    pub fn panel_layout(
        &self,
        defaults: &[Widget],
        cards: &mut [Option<Div>],
        wide: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let mut layout = col().gap(px(12.)).w_full();
        let mut group = row().gap(px(8.)).items_start().w_full();
        let mut columns = 0;
        for &widget in self.prefs.panel_order(self.page) {
            if self.prefs.hidden_panels.contains(&widget) {
                continue;
            }
            let span = widget.columns(wide);
            if columns + span > 4 {
                layout = layout.child(group);
                group = row().gap(px(8.)).items_start().w_full();
                columns = 0;
            }
            let content = cards[defaults.iter().position(|w| *w == widget).unwrap()]
                .take()
                .unwrap();
            let card = self
                .editable_power_widget(widget, content, p, cx)
                .flex_basis(px(0.))
                .flex_grow(span as f32)
                .min_w_0()
                .when(self.editing, |el| el.pr(px(24.)));
            group = group.child(crate::motion::slide(
                ("power-layout", widget as usize),
                self.power.layout_epoch,
                card,
            ));
            columns += span;
            if columns
                >= if self.page == crate::Page::Internet {
                    3
                } else {
                    4
                }
            {
                layout = layout.child(group);
                group = row().gap(px(8.)).items_start().w_full();
                columns = 0;
            }
        }
        if columns > 0 {
            layout = layout.child(group);
        }
        layout.flex_shrink_0()
    }
    pub fn power_view(&self, p: Palette, window: &Window, cx: &Context<Self>) -> Div {
        let seconds = RANGES[self.power.range].0;
        let now = jiff::Timestamp::now().as_millisecond();
        let (reading, totals, mut points, average, error, status) = self
            .power
            .state
            .as_ref()
            .and_then(|s| s.try_lock().ok())
            .map(|s| {
                (
                    s.power.latest.clone(),
                    s.power.totals(),
                    s.power
                        .points(seconds, self.power.energy, self.power.component.as_deref()),
                    {
                        let watts = s.power.points(seconds, false, None);
                        let (sum, n) = watts
                            .iter()
                            .filter(|(_, w)| w.is_finite())
                            .fold((0., 0), |(sum, n), (_, w)| (sum + w, n + 1));
                        if n > 0 { sum / f64::from(n) } else { f64::NAN }
                    },
                    s.power.error,
                    s.power.service_status,
                )
            })
            .unwrap_or((None, [0.; 4], Vec::new(), f64::NAN, false, None));
        let start = now - seconds * 1000;
        points.retain(|(t, _)| *t >= start && *t <= now);
        let current = reading.as_ref().map_or(f64::NAN, |r| r.watts);
        let points: Vec<_> = points
            .into_iter()
            .map(|(t, w)| (((t - start) as f32 / (seconds * 1000) as f32), w as f32))
            .collect();
        let peak = points
            .iter()
            .map(|(_, v)| *v)
            .filter(|v| v.is_finite())
            .fold(0., f32::max);
        let scale = if self.power.energy {
            (peak * 1.15).max(0.001)
        } else {
            ((peak * 1.1 / 25.).ceil() * 25.).max(25.)
        };
        let live_reading = if self.power.energy {
            points
                .iter()
                .rev()
                .find(|(_, value)| value.is_finite())
                .map(|(_, value)| *value as f64)
                .unwrap_or(f64::NAN)
        } else {
            reading
                .as_ref()
                .and_then(|r| {
                    self.power.component.as_ref().and_then(|name| {
                        r.parts
                            .iter()
                            .find(|part| &part.name == name)
                            .map(|p| p.watts)
                    })
                })
                .unwrap_or(current)
        };
        let hover = self.power.hover.filter(|_| !cx.has_active_drag());
        let hover_value = hover.and_then(|x| {
            points
                .iter()
                .filter(|(_, v)| v.is_finite())
                .min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()))
                .filter(|(at, _)| (*at - x).abs() < 0.05)
                .map(|(_, v)| *v)
        });
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let target = bounds.clone();
        let series = crate::chart::Series::power(points, scale);
        let plot = canvas(
            move |b, _, _| target.set(b),
            move |b, _, win, _| series.paint(b, win, p, p.accent, false, hover),
        )
        .size_full();
        let chart = card(p)
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(semibold(
                        if self.power.energy {
                            "Energy"
                        } else {
                            "Power draw"
                        },
                        16.,
                        p.text,
                    ))
                    .child(
                        label(
                            self.power
                                .component
                                .as_deref()
                                .unwrap_or("All components")
                                .to_string(),
                            12.,
                            p.muted,
                        )
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                    )
                    .child(
                        button("power-all", p)
                            .w(px(76.))
                            .h(px(30.))
                            .border_1()
                            .border_color(if self.power.component.is_some() {
                                p.accent.alpha(0.65)
                            } else {
                                p.edge
                            })
                            .bg(p.pane)
                            .child(label(
                                "Show all",
                                12.,
                                if self.power.component.is_some() {
                                    p.text
                                } else {
                                    p.dim
                                },
                            ))
                            .when(self.power.component.is_none(), |el| {
                                el.cursor_default().opacity(0.55)
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.power.select_component(None);
                                cx.notify();
                            })),
                    )
                    .child(segments(p).children([(false, "W"), (true, "kWh")].map(
                        |(mode, title)| {
                            segment(title, self.power.energy == mode, p)
                                .child(title)
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.power.energy = mode;
                                    app.power.clear_hover();
                                    cx.notify();
                                }))
                        },
                    ))),
            )
            .child(
                row()
                    .justify_between()
                    .child(label(
                        hover_value.map_or_else(
                            || {
                                if !live_reading.is_finite() {
                                    "—".into()
                                } else if self.power.energy {
                                    format!("{live_reading:.4} kWh")
                                } else {
                                    watts(live_reading)
                                }
                            },
                            |v| {
                                if self.power.energy {
                                    format!("{v:.4} kWh")
                                } else {
                                    watts(v as f64)
                                }
                            },
                        ),
                        12.,
                        p.muted,
                    ))
                    .child(segments(p).children(RANGES.iter().enumerate().map(
                        |(i, (_, name))| {
                            segment(("power-range", i), self.power.range == i, p)
                                .px(px(8.))
                                .child(*name)
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.power.range = i;
                                    app.power.hover = None;
                                    cx.notify();
                                }))
                        },
                    ))),
            )
            .child(
                div()
                    .id("power-plot")
                    .h(px(165.))
                    .w_full()
                    .child(div().size_full().child(plot).with_animation(
                        ("power-graph-selection", self.power.selection_epoch),
                        Animation::new(std::time::Duration::from_millis(210)),
                        |el, t| el.opacity(0.55 + 0.45 * t),
                    ))
                    .on_mouse_move(cx.listener(move |app, e: &MouseMoveEvent, _, cx| {
                        if e.dragging() {
                            return;
                        }
                        let b = bounds.get();
                        app.power.hover = Some(
                            (f32::from(e.position.x - b.origin.x)
                                / f32::from(b.size.width).max(1.))
                            .clamp(0., 1.),
                        );
                        cx.notify();
                    }))
                    .on_hover(cx.listener(|app, hovered: &bool, _, cx| {
                        if !*hovered && app.power.hover.take().is_some() {
                            cx.notify();
                        }
                    })),
            )
            .child(
                row()
                    .justify_between()
                    .child(label(
                        format!("{} ago", RANGES[self.power.range].1),
                        11.,
                        p.muted,
                    ))
                    .child(label("Now", 11., p.muted)),
            );
        let mut breakdown = card(p).child(
            row()
                .justify_between()
                .child(semibold("Component power", 16., p.text))
                .child(label("Click to view graph", 11., p.muted)),
        );
        if let Some(r) = reading {
            for (i, part) in r.parts.into_iter().enumerate() {
                let selected = self.power.component.as_ref() == Some(&part.name);
                let name = part.name.clone();
                breakdown = breakdown.child(
                    col()
                        .id(("power-component", i))
                        .p(px(5.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .hover(move |e| {
                            e.bg(if selected {
                                p.card.blend(p.accent.alpha(0.19))
                            } else {
                                p.hover
                            })
                        })
                        .on_click(cx.listener(move |app, _, _, cx| {
                            if app.editing {
                                return;
                            }
                            let next = if app.power.component.as_deref() == Some(&name) {
                                None
                            } else {
                                Some(name.clone())
                            };
                            app.power.select_component(next);
                            cx.notify();
                        }))
                        .gap(px(5.))
                        .child(
                            row()
                                .justify_between()
                                .gap(px(8.))
                                .child(label(part.name, 13., p.text).flex_1().min_w_0().truncate())
                                .child(label(
                                    format!(
                                        "{}{}",
                                        if part.measured { "" } else { "~" },
                                        watts(part.watts)
                                    ),
                                    12.,
                                    p.muted,
                                )),
                        )
                        .child(
                            div().h(px(5.)).rounded_full().bg(p.edge).child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(if part.measured { p.green } else { p.accent })
                                    .w(relative(
                                        (part.watts / r.watts.max(1.)).clamp(0., 1.) as f32
                                    )),
                            ),
                        )
                        .with_spring(
                            ("power-component-motion", i),
                            SpringAnimation::new(SpringConfig::new(220., 16., 1.))
                                .to(if selected { 1.0_f32 } else { 0.0_f32 }),
                            move |el, t| {
                                let intensity = t.clamp(0., 1.);
                                el.bg(p.card.blend(p.accent.alpha(0.14 * intensity)))
                                    .border_color(p.accent.alpha(0.60 * intensity))
                                    .relative()
                                    .left(px(3. * t))
                            },
                        ),
                );
            }
        } else {
            breakdown = breakdown.child(label("Waiting for a valid power sample", 13., p.muted));
        }
        let cost = |kwh: f64| {
            format!(
                "{:.2} {}",
                kwh * self.prefs.power.price,
                self.prefs.power.currency()
            )
        };
        let history = card(p)
            .child(semibold("Energy usage", 16., p.text))
            .children(
                ["Today", "This week", "This month", "All time"]
                    .into_iter()
                    .zip(totals)
                    .map(|(name, kwh)| {
                        row()
                            .h(px(32.))
                            .gap(px(8.))
                            .justify_between()
                            .border_b_1()
                            .border_color(p.edge)
                            .child(label(name, 13., p.text).flex_1())
                            .child(label(format!("{kwh:.3} kWh"), 13., p.text))
                            .child(label(cost(kwh), 13., p.muted).w(px(100.)).text_right())
                    }),
            );
        let wide =
            f32::from(window.viewport_size().width) > if self.prefs.top { 760. } else { 950. };
        let estimate = |value: f64| {
            if value.is_finite() {
                format!("~{}", watts(value))
            } else {
                watts(value)
            }
        };
        let mut cards = [
            Some(stat(p, "Current", estimate(current))),
            Some(stat(p, "Average", estimate(average))),
            Some(stat(p, "Today", format!("{:.3} kWh", totals[0]))),
            Some(stat(p, "Cost today", cost(totals[0]))),
            Some(chart),
            Some(breakdown),
            Some(history),
        ];
        let layout = self.panel_layout(&Widget::ALL, &mut cards, wide, p, cx);
        col().size_full().child(
            col()
                .id("power-scroll")
                .size_full()
                .overflow_y_scroll()
                .p(px(20.))
                .gap(px(12.))
                .child(
                    row()
                        .justify_between()
                        .child(semibold("Power", 24., p.text))
                        .child(label(
                            if self.prefs.power.enabled {
                                status.unwrap_or("Monitoring")
                            } else {
                                "Monitoring paused"
                            },
                            12.,
                            p.muted,
                        )),
                )
                .child(layout)
                .when(error, |e| {
                    e.child(label("Could not synchronize power history.", 12., p.alert))
                }),
        )
    }
    pub fn edit_power_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some((index, text)) = self.power.editing.as_mut() else {
            return false;
        };
        match key.key.as_str() {
            "escape" => self.power.editing = None,
            "enter" => {
                if let Ok(value) = text.replace(',', ".").parse::<f64>() {
                    let config = &mut self.prefs.power;
                    match *index {
                        0 => config.price = value,
                        1 => config.efficiency = value,
                        2 => config.cpu_peak = value,
                        3 => config.gpu_peak = value,
                        _ => config.other = value,
                    };
                    self.power.editing = None;
                    self.update_power(cx);
                }
            }
            "backspace" => {
                text.pop();
            }
            "a" if key.modifiers.control => text.clear(),
            value
                if value.len() == 1
                    && (value.as_bytes()[0].is_ascii_digit() || matches!(value, "." | ","))
                    && text.len() < 12 =>
            {
                text.push_str(value)
            }
            _ => {}
        }
        cx.notify();
        true
    }
    pub fn cancel_power_edit(&mut self) {
        self.power.editing = None;
        self.power.confirm = false;
    }
    fn update_power(&mut self, cx: &mut Context<Self>) {
        self.prefs.power.validate();
        self.save(cx);
        if self
            .control
            .send(Request::Power(self.prefs.power.clone()))
            .is_err()
        {
            self.save_error = true;
            cx.notify();
        }
    }
    pub fn power_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let cfg = &self.prefs.power;
        let mut section =
            card(p)
                .child(
                    row()
                        .justify_between()
                        .child(semibold("Energy monitoring", 16., p.text))
                        .child(
                            button("power-enabled", p)
                                .h(px(30.))
                                .px(px(12.))
                                .bg(p.pane)
                                .child(if cfg.enabled {
                                    "Monitoring on"
                                } else {
                                    "Monitoring off"
                                })
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.prefs.power.enabled = !app.prefs.power.enabled;
                                    app.update_power(cx);
                                })),
                        ),
                )
                .child(
                    row()
                        .justify_between()
                        .child(label("Currency", 13., p.text))
                        .child(segments(p).children(
                            ["PLN", "EUR", "USD", "GBP"].into_iter().enumerate().map(
                                |(i, title)| {
                                    segment(("currency", i), cfg.currency == i, p)
                                        .child(title)
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            app.prefs.power.currency = i;
                                            app.update_power(cx);
                                        }))
                                },
                            ),
                        )),
                );
        for (i, (title, value, unit, step)) in [
            ("Price per kWh", cfg.price, "", 0.01),
            ("Power supply efficiency", cfg.efficiency, "%", 1.),
            ("CPU peak estimate", cfg.cpu_peak, "W", 5.),
            ("Fallback GPU peak per card", cfg.gpu_peak, "W", 5.),
            ("Other components", cfg.other, "W", 5.),
        ]
        .into_iter()
        .enumerate()
        {
            section = section.child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .child(label(title, 13., p.text))
                    .child(
                        row()
                            .gap(px(5.))
                            .children([-1., 1.].into_iter().enumerate().map(|(n, dir)| {
                                button(("power-adjust", i * 2 + n), p)
                                    .size(px(30.))
                                    .bg(p.pane)
                                    .child(if dir < 0. { "−" } else { "+" })
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        let c = &mut app.prefs.power;
                                        let target = match i {
                                            0 => &mut c.price,
                                            1 => &mut c.efficiency,
                                            2 => &mut c.cpu_peak,
                                            3 => &mut c.gpu_peak,
                                            _ => &mut c.other,
                                        };
                                        *target = (*target + dir * step).max(0.);
                                        app.update_power(cx);
                                    }))
                            }))
                            .child(
                                button(("power-value", i), p)
                                    .h(px(30.))
                                    .w(px(95.))
                                    .border_1()
                                    .border_color(
                                        if self
                                            .power
                                            .editing
                                            .as_ref()
                                            .is_some_and(|(index, _)| *index == i)
                                        {
                                            p.accent
                                        } else {
                                            p.edge
                                        },
                                    )
                                    .bg(p.pane)
                                    .child(label(
                                        self.power
                                            .editing
                                            .as_ref()
                                            .filter(|(index, _)| *index == i)
                                            .map_or_else(
                                                || format!("{value:.2} {unit}"),
                                                |(_, text)| format!("{text}▏"),
                                            ),
                                        13.,
                                        p.text,
                                    ))
                                    .on_click(cx.listener(move |app, _, win, cx| {
                                        app.focus.focus(win, cx);
                                        app.power.editing = Some((i, String::new()));
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        for (i, title) in [
            "CPU package",
            "Dedicated GPUs",
            "Other components",
            "Power supply losses",
        ]
        .into_iter()
        .enumerate()
        {
            let included = !cfg.excluded[i];
            section = section.child(
                row()
                    .justify_between()
                    .child(label(title, 13., p.text))
                    .child(
                        segment(("include", i), included, p)
                            .child(if included { "Included" } else { "Excluded" })
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.prefs.power.excluded[i] = included;
                                app.power.select_component(None);
                                app.update_power(cx);
                            })),
                    ),
            );
        }
        section
            .child(label("Click a value to enter it, then press Enter. Costs use the current tariff for every period.", 12., p.muted))
            .child(row().justify_between()
                .child(label("Clear energy history", 13., p.text))
                .child(row().gap(px(6.))
                    .when(self.power.confirm, |el| el.child(
                        button("cancel-power-reset", p).h(px(30.)).px(px(12.))
                            .child("Cancel")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.power.confirm = false;
                                cx.notify();
                            }))
                    ))
                    .child(button("power-reset", p).px(px(12.)).h(px(30.)).bg(p.pane)
                        .child(if self.power.confirm { "Confirm reset" } else { "Reset" })
                        .on_click(cx.listener(|app, _, _, cx| {
                            if app.power.confirm {
                                if app.control.send(Request::ResetPower).is_err() { app.save_error = true; }
                                app.power.confirm = false;
                            } else {
                                app.power.confirm = true;
                            }
                            cx.notify();
                        })))))
    }
}
