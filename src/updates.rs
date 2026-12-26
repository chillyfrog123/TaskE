mod feed;

use crate::{Page, TaskE, settings::Section, ui::*};
use gpui::{prelude::*, *};
use semver::Version;
use std::time::Duration;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const RELEASES: &str = "https://github.com/chillyfrog123/LauncheR-Plugins/releases";

#[derive(Default)]
pub(super) struct Updates {
    checking: bool,
    checked: bool,
    latest: Option<Version>,
    error: Option<&'static str>,
    notice: bool,
}

impl Updates {
    pub fn available(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|v| v > &Version::parse(CURRENT).unwrap())
    }

    pub fn dismiss(&mut self) {
        self.notice = false;
    }

    pub(super) fn finish(&mut self, result: Result<Option<Version>, &'static str>) {
        self.checking = false;
        match result {
            Ok(version) => {
                self.checked = true;
                self.error = None;
                let changed = self.latest != version;
                self.latest = version;
                self.notice = self.available() && (changed || self.notice);
            }
            Err(message) => self.error = Some(message),
        }
    }
}

impl TaskE {
    pub(super) fn start_update_checks(&mut self, cx: &mut Context<Self>) {
        if self.prefs.auto_updates {
            self.check_updates(cx);
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(6 * 3600))
                    .await;
                if this
                    .update(cx, |app, cx| {
                        if app.prefs.auto_updates {
                            app.check_updates(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn check_updates(&mut self, cx: &mut Context<Self>) {
        if self.updates.checking {
            return;
        }
        self.updates.checking = true;
        self.updates.error = None;
        cx.notify();
        let task = cx.background_executor().spawn(async { feed::check() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |app, cx| {
                app.updates.finish(result);
                if app.page == Page::Settings && app.settings_section == Section::Updates {
                    app.updates.dismiss();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn update_notice(&self, p: Palette, cx: &Context<Self>) -> Option<Div> {
        if !self.updates.notice {
            return None;
        }
        let version = self.updates.latest.as_ref()?;
        Some(
            row()
                .absolute()
                .bottom(px(22.))
                .right(px(22.))
                .occlude()
                .rounded(px(11.))
                .bg(p.card)
                .border_1()
                .border_color(p.edge)
                .shadow_lg()
                .p(px(6.))
                .gap(px(4.))
                .child(
                    button("review-update", p)
                        .px(px(12.))
                        .h(px(58.))
                        .gap(px(12.))
                        .child(icon("refresh", 20., p.accent))
                        .child(
                            col()
                                .gap(px(3.))
                                .w(px(213.))
                                .child(semibold(
                                    format!("TaskE {version} is available"),
                                    14.,
                                    p.text,
                                ))
                                .child(label("View update in Settings", 12., p.muted)),
                        )
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.updates.dismiss();
                            app.editing = false;
                            app.settings_section = Section::Updates;
                            app.navigate(Page::Settings, cx);
                        })),
                )
                .child(
                    button("dismiss-update", p)
                        .size(px(30.))
                        .child(icon("close", 14., p.muted))
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.updates.dismiss();
                            cx.notify();
                        })),
                ),
        )
    }

    pub(super) fn update_settings(&self, p: Palette, cx: &Context<Self>) -> Div {
        let state = &self.updates;
        let (heading, color) = if state.available() {
            (
                format!("TaskE {} is available", state.latest.as_ref().unwrap()),
                p.accent,
            )
        } else if state.checking {
            ("Checking for updates…".into(), p.muted)
        } else if state.error.is_some() {
            ("Couldn’t check for updates".into(), p.alert)
        } else if state.latest.is_some() {
            ("You’re up to date".into(), p.green)
        } else if state.checked {
            ("No stable download available".into(), p.text)
        } else {
            ("Check for updates".into(), p.text)
        };
        let url = match state.latest.as_ref().filter(|_| state.available()) {
            Some(version) => format!("{RELEASES}/tag/TaskE-{version}"),
            None => RELEASES.to_owned(),
        };
        col()
            .bg(p.card)
            .rounded(px(8.))
            .border_1()
            .border_color(p.edge)
            .p(px(18.))
            .gap(px(14.))
            .child(
                row()
                    .gap(px(12.))
                    .child(
                        row()
                            .size(px(42.))
                            .justify_center()
                            .rounded(px(9.))
                            .bg(p.base)
                            .child(icon("logo", 24., p.accent)),
                    )
                    .child(
                        col()
                            .gap(px(4.))
                            .child(semibold(heading, 16., color))
                            .child(label(
                                format!("Installed version   {CURRENT}   ·   Windows x64"),
                                12.,
                                p.muted,
                            )),
                    ),
            )
            .when_some(state.error, |el, msg| {
                el.child(div().text_size(px(12.)).text_color(p.alert).child(msg))
            })
            .child(
                row()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        button("check-updates", p)
                            .h(px(32.))
                            .px(px(12.))
                            .bg(p.pane)
                            .border_1()
                            .border_color(p.edge)
                            .child(icon("refresh", 14., p.muted))
                            .child(if state.checking {
                                "Checking…"
                            } else {
                                "Check now"
                            })
                            .when(state.checking, |el| el.opacity(0.6).cursor_default())
                            .on_click(cx.listener(|app, _, _, cx| app.check_updates(cx))),
                    )
                    .child(
                        button("open-release", p)
                            .h(px(32.))
                            .px(px(12.))
                            .when(state.available(), |el| {
                                el.bg(p.accent)
                                    .text_color(p.base)
                                    .hover(move |el| el.bg(p.accent.alpha(0.86)))
                            })
                            .child(if state.available() {
                                "View release on GitHub"
                            } else {
                                "Browse releases"
                            })
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn notice_only_for_newer_versions_and_remembers_dismissal() {
        let mut state = Updates::default();
        for v in [Version::new(0, 0, 1), Version::parse(CURRENT).unwrap()] {
            state.finish(Ok(Some(v)));
            assert!(!state.available() && !state.notice);
        }
        let next = Version::new(99, 0, 0);
        state.finish(Ok(Some(next.clone())));
        assert!(state.available() && state.notice);
        state.dismiss();
        state.finish(Err("offline"));
        assert!(state.available() && !state.notice && state.error.is_some());
        state.finish(Ok(Some(next)));
        assert!(!state.notice && state.error.is_none());
        state.finish(Ok(Some(Version::new(99, 0, 1))));
        assert!(state.notice);
        state.finish(Ok(None));
        assert!(!state.available() && !state.notice && state.checked);
    }
}
