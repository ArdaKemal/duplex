//! Semantic color, shape, size and motion tokens.
//!
//! Spacing follows GPUI's numeric helpers, which are already a 4 px scale:
//! `gap_1` = 4, `gap_2` = 8, `px_3` = 12, `px_4` = 16, `px_5` = 20, `px_6` = 24.
//!
//! Colors live in the active [`Palette`] (see `palette.rs`). Themes are TOML files parsed
//! through the shared [`ThemeFile`] schema: the built-in themes are embedded from
//! `crates/app/themes/`, and custom theme files (`<data_dir>/themes/*.toml`, see `theme.rs`)
//! inherit from a built-in and override individual colors. Views read the active palette
//! through the lowercase accessor functions below (`surface::app()`, `text::primary()`, …);
//! no raw color is frozen in Rust.

use gpui::{BoxShadow, Pixels, Rgba, hsla, point, px};

use super::palette::active_palette;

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
    pub fn app() -> Rgba {
        active_palette().app
    }
    /// Quiet left rail seated on the tray.
    pub fn sidebar() -> Rgba {
        active_palette().sidebar
    }
    /// Default graph canvas / recessed input well.
    pub fn canvas() -> Rgba {
        active_palette().canvas
    }
    /// Full-screen sheets (Users, workspace chat).
    pub fn workspace() -> Rgba {
        active_palette().workspace
    }
    /// Vertical pane surfaces: stepped tonal elevation from recessed L0 to elevated L2,
    /// where inactive panes recede and the active layer lifts off the tray.
    pub fn pane_l0_inactive() -> Rgba {
        active_palette().pane_l0_inactive
    }
    pub fn pane_l0_active() -> Rgba {
        active_palette().pane_l0_active
    }
    pub fn pane_l0_bar() -> Rgba {
        active_palette().pane_l0_bar
    }
    pub fn pane_l0_bar_active() -> Rgba {
        active_palette().pane_l0_bar_active
    }
    pub fn pane_l1_inactive() -> Rgba {
        active_palette().pane_l1_inactive
    }
    pub fn pane_l1_active() -> Rgba {
        active_palette().pane_l1_active
    }
    pub fn pane_l2_inactive() -> Rgba {
        active_palette().pane_l2_inactive
    }
    pub fn pane_l2_active() -> Rgba {
        active_palette().pane_l2_active
    }
    /// Layer 2, fields, composers and attached panels.
    pub fn elevated() -> Rgba {
        active_palette().elevated
    }
    /// Layer 3, objects that can be picked up or selected.
    pub fn node() -> Rgba {
        active_palette().node
    }
    pub fn hover() -> Rgba {
        active_palette().hover
    }
    pub fn pressed() -> Rgba {
        active_palette().pressed
    }
    pub fn node_selected() -> Rgba {
        let palette = active_palette();
        mix(palette.node, palette.accent_base, 0.025)
    }
    pub fn node_selected_hover() -> Rgba {
        let palette = active_palette();
        mix(palette.node, palette.accent_base, 0.055)
    }
    /// Layer 4, menus and tooltips. Layer 5, dialogs.
    pub fn popover() -> Rgba {
        active_palette().popover
    }
    pub fn modal() -> Rgba {
        active_palette().modal
    }
    pub fn scrim() -> Rgba {
        active_palette().scrim
    }
    /// Denser, so nothing competes with the picture.
    pub fn lightbox() -> Rgba {
        active_palette().lightbox
    }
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

    pub fn none() -> Rgba {
        fade(text::primary(), 0.)
    }
    pub fn rest() -> Rgba {
        fade(text::primary(), 0.06)
    }
    pub fn hover() -> Rgba {
        fade(text::primary(), 0.04)
    }
    pub fn pressed() -> Rgba {
        fade(text::primary(), 0.10)
    }
    pub fn strong() -> Rgba {
        fade(text::primary(), 0.14)
    }
}

pub mod border {
    use super::*;

    pub fn subtle() -> Rgba {
        active_palette().border_subtle
    }
    pub fn default() -> Rgba {
        active_palette().border_default
    }
    /// Muted 1 px hairline around an inactive floating pane sheet.
    pub fn pane_inactive() -> Rgba {
        active_palette().border_pane_inactive
    }
    /// Crisp 1 px hairline around the active floating pane sheet.
    pub fn pane_active() -> Rgba {
        active_palette().border_pane_active
    }
    pub fn strong() -> Rgba {
        active_palette().border_strong
    }
    pub fn connection() -> Rgba {
        active_palette().border_connection
    }
    /// The selected branch of the graph, quieter than the node it leads to.
    pub fn connection_active() -> Rgba {
        let palette = active_palette();
        mix(palette.canvas, palette.accent_base, 0.32)
    }
    pub fn selected() -> Rgba {
        active_palette().border_selected
    }
    pub fn grid() -> Rgba {
        active_palette().border_grid
    }
    pub fn grid_major() -> Rgba {
        active_palette().border_grid_major
    }
    /// Lighter than the accent, so focus never reads as selection.
    pub fn focus() -> Rgba {
        active_palette().border_focus
    }
}

pub mod text {
    use super::*;

    pub fn primary() -> Rgba {
        active_palette().text_primary
    }
    pub fn secondary() -> Rgba {
        active_palette().text_secondary
    }
    pub fn muted() -> Rgba {
        active_palette().text_muted
    }
    /// Decorative or unavailable content only. It does not meet text contrast.
    pub fn disabled() -> Rgba {
        active_palette().text_disabled
    }
}

pub mod accent {
    use super::*;

    pub fn base() -> Rgba {
        active_palette().accent_base
    }
    pub fn hover() -> Rgba {
        active_palette().accent_hover
    }
    pub fn action() -> Rgba {
        active_palette().accent_action
    }
    pub fn action_hover() -> Rgba {
        active_palette().accent_action_hover
    }
    pub fn action_pressed() -> Rgba {
        active_palette().accent_action_pressed
    }
    /// The crisp text color on top of [`action`] fills, kept opposite the fill in every
    /// theme so primary buttons stay readable on dark and light palettes alike.
    pub fn action_foreground() -> Rgba {
        active_palette().accent_action_foreground
    }
    /// A switch that is on. It stands apart from one that is off without using a color.
    pub fn switch() -> Rgba {
        active_palette().accent_switch
    }
    pub fn subtle() -> Rgba {
        fade(base(), 0.055)
    }
    pub fn selected() -> Rgba {
        fade(base(), 0.075)
    }
    pub fn selected_hover() -> Rgba {
        fade(base(), 0.095)
    }
    pub fn text_selection() -> Rgba {
        fade(base(), 0.18)
    }
}

pub mod semantic {
    use super::*;

    pub fn success() -> Rgba {
        active_palette().success
    }
    pub fn warning() -> Rgba {
        active_palette().warning
    }
    pub fn error() -> Rgba {
        active_palette().error
    }
    pub fn info() -> Rgba {
        active_palette().info
    }
    pub fn collaboration() -> Rgba {
        active_palette().collaboration
    }
    pub fn error_subtle() -> Rgba {
        fade(error(), 0.1)
    }
    pub fn error_border() -> Rgba {
        let palette = active_palette();
        mix(palette.node, palette.error, 0.5)
    }
}

pub mod radius {
    use super::*;

    pub const CONTROL: Pixels = px(6.);
    pub const BUTTON: Pixels = px(6.);
    pub const NAV: Pixels = px(6.);
    pub const NODE: Pixels = px(10.);
    pub const POPOVER: Pixels = px(8.);
    pub const PANE: Pixels = px(10.);
    /// A pane's curve inside its 1 px rim. Full-bleed children that touch a pane
    /// corner take this radius: GPUI clips overflow to the rectangle inside the
    /// border, so a square child would otherwise paint into the corner notch
    /// outside the pane's rounded border instead of leaving it transparent.
    pub const PANE_INNER: Pixels = px(9.);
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

    /// The pointer reaching something that can be clicked.
    pub const HOVER: Duration = Duration::from_millis(110);
    /// Something changing its state: selections, switches and sliders.
    pub const SELECT: Duration = Duration::from_millis(140);
}

pub fn node_shadow() -> Vec<BoxShadow> {
    if active_palette().is_dark {
        vec![shadow(2., 5., 0.22)]
    } else {
        vec![shadow(2., 6., 0.08)]
    }
}

pub fn floating_shadow() -> Vec<BoxShadow> {
    if active_palette().is_dark {
        vec![shadow(5., 16., 0.30), shadow(1., 3., 0.16)]
    } else {
        vec![shadow(4., 12., 0.12), shadow(1., 3., 0.06)]
    }
}

/// A line on the edge of a row where something dragged over it would go.
pub fn drop_line(below: bool) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: accent::base().into(),
        offset: point(px(0.), px(if below { -2. } else { 2. })),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }]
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
    use crate::design::palette::{set_active_palette, BuiltInTheme};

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
        for theme in BuiltInTheme::ALL {
            set_active_palette(theme.palette());
            let palette = active_palette();
            for base in [palette.sidebar, palette.workspace, palette.pane_l2_active] {
                let selected = over(base, accent::selected());
                let hover = over(base, accent::selected_hover());
                if palette.is_dark {
                    assert!(luminance(base) < luminance(selected));
                    assert!(luminance(selected) < luminance(hover));
                } else {
                    assert!(luminance(base) > luminance(selected));
                    assert!(luminance(selected) > luminance(hover));
                }
                assert!(contrast(hover, base) < 1.4);
                assert!(contrast(text::primary(), hover) >= 7.);
            }
        }
    }

    #[test]
    fn text_keeps_wcag_aa_contrast_on_the_surfaces_it_sits_on() {
        for theme in BuiltInTheme::ALL {
            set_active_palette(theme.palette());
            let palette = active_palette();

            let resting = [
                palette.canvas,
                palette.pane_l0_inactive,
                palette.pane_l0_active,
                palette.pane_l0_bar,
                palette.pane_l0_bar_active,
                palette.sidebar,
                palette.pane_l1_inactive,
                palette.workspace,
                palette.pane_l1_active,
                palette.pane_l2_inactive,
                palette.pane_l2_active,
                palette.elevated,
                palette.node,
                palette.hover,
                palette.popover,
                palette.modal,
            ];
            for s in resting {
                for t in [text::primary(), text::secondary(), text::muted()] {
                    assert!(
                        contrast(t, s) >= 4.5,
                        "{}: {t:?} on {s:?}: {}",
                        theme.id(),
                        contrast(t, s)
                    );
                }
                for t in [
                    accent::base(),
                    semantic::success(),
                    semantic::warning(),
                    semantic::error(),
                    semantic::info(),
                    semantic::collaboration(),
                ] {
                    assert!(
                        contrast(t, s) >= 4.5,
                        "{}: {t:?} on {s:?}: {}",
                        theme.id(),
                        contrast(t, s)
                    );
                }
            }

            let selected = [
                surface::node_selected(),
                surface::node_selected_hover(),
                over(surface::node_selected_hover(), wash::rest()),
                over(palette.sidebar, accent::selected()),
                over(palette.pane_l2_active, accent::selected_hover()),
                over(palette.workspace, accent::selected_hover()),
            ];
            for s in selected {
                for t in [text::primary(), text::secondary(), accent::base()] {
                    assert!(
                        contrast(t, s) >= 4.5,
                        "{}: {t:?} on {s:?}: {}",
                        theme.id(),
                        contrast(t, s)
                    );
                }
            }

            for s in [accent::action(), accent::action_hover(), accent::action_pressed()] {
                assert!(
                    contrast(accent::action_foreground(), s) >= 7.,
                    "{}: action foreground on {s:?}: {}",
                    theme.id(),
                    contrast(accent::action_foreground(), s)
                );
            }
        }
    }

    #[test]
    fn switches_show_whether_they_are_on() {
        for theme in BuiltInTheme::ALL {
            set_active_palette(theme.palette());
            let (on, off) = (accent::switch(), border::strong());
            let thumb = contrast(accent::action_foreground(), on);
            assert!(thumb >= 3., "{}: thumb {thumb}", theme.id());
            let page = contrast(on, surface::workspace());
            assert!(page >= 3., "{}: on the page {page}", theme.id());
            let states = contrast(on, off);
            assert!(states >= 2.5, "{}: on and off {states}", theme.id());
        }
    }

    #[test]
    fn shadows_soften_on_light_themes() {
        set_active_palette(BuiltInTheme::Duplex.palette());
        let dark_node = node_shadow();
        let dark_floating = floating_shadow();
        assert_eq!(dark_node.len(), 1);
        assert_eq!(dark_floating.len(), 2);

        set_active_palette(BuiltInTheme::Chalk.palette());
        let light_node = node_shadow();
        let light_floating = floating_shadow();
        assert!(light_node[0].color.a < dark_node[0].color.a);
        assert!(light_floating[0].color.a < dark_floating[0].color.a);
        assert!(light_floating[1].color.a < dark_floating[1].color.a);
    }
}