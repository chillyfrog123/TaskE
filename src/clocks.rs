//! Native clocks sampled on the monitor worker. Keep the query and adapter
//! handles open, and read the DIMM configuration only at startup.
use crate::metrics::Adapter;
use std::ptr::{null, null_mut};
use windows_sys::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::LUID,
        System::{
            Performance::*,
            Power::*,
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW},
            SystemInformation::*,
            Threading::*,
        },
    },
    core::w,
};

#[derive(Clone, Debug)]
pub struct Clocks {
    pub cpu_mhz: f32,
    /// (3D engine MHz, VRAM MHz), matching Hardware::adapters by index.
    pub gpus: Vec<(f32, f32)>,
}

impl Default for Clocks {
    fn default() -> Self {
        Self {
            cpu_mhz: f32::NAN,
            gpus: Vec::new(),
        }
    }
}

pub struct ClockSampler {
    cpu: Cpu,
    gpus: Vec<Option<Gpu>>,
}

impl ClockSampler {
    pub fn new(adapters: &[Adapter]) -> Self {
        Self {
            cpu: Cpu::new(),
            gpus: adapters.iter().map(Gpu::open).collect(),
        }
    }

    pub fn sample(&mut self) -> Clocks {
        Clocks {
            cpu_mhz: self.cpu.sample(),
            gpus: self
                .gpus
                .iter()
                .map(|gpu| gpu.as_ref().map_or((f32::NAN, f32::NAN), Gpu::sample))
                .collect(),
        }
    }
}

// ProcessorInformation alone often reports just nominal frequency even
// while turbo is active. The uncapped performance counter measures the
// effective rate over the sampling interval relative to nominal.
struct Cpu {
    query: PDH_HQUERY,
    performance: PDH_HCOUNTER,
    nominal_mhz: f32,
    power: Vec<PROCESSOR_POWER_INFORMATION>,
}

impl Cpu {
    fn new() -> Self {
        let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        let mut cpu = Self {
            query: null_mut(),
            performance: null_mut(),
            nominal_mhz: f32::NAN,
            power: vec![PROCESSOR_POWER_INFORMATION::default(); count as usize],
        };
        cpu.update_power();
        unsafe {
            if PdhOpenQueryW(null(), 0, &mut cpu.query) == 0
                && PdhAddEnglishCounterW(
                    cpu.query,
                    w!(r"\Processor Information(_Total)\% Processor Performance"),
                    0,
                    &mut cpu.performance,
                ) == 0
            {
                PdhCollectQueryData(cpu.query);
            }
        }
        cpu
    }

    fn update_power(&mut self) -> f32 {
        if self.power.is_empty()
            || unsafe {
                CallNtPowerInformation(
                    ProcessorInformation,
                    null(),
                    0,
                    self.power.as_mut_ptr().cast(),
                    size_of_val(self.power.as_slice()) as u32,
                )
            } != 0
        {
            return f32::NAN;
        }
        let mut nominal = 0.0;
        let mut current = 0.0;
        for core in &self.power {
            nominal += core.MaxMhz as f32;
            current += core.CurrentMhz as f32;
        }
        self.nominal_mhz = nominal / self.power.len() as f32;
        if current > 0.0 {
            current / self.power.len() as f32
        } else {
            f32::NAN
        }
    }

    fn sample(&mut self) -> f32 {
        const PDH_FMT_NOCAP100: u32 = 0x8000;
        let mut value = PDH_FMT_COUNTERVALUE::default();
        unsafe {
            if !self.performance.is_null()
                && PdhCollectQueryData(self.query) == 0
                && PdhGetFormattedCounterValue(
                    self.performance,
                    PDH_FMT_DOUBLE | PDH_FMT_NOCAP100,
                    null_mut(),
                    &mut value,
                ) == 0
                && matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
            {
                let mhz = self.nominal_mhz * (value.Anonymous.doubleValue / 100.0) as f32;
                if mhz.is_finite() && mhz > 0.0 {
                    return mhz;
                }
            }
        }
        self.update_power()
    }
}

impl Drop for Cpu {
    fn drop(&mut self) {
        if !self.query.is_null() {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MemoryInfo {
    pub layout: String,
    pub kind: &'static str,
    pub speed: Option<u32>,
}

impl MemoryInfo {
    pub fn mt(&self) -> f32 {
        self.speed.map_or(f32::NAN, |rate| rate as f32)
    }

    pub fn ddr_mhz(&self) -> Option<f32> {
        self.speed
            .filter(|_| self.kind.starts_with("DDR"))
            .map(|rate| rate as f32 / 2.)
    }
}

pub fn memory_info() -> MemoryInfo {
    // Windows also caches the raw table at boot. Some environments
    // allow reading that copy but deny direct firmware queries.
    let firmware = |buf, len| unsafe { GetSystemFirmwareTable(RSMB, 0, buf, len) };
    let cached = |buf: *mut u8, mut len| unsafe {
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Services\mssmbios\Data"),
            w!("SMBiosData"),
            RRF_RT_REG_BINARY,
            null_mut(),
            buf.cast(),
            &mut len,
        );
        if status == 0 { len } else { 0 }
    };
    read_memory_table(firmware)
        .or_else(|| read_memory_table(cached))
        .unwrap_or_default()
}

fn read_memory_table(read: impl Fn(*mut u8, u32) -> u32) -> Option<MemoryInfo> {
    let len = read(null_mut(), 0);
    if len <= 8 {
        return None;
    }
    let mut raw = vec![0; len as usize];
    let actual = read(raw.as_mut_ptr(), len);
    // The Windows RawSMBIOSData header occupies the first eight bytes.
    raw.get(8..actual as usize).map(parse_memory)
}

fn memory_kind(code: u8) -> &'static str {
    match code {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1a => "DDR4",
        0x1b => "LPDDR",
        0x1c => "LPDDR2",
        0x1d => "LPDDR3",
        0x1e => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => "",
    }
}

// Type 17 sizes are in MiB unless bit 15 selects KiB or the value
// points to the 32-bit Extended Size field. Never guess a missing size.
fn module_mb(device: &[u8], size: u16) -> Option<u32> {
    let mb = match size {
        0xffff => return None,
        0x7fff => u32::from_le_bytes(device.get(0x1c..0x20)?.try_into().ok()?) & 0x7fff_ffff,
        n if n & 0x8000 != 0 => u32::from(n & 0x7fff) / 1024,
        n => u32::from(n),
    };
    (mb > 0).then_some(mb)
}

fn parse_memory(mut table: &[u8]) -> MemoryInfo {
    let mut info = MemoryInfo::default();
    let mut sizes = std::collections::BTreeMap::new();
    let mut complete = true;
    let mut kind = None;
    while table.len() >= 4 && table[0] != 127 {
        let len = table[1] as usize;
        if len < 4 || len > table.len() {
            break;
        }
        // SMBIOS Type 17, Memory Device. Ignore empty slots and the
        // separate rated speed field, which may exceed the active rate.
        if table[0] == 17 && len > 0x12 {
            let device = &table[..len];
            let size = u16::from_le_bytes([device[12], device[13]]);
            if size != 0 {
                let name = memory_kind(device[0x12]);
                kind = Some(if kind.is_none_or(|k| k == name) {
                    name
                } else {
                    ""
                });
                match module_mb(device, size) {
                    Some(mb) => *sizes.entry(mb).or_insert(0) += 1,
                    None => complete = false,
                }
                let rate = match device
                    .get(0x20..0x22)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                {
                    Some(0xffff) if len >= 0x5c => {
                        u32::from_le_bytes(device[0x58..0x5c].try_into().unwrap()) & 0x7fff_ffff
                    }
                    Some(0xffff) | None => 0,
                    Some(value) => u32::from(value),
                };
                if rate > 0 {
                    info.speed = Some(rate.min(info.speed.unwrap_or(rate)));
                }
            }
        }
        let strings = &table[len..];
        let Some(end) = strings.windows(2).position(|pair| pair == [0, 0]) else {
            break;
        };
        table = &strings[end + 2..];
    }
    info.kind = kind.unwrap_or_default();
    if complete && !sizes.is_empty() {
        let gb = sizes.keys().all(|mb| mb % 1024 == 0);
        let parts = sizes
            .iter()
            .map(|(mb, count)| {
                let size = if gb { mb / 1024 } else { *mb };
                format!("{count}×{size}")
            })
            .collect::<Vec<_>>();
        info.layout = format!("{} {}", parts.join(" + "), if gb { "GB" } else { "MB" });
    }
    info
}

struct Gpu {
    handle: u32,
    node: u32,
    shared: bool,
}

impl Gpu {
    fn open(adapter: &Adapter) -> Option<Self> {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID {
                LowPart: adapter.luid as u32,
                HighPart: (adapter.luid >> 32) as i32,
            },
            hAdapter: 0,
        };
        if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } != 0 {
            return None;
        }
        let mut gpu = Self {
            handle: open.hAdapter,
            node: 0,
            shared: adapter.shared,
        };
        // Some adapters list video/copy engines first. Fall back to the
        // primary engine if the driver doesn't expose node metadata.
        for index in 0..64 {
            let mut meta = D3DKMT_NODEMETADATA {
                NodeOrdinalAndAdapterIndex: index,
                ..Default::default()
            };
            if !gpu.query(KMTQAITYPE_NODEMETADATA, &mut meta) {
                break;
            }
            if meta.NodeData.EngineType == DXGK_ENGINE_TYPE_3D {
                gpu.node = index;
                break;
            }
        }
        Some(gpu)
    }

    fn query<T>(&self, kind: KMTQUERYADAPTERINFOTYPE, data: &mut T) -> bool {
        let mut request = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.handle,
            Type: kind,
            pPrivateDriverData: std::ptr::from_mut(data).cast(),
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        unsafe { D3DKMTQueryAdapterInfo(&mut request) == 0 }
    }

    fn sample(&self) -> (f32, f32) {
        let mut engine = D3DKMT_NODE_PERFDATA {
            NodeOrdinal: self.node,
            ..Default::default()
        };
        let mut memory = D3DKMT_ADAPTER_PERFDATA::default();
        let core_mhz = if self.query(KMTQAITYPE_NODEPERFDATA, &mut engine) {
            gpu_mhz(
                engine.Frequency,
                engine.MaxFrequency.max(engine.MaxFrequencyOC),
            )
        } else {
            f32::NAN
        };
        let memory_mhz = if !self.shared && self.query(KMTQAITYPE_ADAPTERPERFDATA, &mut memory) {
            gpu_mhz(
                memory.MemoryFrequency,
                memory.MaxMemoryFrequency.max(memory.MaxMemoryFrequencyOC),
            )
        } else {
            f32::NAN
        };
        (core_mhz, memory_mhz)
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: self.handle,
            });
        }
    }
}

fn gpu_mhz(hz: u64, max_hz: u64) -> f32 {
    // Idle Intel drivers can report a sentinel well above the hardware's
    // maximum. Allow some boost headroom while rejecting bogus readings.
    if hz == 0 || hz == u64::MAX || (max_hz > 0 && hz > max_hz.saturating_mul(2)) {
        f32::NAN
    } else {
        hz as f32 / 1_000_000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_configured_speed_and_skips_empty_slots() {
        let mut data = vec![0u8; 0x24];
        data[0] = 17;
        data[1] = 0x22;
        data[0x20..0x22].copy_from_slice(&2400u16.to_le_bytes());
        assert_eq!(parse_memory(&data).speed, None);
        let mut dimm = data.clone();
        dimm[12..14].copy_from_slice(&0x7fffu16.to_le_bytes());
        dimm[0x1c..0x20].copy_from_slice(&32768u32.to_le_bytes());
        dimm[0x12] = 0x22;
        dimm[0x15..0x17].copy_from_slice(&6400u16.to_le_bytes());
        dimm[0x20..0x22].copy_from_slice(&5600u16.to_le_bytes());
        data.extend_from_slice(&dimm);
        data.extend_from_slice(&dimm);
        let info = parse_memory(&data);
        assert_eq!(info.layout, "2×32 GB");
        assert_eq!(info.kind, "DDR5");
        assert_eq!(info.speed, Some(5600));
        assert_eq!(info.ddr_mhz(), Some(2800.));
    }

    #[test]
    fn mixed_ram_and_missing_fields_do_not_invent_matching_sticks() {
        let mut slot = [0u8; 0x17];
        slot[0] = 17;
        slot[1] = 0x15;
        slot[0x12] = 0x1a;
        slot[13] = 32;
        let mut data = slot.to_vec();
        slot[13] = 64;
        data.extend(slot);
        let info = parse_memory(&data);
        assert_eq!(info.kind, "DDR4");
        assert_eq!(info.layout, "1×8 + 1×16 GB");
        assert_eq!(info.speed, None);
        slot[12..14].fill(0xff);
        data.extend(slot);
        assert!(parse_memory(&data).layout.is_empty());
    }

    #[test]
    fn extended_speed_requires_complete_memory_device_fields() {
        let mut data = vec![0u8; 0x5e];
        data[0] = 17;
        data[1] = 0x5c;
        data[12] = 8;
        data[0x20..0x22].fill(0xff);
        data[0x58..0x5c].copy_from_slice(&72_000u32.to_le_bytes());
        assert_eq!(parse_memory(&data).speed, Some(72_000));
        assert_eq!(parse_memory(&data).ddr_mhz(), None);
        for i in 0..0x5c {
            assert_eq!(parse_memory(&data[..i]).speed, None);
        }
        data[1] = 0x22;
        assert_eq!(parse_memory(&data).speed, None);
    }

    #[test]
    fn filters_unavailable_gpu_clocks() {
        assert!(gpu_mhz(0, 1_450_000_000).is_nan());
        assert!(gpu_mhz(8_550_000_000, 1_450_000_000).is_nan());
        assert_eq!(gpu_mhz(1_320_000_000, 3_090_000_000), 1320.0);
        assert_eq!(gpu_mhz(405_000_000, 0), 405.0);
    }
}
