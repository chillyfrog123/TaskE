//! Native clocks sampled on the monitor worker. Keep the query and adapter
//! handles open, and parse the configured DIMM speed only at startup.
use crate::metrics::Adapter;
use std::ptr::{null, null_mut};
use windows_sys::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::LUID,
        System::{Performance::*, Power::*, SystemInformation::*, Threading::*},
    },
    core::w,
};

#[derive(Clone, Debug)]
pub struct Clocks {
    pub cpu_mhz: f32,
    pub ram_mt: f32,
    pub ddr_mhz: Option<f32>,
    /// (3D engine MHz, VRAM MHz), matching Hardware::adapters by index.
    pub gpus: Vec<(f32, f32)>,
}

impl Default for Clocks {
    fn default() -> Self {
        Self {
            cpu_mhz: f32::NAN,
            ram_mt: f32::NAN,
            ddr_mhz: None,
            gpus: Vec::new(),
        }
    }
}

pub struct ClockSampler {
    cpu: Cpu,
    ram_mt: f32,
    ddr_mhz: Option<f32>,
    gpus: Vec<Option<Gpu>>,
}

impl ClockSampler {
    pub fn new(adapters: &[Adapter]) -> Self {
        let (ram_mt, ddr_mhz) = ram_speed();
        Self {
            cpu: Cpu::new(),
            ram_mt,
            ddr_mhz,
            gpus: adapters.iter().map(Gpu::open).collect(),
        }
    }

    pub fn sample(&mut self) -> Clocks {
        Clocks {
            cpu_mhz: self.cpu.sample(),
            ram_mt: self.ram_mt,
            ddr_mhz: self.ddr_mhz,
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

fn ram_speed() -> (f32, Option<f32>) {
    let len = unsafe { GetSystemFirmwareTable(RSMB, 0, null_mut(), 0) };
    if len <= 8 {
        return (f32::NAN, None);
    }
    let mut raw = vec![0; len as usize];
    let read = unsafe { GetSystemFirmwareTable(RSMB, 0, raw.as_mut_ptr(), len) };
    // The Windows RawSMBIOSData header occupies the first eight bytes.
    raw.get(8..read as usize)
        .and_then(configured_speed)
        .map_or((f32::NAN, None), |(speed, ddr)| {
            (speed as f32, ddr.then_some(speed as f32 / 2.))
        })
}

fn configured_speed(mut table: &[u8]) -> Option<(u32, bool)> {
    let mut lowest = None;
    let mut ddr = true;
    while table.len() >= 4 && table[0] != 127 {
        let len = table[1] as usize;
        if len < 4 || len > table.len() {
            break;
        }
        // SMBIOS Type 17, Memory Device. Ignore empty slots and the
        // separate rated speed field, which may exceed the active rate.
        if table[0] == 17 && len >= 0x22 && table[0x0c..0x0e] != [0, 0] {
            let rate = match u16::from_le_bytes([table[0x20], table[0x21]]) {
                0xffff if len >= 0x5c => {
                    u32::from_le_bytes(table[0x58..0x5c].try_into().unwrap()) & 0x7fff_ffff
                }
                0xffff => 0,
                value => u32::from(value),
            };
            // Derive a configured clock only for known DDR/DDR2/DDR3/DDR4/DDR5
            // types. The firmware supplies transfers per second, not a sensor.
            ddr &= matches!(table[0x12], 0x12 | 0x13 | 0x18 | 0x1a | 0x22);
            if rate > 0 {
                lowest = Some(rate.min(lowest.unwrap_or(rate)));
            }
        }
        let strings = &table[len..];
        let Some(end) = strings.windows(2).position(|pair| pair == [0, 0]) else {
            break;
        };
        table = &strings[end + 2..];
    }
    lowest.map(|speed| (speed, ddr))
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
        assert_eq!(configured_speed(&data), None);
        let mut dimm = data.clone();
        dimm[12] = 8;
        dimm[0x12] = 0x22;
        dimm[0x15..0x17].copy_from_slice(&6400u16.to_le_bytes());
        dimm[0x20..0x22].copy_from_slice(&5600u16.to_le_bytes());
        data.extend(dimm);
        assert_eq!(configured_speed(&data), Some((5600, true)));
    }

    #[test]
    fn extended_speed_requires_complete_memory_device_fields() {
        let mut data = vec![0u8; 0x5e];
        data[0] = 17;
        data[1] = 0x5c;
        data[12] = 8;
        data[0x20..0x22].fill(0xff);
        data[0x58..0x5c].copy_from_slice(&72_000u32.to_le_bytes());
        assert_eq!(configured_speed(&data), Some((72_000, false)));
        for i in 0..0x5c {
            assert_eq!(configured_speed(&data[..i]), None);
        }
        data[1] = 0x22;
        assert_eq!(configured_speed(&data), None);
    }

    #[test]
    fn filters_unavailable_gpu_clocks() {
        assert!(gpu_mhz(0, 1_450_000_000).is_nan());
        assert!(gpu_mhz(8_550_000_000, 1_450_000_000).is_nan());
        assert_eq!(gpu_mhz(1_320_000_000, 3_090_000_000), 1320.0);
        assert_eq!(gpu_mhz(405_000_000, 0), 405.0);
    }
}
