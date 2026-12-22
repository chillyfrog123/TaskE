//! Read-only, thread-local Win32 sampling. A missing counter is NaN, never a fake zero.

mod adapters;
pub use adapters::{Adapter, GpuSample};

use std::{
    collections::HashMap,
    ptr::{null, null_mut},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    Win32::{
        Devices::DeviceAndDriverInstallation::*,
        Foundation::FILETIME,
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        System::{
            Performance::*,
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
        },
    },
    core::{GUID, w},
};

#[derive(Clone, Copy, Default, Debug)]
pub struct Sample {
    /// UTC Unix seconds. Percentages are 0..100, transfer rates are bytes/s.
    pub at: i64,
    pub cpu: f32,
    pub ram: f32,
    pub gpu: f32,
    pub disk: f32,
    pub read: f32,
    pub write: f32,
    pub rx: f32,
    pub tx: f32,
}

#[derive(Clone, Default, Debug)]
pub struct Hardware {
    pub cpu: String,
    pub adapters: Vec<Adapter>,
    pub disk: String,
    pub network: String,
    pub ram_bytes: u64,
}

pub struct Sampler {
    hardware: Hardware,
    cpu: Option<CpuTimes>,
    pub(crate) network: Network,
    counters: Counters,
}

impl Sampler {
    pub fn new() -> Self {
        let mut hardware = Hardware {
            cpu: cpu_name(),
            adapters: adapters::enumerate(),
            disk: device_names(&GUID_DEVCLASS_DISKDRIVE),
            ram_bytes: memory().0,
            network: String::new(),
        };
        // Prime interval counters without blocking here for the next tick.
        let counters = Counters::new(&hardware.adapters);
        let mut network = Network::default();
        network.rates(&mut hardware.network);
        Self {
            hardware,
            cpu: cpu_times(),
            network,
            counters,
        }
    }

    pub fn hardware(&self) -> &Hardware {
        &self.hardware
    }

    /// Same order as Hardware::adapters, for the most recent sample.
    pub fn gpus(&self) -> &[GpuSample] {
        &self.counters.gpu.readings
    }

    /// Only aggregate PIDs while the process list needs them.
    pub fn collect_process_gpu(&mut self, enable: bool) {
        self.counters.gpu.set_processes(self.counters.query, enable);
    }

    /// Busiest engine per process in the last sample. Missing PIDs in a
    /// valid sample are idle. None means unavailable or collection was off.
    pub fn process_memory(&self) -> &[Option<HashMap<u32, f32>>; 2] {
        &self.counters.gpu.memory_by_pid
    }
    pub fn process_gpu(&self) -> Option<&HashMap<u32, f32>> {
        self.counters.gpu.processes.as_ref()
    }

    pub fn sample(&mut self) -> Sample {
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let (gpu, disk, read, write) = self.counters.values(&self.hardware.adapters);
        let cpu = if let Some(total) = self.counters.group_total {
            // GetSystemTimes is scoped to the calling thread's primary group.
            if self.counters.collected {
                counter_value(total).clamp(0., 100.)
            } else {
                f32::NAN
            }
        } else {
            let now = cpu_times();
            let busy = self
                .cpu
                .zip(now)
                .map_or(f32::NAN, |(old, new)| old.busy(new));
            self.cpu = now;
            busy
        };
        let (ram_bytes, ram) = memory();
        if ram_bytes > 0 {
            self.hardware.ram_bytes = ram_bytes;
        }
        let (rx, tx) = self.network.rates(&mut self.hardware.network);
        Sample {
            at,
            cpu,
            ram,
            gpu,
            disk,
            read,
            write,
            rx,
            tx,
        }
    }
}

#[derive(Clone, Copy)]
struct CpuTimes {
    idle: u64,
    total: u64,
}

impl CpuTimes {
    fn busy(self, next: Self) -> f32 {
        let total = next.total.saturating_sub(self.total);
        let idle = next.idle.saturating_sub(self.idle);
        if total == 0 || next.idle < self.idle {
            return f32::NAN;
        }
        100.0 * total.saturating_sub(idle) as f32 / total as f32
    }
}

fn cpu_times() -> Option<CpuTimes> {
    fn ticks(t: FILETIME) -> u64 {
        (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
    }
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    // Windows includes idle time in kernel time.
    Some(CpuTimes {
        idle: ticks(idle),
        total: ticks(kernel) + ticks(user),
    })
}

fn memory() -> (u64, f32) {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 || status.ullTotalPhys == 0 {
        return (0, f32::NAN);
    }
    let used = status.ullTotalPhys - status.ullAvailPhys;
    (
        status.ullTotalPhys,
        100.0 * used as f32 / status.ullTotalPhys as f32,
    )
}

#[derive(Default)]
pub(crate) struct Network {
    pub deltas: Vec<(String, String, u64, u64)>,
    at: Option<Instant>,
    previous: Vec<(u64, u64, u64)>,
    displayed: usize,
}

impl Network {
    fn rates(&mut self, label: &mut String) -> (f32, f32) {
        self.deltas.clear();
        let mut table = null_mut();
        if unsafe { GetIfTable2(&mut table) } != 0 {
            return (f32::NAN, f32::NAN);
        }
        // GetIfTable2 allocates a trailing array of NumEntries records. No
        // references into it survive FreeMibTable below.
        let rows = unsafe {
            std::slice::from_raw_parts(
                (&raw const (*table).Table).cast::<MIB_IF_ROW2>(),
                (*table).NumEntries as usize,
            )
        };
        let rates = self.update(rows, label, Instant::now());
        unsafe { FreeMibTable(table.cast()) };
        rates
    }

    fn update(&mut self, rows: &[MIB_IF_ROW2], label: &mut String, now: Instant) -> (f32, f32) {
        // Prefer physical adapters. Filters, VPNs and virtual switches can
        // all report the same packets that crossed the underlying interface.
        const HARDWARE: u8 = 1;
        const FILTER: u8 = 2;
        let active = rows.iter().filter(|row| {
            row.OperStatus == IfOperStatusUp
                && row.Type != IF_TYPE_SOFTWARE_LOOPBACK
                && row.InterfaceAndOperStatusFlags._bitfield & FILTER == 0
        });
        let physical =
            |row: &MIB_IF_ROW2| row.InterfaceAndOperStatusFlags._bitfield & HARDWARE != 0;
        let physical_only = active.clone().any(physical);
        let interfaces = active.clone().filter(|row| !physical_only || physical(row));
        let dt = self
            .at
            .replace(now)
            .map_or(0.0, |t| (now - t).as_secs_f32());
        let mut rx = 0;
        let mut tx = 0;
        let id = |row: &MIB_IF_ROW2| unsafe { row.InterfaceLuid.Value };
        let mut changed = false;
        let mut count = 0;
        self.deltas.clear();
        for row in active.clone() {
            let prev = self.previous.iter().find(|r| r.0 == id(row));
            let (down, up) = prev.map_or((0, 0), |&(_, a, b)| {
                (
                    row.InOctets.saturating_sub(a),
                    row.OutOctets.saturating_sub(b),
                )
            });
            let g = row.InterfaceGuid;
            self.deltas.push((
                format!(
                    "{:08x}{:04x}{:04x}{:02x?}",
                    g.data1, g.data2, g.data3, g.data4
                ),
                wide(&row.Alias),
                down,
                up,
            ));
            if physical_only && !physical(row) {
                continue;
            }
            count += 1;
            if prev.is_some() {
                rx += down;
                tx += up;
            } else {
                changed = true;
            }
        }
        self.deltas.push((String::new(), String::new(), rx, tx));
        if changed || count != self.displayed {
            self.displayed = count;
            *label = interfaces
                .clone()
                .map(|row| wide(&row.Alias))
                .collect::<Vec<_>>()
                .join(" · ");
        }
        self.previous.clear();
        self.previous
            .extend(active.map(|row| (id(row), row.InOctets, row.OutOctets)));
        if dt <= 0.0 {
            return (f32::NAN, f32::NAN);
        }
        (rx as f32 / dt, tx as f32 / dt)
    }
}

struct Counters {
    query: PDH_HQUERY,
    group_total: Option<PDH_HCOUNTER>,
    collected: bool,
    logical: Option<[PDH_HCOUNTER; 3]>,
    idle: PDH_HCOUNTER,
    read: PDH_HCOUNTER,
    write: PDH_HCOUNTER,
    gpu: adapters::GpuCounters,
}

impl Drop for Counters {
    fn drop(&mut self) {
        if !self.query.is_null() {
            // Closing the query also releases all counter handles.
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

fn add_counter(query: PDH_HQUERY, path: *const u16) -> PDH_HCOUNTER {
    let mut handle = null_mut();
    if query.is_null() || unsafe { PdhAddEnglishCounterW(query, path, 0, &mut handle) } != 0 {
        return null_mut();
    }
    handle
}

impl Counters {
    fn new(adapters: &[Adapter]) -> Self {
        let mut query = null_mut();
        if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != 0 {
            query = null_mut();
        }
        let add = |path| add_counter(query, path);
        let counters = Self {
            query,
            group_total: (unsafe { GetActiveProcessorGroupCount() } > 1)
                .then(|| add(w!(r"\Processor Information(_Total)\% Processor Time"))),
            collected: false,
            logical: None,
            idle: add(w!(r"\PhysicalDisk(_Total)\% Idle Time")),
            read: add(w!(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec")),
            write: add(w!(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec")),
            gpu: adapters::GpuCounters::new(add, adapters),
        };
        if !query.is_null() {
            unsafe { PdhCollectQueryData(query) };
        }
        counters
    }

    fn values(&mut self, adapters: &[Adapter]) -> (f32, f32, f32, f32) {
        let collected = !self.query.is_null() && unsafe { PdhCollectQueryData(self.query) } == 0;
        self.collected = collected;
        let gpu = self.gpu.sample(adapters, collected);
        let mut disk = if collected {
            [self.idle, self.read, self.write].map(counter_value)
        } else {
            [f32::NAN; 3]
        };
        // Register volume counters only if physical counters are unavailable.
        // Rate counters need another collection before they can report a delta.
        if !self.query.is_null() && disk.iter().any(|v| !v.is_finite()) {
            let logical = self.logical.get_or_insert_with(|| {
                [
                    add_counter(self.query, w!(r"\LogicalDisk(_Total)\% Idle Time")),
                    add_counter(self.query, w!(r"\LogicalDisk(_Total)\Disk Read Bytes/sec")),
                    add_counter(self.query, w!(r"\LogicalDisk(_Total)\Disk Write Bytes/sec")),
                ]
            });
            if collected {
                disk = disk_readings(disk, logical.map(counter_value));
            }
        }
        if !collected {
            return (gpu, f32::NAN, f32::NAN, f32::NAN);
        }
        (gpu, (100.0 - disk[0]).clamp(0., 100.), disk[1], disk[2])
    }
}

fn disk_readings(mut physical: [f32; 3], logical: [f32; 3]) -> [f32; 3] {
    for (value, fallback) in physical.iter_mut().zip(logical) {
        if !value.is_finite() {
            *value = fallback;
        }
    }
    physical
}

fn counter_value(counter: PDH_HCOUNTER) -> f32 {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    if counter.is_null()
        || unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, null_mut(), &mut value) }
            != 0
    {
        return f32::NAN;
    }
    formatted(value)
}

fn formatted(value: PDH_FMT_COUNTERVALUE) -> f32 {
    if matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
        // All callers request PDH_FMT_DOUBLE.
        unsafe { value.Anonymous.doubleValue as f32 }
    } else {
        f32::NAN
    }
}

fn wide(text: &[u16]) -> String {
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end]).trim().to_owned()
}

fn cpu_name() -> String {
    let mut name = [0u16; 256];
    let mut bytes = size_of_val(&name) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            null_mut(),
            name.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status == 0 {
        wide(&name)
    } else {
        String::new()
    }
}

fn device_names(class: &GUID) -> String {
    let devices = unsafe { SetupDiGetClassDevsW(class, null(), null_mut(), DIGCF_PRESENT) };
    if devices == -1 {
        return String::new();
    }
    let mut names = Vec::new();
    let mut device = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    for index in 0.. {
        if unsafe { SetupDiEnumDeviceInfo(devices, index, &mut device) } == 0 {
            break;
        }
        for property in [SPDRP_FRIENDLYNAME, SPDRP_DEVICEDESC] {
            let mut name = [0u16; 512];
            let ok = unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    devices,
                    &device,
                    property,
                    null_mut(),
                    name.as_mut_ptr().cast(),
                    size_of_val(&name) as u32,
                    null_mut(),
                )
            };
            if ok != 0 {
                names.push(wide(&name));
                break;
            }
        }
    }
    unsafe { SetupDiDestroyDeviceInfoList(devices) };
    names.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_fallback_keeps_valid_physical_readings() {
        let missing = f32::NAN;
        let values = disk_readings([0., missing, 123.], [80., 45., 100.]);
        assert_eq!(values, [0., 45., 123.]);
        assert!(disk_readings([missing; 3], [missing; 3])[0].is_nan());
    }

    #[test]
    fn cpu_idle_is_included_in_total() {
        let before = CpuTimes {
            idle: 20,
            total: 70,
        };
        let after = CpuTimes {
            idle: 50,
            total: 110,
        };
        assert_eq!(before.busy(after), 25.0);
        assert!(before.busy(before).is_nan());
        assert!(after.busy(before).is_nan());
    }

    #[test]
    fn network_filters_duplicates_and_rebaselines_new_links() {
        use std::time::Duration;
        let row = |id, flags, rx, tx| {
            let mut row = MIB_IF_ROW2 {
                OperStatus: IfOperStatusUp,
                InOctets: rx,
                OutOctets: tx,
                ..Default::default()
            };
            row.InterfaceLuid.Value = id;
            row.InterfaceAndOperStatusFlags._bitfield = flags;
            row
        };
        let mut network = Network::default();
        let mut label = String::new();
        let t = Instant::now();
        let tick = Duration::from_secs(2);
        let first = [
            row(1, 1, 100, 500),
            row(2, 2, 100, 500),
            row(3, 0, 100, 500),
        ];
        assert!(network.update(&first, &mut label, t).0.is_nan());
        let second = [
            row(1, 1, 300, 600),
            row(2, 2, 300, 600),             // filter
            row(3, 0, 300, 600),             // virtual switch
            row(4, 1, 1_000_000, 1_000_000), // newly connected
        ];
        assert_eq!(network.update(&second, &mut label, t + tick), (100.0, 50.0));
        assert_eq!(network.deltas.len(), 4);
        assert_eq!(network.deltas[1].2, 200);
        assert_eq!(network.deltas[2].2, 0);
        assert_eq!(network.deltas[3].2, 200);
        let third = [row(1, 1, 10, 0), row(4, 1, 1_000_600, 1_000_200)];
        assert_eq!(
            network.update(&third, &mut label, t + tick * 2),
            (300.0, 100.0)
        );
    }
}
