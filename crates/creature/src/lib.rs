//! Procedural pixel creatures: every Duplex user gets one small, cute robot derived from their
//! identity key. Nothing is stored or synced; every peer regenerates the same creature from the
//! same key, so it is permanent for as long as the identity is.
//!
//! The crate knows nothing about the UI. It returns a [`Sprite`] of pixel classes and the
//! [`Colors`] for a [`Theme`]; the app paints them.

mod bot;
mod color;
mod dice;
mod sprite;

pub use color::{Colors, Rgb, Theme};
pub use sprite::{Facing, Pixel, Pose, SIZE, Sprite, talking};

use std::ops::Range;

/// Domain separation for the seed. Changing the generator in a way that alters existing
/// creatures must bump this version, or everyone's creature silently changes.
const CONTEXT: &str = "duplex 2026-12-24 creature v1";

#[derive(Clone, Debug)]
pub struct Creature {
    /// Every pose, for each way of facing.
    sprites: [[Sprite; 3]; 4],
    hues: color::Hues,
    portrait: Range<usize>,
}

impl Creature {
    /// Generates the creature for an identity: pass the user's account public key, so every
    /// device of the same user shows the same creature.
    pub fn from_identity(identity: &[u8]) -> Self {
        let mut dice = dice::Dice::new(CONTEXT, identity);
        let genome = bot::Genome::roll(&mut dice);
        let hues = color::Hues::roll(&mut dice);
        let sprites = [Facing::Front, Facing::Left, Facing::Right, Facing::Back].map(|facing| {
            [Pose::Idle, Pose::Talk, Pose::Squash].map(|pose| genome.draw(facing, pose))
        });
        let idle = &sprites[0][0];
        let first = (0..SIZE)
            .find(|&y| (0..SIZE).any(|x| idle.get(x, y) != Pixel::Empty))
            .unwrap_or(0);
        // Head, antennas and one row of shoulders.
        let portrait = first..genome.head_bottom() as usize + 2;
        Self {
            sprites,
            hues,
            portrait,
        }
    }

    pub fn sprite(&self, facing: Facing, pose: Pose) -> &Sprite {
        &self.sprites[facing as usize][pose as usize]
    }

    /// The sprite rows to show when only the head fits, such as in avatars: the head with its
    /// antennas and one row of shoulders. Columns are the full sprite width.
    pub fn portrait(&self) -> Range<usize> {
        self.portrait.clone()
    }

    pub fn colors(&self, theme: Theme) -> Colors {
        self.hues.colors(theme)
    }

    /// The creature's body color, for places that show the user as a single color
    /// (avatars, cursors, selections).
    pub fn identity_color(&self, theme: Theme) -> Rgb {
        self.hues.identity(theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: u32) -> [u8; 32] {
        *blake3::hash(&i.to_le_bytes()).as_bytes()
    }

    fn hash(facings: &[Facing], colors: bool) -> String {
        let mut hasher = blake3::Hasher::new();
        for (_, c) in all(64) {
            for &facing in facings {
                for pose in [Pose::Idle, Pose::Talk] {
                    for row in c.sprite(facing, pose).rows() {
                        hasher.update(&row.map(|p| p as u8));
                    }
                }
            }
            for theme in [Theme::Dark, Theme::Light].into_iter().filter(|_| colors) {
                let colors = c.colors(theme);
                for pixel in Pixel::ALL {
                    if let Some(rgb) = colors.get(pixel) {
                        hasher.update(&[rgb.r, rgb.g, rgb.b]);
                    }
                }
            }
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Pins the generator. If this fails after an intentional change, bump `CONTEXT`'s
    /// version in the same change and update the expected hash.
    #[test]
    fn generator_is_pinned() {
        let front = hash(&[Facing::Front], true);
        assert_eq!(front, EXPECTED, "generator output changed");
    }

    /// Pins the side view, which can be redrawn without changing who anyone is.
    #[test]
    fn side_view_is_pinned() {
        let side = hash(&SIDES, false);
        assert_eq!(side, EXPECTED_SIDE, "side view changed");
    }

    /// Pins the back view, which can be redrawn like the side view.
    #[test]
    fn back_view_is_pinned() {
        let back = hash(&[Facing::Back], false);
        assert_eq!(back, EXPECTED_BACK, "back view changed");
    }

    const EXPECTED: &str = "53f077afb8ab7ef979459b45d3c4e6cf5221b0d49fbc4e7f8a246f760f9f0939";
    const EXPECTED_SIDE: &str = "6f641f370d1f8acf3288c6113e0217dc66a32545302afad9b4d2440f8aa41cc3";
    const EXPECTED_BACK: &str = "9f1a5897cfd8163d49a4de2bc828a04e7c5761cb2193b8a6d9d19e00b07d0502";
    const POSES: [Pose; 3] = [Pose::Idle, Pose::Talk, Pose::Squash];
    const SIDES: [Facing; 2] = [Facing::Left, Facing::Right];
    const FACINGS: [Facing; 4] = [Facing::Front, Facing::Left, Facing::Right, Facing::Back];

    fn all(n: u32) -> impl Iterator<Item = (u32, Creature)> {
        (0..n).map(|i| (i, Creature::from_identity(&key(i))))
    }

    #[test]
    fn mirrored_apart_from_highlight() {
        // The head shine is the only deliberate asymmetry.
        let ignorable = |p| p == Pixel::Light;
        for (i, c) in all(500) {
            for facing in [Facing::Front, Facing::Back] {
                let s = c.sprite(facing, Pose::Talk);
                for y in 0..SIZE {
                    for x in 0..SIZE / 2 {
                        let (l, r) = (s.get(x, y), s.get(SIZE - 1 - x, y));
                        assert!(
                            l == r || ignorable(l) || ignorable(r),
                            "bot {i} at ({x},{y}), {facing:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_back_has_the_same_shape_and_no_face() {
        for (i, c) in all(500) {
            for pose in POSES {
                let (front, back) = (c.sprite(Facing::Front, pose), c.sprite(Facing::Back, pose));
                let shape = |s: &Sprite| s.rows().map(|row| row.map(|p| p == Pixel::Empty));
                assert_eq!(shape(front), shape(back), "bot {i}, {pose:?}");
            }
            let idle = c.sprite(Facing::Back, Pose::Idle);
            let eyes = |p| matches!(p, Pixel::Pupil | Pixel::Eye);
            assert!(!idle.pixels().any(|(_, _, p)| eyes(p)), "bot {i} looks back");
        }
    }

    #[test]
    fn left_mirrors_right_apart_from_highlight() {
        let ignorable = |p| p == Pixel::Light;
        for (i, c) in all(500) {
            for pose in POSES {
                let (left, right) = (c.sprite(Facing::Left, pose), c.sprite(Facing::Right, pose));
                for y in 0..SIZE {
                    for x in 0..SIZE {
                        let (l, r) = (left.get(x, y), right.get(SIZE - 1 - x, y));
                        assert!(
                            l == r || ignorable(l) || ignorable(r),
                            "bot {i} at ({x},{y})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_creature_has_eyes_and_talks() {
        for (i, c) in all(2000) {
            for facing in FACINGS {
                let idle = c.sprite(facing, Pose::Idle);
                assert!(
                    facing == Facing::Back
                        || idle
                            .pixels()
                            .any(|(_, _, p)| matches!(p, Pixel::Pupil | Pixel::Eye)),
                    "bot {i} has no eyes, {facing:?}"
                );
                let talk = c.sprite(facing, Pose::Talk);
                assert_ne!(idle, talk, "bot {i} cannot talk, {facing:?}");
                let squash = c.sprite(facing, Pose::Squash);
                assert_ne!(talk, squash, "bot {i} cannot bob, {facing:?}");
                // The head and hands sink; the feet stay where they are.
                let feet = |s: &Sprite| s.rows()[14].map(|p| p.is_solid().then_some(p));
                assert_eq!(feet(talk), feet(squash), "bot {i} slides, {facing:?}");
            }
        }
    }

    #[test]
    fn hops_start_and_land_in_a_squash() {
        for step in 0..100 {
            let ((_, before), (_, now)) = (talking(step), talking(step + 1));
            if before == 0 && now > 0 {
                assert_eq!(talking(step).0, Pose::Squash);
            }
            if before > 0 && now == 0 {
                assert_eq!(talking(step + 1).0, Pose::Squash);
            }
        }
    }

    #[test]
    fn outline_closes_every_creature() {
        for (i, c) in all(2000) {
            for (facing, pose) in FACINGS.into_iter().flat_map(|f| POSES.map(|p| (f, p))) {
                let s = c.sprite(facing, pose);
                for (x, y, p) in s.pixels() {
                    if p == Pixel::Outline {
                        continue;
                    }
                    assert!(
                        x > 0 && y > 0 && x < SIZE - 1 && y < SIZE - 1,
                        "bot {i} touches the edge, {facing:?}"
                    );
                    for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                        assert_ne!(
                            s.get(nx, ny),
                            Pixel::Empty,
                            "bot {i} leaks at ({x},{y}), {facing:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn portrait_holds_the_whole_head() {
        for (i, c) in all(2000) {
            let rows = c.portrait();
            assert!(rows.len() >= 7 && rows.end <= SIZE, "bot {i}: {rows:?}");
            // Nothing of the head sticks out above the portrait.
            assert!(
                c.sprite(Facing::Front, Pose::Idle).rows()[..rows.start]
                    .iter()
                    .flatten()
                    .all(|&p| p == Pixel::Empty)
            );
        }
    }

    #[test]
    fn shapes_rarely_repeat() {
        use std::collections::HashSet;
        let n = 5000;
        let shapes: HashSet<_> = all(n)
            .map(|(_, c)| c.sprite(Facing::Front, Pose::Idle).clone())
            .collect();
        assert!(
            shapes.len() * 100 >= n as usize * 99,
            "only {} distinct of {n}",
            shapes.len()
        );
    }
}
