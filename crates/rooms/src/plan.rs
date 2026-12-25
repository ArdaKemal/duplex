//! Where people can stand: the floor grid, the furniture on it and the doorway.
//!
//! Every peer derives the same plan for a room and runs the same placement, so contested
//! tiles resolve the same way everywhere.

use serde::Deserialize;

/// Art pixels per tile side: one bot.
pub const TILE: u32 = 16;
/// The largest floor a plan can hold, so blocked tiles fit in one `u128`.
pub const MAX_COLS: u8 = 18;
pub const MAX_ROWS: u8 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tile {
    pub x: u8,
    pub y: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub cols: u8,
    pub rows: u8,
    /// Top-left of the floor's first tile, in art pixels.
    pub left: u32,
    pub top: u32,
    /// The doormat, one row below the floor, where you wait before joining.
    pub door: Tile,
    blocked: u128,
    seats: Vec<Seat>,
}

/// A tile you sit on: a couch cushion, a log, a stump.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seat {
    tile: Tile,
    /// How far above the floor it holds you, in art pixels.
    lift: u8,
    facing: Facing,
    /// Has no back, so whoever sits there can turn around.
    turns: bool,
}

/// Which way someone on a tile looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Facing {
    /// At you, like everyone who stands.
    #[default]
    Front,
    Left,
    Right,
    /// Away from you, at the wall behind.
    Back,
}

impl Plan {
    pub(crate) fn new(cols: u8, rows: u8, left: u32, top: u32) -> Self {
        assert!(cols <= MAX_COLS && rows <= MAX_ROWS && cols % 2 == 1);
        Self {
            cols,
            rows,
            left,
            top,
            door: Tile {
                x: cols / 2,
                y: rows,
            },
            blocked: 0,
            seats: Vec::new(),
        }
    }

    /// Marks a tile as taken by furniture.
    pub(crate) fn block(&mut self, tile: Tile) {
        debug_assert!(self.on_floor(tile));
        self.blocked |= 1 << bit(tile);
    }

    pub(crate) fn seat(&mut self, tile: Tile, lift: u8, facing: Facing, turns: bool) {
        debug_assert!(self.walkable(tile));
        self.seats.push(Seat {
            tile,
            lift,
            facing,
            turns,
        });
    }

    /// How far above the floor someone on this tile sits, in art pixels; zero when they
    /// stand.
    pub fn lift(&self, tile: Tile) -> u8 {
        self.seat_at(tile).map_or(0, |s| s.lift)
    }

    /// Which way someone on this tile looks while there is no screen to watch.
    pub fn facing(&self, tile: Tile) -> Facing {
        self.seat_at(tile).map_or(Facing::Front, |s| s.facing)
    }

    /// Whether someone on this tile can turn to look elsewhere.
    pub(crate) fn turns(&self, tile: Tile) -> bool {
        self.seat_at(tile).is_none_or(|s| s.turns)
    }

    fn seat_at(&self, tile: Tile) -> Option<&Seat> {
        self.seats.iter().find(|s| s.tile == tile)
    }

    pub fn on_floor(&self, tile: Tile) -> bool {
        tile.x < self.cols && tile.y < self.rows
    }

    /// A free floor tile someone can stand on.
    pub fn walkable(&self, tile: Tile) -> bool {
        self.on_floor(tile) && self.blocked & (1 << bit(tile)) == 0
    }

    /// The floor tile in front of the doormat, where people come in.
    pub(crate) fn entrance(&self) -> Tile {
        Tile {
            x: self.door.x,
            y: self.rows - 1,
        }
    }

    /// Top-left of a tile in art pixels; the doormat counts as the row below the floor.
    pub fn origin(&self, tile: Tile) -> (u32, u32) {
        (
            self.left + u32::from(tile.x) * TILE,
            self.top + u32::from(tile.y) * TILE,
        )
    }

    /// The floor tile under a point in art pixels, if any.
    pub fn tile_at(&self, x: f32, y: f32) -> Option<Tile> {
        let (fx, fy) = (x - self.left as f32, y - self.top as f32);
        if fx < 0. || fy < 0. {
            return None;
        }
        let tile = Tile {
            x: (fx / TILE as f32).min(255.) as u8,
            y: (fy / TILE as f32).min(255.) as u8,
        };
        self.on_floor(tile).then_some(tile)
    }

    /// The tile someone means by pointing at `x`, `y`: like [`Self::tile_at`], but a seat
    /// also answers for the space above it, where its back and whoever sits there are.
    pub fn pick(&self, x: f32, y: f32) -> Option<Tile> {
        let here = self.tile_at(x, y);
        // Over another seat, only as far up as whoever sits below is raised.
        let above = match here.map_or(0, |t| self.lift(t)) {
            0 => TILE as f32 / 2.,
            lift => f32::from(lift),
        };
        self.tile_at(x, y + above)
            .filter(|&t| self.lift(t) > 0)
            .or(here)
    }

    /// Free tiles from the middle of the room outward, row by row on ties: the order
    /// people arrive in when they have not picked a spot. Seats fill up last, so a couch
    /// stays free for whoever chooses it.
    pub fn arrival_order(&self) -> Vec<Tile> {
        let mut tiles: Vec<Tile> = (0..self.rows)
            .flat_map(|y| (0..self.cols).map(move |x| Tile { x, y }))
            .filter(|&t| self.walkable(t))
            .collect();
        // Doubled offsets from the centre keep the distance integral.
        let distance = |t: &Tile| {
            let dx = 2 * i32::from(t.x) - i32::from(self.cols - 1);
            let dy = 2 * i32::from(t.y) - i32::from(self.rows - 1);
            dx * dx + dy * dy
        };
        tiles.sort_by_key(|t| (self.lift(*t) > 0, distance(t), t.y, t.x));
        tiles
    }

    /// Stands everyone on their own free tile. `people` comes in priority order: someone
    /// who chose a free tile keeps it unless an earlier person already holds it, and
    /// everyone else takes the first free tile in [`Self::arrival_order`]. Anyone past a
    /// full floor is left out.
    pub fn place<K: Copy>(&self, people: &[(K, Option<Tile>)]) -> Vec<(K, Tile)> {
        let mut taken = 0u128;
        let mut placed = Vec::with_capacity(people.len());
        let mut waiting = Vec::new();
        for &(key, chosen) in people {
            match chosen.filter(|&t| self.walkable(t) && taken & (1 << bit(t)) == 0) {
                Some(tile) => {
                    taken |= 1 << bit(tile);
                    placed.push((key, tile));
                }
                None => waiting.push(key),
            }
        }
        let mut free = self
            .arrival_order()
            .into_iter()
            .filter(|&t| taken & (1 << bit(t)) == 0);
        for key in waiting {
            let Some(tile) = free.next() else { break };
            placed.push((key, tile));
        }
        placed
    }
}

fn bit(tile: Tile) -> u32 {
    u32::from(tile.y) * u32::from(MAX_COLS) + u32::from(tile.x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Plan {
        let mut plan = Plan::new(11, 6, 0, 24);
        plan.block(Tile { x: 5, y: 2 });
        plan
    }

    #[test]
    fn arrivals_start_in_the_middle_and_skip_furniture() {
        let plan = plan();
        let order = plan.arrival_order();
        assert_eq!(order.len(), 11 * 6 - 1);
        assert!(!order.contains(&Tile { x: 5, y: 2 }));
        assert_eq!(order[0], Tile { x: 5, y: 3 });
        let mut seen = std::collections::HashSet::new();
        assert!(order.iter().all(|&t| plan.walkable(t) && seen.insert(t)));
    }

    #[test]
    fn chosen_tiles_win_in_priority_order_and_others_fill_in() {
        let plan = plan();
        let spot = Tile { x: 1, y: 1 };
        let placed = plan.place(&[('a', Some(spot)), ('b', Some(spot)), ('c', None)]);
        assert_eq!(placed[0], ('a', spot));
        assert_eq!(placed[1], ('b', plan.arrival_order()[0]));
        assert_eq!(placed[2], ('c', plan.arrival_order()[1]));
    }

    #[test]
    fn furniture_doors_and_full_floors() {
        let plan = plan();
        let first = plan.arrival_order()[0];
        assert_eq!(
            plan.place(&[('a', Some(Tile { x: 5, y: 2 }))]),
            [('a', first)]
        );
        assert_eq!(plan.place(&[('a', Some(plan.door))]), [('a', first)]);
        let crowd: Vec<(usize, Option<Tile>)> = (0..100).map(|i| (i, None)).collect();
        assert_eq!(plan.place(&crowd).len(), 11 * 6 - 1);
    }

    #[test]
    fn seats_can_be_chosen_but_fill_up_last() {
        let mut plan = plan();
        let seat = plan.arrival_order()[0];
        plan.seat(seat, 5, Facing::Front, false);
        assert_eq!((plan.lift(seat), plan.lift(Tile { x: 0, y: 0 })), (5, 0));
        assert_eq!(plan.arrival_order().last(), Some(&seat));
        assert_eq!(plan.place(&[('a', Some(seat))]), [('a', seat)]);
        // Pointing at a couch's back means the couch; well above it is the floor behind.
        let (x, y) = plan.origin(seat);
        let (x, y) = (x as f32 + 8., y as f32);
        let behind = Tile {
            y: seat.y - 1,
            ..seat
        };
        assert_eq!(plan.pick(x, y + 12.), Some(seat));
        assert_eq!(plan.pick(x, y - 5.), Some(seat));
        assert_ne!(plan.pick(x, y - 12.), Some(seat));
        assert_eq!(plan.tile_at(x, y - 5.), Some(behind));
    }

    #[test]
    fn a_seat_behind_another_answers_for_whoever_sits_there() {
        let mut plan = plan();
        let (far, near) = (Tile { x: 2, y: 3 }, Tile { x: 2, y: 4 });
        plan.seat(far, 5, Facing::Right, false);
        plan.seat(near, 5, Facing::Right, false);
        assert_eq!(plan.facing(far), Facing::Right);
        assert_eq!(plan.facing(Tile { x: 3, y: 3 }), Facing::Front);
        // The near bot is drawn from 5 px above its tile.
        let (x, y) = plan.origin(near);
        let (x, y) = (x as f32 + 8., y as f32);
        assert_eq!(plan.pick(x, y - 4.), Some(near));
        assert_eq!(plan.pick(x, y - 7.), Some(far));
    }

    #[test]
    fn points_land_on_tiles() {
        let plan = plan();
        assert_eq!(
            plan.tile_at(3. * 16. + 8., 24. + 4. * 16. + 1.),
            Some(Tile { x: 3, y: 4 })
        );
        assert_eq!(plan.tile_at(8., 10.), None);
        let (dx, dy) = plan.origin(plan.door);
        assert_eq!(plan.tile_at(dx as f32 + 8., dy as f32 + 8.), None);
    }
}
