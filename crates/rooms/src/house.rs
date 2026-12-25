//! Backgrounds with more than one room: which rooms they have, and how one tile says both
//! the room and the place in it.
//!
//! The rooms stand side by side, so the tiles of the second go on where the columns of the
//! first end. Peers tell each other only that tile.

use crate::{COLS, Kind, Scene, Tile, scene};

impl Kind {
    /// What people can pick as a background.
    pub const BACKGROUNDS: [Kind; 2] = [Kind::Lounge, Kind::Campfire];

    /// The rooms of this background, from left to right. People come in through the first.
    pub fn rooms(self) -> &'static [Kind] {
        match self {
            Kind::Lounge => &[Kind::Lounge, Kind::TvRoom],
            Kind::Campfire => &[Kind::Campfire],
            Kind::TvRoom => &[Kind::TvRoom],
        }
    }

    /// The room a tile of this background is in, and which tile it is there.
    pub fn locate(self, tile: Tile) -> Option<(Kind, Tile)> {
        let room = *self.rooms().get(usize::from(tile.x / COLS))?;
        let x = tile.x % COLS;
        Some((room, Tile { x, ..tile }))
    }

    /// The other way around from [`Self::locate`]. `room` is one of this background's.
    pub fn tile_in(self, room: Kind, tile: Tile) -> Tile {
        let before = self.rooms().iter().take_while(|&&r| r != room).count();
        Tile {
            x: tile.x + before as u8 * COLS,
            ..tile
        }
    }

    /// Where the door of one of this background's rooms leads.
    pub fn next_door(self, room: Kind) -> Option<Kind> {
        let rooms = self.rooms();
        let at = rooms.iter().position(|&r| r == room)?;
        let next = rooms[(at + 1) % rooms.len()];
        (next != room && scene(room).door.is_some()).then_some(next)
    }

    /// Whether someone can be on this tile.
    pub fn walkable(self, tile: Tile) -> bool {
        self.locate(tile)
            .is_some_and(|(room, tile)| scene(room).plan.walkable(tile))
    }

    /// Where whoever shares stands, if any room has a screen.
    pub fn presenter(self) -> Option<Tile> {
        self.rooms().iter().find_map(|&room| {
            let screen = scene(room).screen?;
            Some(self.tile_in(room, screen.presenter))
        })
    }

    /// Like [`crate::Plan::place`], in every room of the background. Everyone stays in the
    /// room they chose, even when their tile there is taken; whoever chose none is in the
    /// first.
    pub fn place<K: Copy>(self, people: &[(K, Option<Tile>)]) -> Vec<(K, Tile)> {
        let first = self.rooms()[0];
        let chosen: Vec<(Kind, (K, Option<Tile>))> = people
            .iter()
            .map(|&(key, tile)| match tile.and_then(|t| self.locate(t)) {
                Some((room, tile)) => (room, (key, Some(tile))),
                None => (first, (key, None)),
            })
            .collect();
        let mut placed = Vec::with_capacity(people.len());
        for &room in self.rooms() {
            let here: Vec<_> = chosen
                .iter()
                .filter(|(r, _)| *r == room)
                .map(|&(_, person)| person)
                .collect();
            let tiles = scene(room).plan.place(&here);
            placed.extend(tiles.into_iter().map(|(k, t)| (k, self.tile_in(room, t))));
        }
        placed
    }

    /// The free tile of a room closest to its door, off the furniture if possible. `taken`
    /// are tiles of this background.
    pub fn arrive(self, room: Kind, taken: &[Tile]) -> Option<Tile> {
        let Scene { plan, door, .. } = scene(room);
        let door = door.as_ref()?.tile;
        plan.arrival_order()
            .into_iter()
            .filter(|&t| !taken.contains(&self.tile_in(room, t)))
            .min_by_key(|t| {
                let (dx, dy) = (t.x.abs_diff(door.x), t.y.abs_diff(door.y));
                (plan.lift(*t) > 0, u32::from(dx).pow(2) + u32::from(dy).pow(2))
            })
            .map(|t| self.tile_in(room, t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Facing;

    const fn tile(x: u8, y: u8) -> Tile {
        Tile { x, y }
    }

    #[test]
    fn a_tile_says_which_room_it_is_in() {
        let house = Kind::Lounge;
        assert_eq!(house.locate(tile(3, 1)), Some((Kind::Lounge, tile(3, 1))));
        assert_eq!(house.locate(tile(20, 1)), Some((Kind::TvRoom, tile(3, 1))));
        assert_eq!(house.locate(tile(34, 1)), None);
        for &room in house.rooms() {
            let there = house.tile_in(room, tile(5, 2));
            assert_eq!(house.locate(there), Some((room, tile(5, 2))));
        }
        // The camp has nothing next door.
        assert_eq!(Kind::Campfire.locate(tile(20, 1)), None);
        assert!(!Kind::Campfire.walkable(tile(20, 1)) && !house.walkable(tile(255, 255)));
    }

    #[test]
    fn doors_lead_there_and_back() {
        for kind in Kind::BACKGROUNDS {
            for &room in kind.rooms() {
                let next = kind.next_door(room);
                assert_eq!(next.is_some(), kind.rooms().len() > 1, "{room:?}");
                assert_eq!(scene(room).door.is_some(), next.is_some(), "{room:?}");
                let Some(next) = next else { continue };
                assert_eq!(kind.next_door(next), Some(room));
                // In front of the door, then beside whoever is there.
                let first = kind.arrive(next, &[]).unwrap();
                assert_eq!(kind.locate(first), Some((next, scene(next).door.unwrap().tile)));
                let second = kind.arrive(next, &[first]).unwrap();
                assert!(second != first && kind.walkable(second));
                assert_eq!(kind.locate(second).unwrap().0, next);
            }
        }
    }

    #[test]
    fn everyone_stays_in_the_room_they_chose() {
        let house = Kind::Lounge;
        let spot = tile(20, 0);
        let placed = house.place(&[
            ('a', Some(spot)),
            ('b', Some(spot)),
            ('c', None),
            ('d', Some(tile(200, 9))),
        ]);
        let of = |who| placed.iter().find(|(k, _)| *k == who).unwrap().1;
        assert_eq!(of('a'), spot);
        assert_ne!(of('b'), spot);
        assert_eq!(house.locate(of('b')).unwrap().0, Kind::TvRoom);
        for lost in ['c', 'd'] {
            assert_eq!(house.locate(of(lost)).unwrap().0, Kind::Lounge);
        }
        // Where there is no such room, they are with the others.
        assert!(Kind::Campfire.walkable(Kind::Campfire.place(&[((), Some(spot))])[0].1));
    }

    #[test]
    fn whoever_presents_stands_by_a_screen() {
        for kind in Kind::BACKGROUNDS {
            let spot = kind.presenter().unwrap();
            let (room, there) = kind.locate(spot).unwrap();
            assert!(kind.walkable(spot));
            assert_eq!(scene(room).facing(there, false), Facing::Front);
        }
    }
}
