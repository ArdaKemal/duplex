//! Bots on their way. Peers only say which tile they are on, so every window walks everyone
//! from the tile they were on to the new one by itself, around the furniture and through
//! the door.

use super::*;
use duplex_rooms::Point as Stop;
use gpui::Task;
use std::{collections::HashMap, time::Instant};

/// Art pixels per second, more when it would take longer than [`LONGEST`].
const SPEED: f32 = 96.;
const LONGEST: f32 = 2.;
const STEP: Duration = Duration::from_millis(33);
/// Art pixels per little hop.
const STRIDE: f32 = 5.;

#[derive(Default)]
pub(super) struct Walks {
    /// The room and background `stood` is about.
    place: Option<([u8; 16], Kind)>,
    stood: HashMap<PeerId, Tile>,
    going: HashMap<PeerId, Walk>,
    /// Renders the next step.
    next: Option<Task<()>>,
}

/// Where someone is on their way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Spot {
    pub room: Kind,
    /// Top-left of their bot, on whole art pixels.
    pub x: f32,
    pub y: f32,
    /// The tile of the room under them, or the closest.
    pub tile: Tile,
    pub facing: duplex_rooms::Facing,
    pub hop: u8,
}

struct Walk {
    way: Vec<Stop>,
    started: Instant,
    speed: f32,
}

impl Walk {
    fn new(way: Vec<Stop>, started: Instant) -> Self {
        let long: f32 = way.windows(2).map(|leg| length(leg[0], leg[1])).sum();
        Self {
            way,
            started,
            speed: SPEED.max(long / LONGEST),
        }
    }

    /// Nothing once they are there.
    fn at(&self, now: Instant) -> Option<Spot> {
        use duplex_rooms::Facing;
        let gone = now.saturating_duration_since(self.started).as_secs_f32() * self.speed;
        let mut left = gone;
        for leg in self.way.windows(2) {
            let (a, b) = (leg[0], leg[1]);
            let long = length(a, b);
            if left >= long {
                left -= long;
                continue;
            }
            let part = left / long;
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let (x, y) = ((a.x + dx * part).round(), (a.y + dy * part).round());
            let facing = if dx.abs() >= dy.abs() {
                if dx > 0. { Facing::Right } else { Facing::Left }
            } else if dy < 0. {
                Facing::Back
            } else {
                Facing::Front
            };
            let plan = &duplex_rooms::scene(a.room).plan;
            // From the middle of their feet.
            let along = |at: f32, from: u32, tiles: u8| {
                let tile = (at - from as f32) / TILE as f32;
                tile.clamp(0., f32::from(tiles - 1)) as u8
            };
            let half = TILE as f32 / 2.;
            return Some(Spot {
                room: a.room,
                x,
                y,
                tile: Tile {
                    x: along(x + half, plan.left, plan.cols),
                    y: along(y + half + 4., plan.top, plan.rows),
                },
                facing,
                hop: ((gone / STRIDE) as u32 % 2) as u8,
            });
        }
        None
    }
}

/// The step through a door takes no time: it is the same doorway on both sides.
fn length(a: Stop, b: Stop) -> f32 {
    if a.room == b.room {
        (b.x - a.x).hypot(b.y - a.y)
    } else {
        0.
    }
}

impl Walks {
    pub fn spot(&self, peer: PeerId, cx: &App) -> Option<Spot> {
        self.going.get(&peer)?.at(cx.background_executor().now())
    }

    /// Starts whoever is somewhere else than before, and forgets who arrived. Whoever is
    /// new comes in from the doormat.
    fn update(&mut self, background: Kind, tiles: &[(PeerId, Tile)], now: Instant) {
        let door = duplex_rooms::scene(background.rooms()[0]).plan.door;
        for &(peer, tile) in tiles {
            let before = self.stood.get(&peer).copied().unwrap_or(door);
            if before == tile {
                continue;
            }
            // Someone who turns around goes on from where they are.
            let spot = self.going.get(&peer).and_then(|walk| walk.at(now));
            let from = spot.map_or(before, |s| background.tile_in(s.room, s.tile));
            let mut way = background.way(from, tile);
            if let (Some(spot), Some(first)) = (spot, way.first_mut()) {
                (first.x, first.y) = (spot.x, spot.y);
            }
            self.going.insert(peer, Walk::new(way, now));
        }
        self.stood = tiles.iter().copied().collect();
        let stood = &self.stood;
        self.going
            .retain(|peer, walk| stood.contains_key(peer) && walk.at(now).is_some());
    }
}

impl View {
    /// The room you see: the one your bot is in, while it walks too.
    pub(super) fn room_in_view(&self, call: [u8; 16], cx: &App) -> Kind {
        let voice = self.voice.read(cx);
        let walking = self.voice_room.walks.spot(self.peer, cx);
        walking
            .filter(|_| voice.is_in_call(call))
            .map_or_else(|| voice.inside(call), |spot| spot.room)
    }

    /// Keeps everyone walking while the room is on screen. Under reduced motion, and when
    /// the room or its background just came up, everyone is where they are.
    pub(super) fn sync_walks(&mut self, call: [u8; 16], cx: &mut Context<Self>) {
        let voice = self.voice.read(cx);
        let background = voice.shared.background(call);
        let tiles = voice.room_tiles(call);
        let now = cx.background_executor().now();
        let walks = &mut self.voice_room.walks;
        if walks.place != Some((call, background)) || cx.reduce_motion() {
            *walks = Walks {
                place: Some((call, background)),
                stood: tiles.into_iter().collect(),
                ..Walks::default()
            };
            return;
        }
        walks.update(background, &tiles, now);
        if walks.going.is_empty() || walks.next.is_some() {
            return;
        }
        let timer = cx.background_executor().timer(STEP);
        walks.next = Some(cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |view, cx| {
                view.voice_room.walks.next = None;
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` attribute.
    use super::{Duration, HashMap, Instant, Kind, LONGEST, PeerId, STEP, Tile, Walks};

    const START: Tile = Tile { x: 1, y: 4 };

    fn walks(peer: PeerId) -> Walks {
        Walks {
            stood: HashMap::from([(peer, START)]),
            ..Walks::default()
        }
    }

    #[test]
    fn someone_walks_next_door_without_a_jump() {
        let (house, peer, start) = (Kind::Lounge, PeerId::generate(), Instant::now());
        let to = house.tile_in(Kind::TvRoom, Tile { x: 8, y: 4 });
        let mut walks = walks(peer);
        walks.update(house, &[(peer, to)], start);
        let mut spots = Vec::new();
        let mut now = start;
        while let Some(spot) = walks.going.get(&peer).and_then(|w| w.at(now)) {
            spots.push(spot);
            now += STEP;
        }
        assert!((now - start).as_secs_f32() <= LONGEST + 0.1);
        let crossed = spots.windows(2).filter(|s| s[0].room != s[1].room).count();
        assert_eq!((spots[0].room, crossed), (Kind::Lounge, 1));
        assert_eq!(spots.last().unwrap().room, Kind::TvRoom);
        for pair in spots.windows(2).filter(|s| s[0].room == s[1].room) {
            let far = (pair[0].x - pair[1].x).abs() + (pair[0].y - pair[1].y).abs();
            assert!(far <= 24., "{pair:?}");
        }
        walks.update(house, &[(peer, to)], now);
        assert!(walks.going.is_empty(), "still walking");
    }

    #[test]
    fn turning_around_starts_from_where_they_are() {
        let (peer, start) = (PeerId::generate(), Instant::now());
        let mut walks = walks(peer);
        walks.update(Kind::Lounge, &[(peer, Tile { x: 15, y: 5 })], start);
        let now = start + Duration::from_millis(500);
        let before = walks.going[&peer].at(now).unwrap();
        walks.update(Kind::Lounge, &[(peer, START)], now);
        let after = walks.going[&peer].at(now).unwrap();
        assert_eq!((before.x, before.y), (after.x, after.y));
        assert_ne!(before.facing, after.facing);
        // Whoever leaves is gone at once.
        walks.update(Kind::Lounge, &[], now);
        assert!(walks.going.is_empty() && walks.stood.is_empty());
    }
}
