//! Which scene the voice room shows. The whole workspace shares it, because furniture
//! decides where people can stand: everyone keeps the latest pick they have heard of, saves
//! it, and tells each peer they meet.

use super::*;
use duplex_sync::VoiceControl;
use std::{collections::HashSet, path::PathBuf};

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

    fn parse(raw: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(raw).ok()?;
        Some(Self {
            at: value.get("at")?.as_u64()?,
            scene: value.get("scene")?.as_u64()?.try_into().ok()?,
        })
    }
}

#[derive(Default)]
pub struct Shared {
    pub current: Background,
    file: SavedFile,
    /// Peers that have heard the current pick.
    told: HashSet<PeerId>,
}

impl Shared {
    pub fn load(path: PathBuf) -> Self {
        let (file, raw) = SavedFile::open(path);
        Self {
            current: raw
                .and_then(|raw| Background::parse(&raw))
                .unwrap_or_default(),
            file,
            ..Self::default()
        }
    }

    fn save(&mut self, cx: &App) {
        let Background { at, scene } = self.current;
        let raw = serde_json::json!({ "scene": scene, "at": at });
        self.file.write(raw.to_string(), cx);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl View {
    /// Changes the room's background for everyone.
    pub(super) fn set_room_background(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let shared = &mut self.voice_room.background;
        if shared.current.kind() == kind {
            return;
        }
        shared.current = shared.current.pick(kind, now_ms());
        self.room_background_changed(cx);
    }

    /// Takes a pick heard from a peer if it is newer than ours.
    pub(crate) fn hear_room_background(&mut self, scene: u8, at: u64, cx: &mut Context<Self>) {
        let heard = Background { at, scene };
        let shared = &mut self.voice_room.background;
        if shared.current.yields_to(heard, now_ms()) {
            shared.current = heard;
            self.room_background_changed(cx);
        }
    }

    fn room_background_changed(&mut self, cx: &mut Context<Self>) {
        self.voice_room.hover = None;
        self.voice_room.background.told.clear();
        self.voice_room.background.save(cx);
        self.tell_room_background(cx);
        cx.notify();
    }

    /// Tells the current pick to every connected peer that has not heard it.
    pub(crate) fn tell_room_background(&mut self, cx: &mut Context<Self>) {
        let shared = &mut self.voice_room.background;
        if shared.current.at == 0 {
            return;
        }
        shared.told.retain(|&peer| self.changes.online(peer));
        let peers: Vec<PeerId> = self
            .changes
            .voice_ready_peers()
            .into_iter()
            .filter(|&peer| shared.told.insert(peer))
            .collect();
        if peers.is_empty() {
            return;
        }
        let Background { at, scene } = shared.current;
        crate::voice::broadcast_voice(
            self.changes.clone(),
            peers,
            vec![VoiceControl::Background {
                call: lounge().call,
                scene,
                at,
            }],
            cx.background_executor().clone(),
        );
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` attribute.
    use super::{Background, Kind};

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
        assert_eq!(
            Background::parse(r#"{"scene":1,"at":7}"#),
            Some(Background { at: 7, scene: 1 })
        );
        assert_eq!(Background::parse(r#"{"scene":900,"at":7}"#), None);
        assert_eq!(Background::parse("nope"), None);
    }
}
