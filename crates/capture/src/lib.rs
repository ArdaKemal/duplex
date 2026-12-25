//! Captures a screen or a window with what each system offers for it: Windows Graphics
//! Capture, ScreenCaptureKit on macOS, and the screen-share portal or X11 on Linux.
//!
//! Nothing here knows about a UI, a codec or a network.
//!
//! Each system only puts its newest picture into a [`latest::Latest`]; one loop in
//! [`worker`] decides when to hand it out, so pacing and stopping are the same everywhere.

mod latest;
mod pace;
/// Pure, so it is tested everywhere.
#[cfg(any(target_os = "linux", test))]
#[path = "linux/pixels.rs"]
mod pixels;
mod worker;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod system;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod system;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
#[path = "unsupported.rs"]
mod system;

use anyhow::{Result, ensure};
use worker::Worker;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Screen,
    Window,
}

/// Names a source for as long as it exists. Never stored or sent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SourceId(pub String);

/// Something that can be captured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: SourceId,
    pub kind: SourceKind,
    pub name: String,
    /// In physical pixels.
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Never deliver more frames than this in a second.
    pub fps: u32,
    pub cursor: bool,
}

/// One picture of the source. Its size changes when a captured window is resized.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next, at least `width * 4`.
    pub stride: usize,
    /// Blue, green, red and an unused byte for each pixel, top row first. Ends with the last
    /// pixel, so the last row may be shorter than `stride`; see [`Self::rows`].
    pub pixels: &'a [u8],
}

impl<'a> Frame<'a> {
    /// Checks that the rows fit into `pixels` and cuts off what follows them.
    #[cfg_attr(
        not(any(windows, target_os = "macos", target_os = "linux", test)),
        allow(dead_code)
    )]
    fn new(width: u32, height: u32, stride: usize, pixels: &'a [u8]) -> Result<Self> {
        let row = width as usize * 4;
        ensure!(width > 0 && height > 0 && stride >= row, "a broken frame");
        let len = stride * (height as usize - 1) + row;
        ensure!(pixels.len() >= len, "a frame that is cut off");
        Ok(Self {
            width,
            height,
            stride,
            pixels: &pixels[..len],
        })
    }

    /// The rows from top to bottom, `width * 4` bytes each.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &'a [u8]> {
        let row = self.width as usize * 4;
        self.pixels.chunks(self.stride).map(move |r| &r[..row])
    }
}

pub enum Event<'a> {
    /// Only sent when the picture changed, apart from the first one.
    Frame(Frame<'a>),
    /// The source is gone or the person stopped sharing it. Nothing follows.
    Ended,
}

type OnEvent = Box<dyn FnMut(Event<'_>) + Send>;

/// A running capture; dropping it stops it and waits until no more events come.
pub struct Capture {
    _worker: Worker,
}

impl Capture {
    /// Starts capturing. `source` is `None` where the system asks the person itself, see
    /// [`system_picks`]; then this waits for their answer, so never call it on a UI thread.
    /// Elsewhere `None` is the main screen.
    ///
    /// `on_event` runs on the capture's own thread and has to be quick: frames that come
    /// while it is busy are skipped, never queued.
    pub fn start(
        source: Option<&SourceId>,
        options: Options,
        on_event: Box<dyn FnMut(Event<'_>) + Send>,
    ) -> Result<Self> {
        ensure!(
            options.fps > 0,
            "a capture needs at least one frame a second"
        );
        Ok(Self {
            _worker: system::start(source, options, on_event)?,
        })
    }
}

/// Whether the system shows its own dialog to pick a source, as Wayland does. There is
/// nothing to list then.
pub fn system_picks() -> bool {
    system::picks()
}

/// The screens, the main one first, then the windows from front to back, without our own.
/// May take a while, so never call it on a UI thread.
pub fn sources() -> Result<Vec<Source>> {
    system::sources()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_leave_out_the_padding_between_them() {
        // Two pixels by three rows, four bytes of padding, and more memory after the picture.
        let pixels: Vec<u8> = (0..40).collect();
        let frame = Frame::new(2, 3, 12, &pixels).unwrap();
        assert_eq!(frame.pixels.len(), 32);
        let rows: Vec<&[u8]> = frame.rows().collect();
        assert_eq!(rows, [&pixels[..8], &pixels[12..20], &pixels[24..32]]);
    }

    #[test]
    fn a_frame_never_reaches_past_its_memory() {
        let pixels = [0; 32];
        assert!(Frame::new(2, 3, 12, &pixels).is_ok());
        assert!(Frame::new(2, 3, 12, &pixels[..31]).is_err());
        assert!(Frame::new(2, 3, 7, &pixels).is_err());
        assert!(Frame::new(0, 3, 12, &pixels).is_err());
        assert!(Frame::new(2, 0, 12, &pixels).is_err());
    }
}
