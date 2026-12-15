//! Local application settings (fonts, relay URL) and the settings surface.

use super::*;
use crate::design::*;
use gpui_component::{
    IndexPath,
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
    /// Base URL of the agent API, e.g. `http://127.0.0.1:8080/v1` or
    /// `https://api.openai.com/v1`. Empty means Agent Chat is not configured.
    pub agent_base_url: Option<String>,
    /// Model id; empty lets the server pick its default.
    pub agent_model: Option<String>,
    /// Bearer token for the agent API, when it expects one.
    pub agent_api_key: Option<String>,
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
            "agent_base_url": self.agent_base_url,
            "agent_model": self.agent_model,
            "agent_api_key": self.agent_api_key,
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
            agent_base_url: read_str("agent_base_url"),
            agent_model: read_str("agent_model"),
            agent_api_key: read_str("agent_api_key"),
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsCategory {
    #[default]
    Appearance,
    Network,
    Agent,
}

const SETTINGS_CATEGORIES: [SettingsCategory; 3] = [
    SettingsCategory::Appearance,
    SettingsCategory::Network,
    SettingsCategory::Agent,
];

impl SettingsCategory {
    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Network => "Network",
            Self::Agent => "Agent",
        }
    }

    fn icon(self) -> Glyph {
        match self {
            Self::Appearance => PROJ_LAYERS,
            Self::Network => ICON_LINK,
            Self::Agent => ICON_SPARKLES,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-cat-appearance",
            Self::Network => "settings-cat-network",
            Self::Agent => "settings-cat-agent",
        }
    }
}

pub struct SettingsUi {
    pub category: SettingsCategory,
    pub ui_font: Entity<SelectState<SearchableVec<FontOption>>>,
    pub mono_font: Entity<SelectState<SearchableVec<FontOption>>>,
    pub relay: Entity<InputState>,
    pub agent_base_url: Entity<InputState>,
    pub agent_model: Entity<InputState>,
    pub agent_api_key: Entity<InputState>,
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
        if let Some(ui) = self.settings.as_ref() {
            let current = self.changes.relay_url();
            if ui.relay.read(cx).value() != current {
                ui.relay.update(cx, |s, cx| s.set_value(current, window, cx));
            }
        } else {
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

            let agent_url = self.app_settings.agent_base_url.clone().unwrap_or_default();
            let agent_url = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("http://127.0.0.1:8080/v1");
                s.set_value(agent_url, window, cx);
                s
            });
            let agent_model = self.app_settings.agent_model.clone().unwrap_or_default();
            let agent_model = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("Server default");
                s.set_value(agent_model, window, cx);
                s
            });
            let agent_key = self.app_settings.agent_api_key.clone().unwrap_or_default();
            let agent_key = cx.new(|cx| {
                let mut s = InputState::new(window, cx)
                    .placeholder("Optional bearer token")
                    .masked(true);
                s.set_value(agent_key, window, cx);
                s
            });

            let s_ui = cx.subscribe_in(&ui_select, window, |this, _, event, _, cx| {
                if let SelectEvent::Confirm(Some(chosen)) = event {
                    this.set_ui_font(chosen.clone(), cx);
                }
            });
            let s_mono = cx.subscribe_in(&mono_select, window, |this, _, event, _, cx| {
                if let SelectEvent::Confirm(Some(chosen)) = event {
                    this.set_mono_font(chosen.clone(), cx);
                }
            });
            let s_relay = cx.subscribe_in(&relay, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_settings(cx);
                }
            });
            let s_agent_url = cx.subscribe_in(&agent_url, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_settings(cx);
                }
            });
            let s_agent_model = cx.subscribe_in(&agent_model, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_settings(cx);
                }
            });
            let s_agent_key = cx.subscribe_in(&agent_key, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_settings(cx);
                }
            });

            self.settings = Some(SettingsUi {
                category: SettingsCategory::default(),
                ui_font: ui_select,
                mono_font: mono_select,
                relay,
                agent_base_url: agent_url,
                agent_model,
                agent_api_key: agent_key,
                error: None,
                _subs: vec![s_ui, s_mono, s_relay, s_agent_url, s_agent_model, s_agent_key],
            });
        }

        self.screen = Screen::Settings;
        if focus_relay && let Some(ui) = self.settings.as_mut() {
            ui.category = SettingsCategory::Network;
            window.focus(&ui.relay.focus_handle(cx), cx);
        }
        self.stop_typing(cx);
        self.broadcast_activity(cx);
        cx.notify();
    }

    pub(super) fn settings_view(&self, cx: &Context<Self>) -> Div {
        let Some(ui) = self.settings.as_ref() else {
            return div();
        };

        let (relay_url, relay_connected) = (self.changes.relay_url(), self.changes.relay_connected());
        let (dot_color, status_text, status_color) = if relay_url.is_empty() {
            (text::DISABLED, "Not set", text::MUTED)
        } else if relay_connected {
            (semantic::SUCCESS, "Connected", text::MUTED)
        } else {
            (semantic::WARNING, "Disconnected", semantic::WARNING)
        };

        let field_label = |label: &'static str| {
            div()
                .type_style(Type::Label)
                .text_color(text::SECONDARY)
                .child(label)
        };
        let font_field = |field: &Entity<SelectState<SearchableVec<FontOption>>>| {
            Select::new(field)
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
                })
        };

        let header = toolbar(surface::PANE_L0_BAR_ACTIVE)
            .pl_4()
            .pr_3()
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .type_style(Type::Nav)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(text::PRIMARY)
                    .child("Settings"),
            )
            .child(div().flex_1())
            .child(
                icon_button_small("close-settings", ICON_CLOSE, "Close", Paint::QUIET)
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.run(Command::ShowBoard, w, cx);
                    })),
            );

        let rail = div()
            .id("settings-rail")
            .bg(surface::PANE_L1_INACTIVE)
            .w(px(200.))
            .flex_none()
            .border_r_1()
            .border_color(border::SUBTLE)
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .children(SETTINGS_CATEGORIES.iter().map(|cat| {
                let active = ui.category == *cat;
                nav_item(cat.id(), active)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.save_settings(cx);
                        if let Some(ui) = v.settings.as_mut() {
                            ui.category = *cat;
                            ui.error = None;
                        }
                        cx.notify();
                    }))
                    .child(
                        icon(cat.icon()).color(if active { accent::BASE } else { text::MUTED }),
                    )
                    .child(cat.label())
            }));

        let font_sample = |sample: &'static str| {
            div()
                .mt_1()
                .truncate()
                .type_style(Type::Message)
                .text_color(text::SECONDARY)
                .child(sample)
        };
        let content = match ui.category {
            SettingsCategory::Appearance => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(field_label("UI font"))
                        .child(font_field(&ui.ui_font))
                        .child(font_sample("The quick brown fox jumps over the lazy dog.")),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(field_label("Monospace font"))
                        .child(font_field(&ui.mono_font))
                        .child(font_sample("let scale = 1.0 / 256.0;").mono(cx)),
                ),
            SettingsCategory::Network => div()
                .flex()
                .flex_col()
                .gap_4()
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
                                .child(field_label("Relay URL"))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .type_style(Type::Status)
                                        .text_color(status_color)
                                        .child(div().size(px(6.)).rounded_full().bg(dot_color))
                                        .child(status_text),
                                ),
                        )
                        .child(Input::new(&ui.relay).rounded(radius::BUTTON)),
                ),
            SettingsCategory::Agent => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(field_label("Agent endpoint"))
                        .child(Input::new(&ui.agent_base_url).rounded(radius::BUTTON)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(field_label("Agent model"))
                        .child(Input::new(&ui.agent_model).rounded(radius::BUTTON)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(field_label("Agent API key"))
                        .child(Input::new(&ui.agent_api_key).rounded(radius::BUTTON)),
                ),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(surface::PANE_L0_ACTIVE)
            .child(header)
            .child(
                div().flex_1().min_h_0().flex().child(rail).child(
                    div()
                        .id("settings-scroll")
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_6()
                        .py_5()
                        .child(
                            div()
                                .max_w(px(540.))
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(
                                    line()
                                        .gap_3()
                                        .type_style(Type::Workspace)
                                        .text_color(text::PRIMARY)
                                        .child(symbol_tile(ui.category.icon(), accent::BASE, 36.))
                                        .child(ui.category.label()),
                                )
                                .child(
                                    content
                                        .p_5()
                                        .rounded(radius::NODE)
                                        .border_1()
                                        .border_color(border::DEFAULT)
                                        .bg(surface::WORKSPACE),
                                )
                                .when_some(ui.error.clone(), |d, e| {
                                    d.child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(semantic::ERROR)
                                            .child(e),
                                    )
                                }),
                        ),
                ),
            )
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
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.refresh_windows();
        cx.notify();
    }

    pub(super) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(ui) = self.settings.as_mut() else {
            return;
        };
        // Agent settings live in settings.json next to the fonts.
        let trimmed = |value: &str| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        };
        let agent_base_url = trimmed(&ui.agent_base_url.read(cx).value());
        if let Some(url) = agent_base_url.as_deref() {
            if let Err(e) = duplex_agent::endpoint_url(url) {
                ui.error = Some(e.to_string());
                cx.notify();
                return;
            }
        }
        self.app_settings.agent_base_url = agent_base_url;
        self.app_settings.agent_model = trimmed(&ui.agent_model.read(cx).value());
        self.app_settings.agent_api_key = trimmed(&ui.agent_api_key.read(cx).value());
        if let Err(e) = self.app_settings.save(&self.data_dir) {
            ui.error = Some(format!("Failed to save settings: {e}"));
            cx.notify();
            return;
        }
        let next = ui.relay.read(cx).value().trim().to_owned();
        if next != self.changes.relay_url() {
            if let Err(e) = self.changes.set_relay_url(next) {
                ui.error = Some(e.to_string());
                cx.notify();
                return;
            }
        }
        ui.error = None;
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
            agent_base_url: Some("http://127.0.0.1:8080/v1".into()),
            agent_model: Some("local-model".into()),
            agent_api_key: Some("secret".into()),
        };
        saved.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), saved);

        let cleared = AppSettings {
            ui_font: None,
            mono_font: Some("Consolas".into()),
            ..saved
        };
        cleared.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), cleared);

        assert_eq!(
            AppSettings::parse(r#"{"ui_font":"   ","mono_font":"","agent_base_url":""}"#),
            AppSettings::default()
        );
        assert_eq!(AppSettings::parse("not json"), AppSettings::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
