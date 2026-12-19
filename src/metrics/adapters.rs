//! GPU identity is stable across reboots. LUIDs only join live PDH rows to DXGI.
use super::{formatted, wide};
use std::{collections::HashMap, ptr::null_mut};
use windows::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::LUID,
        Graphics::{
            DXCore::{IDXCoreAdapter, IDXCoreAdapterFactory, IsIntegrated},
            Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1},
        },
    },
    core::{GUID, Interface},
};
use windows_sys::{
    Win32::{
        Foundation::FreeLibrary,
        System::{LibraryLoader::*, Performance::*},
    },
    core::{s, w},
};

#[derive(Clone, Debug, Default)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub luid: u64,
    /// True for shared system memory, false for dedicated video memory.
    pub shared: bool,
    pub capacity: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuSample {
    pub usage: f32,  // busiest engine, percent
    pub memory: f32, // resident bytes in this adapter's selected pool
}

const MISSING: GpuSample = GpuSample {
    usage: f32::NAN,
    memory: f32::NAN,
};

// Keep DXCore optional on older Windows installations. The module outlives
// the factory and every adapter queried through it during enumeration.
struct DxCore(windows_sys::Win32::Foundation::HMODULE);
impl DxCore {
    fn factory(&self) -> Option<IDXCoreAdapterFactory> {
        if self.0.is_null() {
            return None;
        }
        type Create = unsafe extern "system" fn(*const GUID, *mut *mut std::ffi::c_void) -> i32;
        unsafe {
            let proc = GetProcAddress(self.0, s!("DXCoreCreateAdapterFactory"))?;
            let create: Create = std::mem::transmute(proc);
            let mut raw = null_mut();
            if create(&IDXCoreAdapterFactory::IID, &mut raw) < 0 || raw.is_null() {
                return None;
            }
            Some(IDXCoreAdapterFactory::from_raw(raw))
        }
    }
}
impl Drop for DxCore {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
}

fn shared_memory(dedicated: usize, shared: usize, integrated: Option<bool>) -> bool {
    dedicated == 0 || (shared > 0 && integrated.unwrap_or(dedicated < 256 * 1024 * 1024))
}

fn integrated(factory: &IDXCoreAdapterFactory, luid: &LUID) -> Option<bool> {
    // DXCore exposes a C++ bool (one byte). Read the property as u8.
    let adapter = unsafe { factory.GetAdapterByLuid::<IDXCoreAdapter>(luid) }.ok()?;
    let mut value = 0u8;
    unsafe { adapter.GetProperty(IsIntegrated, 1, (&raw mut value).cast()) }.ok()?;
    Some(value != 0)
}

fn pci_address(luid: LUID) -> Option<D3DKMT_ADAPTERADDRESS> {
    let mut adapter = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: luid,
        hAdapter: 0,
    };
    unsafe { D3DKMTOpenAdapterFromLuid(&raw mut adapter) }
        .ok()
        .ok()?;
    let mut address = D3DKMT_ADAPTERADDRESS::default();
    let mut info = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter.hAdapter,
        Type: KMTQAITYPE_ADAPTERADDRESS,
        pPrivateDriverData: (&raw mut address).cast(),
        PrivateDriverDataSize: size_of_val(&address) as u32,
    };
    let status = unsafe { D3DKMTQueryAdapterInfo(&raw mut info) };
    unsafe {
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: adapter.hAdapter,
        });
    }
    status.is_ok().then_some(address)
}

pub(super) fn enumerate() -> Vec<Adapter> {
    let Ok(dxgi) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let module = DxCore(unsafe {
        LoadLibraryExW(w!("dxcore.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32)
    });
    let core = module.factory();
    let mut adapters: Vec<Adapter> = Vec::new();
    for index in 0.. {
        let Ok(device) = (unsafe { dxgi.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(d) = (unsafe { device.GetDesc1() }) else {
            continue;
        };
        if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let shared = shared_memory(
            d.DedicatedVideoMemory,
            d.SharedSystemMemory,
            core.as_ref()
                .and_then(|factory| integrated(factory, &d.AdapterLuid)),
        );
        // The bus/device/function distinguishes identical cards in different
        // slots. A non-PCI device can lack an address entirely.
        let slot = pci_address(d.AdapterLuid).map_or_else(
            || "other".into(),
            |addr| {
                format!(
                    "{:04x}-{:02x}-{:x}",
                    addr.BusNumber, addr.DeviceNumber, addr.FunctionNumber
                )
            },
        );
        let base = format!(
            "{slot}-{:04x}-{:04x}-{:08x}",
            d.VendorId, d.DeviceId, d.SubSysId
        );
        let mut id = base.clone();
        let mut duplicate = 1;
        while adapters.iter().any(|a| a.id == id) {
            id = format!("{base}-{duplicate}");
            duplicate += 1;
        }
        adapters.push(Adapter {
            id,
            name: wide(&d.Description),
            luid: ((d.AdapterLuid.HighPart as u64) << 32) | u64::from(d.AdapterLuid.LowPart),
            shared,
            capacity: if shared {
                d.SharedSystemMemory
            } else {
                d.DedicatedVideoMemory
            } as u64,
        });
    }
    adapters.sort_by(|a, b| a.id.cmp(&b.id));
    adapters
}

pub(super) struct GpuCounters {
    engines: PDH_HCOUNTER,
    dedicated: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
    process_pools: [PDH_HCOUNTER; 2],
    pub(super) memory_by_pid: [Option<HashMap<u32, f32>>; 2],
    // All arrays share one aligned buffer, sized for the largest query.
    items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
    pub(super) readings: Vec<GpuSample>,
    pub(super) collect_processes: bool,
    pub(super) processes: Option<HashMap<u32, f32>>,
}

impl GpuCounters {
    pub(super) fn new(add: impl Fn(*const u16) -> PDH_HCOUNTER, adapters: &[Adapter]) -> Self {
        let pool = |shared, path| {
            if adapters.iter().any(|a| a.shared == shared) {
                add(path)
            } else {
                null_mut()
            }
        };
        Self {
            process_pools: [null_mut(); 2],
            memory_by_pid: Default::default(),
            engines: if adapters.is_empty() {
                null_mut()
            } else {
                add(w!(r"\GPU Engine(*)\Utilization Percentage"))
            },
            dedicated: pool(false, w!(r"\GPU Adapter Memory(*)\Dedicated Usage")),
            shared: pool(true, w!(r"\GPU Adapter Memory(*)\Shared Usage")),
            items: Vec::new(),
            readings: vec![MISSING; adapters.len()],
            collect_processes: false,
            processes: None,
        }
    }

    pub(super) fn set_processes(&mut self, query: PDH_HQUERY, enable: bool) {
        let enable = enable && !self.readings.is_empty();
        if enable == self.collect_processes {
            return;
        }
        self.collect_processes = enable;
        if enable {
            self.process_pools = [
                super::add_counter(query, w!(r"\GPU Process Memory(*)\Dedicated Usage")),
                super::add_counter(query, w!(r"\GPU Process Memory(*)\Shared Usage")),
            ];
        } else {
            for handle in std::mem::take(&mut self.process_pools) {
                if !handle.is_null() {
                    unsafe {
                        PdhRemoveCounter(handle);
                    }
                }
            }
            self.memory_by_pid = Default::default();
            self.processes = None;
        }
    }

    pub(super) fn sample(&mut self, adapters: &[Adapter], collected: bool) -> f32 {
        self.readings.fill(MISSING);
        for (pool, handle) in self.memory_by_pid.iter_mut().zip(self.process_pools) {
            *pool = None;
            if collected && self.collect_processes {
                for (name, bytes) in values(handle, &mut self.items) {
                    if let Some(rest) = name.strip_prefix(&b"pid_".map(u16::from))
                        && let Some(end) = rest.iter().position(|&c| c == 95)
                        && let Some(pid) = parse_pid(&rest[..end])
                    {
                        *pool.get_or_insert_default().entry(pid).or_default() += bytes;
                    }
                }
            }
        }
        if !self.collect_processes || !collected {
            self.processes = None;
        }
        if !collected {
            return f32::NAN;
        }
        for (pool, handle) in [(true, self.shared), (false, self.dedicated)] {
            if !handle.is_null() {
                assign_memory(
                    values(handle, &mut self.items),
                    adapters,
                    &mut self.readings,
                    pool,
                );
            }
        }
        let processes = self
            .collect_processes
            .then(|| self.processes.get_or_insert_default());
        let overall = assign_engines(
            values(self.engines, &mut self.items),
            adapters,
            &mut self.readings,
            processes,
        );
        if !overall.is_finite() {
            self.processes = None;
        }
        overall
    }
}

fn values(
    handle: PDH_HCOUNTER,
    items: &mut Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
) -> impl Iterator<Item = (&[u16], f32)> {
    let count = fill_array(handle, items);
    items[..count].iter().filter_map(|item| {
        let value = formatted(item.FmtValue);
        if !value.is_finite() || item.szName.is_null() || value < 0.0 {
            return None;
        }
        // PDH guarantees NUL-terminated names, valid until the next write.
        let name = unsafe {
            let mut len = 0;
            while *item.szName.add(len) != 0 {
                len += 1;
            }
            std::slice::from_raw_parts(item.szName, len)
        };
        Some((name, value))
    })
}

fn fill_array(handle: PDH_HCOUNTER, items: &mut Vec<PDH_FMT_COUNTERVALUE_ITEM_W>) -> usize {
    if handle.is_null() {
        return 0;
    }
    // If a nonempty buffer is too small, PDH requires a fresh zero-size
    // query to obtain a reliable new byte count.
    let mut count = 0;
    let fetch = |buf: &mut [PDH_FMT_COUNTERVALUE_ITEM_W], count: &mut u32| {
        let mut bytes = size_of_val(buf) as u32;
        unsafe {
            PdhGetFormattedCounterArrayW(
                handle,
                PDH_FMT_DOUBLE,
                &mut bytes,
                count,
                buf.as_mut_ptr(),
            )
        }
    };
    if items.is_empty() || fetch(items, &mut count) != 0 {
        let mut bytes = 0;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(handle, PDH_FMT_DOUBLE, &mut bytes, &mut count, null_mut())
        };
        if status != PDH_MORE_DATA || bytes == 0 {
            return 0;
        }
        let slots = (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
        items.resize(slots + slots / 4, Default::default());
        if fetch(items, &mut count) != 0 {
            return 0;
        }
    }
    count as usize
}

// Both counter families use "luid_0xHHHHHHHH_0xLLLLLLLL_phys_N".
fn instance_luid(name: &[u16]) -> Option<u64> {
    fn hex(field: &[u16]) -> Option<u32> {
        let digits = field
            .strip_prefix(&b"0x".map(u16::from))
            .or_else(|| field.strip_prefix(&b"0X".map(u16::from)))?;
        if digits.is_empty() || digits.len() > 8 {
            return None;
        }
        digits.iter().try_fold(0u32, |acc, digit| {
            Some((acc << 4) | char::from_u32(*digit as u32)?.to_digit(16)?)
        })
    }
    let mut fields = name
        .strip_prefix(&b"luid_".map(u16::from))?
        .split(|c| *c == b'_' as u16);
    Some((u64::from(hex(fields.next()?)?) << 32) | u64::from(hex(fields.next()?)?))
}

fn assign_memory<'a>(
    rows: impl Iterator<Item = (&'a [u16], f32)>,
    adapters: &[Adapter],
    readings: &mut [GpuSample],
    shared: bool,
) {
    for (name, value) in rows {
        let Some(luid) = instance_luid(name) else {
            continue;
        };
        if let Some(i) = adapters
            .iter()
            .position(|a| a.luid == luid && a.shared == shared)
        {
            readings[i].memory = readings[i].memory.max(0.0) + value;
        }
    }
}

fn assign_engines<'a>(
    rows: impl Iterator<Item = (&'a [u16], f32)>,
    adapters: &[Adapter],
    readings: &mut [GpuSample],
    processes: Option<&mut HashMap<u32, f32>>,
) -> f32 {
    // Both maps borrow the existing PDH buffer. Keep the LUID, physical GPU
    // and engine index, ignoring PDH's duplicate-instance suffix (#N).
    let mut totals = HashMap::new();
    let mut active = HashMap::new();
    for (name, value) in rows {
        let Some(rest) = name.strip_prefix(&b"pid_".map(u16::from)) else {
            continue;
        };
        let Some(end) = rest.iter().position(|&c| c == b'_' as u16) else {
            continue;
        };
        let key = rest[end + 1..].split(|&c| c == b'#' as u16).next().unwrap();
        *totals.entry(key).or_insert(0.0) += value;
        if processes.is_some()
            && value > 0.0
            && let Some(pid) = parse_pid(&rest[..end])
        {
            *active.entry((pid, key)).or_insert(0.0) += value;
        }
    }
    // Validate each distinct engine once. The process peaks below use the
    // same set of adapters as the hardware graphs.
    let mut overall = f32::NAN;
    totals.retain(|name, value| {
        let Some(luid) = instance_luid(name) else {
            return false;
        };
        let pct = value.min(100.0);
        if let Some(i) = adapters.iter().position(|a| a.luid == luid) {
            readings[i].usage = readings[i].usage.max(pct);
        } else if !adapters.is_empty() {
            return false; // Windows can emit extra software/compute-only adapters.
        }
        overall = overall.max(pct);
        true
    });
    if let Some(processes) = processes {
        processes.clear();
        for ((pid, name), value) in active {
            if totals.contains_key(name) {
                let peak = processes.entry(pid).or_insert(0.0);
                *peak = peak.max(value.min(100.0));
            }
        }
    }
    overall
}

fn parse_pid(field: &[u16]) -> Option<u32> {
    if field.is_empty() || field.len() > 10 {
        return None;
    }
    field.iter().try_fold(0u32, |acc, digit| {
        let n = digit.checked_sub(b'0' as u16)?;
        if n > 9 {
            return None;
        }
        acc.checked_mul(10)?.checked_add(u32::from(n))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards() -> [Adapter; 3] {
        [0x1_0000_fc74, 0x1377b, 0xfeed].map(|luid| Adapter {
            luid,
            shared: luid == 0x1377b,
            ..Default::default()
        })
    }

    #[test]
    fn optional_gpu_detection() {
        assert!(DxCore(null_mut()).factory().is_none());
        let gb = 1 << 30;
        assert!(shared_memory(0, gb, None));
        assert!(shared_memory(gb, gb, Some(true)));
        assert!(!shared_memory(gb, gb, None));
        assert!(!shared_memory(1, 0, None));
        assert!(!shared_memory(1, gb, Some(false)));
        let mut counters = GpuCounters::new(|_| panic!("no GPU counters expected"), &[]);
        counters.set_processes(null_mut(), true);
        assert!(!counters.collect_processes);
        assert!(counters.sample(&[], true).is_nan());
    }

    #[test]
    fn missing_counters_do_not_repeat_last_readings() {
        let cards = cards();
        let mut counters = GpuCounters::new(|_| null_mut(), &cards);
        counters.collect_processes = true;
        for collected in [true, false] {
            counters.processes = Some(HashMap::from([(123, 75.0)]));
            counters.readings.fill(GpuSample {
                usage: 75.0,
                memory: 512.0,
            });
            assert!(counters.sample(&cards, collected).is_nan());
            assert!(counters.processes.is_none());
            assert!(
                counters
                    .readings
                    .iter()
                    .all(|g| g.usage.is_nan() && g.memory.is_nan())
            );
        }
    }

    #[test]
    fn engine_groups_keep_both_luid_halves_physical_index_and_engine_index() {
        let mut data = [MISSING; 3];
        let rows = [
            (
                "pid_1_luid_0x00000001_0x0000FC74_phys_0_eng_0_engtype_3D",
                21.0,
            ),
            (
                "pid_28_luid_0x00000001_0x0000FC74_phys_0_eng_0_engtype_3D",
                34.0,
            ),
            (
                "pid_28_luid_0x00000001_0x0000FC74_phys_0_eng_1_engtype_3D",
                18.0,
            ),
            (
                "pid_28_luid_0x00000001_0x0000FC74_phys_1_eng_0_engtype_3D",
                12.0,
            ),
            (
                "pid_31_luid_0x00000000_0x0001377B_phys_0_eng_0_engtype_3D",
                0.0,
            ),
            (
                "pid_31_luid_0x00000000_0x0000FC74_phys_0_eng_0_engtype_3D",
                99.0,
            ),
        ]
        .map(|(key, value)| (key.encode_utf16().collect::<Vec<_>>(), value));
        let total = assign_engines(
            rows.iter().map(|(name, val)| (&name[..], *val)),
            &cards(),
            &mut data,
            None,
        );
        assert_eq!(total, 55.0);
        assert_eq!(data[0].usage, 55.0);
        assert_eq!(data[1].usage, 0.0);
        assert!(data[2].usage.is_nan());
    }

    #[test]
    fn pid_peaks_sum_duplicate_instances_but_keep_engines_and_adapters_separate() {
        let rows = [
            ("pid_5_luid_0x1_0xfc74_phys_0_eng_0_engtype_3D", 21.0),
            ("pid_5_luid_0x1_0xfc74_phys_0_eng_0_engtype_3D#1", 19.0),
            ("pid_6_luid_0x1_0xfc74_phys_0_eng_0_engtype_3D", 23.0),
            ("pid_5_luid_0x1_0xfc74_phys_0_eng_1_engtype_3D", 10.0),
            ("pid_5_luid_0x1_0xfc74_phys_1_eng_0_engtype_3D", 35.0),
            ("pid_5_luid_0x0_0x1377b_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_5_luid_0x0_0xdead_phys_0_eng_0_engtype_3D", 90.0),
            ("pid_7_luid_0x0_0x1377b_phys_0_eng_0_engtype_3D", 0.0),
            ("pid_8_luid_0x0_0xfeed_phys_0_eng_0_engtype_3D", 101.0),
        ]
        .map(|(name, value)| (name.encode_utf16().collect::<Vec<_>>(), value));
        let mut peaks = HashMap::from([(99, 50.0)]);
        let mut data = [MISSING; 3];
        let total = assign_engines(
            rows.iter().map(|(name, value)| (&name[..], *value)),
            &cards(),
            &mut data,
            Some(&mut peaks),
        );
        assert_eq!(total, 100.0);
        assert_eq!(data.map(|g| g.usage), [63.0, 30.0, 100.0]);
        assert_eq!(peaks, HashMap::from([(5, 40.0), (6, 23.0), (8, 100.0)]));
        assert_eq!(
            assign_engines(
                std::iter::once((&rows[7].0[..], 0.0)),
                &cards(),
                &mut [MISSING; 3],
                Some(&mut peaks)
            ),
            0.0
        );
        assert!(peaks.is_empty());
    }

    #[test]
    fn malformed_pid_cannot_be_attributed_to_another_process() {
        for invalid in ["", "-1", "1a", "4294967296", "00000000001"] {
            assert_eq!(parse_pid(&invalid.encode_utf16().collect::<Vec<_>>()), None);
        }
    }

    #[test]
    fn memory_uses_the_matching_pool_only() {
        let mut data = [MISSING; 3];
        let gpu = "luid_0x00000001_0x0000fc74_phys_0"
            .encode_utf16()
            .collect::<Vec<_>>();
        let igpu = "luid_0x00000000_0x0001377B_phys_0"
            .encode_utf16()
            .collect::<Vec<_>>();
        assign_memory(
            [(&igpu[..], 1.0), (&gpu[..], 12.0)].into_iter(),
            &cards(),
            &mut data,
            false,
        );
        assign_memory(
            [(&gpu[..], 2.0), (&igpu[..], 7.0)].into_iter(),
            &cards(),
            &mut data,
            true,
        );
        assert_eq!(data[0].memory, 12.0);
        assert_eq!(data[1].memory, 7.0);
        assert!(data[2].memory.is_nan());
    }
}
