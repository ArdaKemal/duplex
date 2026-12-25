use super::*;
use gpui::{App, SharedString, px};
use gpui_base::Spring;
use gpui_component::{Theme, ThemeMode};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Platform default UI and monospace font stacks.
/// On Windows 11, the variable system font is registered under its optical-size name
/// ("Segoe UI Variable Text"); on macOS, `.SystemUIFont` is CoreText's virtual system UI font.
#[cfg(target_os = "windows")]
const UI_FONTS: &[&str] = &["Segoe UI Variable Text", "Segoe UI"];
#[cfg(target_os = "macos")]
const UI_FONTS: &[&str] = &[".SystemUIFont", "SF Pro Text", "Helvetica Neue"];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const UI_FONTS: &[&str] = &["Inter", "Noto Sans", "Ubuntu", "DejaVu Sans"];

#[cfg(target_os = "windows")]
const MONO_FONTS: &[&str] = &["Cascadia Mono", "Consolas"];
#[cfg(target_os = "macos")]
const MONO_FONTS: &[&str] = &["SF Mono", "Menlo", "Monaco"];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const MONO_FONTS: &[&str] = &[
    "JetBrains Mono",
    "Cascadia Mono",
    "Ubuntu Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
];

fn is_available(name: &str, installed: &[String]) -> bool {
    (cfg!(target_os = "macos") && name.starts_with('.')) || installed.iter().any(|f| f == name)
}

fn first_installed(wanted: &[&'static str], installed: &[String]) -> Option<SharedString> {
    wanted
        .iter()
        .find(|name| is_available(name, installed))
        .map(|name| SharedString::new_static(name))
}

fn resolve_font(
    chosen: Option<&str>,
    defaults: &[&'static str],
    installed: &[String],
) -> Option<SharedString> {
    if let Some(name) = chosen.map(str::trim).filter(|s| !s.is_empty())
        && is_available(name, installed)
    {
        return Some(SharedString::from(name.to_owned()));
    }
    first_installed(defaults, installed)
}

pub fn default_ui_font(installed: &[String]) -> Option<SharedString> {
    first_installed(UI_FONTS, installed)
}

pub fn default_mono_font(installed: &[String]) -> Option<SharedString> {
    first_installed(MONO_FONTS, installed)
}

/// Applies the selected UI and monospace fonts (or system defaults when `None`).
pub fn apply_fonts(ui_font: Option<&str>, mono_font: Option<&str>, cx: &mut App) {
    let installed = cx.text_system().all_font_names();
    Theme::update(cx, |theme| {
        if let Some(font) = resolve_font(ui_font, UI_FONTS, &installed) {
            theme.font_family = font;
        }
        if let Some(font) = resolve_font(mono_font, MONO_FONTS, &installed) {
            theme.mono_font_family = font;
        }
    });
}

/// One selectable theme: a built-in palette, or a custom file under `<data_dir>/themes/`.
#[derive(Clone, Debug)]
pub struct ThemeInfo {
    pub id: String,
    pub name: String,
    pub palette: Palette,
    pub is_custom: bool,
}

pub fn themes_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("themes")
}

fn built_in_themes() -> Vec<ThemeInfo> {
    BuiltInTheme::ALL
        .iter()
        .map(|theme| ThemeInfo {
            id: theme.id().to_owned(),
            name: theme.label().to_owned(),
            palette: theme.palette(),
            is_custom: false,
        })
        .collect()
}

/// The built-in themes first, then every valid custom `themes/*.toml` under `data_dir`,
/// sorted by name. Missing directories and invalid files are skipped, never fatal.
pub fn available_themes(data_dir: &Path) -> Vec<ThemeInfo> {
    let mut themes = built_in_themes();
    let Ok(entries) = std::fs::read_dir(themes_dir(data_dir)) else {
        return themes;
    };
    let mut custom = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml") || !path.is_file() {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned)
        else {
            continue;
        };
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(info) = load_custom_theme(&raw, &stem) {
            custom.push(info);
        }
    }
    custom.sort_by(|a, b| a.name.cmp(&b.name));
    themes.extend(custom);
    themes
}

/// Matches `theme_id` case-insensitively against [`available_themes`], also accepting the
/// built-in aliases `"default"` and `"zen"`. Falls back to Duplex for `None`, unknown ids
/// and missing directories.
pub fn resolve_theme(theme_id: Option<&str>, data_dir: &Path) -> ThemeInfo {
    if let Some(id) = theme_id.map(str::trim).filter(|id| !id.is_empty()) {
        if let Some(built_in) = BuiltInTheme::from_id(id) {
            return ThemeInfo {
                id: built_in.id().to_owned(),
                name: built_in.label().to_owned(),
                palette: built_in.palette(),
                is_custom: false,
            };
        }
        if let Some(theme) = available_themes(data_dir)
            .into_iter()
            .find(|theme| theme.id.eq_ignore_ascii_case(id))
        {
            return theme;
        }
    }
    ThemeInfo {
        id: BuiltInTheme::Duplex.id().to_owned(),
        name: BuiltInTheme::Duplex.label().to_owned(),
        palette: BuiltInTheme::Duplex.palette(),
        is_custom: false,
    }
}

fn custom_theme_id(stem: &str) -> String {
    format!("custom:{stem}")
}

/// Parses one `themes/*.toml` file through the shared [`ThemeFile`] schema. The id is
/// `custom:<file_stem>`; `name` defaults to the stem; `base` picks the palette every
/// unspecified color inherits; `mode` overrides the base palette's dark/light flag.
/// Invalid files yield `None` instead of panicking.
fn load_custom_theme(raw: &str, stem: &str) -> Option<ThemeInfo> {
    let file: ThemeFile = toml::from_str(raw).ok()?;

    let name = file
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| stem.to_owned());

    let base = BuiltInTheme::from_id(file.base.as_deref().unwrap_or("duplex"))
        .unwrap_or(BuiltInTheme::Duplex)
        .palette();

    let mut palette = file.apply(base);
    if let Some(kind) = file.mode.as_deref().and_then(ThemeModeKind::from_id) {
        palette.is_dark = kind.is_dark();
    }

    Some(ThemeInfo {
        id: custom_theme_id(stem),
        name,
        palette,
        is_custom: true,
    })
}

/// Applies the resolved theme: swaps the active palette, switches the component mode to
/// match, and projects the palette tokens onto gpui-component, which draws inputs, dialogs,
/// menus, tooltips and scrollbars. Unknown `theme_id` falls back to Duplex.
pub fn apply_theme(
    theme_id: Option<&str>,
    data_dir: &Path,
    ui_font: Option<&str>,
    mono_font: Option<&str>,
    cx: &mut App,
) {
    let info = resolve_theme(theme_id, data_dir);
    set_active_palette(info.palette);
    Theme::change(
        if info.palette.is_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    let installed = cx.text_system().all_font_names();
    Theme::update(cx, |theme| {
        if let Some(font) = resolve_font(ui_font, UI_FONTS, &installed) {
            theme.font_family = font;
        }
        if let Some(font) = resolve_font(mono_font, MONO_FONTS, &installed) {
            theme.mono_font_family = font;
        }
        theme.radius = radius::POPOVER;
        theme.radius_lg = radius::MODAL;
        theme.mono_font_size = px(13.);
        // Switches and sliders move like our own selections. By default sliders take 180 ms,
        // and switches 280 ms with a small bounce.
        theme.motion.duration_fast = motion::HOVER;
        theme.motion.spring_control = Spring::new(motion::SELECT);
        theme.motion.spring_move = Spring::new(motion::SELECT).with_epsilon(0.1);

        // Opaque, because long lines scroll underneath it.
        Arc::make_mut(&mut theme.highlight_theme)
            .style
            .editor_gutter_background = Some(surface::canvas().into());

        let c = &mut theme.colors;
        c.background = surface::modal().into();
        c.foreground = text::primary().into();
        c.border = border::default().into();
        c.input = border::strong().into();
        c.popover = surface::popover().into();
        c.popover_foreground = text::primary().into();
        c.list = surface::popover().into();
        c.list_hover = surface::hover().into();
        c.list_active = surface::pressed().into();
        c.list_active_border = border::default().into();
        c.primary = accent::action().into();
        c.primary_hover = accent::action_hover().into();
        c.primary_active = accent::action_pressed().into();
        c.primary_foreground = accent::action_foreground().into();
        c.secondary = surface::node().into();
        c.secondary_hover = surface::hover().into();
        c.secondary_active = surface::pressed().into();
        c.secondary_foreground = text::primary().into();
        c.accent = surface::pressed().into();
        c.accent_foreground = text::primary().into();
        c.muted = surface::elevated().into();
        c.muted_foreground = text::muted().into();
        c.danger = semantic::error().into();
        // Inputs draw this as a border plus a soft halo, so it starts below full strength.
        c.ring = border::connection_active().into();
        c.caret = accent::base().into();
        c.selection = accent::text_selection().into();
        c.overlay = surface::scrim().into();
        c.scrollbar = wash::none().into();
        c.scrollbar_thumb = wash::strong().into();
        c.scrollbar_thumb_hover = fade(text::primary(), 0.24).into();
        c.switch = border::strong().into();
        c.switch_thumb = accent::action_foreground().into();
        c.slider_bar = accent::base().into();
        c.slider_thumb = accent::action_foreground().into();
        c.progress_bar = semantic::info().into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Rgba, TestAppContext};

    fn hex(value: u32) -> Rgba {
        Rgba {
            r: ((value >> 16) & 0xff) as f32 / 255.,
            g: ((value >> 8) & 0xff) as f32 / 255.,
            b: (value & 0xff) as f32 / 255.,
            a: 1.,
        }
    }

    #[test]
    fn picks_the_first_installed_font_and_never_an_unlisted_one() {
        let candidates = ["Preferred Sans", "Fallback Sans"];
        let both = ["Other", "Fallback Sans", "Preferred Sans"].map(String::from);
        let fallback_only = ["Other", "Fallback Sans"].map(String::from);
        assert_eq!(
            first_installed(&candidates, &both).unwrap(),
            "Preferred Sans"
        );
        assert_eq!(
            first_installed(&candidates, &fallback_only).unwrap(),
            "Fallback Sans"
        );
        assert_eq!(first_installed(&candidates, &[]), None);
    }

    #[gpui::test]
    fn library_widgets_move_like_ours_in_every_theme(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            for theme in ["duplex", "chalk", "duplex"] {
                apply_theme(Some(theme), Path::new(""), None, None, cx);
                let motion = Theme::global(cx).motion_tokens();
                assert_eq!(motion.duration_fast, motion::HOVER);
                // Critically damped, so nothing bounces.
                // `Spring` can only be compared by how it prints.
                let ours = |epsilon| {
                    format!("{:?}", Spring::new(motion::SELECT).with_epsilon(epsilon))
                };
                for spring in [motion.spring_move, motion.spring_control] {
                    assert_eq!(format!("{spring:?}"), ours(spring.epsilon()));
                }
            }
        });
    }

    #[test]
    fn custom_font_overrides_default_only_when_installed() {
        let ui = ["Fallback Sans"];
        let mono = ["Fallback Mono"];
        let installed = ["IBM Plex Sans", "JetBrains Mono", "Fallback Sans"].map(String::from);
        assert_eq!(
            resolve_font(Some("IBM Plex Sans"), &ui, &installed).unwrap(),
            "IBM Plex Sans"
        );
        assert_eq!(
            resolve_font(Some("Missing Font"), &ui, &installed).unwrap(),
            "Fallback Sans"
        );
        assert_eq!(
            resolve_font(None, &ui, &installed).unwrap(),
            "Fallback Sans"
        );
        assert_eq!(
            resolve_font(Some("JetBrains Mono"), &mono, &installed).unwrap(),
            "JetBrains Mono"
        );
    }

    #[test]
    fn custom_themes_inherit_every_unspecified_color_from_their_base() {
        let raw = r###"
            name = "Night Glass"
            base = "duplex"
            mode = "dark"

            [surface]
            app = "#101418"
            sidebar = "#161c24"

            [text]
            primary = "#f2f5f9"

            [accent]
            base = "#7fb4e3"

            [semantic]
            success = "#3fae7a"
        "###;
        let info = load_custom_theme(raw, "night-glass").unwrap();
        assert_eq!(info.id, "custom:night-glass");
        assert_eq!(info.name, "Night Glass");
        assert!(info.is_custom);

        let palette = info.palette;
        assert!(palette.is_dark);
        assert_eq!(palette.app, hex(0x101418));
        assert_eq!(palette.sidebar, hex(0x161c24));
        assert_eq!(palette.text_primary, hex(0xf2f5f9));
        assert_eq!(palette.accent_base, hex(0x7fb4e3));
        assert_eq!(palette.success, hex(0x3fae7a));

        let base = BuiltInTheme::Duplex.palette();
        assert_eq!(palette.canvas, base.canvas);
        assert_eq!(palette.modal, base.modal);
        assert_eq!(palette.node, base.node);
        assert_eq!(palette.text_disabled, base.text_disabled);
        assert_eq!(palette.accent_hover, base.accent_hover);
        assert_eq!(palette.border_focus, base.border_focus);
        assert_eq!(palette.pane_l2_active, base.pane_l2_active);
        assert_eq!(palette.border_grid_major, base.border_grid_major);
    }

    #[test]
    fn custom_themes_accept_light_bases_mode_overrides_and_8_digit_hex() {
        let raw = r###"
            base = "zen-inspired"
            mode = "dark"

            [surface]
            app = "#000000"
            hover = "#24242480"
        "###;
        let info = load_custom_theme(raw, "flip").unwrap();
        // The explicit mode wins over the base palette's mode.
        assert!(info.palette.is_dark);
        assert_eq!(info.palette.app, hex(0x000000));
        // Everything unspecified still comes from the warm Zen base.
        assert_eq!(info.palette.sidebar, BuiltInTheme::ZenInspired.palette().sidebar);
        assert_eq!(info.palette.text_primary, BuiltInTheme::ZenInspired.palette().text_primary);
        // 8-digit hex carries alpha.
        let hover = info.palette.hover;
        assert_eq!(hover.r, 0x24 as f32 / 255.);
        assert_eq!(hover.a, 0x80 as f32 / 255.);

        // An unknown mode keeps the base palette's flag.
        let raw = r###"base = "chalk"
mode = "bogus""###;
        let info = load_custom_theme(raw, "keep").unwrap();
        assert!(!info.palette.is_dark);
        assert_eq!(info.palette.app, BuiltInTheme::Chalk.palette().app);

        // An unknown base falls back to Duplex.
        let raw = r###"base = "no-such-theme""###;
        let info = load_custom_theme(raw, "fb").unwrap();
        assert_eq!(info.palette.app, BuiltInTheme::Duplex.palette().app);
        assert_eq!(info.name, "fb");
    }

    #[test]
    fn invalid_hex_and_malformed_files_never_panic() {
        // Wrong lengths and non-hex digits are ignored, the base value survives.
        let raw = r###"
            [surface]
            app = "#12345"
            sidebar = "0c0c0c"
            canvas = "#gggggg"
            workspace = "#1111111"
        "###;
        let info = load_custom_theme(raw, "broken").unwrap();
        let base = BuiltInTheme::Duplex.palette();
        assert_eq!(info.palette.app, base.app);
        assert_eq!(info.palette.sidebar, base.sidebar);
        assert_eq!(info.palette.canvas, base.canvas);
        assert_eq!(info.palette.workspace, base.workspace);
        assert_eq!(info.palette.elevated, base.elevated);

        assert!(load_custom_theme("not toml at all", "x").is_none());
        assert!(load_custom_theme("[1, 2, 3]", "x").is_none());
        // An unknown key is skipped; the theme still loads with the base palette.
        let info = load_custom_theme(r###"colors = "nope""###, "x").unwrap();
        assert_eq!(info.palette.app, BuiltInTheme::Duplex.palette().app);
    }

    #[test]
    fn available_themes_lists_builtins_first_then_custom_themes_by_name() {
        let dir = tempfile::tempdir().unwrap();
        // No themes directory yet: built-ins only.
        let themes = available_themes(dir.path());
        assert_eq!(themes.len(), 3);
        assert_eq!(themes[0].id, "duplex");
        assert_eq!(themes[1].id, "zen-inspired");
        assert_eq!(themes[2].id, "chalk");
        assert!(themes.iter().all(|theme| !theme.is_custom));

        let themes_dir = dir.path().join("themes");
        std::fs::create_dir(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("zephyr.toml"),
            r###"name = "Zephyr"

[surface]
app = "#020202"
"###,
        )
        .unwrap();
        std::fs::write(
            themes_dir.join("alpha.toml"),
            r###"name = "Alpha"

[surface]
app = "#030303"
"###,
        )
        .unwrap();
        std::fs::write(themes_dir.join("broken.toml"), "this is not toml").unwrap();
        std::fs::write(themes_dir.join("readme.txt"), "not a theme").unwrap();

        let themes = available_themes(dir.path());
        assert_eq!(themes.len(), 5);
        assert_eq!(themes[3].id, "custom:alpha");
        assert_eq!(themes[3].name, "Alpha");
        assert_eq!(themes[3].palette.app, hex(0x030303));
        assert_eq!(themes[4].id, "custom:zephyr");
        assert_eq!(themes[4].name, "Zephyr");
        assert!(themes[3].is_custom && themes[4].is_custom);
    }

    #[test]
    fn resolve_theme_matches_case_insensitively_and_falls_back_to_duplex() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("themes")).unwrap();
        std::fs::write(
            dir.path().join("themes").join("custom.toml"),
            r###"name = "Custom"

[surface]
app = "#050505"
"###,
        )
        .unwrap();

        let fallback = resolve_theme(None, dir.path());
        assert_eq!(fallback.id, "duplex");
        assert_eq!(fallback.name, "Duplex");
        assert!(fallback.palette.is_dark);
        assert!(!fallback.is_custom);

        assert_eq!(resolve_theme(Some("zen"), dir.path()).id, "zen-inspired");
        assert_eq!(resolve_theme(Some("DEFAULT"), dir.path()).id, "duplex");
        assert_eq!(resolve_theme(Some("Chalk"), dir.path()).id, "chalk");
        assert_eq!(resolve_theme(Some("custom:custom"), dir.path()).id, "custom:custom");
        assert_eq!(resolve_theme(Some("CUSTOM:custom"), dir.path()).id, "custom:custom");
        assert_eq!(resolve_theme(Some("missing"), dir.path()).id, "duplex");
        // A missing directory still resolves to Duplex.
        assert_eq!(
            resolve_theme(Some("duplex"), Path::new("/nonexistent")).id,
            "duplex"
        );
    }

    #[gpui::test]
    fn apply_theme_switches_the_palette_and_the_component_mode(app: &mut TestAppContext) {
        app.update(|cx| {
            gpui_component::init(cx);
            apply_theme(Some("zen-inspired"), Path::new("/nonexistent"), None, None, cx);
            assert!(!active_palette().is_dark);
            assert_eq!(
                active_palette().sidebar,
                BuiltInTheme::ZenInspired.palette().sidebar
            );
            assert_eq!(Theme::global(cx).mode, ThemeMode::Light);
        });
        app.update(|cx| {
            apply_theme(Some("duplex"), Path::new("/nonexistent"), None, None, cx);
            assert!(active_palette().is_dark);
            assert_eq!(Theme::global(cx).mode, ThemeMode::Dark);
        });
    }
}