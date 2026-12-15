//! Local application settings (fonts, relay URL) and the settings popup dialog.

use super::*;
use crate::design::*;
use gpui_component::{
    IndexPath, WindowExt,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const SETTINGS_FILE: &str = "settings.json";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppSettings {
    pub ui_font: Option<String>,
    pub mono_font: Option<String>,
}

impl AppSettings {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(SETTINGS_FILE);
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&raw)
    }

    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let value = serde_json::json!({
            "ui_font": self.ui_font,
            "mono_font": self.mono_font,
        });
        let data = serde_json::to_vec_pretty(&value)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let tmp = dir.join(format!("{SETTINGS_FILE}.tmp"));
        fs::write(&tmp, data)?;
        fs::rename(&tmp, dir.join(SETTINGS_FILE))
    }

    fn parse(raw: &str) -> Self {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Self::default();
        };
        let read_str = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };
        Self {
            ui_font: read_str("ui_font"),
            mono_font: read_str("mono_font"),
        }
    }
}

#[derive(Clone)]
pub struct FontOption {
    title: SharedString,
    value: Option<String>,
}

impl SelectItem for FontOption {
    type Value = Option<String>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

pub struct SettingsModal {
    _ui_font: Entity<SelectState<SearchableVec<FontOption>>>,
    _mono_font: Entity<SelectState<SearchableVec<FontOption>>>,
    pub relay: Entity<InputState>,
    pub error: Option<String>,
    _subs: Vec<Subscription>,
}

fn font_options(default_name: Option<SharedString>, installed: &[String]) -> Vec<FontOption> {
    let default_title = match default_name {
        Some(name) => format!("System default ({name})").into(),
        None => SharedString::new_static("System default"),
    };
    let mut names: Vec<String> = installed
        .iter()
        .filter(|n| !n.starts_with('.'))
        .cloned()
        .collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    names.dedup();

    let mut items = Vec::with_capacity(names.len() + 1);
    items.push(FontOption {
        title: default_title,
        value: None,
    });
    for name in names {
        items.push(FontOption {
            title: SharedString::from(name.clone()),
            value: Some(name),
        });
    }
    items
}

fn selected_font_index(items: &[FontOption], current: Option<&str>) -> IndexPath {
    let row = current
        .and_then(|target| items.iter().position(|item| item.value.as_deref() == Some(target)))
        .unwrap_or(0);
    IndexPath::default().row(row)
}

impl View {
    pub(super) fn open_settings(
        &mut self,
        focus_relay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_some() {
            return;
        }
        let installed = cx.text_system().all_font_names();
        let ui_items = font_options(default_ui_font(&installed), &installed);
        let ui_index = selected_font_index(&ui_items, self.app_settings.ui_font.as_deref());
        let mono_items = font_options(default_mono_font(&installed), &installed);
        let mono_index = selected_font_index(&mono_items, self.app_settings.mono_font.as_deref());

        let ui_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(ui_items), Some(ui_index), window, cx)
                .searchable(true)
        });
        let mono_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(mono_items), Some(mono_index), window, cx)
                .searchable(true)
        });

        let current_relay = self.changes.relay_url();
        let relay = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("relay.example.com:47840");
            s.set_value(current_relay, window, cx);
            s
        });

        let s_ui = cx.subscribe_in(&ui_select, window, |this, _, event, _w, cx| {
            if let SelectEvent::Confirm(Some(chosen)) = event {
                this.set_ui_font(chosen.clone(), cx);
            }
        });
        let s_mono = cx.subscribe_in(&mono_select, window, |this, _, event, _w, cx| {
            if let SelectEvent::Confirm(Some(chosen)) = event {
                this.set_mono_font(chosen.clone(), cx);
            }
        });
        let s_relay = cx.subscribe_in(&relay, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_settings_relay(window, cx, false);
            }
        });

        let owner = cx.weak_entity();
        let ui_field = ui_select.clone();
        let mono_field = mono_select.clone();
        let relay_field = relay.clone();

        window.open_dialog(cx, move |dialog, _, cx| {
            let (err, relay_url, relay_connected) = owner
                .upgrade()
                .map(|v| {
                    let view = v.read(cx);
                    (
                        view.settings.as_ref().and_then(|s| s.error.clone()),
                        view.changes.relay_url(),
                        view.changes.relay_connected(),
                    )
                })
                .unwrap_or_default();

            let (dot_color, status_text, status_color) = if relay_url.is_empty() {
                (text::DISABLED, "Not set", text::MUTED)
            } else if relay_connected {
                (semantic::SUCCESS, "Connected", text::MUTED)
            } else {
                (semantic::WARNING, "Disconnected", semantic::WARNING)
            };

            let close_v = owner.clone();
            let done_v = owner.clone();
            let ok_v = owner.clone();

            dialog
                .w(px(440.))
                .title("Settings")
                .close_button(false)
                .on_ok(move |_, w, cx| {
                    let _ = ok_v.update(cx, |v, cx| v.save_settings_relay(w, cx, true));
                    false
                })
                .on_close(move |_, _, cx| {
                    let _ = close_v.update(cx, |v, _| v.settings = None);
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .pt_1()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(Type::Label)
                                        .text_color(text::SECONDARY)
                                        .child("UI font"),
                                )
                                .child(
                                    Select::new(&ui_field)
                                        .search_placeholder("Search fonts…")
                                        .menu_max_h(px(240.))
                                        .empty(|_, _| {
                                            div()
                                                .py_4()
                                                .flex()
                                                .justify_center()
                                                .type_style(Type::Meta)
                                                .text_color(text::MUTED)
                                                .child("No matching fonts")
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .type_style(Type::Label)
                                        .text_color(text::SECONDARY)
                                        .child("Monospace font"),
                                )
                                .child(
                                    Select::new(&mono_field)
                                        .search_placeholder("Search fonts…")
                                        .menu_max_h(px(240.))
                                        .empty(|_, _| {
                                            div()
                                                .py_4()
                                                .flex()
                                                .justify_center()
                                                .type_style(Type::Meta)
                                                .text_color(text::MUTED)
                                                .child("No matching fonts")
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .type_style(Type::Label)
                                                .text_color(text::SECONDARY)
                                                .child("Relay URL"),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .type_style(Type::Status)
                                                .text_color(status_color)
                                                .child(
                                                    div()
                                                        .size(px(6.))
                                                        .rounded_full()
                                                        .bg(dot_color),
                                                )
                                                .child(status_text),
                                        ),
                                )
                                .child(Input::new(&relay_field).rounded(radius::BUTTON)),
                        )
                        .when_some(err, |d, e| {
                            d.child(
                                div()
                                    .type_style(Type::Meta)
                                    .text_color(semantic::ERROR)
                                    .child(e),
                            )
                        }),
                )
                .footer(
                    line().justify_end().child(
                        button("done-settings", Paint::PRIMARY)
                            .on_click(move |_, w, cx| {
                                let _ =
                                    done_v.update(cx, |v, cx| v.save_settings_relay(w, cx, true));
                            })
                            .child("Done"),
                    ),
                )
        });

        if focus_relay {
            window.focus(&relay.focus_handle(cx), cx);
        }
        self.settings = Some(SettingsModal {
            _ui_font: ui_select,
            _mono_font: mono_select,
            relay,
            error: None,
            _subs: vec![s_ui, s_mono, s_relay],
        });
    }

    fn set_ui_font(&mut self, font: Option<String>, cx: &mut Context<Self>) {
        self.app_settings.ui_font = font;
        self.apply_and_save_fonts(cx);
    }

    fn set_mono_font(&mut self, font: Option<String>, cx: &mut Context<Self>) {
        self.app_settings.mono_font = font;
        self.apply_and_save_fonts(cx);
    }

    fn apply_and_save_fonts(&mut self, cx: &mut Context<Self>) {
        apply_fonts(
            self.app_settings.ui_font.as_deref(),
            self.app_settings.mono_font.as_deref(),
            cx,
        );
        if let Err(e) = self.app_settings.save(&self.data_dir) {
            if let Some(modal) = self.settings.as_mut() {
                modal.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(modal) = self.settings.as_mut() {
            modal.error = None;
        }
        cx.refresh_windows();
        cx.notify();
    }

    fn save_settings_relay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        close: bool,
    ) {
        let Some(modal) = self.settings.as_mut() else {
            return;
        };
        let next = modal.relay.read(cx).value().trim().to_owned();
        if next != self.changes.relay_url() {
            if let Err(e) = self.changes.set_relay_url(next) {
                modal.error = Some(e.to_string());
                cx.notify();
                return;
            }
        }
        modal.error = None;
        if close {
            self.settings = None;
            window.close_dialog(cx);
        }
        cx.notify();
    }
}

pub fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("Duplex")
}

#[cfg(test)]
mod tests {
    use super::AppSettings;
    use std::fs;

    #[::core::prelude::v1::test]
    fn settings_round_trip_and_handle_missing_or_empty_values() {
        let dir = std::env::temp_dir().join(format!(
            "duplex-settings-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(AppSettings::load(&dir), AppSettings::default());

        let saved = AppSettings {
            ui_font: Some("Inter".into()),
            mono_font: Some("JetBrains Mono".into()),
        };
        saved.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), saved);

        let cleared = AppSettings {
            ui_font: None,
            mono_font: Some("Consolas".into()),
        };
        cleared.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), cleared);

        assert_eq!(
            AppSettings::parse(r#"{"ui_font":"   ","mono_font":""}"#),
            AppSettings::default()
        );
        assert_eq!(AppSettings::parse("not json"), AppSettings::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
