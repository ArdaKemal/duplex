//! The microphone in the settings: which one, how loud, and a meter that shows what it hears.

use super::*;
use duplex_voice::InputLevelMonitor;

const POLL_INTERVAL: Duration = Duration::from_millis(33);

pub struct Meter {
    /// Smoothed live input level in dBFS for the Settings -> Voice threshold meter.
    pub level_db: f32,
    /// Standalone capture monitor used when Settings -> Voice is open outside a call.
    monitor: Option<Arc<InputLevelMonitor>>,
    task: Option<Task<()>>,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            level_db: f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB),
            monitor: None,
            task: None,
        }
    }
}

impl View {
    pub(crate) fn set_voice_input_device(
        &mut self,
        device_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.app_settings.voice_input_device = device_id.clone();
        let voice = self.voice.read(cx);
        voice.with_engine(|engine| engine.set_input_device(device_id.clone()));
        if let Some(monitor) = &self.voice_meter.monitor {
            monitor.set_input_device(device_id);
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

    pub(crate) fn set_voice_output_device(
        &mut self,
        device_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.app_settings.voice_output_device = device_id.clone();
        let voice = self.voice.read(cx);
        voice.with_engine(|engine| engine.set_output_device(device_id));
        if let Err(e) = self.store_settings(cx) {
            if let Some(ui) = self.settings.as_mut() {
                ui.error = Some(format!("Failed to save settings: {e}"));
            }
        } else if let Some(ui) = self.settings.as_mut() {
            ui.error = None;
        }
        cx.notify();
    }

    pub(crate) fn set_voice_input_gain(
        &mut self,
        gain_pct: u16,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        let clamped = gain_pct.min(crate::settings::MAX_VOICE_INPUT_GAIN);
        self.app_settings.voice_input_gain = clamped;
        let linear = self.app_settings.voice_input_gain_linear();
        let voice = self.voice.read(cx);
        voice.with_engine(|engine| engine.set_input_gain(linear));
        if let Some(monitor) = &self.voice_meter.monitor {
            monitor.set_input_gain(linear);
        }
        if save {
            if let Err(e) = self.store_settings(cx) {
                if let Some(ui) = self.settings.as_mut() {
                    ui.error = Some(format!("Failed to save settings: {e}"));
                }
            } else if let Some(ui) = self.settings.as_mut() {
                ui.error = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn set_voice_noise_suppression(&mut self, on: bool, cx: &mut Context<Self>) {
        self.app_settings.voice_noise_suppression = on;
        let voice = self.voice.read(cx);
        voice.with_engine(|engine| engine.set_noise_suppression(on));
        if let Some(monitor) = &self.voice_meter.monitor {
            monitor.set_noise_suppression(on);
        }
        self.save_switches(cx);
    }

    pub(crate) fn set_voice_vad_threshold_db(
        &mut self,
        threshold_db: i8,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        let clamped = threshold_db.clamp(
            crate::settings::MIN_VOICE_VAD_THRESHOLD_DB,
            crate::settings::MAX_VOICE_VAD_THRESHOLD_DB,
        );
        self.app_settings.voice_vad_threshold_db = clamped;
        let threshold = self.app_settings.voice_vad_threshold_rms();
        let voice = self.voice.read(cx);
        voice.with_engine(|engine| engine.set_vad_threshold(threshold));
        if save {
            if let Err(e) = self.store_settings(cx) {
                if let Some(ui) = self.settings.as_mut() {
                    ui.error = Some(format!("Failed to save settings: {e}"));
                }
            } else if let Some(ui) = self.settings.as_mut() {
                ui.error = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn is_voice_settings_visible(&self) -> bool {
        self.screen == Screen::Settings
            && self
                .settings
                .as_ref()
                .is_some_and(|ui| ui.category == crate::settings::SettingsCategory::Voice)
    }

    pub(crate) fn stop_voice_meter(&mut self, cx: &mut Context<Self>) {
        self.voice_meter.task = None;
        if let Some(monitor) = self.voice_meter.monitor.take() {
            cx.background_executor()
                .spawn(async move {
                    drop(monitor);
                })
                .detach();
        }
        self.voice_meter.level_db = f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB);
    }

    pub(crate) fn sync_voice_meter(&mut self, cx: &mut Context<Self>) {
        if !self.is_voice_settings_visible() {
            self.stop_voice_meter(cx);
            return;
        }

        if self.voice.read(cx).has_engine() {
            // Reuse the active call's capture stream rather than opening a second one.
            if let Some(monitor) = self.voice_meter.monitor.take() {
                cx.background_executor()
                    .spawn(async move {
                        drop(monitor);
                    })
                    .detach();
            }
        } else if self.voice_meter.monitor.is_none() {
            match InputLevelMonitor::start(
                self.app_settings.voice_input_device.clone(),
                self.app_settings.voice_input_gain_linear(),
                self.app_settings.voice_noise_suppression,
            ) {
                Ok(monitor) => {
                    self.voice_meter.monitor = Some(Arc::new(monitor));
                }
                Err(err) => {
                    duplex_core::log_warn!("voice", "failed to start input level monitor: {err}");
                }
            }
        }

        if self.voice_meter.task.is_none() {
            let executor = cx.background_executor().clone();
            self.voice_meter.task = Some(cx.spawn(async move |weak, cx| {
                loop {
                    executor.timer(POLL_INTERVAL).await;
                    let res = weak.update(cx, |view, cx| {
                        let voice = view.voice.read(cx);
                        let rms = if !voice.has_engine() {
                            view.voice_meter.monitor.as_ref().map_or(0.0, |m| m.level())
                        } else if voice.muted {
                            0.0
                        } else {
                            voice.local_level
                        };
                        view.update_voice_meter_level(rms, cx);
                    });
                    if res.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    fn update_voice_meter_level(&mut self, rms: f32, cx: &mut Context<Self>) {
        let min_db = f32::from(crate::settings::MIN_VOICE_VAD_THRESHOLD_DB);
        let target_db = crate::settings::rms_to_db(rms);
        let prev = self.voice_meter.level_db;
        let next = if target_db >= prev {
            prev + (target_db - prev) * 0.75
        } else {
            let decayed = prev + (target_db - prev) * 0.22;
            if decayed < min_db + 0.3 && target_db <= min_db {
                min_db
            } else {
                decayed
            }
        };
        if (next - prev).abs() > 0.15 || (next == min_db && prev != min_db) {
            self.voice_meter.level_db = next;
            cx.notify();
        }
    }
}
