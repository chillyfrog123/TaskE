use std::{
    ptr::read_volatile,
    sync::atomic::{Ordering, fence},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{Memory::*, SystemInformation::GetTickCount64},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Row {
    guid: [u8; 16],
    down: u64,
    up: u64,
    name: [u16; 128],
}
const _: () = assert!(size_of::<Row>() == 288);
#[derive(Default)]
pub(crate) struct Snapshot {
    started: u64,
    lost: u64,
    rows: Vec<Row>,
}

// The LocalService writer publishes append-only slots under an odd/even
// sequence counter. Never keep a mapping open across service restarts.
pub(crate) fn snapshot() -> Option<Snapshot> {
    unsafe {
        let file = OpenFileMappingW(
            FILE_MAP_READ,
            0,
            windows_sys::w!("Global\\TaskE.Network.v2"),
        );
        if file.is_null() {
            return None;
        }
        let view = MapViewOfFile(file, FILE_MAP_READ, 0, 0, 32 + 16384 * size_of::<Row>());
        CloseHandle(file);
        if view.Value.is_null() {
            return None;
        }
        let p = view.Value.cast::<u32>();
        let mut result = None;
        for _ in 0..4 {
            let seq = read_volatile(p);
            if seq & 1 != 0 {
                std::thread::yield_now();
                continue;
            }
            fence(Ordering::Acquire);
            let count = read_volatile(p.add(1)) as usize;
            let header = p.cast::<u64>();
            let started = read_volatile(header.add(1));
            let tick = read_volatile(header.add(2));
            let lost = read_volatile(header.add(3));
            if count > 16384
                || started == 0
                || tick == 0
                || GetTickCount64().saturating_sub(tick) > 5000
            {
                break;
            }
            let rows = p.add(8).cast::<Row>();
            let copy = (0..count).map(|i| read_volatile(rows.add(i))).collect();
            fence(Ordering::SeqCst);
            if read_volatile(p) == seq {
                result = Some(Snapshot {
                    started,
                    lost,
                    rows: copy,
                });
                break;
            }
        }
        UnmapViewOfFile(view);
        result
    }
}
pub struct Delta {
    pub adapter: Option<String>,
    pub name: String,
    pub down: u64,
    pub up: u64,
}
pub struct Batch {
    pub lost: u64,
    pub changes: Vec<Delta>,
}
// Save the cursor in the same JSON transaction as the totals it advances.
// An unavailable service must never erase the last applied counters.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Reader {
    epoch: u64,
    applied: Vec<[u64; 2]>,
}
impl Reader {
    pub fn active(&self) -> bool {
        self.epoch != 0
    }
    pub fn update(&mut self, current: Snapshot) -> Batch {
        if current.started != self.epoch {
            self.applied.clear();
            self.epoch = current.started;
        }
        let mut changes = Vec::new();
        if self.applied.len() < current.rows.len() {
            self.applied.resize(current.rows.len(), [0; 2]);
        }
        for (r, prev) in current.rows.iter().zip(&mut self.applied) {
            let down = r.down.saturating_sub(prev[0]);
            let up = r.up.saturating_sub(prev[1]);
            prev[0] = prev[0].max(r.down);
            prev[1] = prev[1].max(r.up);
            if down == 0 && up == 0 && r.name[0] != 1 {
                continue;
            }
            let name = String::from_utf16_lossy(
                &r.name[..r.name.iter().position(|v| *v == 0).unwrap_or(128)],
            );
            let g = r.guid;
            let adapter = (g != [0; 16]).then(|| {
                format!(
                    "{:08x}{:04x}{:04x}{:02x?}",
                    u32::from_le_bytes(g[..4].try_into().unwrap()),
                    u16::from_le_bytes(g[4..6].try_into().unwrap()),
                    u16::from_le_bytes(g[6..8].try_into().unwrap()),
                    &g[8..]
                )
            });
            changes.push(Delta {
                adapter,
                name,
                down,
                up,
            });
        }
        Batch {
            lost: current.lost,
            changes,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_without_replay() {
        let sample = |started, n| Snapshot {
            started,
            lost: 0,
            rows: vec![Row {
                guid: [1; 16],
                name: [0; 128],
                down: n,
                up: 2 * n,
            }],
        };
        let mut reader = Reader::default();
        assert_eq!(reader.update(sample(1, 100)).changes[0].down, 100);
        let mut reader: Reader =
            serde_json::from_slice(&serde_json::to_vec(&reader).unwrap()).unwrap();
        let delta = reader.update(sample(1, 150));
        assert_eq!((delta.changes[0].down, delta.changes[0].up), (50, 100));
        assert!(reader.update(sample(1, 150)).changes.is_empty());
        assert!(reader.update(sample(1, 145)).changes.is_empty());
        assert_eq!(reader.update(sample(1, 152)).changes[0].down, 2);
        assert_eq!(reader.update(sample(2, 7)).changes[0].down, 7);
    }
    #[test]
    #[ignore = "requires installed network service"]
    fn live_service() {
        let s = snapshot().expect("No service snapshot");
        let mut counts = [0u64; 4];
        for r in &s.rows {
            if r.name[0] == 1 {
                continue;
            }
            let i = if r.guid == [0; 16] { 2 } else { 0 };
            counts[i] += r.down;
            counts[i + 1] += r.up;
        }
        eprintln!(
            "{} slots, down/up mapped then unmapped {:?}, loss {}",
            s.rows.len(),
            counts,
            s.lost
        );
        assert!(counts[0] > 0 && counts[1] > 0);
    }
}
