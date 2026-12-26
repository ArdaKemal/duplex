//! Pixel-art voice rooms: the scenes people stand in while they talk.
//!
//! A room is plain data: a still picture that fills any window, the bits of furniture that
//! stand in front of anyone behind them, pictures and one-color shapes that move (water,
//! fire, fireflies), and the floor [`Plan`] that says where people can stand. Rooms are
//! read from packs that anyone can make, described in the crate's `README.md`; the built-in
//! ones are packs too. Nothing here knows about a window, so rooms are tested and previewed
//! without one: `cargo run -p duplex-rooms --example room -- preview <folder> out.png`.

mod anim;
mod builtin;
mod hear;
mod house;
mod pack;
mod paint;
mod plan;
mod way;
mod when;

pub use anim::{Anim, Motion, Pose, Run};
pub use builtin::room;
pub use hear::Heard;
pub use pack::{EXTENSION, MAX_PACK_BYTES, pack};
pub use paint::{CLEAR, Image, Rgba, rgb, rgba};
pub use plan::{Facing, MAX_COLS, MAX_ROWS, Plan, TILE, Tile};
pub use way::Point;
pub use when::{Now, State, When};

use pack::Beyond;

/// The rooms that come with the app. Some are only next door to another, see
/// [`Kind::rooms`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A cozy living room with a fireplace, books and a sleeping cat.
    Lounge,
    /// A night camp in the woods around a fire.
    Campfire,
    /// A den with a big television and couches on both sides of it.
    TvRoom,
}

impl Kind {
    /// What people call it when they pick a background.
    pub fn name(self) -> &'static str {
        &room(self).name
    }

    /// A small picture of the room, for picking a background.
    pub fn thumbnail(self) -> Image {
        room(self).thumbnail()
    }

    pub const ALL: [Kind; 3] = [Kind::Lounge, Kind::Campfire, Kind::TvRoom];

    /// The number peers and saved files know a background by. Never reuse one.
    pub const fn id(self) -> u8 {
        match self {
            Kind::Lounge => 0,
            Kind::Campfire => 1,
            Kind::TvRoom => 2,
        }
    }

    pub fn from_id(id: u8) -> Option<Self> {
        Self::BACKGROUNDS.into_iter().find(|k| k.id() == id)
    }
}

/// The part of a room to paint, in art pixels. The room itself starts at zero; a view may
/// reach past it on every side, and the scenery goes on there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The top of a piece of furniture, painted again over whoever stands behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Front {
    pub image: Image,
    /// The floor row the furniture stands on. It covers people in the rows behind this one
    /// and nobody on it or in front of it.
    pub row: u8,
}

/// A picture that changes a few times a second, or comes and goes. It is not in the still
/// picture: paint it with the fronts of its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sprite {
    /// All the same size and in the same place.
    pub frames: Vec<Image>,
    pub fps: u32,
    /// Like [`Front::row`]; zero is behind everyone.
    pub row: u8,
    /// Always shows without one.
    pub when: Option<When>,
}

impl Sprite {
    /// Which frame to show `ms` into the loop.
    pub fn frame(&self, ms: u64) -> usize {
        (self.step(ms) % self.frames.len() as u64) as usize
    }

    fn step(&self, ms: u64) -> u64 {
        ms * u64::from(self.fps) / 1000
    }

    /// How long after `ms` it looks different: a frame like the one before it changes nothing.
    fn next_change(&self, ms: u64) -> Option<u64> {
        let now = &self.frames[self.frame(ms)];
        let ahead = (1..self.frames.len()).find(|ahead| {
            let next = (self.frame(ms) + ahead) % self.frames.len();
            self.frames[next] != *now
        })?;
        let due = (self.step(ms) + ahead as u64) * 1000;
        Some(due.div_ceil(self.fps.into()) - ms)
    }

    /// Whether it shows right now; see [`When::holds`].
    pub fn shows(&self, now: Now) -> bool {
        self.when.as_ref().is_none_or(|w| w.holds(now))
    }
}

/// Where a shared screen shows in the room: a television, or a sheet with a projector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    /// The picture area, in art pixels of the room.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Where whoever shares stands, next to the screen and facing the others.
    pub presenter: Tile,
}

impl Screen {
    /// Which way to look at it from a point on the floor: up at the wall, or along it from
    /// beside the screen.
    fn seen_from(&self, x: i32, y: i32) -> Facing {
        let below = y - (self.y + self.height as i32);
        if self.x - x > below {
            Facing::Right
        } else if x - (self.x + self.width as i32) > below {
            Facing::Left
        } else {
            Facing::Back
        }
    }
}

/// The way to the room next door.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Door {
    /// What to click, in art pixels of the room.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Where people come in.
    pub tile: Tile,
}

#[derive(Debug)]
pub struct Scene {
    /// The part that must always be in view: the walls, the floor and the doormat.
    pub width: u32,
    pub height: u32,
    pub plan: Plan,
    /// Sorted by row, back to front.
    pub fronts: Vec<Front>,
    /// Sorted by row, back to front.
    pub sprites: Vec<Sprite>,
    /// Flames, glows, stars and other shapes that move, in painting order within their row.
    pub anims: Vec<Anim>,
    /// The soft shadow under each bot.
    pub shadow: Rgba,
    pub screen: Option<Screen>,
    pub door: Option<Door>,
}

impl Scene {
    /// Which way someone on a tile looks: toward the screen while they watch it, unless they
    /// sit on something with a back.
    pub fn facing(&self, tile: Tile, watching: bool) -> Facing {
        match self.screen {
            Some(screen) if watching && self.plan.turns(tile) => {
                let (x, y) = self.plan.origin(tile);
                screen.seen_from((x + TILE / 2) as i32, (y + TILE) as i32)
            }
            _ => self.plan.facing(tile),
        }
    }

    /// How long after `ms` the next sprite that shows changes its picture, if any ever does.
    pub fn next_frame(&self, ms: u64, now: Now) -> Option<u64> {
        self.sprites
            .iter()
            .filter(|s| s.frames.len() > 1 && s.shows(now))
            .filter_map(|s| s.next_change(ms))
            .min()
    }

    /// Draws what stands and moves in one floor row into a still picture; the people of
    /// that row go on top. For previews.
    pub fn stamp_row(&self, img: &mut Image, row: u8, ms: u64, now: Now) {
        for front in self.fronts.iter().filter(|f| f.row == row) {
            img.blit(&front.image);
        }
        for sprite in &self.sprites {
            if sprite.row == row && sprite.shows(now) {
                img.blit(&sprite.frames[sprite.frame(ms)]);
            }
        }
        self.stamp_effects(img, Some(row), ms, now);
    }

    /// Draws the effects that are over everyone into a still picture. For previews.
    pub fn stamp_over(&self, img: &mut Image, ms: u64, now: Now) {
        self.stamp_effects(img, None, ms, now);
    }

    fn stamp_effects(&self, img: &mut Image, row: Option<u8>, ms: u64, now: Now) {
        for anim in &self.anims {
            if anim.row == row && anim.shows(now) {
                anim.stamp(img, ms);
            }
        }
    }
}

/// Everything about a room, read from its pack.
#[derive(Debug)]
pub struct Room {
    /// What people call it when they pick a background.
    pub name: String,
    pub scene: Scene,
    /// The still picture as far as it was drawn, furniture included.
    back: Image,
    beyond: Beyond,
    thumbnail: Option<(i32, i32)>,
}

impl Room {
    /// The still picture of the room without anyone in it, filling the whole view.
    pub fn picture(&self, view: View) -> Image {
        let mut image = Image::new(view.x, view.y, view.width, view.height);
        let (w, h) = (self.back.width as i32, self.back.height as i32);
        // The way back into a picture `len` long, flipping at each edge.
        let mirror = |at: i32, len: i32| {
            let at = at.rem_euclid(2 * len);
            at.min(2 * len - 1 - at)
        };
        let columns = image.columns();
        let rows = image.rows();
        let places = rows.flat_map(|y| columns.clone().map(move |x| (x, y)));
        for (out, (x, y)) in image.pixels.iter_mut().zip(places) {
            let (x, y) = (x - self.back.x, y - self.back.y);
            let inside = (0..w).contains(&x) && (0..h).contains(&y);
            *out = match self.beyond {
                Beyond::Color(color) if !inside => color,
                _ => self.back.pixels[(mirror(y, h) * w + mirror(x, w)) as usize],
            };
        }
        image
    }

    /// A small picture of the empty room as it looks a moment in, for picking a background.
    pub fn thumbnail(&self) -> Image {
        const MOMENT: u64 = 350;
        let (width, height) = (160, 100);
        let (x, y) = self
            .thumbnail
            .unwrap_or(((WIDTH - width) as i32 / 2, (HEIGHT - height) as i32 / 2));
        let mut image = self.picture(View {
            x,
            y,
            width,
            height,
        });
        for row in 0..self.scene.plan.rows {
            self.scene
                .stamp_row(&mut image, row, MOMENT, Now::default());
        }
        self.scene.stamp_over(&mut image, MOMENT, Now::default());
        image
    }
}

/// A built-in room's scene.
pub fn scene(kind: Kind) -> &'static Scene {
    &room(kind).scene
}

/// A built-in room's still picture.
pub fn picture(kind: Kind, view: View) -> Image {
    room(kind).picture(view)
}

// Every room shares one floor, so changing the background keeps people where they are
// unless furniture now stands there.
pub(crate) const COLS: u8 = 17;
pub(crate) const ROWS: u8 = 6;
/// Height of the wall, or the sky, behind the floor.
pub(crate) const WALL: i32 = 64;
pub(crate) const WIDTH: u32 = COLS as u32 * TILE;
/// Down to the bottom of the doormat.
pub(crate) const HEIGHT: u32 = WALL as u32 + ROWS as u32 * TILE + 20;

#[cfg(test)]
mod tests;
