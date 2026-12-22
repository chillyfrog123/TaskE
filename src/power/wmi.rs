//! Optional read-only interoperability with hardware monitors publishing WMI sensors.
//! COM and WMI run on a separate thread so slow or unavailable providers cannot
//! block TaskE's normal counters. No external service is launched by TaskE.
use crate::metrics::Hardware;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::System::{Com::*, Variant::*, Wmi::*},
    core::{BSTR, PCWSTR, w},
};

#[derive(Clone, Default)]
pub(super) struct Telemetry {
    pub cpu: Option<f64>,
    pub gpus: Vec<Option<f64>>,
}
pub(super) struct Reader {
    data: Arc<Mutex<Option<(Instant, Telemetry)>>>,
    stop: mpsc::Sender<()>,
}
impl Reader {
    pub fn start(hw: &Hardware) -> Option<Self> {
        let names: Vec<_> = hw.adapters.iter().map(|a| a.name.clone()).collect();
        let data = Arc::new(Mutex::new(None));
        let target = data.clone();
        let (stop, rx) = mpsc::channel();
        thread::Builder::new()
            .name("TaskE hardware sensors".into())
            .spawn(move || unsafe {
                if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                    return;
                }
                loop {
                    let result = query_providers(&names);
                    let delay = if result.is_some() { 2 } else { 30 };
                    *target.lock().unwrap() = result.map(|value| (Instant::now(), value));
                    if !matches!(
                        rx.recv_timeout(Duration::from_secs(delay)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
                CoUninitialize();
            })
            .ok()?;
        Some(Self { data, stop })
    }
    pub fn latest(&self) -> Option<Telemetry> {
        self.data
            .try_lock()
            .ok()?
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(8))
            .map(|(_, value)| value.clone())
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

fn query_providers(names: &[String]) -> Option<Telemetry> {
    for namespace in [r"ROOT\LibreHardwareMonitor", r"ROOT\OpenHardwareMonitor"] {
        if let Some(result) = query(namespace, names) {
            return Some(result);
        }
    }
    None
}
fn query(namespace: &str, names: &[String]) -> Option<Telemetry> {
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = BSTR::new();
        let service = locator
            .ConnectServer(
                &BSTR::from(namespace),
                &empty,
                &empty,
                &empty,
                0x80,
                &empty,
                None,
            )
            .ok()?;
        CoSetProxyBlanket(
            &service,
            10,
            0,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .ok()?;
        let hardware = rows(&service, "SELECT Identifier, Name FROM Hardware")?;
        let hardware: HashMap<_, _> = hardware
            .iter()
            .filter_map(|row| Some((string(row, w!("Identifier"))?, string(row, w!("Name"))?)))
            .collect();
        let sensors = rows(
            &service,
            "SELECT Parent, Name, Value FROM Sensor WHERE SensorType='Power'",
        )?;
        let mut cpu = HashMap::<String, f64>::new();
        let mut gpu = HashMap::<String, (u8, f64)>::new();
        for row in &sensors {
            let (Some(parent), Some(name), Some(value)) = (
                string(row, w!("Parent")),
                string(row, w!("Name")),
                number(row, w!("Value")),
            ) else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            let identifier = parent.to_ascii_lowercase();
            if (identifier.starts_with("/intelcpu/") || identifier.starts_with("/amdcpu/"))
                && matches!(
                    name.as_str(),
                    "cpu package" | "cpu package power" | "package"
                )
            {
                cpu.insert(parent, value);
            } else if identifier.starts_with("/gpu") {
                let rank = match name.as_str() {
                    "gpu total board power"
                    | "gpu board power"
                    | "gpu total card"
                    | "gpu total card power" => 3,
                    "gpu total power" | "gpu total" => 2,
                    "gpu power" | "gpu package power" | "gpu package" => 1,
                    _ => 0,
                };
                if rank > 0 && gpu.get(&parent).is_none_or(|(old, _)| rank > *old) {
                    gpu.insert(parent, (rank, value));
                }
            }
        }
        let gpu_watts = names
            .iter()
            .map(|name| {
                // Never guess which of two identical GPUs owns a WMI sensor.
                if names
                    .iter()
                    .filter(|other| other.eq_ignore_ascii_case(name))
                    .count()
                    != 1
                {
                    return None;
                }
                let mut matched = gpu.iter().filter(|(id, _)| {
                    hardware
                        .get(*id)
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                });
                let (_, (_, value)) = matched.next()?;
                if matched.next().is_some() {
                    None
                } else {
                    Some(*value)
                }
            })
            .collect::<Vec<_>>();
        let cpu = (!cpu.is_empty()).then(|| cpu.values().sum());
        (cpu.is_some() || gpu_watts.iter().any(Option::is_some)).then_some(Telemetry {
            cpu,
            gpus: gpu_watts,
        })
    }
}
fn rows(service: &IWbemServices, query: &str) -> Option<Vec<IWbemClassObject>> {
    unsafe {
        let enumerator = service
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0),
                None,
            )
            .ok()?;
        let mut result = Vec::new();
        loop {
            let mut row = [None];
            let mut count = 0;
            let status = enumerator.Next(500, &mut row, &mut count);
            if status.is_err() {
                return None;
            }
            if count == 0 {
                break;
            }
            if let Some(row) = row[0].take() {
                result.push(row);
            }
        }
        Some(result)
    }
}
fn string(row: &IWbemClassObject, key: PCWSTR) -> Option<String> {
    unsafe {
        let mut value = VARIANT::default();
        row.Get(key, 0, &mut value, None, None).ok()?;
        let result = VariantToStringAlloc(&value).ok().and_then(|s| {
            let result = s.to_string().ok();
            CoTaskMemFree(Some(s.0.cast()));
            result
        });
        let _ = VariantClear(&mut value);
        result
    }
}
fn number(row: &IWbemClassObject, key: PCWSTR) -> Option<f64> {
    unsafe {
        let mut value = VARIANT::default();
        row.Get(key, 0, &mut value, None, None).ok()?;
        let result = VariantToDouble(&value)
            .ok()
            .filter(|v| v.is_finite() && *v > 0. && *v < 2000.);
        let _ = VariantClear(&mut value);
        result
    }
}
