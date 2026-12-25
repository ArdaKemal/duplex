//! How someone sounds from where they stand, on a flat floor seen from above.
//!
//! Loudness follows distance in decibels, as hearing does: each doubling of the distance
//! takes the same amount off. That becomes a plain factor per ear here, once per move, so
//! the mixer only has to multiply.

/// How loud something plays in the left and the right ear, `1.0` being as sent.
pub type Ears = [f32; 2];

/// Within this distance, everyone is as loud as they are without positions. In tiles: the
/// seats around a table.
const NEAR: f32 = 2.0;
/// What each doubling of the distance beyond [`NEAR`] takes off, as in the open air.
const DB_PER_DOUBLING: f32 = 6.0;
/// How far to one side a voice goes at most. A voice in only one ear is tiring to listen to.
const MAX_PAN: f32 = 0.8;

/// How someone sounds who stands `dx` tiles to the right of you and `dy` tiles away up or
/// down the floor.
pub fn ears(dx: f32, dy: f32) -> Ears {
    let distance = dx.hypot(dy);
    let db = -DB_PER_DOUBLING * (distance / NEAR).max(1.0).log2();
    let loudness = 10f32.powf(db / 20.0);
    // The side they are on, not how far: it eases in, so your neighbor is not at one ear.
    let pan = MAX_PAN * dx / distance.hypot(NEAR);
    // Both ears together carry the same power wherever the voice goes, `1.0` each in front.
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    [angle.cos(), angle.sin()].map(|ear| loudness * std::f32::consts::SQRT_2 * ear)
}

#[cfg(test)]
mod tests {
    use super::ears;

    /// The loudness of both ears together, in decibels.
    fn db(dx: f32, dy: f32) -> f32 {
        let [left, right] = ears(dx, dy);
        10.0 * ((left * left + right * right) / 2.0).log10()
    }

    #[test]
    fn nearby_is_as_loud_as_without_positions() {
        let [left, right] = ears(0.0, 0.0);
        assert!((left - 1.0).abs() < 1e-6 && (right - 1.0).abs() < 1e-6);
        for (dx, dy) in [(1.0, 0.0), (-1.0, 1.0), (0.0, 2.0), (2.0, 0.0)] {
            assert!(db(dx, dy).abs() < 1e-3, "{dx} {dy}: {}", db(dx, dy));
        }
    }

    #[test]
    fn every_doubling_of_the_distance_takes_off_the_same() {
        for (dx, dy) in [(1.0, 0.0), (0.0, -1.0), (-0.6, 0.8)] {
            for (distance, expected) in [(4.0, -6.0), (8.0, -12.0), (16.0, -18.0)] {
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
            assert!(left > right * 0.1, "{dx}: {left} {right}");
        }
    }
}
