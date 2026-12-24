//! Renders every room to a PNG, with bots on the seats and behind the furniture.
//!
//! `cargo run -p duplex-rooms --example preview -- out.png [scale] [width] [height]`
//! Width and height are the view in art pixels; the room is centred in it.

use duplex_creature::{Creature, Facing as Look, Pose, Theme};
use duplex_rooms::{Facing, Image, Kind, TILE, Tile, View, picture, rgba, scene};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.first().cloned().unwrap_or_else(|| "rooms.png".into());
    let number =
        |i: usize, default: u32| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(default);
    let (scale, width, height) = (number(1, 3), number(2, 298), number(3, 210));

    let mut sheet = Image::new(0, 0, width, (height + 4) * 2 - 4);
    for (i, kind) in Kind::ALL.into_iter().enumerate() {
        let mut img = frame(kind, width, height);
        (img.x, img.y) = (0, i as i32 * (height as i32 + 4));
        sheet.blit(&img);
    }

    let (w, h) = (sheet.width * scale, sheet.height * scale);
    let file = std::fs::File::create(&out).expect("create output");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            data.extend(sheet.get((x / scale) as i32, (y / scale) as i32));
        }
    }
    let mut writer = enc.write_header().expect("write header");
    writer.write_image_data(&data).expect("write image");
    println!("wrote {out}");
}

/// One moment of a room, layered like the app does it.
fn frame(kind: Kind, width: u32, height: u32) -> Image {
    let s = scene(kind);
    let mut img = picture(
        kind,
        View {
            x: -(width.saturating_sub(s.width) as i32) / 2,
            y: -(height.saturating_sub(s.height) as i32) / 2,
            width,
            height,
        },
    );
    for row in 0..=s.plan.rows {
        for f in s.fronts.iter().filter(|f| f.row == row) {
            img.blit(&f.image);
        }
        for x in 0..s.plan.cols {
            let tile = Tile { x, y: row };
            let lift = i32::from(s.plan.lift(tile));
            let standing = s.plan.walkable(tile) && (x + row) % 5 == 0;
            if lift > 0 || standing || tile == s.plan.door {
                bot(
                    &mut img,
                    tile,
                    s.plan.origin(tile),
                    lift,
                    s.plan.facing(tile),
                );
            }
        }
    }
    for a in &s.anims {
        a.stamp(&mut img, 350);
    }
    img
}

/// A different bot for every tile.
fn bot(img: &mut Image, tile: Tile, (x, y): (u32, u32), lift: i32, facing: Facing) {
    let (x, y) = (x as i32, y as i32 - lift);
    let cx = x as f32 + TILE as f32 / 2.;
    img.ellipse(cx, y as f32 + 14.5, 5., 1.5, rgba(0, 90));
    let creature = Creature::from_identity(blake3::hash(&[tile.x, tile.y]).as_bytes());
    let colors = creature.colors(Theme::Dark);
    let look = match facing {
        Facing::Front => Look::Front,
        Facing::Left => Look::Left,
        Facing::Right => Look::Right,
    };
    for (px, py, pixel) in creature.sprite(look, Pose::Idle).pixels() {
        if let Some(c) = colors.get(pixel) {
            img.put(x + px as i32, y + py as i32, [c.r, c.g, c.b, 255]);
        }
    }
}
