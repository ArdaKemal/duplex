//! Between the pixels of a screen and the planes a codec takes: BT.709 colors, and a
//! smaller size when that is what was asked for. Split over a few threads by rows.

use crate::{
    Picture,
    codec::{Decoded, I420, MAX_PIXELS, MAX_SIDE},
};
use anyhow::{Result, ensure};
use std::{ops::Range, thread};

/// Pixels as a capture delivers them: blue, green, red and an unused byte.
#[derive(Clone, Copy, Debug)]
pub struct Pixels<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: usize,
    pub data: &'a [u8],
}

impl Pixels<'_> {
    fn check(&self) -> Result<()> {
        let row = self.width as usize * 4;
        ensure!(
            self.width >= 2 && self.height >= 2 && self.stride >= row,
            "a screen of {}×{} pixels cannot be shared",
            self.width,
            self.height
        );
        let len = self
            .stride
            .checked_mul(self.height as usize - 1)
            .and_then(|len| len.checked_add(row));
        ensure!(
            len.is_some_and(|len| len <= self.data.len()),
            "the captured picture is cut off"
        );
        Ok(())
    }
}

/// The size to send a source in: at most `height` rows, never larger than it is, in its own
/// shape. Always even; a source with an odd side loses its last row or column, because
/// squeezing it by one pixel would blur all the text.
pub fn target_size(width: u32, source_height: u32, height: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width.max(1)), f64::from(source_height.max(1)));
    let scale = (f64::from(height) / h)
        .min(f64::from(MAX_SIDE) / w)
        .min((f64::from(MAX_PIXELS) / (w * h)).sqrt())
        .min(1.);
    let even = |side: f64| ((side + 1e-6) as u32 / 2 * 2).max(2);
    if scale == 1. {
        return (even(w), even(h));
    }
    (even((w * scale).round()), even((h * scale).round()))
}

/// Small pictures are done before threads would have started.
fn bands(pixels: u32) -> usize {
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    let useful = match pixels {
        0..500_000 => 1,
        500_000..2_500_000 => 2,
        2_500_000..5_000_000 => 4,
        _ => 8,
    };
    useful.min(cores / 2).max(1)
}

/// Runs `work` for every item, on as many threads as there are.
fn in_parallel<T: Send>(items: Vec<T>, work: impl Fn(T) + Sync) {
    let mut items = items.into_iter();
    let Some(mine) = items.next() else { return };
    thread::scope(|scope| {
        for item in items {
            scope.spawn(|| work(item));
        }
        work(mine);
    });
}

/// Turns captured pixels into what the encoder takes. Keeps its buffers and tables between
/// pictures.
#[derive(Default)]
pub struct Converter {
    /// The picture in its own size, when it has to be made smaller.
    full: I420,
    luma: Option<Scaler>,
    chroma: Option<Scaler>,
}

impl Converter {
    /// Fills `out`, which has the size from [`target_size`].
    pub fn convert(&mut self, pixels: Pixels, out: &mut I420) -> Result<()> {
        pixels.check()?;
        let (width, height) = (pixels.width / 2 * 2, pixels.height / 2 * 2);
        if (width, height) == (out.width(), out.height()) {
            to_planes(pixels, out);
            return Ok(());
        }
        // Not checked against the codec's limits: a source may be larger than those.
        self.full.resize_any(width, height);
        to_planes(pixels, &mut self.full);
        let to = (out.width(), out.height());
        let from = (width, height);
        let luma = Scaler::keep(&mut self.luma, from, to);
        let chroma = Scaler::keep(
            &mut self.chroma,
            (from.0 / 2, from.1 / 2),
            (to.0 / 2, to.1 / 2),
        );
        let [y, u, v] = self.full.planes();
        let [out_y, out_u, out_v] = out.planes_mut();
        luma.run(y, out_y);
        chroma.run(u, out_u);
        chroma.run(v, out_v);
        Ok(())
    }
}

/// Fills `out` from the top left of `pixels`, which has at least its size.
fn to_planes(pixels: Pixels, out: &mut I420) {
    let width = out.width() as usize;
    // Whole pairs of rows for each thread, since a pair shares one row of colors.
    let pairs = (out.height() as usize / 2).div_ceil(bands(out.width() * out.height()));
    let [y, u, v] = out.planes_mut();
    let work = y
        .chunks_mut(width * 2 * pairs)
        .zip(u.chunks_mut(width / 2 * pairs))
        .zip(v.chunks_mut(width / 2 * pairs))
        .enumerate()
        .map(|(band, ((y, u), v))| (band * pairs * 2, y, u, v))
        .collect();
    in_parallel(
        work,
        |(first, y, u, v): (usize, &mut [u8], &mut [u8], &mut [u8])| {
            let rows = y
                .chunks_exact_mut(width * 2)
                .zip(u.chunks_exact_mut(width / 2))
                .zip(v.chunks_exact_mut(width / 2));
            for (pair, ((y, u), v)) in rows.enumerate() {
                let at = (first + pair * 2) * pixels.stride;
                let upper = &pixels.data[at..][..width * 4];
                let lower = &pixels.data[at + pixels.stride..][..width * 4];
                let (y0, y1) = y.split_at_mut(width);
                brightness(upper, y0);
                brightness(lower, y1);
                colors(upper, lower, u, v);
            }
        },
    );
}

/// In 256ths, so everything fits 16 bits and the compiler can do many pixels at once. The
/// factors of a gray pixel add up to exactly 256, or 0 for the colors.
fn brightness(row: &[u8], out: &mut [u8]) {
    for (pixel, y) in row.as_chunks::<4>().0.iter().zip(out) {
        let [b, g, r, _] = pixel.map(u16::from);
        *y = ((19 * b + 183 * g + 54 * r + 128) >> 8) as u8;
    }
}

fn colors(upper: &[u8], lower: &[u8], out_u: &mut [u8], out_v: &mut [u8]) {
    let squares = upper
        .as_chunks::<8>()
        .0
        .iter()
        .zip(lower.as_chunks::<8>().0);
    for ((a, b), (u, v)) in squares.zip(out_u.iter_mut().zip(out_v)) {
        let mean = |c: usize| {
            let sum = u16::from(a[c]) + u16::from(a[c + 4]) + u16::from(b[c]) + u16::from(b[c + 4]);
            ((sum + 2) >> 2) as i16
        };
        let (b, g, r) = (mean(0), mean(1), mean(2));
        *u = (((128 * b - 99 * g - 29 * r + 127) >> 8) + 128) as u8;
        *v = (((128 * r - 116 * g - 12 * b + 127) >> 8) + 128) as u8;
    }
}

/// Makes a plane smaller. Every new pixel weighs all old ones it covers and their
/// neighbors, so thin strokes of text get lighter instead of vanishing.
struct Scaler {
    from: (u32, u32),
    to: (u32, u32),
    columns: Weights,
    rows: Weights,
}

impl Scaler {
    fn keep(slot: &mut Option<Self>, from: (u32, u32), to: (u32, u32)) -> &Self {
        slot.take_if(|s| (s.from, s.to) != (from, to));
        slot.get_or_insert_with(|| Self {
            from,
            to,
            columns: Weights::new(from.0, to.0),
            rows: Weights::new(from.1, to.1),
        })
    }

    fn run(&self, from: &[u8], to: &mut [u8]) {
        let (old, new) = (self.from.0 as usize, self.to.0 as usize);
        let rows = (self.to.1 as usize).div_ceil(bands(self.from.0 * self.from.1));
        let work = to.chunks_mut(new * rows).enumerate().collect();
        in_parallel(work, |(band, to): (usize, &mut [u8])| {
            // One row in the old width and the new height.
            let mut sums = vec![0i32; old];
            let mut row = vec![0i16; old];
            for (y, to) in to.chunks_exact_mut(new).enumerate() {
                let (lines, weights) = self.rows.of(band * rows + y);
                sums.fill(0);
                for (line, &weight) in lines.zip(weights).filter(|&(_, &weight)| weight != 0) {
                    for (sum, &old) in sums.iter_mut().zip(&from[line * old..][..old]) {
                        *sum += i32::from(i16::from(old)) * i32::from(weight);
                    }
                }
                // Keep a few bits below the pixel's until the end. The weights exceed their
                // sum by too little for this to leave 16 bits.
                for (row, sum) in row.iter_mut().zip(&sums) {
                    *row = ((sum + (1 << (Weights::BITS - 7))) >> (Weights::BITS - 6)) as i16;
                }
                for (x, to) in to.iter_mut().enumerate() {
                    let (cells, weights) = self.columns.of(x);
                    let sum: i32 = match (row[cells.clone()].as_array(), weights.as_array()) {
                        // A fixed count, which the compiler turns into a few instructions.
                        (Some(row), Some(weights)) => weigh::<{ Weights::STEP }>(row, weights),
                        _ => row[cells]
                            .iter()
                            .zip(weights)
                            .map(|(&old, &weight)| i32::from(old) * i32::from(weight))
                            .sum(),
                    };
                    let half = 1 << (Weights::BITS + 5);
                    *to = ((sum + half) >> (Weights::BITS + 6)).clamp(0, 255) as u8;
                }
            }
        });
    }
}

fn weigh<const N: usize>(row: &[i16; N], weights: &[i16; N]) -> i32 {
    let mut sum = 0;
    for i in 0..N {
        sum += i32::from(row[i]) * i32::from(weights[i]);
    }
    sum
}

/// Which old positions make up each new one along a side, and how much each counts.
struct Weights {
    first: Vec<usize>,
    /// `taps` for each new position, adding up to `1 << BITS`.
    weights: Vec<i16>,
    taps: usize,
}

impl Weights {
    const BITS: u32 = 13;
    /// Uneven sizes use a multiple of this many, some of them weighing nothing.
    const STEP: usize = 8;

    fn new(from: u32, to: u32) -> Self {
        let ratio = f64::from(from) / f64::from(to);
        // Several whole pixels in one, as on a display scaled to 200%: their mean is what
        // the interface looked like without the scaling. Otherwise a cubic curve
        // (Catmull-Rom), which stays sharper than a mean of partly covered pixels.
        let whole = from.is_multiple_of(to);
        let reach = if whole { ratio / 2. } else { ratio * 2. };
        let taps = if whole {
            ratio as usize
        } else {
            ((reach * 2.).ceil() as usize + 1)
                .next_multiple_of(Self::STEP)
                .min(from as usize)
        };
        let curve = |x: f64| {
            let x = x.abs();
            if whole {
                1.
            } else if x < 1. {
                (1.5 * x - 2.5) * x * x + 1.
            } else if x < 2. {
                ((-0.5 * x + 2.5) * x - 4.) * x + 2.
            } else {
                0.
            }
        };
        let mut first = Vec::with_capacity(to as usize);
        let mut weights = Vec::with_capacity(to as usize * taps);
        for new in 0..to {
            // The middle of the new pixel, in old pixels.
            let middle = (f64::from(new) + 0.5) * ratio;
            let start = (middle - reach).round().max(0.) as usize;
            let start = start.min(from as usize - taps);
            let raw: Vec<f64> = (start..start + taps)
                .map(|old| curve((old as f64 + 0.5 - middle) / ratio))
                .collect();
            let sum: f64 = raw.iter().sum();
            let unit = f64::from(1 << Self::BITS);
            let at = weights.len();
            weights.extend(raw.iter().map(|w| (w / sum * unit).round() as i16));
            // Rounding must not make a white page gray.
            let off = (1 << Self::BITS) - weights[at..].iter().map(|&w| i32::from(w)).sum::<i32>();
            let largest = (at..weights.len()).max_by_key(|&i| weights[i]);
            if let Some(largest) = largest {
                weights[largest] += off as i16;
            }
            first.push(start);
        }
        Self {
            first,
            weights,
            taps,
        }
    }

    fn of(&self, new: usize) -> (Range<usize>, &[i16]) {
        let first = self.first[new];
        (
            first..first + self.taps,
            &self.weights[new * self.taps..][..self.taps],
        )
    }
}

/// Turns a decoded picture into pixels for the screen.
pub fn to_pixels(from: Decoded) -> Picture {
    let (width, height) = (from.width as usize, from.height as usize);
    let mut pixels = vec![0u8; width * height * 4];
    let pairs = (height / 2).div_ceil(bands(from.width * from.height));
    let work = pixels.chunks_mut(width * 8 * pairs).enumerate().collect();
    in_parallel(work, |(band, out): (usize, &mut [u8])| {
        for (y, out) in out.chunks_exact_mut(width * 4).enumerate() {
            let y = band * pairs * 2 + y;
            let luma = &from.y.data[y * from.y.stride..][..width];
            let u = &from.u.data[y / 2 * from.u.stride..][..width / 2];
            let v = &from.v.data[y / 2 * from.v.stride..][..width / 2];
            if from.full_range {
                pixel_row::<true>(luma, u, v, out);
            } else {
                pixel_row::<false>(luma, u, v, out);
            }
        }
    });
    Picture {
        width: from.width,
        height: from.height,
        pixels,
    }
}

fn pixel_row<const FULL: bool>(y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) {
    let colors = u.iter().zip(v);
    let pairs = out
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip(y.as_chunks::<2>().0);
    for ((out, y), (&u, &v)) in pairs.zip(colors) {
        let (u, v) = (i16::from(u) - 128, i16::from(v) - 128);
        // In 128ths for the full range and 64ths for the other, which has larger factors.
        let (blue, green, red) = if FULL {
            (238 * u + 64, -24 * u - 60 * v + 64, 202 * v + 64)
        } else {
            (135 * u + 32, -14 * u - 34 * v + 32, 115 * v + 32)
        };
        let shift = if FULL { 7 } else { 6 };
        for (out, &y) in out.as_chunks_mut::<4>().0.iter_mut().zip(y) {
            let y = if FULL {
                i16::from(y)
            } else {
                // 255 / 219, for values from 16.
                (((i32::from(y) - 16) * 298 + 128) >> 8) as i16
            };
            let shade = |color: i16| (y + (color >> shift)).clamp(0, 255) as u8;
            *out = [shade(blue), shade(green), shade(red), 255];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Plane;

    fn pixels(width: u32, height: u32, data: &[u8]) -> Pixels<'_> {
        Pixels {
            width,
            height,
            stride: width as usize * 4,
            data,
        }
    }

    fn view(picture: &I420) -> Decoded<'_> {
        let width = picture.width() as usize;
        let [y, u, v] = picture.planes();
        let plane = |data, stride| Plane { data, stride };
        Decoded {
            width: picture.width(),
            height: picture.height(),
            y: plane(y, width),
            u: plane(u, width / 2),
            v: plane(v, width / 2),
            full_range: true,
        }
    }

    fn convert(from: Pixels, height: u32) -> I420 {
        let (w, h) = target_size(from.width, from.height, height);
        let mut out = I420::default();
        out.resize(w, h).unwrap();
        Converter::default().convert(from, &mut out).unwrap();
        out
    }

    #[test]
    fn sizes_keep_the_shape_and_never_grow() {
        assert_eq!(target_size(1920, 1080, 2160), (1920, 1080));
        assert_eq!(target_size(3840, 2160, 1080), (1920, 1080));
        assert_eq!(target_size(2560, 1440, 1080), (1920, 1080));
        assert_eq!(target_size(1366, 768, 720), (1280, 720));
        assert_eq!(target_size(1081, 733, 1080), (1080, 732));
        assert_eq!(target_size(1, 1, 480), (2, 2));
        for (w, h) in [(7680, 4320), (20_000, 300), (65_000, 65_000), (3, 50_000)] {
            let (w, h) = target_size(w, h, 2160);
            crate::codec::check_size(w, h).unwrap();
        }
    }

    #[test]
    fn colors_survive_the_way_there_and_back() {
        for color in [
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [30, 200, 90],
            [200, 40, 250],
        ] {
            let [b, g, r] = color;
            // The unused byte must not matter.
            let data = [b, g, r, 7].repeat(16 * 16);
            let back = to_pixels(view(&convert(pixels(16, 16, &data), 480)));
            for pixel in back.pixels.as_chunks::<4>().0 {
                for (have, want) in pixel.iter().zip([b, g, r, 255]) {
                    assert!(have.abs_diff(want) <= 2, "{color:?} became {pixel:?}");
                }
            }
        }
    }

    #[test]
    fn television_range_is_understood() {
        let (y, c) = ([235u8; 4], [128u8]);
        let plane = |data, stride| Plane { data, stride };
        let picture = to_pixels(Decoded {
            width: 2,
            height: 2,
            y: plane(&y, 2),
            u: plane(&c, 1),
            v: plane(&c, 1),
            full_range: false,
        });
        assert_eq!(picture.pixels, [255; 16]);
    }

    #[test]
    fn shrinking_keeps_white_white_and_thin_lines_visible() {
        for (width, height, to) in [(640, 960, 480), (500, 722, 480), (854, 1080, 480)] {
            let white = vec![255u8; (width * height * 4) as usize];
            let out = convert(pixels(width, height, &white), to);
            assert!(out.planes()[0].iter().all(|&y| y == 255));

            // One black column in every eight.
            let lines: Vec<u8> = (0..width * height)
                .flat_map(|i| [if i % width % 8 == 0 { 0 } else { 255 }; 4])
                .collect();
            let out = convert(pixels(width, height, &lines), to);
            let row = &out.planes()[0][..out.width() as usize];
            for part in row.as_chunks::<8>().0 {
                assert!(part.iter().any(|&y| y < 190), "a line vanished: {part:?}");
            }
        }
    }

    #[test]
    fn half_the_size_is_the_mean_of_whole_pixels() {
        // A checkerboard of 2×2 squares becomes one of single pixels, without any gray.
        let data: Vec<u8> = (0..960u32 * 960)
            .flat_map(|i| {
                [if (i % 960 / 2 + i / 960 / 2) % 2 == 0 {
                    0
                } else {
                    255
                }; 4]
            })
            .collect();
        let out = convert(pixels(960, 960, &data), 480);
        for (i, &y) in out.planes()[0].iter().enumerate() {
            assert_eq!(y, if (i % 480 + i / 480) % 2 == 0 { 0 } else { 255 });
        }
    }

    #[test]
    fn padded_rows_and_odd_sizes_are_cropped() {
        let stride = 40;
        let mut data = vec![9u8; stride * 5];
        for y in 0..4 {
            data[y * stride..][..16].fill(200);
        }
        let from = Pixels {
            width: 5,
            height: 5,
            stride,
            data: &data,
        };
        let out = convert(from, 480);
        assert_eq!((out.width(), out.height()), (4, 4));
        assert!(out.planes()[0].iter().all(|&y| y == 200));

        let cut = Pixels {
            data: &data[..stride * 4],
            ..from
        };
        assert!(Converter::default().convert(cut, &mut out.clone()).is_err());
    }
}
