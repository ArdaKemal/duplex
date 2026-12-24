//! Parts of a room that are only there sometimes: a lamp that lights up when someone sits
//! under it, a fire that grows while people talk.

use crate::plan::Tile;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Someone there talks.
    Talking,
    /// Nobody there talks, or nobody is there.
    Quiet,
    /// Someone is there.
    Occupied,
    /// Nobody is there.
    Empty,
}

/// When a part of the room shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct When {
    pub state: State,
    /// The places it looks at; none means the whole room.
    pub tiles: Vec<Tile>,
}

impl When {
    /// Whether it holds for `people`: the tile each one is on, and whether they talk.
    pub fn holds(&self, people: &[(Tile, bool)]) -> bool {
        let mut there = people
            .iter()
            .filter(|(tile, _)| self.tiles.is_empty() || self.tiles.contains(tile));
        match self.state {
            State::Talking => there.any(|&(_, talks)| talks),
            State::Quiet => !there.any(|&(_, talks)| talks),
            State::Occupied => there.next().is_some(),
            State::Empty => there.next().is_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_at_its_tiles_or_the_whole_room() {
        let (a, b) = (Tile { x: 1, y: 1 }, Tile { x: 2, y: 1 });
        let holds = |state, tiles: &[Tile], people: &[(Tile, bool)]| {
            let tiles = tiles.to_vec();
            When { state, tiles }.holds(people)
        };
        let people = [(a, false), (b, true)];
        assert!(holds(State::Talking, &[], &people));
        assert!(holds(State::Talking, &[a, b], &people));
        assert!(!holds(State::Talking, &[a], &people));
        assert!(holds(State::Quiet, &[a], &people));
        assert!(holds(State::Occupied, &[a], &people));
        assert!(!holds(State::Empty, &[], &people));
        assert!(holds(State::Empty, &[Tile { x: 3, y: 1 }], &people));
        assert!(holds(State::Quiet, &[], &[]) && holds(State::Empty, &[], &[]));
    }
}
