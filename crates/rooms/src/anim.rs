//! The moving parts of a room: one-color shapes that fade or drift on a loop, so a renderer
//! can hand them to the GPU once instead of redrawing the room every frame.

use crate::{
    paint::{Image, Rgba},
    plan::Tile,
    when::When,
};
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
    /// Turns `degrees` to one side and the other, easing: a lantern, a sign, a pendulum.
    Swing {
        period_ms: u32,
        degrees: f32,
        #[serde(default = "solid")]
        from: f32,
        #[serde(default = "solid")]
        to: f32,
    },
    /// Goes from one size to another and back, easing: flames, breathing. Sizes are width
    /// and height, and 1 is as drawn.
    Grow {
        period_ms: u32,
        size_from: (f32, f32),
        size_to: (f32, f32),
        #[serde(default = "solid")]
        from: f32,
        #[serde(default = "solid")]
        to: f32,
    },
}

fn solid() -> f32 {
    1.
}

/// How a shape looks at one moment: scaled, then turned, both around the middle of its box,
/// then moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    /// In art pixels.
    pub dx: f32,
    pub dy: f32,
    pub alpha: f32,
    pub scale: (f32, f32),
    /// Clockwise, in degrees.
    pub turn: f32,
}

impl Motion {
    /// The two poses it goes between, and whether it comes back the way it went, easing in
    /// and out, or starts over at a steady pace.
    pub fn ends(&self) -> (Pose, Pose, bool) {
        let pose = |alpha| Pose {
            dx: 0.,
            dy: 0.,
            alpha,
            scale: (1., 1.),
            turn: 0.,
        };
        let moved = |alpha, dx, dy| Pose {
            dx: dx as f32,
            dy: dy as f32,
            ..pose(alpha)
        };
        match *self {
            Motion::Pulse { from, to, .. } => (pose(from), pose(to), true),
            Motion::Rise {
                dx, dy, from, to, ..
            } => (pose(from), moved(to, dx, dy), false),
            Motion::Wander {
                dx, dy, from, to, ..
            } => (pose(from), moved(to, dx, dy), true),
            Motion::Swing {
                degrees, from, to, ..
            } => {
                let turned = |alpha, turn| Pose {
                    turn,
                    ..pose(alpha)
                };
                (turned(from, -degrees), turned(to, degrees), true)
            }
            Motion::Grow {
                size_from,
                size_to,
                from,
                to,
                ..
            } => {
                let sized = |alpha, scale| Pose {
                    scale,
                    ..pose(alpha)
                };
                (sized(from, size_from), sized(to, size_to), true)
            }
        }
    }

    pub fn period_ms(&self) -> u32 {
        match *self {
            Motion::Pulse { period_ms, .. }
            | Motion::Rise { period_ms, .. }
            | Motion::Wander { period_ms, .. }
            | Motion::Swing { period_ms, .. }
            | Motion::Grow { period_ms, .. } => period_ms,
        }
    }

    /// The pose `ms` into the loop; renderers that animate on their own only need this for
    /// previews and tests.
    pub fn at(&self, ms: u64) -> Pose {
        let (from, to, back) = self.ends();
        let period = self.period_ms().max(1);
        let mut t = (ms % u64::from(period)) as f32 / period as f32;
        if back {
            t = 1. - (2. * t - 1.).abs();
            // Ease in and out.
            t = if t < 0.5 {
                2. * t * t
            } else {
                1. - (-2. * t + 2.).powi(2) / 2.
            };
        }
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        Pose {
            dx: lerp(from.dx, to.dx),
            dy: lerp(from.dy, to.dy),
            alpha: lerp(from.alpha, to.alpha),
            scale: (
                lerp(from.scale.0, to.scale.0),
                lerp(from.scale.1, to.scale.1),
            ),
            turn: lerp(from.turn, to.turn),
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
    /// The floor row it belongs to: over whoever is behind that row, and under everyone on it
    /// or in front of it. Without one it is over everyone.
    pub row: Option<u8>,
    /// Always shows without one.
    pub when: Option<When>,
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
            row: None,
            when: None,
        })
    }

    /// Makes the box reach evenly around `pivot`, a room pixel, so the shape turns and grows
    /// around it, and wide enough that no moment of the motion leaves it.
    pub(crate) fn fit_around(&mut self, pivot: Option<(i32, i32)>) {
        let (w, h) = (self.width as i32, self.height as i32);
        // Doubled, because the middle of an even box is between two pixels.
        let (mx, my) = match pivot {
            Some((x, y)) => (2 * (x - self.x) + 1, 2 * (y - self.y) + 1),
            None => (w, h),
        };
        let (from, to, _) = self.motion.ends();
        // How far the box's corners are from the middle at most.
        let (rx, ry) = (mx.max(2 * w - mx) as f32, my.max(2 * h - my) as f32);
        let (rx, ry) = if from.turn == to.turn {
            let most = |a: f32, b: f32| a.max(b).max(1.);
            (
                rx * most(from.scale.0, to.scale.0),
                ry * most(from.scale.1, to.scale.1),
            )
        } else {
            (rx.hypot(ry), rx.hypot(ry))
        };
        // Whole pixels on every side of the shape.
        let out = |reach: f32, middle: i32| ((reach.ceil() as i32 - middle + 1) / 2).max(0);
        let (left, top) = (out(rx, mx), out(ry, my));
        for run in &mut self.runs {
            run.x += left as u16;
            run.y += top as u16;
        }
        self.x -= left;
        self.y -= top;
        self.width = (2 * left + mx) as u32;
        self.height = (2 * top + my) as u32;
    }

    /// Whether it shows for `people`; see [`When::holds`].
    pub fn shows(&self, people: &[(Tile, bool)]) -> bool {
        self.when.as_ref().is_none_or(|w| w.holds(people))
    }

    /// Draws the shape into a still picture as it looks `ms` into its loop.
    pub fn stamp(&self, img: &mut Image, ms: u64) {
        let pose = self.motion.at(ms);
        let [r, g, b, a] = self.color;
        let color = [
            r,
            g,
            b,
            (f32::from(a) * pose.alpha.clamp(0., 1.)).round() as u8,
        ];
        let (dx, dy) = (pose.dx.round() as i32, pose.dy.round() as i32);
        if pose.turn == 0. && pose.scale == (1., 1.) {
            for run in &self.runs {
                let x = self.x + i32::from(run.x) + dx;
                let y = self.y + i32::from(run.y) + dy;
                img.hline(x, y, i32::from(run.len), color);
            }
            return;
        }
        if pose.scale.0 <= 0. || pose.scale.1 <= 0. {
            return;
        }
        // Look up where each pixel of the box comes from.
        let mut shape = Image::new(0, 0, self.width, self.height);
        for run in &self.runs {
            shape.hline(run.x.into(), run.y.into(), run.len.into(), color);
        }
        let (cx, cy) = (self.width as f32 / 2., self.height as f32 / 2.);
        let (sin, cos) = pose.turn.to_radians().sin_cos();
        for y in 0..self.height as i32 {
            for x in 0..self.width as i32 {
                let (px, py) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let sx = (px * cos + py * sin) / pose.scale.0 + cx;
                let sy = (py * cos - px * sin) / pose.scale.1 + cy;
                let drawn = shape.get(sx.floor() as i32, sy.floor() as i32);
                if drawn[3] > 0 {
                    img.put(self.x + x + dx, self.y + y + dy, drawn);
                }
            }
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
        assert_eq!(pulse.at(0).alpha, 0.2);
        assert!((pulse.at(500).alpha - 1.).abs() < 1e-5);
        assert_eq!(pulse.at(1000), pulse.at(0));
        let rise = Motion::Rise {
            period_ms: 1000,
            dx: 0,
            dy: -10,
            from: 1.,
            to: 0.,
        };
        let half = rise.at(500);
        assert_eq!((half.dx, half.dy, half.alpha), (0., -5., 0.5));
    }

    /// A 2×9 rod hanging from its top left pixel.
    fn rod(motion: Motion) -> Anim {
        let mut mask = Image::new(10, 20, 2, 9);
        mask.rect(10, 20, 2, 9, rgb(0xffffff));
        let mut rod = Anim::from_mask(&mask, rgb(0xffffff), motion).unwrap();
        rod.fit_around(Some((10, 20)));
        rod
    }

    fn drawn(anim: &Anim, ms: u64) -> Vec<(i32, i32)> {
        let mut img = Image::new(-40, -40, 120, 120);
        anim.stamp(&mut img, ms);
        let places = img.rows().flat_map(|y| img.columns().map(move |x| (x, y)));
        places.filter(|&(x, y)| img.get(x, y)[3] > 0).collect()
    }

    #[test]
    fn swinging_turns_around_the_pivot_inside_the_box() {
        let rod = rod(Motion::Swing {
            period_ms: 1000,
            degrees: 90.,
            from: 1.,
            to: 1.,
        });
        // The pivot's middle is the box's middle.
        assert_eq!(rod.x as f32 + rod.width as f32 / 2., 10.5);
        assert_eq!(rod.y as f32 + rod.height as f32 / 2., 20.5);
        // Hanging, halfway through a pass.
        let still = drawn(&rod, 250);
        assert_eq!(still.len(), 18);
        assert!(
            still
                .iter()
                .all(|&(x, y)| (10..12).contains(&x) && (20..29).contains(&y))
        );
        // Turned back a quarter, what hung down points right.
        let turned = drawn(&rod, 0);
        assert_eq!(turned.len(), 18);
        assert!(turned.contains(&(18, 20)) && !turned.contains(&(10, 28)));
        for ms in (0..1000).step_by(50) {
            for (x, y) in drawn(&rod, ms) {
                assert!((rod.x..rod.x + rod.width as i32).contains(&x));
                assert!((rod.y..rod.y + rod.height as i32).contains(&y));
            }
        }
    }

    #[test]
    fn growing_keeps_the_pivot_in_place() {
        let rod = rod(Motion::Grow {
            period_ms: 1000,
            size_from: (1., 1.),
            size_to: (1., 2.),
            from: 1.,
            to: 1.,
        });
        assert_eq!(drawn(&rod, 0).len(), 18);
        let tall = drawn(&rod, 500);
        assert!(tall.contains(&(10, 20)) && tall.contains(&(10, 36)));
        assert!(!tall.contains(&(10, 18)));
    }
}
