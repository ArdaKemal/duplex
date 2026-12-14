use super::*;
use duplex_core::ChannelId;
use std::{
    collections::HashMap,
    sync::RwLock,
    time::{Duration, Instant},
};

pub(super) type TypingMap = Arc<RwLock<HashMap<(ChannelId, PeerId), Instant>>>;
const TYPING_TTL: Duration = Duration::from_secs(4);

impl Changes {
    pub fn typing(&self, channel: ChannelId) -> Vec<PeerId> {
        let now = Instant::now();
        self.3
            .read()
            .unwrap()
            .iter()
            .filter_map(|(&(ch, peer), &at)| {
                (ch == channel && now.saturating_duration_since(at) < TYPING_TTL).then_some(peer)
            })
            .collect()
    }

    pub async fn set_typing(&self, channel: ChannelId, active: bool) {
        let peers: Vec<Connection> = self
            .1
            .read()
            .unwrap()
            .values()
            .filter_map(|list| list.last().cloned())
            .collect();
        let mut frame = [0u8; 18];
        frame[0] = live::TAG_TYPING;
        frame[1..17].copy_from_slice(channel.0.as_bytes());
        frame[17] = u8::from(active);
        for connection in peers {
            if let Ok(mut send) = connection.open_uni().await {
                let _ = send.write_all(&frame).await;
                let _ = send.finish();
            }
        }
    }

    pub(super) fn clear_typing(&self, peer: PeerId) {
        self.3.write().unwrap().retain(|&(_, p), _| p != peer);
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
        {
            let mut map = self.changes.3.write().unwrap();
            if active {
                map.insert((channel, peer), Instant::now());
            } else {
                map.remove(&(channel, peer));
            }
        }
        (self.received)(Update::Presence);
    }
}
