//! Whether people can use a room: walk in, find a place, and be seen there.

use crate::{
    ROWS, Scene,
    plan::{TILE, Tile},
};
use anyhow::{Result, ensure};

/// Free tiles and seats a room needs at least.
const MIN_PLACES: usize = 24;
/// Of the 120 pixels in the middle of a bot, how many furniture may hide.
const MAX_HIDDEN: usize = 30;

pub fn check(scene: &Scene) -> Result<()> {
    let plan = &scene.plan;
    let places = plan.arrival_order();
    ensure!(
        places.len() >= MIN_PLACES,
        "the floor has {} free tiles, it needs {MIN_PLACES}",
        places.len()
    );
    let inside = Tile {
        x: plan.door.x,
        y: ROWS - 1,
    };
    ensure!(
        plan.walkable(inside),
        "tile {} of floor row {} is where people come in, so it must be free",
        inside.x + 1,
        inside.y + 1
    );
    for tile in places {
        let hidden = hidden(scene, tile);
        ensure!(
            hidden <= MAX_HIDDEN,
            "furniture hides whoever is on tile {} of floor row {}; mark it taken with '#'",
            tile.x + 1,
            tile.y + 1
        );
    }
    Ok(())
}

/// How much of the middle of a bot on `tile` is behind something.
fn hidden(scene: &Scene, tile: Tile) -> usize {
    let (x, y) = scene.plan.origin(tile);
    let (x, y) = (x as i32, y as i32 - i32::from(scene.plan.lift(tile)));
    let fronts = scene
        .fronts
        .iter()
        .filter(|f| f.row > tile.y)
        .map(|f| &f.image);
    let sprites = scene
        .sprites
        .iter()
        .filter(|s| s.row > tile.y)
        .flat_map(|s| &s.frames);
    let covers: Vec<_> = fronts.chain(sprites).collect();
    let tile = TILE as i32;
    (y + 2..y + tile - 2)
        .flat_map(|py| (x + 3..x + tile - 3).map(move |px| (px, py)))
        .filter(|&(px, py)| covers.iter().any(|c| c.get(px, py)[3] > 0))
        .count()
}
