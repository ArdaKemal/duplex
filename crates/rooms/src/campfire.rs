//! The Campfire: a clearing in the woods at night. A fire throws sparks and smoke under the
//! stars, the tent glows, the moon shivers on the pond and fireflies wander the grass.

use crate::paint::{Image, Rgba, hash, mix, rgb, rgba};
use crate::{Builder, COLS, FLOOR_BOTTOM, Facing, INK, Motion, Plan, WALL as SKY, WIDTH};

const OUTLINE: Rgba = rgb(0x0e1418);
const SHADOW: Rgba = rgba(0x050a08, 100);

const GRASS: [Rgba; 3] = [rgb(0x2e4a2c), rgb(0x2a4529), rgb(0x31502f)];
const GRASS_LIGHT: Rgba = rgb(0x3f6338);
const GRASS_DARK: Rgba = rgb(0x223a22);
const DIRT: Rgba = rgb(0x5a4632);
const BARK: Rgba = rgb(0x6a4228);
const BARK_DARK: Rgba = rgb(0x4a2c1a);
const RINGS: Rgba = rgb(0xb08a5a);
const PINE: Rgba = rgb(0x1e3a2a);
const PINE_LIGHT: Rgba = rgb(0x2f5638);

const FIRE_RED: Rgba = rgb(0xe0502a);
const FIRE_ORANGE: Rgba = rgb(0xff8c2a);
const FIRE_YELLOW: Rgba = rgb(0xffd25a);
const FIRE_WHITE: Rgba = rgb(0xfff3c8);
const GLOW: Rgba = rgba(0xff9a3c, 30);

/// Tufts and flowers are scattered over a strip this wide, starting this far to the left of
/// the room, so they are the same in every view.
const SCATTER: u32 = 760;
const SCATTER_LEFT: i32 = 244;

/// The fire pit's centre, on tile (8, 2).
const FIRE_X: i32 = 136;
const FIRE_Y: i32 = SKY + 2 * 16 + 10;

pub(crate) fn furnish(plan: &mut Plan) {
    plan.block(1, 0, 3, 2); // tent
    plan.block(4, 1, 1, 1); // backpack
    plan.block(13, 0, 3, 2); // pond
    plan.block(11, 0, 1, 2); // lantern, and the spot behind it
    plan.block(8, 1, 1, 2); // fire, and the spot behind its flames
    plan.block(0, 3, 1, 3); // pines, and the spots their crowns hide
    plan.block(16, 3, 1, 3);
    // Logs and stumps in a ring around the fire.
    for (x, y, count) in LOGS {
        plan.seats(x, y, count, SIT);
    }
    for (x, y, count, facing) in SIDE_LOGS {
        for y in y..y + count {
            plan.seat(x, y, SIT, facing);
        }
    }
    for (x, y) in STUMPS {
        plan.seats(x, y, 1, SIT);
    }
}

/// Log benches as their first tile and length, and single stumps.
const LOGS: [(u8, u8, u8); 2] = [(7, 0, 3), (7, 4, 3)];
/// Logs running away from you, beside the fire, and which way people on them look.
const SIDE_LOGS: [(u8, u8, u8, Facing); 2] = [(4, 2, 2, Facing::Right), (12, 2, 2, Facing::Left)];
const STUMPS: [(u8, u8); 2] = [(5, 4), (11, 4)];
/// How high a log holds you.
const SIT: u8 = 4;

pub(crate) fn paint(b: &mut Builder) -> Rgba {
    sky(b);
    mountains(&mut b.back);
    treeline(&mut b.back);
    ground(&mut b.back);
    b.at(48, 0, pond);
    b.at(16, 0, |b| {
        tent(b);
        backpack(b);
    });
    b.at(48, 0, lantern);
    decorations(&mut b.back);
    for (x, y, count) in LOGS {
        log(b, i32::from(x), i32::from(y), i32::from(count));
    }
    for (x, y, count, _) in SIDE_LOGS {
        side_log(b, i32::from(x), i32::from(y), i32::from(count));
    }
    for (x, y) in STUMPS {
        stump(b, i32::from(x), i32::from(y));
    }
    fire(b);
    // The woods close in past the clearing's edges, back to front.
    for i in 0..24 {
        let base = SKY + 22 + i * 4;
        let reach = (hash(i, 0, 71) % 150) as i32;
        pine(b, -14 - reach, base, i as u32);
        pine(
            b,
            WIDTH as i32 + 14 + (hash(i, 1, 71) % 150) as i32,
            base,
            i as u32 + 40,
        );
    }
    pine(b, 8, FLOOR_BOTTOM - 1, 1);
    pine(b, WIDTH as i32 - 8, FLOOR_BOTTOM - 1, 2);
    front_edge(&mut b.back);
    fireflies(b);
    SHADOW
}

fn sky(b: &mut Builder) {
    let img = &mut b.back;
    let bands = [
        rgb(0x0d1230),
        rgb(0x141a40),
        rgb(0x1c2150),
        rgb(0x262a5a),
        rgb(0x34306a),
        rgb(0x4a3a6a),
    ];
    for y in img.y..SKY {
        let t = y.max(0) as f32 / SKY as f32 * (bands.len() - 1) as f32;
        let i = t as usize;
        // Dither between bands instead of blending, like the old consoles.
        let next = (i + 1).min(bands.len() - 1);
        let f = t - i as f32;
        for x in img.columns() {
            let pick = f > 0.5 + if (x + y) % 2 == 0 { 0.18 } else { -0.18 };
            img.put(x, y, if pick { bands[next] } else { bands[i] });
        }
    }
    // Stars, thicker along a faint band of the galaxy.
    for y in img.y..44 {
        for x in img.columns() {
            let h = hash(x, y, 101);
            let band = ((x as f32 * 0.32 - y as f32 - 4.).abs() < 9.) as u32;
            if h.is_multiple_of(90 - band * 55) {
                let a = 80 + (h >> 8) % 170;
                img.put(x, y, rgba(0xe8ecff, a as u8));
            } else if band == 1 && h.is_multiple_of(7) {
                img.put(x, y, rgba(0x6a6ab0, 40));
            }
        }
    }
    b.at(54, 0, |b| moon(&mut b.back));
    // Twinkling stars.
    for (i, (x, y)) in [
        (22, 8),
        (61, 5),
        (96, 12),
        (128, 4),
        (252, 24),
        (197, 9),
        (84, 26),
        (38, 30),
    ]
    .into_iter()
    .enumerate()
    {
        b.anim(
            (x - 1, y - 1, 3, 3),
            rgb(0xffffff),
            Motion::Pulse {
                period_ms: 1500 + (i as u32 * 613) % 2100,
                from: 0.15,
                to: 1.,
            },
            |m| {
                m.put(x, y, INK);
                if i % 3 != 1 {
                    m.put(x - 1, y, INK);
                    m.put(x + 1, y, INK);
                    m.put(x, y - 1, INK);
                    m.put(x, y + 1, INK);
                }
            },
        );
    }
}

fn moon(img: &mut Image) {
    // Moon with a halo and craters.
    img.ellipse(170., 16., 13., 13., rgba(0xf6ecc8, 18));
    img.ellipse(170., 16., 10., 10., rgba(0xf6ecc8, 22));
    img.ellipse(170., 16., 7.5, 7.5, rgb(0xf6ecc8));
    img.ellipse(168., 14., 2., 1.5, rgb(0xe0d4a8));
    img.ellipse(173., 18., 1.5, 1.5, rgb(0xe0d4a8));
    img.ellipse(167., 19., 1., 1., rgb(0xe0d4a8));
    // A thin cloud across the moon.
    for (x, y, w) in [(150, 22, 30), (156, 23, 34), (146, 24, 16)] {
        img.hline(x, y, w, rgb(0x3a3c6a));
        img.hline(x + 3, y - 1, w - 8, rgb(0x55578a));
    }
    for (x, y, w) in [(40, 14, 22), (46, 15, 26)] {
        img.hline(x, y, w, rgba(0x3a3c6a, 200));
    }
}

fn mountains(img: &mut Image) {
    for x in img.columns() {
        let xf = x as f32;
        let far = 34.
            + (xf * 0.045).sin() * 6.
            + (xf * 0.11 + 1.).sin() * 3.
            + (xf * 0.023 + 2.).sin() * 5.;
        let far = far as i32;
        img.vline(x, far, SKY - far, rgb(0x2a2850));
        img.put(x, far, rgb(0x3e3c70));
        let near = 44. + (xf * 0.06 + 3.).sin() * 4. + (xf * 0.15).sin() * 2.;
        let near = near as i32;
        img.vline(x, near, SKY - near, rgb(0x1f1d3c));
    }
}

fn treeline(img: &mut Image) {
    let mut x = -1200;
    let mut n = 0;
    while x < img.columns().end + 12 {
        let h = hash(n, 0, 77);
        let height = 14 + (h % 14) as i32;
        let half = 4 + (h / 14 % 3) as i32;
        let top = SKY - height;
        for y in top..SKY + 2 {
            let w = ((y - top) * half / height).max(0) + ((y - top) % 4 == 3) as i32;
            img.hline(x - w, y, w * 2 + 1, rgb(0x101c24));
        }
        x += 6 + (h / 50 % 6) as i32;
        n += 1;
    }
}

fn ground(img: &mut Image) {
    for y in SKY..img.rows().end {
        for x in img.columns() {
            let h = hash(x.div_euclid(2), y / 2, 5);
            img.put(x, y, GRASS[(h % 3) as usize]);
        }
    }
    // Where the grass meets the trees.
    img.rect(img.x, SKY, img.width as i32, 2, rgba(0x05080a, 120));
    // Clearing around the fire, with a path down to the edge.
    let (cx, cy) = (FIRE_X as f32 + 0.5, FIRE_Y as f32);
    img.ellipse_with(cx, cy, 62., 34., |x, y| {
        let d = ((x as f32 + 0.5 - cx) / 62.).powi(2) + ((y as f32 + 0.5 - cy) / 34.).powi(2);
        let edge = d > 0.8 && hash(x, y, 9).is_multiple_of(3);
        (!edge).then(|| mix(DIRT, rgb(0x7a5e40), (1. - d).max(0.) * 0.6))
    });
    for y in FIRE_Y + 28..img.rows().end {
        let sway = ((y as f32) * 0.2).sin() * 2.;
        let x0 = FIRE_X - 6 + sway as i32;
        for x in x0..x0 + 13 {
            if !((x == x0 || x == x0 + 12) && hash(x, y, 13).is_multiple_of(2)) {
                img.put(x, y, DIRT);
            }
        }
    }
    for i in 0..60 {
        let x = FIRE_X - 54 + (hash(i, 0, 17) % 108) as i32;
        let y = FIRE_Y - 26 + (hash(i, 1, 17) % 54) as i32;
        if !GRASS.contains(&img.get(x, y)) {
            img.put(x, y, rgb(0x6e5c48));
        }
    }
    // Tufts.
    for i in 0..620 {
        let x = (hash(i, 3, 19) % SCATTER) as i32 - SCATTER_LEFT;
        let y = SKY + 3 + (hash(i, 4, 19) % 92) as i32;
        if GRASS.contains(&img.get(x, y)) {
            img.put(x, y, GRASS_LIGHT);
            img.put(x - 1, y - 1, GRASS_LIGHT);
            img.put(x + 1, y - 1, GRASS_LIGHT);
            img.put(x, y + 1, GRASS_DARK);
        }
    }
}

fn pond(b: &mut Builder) {
    let img = &mut b.back;
    let (cx, cy) = (184.5, 81.);
    img.ellipse(cx, cy + 1., 23., 13., rgb(0x5a5a62));
    img.ellipse(cx, cy, 22., 12., rgb(0x172840));
    img.ellipse(cx, cy + 1., 20., 10., rgb(0x1f3550));
    img.ellipse(cx - 4., cy + 3., 12., 5., rgb(0x24405e));
    for (x, y) in [
        (163, 78),
        (166, 88),
        (178, 91),
        (196, 90),
        (205, 82),
        (199, 71),
        (170, 70),
    ] {
        img.rect(x, y, 3, 2, rgb(0x7a7884));
        img.hline(x, y, 3, rgb(0x9a98a4));
    }
    // Moon on the water.
    for (x, y, w) in [(181, 76, 6), (182, 79, 4), (180, 82, 7), (183, 85, 3)] {
        img.hline(x, y, w, rgba(0xf6ecc8, 150));
    }
    // Lily pads.
    for (x, y) in [(172., 84.), (192., 79.)] {
        img.ellipse(x, y, 3., 1.8, rgb(0x3f7a45));
        img.put(x as i32 + 1, y as i32, rgb(0x1f3550));
    }
    img.rect(171, 83, 2, 1, rgb(0xe07aa0));
    // Cattails.
    for (i, x) in [202, 204, 206].into_iter().enumerate() {
        let top = 66 + i as i32 * 2;
        img.vline(x, top, 18, rgb(0x4a6a3a));
        img.rect(x, top + 2, 2, 5, rgb(0x6a4a2a));
    }
    // The reflection shivers.
    for (period, lines) in [
        (1600, [(179, 77, 9), (181, 83, 5)]),
        (2100, [(182, 80, 6), (179, 86, 8)]),
    ] {
        b.anim(
            (176, 74, 16, 14),
            rgba(0xf6ecc8, 170),
            Motion::Pulse {
                period_ms: period,
                from: 0.1,
                to: 1.,
            },
            |m| {
                for (x, y, w) in lines {
                    m.hline(x, y, w, INK);
                }
            },
        );
    }
}

fn tent(b: &mut Builder) {
    let img = &mut b.back;
    let (peak_x, peak_y, base) = (24, 52, SKY + 30);
    img.ellipse(24., base as f32 + 1., 26., 3.5, SHADOW);
    for y in peak_y..base {
        let half = (y - peak_y) * 22 / (base - peak_y);
        for x in peak_x - half..=peak_x + half {
            let c = if x < peak_x - half + 2 {
                rgb(0xa04a2a)
            } else if x < peak_x {
                rgb(0xe07a4a)
            } else if x > peak_x + half - 2 {
                rgb(0x7a3420)
            } else {
                rgb(0xc8643a)
            };
            img.put(x, y, c);
        }
        img.put(peak_x, y, rgb(0x8a3a22));
    }
    // A stripe and the open door glowing from inside.
    for y in peak_y + 12..peak_y + 15 {
        let half = (y - peak_y) * 22 / (base - peak_y);
        img.hline(peak_x - half, y, half * 2 + 1, rgb(0x3f6f8f));
    }
    for y in peak_y + 17..base {
        let half = (y - peak_y - 17) * 8 / (base - peak_y - 17);
        img.hline(peak_x - half, y, half * 2 + 1, rgb(0xd08040));
        img.put(peak_x - half - 1, y, rgb(0xf0a878));
    }
    img.rect(22, base - 8, 4, 5, rgb(0x3a2a1a));
    img.rect(23, base - 7, 2, 3, rgb(0xffe08a));
    // Guy ropes and pegs.
    for i in 0..10 {
        img.put(peak_x - 23 + i / 3, peak_y + 14 + i * 2, rgb(0xc8b89a));
        img.put(peak_x + 23 - i / 3, peak_y + 14 + i * 2, rgb(0xc8b89a));
    }
    img.vline(peak_x, peak_y - 3, 3, BARK_DARK);
    b.anim(
        (14, 69, 21, 26),
        rgba(0xffd080, 150),
        Motion::Pulse {
            period_ms: 2600,
            from: 1.,
            to: 0.45,
        },
        |m| {
            for y in peak_y + 18..base {
                let half = (y - peak_y - 17) * 8 / (base - peak_y - 17) - 1;
                if half >= 0 {
                    m.hline(peak_x - half, y, half * 2 + 1, INK);
                }
            }
        },
    );
    b.anim(
        (4, 88, 40, 12),
        rgba(0xffc070, 34),
        Motion::Pulse {
            period_ms: 2600,
            from: 1.,
            to: 0.5,
        },
        |m| {
            m.ellipse(24., 95., 18., 5., INK);
        },
    );
}

fn backpack(b: &mut Builder) {
    let base = SKY + 2 * 16 - 2;
    b.standing((50, 76, 12, 19), base, |img| {
        img.ellipse(56., base as f32, 6., 1.5, SHADOW);
        img.rect(51, 79, 10, 14, rgb(0x2f5a6a));
        img.rect(52, 78, 8, 14, rgb(0x4f7a8a));
        img.rect(52, 78, 8, 5, rgb(0x3f6a7a));
        img.hline(52, 83, 8, rgb(0x2f5a6a));
        img.rect(53, 86, 6, 4, rgb(0x3f6a7a));
        img.put(56, 84, rgb(0xd4a24c));
        img.rect(54, 76, 4, 2, rgb(0x2f5a6a));
        img.rect(51, 89, 10, 3, rgb(0xb8533a));
    });
}

fn lantern(b: &mut Builder) {
    let base = SKY + 2 * 16 - 2;
    b.standing((132, 60, 16, 36), base, |img| {
        img.ellipse(138., base as f32, 4., 1.2, SHADOW);
        img.vline(137, 64, base - 64, BARK_DARK);
        img.vline(138, 64, base - 64, BARK);
        img.hline(137, 64, 6, BARK);
        img.vline(142, 65, 2, rgb(0x2a2a30));
        img.rect(140, 67, 5, 7, rgb(0x2a2a30));
        img.rect(141, 68, 3, 5, rgb(0xffd080));
        img.hline(140, 66, 5, rgb(0x3a3a40));
    });
    b.anim(
        (128, 56, 28, 30),
        rgba(0xffd080, 36),
        Motion::Pulse {
            period_ms: 2900,
            from: 1.,
            to: 0.6,
        },
        |m| {
            m.ellipse(142.5, 70.5, 13., 13., INK);
        },
    );
}

/// A log bench, one seat per tile.
fn log(b: &mut Builder, col: i32, row: i32, seats: i32) {
    let (x, y, w) = (col * 16, SKY + row * 16 + 6, seats * 16);
    let img = &mut b.back;
    img.rect(x + 1, y + 8, w - 1, 2, SHADOW);
    img.rect(x, y, w, 8, OUTLINE);
    img.rect(x, y + 1, w, 6, BARK);
    img.rect(x + 1, y, w - 2, 3, rgb(0x8a5a38));
    img.hline(x + 1, y, w - 2, rgb(0xa8744a));
    img.hline(x, y + 6, w, BARK_DARK);
    for i in (x + 5..x + w - 6).step_by(6) {
        img.hline(i, y + 3 + (i % 3), 4, BARK_DARK);
    }
    // Sawn ends.
    for end in [x, x + w - 4] {
        img.rect(end, y + 1, 4, 6, RINGS);
        img.rect(end + 1, y + 2, 2, 4, rgb(0x8a6a44));
        img.put(end + 1, y + 3, RINGS);
    }
}

/// A log bench running away from you, one seat per tile, its near end showing its rings.
fn side_log(b: &mut Builder, col: i32, row: i32, seats: i32) {
    let (x, y) = (col * 16 + 2, SKY + row * 16 + 4);
    let near = y + seats * 16 - 9;
    let cx = x as f32 + 6.;
    let img = &mut b.back;
    img.ellipse(cx + 1., near as f32 + 2., 8., 5., SHADOW);
    img.rect(x + 11, y + 3, 4, near - y, SHADOW);
    img.rect(x - 1, y + 1, 14, near - y, OUTLINE);
    img.rect(x, y, 12, near - y, OUTLINE);
    img.ellipse(cx, near as f32, 7., 5., OUTLINE);
    // Round bark: dark at the sides, light along the top.
    img.rect(x, y + 1, 12, near - y, BARK);
    img.rect(x, y + 1, 1, near - y, BARK_DARK);
    img.rect(x + 11, y + 1, 1, near - y, BARK_DARK);
    img.rect(x + 3, y + 1, 5, near - y, rgb(0x8a5a38));
    img.rect(x + 4, y + 1, 2, near - y, rgb(0xa8744a));
    for (i, ly) in (y + 3..near - 5).step_by(4).enumerate() {
        img.vline(x + [2, 8, 5, 10][i % 4], ly, 4, BARK_DARK);
    }
    img.ellipse(cx, near as f32, 6., 4., RINGS);
    img.ellipse(cx, near as f32, 4., 2.6, rgb(0x8a6a44));
    img.ellipse(cx, near as f32, 2.6, 1.6, RINGS);
}

fn stump(b: &mut Builder, col: i32, row: i32) {
    let (cx, y) = (col as f32 * 16. + 8., (SKY + row * 16) as f32);
    let img = &mut b.back;
    img.ellipse(cx, y + 14., 8., 2.5, SHADOW);
    img.ellipse(cx, y + 12., 7., 3.5, BARK_DARK);
    img.rect(cx as i32 - 7, y as i32 + 8, 14, 5, BARK);
    img.vline(cx as i32 - 4, y as i32 + 9, 4, BARK_DARK);
    img.vline(cx as i32 + 3, y as i32 + 10, 4, BARK_DARK);
    img.ellipse(cx, y + 8., 7., 3.5, rgb(0x8a5a38));
    img.ellipse(cx, y + 8., 6., 2.8, RINGS);
    img.ellipse(cx, y + 8., 3., 1.4, rgb(0x8a6a44));
}

fn fire(b: &mut Builder) {
    let (cx, cy) = (FIRE_X, FIRE_Y);
    // Stones around a bed of ash.
    let img = &mut b.back;
    img.ellipse(cx as f32 + 0.5, cy as f32 + 1., 10., 5.5, rgb(0x2a2224));
    for i in 0..12 {
        let a = i as f32 / 12. * std::f32::consts::TAU;
        let (sx, sy) = (cx as f32 + 9. * a.cos(), cy as f32 + 1. + 5. * a.sin());
        let c = if i % 2 == 0 {
            rgb(0x7a7884)
        } else {
            rgb(0x5e5c68)
        };
        img.ellipse(sx + 0.5, sy, 2.3, 1.8, c);
        img.put(sx as i32, sy as i32 - 1, rgb(0x9a98a4));
    }
    for x in cx - 5..cx + 6 {
        if hash(x, 0, 51).is_multiple_of(2) {
            img.put(x, cy + 1, FIRE_RED);
        }
    }
    // Logs leaning into a cone; the tops rise into the row behind.
    b.standing((cx - 10, cy - 14, 22, 20), cy + 4, |img| {
        for (dx, lean) in [(-6, 1), (-2, 0), (3, -1), (6, -1)] {
            for i in 0..12 {
                let x =
                    cx + dx + lean * i / 3 + (dx > 0) as i32 * (-i / 4) + (dx < 0) as i32 * (i / 4);
                img.rect(
                    x,
                    cy + 2 - i,
                    2,
                    1,
                    if i % 4 == 0 { BARK_DARK } else { BARK },
                );
            }
        }
    });
    let flame = |m: &mut Image, x0: i32, base: i32, heights: &[i32]| {
        for (i, &h) in heights.iter().enumerate() {
            let x = x0 + i as i32 - heights.len() as i32 / 2;
            m.vline(x, base - h, h, INK);
        }
    };
    let area = (cx - 10, cy - 26, 21u32, 28u32);
    b.anim(
        area,
        FIRE_RED,
        Motion::Pulse {
            period_ms: 950,
            from: 1.,
            to: 0.6,
        },
        |m| {
            flame(
                m,
                cx,
                cy + 1,
                &[4, 7, 10, 13, 15, 17, 16, 18, 15, 13, 11, 8, 5],
            );
        },
    );
    b.anim(
        area,
        FIRE_ORANGE,
        Motion::Pulse {
            period_ms: 690,
            from: 1.,
            to: 0.15,
        },
        |m| {
            flame(m, cx - 3, cy, &[5, 9, 14, 12, 8]);
            flame(m, cx + 3, cy, &[6, 11, 17, 21, 14, 8]);
        },
    );
    b.anim(
        area,
        FIRE_ORANGE,
        Motion::Pulse {
            period_ms: 810,
            from: 0.15,
            to: 1.,
        },
        |m| {
            flame(m, cx - 4, cy, &[4, 8, 12, 7]);
            flame(m, cx + 1, cy, &[7, 12, 18, 23, 15, 9]);
            flame(m, cx + 6, cy, &[5, 9, 6]);
        },
    );
    b.anim(
        area,
        FIRE_YELLOW,
        Motion::Pulse {
            period_ms: 540,
            from: 1.,
            to: 0.3,
        },
        |m| {
            flame(m, cx - 1, cy, &[4, 7, 11, 8, 5]);
            flame(m, cx + 4, cy, &[4, 9, 6]);
        },
    );
    b.anim(
        area,
        FIRE_WHITE,
        Motion::Pulse {
            period_ms: 1130,
            from: 0.1,
            to: 0.9,
        },
        |m| {
            flame(m, cx + 1, cy - 1, &[2, 5, 6, 4]);
        },
    );
    // Sparks.
    for (i, (dx, period, drift)) in [
        (-3, 1300, -4),
        (1, 1900, 3),
        (4, 2400, 6),
        (-1, 1600, -1),
        (2, 2100, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let (x, y) = (cx + dx, cy - 16 - (i as i32 % 2) * 3);
        b.anim(
            (x, y, 1, 1),
            if i % 2 == 0 { FIRE_YELLOW } else { FIRE_ORANGE },
            Motion::Rise {
                period_ms: period,
                dx: drift,
                dy: -34,
                from: 1.,
                to: 0.,
            },
            |m| {
                m.put(x, y, INK);
            },
        );
    }
    // Smoke.
    for (i, period) in [4300, 5600].into_iter().enumerate() {
        let (x, y) = (cx - 1 + i as i32 * 2, cy - 30);
        b.anim(
            (x, y, 4, 3),
            rgba(0x8a8a9a, 90),
            Motion::Rise {
                period_ms: period,
                dx: 8 + i as i32 * 4,
                dy: -26,
                from: 0.7,
                to: 0.,
            },
            |m| {
                m.rect(x + 1, y, 2, 1, INK);
                m.rect(x, y + 1, 4, 2, INK);
            },
        );
    }
    // Firelight on the clearing.
    let (gx, gy) = (cx as f32 + 0.5, cy as f32);
    for (rx, ry, period, from) in [
        (70., 40., 2300, 0.75),
        (46., 26., 1700, 0.6),
        (24., 14., 1100, 0.7),
    ] {
        let bx = (gx - rx).floor() as i32;
        let by = (gy - ry).floor() as i32;
        b.anim(
            (bx, by, (rx * 2. + 2.) as u32, (ry * 2. + 2.) as u32),
            GLOW,
            Motion::Pulse {
                period_ms: period,
                from: 1.,
                to: from,
            },
            |m| {
                m.ellipse(gx, gy, rx, ry, INK);
            },
        );
    }
}

fn decorations(img: &mut Image) {
    // Mushrooms.
    for (x, y, c) in [
        (42, 140, rgb(0xc8403a)),
        (46, 142, rgb(0xc8403a)),
        (212, 118, rgb(0xd4a24c)),
        (232, 147, rgb(0xc8403a)),
    ] {
        img.rect(x, y, 2, 3, rgb(0xe8dcc0));
        img.rect(x - 1, y - 2, 4, 2, c);
        img.put(x - 1, y - 2, mix(c, rgb(0xffffff), 0.3));
        if c == rgb(0xc8403a) {
            img.put(x + 1, y - 2, rgb(0xffffff));
        }
    }
    // Flowers.
    for i in 0..90 {
        let x = (hash(i, 7, 23) % SCATTER) as i32 - SCATTER_LEFT;
        let y = SKY + 4 + (hash(i, 8, 23) % 88) as i32;
        if !GRASS.contains(&img.get(x, y)) {
            continue;
        }
        let c = [rgb(0xe8e0ff), rgb(0xffd87a), rgb(0xb89ae0), rgb(0xf0a0b8)]
            [(hash(i, 9, 23) % 4) as usize];
        img.put(x, y, c);
        img.put(x, y + 1, GRASS_LIGHT);
    }
    // Marshmallow sticks by the fire.
    for (x0, y0, dir) in [(116, 114, 1), (156, 114, -1)] {
        for i in 0..10 {
            img.put(x0 + dir * i, y0 - i / 2, rgb(0x8a6a44));
        }
        img.rect(
            x0 + dir * 10 - (dir < 0) as i32,
            y0 - 6,
            2,
            2,
            rgb(0xf6efe0),
        );
    }
}

/// A pine whose trunk stands at `x`, `base`; anyone behind its crown is hidden by it.
fn pine(b: &mut Builder, x: i32, base: i32, seed: u32) {
    b.standing((x - 10, base - 44, 21, 46), base, |img| {
        img.ellipse(x as f32 + 0.5, base as f32, 8., 2., SHADOW);
        img.rect(x - 1, base - 8, 3, 8, BARK);
        img.vline(x + 1, base - 8, 8, BARK_DARK);
        for tier in 0..4 {
            let top = base - 44 + tier * 9;
            let bottom = top + 14;
            for y in top..bottom {
                let half = (y - top) * (5 + tier) / 14 + 1;
                for px in x - half..=x + half {
                    let lit = px < x - half / 2 && !hash(px, y, seed).is_multiple_of(3);
                    img.put(px, y, if lit { PINE_LIGHT } else { PINE });
                }
                img.put(x - half, y, OUTLINE);
                img.put(x + half, y, OUTLINE);
            }
            img.hline(
                x - (5 + tier),
                bottom - 1,
                (5 + tier) * 2 + 1,
                rgb(0x16301f),
            );
        }
    });
}

fn front_edge(img: &mut Image) {
    let door = i32::from(COLS / 2) * 16;
    // Undergrowth fading into the dark in front of the clearing, open where the path leaves.
    let bottom = img.rows().end;
    for y in FLOOR_BOTTOM..bottom {
        let dark = ((y - FLOOR_BOTTOM) as f32 * 6. + 60.).min(215.) as u8;
        for x in img.columns() {
            let gap = !(door - 3..door + 19).contains(&x);
            let a = if gap { dark } else { dark.saturating_sub(70) };
            img.put(x, y, rgba(0x07100c, a));
        }
    }
    for row in 0..12 {
        let y = (FLOOR_BOTTOM + 2 + row * 9) as f32;
        let fade = (row as f32 * 0.22).min(0.85);
        let mut x = -1200 + row * 3;
        let mut n = 0;
        while x < img.columns().end + 12 {
            let h = hash(n, row, 61);
            let r = 4. + (h % 4) as f32;
            if x + (r as i32) < door - 3 || x - (r as i32) > door + 19 {
                let night = rgb(0x0a1410);
                let xf = x as f32;
                img.ellipse(xf, y, r + 1., r * 0.7 + 1., OUTLINE);
                img.ellipse(xf, y, r, r * 0.7, mix(GRASS_DARK, night, fade));
                let lit = mix(GRASS_LIGHT, night, fade);
                img.ellipse(xf - 1., y - 1.5, r * 0.6, r * 0.4, lit);
            }
            x += 6 + (h / 3 % 4) as i32;
            n += 1;
        }
    }
    // A flat stone at the end of the path.
    let (cx, y) = (door as f32 + 8., FLOOR_BOTTOM as f32);
    img.ellipse(cx, y + 12., 8., 4., rgb(0x5e5c68));
    img.ellipse(cx, y + 11., 7., 3., rgb(0x7a7884));
    img.hline(door + 5, FLOOR_BOTTOM + 9, 4, rgb(0x9a98a4));
}

fn fireflies(b: &mut Builder) {
    let spots = [
        (30, 120, 14, -8),
        (88, 78, -10, 6),
        (190, 140, 12, -10),
        (238, 110, -16, 8),
        (160, 76, 10, 9),
        (20, 100, 8, 12),
        (222, 150, -8, -9),
        (64, 146, 14, -6),
        (-18, 130, 12, 8),
        (288, 128, -10, 10),
    ];
    for (i, (x, y, dx, dy)) in spots.into_iter().enumerate() {
        let period = 3300 + (i as u32 * 977) % 3000;
        b.anim(
            (x - 1, y - 1, 3, 3),
            rgba(0xd8ff7a, 60),
            Motion::Wander {
                period_ms: period,
                dx,
                dy,
                from: 0.2,
                to: 1.,
            },
            |m| {
                m.rect(x - 1, y - 1, 3, 3, INK);
            },
        );
        b.anim(
            (x, y, 1, 1),
            rgb(0xeaffa0),
            Motion::Wander {
                period_ms: period,
                dx,
                dy,
                from: 0.2,
                to: 1.,
            },
            |m| {
                m.put(x, y, INK);
            },
        );
    }
}
