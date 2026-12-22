use crate::{
    TaskE,
    inventory::{
        self, MonitorState,
        ServiceAction::{self, *},
    },
    ui::*,
};
use gpui::{prelude::*, *};

const SERVICES: [(&str, &str, &str); 2] = [
    ("TaskEPower", "Power Monitor", "bolt"),
    ("TaskENetwork", "Network Monitor", "network"),
];

#[derive(Clone, Copy)]
enum Command {
    Run(ServiceAction),
    Autostart(bool),
}
impl Command {
    fn allowed(self, state: &MonitorState) -> bool {
        match self {
            Self::Run(action) => state.allows(action),
            Self::Autostart(on) => state.automatic == Some(!on),
        }
    }
}

#[derive(Default)]
pub struct Monitor {
    state: Option<Result<MonitorState, String>>,
    busy: Option<Command>,
    checking: bool,
    error: Option<String>,
    revision: u64,
}

impl TaskE {
    pub fn refresh_monitors(&mut self, cx: &mut Context<Self>) {
        for (i, (name, _, _)) in SERVICES.iter().copied().enumerate() {
            let slot = &mut self.monitors[i];
            if slot.checking || slot.busy.is_some() {
                continue;
            }
            slot.checking = true;
            let revision = slot.revision;
            let task = cx
                .background_executor()
                .spawn(async move { inventory::monitor_state(name) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |app, cx| {
                    let slot = &mut app.monitors[i];
                    if slot.revision != revision {
                        return;
                    }
                    slot.checking = false;
                    if slot.state.as_ref() != Some(&result) {
                        slot.state = Some(result);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn change_monitor(&mut self, i: usize, action: Command, cx: &mut Context<Self>) {
        let slot = &mut self.monitors[i];
        if slot.busy.is_some()
            || !slot
                .state
                .as_ref()
                .and_then(|s| s.as_ref().ok())
                .is_some_and(|s| action.allowed(s))
        {
            return;
        }
        // Ignore an in-flight status query from before this command.
        slot.revision += 1;
        slot.checking = false;
        slot.busy = Some(action);
        slot.error = None;
        cx.notify();
        let name = SERVICES[i].0;
        let task = cx.background_executor().spawn(async move {
            let error = match action {
                Command::Run(action) => inventory::control_service(name, action),
                Command::Autostart(on) => inventory::monitor_autostart(name, on),
            }
            .err();
            (error, inventory::monitor_state(name))
        });
        cx.spawn(async move |this, cx| {
            let (error, state) = task.await;
            this.update(cx, |app, cx| {
                let slot = &mut app.monitors[i];
                slot.state = Some(state);
                slot.error = error;
                slot.busy = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn monitor_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let mut content = col().gap(px(12.)).w_full();
        for (i, (name, title, glyph)) in SERVICES.into_iter().enumerate() {
            let slot = &self.monitors[i];
            let state = slot.state.as_ref().and_then(|s| s.as_ref().ok());
            let (status, color) = match slot.busy {
                Some(Command::Run(Start)) => ("Starting…", p.accent),
                Some(Command::Run(Stop)) => ("Stopping…", p.accent),
                Some(Command::Run(Restart)) => ("Restarting…", p.accent),
                None | Some(Command::Autostart(_)) => match &slot.state {
                    None => ("Checking…", p.muted),
                    Some(Err(_)) => ("Unavailable", p.alert),
                    Some(Ok(s)) => (
                        s.label,
                        if s.running {
                            p.green
                        } else if s.stopped {
                            p.muted
                        } else {
                            p.accent
                        },
                    ),
                },
            };
            let mut controls = row().gap(px(6.)).flex_wrap();
            for (j, (action, text)) in [(Start, "Start"), (Stop, "Stop"), (Restart, "Restart")]
                .into_iter()
                .enumerate()
            {
                let enabled = slot.busy.is_none() && state.is_some_and(|s| s.allows(action));
                let key = i * 3 + j;
                controls = controls.child(
                    button(("monitor-control", key), p)
                        .h(px(30.))
                        .px(px(12.))
                        .bg(p.pane)
                        .border_1()
                        .border_color(p.edge)
                        .child(icon(
                            if action == Restart {
                                "refresh"
                            } else {
                                "power"
                            },
                            13.,
                            if action == Start { p.green } else { p.muted },
                        ))
                        .child(label(text, 13., p.text))
                        .when(!enabled, |el| {
                            el.opacity(0.38)
                                .cursor_default()
                                .hover(move |e| e.bg(p.pane))
                        })
                        .when(enabled, |el| {
                            el.on_click(cx.listener(move |app, _, _, cx| {
                                app.change_monitor(i, Command::Run(action), cx)
                            }))
                        }),
                );
            }
            let auto = state.and_then(|s| s.automatic);
            let startup = row()
                .gap(px(10.))
                .pt(px(12.))
                .border_t_1()
                .border_color(p.edge)
                .child(label("Start with Windows", 13., p.text))
                .child(stretch())
                .child(label(
                    match (slot.busy, auto) {
                        (Some(Command::Autostart(_)), _) => "Saving…",
                        (_, Some(true)) => "Automatic",
                        (_, Some(false)) => "Off",
                        (_, None) => "Unavailable",
                    },
                    12.,
                    p.muted,
                ))
                .when_some(auto, |el, on| {
                    el.child(
                        crate::settings::switch(("monitor-autostart", i), on, p)
                            .when(slot.busy.is_some(), |b| b.opacity(0.5).cursor_default())
                            .when(slot.busy.is_none(), |b| {
                                b.on_click(cx.listener(move |app, _, _, cx| {
                                    app.change_monitor(i, Command::Autostart(!on), cx)
                                }))
                            }),
                    )
                });
            let error = slot
                .error
                .as_ref()
                .or_else(|| slot.state.as_ref().and_then(|s| s.as_ref().err()));
            content = content.child(
                col()
                    .p(px(18.))
                    .gap(px(14.))
                    .bg(p.card)
                    .border_1()
                    .border_color(p.edge)
                    .rounded(px(9.))
                    .flex_shrink_0()
                    .child(
                        row()
                            .gap(px(10.))
                            .child(icon(glyph, 18., p.accent))
                            .child(semibold(title, 16., p.text))
                            .child(stretch())
                            .child(dot(color))
                            .child(semibold(status, 13., color)),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(10.))
                            .justify_between()
                            .child(label(name, 12., p.muted))
                            .child(controls),
                    )
                    .child(startup)
                    .when_some(error, |el, msg| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.alert)
                                .child(msg.clone()),
                        )
                    }),
            );
        }
        content.child(div().text_size(px(12.)).text_color(p.muted).child("Changing startup leaves the current service running or stopped. Windows may ask for administrator approval."))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn only_valid_controls_are_available() {
        for (running, stopped, can_stop, expected) in [
            (true, false, true, [false, true, true]),
            (false, true, false, [true, false, false]),
            (false, false, false, [false, false, false]),
            (true, false, false, [false, false, false]),
        ] {
            let status = MonitorState {
                label: "",
                automatic: Some(true),
                running,
                stopped,
                can_stop,
            };
            assert!(Command::Autostart(false).allowed(&status));
            assert!(!Command::Autostart(true).allowed(&status));
            assert_eq!([Start, Stop, Restart].map(|a| status.allows(a)), expected);
        }
    }
}
