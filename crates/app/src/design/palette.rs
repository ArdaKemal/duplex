//! Theme palettes: the [`Palette`] shape, the shared TOML theme schema, the built-in
//! themes, and the active palette every token accessor reads.
//!
//! Themes are TOML files parsed through the shared [`ThemeFile`] schema: the built-in
//! themes are embedded from `crates/app/themes/`, and custom theme files
//! (`<data_dir>/themes/*.toml`, see `theme.rs`) inherit from a built-in and override
//! individual colors. Views never name a raw color; they read the active palette through
//! the lowercase accessors in `tokens.rs`.

use gpui::Rgba;
use std::sync::OnceLock;

/// Dark or light. Themes carry it, and the component mode follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeModeKind {
    Dark,
    Light,
}

impl ThemeModeKind {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// Case-insensitive, so `"Dark"`, `"DARK"` and `"dark"` all mean the same.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }
}

/// Every color token for one theme, plus the mode it belongs to. A theme swaps the whole
/// palette; views never name a raw color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub is_dark: bool,

    // Surfaces.
    pub app: Rgba,
    pub sidebar: Rgba,
    pub canvas: Rgba,
    pub workspace: Rgba,
    pub pane_l0_inactive: Rgba,
    pub pane_l0_active: Rgba,
    pub pane_l0_bar: Rgba,
    pub pane_l0_bar_active: Rgba,
    pub pane_l1_inactive: Rgba,
    pub pane_l1_active: Rgba,
    pub pane_l2_inactive: Rgba,
    pub pane_l2_active: Rgba,
    pub elevated: Rgba,
    pub node: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    pub popover: Rgba,
    pub modal: Rgba,
    pub scrim: Rgba,
    pub lightbox: Rgba,

    // Borders.
    pub border_subtle: Rgba,
    pub border_default: Rgba,
    pub border_pane_inactive: Rgba,
    pub border_pane_active: Rgba,
    pub border_strong: Rgba,
    pub border_connection: Rgba,
    pub border_selected: Rgba,
    pub border_grid: Rgba,
    pub border_grid_major: Rgba,
    pub border_focus: Rgba,

    // Text.
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub text_disabled: Rgba,

    // Accent.
    pub accent_base: Rgba,
    pub accent_hover: Rgba,
    pub accent_action: Rgba,
    pub accent_action_hover: Rgba,
    pub accent_action_pressed: Rgba,
    pub accent_action_foreground: Rgba,

    // Semantic.
    pub success: Rgba,
    pub warning: Rgba,
    pub error: Rgba,
    pub info: Rgba,
    pub collaboration: Rgba,
}

/// The shared TOML theme schema. Built-in themes (embedded from `crates/app/themes/`) and
/// custom themes (`<data_dir>/themes/*.toml`, see `theme.rs`) both parse into this shape,
/// so one schema and one parser describe every theme Duplex can load.
///
/// Every color is an optional `#RRGGBB` or `#RRGGBBAA` hex string. Unknown keys are
/// ignored; values that are not valid hex are skipped by [`ThemeFile::apply`] instead of
/// failing the whole file.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct ThemeFile {
    /// Display name. Custom themes fall back to their file stem; built-ins ignore it.
    pub name: Option<String>,
    /// The built-in theme a custom theme inherits colors from. Built-ins ignore it.
    pub base: Option<String>,
    /// `"dark"` or `"light"`. Custom themes may flip their base palette's mode.
    pub mode: Option<String>,
    pub surface: Option<SurfaceColors>,
    pub border: Option<BorderColors>,
    pub text: Option<TextColors>,
    pub accent: Option<AccentColors>,
    pub semantic: Option<SemanticColors>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct SurfaceColors {
    pub app: Option<String>,
    pub sidebar: Option<String>,
    pub canvas: Option<String>,
    pub workspace: Option<String>,
    pub pane_l0_inactive: Option<String>,
    pub pane_l0_active: Option<String>,
    pub pane_l0_bar: Option<String>,
    pub pane_l0_bar_active: Option<String>,
    pub pane_l1_inactive: Option<String>,
    pub pane_l1_active: Option<String>,
    pub pane_l2_inactive: Option<String>,
    pub pane_l2_active: Option<String>,
    pub elevated: Option<String>,
    pub node: Option<String>,
    pub hover: Option<String>,
    pub pressed: Option<String>,
    pub popover: Option<String>,
    pub modal: Option<String>,
    pub scrim: Option<String>,
    pub lightbox: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct BorderColors {
    pub subtle: Option<String>,
    pub default: Option<String>,
    pub pane_inactive: Option<String>,
    pub pane_active: Option<String>,
    pub strong: Option<String>,
    pub connection: Option<String>,
    pub selected: Option<String>,
    pub grid: Option<String>,
    pub grid_major: Option<String>,
    pub focus: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct TextColors {
    pub primary: Option<String>,
    pub secondary: Option<String>,
    pub muted: Option<String>,
    pub disabled: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct AccentColors {
    pub base: Option<String>,
    pub hover: Option<String>,
    pub action: Option<String>,
    pub action_hover: Option<String>,
    pub action_pressed: Option<String>,
    pub action_foreground: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct SemanticColors {
    pub success: Option<String>,
    pub warning: Option<String>,
    pub error: Option<String>,
    pub info: Option<String>,
    pub collaboration: Option<String>,
}

/// Parses `#RRGGBB` and `#RRGGBBAA`. Anything else is `None`, never a panic.
pub fn parse_hex(text: &str) -> Option<Rgba> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 && digits.len() != 8 {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some(if digits.len() == 6 {
        Rgba {
            r: ((value >> 16) & 0xff) as f32 / 255.,
            g: ((value >> 8) & 0xff) as f32 / 255.,
            b: (value & 0xff) as f32 / 255.,
            a: 1.,
        }
    } else {
        Rgba {
            r: ((value >> 24) & 0xff) as f32 / 255.,
            g: ((value >> 16) & 0xff) as f32 / 255.,
            b: ((value >> 8) & 0xff) as f32 / 255.,
            a: (value & 0xff) as f32 / 255.,
        }
    })
}

impl ThemeFile {
    /// Starts from `base` and replaces only the tokens the file names with valid hex.
    /// Unknown keys and values that are not `#RRGGBB` / `#RRGGBBAA` are ignored.
    pub fn apply(&self, base: Palette) -> Palette {
        let mut palette = base;
        let set = |slot: &mut Rgba, value: Option<&String>| {
            if let Some(color) = value.and_then(|value| parse_hex(value)) {
                *slot = color;
            }
        };

        if let Some(surface) = &self.surface {
            set(&mut palette.app, surface.app.as_ref());
            set(&mut palette.sidebar, surface.sidebar.as_ref());
            set(&mut palette.canvas, surface.canvas.as_ref());
            set(&mut palette.workspace, surface.workspace.as_ref());
            set(&mut palette.pane_l0_inactive, surface.pane_l0_inactive.as_ref());
            set(&mut palette.pane_l0_active, surface.pane_l0_active.as_ref());
            set(&mut palette.pane_l0_bar, surface.pane_l0_bar.as_ref());
            set(&mut palette.pane_l0_bar_active, surface.pane_l0_bar_active.as_ref());
            set(&mut palette.pane_l1_inactive, surface.pane_l1_inactive.as_ref());
            set(&mut palette.pane_l1_active, surface.pane_l1_active.as_ref());
            set(&mut palette.pane_l2_inactive, surface.pane_l2_inactive.as_ref());
            set(&mut palette.pane_l2_active, surface.pane_l2_active.as_ref());
            set(&mut palette.elevated, surface.elevated.as_ref());
            set(&mut palette.node, surface.node.as_ref());
            set(&mut palette.hover, surface.hover.as_ref());
            set(&mut palette.pressed, surface.pressed.as_ref());
            set(&mut palette.popover, surface.popover.as_ref());
            set(&mut palette.modal, surface.modal.as_ref());
            set(&mut palette.scrim, surface.scrim.as_ref());
            set(&mut palette.lightbox, surface.lightbox.as_ref());
        }
        if let Some(border) = &self.border {
            set(&mut palette.border_subtle, border.subtle.as_ref());
            set(&mut palette.border_default, border.default.as_ref());
            set(&mut palette.border_pane_inactive, border.pane_inactive.as_ref());
            set(&mut palette.border_pane_active, border.pane_active.as_ref());
            set(&mut palette.border_strong, border.strong.as_ref());
            set(&mut palette.border_connection, border.connection.as_ref());
            set(&mut palette.border_selected, border.selected.as_ref());
            set(&mut palette.border_grid, border.grid.as_ref());
            set(&mut palette.border_grid_major, border.grid_major.as_ref());
            set(&mut palette.border_focus, border.focus.as_ref());
        }
        if let Some(text) = &self.text {
            set(&mut palette.text_primary, text.primary.as_ref());
            set(&mut palette.text_secondary, text.secondary.as_ref());
            set(&mut palette.text_muted, text.muted.as_ref());
            set(&mut palette.text_disabled, text.disabled.as_ref());
        }
        if let Some(accent) = &self.accent {
            set(&mut palette.accent_base, accent.base.as_ref());
            set(&mut palette.accent_hover, accent.hover.as_ref());
            set(&mut palette.accent_action, accent.action.as_ref());
            set(&mut palette.accent_action_hover, accent.action_hover.as_ref());
            set(&mut palette.accent_action_pressed, accent.action_pressed.as_ref());
            set(&mut palette.accent_action_foreground, accent.action_foreground.as_ref());
        }
        if let Some(semantic) = &self.semantic {
            set(&mut palette.success, semantic.success.as_ref());
            set(&mut palette.warning, semantic.warning.as_ref());
            set(&mut palette.error, semantic.error.as_ref());
            set(&mut palette.info, semantic.info.as_ref());
            set(&mut palette.collaboration, semantic.collaboration.as_ref());
        }
        palette
    }
}

/// The built-in themes are embedded TOML files; they are the single source of truth for
/// every built-in palette, so no palette is hardcoded in Rust.
const DUPLEX_TOML: &str = include_str!("../../themes/duplex.toml");
const ZEN_INSPIRED_TOML: &str = include_str!("../../themes/zen-inspired.toml");
const CHALK_TOML: &str = include_str!("../../themes/chalk.toml");

static DUPLEX_PALETTE: OnceLock<Palette> = OnceLock::new();
static ZEN_INSPIRED_PALETTE: OnceLock<Palette> = OnceLock::new();
static CHALK_PALETTE: OnceLock<Palette> = OnceLock::new();

/// Parses one embedded built-in file. The embedded files ship complete and verified, so a
/// missing or invalid token is a developer error caught by the tests below; fail loudly
/// there rather than paint with half a palette. User files never take this path — they go
/// through [`ThemeFile::apply`], which skips invalid input instead of panicking.
fn builtin_palette(raw: &str) -> Palette {
    let file: ThemeFile = toml::from_str(raw)
        .unwrap_or_else(|error| panic!("embedded built-in theme failed to parse: {error}"));
    let is_dark = file
        .mode
        .as_deref()
        .and_then(ThemeModeKind::from_id)
        .unwrap_or_else(|| panic!("embedded built-in theme has no valid `mode`"))
        .is_dark();

    let surface = file
        .surface
        .as_ref()
        .unwrap_or_else(|| panic!("embedded built-in theme has no [surface]"));
    let border = file
        .border
        .as_ref()
        .unwrap_or_else(|| panic!("embedded built-in theme has no [border]"));
    let text = file
        .text
        .as_ref()
        .unwrap_or_else(|| panic!("embedded built-in theme has no [text]"));
    let accent = file
        .accent
        .as_ref()
        .unwrap_or_else(|| panic!("embedded built-in theme has no [accent]"));
    let semantic = file
        .semantic
        .as_ref()
        .unwrap_or_else(|| panic!("embedded built-in theme has no [semantic]"));

    let required = |value: Option<&String>, token: &str| {
        value
            .and_then(|value| parse_hex(value))
            .unwrap_or_else(|| panic!("embedded built-in theme has no valid `{token}`"))
    };

    Palette {
        is_dark,
        app: required(surface.app.as_ref(), "surface.app"),
        sidebar: required(surface.sidebar.as_ref(), "surface.sidebar"),
        canvas: required(surface.canvas.as_ref(), "surface.canvas"),
        workspace: required(surface.workspace.as_ref(), "surface.workspace"),
        pane_l0_inactive: required(surface.pane_l0_inactive.as_ref(), "surface.pane_l0_inactive"),
        pane_l0_active: required(surface.pane_l0_active.as_ref(), "surface.pane_l0_active"),
        pane_l0_bar: required(surface.pane_l0_bar.as_ref(), "surface.pane_l0_bar"),
        pane_l0_bar_active: required(
            surface.pane_l0_bar_active.as_ref(),
            "surface.pane_l0_bar_active",
        ),
        pane_l1_inactive: required(
            surface.pane_l1_inactive.as_ref(),
            "surface.pane_l1_inactive",
        ),
        pane_l1_active: required(surface.pane_l1_active.as_ref(), "surface.pane_l1_active"),
        pane_l2_inactive: required(
            surface.pane_l2_inactive.as_ref(),
            "surface.pane_l2_inactive",
        ),
        pane_l2_active: required(surface.pane_l2_active.as_ref(), "surface.pane_l2_active"),
        elevated: required(surface.elevated.as_ref(), "surface.elevated"),
        node: required(surface.node.as_ref(), "surface.node"),
        hover: required(surface.hover.as_ref(), "surface.hover"),
        pressed: required(surface.pressed.as_ref(), "surface.pressed"),
        popover: required(surface.popover.as_ref(), "surface.popover"),
        modal: required(surface.modal.as_ref(), "surface.modal"),
        scrim: required(surface.scrim.as_ref(), "surface.scrim"),
        lightbox: required(surface.lightbox.as_ref(), "surface.lightbox"),
        border_subtle: required(border.subtle.as_ref(), "border.subtle"),
        border_default: required(border.default.as_ref(), "border.default"),
        border_pane_inactive: required(
            border.pane_inactive.as_ref(),
            "border.pane_inactive",
        ),
        border_pane_active: required(border.pane_active.as_ref(), "border.pane_active"),
        border_strong: required(border.strong.as_ref(), "border.strong"),
        border_connection: required(border.connection.as_ref(), "border.connection"),
        border_selected: required(border.selected.as_ref(), "border.selected"),
        border_grid: required(border.grid.as_ref(), "border.grid"),
        border_grid_major: required(border.grid_major.as_ref(), "border.grid_major"),
        border_focus: required(border.focus.as_ref(), "border.focus"),
        text_primary: required(text.primary.as_ref(), "text.primary"),
        text_secondary: required(text.secondary.as_ref(), "text.secondary"),
        text_muted: required(text.muted.as_ref(), "text.muted"),
        text_disabled: required(text.disabled.as_ref(), "text.disabled"),
        accent_base: required(accent.base.as_ref(), "accent.base"),
        accent_hover: required(accent.hover.as_ref(), "accent.hover"),
        accent_action: required(accent.action.as_ref(), "accent.action"),
        accent_action_hover: required(accent.action_hover.as_ref(), "accent.action_hover"),
        accent_action_pressed: required(
            accent.action_pressed.as_ref(),
            "accent.action_pressed",
        ),
        accent_action_foreground: required(
            accent.action_foreground.as_ref(),
            "accent.action_foreground",
        ),
        success: required(semantic.success.as_ref(), "semantic.success"),
        warning: required(semantic.warning.as_ref(), "semantic.warning"),
        error: required(semantic.error.as_ref(), "semantic.error"),
        info: required(semantic.info.as_ref(), "semantic.info"),
        collaboration: required(semantic.collaboration.as_ref(), "semantic.collaboration"),
    }
}

/// The themes Duplex ships. `Duplex` is the dark default; the other two are light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltInTheme {
    Duplex,
    ZenInspired,
    Chalk,
}

impl BuiltInTheme {
    pub const ALL: [BuiltInTheme; 3] = [
        BuiltInTheme::Duplex,
        BuiltInTheme::ZenInspired,
        BuiltInTheme::Chalk,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Duplex => "duplex",
            Self::ZenInspired => "zen-inspired",
            Self::Chalk => "chalk",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Duplex => "Duplex",
            Self::ZenInspired => "Zen Inspired",
            Self::Chalk => "Chalk",
        }
    }

    /// Case-insensitive, and also accepts the aliases `"default"` and `"zen"`.
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "duplex" | "default" => Some(Self::Duplex),
            "zen-inspired" | "zen" => Some(Self::ZenInspired),
            "chalk" => Some(Self::Chalk),
            _ => None,
        }
    }

    /// The palette parsed from the theme's embedded TOML file, cached so every built-in
    /// theme is parsed exactly once. The TOML files are the single source of truth.
    pub fn palette(self) -> Palette {
        match self {
            Self::Duplex => DUPLEX_PALETTE.get_or_init(|| builtin_palette(DUPLEX_TOML)).clone(),
            Self::ZenInspired => {
                ZEN_INSPIRED_PALETTE
                    .get_or_init(|| builtin_palette(ZEN_INSPIRED_TOML))
                    .clone()
            }
            Self::Chalk => CHALK_PALETTE.get_or_init(|| builtin_palette(CHALK_TOML)).clone(),
        }
    }
}

thread_local! {
    static ACTIVE_PALETTE: std::cell::Cell<Palette> =
        std::cell::Cell::new(BuiltInTheme::Duplex.palette());
}

/// The palette every accessor in `tokens.rs` reads. [`crate::design::apply_theme`] sets it.
pub fn active_palette() -> Palette {
    ACTIVE_PALETTE.with(|palette| palette.get())
}

pub fn set_active_palette(palette: Palette) {
    ACTIVE_PALETTE.with(|active| active.set(palette));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(value: u32) -> Rgba {
        Rgba {
            r: ((value >> 16) & 0xff) as f32 / 255.,
            g: ((value >> 8) & 0xff) as f32 / 255.,
            b: (value & 0xff) as f32 / 255.,
            a: 1.,
        }
    }

    fn rgba_alpha(value: u32, alpha: u32) -> Rgba {
        Rgba {
            r: ((value >> 16) & 0xff) as f32 / 255.,
            g: ((value >> 8) & 0xff) as f32 / 255.,
            b: (value & 0xff) as f32 / 255.,
            a: alpha as f32 / 255.,
        }
    }

    #[test]
    fn embedded_theme_files_parse_cleanly() {
        let duplex = BuiltInTheme::Duplex.palette();
        assert!(duplex.is_dark);
        assert_eq!(duplex.app, rgba(0x000000));
        assert_eq!(duplex.pane_l2_active, rgba(0x141414));
        assert_eq!(duplex.border_grid_major, rgba(0x2c2c2c));
        assert_eq!(duplex.text_disabled, rgba(0x707070));
        assert_eq!(duplex.accent_action_foreground, rgba(0xe8e8e8));
        assert_eq!(duplex.collaboration, rgba(0x80bdc4));
        // The alpha hex values carry the old `fade(...)` alphas: 0.62 -> 0x9e, 0.90 -> 0xe6.
        assert_eq!(duplex.scrim, rgba_alpha(0x000000, 0x9e));
        assert_eq!(duplex.lightbox, rgba_alpha(0x000000, 0xe6));

        let zen = BuiltInTheme::ZenInspired.palette();
        assert!(!zen.is_dark);
        assert_eq!(zen.app, rgba(0xdfd9cb));
        assert_eq!(zen.text_primary, rgba(0x1e1e1e));
        assert_eq!(zen.border_focus, rgba(0x2e2e2e));
        assert_eq!(zen.accent_action_pressed, rgba(0x1f1f1f));
        assert_eq!(zen.warning, rgba(0x85580f));
        // 0.42 -> 0x6b, 0.86 -> 0xdb.
        assert_eq!(zen.scrim, rgba_alpha(0x1e1e1e, 0x6b));
        assert_eq!(zen.lightbox, rgba_alpha(0x1e1e1e, 0xdb));

        let chalk = BuiltInTheme::Chalk.palette();
        assert!(!chalk.is_dark);
        assert_eq!(chalk.app, rgba(0xe4eaf2));
        assert_eq!(chalk.elevated, rgba(0xffffff));
        assert_eq!(chalk.text_secondary, rgba(0x343c4a));
        assert_eq!(chalk.border_selected, rgba(0x637083));
        assert_eq!(chalk.info, rgba(0x1f5c99));
        assert_eq!(chalk.scrim, rgba_alpha(0x060a12, 0x6b));
        assert_eq!(chalk.lightbox, rgba_alpha(0x060a12, 0xdb));

        // Cached: every built-in is parsed once and hands back the same palette.
        for theme in BuiltInTheme::ALL {
            assert_eq!(theme.palette(), theme.palette());
        }
    }

    #[test]
    fn built_in_ids_round_trip_case_insensitively_with_aliases() {
        for theme in BuiltInTheme::ALL {
            assert_eq!(BuiltInTheme::from_id(theme.id()), Some(theme));
            assert_eq!(BuiltInTheme::from_id(&theme.id().to_uppercase()), Some(theme));
            assert_eq!(BuiltInTheme::from_id(&format!("  {}  ", theme.id())), Some(theme));
        }
        assert_eq!(BuiltInTheme::from_id("default"), Some(BuiltInTheme::Duplex));
        assert_eq!(BuiltInTheme::from_id("DEFAULT"), Some(BuiltInTheme::Duplex));
        assert_eq!(BuiltInTheme::from_id("zen"), Some(BuiltInTheme::ZenInspired));
        assert_eq!(BuiltInTheme::from_id("ZEN"), Some(BuiltInTheme::ZenInspired));
        assert_eq!(BuiltInTheme::from_id("nope"), None);
        assert_eq!(BuiltInTheme::ALL.len(), 3);
    }
}