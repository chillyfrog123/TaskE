use gpui::{prelude::*, *};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub base: Rgba,
    pub pane: Rgba,
    pub card: Rgba,
    pub edge: Rgba,
    pub hover: Rgba,
    pub active: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub dim: Rgba,
    pub accent: Rgba,
    pub green: Rgba,
    pub alert: Rgba,
    pub lines: [Rgba; 5],
    pub light: bool,
}

impl Theme {
    pub fn colors(self) -> Palette {
        match self {
            Self::Dark => Palette {
                base: rgb(0x101012),
                pane: rgb(0x18191b),
                card: rgb(0x222325),
                edge: rgb(0x323336),
                hover: rgb(0x292a2d),
                active: rgb(0x303135),
                text: rgb(0xeceef2),
                muted: rgb(0xa6a9b0),
                dim: rgb(0x868991),
                accent: rgb(0xff923f),
                green: rgb(0x7bc698),
                alert: rgb(0xff9297),
                lines: [0x57cde3, 0xba9af8, 0x79aaff, 0x8bcf91, 0xf48fa6].map(rgb),
                light: false,
            },
            Self::Light => Palette {
                base: rgb(0xeceef1),
                pane: rgb(0xf7f8fa),
                card: rgb(0xffffff),
                edge: rgb(0xdee1e6),
                hover: rgb(0xe7e9ed),
                active: rgb(0xdfe2e7),
                text: rgb(0x202126),
                muted: rgb(0x575e69),
                dim: rgb(0x696f7a),
                accent: rgb(0xc45712),
                green: rgb(0x38845a),
                alert: rgb(0xba3e47),
                lines: [0x0789a8, 0x8950d1, 0x3973d2, 0x388649, 0xce4b71].map(rgb),
                light: true,
            },
        }
    }
}

pub fn row() -> Div {
    div().flex().flex_row().items_center()
}
pub fn col() -> Div {
    div().flex().flex_col()
}
pub fn stretch() -> Div {
    div().flex_1().min_w_0()
}

pub fn label(text: impl Into<SharedString>, size: f32, color: Rgba) -> Div {
    div()
        .text_size(px(size))
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}
pub fn semibold(text: impl Into<SharedString>, size: f32, color: Rgba) -> Div {
    label(text, size, color).font_weight(FontWeight::SEMIBOLD)
}
pub fn dot(color: Rgba) -> Div {
    div().size(px(7.)).flex_shrink_0().rounded_full().bg(color)
}
pub fn icon(id: &'static str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(id)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}
pub fn button(id: impl Into<ElementId>, p: Palette) -> Stateful<Div> {
    row()
        .id(id)
        .flex_shrink_0()
        .justify_center()
        .gap(px(7.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |el| el.bg(p.hover))
}
pub fn segment(id: impl Into<ElementId>, selected: bool, p: Palette) -> Stateful<Div> {
    button(id, p)
        .h(px(26.))
        .px(px(11.))
        .text_size(px(12.))
        .text_color(if selected { p.text } else { p.muted })
        .when(selected, |el| {
            el.bg(p.active)
                .shadow_sm()
                .font_weight(FontWeight::SEMIBOLD)
        })
}
pub fn segments(p: Palette) -> Div {
    row()
        .p(px(3.))
        .gap(px(2.))
        .bg(p.base)
        .rounded(px(8.))
        .border_1()
        .border_color(p.edge)
}

// Small original outline icons. GPUI caches the rendered SVG masks in its atlas.
pub struct Icons;
impl AssetSource for Icons {
    fn load(&self, name: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let path = match name {
            "logo" => "M5 19v-5m7 5V9m7 10V4",
            "monitor" => "M2 12h5l3-9 4 18 3-9h5",
            "start" => "M6 4l13 8L6 20z",
            "stop" => "M5 5h14v14H5z",
            "folder" => "M3 5h7l2 3h9v12H3z",
            "clock" => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l3 2",
            "bolt" => "M13 2L4 14h7l-1 8 10-13h-7z",
            "power" => "M12 2v10 M6.2 5.3a9 9 0 1 0 11.6 0",
            "processes" => {
                "M5 4h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V6q0-2 2-2zM3 9h18M7 6.5h.3m3.3 0h.3M7 13h3m-3 3h7"
            }
            "end-task" => "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M9 9l6 6M15 9l-6 6",
            "services" => {
                "M4 5h16a1 1 0 0 1 1 1v4H3V6a1 1 0 0 1 1-1zM3 14h18v4a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1zM6 7.5h.3M6 16.5h.3"
            }
            "settings" => {
                "M10 2h4l.6 2.5 2 .9 2.3-1.3 2.8 3-1.3 2.2.7 2 2 .7v3l-2.6.7-.9 1.8 1 2.1-3 2.3-2.1-1.2-2 .5-.6 2h-3l-.7-2.4-1.7-.8-2.4 1-2.5-2.7 1.2-2.1-.7-2L1 13.5v-3L3.4 10l.9-2-1.2-2 2.7-2.6 2.2 1.2 1.4-.5zM15.8 12.5a3.8 3.8 0 1 0-7.6 0 3.8 3.8 0 1 0 7.6 0"
            }
            "sliders" => {
                "M3 6h4m4 0h10M3 12h10m4 0h4M3 18h4m4 0h10M7 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0M13 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0M7 18a2 2 0 1 0 4 0 2 2 0 1 0-4 0"
            }
            "plug" => "M8 3v5m8-5v5M5 8h14v2a7 7 0 0 1-7 7v4M5 8v2a7 7 0 0 0 7 7",
            "cpu" => {
                "M7 5h10q2 0 2 2v10q0 2-2 2H7q-2 0-2-2V7q0-2 2-2zM9 9h6v6H9zM8 2v3m4-3v3m4-3v3M8 19v3m4-3v3m4-3v3M2 8h3m-3 4h3m-3 4h3M19 8h3m-3 4h3m-3 4h3"
            }
            "gpu" => {
                "M2 5h2v15M4 7h17q1 0 1 1v8q0 1-1 1H4m3 0v2h8v-2m-3-5a2.5 2.5 0 1 0-5 0 2.5 2.5 0 1 0 5 0m3-1h4m-4 3h4"
            }
            "ram" => {
                "M3 6h18q1 0 1 1v8H2V7q0-1 1-1zM5 15v3h6v-2m2 0v2h6v-3M6 9v3m4-3v3m4-3v3m4-3v3"
            }
            "disk" => {
                "M4 12h16q2 0 2 2v4q0 2-2 2H4q-2 0-2-2v-4q0-2 2-2zM2 14l3-9q.3-1 2-1h10q1.7 0 2 1l3 9M6 16h.3M10 16h.3"
            }
            "network" => "M7 3v17m-4-4 4 4 4-4m6 5V4m-4 4 4-4 4 4",
            "grid" => "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
            "panel" => "M5 4h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V6q0-2 2-2zM9 4v16",
            "pen" => "M4 16L16 4Q17 3 18 4L20 6Q21 7 20 8L8 20L3 21ZM14 6L18 10M4 16L8 20",
            "grip" => "M9 5h.1M15 5h.1M9 12h.1M15 12h.1M9 19h.1M15 19h.1",
            "moon" => "M21 13A9 9 0 0 1 11 3a9.1 9.1 0 1 0 10 10z",
            "sun" => {
                "M17 12a5 5 0 1 0-10 0 5 5 0 0 0 10 0M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1"
            }
            "search" => "M17 10a7 7 0 1 0-14 0 7 7 0 1 0 14 0m-2 5 6 6",
            "refresh" => "M20 5v5h-5m5 0a8.3 8.3 0 1 0-.5 6",
            "up" => "M6 15l6-6 6 6",
            "right" => "M9 6l6 6-6 6",
            "copy" => "M9 8h11v13H9zM5 16H3V3h11v2",
            "check" => "M5 12l5 5 9-10",
            "down" => "M6 9l6 6 6-6",
            "keyboard" => {
                "M3 5h18q1 0 1 1v12q0 1-1 1H3q-1 0-1-1V6q0-1 1-1zM6 9h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M6 12h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M9 15h6"
            }
            "min" => "M4 12h16",
            "max" => "M6 5h12q1 0 1 1v12q0 1-1 1H6q-1 0-1-1V6q0-1 1-1z",
            "restore" => "M8 8V4h12v12h-4M4 8h12v12H4z",
            "close" => "M5 5l14 14M19 5 5 19",
            _ => return Ok(None),
        };
        let stroke = match name {
            "logo" => 4.5,
            "grip" => 3.5,
            _ => 1.8,
        };
        let data = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d="{path}" fill="none" stroke="white" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        );
        Ok(Some(Cow::Owned(data.into_bytes())))
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}
