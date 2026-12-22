use crate::{history::Frame, ui::Palette};
use gpui::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Metric {
    #[default]
    Cpu,
    Gpu(usize),
    Vram(usize),
    Ram,
    Disk,
    Network,
}

pub const ALL: [Metric; 5] = [
    Metric::Cpu,
    Metric::Gpu(0),
    Metric::Ram,
    Metric::Disk,
    Metric::Network,
];
pub const RANGES: [(i64, &str); 5] = [
    (60, "60s"),
    (300, "5m"),
    (3600, "1h"),
    (21600, "6h"),
    (43200, "12h"),
];

impl Metric {
    pub fn name(self) -> String {
        match self {
            Self::Cpu => "CPU".into(),
            Self::Gpu(i) => format!("GPU {i}"),
            Self::Vram(_) => "VRAM".into(),
            Self::Ram => "RAM".into(),
            Self::Disk => "Disk".into(),
            Self::Network => "Network".into(),
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu(_) => "gpu",
            Self::Ram | Self::Vram(_) => "ram",
            Self::Disk => "disk",
            Self::Network => "network",
        }
    }
    pub fn key(self) -> usize {
        match self {
            Self::Cpu => 0,
            Self::Ram => 1,
            Self::Disk => 2,
            Self::Network => 3,
            Self::Gpu(i) => 4 + 2 * i,
            Self::Vram(i) => 5 + 2 * i,
        }
    }
    pub fn color(self, p: Palette) -> Rgba {
        match self {
            Self::Cpu => p.lines[0],
            Self::Ram => p.lines[2],
            Self::Disk => p.lines[3],
            Self::Network => p.lines[4],
            Self::Gpu(i) | Self::Vram(i) => match i % 4 {
                0 => p.lines[1],
                1 => rgb(if p.light { 0x137f79 } else { 0x53d5bd }),
                2 => rgb(if p.light { 0xba6b18 } else { 0xeeb670 }),
                _ => rgb(if p.light { 0xb74494 } else { 0xef88cb }),
            },
        }
    }
    pub fn value(self, frame: &Frame) -> f32 {
        let s = &frame.base;
        match self {
            Self::Cpu => s.cpu,
            Self::Ram => s.ram,
            Self::Disk => s.disk,
            Self::Network => s.rx + s.tx,
            Self::Gpu(i) => frame.gpus.get(i).map_or(f32::NAN, |g| g.usage),
            Self::Vram(i) => frame.gpus.get(i).map_or(f32::NAN, |g| g.memory),
        }
    }
    pub fn format(self, value: f32) -> String {
        if !value.is_finite() {
            return "—".into();
        }
        if matches!(self, Self::Vram(_)) {
            memory(value)
        } else if self == Self::Network {
            rate(value)
        } else if value > 0. && value < 1. {
            format!("{value:.1}%")
        } else {
            format!("{value:.0}%")
        }
    }
}
pub fn memory(n: f32) -> String {
    if !n.is_finite() || n < 0. {
        return "—".into();
    }
    if n < 1_073_741_824. {
        format!("{:.0} MB", n / 1_048_576.)
    } else {
        format!("{:.1} GB", n / 1_073_741_824.)
    }
}
pub fn rate(mut n: f32) -> String {
    if !n.is_finite() {
        return "—".into();
    }
    for unit in ["B/s", "KB/s", "MB/s", "GB/s"] {
        if n < 1000. || unit == "GB/s" {
            return if unit == "B/s" || n >= 100. {
                format!("{n:.0} {unit}")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1000.;
    }
    unreachable!()
}

#[derive(Default)]
pub struct Series {
    points: Vec<(f32, f32)>,
    pub average: f32,
    pub peak: f32,
    pub low: f32,
    pub scale: f32,
}

impl Series {
    pub fn power(points: Vec<(f32, f32)>, scale: f32) -> Self {
        Self {
            points,
            scale,
            ..Default::default()
        }
    }
    // At long ranges keep chronological minima and maxima per horizontal bucket.
    // NaN separators prevent drawing across sleep, shutdown, or a failed counter.
    pub fn build(
        samples: &VecDeque<Frame>,
        metric: Metric,
        end: i64,
        seconds: i64,
        width: usize,
    ) -> Self {
        let seconds = seconds * 2;
        let start = end - seconds + 1;
        let begin = samples.partition_point(|s| s.tick < start);
        let bucket = ((seconds as usize).div_ceil(width.max(1))) as i64;
        let mut points = Vec::with_capacity((samples.len() - begin).min(2 * width + 2));
        let mut prev = None;
        let mut unavailable = false;
        let mut high = f32::NEG_INFINITY;
        let mut low = f32::INFINITY;
        let mut sum = 0_f64;
        let mut count = 0;
        let mut min = (0, 0.);
        let mut max = (0, 0.);
        let push = |pts: &mut Vec<(f32, f32)>, (at, value): (i64, f32)| {
            pts.push(((at - start) as f32 / (seconds - 1) as f32, value));
        };
        let emit = |pts: &mut Vec<(f32, f32)>, min: (i64, f32), max: (i64, f32)| {
            if min.0 < max.0 {
                push(pts, min);
                push(pts, max);
            } else {
                push(pts, max);
                if min.0 != max.0 {
                    push(pts, min)
                }
            }
        };
        for s in samples.range(begin..) {
            if s.tick > end {
                break;
            }
            let v = metric.value(s);
            if !v.is_finite() {
                unavailable = true;
                continue;
            }
            let pair = (s.tick, v);
            let mut fresh = true;
            if let Some(last) = prev {
                // Allow half a second of scheduling jitter, but never bridge
                // a full missed interval or a known unavailable reading.
                let tolerance = i64::from(s.step > 1);
                if unavailable || s.tick - last > i64::from(s.step) + tolerance {
                    emit(&mut points, min, max);
                    points.push((0., f32::NAN));
                } else if (last - start) / bucket != (s.tick - start) / bucket {
                    emit(&mut points, min, max);
                } else {
                    if v < min.1 {
                        min = pair
                    }
                    if v >= max.1 {
                        max = pair
                    }
                    fresh = false;
                }
            }
            if fresh {
                min = pair;
                max = pair;
            }
            prev = Some(s.tick);
            unavailable = false;
            low = low.min(v);
            high = high.max(v);
            sum += v as f64;
            count += 1;
        }
        if prev.is_some() {
            emit(&mut points, min, max);
        }
        if count == 0 {
            high = f32::NAN;
            low = f32::NAN;
        }
        let scale = if metric == Metric::Network {
            nice_ceiling(high)
        } else {
            100.
        };
        Self {
            points,
            average: (sum / count as f64) as f32,
            peak: high,
            low,
            scale,
        }
    }

    pub fn paint(
        &self,
        b: Bounds<Pixels>,
        win: &mut Window,
        p: Palette,
        color: Rgba,
        small: bool,
        hover: Option<f32>,
    ) {
        let w = f32::from(b.size.width);
        let h = f32::from(b.size.height);
        if w < 4. || h < 4. {
            return;
        }
        let origin = b.origin;
        let pt = |x: f32, y: f32| origin + point(px(x), px(y));
        if !small {
            let nx = (w / 58.).round().max(4.) as i32;
            let ny = (h / 40.).round().clamp(3., 9.) as i32;
            let grid = p.muted.alpha(if p.light { 0.12 } else { 0.105 });
            for i in 0..=nx {
                let x = ((w - 1.) * i as f32 / nx as f32).round();
                win.paint_quad(fill(Bounds::new(pt(x, 0.), size(px(1.), px(h))), grid));
            }
            for i in 0..=ny {
                let y = ((h - 1.) * i as f32 / ny as f32).round();
                win.paint_quad(fill(Bounds::new(pt(0., y), size(px(w), px(1.))), grid));
            }
        }
        if self.scale > 0. {
            let mut stroke = PathBuilder::stroke(px(if small { 1.35 } else { 1.8 }));
            let mut area = PathBuilder::fill();
            let xy = |(x, y): (f32, f32)| {
                pt(
                    1. + x * (w - 2.),
                    1. + (1. - (y / self.scale).clamp(0., 1.)) * (h - 2.),
                )
            };
            for chunk in self
                .points
                .split(|(_, y)| y.is_nan())
                .filter(|c| !c.is_empty())
            {
                let first = xy(chunk[0]);
                stroke.move_to(first);
                area.move_to(point(first.x, origin.y + px(h)));
                area.line_to(first);
                if chunk.len() == 1 {
                    stroke.line_to(first - point(px(1.5), px(0.)));
                }
                for &v in &chunk[1..] {
                    let pos = xy(v);
                    stroke.line_to(pos);
                    area.line_to(pos);
                }
                let last = xy(*chunk.last().unwrap());
                area.line_to(point(last.x, origin.y + px(h)));
                area.close();
            }
            if !self.points.is_empty() {
                let gradient = linear_gradient(
                    180.,
                    linear_color_stop(color.alpha(0.27), 0.),
                    linear_color_stop(color.alpha(0.055), 1.),
                );
                if let Ok(path) = area.build() {
                    win.paint_path(path, gradient)
                }
                if let Ok(path) = stroke.build() {
                    win.paint_path(path, color)
                }
            }
        }
        if let Some(hx) = hover {
            win.paint_quad(fill(
                Bounds::new(pt((hx * (w - 1.)).round(), 0.), size(px(1.), px(h))),
                p.text.alpha(0.65),
            ));
        }
    }
}

fn nice_ceiling(peak: f32) -> f32 {
    let v = peak.max(1000.);
    let base = 10f32.powf(v.log10().floor());
    let ratio = v / base;
    base * if ratio <= 1. {
        1.
    } else if ratio <= 2. {
        2.
    } else if ratio <= 5. {
        5.
    } else {
        10.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::Sample;
    use core::prelude::v1::test;
    #[test]
    fn delayed_readings_stay_connected_but_missing_data_breaks_the_line() {
        for step in [1u8, 2, 4, 10] {
            let interval = i64::from(step);
            let mut tick = 0;
            let data = [
                (interval, 1.),
                (interval + 1, 2.),
                (2 * interval, 3.),
                (1, f32::NAN),
                (1, 4.),
            ]
            .map(|(delta, cpu)| {
                tick += delta;
                Frame {
                    tick,
                    step,
                    ..Sample {
                        cpu,
                        ..Default::default()
                    }
                    .into()
                }
            })
            .into();
            let series = Series::build(&data, Metric::Cpu, tick, 60, 634);
            let gaps = series.points.iter().filter(|(_, y)| y.is_nan()).count();
            assert_eq!(gaps, if step == 1 { 3 } else { 2 });
            assert_eq!(series.average, 2.5);
        }
    }

    #[test]
    fn bounded_graph_retains_spikes_and_gaps() {
        let data = (1..=43200)
            .filter(|i| *i != 23000)
            .map(|at| Sample {
                at,
                cpu: if at == 45 { 93. } else { 1. },
                ..Default::default()
            })
            .map(Frame::from)
            .collect();
        let s = Series::build(&data, Metric::Cpu, 86400, 43200, 634);
        assert!(s.points.len() <= 1271);
        assert!(s.points.iter().any(|&(_, y)| y == 93.));
        assert_eq!(s.points.iter().filter(|(_, y)| y.is_nan()).count(), 1);
        assert_eq!(s.low, 1.);
        assert_eq!(s.peak, 93.);
        assert!((s.average - (1. + 92. / 43199.)).abs() < 0.0001);
    }
    #[test]
    fn range_and_units() {
        let data = [
            Sample {
                at: 100,
                cpu: 94.,
                ..Default::default()
            },
            Sample {
                at: 160,
                cpu: 12.,
                ..Default::default()
            },
        ]
        .map(Frame::from)
        .into();
        let s = Series::build(&data, Metric::Cpu, 320, 60, 300);
        assert_eq!(s.points, [(1., 12.)]);
        assert_eq!(rate(3_100_000.), "3.1 MB/s");
        assert_eq!(Metric::Gpu(0).format(f32::NAN), "—");
    }
}
