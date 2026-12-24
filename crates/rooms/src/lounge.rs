//! The Lounge: a cozy living room at night. A fire crackles under the mantel, the clock
//! ticks, stars twinkle past the curtains, tea steams on the table and the cat sleeps.

use crate::paint::{Image, Rgba, hash, mix, rgb, rgba};
use crate::{Builder, COLS, FLOOR_BOTTOM, Facing, INK, Motion, Plan, ROWS, WALL};

const OUTLINE: Rgba = rgb(0x21141a);
const SHADOW: Rgba = rgba(0x120a0e, 90);

const PAPER: Rgba = rgb(0x5b3b45);
const PAPER_STRIPE: Rgba = rgb(0x654351);
const PAPER_DOT: Rgba = rgb(0x734d5b);

const WOOD_DARK: Rgba = rgb(0x3e281c);
const WOOD: Rgba = rgb(0x6a4630);
const WOOD_MID: Rgba = rgb(0x5a3a28);
const WOOD_LIGHT: Rgba = rgb(0x8a6040);

const BRASS: Rgba = rgb(0xd9a441);
const BRASS_DARK: Rgba = rgb(0x9a7028);
const CREAM: Rgba = rgb(0xead9b4);

const FIRE_RED: Rgba = rgb(0xe0502a);
const FIRE_ORANGE: Rgba = rgb(0xff8c2a);
const FIRE_YELLOW: Rgba = rgb(0xffd25a);
const FIRE_WHITE: Rgba = rgb(0xfff3c8);
const GLOW: Rgba = rgba(0xff9a40, 34);

pub(crate) fn furnish(plan: &mut Plan) {
    // Against the wall: bookshelf, clock and lamp, record cabinet, plant.
    plan.block(5, 0, 2, 1);
    plan.block(10, 0, 5, 1);
    // On the floor: guitar, tea table, the cat's cushion, a fern.
    plan.block(0, 2, 1, 2);
    plan.block(8, 4, 1, 1);
    plan.block(3, 5, 1, 1);
    plan.block(16, 4, 1, 2);
    // Right behind the couch, where its back would hide you, and behind the armchairs,
    // where you would crowd whoever sits there.
    plan.block(7, 1, 3, 1);
    plan.block(5, 2, 1, 1);
    plan.block(11, 2, 1, 1);
    // Settee under the window, couch by the fire, armchairs facing each other across the
    // tea table, floor cushions.
    plan.seats(1, 0, 3, SIT);
    plan.seats(7, 2, 3, SIT);
    plan.seat(5, 3, SIT, Facing::Right);
    plan.seat(11, 3, SIT, Facing::Left);
    plan.seats(6, 4, 1, SIT_LOW);
    plan.seats(10, 4, 1, SIT_LOW);
}

/// How high a couch and a floor cushion hold you.
const SIT: u8 = 5;
const SIT_LOW: u8 = 3;

pub(crate) fn paint(b: &mut Builder) -> Rgba {
    wall(&mut b.back);
    floor(&mut b.back);
    rug(&mut b.back);
    b.at(14, 0, |b| window(b, true, true));
    b.at(230, 0, |b| window(b, false, true));
    // The house goes on past the room's edges in a wide window.
    for (window_dx, shelf_dx, plant_dx) in [(-74, -114, -222), (314, 306, 200)] {
        b.at(window_dx - 14, 0, |b| window(b, false, false));
        b.at(shelf_dx + 14, 0, |b| bookshelf(&mut b.back));
        b.at(plant_dx, 0, |b| monstera(&mut b.back));
    }
    b.at(32, 0, |b| {
        bookshelf(&mut b.back);
        fireplace(b);
        clock(b);
        lamp(b);
        painting(&mut b.back);
        cabinet(b);
        monstera(&mut b.back);
    });
    front_edge(&mut b.back);
    sofa(b, 1, 0, 3, rgb(0x4a6a8a));
    sofa(b, 7, 2, 3, rgb(0x3f6b5a));
    guitar(b);
    armchair(b, 5, 3, Facing::Right, rgb(0xc48f3a));
    armchair(b, 11, 3, Facing::Left, rgb(0xb8553a));
    cushion(b, 6, 4, rgb(0x7a5a9a));
    cushion(b, 10, 4, rgb(0x4f8a8a));
    b.at(32, 32, tea_table);
    cat(b);
    b.at(64, 0, fern);
    SHADOW
}

fn wall(img: &mut Image) {
    let (left, width) = (img.x, img.width as i32);
    // A beamed ceiling, for tall windows.
    for y in img.y.min(0)..0 {
        let c = match y.rem_euclid(12) {
            0 => rgb(0x21141a),
            1 => rgb(0x5a3a28),
            _ => rgb(0x3a2419),
        };
        img.hline(left, y, width, c);
    }
    img.rect(left, 0, width, WALL, PAPER);
    // Stripes with a small diamond print between them.
    for x in img.columns() {
        if x.rem_euclid(12) < 2 {
            img.vline(x, 4, 36, PAPER_STRIPE);
        }
        for y in (10..40).step_by(10) {
            match x.rem_euclid(12) {
                6 | 8 => img.put(x, y, PAPER_DOT),
                7 => img.vline(x, y - 1, 3, PAPER_DOT),
                _ => {}
            }
        }
    }
    // Crown molding.
    img.hline(left, 0, width, OUTLINE);
    img.hline(left, 1, width, rgb(0x8a5d4a));
    img.hline(left, 2, width, rgb(0x6e4838));
    img.hline(left, 3, width, rgb(0x3a2630));
    // Wainscoting with raised panels.
    img.rect(left, 40, width, 24, WOOD);
    img.hline(left, 40, width, WOOD_LIGHT);
    img.hline(left, 41, width, rgb(0x7a5236));
    img.hline(left, 43, width, WOOD_MID);
    for x in img.columns() {
        match (x - 3).rem_euclid(26) {
            0 | 19 => img.vline(x, 46, 11, WOOD_MID),
            1..=18 => {
                img.vline(x, 46, 11, WOOD_MID);
                img.vline(x, 47, 9, rgb(0x704a33));
                img.put(x, 47, rgb(0x7c533a));
            }
            _ => {}
        }
    }
    // Baseboard.
    img.rect(left, 59, width, 5, WOOD_DARK);
    img.hline(left, 59, width, rgb(0x7a5236));
}

fn floor(img: &mut Image) {
    let tones = [rgb(0x8b5a3c), rgb(0x85563a), rgb(0x915f40), rgb(0x87583b)];
    let (left, right) = (img.x, img.x + img.width as i32);
    for row in 0..i32::from(ROWS) * 2 {
        let y = WALL + row * 8;
        // Each row of planks is offset so the joints do not line up. Planks start far to
        // the left so every view sees the same ones.
        let mut x = -1200 - (hash(row, 0, 7) % 40) as i32;
        let mut n = 0;
        while x < right {
            let len = 36 + (hash(row, n, 11) % 20) as i32;
            let tone = tones[(hash(row, n, 3) % 4) as usize];
            if x + len > left {
                img.rect(x, y, len, 8, tone);
                img.hline(x, y, len, mix(tone, rgb(0xb07a52), 0.35));
                img.hline(x, y + 7, len, rgb(0x5a3826));
                img.vline(x, y, 8, rgb(0x5a3826));
                // Grain.
                for gx in x..x + len {
                    let h = hash(gx, y, 5);
                    if h.is_multiple_of(9) {
                        img.put(gx, y + 2 + (h % 4) as i32, mix(tone, rgb(0x5a3826), 0.45));
                    }
                }
            }
            x += len;
            n += 1;
        }
    }
    // The wall's shadow on the floor.
    img.rect(left, WALL, right - left, 2, rgba(0x1a0f0a, 90));
    img.rect(left, WALL + 2, right - left, 2, rgba(0x1a0f0a, 40));
}

fn rug(img: &mut Image) {
    // On whole tiles, fringe included, so nobody ever stands half on it.
    let (x0, y0, w, h) = (5 * 16 + 3, WALL + 2 * 16, 7 * 16 - 6, 3 * 16);
    img.rect(x0 + 1, y0 + 2, w, h, rgba(0x1a0f0a, 70));
    img.rect(x0, y0, w, h, rgb(0x7d2e36));
    img.rect(x0 + 3, y0 + 3, w - 6, h - 6, rgb(0xd79a52));
    img.rect(x0 + 4, y0 + 4, w - 8, h - 8, rgb(0xa8433f));
    // Diamond medallion and a lattice.
    let (cx, cy) = (x0 + w / 2, y0 + h / 2);
    for y in y0 + 4..y0 + h - 4 {
        for x in x0 + 4..x0 + w - 4 {
            let d = (x - cx).abs() + (y - cy).abs() * 2;
            let c = match d {
                0..=6 => Some(rgb(0xe0b062)),
                7..=9 => Some(rgb(0x5e2a3a)),
                10..=16 => Some(rgb(0xc25a46)),
                17..=18 => Some(rgb(0xe0b062)),
                _ if (x + y) % 8 == 0 && (x - y).rem_euclid(8) == 0 => Some(rgb(0xc25a46)),
                _ => None,
            };
            if let Some(c) = c {
                img.put(x, y, c);
            }
        }
    }
    for (x, y) in [
        (x0 + 8, y0 + 8),
        (x0 + w - 9, y0 + 8),
        (x0 + 8, y0 + h - 9),
        (x0 + w - 9, y0 + h - 9),
    ] {
        img.rect(x - 1, y, 3, 1, rgb(0xe0b062));
        img.rect(x, y - 1, 1, 3, rgb(0xe0b062));
    }
    // Fringe.
    for y in (y0 + 1..y0 + h - 1).step_by(2) {
        img.hline(x0 - 3, y, 3, rgb(0xe8d5b0));
        img.hline(x0 + w, y, 3, rgb(0xe8d5b0));
    }
}

fn window(b: &mut Builder, moon: bool, twinkle: bool) {
    let img = &mut b.back;
    // Moonlight on the floor.
    for y in WALL + 2..WALL + 34 {
        let skew = (y - WALL) / 2;
        img.rect(8 + skew, y, 36, 1, rgba(0x9fb4ff, 14));
    }
    let (x0, y0, w, h) = (10, 9, 32, 30);
    // Night sky.
    for y in y0..y0 + h {
        let t = (y - y0) as f32 / h as f32;
        img.hline(x0, y, w, mix(rgb(0x141b36), rgb(0x2e3c6a), t));
    }
    for i in 0..14 {
        let x = x0 + (hash(i, 1, 21) % w as u32) as i32;
        let y = y0 + (hash(i, 2, 21) % (h as u32 - 6)) as i32;
        img.put(x, y, rgba(0xdfe4ff, 120 + (hash(i, 3, 21) % 120) as u8));
    }
    if moon {
        img.ellipse(18.5, 17.5, 5., 5., rgb(0xf4e7b5));
        img.ellipse(21., 16., 4.5, 4.5, mix(rgb(0x141b36), rgb(0x2e3c6a), 0.25));
    }
    // Panes and frame.
    img.rect(x0 + 15, y0, 2, h, CREAM);
    img.rect(x0, y0 + 14, w, 2, CREAM);
    for (x, y, ww, hh) in [
        (x0 - 2, y0 - 2, w + 4, 2),
        (x0 - 2, y0 + h, w + 4, 2),
        (x0 - 2, y0, 2, h),
        (x0 + w, y0, 2, h),
    ] {
        img.rect(x, y, ww, hh, CREAM);
    }
    img.hline(x0 - 2, y0 + h + 1, w + 4, rgb(0xb8a684));
    // Glass sheen.
    for i in 0..5 {
        img.put(x0 + 3 + i, y0 + 10 - i, rgba(0xffffff, 40));
        img.put(x0 + 20 + i, y0 + 26 - i, rgba(0xffffff, 30));
    }
    // Sill.
    img.rect(x0 - 5, y0 + h + 2, w + 10, 3, rgb(0xe9dcc0));
    img.hline(x0 - 5, y0 + h + 5, w + 10, rgb(0x8a7a60));
    // Curtains on a rod.
    img.rect(2, 5, 48, 2, rgb(0x3a2a22));
    img.rect(1, 4, 3, 4, BRASS);
    img.rect(48, 4, 3, 4, BRASS);
    for (cx, flip) in [(3, false), (40, true)] {
        for y in 7..50 {
            // Gathered at the tie-back, wider below.
            let tie = 30;
            let width = if y < tie {
                10 - (y - 7) * 4 / (tie - 7)
            } else {
                6 + (y - tie) / 4
            };
            for i in 0..width {
                let x = if flip { cx + 10 - i - 1 } else { cx + i };
                let fold = (i + (y > tie) as i32) % 3;
                let c = match fold {
                    0 => rgb(0x8e3340),
                    1 => rgb(0x74283a),
                    _ => rgb(0xa8495a),
                };
                img.put(x, y, c);
            }
        }
        let tx = if flip { cx + 5 } else { cx + 1 };
        img.rect(tx, 29, 4, 2, BRASS);
    }
    if !twinkle {
        return;
    }
    // Twinkling stars.
    for (i, (x, y)) in [(28, 12), (36, 20), (14, 30), (33, 31)]
        .into_iter()
        .enumerate()
    {
        b.anim(
            (x - 1, y - 1, 3, 3),
            rgb(0xffffff),
            Motion::Pulse {
                period_ms: 1700 + i as u32 * 730,
                from: 0.1,
                to: 1.,
            },
            |m| {
                m.put(x, y, INK);
                if i % 2 == 0 {
                    m.put(x - 1, y, INK);
                    m.put(x + 1, y, INK);
                    m.put(x, y - 1, INK);
                    m.put(x, y + 1, INK);
                }
            },
        );
    }
}

fn bookshelf(img: &mut Image) {
    let (x0, y0, w) = (50, 12, 28);
    let bottom = 77;
    img.ellipse(64., 77., 16., 3., SHADOW);
    img.rect(x0, y0, w, bottom - y0, OUTLINE);
    img.rect(x0 + 1, y0 + 1, w - 2, bottom - y0 - 2, WOOD_MID);
    img.rect(x0 + 1, y0 + 1, 2, bottom - y0 - 2, WOOD);
    img.rect(x0 + 3, y0 + 4, w - 6, bottom - y0 - 8, rgb(0x2e1c14));
    img.rect(x0 - 1, y0 - 1, w + 2, 3, rgb(0x7a4e34));
    img.hline(x0 - 1, y0 - 1, w + 2, WOOD_LIGHT);
    let colors = [
        rgb(0xb8433f),
        rgb(0x3f6f8f),
        rgb(0xd4a24c),
        rgb(0x4f8a5b),
        rgb(0x8a4f8f),
        rgb(0xe0d2b0),
        rgb(0x2f4f6f),
        rgb(0xc46a3a),
    ];
    for (shelf, top) in [17, 32, 47, 62].into_iter().enumerate() {
        let floor_y = top + 13;
        img.rect(x0 + 1, floor_y, w - 2, 2, WOOD);
        img.hline(x0 + 1, floor_y, w - 2, WOOD_LIGHT);
        let mut x = x0 + 3;
        let mut n = 0;
        while x < x0 + w - 4 {
            let h = hash(shelf as i32, n, 31);
            if shelf == 1 && n == 3 {
                // A globe takes a slot on the second shelf.
                img.ellipse(x as f32 + 3., floor_y as f32 - 5., 3.5, 3.5, rgb(0x3f7aa0));
                img.put(x + 2, floor_y - 7, rgb(0x5f9a5a));
                img.rect(x + 3, floor_y - 5, 2, 2, rgb(0x5f9a5a));
                img.rect(x + 2, floor_y - 1, 3, 1, BRASS);
                x += 7;
                n += 1;
                continue;
            }
            let bw = 2 + (h % 3) as i32;
            let bh = 8 + (h / 3 % 4) as i32;
            let c = colors[(h / 12 % colors.len() as u32) as usize];
            img.rect(x, floor_y - bh, bw, bh, c);
            img.hline(x, floor_y - bh, bw, mix(c, rgb(0xffffff), 0.25));
            img.vline(x + bw - 1, floor_y - bh, bh, mix(c, OUTLINE, 0.35));
            if bh > 9 {
                img.hline(x, floor_y - bh + 3, bw, mix(c, rgb(0xe0b062), 0.6));
            }
            x += bw;
            n += 1;
        }
    }
    // A little plant on top.
    img.rect(57, 6, 6, 5, rgb(0xb5653f));
    img.hline(57, 6, 6, rgb(0xc97a52));
    for (dx, dy) in [(-2, -4), (0, -6), (2, -5), (4, -3), (-3, -1), (6, -1)] {
        img.rect(59 + dx, 6 + dy, 2, 3, rgb(0x4f8a4a));
        img.put(59 + dx, 6 + dy, rgb(0x6fae5f));
    }
}

fn fireplace(b: &mut Builder) {
    let img = &mut b.back;
    // Hearth on the floor.
    img.rect(76, WALL, 56, 7, rgb(0x6f6a75));
    img.hline(76, WALL, 56, rgb(0x8a8590));
    img.hline(76, WALL + 6, 56, rgb(0x4a4650));
    // Stone surround.
    img.rect(80, 22, 48, 42, rgb(0x4d4854));
    for row in 0..11 {
        let y = 22 + row * 4;
        let shift = if row % 2 == 0 { 0 } else { 4 };
        let mut x = 80 - shift;
        let mut n = 0;
        while x < 128 {
            let c = [rgb(0x7a7480), rgb(0x6c6672), rgb(0x857f8b), rgb(0x736d79)]
                [(hash(row, n, 41) % 4) as usize];
            let (sx, ex) = (x.max(80), (x + 7).min(128));
            img.rect(sx, y, ex - sx, 3, c);
            img.hline(sx, y, ex - sx, mix(c, rgb(0xffffff), 0.15));
            x += 8;
            n += 1;
        }
    }
    // Firebox with a rounded top.
    let (fx, fy, fw) = (92, 34, 24);
    img.rect(fx, fy + 2, fw, 64 - fy - 2, rgb(0x1c1214));
    img.rect(fx + 2, fy, fw - 4, 2, rgb(0x1c1214));
    img.rect(fx + 1, fy + 1, fw - 2, 1, rgb(0x1c1214));
    for y in (fy + 4..62).step_by(4) {
        img.hline(fx + 2, y, fw - 4, rgb(0x2a1c1e));
    }
    // Keystone arch.
    img.rect(fx - 2, fy - 2, fw + 4, 2, rgb(0x9a949f));
    img.rect(fx + fw / 2 - 2, fy - 4, 4, 4, rgb(0xa8a2ad));
    // Logs on a grate, with embers under them.
    img.rect(fx + 1, 60, fw - 2, 2, rgb(0x2a2a30));
    img.rect(fx + 3, 56, 18, 4, rgb(0x5b3a26));
    img.rect(fx + 3, 56, 2, 4, rgb(0x8a6a4a));
    img.rect(fx + 8, 53, 13, 3, rgb(0x6a4430));
    img.rect(fx + 19, 53, 2, 3, rgb(0x9a7a5a));
    for x in fx + 2..fx + fw - 2 {
        if !hash(x, 0, 43).is_multiple_of(3) {
            img.put(x, 59, if x % 2 == 0 { FIRE_RED } else { FIRE_ORANGE });
        }
    }
    // Mantel.
    img.rect(76, 18, 56, 5, rgb(0x5a3826));
    img.hline(76, 18, 56, rgb(0x8c5a40));
    img.hline(76, 19, 56, rgb(0x6b4330));
    img.hline(76, 22, 56, rgb(0x3c2418));
    // On the mantel: candles, a photo, a vase.
    for x in [80, 125] {
        img.rect(x, 12, 3, 6, rgb(0xe8dcc0));
        img.vline(x + 2, 12, 6, rgb(0xc8b898));
        img.rect(x - 1, 17, 5, 1, BRASS);
    }
    img.rect(95, 9, 10, 9, BRASS_DARK);
    img.rect(96, 10, 8, 7, BRASS);
    img.rect(97, 11, 6, 5, rgb(0x8fb4c8));
    img.rect(98, 13, 2, 3, rgb(0xd88a6a));
    img.rect(100, 12, 2, 4, rgb(0x6a8a5a));
    img.rect(110, 12, 5, 6, rgb(0x3f6f8f));
    img.hline(110, 12, 5, rgb(0x5f8faf));
    img.vline(112, 8, 4, rgb(0x4f8a4a));
    img.rect(111, 6, 3, 2, rgb(0xe07aa0));

    let flame = |m: &mut Image, cx: i32, base: i32, heights: &[i32]| {
        for (i, &h) in heights.iter().enumerate() {
            let x = cx + i as i32 - heights.len() as i32 / 2;
            m.vline(x, base - h, h, INK);
        }
    };
    // The fire: overlapping tongues fading in and out at different speeds.
    let fire_box = (fx + 1, 36, (fw - 2) as u32, 24u32);
    b.anim(
        fire_box,
        FIRE_RED,
        Motion::Pulse {
            period_ms: 900,
            from: 1.,
            to: 0.55,
        },
        |m| {
            flame(
                m,
                104,
                58,
                &[3, 6, 9, 11, 13, 12, 14, 12, 10, 12, 9, 7, 5, 3],
            );
        },
    );
    b.anim(
        fire_box,
        FIRE_ORANGE,
        Motion::Pulse {
            period_ms: 700,
            from: 1.,
            to: 0.2,
        },
        |m| {
            flame(m, 101, 57, &[4, 8, 12, 10, 7]);
            flame(m, 108, 57, &[5, 9, 14, 17, 12, 7]);
        },
    );
    b.anim(
        fire_box,
        FIRE_ORANGE,
        Motion::Pulse {
            period_ms: 830,
            from: 0.2,
            to: 1.,
        },
        |m| {
            flame(m, 99, 57, &[3, 7, 10, 6]);
            flame(m, 104, 57, &[6, 11, 16, 19, 13, 8]);
            flame(m, 111, 57, &[4, 8, 6]);
        },
    );
    b.anim(
        fire_box,
        FIRE_YELLOW,
        Motion::Pulse {
            period_ms: 560,
            from: 1.,
            to: 0.35,
        },
        |m| {
            flame(m, 103, 57, &[3, 6, 9, 7, 4]);
            flame(m, 108, 57, &[4, 8, 5]);
        },
    );
    b.anim(
        fire_box,
        FIRE_WHITE,
        Motion::Pulse {
            period_ms: 1100,
            from: 0.1,
            to: 0.9,
        },
        |m| {
            flame(m, 105, 57, &[2, 4, 5, 3]);
        },
    );
    for (i, x) in [100, 106, 110].into_iter().enumerate() {
        b.anim(
            (x, 40, 1, 2),
            FIRE_YELLOW,
            Motion::Rise {
                period_ms: 1200 + i as u32 * 470,
                dx: (i as i32 - 1) * 2,
                dy: -16,
                from: 1.,
                to: 0.,
            },
            |m| m.vline(x, 40, 2, INK),
        );
    }
    // Candle flames.
    for (i, x) in [81, 126].into_iter().enumerate() {
        b.anim(
            (x - 1, 8, 3, 4),
            FIRE_YELLOW,
            Motion::Pulse {
                period_ms: 640 + i as u32 * 210,
                from: 1.,
                to: 0.45,
            },
            |m| {
                m.vline(x, 8, 4, INK);
                m.put(x - 1, 10, INK);
                m.put(x + 1, 10, INK);
            },
        );
    }
    // Warm light on the floor and the walls around the fire.
    b.anim(
        (40, 30, 128, 74),
        rgba(0xff9a40, 16),
        Motion::Pulse {
            period_ms: 1300,
            from: 1.,
            to: 0.55,
        },
        |m| {
            m.ellipse(104., 64., 62., 36., INK);
        },
    );
    b.anim(
        (54, 38, 100, 54),
        rgba(0xff9a40, 18),
        Motion::Pulse {
            period_ms: 2100,
            from: 0.7,
            to: 1.,
        },
        |m| {
            m.ellipse(104., 64., 48., 26., INK);
        },
    );
    b.anim(
        (68, 46, 72, 38),
        GLOW,
        Motion::Pulse {
            period_ms: 1700,
            from: 0.6,
            to: 1.,
        },
        |m| {
            m.ellipse(104., 64., 34., 18., INK);
        },
    );
}

fn clock(b: &mut Builder) {
    let img = &mut b.back;
    let (x0, w) = (130, 13);
    img.ellipse(136.5, 77., 9., 2.5, SHADOW);
    // Hood, face, case, base.
    img.rect(x0 - 1, 12, w + 2, 22, OUTLINE);
    img.rect(x0, 13, w, 20, rgb(0x5a3624));
    img.rect(x0 + 1, 10, w - 2, 3, rgb(0x6e4430));
    img.rect(x0 + 4, 8, w - 8, 2, rgb(0x6e4430));
    img.put(x0 + 6, 7, BRASS);
    img.ellipse(136.5, 22.5, 5., 5., BRASS_DARK);
    img.ellipse(136.5, 22.5, 4., 4., rgb(0xefe3c8));
    for (dx, dy) in [(0, -3), (3, 0), (0, 3), (-3, 0)] {
        img.put(136 + dx, 22 + dy, OUTLINE);
    }
    img.vline(136, 20, 3, OUTLINE);
    img.hline(136, 22, 3, OUTLINE);
    img.rect(x0 + 1, 34, w - 2, 34, OUTLINE);
    img.rect(x0 + 2, 34, w - 4, 34, rgb(0x5a3624));
    img.vline(x0 + 2, 34, 34, rgb(0x7a4e34));
    img.rect(x0 + 4, 37, w - 8, 26, rgb(0x2a1a16));
    img.rect(x0 + 3, 36, w - 6, 1, BRASS_DARK);
    img.rect(x0 + 3, 63, w - 6, 1, BRASS_DARK);
    img.rect(x0 - 1, 68, w + 2, 9, rgb(0x4a2c1c));
    img.hline(x0 - 1, 68, w + 2, rgb(0x7a4e34));
    // Pendulum, swinging: two poses fading into each other.
    let rod = |m: &mut Image, lean: i32| {
        for i in 0..18 {
            m.put(136 + lean * i / 18, 38 + i, INK);
        }
        m.rect(135 + lean, 55, 3, 3, INK);
    };
    let pendulum = (x0 + 4, 37, (w - 8) as u32, 22u32);
    b.anim(
        pendulum,
        BRASS,
        Motion::Pulse {
            period_ms: 2000,
            from: 1.,
            to: 0.,
        },
        |m| rod(m, -1),
    );
    b.anim(
        pendulum,
        BRASS,
        Motion::Pulse {
            period_ms: 2000,
            from: 0.,
            to: 1.,
        },
        |m| rod(m, 2),
    );
}

fn lamp(b: &mut Builder) {
    let img = &mut b.back;
    img.ellipse(152., 77., 7., 2., SHADOW);
    img.rect(148, 74, 8, 3, rgb(0x2e2a28));
    img.vline(151, 32, 42, BRASS_DARK);
    img.vline(152, 32, 42, BRASS);
    // Shade.
    for (i, y) in (20..33).enumerate() {
        let half = 5 + i as i32 / 3;
        img.hline(152 - half, y, half * 2, CREAM);
        img.put(152 + half - 1, y, rgb(0xc9b080));
        img.put(152 - half, y, rgb(0xf6ead0));
    }
    img.hline(143, 32, 18, rgb(0xfff0c0));
    // Its warm pool of light.
    b.anim(
        (126, 6, 52, 46),
        rgba(0xffe2a0, 22),
        Motion::Pulse {
            period_ms: 3100,
            from: 1.,
            to: 0.75,
        },
        |m| {
            m.ellipse(152., 29., 25., 22., INK);
        },
    );
    b.anim(
        (136, 13, 32, 32),
        rgba(0xffe2a0, 26),
        Motion::Pulse {
            period_ms: 3100,
            from: 1.,
            to: 0.75,
        },
        |m| {
            m.ellipse(152., 29., 15., 14., INK);
        },
    );
    b.anim(
        (132, 30, 40, 52),
        rgba(0xffe2a0, 26),
        Motion::Pulse {
            period_ms: 3100,
            from: 1.,
            to: 0.75,
        },
        |m| {
            for y in 33..78 {
                let half = 4 + (y - 33) / 3;
                m.hline(152 - half, y, half * 2, INK);
            }
        },
    );
}

fn painting(img: &mut Image) {
    let (x0, y0, w, h) = (162, 9, 32, 22);
    img.rect(x0 - 2, y0 - 2, w + 4, h + 4, BRASS_DARK);
    img.rect(x0 - 1, y0 - 1, w + 2, h + 2, BRASS);
    for y in y0..y0 + h {
        let t = (y - y0) as f32 / 12.;
        img.hline(x0, y, w, mix(rgb(0xf0b37a), rgb(0xe07a6a), t));
    }
    img.ellipse(184., 16., 3.5, 3.5, rgb(0xfff0c0));
    for x in x0..x0 + w {
        let far =
            18 + ((x - x0) as f32 * 0.45).sin().abs() as i32 * 2 - ((x - 170).abs() / 4).min(5);
        img.vline(x, far, y0 + h - far, rgb(0x7a5a8a));
        let near = 22 + ((x - 186).abs() / 3).min(5);
        img.vline(x, near, y0 + h - near, rgb(0x4a4070));
    }
    img.rect(x0, y0 + h - 4, w, 4, rgb(0x5a7aa0));
    img.hline(x0 + 6, y0 + h - 3, 8, rgb(0x8aaac8));
}

fn cabinet(b: &mut Builder) {
    let img = &mut b.back;
    let (x0, y0, w) = (160, 52, 32);
    img.ellipse(176., 77., 18., 2.5, SHADOW);
    img.rect(x0, y0, w, 25, OUTLINE);
    img.rect(x0 + 1, y0 + 1, w - 2, 23, WOOD);
    img.rect(x0 - 1, y0, w + 2, 3, rgb(0x7a5236));
    img.hline(x0 - 1, y0, w + 2, WOOD_LIGHT);
    for dx in [3, 17] {
        img.rect(x0 + dx, y0 + 6, 12, 15, WOOD_MID);
        img.rect(x0 + dx + 1, y0 + 7, 10, 13, rgb(0x704a33));
    }
    img.put(x0 + 14, y0 + 13, BRASS);
    img.put(x0 + 17, y0 + 13, BRASS);
    // Record player.
    img.rect(162, 45, 19, 7, rgb(0x2e2a30));
    img.hline(162, 45, 19, rgb(0x4a4450));
    img.ellipse(170., 47.5, 6.5, 2.5, rgb(0x151215));
    img.hline(166, 47, 9, rgb(0x2a252a));
    img.rect(169, 47, 2, 1, rgb(0xc8403a));
    img.rect(177, 44, 2, 2, rgb(0xb8b8c0));
    img.hline(173, 46, 5, rgb(0xb8b8c0));
    // Records leaning on the wall.
    for (i, c) in [rgb(0x3f6f8f), rgb(0xd4a24c), rgb(0x8a4f8f)]
        .into_iter()
        .enumerate()
    {
        let x = 182 + i as i32 * 3;
        img.rect(x, 40 + i as i32, 8, 12 - i as i32, mix(c, OUTLINE, 0.2));
        img.rect(x + 1, 41 + i as i32, 6, 10 - i as i32, c);
    }
    // Music drifting up from the record.
    for (i, x) in [168, 174].into_iter().enumerate() {
        b.anim(
            (x, 34, 4, 6),
            rgba(0xf4e7c8, 220),
            Motion::Rise {
                period_ms: 3100 + i as u32 * 900,
                dx: 3 - i as i32 * 6,
                dy: -22,
                from: 0.9,
                to: 0.,
            },
            |m| {
                m.vline(x + 2, 34, 5, INK);
                m.put(x + 3, 34, INK);
                m.rect(x, 38, 2, 2, INK);
            },
        );
    }
}

fn monstera(img: &mut Image) {
    img.ellipse(200., 77., 8., 2., SHADOW);
    img.rect(195, 64, 11, 13, rgb(0xb5653f));
    img.vline(204, 64, 13, rgb(0x8e4a2e));
    img.rect(194, 63, 13, 3, rgb(0xc97a52));
    let leaves = [
        (190., 44., 8., 6.),
        (202., 38., 8., 7.),
        (196., 52., 9., 6.),
        (205., 54., 6., 5.),
        (188., 58., 7., 4.),
    ];
    for (i, &(cx, cy, rx, ry)) in leaves.iter().enumerate() {
        img.vline(cx as i32, cy as i32, 64 - cy as i32, rgb(0x2f5f38));
        img.ellipse_with(cx, cy, rx, ry, |x, y| {
            if (x + y + i as i32) % 5 == 0 && ((x as f32 - cx).abs() > 2.) {
                None
            } else if (x as f32) < cx - 1. {
                Some(rgb(0x5f9a5a))
            } else {
                Some(rgb(0x3f7a45))
            }
        });
        img.vline(
            cx as i32,
            cy as i32 - ry as i32 + 1,
            ry as i32 * 2 - 1,
            rgb(0x2f5f38),
        );
    }
}

/// The front wall, seen from above, with a doorway and a welcome mat.
fn front_edge(img: &mut Image) {
    let door = i32::from(COLS / 2) * 16;
    let (left, width, bottom) = (img.x, img.width as i32, img.y + img.height as i32);
    img.rect(
        left,
        FLOOR_BOTTOM,
        width,
        bottom - FLOOR_BOTTOM,
        rgb(0x2a1a17),
    );
    img.hline(left, FLOOR_BOTTOM, width, rgb(0x6e4834));
    img.rect(left, FLOOR_BOTTOM + 1, width, 2, WOOD_DARK);
    // The hall behind the doorway.
    for y in FLOOR_BOTTOM..bottom {
        let t = (y - FLOOR_BOTTOM) as f32 / 26.;
        img.hline(door - 2, y, 20, mix(rgb(0x7a4e34), rgb(0x2a1a17), t));
    }
    for x in [door - 4, door + 18] {
        img.rect(x, FLOOR_BOTTOM, 2, 20, rgb(0x5a3a28));
        img.vline(x, FLOOR_BOTTOM, 20, rgb(0x6e4834));
    }
    img.rect(door, FLOOR_BOTTOM + 4, 16, 12, rgb(0x5a3f28));
    img.rect(door + 1, FLOOR_BOTTOM + 5, 14, 10, rgb(0x8a6a44));
    for x in (door + 2..door + 14).step_by(2) {
        img.vline(x, FLOOR_BOTTOM + 6, 8, rgb(0x7a5a38));
    }
}

fn guitar(b: &mut Builder) {
    let base = WALL + 4 * 16 - 2;
    b.standing((2, 86, 12, 40), base, |img| {
        img.ellipse(8., base as f32, 6., 1.5, SHADOW);
        img.ellipse(8., 116.5, 5.5, 6., rgb(0x8e4a22));
        img.ellipse(8., 107., 4., 4.5, rgb(0x8e4a22));
        img.ellipse(8., 116.5, 4.5, 5., rgb(0xd08a42));
        img.ellipse(8., 107., 3., 3.5, rgb(0xd08a42));
        img.ellipse(8., 111., 1.6, 1.6, OUTLINE);
        img.rect(7, 88, 2, 18, rgb(0x4a2c1c));
        img.rect(6, 86, 4, 4, rgb(0x3a2214));
        for y in [92, 96, 100] {
            img.hline(7, y, 2, rgb(0xd9c8a0));
        }
        img.hline(6, 119, 4, OUTLINE);
    });
}

/// A couch facing you with one cushion per tile. The arms reach past the tiles so whoever sits there fits between them.
fn sofa(b: &mut Builder, col: i32, row: i32, seats: i32, color: Rgba) {
    let (x0, top) = (col * 16, WALL + row * 16);
    let (w, base) = (seats * 16, top + 15);
    let shade = mix(color, OUTLINE, 0.35);
    let deep = mix(color, OUTLINE, 0.55);
    let light = mix(color, rgb(0xfff0d0), 0.28);
    let area = (x0 - 6, top - 12, w as u32 + 12, 29);
    b.standing(area, base, |img| {
        img.rect(x0 - 4, base - 1, w + 8, 2, SHADOW);
        // The back, rounded at the corners.
        img.rect(x0 - 2, top - 7, w + 4, 16, OUTLINE);
        img.rect(x0 - 3, top - 6, w + 6, 14, OUTLINE);
        img.rect(x0 - 2, top - 6, w + 4, 12, shade);
        img.hline(x0 - 1, top - 6, w + 2, color);
        for i in 0..seats {
            let x = x0 + i * 16;
            img.rect(x + 1, top - 4, 14, 8, color);
            img.hline(x + 2, top - 4, 12, light);
            img.put(x + 7, top, deep);
            // Seat cushion, then the front of the couch.
            img.rect(x, top + 4, 16, 6, color);
            img.hline(x + 1, top + 4, 14, light);
            img.vline(x + 15, top + 5, 5, shade);
            img.hline(x, top + 9, 16, shade);
        }
        img.rect(x0, top + 10, w, 3, shade);
        img.hline(x0, top + 12, w, deep);
        // Arms and feet.
        for x in [x0 - 5, x0 + w] {
            img.rect(x, top - 1, 5, 14, OUTLINE);
            img.rect(x + 1, top, 3, 12, color);
            img.hline(x + 1, top, 3, light);
            img.rect(x + 1, base - 2, 3, 2, WOOD_DARK);
        }
    });
}

/// An armchair from the side: its tall back behind you, one arm on the far side and one on
/// the near side, below your feet.
fn armchair(b: &mut Builder, col: i32, row: i32, facing: Facing, color: Rgba) {
    let (x0, top) = (col * 16, WALL + row * 16);
    let base = top + 15;
    let shade = mix(color, OUTLINE, 0.35);
    let deep = mix(color, OUTLINE, 0.55);
    let light = mix(color, rgb(0xfff0d0), 0.28);
    b.standing((x0 - 8, top - 12, 32, 29), base, |img| {
        // Drawn facing right; the other way round, every piece trades sides.
        let mut rect = |x: i32, y: i32, w: i32, h: i32, c: Rgba| {
            let x = if facing == Facing::Left {
                16 - x - w
            } else {
                x
            };
            img.rect(x0 + x, top + y, w, h, c);
        };
        rect(-5, 14, 22, 2, SHADOW);
        // The far arm.
        rect(0, -2, 16, 6, OUTLINE);
        rect(0, -1, 15, 5, shade);
        rect(0, -1, 15, 1, color);
        // The seat.
        rect(0, 4, 16, 7, OUTLINE);
        rect(0, 4, 15, 6, color);
        rect(0, 4, 14, 1, light);
        // The back, rounded and leaning away.
        rect(-6, -9, 7, 22, OUTLINE);
        rect(-7, -8, 9, 20, OUTLINE);
        rect(-6, -8, 7, 20, color);
        rect(-6, -8, 2, 20, shade);
        rect(-3, -8, 4, 1, light);
        rect(1, -6, 1, 10, deep);
        // The near arm, and the side of the chair under it.
        rect(-6, 9, 23, 5, OUTLINE);
        rect(-5, 9, 21, 4, shade);
        rect(-5, 9, 21, 1, light);
        rect(-5, 10, 21, 1, color);
        rect(-5, 12, 21, 1, deep);
        // Feet.
        rect(-4, 13, 3, 2, WOOD_DARK);
        rect(12, 13, 3, 2, WOOD_DARK);
    });
}

/// A round floor cushion.
fn cushion(b: &mut Builder, col: i32, row: i32, color: Rgba) {
    let (cx, top) = (col as f32 * 16. + 8., WALL + row * 16);
    let y = top as f32;
    let img = &mut b.back;
    img.ellipse(cx, y + 13., 8., 3., SHADOW);
    img.ellipse(cx, y + 11.5, 8., 4., OUTLINE);
    img.ellipse(cx, y + 11., 7., 3.5, mix(color, OUTLINE, 0.35));
    img.ellipse(cx, y + 9.5, 7., 3.5, color);
    img.ellipse(cx - 1., y + 8.8, 4., 1.6, mix(color, rgb(0xfff0d0), 0.28));
}

fn tea_table(b: &mut Builder) {
    let base = WALL + 3 * 16 - 2;
    b.standing((94, 88, 20, 24), base, |img| {
        img.ellipse(104., base as f32, 8., 2., SHADOW);
        img.rect(103, 99, 2, base - 100, WOOD_DARK);
        img.rect(100, base - 2, 8, 2, WOOD_DARK);
        img.ellipse(104., 99., 9., 3.5, rgb(0x5a3826));
        img.ellipse(104., 98., 9., 3.5, rgb(0x94623f));
        img.ellipse(104., 97.5, 6., 2., rgb(0xa8744c));
        // Mugs and a teapot.
        img.rect(98, 93, 3, 4, rgb(0xe8dcc0));
        img.put(101, 94, rgb(0xe8dcc0));
        img.rect(108, 93, 3, 4, rgb(0x6f9fbf));
        img.put(111, 94, rgb(0x6f9fbf));
        img.ellipse(104.5, 94., 3., 3., rgb(0xc8503a));
        img.rect(103, 90, 3, 1, rgb(0xc8503a));
        img.put(101, 93, rgb(0xc8503a));
    });
    for (i, x) in [99, 109].into_iter().enumerate() {
        b.anim(
            (x - 1, 86, 3, 5),
            rgba(0xffffff, 150),
            Motion::Rise {
                period_ms: 2300 + i as u32 * 600,
                dx: 1 - 2 * i as i32,
                dy: -10,
                from: 0.8,
                to: 0.,
            },
            |m| {
                m.put(x, 90, INK);
                m.put(x + 1, 89, INK);
                m.put(x, 88, INK);
                m.put(x - 1, 87, INK);
            },
        );
    }
}

fn cat(b: &mut Builder) {
    let (cx, cy) = (56., 152.);
    let base = FLOOR_BOTTOM - 2;
    let fur = rgb(0xe08a3a);
    let stripe = rgb(0xb8652a);
    b.standing((46, 140, 22, 20), base, |img| {
        img.ellipse(cx, cy + 2., 9., 4., rgb(0x5a3a6a));
        img.ellipse(cx, cy + 1., 9., 4., rgb(0x7a5a9a));
        img.ellipse(cx, cy, 7., 3., rgb(0x8a6aaa));
        // Curled up, tail around the front.
        img.ellipse(cx + 1., cy - 3., 6., 4., fur);
        img.ellipse(cx - 4., cy - 3., 3.5, 3., fur);
        for x in [54, 57, 60] {
            img.vline(x, 146, 2, stripe);
        }
        img.put(51, 145, fur);
        img.put(54, 145, fur);
        img.put(51, 144, stripe);
        img.put(54, 144, stripe);
        img.hline(51, 149, 2, OUTLINE);
        img.put(50, 150, rgb(0xf0b0a0));
        img.hline(53, 153, 10, stripe);
        img.hline(52, 152, 11, fur);
        img.put(52, 153, rgb(0xf6e0c0));
    });
    // Breathing, and z's floating up.
    b.anim(
        (53, 144, 9, 1),
        fur,
        Motion::Pulse {
            period_ms: 2600,
            from: 0.,
            to: 1.,
        },
        |m| {
            m.hline(54, 144, 7, INK);
        },
    );
    for (i, period) in [3400, 4100].into_iter().enumerate() {
        let x = 47 + i as i32 * 2;
        b.anim(
            (x, 137, 3, 3),
            rgba(0xdfe4ff, 230),
            Motion::Rise {
                period_ms: period,
                dx: -4 + i as i32 * 2,
                dy: -14,
                from: 0.9,
                to: 0.,
            },
            |m| {
                m.hline(x, 137, 3, INK);
                m.put(x + 1, 138, INK);
                m.hline(x, 139, 3, INK);
            },
        );
    }
}

fn fern(b: &mut Builder) {
    let base = FLOOR_BOTTOM - 2;
    b.standing((192, 128, 16, 30), base, |img| {
        img.ellipse(200., base as f32, 6., 1.5, SHADOW);
        img.rect(196, 149, 8, 9, rgb(0x3f6f8f));
        img.hline(195, 149, 10, rgb(0x5f8faf));
        for (i, (dx, top)) in [(-6, 136), (-3, 131), (0, 129), (3, 132), (6, 137)]
            .into_iter()
            .enumerate()
        {
            for y in top..149 {
                let x = 200 + dx * (149 - y) / (149 - top + 6);
                img.put(
                    x,
                    y,
                    if i % 2 == 0 {
                        rgb(0x4f8a4a)
                    } else {
                        rgb(0x3f7a45)
                    },
                );
                if (y - top) % 3 == 0 {
                    img.put(x - 1, y, rgb(0x6fae5f));
                    img.put(x + 1, y + 1, rgb(0x3f7a45));
                }
            }
        }
    });
}
