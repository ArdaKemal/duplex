//! Turns a pack's files into a [`Room`].

use super::{
    check,
    manifest::{self, Manifest, Seat},
    picture,
    source::Source,
};
use crate::{
    COLS, Door, Front, HEIGHT, ROWS, Room, Scene, Screen, Sprite, WALL, WIDTH,
    anim::{Anim, Motion},
    paint::Image,
    plan::{Plan, TILE, Tile},
    when::{State, When},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

const MANIFEST: &str = "room.toml";
const MAX_BACK: (u32, u32) = (2048, 2048);
const MAX_PART: (u32, u32) = (2048, 512);
/// Pixels in all props and sprite frames together: they are kept scaled up to the screen.
const MAX_PART_PIXELS: usize = 256 * 1024;
/// Pixels in all effect boxes together, and the pixel runs that make up their shapes.
const MAX_EFFECT_PIXELS: usize = 256 * 1024;
const MAX_EFFECT_RUNS: usize = 8 * 1024;
const MAX_PROPS: usize = 128;
const MAX_SPRITES: usize = 32;
const MAX_EFFECTS: usize = 128;
/// Smaller than this, nobody would see that something is on it.
const MIN_SCREEN: (u32, u32) = (48, 27);
const MAX_FRAMES: u32 = 16;
const MAX_FPS: u32 = 12;
const MAX_TURN: f32 = 180.;
/// Shapes are only sharp near the size they are drawn in.
const MAX_GROWTH: f32 = 2.;
/// How high a seat can hold someone: they still belong to their tile.
const MAX_LIFT: u8 = 12;

/// Reads a room and the names of the files it uses, the manifest first.
pub fn load(source: Source) -> Result<(Room, Vec<String>)> {
    let mut files = Files {
        source,
        images: HashMap::new(),
        names: vec![MANIFEST.into()],
    };
    let text = files.source.read(MANIFEST)?;
    let text = std::str::from_utf8(&text).context("room.toml is not UTF-8 text")?;
    let manifest = Manifest::parse(text).context("room.toml")?;
    let room = build(manifest, &mut files)?;
    Ok((room, files.names))
}

struct Files<'a> {
    source: Source<'a>,
    /// Decoded pictures; effects often share one.
    images: HashMap<String, Rc<Image>>,
    names: Vec<String>,
}

impl Files<'_> {
    fn image(&mut self, name: &str, max: (u32, u32)) -> Result<Rc<Image>> {
        if let Some(image) = self.images.get(name) {
            return Ok(image.clone());
        }
        ensure!(name.ends_with(".png"), "{name} is not a .png");
        let bytes = self.source.read(name)?;
        let image = Rc::new(picture::decode(&bytes, max).with_context(|| name.to_string())?);
        self.images.insert(name.into(), image.clone());
        self.names.push(name.into());
        Ok(image)
    }
}

fn build(m: Manifest, files: &mut Files) -> Result<Room> {
    let name = m.name.trim().to_string();
    ensure!(
        (1..=32).contains(&name.chars().count()) && !name.chars().any(char::is_control),
        "the room's name must be 1 to 32 characters"
    );
    for (what, count, max) in [
        ("props", m.props.len(), MAX_PROPS),
        ("sprites", m.sprites.len(), MAX_SPRITES),
        ("effects", m.effects.len(), MAX_EFFECTS),
    ] {
        ensure!(count <= max, "{count} {what}, the most is {max}");
    }

    let mut back = Rc::unwrap_or_clone(files.image(&m.back, MAX_BACK)?);
    let (rx, ry) = m.room;
    ensure!(
        rx >= 0
            && ry >= 0
            && i64::from(rx) + i64::from(WIDTH) <= i64::from(back.width)
            && i64::from(ry) + i64::from(HEIGHT) <= i64::from(back.height),
        "the {WIDTH}×{HEIGHT} room at {rx}, {ry} does not fit in {}, which is {}×{}",
        m.back,
        back.width,
        back.height
    );
    if let Some(i) = back.pixels.iter().position(|p| p[3] < 255) {
        let i = i as u32;
        anyhow::bail!(
            "{} is see-through at {}, {}",
            m.back,
            i % back.width,
            i / back.width
        );
    }
    // From here on everything is in room pixels.
    (back.x, back.y) = (-rx, -ry);
    let place = |(x, y): (i32, i32), image: &Image, file: &str| -> Result<(i32, i32)> {
        ensure!(
            x > -(image.width as i32)
                && y > -(image.height as i32)
                && x < back.width as i32
                && y < back.height as i32,
            "{file} at {x}, {y} is outside the picture"
        );
        Ok((x - rx, y - ry))
    };

    let plan = plan(&m.floor, &m.seats)?;
    let screen = match &m.screen {
        Some(s) => Some(screen(s, m.room, &plan).context("[screen]")?),
        None => None,
    };
    let door = match &m.door {
        Some(d) => Some(door(d, m.room, &plan).context("[door]")?),
        None => None,
    };
    let mut pixels = 0;
    let mut props = Vec::with_capacity(m.props.len());
    for p in &m.props {
        let mut image = Image::clone(&*files.image(&p.image, MAX_PART)?);
        (image.x, image.y) = place(p.at, &image, &p.image)?;
        pixels += image.pixels.len();
        let row = feet(&image, p.row).with_context(|| p.image.clone())?;
        props.push((image, row));
    }
    let mut sprites = Vec::with_capacity(m.sprites.len());
    for s in &m.sprites {
        let strip = files.image(&s.image, MAX_PART)?;
        pixels += strip.pixels.len();
        sprites.push(
            sprite(s, &strip, place(s.at, &strip, &s.image)?).with_context(|| s.image.clone())?,
        );
    }
    ensure!(
        pixels <= MAX_PART_PIXELS,
        "props and sprites have {pixels} pixels together, the most is {MAX_PART_PIXELS}"
    );
    sprites.sort_by_key(|s| s.row);

    let (mut pixels, mut runs) = (0, 0);
    let mut anims = Vec::with_capacity(m.effects.len());
    for e in &m.effects {
        let mask = files.image(&e.mask, MAX_PART)?;
        check_motion(&e.motion).with_context(|| e.mask.clone())?;
        let at = place(e.at, &mask, &e.mask)?;
        let mut anim = Anim::from_mask(&mask, e.color.0, e.motion)
            .with_context(|| format!("{} is empty", e.mask))?;
        (anim.x, anim.y) = at;
        if let Some(row) = e.row {
            ensure!(row < ROWS, "{}: row must be 0 to {}", e.mask, ROWS - 1);
        }
        anim.row = e.row;
        anim.when = when(e.when, &e.tiles).with_context(|| e.mask.clone())?;
        if matches!(e.motion, Motion::Swing { .. } | Motion::Grow { .. }) {
            let pivot = match e.pivot {
                Some(at) => Some(place(at, &Image::new(0, 0, 1, 1), "a pivot")?),
                None => None,
            };
            anim.fit_around(pivot);
        } else {
            ensure!(
                e.pivot.is_none(),
                "{}: only swing and grow have a pivot",
                e.mask
            );
        }
        pixels += anim.width as usize * anim.height as usize;
        runs += anim.runs.len();
        anims.push(anim);
    }
    ensure!(
        pixels <= MAX_EFFECT_PIXELS && runs <= MAX_EFFECT_RUNS,
        "the effects are too big or too detailed together"
    );

    let mut fronts = Vec::new();
    for (image, row) in props {
        back.blit(&image);
        // Nobody stands beside the floor, so what is out there hides nobody.
        let on_floor = image.columns().end > 0 && image.x < WIDTH as i32;
        if on_floor
            && (1..i32::from(ROWS)).contains(&row)
            && let Some(image) = image.above(WALL + row * TILE as i32)
        {
            fronts.push(Front {
                image,
                row: row as u8,
            });
        }
    }
    fronts.sort_by_key(|f| f.row);

    let room = Room {
        name,
        thumbnail: m.thumbnail.map(|(x, y)| (x - rx, y - ry)),
        beyond: m.beyond,
        back,
        scene: Scene {
            width: WIDTH,
            height: HEIGHT,
            plan,
            fronts,
            sprites,
            anims,
            shadow: m.shadow.0,
            screen,
            door,
        },
    };
    check::check(&room.scene)?;
    Ok(room)
}

fn plan(floor: &[String], seats: &BTreeMap<char, Seat>) -> Result<Plan> {
    ensure!(
        floor.len() == usize::from(ROWS),
        "the floor has {} rows, it needs {ROWS}",
        floor.len()
    );
    for (c, seat) in seats {
        ensure!(!matches!(c, '.' | '#'), "{c:?} cannot be a seat");
        ensure!(
            (1..=MAX_LIFT).contains(&seat.lift),
            "seat {c:?}: lift must be 1 to {MAX_LIFT}"
        );
    }
    let mut plan = Plan::new(COLS, ROWS, 0, WALL as u32);
    for (y, row) in (0..ROWS).zip(floor) {
        let count = row.chars().count();
        ensure!(
            count == usize::from(COLS),
            "floor row {y} has {count} tiles, it needs {COLS}"
        );
        for (x, c) in (0..COLS).zip(row.chars()) {
            match c {
                '.' => {}
                '#' => plan.block(Tile { x, y }),
                c => {
                    let seat = seats.get(&c).with_context(|| {
                        format!("floor row {y} has {c:?}, which is not in [seats]")
                    })?;
                    plan.seat(Tile { x, y }, seat.lift, seat.facing, seat.turns);
                }
            }
        }
    }
    Ok(plan)
}

/// Moves the door into the room's own pixels.
fn door(d: &manifest::Door, (rx, ry): (i32, i32), plan: &Plan) -> Result<Door> {
    let ((x, y), (width, height), (tx, ty)) = (d.at, d.size, d.tile);
    let tile = Tile { x: tx, y: ty };
    ensure!(width > 0 && height > 0, "it needs a size");
    ensure!(
        inside(x, rx, width, WIDTH) && inside(y, ry, height, HEIGHT),
        "it must be inside the room"
    );
    ensure!(
        plan.walkable(tile) && plan.lift(tile) == 0,
        "tile [{tx}, {ty}] must be free floor"
    );
    Ok(Door {
        x: x - rx,
        y: y - ry,
        width,
        height,
        tile,
    })
}

/// Whether something `len` long at `at` is within a room that starts at `from`.
fn inside(at: i32, from: i32, len: u32, room: u32) -> bool {
    let start = i64::from(at) - i64::from(from);
    start >= 0 && start + i64::from(len) <= i64::from(room)
}

/// Moves the screen into the room's own pixels.
fn screen(s: &manifest::Screen, (rx, ry): (i32, i32), plan: &Plan) -> Result<Screen> {
    let (width, height) = s.size;
    let ((x, y), (px, py)) = (s.at, s.presenter);
    ensure!(
        (MIN_SCREEN.0..=WIDTH).contains(&width) && (MIN_SCREEN.1..=HEIGHT).contains(&height),
        "{width}×{height} is not a size from {}×{} up to the room's",
        MIN_SCREEN.0,
        MIN_SCREEN.1
    );
    // Within a tenth of 16:9, so what people share fills it.
    let (wide, narrow) = (u64::from(width) * 90, u64::from(height) * 160);
    ensure!(
        wide.abs_diff(narrow) * 10 <= narrow,
        "{width}×{height} is not close to 16:9"
    );
    ensure!(
        inside(x, rx, width, WIDTH) && inside(y, ry, height, HEIGHT),
        "it is not inside the room"
    );
    let presenter = Tile { x: px, y: py };
    ensure!(
        plan.walkable(presenter) && plan.lift(presenter) == 0,
        "the presenter's tile [{px}, {py}] must be free floor"
    );
    ensure!(
        presenter != plan.entrance(),
        "the presenter's tile [{px}, {py}] is where people come in"
    );
    Ok(Screen {
        x: x - rx,
        y: y - ry,
        width,
        height,
        presenter,
    })
}

/// The floor row a picture stands on: the one its lowest drawn pixel is in. Outside the
/// floor's own rows, it is on the wall or in front of everything.
fn feet(image: &Image, chosen: Option<u8>) -> Result<i32> {
    if let Some(row) = chosen {
        ensure!(row < ROWS, "row must be 0 to {}", ROWS - 1);
        return Ok(row.into());
    }
    let lowest = image
        .pixels
        .iter()
        .rposition(|p| p[3] > 0)
        .context("the picture is empty")?;
    let y = image.y + (lowest as u32 / image.width) as i32;
    Ok((y - WALL).div_euclid(TILE as i32))
}

fn sprite(s: &super::manifest::Sprite, strip: &Image, (x, y): (i32, i32)) -> Result<Sprite> {
    ensure!(
        (1..=MAX_FRAMES).contains(&s.frames),
        "a sprite has 1 to {MAX_FRAMES} frames"
    );
    ensure!((1..=MAX_FPS).contains(&s.fps), "fps must be 1 to {MAX_FPS}");
    ensure!(
        strip.width.is_multiple_of(s.frames),
        "{} pixels do not divide into {} frames",
        strip.width,
        s.frames
    );
    let width = strip.width / s.frames;
    let mut lowest = i32::MIN;
    let frames = (0..s.frames)
        .map(|i| {
            let mut frame = strip.crop((i * width) as i32, 0, width, strip.height);
            (frame.x, frame.y) = (x, y);
            // One empty frame is fine: that is a blink.
            if let Ok(row) = feet(&frame, s.row) {
                lowest = lowest.max(row);
            }
            frame
        })
        .collect();
    let row = match s.row {
        Some(_) => feet(strip, s.row)?,
        None => lowest,
    };
    ensure!(row != i32::MIN, "every frame is empty");
    Ok(Sprite {
        frames,
        fps: s.fps,
        when: when(s.when, &s.tiles)?,
        row: row.clamp(0, i32::from(ROWS) - 1) as u8,
    })
}

fn when(state: Option<State>, tiles: &[(u8, u8)]) -> Result<Option<When>> {
    let Some(state) = state else {
        ensure!(tiles.is_empty(), "tiles need a when");
        return Ok(None);
    };
    ensure!(
        tiles.is_empty() || !matches!(state, State::Presenting | State::Idle),
        "presenting and idle are about the whole room, without tiles"
    );
    for &(x, y) in tiles {
        ensure!(x < COLS && y < ROWS, "tile [{x}, {y}] is not on the floor");
    }
    let tiles = tiles.iter().map(|&(x, y)| Tile { x, y }).collect();
    Ok(Some(When { state, tiles }))
}

fn check_motion(motion: &Motion) -> Result<()> {
    // Faster than this is a strobe light.
    ensure!(
        (300..=60_000).contains(&motion.period_ms()),
        "period_ms must be 300 to 60000"
    );
    let (from, to, _) = motion.ends();
    for pose in [from, to] {
        ensure!(
            (0. ..=1.).contains(&pose.alpha),
            "from and to must be 0 to 1"
        );
        let far = WIDTH as f32;
        ensure!(
            pose.dx.abs() <= far && pose.dy.abs() <= far,
            "dx and dy must be -{far} to {far}"
        );
        ensure!(
            pose.turn.abs() <= MAX_TURN,
            "degrees must be -{MAX_TURN} to {MAX_TURN}"
        );
        let sizes = 0. ..=MAX_GROWTH;
        ensure!(
            sizes.contains(&pose.scale.0) && sizes.contains(&pose.scale.1),
            "sizes must be 0 to {MAX_GROWTH}"
        );
    }
    Ok(())
}
