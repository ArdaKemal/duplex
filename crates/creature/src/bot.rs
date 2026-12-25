//! The bot generator: a big boxy head with a screen or painted face, a small body, and legs, treads, a wheel
//! or a hover thruster. The other views turn the same parts, so it is always the same bot.

use crate::{
    dice::Dice,
    sprite::{Facing, Pixel, Pose, S, Sprite},
};

/// Row the body ends on; locomotion uses the two rows below it.
const BODY_BOTTOM: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sides {
    None,
    Bolts,
    Phones,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Antenna {
    None,
    Bulb,
    Twin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Face {
    /// A dark screen with glowing eyes.
    Screen,
    /// Eyes painted straight onto the head, with a speaker grill.
    Painted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Eyes {
    Dots,
    Tall,
    Bars,
    /// One visor bar across the face.
    Visor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mouth {
    None,
    Line,
    Smile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chest {
    None,
    Button,
    Lights,
    Stripe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arms {
    None,
    Stub,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Legs,
    Treads,
    Wheel,
    Hover,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Genome {
    /// Half widths in pixels, measured from the centre line.
    head_hw: i32,
    head_h: i32,
    rounded: bool,
    sides: Sides,
    antenna: Antenna,
    antenna_offset: i32,
    face: Face,
    eyes: Eyes,
    eye_gap: i32,
    mouth: Mouth,
    body_hw: i32,
    body_h: i32,
    chest: Chest,
    arms: Arms,
    base: Base,
    highlight: bool,
}

impl Genome {
    pub fn roll(dice: &mut Dice) -> Self {
        let head_hw = dice.range(4, 6);
        let head_h = dice.range(5, 7);
        let rounded = dice.chance(60);
        let sides = dice.pick(&[Sides::None, Sides::Bolts, Sides::Phones]);
        let antenna = dice.pick(&[Antenna::None, Antenna::Bulb, Antenna::Twin, Antenna::Twin]);
        let antenna_offset = dice.range(1, head_hw - 2);
        let face = dice.pick(&[Face::Screen, Face::Screen, Face::Painted]);
        let eyes = dice.pick(&[Eyes::Dots, Eyes::Tall, Eyes::Bars, Eyes::Visor]);
        let eye_gap = dice.range(1, 2);
        let mouth = dice.pick(&[Mouth::None, Mouth::Line, Mouth::Smile]);
        let body_hw = (head_hw - dice.range(1, 2)).max(2);
        let body_h = dice.range(2, 3);
        let chest = dice.pick(&[Chest::None, Chest::Button, Chest::Lights, Chest::Stripe]);
        let arms = dice.pick(&[Arms::None, Arms::Stub, Arms::Long]);
        let base = dice.pick(&[
            Base::Legs,
            Base::Legs,
            Base::Treads,
            Base::Wheel,
            Base::Hover,
        ]);
        let highlight = dice.chance(80);
        Self {
            head_hw,
            head_h,
            rounded,
            sides,
            antenna,
            antenna_offset,
            face,
            eyes,
            eye_gap,
            mouth,
            body_hw,
            body_h,
            chest,
            arms,
            base,
            highlight,
        }
    }

    /// The last row of the head; the body starts on the next one.
    pub fn head_bottom(&self) -> i32 {
        BODY_BOTTOM - self.body_h
    }

    pub fn draw(&self, facing: Facing, pose: Pose) -> Sprite {
        if pose == Pose::Squash {
            let squashed = Self {
                body_h: self.body_h - 1,
                ..self.clone()
            };
            return squashed.draw(facing, Pose::Talk);
        }
        match facing {
            Facing::Front => self.upright(false, pose),
            Facing::Back => self.upright(true, pose),
            Facing::Left | Facing::Right => self.side(facing, pose),
        }
    }

    /// The bot from the front or the back, which share their shape.
    fn upright(&self, back: bool, pose: Pose) -> Sprite {
        let mut s = Sprite::empty();
        let head_bottom = self.head_bottom();
        let body_top = head_bottom + 1;
        let head_top = head_bottom - self.head_h + 1;
        let head_left = 8 - self.head_hw;
        let body_left = 8 - self.body_hw;

        // Head, with a darker underside and optionally clipped corners.
        for y in head_top..=head_bottom {
            for x in head_left..8 {
                let corner = self.rounded && x == head_left && (y == head_top || y == head_bottom);
                if !corner {
                    let p = if y == head_bottom {
                        Pixel::Shade
                    } else {
                        Pixel::Body
                    };
                    s.set2(x, y, p);
                }
            }
        }
        if self.highlight {
            s.set(head_left + 1, head_top, Pixel::Light);
        }

        let mid = (head_top + head_bottom) / 2;
        match self.sides {
            Sides::None => {}
            Sides::Bolts => s.set2(head_left - 1, mid, Pixel::Shade),
            Sides::Phones => {
                for y in mid - 1..=mid + 1 {
                    s.set2(head_left - 1, y, Pixel::Accent);
                }
            }
        }

        // Antennas never reach row 0, which the outline needs.
        let reach = (head_top - 1).min(3);
        match self.antenna {
            Antenna::None => {}
            Antenna::Bulb if reach >= 2 => {
                s.set2(7, head_top - 1, Pixel::Shade);
                s.set2(7, head_top - 2, Pixel::Accent);
            }
            Antenna::Bulb => s.set2(7, head_top - 1, Pixel::Accent),
            Antenna::Twin => {
                let x = 7 - self.antenna_offset;
                for y in head_top - reach + 1..head_top {
                    s.set2(x, y, Pixel::Shade);
                }
                s.set2(x, head_top - reach, Pixel::Accent);
            }
        }

        match self.face {
            _ if back => self.nape(&mut s, head_top, head_bottom, pose),
            Face::Screen => self.screen(&mut s, head_top, head_bottom, head_left, pose),
            Face::Painted => self.painted(&mut s, head_top, head_bottom, pose),
        }

        // Body.
        for y in body_top..=BODY_BOTTOM {
            for x in body_left..8 {
                let p = if y == BODY_BOTTOM {
                    Pixel::Shade
                } else {
                    Pixel::Body
                };
                s.set2(x, y, p);
            }
        }
        match self.chest {
            Chest::None => {}
            // Only a stripe goes all the way around.
            Chest::Button | Chest::Lights if back => {}
            Chest::Button => s.set2(7, body_top, Pixel::Accent),
            Chest::Lights => {
                if self.body_hw >= 3 {
                    s.set2(body_left + 1, body_top, Pixel::Accent);
                    s.set2(7, body_top, Pixel::Eye);
                } else {
                    s.set2(7, body_top, Pixel::Accent);
                }
            }
            Chest::Stripe => {
                for x in body_left..8 {
                    s.set2(x, body_top, Pixel::Accent);
                }
            }
        }
        match self.arms {
            Arms::None => {}
            Arms::Stub => s.set2(body_left - 1, body_top, Pixel::Shade),
            Arms::Long => {
                s.set2(body_left - 1, body_top, Pixel::Shade);
                s.set2(body_left - 1, body_top + 1, Pixel::Shade);
                // Hands stay off the ground when the bot squashes.
                let hand = (body_top + 2).min(BODY_BOTTOM + 1);
                s.set2(body_left - 1, hand, Pixel::Light);
            }
        }

        let ground = BODY_BOTTOM + 1;
        match self.base {
            Base::Legs => {
                let x = body_left + 1;
                s.set2(x, ground, Pixel::Shade);
                s.set2(x, ground + 1, Pixel::Shade);
                s.set2(x - 1, ground + 1, Pixel::Shade);
            }
            Base::Treads => {
                for x in body_left - 1..8 {
                    s.set2(x, ground, Pixel::Shade);
                    let gap = (7 - x) % 2 == 1;
                    s.set2(x, ground + 1, if gap { Pixel::Mouth } else { Pixel::Shade });
                }
            }
            Base::Wheel => {
                s.set2(6, ground, Pixel::Shade);
                s.set2(7, ground, Pixel::Mouth);
                s.set2(6, ground + 1, Pixel::Shade);
                s.set2(7, ground + 1, Pixel::Shade);
            }
            Base::Hover => {
                s.set2(6, ground + 1, Pixel::Accent);
                s.set2(7, ground + 1, Pixel::Accent);
            }
        }

        s.outline();
        s
    }

    /// The back of the head: a hatch with a lamp that is lit while the bot talks, since its
    /// mouth is out of sight.
    fn nape(&self, s: &mut Sprite, top: i32, bottom: i32, pose: Pose) {
        for y in top + 2..bottom {
            for x in 6..8 {
                s.set2(x, y, Pixel::Shade);
            }
        }
        if pose.talks() {
            s.set2(7, bottom - 1, Pixel::Eye);
        }
    }

    /// The bot in profile: drawn looking right, then mirrored to look left.
    fn side(&self, facing: Facing, pose: Pose) -> Sprite {
        let mut s = Sprite::empty();
        let head_bottom = self.head_bottom();
        let body_top = head_bottom + 1;
        let head_top = head_bottom - self.head_h + 1;
        // Heads and bodies are a little shallower than they are wide.
        let depth = (2 * self.head_hw - 2).max(7);
        let left = 8 - depth / 2;
        let right = left + depth - 1;
        let body_depth = (2 * self.body_hw - 2).max(4);
        let body_left = 8 - body_depth / 2;
        let body_right = body_left + body_depth - 1;

        for y in head_top..=head_bottom {
            for x in left..=right {
                let corner = self.rounded
                    && (x == left || x == right)
                    && (y == head_top || y == head_bottom);
                if !corner {
                    let p = if y == head_bottom {
                        Pixel::Shade
                    } else {
                        Pixel::Body
                    };
                    s.set(x, y, p);
                }
            }
        }

        // The ear on this side, behind the face.
        let mid = (head_top + head_bottom) / 2;
        let ear = left + (depth - 5) / 2;
        match self.sides {
            Sides::None => {}
            Sides::Bolts => s.set(ear, mid, Pixel::Shade),
            Sides::Phones => {
                for y in mid - 1..=mid + 1 {
                    s.set(ear, y, Pixel::Accent);
                    s.set(ear + 1, y, Pixel::Accent);
                }
            }
        }

        // Twin antennas line up, so only the near one shows.
        let reach = (head_top - 1).min(3);
        match self.antenna {
            Antenna::None => {}
            Antenna::Bulb => {
                let tall = reach >= 2;
                for x in 7..9 {
                    if tall {
                        s.set(x, head_top - 1, Pixel::Shade);
                    }
                    s.set(x, head_top - 1 - tall as i32, Pixel::Accent);
                }
            }
            Antenna::Twin => {
                for y in head_top - reach + 1..head_top {
                    s.set(7, y, Pixel::Shade);
                }
                s.set(7, head_top - reach, Pixel::Accent);
            }
        }

        match self.face {
            Face::Screen => self.side_screen(&mut s, head_top, head_bottom, right, pose),
            Face::Painted => self.side_painted(&mut s, head_top, head_bottom, right, pose),
        }

        for y in body_top..=BODY_BOTTOM {
            for x in body_left..=body_right {
                let p = if y == BODY_BOTTOM {
                    Pixel::Shade
                } else {
                    Pixel::Body
                };
                s.set(x, y, p);
            }
        }
        match self.chest {
            Chest::None => {}
            Chest::Button => s.set(body_right, body_top, Pixel::Accent),
            Chest::Lights => {
                s.set(body_right, body_top, Pixel::Eye);
                s.set(body_right - 1, body_top, Pixel::Accent);
            }
            Chest::Stripe => {
                for x in body_left..=body_right {
                    s.set(x, body_top, Pixel::Accent);
                }
            }
        }
        match self.arms {
            Arms::None => {}
            Arms::Stub => s.set(7, body_top, Pixel::Shade),
            // Reaching a little forward.
            Arms::Long => {
                s.set(7, body_top, Pixel::Shade);
                s.set(7, body_top + 1, Pixel::Shade);
                s.set(8, body_top + 1, Pixel::Light);
            }
        }

        let ground = BODY_BOTTOM + 1;
        match self.base {
            Base::Legs => {
                // Feet point the way the bot looks.
                for x in [body_left + (body_depth > 4) as i32, body_right - 1] {
                    s.set(x, ground, Pixel::Shade);
                    s.set(x, ground + 1, Pixel::Shade);
                    s.set(x + 1, ground + 1, Pixel::Shade);
                }
            }
            Base::Treads => {
                for x in body_left - 1..=body_right + 1 {
                    s.set(x, ground, Pixel::Shade);
                    let gap = (x - body_left) % 2 == 0;
                    s.set(x, ground + 1, if gap { Pixel::Mouth } else { Pixel::Shade });
                }
            }
            Base::Wheel => {
                for x in 6..10 {
                    let hub = x == 7 || x == 8;
                    s.set(x, ground, if hub { Pixel::Mouth } else { Pixel::Shade });
                    s.set(x, ground + 1, Pixel::Shade);
                }
            }
            Base::Hover => {
                s.set(7, ground + 1, Pixel::Accent);
                s.set(8, ground + 1, Pixel::Accent);
            }
        }

        let mut shine = left + 1;
        if facing == Facing::Left {
            s.mirror();
            shine = S - 1 - right + 1;
        }
        // The light stays where it is when the bot turns.
        if self.highlight {
            s.set(shine, head_top, Pixel::Light);
        }
        s.outline();
        s
    }

    /// The screen wraps around the front of the head, so one eye shows from the side.
    fn side_screen(&self, s: &mut Sprite, top: i32, bottom: i32, right: i32, pose: Pose) {
        let (y0, y1) = (top + 1, bottom - 1);
        for y in y0..=y1 {
            for x in right - 3..=right {
                s.set(x, y, Pixel::Mouth);
            }
        }
        let eye = y0 + (y1 - y0 - 2).clamp(0, 1);
        let x = right - 1;
        s.set(x, eye, Pixel::Eye);
        let tall_eye = self.eyes == Eyes::Tall && eye + 1 < y1;
        match self.eyes {
            Eyes::Dots => {}
            Eyes::Tall => {
                if tall_eye {
                    s.set(x, eye + 1, Pixel::Eye);
                }
            }
            Eyes::Bars => s.set(x - 1, eye, Pixel::Eye),
            Eyes::Visor => {
                s.set(x - 1, eye, Pixel::Eye);
                s.set(right, eye, Pixel::Eye);
            }
        }
        let free = y1 > eye + 1 + tall_eye as i32;
        if pose.talks() {
            s.set(right - 1, y1, Pixel::Eye);
            s.set(right, y1, Pixel::Eye);
            if free {
                s.set(right, y1 - 1, Pixel::Eye);
            }
            return;
        }
        if !free {
            return;
        }
        match self.mouth {
            Mouth::None => {}
            Mouth::Line => s.set(right, y1, Pixel::Eye),
            Mouth::Smile => {
                s.set(right - 1, y1 - 1, Pixel::Eye);
                s.set(right, y1, Pixel::Eye);
            }
        }
    }

    fn side_painted(&self, s: &mut Sprite, top: i32, bottom: i32, right: i32, pose: Pose) {
        let eye = top + 1 + (self.head_h - 5).min(1);
        let x = right - 1;
        match self.eyes {
            Eyes::Dots => s.set(x, eye, Pixel::Pupil),
            Eyes::Tall => {
                s.set(x, eye, Pixel::Eye);
                s.set(x, eye + 1, Pixel::Pupil);
            }
            Eyes::Bars => {
                s.set(x, eye, Pixel::Eye);
                s.set(x - 1, eye, Pixel::Eye);
                s.set(x - 1, eye + 1, Pixel::Eye);
                s.set(x, eye + 1, Pixel::Pupil);
            }
            Eyes::Visor => {
                for x in right - 3..=right {
                    s.set(x, eye, Pixel::Mouth);
                }
                s.set(x, eye, Pixel::Eye);
            }
        }
        let grill = bottom - 1;
        if grill <= eye + 1 {
            return;
        }
        if pose.talks() {
            s.set(right - 1, grill, Pixel::Mouth);
            s.set(right, grill, Pixel::Mouth);
            if grill - 1 > eye + 1 {
                s.set(right, grill - 1, Pixel::Mouth);
            } else {
                s.set(right - 2, grill, Pixel::Mouth);
            }
            return;
        }
        match self.mouth {
            Mouth::None => {}
            Mouth::Line => {
                s.set(right - 1, grill, Pixel::Mouth);
                s.set(right, grill, Pixel::Mouth);
            }
            Mouth::Smile => {
                s.set(right - 2, grill, Pixel::Mouth);
                s.set(right, grill, Pixel::Mouth);
            }
        }
    }

    fn screen(&self, s: &mut Sprite, top: i32, bottom: i32, left: i32, pose: Pose) {
        let (y0, y1) = (top + 1, bottom - 1);
        for y in y0..=y1 {
            for x in left + 1..8 {
                s.set2(x, y, Pixel::Mouth);
            }
        }
        let rows = y1 - y0 + 1;
        // Eyes sit high on tall screens and leave the bottom row for the mouth.
        let eye = y0 + (rows - 3).clamp(0, 1);
        // Eyes keep one screen column free on their outer side and, unless the screen is too
        // narrow, at least one between them, so two eyes never merge into one bar.
        let room = 7 - (left + 2);
        let eyes = match self.eyes {
            Eyes::Bars if room < 2 => Eyes::Dots,
            eyes => eyes,
        };
        let width = if eyes == Eyes::Bars { 2 } else { 1 };
        let inner = 7 - self.eye_gap.min(room - (width - 1)).max(0);
        match eyes {
            Eyes::Dots => s.set2(inner, eye, Pixel::Eye),
            Eyes::Tall => {
                s.set2(inner, eye, Pixel::Eye);
                if eye + 1 < y1 {
                    s.set2(inner, eye + 1, Pixel::Eye);
                }
            }
            Eyes::Bars => {
                s.set2(inner, eye, Pixel::Eye);
                s.set2(inner - 1, eye, Pixel::Eye);
            }
            Eyes::Visor => {
                for x in left + 2..8 {
                    s.set2(x, eye, Pixel::Eye);
                }
            }
        }
        let tall_eyes = eyes == Eyes::Tall && eye + 1 < y1;
        let free = y1 > eye + 1 + tall_eyes as i32;
        if pose.talks() {
            // A little level meter.
            s.set2(6, y1, Pixel::Eye);
            s.set2(7, y1, Pixel::Eye);
            if free && y1 - 1 > eye + tall_eyes as i32 {
                s.set2(7, y1 - 1, Pixel::Eye);
            }
            return;
        }
        if !free {
            return;
        }
        match self.mouth {
            Mouth::None => {}
            Mouth::Line => s.set2(7, y1, Pixel::Eye),
            Mouth::Smile => {
                s.set2(6, y1 - 1, Pixel::Eye);
                s.set2(7, y1, Pixel::Eye);
            }
        }
    }

    fn painted(&self, s: &mut Sprite, top: i32, bottom: i32, pose: Pose) {
        let eye = top + 1 + (self.head_h - 5).min(1);
        let inner = 7 - self.eye_gap.min(self.head_hw - 3);
        match self.eyes {
            Eyes::Dots => s.set2(inner, eye, Pixel::Pupil),
            Eyes::Tall => {
                s.set2(inner, eye, Pixel::Eye);
                s.set2(inner, eye + 1, Pixel::Pupil);
            }
            Eyes::Bars => {
                s.set2(inner, eye, Pixel::Eye);
                s.set2(inner - 1, eye, Pixel::Eye);
                s.set2(inner - 1, eye + 1, Pixel::Eye);
                s.set2(inner, eye + 1, Pixel::Pupil);
            }
            Eyes::Visor => {
                for x in 8 - self.head_hw + 1..8 {
                    s.set2(x, eye, Pixel::Mouth);
                }
                s.set2(inner, eye, Pixel::Eye);
            }
        }
        // The grill sits just above the darker underside row.
        let grill = bottom - 1;
        if grill <= eye + 1 {
            return;
        }
        if pose.talks() {
            s.set2(6, grill, Pixel::Mouth);
            s.set2(7, grill, Pixel::Mouth);
            if grill - 1 > eye + 1 {
                s.set2(7, grill - 1, Pixel::Mouth);
            } else {
                s.set2(5, grill, Pixel::Mouth);
            }
            return;
        }
        match self.mouth {
            Mouth::None => {}
            Mouth::Line => {
                s.set2(6, grill, Pixel::Mouth);
                s.set2(7, grill, Pixel::Mouth);
            }
            Mouth::Smile => {
                s.set2(5, grill, Pixel::Mouth);
                s.set2(7, grill, Pixel::Mouth);
            }
        }
    }
}
