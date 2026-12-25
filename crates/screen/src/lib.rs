//! Screen sharing without a UI or a network: [`Sharer`] turns what a screen shows into
//! encoded frames, and [`Viewer`] turns them back into pictures. Both do their work on
//! threads of their own.

mod aom;
pub mod codec;
pub mod color;
mod quality;
mod sharer;
mod viewer;

use bytes::Bytes;

pub use aom::{AomDecoder, AomEncoder};
pub use duplex_capture::{Source, SourceId, SourceKind, sources, system_picks};
pub use quality::{FrameRate, Quality, Resolution};
pub use sharer::Sharer;
pub use viewer::Viewer;

/// One encoded picture, for the network to carry as it is.
#[derive(Clone, Debug)]
pub struct EncodedFrame {
    /// Counts up by one, wrapping around.
    pub seq: u32,
    /// Can be shown without any frame before it. Every other frame needs the one before.
    pub keyframe: bool,
    pub data: Bytes,
}

/// A decoded picture: blue, green, red and an opaque alpha byte for each pixel, top row
/// first, without gaps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// What [`Sharer`] reports. Called from its threads.
pub enum ShareEvent {
    Frame(EncodedFrame),
    /// The source is gone or sharing failed; nothing follows. `None` if nothing went wrong.
    Ended(Option<String>),
}

/// What [`Viewer`] reports. Called from its thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewEvent {
    /// [`Viewer::take_picture`] has a new one.
    Picture,
    /// A frame is missing or broken; nothing new shows until a keyframe comes.
    NeedsKeyframe,
}
