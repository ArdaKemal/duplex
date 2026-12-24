//! Where a room's pixel art sits in its box: a whole number of device pixels per art
//! pixel, so the room stays as crisp as the bots, with scenery out to every corner. Plain
//! math, tested without a window.

/// Device pixels per art pixel never grow past this, so a big window does not turn the
/// room into a few huge blocks.
const MAX_ART: u32 = 7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// Top-left of the room in device pixels, on a whole pixel.
    pub left: f32,
    pub top: f32,
    /// Device pixels per art pixel.
    pub art: u32,
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// Top-left of the box the room was fitted into, in logical pixels, for placing
    /// elements inside it.
    pub origin: (f32, f32),
    /// Size of that box in logical pixels.
    pub size: (f32, f32),
}

/// Scenery is painted in steps of this many art pixels, so resizing a window rarely has to
/// paint it again.
const VIEW_STEP: i32 = 16;

impl Geometry {
    /// Fits the largest crisp `width`×`height` room (art pixels) into a box given in
    /// logical pixels, keeping `below` logical pixels free under it for the controls.
    /// Scenery fills whatever the room leaves over.
    pub fn fit(
        origin: (f32, f32),
        size: (f32, f32),
        scale: f32,
        (width, height): (u32, u32),
        below: f32,
    ) -> Self {
        let (dw, dh) = (size.0 * scale, (size.1 - below) * scale);
        let art = ((dw / width as f32).min(dh / height as f32).floor() as u32).clamp(1, MAX_ART);
        Self {
            left: (origin.0 * scale + (dw - (art * width) as f32) / 2.).round(),
            // A little low: extra sky or ceiling looks better than extra foreground.
            top: (origin.1 * scale + (dh - (art * height) as f32) * 0.6).round(),
            art,
            scale,
            origin,
            size,
        }
    }

    /// The part of the scene that covers a box of `size` logical pixels at [`Self::origin`],
    /// as `(x, y, width, height)` in art pixels.
    pub fn view(&self, size: (f32, f32)) -> (i32, i32, u32, u32) {
        let (x0, y0) = self.to_art(self.origin.0, self.origin.1);
        let (x1, y1) = self.to_art(self.origin.0 + size.0, self.origin.1 + size.1);
        let down = |v: f32| (v / VIEW_STEP as f32).floor() as i32 * VIEW_STEP;
        let up = |v: f32| (v / VIEW_STEP as f32).ceil() as i32 * VIEW_STEP;
        let (x, y) = (down(x0), down(y0));
        (x, y, (up(x1) - x).max(1) as u32, (up(y1) - y).max(1) as u32)
    }

    /// An art pixel position in logical window coordinates.
    pub fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (
            (self.left + x * self.art as f32) / self.scale,
            (self.top + y * self.art as f32) / self.scale,
        )
    }

    /// Art pixels in logical pixels.
    pub fn len(&self, art: f32) -> f32 {
        art * self.art as f32 / self.scale
    }

    /// The art pixel under a logical window position.
    pub fn to_art(self, x: f32, y: f32) -> (f32, f32) {
        (
            (x * self.scale - self.left) / self.art as f32,
            (y * self.scale - self.top) / self.art as f32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_crisp_above_the_controls() {
        let g = Geometry::fit((10., 20.), (1000., 640.), 1.5, (200, 180), 40.);
        // 1500×900 device pixels are left for the room: five art pixels per side.
        assert_eq!(g.art, 5);
        assert_eq!(g.left, 15. + 250.);
        assert_eq!(g.top, 30.);
        let (x, y) = g.at(3., 4.);
        let (ax, ay) = g.to_art(x, y);
        assert!((ax - 3.).abs() < 1e-3 && (ay - 4.).abs() < 1e-3);
        assert_eq!(g.len(2.), 2. * 5. / 1.5);
    }

    #[test]
    fn never_below_one_or_above_the_cap() {
        let art = |side: f32| Geometry::fit((0., 0.), (side, side), 1., (200, 180), 56.).art;
        assert_eq!(art(50.), 1);
        assert_eq!(art(9000.), MAX_ART);
    }

    #[test]
    fn the_view_reaches_every_corner() {
        for (w, h) in [(1187., 836.), (500., 900.), (2400., 700.), (120., 90.)] {
            for scale in [1., 1.25, 1.5, 2.] {
                let g = Geometry::fit((253., 88.), (w, h), scale, (272, 180), 56.);
                let (x, y, vw, vh) = g.view((w, h));
                let (left, top) = g.at(x as f32, y as f32);
                let (right, bottom) = g.at((x + vw as i32) as f32, (y + vh as i32) as f32);
                assert!(left <= 253.01 && top <= 88.01, "{w}x{h}@{scale}");
                assert!(
                    right >= 252.99 + w && bottom >= 87.99 + h,
                    "{w}x{h}@{scale}"
                );
            }
        }
    }
}
