use super::*;

struct DragTab(Page, Palette);
impl Render for DragTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (name, glyph) = self.0.details();
        row()
            .gap(px(8.))
            .bg(self.1.card)
            .rounded(px(7.))
            .shadow_md()
            .p(px(9.))
            .child(icon(glyph, 16., self.1.accent))
            .child(label(name, 13., self.1.text))
    }
}

impl TaskE {
    pub(super) fn edit_button(&self, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let editing = self.editing;
        button("edit-tabs", p)
            .h(px(34.))
            .when(editing, |el| el.bg(p.active))
            .child(icon(
                if editing { "check" } else { "pen" },
                16.,
                if editing { p.accent } else { p.muted },
            ))
            .when_else(
                self.prefs.top,
                |el| el.w(px(34.)),
                |el| {
                    el.w_full()
                        .justify_start()
                        .px(px(11.))
                        .gap(px(10.))
                        .child(label(
                            if editing { "Done editing" } else { "Edit mode" },
                            13.,
                            p.text,
                        ))
                },
            )
            .on_click(cx.listener(|app, _, _, cx| {
                app.editing = !app.editing;
                app.tab_menu = None;
                app.tables.dismiss_menu();
                cx.notify();
            }))
    }
    pub(super) fn editable_tab(
        &self,
        el: Stateful<Div>,
        page: Page,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        el.cursor_move()
            .when_else(
                self.prefs.top,
                |el| el.gap(px(5.)).px(px(7.)),
                |el| el.child(div().flex_1()),
            )
            .child(icon("grip", 13., p.accent))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|app, e: &MouseDownEvent, _, cx| {
                    app.tables.dismiss_menu();
                    app.tab_menu = Some(e.position);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_drag(page, move |_, _, _, cx| cx.new(|_| DragTab(page, p)))
            .drag_over::<Page>(move |el, _, _, _| el.bg(p.accent.alpha(0.25)))
            .on_drop(cx.listener(move |app, source: &Page, _, cx| {
                let tabs = &mut app.prefs.tabs;
                let index = |t| tabs.iter().position(|v| *v == t);
                if app.editing
                    && let (Some(a), Some(b)) = (index(*source), index(page))
                    && a != b
                {
                    let moved = tabs.remove(a);
                    tabs.insert(b, moved);
                    app.tab_epoch += 1;
                    app.save(cx);
                }
            }))
    }

    pub(super) fn navigation_menu(&self, p: Palette, cx: &Context<Self>) -> Option<Anchored> {
        let at = self.tab_menu?;
        let menu = col()
            .occlude()
            .w(px(208.))
            .p(px(5.))
            .rounded(px(8.))
            .shadow_lg()
            .border_1()
            .border_color(p.edge)
            .bg(p.card)
            .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                app.tab_menu = None;
                cx.notify();
            }))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(TABS.map(|page| {
                let checked = self.prefs.tabs.contains(&page);
                let enabled = !checked || self.prefs.tabs.len() > 1;
                row()
                    .id(("tab-option", page as usize))
                    .h(px(30.))
                    .rounded(px(5.))
                    .px(px(9.))
                    .child(
                        div()
                            .w(px(24.))
                            .when(checked, |el| el.child(icon("check", 15., p.accent))),
                    )
                    .child(label(
                        page.details().0,
                        13.,
                        if enabled { p.text } else { p.dim },
                    ))
                    .when(enabled, |el| {
                        el.cursor_pointer()
                            .hover(move |e| e.bg(p.hover))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                let tabs = &mut app.prefs.tabs;
                                if tabs.contains(&page) {
                                    if tabs.len() == 1 {
                                        return;
                                    }
                                    tabs.retain(|t| *t != page);
                                    if page == app.page {
                                        let next = tabs[0];
                                        app.navigate(next, cx);
                                        app.tab_menu = Some(at);
                                    }
                                } else {
                                    tabs.push(page);
                                }
                                app.save(cx);
                            }))
                    })
            }))
            .child(div().my(px(4.)).h(px(1.)).bg(p.edge))
            .child(
                button("reset-tabs", p)
                    .h(px(30.))
                    .child(label("Reset tabs", 13., p.text))
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.prefs.tabs = TABS.to_vec();
                        app.tab_epoch += 1;
                        app.tab_menu = None;
                        app.save(cx);
                    })),
            );
        Some(
            anchored()
                .position(at)
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
    }
}
