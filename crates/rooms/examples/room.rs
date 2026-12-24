//! For people who make rooms:
//!
//! - `room preview <folder or .duplexroom> out.png [scale] [width] [height]` draws a room with
//!   bots on the seats and behind the furniture. Width and height are the view in art pixels;
//!   the room is centred in it.
//! - `room pack <folder> out.duplexroom` checks a room and packs it into one file.
//!
//! Run it with `cargo run -p duplex-rooms --example room -- preview ...`.

use anyhow::{Context, Result, bail};
use duplex_creature::{Creature, Facing as Look, Pose, Theme};
use duplex_rooms::{Facing, Image, Room, Tile, View, pack, rgba};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["preview", from, to, ref view @ ..] => {
            let from = Path::new(from);
            let room = if from.is_dir() {
                Room::from_folder(from)?
            } else {
                Room::from_pack(&std::fs::read(from)?)?
            };
            let number = |i: usize, default: u32| match view.get(i) {
                Some(n) => n.parse().with_context(|| format!("{n} is not a number")),
                None => Ok(default),
            };
            let (scale, width, height) = (number(0, 3)?, number(1, 298)?, number(2, 210)?);
            save(&frame(&room, width, height), scale.max(1), Path::new(to))?;
            println!("{}: wrote {to}", room.name);
        }
        ["pack", from, to] => {
            let bytes = pack(Path::new(from))?;
            std::fs::write(to, &bytes)?;
            println!("wrote {to}, {} KB", bytes.len().div_ceil(1024));
        }
        _ => {
            bail!("use: preview <room> <out.png> [scale] [width] [height], or pack <folder> <out>")
        }
    }
    Ok(())
}

fn save(image: &Image, scale: u32, to: &Path) -> Result<()> {
    let (w, h) = (image.width * scale, image.height * scale);
    let file = std::fs::File::create(to)?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    encoder.set_color(png::ColorType::Rgba);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            data.extend(image.pixels[(y / scale * image.width + x / scale) as usize]);
        }
    }
    encoder.write_header()?.write_image_data(&data)?;
    Ok(())
}

/// One moment of a room, layered like the app does it.
fn frame(room: &Room, width: u32, height: u32) -> Image {
    const MOMENT: u64 = 350;
    let s = &room.scene;
    let mut img = room.picture(View {
        x: -(width.saturating_sub(s.width) as i32) / 2,
        y: -(height.saturating_sub(s.height) as i32) / 2,
        width,
        height,
    });
    for row in 0..=s.plan.rows {
        for f in s.fronts.iter().filter(|f| f.row == row) {
            img.blit(&f.image);
        }
        for sprite in s.sprites.iter().filter(|s| s.row == row) {
            img.blit(sprite.at(MOMENT));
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
        a.stamp(&mut img, MOMENT);
    }
    img
}

/// A different bot for every tile.
fn bot(img: &mut Image, tile: Tile, (x, y): (u32, u32), lift: i32, facing: Facing) {
    let (x, y) = (x as i32, y as i32 - lift);
    img.hline(x + 4, y + 13, 8, rgba(0, 90));
    img.hline(x + 3, y + 14, 10, rgba(0, 90));
    img.hline(x + 4, y + 15, 8, rgba(0, 90));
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
