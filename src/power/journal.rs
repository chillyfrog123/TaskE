//! One service writer, any number of read-only GUI clients. A snapshot
//! includes its last sequence number and the previous integration endpoint.
use super::{History, Reading, Stored};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

pub fn root() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into()))
        .join("TaskEPower")
}

pub fn validated_snapshot(local: &Path, root: &Path) -> io::Result<Vec<u8>> {
    let mut snapshot: Stored = serde_json::from_slice(&fs::read(local.join("power.json"))?)?;
    if root.join("power.json").exists() {
        let old: Stored = serde_json::from_slice(&fs::read(root.join("power.json"))?)?;
        if old.sequence > snapshot.sequence && snapshot.sequence != 0 {
            return Err(io::Error::other("Newer service history exists"));
        }
        snapshot.sequence = snapshot.sequence.max(old.sequence);
        snapshot.reset_id = old.reset_id;
    }
    snapshot.anchor = None;
    Ok(serde_json::to_vec(&snapshot)?)
}

#[derive(Serialize, Deserialize)]
struct Entry {
    seq: u64,
    at: i64,
    elapsed: f64,
    reading: Option<Reading>,
}
fn apply(h: &mut History, e: Entry) -> io::Result<()> {
    if e.seq <= h.stored.sequence {
        return Ok(());
    }
    if e.seq != h.stored.sequence + 1 {
        return Err(io::Error::other("Power journal gap"));
    }
    let now = Instant::now();
    if e.elapsed > 0. && e.elapsed <= 2.5 {
        h.previous = h
            .stored
            .anchor
            .take()
            .map(|(at, r)| (now - Duration::from_secs_f64(e.elapsed), at, r));
    } else {
        h.disconnect();
    }
    h.record(e.reading, e.at, now, 2.5);
    h.stored.anchor = h.latest.clone().map(|r| (e.at, r));
    h.stored.sequence = e.seq;
    Ok(())
}
fn replay(h: &mut History, bytes: &[u8]) -> io::Result<usize> {
    let mut consumed = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        apply(h, serde_json::from_slice(line)?)?;
        consumed += line.len();
    }
    Ok(consumed)
}
fn from_store(stored: Stored) -> History {
    History {
        latest: stored.anchor.as_ref().map(|v| v.1.clone()),
        stored,
        ..Default::default()
    }
}

#[allow(dead_code)]
pub struct Writer {
    pub history: History,
    file: File,
    dir: PathBuf,
    last: Option<Instant>,
    sync: Instant,
    compact: Instant,
}
#[allow(dead_code)]
impl Writer {
    pub fn open(dir: &Path) -> io::Result<Self> {
        let mut history = from_store(crate::storage::load(dir, "power")?);
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(dir.join("samples.log"))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        replay(&mut history, &bytes)?;
        let mut w = Self {
            history,
            file,
            dir: dir.into(),
            last: None,
            sync: Instant::now(),
            compact: Instant::now(),
        };
        w.commit()?;
        Ok(w)
    }
    pub fn disconnect(&mut self) {
        self.last = None;
    }
    pub fn reset(&mut self, id: u64) -> io::Result<()> {
        if id == 0 || id == self.history.stored.reset_id {
            return Ok(());
        }
        let seq = self.history.stored.sequence;
        self.history = History::default();
        self.history.stored.sequence = seq;
        self.history.stored.reset_id = id;
        self.last = None;
        self.commit()
    }
    pub fn push(&mut self, reading: Option<Reading>, at: i64, now: Instant) -> io::Result<()> {
        let elapsed = self
            .last
            .replace(now)
            .map_or(0., |t| now.saturating_duration_since(t).as_secs_f64());
        let entry = Entry {
            seq: self.history.stored.sequence + 1,
            at,
            elapsed,
            reading,
        };
        let mut bytes = serde_json::to_vec(&entry)?;
        bytes.push(b'\n');
        self.file.write_all(&bytes)?;
        apply(&mut self.history, entry)?;
        if self.sync.elapsed() >= Duration::from_secs(5) {
            self.file.sync_all()?;
            self.sync = Instant::now();
        }
        if self.compact.elapsed() >= Duration::from_secs(600) {
            self.commit()?;
        }
        Ok(())
    }
    pub fn commit(&mut self) -> io::Result<()> {
        self.file.sync_all()?;
        crate::storage::save(&self.dir, "power", &self.history.stored)?;
        // A crash before truncation leaves duplicate entries. replay skips
        // all sequence numbers already covered by the committed snapshot.
        self.file.set_len(0)?;
        self.file.rewind()?;
        self.file.sync_all()?;
        self.compact = Instant::now();
        Ok(())
    }
}

#[derive(Default)]
pub struct Client {
    modified: Option<SystemTime>,
    offset: u64,
}
impl Client {
    pub fn connect(dir: &Path) -> Option<Self> {
        if cfg!(test) || !dir.join("power-service").is_file() {
            return None;
        }
        Some(Self::default())
    }
    pub fn refresh(&mut self, h: &mut History) -> io::Result<()> {
        self.read(&root(), h)
    }
    fn read(&mut self, dir: &Path, h: &mut History) -> io::Result<()> {
        let base = dir.join("power.json");
        let stamp = fs::metadata(&base)?.modified()?;
        let mut file = File::open(dir.join("samples.log"))?;
        if self.modified != Some(stamp) || file.metadata()?.len() < self.offset {
            *h = from_store(serde_json::from_slice(&fs::read(&base)?)?);
            self.offset = 0;
            self.modified = Some(stamp);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        if let Ok(n) = replay(h, &bytes) {
            self.offset += n as u64;
        } else {
            self.modified = None;
            return Err(io::Error::other("Cannot synchronize power history"));
        }
        let fresh =
            h.stored.recent.back().is_some_and(|(at, _, _)| {
                (jiff::Timestamp::now().as_millisecond() - at).abs() < 12000
            });
        h.service_status = Some(if fresh {
            "Monitoring · 24/7"
        } else {
            "Waiting for power service"
        });
        if !fresh {
            h.latest = None;
        }
        h.error = false;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires installed TaskEPower service"]
    fn live_power_service_reopens_without_replay() {
        let dir = root();
        let mut a = History::default();
        let mut client = Client::default();
        client.read(&dir, &mut a).unwrap();
        let seq = a.stored.sequence;
        let points = a.stored.recent.len();
        let wh = a.totals()[3];
        assert!(a.latest.is_some());
        std::thread::sleep(Duration::from_millis(2200));
        client.read(&dir, &mut a).unwrap();
        assert!(a.stored.sequence > seq && a.totals()[3] > wh);
        let mut b = History::default();
        let mut other = Client::default();
        other.read(&dir, &mut b).unwrap();
        if a.stored.sequence != b.stored.sequence {
            client.read(&dir, &mut a).unwrap();
        }
        assert_eq!(a.stored.sequence, b.stored.sequence);
        assert_eq!(a.totals(), b.totals());
        assert_eq!(a.stored.recent, b.stored.recent);
        assert_eq!(a.stored.component_recent, b.stored.component_recent);
        eprintln!(
            "Loaded {points} points, advanced from {seq} to {}, total {} kWh",
            a.stored.sequence,
            a.totals()[3]
        );
    }
    #[test]
    fn offline_replay_compaction_and_restart() {
        let dir = std::env::temp_dir().join(format!("power-replay-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut w = Writer::open(&dir).unwrap();
        let t = Instant::now();
        let at = jiff::Timestamp::now().as_millisecond() - 100000;
        let sample = || {
            Some(Reading {
                watts: 360.,
                parts: vec![],
            })
        };
        for i in 0..3 {
            w.push(sample(), at + i * 1000, t + Duration::from_secs(i as u64))
                .unwrap();
        }
        let mut client = Client::default();
        let mut display = History::default();
        client.read(&dir, &mut display).unwrap();
        client.read(&dir, &mut display).unwrap();
        let before = display.totals()[3];
        assert!((before - 0.0002).abs() < 1e-10);
        let old_log = fs::read(dir.join("samples.log")).unwrap();
        w.commit().unwrap();
        w.push(sample(), at + 3000, t + Duration::from_secs(3))
            .unwrap();
        drop(w);
        let mut log = old_log;
        log.extend(fs::read(dir.join("samples.log")).unwrap());
        log.extend(b"{");
        fs::write(dir.join("samples.log"), log).unwrap();
        let mut w = Writer::open(&dir).unwrap();
        w.push(sample(), at + 90000, t + Duration::from_secs(90))
            .unwrap();
        w.push(sample(), at + 91000, t + Duration::from_secs(91))
            .unwrap();
        client.read(&dir, &mut display).unwrap();
        assert!((display.totals()[3] - 0.0004).abs() < 1e-10);
        assert_eq!(display.stored.recent.len(), 6);
        w.reset(42).unwrap();
        w.push(sample(), at + 92000, t + Duration::from_secs(92))
            .unwrap();
        w.reset(42).unwrap();
        assert_eq!(w.history.stored.recent.len(), 1);
        drop(w);
        for f in ["power.json", "samples.log"] {
            fs::remove_file(dir.join(f)).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
