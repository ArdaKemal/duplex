//! Where a voice comes from. In one room that is a straight line; from the room next door it
//! comes through the doorway, never through the wall.

use crate::{Point, TILE, way::doorway};

/// How close to the door, in tiles, the wall starts to matter less.
const DOORWAY: f32 = 3.;

/// Where you hear someone, in tiles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heard {
    /// Which way the voice comes from: to the right and down the floor.
    pub from: (f32, f32),
    /// How far it traveled.
    pub distance: f32,
    /// How much of the wall is in between, from `0.0` to `1.0`. In a doorway there is none,
    /// so nothing changes at once when someone walks through.
    pub wall: f32,
}

impl Point {
    /// How someone else in this background is heard from here, or nothing if no door leads
    /// to them.
    pub fn hear(self, them: Point) -> Option<Heard> {
        if self.room == them.room {
            let from = self.to(them);
            return Some(Heard {
                from,
                distance: from.0.hypot(from.1),
                wall: 0.,
            });
        }
        let ((_, out), (_, entry)) = (doorway(self.room)?, doorway(them.room)?);
        let (door, beyond) = (self.to(out), entry.to(them));
        let (near, far) = (door.0.hypot(door.1), beyond.0.hypot(beyond.1));
        // Away from the door you hear the doorway; in it, where they are in the next room.
        let inside = 1. - (near / DOORWAY).min(1.);
        Some(Heard {
            from: (door.0 + beyond.0 * inside, door.1 + beyond.1 * inside),
            distance: near + far,
            wall: (near.min(far) / DOORWAY).min(1.),
        })
    }

    /// To another point of the same room, in tiles.
    fn to(self, other: Point) -> (f32, f32) {
        let tile = TILE as f32;
        ((other.x - self.x) / tile, (other.y - self.y) / tile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, Tile};

    const HOUSE: Kind = Kind::Lounge;

    fn at(x: u8, y: u8) -> Point {
        HOUSE.point(Tile { x, y }).unwrap()
    }

    #[test]
    fn a_wall_is_not_a_shortcut() {
        // Three tiles apart, with the wall in between.
        let (you, them) = (at(16, 5), at(19, 5));
        let heard = you.hear(them).unwrap();
        assert!(heard.distance > 8., "{heard:?}");
        assert_eq!(heard.wall, 1.);
        // From the door, which is up from here.
        assert!(heard.from.1 < 0. && heard.from.0 < 0., "{heard:?}");
        // On both sides of the door they are next to each other.
        let heard = at(15, 0).hear(at(20, 0)).unwrap();
        assert!(heard.distance < 3. && heard.wall < 0.5, "{heard:?}");
        // As loud for them as for you.
        let back = them.hear(you).unwrap();
        let there = you.hear(them).unwrap();
        assert_eq!((back.distance, back.wall), (there.distance, there.wall));
        // In one room, straight.
        let heard = at(2, 3).hear(at(5, 3)).unwrap();
        assert!((heard.distance - 3.).abs() < 0.5 && heard.from.0 == 3. && heard.wall == 0.);
    }

    #[test]
    fn nothing_jumps_when_someone_walks_through_the_door() {
        let way = HOUSE.way(Tile { x: 8, y: 5 }, Tile { x: 25, y: 5 });
        // Every art pixel of the way.
        let steps: Vec<Point> = way
            .windows(2)
            .flat_map(|leg| {
                let (a, b) = (leg[0], leg[1]);
                let same = a.room == b.room;
                let long = if same { (b.x - a.x).hypot(b.y - a.y) } else { 0. };
                (0..=long as u32).map(move |i| {
                    let part = if long > 0. { i as f32 / long } else { 0. };
                    Point {
                        x: a.x + (b.x - a.x) * part,
                        y: a.y + (b.y - a.y) * part,
                        ..a
                    }
                })
            })
            .collect();
        assert!(steps.iter().any(|p| p.room == Kind::TvRoom));
        for still in [at(2, 4), at(12, 4), at(18, 4), at(30, 4)] {
            for step in steps.windows(2) {
                for [a, b] in [
                    [step[0].hear(still), step[1].hear(still)],
                    [still.hear(step[0]), still.hear(step[1])],
                ] {
                    let (a, b) = (a.unwrap(), b.unwrap());
                    let said = format!("{step:?}: {a:?} to {b:?}");
                    assert!((a.distance - b.distance).abs() < 0.2, "{said}");
                    assert!((a.wall - b.wall).abs() < 0.1, "{said}");
                    let turned = (a.from.0 - b.from.0).hypot(a.from.1 - b.from.1);
                    assert!(turned < 0.6, "{said}");
                }
            }
        }
    }
}
