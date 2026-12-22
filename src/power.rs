pub mod journal;
mod wmi;
use crate::metrics::{GpuSample, Hardware, Sample};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::{CString, c_void},
    path::Path,
    time::Instant,
};
use windows_sys::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::*,
    },
    core::{s, w},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub price: f64,
    pub currency: usize,
    pub efficiency: f64,
    pub cpu_peak: f64,
    pub gpu_peak: f64,
    pub other: f64,
    pub excluded: [bool; 4],
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            price: 1.0,
            currency: 0,
            efficiency: 90.,
            cpu_peak: 95.,
            gpu_peak: 150.,
            other: 25.,
            excluded: [false; 4],
        }
    }
}
impl Config {
    pub fn currency(&self) -> &'static str {
        ["PLN", "EUR", "USD", "GBP"][self.currency.min(3)]
    }
    pub fn validate(&mut self) {
        let d = Self::default();
        for (v, fallback, min, max) in [
            (&mut self.price, d.price, 0., 1000.),
            (&mut self.efficiency, d.efficiency, 50., 100.),
            (&mut self.cpu_peak, d.cpu_peak, 5., 1000.),
            (&mut self.gpu_peak, d.gpu_peak, 5., 1500.),
            (&mut self.other, d.other, 0., 500.),
        ] {
            *v = if v.is_finite() {
                v.clamp(min, max)
            } else {
                fallback
            };
        }
        self.currency = self.currency.min(3);
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Component {
    pub name: String,
    pub watts: f64,
    pub measured: bool,
    pub average_watts: Option<f64>,
}
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Reading {
    pub parts: Vec<Component>,
    pub watts: f64,
}
impl Component {
    fn energy_watts(&self) -> f64 {
        self.average_watts.unwrap_or(self.watts)
    }
}
impl Reading {
    fn energy_watts(&self) -> f64 {
        if self.parts.is_empty() {
            self.watts
        } else {
            self.parts.iter().map(Component::energy_watts).sum()
        }
    }
}

// NVML is optional, loaded from the system directory. Match physical PCI slots
// instead of assuming Windows and NVIDIA enumerate adapters in the same order.
type Device = *mut c_void;
type Query = unsafe extern "C" fn(Device, *mut u32) -> i32;
type FieldQuery = unsafe extern "C" fn(Device, i32, *mut FieldValue) -> i32;
const POWER_AVERAGE: u32 = 185;
const POWER_INSTANT: u32 = 186;
// nvmlFieldValue_t (Windows ABI). The value union is eight bytes; the
// power fields return milliwatts in NVML_VALUE_TYPE_UNSIGNED_INT.
#[repr(C)]
#[derive(Default)]
struct FieldValue {
    field_id: u32,
    scope_id: u32,
    timestamp: i64,
    latency: i64,
    value_type: i32,
    status: i32,
    value: u64,
}
impl FieldValue {
    fn watts(&self) -> Option<f64> {
        if self.status != 0 {
            return None;
        }
        let milliwatts = match self.value_type {
            1 | 2 => u64::from(self.value as u32),
            3 => self.value,
            _ => return None,
        };
        (milliwatts < 2_000_000).then_some(milliwatts as f64 / 1000.)
    }
}
#[derive(Clone, Copy, Debug)]
struct GpuPower {
    instant: f64,
    average: Option<f64>,
}

struct Nvml {
    module: HMODULE,
    shutdown: unsafe extern "C" fn() -> i32,
    power: Query,
    fields: Option<FieldQuery>,
    devices: Vec<Option<Device>>,
}
impl Nvml {
    fn open(hw: &Hardware) -> Option<Self> {
        unsafe {
            let module = LoadLibraryExW(
                w!("nvml.dll"),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            let result = (|| {
                let init: unsafe extern "C" fn() -> i32 =
                    std::mem::transmute(GetProcAddress(module, s!("nvmlInit_v2"))?);
                let shutdown = std::mem::transmute(GetProcAddress(module, s!("nvmlShutdown"))?);
                let power =
                    std::mem::transmute(GetProcAddress(module, s!("nvmlDeviceGetPowerUsage"))?);
                let fields = GetProcAddress(module, s!("nvmlDeviceGetFieldValues"))
                    .map(|proc| std::mem::transmute::<_, FieldQuery>(proc));
                let get: unsafe extern "C" fn(*const i8, *mut Device) -> i32 = std::mem::transmute(
                    GetProcAddress(module, s!("nvmlDeviceGetHandleByPciBusId_v2"))?,
                );
                if init() != 0 {
                    return None;
                }
                let devices = hw
                    .adapters
                    .iter()
                    .map(|a| {
                        let mut fields = a.id.split('-');
                        let bus = u32::from_str_radix(fields.next()?, 16).ok()?;
                        let dev = u32::from_str_radix(fields.next()?, 16).ok()?;
                        let fun = u32::from_str_radix(fields.next()?, 16).ok()?;
                        if fields.next()? != "10de" {
                            return None;
                        }
                        let pci =
                            CString::new(format!("00000000:{bus:02x}:{dev:02x}.{fun}")).ok()?;
                        let mut device = std::ptr::null_mut();
                        (get(pci.as_ptr(), &mut device) == 0 && !device.is_null()).then_some(device)
                    })
                    .collect();
                Some(Self {
                    module,
                    shutdown,
                    power,
                    fields,
                    devices,
                })
            })();
            if result.is_none() {
                FreeLibrary(module);
            }
            result
        }
    }
    fn watts(&self, i: usize) -> Option<GpuPower> {
        let device = *self.devices.get(i)?.as_ref()?;
        if let Some(query) = self.fields {
            let mut fields = [
                FieldValue {
                    field_id: POWER_INSTANT,
                    ..Default::default()
                },
                FieldValue {
                    field_id: POWER_AVERAGE,
                    ..Default::default()
                },
            ];
            if unsafe { query(device, 2, fields.as_mut_ptr()) } == 0 {
                let instant = fields[0].watts();
                let average = fields[1].watts();
                if let Some(value) = instant.or(average) {
                    return Some(GpuPower {
                        instant: value,
                        average,
                    });
                }
            }
        }
        // Older NVML versions expose only the legacy power query.
        let mut mw = 0;
        (unsafe { (self.power)(device, &mut mw) } == 0 && mw < 2_000_000).then_some(GpuPower {
            instant: mw as f64 / 1000.,
            average: None,
        })
    }
}
impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            FreeLibrary(self.module);
        }
    }
}
pub struct Sensor {
    nvml: Option<Nvml>,
    wmi: Option<wmi::Reader>,
}
impl Sensor {
    pub fn new(hw: &Hardware) -> Self {
        Self {
            nvml: Nvml::open(hw),
            wmi: wmi::Reader::start(hw),
        }
    }
    pub fn sample(
        &self,
        hw: &Hardware,
        sample: Sample,
        gpus: &[GpuSample],
        config: &Config,
    ) -> Option<Reading> {
        if !config.enabled || (!config.excluded[0] && !sample.cpu.is_finite()) {
            return None;
        }
        let estimate = |usage: f32, peak: f64, idle: f64| {
            idle + (peak - idle) * f64::from(usage.clamp(0., 100.)) / 100.
        };
        let package_usage = hw
            .adapters
            .iter()
            .zip(gpus)
            .filter(|(adapter, _)| adapter.shared)
            .map(|(_, gpu)| gpu.usage)
            .filter(|v| v.is_finite())
            .fold(sample.cpu, f32::max);
        let telemetry = self.wmi.as_ref().and_then(|reader| reader.latest());
        let measured_cpu = telemetry.as_ref().and_then(|data| data.cpu);
        let mut parts = Vec::new();
        if !config.excluded[0] {
            parts.push(Component {
                name: "CPU package (incl. integrated graphics)".into(),
                watts: measured_cpu.unwrap_or_else(|| {
                    estimate(package_usage, config.cpu_peak, config.cpu_peak * 0.10)
                }),
                measured: measured_cpu.is_some(),
                average_watts: None,
            });
        }
        for (i, adapter) in hw.adapters.iter().enumerate() {
            if config.excluded[1] || adapter.shared {
                continue;
            }
            let nvml = self.nvml.as_ref().and_then(|n| n.watts(i));
            let measured = nvml.map(|power| power.instant).or_else(|| {
                telemetry
                    .as_ref()
                    .and_then(|d| d.gpus.get(i).copied().flatten())
            });
            let watts = match measured {
                Some(w) => w,
                None => {
                    let usage = gpus.get(i)?.usage;
                    if !usage.is_finite() {
                        return None;
                    }
                    estimate(usage, config.gpu_peak, config.gpu_peak * 0.08)
                }
            };
            parts.push(Component {
                name: if hw
                    .adapters
                    .iter()
                    .filter(|a| a.name == adapter.name)
                    .count()
                    > 1
                {
                    format!("{} ({})", adapter.name, i + 1)
                } else {
                    adapter.name.clone()
                },
                watts,
                measured: measured.is_some(),
                average_watts: nvml.and_then(|power| power.average),
            });
        }
        if !config.excluded[2] {
            parts.push(Component {
                name: "Motherboard, RAM, drives & fans".into(),
                watts: config.other,
                measured: false,
                average_watts: None,
            });
        }
        let dc: f64 = parts.iter().map(|p| p.watts).sum();
        if config.excluded[3] {
            return Some(Reading { parts, watts: dc });
        }
        let average_dc: f64 = parts.iter().map(Component::energy_watts).sum();
        let watts = dc * 100. / config.efficiency;
        parts.push(Component {
            name: "Power supply losses".into(),
            watts: watts - dc,
            measured: false,
            average_watts: Some(average_dc * (100. / config.efficiency - 1.)),
        });
        Some(Reading { parts, watts })
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug)]
pub struct Bucket {
    pub wh: f64,
    pub secs: f64,
}
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    sequence: u64,
    #[serde(default)]
    reset_id: u64,
    #[serde(default)]
    anchor: Option<(i64, Reading)>,
    days: BTreeMap<String, f64>,
    hours: BTreeMap<i64, Bucket>,
    #[serde(default)]
    component_hours: BTreeMap<String, BTreeMap<i64, Bucket>>,
    #[serde(default)]
    recent: VecDeque<(i64, Option<f64>, f64)>,
    #[serde(default)]
    component_recent: BTreeMap<String, VecDeque<(i64, Option<f64>, f64)>>,
}
#[derive(Default)]
pub struct History {
    stored: Stored,
    pub latest: Option<Reading>,
    previous: Option<(Instant, i64, Reading)>,
    last_save: Option<Instant>,
    pub error: bool,
    pub service_status: Option<&'static str>,
    unreadable: bool,
}
impl History {
    pub fn open(dir: &Path) -> Self {
        match crate::storage::load(dir, "power") {
            Ok(stored) => Self {
                stored,
                ..Default::default()
            },
            Err(_) => Self {
                error: true,
                unreadable: true,
                ..Default::default()
            },
        }
    }
    pub fn record(&mut self, reading: Option<Reading>, at: i64, now: Instant, limit: f64) {
        if self
            .stored
            .recent
            .back()
            .is_some_and(|(last, _, _)| *last > at)
        {
            self.stored.recent.clear();
            self.stored.component_recent.clear();
            self.previous = None;
        }
        let mut interval_wh = 0.;
        let mut part_wh = BTreeMap::new();
        if let Some(r) = &reading {
            if let Some((prev_time, prev_at, ref prev)) = self.previous {
                let secs = now.duration_since(prev_time).as_secs_f64();
                if secs > 0.
                    && secs <= limit
                    && at >= prev_at
                    && (at - prev_at) as f64 / 1000. <= limit + 1.
                {
                    let wh = (prev.energy_watts() + r.energy_watts()) * 0.5 * secs / 3600.;
                    interval_wh = wh;
                    for part in &r.parts {
                        if let Some(last) = prev.parts.iter().find(|p| p.name == part.name) {
                            part_wh.insert(
                                part.name.clone(),
                                (last.energy_watts() + part.energy_watts()) * 0.5 * secs / 3600.,
                            );
                        }
                    }
                    // Attribute intervals at local midnight and UTC hour boundaries.
                    let start = at as f64 / 1000. - secs;
                    let mut t = start;
                    while t < at as f64 / 1000. {
                        let hour = (t.floor() as i64).div_euclid(3600) * 3600;
                        let zoned = jiff::Timestamp::from_second(t.floor() as i64)
                            .unwrap()
                            .to_zoned(jiff::tz::TimeZone::system());
                        let midnight = zoned
                            .tomorrow()
                            .ok()
                            .and_then(|z| z.start_of_day().ok())
                            .map_or(f64::INFINITY, |z| z.timestamp().as_second() as f64);
                        let end = ((hour + 3600) as f64).min(midnight);
                        let next = end.min(at as f64 / 1000.);
                        let portion = (next - t) / secs;
                        let date = zoned.date().to_string();
                        *self.stored.days.entry(date).or_default() += wh * portion;
                        let bucket = self.stored.hours.entry(hour).or_default();
                        bucket.wh += wh * portion;
                        bucket.secs += secs * portion;
                        for (name, wh) in &part_wh {
                            let bucket = self
                                .stored
                                .component_hours
                                .entry(name.clone())
                                .or_default()
                                .entry(hour)
                                .or_default();
                            bucket.wh += wh * portion;
                            bucket.secs += secs * portion;
                        }
                        t = next;
                    }
                }
            }
            self.previous = Some((now, at, r.clone()));
            for part in &r.parts {
                self.stored
                    .component_recent
                    .entry(part.name.clone())
                    .or_default()
                    .push_back((
                        at,
                        Some(part.watts),
                        part_wh.get(&part.name).copied().unwrap_or_default(),
                    ));
            }
            self.stored
                .recent
                .push_back((at, Some(r.watts), interval_wh));
        } else {
            self.previous = None;
            for points in self.stored.component_recent.values_mut() {
                points.push_back((at, None, 0.));
            }
            self.stored.recent.push_back((at, None, 0.));
        }
        self.latest = reading;
        while self
            .stored
            .recent
            .front()
            .is_some_and(|(t, _, _)| *t < at - 3600_000)
        {
            self.stored.recent.pop_front();
        }
        self.stored
            .hours
            .retain(|t, _| *t >= at / 1000 - 32 * 86400);
        for points in self.stored.component_recent.values_mut() {
            while points.front().is_some_and(|(t, _, _)| *t < at - 3600_000) {
                points.pop_front();
            }
        }
        for hours in self.stored.component_hours.values_mut() {
            hours.retain(|t, _| *t >= at / 1000 - 32 * 86400);
        }
        self.stored
            .component_hours
            .retain(|_, hours| !hours.is_empty());
    }
    pub fn totals(&self) -> [f64; 4] {
        self.totals_on(jiff::Zoned::now().date())
    }
    fn totals_on(&self, date: jiff::civil::Date) -> [f64; 4] {
        let today = date.to_string();
        let week = date
            .checked_sub(jiff::Span::new().days(date.weekday().to_monday_zero_offset() as i64))
            .unwrap_or(date)
            .to_string();
        let month = date.first_of_month().to_string();
        let mut total = [0.; 4];
        for (day, value) in &self.stored.days {
            total[3] += value;
            if day <= &today {
                if day >= &month {
                    total[2] += value;
                }
                if day >= &week {
                    total[1] += value;
                }
                if day == &today {
                    total[0] += value;
                }
            }
        }
        total.map(|v| v / 1000.)
    }
    pub fn points(&self, seconds: i64, energy: bool, component: Option<&str>) -> Vec<(i64, f64)> {
        let now = jiff::Timestamp::now().as_millisecond();
        let start = now - seconds * 1000;
        let mut result = Vec::new();
        let mut sum = 0.;
        let mut previous = None;
        let mut append = |at: i64, watts: f64, wh: f64, gap: i64| {
            if at < start || at > now {
                return;
            }
            if previous.is_some_and(|last| at - last > gap) {
                result.push((at, f64::NAN));
            }
            sum += wh / 1000.;
            result.push((
                at,
                if energy && watts.is_finite() {
                    sum
                } else {
                    watts
                },
            ));
            previous = Some(at);
        };
        if seconds <= 3600 {
            let recent = match component {
                None => Some(&self.stored.recent),
                Some(name) => self.stored.component_recent.get(name),
            };
            for &(at, w, wh) in recent.into_iter().flatten() {
                append(at, w.unwrap_or(f64::NAN), wh, 6000);
            }
        } else {
            let hours = match component {
                None => Some(&self.stored.hours),
                Some(name) => self.stored.component_hours.get(name),
            };
            for (&at, b) in hours.into_iter().flatten() {
                append(at * 1000, b.wh * 3600. / b.secs, b.wh, 3600_000);
            }
        }
        result
    }
    pub fn flush(&mut self, dir: &Path) {
        if self.unreadable {
            self.last_save = Some(Instant::now());
            return;
        }
        let result = crate::storage::save(dir, "power", &self.stored);
        self.error = result.is_err();
        self.last_save = Some(Instant::now());
    }
    pub fn checkpoint(&mut self, dir: &Path) {
        if self.last_save.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            self.flush(dir);
        }
    }
    pub fn reset(&mut self, dir: &Path) {
        *self = Self::default();
        self.flush(dir);
    }
    pub fn disconnect(&mut self) {
        self.previous = None;
        self.latest = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn estimates_and_efficiency_include_integrated_gpu_once() {
        let hw = Hardware {
            adapters: vec![
                crate::metrics::Adapter {
                    shared: true,
                    ..Default::default()
                },
                crate::metrics::Adapter {
                    name: "Discrete".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let sensor = Sensor {
            nvml: None,
            wmi: None,
        };
        let config = Config {
            cpu_peak: 100.,
            gpu_peak: 200.,
            other: 20.,
            efficiency: 80.,
            ..Default::default()
        };
        let gpus = [
            GpuSample {
                usage: 100.,
                memory: 0.,
            },
            GpuSample {
                usage: 50.,
                memory: 0.,
            },
        ];
        let result = sensor
            .sample(
                &hw,
                Sample {
                    cpu: 50.,
                    ..Default::default()
                },
                &gpus,
                &config,
            )
            .unwrap();
        let mut filtered = config.clone();
        filtered.excluded = [true, false, true, true];
        let gpu_only = sensor
            .sample(
                &hw,
                Sample {
                    cpu: f32::NAN,
                    ..Default::default()
                },
                &gpus,
                &filtered,
            )
            .unwrap();
        assert_eq!(gpu_only.parts.len(), 1);
        assert_eq!(gpu_only.watts, 108.);
        filtered.excluded = [false, true, true, false];
        let cpu_only = sensor
            .sample(
                &hw,
                Sample {
                    cpu: 50.,
                    ..Default::default()
                },
                &gpus,
                &filtered,
            )
            .unwrap();
        assert_eq!(cpu_only.parts.len(), 2);
        assert_eq!(cpu_only.watts, 125.);
        assert_eq!(result.parts.len(), 4);
        assert_eq!(result.parts[0].watts, 100.);
        assert_eq!(result.parts[1].watts, 108.);
        assert!((result.watts - 285.).abs() < 1e-8);
        assert!(
            sensor
                .sample(
                    &hw,
                    Sample {
                        cpu: f32::NAN,
                        ..Default::default()
                    },
                    &gpus,
                    &config
                )
                .is_none()
        );
    }

    #[test]
    fn energy_accumulates_only_contiguous_samples_and_persists() {
        let dir = std::env::temp_dir().join(format!("taske-power-test-{}", std::process::id()));
        let mut history = History::default();
        let now = Instant::now();
        let at = jiff::Timestamp::now().as_millisecond() - 100_000;
        let reading = || {
            Some(Reading {
                watts: 360.,
                parts: vec![],
            })
        };
        history.record(reading(), at, now, 2.);
        history.record(reading(), at + 1000, now + Duration::from_secs(1), 2.);
        history.record(reading(), at + 50_000, now + Duration::from_secs(50), 2.);
        history.record(None, at + 51_000, now + Duration::from_secs(51), 2.);
        history.record(reading(), at + 52_000, now + Duration::from_secs(52), 2.);
        assert!((history.totals()[3] - 0.0001).abs() < 1e-10);
        history.flush(&dir);
        assert!(!history.error);
        let mut restored = History::open(&dir);
        assert!((restored.totals()[3] - 0.0001).abs() < 1e-10);
        restored.reset(&dir);
        assert_eq!(History::open(&dir).totals(), [0.; 4]);
        fs::remove_file(dir.join("power.json")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn short_graphs_and_totals_survive_abrupt_restart_without_counting_offline_time() {
        let dir = std::env::temp_dir().join(format!("taske-power-restart-{}", std::process::id()));
        let at = jiff::Timestamp::now().as_millisecond() - 20_000;
        let clock = Instant::now();
        let mut history = History::open(&dir);
        let reading = || {
            Some(Reading {
                watts: 360.,
                parts: vec![Component {
                    name: "GPU".into(),
                    watts: 360.,
                    measured: true,
                    average_watts: None,
                }],
            })
        };
        history.record(reading(), at, clock, 2.);
        history.record(reading(), at + 1000, clock + Duration::from_secs(1), 2.);
        history.record(None, at + 2000, clock + Duration::from_secs(2), 2.);
        history.flush(&dir);
        let previous = history.totals();
        drop(history);
        let mut restored = History::open(&dir);
        assert_eq!(restored.totals(), previous);
        for component in [None, Some("GPU")] {
            let graph = restored.points(60, false, component);
            assert_eq!(graph.len(), 3);
            assert_eq!(graph[1].1, 360.);
            assert!(graph[2].1.is_nan());
        }
        restored.record(reading(), at + 10_000, clock + Duration::from_secs(10), 2.);
        assert_eq!(restored.totals(), previous);
        restored.record(reading(), at + 11_000, clock + Duration::from_secs(11), 2.);
        assert!((restored.totals()[3] - 2. * previous[3]).abs() < 1e-10);
        restored.flush(&dir);
        assert_eq!(History::open(&dir).totals(), restored.totals());
        fs::remove_file(dir.join("power.json")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn gpu_field_status_units_and_energy_average_are_respected() {
        let field = FieldValue {
            field_id: POWER_INSTANT,
            value_type: 1,
            status: 0,
            value: 149_557,
            ..Default::default()
        };
        assert_eq!(std::mem::size_of::<FieldValue>(), 40);
        assert_eq!(field.watts(), Some(149.557));
        assert!(FieldValue { status: 3, ..field }.watts().is_none());
        let reading = Reading {
            watts: 150.,
            parts: vec![Component {
                name: "GPU".into(),
                watts: 150.,
                measured: true,
                average_watts: Some(90.),
            }],
        };
        let mut history = History::default();
        let now = Instant::now();
        let at = jiff::Timestamp::now().as_millisecond() - 1000;
        history.record(Some(reading.clone()), at, now, 2.);
        history.record(Some(reading), at + 1000, now + Duration::from_secs(1), 2.);
        assert_eq!(history.latest.as_ref().unwrap().watts, 150.);
        assert!((history.totals()[3] - 90. / 3_600_000.).abs() < 1e-10);
        assert_eq!(history.stored.recent.back().unwrap().1, Some(150.));
    }

    #[test]
    fn periods_use_local_calendar_days_and_monday_weeks() {
        let mut history = History::default();
        for (day, wh) in [
            ("2026-11-29", 1000.),
            ("2026-11-30", 2000.),
            ("2026-12-01", 3000.),
            ("2026-12-02", 4000.),
        ] {
            history.stored.days.insert(day.into(), wh);
        }
        assert_eq!(
            history.totals_on(jiff::civil::date(2026, 12, 2)),
            [4., 9., 7., 10.]
        );
    }

    #[test]
    #[ignore = "Queries live GPU hardware and samples power"]
    fn live_power() {
        let mut sampler = crate::metrics::Sampler::new();
        let sensor = Sensor::new(sampler.hardware());
        let config = Config::default();
        let mut history = History::default();
        for _ in 0..5 {
            std::thread::sleep(Duration::from_secs(1));
            let sample = sampler.sample();
            let reading = sensor.sample(sampler.hardware(), sample, sampler.gpus(), &config);
            eprintln!("{reading:?}");
            history.record(
                reading,
                jiff::Timestamp::now().as_millisecond(),
                Instant::now(),
                2.,
            );
        }
        assert!(history.latest.is_some());
        assert!(history.totals()[3] > 0.);
    }
}
