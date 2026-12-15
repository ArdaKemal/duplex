use super::tokens::*;
use gpui::{App, SharedString, px};
use gpui_component::{Theme, ThemeMode};
use std::sync::Arc;

/// Windows 11 ships the variable system font only under its optical-size names. GPUI matches
/// exact family names, so "Segoe UI Variable" alone silently falls through to another font.
const UI_FONTS: [&str; 3] = ["Segoe UI Variable Text", "Segoe UI", ".SystemUIFont"];
const MONO_FONTS: [&str; 3] = ["Cascadia Mono", "Consolas", "Menlo"];

fn first_installed(wanted: &[&'static str], installed: &[String]) -> Option<SharedString> {
    wanted
        .iter()
        .find(|name| name.starts_with('.') || installed.iter().any(|f| f == *name))
        .map(|name| SharedString::new_static(name))
}

fn resolve_font(
    chosen: Option<&str>,
    defaults: &[&'static str],
    installed: &[String],
) -> Option<SharedString> {
    if let Some(name) = chosen.map(str::trim).filter(|s| !s.is_empty())
        && (name.starts_with('.') || installed.iter().any(|f| f == name))
    {
        return Some(SharedString::from(name.to_owned()));
    }
    first_installed(defaults, installed)
}

pub fn default_ui_font(installed: &[String]) -> Option<SharedString> {
    first_installed(&UI_FONTS, installed)
}

pub fn default_mono_font(installed: &[String]) -> Option<SharedString> {
    first_installed(&MONO_FONTS, installed)
}

/// Applies the selected UI and monospace fonts (or system defaults when `None`).
pub fn apply_fonts(ui_font: Option<&str>, mono_font: Option<&str>, cx: &mut App) {
    let installed = cx.text_system().all_font_names();
    Theme::update(cx, |theme| {
        if let Some(font) = resolve_font(ui_font, &UI_FONTS, &installed) {
            theme.font_family = font;
        }
        if let Some(font) = resolve_font(mono_font, &MONO_FONTS, &installed) {
            theme.mono_font_family = font;
        }
    });
}

/// Projects the Duplex tokens onto gpui-component, which draws inputs, dialogs, menus,
/// tooltips and scrollbars.
pub fn apply_theme(ui_font: Option<&str>, mono_font: Option<&str>, cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let installed = cx.text_system().all_font_names();
    Theme::update(cx, |theme| {
        if let Some(font) = resolve_font(ui_font, &UI_FONTS, &installed) {
            theme.font_family = font;
        }
        if let Some(font) = resolve_font(mono_font, &MONO_FONTS, &installed) {
            theme.mono_font_family = font;
        }
        theme.radius = radius::POPOVER;
        theme.radius_lg = radius::MODAL;
        theme.mono_font_size = px(13.);

        // Opaque, because long lines scroll underneath it.
        Arc::make_mut(&mut theme.highlight_theme)
            .style
            .editor_gutter_background = Some(surface::CANVAS.into());

        let c = &mut theme.colors;
        c.background = surface::MODAL.into();
        c.foreground = text::PRIMARY.into();
        c.border = border::DEFAULT.into();
        c.input = border::STRONG.into();
        c.popover = surface::POPOVER.into();
        c.popover_foreground = text::PRIMARY.into();
        c.primary = accent::ACTION.into();
        c.primary_hover = accent::ACTION_HOVER.into();
        c.primary_active = accent::ACTION_PRESSED.into();
        c.primary_foreground = text::PRIMARY.into();
        c.secondary = surface::NODE.into();
        c.secondary_hover = surface::HOVER.into();
        c.secondary_active = surface::PRESSED.into();
        c.secondary_foreground = text::PRIMARY.into();
        c.accent = surface::PRESSED.into();
        c.accent_foreground = text::PRIMARY.into();
        c.muted = surface::ELEVATED.into();
        c.muted_foreground = text::MUTED.into();
        c.danger = semantic::ERROR.into();
        // Inputs draw this as a border plus a soft halo, so it starts below full strength.
        c.ring = border::CONNECTION_ACTIVE.into();
        c.caret = accent::BASE.into();
        c.selection = accent::TEXT_SELECTION.into();
        c.overlay = surface::SCRIM.into();
        c.scrollbar = wash::NONE.into();
        c.scrollbar_thumb = wash::STRONG.into();
        c.scrollbar_thumb_hover = fade(text::PRIMARY, 0.24).into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_first_installed_font_and_never_an_unlisted_one() {
        let win11 = ["IBM Plex Sans", "Segoe UI", "Segoe UI Variable Text"].map(String::from);
        let win10 = ["IBM Plex Sans", "Segoe UI"].map(String::from);
        assert_eq!(
            first_installed(&UI_FONTS, &win11).unwrap(),
            "Segoe UI Variable Text"
        );
        assert_eq!(first_installed(&UI_FONTS, &win10).unwrap(), "Segoe UI");
        assert_eq!(first_installed(&UI_FONTS, &[]).unwrap(), ".SystemUIFont");
        assert_eq!(first_installed(&MONO_FONTS, &win10), None);
    }

    #[test]
    fn custom_font_overrides_default_only_when_installed() {
        let installed = ["IBM Plex Sans", "JetBrains Mono", "Segoe UI"].map(String::from);
        assert_eq!(
            resolve_font(Some("IBM Plex Sans"), &UI_FONTS, &installed).unwrap(),
            "IBM Plex Sans"
        );
        assert_eq!(
            resolve_font(Some("Missing Font"), &UI_FONTS, &installed).unwrap(),
            "Segoe UI"
        );
        assert_eq!(
            resolve_font(None, &UI_FONTS, &installed).unwrap(),
            "Segoe UI"
        );
        assert_eq!(
            resolve_font(Some("JetBrains Mono"), &MONO_FONTS, &installed).unwrap(),
            "JetBrains Mono"
        );
    }
}
