use super::*;
use crate::{
    CLEAR, HEIGHT, Image, Kind, Now, Rgba, Screen, TILE, Tile, View, WALL, WIDTH,
    builtin::{CAMPFIRE, LOUNGE, TV_ROOM},
    rgb, room,
};
use std::path::PathBuf;

/// One person in the room, and nobody presenting.
fn at(person: &(Tile, bool)) -> Now<'_> {
    Now {
        people: std::slice::from_ref(person),
        presenting: false,
    }
}

const ROOM: &str = r##"
format = 1
name = "Test"
back = "back.png"
room = [10, 20]
floor = [
  ".................",
  ".................",
  "...s.............",
  "................#",
  ".................",
  ".................",
]
[seats]
s = { lift = 4, facing = "left" }
"##;

fn png(image: &Image) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(image.pixels.as_flattened())
        .unwrap();
    writer.finish().unwrap();
    out
}

fn solid(width: u32, height: u32, color: Rgba) -> Image {
    let mut image = Image::new(0, 0, width, height);
    image.pixels.fill(color);
    image
}

fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A plain room with more `toml` and `files`.
fn read(toml: &str, files: &[(&str, Image)]) -> Result<Room> {
    let back = solid(WIDTH + 20, HEIGHT + 30, rgb(0x102030));
    let mut all = vec![
        ("room.toml", toml.as_bytes().to_vec()),
        ("back.png", png(&back)),
    ];
    all.extend(files.iter().map(|(name, image)| (*name, png(image))));
    Room::from_pack(&zip(&all))
}

fn error(toml: &str, files: &[(&str, Image)]) -> String {
    format!("{:#}", read(toml, files).unwrap_err())
}

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("rooms")
        .join(name)
}

#[test]
fn built_in_rooms_embed_their_whole_folder_and_survive_packing() {
    for (kind, name, files) in [
        (Kind::Lounge, "lounge", LOUNGE),
        (Kind::Campfire, "campfire", CAMPFIRE),
        (Kind::TvRoom, "tv-room", TV_ROOM),
    ] {
        let mut there: Vec<_> = std::fs::read_dir(folder(name))
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        let mut embedded: Vec<_> = files.iter().map(|(n, _)| n.to_string()).collect();
        there.sort();
        embedded.sort();
        assert_eq!(there, embedded, "{name}");

        let bytes = pack(&folder(name)).unwrap();
        assert_eq!(bytes, pack(&folder(name)).unwrap());
        // Every file there is used.
        let packed = zip::ZipArchive::new(std::io::Cursor::new(&bytes[..])).unwrap();
        assert_eq!(packed.len(), files.len(), "{name}");
        let (a, b) = (room(kind), Room::from_pack(&bytes).unwrap());
        assert_eq!(a.back, b.back);
        assert_eq!(a.scene.plan, b.scene.plan);
        assert_eq!(a.scene.fronts, b.scene.fronts);
        assert_eq!(a.scene.anims, b.scene.anims);
    }
}

#[test]
fn a_room_reads_its_floor_and_places_parts_on_the_picture() {
    let toml = format!(
        "{ROOM}
        [[prop]]
        image = \"box.png\"
        at = [42, 128]
        [[effect]]
        mask = \"box.png\"
        at = [10, 20]
        color = \"#ff000080\"
        motion = {{ kind = \"pulse\", period_ms = 900, from = 1, to = 0.5 }}"
    );
    // Its feet are at the bottom of the fourth floor row, and it rises into the third.
    let room = read(&toml, &[("box.png", solid(6, 20, rgb(0xffffff)))]).unwrap();
    let s = &room.scene;
    assert_eq!(room.name, "Test");
    assert_eq!(s.plan.lift(Tile { x: 3, y: 2 }), 4);
    assert_eq!(s.plan.facing(Tile { x: 3, y: 2 }), crate::Facing::Left);
    assert!(!s.plan.walkable(Tile { x: 16, y: 3 }));
    assert_eq!(s.fronts.len(), 1);
    let front = &s.fronts[0];
    let row_top = WALL + 3 * TILE as i32;
    assert_eq!(front.row, 3);
    assert_eq!((front.image.x, front.image.y), (32, 108));
    assert_eq!(front.image.rows().end, row_top);
    assert_eq!((s.anims[0].x, s.anims[0].y), (0, 0));
    assert_eq!(s.anims[0].color, [255, 0, 0, 128]);
    // The still picture has the whole prop.
    let view = View {
        x: 32,
        y: 108,
        width: 6,
        height: 20,
    };
    assert!(
        room.picture(view)
            .pixels
            .iter()
            .all(|&p| p == rgb(0xffffff))
    );
}

#[test]
fn sprites_split_into_frames_and_loop() {
    let toml = |frames: u32| {
        format!("{ROOM}\n[[sprite]]\nimage = \"s.png\"\nat = [20, 30]\nframes = {frames}\nfps = 4")
    };
    let mut strip = solid(8, 4, rgb(0xff0000));
    for y in 0..4 {
        for x in 4..8 {
            strip.pixels[(y * 8 + x) as usize] = CLEAR;
        }
    }
    let files = [("s.png", strip)];
    let room = read(&toml(2), &files).unwrap();
    let sprite = &room.scene.sprites[0];
    // On the wall, so behind everyone.
    assert_eq!((sprite.row, sprite.frames.len()), (0, 2));
    assert_eq!(sprite.frames[sprite.frame(0)].get(10, 10), rgb(0xff0000));
    assert_eq!(sprite.frames[sprite.frame(250)].get(10, 10), CLEAR);
    assert_eq!(sprite.frame(500), 0);
    assert_eq!(room.scene.next_frame(0, Now::default()), Some(250));
    assert_eq!(room.scene.next_frame(260, Now::default()), Some(240));
    // Two frames that look the same count as one.
    let mut wide = solid(16, 4, CLEAR);
    wide.rect(0, 0, 8, 4, rgb(0xff0000));
    let held = read(&toml(4), &[("s.png", wide)]).unwrap();
    assert_eq!(held.scene.next_frame(0, Now::default()), Some(500));
    assert_eq!(held.scene.next_frame(600, Now::default()), Some(400));
    let still = read(&toml(1), &files).unwrap();
    assert_eq!(still.scene.next_frame(0, Now::default()), None);
    assert!(error(&toml(3), &files).contains("do not divide"));
    assert!(error(&toml(0), &files).contains("1 to 16 frames"));
}

#[test]
fn a_color_can_go_on_beyond_the_picture() {
    let room = read(&format!("beyond = \"#445566\"\n{ROOM}"), &[]).unwrap();
    let view = View {
        x: -12,
        y: 0,
        width: 4,
        height: 1,
    };
    let row = room.picture(view).pixels;
    let (out, back) = (rgb(0x445566), rgb(0x102030));
    assert_eq!(row, [out, out, back, back]);
    assert!(error(&format!("beyond = \"#44556677\"\n{ROOM}"), &[]).contains("solid"));
}

#[test]
fn mistakes_say_what_is_wrong() {
    let with = |from: &str, to: &str| ROOM.replacen(from, to, 1);
    let row = ".................";
    for (toml, says) in [
        (with("format = 1", "format = 2"), "uses format 2"),
        (with("name", "nmae"), "nmae"),
        (with("\"Test\"", "\" \""), "name"),
        (with("...s", "...x"), "which is not in [seats]"),
        (with("...s", ".s"), "floor row 2 has 15 tiles"),
        (with(&format!("  \"{row}\",\n"), ""), "the floor has 5 rows"),
        (with("lift = 4", "lift = 0"), "lift"),
        (with("[10, 20]", "[21, 20]"), "does not fit"),
        (with("[10, 20]", "[-1, 20]"), "does not fit"),
        (with("[10, 20]", "[2147483647, 20]"), "does not fit"),
        (with("back.png", "gone.png"), "cannot find gone.png"),
        (with("back.png", "../back.png"), "without folders"),
        (with("back.png", "room.toml"), "not a .png"),
        (
            ROOM.replace(row, "########.########")
                .replace("................#", "################."),
            "free tiles",
        ),
        (
            ROOM.replacen(
                &format!("  \"{row}\",\n]"),
                "  \"........#........\",\n]",
                1,
            ),
            "come in",
        ),
    ] {
        let error = error(&toml, &[]);
        assert!(error.contains(says), "{says:?} is not in {error:?}");
    }
}

#[test]
fn furniture_may_not_hide_people() {
    let toml = format!("{ROOM}\n[[prop]]\nimage = \"wall.png\"\nat = [42, 100]");
    let wall = [("wall.png", solid(32, 48, rgb(0xffffff)))];
    assert!(error(&toml, &wall).contains("hides whoever is on tile"));
}

#[test]
fn effects_cannot_strobe_or_take_unknown_keys() {
    let effect = |motion: &str| {
        let toml = format!(
            "{ROOM}\n[[effect]]\nmask = \"m.png\"\nat = [10, 20]\ncolor = \"#ffffff\"\nmotion = {{ {motion} }}"
        );
        read(&toml, &[("m.png", solid(1, 1, rgb(0)))]).map_err(|e| format!("{e:#}"))
    };
    assert!(effect("kind = \"rise\", period_ms = 900, dy = -5, from = 1, to = 0").is_ok());
    for (motion, says) in [
        (
            "kind = \"pulse\", period_ms = 50, from = 0, to = 1",
            "period_ms",
        ),
        (
            "kind = \"pulse\", period_ms = 900, from = 0, to = nan",
            "0 to 1",
        ),
        (
            "kind = \"pulse\", period_ms = 900, dx = 3, from = 0, to = 1",
            "dx",
        ),
        ("kind = \"spin\", period_ms = 900, from = 0, to = 1", "spin"),
        (
            "kind = \"swing\", period_ms = 900, degrees = 400",
            "degrees",
        ),
        (
            "kind = \"grow\", period_ms = 900, size_from = [1, 1], size_to = [1, 9]",
            "sizes",
        ),
        (
            "kind = \"pulse\", period_ms = 900, from = 0, to = 1 }\npivot = [10, 20] #",
            "pivot",
        ),
        (
            "kind = \"rise\", period_ms = 900, dy = -2147483648, from = 0, to = 1",
            "dx and dy",
        ),
    ] {
        let error = effect(motion).unwrap_err();
        assert!(error.contains(says), "{says:?} is not in {error:?}");
    }
}

#[test]
fn hostile_packs_are_refused() {
    let error = |bytes: &[u8]| format!("{:#}", Room::from_pack(bytes).unwrap_err());
    assert!(error(b"not a zip").contains("not a room file"));
    assert!(error(&vec![0; MAX_PACK_BYTES + 1]).contains("too big"));
    // A few kilobytes that unpack to far more.
    let bomb = zip(&[("room.toml", vec![b' '; 64 * 1024 * 1024])]);
    assert!(bomb.len() < 256 * 1024);
    assert!(error(&bomb).contains("room.toml is too big"));
    let manifest = || ("room.toml", ROOM.as_bytes().to_vec());
    let huge = zip(&[manifest(), ("back.png", png(&solid(4000, 400, rgb(0))))]);
    assert!(error(&huge).contains("the most is 2048×2048"));
    let glass = zip(&[manifest(), ("back.png", png(&solid(400, 400, CLEAR)))]);
    assert!(error(&glass).contains("see-through at 0, 0"));
    let mut cut = png(&solid(400, 400, rgb(0)));
    cut.truncate(cut.len() / 2);
    assert!(error(&zip(&[manifest(), ("back.png", cut)])).contains("broken PNG"));
    let nested = zip(&[("my-room/room.toml", Vec::new())]);
    assert!(error(&nested).contains("top of the zip"));
}

#[test]
fn many_big_parts_are_refused() {
    let mut toml = ROOM.to_string();
    for _ in 0..5 {
        toml += "\n[[prop]]\nimage = \"p.png\"\nat = [10, 20]\nrow = 0";
    }
    let error = error(&toml, &[("p.png", solid(300, 200, rgb(0)))]);
    assert!(error.contains("pixels together"), "{error}");
}

#[test]
fn parts_come_and_go_with_people_and_keep_their_row() {
    let toml = |part: &str| {
        format!(
            "{ROOM}
            [[sprite]]
            image = \"m.png\"
            at = [20, 30]
            when = \"occupied\"
            tiles = [[3, 2]]
            [[effect]]
            mask = \"m.png\"
            at = [20, 100]
            color = \"#ffffff\"
            motion = {{ kind = \"swing\", period_ms = 900, degrees = 20 }}
            pivot = [21, 90]
            {part}"
        )
    };
    let files = [("m.png", solid(3, 4, rgb(0xffffff)))];
    let room = read(&toml("row = 2\nwhen = \"talking\""), &files).unwrap();
    let (sprite, effect) = (&room.scene.sprites[0], &room.scene.anims[0]);
    let (seat, elsewhere) = (Tile { x: 3, y: 2 }, Tile { x: 5, y: 5 });
    assert!(sprite.shows(at(&(seat, false))) && !sprite.shows(at(&(elsewhere, true))));
    assert_eq!(effect.row, Some(2));
    assert!(effect.shows(at(&(elsewhere, true))) && !effect.shows(at(&(seat, false))));
    // It turns around the middle of room pixel 11, 70.
    let middle = |at: i32, len: u32| at as f32 + len as f32 / 2.;
    assert_eq!(middle(effect.x, effect.width), 11.5);
    assert_eq!(middle(effect.y, effect.height), 70.5);
    for (part, says) in [
        ("row = 6", "row must be"),
        ("tiles = [[1, 1]]", "need a when"),
        ("when = \"idle\"\ntiles = [[1, 1]]", "whole room"),
        ("when = \"empty\"\ntiles = [[17, 0]]", "not on the floor"),
        ("when = \"loud\"", "loud"),
    ] {
        let error = error(&toml(part), &files);
        assert!(error.contains(says), "{says:?} is not in {error:?}");
    }
    let far = toml("").replace("[21, 90]", "[9000, 90]");
    assert!(error(&far, &files).contains("outside"));
}

#[test]
fn a_screen_is_read_and_checked() {
    let with = |at: &str, size: &str, presenter: &str| {
        let toml =
            format!("{ROOM}\n[screen]\nat = [{at}]\nsize = [{size}]\npresenter = [{presenter}]");
        read(&toml, &[]).map_err(|e| format!("{e:#}"))
    };
    assert_eq!(read(ROOM, &[]).unwrap().scene.screen, None);
    let screen = |x, y, width, height| Screen {
        x,
        y,
        width,
        height,
        presenter: Tile { x: 4, y: 0 },
    };
    let room = with("98, 26", "96, 54", "4, 0").unwrap();
    assert_eq!(room.scene.screen, Some(screen(88, 6, 96, 54)));
    // Up to the room's corners, and only about 16:9.
    let corner = with("10, 20", "48, 27", "4, 0").unwrap();
    assert_eq!(corner.scene.screen, Some(screen(0, 0, 48, 27)));
    assert!(with("186, 146", "96, 54", "4, 0").is_ok());
    assert!(with("98, 26", "96, 50", "4, 0").is_ok());
    for (at, size, presenter, says) in [
        ("9, 20", "96, 54", "4, 0", "inside the room"),
        ("187, 20", "96, 54", "4, 0", "inside the room"),
        ("10, 147", "96, 54", "4, 0", "inside the room"),
        ("-2147483648, 20", "96, 54", "4, 0", "inside the room"),
        ("98, 26", "32, 18", "4, 0", "is not a size"),
        ("98, 26", "4294967295, 54", "4, 0", "is not a size"),
        ("98, 26", "96, 72", "4, 0", "16:9"),
        ("98, 26", "96, 40", "4, 0", "16:9"),
        ("98, 26", "96, 54", "3, 2", "must be free floor"),
        ("98, 26", "96, 54", "16, 3", "must be free floor"),
        ("98, 26", "96, 54", "17, 0", "must be free floor"),
        ("98, 26", "96, 54", "8, 5", "come in"),
        ("98, 26", "96, 54", "4, 0]\nglow = [1", "glow"),
    ] {
        let error = with(at, size, presenter).unwrap_err();
        assert!(error.contains(says), "{says:?} is not in {error:?}");
    }
}

#[test]
fn a_door_is_read_and_checked() {
    let with = |at: &str, size: &str, tile: &str| {
        let toml = format!("{ROOM}\n[door]\nat = [{at}]\nsize = [{size}]\ntile = [{tile}]");
        read(&toml, &[]).map_err(|e| format!("{e:#}"))
    };
    let door = with("30, 40", "20, 50", "1, 0").unwrap().scene.door.unwrap();
    assert_eq!((door.x, door.y, door.width, door.height), (20, 20, 20, 50));
    assert_eq!(door.tile, Tile { x: 1, y: 0 });
    for (at, size, tile, says) in [
        ("9, 40", "20, 50", "1, 0", "inside the room"),
        ("30, 40", "20, 4294967295", "1, 0", "inside the room"),
        ("30, 40", "0, 50", "1, 0", "needs a size"),
        ("30, 40", "20, 50", "3, 2", "free floor"),
        ("30, 40", "20, 50", "17, 0", "free floor"),
    ] {
        let error = with(at, size, tile).unwrap_err();
        assert!(error.contains(says), "{says:?} is not in {error:?}");
    }
}

#[test]
fn rooms_with_a_screen_light_it_up_while_someone_presents() {
    let presenting = Now {
        presenting: true,
        ..Now::default()
    };
    for kind in [Kind::Campfire, Kind::TvRoom] {
        let scene = &room(kind).scene;
        let screen = scene.screen.unwrap();
        // One picture covers the screen then, and none does before.
        let covers = |now: Now| {
            scene
                .sprites
                .iter()
                .filter(|s| s.shows(now))
                .filter(|s| {
                    let (right, bottom) = (
                        screen.x + screen.width as i32 - 1,
                        screen.y + screen.height as i32 - 1,
                    );
                    [(screen.x, screen.y), (right, bottom)]
                        .iter()
                        .all(|&(x, y)| s.frames[0].get(x, y)[3] == 255)
                })
                .count()
        };
        assert_eq!(covers(presenting), 1, "{kind:?}");
        assert_eq!(covers(Now::default()), 0, "{kind:?}");
        let glows = scene
            .anims
            .iter()
            .filter(|a| a.shows(presenting) && !a.shows(Now::default()));
        assert!(glows.count() >= 3, "{kind:?}");
        // Nothing that stands in the room covers it.
        let clear = |image: &Image| {
            (screen.y..screen.y + screen.height as i32).all(|y| {
                (screen.x..screen.x + screen.width as i32).all(|x| image.get(x, y)[3] == 0)
            })
        };
        assert!(scene.fronts.iter().all(|f| clear(&f.image)), "{kind:?}");
    }
}

#[test]
fn people_in_the_tv_room_sit_toward_the_television() {
    let scene = &room(Kind::TvRoom).scene;
    let screen = scene.screen.unwrap();
    let middle = screen.x + screen.width as i32 / 2;
    let mut seats = 0;
    for y in 0..scene.plan.rows {
        for x in 0..scene.plan.cols {
            let tile = Tile { x, y };
            if scene.plan.lift(tile) == 0 {
                continue;
            }
            seats += 1;
            let left = i32::from(x) * (TILE as i32) < middle;
            let toward = if left {
                crate::Facing::Right
            } else {
                crate::Facing::Left
            };
            assert_eq!(scene.plan.facing(tile), toward, "{tile:?}");
        }
    }
    assert_eq!(seats, 10);
}

#[test]
fn people_turn_to_the_screen_while_they_watch_it() {
    use crate::Facing::{Back, Front, Left, Right};
    let scene = &room(Kind::TvRoom).scene;
    let looks = |x, y, watching| scene.facing(Tile { x, y }, watching);
    // The couches have backs; bean bags, cushions and the floor do not.
    for (x, y, idle, watching) in [
        (3, 2, Right, Right),
        (13, 2, Left, Left),
        (6, 2, Right, Back),
        (10, 2, Left, Back),
        (5, 4, Right, Back),
        (8, 5, Front, Back),
        // Beside the television rather than in front of it.
        (0, 0, Front, Right),
        (16, 0, Front, Left),
    ] {
        assert_eq!(looks(x, y, false), idle, "{x}, {y}");
        assert_eq!(looks(x, y, true), watching, "{x}, {y}");
    }
    // Without a screen there is nothing to turn to.
    let lounge = &room(Kind::Lounge).scene;
    assert_eq!(lounge.facing(Tile { x: 8, y: 5 }, true), Front);
}

/// The built-in rooms are the examples people start from, so between them they use
/// everything a room can do.
#[test]
fn built_in_rooms_show_every_feature() {
    use super::manifest::{Beyond, Manifest};
    use crate::{Facing, Motion, State};
    use std::collections::BTreeSet;

    let mut used = BTreeSet::new();
    for files in [LOUNGE, CAMPFIRE, TV_ROOM] {
        let text = std::str::from_utf8(files[0].1).unwrap();
        let m = Manifest::parse(text).unwrap();
        used.insert(match m.beyond {
            Beyond::Mirror => "beyond mirror",
            Beyond::Color(_) => "beyond color",
        });
        used.extend(m.thumbnail.map(|_| "thumbnail"));
        used.extend(m.screen.map(|_| "screen"));
        used.extend(m.door.map(|_| "door"));
        used.extend(m.seats.values().filter(|s| s.turns).map(|_| "seat turns"));
        used.extend(m.seats.values().map(|s| match s.facing {
            Facing::Front => "seat front",
            Facing::Left => "seat left",
            Facing::Right => "seat right",
            Facing::Back => "seat back",
        }));
        for p in &m.props {
            used.insert("prop");
            used.extend(p.row.map(|_| "prop row"));
        }
        let mut when = |state: Option<State>, tiles: &[(u8, u8)]| {
            used.extend(state.map(|s| match s {
                State::Talking => "talking",
                State::Quiet => "quiet",
                State::Occupied => "occupied",
                State::Empty => "empty",
                State::Presenting => "presenting",
                State::Idle => "idle",
            }));
            used.extend((!tiles.is_empty()).then_some("tiles"));
        };
        for s in &m.sprites {
            when(s.when, &s.tiles);
        }
        for e in &m.effects {
            when(e.when, &e.tiles);
        }
        for s in &m.sprites {
            used.insert(if s.frames > 1 { "frames" } else { "one frame" });
        }
        for e in &m.effects {
            used.extend(e.row.map(|_| "effect row"));
            used.extend(e.pivot.map(|_| "pivot"));
            used.insert(match e.motion {
                Motion::Pulse { .. } => "pulse",
                Motion::Rise { .. } => "rise",
                Motion::Wander { .. } => "wander",
                Motion::Swing { .. } => "swing",
                Motion::Grow { .. } => "grow",
            });
        }
    }
    let all = [
        "beyond mirror",
        "beyond color",
        "thumbnail",
        "screen",
        "door",
        "seat front",
        "seat left",
        "seat right",
        "seat turns",
        "prop",
        "prop row",
        "talking",
        "quiet",
        "occupied",
        "empty",
        "presenting",
        "idle",
        "tiles",
        "frames",
        "one frame",
        "effect row",
        "pivot",
        "pulse",
        "rise",
        "wander",
        "swing",
        "grow",
    ];
    let missing: Vec<_> = all.iter().filter(|f| !used.contains(**f)).collect();
    assert!(missing.is_empty(), "no built-in room uses {missing:?}");
}
