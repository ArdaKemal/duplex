use super::*;
use duplex_core::ChannelId;
use std::{
    collections::HashMap,
    sync::RwLock,
    time::{Duration, Instant},
};

pub(super) type TypingMap = Arc<RwLock<HashMap<(ChannelId, PeerId), Instant>>>;
const TYPING_TTL: Duration = Duration::from_secs(4);

/// Channel UUIDs are local. Match the case-insensitive project/channel
/// names used by storage so that all devices address the same indicator.
pub fn typing_topic(project: Option<&str>, channel: &str) -> ChannelId {
    let mut h = blake3::Hasher::new_derive_key("duplex/typing/channel/v1");
    let project = project.unwrap_or_default().to_ascii_lowercase();
    h.update(&(project.len() as u64).to_be_bytes());
    h.update(project.as_bytes());
    h.update(channel.to_ascii_lowercase().as_bytes());
    ChannelId(Uuid::from_bytes(
        h.finalize()
            .as_bytes()
            .first_chunk::<16>()
            .copied()
            .expect("hash is 32 bytes"),
    ))
}

impl Changes {
    pub fn typing(&self, channel: ChannelId) -> Vec<PeerId> {
        let now = Instant::now();
        self.typing
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(&(ch, peer), &at)| {
                (ch == channel && now.saturating_duration_since(at) < TYPING_TTL).then_some(peer)
            })
            .collect()
    }

    /// When the earliest currently-typing peer's indicator expires, so the UI
    /// can sleep until then instead of polling.
    pub fn typing_deadline(&self, channel: ChannelId) -> Option<Instant> {
        let now = Instant::now();
        self.typing
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|&(&(ch, _), &at)| {
                ch == channel && now.saturating_duration_since(at) < TYPING_TTL
            })
            .map(|(_, &at)| at + TYPING_TTL)
            .min()
    }

    pub async fn set_typing(&self, channel: ChannelId, active: bool) {
        let peers: Vec<Connection> = self
            .peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter_map(|list| list.last().cloned())
            .collect();
        let mut frame = [0u8; 18];
        frame[0] = channel::TYPING;
        frame[1..17].copy_from_slice(channel.0.as_bytes());
        frame[17] = u8::from(active);
        // Send concurrently so one stalled peer cannot delay the rest.
        let _ = crate::wire::join_all(
            peers
                .iter()
                .map(|connection| async move {
                    if let Ok(mut send) = connection.open_uni().await {
                        let _ = send.write_all(&frame).await;
                        let _ = send.finish();
                    }
                })
                .collect(),
        )
        .await;
    }

    pub(super) fn clear_typing(&self, peer: PeerId) {
        self.typing
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&(_, p), _| p != peer);
    }
}

impl Node {
    pub(super) async fn handle_typing_stream(&self, recv: &mut RecvStream, peer: PeerId) {
        let mut frame = [0u8; 17];
        if recv.read_exact(&mut frame).await.is_err() {
            return;
        }
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&frame[..16]);
        let channel = ChannelId(Uuid::from_bytes(bytes));
        let active = frame[16] != 0;
        self.apply_typing(peer, channel, active);
    }

    pub(super) fn apply_typing(&self, peer: PeerId, channel: ChannelId, active: bool) {
        // Refresh frames arrive every couple of seconds while a peer types;
        // only transitions change what the UI shows, so only they notify.
        let now = Instant::now();
        let changed = {
            let mut map = self
                .changes
                .typing
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if active {
                let fresh = map
                    .get(&(channel, peer))
                    .is_some_and(|&at| now.saturating_duration_since(at) < TYPING_TTL);
                map.insert((channel, peer), now);
                !fresh
            } else {
                map.remove(&(channel, peer)).is_some()
            }
        };
        if changed {
            (self.received)(Update::Presence);
        }
    }
}
