//! What everyone in a voice room shares about it: the scene it shows, because furniture
//! decides where people can stand, and whether voices come from where people stand. Everyone
//! keeps the latest pick they have heard of, saves it, and tells each peer they meet.

use super::*;
use crate::voice::Voice;
use duplex_sync::VoiceControl;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

/// A pick from further ahead than this comes from a broken clock and would otherwise beat
/// every later one.
const MAX_CLOCK_SKEW_MS: u64 = 24 * 60 * 60 * 1000;

/// What there is to pick for a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Choice {
    Background,
    Positional,
}

impl Choice {
    const ALL: [Self; 2] = [Self::Background, Self::Positional];

    /// Where the saved file keeps the value and its time. The background had the file to
    /// itself at first.
    fn keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Background => ("scene", "at"),
            Self::Positional => ("positional", "positional_at"),
        }
    }
}

/// Something picked for a room. Ordered by time, then by value so equal times settle the
/// same way everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pick {
    /// When it was picked; zero until someone does.
    at: u64,
    /// A scene, or whether something is on. Kept as sent: a newer build may know scenes this
    /// one does not.
    value: u8,
}

impl Pick {
    /// Picks something now, always later than the pick it replaces.
    fn next(self, value: u8, now: u64) -> Self {
        Self {
            at: now.max(self.at.saturating_add(1)),
            value,
        }
    }

    /// Whether a pick heard from a peer replaces this one.
    fn yields_to(self, other: Self, now: u64) -> bool {
        other > self && other.at <= now.saturating_add(MAX_CLOCK_SKEW_MS)
    }

    fn control(self, call: [u8; 16], choice: Choice) -> VoiceControl {
        let Self { at, value } = self;
        match choice {
            Choice::Background => VoiceControl::Background {
                call,
                scene: value,
                at,
            },
            Choice::Positional => VoiceControl::Positional {
                call,
                on: value != 0,
                at,
            },
        }
    }
}

type Picks = HashMap<([u8; 16], Choice), Pick>;

fn parse_room(
    call: [u8; 16],
    room: &serde_json::Value,
) -> impl Iterator<Item = (([u8; 16], Choice), Pick)> {
    Choice::ALL.into_iter().filter_map(move |choice| {
        let (value, at) = choice.keys();
        let pick = Pick {
            at: room.get(at)?.as_u64()?,
            value: room.get(value)?.as_u64()?.try_into().ok()?,
        };
        Some(((call, choice), pick))
    })
}

/// Reads the picks of all rooms. Before there were several, the file held just the Lounge's.
fn parse(raw: &str) -> Picks {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Picks::new();
    };
    let lounge = parse_room(call_of(duplex_chat::lounge()), &value);
    let rooms = value.as_object().into_iter().flatten();
    rooms
        .filter_map(|(room, picks)| {
            let room = Uuid::parse_str(room).ok()?;
            Some(parse_room(room.into_bytes(), picks))
        })
        .flatten()
        .chain(lounge)
        .collect()
}

fn format(picks: &Picks) -> String {
    let mut rooms = serde_json::Map::new();
    for (&(call, choice), pick) in picks {
        let (value, at) = choice.keys();
        let room = &mut rooms
            .entry(Uuid::from_bytes(call).to_string())
            .or_insert_with(|| serde_json::json!({}));
        room[value] = pick.value.into();
        room[at] = pick.at.into();
    }
    serde_json::Value::Object(rooms).to_string()
}

#[derive(Default)]
pub struct Shared {
    /// The latest picks for each room that ever had one.
    picks: Picks,
    file: SavedFile,
    /// Peers that have heard a room's current pick.
    told: HashSet<(PeerId, [u8; 16], Choice)>,
}

impl Shared {
    pub fn load(path: PathBuf) -> Self {
        let (file, raw) = SavedFile::open(path);
        Self {
            picks: raw.map(|raw| parse(&raw)).unwrap_or_default(),
            file,
            ..Self::default()
        }
    }

    fn current(&self, call: [u8; 16], choice: Choice) -> Pick {
        self.picks.get(&(call, choice)).copied().unwrap_or_default()
    }

    pub fn background(&self, call: [u8; 16]) -> Kind {
        Kind::from_id(self.current(call, Choice::Background).value).unwrap_or(Kind::Lounge)
    }

    /// Whether voices come from where people stand. Off until someone turns it on.
    pub fn positional(&self, call: [u8; 16]) -> bool {
        self.current(call, Choice::Positional).value != 0
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Voice {
    /// Changes a room's background for everyone.
    pub(crate) fn set_room_background(
        &mut self,
        call: [u8; 16],
        kind: Kind,
        cx: &mut Context<Self>,
    ) {
        if self.shared.background(call) != kind {
            self.pick_for_room(call, Choice::Background, kind.id(), cx);
        }
    }

    /// Turns positional audio in a room on or off for everyone.
    pub(crate) fn toggle_room_positional(&mut self, call: [u8; 16], cx: &mut Context<Self>) {
        let on = !self.shared.positional(call);
        self.pick_for_room(call, Choice::Positional, on.into(), cx);
    }

    fn pick_for_room(&mut self, call: [u8; 16], choice: Choice, value: u8, cx: &mut Context<Self>) {
        let pick = self.shared.current(call, choice);
        self.room_pick_changed(call, choice, pick.next(value, now_ms()), cx);
    }

    /// Takes a pick heard from a peer if it is newer than ours. The room itself may still be
    /// on its way.
    pub(crate) fn hear_room_pick(
        &mut self,
        call: [u8; 16],
        choice: Choice,
        value: u8,
        at: u64,
        cx: &mut Context<Self>,
    ) {
        let heard = Pick { at, value };
        if self
            .shared
            .current(call, choice)
            .yields_to(heard, now_ms())
        {
            self.room_pick_changed(call, choice, heard, cx);
        }
    }

    fn room_pick_changed(
        &mut self,
        call: [u8; 16],
        choice: Choice,
        pick: Pick,
        cx: &mut Context<Self>,
    ) {
        let shared = &mut self.shared;
        shared.picks.insert((call, choice), pick);
        shared
            .told
            .retain(|&(_, told, what)| (told, what) != (call, choice));
        shared.file.write(format(&shared.picks), cx);
        self.tell_room_picks(cx);
        // Other furniture can put people elsewhere, and there may be a screen to present at.
        self.apply_person_volumes(cx);
        if choice == Choice::Background && self.is_in_call(call) {
            self.go_on_stage(cx);
        }
        cx.notify();
    }

    /// Tells the current picks to every connected peer that has not heard them.
    pub(crate) fn tell_room_picks(&mut self, cx: &mut Context<Self>) {
        let shared = &mut self.shared;
        shared.told.retain(|&(peer, ..)| self.changes.online(peer));
        let ready = self.changes.voice_ready_peers();
        for room in &self.listed {
            let call = call_of(room.id);
            for choice in Choice::ALL {
                let Some(pick) = shared.picks.get(&(call, choice)) else {
                    continue;
                };
                let peers = ready.iter().copied();
                crate::voice::broadcast_voice(
                    self.changes.clone(),
                    peers
                        .filter(|&peer| shared.told.insert((peer, call, choice)))
                        .collect(),
                    vec![pick.control(call, choice)],
                    cx.background_executor().clone(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` attribute.
    use super::{Choice, Kind, Pick, Picks, Shared, call_of, format, parse};

    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn the_latest_pick_wins_in_any_order() {
        let first = Pick::default().next(1, NOW);
        let second = first.next(0, NOW + 5);
        assert!(first.yields_to(second, NOW));
        assert!(!second.yields_to(first, NOW));
        assert!(!second.yields_to(second, NOW));
        // Picked in the same millisecond on two devices: both settle on the same one.
        let (a, b) = (Pick { at: NOW, value: 0 }, Pick { at: NOW, value: 1 });
        assert!(a.yields_to(b, NOW) && !b.yields_to(a, NOW));
    }

    #[test]
    fn clocks_running_behind_or_far_ahead() {
        // Your pick replaces what you see even if a peer's clock is ahead of yours.
        let ahead = Pick { at: NOW, value: 1 };
        assert!(ahead < ahead.next(0, NOW - 60_000));
        let broken = Pick {
            at: u64::MAX,
            value: 1,
        };
        assert!(!Pick::default().yields_to(broken, NOW));
    }

    #[test]
    fn unknown_scenes_and_bad_files_fall_back() {
        let newer = Shared {
            picks: Picks::from([(([3; 16], Choice::Background), Pick { at: 1, value: 200 })]),
            ..Shared::default()
        };
        assert_eq!(newer.background([3; 16]), Kind::Lounge);
        assert!(!newer.positional([3; 16]));
        assert!(parse("nope").is_empty());
        assert!(parse(r#"{"scene":900,"at":7}"#).is_empty());
    }

    #[test]
    fn every_room_keeps_its_own_picks() {
        let lounge = (call_of(duplex_chat::lounge()), Choice::Background);
        let pick = Pick { at: 7, value: 1 };
        // From when there was only the Lounge.
        assert_eq!(
            parse(r#"{"scene":1,"at":7}"#),
            Picks::from([(lounge, pick)])
        );
        // From when there was only the background.
        let room = r#"{"03030303-0303-0303-0303-030303030303":{"scene":1,"at":7}}"#;
        let studio = ([3; 16], Choice::Background);
        assert_eq!(parse(room), Picks::from([(studio, pick)]));
        let picks = Picks::from([
            (lounge, Pick { at: 9, value: 0 }),
            (studio, pick),
            (([3; 16], Choice::Positional), Pick { at: 8, value: 1 }),
            (([4; 16], Choice::Positional), pick),
        ]);
        assert_eq!(parse(&format(&picks)), picks);
    }
}
