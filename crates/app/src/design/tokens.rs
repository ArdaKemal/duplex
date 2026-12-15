//! Semantic color, shape, size and motion tokens.
//!
//! Spacing follows GPUI's numeric helpers, which are already a 4 px scale:
//! `gap_1` = 4, `gap_2` = 8, `px_3` = 12, `px_4` = 16, `px_5` = 20, `px_6` = 24.

use gpui::{BoxShadow, Pixels, Rgba, hsla, point, px};

const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.,
        g: ((value >> 8) & 0xff) as f32 / 255.,
        b: (value & 0xff) as f32 / 255.,
        a: 1.,
    }
}

pub const fn fade(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// Moves `from` toward `to`. Also flattens a tint onto a surface, for shapes that have to
/// stay opaque because something is drawn behind them.
pub const fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: from.r + (to.r - from.r) * amount,
        g: from.g + (to.g - from.g) * amount,
        b: from.b + (to.b - from.b) * amount,
        a: from.a + (to.a - from.a) * amount,
    }
}

/// Depth comes from luminance: each layer is slightly lighter than the one below it.
pub mod surface {
    use super::*;

    /// Recessed tray behind everything.
    pub const APP: Rgba = hex(0x000000);
    /// Quiet left rail seated on the tray.
    pub const SIDEBAR: Rgba = hex(0x0c0c0c);
    /// Default graph canvas / recessed input well.
    pub const CANVAS: Rgba = hex(0x070707);
    /// Full-screen sheets (Users, workspace chat).
    pub const WORKSPACE: Rgba = hex(0x111111);
    /// Vertical pane surfaces: stepped tonal elevation from recessed L0 to elevated L2,
    /// where inactive panes recede and the active layer lifts off the tray.
    pub const PANE_L0_INACTIVE: Rgba = hex(0x070707);
    pub const PANE_L0_ACTIVE: Rgba = hex(0x0a0a0a);
    pub const PANE_L0_BAR: Rgba = hex(0x101010);
    pub const PANE_L0_BAR_ACTIVE: Rgba = hex(0x121212);
    pub const PANE_L1_INACTIVE: Rgba = hex(0x0e0e0e);
    pub const PANE_L1_ACTIVE: Rgba = hex(0x121212);
    pub const PANE_L2_INACTIVE: Rgba = hex(0x101010);
    pub const PANE_L2_ACTIVE: Rgba = hex(0x141414);
    /// Layer 2, fields, composers and attached panels.
    pub const ELEVATED: Rgba = hex(0x1b1b1b);
    /// Layer 3, objects that can be picked up or selected.
    pub const NODE: Rgba = hex(0x191919);
    pub const HOVER: Rgba = hex(0x2b2b2b);
    pub const PRESSED: Rgba = hex(0x353535);
    pub const NODE_SELECTED: Rgba = mix(NODE, accent::BASE, 0.025);
    pub const NODE_SELECTED_HOVER: Rgba = mix(NODE, accent::BASE, 0.055);
    /// Layer 4, menus and tooltips. Layer 5, dialogs.
    pub const POPOVER: Rgba = hex(0x232323);
    pub const MODAL: Rgba = hex(0x1b1b1b);
    pub const SCRIM: Rgba = fade(hex(0x000000), 0.62);
    /// Denser, so nothing competes with the picture.
    pub const LIGHTBOX: Rgba = fade(hex(0x000000), 0.9);
}

/// A restrained shift in light across larger surfaces.
pub fn shade(top: Rgba, bottom: Rgba) -> gpui::Background {
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(top, 0.),
        gpui::linear_color_stop(bottom, 1.),
    )
}

/// Neutral washes for controls that sit on more than one surface.
pub mod wash {
    use super::*;

    pub const NONE: Rgba = fade(text::PRIMARY, 0.);
    pub const REST: Rgba = fade(text::PRIMARY, 0.06);
    pub const HOVER: Rgba = fade(text::PRIMARY, 0.06);
    pub const PRESSED: Rgba = fade(text::PRIMARY, 0.1);
    pub const STRONG: Rgba = fade(text::PRIMARY, 0.14);
}

pub mod border {
    use super::*;

    pub const SUBTLE: Rgba = hex(0x222222);
    pub const DEFAULT: Rgba = hex(0x303030);
    /// Muted 1 px hairline around an inactive floating pane sheet.
    pub const PANE_INACTIVE: Rgba = hex(0x242424);
    /// Crisp 1 px hairline around the active floating pane sheet.
    pub const PANE_ACTIVE: Rgba = hex(0x2b2b2b);
    pub const STRONG: Rgba = hex(0x414141);
    pub const CONNECTION: Rgba = hex(0x383838);
    /// The selected branch of the graph, quieter than the node it leads to.
    pub const CONNECTION_ACTIVE: Rgba = mix(surface::CANVAS, accent::BASE, 0.37);
    pub const SELECTED: Rgba = hex(0x505050);
    pub const GRID: Rgba = hex(0x272727);
    pub const GRID_MAJOR: Rgba = hex(0x2b2b2b);
    /// Lighter than the accent, so focus never reads as selection.
    pub const FOCUS: Rgba = hex(0xffffff);
}

pub mod text {
    use super::*;

    pub const PRIMARY: Rgba = hex(0xe1e1e1);
    pub const SECONDARY: Rgba = hex(0xb4b4b4);
    pub const MUTED: Rgba = hex(0x999999);
    /// Decorative or unavailable content only. It does not meet text contrast.
    pub const DISABLED: Rgba = hex(0x707070);
}

pub mod accent {
    use super::*;

    pub const BASE: Rgba = hex(0xcecece);
    pub const HOVER: Rgba = hex(0xffffff);
    pub const ACTION: Rgba = hex(0x303030);
    pub const ACTION_HOVER: Rgba = hex(0x383838);
    pub const ACTION_PRESSED: Rgba = hex(0x272727);
    pub const SUBTLE: Rgba = fade(BASE, 0.055);
    pub const SELECTED: Rgba = fade(BASE, 0.075);
    pub const SELECTED_HOVER: Rgba = fade(BASE, 0.105);
    pub const TEXT_SELECTION: Rgba = fade(BASE, 0.18);
}

pub mod semantic {
    use super::*;

    pub const SUCCESS: Rgba = hex(0x6bbd9d);
    pub const WARNING: Rgba = hex(0xdbb679);
    pub const ERROR: Rgba = hex(0xe68e8e);
    pub const INFO: Rgba = hex(0x87b5dc);
    pub const COLLABORATION: Rgba = hex(0x80bdc4);
    pub const ERROR_SUBTLE: Rgba = fade(ERROR, 0.1);
    pub const ERROR_BORDER: Rgba = mix(surface::NODE, ERROR, 0.5);
}

pub mod radius {
    use super::*;

    pub const CONTROL: Pixels = px(6.);
    pub const BUTTON: Pixels = px(6.);
    pub const NAV: Pixels = px(6.);
    pub const NODE: Pixels = px(10.);
    pub const POPOVER: Pixels = px(8.);
    pub const PANE: Pixels = px(10.);
    pub const MODAL: Pixels = px(16.);
}

pub mod metric {
    pub const SIDEBAR: f32 = 232.;
    pub const TOOLBAR: f32 = 50.;
    pub const TOOLBAR_SECONDARY: f32 = 44.;
    /// Navigation and file rows.
    pub const ROW: f32 = 32.;
    pub const CONTROL: f32 = 30.;
    pub const CONTROL_SMALL: f32 = 24.;
    pub const ICON: f32 = 16.;
    pub const ICON_SMALL: f32 = 14.;
    pub const AVATAR: f32 = 22.;
    pub const AVATAR_SMALL: f32 = 18.;
    /// Message bodies line up with the author name, past the avatar.
    pub const MESSAGE_INDENT: f32 = 36.;
}

pub mod motion {
    use std::time::Duration;

    pub const HOVER: Duration = Duration::from_millis(110);
    pub const SELECT: Duration = Duration::from_millis(140);
    #[allow(dead_code)]
    pub const PANEL: Duration = Duration::from_millis(180);
}

pub fn node_shadow() -> Vec<BoxShadow> {
    vec![shadow(10., 20., 0.38), shadow(2., 4., 0.32)]
}

pub fn floating_shadow() -> Vec<BoxShadow> {
    vec![shadow(8., 24., 0.4), shadow(1., 3., 0.3)]
}

/// Subtle resting shadow for an inactive pane sheet on the recessed tray.
pub fn pane_inactive_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(0., 0., 0., 0.32),
        offset: point(px(0.), px(1.)),
        blur_radius: px(3.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Top 1 px inner catchlight + soft ambient depth for the active floating pane sheet.
pub fn pane_active_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: fade(text::PRIMARY, 0.04).into(),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        BoxShadow {
            color: hsla(0., 0., 0., 0.36),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: hsla(0., 0., 0., 0.42),
            offset: point(px(0.), px(10.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

fn shadow(drop: f32, blur: f32, alpha: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(0., 0., 0., alpha),
        offset: point(px(0.), px(drop)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Rgba) -> f32 {
        let linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }

    fn contrast(text: Rgba, surface: Rgba) -> f32 {
        let (a, b) = (luminance(text), luminance(surface));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn over(surface: Rgba, tint: Rgba) -> Rgba {
        mix(surface, fade(tint, 1.), tint.a)
    }

    #[test]
    fn selection_stays_subtle_without_dimmed_labels() {
        for base in [surface::SIDEBAR, surface::WORKSPACE, surface::PANE_L2_ACTIVE] {
            let selected = over(base, accent::SELECTED);
            let hover = over(base, accent::SELECTED_HOVER);
            assert!(luminance(base) < luminance(selected));
            assert!(luminance(selected) < luminance(hover));
            assert!(contrast(hover, base) < 1.4);
            assert!(contrast(text::PRIMARY, hover) >= 7.);
        }
    }

    #[test]
    fn text_keeps_wcag_aa_contrast_on_the_surfaces_it_sits_on() {
        use surface::*;
        let resting = [
            CANVAS,
            PANE_L0_INACTIVE,
            PANE_L0_ACTIVE,
            PANE_L0_BAR,
            PANE_L0_BAR_ACTIVE,
            SIDEBAR,
            PANE_L1_INACTIVE,
            WORKSPACE,
            PANE_L1_ACTIVE,
            PANE_L2_INACTIVE,
            PANE_L2_ACTIVE,
            ELEVATED,
            NODE,
            HOVER,
            POPOVER,
            MODAL,
        ];
        for s in resting {
            for t in [text::PRIMARY, text::SECONDARY, text::MUTED] {
                assert!(contrast(t, s) >= 4.5, "{t:?} on {s:?}: {}", contrast(t, s));
            }
            for t in [
                accent::BASE,
                semantic::SUCCESS,
                semantic::WARNING,
                semantic::ERROR,
                semantic::INFO,
                semantic::COLLABORATION,
            ] {
                assert!(contrast(t, s) >= 4.5, "{t:?} on {s:?}: {}", contrast(t, s));
            }
        }
        let selected = [
            NODE_SELECTED,
            NODE_SELECTED_HOVER,
            over(NODE_SELECTED_HOVER, wash::REST),
            over(SIDEBAR, accent::SELECTED),
            over(PANE_L2_ACTIVE, accent::SELECTED_HOVER),
            over(WORKSPACE, accent::SELECTED_HOVER),
        ];
        for s in selected {
            for t in [text::PRIMARY, text::SECONDARY, accent::BASE] {
                assert!(contrast(t, s) >= 4.5, "{t:?} on {s:?}: {}", contrast(t, s));
            }
        }
        for s in [accent::ACTION, accent::ACTION_HOVER, accent::ACTION_PRESSED] {
            assert!(contrast(text::PRIMARY, s) >= 7.);
        }
    }
}
