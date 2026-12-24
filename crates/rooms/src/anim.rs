//! The moving parts of a room: one-color shapes that fade or drift on a loop, so a renderer
//! can hand them to the GPU once instead of redrawing the room every frame.

use crate::paint::{Image, Rgba};
use serde::Deserialize;

/// A run of pixels on one row of an animation's box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub x: u16,
    pub y: u16,
    pub len: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Motion {
    /// Fades from one opacity to another and back, easing in and out, every period.
    Pulse { period_ms: u32, from: f32, to: f32 },
    /// Moves by `dx`, `dy` art pixels while fading, then starts over: sparks, smoke, steam.
    Rise {
        period_ms: u32,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
        from: f32,
        to: f32,
    },
    /// Drifts by `dx`, `dy` and back, easing, fading between two opacities: fireflies.
    Wander {
        period_ms: u32,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
        from: f32,
        to: f32,
    },
}

impl Motion {
    /// Offset in art pixels and opacity `ms` into the loop; renderers that animate on
    /// their own only need this for previews and tests.
    pub fn at(&self, ms: u64) -> (f32, f32, f32) {
        let phase = |period: u32| (ms % u64::from(period.max(1))) as f32 / period.max(1) as f32;
        let back_and_forth = |t: f32| {
            let t = 1. - (2. * t - 1.).abs();
            // Ease in and out.
            if t < 0.5 {
                2. * t * t
            } else {
                1. - (-2. * t + 2.).powi(2) / 2.
            }
        };
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        match *self {
            Motion::Pulse {
                period_ms,
                from,
                to,
            } => (0., 0., lerp(from, to, back_and_forth(phase(period_ms)))),
            Motion::Rise {
                period_ms,
                dx,
                dy,
                from,
                to,
            } => {
                let t = phase(period_ms);
                (dx as f32 * t, dy as f32 * t, lerp(from, to, t))
            }
            Motion::Wander {
                period_ms,
                dx,
                dy,
                from,
                to,
            } => {
                let t = back_and_forth(phase(period_ms));
                (dx as f32 * t, dy as f32 * t, lerp(from, to, t))
            }
        }
    }
}

/// A one-color shape on a loop. Its box is in room art pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Anim {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub color: Rgba,
    pub runs: Vec<Run>,
    pub motion: Motion,
}

impl Anim {
    /// Turns everything drawn on `mask` into a shape of one color.
    pub fn from_mask(mask: &Image, color: Rgba, motion: Motion) -> Option<Self> {
        let mut runs = Vec::new();
        for y in 0..mask.height {
            let mut x = 0;
            while x < mask.width {
                let drawn = |x: u32| mask.pixels[(y * mask.width + x) as usize][3] > 0;
                if !drawn(x) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < mask.width && drawn(x) {
                    x += 1;
                }
                runs.push(Run {
                    x: start as u16,
                    y: y as u16,
                    len: (x - start) as u16,
                });
            }
        }
        (!runs.is_empty()).then_some(Self {
            x: mask.x,
            y: mask.y,
            width: mask.width,
            height: mask.height,
            color,
            runs,
            motion,
        })
    }

    /// Draws the shape into a still picture as it looks `ms` into its loop.
    pub fn stamp(&self, img: &mut Image, ms: u64) {
        let (dx, dy, alpha) = self.motion.at(ms);
        let [r, g, b, a] = self.color;
        let color = [r, g, b, (f32::from(a) * alpha.clamp(0., 1.)).round() as u8];
        for run in &self.runs {
            let x = self.x + i32::from(run.x) + dx.round() as i32;
            let y = self.y + i32::from(run.y) + dy.round() as i32;
            img.hline(x, y, i32::from(run.len), color);
        }
    }

    /// The shape as a crisp SVG one unit per art pixel, for renderers that rasterize SVG.
    pub fn svg(&self) -> String {
        use std::fmt::Write;
        let mut path = String::with_capacity(self.runs.len() * 16);
        for r in &self.runs {
            let _ = write!(path, "M{} {}h{}v1h-{}z", r.x, r.y, r.len, r.len);
        }
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" \
             viewBox=\"0 0 {w} {h}\" shape-rendering=\"crispEdges\">\
             <path d=\"{path}\" fill=\"#000\"/></svg>",
            w = self.width,
            h = self.height,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::rgb;

    #[test]
    fn masks_become_runs_and_svg() {
        let mut mask = Image::new(5, 6, 4, 2);
        mask.rect(5, 6, 2, 1, rgb(0xffffff));
        mask.rect(8, 7, 1, 1, rgb(0xffffff));
        let anim = Anim::from_mask(
            &mask,
            rgb(0xff8800),
            Motion::Pulse {
                period_ms: 500,
                from: 0.,
                to: 1.,
            },
        )
        .unwrap();
        assert_eq!(
            anim.runs,
            [Run { x: 0, y: 0, len: 2 }, Run { x: 3, y: 1, len: 1 }]
        );
        assert!(anim.svg().contains("M0 0h2v1h-2zM3 1h1v1h-1z"));
        assert!(Anim::from_mask(&Image::new(0, 0, 2, 2), rgb(0), anim.motion).is_none());
    }

    #[test]
    fn motions_loop() {
        let pulse = Motion::Pulse {
            period_ms: 1000,
            from: 0.2,
            to: 1.,
        };
        assert_eq!(pulse.at(0).2, 0.2);
        assert!((pulse.at(500).2 - 1.).abs() < 1e-5);
        assert_eq!(pulse.at(1000), pulse.at(0));
        let rise = Motion::Rise {
            period_ms: 1000,
            dx: 0,
            dy: -10,
            from: 1.,
            to: 0.,
        };
        assert_eq!(rise.at(500), (0., -5., 0.5));
    }
}
