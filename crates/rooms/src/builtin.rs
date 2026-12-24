//! The rooms that come with the app: packs like any other, in `rooms/`, and the examples to
//! start a new one from.

use crate::{Kind, Room, pack::Embedded};
use std::sync::OnceLock;

macro_rules! embedded {
    ($folder:literal: $($file:literal),* $(,)?) => {
        &[$((
            $file,
            include_bytes!(concat!("../rooms/", $folder, "/", $file)) as &[u8],
        )),*]
    };
}

pub(crate) const LOUNGE: Embedded = embedded!("lounge":
    "room.toml",
    "armchair-left.png",
    "armchair-right.png",
    "back.png",
    "candle.png",
    "cat-awake.png",
    "cat-tail.png",
    "fern.png",
    "firelight-near.png",
    "firelight-wide.png",
    "firelight.png",
    "flame-orange-a.png",
    "flame-orange-b.png",
    "flame-red.png",
    "flame-white.png",
    "flame-yellow.png",
    "guitar.png",
    "lamp-beam.png",
    "lamplight-wide.png",
    "lamplight.png",
    "note.png",
    "pendulum.png",
    "record.png",
    "snore.png",
    "sofa.png",
    "spark.png",
    "star-small.png",
    "star.png",
    "steam.png",
    "tea-table.png",
);
pub(crate) const CAMPFIRE: Embedded = embedded!("campfire":
    "room.toml",
    "back.png",
    "backpack.png",
    "bulbs-amber.png",
    "bulbs-blue.png",
    "bulbs-coral.png",
    "firefly-glow.png",
    "firefly.png",
    "firelight-near.png",
    "firelight-wide.png",
    "firelight.png",
    "fish.png",
    "flame-orange-a.png",
    "flame-orange-b.png",
    "flame-red.png",
    "flame-white.png",
    "flame-yellow.png",
    "flare-orange.png",
    "flare-yellow.png",
    "lantern-frame.png",
    "lantern-glow.png",
    "lantern-light.png",
    "lantern.png",
    "marshmallow-left.png",
    "marshmallow-right.png",
    "moonlight-a.png",
    "moonlight-b.png",
    "pine-left.png",
    "pine-right.png",
    "rabbit.png",
    "smoke.png",
    "spark.png",
    "star-small.png",
    "star.png",
    "string-lights.png",
    "tent-glow.png",
    "tent-spill.png",
);

/// A built-in room, read the first time it is asked for.
pub fn room(kind: Kind) -> &'static Room {
    static ROOMS: [OnceLock<Room>; 2] = [const { OnceLock::new() }; 2];
    let files = match kind {
        Kind::Lounge => LOUNGE,
        Kind::Campfire => CAMPFIRE,
    };
    ROOMS[kind.id() as usize]
        .get_or_init(|| Room::embedded(files).expect("built-in rooms are tested"))
}
