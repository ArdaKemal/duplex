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
mod pack;
mod paint;
mod plan;

pub use anim::{Anim, Motion, Run};
pub use builtin::room;
pub use pack::{EXTENSION, MAX_PACK_BYTES, pack};
pub use paint::{CLEAR, Image, Rgba, rgb, rgba};
pub use plan::{Facing, MAX_COLS, MAX_ROWS, Plan, TILE, Tile};

use pack::Beyond;

/// The rooms that come with the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A cozy living room with a fireplace, books and a sleeping cat.
    Lounge,
    /// A night camp in the woods around a fire.
    Campfire,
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

    pub const ALL: [Kind; 2] = [Kind::Lounge, Kind::Campfire];

    /// The number peers and saved files know this room by. Never reuse one.
    pub const fn id(self) -> u8 {
        match self {
            Kind::Lounge => 0,
            Kind::Campfire => 1,
        }
    }

    pub fn from_id(id: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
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

/// A picture that changes a few times a second. It is not in the still picture: paint it
/// with the fronts of its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sprite {
    /// All the same size and in the same place.
    pub frames: Vec<Image>,
    pub fps: u32,
    /// Like [`Front::row`]; zero is behind everyone.
    pub row: u8,
}

impl Sprite {
    /// The frame to show `ms` into the loop.
    pub fn at(&self, ms: u64) -> &Image {
        let step = ms * u64::from(self.fps) / 1000;
        &self.frames[(step % self.frames.len() as u64) as usize]
    }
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
    /// Flames, glows, stars and everything else that fades or drifts, in painting order.
    pub anims: Vec<Anim>,
    /// The soft shadow under each bot.
    pub shadow: Rgba,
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

    /// A small picture of the room as it looks a moment in, for picking a background.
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
        for sprite in &self.scene.sprites {
            image.blit(sprite.at(MOMENT));
        }
        for anim in &self.scene.anims {
            anim.stamp(&mut image, MOMENT);
        }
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
