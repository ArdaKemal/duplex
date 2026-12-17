use super::{icons::*, tokens::*, typography::*};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Synced,
    Transferring,
    Live,
    Pending,
    Conflict,
    Offline,
    Available,
}

impl Status {
    pub fn color(self) -> Rgba {
        match self {
            Self::Synced => semantic::success(),
            Self::Transferring | Self::Available => semantic::info(),
            Self::Live => semantic::collaboration(),
            Self::Pending => semantic::warning(),
            Self::Conflict => semantic::error(),
            Self::Offline => text::muted(),
        }
    }

    pub fn glyph(self) -> Glyph {
        match self {
            Self::Synced => STATUS_SYNCED,
            Self::Transferring => STATUS_TRANSFER,
            Self::Live => ICON_MEMBERS,
            Self::Pending => STATUS_PENDING,
            Self::Conflict => STATUS_CONFLICT,
            Self::Offline => STATUS_OFFLINE,
            Self::Available => STATUS_AVAILABLE,
        }
    }

    /// Settled states recede. Anything that wants attention carries its color into the text.
    fn label_color(self) -> Rgba {
        match self {
            Self::Synced | Self::Offline => text::secondary(),
            _ => self.color(),
        }
    }
}

/// A semantic icon with a short label, without a badge behind it.
pub fn status(status: Status, label: impl Into<SharedString>, zoom: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6. * zoom))
        .type_scaled(Type::Meta, zoom)
        .text_color(status.label_color())
        .child(
            icon(status.glyph())
                .sized(metric::ICON_SMALL * zoom)
                .color(status.color()),
        )
        .child(label.into())
}
