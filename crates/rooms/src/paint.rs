//! A tiny pixel canvas: rectangles, copies and alpha blending, which is all it takes to put a
//! room together.

/// Straight (not premultiplied) RGBA.
pub type Rgba = [u8; 4];

pub const CLEAR: Rgba = [0, 0, 0, 0];

/// An opaque color from `0xRRGGBB`.
pub const fn rgb(hex: u32) -> Rgba {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255]
}

/// A see-through color from `0xRRGGBB` and an alpha.
pub const fn rgba(hex: u32, alpha: u8) -> Rgba {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, alpha]
}

/// A rectangle of pixels placed somewhere in the room. Every drawing call takes room
/// coordinates and clips to the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Rgba>,
}

impl Image {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
            pixels: vec![CLEAR; (width * height) as usize],
        }
    }

    /// The columns this image covers, in room coordinates.
    pub fn columns(&self) -> std::ops::Range<i32> {
        self.x..self.x + self.width as i32
    }

    /// The rows this image covers, in room coordinates.
    pub fn rows(&self) -> std::ops::Range<i32> {
        self.y..self.y + self.height as i32
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let (lx, ly) = (x - self.x, y - self.y);
        (lx >= 0 && ly >= 0 && (lx as u32) < self.width && (ly as u32) < self.height)
            .then(|| ly as usize * self.width as usize + lx as usize)
    }

    pub fn get(&self, x: i32, y: i32) -> Rgba {
        self.index(x, y).map_or(CLEAR, |i| self.pixels[i])
    }

    /// Lays a color over a pixel.
    pub fn put(&mut self, x: i32, y: i32, color: Rgba) {
        let Some(i) = self.index(x, y) else { return };
        let under = self.pixels[i];
        self.pixels[i] = over(color, under);
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        for py in y..y + h {
            for px in x..x + w {
                self.put(px, py, color);
            }
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, color: Rgba) {
        self.rect(x, y, w, 1, color);
    }

    /// A piece of this image as its own image.
    pub fn crop(&self, x: i32, y: i32, width: u32, height: u32) -> Image {
        let mut part = Image::new(x, y, width, height);
        part.blit(self);
        part
    }

    /// Lays another image over this one where they overlap.
    pub fn blit(&mut self, top: &Image) {
        for ly in 0..top.height as i32 {
            for lx in 0..top.width as i32 {
                let c = top.pixels[(ly as u32 * top.width + lx as u32) as usize];
                if c[3] > 0 {
                    self.put(top.x + lx, top.y + ly, c);
                }
            }
        }
    }

    /// The part of this image above row `y`, trimmed to what is drawn, if anything is.
    pub fn above(&self, y: i32) -> Option<Image> {
        let rows = (y - self.y).clamp(0, self.height as i32);
        let drawn = |px: i32, py: i32| self.get(px, py)[3] > 0;
        let mut bounds: Option<(i32, i32, i32, i32)> = None;
        for py in self.y..self.y + rows {
            for px in self.x..self.x + self.width as i32 {
                if drawn(px, py) {
                    let b = bounds.get_or_insert((px, py, px, py));
                    *b = (b.0.min(px), b.1.min(py), b.2.max(px), b.3.max(py));
                }
            }
        }
        let (x0, y0, x1, y1) = bounds?;
        let mut part = Image::new(x0, y0, (x1 - x0 + 1) as u32, (y1 - y0 + 1) as u32);
        for py in y0..=y1 {
            for px in x0..=x1 {
                let c = self.get(px, py);
                if c[3] > 0 {
                    part.put(px, py, c);
                }
            }
        }
        Some(part)
    }
}

/// Source-over blending of straight-alpha colors.
fn over(top: Rgba, under: Rgba) -> Rgba {
    let ta = u32::from(top[3]);
    if ta == 255 || under[3] == 0 {
        return top;
    }
    if ta == 0 {
        return under;
    }
    let ua = u32::from(under[3]) * (255 - ta) / 255;
    let a = ta + ua;
    let ch = |t: u8, u: u8| ((u32::from(t) * ta + u32::from(u) * ua) / a) as u8;
    [
        ch(top[0], under[0]),
        ch(top[1], under[1]),
        ch(top[2], under[2]),
        a as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending_and_clipping() {
        let mut img = Image::new(10, 10, 4, 4);
        img.rect(8, 8, 4, 4, rgb(0xff0000));
        assert_eq!(img.get(10, 10), rgb(0xff0000));
        assert_eq!(img.get(12, 12), CLEAR);
        img.put(10, 10, rgba(0x0000ff, 128));
        let p = img.get(10, 10);
        assert_eq!(p[3], 255);
        assert!(p[0] > 100 && p[2] > 100);
        // Outside the image nothing happens.
        img.put(0, 0, rgb(0xffffff));
        assert_eq!(img.get(0, 0), CLEAR);
    }

    #[test]
    fn above_keeps_only_drawn_rows_over_the_line() {
        let mut img = Image::new(0, 0, 8, 8);
        img.rect(2, 1, 3, 6, rgb(0x00ff00));
        let part = img.above(4).unwrap();
        assert_eq!((part.x, part.y, part.width, part.height), (2, 1, 3, 3));
        assert!(img.above(1).is_none());
    }
}
