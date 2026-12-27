//! What the settings hold, and how they are kept in `settings.json`.

use duplex_screen::{FrameRate, Quality, Resolution};
use std::{fs, io, path::Path};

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

        let clamped =
            AppSettings::parse(r#"{"voice_input_gain": 999, "voice_vad_threshold_db": -120}"#);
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
