//! What the engines need from a video codec, so libaom can make room for another one, such
//! as an encoder on the graphics card.

use anyhow::{Result, ensure};

/// No picture in a share is larger than this on either side, or has more pixels than
/// [`MAX_PIXELS`]. Peers choose the size, so it is checked before anything is allocated.
pub const MAX_SIDE: u32 = 8192;
pub const MAX_PIXELS: u32 = MAX_SIDE * 2160;

/// Whether a picture may have this size: even, not empty and not absurd.
pub fn check_size(width: u32, height: u32) -> Result<()> {
    let sane = |side: u32| side > 0 && side <= MAX_SIDE;
    ensure!(
        sane(width) && sane(height) && width * height <= MAX_PIXELS,
        "a picture of {width}×{height} pixels is not supported"
    );
    ensure!(
        width.is_multiple_of(2) && height.is_multiple_of(2),
        "a picture of {width}×{height} pixels has an odd side"
    );
    Ok(())
}

/// A picture in the form codecs take: brightness for every pixel, and two color planes at
/// half the width and height. BT.709 in full range, the planes one after the other without
/// gaps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct I420 {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl I420 {
    /// Changes the size, which leaves the content undefined.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        check_size(width, height)?;
        self.resize_any(width, height);
        Ok(())
    }

    /// Without the limits of what can be shared; both sides still have to be even.
    pub(crate) fn resize_any(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.data
            .resize(width as usize * height as usize / 2 * 3, 0);
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// All three planes.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn planes(&self) -> [&[u8]; 3] {
        let luma = self.width as usize * self.height as usize;
        let (y, rest) = self.data.split_at(luma);
        let (u, v) = rest.split_at(luma / 4);
        [y, u, v]
    }

    pub fn planes_mut(&mut self) -> [&mut [u8]; 3] {
        let luma = self.width as usize * self.height as usize;
        let (y, rest) = self.data.split_at_mut(luma);
        let (u, v) = rest.split_at_mut(luma / 4);
        [y, u, v]
    }
}

/// One plane of a decoded picture.
#[derive(Clone, Copy, Debug)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    /// Bytes from one row to the next.
    pub stride: usize,
}

/// A decoded picture, still in the codec's memory. BT.709, colors at half the size.
#[derive(Clone, Copy, Debug)]
pub struct Decoded<'a> {
    pub width: u32,
    pub height: u32,
    pub y: Plane<'a>,
    pub u: Plane<'a>,
    pub v: Plane<'a>,
    /// Whether values use all of 0 to 255, or the narrower range television uses.
    pub full_range: bool,
}

/// Turns pictures of one size into a stream where each frame builds on the one before.
pub trait VideoEncoder: Send {
    /// Replaces `out` with the encoded picture. `keyframe` asks for one that needs none
    /// before it. Returns whether it is one: the first always is.
    fn encode(&mut self, picture: &I420, keyframe: bool, out: &mut Vec<u8>) -> Result<bool>;

    /// Whether encoding the last picture once more would hardly make it sharper.
    fn settled(&self) -> bool;

    fn set_bitrate(&mut self, bits_per_second: u32) -> Result<()>;
}

/// Turns a stream back into pictures. After an error it has to start over at a keyframe,
/// with a new decoder.
pub trait VideoDecoder: Send {
    /// Frames come from peers, so anything can be in them.
    fn decode(&mut self, frame: &[u8]) -> Result<Decoded<'_>>;
}
