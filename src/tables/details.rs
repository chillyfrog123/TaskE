use super::*;
use crate::processes::{self, Details};
use std::time::Duration;

pub(super) struct ProcessDetails {
    // Freeze group membership and order. Sorting or refreshing the table must
    // never change the process underneath an End task button.
    members: Vec<Entry>,
    group_name: Option<SharedString>,
    confirming: bool,
    index: usize,
    selection: Rc<()>,
    info: Option<Result<Details, String>>,
    pending: Option<Command>,
    error: Option<String>,
    exited: bool,
    copied: Option<&'static str>,
    feedback: Option<Task<()>>,
}

impl ProcessDetails {
    fn select(&mut self, index: usize, cx: &Context<TaskE>) {
        if self.pending.is_some() {
            return;
        }
        self.confirming = false;
        self.index = index;
        self.selection = Rc::new(());
        self.error = None;
        self.copied = None;
        self.feedback = None;
        self.info = None;
        self.exited = false;
        let entry = &self.members[index];
        let pid = entry.pid;
        let created = entry.usage.unwrap().created;
        if pid <= 4 || created == 0 {
            self.info = Some(Ok(Details::default()));
            return;
        }
        let selection = self.selection.clone();
        let task = cx
            .background_executor()
            .spawn(async move { processes::details(pid, created) });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|message| {
                if message == processes::actions::DENIED {
                    "Windows restricts some details for this process.".to_owned()
                } else {
                    message
                }
            });
            this.update(cx, |app, cx| {
                if let Some(state) = app.tables.details.as_mut()
                    && Rc::ptr_eq(&state.selection, &selection)
                {
                    state.info = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn picker(&self, p: Palette, cx: &Context<TaskE>) -> Div {
        let count = self.members.len();
        let step = |icon_name, index| {
            button(icon_name, p)
                .size(px(26.))
                .child(icon(icon_name, 16., p.muted))
                .when(self.pending.is_none(), |el| {
                    el.on_click(cx.listener(move |app, _, _, cx| {
                        if let Some(details) = app.tables.details.as_mut() {
                            details.select(index, cx);
                            cx.notify();
                        }
                    }))
                })
        };
        row()
            .flex_shrink_0()
            .p(px(2.))
            .rounded(px(7.))
            .bg(p.card)
            .border_1()
            .border_color(p.edge)
            .child(step("up", (self.index + count - 1) % count))
            .child(
                label(format!("{} of {count}", self.index + 1), 12., p.text)
                    .text_center()
                    .min_w(px(60.)),
            )
            .child(step("down", (self.index + 1) % count))
    }

    fn field(
        &self,
        title: &'static str,
        text: Option<String>,
        p: Palette,
        cx: &Context<TaskE>,
    ) -> Div {
        let copied = self.copied == Some(title);
        let available = text.filter(|s| !s.is_empty()).map(SharedString::from);
        let shown = available.clone().unwrap_or_else(|| {
            if self.info.is_none() && title == "Command line" {
                "Loading…".into()
            } else {
                "Unavailable".into()
            }
        });
        row()
            .w_full()
            .gap(px(12.))
            .py(px(9.))
            .px(px(15.))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(label(title, 12., p.muted))
                    .child(
                        div()
                            .id((title, self.index))
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(if available.is_some() { p.text } else { p.dim })
                            .max_h(px(54.))
                            .overflow_y_scroll()
                            .child(shown),
                    ),
            )
            .when_some(available, |el, value| {
                el.child(
                    button(title, p)
                        .w(px(60.))
                        .h(px(27.))
                        .bg(p.pane)
                        .border_1()
                        .border_color(p.edge)
                        .child(label(
                            if copied { "Copied" } else { "Copy" },
                            12.,
                            if copied { p.green } else { p.text },
                        ))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            let Some(state) = app.tables.details.as_mut() else {
                                return;
                            };
                            cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()));
                            state.copied = Some(title);
                            state.feedback = Some(cx.spawn(async move |this, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(1500))
                                    .await;
                                this.update(cx, |app, cx| {
                                    if let Some(state) = app.tables.details.as_mut() {
                                        state.copied = None;
                                        cx.notify();
                                    }
                                })
                                .ok();
                            }));
                            cx.notify();
                        })),
                )
            })
    }

    fn can_run(&self, cmd: Command) -> bool {
        if self.pending.is_some() {
            return false;
        }
        match cmd {
            Command::EndGroup => {
                self.group_name.is_some()
                    && self.members.len() > 1
                    && self.members.iter().all(|member| {
                        member.meta.path.is_some() && Command::EndTask.available(member)
                    })
            }
            Command::EndTask if self.group_name.is_some() => false,
            _ => !self.exited && cmd.available(&self.members[self.index]),
        }
    }

    fn action(&self, cmd: Command, p: Palette, cx: &Context<TaskE>) -> Stateful<Div> {
        let (title, glyph, working) = cmd.details();
        let destructive = matches!(cmd, Command::EndTask | Command::EndGroup);
        let enabled = self.can_run(cmd);
        let color = if destructive { p.alert } else { p.text };
        let selection = self.selection.clone();
        button(title, p)
            .h(px(34.))
            .px(px(13.))
            .border_1()
            .border_color(if destructive {
                p.alert.alpha(0.27)
            } else {
                p.edge
            })
            .bg(if destructive {
                p.alert.alpha(0.08)
            } else {
                p.card
            })
            .child(icon(glyph, 16., color))
            .child(semibold(
                if self.pending == Some(cmd) {
                    format!("{working}…")
                } else if cmd == Command::EndGroup {
                    if self.confirming {
                        format!("End {} processes", self.members.len())
                    } else {
                        format!("End group ({})", self.members.len())
                    }
                } else {
                    title.into()
                },
                13.,
                color,
            ))
            .when(!enabled, |el| el.opacity(0.48).cursor_default())
            .when(enabled, |el| {
                el.on_click(cx.listener(move |app, _, _, cx| {
                    app.process_action(cmd, &selection, cx);
                }))
            })
    }
}

#[cfg(all(test, feature = "ui-tests"))]
impl Tables {
    pub fn group_action(&self) -> Option<(bool, bool)> {
        let state = self.details.as_ref()?;
        Some((state.can_run(Command::EndGroup), state.confirming))
    }
    pub fn details_pid(&self) -> Option<u32> {
        let state = self.details.as_ref()?;
        Some(state.members[state.index].pid)
    }
}

impl TaskE {
    pub(super) fn show_process_details(
        &mut self,
        group_name: Option<SharedString>,
        mut members: Vec<Entry>,
        cx: &mut Context<Self>,
    ) {
        members.retain(|entry| entry.group.is_none() && entry.usage.is_some());
        if members.is_empty() {
            return;
        }
        self.tables.menu = None;
        let mut state = ProcessDetails {
            members,
            group_name,
            confirming: false,
            index: 0,
            selection: Rc::new(()),
            info: None,
            pending: None,
            error: None,
            exited: false,
            copied: None,
            feedback: None,
        };
        state.select(0, cx);
        self.tables.details = Some(state);
        cx.notify();
    }

    fn process_action(&mut self, cmd: Command, selection: &Rc<()>, cx: &mut Context<Self>) {
        let Some(state) = self.tables.details.as_mut() else {
            return;
        };
        if !Rc::ptr_eq(&state.selection, selection) || !state.can_run(cmd) {
            return;
        }
        state.error = None;
        if cmd == Command::EndGroup {
            if !state.confirming {
                state.confirming = true;
                cx.notify();
                return;
            }
            // Only identities in the original group can be ended. Do not
            // include newly launched instances or match a display name.
            let targets = state
                .members
                .iter()
                .map(|member| (member.pid, member.usage.unwrap().created))
                .collect::<Vec<_>>();
            state.pending = Some(cmd);
            state.confirming = false;
            let selection = selection.clone();
            let task = cx
                .background_executor()
                .spawn(async move { actions::end_group(&targets) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |app, cx| {
                    let current = app
                        .tables
                        .details
                        .as_ref()
                        .is_some_and(|s| Rc::ptr_eq(&s.selection, &selection));
                    if current {
                        app.tables.close_details();
                    }
                    app.tables.processes.action_error = result.first_error.map(|message| {
                        format!(
                            "{} ended · {} already exited · {} failed · {message}",
                            result.ended, result.exited, result.failed
                        )
                    });
                    if app.page == Page::Processes {
                        app.refresh(cx);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            cx.notify();
            return;
        }
        state.pending = Some(cmd);
        let entry = state.members[state.index].clone();
        let selection = selection.clone();
        let task = cx
            .background_executor()
            .spawn(async move { cmd.run(&entry) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |app, cx| {
                if let Ok(Some(path)) = &result {
                    cx.reveal_path(path);
                }
                if let Some(state) = app.tables.details.as_mut()
                    && Rc::ptr_eq(&state.selection, &selection)
                {
                    state.pending = None;
                    match result {
                        Ok(None) => state.exited = true,
                        Ok(Some(_)) => {}
                        Err(error) => state.error = Some(error),
                    }
                }
                if cmd == Command::EndTask && app.page == Page::Processes {
                    app.refresh(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn process_details(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let state = self.tables.details.as_mut()?;
        let entry = &mut state.members[state.index];
        let created = entry.usage?.created;
        let table = &self.tables.processes;
        if let Some(latest) = table.rows.iter().find(|row| {
            row.group.is_none()
                && row.pid == entry.pid
                && row.usage.is_some_and(|u| u.created == created)
        }) {
            entry.usage = latest.usage;
            entry.meta.clone_from(&latest.meta);
        } else if table.loaded && table.error.is_none() {
            state.exited = true;
        }
        let path = entry.meta.path.clone();
        let image = self.app_icon(path.as_deref().map(|p| p.as_path()), 34., p, cx);
        let state = self.tables.details.as_ref()?;
        let entry = &state.members[state.index];
        let meta = &entry.meta;
        let info = state.info.as_ref().and_then(|d| d.as_ref().ok());
        let error = if state.confirming {
            Some("Unsaved changes may be lost.")
        } else if state.group_name.is_some() && meta.path.is_none() {
            Some("Windows couldn’t verify the app path.")
        } else {
            state
                .error
                .as_deref()
                .or_else(|| state.info.as_ref()?.as_ref().err().map(String::as_str))
        };
        let title = state
            .group_name
            .clone()
            .unwrap_or_else(|| entry.name.clone());
        let header = row()
            .gap(px(12.))
            .w_full()
            .child(image)
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(semibold(title.clone(), 18., p.text).truncate())
                    .child(
                        row()
                            .gap(px(10.))
                            .when(title != entry.name, |el| {
                                el.child(
                                    label(entry.name.clone(), 12., p.muted).min_w_0().truncate(),
                                )
                            })
                            .child(
                                label(format!("PID {}", entry.pid), 12., p.muted).flex_shrink_0(),
                            )
                            .when(state.exited, |el| {
                                el.child(dot(p.dim)).child(label("Exited", 12., p.muted))
                            }),
                    ),
            )
            .when(state.members.len() > 1, |el| el.child(state.picker(p, cx)))
            .child(
                button("close-details", p)
                    .size(px(30.))
                    .child(icon("close", 16., p.muted))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.tables.details = None;
                        cx.notify();
                    })),
            );
        let fields = panel(p)
            .child(state.field("File path", path.map(|p| p.display().to_string()), p, cx))
            .child(div().mx(px(14.)).h(px(1.)).bg(p.edge))
            .child(state.field("Command line", info.and_then(|i| i.command.clone()), p, cx));
        let facts = panel(p).px(px(15.)).py(px(7.)).children(
            [
                [
                    (
                        "User",
                        info.and_then(|i| i.user.clone())
                            .unwrap_or_else(|| "—".into()),
                    ),
                    ("Started", start_time(created)),
                ],
                [
                    (
                        "Architecture",
                        info.and_then(|i| i.architecture.clone())
                            .unwrap_or_else(|| "—".into()),
                    ),
                    ("Parent PID", meta.parent.to_string()),
                ],
                [
                    ("Threads", meta.threads.to_string()),
                    ("Handles", meta.handles.to_string()),
                ],
                [
                    ("Session", meta.session.to_string()),
                    ("Base priority", meta.priority.to_string()),
                ],
            ]
            .into_iter()
            .map(|pair| {
                row()
                    .h(px(28.))
                    .gap(px(24.))
                    .children(pair.map(|(title, value)| {
                        row()
                            .flex_1()
                            .min_w_0()
                            .child(label(title, 12., p.muted).w(px(92.)).flex_shrink_0())
                            .child(label(value, 13., p.text).flex_1().min_w_0().truncate())
                    }))
            }),
        );
        let footer = row()
            .gap(px(10.))
            .w_full()
            .child(stretch().when_some(error, |el, message| {
                el.child(
                    label(
                        message.to_owned(),
                        12.,
                        if state.error.is_some() {
                            p.alert
                        } else {
                            p.muted
                        },
                    )
                    .truncate(),
                )
            }))
            .when_else(
                state.confirming,
                |el| {
                    el.child(
                        button("cancel-group", p)
                            .h(px(34.))
                            .px(px(13.))
                            .child(label("Cancel", 13., p.text))
                            .on_click(cx.listener(|app, _, _, cx| {
                                if let Some(state) = app.tables.details.as_mut() {
                                    state.confirming = false;
                                    cx.notify();
                                }
                            })),
                    )
                },
                |el| el.child(state.action(Command::ShowFile, p, cx)),
            )
            .child(state.action(
                if state.group_name.is_some() {
                    Command::EndGroup
                } else {
                    Command::EndTask
                },
                p,
                cx,
            ));
        let dialog = col()
            .id("process-details")
            .occlude()
            .w(px(684.))
            .max_w_full()
            .max_h_full()
            .overflow_y_scroll()
            .bg(p.pane)
            .border_1()
            .border_color(p.edge)
            .rounded(px(13.))
            .shadow_lg()
            .p(px(22.))
            .gap(px(14.))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(resources(entry.usage.filter(|_| !state.exited), p))
            .child(fields)
            .child(facts)
            .child(footer);
        let backdrop = div()
            .id("process-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgb(0x040608).alpha(if p.light { 0.32 } else { 0.55 }))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|app, _, _, cx| {
                cx.stop_propagation();
                app.tables.details = None;
                cx.notify();
            }));
        Some(
            row()
                .absolute()
                .inset_0()
                .justify_center()
                .p(px(18.))
                .child(backdrop)
                .child(dialog),
        )
    }
}

fn panel(p: Palette) -> Div {
    col()
        .w_full()
        .flex_shrink_0()
        .rounded(px(8.))
        .border_1()
        .border_color(p.edge)
        .bg(p.card)
}

fn resources(usage: Option<Usage>, p: Palette) -> Div {
    panel(p).flex_row().py(px(12.)).children(
        [
            (Cpu, "CPU", "cpu"),
            (Ram, "RAM", "ram"),
            (Gpu, "GPU", "gpu"),
            (Disk, "Disk", "disk"),
            (Network, "Network", "network"),
        ]
        .map(|(metric, name, glyph)| {
            let value = usage.and_then(|u| metric.reading(u));
            col()
                .flex_1()
                .min_w_0()
                .px(px(14.))
                .gap(px(4.))
                .when(metric != Cpu, |el| el.border_l_1().border_color(p.edge))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon(glyph, 14., metric.color(p)))
                        .child(label(name, 12., p.muted)),
                )
                .child(semibold(metric.format(value), 14., p.text).truncate())
        }),
    )
}

fn start_time(created: u64) -> String {
    const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;
    created
        .checked_sub(UNIX_EPOCH_FILETIME)
        .and_then(|ticks| jiff::Timestamp::from_second((ticks / 10_000_000) as i64).ok())
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%d %b %Y  %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}
