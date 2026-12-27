//! The settings: the screen they are changed on, with a file for each larger tab, and saving
//! what changed.

mod appearance;
mod connections;
mod model;
mod notifications;
mod updates;
mod voice;

pub use model::{
    AppSettings, MAX_VOICE_INPUT_GAIN, MAX_VOICE_VAD_THRESHOLD_DB, MIN_VOICE_VAD_THRESHOLD_DB,
    rms_to_db,
};

use super::*;
use crate::design::*;
use appearance::{FontOption, font_options, selected_font_index};
use gpui_component::{
    Disableable, IndexPath, Sizable,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
};
use model::{db_to_meter_fraction, parse_context_tokens};
use std::io;
use voice::{AudioDeviceOption, audio_device_options};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsCategory {
    #[default]
    Appearance,
    Notifications,
    Voice,
    Connections,
    General,
}

const SETTINGS_CATEGORIES: [SettingsCategory; 5] = [
    SettingsCategory::Appearance,
    SettingsCategory::Notifications,
    SettingsCategory::Voice,
    SettingsCategory::Connections,
    SettingsCategory::General,
];

impl SettingsCategory {
    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Voice => "Voice",
            Self::Connections => "Connections",
            Self::General => "General",
        }
    }

    fn icon(self) -> Glyph {
        match self {
            Self::Appearance => PROJ_LAYERS,
            Self::Notifications => ICON_BELL,
            Self::Voice => ICON_HEADPHONES,
            Self::Connections => ICON_LINK,
            Self::General => ICON_SETTINGS,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Appearance => "settings-cat-appearance",
            Self::Notifications => "settings-cat-notifications",
            Self::Voice => "settings-cat-voice",
            Self::Connections => "settings-cat-connections",
            Self::General => "settings-cat-general",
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

/// Something to set: its name, and the control beside it.
fn setting(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .gap_4()
        .py_3()
        .child(
            div()
                .w(px(176.))
                .flex_none()
                .min_h(px(32.))
                .flex()
                .items_center()
                .type_style(Type::Body)
                .text_color(text::primary())
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h(px(32.))
                .flex()
                .flex_col()
                .justify_center()
                .child(control),
        )
}

fn switch(id: &'static str, on: bool) -> Switch {
    Switch::new(id).small().checked(on).color(accent::switch())
}

/// Something to turn on or off.
fn switch_row(label: &'static str, muted: bool, switch: Switch) -> Div {
    div()
        .h(px(44.))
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
}

/// Puts a hairline between rows.
fn rows(rows: impl IntoIterator<Item = Div>) -> impl Iterator<Item = Div> {
    rows.into_iter()
        .enumerate()
        .map(|(ix, row)| row.when(ix > 0, |d| d.border_t_1().border_color(border::subtle())))
}

/// How something is doing: a dot in its color and a word.
fn state(dot: Rgba, word: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .type_style(Type::Status)
        .text_color(color)
        .child(div().size(px(6.)).rounded_full().bg(dot))
        .child(word.into())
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
            let s_voice_gain =
                cx.subscribe_in(&voice_gain, window, |this, _, event, _, cx| match event {
                    SliderEvent::Change(value) => {
                        this.set_voice_input_gain(value.end().round() as u16, false, cx);
                    }
                    SliderEvent::Release(value) => {
                        this.set_voice_input_gain(value.end().round() as u16, true, cx);
                    }
                });
            let s_voice_vad = cx.subscribe_in(
                &voice_vad_threshold,
                window,
                |this, _, event, _, cx| match event {
                    SliderEvent::Change(value) => {
                        this.set_voice_vad_threshold_db(value.end().round() as i8, false, cx);
                    }
                    SliderEvent::Release(value) => {
                        this.set_voice_vad_threshold_db(value.end().round() as i8, true, cx);
                    }
                },
            );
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
            ui.category = SettingsCategory::Connections;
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

        let content = match ui.category {
            SettingsCategory::Appearance => self.appearance_settings_content(ui, cx),
            SettingsCategory::Notifications => self.notifications_settings_content(cx),
            SettingsCategory::Voice => self.voice_settings_content(ui, cx),
            SettingsCategory::Connections => self.connections_settings_content(ui),
            SettingsCategory::General => div()
                .flex()
                .flex_col()
                .gap_6()
                .child(self.window_section(cx))
                .child(self.updates_section(cx)),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .rounded(radius::PANE_INNER)
            .bg(surface::workspace())
            .child(header)
            .child(
                div().flex_1().min_h_0().flex().child(rail).child(
                    div()
                        .id("settings-scroll")
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_6()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(640.))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .child(
                                    content
                                        .debug_selector(|| format!("settings {:?}", ui.category)),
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

    fn window_section(&self, cx: &Context<Self>) -> Div {
        // What people call the place where the icon goes.
        let label = if cfg!(target_os = "macos") {
            "Close to menu bar"
        } else {
            "Close to tray"
        };
        section("Window", div()).child(switch_row(
            label,
            false,
            switch("close-to-tray", self.app_settings.close_to_tray).on_click(cx.listener(
                |v, checked: &bool, _, cx| {
                    v.app_settings.close_to_tray = *checked;
                    v.save_switches(cx);
                },
            )),
        ))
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
}
