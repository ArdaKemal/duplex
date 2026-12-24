//! PNGs as [`Image`]s.

use crate::paint::Image;
use anyhow::{Context, Result, bail, ensure};
use std::io::Cursor;

/// Decodes a PNG whose sides are at most `max`, refusing bigger ones before unpacking them.
pub fn decode(bytes: &[u8], max: (u32, u32)) -> Result<Image> {
    let limits = png::Limits {
        bytes: 32 * 1024 * 1024,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let (width, height) = decoder.read_header_info().context("not a PNG")?.size();
    ensure!(
        width <= max.0 && height <= max.1,
        "it is {width}×{height}, the most is {}×{}",
        max.0,
        max.1
    );
    let mut reader = decoder.read_info().context("not a PNG")?;
    let size = reader.output_buffer_size().context("too big")?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data).context("a broken PNG")?;
    let data = &data[..info.buffer_size()];
    let mut image = Image::new(0, 0, width, height);
    match info.color_type {
        png::ColorType::Rgba => {
            for (out, &[r, g, b, a]) in image.pixels.iter_mut().zip(data.as_chunks().0) {
                *out = [r, g, b, a];
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (out, &[v, a]) in image.pixels.iter_mut().zip(data.as_chunks().0) {
                *out = [v, v, v, a];
            }
        }
        other => bail!("unexpected colors: {other:?}"),
    }
    Ok(image)
}
