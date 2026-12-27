//! Local application settings (theme, fonts, relay URL) and the settings surface.

use super::*;
use crate::design::*;
use duplex_screen::{FrameRate, Quality, Resolution};
use gpui_component::{
    Disableable, IndexPath, Sizable,
    progress::Progress,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const SETTINGS_FILE: &str = "settings.json";
pub const DEFAULT_VOICE_INPUT_GAIN: u16 = 100;
pub const MAX_VOICE_INPUT_GAIN: u16 = 200;
pub const MIN_VOICE_VAD_THRESHOLD_DB: i8 = -60;
pub const MAX_VOICE_VAD_THRESHOLD_DB: i8 = 0;
pub const DEFAULT_VOICE_VAD_THRESHOLD_DB: i8 = -36;

/// Converts a linear RMS amplitude in `[0.0, 1.0+]` to dBFS clamped to the
/// voice activation threshold slider range (`MIN_VOICE_VAD_THRESHOLD_DB..=MAX_VOICE_VAD_THRESHOLD_DB`).
pub fn rms_to_db(rms: f32) -> f32 {
    let min = f32::from(MIN_VOICE_VAD_THRESHOLD_DB);
    let max = f32::from(MAX_VOICE_VAD_THRESHOLD_DB);
    if !rms.is_finite() || rms <= 0.0 {
        return min;
    }
    (20.0 * rms.log10()).clamp(min, max)
}

/// Maps a dBFS value onto `[0.0, 1.0]` along the voice activation threshold scale.
pub fn db_to_meter_fraction(db: f32) -> f32 {
    if !db.is_finite() {
        return 0.0;
    }
    let min = f32::from(MIN_VOICE_VAD_THRESHOLD_DB);
    let max = f32::from(MAX_VOICE_VAD_THRESHOLD_DB);
    ((db - min) / (max - min)).clamp(0.0, 1.0)
}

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
    /// Whether closing the window leaves Duplex running in the tray instead of quitting.
    pub close_to_tray: bool,
    /// In-app, system, and per-type notification preferences.
    pub notifications: crate::notifications::NotificationSettings,
    /// Serialized input audio device ID, or `None` for the system default.
    pub voice_input_device: Option<String>,
    /// Serialized output audio device ID, or `None` for the system default.
    pub voice_output_device: Option<String>,
    /// Microphone input gain percentage (`0..=200`, default `100`).
    pub voice_input_gain: u16,
    /// Whether background noise is removed from the microphone.
    pub voice_noise_suppression: bool,
    /// Voice activation threshold in dBFS (`-60..=0`, default `-36`).
    pub voice_vad_threshold_db: i8,
    /// How good a shared screen looks, as chosen last.
    pub share_quality: Quality,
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
            close_to_tray: true,
            notifications: crate::notifications::NotificationSettings::default(),
            voice_input_device: None,
            voice_output_device: None,
            voice_input_gain: DEFAULT_VOICE_INPUT_GAIN,
            voice_noise_suppression: true,
            voice_vad_threshold_db: DEFAULT_VOICE_VAD_THRESHOLD_DB,
            share_quality: Quality::default(),
        }
    }
}

impl AppSettings {
    pub fn voice_input_gain_linear(&self) -> f32 {
        f32::from(self.voice_input_gain.min(MAX_VOICE_INPUT_GAIN)) / 100.0
    }

    pub fn voice_vad_threshold_rms(&self) -> f32 {
        let db = self
            .voice_vad_threshold_db
            .clamp(MIN_VOICE_VAD_THRESHOLD_DB, MAX_VOICE_VAD_THRESHOLD_DB);
        10.0_f32.powf(f32::from(db) / 20.0)
    }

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
            "close_to_tray": self.close_to_tray,
            "notifications": self.notifications.to_json(),
            "voice_input_device": self.voice_input_device,
            "voice_output_device": self.voice_output_device,
            "voice_input_gain": self.voice_input_gain,
            "voice_noise_suppression": self.voice_noise_suppression,
            "voice_vad_threshold_db": self.voice_vad_threshold_db,
            "share_resolution": self.share_quality.resolution.height(),
            "share_fps": self.share_quality.frame_rate.fps(),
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
        let read_u32 = |key: &str| value.get(key)?.as_u64()?.try_into().ok();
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
            close_to_tray: value
                .get("close_to_tray")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            notifications: crate::notifications::NotificationSettings::from_json(
                value.get("notifications"),
            ),
            voice_input_device: read_str("voice_input_device"),
            voice_output_device: read_str("voice_output_device"),
            voice_input_gain: value
                .get("voice_input_gain")
                .and_then(|v| v.as_u64())
                .map(|n| n.min(u64::from(MAX_VOICE_INPUT_GAIN)) as u16)
                .unwrap_or(DEFAULT_VOICE_INPUT_GAIN),
            voice_noise_suppression: value
                .get("voice_noise_suppression")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            voice_vad_threshold_db: value
                .get("voice_vad_threshold_db")
                .and_then(|v| v.as_i64())
                .map(|n| {
                    n.clamp(
                        i64::from(MIN_VOICE_VAD_THRESHOLD_DB),
                        i64::from(MAX_VOICE_VAD_THRESHOLD_DB),
                    ) as i8
                })
                .unwrap_or(DEFAULT_VOICE_VAD_THRESHOLD_DB),
            share_quality: Quality {
                resolution: read_u32("share_resolution")
                    .and_then(Resolution::from_height)
                    .unwrap_or_default(),
                frame_rate: read_u32("share_fps")
                    .and_then(FrameRate::from_fps)
                    .unwrap_or_default(),
            },
        }
    }
}

#[derive(Clone)]
pub struct AudioDeviceOption {
    title: SharedString,
    value: Option<String>,
}

impl SelectItem for AudioDeviceOption {
    type Value = Option<String>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

fn audio_device_options(
    devices: &[duplex_voice::AudioDevice],
    current: Option<&str>,
) -> (Vec<AudioDeviceOption>, IndexPath) {
    let default_label = devices
        .iter()
        .find(|d| d.is_default)
        .map(|d| format!("System default ({})", d.name))
        .unwrap_or_else(|| "System default".to_owned());
    let mut items = Vec::with_capacity(devices.len() + 1);
    items.push(AudioDeviceOption {
        title: SharedString::from(default_label),
        value: None,
    });
    for device in devices {
        items.push(AudioDeviceOption {
            title: SharedString::from(device.name.clone()),
            value: Some(device.id.clone()),
        });
    }
    let row = current
        .and_then(|target| {
            items
                .iter()
                .position(|item| item.value.as_deref() == Some(target))
        })
        .unwrap_or(0);
    (items, IndexPath::default().row(row))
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
    Window,
    Notifications,
    Voice,
    Network,
    Agent,
    Updates,
}

const SETTINGS_CATEGORIES: [SettingsCategory; 7] = [
    SettingsCategory::Appearance,
    SettingsCategory::Window,
    SettingsCategory::Notifications,
    SettingsCategory::Voice,
    SettingsCategory::Network,
    SettingsCategory::Agent,
    SettingsCategory::Updates,
];

impl SettingsCategory {
    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Window => "Window",
            Self::Notifications => "Notifications",
            Self::Voice => "Voice",
            Self::Network => "Network",
            Self::Agent => "Agent",
            Self::Updates => "Updates",
        }
    }

    fn icon(self) -> Glyph {
        match self {
            Self::Appearance => PROJ_LAYERS,
            Self::Window => ICON_MONITOR,
            Self::Notifications => ICON_BELL,
            Self::Voice => ICON_HEADPHONES,
            Self::Network => ICON_LINK,
            Self::Agent => ICON_SPARKLES,
            Self::Updates => ICON_DOWNLOAD,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-cat-appearance",
            Self::Window => "settings-cat-window",
            Self::Notifications => "settings-cat-notifications",
            Self::Voice => "settings-cat-voice",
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
    pub voice_input: Entity<SelectState<SearchableVec<AudioDeviceOption>>>,
    pub voice_output: Entity<SelectState<SearchableVec<AudioDeviceOption>>>,
    pub voice_gain: Entity<SliderState>,
    pub voice_vad_threshold: Entity<SliderState>,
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

            let (in_items, in_index) = audio_device_options(
                &duplex_voice::list_input_devices(),
                self.app_settings.voice_input_device.as_deref(),
            );
            let (out_items, out_index) = audio_device_options(
                &duplex_voice::list_output_devices(),
                self.app_settings.voice_output_device.as_deref(),
            );
            let voice_input = cx.new(|cx| {
                SelectState::new(SearchableVec::new(in_items), Some(in_index), window, cx)
            });
            let voice_output = cx.new(|cx| {
                SelectState::new(SearchableVec::new(out_items), Some(out_index), window, cx)
            });
            let voice_gain = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(f32::from(MAX_VOICE_INPUT_GAIN))
                    .step(1.0)
                    .default_value(f32::from(self.app_settings.voice_input_gain))
            });
            let voice_vad_threshold = cx.new(|_| {
                SliderState::new()
                    .min(f32::from(MIN_VOICE_VAD_THRESHOLD_DB))
                    .max(f32::from(MAX_VOICE_VAD_THRESHOLD_DB))
                    .step(1.0)
                    .default_value(f32::from(self.app_settings.voice_vad_threshold_db))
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
            let s_voice_in = cx.subscribe_in(&voice_input, window, |this, _, event, _, cx| {
                if let SelectEvent::Confirm(Some(chosen)) = event {
                    this.set_voice_input_device(chosen.clone(), cx);
                }
            });
            let s_voice_out = cx.subscribe_in(&voice_output, window, |this, _, event, _, cx| {
                if let SelectEvent::Confirm(Some(chosen)) = event {
                    this.set_voice_output_device(chosen.clone(), cx);
                }
            });
            let s_voice_gain = cx.subscribe_in(&voice_gain, window, |this, _, event, _, cx| {
                match event {
                    SliderEvent::Change(value) => {
                        this.set_voice_input_gain(value.end().round() as u16, false, cx);
                    }
                    SliderEvent::Release(value) => {
                        this.set_voice_input_gain(value.end().round() as u16, true, cx);
                    }
                }
            });
            let s_voice_vad =
                cx.subscribe_in(&voice_vad_threshold, window, |this, _, event, _, cx| {
                    match event {
                        SliderEvent::Change(value) => {
                            this.set_voice_vad_threshold_db(value.end().round() as i8, false, cx);
                        }
                        SliderEvent::Release(value) => {
                            this.set_voice_vad_threshold_db(value.end().round() as i8, true, cx);
                        }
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
                voice_input,
                voice_output,
                voice_gain,
                voice_vad_threshold,
                relay,
                agent_base_url: agent_url,
                agent_model,
                agent_api_key: agent_key,
                agent_context_tokens: agent_ctx,
                error: None,
                _subs: vec![
                    s_ui,
                    s_mono,
                    s_voice_in,
                    s_voice_out,
                    s_voice_gain,
                    s_voice_vad,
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
        self.sync_voice_meter(cx);
        self.stop_typing(cx);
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
        self.sync_voice_meter(cx);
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
                        v.sync_voice_meter(cx);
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
                SettingsCategory::Window => self.window_settings_content(cx),
                SettingsCategory::Notifications => self.notifications_settings_content(cx),
                SettingsCategory::Voice => div()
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
                                    .child(field_label("Input device"))
                                    .child(
                                        icon_button_small(
                                            "refresh-voice-devices",
                                            ICON_REFRESH,
                                            "Refresh devices",
                                            Paint::quiet(),
                                        )
                                        .on_click(cx.listener(|v, _, w, cx| {
                                            v.refresh_voice_devices(w, cx);
                                        })),
                                    ),
                            )
                            .child(
                                Select::new(&ui.voice_input)
                                    .menu_max_h(px(240.)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Output device"))
                            .child(
                                Select::new(&ui.voice_output)
                                    .menu_max_h(px(240.)),
                            ),
                    )
                    .child(
                        div()
                            .pt_3()
                            .border_t_1()
                            .border_color(border::subtle())
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(field_label("Voice gain"))
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(text::muted())
                                            .mono(cx)
                                            .child(format!("{}%", self.app_settings.voice_input_gain)),
                                    ),
                            )
                            .child(
                                Slider::new(&ui.voice_gain)
                                    .accessibility_label("Voice gain"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(field_label("Noise suppression"))
                            .child(
                                Switch::new("voice-noise-suppression")
                                    .small()
                                    .checked(self.app_settings.voice_noise_suppression)
                                    .color(semantic::success())
                                    .on_click(cx.listener(|v, checked: &bool, _, cx| {
                                        v.set_voice_noise_suppression(*checked, cx);
                                    })),
                            ),
                    )
                    .child({
                        let threshold_db = self.app_settings.voice_vad_threshold_db;
                        let threshold_frac = db_to_meter_fraction(f32::from(threshold_db));
                        let meter_db = self.voice_meter.level_db;
                        let meter_frac = db_to_meter_fraction(meter_db);
                        let above_cutoff =
                            meter_frac > 0.0 && meter_db >= f32::from(threshold_db);

                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(field_label("Voice activation threshold"))
                                    .child(
                                        div()
                                            .type_style(Type::Meta)
                                            .text_color(if above_cutoff {
                                                semantic::success()
                                            } else {
                                                text::muted()
                                            })
                                            .mono(cx)
                                            .child(format!("{threshold_db} dB")),
                                    ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(8.))
                                    .my(px(2.))
                                    .child(
                                        div()
                                            .relative()
                                            .size_full()
                                            .rounded(px(4.))
                                            .overflow_hidden()
                                            .bg(surface::canvas())
                                            .border_1()
                                            .border_color(border::subtle())
                                            .child(
                                                div()
                                                    .absolute()
                                                    .top_0()
                                                    .bottom_0()
                                                    .left(gpui::relative(threshold_frac))
                                                    .right_0()
                                                    .bg(fade(semantic::success(), 0.12)),
                                            )
                                            .when(meter_frac > 0.0, |d| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .top_0()
                                                        .bottom_0()
                                                        .left_0()
                                                        .w(gpui::relative(meter_frac))
                                                        .bg(if above_cutoff {
                                                            semantic::success()
                                                        } else {
                                                            border::strong()
                                                        }),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .top(px(-2.))
                                            .bottom(px(-2.))
                                            .left(gpui::relative(threshold_frac))
                                            .ml(px(-1.))
                                            .w(px(2.))
                                            .rounded_full()
                                            .bg(if above_cutoff {
                                                semantic::success()
                                            } else {
                                                text::primary()
                                            }),
                                    ),
                            )
                            .child(
                                Slider::new(&ui.voice_vad_threshold)
                                    .accessibility_label("Voice activation threshold"),
                            )
                    }),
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
        if let Err(e) = self.store_settings(cx) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.refresh_windows();
        cx.notify();
    }

    fn refresh_voice_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ui) = self.settings.as_ref() else {
            return;
        };
        let (in_items, in_index) = audio_device_options(
            &duplex_voice::list_input_devices(),
            self.app_settings.voice_input_device.as_deref(),
        );
        let (out_items, out_index) = audio_device_options(
            &duplex_voice::list_output_devices(),
            self.app_settings.voice_output_device.as_deref(),
        );
        let voice_input = ui.voice_input.clone();
        let voice_output = ui.voice_output.clone();
        voice_input.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(in_items), window, cx);
            s.set_selected_index(Some(in_index), window, cx);
        });
        voice_output.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(out_items), window, cx);
            s.set_selected_index(Some(out_index), window, cx);
        });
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
        if let Err(e) = self.store_settings(cx) {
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
        let stored = self.store_settings(cx);
        let Some(ui) = self.settings.as_mut() else {
            return;
        };
        if let Err(e) = stored {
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

    /// Saves the settings and lets the rest of the app go by them.
    pub(super) fn store_settings(&self, cx: &mut Context<Self>) -> io::Result<()> {
        desktop::set_settings(self.app_settings.clone(), cx);
        self.app_settings.save(&self.data_dir)
    }

    fn window_settings_content(&self, cx: &Context<Self>) -> Div {
        // What people call the place where the icon goes.
        let label = if cfg!(target_os = "macos") {
            "Close to menu bar"
        } else {
            "Close to tray"
        };
        div()
            .h(px(36.))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .type_style(Type::Body)
                    .text_color(text::primary())
                    .child(label),
            )
            .child(
                Switch::new("close-to-tray")
                    .small()
                    .checked(self.app_settings.close_to_tray)
                    .color(semantic::success())
                    .on_click(cx.listener(|v, checked: &bool, _, cx| {
                        v.app_settings.close_to_tray = *checked;
                        v.save_switches(cx);
                    })),
            )
    }

    /// Saves what a switch changed.
    pub(super) fn save_switches(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.store_settings(cx) {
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
                        v.save_switches(cx);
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
                                v.save_switches(cx);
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
                                    v.save_switches(cx);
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
                                        v.save_switches(cx);
                                    }))
                                    .child("Turn on")
                                    .into_any_element()
                            } else {
                                small_button("notif-global-off", Paint::secondary())
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.app_settings.notifications.turn_off();
                                        v.save_switches(cx);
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
        if let Err(e) = self.store_settings(cx) {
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
            .and_then(|ts| jiff::Timestamp::from_second(ts).ok())
            .map(|dt| {
                let local = dt.to_zoned_datetime(jiff::tz::TimeZone::system());
                format!(
                    "{} · Last checked {}",
                    duplex_update::current_target(),
                    local.strftime("%b %d, %H:%M")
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
    use super::{AppSettings, FrameRate, Quality, Resolution, parse_context_tokens};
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
            close_to_tray: false,
            notifications: crate::notifications::NotificationSettings {
                in_app: true,
                system: false,
                chat: false,
                ..Default::default()
            },
            voice_input_device: Some("mic-1".into()),
            voice_output_device: Some("spk-1".into()),
            voice_input_gain: 145,
            voice_noise_suppression: false,
            voice_vad_threshold_db: -28,
            share_quality: Quality {
                resolution: Resolution::P2160,
                frame_rate: FrameRate::Fps60,
            },
        };
        saved.save(&dir).unwrap();
        assert_eq!(AppSettings::load(&dir), saved);
        assert!((saved.voice_input_gain_linear() - 1.45).abs() < 1e-6);
        assert!((saved.voice_vad_threshold_rms() - 10.0_f32.powf(-28.0 / 20.0)).abs() < 1e-6);

        let clamped = AppSettings::parse(
            r#"{"voice_input_gain": 999, "voice_vad_threshold_db": -120}"#,
        );
        assert_eq!(clamped.voice_input_gain, super::MAX_VOICE_INPUT_GAIN);
        assert_eq!(
            clamped.voice_vad_threshold_db,
            super::MIN_VOICE_VAD_THRESHOLD_DB
        );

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

        assert_eq!(
            super::rms_to_db(0.0),
            f32::from(super::MIN_VOICE_VAD_THRESHOLD_DB)
        );
        assert_eq!(
            super::rms_to_db(f32::NAN),
            f32::from(super::MIN_VOICE_VAD_THRESHOLD_DB)
        );
        assert!((super::rms_to_db(1.0) - 0.0).abs() < 1e-5);
        assert!((super::rms_to_db(cleared.voice_vad_threshold_rms()) - -28.0).abs() < 1e-4);
        assert_eq!(super::db_to_meter_fraction(-60.0), 0.0);
        assert_eq!(super::db_to_meter_fraction(0.0), 1.0);
        assert!((super::db_to_meter_fraction(-36.0) - 0.4).abs() < 1e-6);

        let _ = fs::remove_dir_all(&dir);
    }
}
