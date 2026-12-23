use crate::{
    clocks::{ClockSampler, Clocks, MemoryInfo, memory_info},
    history::{Frame, History, Retention, tick},
    metrics::{Hardware, Sampler},
    processes,
    settings::Preferences,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub struct State {
    pub hardware: Hardware,
    pub internet: crate::internet::History,
    pub power: crate::power::History,
    pub history: History,
    pub latest: Option<Frame>,
    pub clocks: Clocks,
    pub memory: MemoryInfo,
    pub processes: Option<Result<Vec<processes::Process>, String>>,
}
pub type Shared = Arc<Mutex<State>>;
pub const SPEEDS: [(u8, &str); 4] = [(1, "0.5s"), (2, "1s"), (4, "2s"), (10, "5s")];

// Target the middle of a half-second slot. Reset the phase after sleep and
// clock changes so Windows timer jitter doesn't drop or duplicate readings.
fn next_tick(now: SystemTime, step: u8) -> Duration {
    let phase = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos()
        % 500_000_000;
    Duration::from_millis(500 * u64::from(step) + 250) - Duration::from_nanos(u64::from(phase))
}

#[derive(Debug)]
pub enum Request {
    Config(u8, Retention),
    Processes(bool),
    Power(crate::power::Config),
    ResetPower,
    Handoff {
        power: bool,
        preparing: bool,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Shutdown,
}
pub type Control = mpsc::Sender<Request>;
pub fn manage(control: &Control, name: &str, op: crate::inventory::Setup) -> Result<(), String> {
    let handoff = |preparing| {
        let (reply, rx) = mpsc::channel();
        control
            .send(Request::Handoff {
                power: name == "TaskEPower",
                preparing,
                reply,
            })
            .map_err(|_| "Monitor is shutting down.")?;
        rx.recv().map_err(|_| "Monitor is shutting down.")?
    };
    handoff(true)?;
    let result = crate::inventory::setup_monitor(name, op);
    let resumed = handoff(false);
    result.and(resumed)
}
fn local_power(dir: &std::path::Path, h: &mut crate::power::History) -> Result<(), String> {
    h.disconnect();
    h.service_status = None;
    h.flush(dir);
    if h.error {
        return Err("Could not save local power history.".into());
    }
    std::fs::write(dir.join("power-local"), b"1").map_err(|e| e.to_string())?;
    if dir.join("power-service").exists() {
        std::fs::remove_file(dir.join("power-service")).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub struct Worker {
    pub control: Control,
    handle: thread::JoinHandle<()>,
}
impl Worker {
    pub fn start(dir: PathBuf) -> (Self, async_channel::Receiver<Shared>) {
        let (control, rx) = mpsc::channel::<Request>();
        let (wake, events) = async_channel::bounded(1);
        let handle = thread::spawn(move || {
            let mut sampler = Sampler::new();
            let hardware = sampler.hardware().clone();
            let mut clocks = ClockSampler::new(&hardware.adapters);
            let prefs = Preferences::read(&dir);
            let mut service = crate::power::journal::Client::connect(&dir);
            let mut preparing_power = false;
            let mut power_sensor = (service.is_none() && prefs.power.enabled)
                .then(|| crate::power::Sensor::new(&hardware));
            let mut power_config = prefs.power.clone();
            let mut history = History::open(
                &dir,
                hardware.adapters.iter().map(|g| g.id.clone()).collect(),
            );
            history.set_retention(prefs.retention);
            let mut apps = processes::NetworkSampler::default();
            let _ = apps.sample();
            let mut internet = crate::internet::History::open(&dir);
            if let Some(snapshot) = crate::internet::etw::snapshot() {
                let batch = internet.reader.update(snapshot);
                internet.add_events(batch);
            }
            let mut managed =
                internet.reader.active() && crate::inventory::installed("TaskENetwork");
            internet.standalone = !managed;
            let mut power = crate::power::History::default();
            if let Some(client) = service.as_mut() {
                if client.refresh(&mut power).is_err() {
                    power.error = true;
                }
            } else {
                power = crate::power::History::open(&dir);
            }
            let state = Arc::new(Mutex::new(State {
                history,
                internet,
                power,
                hardware,
                latest: None,
                processes: None,
                clocks: Clocks::default(),
                memory: memory_info(),
            }));
            let _ = wake.try_send(state.clone());
            let mut step = prefs.step;
            let mut process_sampler: Option<processes::Sampler> = None;
            // A tab switch or F5 can request a list immediately. Keep the
            // graph deadline so switching tabs never changes the history.
            let mut deadline = Instant::now() + next_tick(SystemTime::now(), step.min(2));
            loop {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(Request::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Ok(Request::Handoff {
                        power,
                        preparing,
                        reply,
                    }) => {
                        let result = (|| -> Result<(), String> {
                            let mut data = state.lock().unwrap();
                            if !power {
                                if let Some(snapshot) = crate::internet::etw::snapshot() {
                                    let batch = data.internet.reader.update(snapshot);
                                    data.internet.add_events(batch);
                                }
                                data.internet.save(&dir);
                                if !preparing {
                                    managed = crate::inventory::installed("TaskENetwork");
                                    data.internet.standalone = !managed;
                                    apps = Default::default();
                                }
                                return Ok(());
                            }
                            if preparing {
                                if service.is_none() {
                                    data.power.flush(&dir);
                                    if data.power.error {
                                        return Err("Could not save power history.".into());
                                    }
                                    let control = crate::power::journal::root().join("control");
                                    if control.is_dir() {
                                        crate::storage::save(&control, "config", &power_config)
                                            .map_err(|e| e.to_string())?;
                                    }
                                    preparing_power = true;
                                }
                            } else {
                                preparing_power = false;
                                if crate::inventory::installed("TaskEPower") {
                                    let mut client = crate::power::journal::Client::default();
                                    power_sensor = None;
                                    service = Some(Default::default());
                                    std::fs::write(dir.join("power-service"), b"TaskEPower v1")
                                        .map_err(|e| e.to_string())?;
                                    if dir.join("power-local").exists() {
                                        let _ = std::fs::remove_file(dir.join("power-local"));
                                    }
                                    client.refresh(&mut data.power).map_err(|e| e.to_string())?;
                                    service = Some(client);
                                } else if let Some(client) = service.as_mut() {
                                    client.refresh(&mut data.power).map_err(|e| e.to_string())?;
                                    local_power(&dir, &mut data.power)?;
                                    service = None;
                                    power_sensor = power_config
                                        .enabled
                                        .then(|| crate::power::Sensor::new(&data.hardware));
                                }
                            }
                            Ok(())
                        })();
                        let _ = reply.send(result);
                        let _ = wake.try_send(state.clone());
                        continue;
                    }
                    Ok(Request::Config(new, retention)) => {
                        if new != step {
                            step = new;
                            deadline = Instant::now() + next_tick(SystemTime::now(), step);
                        }
                        state.lock().unwrap().history.set_retention(retention);
                        let _ = wake.try_send(state.clone());
                        continue;
                    }
                    Ok(Request::Power(config)) => {
                        if service.is_some() {
                            let path = crate::power::journal::root().join("control");
                            let failed = crate::storage::save(&path, "config", &config).is_err();
                            let mut data = state.lock().unwrap();
                            data.power.error = failed;
                            if !config.enabled {
                                data.power.disconnect();
                            }
                            power_config = config;
                            let _ = wake.try_send(state.clone());
                            continue;
                        }
                        let mut data = state.lock().unwrap();
                        if power_config.enabled && !config.enabled {
                            data.power.flush(&dir);
                        }
                        if power_config.enabled != config.enabled
                            || power_config.efficiency != config.efficiency
                            || power_config.cpu_peak != config.cpu_peak
                            || power_config.gpu_peak != config.gpu_peak
                            || power_config.other != config.other
                            || power_config.excluded != config.excluded
                        {
                            data.power.disconnect();
                        }
                        if power_config.enabled != config.enabled {
                            power_sensor = config
                                .enabled
                                .then(|| crate::power::Sensor::new(&data.hardware));
                        }
                        power_config = config;
                        let _ = wake.try_send(state.clone());
                        continue;
                    }
                    Ok(Request::ResetPower) => {
                        if service.is_some() {
                            let path = crate::power::journal::root().join("control");
                            let id = jiff::Timestamp::now().as_millisecond() as u64;
                            state.lock().unwrap().power.error =
                                crate::storage::save(&path, "reset", &id).is_err();
                        } else {
                            state.lock().unwrap().power.reset(&dir);
                        }
                        let _ = wake.try_send(state.clone());
                        continue;
                    }
                    Ok(Request::Processes(active)) => {
                        sampler.collect_process_gpu(active);
                        if active {
                            let gpu = process_sampler.as_ref().and_then(|_| sampler.process_gpu());
                            let rows = process_sampler
                                .get_or_insert_with(Default::default)
                                .sample(gpu, sampler.process_memory());
                            state.lock().unwrap().processes = Some(rows);
                            let _ = wake.try_send(state.clone());
                        } else {
                            process_sampler = None;
                            state.lock().unwrap().processes = None;
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                // Counter collection can cross a half-second boundary. Schedule
                // from the reading's start so that work consumes the interval
                // instead of adding extra slots to it. An overrun wakes once
                // immediately and re-anchors to the actual time on that pass.
                let started = Instant::now();
                let now = SystemTime::now();
                deadline = started + next_tick(now, step);
                let tick = tick(now);
                let base = sampler.sample();
                let events = crate::internet::etw::snapshot();
                managed |= events.is_some();
                let traffic = if managed {
                    Ok(Vec::new())
                } else {
                    apps.sample()
                };
                let owners = if traffic.as_ref().is_ok_and(|v| !v.is_empty()) {
                    crate::internet::connection_owners()
                } else {
                    None
                };
                let gpus = smallvec::SmallVec::from_slice(sampler.gpus());
                let reading = power_sensor.as_ref().and_then(|sensor| {
                    sensor.sample(sampler.hardware(), base, &gpus, &power_config)
                });
                let frame = Frame {
                    tick,
                    step,
                    gpus,
                    ..base.into()
                };
                let clocks = clocks.sample();
                let rows = process_sampler
                    .as_mut()
                    .map(|list| list.sample(sampler.process_gpu(), sampler.process_memory()));
                {
                    let mut data = state.lock().unwrap();
                    // Device identities are fixed for the session. Reuse label buffers.
                    let hw = sampler.hardware();
                    data.hardware.ram_bytes = hw.ram_bytes;
                    data.hardware.network.clone_from(&hw.network);
                    if let Some(snapshot) = events {
                        let batch = data.internet.reader.update(snapshot);
                        data.internet.add_events(batch);
                        data.internet.standalone = false;
                        apps = Default::default();
                    } else {
                        data.internet.etw_loss = None;
                    }
                    data.internet
                        .record(&sampler.network.deltas, traffic, owners, &dir);
                    data.latest = Some(frame.clone());
                    data.clocks = clocks;
                    data.processes = rows;
                    data.history.push(frame);
                    if let Some(client) = service.as_mut() {
                        if client.refresh(&mut data.power).is_err() {
                            data.power.error = true;
                        }
                        if !power_config.enabled {
                            data.power.disconnect();
                        }
                    } else if !preparing_power {
                        data.power.record(
                            reading,
                            now.duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_millis() as i64,
                            started,
                            f64::from(step) * 0.5 + 0.75,
                        );
                        if power_config.enabled {
                            data.power.checkpoint(&dir);
                        }
                    }
                }
                let _ = wake.try_send(state.clone());
            }
            let mut data = state.lock().unwrap();
            data.internet.save(&dir);
            data.history.flush();
            if service.is_none() && power_config.enabled {
                data.power.flush(&dir);
            }
        });
        (Self { control, handle }, events)
    }
    pub fn shutdown(self) {
        let _ = self.control.send(Request::Shutdown);
        let _ = self.handle.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_jitter_does_not_skip_seconds() {
        let mut now = UNIX_EPOCH + Duration::from_millis(999);
        for i in 1..=43200 {
            now += next_tick(now, 2) + Duration::from_millis((i * 43) % 115);
            assert_eq!(now.duration_since(UNIX_EPOCH).unwrap().as_secs(), i);
        }
    }

    #[test]
    #[ignore = "Checks per-process counters against real Windows processes"]
    fn process_tab_lifecycle() {
        let dir = std::env::temp_dir().join(format!("taske-list-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (worker, events) = Worker::start(dir.clone());
        let state = events.recv_blocking().unwrap();
        assert!(state.lock().unwrap().processes.is_none());
        worker.control.send(Request::Processes(true)).unwrap();
        events.recv_blocking().unwrap();
        {
            let data = state.lock().unwrap();
            let rows = data.processes.as_ref().unwrap().as_ref().unwrap();
            assert!(rows.iter().any(|r| r.pid == std::process::id()));
        }
        // The next two graph ticks populate all interval readings.
        for _ in 0..2 {
            events.recv_blocking().unwrap();
        }
        {
            let data = state.lock().unwrap();
            let rows = data.processes.as_ref().unwrap().as_ref().unwrap();
            let own = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
            assert!(own.usage.cpu.is_some() && own.usage.ram > 0);
            let counts = [
                |u: processes::Usage| u.cpu,
                |u: processes::Usage| u.gpu,
                |u: processes::Usage| u.disk,
                |u: processes::Usage| u.network,
                |u: processes::Usage| u.dedicated,
                |u: processes::Usage| u.shared,
                |u: processes::Usage| u.read,
                |u: processes::Usage| u.write,
            ]
            .map(|column| {
                rows.iter()
                    .filter(|r| column(r.usage).is_some_and(|v| v > 0.))
                    .count()
            });
            eprintln!(
                "{} processes, nonzero CPU, GPU, disk, network, dedicated, shared, read, write counts: {:?}",
                rows.len(),
                counts
            );
            assert!(rows.iter().any(|r| r.usage.disk.is_some()
                && r.usage.network.is_some()
                && r.usage.gpu.is_some()));
        }
        worker.control.send(Request::Processes(false)).unwrap();
        events.recv_blocking().unwrap();
        worker.shutdown();
        assert!(state.lock().unwrap().processes.is_none());
        drop(state);
        drop(events);
        std::fs::remove_file(dir.join("history-v2.bin")).unwrap();
        let _ = std::fs::remove_file(dir.join("power.json"));
        let _ = std::fs::remove_file(dir.join("internet.json"));
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    #[ignore = "Changes speed and persistence on an isolated live sampler"]
    fn reconfigure_worker() {
        let dir = std::env::temp_dir().join(format!("taske-switch-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let prefs = Preferences {
            step: 1,
            retention: Retention {
                usage: false,
                memory: true,
            },
            ..Default::default()
        };
        prefs.write(&dir).unwrap();
        let (worker, events) = Worker::start(dir.clone());
        let state = events.recv_blocking().unwrap();
        for _ in 0..3 {
            events.recv_blocking().unwrap();
        }
        let ids;
        {
            let data = state.lock().unwrap();
            let samples = data.history.samples();
            assert_eq!(samples[2].tick - samples[0].tick, 2);
            assert!(
                samples
                    .iter()
                    .all(|s| s.step == 1 && s.base.cpu.is_finite())
            );
            ids = data
                .hardware
                .adapters
                .iter()
                .map(|g| g.id.clone())
                .collect();
        }
        worker
            .control
            .send(Request::Config(4, Retention::default()))
            .unwrap();
        events.recv_blocking().unwrap();
        events.recv_blocking().unwrap();
        worker.shutdown();
        drop(state);
        drop(events);
        let history = History::open(&dir, ids);
        let samples = history.samples();
        assert_eq!(samples.len(), 4);
        assert!(
            samples
                .iter()
                .take(3)
                .all(|s| s.base.ram.is_finite() && s.base.cpu.is_nan())
        );
        assert!(samples[3].base.cpu.is_finite());
        assert_eq!(samples[3].step, 4);
        assert_eq!(samples[3].tick - samples[2].tick, 4);
        drop(history);
        std::fs::remove_file(dir.join("history-v2.bin")).unwrap();
        std::fs::remove_file(dir.join("settings.json")).unwrap();
        let _ = std::fs::remove_file(dir.join("power.json"));
        let _ = std::fs::remove_file(dir.join("internet.json"));
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    #[ignore = "Runs live counters with a stalled window and delayed history write"]
    fn background_history_keeps_cadence() {
        let dir = std::env::temp_dir().join(format!("taske-background-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (worker, events) = Worker::start(dir.clone());
        let state = events.recv_blocking().unwrap();
        events.recv_blocking().unwrap();
        // Block publication of the second reading beyond the slot boundary,
        // then leave the UI notification queue full like an idle window.
        let guard = state.lock().unwrap();
        thread::sleep(Duration::from_millis(1400));
        drop(guard);
        thread::sleep(Duration::from_secs(5));
        worker.shutdown();
        let ticks: Vec<_> = state
            .lock()
            .unwrap()
            .history
            .samples()
            .iter()
            .map(|s| s.tick)
            .collect();
        drop(state);
        drop(events);
        std::fs::remove_file(dir.join("history-v2.bin")).unwrap();
        let _ = std::fs::remove_file(dir.join("power.json"));
        let _ = std::fs::remove_file(dir.join("internet.json"));
        std::fs::remove_dir(dir).unwrap();
        assert!(ticks.len() >= 6, "{ticks:?}");
        assert!(
            ticks.windows(2).all(|pair| pair[1] - pair[0] == 2),
            "{ticks:?}"
        );
    }

    #[test]
    #[ignore = "Samples live Windows counters for 24 seconds"]
    fn live_history() {
        let dir = std::env::temp_dir().join(format!("taske-live-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (worker, events) = Worker::start(dir.clone());
        let state = events.recv_blocking().unwrap();
        for _ in 0..24 {
            events.recv_blocking().unwrap();
        }
        worker.shutdown();
        let hw = state.lock().unwrap().hardware.clone();
        eprintln!("Current clocks: {:?}", state.lock().unwrap().clocks);
        drop(state);
        drop(events);
        let history = History::open(&dir, hw.adapters.iter().map(|g| g.id.clone()).collect());
        assert!(history.error().is_none());
        let samples = history.samples();
        let first = samples.front().unwrap().base.at;
        assert_eq!(samples.len(), 24);
        assert!(!hw.adapters.is_empty());
        for (i, frame) in samples.iter().enumerate() {
            let s = &frame.base;
            assert_eq!(frame.gpus.len(), hw.adapters.len());
            assert_eq!(s.at, first + i as i64);
            for value in [s.cpu, s.gpu, s.ram, s.disk] {
                assert!((0.0..=100.0).contains(&value));
            }
            for rate in [s.rx, s.tx, s.read, s.write] {
                assert!(rate.is_finite() && rate >= 0.0);
            }
        }
        eprintln!(
            "{hw:?} — {} consecutive samples saved and reloaded",
            samples.len()
        );
        eprintln!("GPU readings: {:?}", samples.back().unwrap().gpus);
        for i in 0..hw.adapters.len() {
            assert!(
                samples
                    .iter()
                    .any(|s| s.gpus[i].usage.is_finite() && s.gpus[i].memory.is_finite())
            );
        }
        drop(history);
        std::fs::remove_file(dir.join("history-v2.bin")).unwrap();
        let _ = std::fs::remove_file(dir.join("power.json"));
        let _ = std::fs::remove_file(dir.join("internet.json"));
        std::fs::remove_dir(dir).unwrap();
    }
}
