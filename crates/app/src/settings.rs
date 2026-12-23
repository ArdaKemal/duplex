//! Local application settings (theme, fonts, relay URL) and the settings surface.

use super::*;
use crate::design::*;
use gpui_component::{
    Disableable, IndexPath, Sizable,
    progress::Progress,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    switch::Switch,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const SETTINGS_FILE: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppSettings {
    pub theme: Option<String>,
    pub ui_font: Option<String>,
    pub mono_font: Option<String>,
    /// Base URL of the agent API, e.g. `http://127.0.0.1:8080/v1` or
    /// `https://api.openai.com/v1`. Empty means Agent Chat is not configured.
    pub agent_base_url: Option<String>,
    /// Model id; empty lets the server pick its default.
    pub agent_model: Option<String>,
    /// Bearer token for the agent API, when it expects one.
    pub agent_api_key: Option<String>,
    /// Context window size in tokens (defaults to 32768 when unset).
    pub agent_context_tokens: Option<u32>,
    /// Whether Duplex checks for new releases automatically in the background.
    pub auto_update: bool,
    /// In-app, system, and per-type notification preferences.
    pub notifications: crate::notifications::NotificationSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: None,
            ui_font: None,
            mono_font: None,
            agent_base_url: None,
            agent_model: None,
            agent_api_key: None,
            agent_context_tokens: None,
            auto_update: true,
            notifications: crate::notifications::NotificationSettings::default(),
        }
    }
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
            "theme": self.theme,
            "ui_font": self.ui_font,
            "mono_font": self.mono_font,
            "agent_base_url": self.agent_base_url,
            "agent_model": self.agent_model,
            "agent_api_key": self.agent_api_key,
            "agent_context_tokens": self.agent_context_tokens,
            "auto_update": self.auto_update,
            "notifications": self.notifications.to_json(),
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
            theme: read_str("theme"),
            ui_font: read_str("ui_font"),
            mono_font: read_str("mono_font"),
            agent_base_url: read_str("agent_base_url"),
            agent_model: read_str("agent_model"),
            agent_api_key: read_str("agent_api_key"),
            agent_context_tokens: value
                .get("agent_context_tokens")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| (4_096..=2_000_000).contains(&n)),
            auto_update: value
                .get("auto_update")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            notifications: crate::notifications::NotificationSettings::from_json(
                value.get("notifications"),
            ),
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
    Notifications,
    Network,
    Agent,
    Updates,
}

const SETTINGS_CATEGORIES: [SettingsCategory; 5] = [
    SettingsCategory::Appearance,
    SettingsCategory::Notifications,
    SettingsCategory::Network,
    SettingsCategory::Agent,
    SettingsCategory::Updates,
];

impl SettingsCategory {
    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Network => "Network",
            Self::Agent => "Agent",
            Self::Updates => "Updates",
        }
    }

    fn icon(self) -> Glyph {
        match self {
            Self::Appearance => PROJ_LAYERS,
            Self::Notifications => ICON_BELL,
            Self::Network => ICON_LINK,
            Self::Agent => ICON_SPARKLES,
            Self::Updates => ICON_DOWNLOAD,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-cat-appearance",
            Self::Notifications => "settings-cat-notifications",
            Self::Network => "settings-cat-network",
            Self::Agent => "settings-cat-agent",
            Self::Updates => "settings-cat-updates",
        }
    }
}

pub struct SettingsUi {
    pub category: SettingsCategory,
    pub themes: Vec<ThemeInfo>,
    pub ui_font: Entity<SelectState<SearchableVec<FontOption>>>,
    pub mono_font: Entity<SelectState<SearchableVec<FontOption>>>,
    pub relay: Entity<InputState>,
    pub agent_base_url: Entity<InputState>,
    pub agent_model: Entity<InputState>,
    pub agent_api_key: Entity<InputState>,
    pub agent_context_tokens: Entity<InputState>,
    pub error: Option<String>,
    _subs: Vec<Subscription>,
}

fn font_options(default_name: Option<SharedString>, installed: &[String]) -> Vec<FontOption> {
    let default_title = match default_name {
        Some(name) => format!("System default ({name})").into(),
        None => SharedString::new_static("System default"),
    };
    // CoreText reports virtual families (`.SystemUIFont`, …) on macOS; keep
    // them out of the picker, where the "System default" entry covers them.
    let mut names: Vec<String> = installed
        .iter()
        .filter(|n| !(cfg!(target_os = "macos") && n.starts_with('.')))
        .cloned()
        .collect();
    names.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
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
        .and_then(|target| {
            items
                .iter()
                .position(|item| item.value.as_deref() == Some(target))
        })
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
        if let Some(ui) = self.settings.as_mut() {
            ui.themes = available_themes(&self.data_dir);
            let current = self.changes.relay_url();
            if ui.relay.read(cx).value() != current {
                ui.relay
                    .update(cx, |s, cx| s.set_value(current, window, cx));
            }
        } else {
            let installed = cx.text_system().all_font_names();
            let ui_items = font_options(default_ui_font(&installed), &installed);
            let ui_index = selected_font_index(&ui_items, self.app_settings.ui_font.as_deref());
            let mono_items = font_options(default_mono_font(&installed), &installed);
            let mono_index =
                selected_font_index(&mono_items, self.app_settings.mono_font.as_deref());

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
            let agent_ctx = self
                .app_settings
                .agent_context_tokens
                .map(|n| n.to_string())
                .unwrap_or_default();
            let agent_ctx = cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("Auto (or e.g. 32k, 128k)");
                s.set_value(agent_ctx, window, cx);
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
            let s_agent_ctx = cx.subscribe_in(&agent_ctx, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.save_settings(cx);
                }
            });

            self.settings = Some(SettingsUi {
                category: SettingsCategory::default(),
                themes: available_themes(&self.data_dir),
                ui_font: ui_select,
                mono_font: mono_select,
                relay,
                agent_base_url: agent_url,
                agent_model,
                agent_api_key: agent_key,
                agent_context_tokens: agent_ctx,
                error: None,
                _subs: vec![
                    s_ui,
                    s_mono,
                    s_relay,
                    s_agent_url,
                    s_agent_model,
                    s_agent_key,
                    s_agent_ctx,
                ],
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

    pub(super) fn open_settings_category(
        &mut self,
        category: SettingsCategory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(false, window, cx);
        if let Some(ui) = self.settings.as_mut() {
            ui.category = category;
            ui.error = None;
        }
        cx.notify();
    }

    pub(super) fn settings_view(&self, cx: &Context<Self>) -> Div {
        let Some(ui) = self.settings.as_ref() else {
            return div();
        };

        let (relay_url, relay_connected) =
            (self.changes.relay_url(), self.changes.relay_connected());
        let (dot_color, status_text, status_color) = if relay_url.is_empty() {
            (text::disabled(), "Not set", text::muted())
        } else if relay_connected {
            (semantic::success(), "Connected", text::muted())
        } else {
            (semantic::warning(), "Disconnected", semantic::warning())
        };

        let field_label = |label: &'static str| {
            div()
                .type_style(Type::Label)
                .text_color(text::secondary())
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
                        .text_color(text::muted())
                        .child("No matching fonts")
                })
        };

        let header = toolbar(surface::pane_l0_bar_active())
            .rounded_tl(radius::PANE_INNER)
            .rounded_tr(radius::PANE_INNER)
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
                    .text_color(text::primary())
                    .child("Settings"),
            )
            .child(div().flex_1())
            .child(
                icon_button_small("close-settings", ICON_CLOSE, "Close", Paint::quiet()).on_click(
                    cx.listener(|v, _, w, cx| {
                        v.run(Command::ShowBoard, w, cx);
                    }),
                ),
            );

        let rail = div()
            .id("settings-rail")
            .rounded_bl(radius::PANE_INNER)
            .bg(surface::pane_l1_inactive())
            .w(px(200.))
            .flex_none()
            .border_r_1()
            .border_color(border::subtle())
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
                    .child(icon(cat.icon()).color(if active {
                        accent::base()
                    } else {
                        text::muted()
                    }))
                    .child(cat.label())
            }));

        let active_theme_id = self
            .app_settings
            .theme
            .as_deref()
            .and_then(|id| {
                ui.themes
                    .iter()
                    .find(|t| t.id.eq_ignore_ascii_case(id))
                    .map(|t| t.id.as_str())
            })
            .unwrap_or(BuiltInTheme::Duplex.id());

        let theme_cards =
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(ui.themes.iter().enumerate().map(|(ix, theme)| {
                    let selected = theme.id == active_theme_id;
                    let id = theme.id.clone();
                    let p = theme.palette;
                    let preview = div()
                        .w_full()
                        .h(px(46.))
                        .rounded(radius::CONTROL)
                        .overflow_hidden()
                        .border_1()
                        .border_color(p.border_default)
                        .bg(p.canvas)
                        .flex()
                        .child(
                            div()
                                .w(px(30.))
                                .h_full()
                                .bg(p.sidebar)
                                .border_r_1()
                                .border_color(p.border_subtle)
                                .p(px(5.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(div().h(px(4.)).w(px(16.)).rounded(px(2.)).bg(p.text_muted))
                                .child(
                                    div()
                                        .h(px(4.))
                                        .w(px(12.))
                                        .rounded(px(2.))
                                        .bg(p.border_strong),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .p(px(6.))
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .w_full()
                                        .h_full()
                                        .rounded(px(4.))
                                        .bg(p.node)
                                        .border_1()
                                        .border_color(p.border_pane_active)
                                        .px(px(6.))
                                        .py(px(5.))
                                        .flex()
                                        .flex_col()
                                        .justify_between()
                                        .child(
                                            div()
                                                .h(px(4.))
                                                .w(px(42.))
                                                .rounded(px(2.))
                                                .bg(p.text_primary),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .h(px(3.))
                                                        .w(px(28.))
                                                        .rounded(px(2.))
                                                        .bg(p.text_muted),
                                                )
                                                .child(
                                                    div()
                                                        .h(px(7.))
                                                        .w(px(16.))
                                                        .rounded(px(2.))
                                                        .bg(p.accent_action),
                                                ),
                                        ),
                                ),
                        );

                    let paint = if selected {
                        Paint::current_workspace()
                    } else {
                        Paint::workspace_card()
                    };
                    control(("theme-option", ix), paint)
                        .w(px(156.))
                        .p_2()
                        .rounded(radius::POPOVER)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.set_theme(id.clone(), cx);
                        }))
                        .child(preview)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .type_style(Type::Nav)
                                        .text_color(text::primary())
                                        .child(theme.name.clone()),
                                )
                                .when(selected, |d| {
                                    d.child(icon(ICON_CHECK).sized(13.).color(accent::base()))
                                })
                                .when(!selected && theme.is_custom, |d| {
                                    d.child(
                                        div()
                                            .type_style(Type::Status)
                                            .text_color(text::muted())
                                            .child("Custom"),
                                    )
                                }),
                        )
                }));

        let font_sample = |sample: &'static str| {
            div()
                .mt_1()
                .truncate()
                .type_style(Type::Message)
                .text_color(text::secondary())
                .child(sample)
        };
        let content =
            match ui.category {
                SettingsCategory::Appearance => div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(field_label("Theme"))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                icon_button_small(
                                                    "open-themes-dir",
                                                    ICON_FOLDER,
                                                    "Open themes folder",
                                                    Paint::quiet(),
                                                )
                                                .on_click(cx.listener(|v, _, _, cx| {
                                                    v.open_themes_dir(cx);
                                                })),
                                            )
                                            .child(
                                                icon_button_small(
                                                    "reload-themes",
                                                    ICON_REFRESH,
                                                    "Reload themes",
                                                    Paint::quiet(),
                                                )
                                                .on_click(cx.listener(|v, _, _, cx| {
                                                    v.reload_themes(cx);
                                                })),
                                            ),
                                    ),
                            )
                            .child(theme_cards),
                    )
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
                SettingsCategory::Notifications => self.notifications_settings_content(cx),
                SettingsCategory::Network => div().flex().flex_col().gap_4().child(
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
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Context window (tokens)"))
                            .child(Input::new(&ui.agent_context_tokens).rounded(radius::BUTTON)),
                    ),
                SettingsCategory::Updates => self.updates_settings_content(cx),
            };

        div()
            .flex()
            .flex_col()
            .size_full()
            .rounded(radius::PANE_INNER)
            .bg(surface::pane_l0_active())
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
                                        .text_color(text::primary())
                                        .child(symbol_tile(ui.category.icon(), accent::base(), 36.))
                                        .child(ui.category.label()),
                                )
                                .child(
                                    content
                                        .p_5()
                                        .rounded(radius::NODE)
                                        .border_1()
                                        .border_color(border::default())
                                        .bg(surface::workspace()),
                                )
                                .when_some(ui.error.clone(), |d, e| {
                                    d.child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(semantic::error())
                                            .child(e),
                                    )
                                }),
                        ),
                ),
            )
    }

    fn set_theme(&mut self, theme_id: String, cx: &mut Context<Self>) {
        self.app_settings.theme = (theme_id != BuiltInTheme::Duplex.id()).then_some(theme_id);
        apply_theme(
            self.app_settings.theme.as_deref(),
            &self.data_dir,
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

    fn reload_themes(&mut self, cx: &mut Context<Self>) {
        if let Some(ui) = self.settings.as_mut() {
            ui.themes = available_themes(&self.data_dir);
        }
        apply_theme(
            self.app_settings.theme.as_deref(),
            &self.data_dir,
            self.app_settings.ui_font.as_deref(),
            self.app_settings.mono_font.as_deref(),
            cx,
        );
        cx.refresh_windows();
        cx.notify();
    }

    fn open_themes_dir(&mut self, cx: &mut Context<Self>) {
        let dir = themes_dir(&self.data_dir);
        if let Err(e) = fs::create_dir_all(&dir) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to create themes folder: {e}"));
                cx.notify();
            }
            return;
        }
        let _ = open_path(&dir);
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
        let agent_context_tokens = match trimmed(&ui.agent_context_tokens.read(cx).value()) {
            None => None,
            Some(raw) => match parse_context_tokens(&raw) {
                Some(n) => Some(n),
                None => {
                    ui.error = Some(
                        "Context window must be between 4096 and 2000000 (e.g. 32k, 128k).".into(),
                    );
                    cx.notify();
                    return;
                }
            },
        };
        self.app_settings.agent_base_url = agent_base_url;
        self.app_settings.agent_model = trimmed(&ui.agent_model.read(cx).value());
        self.app_settings.agent_api_key = trimmed(&ui.agent_api_key.read(cx).value());
        self.app_settings.agent_context_tokens = agent_context_tokens;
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

    fn save_notification_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.app_settings.save(&self.data_dir) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.notify();
    }

    fn notifications_settings_content(&self, cx: &Context<Self>) -> Div {
        use crate::notifications::{ALL_NOTIFICATION_KINDS, NotificationKind};

        let n = &self.app_settings.notifications;
        let is_off = n.is_off();

        let switch_row = |label: &'static str, muted: bool, switch: Switch| {
            div()
                .h(px(36.))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .type_style(Type::Body)
                        .text_color(if muted {
                            text::muted()
                        } else {
                            text::primary()
                        })
                        .child(label),
                )
                .child(switch)
        };

        let delivery_rows = div()
            .flex()
            .flex_col()
            .child(switch_row(
                "In-app",
                false,
                Switch::new("notif-global-in-app")
                    .small()
                    .checked(n.in_app)
                    .color(semantic::success())
                    .on_click(cx.listener(|v, checked: &bool, _, cx| {
                        v.app_settings.notifications.in_app = *checked;
                        v.save_notification_settings(cx);
                    })),
            ))
            .child(
                div()
                    .border_t_1()
                    .border_color(border::subtle())
                    .child(switch_row(
                        "System",
                        false,
                        Switch::new("notif-global-system")
                            .small()
                            .checked(n.system)
                            .color(semantic::success())
                            .on_click(cx.listener(|v, checked: &bool, _, cx| {
                                v.app_settings.notifications.system = *checked;
                                v.save_notification_settings(cx);
                            })),
                    )),
            );

        let type_rows = div().flex().flex_col().children(
            ALL_NOTIFICATION_KINDS
                .iter()
                .copied()
                .enumerate()
                .map(|(ix, kind): (usize, NotificationKind)| {
                    let enabled = n.is_enabled(kind);
                    div()
                        .when(ix > 0, |d| d.border_t_1().border_color(border::subtle()))
                        .child(switch_row(
                            kind.label(),
                            is_off,
                            Switch::new(kind.id())
                                .small()
                                .checked(enabled)
                                .disabled(is_off)
                                .color(semantic::success())
                                .on_click(cx.listener(move |v, _: &bool, _, cx| {
                                    v.app_settings.notifications.toggle(kind);
                                    v.save_notification_settings(cx);
                                })),
                        ))
                }),
        );

        div()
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
                            .child(
                                div()
                                    .type_style(Type::Label)
                                    .text_color(text::secondary())
                                    .child("Delivery"),
                            )
                            .child(if is_off {
                                small_button("notif-global-on", Paint::secondary())
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.app_settings.notifications.in_app = true;
                                        v.app_settings.notifications.system = true;
                                        v.save_notification_settings(cx);
                                    }))
                                    .child("Turn on")
                                    .into_any_element()
                            } else {
                                small_button("notif-global-off", Paint::secondary())
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.app_settings.notifications.turn_off();
                                        v.save_notification_settings(cx);
                                    }))
                                    .child("Turn off")
                                    .into_any_element()
                            }),
                    )
                    .child(delivery_rows),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .type_style(Type::Label)
                            .text_color(text::secondary())
                            .child("Types"),
                    )
                    .child(type_rows),
            )
    }

    fn toggle_auto_update(&mut self, cx: &mut Context<Self>) {
        self.app_settings.auto_update = !self.app_settings.auto_update;
        let enabled = self.app_settings.auto_update;
        if cx.has_global::<crate::update::AppUpdater>() {
            let updater = cx.global::<crate::update::AppUpdater>().0.clone();
            updater.update(cx, |u, cx| u.set_auto_check(enabled, cx));
        }
        if let Err(e) = self.app_settings.save(&self.data_dir) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.notify();
    }

    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<crate::update::AppUpdater>() {
            let updater = cx.global::<crate::update::AppUpdater>().0.clone();
            updater.update(cx, |u, cx| u.check_now(cx));
        }
    }

    fn install_available_update(&mut self, cx: &mut Context<Self>) {
        if cx.has_global::<crate::update::AppUpdater>() {
            let updater = cx.global::<crate::update::AppUpdater>().0.clone();
            updater.update(cx, |u, cx| u.install_update(cx));
        }
    }

    fn updates_settings_content(&self, cx: &Context<Self>) -> Div {
        use crate::update::{AppUpdater, UpdateStatus};

        let (status, capability, last_checked) = if cx.has_global::<AppUpdater>() {
            let u = cx.global::<AppUpdater>().0.read(cx);
            (u.status.clone(), u.capability.clone(), u.last_checked)
        } else {
            (
                UpdateStatus::Idle,
                duplex_update::detect_capability(),
                None,
            )
        };

        let (dot_color, status_text, status_color) = match &status {
            UpdateStatus::Idle => (text::disabled(), "Ready".to_owned(), text::muted()),
            UpdateStatus::Checking => (semantic::info(), "Checking…".to_owned(), text::secondary()),
            UpdateStatus::UpToDate => (semantic::success(), "Up to date".to_owned(), text::muted()),
            UpdateStatus::Available(r) => (
                semantic::info(),
                format!("v{} available", r.version),
                semantic::info(),
            ),
            UpdateStatus::Installing {
                release,
                downloaded,
                total,
            } => {
                let label = match total {
                    Some(t) if *t > 0 => {
                        let pct = ((*downloaded as f64 / *t as f64) * 100.0).min(100.0) as u8;
                        format!("Downloading v{} ({pct}%)…", release.version)
                    }
                    _ if *downloaded > 0 => format!(
                        "Downloading v{} ({:.1} MB)…",
                        release.version,
                        *downloaded as f64 / (1024.0 * 1024.0)
                    ),
                    _ => format!("Installing v{}…", release.version),
                };
                (semantic::info(), label, semantic::info())
            }
            UpdateStatus::Error(_) => (
                semantic::error(),
                "Check failed".to_owned(),
                semantic::error(),
            ),
        };

        let busy = matches!(
            status,
            UpdateStatus::Checking | UpdateStatus::Installing { .. }
        );

        let last_checked_text = last_checked
            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
            .map(|dt| {
                let local: chrono::DateTime<chrono::Local> = dt.into();
                format!(
                    "{} · Last checked {}",
                    duplex_update::current_target(),
                    local.format("%b %d, %H:%M")
                )
            })
            .unwrap_or_else(|| duplex_update::current_target().to_owned());

        let mut actions = div().flex().items_center().gap_2();
        match &status {
            UpdateStatus::Available(release) => {
                let can_self = capability.can_self_update();
                let primary_label = if can_self {
                    format!("Install v{} & restart", release.version)
                } else {
                    format!("Download v{}", release.version)
                };
                let release_url = release.release_url.clone();
                actions = actions
                    .child(
                        button("install-update", Paint::primary())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.install_available_update(cx);
                            }))
                            .child(icon(ICON_DOWNLOAD).small())
                            .child(primary_label),
                    )
                    .child(
                        button("open-release-notes", Paint::secondary())
                            .on_click(move |_, _, _| {
                                crate::update::open_url(&release_url);
                            })
                            .child("Release notes"),
                    );
            }
            _ => {
                let mut check_btn = button("check-updates", Paint::secondary())
                    .child(icon(ICON_REFRESH).small())
                    .child(if matches!(status, UpdateStatus::Checking) {
                        "Checking…"
                    } else {
                        "Check for updates"
                    });
                if !busy {
                    check_btn = check_btn.on_click(cx.listener(|v, _, _, cx| {
                        v.check_for_updates(cx);
                    }));
                }
                actions = actions.child(check_btn);
            }
        }

        let auto_on = self.app_settings.auto_update;
        let auto_row = div()
            .pt_2()
            .border_t_1()
            .border_color(border::subtle())
            .h(px(40.))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .type_style(Type::Body)
                    .text_color(text::primary())
                    .child("Check for updates automatically"),
            )
            .child(
                Switch::new("toggle-auto-update")
                    .small()
                    .checked(auto_on)
                    .color(semantic::success())
                    .on_click(cx.listener(|v, _: &bool, _, cx| {
                        v.toggle_auto_update(cx);
                    })),
            );

        let install_progress = match &status {
            UpdateStatus::Installing {
                downloaded, total, ..
            } => {
                let bar = Progress::new("update-download-progress")
                    .xsmall()
                    .color(semantic::info());
                Some(match total {
                    Some(t) if *t > 0 => {
                        bar.value(((*downloaded as f64 / *t as f64) * 100.0) as f32)
                    }
                    _ => bar.loading(true),
                })
            }
            _ => None,
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .type_style(Type::Body)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(text::primary())
                                    .child(format!("Duplex v{}", env!("CARGO_PKG_VERSION"))),
                            )
                            .child(
                                div()
                                    .type_style(Type::Meta)
                                    .text_color(text::muted())
                                    .child(last_checked_text),
                            ),
                    )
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
            .when_some(install_progress, |d, bar| d.child(bar))
            .child(actions)
            .when_some(capability.reason(), |d, reason| {
                d.child(
                    div()
                        .type_style(Type::Meta)
                        .text_color(text::muted())
                        .child(reason),
                )
            })
            .when_some(
                match &status {
                    UpdateStatus::Error(e) => Some(e.clone()),
                    _ => None,
                },
                |d, err| {
                    d.child(
                        div()
                            .type_style(Type::Meta)
                            .text_color(semantic::error())
                            .child(err),
                    )
                },
            )
            .child(auto_row)
    }
}

/// Opens a folder in the platform file manager.
pub(crate) fn open_path(path: &Path) -> io::Result<std::process::Child> {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(path).spawn()
}

/// The user's home directory, resolved by std for the host platform
/// (`USERPROFILE` on Windows, `HOME` elsewhere).
pub(crate) fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// The user's Downloads folder (`~/Downloads` on Windows, macOS and Linux
/// alike), where save dialogs start.
pub(crate) fn downloads_dir() -> PathBuf {
    home_dir().join("Downloads")
}

/// Duplex's per-user data directory: `%LOCALAPPDATA%\Duplex` on Windows,
/// `~/Library/Application Support/Duplex` on macOS, and
/// `$XDG_DATA_HOME/Duplex` (default `~/.local/share/Duplex`) elsewhere.
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local).join("Duplex");
        }
        home_dir().join("AppData").join("Local").join("Duplex")
    }
    #[cfg(target_os = "macos")]
    {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join("Duplex")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            let path = PathBuf::from(xdg);
            if path.is_absolute() {
                return path.join("Duplex");
            }
        }
        home_dir().join(".local").join("share").join("Duplex")
    }
}

/// Parses a context window token count such as `"32768"`, `"32k"`, `"128K"`, or `"1m"`.
pub(crate) fn parse_context_tokens(raw: &str) -> Option<u32> {
    let s = raw.trim().to_ascii_lowercase().replace([',', '_'], "");
    let (digits, mult): (&str, u64) = if let Some(n) = s.strip_suffix('k') {
        (n, 1024)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 1_000_000)
    } else {
        (s.as_str(), 1)
    };
    let base: u64 = digits.trim().parse().ok()?;
    let total = base.checked_mul(mult)?;
    if (4_096..=2_000_000).contains(&total) {
        u32::try_from(total).ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{AppSettings, parse_context_tokens};
    use std::fs;

    #[::core::prelude::v1::test]
    fn settings_round_trip_and_handle_missing_or_empty_values() {
        let dir = std::env::temp_dir().join(format!("duplex-settings-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(AppSettings::load(&dir), AppSettings::default());

        let saved = AppSettings {
            theme: Some("zen-inspired".into()),
            ui_font: Some("Inter".into()),
            mono_font: Some("JetBrains Mono".into()),
            agent_base_url: Some("http://127.0.0.1:8080/v1".into()),
            agent_model: Some("local-model".into()),
            agent_api_key: Some("secret".into()),
            agent_context_tokens: Some(131_072),
            auto_update: false,
            notifications: crate::notifications::NotificationSettings {
                in_app: true,
                system: false,
                chat: false,
                ..Default::default()
            },
        };
        saved.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), saved);

        let cleared = AppSettings {
            theme: None,
            ui_font: None,
            mono_font: Some("Consolas".into()),
            ..saved
        };
        cleared.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), cleared);

        assert_eq!(
            AppSettings::parse(
                r#"{"theme":"  ","ui_font":"   ","mono_font":"","agent_base_url":""}"#
            ),
            AppSettings::default()
        );
        assert_eq!(AppSettings::parse("not json"), AppSettings::default());
        assert_eq!(parse_context_tokens("32k"), Some(32_768));
        assert_eq!(parse_context_tokens("128K"), Some(131_072));
        assert_eq!(parse_context_tokens("200000"), Some(200_000));
        assert_eq!(parse_context_tokens("100"), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
