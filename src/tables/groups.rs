use super::*;
use smallvec::SmallVec;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default)]
pub(super) struct Groups {
    // Real rows keep their snapshot indices. Parents are appended after them.
    parent: Vec<Option<usize>>,
    members: HashMap<Arc<str>, Vec<usize>>,
    expanded: HashSet<Arc<str>>,
    // The full path key stays independent of the visible label. None caches
    // missing version resources until the last instance of the app exits.
    labels: HashMap<Arc<str>, Option<SharedString>>,
    loading: bool,
    exe_names: bool,
}

fn app_key(entry: &Entry) -> Option<String> {
    match entry.meta.path.as_deref() {
        Some(path) => {
            // Avoid touching the filesystem during a refresh. Don't combine
            // two different paths whose UTF-16 names would display identically.
            let path = path.to_str()?;
            let key = path.strip_prefix(r"\\?\").unwrap_or(path).to_lowercase();
            Some(if key.contains('/') {
                key.replace('/', r"\")
            } else {
                key
            })
        }
        // Unresolved image names must never join a known executable's group.
        None => Some(format!("name:{}", entry.name.to_lowercase())),
    }
}

fn aggregate(rows: &[Entry], members: &[usize], key: Arc<str>) -> Entry {
    let mut group = rows[members[0]].clone();
    group.group = Some(key);
    group.detail = group.name.clone();
    // Creation time stays zero. An aggregate cannot be an action target.
    let mut total = Usage::default();
    let add = |sum: &mut Option<f32>, value: Option<f32>| {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            *sum.get_or_insert(0.) += value;
        }
    };
    for &i in members {
        let usage = rows[i].usage.unwrap();
        total.ram = total.ram.saturating_add(usage.ram);
        add(&mut total.cpu, usage.cpu);
        add(&mut total.gpu, usage.gpu);
        add(&mut total.dedicated, usage.dedicated);
        add(&mut total.shared, usage.shared);
        add(&mut total.read, usage.read);
        add(&mut total.write, usage.write);
        total.threads += usage.threads;
        total.handles += usage.handles;
        add(&mut total.disk, usage.disk);
        add(&mut total.network, usage.network);
    }
    total.cpu = total.cpu.map(|v| v.min(100.));
    total.gpu = total.gpu.map(|v| v.min(100.));
    group.usage = Some(total);
    group
}

impl Groups {
    pub(super) fn rebuild(&mut self, rows: &mut Vec<Entry>) {
        self.parent.clear();
        self.members.clear();
        if !rows.first().is_some_and(|row| row.usage.is_some()) {
            self.expanded.clear();
            self.labels.clear();
            return;
        }
        // Stable key order breaks ties between different installs of the
        // same executable. Most apps only need a single inline index.
        let mut apps = BTreeMap::<String, SmallVec<[usize; 2]>>::new();
        for (i, row) in rows.iter().enumerate() {
            if let Some(key) = app_key(row) {
                apps.entry(key).or_default().push(i);
            }
        }
        self.expanded.retain(|key| apps.contains_key(key.as_ref()));
        self.parent.resize(rows.len(), None);
        for (key, mut indices) in apps {
            if indices.len() < 2 {
                continue;
            }
            // Default the details picker to the oldest instance and keep
            // it stable even when CPU rates reorder the displayed children.
            indices.sort_unstable_by_key(|&i| (rows[i].usage.unwrap().created, rows[i].pid));
            let key: Arc<str> = key.into();
            for &i in &indices {
                self.parent[i] = Some(rows.len());
            }
            rows.push(aggregate(rows, &indices, key.clone()));
            self.members.insert(key, indices.into_vec());
        }
        self.labels.retain(|key, _| self.members.contains_key(key));
        self.apply_labels(rows);
    }

    fn apply_labels(&self, rows: &mut [Entry]) {
        for group in &mut rows[self.parent.len()..] {
            let Some(key) = &group.group else { continue };
            let exe = &group.detail;
            group.name = if self.exe_names {
                exe.clone()
            } else if let Some(Some(label)) = self.labels.get(key) {
                label.clone()
            } else {
                let stem = exe.len().saturating_sub(4);
                if stem > 0
                    && exe
                        .get(stem..)
                        .is_some_and(|s| s.eq_ignore_ascii_case(".exe"))
                {
                    exe[..stem].to_owned().into()
                } else {
                    exe.clone()
                }
            };
        }
    }

    pub(super) fn matches(&self, rows: &[Entry], i: usize, query: &str) -> bool {
        rows[i].matches(query)
            || self
                .parent
                .get(i)
                .copied()
                .flatten()
                .is_some_and(|parent| rows[parent].matches(query))
    }

    pub(super) fn flatten(&self, rows: &[Entry], order: &mut Vec<usize>) {
        if self.members.is_empty() {
            return;
        }
        let mut visible = vec![false; rows.len()];
        let mut branches = HashMap::new();
        for &i in order.iter() {
            visible[i] = true;
            if let Some(key) = &rows[i].group
                && self.expanded(key)
            {
                branches.insert(i, Vec::with_capacity(self.members(key).len()));
            }
        }
        // Keep the existing sort within each branch. A PID filter can find a
        // single process even if its parent is collapsed or filtered out.
        order.retain(|&i| {
            let Some(&Some(parent)) = self.parent.get(i) else {
                return true;
            };
            if let Some(children) = branches.get_mut(&parent) {
                children.push(i);
            }
            !visible[parent]
        });
        if !branches.is_empty() {
            let mut flat = Vec::with_capacity(order.capacity());
            for &i in order.iter() {
                flat.push(i);
                if let Some(children) = branches.get(&i) {
                    flat.extend_from_slice(children);
                }
            }
            *order = flat;
        }
    }

    pub(super) fn toggle(&mut self, key: Arc<str>) {
        if !self.expanded.remove(&key) && self.members.contains_key(&key) {
            self.expanded.insert(key);
        }
    }

    pub(super) fn expanded(&self, key: &str) -> bool {
        self.expanded.contains(key)
    }

    pub(super) fn members(&self, key: &str) -> &[usize] {
        self.members.get(key).map_or(&[], Vec::as_slice)
    }

    pub(super) fn is_child(&self, i: usize) -> bool {
        self.parent.get(i).is_some_and(Option::is_some)
    }

    pub(super) fn count(&self) -> usize {
        self.members.len()
    }
}

impl TaskE {
    // Resolve only executable paths that actually have multiple instances.
    // No version-resource reads during layout or on subsequent samples.
    pub(crate) fn refresh_group_names(&mut self, cx: &mut Context<Self>) {
        let table = &mut self.tables.processes;
        if table.groups.exe_names != self.prefs.exe_names {
            table.groups.exe_names = self.prefs.exe_names;
            table.groups.apply_labels(&mut table.rows);
            table.reindex(false);
        }
        let groups = &mut table.groups;
        if groups.exe_names || groups.loading || groups.members.is_empty() {
            return;
        }
        let pending: Vec<_> = table.rows[groups.parent.len()..]
            .iter()
            .filter_map(|row| {
                let key = row.group.as_ref()?;
                if groups.labels.contains_key(key) {
                    return None;
                }
                Some((key.clone(), row.meta.path.clone()?))
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        groups.loading = true;
        let worker = cx.background_executor().spawn(async move {
            pending
                .into_iter()
                .map(|(key, path)| {
                    let name = crate::app_icons::names::display_name(&path);
                    (key, name)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let resolved = worker.await;
            this.update(cx, |app, cx| {
                let table = &mut app.tables.processes;
                let groups = &mut table.groups;
                groups.loading = false;
                for (key, name) in resolved {
                    if groups.members.contains_key(&key) {
                        groups.labels.insert(key, name.map(SharedString::from));
                    }
                }
                if !groups.exe_names {
                    groups.apply_labels(&mut table.rows);
                    table.reindex(false);
                    if app.page == Page::Processes {
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn app(pid: u32, cpu: f32, path: Option<&str>) -> Process {
        Process {
            name: "App.exe".into(),
            pid,
            meta: crate::processes::Metadata {
                path: path.map(|s| Arc::new(s.into())),
                ..Default::default()
            },
            usage: Usage {
                created: pid as u64,
                cpu: Some(cpu),
                ram: pid as u64,
                gpu: Some(60.),
                disk: (pid == 11).then_some(14.),
                network: None,
                ..Default::default()
            },
        }
    }

    fn sample() -> Vec<Process> {
        vec![
            app(22, 7., Some(r"C:\Apps\App.exe")),
            app(33, 9., Some(r"D:\Apps\App.exe")),
            app(11, 5., Some(r"c:\apps\APP.EXE")),
        ]
    }

    #[test]
    fn groups_sort_by_combined_usage_and_keep_individual_identity() {
        let mut tables = Tables::default();
        tables.receive_processes(Ok(sample()));
        let table = &mut tables.processes;
        assert_eq!(table.groups.count(), 1);
        assert_eq!(table.order, [3, 1]);
        let parent = &table.rows[3];
        let key = parent.group.clone().unwrap();
        assert_eq!(table.groups.members(&key), [2, 0]);
        assert!(!Command::EndTask.available(parent));
        assert_eq!(
            parent.usage,
            Some(Usage {
                cpu: Some(12.),
                ram: 33,
                gpu: Some(100.),
                disk: Some(14.),
                ..Default::default()
            })
        );
        table.groups.toggle(key.clone());
        table.reindex(false);
        assert_eq!(table.order, [3, 0, 2, 1]);
        table.sort_by(Cpu);
        assert_eq!(table.order, [1, 3, 2, 0]);
        let mut updated = sample();
        updated.reverse();
        tables.receive_processes(Ok(updated));
        let table = &mut tables.processes;
        assert_eq!(table.order, [1, 3, 0, 2]);
        table.groups.toggle(key);
        table.reindex(false);
        assert_eq!(table.order, [1, 3]);
        table.query = "11".into();
        table.reindex(false);
        assert_eq!(table.order, [0]);
    }

    #[test]
    fn labels_filter_and_sort_without_changing_membership() {
        let mut tables = Tables::default();
        tables.receive_processes(Ok(sample()));
        let table = &mut tables.processes;
        let key = table.rows[3].group.clone().unwrap();
        assert_eq!(table.rows[3].name.as_ref(), "App");
        table
            .groups
            .labels
            .insert(key.clone(), Some("Zed Editor".into()));
        table.groups.apply_labels(&mut table.rows);
        table.groups.toggle(key.clone());
        table.sort_by(Name);
        assert_eq!(table.order[0], 1);
        assert_eq!(table.rows[3].name.as_ref(), "Zed Editor");
        table.query = "zed".into();
        table.reindex(false);
        assert_eq!(table.matched, 2);
        assert_eq!(table.order, [3, 0, 2]);
        table.query = "app.exe".into();
        table.reindex(false);
        assert_eq!(table.order.len(), 4);
        table.groups.exe_names = true;
        table.groups.apply_labels(&mut table.rows);
        assert_eq!(table.rows[3].name.as_ref(), "App.exe");
        assert!(table.groups.expanded(&key));
        assert_eq!(table.groups.members(&key), [2, 0]);
    }

    #[test]
    fn unknown_paths_have_separate_groups_and_cannot_hide_a_known_app() {
        let mut tables = Tables::default();
        let mut data = sample();
        data.extend([app(44, 2., None), app(55, 1., None)]);
        tables.receive_processes(Ok(data));
        let table = &tables.processes;
        assert_eq!(table.groups.count(), 2);
        assert_eq!(table.order.len(), 3);
        assert!(!table.groups.is_child(1));
        let last = &table.rows[*table.order.last().unwrap()];
        assert_eq!(table.groups.members(last.group.as_ref().unwrap()), [3, 4]);
        tables.receive_processes(Ok(vec![app(44, 3., None)]));
        assert_eq!(tables.processes.groups.count(), 0);
        assert_eq!(tables.processes.order, [0]);
    }
}
