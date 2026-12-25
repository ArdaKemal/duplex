//! Which scene each voice room shows. The whole workspace shares it, because furniture
//! decides where people can stand: everyone keeps the latest pick they have heard of, saves
//! it, and tells each peer they meet.

use super::*;
use duplex_sync::VoiceControl;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

/// A pick from further ahead than this comes from a broken clock and would otherwise beat
/// every later one.
const MAX_CLOCK_SKEW_MS: u64 = 24 * 60 * 60 * 1000;

/// A picked scene. Ordered by time, then by scene so equal times settle the same way
/// everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Background {
    /// When it was picked; zero until someone does.
    at: u64,
    /// Kept as sent: a newer build may know scenes this one does not.
    scene: u8,
}

impl Background {
    pub fn kind(self) -> Kind {
        Kind::from_id(self.scene).unwrap_or(Kind::Lounge)
    }

    /// Picks a scene now, always later than the pick it replaces.
    fn pick(self, kind: Kind, now: u64) -> Self {
        Self {
            at: now.max(self.at.saturating_add(1)),
            scene: kind.id(),
        }
    }

    /// Whether a pick heard from a peer replaces this one.
    fn yields_to(self, other: Self, now: u64) -> bool {
        other > self && other.at <= now.saturating_add(MAX_CLOCK_SKEW_MS)
    }

    fn parse(value: &serde_json::Value) -> Option<Self> {
        Some(Self {
            at: value.get("at")?.as_u64()?,
            scene: value.get("scene")?.as_u64()?.try_into().ok()?,
        })
    }
}

type Picks = HashMap<[u8; 16], Background>;

/// Reads the picks of all rooms. Before there were several, the file held just the Lounge's.
fn parse(raw: &str) -> Picks {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Picks::new();
    };
    if let Some(pick) = Background::parse(&value) {
        return Picks::from([(call_of(duplex_chat::lounge()), pick)]);
    }
    let rooms = value.as_object().into_iter().flatten();
    rooms
        .filter_map(|(room, pick)| {
            let room = Uuid::parse_str(room).ok()?;
            Some((room.into_bytes(), Background::parse(pick)?))
        })
        .collect()
}

fn format(picks: &Picks) -> String {
    let rooms = picks.iter().map(|(&call, pick)| {
        let Background { at, scene } = pick;
        let room = Uuid::from_bytes(call).to_string();
        (room, serde_json::json!({ "scene": scene, "at": at }))
    });
    serde_json::Value::Object(rooms.collect()).to_string()
}

#[derive(Default)]
pub struct Shared {
    /// The latest pick for each room that ever had one.
    picks: Picks,
    file: SavedFile,
    /// Peers that have heard a room's current pick.
    told: HashSet<(PeerId, [u8; 16])>,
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

    pub fn current(&self, call: [u8; 16]) -> Background {
        self.picks.get(&call).copied().unwrap_or_default()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl View {
    /// Changes a room's background for everyone.
    pub(super) fn set_room_background(
        &mut self,
        call: [u8; 16],
        kind: Kind,
        cx: &mut Context<Self>,
    ) {
        let current = self.voice_room.background.current(call);
        if current.kind() != kind {
            self.room_background_changed(call, current.pick(kind, now_ms()), cx);
        }
    }

    /// Takes a pick heard from a peer if it is newer than ours. The room itself may still be
    /// on its way.
    pub(crate) fn hear_room_background(
        &mut self,
        call: [u8; 16],
        scene: u8,
        at: u64,
        cx: &mut Context<Self>,
    ) {
        let heard = Background { at, scene };
        let current = self.voice_room.background.current(call);
        if current.yields_to(heard, now_ms()) {
            self.room_background_changed(call, heard, cx);
        }
    }

    fn room_background_changed(
        &mut self,
        call: [u8; 16],
        pick: Background,
        cx: &mut Context<Self>,
    ) {
        self.voice_room.hover = None;
        let shared = &mut self.voice_room.background;
        shared.picks.insert(call, pick);
        shared.told.retain(|&(_, told)| told != call);
        shared.file.write(format(&shared.picks), cx);
        self.tell_room_backgrounds(cx);
        cx.notify();
    }

    /// Tells the current picks to every connected peer that has not heard them.
    pub(crate) fn tell_room_backgrounds(&mut self, cx: &mut Context<Self>) {
        let shared = &mut self.voice_room.background;
        shared.told.retain(|&(peer, _)| self.changes.online(peer));
        let ready = self.changes.voice_ready_peers();
        for room in &self.voice_rooms {
            let call = call_of(room.id);
            let Some(&Background { at, scene }) = shared.picks.get(&call) else {
                continue;
            };
            let peers = ready.iter().copied();
            crate::voice::broadcast_voice(
                self.changes.clone(),
                peers.filter(|&peer| shared.told.insert((peer, call))).collect(),
                vec![VoiceControl::Background { call, scene, at }],
                cx.background_executor().clone(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` attribute.
    use super::{Background, Kind, Picks, call_of, format, parse};

    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn the_latest_pick_wins_in_any_order() {
        let first = Background::default().pick(Kind::Campfire, NOW);
        let second = first.pick(Kind::Lounge, NOW + 5);
        assert!(first.yields_to(second, NOW));
        assert!(!second.yields_to(first, NOW));
        assert!(!second.yields_to(second, NOW));
        // Picked in the same millisecond on two devices: both settle on the same one.
        let (a, b) = (
            Background { at: NOW, scene: 0 },
            Background { at: NOW, scene: 1 },
        );
        assert!(a.yields_to(b, NOW) && !b.yields_to(a, NOW));
    }

    #[test]
    fn clocks_running_behind_or_far_ahead() {
        // Your pick replaces what you see even if a peer's clock is ahead of yours.
        let ahead = Background { at: NOW, scene: 1 };
        assert!(ahead < ahead.pick(Kind::Lounge, NOW - 60_000));
        let broken = Background {
            at: u64::MAX,
            scene: 1,
        };
        assert!(!Background::default().yields_to(broken, NOW));
    }

    #[test]
    fn unknown_scenes_and_bad_files_fall_back() {
        assert_eq!(Background { at: 1, scene: 200 }.kind(), Kind::Lounge);
        assert!(parse("nope").is_empty());
        assert!(parse(r#"{"scene":900,"at":7}"#).is_empty());
    }

    #[test]
    fn every_room_keeps_its_own_pick() {
        let lounge = call_of(duplex_chat::lounge());
        let pick = Background { at: 7, scene: 1 };
        // From when there was only the Lounge.
        assert_eq!(parse(r#"{"scene":1,"at":7}"#), Picks::from([(lounge, pick)]));
        let picks = Picks::from([(lounge, Background { at: 9, scene: 0 }), ([3; 16], pick)]);
        assert_eq!(parse(&format(&picks)), picks);
    }
}
