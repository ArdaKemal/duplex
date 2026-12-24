//! Every user's pixel bot, generated once per identity from `duplex-creature` and painted as
//! crisp quads. The bot's body color is the user's identity color everywhere else.
//!
//! An identity is the account's `PeerId` (`UserId::peer_id`), so every device of the same
//! user shows the same bot. Views resolve device peers to it before asking for a bot.

use super::{palette::active_palette, tokens::*};
use duplex_core::PeerId;
use duplex_creature::{Colors, Creature, Facing, Pixel, Pose, Rgb, SIZE, Theme};
use gpui::{prelude::*, *};
use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc};

struct Bot {
    creature: Creature,
    dark: Colors,
    light: Colors,
    /// The columns the portrait rows actually use.
    portrait_columns: Range<usize>,
}

impl Bot {
    fn colors(&self) -> &Colors {
        if active_palette().is_dark {
            &self.dark
        } else {
            &self.light
        }
    }
}

thread_local! {
    // Bots are drawn on the UI thread only. There is one entry per person ever seen, a few
    // kilobytes each, so the cache is never trimmed.
    static BOTS: RefCell<HashMap<PeerId, Rc<Bot>>> = RefCell::default();
}

fn bot(identity: PeerId) -> Rc<Bot> {
    BOTS.with(|bots| {
        bots.borrow_mut()
            .entry(identity)
            .or_insert_with(|| {
                let creature = Creature::from_identity(identity.0.as_bytes());
                let idle = creature.sprite(Facing::Front, Pose::Idle);
                let used = |x: usize| creature.portrait().any(|y| idle.get(x, y) != Pixel::Empty);
                let first = (0..SIZE).find(|&x| used(x)).unwrap_or(0);
                let end = (0..SIZE).rfind(|&x| used(x)).map_or(SIZE, |x| x + 1);
                Rc::new(Bot {
                    dark: creature.colors(Theme::Dark),
                    light: creature.colors(Theme::Light),
                    portrait_columns: first..end,
                    creature,
                })
            })
            .clone()
    })
}

fn rgba(c: Rgb) -> Rgba {
    Rgba {
        r: c.r as f32 / 255.,
        g: c.g as f32 / 255.,
        b: c.b as f32 / 255.,
        a: 1.,
    }
}

/// The user's color for cursors, selections and tints: their bot's body color.
pub fn identity_color(identity: PeerId) -> Rgba {
    let bot = bot(identity);
    let theme = if active_palette().is_dark {
        Theme::Dark
    } else {
        Theme::Light
    };
    rgba(bot.creature.identity_color(theme))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotFrame {
    /// The whole bot.
    Full,
    /// Head, antennas and shoulders, for avatars.
    Portrait,
}

/// How a bot is shaded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BotLook {
    Normal,
    /// Muted toward gray, for people who are away.
    Away,
    /// See-through, where your bot would go.
    Ghost,
}

/// A user's bot in a `size`×`size` box. Away bots are muted toward gray.
pub fn bot_sprite(
    identity: PeerId,
    pose: Pose,
    frame: BotFrame,
    size: f32,
    away: bool,
) -> Canvas<()> {
    let look = if away { BotLook::Away } else { BotLook::Normal };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            paint_bot(identity, Facing::Front, pose, frame, look, bounds, window)
        },
    )
    .flex_none()
    .size(px(size))
}

/// Paints a user's bot into `bounds`, for canvases that draw many bots at once.
pub fn paint_bot(
    identity: PeerId,
    facing: Facing,
    pose: Pose,
    frame: BotFrame,
    look: BotLook,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let bot = bot(identity);
    // The whole bot keeps one density for every bot; a portrait crops to the head and fills
    // the box, leaving a little room for the tile's rounded corners.
    let (columns, rows, coverage) = match frame {
        BotFrame::Full => (0..SIZE, 0..SIZE, 1.),
        BotFrame::Portrait => (bot.portrait_columns.clone(), bot.creature.portrait(), 0.84),
    };
    // Work in device pixels so every cell edge lands on a whole pixel: adjacent cells share
    // edges exactly and the art stays sharp at fractional display scales.
    let scale = window.scale_factor();
    let width = f32::from(bounds.size.width) * scale;
    let height = f32::from(bounds.size.height) * scale;
    let extent = columns.len().max(rows.len()) as f32;
    let mut cell = width.min(height) * coverage / extent;
    if cell >= 2. {
        // Whole-pixel cells once they are big enough to be uneven.
        // The nudge keeps 3.9999 from rounding error, at fractional scales, a 4.
        cell = (cell + 0.01).floor();
    }
    let left = f32::from(bounds.origin.x) * scale + (width - cell * columns.len() as f32) / 2.;
    let top = f32::from(bounds.origin.y) * scale + (height - cell * rows.len() as f32) / 2.;
    let edge = |origin: f32, i: usize| px((origin + i as f32 * cell).round() / scale);

    let sprite = bot.creature.sprite(facing, pose);
    let colors = bot.colors();
    for (row, y) in rows.enumerate() {
        let (y0, y1) = (edge(top, row), edge(top, row + 1));
        if y1 <= y0 {
            continue;
        }
        // One quad per run of equal pixels.
        let mut x = columns.start;
        while x < columns.end {
            let pixel = sprite.get(x, y);
            let end = (x + 1..columns.end)
                .find(|&e| sprite.get(e, y) != pixel)
                .unwrap_or(columns.end);
            if let Some(color) = colors.get(pixel) {
                let (x0, x1) = (
                    edge(left, x - columns.start),
                    edge(left, end - columns.start),
                );
                if x1 > x0 {
                    let color = match look {
                        BotLook::Normal => rgba(color),
                        BotLook::Away => mix(rgba(color), text::muted(), 0.7),
                        BotLook::Ghost => fade(rgba(color), 0.45),
                    };
                    window.paint_quad(fill(
                        Bounds::from_corners(point(x0, y0), point(x1, y1)),
                        color,
                    ));
                }
            }
            x = end;
        }
    }
}
