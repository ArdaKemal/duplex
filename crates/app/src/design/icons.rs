//! Outline icons, embedded and drawn by path so the glyph atlas caches each one once.
//! The set is Lucide (see `assets/icons/LICENSE-LUCIDE`) at a uniform 2 px stroke on a
//! 24 px grid. The empty folder is drawn for Duplex.

use super::tokens::metric;
use gpui::{prelude::*, *};
use std::borrow::Cow;

pub type Glyph = &'static str;

macro_rules! icons {
    ($($name:ident = $file:literal),* $(,)?) => {
        $(pub const $name: Glyph = concat!("icons/", $file, ".svg");)*

        const EMBEDDED: &[(Glyph, &[u8])] = &[
            $(($name, include_bytes!(concat!("../../assets/icons/", $file, ".svg")))),*
        ];
    };
}

icons! {
    EMPTY_FOLDER = "empty-folder",
    EMPTY_FOLDER_ACCENT = "empty-folder-accent",
    ICON_REPLY = "reply",
    ICON_EDIT = "edit",
    ICON_DELETE = "delete",
    ICON_DOWNLOAD = "download",
    ICON_SEND = "send",
    ICON_BOARD = "board",
    ICON_WORKSPACE = "workspace",
    ICON_FOLDER = "folder",
    ICON_PLUS = "plus",
    ICON_MINUS = "minus",
    ICON_CLOSE = "close",
    ICON_CHEVRON = "chevron",
    ICON_CHEVRON_LEFT = "chevron-left",
    ICON_CHEVRON_DOWN = "chevron-down",
    ICON_SWITCH = "chevrons-up-down",
    ICON_MONITOR = "monitor",
    ICON_SCREEN_SHARE = "screen-share",
    ICON_APP_WINDOW = "app-window",
    ICON_MINIMIZE = "minimize",
    ICON_SPARKLES = "sparkles",
    ICON_SEARCH = "search",
    ICON_SETTINGS = "settings",
    ICON_BELL = "bell",
    ICON_ATTACH = "attach",
    ICON_IGNORE = "ignore",
    ICON_REFRESH = "refresh",
    ICON_FILE = "file",
    ICON_FILE_CODE = "file-code",
    ICON_CHAT = "chat",
    ICON_HASH = "hash",
    ICON_MEMBERS = "members",
    ICON_SHIELD = "shield",
    ICON_CHECK = "check",
    ICON_LINK = "link",
    ICON_USER_PLUS = "user-plus",
    ICON_QR = "qr-code",
    ICON_FIT = "fit",
    ICON_PIN = "pin",
    ICON_PIN_OFF = "pin-off",
    ICON_NOTE = "note",
    ICON_COPY = "copy",
    ICON_PAUSE = "pause",
    ICON_PANEL_OPEN = "panel-open",
    ICON_PANEL_CLOSE = "panel-close",
    ICON_MIC = "mic",
    ICON_MIC_OFF = "mic-off",
    ICON_HEADPHONES = "headphones",
    ICON_HEADPHONE_OFF = "headphone-off",
    ICON_PHONE_OFF = "phone-off",
    ICON_IMAGE = "image",
    ICON_EAR = "ear",
    ICON_VOLUME = "volume",
    ICON_VOLUME_OFF = "volume-off",
    PROJ_WAVE = "proj-wave",
    PROJ_LENS = "proj-lens",
    PROJ_LAYERS = "proj-layers",
    PROJ_CUBE = "proj-cube",
    PROJ_CODE = "proj-code",
    PROJ_COMPASS = "proj-compass",
    PROJ_CPU = "proj-cpu",
    CAT_DATA = "cat-data",
    CAT_DOCS = "cat-docs",
    CAT_CONFIG = "cat-config",
    CAT_MEDIA = "cat-media",
    STATUS_SYNCED = "status-synced",
    STATUS_TRANSFER = "status-transfer",
    STATUS_PENDING = "status-pending",
    STATUS_CONFLICT = "status-conflict",
    STATUS_OFFLINE = "status-offline",
    STATUS_AVAILABLE = "status-available",
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(EMBEDDED
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(EMBEDDED
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| (*name).into())
            .collect())
    }
}

/// An icon that takes the surrounding text color unless it is given its own, so it follows
/// the hover and disabled states of the control around it.
#[derive(IntoElement)]
pub struct Icon {
    glyph: Glyph,
    size: f32,
    color: Option<Hsla>,
}

pub fn icon(glyph: Glyph) -> Icon {
    Icon {
        glyph,
        size: metric::ICON,
        color: None,
    }
}

impl Icon {
    pub fn small(self) -> Self {
        self.sized(metric::ICON_SMALL)
    }

    pub fn sized(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn color(mut self, color: impl Into<Hsla>) -> Self {
        self.color = Some(color.into());
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        svg()
            .path(self.glyph)
            .size(px(self.size))
            .flex_none()
            .text_color(self.color.unwrap_or_else(|| window.text_style().color))
    }
}
