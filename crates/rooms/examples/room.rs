//! For people who make rooms:
//!
//! - `room preview <folder or .duplexroom> out.png [empty | talking | presenting] [scale] [width] [height]
//!   [ms]` draws a room with bots on the seats and behind the furniture, or with nobody, or
//!   with everyone talking. Width and height are the view in art pixels, with the room centred
//!   in it, and `ms` is how far into its loops to look.
//! - `room pack <folder> out.duplexroom` checks a room and packs it into one file.
//!
//! Run it with `cargo run -p duplex-rooms --example room -- preview ...`.

use anyhow::{Context, Result, bail};
use duplex_creature::{Creature, Facing as Look, Pose, Theme};
use duplex_rooms::{Facing, Image, Now, Room, Scene, Tile, View, pack, rgba};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["preview", from, to, ref rest @ ..] => {
            let from = Path::new(from);
            let room = if from.is_dir() {
                Room::from_folder(from)?
            } else {
                Room::from_pack(&std::fs::read(from)?)?
            };
            let (crowd, numbers) = match rest {
                ["empty", numbers @ ..] => (Crowd::Nobody, numbers),
                ["talking", numbers @ ..] => (Crowd::Talking, numbers),
                ["presenting", numbers @ ..] => (Crowd::Presenting, numbers),
                numbers => (Crowd::Quiet, numbers),
            };
            let number = |i: usize, default: u32| match numbers.get(i) {
                Some(n) => n.parse().with_context(|| format!("{n} is not a number")),
                None => Ok(default),
            };
            let (scale, moment) = (number(0, 3)?.max(1), number(3, 350)?);
            let image = frame(
                &room,
                crowd,
                moment.into(),
                number(1, 298)?,
                number(2, 210)?,
            );
            save(&image, scale, Path::new(to))?;
            println!("{}: wrote {to}", room.name);
        }
        ["pack", from, to] => {
            let bytes = pack(Path::new(from))?;
            std::fs::write(to, &bytes)?;
            println!("wrote {to}, {} KB", bytes.len().div_ceil(1024));
        }
        _ => bail!(
            "use: preview <room> <out.png> [empty | talking | presenting] [scale] [width] [height] [ms], \
             or pack <folder> <out>"
        ),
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

/// Who is in the picture.
#[derive(Clone, Copy, PartialEq)]
enum Crowd {
    Nobody,
    Quiet,
    Talking,
    /// Someone shares their screen, from the presenter's tile.
    Presenting,
}

/// One moment of a room, layered like the app does it.
fn frame(room: &Room, crowd: Crowd, moment: u64, width: u32, height: u32) -> Image {
    let s = &room.scene;
    let mut img = room.picture(View {
        x: -(width.saturating_sub(s.width) as i32) / 2,
        y: -(height.saturating_sub(s.height) as i32) / 2,
        width,
        height,
    });
    let presenter = s.screen.map(|screen| screen.presenter);
    let tiles = (0..=s.plan.rows).flat_map(|y| (0..s.plan.cols).map(move |x| Tile { x, y }));
    let people: Vec<(Tile, bool)> = tiles
        .filter(|&tile| {
            let standing = s.plan.walkable(tile) && (tile.x + tile.y) % 5 == 0;
            let presents = crowd == Crowd::Presenting && presenter == Some(tile);
            presents || s.plan.lift(tile) > 0 || standing || tile == s.plan.door
        })
        .filter(|_| crowd != Crowd::Nobody)
        .map(|tile| {
            let presents = crowd == Crowd::Presenting && presenter == Some(tile);
            (tile, presents || crowd == Crowd::Talking)
        })
        .collect();
    let now = Now {
        people: &people,
        presenting: crowd == Crowd::Presenting,
    };
    for row in 0..=s.plan.rows {
        s.stamp_row(&mut img, row, moment, now);
        for &(tile, talks) in people.iter().filter(|(tile, _)| tile.y == row) {
            // Whoever presents looks at the others, and nobody watches from the doormat.
            let watches =
                now.presenting && presenter != Some(tile) && s.plan.on_floor(tile);
            bot(&mut img, s, tile, talks, s.facing(tile, watches));
        }
    }
    s.stamp_over(&mut img, moment, now);
    img
}

/// A different bot for every tile.
fn bot(img: &mut Image, s: &Scene, tile: Tile, talks: bool, facing: Facing) {
    let (x, y) = s.plan.origin(tile);
    let (x, y) = (x as i32, y as i32 - i32::from(s.plan.lift(tile)));
    img.hline(x + 4, y + 13, 8, rgba(0, 90));
    img.hline(x + 3, y + 14, 10, rgba(0, 90));
    img.hline(x + 4, y + 15, 8, rgba(0, 90));
    let creature = Creature::from_identity(blake3::hash(&[tile.x, tile.y]).as_bytes());
    let colors = creature.colors(Theme::Dark);
    let pose = if talks { Pose::Talk } else { Pose::Idle };
    let look = match facing {
        Facing::Front => Look::Front,
        Facing::Left => Look::Left,
        Facing::Right => Look::Right,
        Facing::Back => Look::Back,
    };
    for (px, py, pixel) in creature.sprite(look, pose).pixels() {
        if let Some(c) = colors.get(pixel) {
            img.put(x + px as i32, y + py as i32, [c.r, c.g, c.b, 255]);
        }
    }
}
