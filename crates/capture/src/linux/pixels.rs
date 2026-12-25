//! Pixels as memory, without knowing where they come from.

/// Where a picture is within a larger one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// Copies a part of `from` into `to`, row after row without gaps. `swap` turns red, green,
/// blue into blue, green, red. Returns false when the part is empty or not all there.
pub fn copy(from: &[u8], stride: usize, part: Part, swap: bool, to: &mut Vec<u8>) -> bool {
    to.clear();
    let row = part.width * 4;
    let start = part.y * stride + part.x * 4;
    if row == 0 || part.height == 0 || part.x * 4 + row > stride {
        return false;
    }
    let Some(from) = from.get(start..start + (part.height - 1) * stride + row) else {
        return false;
    };
    to.reserve(row * part.height);
    for line in from.chunks(stride) {
        to.extend_from_slice(&line[..row]);
    }
    if swap {
        for pixel in to.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    true
}

/// A mouse pointer: colours that are already multiplied by their opacity, as 0xAARRGGBB.
pub struct Pointer<'a> {
    pub pixels: &'a [u32],
    pub width: usize,
    /// Its top left corner within the picture; may lie outside.
    pub x: i32,
    pub y: i32,
}

/// Draws the pointer onto a picture without gaps between its rows.
pub fn draw(pointer: &Pointer, picture: &mut [u8], width: usize) {
    if pointer.width == 0 || width == 0 {
        return;
    }
    let (rows, _) = picture.as_chunks_mut::<4>();
    for (line, y) in pointer.pixels.chunks(pointer.width).zip(pointer.y..) {
        let Some(row) = usize::try_from(y)
            .ok()
            .and_then(|y| rows.get_mut(y * width..(y + 1) * width))
        else {
            continue;
        };
        for (&color, x) in line.iter().zip(pointer.x..) {
            let Some(pixel) = usize::try_from(x).ok().and_then(|x| row.get_mut(x)) else {
                continue;
            };
            let [b, g, r, a] = color.to_le_bytes();
            let through = 255 - u32::from(a);
            for (under, over) in pixel.iter_mut().zip([b, g, r]) {
                let shows = (u32::from(*under) * through + 127) / 255;
                *under = over.saturating_add(shows as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PART: Part = Part {
        x: 1,
        y: 1,
        width: 2,
        height: 2,
    };

    #[test]
    fn a_part_is_copied_without_what_is_around_it() {
        // Three pixels by three rows, with four bytes of padding.
        let from: Vec<u8> = (0..48).collect();
        let mut to = vec![9; 3];
        assert!(copy(&from[..44], 16, PART, false, &mut to));
        assert_eq!(to, [&from[20..28], &from[36..44]].concat());
        assert!(copy(&from, 16, PART, true, &mut to));
        assert_eq!(to[..4], [22, 21, 20, 23]);
    }

    #[test]
    fn a_part_that_is_not_all_there_is_refused() {
        let from = [0; 48];
        let mut to = Vec::new();
        assert!(!copy(&from[..43], 16, PART, false, &mut to));
        assert!(!copy(&from, 11, PART, false, &mut to), "wider than a row");
        assert!(!copy(&from, 16, Part { width: 0, ..PART }, false, &mut to));
        assert!(!copy(&from, 16, Part { height: 0, ..PART }, false, &mut to));
    }

    #[test]
    fn a_pointer_covers_and_shines_through_and_may_hang_over_the_edge() {
        let mut picture = vec![100; 2 * 2 * 4];
        let pixels = [0xff_ff_00_00, 0x80_00_00_40, 0, 0xff_01_02_03];
        let mut pointer = Pointer {
            pixels: &pixels,
            width: 2,
            x: 0,
            y: 0,
        };
        draw(&pointer, &mut picture, 2);
        assert_eq!(picture[..3], [0, 0, 255]);
        assert_eq!(picture[4..7], [64 + 50, 50, 50]);
        assert_eq!(picture[8..11], [100; 3]);
        assert_eq!(picture[12..15], [3, 2, 1]);

        let mut picture = vec![100; 2 * 2 * 4];
        (pointer.x, pointer.y) = (-1, -1);
        draw(&pointer, &mut picture, 2);
        assert_eq!(picture[..3], [3, 2, 1]);
        assert!(picture[4..].iter().all(|&b| b == 100));
        (pointer.x, pointer.y) = (5, 5);
        draw(&pointer, &mut picture, 2);
        assert!(picture[4..].iter().all(|&b| b == 100));
    }
}
