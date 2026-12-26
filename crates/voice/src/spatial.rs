//! How someone sounds from where they stand, on a flat floor seen from above.
//!
//! Loudness follows distance in decibels, as hearing does: each doubling of the distance
//! takes the same amount off. That becomes a plain factor per ear here, once per move, so
//! the mixer only has to multiply.

/// How loud something plays in the left and the right ear, `1.0` being as sent.
pub type Ears = [f32; 2];

/// Within this distance, everyone is as loud as they are without positions. In tiles: a
/// group around a table or a fire.
const NEAR: f32 = 4.0;
/// What each doubling of the distance beyond [`NEAR`] takes off. The open air takes 6, but a
/// room carries voices further, and people at its other end still want to be understood.
const DB_PER_DOUBLING: f32 = 4.5;
/// How far to one side a voice goes at most. A voice in only one ear is tiring to listen to.
const MAX_PAN: f32 = 0.6;

/// What a wall takes off a voice that comes around it, through the door.
const WALL_DB: f32 = 4.0;

/// How someone sounds whose voice comes from `dx` tiles to the right of you and `dy` tiles up
/// or down the floor. It traveled `distance` tiles, more than that if it came around a wall,
/// and `wall` says how much of one is in between, up to `1.0`.
pub fn ears((dx, dy): (f32, f32), distance: f32, wall: f32) -> Ears {
    let db = -DB_PER_DOUBLING * (distance / NEAR).max(1.0).log2() - WALL_DB * wall;
    let loudness = 10f32.powf(db / 20.0);
    // The side they are on, not how far: it eases in, so your neighbor is not at one ear.
    let pan = MAX_PAN * dx / dx.hypot(dy).hypot(NEAR);
    // Both ears together carry the same power wherever the voice goes, `1.0` each in front.
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    [angle.cos(), angle.sin()].map(|ear| loudness * std::f32::consts::SQRT_2 * ear)
}

#[cfg(test)]
mod tests {
    use super::{Ears, WALL_DB};

    /// Someone in the same room.
    fn ears(dx: f32, dy: f32) -> Ears {
        super::ears((dx, dy), dx.hypot(dy), 0.0)
    }

    /// The loudness of both ears together, in decibels.
    fn db(dx: f32, dy: f32) -> f32 {
        let [left, right] = ears(dx, dy);
        10.0 * ((left * left + right * right) / 2.0).log10()
    }

    #[test]
    fn nearby_is_as_loud_as_without_positions() {
        let [left, right] = ears(0.0, 0.0);
        assert!((left - 1.0).abs() < 1e-6 && (right - 1.0).abs() < 1e-6);
        for (dx, dy) in [(1.0, 0.0), (-1.0, 1.0), (0.0, 3.0), (4.0, 0.0)] {
            assert!(db(dx, dy).abs() < 1e-3, "{dx} {dy}: {}", db(dx, dy));
        }
    }

    #[test]
    fn a_wall_makes_everyone_quieter_but_not_from_another_side() {
        let [left, right] = ears(6.0, 2.0);
        let [l, r] = super::ears((6.0, 2.0), 6f32.hypot(2.0), 1.0);
        assert!((20.0 * (l / left).log10() + WALL_DB).abs() < 1e-3);
        assert!((l / r - left / right).abs() < 1e-6);
        // Around the corner: from the same side, but further away.
        let [l, r] = super::ears((6.0, 2.0), 12.0, 0.0);
        assert!(r < right && (l / r - left / right).abs() < 1e-6);
    }

    #[test]
    fn nobody_close_by_fades_from_either_ear() {
        for tiles in 1..=3 {
            let [left, right] = ears(tiles as f32, 0.0);
            assert!(left > 0.6 && right < 1.4, "{tiles}: {left} {right}");
        }
    }

    #[test]
    fn every_doubling_of_the_distance_takes_off_the_same() {
        for (dx, dy) in [(1.0, 0.0), (0.0, -1.0), (-0.6, 0.8)] {
            for (distance, expected) in [(8.0, -4.5), (16.0, -9.0), (32.0, -13.5)] {
                let got = db(dx * distance, dy * distance);
                assert!((got - expected).abs() < 1e-3, "{distance}: {got}");
            }
        }
    }

    #[test]
    fn voices_come_from_their_side_and_never_from_one_ear_only() {
        let [left, right] = ears(0.0, 5.0);
        assert!((left - right).abs() < 1e-6);
        let mut before = 1.0;
        for dx in 1..=17 {
            let [left, right] = ears(dx as f32, 0.0);
            assert!(right / left > before, "{dx}");
            before = right / left;
            // Mirrored on the other side.
            let [mirrored, _] = ears(-dx as f32, 0.0);
            assert!((mirrored - right).abs() < 1e-6);
            assert!(left > right * 0.3, "{dx}: {left} {right}");
        }
    }
}
