pub(crate) mod etw;
mod owners;
use crate::{TaskE, ui::*};
use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::Path,
    time::Instant,
};

#[derive(Default, Serialize, Deserialize, Clone)]
struct Link {
    name: String,
    #[serde(skip)]
    present: bool,
    #[serde(default)]
    apps: BTreeMap<String, u64>,
    #[serde(default)]
    directions: BTreeMap<String, [u64; 2]>,
    down: u64,
    up: u64,
    #[serde(skip)]
    samples: VecDeque<(f32, f32)>,
}
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct History {
    links: BTreeMap<String, Link>,
    #[serde(skip)]
    pub etw_loss: Option<u64>,
    #[serde(default)]
    pub reader: etw::Reader,
    #[serde(skip)]
    pub standalone: bool,
    apps: BTreeMap<String, u64>,
    #[serde(skip)]
    last: Option<Instant>,
    #[serde(skip)]
    saved: Option<Instant>,
    #[serde(skip)]
    failed: bool,
    #[serde(skip)]
    unavailable: bool,
    #[serde(skip)]
    unreadable: bool,
}
pub(crate) fn connection_owners() -> Option<HashMap<u32, Option<String>>> {
    owners::owners()
}
impl History {
    pub fn open(dir: &Path) -> Self {
        let mut h: Self = crate::storage::load(dir, "internet").unwrap_or_else(|_| Self {
            failed: true,
            unreadable: true,
            ..Default::default()
        });
        h.last = Some(Instant::now());
        h.saved = h.last;
        h
    }
    pub fn save(&mut self, dir: &Path) {
        if !self.unreadable {
            self.failed = crate::storage::save(dir, "internet", self).is_err();
        }
        self.saved = Some(Instant::now());
    }
    pub fn add_events(&mut self, batch: etw::Batch) {
        self.etw_loss = Some(batch.lost);
        for d in batch.changes {
            if let Some(alias) = d.name.strip_prefix('\u{1}') {
                let link = self.links.entry(d.adapter.unwrap_or_default()).or_default();
                link.name = alias.into();
                link.down += d.down;
                link.up += d.up;
                continue;
            }
            let bytes = d.down + d.up;
            *self.apps.entry(d.name.clone()).or_default() += bytes;
            for id in std::iter::once(String::new()).chain(d.adapter) {
                let link = self.links.entry(id.clone()).or_default();
                if !id.is_empty() {
                    *link.apps.entry(d.name.clone()).or_default() += bytes;
                    if link.name.is_empty() {
                        link.name = "Disconnected adapter".into();
                    }
                }
                let totals = link.directions.entry(d.name.clone()).or_default();
                totals[0] += d.down;
                totals[1] += d.up;
            }
        }
    }
    pub fn record(
        &mut self,
        links: &[(String, String, u64, u64)],
        apps: Result<Vec<(u32, String, u64)>, String>,
        owners: Option<HashMap<u32, Option<String>>>,
        dir: &Path,
    ) {
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(1., |t| (now - t).as_secs_f32())
            .max(0.001);
        for (id, name, _, _) in links {
            self.links
                .entry(id.clone())
                .or_default()
                .name
                .clone_from(name);
        }
        for (id, l) in &mut self.links {
            let current = links.iter().find(|r| &r.0 == id);
            l.present = current.is_some();
            let (a, b) = current.map_or((0, 0), |r| (r.2, r.3));
            // The service owns cumulative octets. Local deltas drive only the live graph.
            if self.standalone || !self.reader.active() {
                l.down += a;
                l.up += b;
            }
            if l.samples.len() == 60 {
                l.samples.pop_front();
            }
            l.samples.push_back((a as f32 / dt, b as f32 / dt));
        }
        // An interval with just one moving interface also covers short-lived
        // connections and UDP for which the TCP ownership table has no entry.
        let mut moving = links
            .iter()
            .filter(|(id, _, a, b)| !id.is_empty() && (*a > 0 || *b > 0));
        let only = moving
            .next()
            .filter(|_| moving.next().is_none())
            .map(|r| &r.0);
        self.unavailable = apps.is_err();
        for (pid, name, n) in apps.unwrap_or_default() {
            if let Some(id) = owners
                .as_ref()
                .and_then(|map| map.get(&pid))
                .map(|id| id.as_ref())
                .unwrap_or(only)
                && let Some(link) = self.links.get_mut(id)
                && link.samples.back().is_some_and(|(a, b)| *a > 0. || *b > 0.)
            {
                *link.apps.entry(name.clone()).or_default() += n;
            }
            *self.apps.entry(name).or_default() += n;
        }
        if self.saved.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            self.save(dir);
        }
    }
    pub fn source(&self) -> &'static str {
        match self.etw_loss {
            Some(0) => "ETW live",
            Some(_) => "ETW · gaps",
            None if !self.standalone && self.reader.active() => "Waiting for service",
            None => "Estimated",
        }
    }
    fn breakdown(&self, app: &str, n: u64) -> Vec<(String, u64)> {
        let mut grouped = BTreeMap::new();
        for (id, link) in &self.links {
            if !id.is_empty() && let Some(&v) = link.apps.get(app) {
                *grouped.entry(link.name.clone()).or_insert(0u64) += v;
            }
        }
        let mut parts: Vec<_> = grouped.into_iter().collect();
        let missing = n.saturating_sub(parts.iter().map(|r| r.1).sum());
        if missing > 0 {
            parts.push(("Unassigned".into(), missing));
        }
        parts.sort_by_key(|r| std::cmp::Reverse(r.1));
        parts
    }
    // Virtual switches can get a fresh GUID on each boot. Keep the saved
    // counters intact and show one current interface per Windows alias.
    fn filters(&self) -> Vec<(&String, &Link)> {
        let mut seen = std::collections::HashSet::new();
        self.links.iter().filter(|(id, link)| {
            let name = link.name.trim();
            !id.is_empty() && link.present && !name.is_empty() && seen.insert(name.to_lowercase())
        }).collect()
    }

    fn summary(&self, id: Option<&str>) -> Link {
        // The empty key holds the monitor's aggregate, excluding duplicate virtual traffic.
        let mut total = self
            .links
            .get(id.unwrap_or_default())
            .cloned()
            .unwrap_or_default();
        while total.samples.len() < 60 {
            total.samples.push_front((0., 0.));
        }
        total
    }
}
fn size(n: u64) -> String {
    let mut f = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if f < 1000. {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{f:.2} {unit}")
            };
        }
        f /= 1000.;
    }
    format!("{f:.2} PB")
}
impl TaskE {
    pub fn internet_view(&self, p: Palette, cx: &Context<Self>) -> Div {
        let Some(h) = self
            .dashboard
            .state
            .as_ref()
            .and_then(|s| s.lock().ok())
            .map(|s| s.internet.clone())
        else {
            return label("Waiting for network data…", 14., p.muted);
        };
        let links = h.filters();
        let selected = self.adapter.as_ref().and_then(|id| {
            let name = h.links.get(id)?.name.trim().to_lowercase();
            links.iter().find(|(k,l)| l.name.trim().to_lowercase() == name
                && !self.prefs.hidden_adapters.contains(k)).map(|(k,_)| (*k).clone())
        });
        let total = h.summary(selected.as_deref());
        let (rx, tx) = *total.samples.back().unwrap();
        let panel = || {
            col()
                .flex_shrink_0()
                .gap(px(10.))
                .p(px(16.))
                .rounded(px(10.))
                .bg(p.card)
                .border_1()
                .border_color(p.edge)
        };
        let rate_label = |v: f32| {
            if self.prefs.rate_bits {
                format!("{:.3} Mbps", v / 125000.)
            } else {
                format!("{}/s", size(v as u64))
            }
        };
        let mut filters = row()
            .flex_1()
            .min_w_0()
            .flex_wrap()
            .gap(px(5.))
            .flex_shrink_0();
        for (i, (key, name)) in std::iter::once((None, "All adapters".to_string()))
            .chain(
                links
                    .into_iter()
                    .filter(|(k, _)| {
                        !k.is_empty()
                            && (self.editing_adapters || !self.prefs.hidden_adapters.contains(k))
                    })
                    .map(|(k, l)| (Some(k.clone()), l.name.clone())),
            )
            .enumerate()
        {
            let hidden = key
                .as_ref()
                .is_some_and(|k| self.prefs.hidden_adapters.contains(k));
            let name = if self.editing_adapters && key.is_some() {
                format!("{} {}", if hidden { "○" } else { "✓" }, name)
            } else {
                name
            };
            filters = filters.child(
                segment(("link", i), selected == key, p)
                    .child(name)
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if app.editing_adapters
                            && let Some(id) = &key
                        {
                            if hidden {
                                app.prefs.hidden_adapters.retain(|v| v != id);
                            } else {
                                app.prefs.hidden_adapters.push(id.clone());
                                if app.adapter == key {
                                    app.adapter = None;
                                }
                            }
                            app.save(cx);
                            return;
                        }
                        app.adapter = key.clone();
                        cx.notify();
                    })),
            );
        }
        let filters = row()
            .w_full()
            .items_start()
            .flex_shrink_0()
            .gap(px(8.))
            .child(filters)
            .child(
                button("edit-adapters", p)
                    .h(px(28.))
                    .px(px(10.))
                    .bg(p.card)
                    .child(icon(
                        if self.editing_adapters {
                            "check"
                        } else {
                            "pen"
                        },
                        14.,
                        p.accent,
                    ))
                    .child(label(
                        if self.editing_adapters {
                            "Done"
                        } else {
                            "Edit adapters"
                        },
                        12.,
                        p.text,
                    ))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.editing_adapters = !app.editing_adapters;
                        cx.notify();
                    })),
            );
        let mut cards = Vec::new();
        for (title, n, rate, color) in [
            ("↓  Received", total.down, rx, p.accent),
            ("↑  Sent", total.up, tx, p.green),
            ("Total", total.down + total.up, rx + tx, p.text),
        ] {
            cards.push(Some(
                panel()
                    .flex_1()
                    .min_w_0()
                    .child(semibold(title, 13., color))
                    .child(semibold(size(n), 23., p.text))
                    .child(label(rate_label(rate), 12., p.muted)),
            ));
        }
        let peak = total.samples.iter().map(|s| s.0 + s.1).fold(1., f32::max);
        let mut graph = row().h(px(100.)).items_end().gap(px(2.));
        for (a, b) in total.samples {
            graph = graph.child(
                col()
                    .flex_1()
                    .child(div().bg(p.green).h(px(98. * b / peak)))
                    .child(div().bg(p.accent).h(px(98. * a / peak))),
            );
        }
        let mut apps = panel().child(
            row()
                .child(semibold("Top apps", 16., p.text))
                .child(stretch())
                .child(label(
                    format!(
                        "{}  ·  {}  ·  In + out",
                        h.source(),
                        if selected.is_some() {
                            &total.name
                        } else {
                            "All adapters"
                        }
                    ),
                    12.,
                    p.muted,
                )),
        );
        let mut ranked: Vec<_> = if selected.is_some() {
            &total.apps
        } else {
            &h.apps
        }
        .iter()
        .map(|(k, v)| (k.clone(), *v))
        .collect();
        ranked.sort_by_key(|r| std::cmp::Reverse(r.1));
        let max = ranked.first().map_or(1, |r| r.1.max(1));
        if h.unavailable || ranked.is_empty() {
            apps = apps.child(label(
                if h.unavailable {
                    "App counters unavailable"
                } else {
                    "Waiting for app traffic…"
                },
                13.,
                p.muted,
            ));
        }
        if self.prefs.app_limit > 0 {
            ranked.truncate(self.prefs.app_limit);
        }
        for (name, n) in ranked {
            let details = if selected.is_none() && self.prefs.show_breakdown {
                h.breakdown(&name, n)
            } else {
                vec![]
            };
            let directions = total.directions.get(&name);
            apps = apps.child(
                row()
                    .gap(px(16.))
                    .child(label(name, 13., p.text).w(relative(0.38)).truncate())
                    .child(
                        stretch().rounded_full().bg(p.edge).child(
                            div()
                                .h(px(5.))
                                .rounded_full()
                                .bg(p.accent)
                                .w(relative(n as f32 / max as f32)),
                        ),
                    )
                    .child(semibold(size(n), 13., p.text).w(px(100.)).text_right()),
            );
            if self.prefs.show_breakdown
                && let Some([down, up]) = directions
            {
                apps = apps.child(label(
                    format!("ETW   ↓ {}    ↑ {}", size(*down), size(*up)),
                    12.,
                    p.muted,
                ));
            }
            if !details.is_empty() {
                apps = apps.child(row().gap(px(12.)).flex_wrap().children(
                    details.into_iter().map(|(label_text, bytes)| {
                        label(
                            format!("{}  {}", label_text, size(bytes)),
                            12.,
                            if label_text == "Unassigned" {
                                p.dim
                            } else {
                                p.muted
                            },
                        )
                    }),
                ));
            }
        }
        cards.push(Some(
            panel()
                .child(
                    row()
                        .child(semibold("Live traffic", 15., p.text))
                        .child(stretch())
                        .child(label(
                            format!("Last 60 samples   ·   Peak {}", rate_label(peak)),
                            12.,
                            p.muted,
                        )),
                )
                .child(graph),
        ));
        cards.push(Some(apps));
        let layout = self.panel_layout(
            &crate::power_view::Widget::INTERNET,
            &mut cards,
            false,
            p,
            cx,
        );
        col().flex_1().min_w_0().min_h_0().child(
            col()
                .id("internet-scroll")
                .overflow_y_scroll()
                .size_full()
                .p(px(20.))
                .gap(px(14.))
                .when(h.failed, |v| {
                    v.child(label("Could not save network history", 13., p.alert))
                })
                .child(filters)
                .child(layout),
        )
    }
}

#[::core::prelude::v1::test]
fn adapter_history_survives_disconnect_and_restart() {
    let mut h = History::default();
    let dir = std::env::temp_dir().join(format!("taske-internet-{}", std::process::id()));
    h.record(
        &[
            ("wifi".into(), "Wi-Fi".into(), 123, 45),
            ("".into(), "".into(), 123, 45),
        ],
        Ok(vec![(42, "browser.exe".into(), 88)]),
        None,
        &dir,
    );
    h.record(
        &[
            ("eth".into(), "Ethernet".into(), 456, 67),
            ("".into(), "".into(), 456, 67),
        ],
        Ok(vec![(42, "browser.exe".into(), 22)]),
        Some(HashMap::from([(42, Some("eth".into()))])),
        &dir,
    );
    assert_eq!(h.summary(Some("wifi")).samples.back(), Some(&(0., 0.)));
    assert_eq!(h.filters().len(), 1);
    assert_eq!(h.filters()[0].0, "eth");
    let mut duplicates = h.clone();
    duplicates.links.insert("other".into(), Link { name: " ethernet ".into(), present: true, ..Default::default() });
    assert_eq!(duplicates.filters().len(), 1);
    h.save(&dir);
    let saved = History::open(&dir);
    assert_eq!(saved.summary(Some("wifi")).down, 123);
    assert_eq!(saved.summary(Some("eth")).up, 67);
    assert_eq!(saved.summary(None).down, 579);
    assert_eq!(saved.summary(Some("wifi")).apps["browser.exe"], 88);
    assert_eq!(saved.summary(Some("eth")).apps["browser.exe"], 22);
    assert_eq!(saved.apps["browser.exe"], 110);
    std::fs::remove_file(dir.join("internet.json")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[::core::prelude::v1::test]
fn unknown_traffic_is_not_duplicated_or_assigned_to_a_random_link() {
    let mut h = History {
        saved: Some(Instant::now()),
        ..Default::default()
    };
    let wifi = ("a".into(), "Wi-Fi".into(), 400, 5);
    let eth = ("b".into(), "Ethernet".into(), 600, 3);
    h.record(
        &[wifi.clone(), eth],
        Ok(vec![(2, "app".into(), 250)]),
        None,
        Path::new("."),
    );
    h.record(
        &[wifi],
        Ok(vec![(2, "app".into(), 100)]),
        None,
        Path::new("."),
    );
    assert_eq!(
        h.breakdown("app", h.apps["app"]),
        vec![("Unassigned".into(), 250), ("Wi-Fi".into(), 100)]
    );
}

#[::core::prelude::v1::test]
fn etw_splits_app_totals_and_preserves_legacy_bytes() {
    let mut h = History::default();
    h.apps.insert("Browser".into(), 20);
    let change = |id: Option<&str>, down, up| etw::Delta {
        adapter: id.map(String::from),
        name: "Browser".into(),
        down,
        up,
    };
    h.add_events(etw::Batch {
        lost: 0,
        changes: vec![
            change(Some("a"), 80, 10),
            change(Some("b"), 120, 20),
            change(None, 1, 2),
        ],
    });
    assert_eq!(h.apps["Browser"], 253);
    assert_eq!(h.links["a"].apps["Browser"], 90);
    assert_eq!(h.links["b"].apps["Browser"], 140);
    assert_eq!(h.links[""].directions["Browser"], [201, 32]);
    assert!(
        h.breakdown("Browser", 253)
            .contains(&("Unassigned".into(), 23))
    );
    let restored: History = serde_json::from_slice(&serde_json::to_vec(&h).unwrap()).unwrap();
    assert_eq!(restored.links["a"].directions["Browser"], [80, 10]);
    assert_eq!(restored.etw_loss, None);
}
