//! How someone walks from one tile of a background to another: around the furniture, and
//! through the door if it is next door.

use crate::{
    Kind, Plan, TILE,
    plan::{MAX_COLS, MAX_ROWS, Tile},
    scene,
};
use std::{cmp::Reverse, collections::BinaryHeap};

/// Somewhere on the way: the top-left of whoever walks, in art pixels of a room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub room: Kind,
    pub x: f32,
    pub y: f32,
}

impl Kind {
    /// Someone on a tile of this background, unless it has no such tile.
    pub fn point(self, tile: Tile) -> Option<Point> {
        self.locate(tile).map(|(room, tile)| Point::on(room, tile))
    }

    /// The points to go through in a straight line each, or none if either tile is not in
    /// this background. The doormat of the first room is a tile to come from too.
    pub fn way(self, from: Tile, to: Tile) -> Vec<Point> {
        let (Some((here, a)), Some((there, b))) = (self.locate(from), self.locate(to)) else {
            return Vec::new();
        };
        if here == there {
            return walk(here, a, b);
        }
        let (Some((out, leave)), Some((entry, arrive))) = (doorway(here), doorway(there)) else {
            return Vec::new();
        };
        let mut way = walk(here, a, out);
        way.extend([leave, arrive]);
        way.extend(walk(there, entry, b));
        way
    }
}

impl Point {
    /// Someone standing or sitting on a tile of a room.
    fn on(room: Kind, tile: Tile) -> Self {
        let plan = &scene(room).plan;
        let (x, y) = plan.origin(tile);
        Self {
            room,
            x: x as f32,
            y: y as f32 - f32::from(plan.lift(tile)),
        }
    }
}

/// The tile in front of a room's door, and the point in the door.
pub(crate) fn doorway(room: Kind) -> Option<(Tile, Point)> {
    let door = scene(room).door?;
    let tile = TILE as f32;
    let point = Point {
        room,
        x: door.x as f32 + (door.width as f32 - tile) / 2.,
        // With the feet on the threshold.
        y: (door.y + door.height as i32) as f32 - tile + 4.,
    };
    Some((door.tile, point))
}

fn walk(room: Kind, from: Tile, to: Tile) -> Vec<Point> {
    let plan = &scene(room).plan;
    let on = |tile| Point::on(room, tile);
    path(plan, from, to).into_iter().map(on).collect()
}

/// How hard a tile is to cross. Some floor is closed off by furniture, so nothing is
/// impossible.
fn cost(plan: &Plan, tile: Tile) -> u32 {
    match plan.lift(tile) {
        _ if !plan.walkable(tile) => 200,
        0 => 1,
        _ => 20,
    }
}

/// The easiest tiles from one to the other, both included.
fn path(plan: &Plan, from: Tile, to: Tile) -> Vec<Tile> {
    const WAYS: [(i8, i8); 4] = [(0, 1), (0, -1), (1, 0), (-1, 0)];
    const COLS: usize = MAX_COLS as usize;
    let step = |t: Tile, (dx, dy): (i8, i8)| {
        let next = Tile {
            x: t.x.checked_add_signed(dx)?,
            y: t.y.checked_add_signed(dy)?,
        };
        plan.on_floor(next).then_some(next)
    };
    let mut path = vec![from];
    let mut tile = from;
    if from == plan.door {
        tile = plan.entrance();
        path.push(tile);
    }
    // What is left to cross from each tile to the end.
    let mut left = [u32::MAX; COLS * MAX_ROWS as usize];
    let at = |t: Tile| usize::from(t.y) * COLS + usize::from(t.x);
    let mut edge = BinaryHeap::from([(Reverse(0), at(to))]);
    left[at(to)] = 0;
    while let Some((Reverse(far), i)) = edge.pop() {
        if far > left[i] {
            continue;
        }
        let here = Tile {
            x: (i % COLS) as u8,
            y: (i / COLS) as u8,
        };
        let through = if here == to { 1 } else { cost(plan, here) };
        for next in WAYS.into_iter().filter_map(|way| step(here, way)) {
            if far + through < left[at(next)] {
                left[at(next)] = far + through;
                edge.push((Reverse(far + through), at(next)));
            }
        }
    }
    let mut last = WAYS[0];
    while tile != to {
        // Straight on for as long as nothing else is easier.
        let next = std::iter::once(last)
            .chain(WAYS)
            .filter_map(|way| Some((step(tile, way)?, way)))
            .min_by_key(|&(next, _)| {
                let through = if next == to { 1 } else { cost(plan, next) };
                left[at(next)].saturating_add(through)
            });
        let Some((next, way)) = next else { break };
        path.push(next);
        (tile, last) = (next, way);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn tile(x: u8, y: u8) -> Tile {
        Tile { x, y }
    }

    #[test]
    fn every_place_can_be_walked_to() {
        for kind in Kind::BACKGROUNDS {
            for &room in kind.rooms() {
                let plan = &scene(room).plan;
                let mut crossing = 0;
                for to in plan.arrival_order() {
                    let path = path(plan, plan.door, to);
                    assert_eq!((path[0], path.last()), (plan.door, Some(&to)));
                    for pair in path.windows(2) {
                        let far = pair[0].x.abs_diff(pair[1].x) + pair[0].y.abs_diff(pair[1].y);
                        assert_eq!(far, 1, "{room:?} jumps from {:?} to {:?}", pair[0], pair[1]);
                    }
                    let over = &path[1..path.len() - 1];
                    let furniture = over.iter().filter(|&&t| cost(plan, t) > 1).count();
                    // A few places are closed off, such as behind the sofa by the fireplace.
                    assert!(furniture <= 1, "{room:?} {to:?} {over:?}");
                    crossing += furniture;
                }
                assert!(crossing <= 4, "{room:?} has {crossing} places without a way");
            }
        }
    }

    #[test]
    fn the_way_next_door_goes_through_both_doors() {
        let house = Kind::Lounge;
        let (from, to) = (tile(1, 4), house.tile_in(Kind::TvRoom, tile(8, 4)));
        let way = house.way(from, to);
        let crossing = way.windows(2).position(|p| p[0].room != p[1].room).unwrap();
        for (point, room) in [(way[crossing], Kind::Lounge), (way[crossing + 1], Kind::TvRoom)] {
            assert_eq!(point.room, room);
            let door = scene(room).door.unwrap();
            let middle = point.x + TILE as f32 / 2.;
            assert_eq!(middle, door.x as f32 + door.width as f32 / 2.);
        }
        assert!(way[..=crossing].iter().all(|p| p.room == Kind::Lounge));
        assert!(way[crossing + 1..].iter().all(|p| p.room == Kind::TvRoom));
        assert!(Kind::Campfire.way(from, to).is_empty());
    }

    #[test]
    fn a_way_ends_up_on_the_seat() {
        let plan = &scene(Kind::TvRoom).plan;
        let seat = tile(3, 3);
        let way = Kind::TvRoom.way(tile(5, 3), seat);
        let (x, y) = plan.origin(seat);
        let end = way.last().unwrap();
        assert_eq!((end.x, end.y), (x as f32, y as f32 - f32::from(plan.lift(seat))));
        assert_eq!(way.len(), 3);
        assert_eq!(Kind::TvRoom.way(seat, seat).len(), 1);
    }
}
