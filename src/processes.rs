//! One system snapshot per refresh. Resolve executable paths only for new identities.
pub mod actions;
mod info;
mod paths;

pub use info::{Details, details};

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};
use windows_sys::{
    Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation},
    Win32::{
        Foundation::{STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH},
        System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount},
    },
};

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub name: String,
    pub pid: u32,
    pub usage: Usage,
    pub meta: Metadata,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    pub path: Option<Arc<PathBuf>>,
    pub parent: u32,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    pub priority: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// Windows creation FILETIME, also checked by the action handlers.
    pub created: u64,
    pub cpu: Option<f32>,
    pub ram: u64,
    pub gpu: Option<f32>,
    pub dedicated: Option<f32>,
    pub shared: Option<f32>,
    pub read: Option<f32>,
    pub write: Option<f32>,
    pub threads: u64,
    pub handles: u64,
    pub disk: Option<f32>,
    pub network: Option<f32>,
}

#[derive(Clone, Copy, Default)]
struct Counters {
    created: u64,
    cpu_ticks: u64,
    read: Option<u64>,
    write: Option<u64>,
    disk: Option<u64>,
    network: Option<u64>,
}

struct Cached {
    usage: Counters,
    path: Option<Arc<PathBuf>>,
}

#[derive(Default)]
pub struct Sampler {
    buffer: Vec<u64>,
    previous: HashMap<u32, Cached>,
    next: HashMap<u32, Cached>,
    sampled: Option<Instant>,
}

const INVALID: &str = "Windows returned an invalid process snapshot.";

fn query(buffer: &mut Vec<u64>) -> Result<&[u8], String> {
    // Keep the allocation aligned and reuse it between snapshots. Leave space
    // for processes and threads being created between size and data queries.
    let mut bytes = (buffer.len() * 8).max(1024 * 1024);
    loop {
        if bytes > 128 * 1024 * 1024 {
            return Err("The Windows process list is too large.".into());
        }
        buffer.resize(bytes.div_ceil(8), 0);
        let mut written = 0;
        // SAFETY: the aligned buffer holds at least bytes initialized bytes.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
                &mut written,
            )
        };
        match status {
            STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL => {
                bytes = (bytes * 2).max((written as usize).saturating_add(64 * 1024));
            }
            0 if written != 0 && written as usize <= bytes => {
                // SAFETY: written is bounded above and the slice borrows the
                // original allocation, so embedded image offsets stay valid.
                return Ok(unsafe {
                    std::slice::from_raw_parts(buffer.as_ptr().cast(), written as usize)
                });
            }
            0 => return Err(INVALID.into()),
            _ => return Err(format!("Windows couldn’t list processes (0x{status:08X}).")),
        }
    }
}

// Prefix of SYSTEM_PROCESS_INFORMATION, through SessionId. All fields
// are integers. Never follow the returned UNICODE_STRING address directly.
#[repr(C)]
struct Header {
    next: u32,
    threads: u32,
    private_working_set: i64,
    _reserved: [u64; 2],
    created: u64,
    user: u64,
    kernel: u64,
    name_len: u16,
    name_capacity: u16,
    name_address: usize,
    priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
}

const HEADER_BYTES: usize = if cfg!(target_pointer_width = "64") {
    256
} else {
    184
};
const THREAD_BYTES: usize = if cfg!(target_pointer_width = "64") {
    80
} else {
    64
};

fn record(bytes: &[u8]) -> Result<(Header, &[u8], &[u8]), &'static str> {
    if bytes.len() < HEADER_BYTES {
        return Err(INVALID);
    }
    // SAFETY: Header fits in the fixed record prefix, all bit patterns are valid.
    let header = unsafe { bytes.as_ptr().cast::<Header>().read_unaligned() };
    let end = match header.next as usize {
        0 => bytes.len(),
        n if n.is_multiple_of(8) && n <= bytes.len() - HEADER_BYTES => n,
        _ => return Err(INVALID),
    };
    let ext_start = (header.threads as usize)
        .checked_mul(THREAD_BYTES)
        .and_then(|n| n.checked_add(HEADER_BYTES))
        .ok_or(INVALID)?;
    let name_start = if header.name_address == 0 && header.name_len == 0 {
        end
    } else {
        header
            .name_address
            .checked_sub(bytes.as_ptr() as usize)
            .ok_or(INVALID)?
    };
    let len = header.name_len as usize;
    if ext_start > name_start
        || name_start > end
        || header.name_capacity as usize > end - name_start
        || !len.is_multiple_of(2)
        || header.name_len > header.name_capacity
    {
        return Err(INVALID);
    }
    Ok((
        header,
        &bytes[ext_start..name_start],
        &bytes[name_start..name_start + len],
    ))
}

fn counters(header: &Header, ext: &[u8]) -> Counters {
    // Windows x64 appends SYSTEM_PROCESS_INFORMATION_EXTENSION after the
    // thread array. Its first two counters are disk bytes read and written.
    // NetworkTxRxBytes is at EnergyValues + 88, i.e. 64 + 88. Ordinary I/O
    // transfer counts include pipes and sockets and cannot substitute for disk.
    let read = |offset: usize| {
        if !cfg!(target_pointer_width = "64") {
            return None;
        }
        Some(u64::from_le_bytes(
            ext.get(offset..offset + 8)?.try_into().ok()?,
        ))
    };
    Counters {
        created: header.created,
        cpu_ticks: header.user.saturating_add(header.kernel),
        read: read(0),
        write: read(8),
        disk: read(0).zip(read(8)).and_then(|(r, w)| r.checked_add(w)),
        network: read(152),
    }
}

fn rates(now: Counters, prev: Option<Counters>, seconds: f64, processors: u32) -> Usage {
    let mut usage = Usage {
        created: now.created,
        ..Usage::default()
    };
    let Some(old) = prev.filter(|p| p.created == now.created && now.created != 0) else {
        return usage;
    };
    if seconds <= 0. || !seconds.is_finite() {
        return usage;
    }
    // CPU time is in 100 ns units. Normalize against the whole machine.
    if processors != 0
        && let Some(delta) = now.cpu_ticks.checked_sub(old.cpu_ticks)
    {
        usage.cpu =
            Some((delta as f64 / (100_000. * seconds * f64::from(processors))).min(100.) as f32);
    }
    let per_second = |new: Option<u64>, old: Option<u64>| {
        Some((new?.checked_sub(old?)? as f64 / seconds) as f32)
    };
    usage.read = per_second(now.read, old.read);
    usage.write = per_second(now.write, old.write);
    usage.disk = per_second(now.disk, old.disk);
    usage.network = per_second(now.network, old.network);
    usage
}

impl Sampler {
    pub fn sample(
        &mut self,
        gpu: Option<&HashMap<u32, f32>>,
        pools: &[Option<HashMap<u32, f32>>; 2],
    ) -> Result<Vec<Process>, String> {
        let mut bytes = query(&mut self.buffer)?;
        let now = Instant::now();
        let seconds = self
            .sampled
            .map_or(0., |t| now.duration_since(t).as_secs_f64());
        let processors = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
        let mut rows = Vec::with_capacity(self.previous.len().max(256));
        let mut unresolved = Vec::new();
        self.next.clear();
        loop {
            let (header, ext, name_bytes) = record(bytes)?;
            let pid = u32::try_from(header.pid).map_err(|_| INVALID)?;
            if pid != 0 {
                let name = if name_bytes.is_empty() {
                    format!("Process {pid}")
                } else {
                    let words = name_bytes
                        .chunks_exact(2)
                        .map(|w| u16::from_le_bytes([w[0], w[1]]));
                    char::decode_utf16(words)
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                        .collect()
                };
                let current = counters(&header, ext);
                let prev = self
                    .previous
                    .get(&pid)
                    .filter(|p| p.usage.created == current.created);
                let mut usage = rates(current, prev.map(|p| p.usage), seconds, processors);
                let bytes = |i: usize| {
                    pools[i]
                        .as_ref()
                        .map(|m| m.get(&pid).copied().unwrap_or_default())
                };
                usage.dedicated = bytes(0);
                usage.shared = bytes(1);
                usage.threads = header.threads.into();
                usage.handles = header.handles.into();
                usage.ram = header.private_working_set.max(0) as u64;
                usage.gpu = gpu
                    .map(|g| g.get(&pid).copied().unwrap_or(0.))
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0., 100.));
                let path = if let Some(prev) = prev {
                    prev.path.clone()
                } else if pid > 4 && current.created != 0 {
                    let path = actions::path(pid, current.created).ok().map(Arc::new);
                    if path.is_none() {
                        unresolved.push(rows.len());
                    }
                    path
                } else {
                    None
                };
                self.next.insert(
                    pid,
                    Cached {
                        usage: current,
                        path: path.clone(),
                    },
                );
                let meta = Metadata {
                    path,
                    parent: u32::try_from(header.parent).unwrap_or_default(),
                    threads: header.threads,
                    handles: header.handles,
                    session: header.session,
                    priority: header.priority,
                };
                rows.push(Process {
                    name,
                    pid,
                    usage,
                    meta,
                });
            }
            if header.next == 0 {
                break;
            }
            bytes = &bytes[header.next as usize..];
        }
        if !unresolved.is_empty() {
            let identities = unresolved
                .iter()
                .map(|&i| (rows[i].pid, rows[i].usage.created));
            let mut verified = paths::listed(identities, &mut self.buffer);
            for i in unresolved {
                let row = &mut rows[i];
                if let Some(path) = verified.remove(&row.pid) {
                    row.meta.path = Some(Arc::new(path));
                    if let Some(cached) = self.next.get_mut(&row.pid) {
                        cached.path.clone_from(&row.meta.path);
                    }
                }
            }
        }
        // Commit only a fully parsed snapshot, dropping exited processes.
        std::mem::swap(&mut self.previous, &mut self.next);
        self.next.clear();
        self.sampled = Some(now);
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn rates_use_elapsed_time_logical_processors_and_creation_time() {
        let old = Counters {
            created: 8,
            cpu_ticks: 100,
            read: Some(50),
            write: Some(150),
            disk: Some(200),
            network: Some(10),
        };
        let current = Counters {
            cpu_ticks: 10_000_100,
            read: Some(250),
            write: Some(550),
            disk: Some(800),
            network: Some(60),
            ..old
        };
        let usage = rates(current, Some(old), 2., 4);
        assert_eq!(usage.cpu, Some(12.5));
        assert_eq!((usage.read, usage.write), (Some(100.), Some(200.)));
        assert_eq!(usage.disk, Some(300.));
        assert_eq!(usage.network, Some(25.));
        let blank = Usage {
            created: 8,
            ..Default::default()
        };
        assert_eq!(rates(current, None, 2., 4), blank);
        assert_eq!(
            rates(current, Some(Counters { created: 7, ..old }), 2., 4),
            blank
        );
        assert_eq!(rates(old, Some(current), 2., 4), blank);
        assert_eq!(rates(current, Some(old), 0., 4), blank);
    }

    #[test]
    fn invalid_lengths_are_rejected_without_dereferencing_foreign_pointers() {
        let mut bytes = vec![0; HEADER_BYTES];
        assert!(record(&bytes[..HEADER_BYTES - 1]).is_err());
        bytes[..4].copy_from_slice(&8u32.to_le_bytes());
        assert!(record(&bytes).is_err());
        bytes[..4].fill(0);
        bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(record(&bytes).is_err());
        bytes[4..8].fill(0);
        let start = offset_of!(Header, name_address);
        bytes[start..start + size_of::<usize>()].copy_from_slice(&usize::MAX.to_le_bytes());
        assert!(record(&bytes).is_err());
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn extension_follows_threads_and_stops_before_name() {
        let start = HEADER_BYTES + THREAD_BYTES;
        for size in [0, 8, 16, 152, 160, 368] {
            let mut bytes = vec![0; start + size + 8];
            bytes[4] = 1;
            bytes[56] = 6;
            bytes[58] = 8;
            let name = bytes.as_ptr() as usize + start + size;
            bytes[64..72].copy_from_slice(&name.to_le_bytes());
            if size >= 16 {
                bytes[start] = 12;
                bytes[start + 8] = 7;
            }
            if size >= 160 {
                bytes[start + 152] = 9;
            }
            bytes[start + size..].copy_from_slice(b"a\0b\0c\0\0\0");
            let (header, ext, name_bytes) = record(&bytes).unwrap();
            assert_eq!(name_bytes, b"a\0b\0c\0");
            let current = counters(&header, ext);
            assert_eq!(current.disk, (size >= 16).then_some(19));
            assert_eq!(current.network, (size >= 160).then_some(9));
            bytes[56] = 7;
            assert!(record(&bytes).is_err());
        }
    }

    #[test]
    #[ignore = "Reads two live Windows process snapshots and checks this test's own identity"]
    fn live_process_snapshot() {
        let mut sampler = Sampler::default();
        let pid = std::process::id();
        let rows = sampler.sample(None, &Default::default()).unwrap();
        assert!(rows.iter().all(|p| p.pid != 0 && p.usage.gpu.is_none()));
        let this = rows.iter().find(|p| p.pid == pid).unwrap();
        let path = actions::path(pid, this.usage.created).unwrap();
        let cached = this.meta.path.as_ref().unwrap();
        assert_eq!(cached.as_ref(), &path);
        assert!(this.meta.threads > 0 && this.meta.handles > 0);
        assert_eq!(
            path.canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .eq_ignore_ascii_case(this.name.as_str())
        );
        assert_eq!(this.usage.cpu, None);
        let rows = sampler
            .sample(Some(&HashMap::from([(pid, 17.)])), &Default::default())
            .unwrap();
        let same = rows.iter().find(|p| p.pid == pid).unwrap();
        assert!(Arc::ptr_eq(cached, same.meta.path.as_ref().unwrap()));
        let usage = same.usage;
        assert!(usage.cpu.is_some_and(|v| (0.0..=100.0).contains(&v)));
        assert_eq!(usage.gpu, Some(17.));
        assert!(
            rows.iter()
                .filter(|p| p.pid != pid)
                .all(|p| p.usage.gpu == Some(0.))
        );
        eprintln!(
            "{} processes, {} disk and {} network rates",
            rows.len(),
            rows.iter().filter(|p| p.usage.disk.is_some()).count(),
            rows.iter().filter(|p| p.usage.network.is_some()).count()
        );
    }
}

// Read only network counters here. No process handles or path lookups while
// the Processes page is closed.
#[derive(Default)]
pub struct NetworkSampler {
    buffer: Vec<u64>,
    previous: HashMap<(usize, u64), u64>,
    next: HashMap<(usize, u64), u64>,
}

impl NetworkSampler {
    pub fn sample(&mut self) -> Result<Vec<(u32, String, u64)>, String> {
        let mut bytes = query(&mut self.buffer)?;
        self.next.clear();
        let mut totals = Vec::new();
        loop {
            let (header, ext, name) = record(bytes)?;
            if header.pid != 0
                && let Some(n) = counters(&header, ext).network
            {
                let key = (header.pid, header.created);
                self.next.insert(key, n);
                if let Some(&old) = self.previous.get(&key)
                    && n > old
                {
                    let words = name
                        .chunks_exact(2)
                        .map(|w| u16::from_le_bytes([w[0], w[1]]));
                    let name: String = char::decode_utf16(words)
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                        .collect();
                    totals.push((
                        header.pid as u32,
                        if name.is_empty() {
                            "Unknown".into()
                        } else {
                            name
                        },
                        n - old,
                    ));
                }
            }
            if header.next == 0 {
                break;
            }
            bytes = &bytes[header.next as usize..];
        }
        std::mem::swap(&mut self.previous, &mut self.next);
        if self.previous.is_empty() {
            return Err("Network counters unavailable".into());
        }
        Ok(totals)
    }
}
