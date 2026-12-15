use gpui::{App, FontWeight, Styled, px};
use gpui_component::ActiveTheme;

/// The type scale. Hierarchy comes from weight and color before size.
#[derive(Clone, Copy)]
pub enum Type {
    Workspace,
    Section,
    Project,
    /// Chat messages, set slightly larger than interface text for reading.
    Message,
    Body,
    Nav,
    Button,
    Meta,
    Label,
    Status,
}

impl Type {
    /// Size, line height and weight at 100% zoom.
    pub const fn spec(self) -> (f32, f32, FontWeight) {
        match self {
            Self::Workspace => (18., 24., FontWeight::SEMIBOLD),
            Self::Section => (15., 21., FontWeight::SEMIBOLD),
            Self::Project => (14., 20., FontWeight::SEMIBOLD),
            Self::Message => (14., 21., FontWeight::NORMAL),
            Self::Body => (13., 19., FontWeight::NORMAL),
            Self::Nav => (13., 18., FontWeight::MEDIUM),
            Self::Button => (13., 18., FontWeight::SEMIBOLD),
            Self::Meta => (12., 16., FontWeight::NORMAL),
            Self::Label => (12., 16., FontWeight::MEDIUM),
            Self::Status => (11., 16., FontWeight::MEDIUM),
        }
    }
}

pub trait Typography: Styled + Sized {
    fn type_style(self, style: Type) -> Self {
        self.type_scaled(style, 1.)
    }

    /// The same style inside the zoomable canvas.
    fn type_scaled(self, style: Type, zoom: f32) -> Self {
        let (size, line, weight) = style.spec();
        self.text_size(px(size * zoom))
            .line_height(px(line * zoom))
            .font_weight(weight)
    }

    /// Fixed-width figures and hashes inside interface text.
    fn mono(self, cx: &App) -> Self {
        self.font_family(cx.theme().mono_font_family.clone())
    }
}

impl<T: Styled> Typography for T {}
