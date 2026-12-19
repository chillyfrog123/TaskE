use super::*;
use crate::chart::{memory, rate};

pub(super) const PROCESSES: &[(Column, &str)] = &[
    (Name, "Name"),
    (Pid, "PID"),
    (Cpu, "CPU"),
    (Ram, "RAM"),
    (Gpu, "GPU"),
    (Disk, "Disk"),
    (Network, "Network"),
    (GpuMemory, "GPU memory"),
    (Dedicated, "Dedicated GPU"),
    (Shared, "Shared GPU"),
    (Reads, "Disk read"),
    (Writes, "Disk write"),
    (Threads, "Threads"),
    (Handles, "Handles"),
];

impl Column {
    pub(super) fn reading(self, v: Usage) -> Option<f64> {
        let value = match self {
            Cpu => v.cpu,
            Ram => return Some(v.ram as f64),
            Gpu => v.gpu,
            GpuMemory => v.dedicated.zip(v.shared).map(|(a, b)| a + b),
            Dedicated => v.dedicated,
            Shared => v.shared,
            Reads => v.read,
            Writes => v.write,
            Threads => return Some(v.threads as f64),
            Handles => return Some(v.handles as f64),
            Disk => v.disk,
            Network => v.network,
            _ => None,
        };
        value.filter(|x| x.is_finite()).map(f64::from)
    }
    pub(super) fn color(self, p: Palette) -> Rgba {
        match self {
            Cpu => p.lines[0],
            Ram => p.lines[2],
            Gpu | GpuMemory | Dedicated | Shared => p.lines[1],
            Disk | Reads | Writes => p.lines[3],
            Network => p.lines[4],
            _ => p.muted,
        }
    }
    fn total(self, t: Option<Sample>) -> Option<String> {
        let t = t?;
        let n = match self {
            Cpu => t.cpu,
            Ram => t.ram,
            Gpu => t.gpu,
            Disk => t.disk,
            Reads => return Some(rate(t.read)),
            Writes => return Some(rate(t.write)),
            Network => return Some(rate(t.rx + t.tx)),
            _ => return None,
        };
        Some(if n.is_finite() {
            format!("{n:.0}%")
        } else {
            "—".into()
        })
    }
    pub(super) fn format(self, value: Option<f64>) -> SharedString {
        let Some(n) = value else { return "—".into() };
        match self {
            Cpu | Gpu if n == 0. => "0%".into(),
            Cpu | Gpu if n < 0.05 => "<0.1%".into(),
            Cpu | Gpu => format!("{n:.1}%").into(),
            Threads | Handles => format!("{n:.0}").into(),
            Ram | GpuMemory | Dedicated | Shared => memory(n as f32).into(),
            Network | Disk | Reads | Writes if n == 0. => "0 B/s".into(),
            Network | Disk | Reads | Writes => rate(n as f32).into(),
            _ => SharedString::default(),
        }
    }
    // A soft tint shows activity without making low, steady rates compete
    // with the text. The same value keeps the same tint across refreshes.
    fn intensity(self, n: f64) -> f32 {
        let reference = match self {
            Cpu | Gpu => 40.,
            Ram | GpuMemory | Dedicated | Shared => 4. * 1_073_741_824.,
            Disk | Reads | Writes => 50_000_000.,
            Network => 10_000_000.,
            _ => return 0.,
        };
        (n / reference).clamp(0., 1.).sqrt() as f32
    }
}

pub(super) fn process_header(
    cell: Div,
    column: Column,
    name: &'static str,
    table: &Table,
    totals: Option<Sample>,
    p: Palette,
) -> Stateful<Div> {
    let arrow = table.arrow(column);
    let color = column.color(p);
    let numeric = matches!(column, Cpu | Ram | Gpu | Disk | Network | Reads | Writes);
    let title = row()
        .gap(px(3.))
        .when_some(arrow.filter(|_| column != Name), |el, a| {
            el.child(icon(a, 14., p.accent))
        })
        .child(semibold(
            name,
            12.,
            if arrow.is_some() { p.text } else { p.muted },
        ))
        .when_some(arrow.filter(|_| column == Name), |el, a| {
            el.child(icon(a, 14., p.accent))
        });
    cell.id(name)
        .cursor_pointer()
        .when(arrow.is_some(), |el| el.bg(p.active))
        .hover(move |el| el.bg(p.hover))
        .child(
            col()
                .gap(px(2.))
                .when(column != Name, |el| el.items_end())
                .when(numeric, |el| {
                    el.child(semibold(
                        column.total(totals).unwrap_or_else(|| "—".into()),
                        14.,
                        color,
                    ))
                })
                .child(title),
        )
}

pub(super) fn process_row(
    entry: &Entry,
    i: usize,
    table: &Table,
    layout: &Layout,
    image: AnyElement,
    p: Palette,
    cx: &Context<TaskE>,
) -> Stateful<Div> {
    let usage = entry.usage.expect("process rows have measurements");
    let group = entry.group.as_ref();
    let child = table.groups.is_child(i);
    let mut image = Some(image);
    row()
        .id((
            if group.is_some() { "app" } else { "pid" },
            entry.pid as usize,
        ))
        .h(px(34.))
        .w_full()
        .pr(px(10.))
        .hover(move |el| el.bg(p.hover))
        .when_some(group.cloned(), |el, key| {
            el.cursor_pointer()
                .on_click(cx.listener(move |app, _, _, cx| {
                    let table = &mut app.tables.processes;
                    table.groups.toggle(key.clone());
                    table.reindex(false);
                    cx.notify();
                }))
        })
        .children(
            layout
                .columns
                .iter()
                .enumerate()
                .map(|(index, &(column, _))| {
                    let cell = layout.cell(index);
                    let cell = match column {
                        Name => cell
                            .pl(px(if child { 26. } else { 6. }))
                            .gap(px(6.))
                            .child(row().w(px(16.)).flex_shrink_0().justify_center().when_some(
                                group,
                                |el, key| {
                                    el.child(icon(
                                        if table.groups.expanded(key) {
                                            "down"
                                        } else {
                                            "right"
                                        },
                                        14.,
                                        p.muted,
                                    ))
                                },
                            ))
                            .children(image.take())
                            .child(label(entry.name.clone(), 13., p.text).min_w_0().truncate())
                            .when_some(group, |el, key| {
                                el.child(
                                    label(
                                        format!("({})", table.groups.members(key).len()),
                                        12.,
                                        p.muted,
                                    )
                                    .flex_shrink_0(),
                                )
                            }),
                        Pid => cell.when(group.is_none(), |el| {
                            el.child(label(entry.pid.to_string(), 12., p.muted))
                        }),
                        _ => {
                            let value = column.reading(usage);
                            let n = value.unwrap_or_default();
                            let tint = column.color(p);
                            let alpha = if column == table.sort { 0.065 } else { 0.0 }
                                + 0.18 * column.intensity(n);
                            cell.when(alpha > 0., |el| el.bg(tint.alpha(alpha)))
                                .child(label(
                                    column.format(value),
                                    13.,
                                    if n > 0. { p.text } else { p.muted },
                                ))
                        }
                    };
                    layout.moving(column, cell)
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    fn rows() -> Vec<Process> {
        [
            ("beta", 21, 3.),
            ("Alpha", 30, 12.),
            ("zeta", 14, 0.),
            ("Unknown", 35, f32::NAN),
        ]
        .map(|(name, pid, v)| {
            let value = v.is_finite().then_some(v);
            Process {
                name: name.into(),
                pid,
                meta: Metadata::default(),
                usage: Usage {
                    created: 1,
                    cpu: value,
                    ram: pid as u64 * 1024,
                    gpu: value.map(|v| 15. - v),
                    disk: value.map(|v| v * 1e6),
                    network: value.map(|v| v * 1000.),
                    read: value,
                    write: value,
                    dedicated: value,
                    shared: value,
                    ..Default::default()
                },
            }
        })
        .into()
    }
    fn order(table: &Table) -> Vec<u32> {
        table.order.iter().map(|i| table.rows[*i].pid).collect()
    }
    #[test]
    fn raw_usage_sorts_and_missing_counters_stay_last() {
        let mut t = Tables::default();
        t.receive_processes(Ok(rows()));
        let table = &mut t.processes;
        assert_eq!(table.arrow(Cpu), Some("down"));
        assert_eq!(order(table), [30, 21, 14, 35]);
        for (column, first, second) in [
            (Gpu, [14, 21, 30, 35], [30, 21, 14, 35]),
            (Ram, [35, 30, 21, 14], [14, 21, 30, 35]),
            (GpuMemory, [30, 21, 14, 35], [14, 21, 30, 35]),
            (Reads, [30, 21, 14, 35], [14, 21, 30, 35]),
            (Writes, [30, 21, 14, 35], [14, 21, 30, 35]),
            (Disk, [30, 21, 14, 35], [14, 21, 30, 35]),
            (Network, [30, 21, 14, 35], [14, 21, 30, 35]),
            (Cpu, [30, 21, 14, 35], [14, 21, 30, 35]),
            (Name, [30, 21, 35, 14], [14, 35, 21, 30]),
            (Pid, [14, 21, 30, 35], [35, 30, 21, 14]),
        ] {
            table.sort_by(column);
            assert_eq!(table.arrow(column), Some("down"));
            assert_eq!(order(table), first);
            table.sort_by(column);
            assert_eq!(table.arrow(column), Some("up"));
            assert_eq!(order(table), second);
        }
    }
    #[test]
    fn filter_and_order_survive_refresh_and_commands_keep_identity() {
        let mut t = Tables::default();
        t.receive_processes(Ok(rows()));
        let target = t.processes.rows[0].clone();
        assert!(Command::EndTask.available(&target));
        assert!(Command::ShowFile.available(&target));
        assert!(!Command::Service(Stop).available(&target));
        t.processes.sort_by(Network);
        t.processes.query = "21".into();
        let mut data = rows();
        data.reverse();
        data[2].usage.created = 2;
        t.receive_processes(Ok(data));
        assert_eq!(order(&t.processes), [21]);
        assert_eq!(t.processes.arrow(Network), Some("down"));
        assert_eq!(target.usage.unwrap().created, 1);
        assert_eq!(t.processes.rows[2].usage.unwrap().created, 2);
    }
}
