#![windows_subsystem = "windows"]
#![allow(dead_code)]
mod metrics;
mod power;
mod storage;
use power::{
    Config, Sensor,
    journal::{Writer, root},
};
use std::{
    ffi::c_void,
    fs, io,
    ptr::null_mut,
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{Win32::System::Services::*, core::w};
static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn report(state: u32, error: u32) {
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: error,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            15000
        } else {
            0
        },
        ..Default::default()
    };
    unsafe {
        SetServiceStatus(STATUS.load(Ordering::Acquire), &st);
    }
}
unsafe extern "system" fn control(code: u32) {
    if matches!(code, SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN) {
        report(SERVICE_STOP_PENDING, 0);
        STOP.store(true, Ordering::Release);
    }
}
fn run() -> io::Result<()> {
    let dir = root();
    let control = dir.join("control");
    let mut writer = Writer::open(&dir)?;
    let config_file = control.join("config.json");
    let mut config: Config = serde_json::from_slice(&fs::read(&config_file)?)?;
    config.validate();
    report(SERVICE_RUNNING, 0);
    let mut sampler = metrics::Sampler::new();
    let mut sensor = config.enabled.then(|| Sensor::new(sampler.hardware()));
    while !STOP.load(Ordering::Acquire) {
        let now = Instant::now();
        if let Some(mut updated) = fs::read(&config_file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Config>(&b).ok())
        {
            updated.validate();
            if updated != config {
                if config.enabled != updated.enabled {
                    sensor = updated.enabled.then(|| Sensor::new(sampler.hardware()));
                }
                if config.enabled != updated.enabled
                    || config.efficiency != updated.efficiency
                    || config.cpu_peak != updated.cpu_peak
                    || config.gpu_peak != updated.gpu_peak
                    || config.other != updated.other
                    || config.excluded != updated.excluded
                {
                    writer.disconnect();
                    if !updated.enabled {
                        writer.commit()?;
                    }
                }
                config = updated;
            }
        }
        if let Some(id) = fs::read(control.join("reset.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<u64>(&b).ok())
        {
            writer.reset(id)?;
        }
        if let Some(sensor) = &sensor {
            let sample = sampler.sample();
            let reading = sensor.sample(sampler.hardware(), sample, sampler.gpus(), &config);
            writer.push(reading, jiff::Timestamp::now().as_millisecond(), now)?;
        }
        thread::sleep(Duration::from_secs(1).saturating_sub(now.elapsed()));
    }
    writer.commit()
}
unsafe extern "system" fn service(_: u32, _: *mut *mut u16) {
    let status = unsafe { RegisterServiceCtrlHandlerW(w!("TaskEPower"), Some(control)) };
    if status.is_null() {
        return;
    }
    STATUS.store(status, Ordering::Release);
    let result = run();
    report(
        SERVICE_STOPPED,
        result
            .err()
            .map_or(0, |e| e.raw_os_error().unwrap_or(13) as u32),
    );
}
fn main() {
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: w!("TaskEPower").cast_mut(),
            lpServiceProc: Some(service),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        std::process::exit(1);
    }
}
