use super::{icons::*, tokens::*};
use gpui::{prelude::*, *};

#[derive(Clone, Copy)]
pub struct ProjectIdentity {
    pub icon: Glyph,
    pub color: Rgba,
}

const fn hue(r: u8, g: u8, b: u8) -> Rgba {
    Rgba {
        r: r as f32 / 255.,
        g: g as f32 / 255.,
        b: b as f32 / 255.,
        a: 1.,
    }
}

/// Stable project colors shared by the board and sidebar.
const PALETTE: [Rgba; 8] = [
    hue(0xff, 0xd0, 0x74),
    hue(0xab, 0xca, 0xdf),
    hue(0xff, 0x9a, 0x76),
    hue(0x91, 0xe6, 0xa3),
    hue(0xff, 0x92, 0x86),
    hue(0x69, 0xd7, 0xc1),
    hue(0xff, 0xb4, 0x81),
    hue(0x80, 0xba, 0xff),
];

/// For names that say nothing about their subject, so only shapes without a strong meaning.
const NEUTRAL_ICONS: [Glyph; 3] = [PROJ_LAYERS, PROJ_CUBE, PROJ_COMPASS];

fn hash_name(name: &str) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in name.bytes() {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h as usize
}

/// Derived from the name, so every peer sees the same icon and color.
pub fn project_identity(name: &str) -> ProjectIdentity {
    let h = hash_name(name);
    let lower = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let icon = if has(&["audio", "sound", "band", "voice"]) {
        PROJ_WAVE
    } else if has(&["lens", "vision", "cam", "opt"]) {
        PROJ_LENS
    } else if has(&["core", "code", "api", "sdk"]) {
        PROJ_CODE
    } else if has(&["cpu", "bench", "compute", "engine"]) {
        PROJ_CPU
    } else if has(&["map", "nav", "route"]) {
        PROJ_COMPASS
    } else if has(&["ui", "design", "layer"]) {
        PROJ_LAYERS
    } else if has(&["note", "doc", "wiki"]) {
        CAT_DOCS
    } else {
        NEUTRAL_ICONS[(h / PALETTE.len()) % NEUTRAL_ICONS.len()]
    };
    ProjectIdentity {
        icon,
        color: mix(PALETTE[h % PALETTE.len()], text::MUTED, 0.22),
    }
}

/// The project icon on a faint surface of its own color.
pub fn project_badge(identity: ProjectIdentity, size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 0.29))
        .bg(shade(
            fade(identity.color, 0.13),
            fade(identity.color, 0.06),
        ))
        .border_1()
        .border_color(fade(identity.color, 0.08))
        .child(icon(identity.icon).sized(size * 0.62).color(identity.color))
}
