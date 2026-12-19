//! Fixed 12-hour ring. Time is measured in half-second slots, independent
//! of the selected update speed. Adapter IDs survive a DXGI enumeration change.
use crate::metrics::{GpuSample, Sample};
use smallvec::SmallVec;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
const SLOTS: usize = 12 * 60 * 60 * 2;
const FILE: &str = "history-v2.bin";
const HEADER: usize = 4096;
const BASE: usize = 44;
const MAX_ADAPTERS: usize = 64;

pub fn tick(time: SystemTime) -> i64 {
    (time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        / 500) as i64
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Retention {
    pub usage: bool,
    pub memory: bool,
}
impl Default for Retention {
    fn default() -> Self {
        Self {
            usage: true,
            memory: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub tick: i64,
    pub step: u8,
    pub keep: Retention,
    pub base: Sample,
    pub gpus: SmallVec<[GpuSample; 2]>,
}
impl From<Sample> for Frame {
    fn from(base: Sample) -> Self {
        Self {
            tick: base.at * 2,
            step: 2,
            keep: Retention::default(),
            base,
            gpus: SmallVec::new(),
        }
    }
}
pub struct History {
    samples: VecDeque<Frame>,
    ids: Vec<String>,
    retention: Retention,
    legacy: Option<std::path::PathBuf>,
    file: Option<File>,
    pending: usize,
    rebuild: bool,
    error: Option<String>,
}
impl History {
    pub fn open(dir: &Path, ids: Vec<String>) -> Self {
        Self::open_at(dir, ids, tick(SystemTime::now()))
    }
    fn open_at(dir: &Path, ids: Vec<String>, now: i64) -> Self {
        let mut h = Self {
            samples: VecDeque::new(),
            ids,
            retention: Retention::default(),
            legacy: Some(dir.join("history-v1.bin")),
            file: None,
            pending: 0,
            rebuild: false,
            error: None,
        };
        if let Err(e) = h.load(dir, now) {
            h.error = Some(e.to_string());
        }
        h
    }
    fn load(&mut self, dir: &Path, now: i64) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let mut file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(FILE))?;
        file.try_lock()?;
        let len = file.metadata()?.len() as usize;
        let mut header = [0u8; HEADER];
        let saved = if len >= HEADER {
            file.read_exact(&mut header)?;
            let end = header.iter().position(|&b| b == 0).unwrap_or(HEADER);
            serde_json::from_slice::<Vec<String>>(&header[..end])
                .ok()
                .filter(|v| v.len() <= MAX_ADAPTERS)
        } else {
            None
        };
        if let Some(ids) = saved {
            let stride = BASE + 8 * ids.len();
            let mut data = vec![0; (len - HEADER).min(SLOTS * stride)];
            file.read_exact(&mut data)?;
            self.rebuild = ids != self.ids
                || !(len - HEADER).is_multiple_of(stride)
                || len > HEADER + SLOTS * stride;
            let map = self
                .ids
                .iter()
                .map(|id| ids.iter().position(|other| id == other))
                .collect::<Vec<_>>();
            for t in now - SLOTS as i64 + 1..=now {
                let start = offset(t, stride);
                let Some(bytes) = data.get(start..start + stride) else {
                    continue;
                };
                let packed = i64::from_le_bytes(bytes[..8].try_into().unwrap());
                if packed == 0 {
                    continue;
                }
                let step = (packed & 15) as u8;
                if packed >> 4 != t || !matches!(step, 1 | 2 | 4 | 10) || !valid(bytes) {
                    self.rebuild = true;
                    continue;
                }
                let mut base = decode(bytes);
                base.at = t.div_euclid(2);
                let gpus = map
                    .iter()
                    .map(|idx| match idx {
                        Some(i) => GpuSample {
                            usage: float(bytes, 40 + i * 8),
                            memory: float(bytes, 44 + i * 8),
                        },
                        None => GpuSample {
                            usage: f32::NAN,
                            memory: f32::NAN,
                        },
                    })
                    .collect();
                self.samples.push_back(Frame {
                    tick: t,
                    step,
                    base,
                    gpus,
                    keep: Retention::default(),
                });
            }
        } else {
            self.rebuild = true;
            // Keep older CPU/RAM/disk/network history. Aggregate GPU readings
            // cannot be assigned to an individual device.
            if len == 0
                && let Ok(old) = File::open(dir.join("history-v1.bin"))
            {
                let mut data = Vec::new();
                old.take((SLOTS / 2 * BASE) as u64).read_to_end(&mut data)?;
                for at in now / 2 - (SLOTS / 2) as i64 + 1..=now / 2 {
                    let i = at.rem_euclid((SLOTS / 2) as i64) as usize * BASE;
                    if let Some(bytes) = data.get(i..i + BASE)
                        && bytes[..8] == at.to_le_bytes()
                        && valid(bytes)
                    {
                        self.samples.push_back(decode(bytes).into());
                    }
                }
            }
        }
        self.file = Some(file);
        Ok(())
    }
    pub fn samples(&self) -> &VecDeque<Frame> {
        &self.samples
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    // Scrub only the on-disk fields. A sample collected while saving was off
    // must never be backfilled when the switch is turned on again.
    pub fn set_retention(&mut self, retention: Retention) {
        if self.retention == retention {
            return;
        }
        self.retention = retention;
        if !retention.usage || !retention.memory {
            for s in &mut self.samples {
                s.keep.usage &= retention.usage;
                s.keep.memory &= retention.memory;
            }
            self.rebuild = true;
            self.flush();
        }
    }
    pub fn push(&mut self, frame: impl Into<Frame>) {
        let mut frame = frame.into();
        frame.keep = self.retention;
        let at = frame.tick;
        if self.samples.back().is_some_and(|s| s.tick > at) {
            self.samples
                .truncate(self.samples.partition_point(|s| s.tick <= at));
            self.rebuild = true;
        }
        if self.samples.back().is_some_and(|s| s.tick == at) {
            self.samples.pop_back();
        }
        while self
            .samples
            .front()
            .is_some_and(|s| at - s.tick >= SLOTS as i64)
        {
            self.samples.pop_front();
        }
        let step = frame.step;
        self.samples.push_back(frame);
        if !self.retention.usage && !self.retention.memory && !self.rebuild {
            return;
        }
        self.pending = (self.pending + 1).min(self.samples.len());
        if self.pending * step as usize >= 30 {
            self.flush();
        }
    }
    pub fn flush(&mut self) {
        if self.file.is_none() || self.pending == 0 && !self.rebuild {
            return;
        }
        let result = self.write();
        self.pending = 0;
        self.rebuild = result.is_err();
        self.error = result.err().map(|e| e.to_string());
    }
    fn write(&mut self) -> io::Result<()> {
        let file = self.file.as_mut().unwrap();
        let stride = BASE + 8 * self.ids.len();
        if self.rebuild {
            let ids = serde_json::to_vec(&self.ids)?;
            if ids.len() > HEADER || self.ids.len() > MAX_ADAPTERS {
                return Err(io::Error::other("Too many GPU IDs"));
            }
            let mut header = [0u8; HEADER];
            header[..ids.len()].copy_from_slice(&ids);
            file.rewind()?;
            file.write_all(&header)?;
            file.set_len(HEADER as u64)?;
        }
        let count = if self.rebuild {
            self.samples.len()
        } else {
            self.pending
        };
        let mut buffer = Vec::new();
        let mut start = 0;
        // A batch is normally one contiguous write. Split on wrap or long gaps.
        for s in self.samples.range(self.samples.len() - count..) {
            if !s.keep.usage && !s.keep.memory {
                continue;
            }
            let slot = offset(s.tick, stride);
            if !buffer.is_empty() && (slot < start || slot > start + buffer.len() + 10 * stride) {
                save(file, start, &buffer)?;
                buffer.clear();
            }
            if buffer.is_empty() {
                start = slot;
            }
            let idx = slot - start;
            buffer.resize(idx + stride, 0);
            encode(s, &mut buffer[idx..]);
        }
        if !buffer.is_empty() {
            save(file, start, &buffer)?;
        }
        // Drop the legacy archive only after a successful conversion and an
        // explicit opt-out. It otherwise retains a second copy of both fields.
        if self.retention != Retention::default()
            && let Some(path) = &self.legacy
        {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            self.legacy = None;
        }
        Ok(())
    }
}
impl Drop for History {
    fn drop(&mut self) {
        self.flush();
    }
}
fn offset(t: i64, stride: usize) -> usize {
    t.rem_euclid(SLOTS as i64) as usize * stride
}
fn save(file: &mut File, start: usize, b: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start((HEADER + start) as u64))?;
    file.write_all(b)
}
fn checksum(b: &[u8]) -> [u8; 4] {
    b.iter()
        .fold(0x811c9dc5u32, |hash, &v| {
            (hash ^ v as u32).wrapping_mul(0x01000193)
        })
        .to_le_bytes()
}
fn valid(b: &[u8]) -> bool {
    let (data, hash) = b.split_at(b.len() - 4);
    hash == checksum(data)
}
fn float(b: &[u8], i: usize) -> f32 {
    f32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn encode(frame: &Frame, b: &mut [u8]) {
    let s = frame.base;
    let (data, hash) = b.split_at_mut(b.len() - 4);
    data[..8].copy_from_slice(&((frame.tick << 4) | i64::from(frame.step)).to_le_bytes());
    let readings = [s.cpu, s.ram, s.gpu, s.disk, s.read, s.write, s.rx, s.tx];
    let values = readings
        .into_iter()
        .chain(frame.gpus.iter().flat_map(|g| [g.usage, g.memory]))
        .chain(std::iter::repeat(f32::NAN));
    for (i, (field, val)) in data[8..]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(values)
        .enumerate()
    {
        let memory = i == 1 || (i >= 8 && i % 2 == 1);
        let keep = if memory {
            frame.keep.memory
        } else {
            frame.keep.usage
        };
        *field = if keep { val } else { f32::NAN }.to_le_bytes();
    }
    hash.copy_from_slice(&checksum(data));
}
fn decode(b: &[u8]) -> Sample {
    Sample {
        at: i64::from_le_bytes(b[..8].try_into().unwrap()),
        cpu: float(b, 8),
        ram: float(b, 12),
        gpu: float(b, 16),
        disk: float(b, 20),
        read: float(b, 24),
        write: float(b, 28),
        rx: float(b, 32),
        tx: float(b, 36),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env,
        path::PathBuf,
        process,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!("taske-history-{}-{id}", process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0.join(FILE));
            let _ = fs::remove_dir(&self.0);
        }
    }

    fn sample(at: i64) -> Sample {
        Sample {
            at,
            cpu: 1.5,
            ram: 2.5,
            gpu: f32::NAN,
            disk: 4.5,
            read: 512.0,
            write: 1024.0,
            rx: 111.0,
            tx: 222.0,
        }
    }

    fn times(h: &History) -> Vec<i64> {
        h.samples().iter().map(|s| s.base.at).collect()
    }

    #[test]
    fn wraps_at_twelve_hours_and_expires_while_closed() {
        let dir = Scratch::new();
        let mut h = History::open_at(&dir.0, vec![], 0);
        let end = (SLOTS / 2) as i64 + 270;
        for at in 0..=end {
            h.push(sample(at));
        }
        assert_eq!(h.samples().len(), SLOTS / 2);
        assert_eq!(h.samples()[0].base.at, 271);
        assert!(h.error().is_none());
        drop(h);
        assert_eq!(
            fs::metadata(dir.0.join(FILE)).unwrap().len(),
            (HEADER + (SLOTS - 1) * BASE) as u64
        );

        let h = History::open_at(&dir.0, vec![], 2 * end);
        assert_eq!(h.samples().len(), SLOTS / 2);
        assert!(h.samples().iter().map(|s| s.base.at).eq(271..=end));
        drop(h);
        let h = History::open_at(&dir.0, vec![], 2 * end + SLOTS as i64);
        assert!(h.samples().is_empty());
    }

    #[test]
    fn batches_writes_and_keeps_gaps_and_unavailable_readings() {
        let dir = Scratch::new();
        let mut h = History::open_at(&dir.0, vec![], 0);
        for at in [0, 1, 200, 202] {
            h.push(sample(at));
        }
        assert_eq!(fs::metadata(dir.0.join(FILE)).unwrap().len(), 0);
        drop(h);
        let h = History::open_at(&dir.0, vec![], 2 * 203);
        assert_eq!(times(&h), [0, 1, 200, 202]);
        let last = h.samples().back().unwrap();
        assert!(last.base.gpu.is_nan());
        assert_eq!(last.base.tx, sample(202).tx);
    }

    #[test]
    fn skips_corruption_and_incomplete_tail() {
        let dir = Scratch::new();
        let mut h = History::open_at(&dir.0, vec![], 0);
        for at in 1..=4 {
            h.push(sample(at));
        }
        drop(h);
        let path = dir.0.join(FILE);
        let mut bytes = fs::read(&path).unwrap();
        bytes[HEADER + offset(4, BASE) + 10] ^= 0x80;
        bytes.truncate(bytes.len() - 3);
        fs::write(&path, bytes).unwrap();
        let h = History::open_at(&dir.0, vec![], 2 * 4);
        assert_eq!(times(&h), [1, 3]);
    }

    #[test]
    fn rollback_and_duplicate_seconds_replace_superseded_data() {
        let dir = Scratch::new();
        let mut h = History::open_at(&dir.0, vec![], 0);
        for at in 1..=4 {
            h.push(sample(at));
        }
        h.flush();
        h.push(sample(2));
        h.push(Sample {
            cpu: 31.0,
            ..sample(2)
        });
        assert_eq!(times(&h), [1, 2]);
        drop(h);
        let h = History::open_at(&dir.0, vec![], 2 * 10);
        assert_eq!(times(&h), [1, 2]);
        assert_eq!(h.samples()[1].base.cpu, 31.0);
    }

    #[test]
    fn legacy_readings_migrate_once_without_assigning_combined_gpu_to_a_card() {
        let dir = Scratch::new();
        let mut bytes = vec![0; BASE * 2];
        let old = &mut bytes[BASE..];
        old[..8].copy_from_slice(&1i64.to_le_bytes());
        for (i, value) in [25f32, 56., 77., 10., 15., 12., 16., 21.]
            .iter()
            .enumerate()
        {
            old[8 + i * 4..12 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        let hash = checksum(&old[..40]);
        old[40..].copy_from_slice(&hash);
        let legacy = dir.0.join("history-v1.bin");
        fs::write(&legacy, &bytes).unwrap();
        let open = || History::open_at(&dir.0, vec!["device".into()], 4);
        let h = open();
        assert_eq!(times(&h), [1]);
        assert_eq!(h.samples()[0].base.cpu, 25.);
        assert!(h.samples()[0].gpus.is_empty());
        drop(h);
        let mut h = open();
        assert!(h.samples()[0].gpus[0].usage.is_nan());
        h.set_retention(Retention {
            usage: false,
            memory: true,
        });
        assert!(!legacy.exists());
        drop(h);
        let h = open();
        assert_eq!(h.samples()[0].base.ram, 56.);
        assert!(h.samples()[0].base.gpu.is_nan());
        assert!(h.samples()[0].base.cpu.is_nan());
    }

    #[test]
    fn adapter_history_follows_identity_after_reordering() {
        let dir = Scratch::new();
        let ids = vec!["integrated".into(), "discrete".into()];
        let mut h = History::open_at(&dir.0, ids, 0);
        for tick in 1..=3 {
            h.push(Frame {
                tick,
                step: 1,
                keep: Retention::default(),
                base: sample(tick / 2),
                gpus: smallvec::smallvec![
                    GpuSample {
                        usage: 22.,
                        memory: 100.
                    },
                    GpuSample {
                        usage: 67.,
                        memory: 500.
                    }
                ],
            });
        }
        drop(h);
        let h = History::open_at(
            &dir.0,
            vec!["discrete".into(), "other".into(), "integrated".into()],
            3,
        );
        assert_eq!(h.samples().len(), 3);
        let g = &h.samples()[2].gpus;
        assert_eq!(g[0].usage, 67.);
        assert!(g[1].memory.is_nan());
        assert_eq!(g[2].memory, 100.);
    }
    #[test]
    fn history_switches_clear_only_the_chosen_group_and_never_backfill() {
        for usage in [true, false] {
            let dir = Scratch::new();
            let open = || History::open_at(&dir.0, vec!["gpu".into()], 20);
            let mut h = open();
            let frame = |at| Frame {
                gpus: smallvec::smallvec![GpuSample {
                    usage: 38.,
                    memory: 512.
                }],
                ..sample(at).into()
            };
            h.push(frame(1));
            h.flush();
            h.set_retention(Retention {
                usage,
                memory: !usage,
            });
            h.push(frame(2));
            assert_eq!(h.samples()[0].gpus[0].memory, 512.);
            assert_eq!(h.samples()[1].gpus[0].usage, 38.);
            h.set_retention(Retention::default());
            h.push(frame(3));
            drop(h);
            let mut h = open();
            assert_eq!(times(&h), [1, 2, 3]);
            for v in h.samples().iter().take(2) {
                assert_eq!(v.base.cpu.is_finite(), usage);
                assert_eq!(v.base.tx.is_finite(), usage);
                assert_eq!(v.base.ram.is_finite(), !usage);
                assert_eq!(v.gpus[0].usage.is_finite(), usage);
                assert_eq!(v.gpus[0].memory.is_finite(), !usage);
            }
            assert_eq!(h.samples()[2].gpus[0].memory, 512.);
            h.set_retention(Retention {
                usage: false,
                memory: false,
            });
            h.push(frame(4));
            assert_eq!(h.samples().len(), 4);
            drop(h);
            assert!(open().samples().is_empty());
            assert_eq!(fs::metadata(dir.0.join(FILE)).unwrap().len(), HEADER as u64);
        }
    }
    #[test]
    fn a_second_writer_falls_back_to_memory() {
        let dir = Scratch::new();
        let first = History::open(&dir.0, vec![]);
        assert!(first.error().is_none());
        let mut second = History::open(&dir.0, vec![]);
        assert!(second.error().is_some());
        second.push(sample(3));
        second.flush();
        assert_eq!(times(&second), [3]);
        assert!(second.error().is_some());
    }
}
