use gpui::{prelude::*, *};

pub const PANEL: u32 = 0x191919;
pub const CANVAS: u32 = 0x202020;
pub const FIELD: u32 = 0x262626;
pub const LINE: u32 = 0x353534;
pub const ACTIVE: u32 = 0x30302f;
pub const TEXT: u32 = 0xeeeeec;
pub const MUTED: u32 = 0xa2a19e;
pub const ACCENT: u32 = 0xb1b8fa;
pub const PRIMARY: u32 = 0x555fb1;
pub const SELECTION: u32 = 0x454f89;
pub const DANGER: u32 = 0xf39b97;
pub const SIDEBAR: f32 = 224.;
pub const HEADER: f32 = 44.;
pub const INDENT: f32 = 36.;

pub fn line() -> Div {
    div().flex().items_center().gap_2()
}
pub fn bold() -> Div {
    div().font_weight(FontWeight::SEMIBOLD)
}
pub fn icon(glyph: &'static str) -> Div {
    div()
        .font_family("Segoe MDL2 Assets")
        .text_size(px(13.))
        .child(glyph)
}
pub fn heading(name: &'static str) -> Div {
    bold()
        .mt_5()
        .mb_1()
        .px_3()
        .text_xs()
        .text_color(rgb(MUTED))
        .child(name)
}
