//! The microphone and the speakers: which ones, how loud, and what counts as talking.

use super::*;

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

pub(super) fn audio_device_options(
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

/// The value a slider is at.
fn slider_value(value: String, color: Rgba, cx: &App) -> Div {
    div()
        .w(px(52.))
        .flex_none()
        .text_right()
        .type_style(Type::Meta)
        .text_color(color)
        .mono(cx)
        .child(value)
}

impl View {
    pub(super) fn voice_settings_content(&self, ui: &SettingsUi, cx: &Context<Self>) -> Div {
        let refresh = icon_button_small(
            "refresh-voice-devices",
            ICON_REFRESH,
            "Refresh devices",
            Paint::quiet(),
        )
        .on_click(cx.listener(|v, _, w, cx| {
            v.refresh_voice_devices(w, cx);
        }));
        let gain = format!("{}%", self.app_settings.voice_input_gain);

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(section("Devices", refresh).children(rows([
                setting("Input", Select::new(&ui.voice_input).menu_max_h(px(240.))),
                setting("Output", Select::new(&ui.voice_output).menu_max_h(px(240.))),
            ])))
            .child(
                section("Microphone", div()).children(rows([
                    setting(
                        "Voice gain",
                        line()
                            .child(div().flex_1().min_w_0().child(
                                Slider::new(&ui.voice_gain).accessibility_label("Voice gain"),
                            ))
                            .child(slider_value(gain, text::muted(), cx)),
                    ),
                    self.voice_threshold(ui, cx),
                    switch_row(
                        "Noise suppression",
                        false,
                        switch(
                            "voice-noise-suppression",
                            self.app_settings.voice_noise_suppression,
                        )
                        .on_click(cx.listener(
                            |v, checked: &bool, _, cx| {
                                v.set_voice_noise_suppression(*checked, cx);
                            },
                        )),
                    ),
                ])),
            )
    }

    /// How loud it has to be to count as talking: a handle on top of what the microphone
    /// hears, which turns green once others would hear it too.
    fn voice_threshold(&self, ui: &SettingsUi, cx: &Context<Self>) -> Div {
        let threshold_db = self.app_settings.voice_vad_threshold_db;
        let threshold = db_to_meter_fraction(f32::from(threshold_db));
        let level_db = self.voice_meter.level_db;
        let level = db_to_meter_fraction(level_db);
        let heard = level > 0.0 && level_db >= f32::from(threshold_db);
        let (fill, value) = if heard {
            (semantic::success(), semantic::success())
        } else {
            (text::disabled(), text::muted())
        };
        let track = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(9.))
            .h(px(6.))
            .rounded_full()
            .overflow_hidden()
            .bg(fade(accent::base(), 0.2))
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(level))
                    .rounded_full()
                    .bg(fill),
            );
        // The rim other handles have, and a gap between it and the level.
        let rim = div()
            .absolute()
            .left(gpui::relative(threshold))
            .ml(px(-9.))
            .top(px(3.))
            .size(px(18.))
            .rounded_full()
            .p(px(1.))
            .bg(surface::workspace())
            .child(
                div()
                    .size_full()
                    .rounded_full()
                    .bg(fade(accent::base(), 0.5)),
            );
        // Only the handle: the track above is the slider's.
        let handle = Slider::new(&ui.voice_vad_threshold)
            .accessibility_label("Voice activation threshold")
            .bg(gpui::transparent_black());

        setting(
            "Voice activation threshold",
            line()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .child(track)
                        .child(rim)
                        .child(handle),
                )
                .child(slider_value(format!("{threshold_db} dB"), value, cx)),
        )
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
}
