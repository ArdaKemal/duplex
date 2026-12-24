//! Pixel-art voice rooms: the scenes people stand in while they talk.
//!
//! A scene is plain data: a still picture that fills any window, the bits of furniture that
//! stand in front of anyone behind them, one-color shapes that flicker or drift (fire, stars,
//! fireflies), and the floor [`Plan`] that says where people can stand. Nothing here knows
//! about a window, so scenes are tested and previewed without one:
//! `cargo run -p duplex-rooms --example preview -- out.png`.

mod anim;
mod campfire;
mod lounge;
mod paint;
mod plan;

pub use anim::{Anim, Motion, Run};
pub use paint::{CLEAR, Image, Rgba, hash, mix, rgb, rgba};
pub use plan::{Facing, MAX_COLS, MAX_ROWS, Plan, TILE, Tile};

use std::sync::OnceLock;

/// The rooms there are to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A cozy living room with a fireplace, books and a sleeping cat.
    Lounge,
    /// A night camp in the woods around a fire.
    Campfire,
}

impl Kind {
    /// What people call it when they pick a background.
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Lounge => "Living room",
            Kind::Campfire => "Campfire",
        }
    }

    /// A small picture of the room around its fire, for picking a background.
    pub fn thumbnail(self) -> Image {
        let (x, y) = match self {
            Kind::Lounge => (56, 8),
            Kind::Campfire => (56, 30),
        };
        let mut image = picture(self, CORE);
        for anim in &scene(self).anims {
            anim.stamp(&mut image, 350);
        }
        image.crop(x, y, 160, 100)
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

#[derive(Debug)]
pub struct Scene {
    pub kind: Kind,
    /// The part that must always be in view: the walls, the floor and the doormat.
    pub width: u32,
    pub height: u32,
    pub plan: Plan,
    /// Sorted by row, back to front.
    pub fronts: Vec<Front>,
    /// Flames, glows, stars and everything else that moves, in painting order.
    pub anims: Vec<Anim>,
    /// The soft shadow under each bot.
    pub shadow: Rgba,
}

impl Image {
    /// A piece of this image as its own image.
    pub fn crop(&self, x: i32, y: i32, width: u32, height: u32) -> Image {
        let mut part = Image::new(x, y, width, height);
        part.blit(self);
        part
    }
}

/// A room's scene, built the first time it is asked for.
pub fn scene(kind: Kind) -> &'static Scene {
    static SCENES: [OnceLock<Scene>; 2] = [const { OnceLock::new() }; 2];
    SCENES[kind.id() as usize].get_or_init(|| build(kind, CORE).0)
}

/// The still picture of a room without anyone in it, filling the whole view.
pub fn picture(kind: Kind, view: View) -> Image {
    // Some art looks at the pixel it grows from, so paint a little past the edges.
    const MARGIN: u32 = 2;
    let padded = View {
        x: view.x - MARGIN as i32,
        y: view.y - MARGIN as i32,
        width: view.width + 2 * MARGIN,
        height: view.height + 2 * MARGIN,
    };
    let mut image = Image::new(view.x, view.y, view.width, view.height);
    image.blit(&build(kind, padded).1);
    image
}

const CORE: View = View {
    x: 0,
    y: 0,
    width: WIDTH,
    height: HEIGHT,
};

fn build(kind: Kind, view: View) -> (Scene, Image) {
    let mut plan = Plan::new(COLS, ROWS, 0, WALL as u32);
    match kind {
        Kind::Lounge => lounge::furnish(&mut plan),
        Kind::Campfire => campfire::furnish(&mut plan),
    }
    let mut b = Builder {
        back: Image::new(view.x, view.y, view.width, view.height),
        fronts: Vec::new(),
        anims: Vec::new(),
        plan,
        offset: (0, 0),
    };
    let shadow = match kind {
        Kind::Lounge => lounge::paint(&mut b),
        Kind::Campfire => campfire::paint(&mut b),
    };
    b.fronts.sort_by_key(|f| f.row);
    let scene = Scene {
        kind,
        width: WIDTH,
        height: HEIGHT,
        plan: b.plan,
        fronts: b.fronts,
        anims: b.anims,
        shadow,
    };
    (scene, b.back)
}

// Every room shares one floor, so changing the background keeps people where they are
// unless furniture now stands there.
pub(crate) const COLS: u8 = 17;
pub(crate) const ROWS: u8 = 6;
/// Height of the wall, or the sky, behind the floor.
pub(crate) const WALL: i32 = 64;
pub(crate) const WIDTH: u32 = COLS as u32 * TILE;
pub(crate) const FLOOR_BOTTOM: i32 = WALL + ROWS as i32 * TILE as i32;
const HEIGHT: u32 = FLOOR_BOTTOM as u32 + 20;

/// Paints a scene: the still picture, the furniture fronts and the moving shapes.
pub(crate) struct Builder {
    pub back: Image,
    pub fronts: Vec<Front>,
    pub anims: Vec<Anim>,
    pub plan: Plan,
    /// How far [`Self::at`] has moved the pen.
    offset: (i32, i32),
}

impl Builder {
    /// Runs `draw` with everything it paints moved by `dx`, `dy`.
    pub fn at(&mut self, dx: i32, dy: i32, draw: impl FnOnce(&mut Self)) {
        let shift = |b: &mut Self, dx: i32, dy: i32| {
            b.back.x -= dx;
            b.back.y -= dy;
            b.offset.0 += dx;
            b.offset.1 += dy;
        };
        shift(self, dx, dy);
        draw(self);
        shift(self, -dx, -dy);
    }

    /// Paints a piece of furniture standing on the floor with its feet at `base`: drawn
    /// into the room, and whatever rises into the tiles behind it is also kept as a front.
    pub fn standing(
        &mut self,
        (x, y, w, h): (i32, i32, u32, u32),
        base: i32,
        draw: impl FnOnce(&mut Image),
    ) {
        let mut piece = Image::new(x, y, w, h);
        draw(&mut piece);
        self.back.blit(&piece);
        let (dx, dy) = self.offset;
        let row = (base + dy - 1 - WALL).div_euclid(TILE as i32);
        let row_top = WALL + row * TILE as i32 - dy;
        if (1..i32::from(ROWS)).contains(&row)
            && let Some(mut image) = piece.above(row_top)
        {
            image.x += dx;
            image.y += dy;
            self.fronts.push(Front {
                image,
                row: row as u8,
            });
        }
    }

    /// Adds a one-color moving shape drawn by `draw` inside a box.
    pub fn anim(
        &mut self,
        (x, y, w, h): (i32, i32, u32, u32),
        color: Rgba,
        motion: Motion,
        draw: impl FnOnce(&mut Image),
    ) {
        let mut mask = Image::new(x, y, w, h);
        draw(&mut mask);
        if let Some(mut anim) = Anim::from_mask(&mask, color, motion) {
            anim.x += self.offset.0;
            anim.y += self.offset.1;
            self.anims.push(anim);
        }
    }
}

/// Shorthand for drawing anim masks: any opaque color marks the shape.
pub(crate) const INK: Rgba = rgb(0xffffff);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_leave_room_to_stand_and_sit() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_id(kind.id()), Some(kind));
            let s = scene(kind);
            let order = s.plan.arrival_order();
            assert!(order.len() >= 60, "{kind:?}: {} free", order.len());
            let seats = order.iter().filter(|&&t| s.plan.lift(t) > 0).count();
            assert!(seats >= 8, "{kind:?}: {seats} seats");
            // The walk in from the door is never blocked.
            let inside = Tile {
                x: s.plan.door.x,
                y: ROWS - 1,
            };
            assert!(s.plan.walkable(inside), "{kind:?}");
            assert!(s.fronts.is_sorted_by_key(|f| f.row), "{kind:?}");
            for f in &s.fronts {
                // A front only covers what is behind its own row.
                let row_top = WALL + i32::from(f.row) * TILE as i32;
                assert!(f.image.rows().end <= row_top, "{kind:?} row {}", f.row);
            }
        }
    }

    #[test]
    fn nobody_can_stand_where_furniture_hides_them() {
        for kind in Kind::ALL {
            let s = scene(kind);
            for tile in s.plan.arrival_order() {
                let (x, y) = s.plan.origin(tile);
                let (x, y) = (x as i32, y as i32 - i32::from(s.plan.lift(tile)));
                // The middle of the tile, where a bot's body is.
                let hidden = (y + 2..y + 14)
                    .flat_map(|py| (x + 3..x + 13).map(move |px| (px, py)))
                    .filter(|&(px, py)| {
                        s.fronts
                            .iter()
                            .any(|f| f.row > tile.y && f.image.get(px, py)[3] > 0)
                    })
                    .count();
                assert!(hidden <= 30, "{kind:?} {tile:?}: {hidden} of 120 hidden");
            }
        }
    }

    #[test]
    fn pictures_fill_any_view_and_agree_where_they_overlap() {
        let wide = View {
            x: -96,
            y: -64,
            width: 480,
            height: 320,
        };
        for kind in Kind::ALL {
            let core = picture(kind, CORE);
            let wide = picture(kind, wide);
            assert!(wide.pixels.iter().all(|p| p[3] == 255), "{kind:?}");
            for y in core.rows() {
                for x in core.columns() {
                    assert_eq!(core.get(x, y), wide.get(x, y), "{kind:?} {x},{y}");
                }
            }
        }
    }
}
