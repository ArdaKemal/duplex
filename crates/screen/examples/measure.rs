//! Measures sharing something like a page of code: scrolling for most of the time, and
//! jumping to another place twice a second.
//!
//! `cargo run --release -p duplex-screen --example measure [height] [fps] [source height]`

use anyhow::Result;
use duplex_screen::{
    AomDecoder, AomEncoder, FrameRate, Quality, Resolution,
    codec::{Decoded, I420, VideoDecoder, VideoEncoder},
    color::{Converter, Pixels, target_size, to_pixels},
};
use std::time::{Duration, Instant};

/// How long to encode at each quality, not counting the rest.
const BUDGET: Duration = Duration::from_millis(2500);
const FRAMES: u32 = 150;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1).map(|arg| arg.parse::<u32>());
    let height = args.next().transpose()?;
    let fps = args.next().transpose()?;
    let source = args.next().transpose()?;
    println!("                  ---------- sharing, ms ----------   -- watching, ms --");
    println!(
        "quality   frames  convert  scroll    jump    first    decode     pixels   Mbit/s     dB  keeps up"
    );
    for resolution in Resolution::ALL {
        for frame_rate in FrameRate::ALL {
            if height.is_none_or(|h| h == resolution.height())
                && fps.is_none_or(|f| f == frame_rate.fps())
            {
                let quality = Quality {
                    resolution,
                    frame_rate,
                };
                measure(quality, source.unwrap_or(resolution.height()))?;
            }
        }
    }
    Ok(())
}

fn measure(quality: Quality, height: u32) -> Result<()> {
    let fps = quality.frame_rate.fps();
    let width = (height * 16 / 9).next_multiple_of(2);
    let rows = height * 3;
    let stride = width as usize * 4;
    let page = page(width, rows);

    let to = target_size(width, height, quality.resolution.height());
    let mut converter = Converter::default();
    let mut picture = I420::default();
    picture.resize(to.0, to.1)?;
    let mut encoder = AomEncoder::new(to.0, to.1, fps, quality.bitrate())?;
    let mut decoder = AomDecoder::new()?;
    let mut data = Vec::new();

    let mut convert = Duration::ZERO;
    let (mut first, mut scrolls, mut jumps) = (Duration::ZERO, Mean::default(), Mean::default());
    let mut decode = Duration::ZERO;
    let mut pixels = Duration::ZERO;
    let mut bytes = 0;
    let mut frames = 0;
    let mut closeness = 0.;
    for frame in 0..FRAMES {
        let jump = frame / (fps / 2);
        // 900 lines of pixels a second at 1080p.
        let scrolled = frame * height / fps * 5 / 6;
        let top = (jump * 977 + scrolled) % (rows - height);
        let shown = Pixels {
            width,
            height,
            stride,
            data: &page[top as usize * stride..][..height as usize * stride],
        };
        convert += timed(|| converter.convert(shown, &mut picture))?.1;
        let time = timed(|| encoder.encode(&picture, false, &mut data))?.1;
        match frame {
            0 => first = time,
            _ if frame.is_multiple_of(fps / 2) => jumps.add(time),
            _ => scrolls.add(time),
        }
        frames += 1;
        let (decoded, time) = timed(|| decoder.decode(&data))?;
        decode += time;
        closeness += decibels(&picture, &decoded);
        pixels += timed(|| Ok(to_pixels(decoded)))?.1;
        bytes += data.len();
        if first + scrolls.sum + jumps.sum > BUDGET {
            break;
        }
    }

    let ms = |time: Duration| time.as_secs_f64() * 1000.;
    let interval = Duration::from_secs(1) / fps;
    let (convert, scroll, jump) = (convert / frames, scrolls.get(), jumps.get());
    println!(
        "{:>5}p{fps}  {frames:>5} {:>8.1} {:>7.1} {:>7.1} {:>8.1}  {:>8.1}   {:>8.1} {:>8.2} {:>6.1}  {}",
        to.1,
        ms(convert),
        ms(scroll),
        ms(jump),
        ms(first),
        ms(decode / frames),
        ms(pixels / frames),
        bytes as f64 * 8. / 1e6 / f64::from(frames) * f64::from(fps),
        closeness / f64::from(frames),
        if convert + jump < interval {
            "yes".into()
        } else if convert + scroll < interval {
            let late = (convert + jump).as_secs_f64() / interval.as_secs_f64();
            format!("scrolling; a jump takes {late:.1} frames")
        } else {
            format!("no, {:.0} fps", 1. / (convert + scroll).as_secs_f64())
        },
    );
    Ok(())
}

#[derive(Default)]
struct Mean {
    sum: Duration,
    count: u32,
}

impl Mean {
    fn add(&mut self, time: Duration) {
        self.sum += time;
        self.count += 1;
    }

    fn get(&self) -> Duration {
        self.sum / self.count.max(1)
    }
}

fn timed<T>(work: impl FnOnce() -> Result<T>) -> Result<(T, Duration)> {
    let start = Instant::now();
    Ok((work()?, start.elapsed()))
}

/// How close the brightness is to the original; 40 and more looks the same.
fn decibels(picture: &I420, decoded: &Decoded) -> f64 {
    let luma = picture.planes()[0];
    let rows = luma.chunks_exact(picture.width() as usize);
    let error: u64 = rows
        .zip(decoded.y.data.chunks(decoded.y.stride))
        .flat_map(|(a, b)| a.iter().zip(b))
        .map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2))
        .sum();
    10. * (255. * 255. * luma.len() as f64 / error.max(1) as f64).log10()
}

/// Lines of small letters in a few colors on a dark ground, indented like code. The shapes
/// are made up, with soft edges like real ones.
fn page(width: u32, height: u32) -> Vec<u8> {
    const LETTER: (u32, u32) = (9, 20);
    const COLORS: [[u32; 3]; 5] = [
        [212, 212, 212],
        [214, 156, 86],
        [120, 145, 206],
        [85, 153, 106],
        [170, 220, 220],
    ];
    const GROUND: u32 = 30;
    let random = |a: u32, b: u32| {
        let mut x = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B);
        x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
        x ^ x >> 13
    };
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let (line, row) = (y / LETTER.1, y % LETTER.1);
        let indent = random(line, 1) % 5 * 4 + 6;
        let end = indent + random(line, 2) % 70;
        for x in 0..width {
            let (place, column) = (x / LETTER.0 % 210, x % LETTER.0);
            let letter = random(place, line * 7 + x / LETTER.0 / 210) % 40;
            let word = random(place / 6, line + 1000);
            let inside = (indent..end).contains(&place)
                && letter > 5
                && (4..16).contains(&row)
                && (1..8).contains(&column);
            // Strokes of the letter on a grid of 3 by 4, with soft sides.
            let ink = if inside && random(letter, (row - 4) / 3 * 3 + (column - 1) / 3) & 1 == 1 {
                if (column - 1).is_multiple_of(3) {
                    140
                } else {
                    255
                }
            } else {
                0
            };
            let color = COLORS[word as usize % COLORS.len()];
            data.extend(color.map(|c| ((c * ink + GROUND * (255 - ink)) / 255) as u8));
            data.push(0);
        }
    }
    data
}
