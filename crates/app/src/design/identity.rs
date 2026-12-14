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

/// Earthy hues, kept apart from the accent and from every semantic color.
const PALETTE: [Rgba; 8] = [
    hue(0xc9, 0xb9, 0x5a), // Straw
    hue(0xb0, 0x9b, 0xd6), // Heather
    hue(0xd6, 0x8c, 0x60), // Terracotta
    hue(0x8f, 0xb0, 0x8a), // Sage
    hue(0xc9, 0x86, 0xb8), // Orchid
    hue(0x6f, 0xb5, 0xb8), // Agave
    hue(0xcf, 0xa4, 0x7c), // Clay
    hue(0x8f, 0xa9, 0xc9), // Slate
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
        color: PALETTE[h % PALETTE.len()],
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
        .rounded(px(size * 0.22))
        .bg(fade(identity.color, 0.12))
        .child(icon(identity.icon).sized(size * 0.62).color(identity.color))
}
