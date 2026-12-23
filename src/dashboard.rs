use crate::{
    TaskE,
    chart::{Metric, RANGES, Series, memory, rate},
    clocks::{Clocks, MemoryInfo},
    history::Frame,
    metrics::Hardware,
    monitor::Shared,
    ui::*,
};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub struct Dashboard {
    pub(crate) state: Option<Shared>,
    cache_key: Option<(usize, usize, Metric, bool)>,
    series: Vec<Rc<Series>>,
    latest: Option<Frame>,
    pub hardware: Hardware,
    clocks: Clocks,
    memory: MemoryInfo,
    end: i64,
    pub hover: Option<(Metric, f32)>,
    pub storage_error: bool,
    drag: Rc<Cell<Option<Metric>>>,
}

impl Dashboard {
    pub fn receive(&mut self, state: Shared) {
        if let Ok(data) = state.try_lock() {
            self.storage_error = data.history.error().is_some();
        }
        self.state = Some(state);
        self.cache_key = None;
    }

    fn prepare(&mut self, range: usize, width: usize, primary: Metric, focused: bool) {
        let key = (range, width, primary, focused);
        if self.cache_key == Some(key) {
            return;
        }
        let Some(state) = self.state.as_ref() else {
            return;
        };
        let Ok(data) = state.try_lock() else { return };
        self.hardware.clone_from(&data.hardware);
        self.latest = data.latest.clone();
        self.clocks.clone_from(&data.clocks);
        self.memory.clone_from(&data.memory);
        self.storage_error = data.history.error().is_some();
        let end = self
            .latest
            .as_ref()
            .map_or_else(|| jiff::Timestamp::now().as_millisecond() / 500, |s| s.tick);
        self.end = end;
        let adapters = &self.hardware.adapters;
        let metrics = [Metric::Cpu, Metric::Ram, Metric::Disk, Metric::Network]
            .into_iter()
            .chain((0..adapters.len()).flat_map(|i| [Metric::Gpu(i), Metric::Vram(i)]));
        self.series.clear();
        for metric in metrics {
            debug_assert_eq!(metric.key(), self.series.len());
            let owner = match metric {
                Metric::Vram(i) => Metric::Gpu(i),
                other => other,
            };
            if focused && owner != primary && matches!(metric, Metric::Vram(_)) {
                self.series.push(Rc::default());
                continue;
            }
            let pixels = if primary == owner {
                width
            } else if focused {
                124
            } else {
                width / 2
            };
            let mut s = Series::build(data.history.samples(), metric, end, RANGES[range].0, pixels);
            if let Metric::Vram(i) = metric {
                s.scale = (adapters[i].capacity as f32).max(s.peak).max(1.);
            }
            self.series.push(Rc::new(s));
        }
        self.cache_key = Some(key);
    }

    fn graph(&self, metric: Metric) -> Rc<Series> {
        self.series.get(metric.key()).cloned().unwrap_or_default()
    }

    fn value(&self, metric: Metric) -> String {
        self.latest
            .as_ref()
            .map(|s| metric.format(metric.value(s)))
            .unwrap_or_else(|| "—".into())
    }

    fn description(&self, metric: Metric) -> String {
        let hw = &self.hardware;
        let latest = self.latest.as_ref().map(|f| f.base);
        match metric {
            Metric::Cpu => hw.cpu.clone(),
            Metric::Gpu(i) => hw
                .adapters
                .get(i)
                .map(|g| g.name.clone())
                .unwrap_or_default(),
            Metric::Vram(i) => match hw.adapters.get(i) {
                Some(g) if g.capacity > 0 => {
                    format!("{} / {}", self.value(metric), memory(g.capacity as f32))
                }
                _ => self.value(metric),
            },
            Metric::Ram => {
                let total = hw.ram_bytes as f64 / 1_073_741_824.;
                match latest {
                    Some(s) if s.ram.is_finite() => {
                        format!("{:.1} / {total:.1} GB", total * s.ram as f64 / 100.)
                    }
                    _ if total > 0. => format!("{total:.1} GB"),
                    _ => String::new(),
                }
            }
            Metric::Disk => latest
                .map(|s| format!("Read {}    Write {}", rate(s.read), rate(s.write)))
                .unwrap_or_else(|| hw.disk.clone()),
            Metric::Network => latest
                .map(|s| format!("↓ {}    ↑ {}", rate(s.rx), rate(s.tx)))
                .unwrap_or_else(|| hw.network.clone()),
        }
    }

    fn read_at(&self, metric: Metric, x: f32, range: usize) -> String {
        let at = self.end - ((1. - x) * (RANGES[range].0 * 2 - 1) as f32).round() as i64;
        let sample = self.state.as_ref().and_then(|state| {
            let data = state.try_lock().ok()?;
            let samples = data.history.samples();
            let index = samples.partition_point(|s| s.tick <= at).checked_sub(1)?;
            let s = samples.get(index)?;
            (at - s.tick < i64::from(s.step)).then(|| (s.tick, metric.value(s), s.step))
        });
        let (tick, value, step) = sample.unwrap_or((at, f32::NAN, 2));
        let mut time = jiff::Timestamp::from_millisecond(tick * 500)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%H:%M:%S")
            .to_string();
        if step == 1 {
            time.push_str(if tick % 2 == 1 { ".5" } else { ".0" });
        }
        format!("{time}     {}", metric.format(value))
    }
}

const RAIL_WIDTH: f32 = 208.;
const RAIL_PADDING: f32 = 12.;
const SPEC_SIZE: f32 = 11.;

fn clean_brand(name: &str) -> String {
    name.replace("(R)", "")
        .replace("(TM)", "")
        .replace(['®', '™'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn cpu_model(name: &str) -> String {
    let clean = clean_brand(name);
    let model = clean
        .split_once("Intel Core ")
        .or_else(|| clean.split_once("AMD Ryzen "))
        .map_or(clean.as_str(), |(_, model)| model);
    let short = model
        .split_whitespace()
        .take_while(|word| !matches!(*word, "@" | "with" | "Processor") && !word.ends_with("-Core"))
        .filter(|word| *word != "CPU")
        .collect::<Vec<_>>()
        .join(" ");
    if short.is_empty() { clean } else { short }
}

fn gpu_model(name: &str) -> String {
    let clean = clean_brand(name);
    let model = match clean.as_str() {
        s if s.starts_with("GeForce ") => format!("NVIDIA {s}"),
        s if s.starts_with("Radeon ") => format!("AMD {s}"),
        _ => clean,
    };
    model
        .replace("NVIDIA GeForce ", "NVIDIA ")
        .replace("AMD Radeon RX ", "AMD RX ")
        .replace(" Graphics ", " ")
}

fn memory_model(info: &MemoryInfo, bytes: u64, fits: impl Fn(&str) -> bool) -> String {
    let mut label = if info.layout.is_empty() && bytes > 0 {
        format!("{:.1} GB", bytes as f64 / 1_073_741_824.)
    } else {
        info.layout.clone()
    };
    if !info.kind.is_empty() {
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(info.kind);
    }
    if let Some(rate) = info.speed {
        let full = format!("{label}  {rate} MT/s");
        if fits(&full) {
            return full.trim_start().to_owned();
        }
    }
    label
}

fn move_widget(order: &mut Vec<Metric>, source: Metric, target: Metric) -> bool {
    if source == target {
        return false;
    }
    let Some(from) = order.iter().position(|m| *m == source) else {
        return false;
    };
    let Some(to) = order.iter().position(|m| *m == target) else {
        return false;
    };
    order.remove(from);
    order.insert(to, source);
    true
}

struct DragWidget {
    metric: Metric,
    palette: Palette,
    offset: Point<Pixels>,
    value: String,
    series: Rc<Series>,
}
impl Render for DragWidget {
    fn render(&mut self, win: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let metric = self.metric;
        let color = metric.color(p);
        let series = self.series.clone();
        let pos = win.mouse_position();
        let view = win.viewport_size();
        let x = if pos.x + px(190.) > view.width {
            -180.
        } else {
            14.
        };
        let y = if pos.y + px(92.) > view.height {
            -84.
        } else {
            12.
        };
        // GPUI anchors the drag to the original card. Re-anchor the compact
        // preview to the pointer so grabs near the grip and graph feel alike.
        div().child(
            col()
                .relative()
                .left(self.offset.x + px(x))
                .top(self.offset.y + px(y))
                .w(px(166.))
                .h(px(72.))
                .px(px(12.))
                .py(px(9.))
                .gap(px(5.))
                .bg(p.card)
                .border_1()
                .border_color(color.alpha(0.7))
                .rounded(px(9.))
                .shadow_lg()
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon(metric.icon(), 15., color))
                        .child(semibold(metric.name(), 13., p.text))
                        .child(stretch())
                        .child(semibold(self.value.clone(), 13., color)),
                )
                .child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, win, _| series.paint(b, win, p, color, true, None),
                    )
                    .w_full()
                    .flex_1(),
                ),
        )
    }
}

impl TaskE {
    fn widget(&self, metric: Metric, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let drag = self.dashboard.drag.clone();
        let source = drag.get().filter(|_| cx.has_active_drag());
        let index = |m| self.prefs.widgets().position(|v| v == m);
        let series = self.dashboard.graph(metric);
        let value = self.dashboard.value(metric);
        let group: SharedString = format!("drop-{}", metric.key()).into();
        let focused = self.prefs.focused;
        col()
            .id(("widget", metric.key()))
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
            .relative()
            .group(group.clone())
            .rounded(px(9.))
            .border_1()
            .bg(p.card)
            .border_color(p.edge)
            .overflow_hidden()
            .min_w_0()
            .min_h_0()
            .cursor_pointer()
            .when(source.is_none(), |el| {
                el.hover(move |el| el.border_color(p.dim.alpha(0.65)))
            })
            .when(source == Some(metric), |el| el.opacity(0.38))
            .when_some(source.filter(|&src| src != metric), |el, src| {
                let color = src.color(p);
                let before = index(src) > index(metric);
                let horizontal =
                    focused || (self.prefs.widgets().count() % 2 == 1 && index(metric) == Some(0));
                let line = div()
                    .absolute()
                    .rounded_full()
                    .when(horizontal, |line| {
                        line.left(px(8.))
                            .right(px(8.))
                            .h(px(3.))
                            .when(before, |line| line.top_0())
                            .when(!before, |line| line.bottom_0())
                    })
                    .when(!horizontal, |line| {
                        line.top(px(8.))
                            .bottom(px(8.))
                            .w(px(3.))
                            .when(before, |line| line.left_0())
                            .when(!before, |line| line.right_0())
                    })
                    // A cursor style gives the indicator a GPUI hitbox.
                    .cursor_move()
                    .group_drag_over::<Metric>(group, move |style| style.bg(color));
                el.drag_over::<Metric>(move |el, _, _, _| {
                    el.bg(p.hover).border_color(color.alpha(0.42))
                })
                .child(line)
            })
            .when(self.editing, |el| {
                el.on_drag(metric, move |m, offset, _, cx| {
                    drag.set(Some(*m));
                    cx.new(|_| DragWidget {
                        metric: *m,
                        palette: p,
                        offset,
                        value: value.clone(),
                        series: series.clone(),
                    })
                })
                .on_drop(cx.listener(move |app, m: &Metric, _, cx| {
                    app.dashboard.drag.set(None);
                    app.dashboard.hover = None;
                    if app.editing && move_widget(&mut app.prefs.order, *m, metric) {
                        app.widget_epoch += 1;
                        app.save(cx);
                    }
                }))
            })
            .on_click(cx.listener(move |app, _, _, cx| {
                app.prefs.focused = true;
                app.prefs.selected = metric;
                app.dashboard.hover = None;
                app.save(cx);
            }))
    }

    fn plot(&self, metric: Metric, p: Palette, small: bool, cx: &Context<Self>) -> Stateful<Div> {
        let series = self.dashboard.graph(metric);
        let color = metric.color(p);
        let hover = self
            .dashboard
            .hover
            .filter(|(m, _)| *m == metric && !small)
            .map(|(_, x)| x);
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let target = bounds.clone();
        let plot = canvas(
            move |b, _, _| target.set(b),
            move |b, _, win, _| {
                series.paint(b, win, p, color, small, hover);
            },
        )
        .size_full();
        let base = div()
            .id((if small { "thumb" } else { "plot" }, metric.key()))
            .min_h_0()
            .min_w_0()
            .flex_1()
            .child(plot);
        if small {
            return base.h(px(33.));
        }
        base.w_full()
            .on_mouse_move(cx.listener(move |app, e: &MouseMoveEvent, _, cx| {
                if e.dragging() {
                    return;
                }
                let b = bounds.get();
                let width = f32::from(b.size.width).max(1.);
                let x = (f32::from(e.position.x - b.origin.x).round() / width).clamp(0., 1.);
                if app.dashboard.hover != Some((metric, x)) {
                    app.dashboard.hover = Some((metric, x));
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                if !*hovered && app.dashboard.hover.is_some_and(|(m, _)| m == metric) {
                    app.dashboard.hover = None;
                    cx.notify();
                }
            }))
    }

    fn card_content(
        &self,
        metric: Metric,
        p: Palette,
        wide: bool,
        detail: bool,
        cx: &Context<Self>,
    ) -> Div {
        let color = metric.color(p);
        let info = &self.dashboard;
        let series = info.graph(metric);
        let offset = info.hover.filter(|(m, _)| *m == metric).map(|(_, x)| x);
        let subtitle = offset
            .map(|x| info.read_at(metric, x, self.prefs.range))
            .unwrap_or_else(|| info.description(metric));
        let txt = info.value(metric);
        let size = if detail {
            26.
        } else if wide {
            23.
        } else {
            19.
        };
        let header = row()
            .w_full()
            .gap(px(9.))
            .child(icon(metric.icon(), if wide { 21. } else { 18. }, color))
            .child(semibold(
                metric.name(),
                if wide { 17. } else { 15. },
                p.text,
            ))
            .when(wide, |el| {
                el.child(
                    label(
                        subtitle.clone(),
                        12.,
                        if offset.is_some() { color } else { p.muted },
                    )
                    .truncate()
                    .ml(px(4.))
                    .flex_1()
                    .min_w_0(),
                )
            })
            .when(!wide, |el| el.child(stretch()))
            .child(semibold(txt, size, color).flex_shrink_0())
            .when(!detail && self.editing, |el| {
                el.child(div().cursor_move().child(icon("grip", 16., p.dim)))
            });
        let mut card = col()
            .size_full()
            .gap(px(if detail { 4. } else { 2. }))
            .px(px(if detail { 22. } else { 16. }))
            .py(px(if detail { 22. } else { 9. }))
            .child(header);
        if !wide {
            card = card.child(
                label(
                    subtitle,
                    12.,
                    if offset.is_some() { color } else { p.muted },
                )
                .truncate()
                .w_full(),
            );
        }
        let gpu = if let Metric::Gpu(i) = metric {
            Some(i)
        } else {
            None
        };
        let axis = |m: Metric| {
            let plot = self.plot(m, p, false, cx);
            let scale = info.graph(m).scale;
            if !wide {
                return col().min_h_0().flex_1().child(plot);
            }
            let has_bytes = matches!(m, Metric::Vram(_)) || gpu.is_some();
            row()
                .flex_1()
                .min_h_0()
                .gap(px(9.))
                .items_stretch()
                .child(
                    col()
                        .justify_between()
                        .items_end()
                        .when(has_bytes, |el| el.w(px(54.)))
                        .child(label(
                            if scale > 0. {
                                m.format(scale)
                            } else {
                                "—".into()
                            },
                            11.,
                            p.dim,
                        ))
                        .when(detail, |el| {
                            el.child(label(
                                if scale > 0. {
                                    m.format(scale * 0.5)
                                } else {
                                    "—".into()
                                },
                                11.,
                                p.dim,
                            ))
                        })
                        .child(label("0", 11., p.dim)),
                )
                .child(plot)
        };
        card = card
            .child(div().h(px(if detail { 8. } else { 1. })))
            .child(axis(metric));
        if let Some(i) = gpu {
            let m = Metric::Vram(i);
            let shared = info.hardware.adapters.get(i).is_some_and(|g| g.shared);
            let label_text = if shared { "Shared GPU memory" } else { "VRAM" };
            let hovered = info.hover.filter(|(hover, _)| *hover == m);
            let value = hovered
                .map(|(_, x)| info.read_at(m, x, self.prefs.range))
                .unwrap_or_else(|| info.description(m));
            card = card
                .child(
                    row()
                        .mt(px(if detail { 10. } else { 1. }))
                        .gap(px(8.))
                        .child(semibold(label_text, if detail { 14. } else { 12. }, p.text))
                        .child(stretch())
                        .child(label(
                            value,
                            if detail { 13. } else { 12. },
                            if hovered.is_some() { color } else { p.muted },
                        )),
                )
                .child(axis(m));
        }
        if wide {
            let time =
                ["60 seconds", "5 minutes", "1 hour", "6 hours", "12 hours"][self.prefs.range];
            card = card.child(
                row()
                    .justify_between()
                    .child(label(time, 11., p.dim))
                    .child(label("Now", 11., p.dim)),
            );
        }
        if detail {
            let clocks = &info.clocks;
            let number = |v: f32, unit: &str| {
                if !v.is_finite() || v <= 0. {
                    "—".into()
                } else if unit == "GHz" {
                    format!("{:.2} GHz", v / 1000.)
                } else {
                    format!("{v:.0} {unit}")
                }
            };
            let stat = |name: &'static str, value: String| {
                col()
                    .gap(px(4.))
                    .flex_shrink_0()
                    .child(label(name, 12., p.muted))
                    .child(semibold(value, 16., p.text))
            };
            let mut stats = row()
                .mt(px(12.))
                .gap_x(px(23.))
                .gap_y(px(8.))
                .flex_wrap()
                .border_t_1()
                .border_color(p.edge)
                .pt(px(14.))
                .children(
                    [
                        ("Minimum", series.low),
                        ("Average", series.average),
                        ("Peak", series.peak),
                    ]
                    .map(|(name, val)| {
                        stat(
                            name,
                            if info.cache_key.is_some() {
                                metric.format(val)
                            } else {
                                "—".into()
                            },
                        )
                    }),
                );
            let extra = match metric {
                Metric::Disk => Some(info.hardware.disk.clone()),
                Metric::Network => Some(info.hardware.network.clone()),
                Metric::Cpu => {
                    stats = stats.child(stat("CPU clock", number(clocks.cpu_mhz, "GHz")));
                    std::thread::available_parallelism()
                        .ok()
                        .map(|n| format!("{n} logical processors"))
                }
                Metric::Gpu(i) => {
                    let (core, mem) = clocks.gpus.get(i).copied().unwrap_or((f32::NAN, f32::NAN));
                    let shared = info.hardware.adapters.get(i).is_some_and(|g| g.shared);
                    let memory = if shared {
                        if let Some(mhz) = info.memory.ddr_mhz() {
                            stat("DDR clock", number(mhz, "MHz"))
                        } else {
                            stat("RAM speed", number(info.memory.mt(), "MT/s"))
                        }
                    } else {
                        stat("Memory clock", number(mem, "MHz"))
                    };
                    stats = stats.child(
                        row()
                            .gap(px(23.))
                            .flex_shrink_0()
                            .child(stat("GPU clock", number(core, "MHz")))
                            .child(memory),
                    );
                    None
                }
                Metric::Ram => {
                    stats = stats.child(
                        row()
                            .gap(px(23.))
                            .flex_shrink_0()
                            .child(stat("RAM speed", number(info.memory.mt(), "MT/s")))
                            .when_some(info.memory.ddr_mhz(), |el, mhz| {
                                el.child(stat("DDR clock", number(mhz, "MHz")))
                            }),
                    );
                    Some("Physical memory".into())
                }
                Metric::Vram(_) => None,
            };
            card = card.child(stats).when_some(extra, |el, text| {
                el.child(label(text, 12., p.muted).mt(px(8.)).truncate())
            });
        }
        card
    }

    fn grid_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let order: Vec<_> = self.prefs.widgets().collect();
        let odd = order.len() % 2;
        let widget_row = |metrics: &[Metric]| {
            let wide = metrics.len() == 1;
            let gpu = metrics.iter().any(|m| matches!(m, Metric::Gpu(_)));
            let min = if gpu { 153. } else { 130. };
            row()
                .w_full()
                .flex_1()
                .min_h(px(min))
                .gap(px(12.))
                .children(metrics.iter().map(|&m| {
                    crate::motion::slide(
                        ("grid-motion", m.key()),
                        self.widget_epoch,
                        self.widget(m, p, cx)
                            .flex_1()
                            .h_full()
                            .child(self.card_content(m, p, wide, false, cx)),
                    )
                }))
        };
        col().flex_1().min_h_0().child(
            col()
                .id("grid-scroll")
                .h_full()
                .gap(px(12.))
                .overflow_y_scroll()
                .when(odd == 1, |el| el.child(widget_row(&order[..1])))
                .children(order[odd..].chunks(2).map(widget_row)),
        )
    }

    fn focus_view(&self, p: Palette, window: &Window, cx: &Context<Self>) -> Div {
        let fits = |text: &str| {
            let style = TextStyle {
                font_family: "Segoe UI".into(),
                ..window.text_style()
            };
            let line = window.text_system().layout_line(
                text.to_owned(),
                px(SPEC_SIZE),
                &[style.to_run(text.len())],
                None,
            );
            line.width <= px(RAIL_WIDTH - 2. * (RAIL_PADDING + 1.))
        };
        let current = self.prefs.selected;
        let rail = col()
            .id("rail-scroll")
            .overflow_y_scroll()
            .h_full()
            .w(px(RAIL_WIDTH))
            .gap(px(8.))
            .flex_shrink_0()
            .children(self.prefs.widgets().map(|m| {
                let active = m == current;
                let color = m.color(p);
                let hw = &self.dashboard.hardware;
                let spec = match m {
                    Metric::Cpu => cpu_model(&hw.cpu),
                    Metric::Ram => memory_model(&self.dashboard.memory, hw.ram_bytes, fits),
                    Metric::Disk => hw.disk.clone(),
                    Metric::Gpu(i) => hw
                        .adapters
                        .get(i)
                        .map(|adapter| gpu_model(&adapter.name))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                crate::motion::slide(
                    ("rail-motion", m.key()),
                    self.widget_epoch,
                    self.widget(m, p, cx)
                        .flex_1()
                        .min_h(px(if spec.is_empty() { 62. } else { 73. }))
                        .max_h(px(108.))
                        .justify_center()
                        .px(px(RAIL_PADDING))
                        .when(active, |el| el.bg(p.active).border_color(color.alpha(0.75)))
                        .child(
                            row()
                                .gap(px(7.))
                                .child(icon(m.icon(), 15., color))
                                .child(semibold(m.name(), 13., p.text))
                                .child(stretch())
                                .when(self.editing, |el| el.child(icon("grip", 14., p.dim))),
                        )
                        .when(!spec.is_empty(), |el| {
                            el.child(
                                label(spec, SPEC_SIZE, p.muted)
                                    .line_height(px(14.))
                                    .truncate()
                                    .w_full(),
                            )
                        })
                        .child(
                            row()
                                .mt(px(4.))
                                .gap(px(10.))
                                .child(self.plot(m, p, true, cx))
                                .child(semibold(self.dashboard.value(m), 14., color)),
                        ),
                )
            }));
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .gap(px(12.))
            .child(rail)
            .child(
                col()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .rounded(px(9.))
                    .border_1()
                    .border_color(p.edge)
                    .bg(p.card)
                    .child(self.card_content(current, p, true, true, cx)),
            )
    }

    pub fn dashboard_view(&mut self, p: Palette, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self.prefs.focused;
        let primary = if focused {
            self.prefs.selected
        } else {
            self.prefs.widgets().next().unwrap()
        };
        let width = (f32::from(window.viewport_size().width) as usize)
            .saturating_sub(if self.prefs.top { 90 } else { 277 });
        self.dashboard
            .prepare(self.prefs.range, width, primary, focused);
        if self.dashboard.cache_key.is_some() {
            self.prefs.sync_adapters(&self.dashboard.hardware.adapters);
        }
        if cx.has_active_drag() {
            self.dashboard.hover = None;
        }
        let ranges = segments(p).children(RANGES.iter().enumerate().map(|(i, &(_, title))| {
            segment(("range", i), i == self.prefs.range, p)
                .child(title)
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.prefs.range = i;
                    app.dashboard.hover = None;
                    app.save(cx);
                }))
        }));
        let views =
            segments(p).children([(false, "grid"), (true, "panel")].map(|(value, name)| {
                segment(name, focused == value, p)
                    .px(px(9.))
                    .child(icon(
                        name,
                        15.,
                        if focused == value { p.accent } else { p.muted },
                    ))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.prefs.focused = value;
                        app.dashboard.hover = None;
                        app.save(cx);
                    }))
            }));
        let header = row()
            .w_full()
            .gap(px(12.))
            .child(semibold("Resource monitor", 22., p.text))
            .child(stretch())
            .child(ranges)
            .child(views);
        col()
            .size_full()
            .p(px(22.))
            .gap(px(16.))
            .child(header)
            .child(if focused {
                self.focus_view(p, window, cx)
            } else {
                self.grid_view(p, cx)
            })
            .when(self.dashboard.storage_error, |el| {
                el.child(label(
                    "Can’t save history. Monitoring in memory.",
                    12.,
                    p.alert,
                ))
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn compact_models_keep_the_part_number_and_gpu_vendor() {
        assert_eq!(
            cpu_model("12th Gen Intel(R) Core(TM) i5-12600K"),
            "i5-12600K"
        );
        assert_eq!(
            cpu_model("AMD Ryzen 7 9850X3D 8-Core Processor"),
            "7 9850X3D"
        );
        assert_eq!(cpu_model("Intel(R) Core(TM) Ultra 7 155H"), "Ultra 7 155H");
        assert_eq!(
            cpu_model("AMD Ryzen 5 5600G with Radeon Graphics"),
            "5 5600G"
        );
        assert_eq!(
            gpu_model("NVIDIA GeForce RTX 5070 Ti"),
            "NVIDIA RTX 5070 Ti"
        );
        assert_eq!(gpu_model("Radeon RX 7900 XTX"), "AMD RX 7900 XTX");
        assert_eq!(gpu_model("Intel(R) UHD Graphics 770"), "Intel UHD 770");
    }

    #[test]
    fn memory_speed_is_all_or_nothing() {
        let info = MemoryInfo {
            layout: "2×32 GB".into(),
            kind: "DDR5",
            speed: Some(6000),
        };
        assert_eq!(memory_model(&info, 0, |_| true), "2×32 GB DDR5  6000 MT/s");
        assert_eq!(memory_model(&info, 0, |_| false), "2×32 GB DDR5");
        assert_eq!(
            memory_model(&MemoryInfo::default(), 16 << 30, |_| true),
            "16.0 GB"
        );
    }

    #[test]
    fn drag_inserts_at_target_preserving_intermediate_order() {
        use Metric::*;
        let mut order = vec![Cpu, Gpu(0), Ram, Disk, Network];
        assert!(move_widget(&mut order, Cpu, Disk));
        assert_eq!(order, [Gpu(0), Ram, Disk, Cpu, Network]);
        assert!(move_widget(&mut order, Disk, Gpu(0)));
        assert_eq!(order, [Disk, Gpu(0), Ram, Cpu, Network]);
        assert!(!move_widget(&mut order, Cpu, Cpu));
        assert!(!move_widget(&mut order, Gpu(1), Ram));
    }
}
