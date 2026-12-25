//! Voice channel transport. Audio frames travel as tagged QUIC datagrams
//! (loss means dropped, never retransmitted, and no stream can head-of-line
//! block them); call control travels on a reliable uni stream. The codec and
//! call UI live in the app crate; this module only moves bytes.
use super::*;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Mutex, RwLock},
};

const MAX_INBOX: usize = 256;
const MAX_CONTROL_FRAME: usize = 64 * 1024;

/// Channel UUIDs are local to each device's database. Derive a deterministic
/// 16-byte call identifier from the case-insensitive project and channel names
/// so all peers address the same voice room.
pub fn voice_call_id(project: Option<&str>, channel: &str) -> [u8; 16] {
    let mut h = blake3::Hasher::new_derive_key("duplex/voice/channel/v1");
    h.update(&[u8::from(project.is_some())]);
    let project = project.unwrap_or_default().to_ascii_lowercase();
    h.update(&(project.len() as u64).to_be_bytes());
    h.update(project.as_bytes());
    h.update(channel.to_ascii_lowercase().as_bytes());
    h.finalize()
        .as_bytes()
        .first_chunk::<16>()
        .copied()
        .expect("hash is 32 bytes")
}

/// Reliable, ordered call control, postcard-encoded on a uni stream.
/// `call` identifies the room. New variants go last: older peers fail to decode
/// them and drop the message instead of misreading it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum VoiceControl {
    Join {
        call: [u8; 16],
    },
    Leave {
        call: [u8; 16],
    },
    Mute {
        call: [u8; 16],
        on: bool,
    },
    Deafen {
        call: [u8; 16],
        on: bool,
    },
    /// Where the sender stands in the room, in floor tiles.
    Move {
        call: [u8; 16],
        x: u8,
        y: u8,
    },
    /// The room's background, shared by everyone. `at` is when it was picked, in
    /// milliseconds since the Unix epoch: the latest pick wins, on every peer.
    Background {
        call: [u8; 16],
        scene: u8,
        at: u64,
    },
    /// Whether voices in the room come from where people stand, shared like its background.
    /// Each listener works that out from the tiles they already know.
    Positional {
        call: [u8; 16],
        on: bool,
        at: u64,
    },
    /// Whether the sender shares their screen in the room.
    Share {
        call: [u8; 16],
        on: bool,
    },
    /// Whether the sender watches the screen the receiver shares: only then does it get the
    /// frames. Sent again to ask for a frame that needs none before it.
    Watch {
        call: [u8; 16],
        on: bool,
    },
}

/// One received call control event, attributed to the sending peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingVoiceControl {
    pub peer: PeerId,
    pub control: VoiceControl,
}

/// One received audio frame, attributed to the sending peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingVoiceFrame {
    pub peer: PeerId,
    pub call: [u8; 16],
    pub seq: u32,
    pub payload: Bytes,
}

type FrameSink = Arc<dyn Fn(IncomingVoiceFrame) + Send + Sync>;

#[derive(Default)]
pub(super) struct VoiceState {
    controls: Mutex<VecDeque<IncomingVoiceControl>>,
    frames: Mutex<VecDeque<IncomingVoiceFrame>>,
    frame_sink: RwLock<Option<FrameSink>>,
}

pub(super) type SharedVoice = Arc<VoiceState>;

impl Changes {
    /// Registers or clears a direct callback for incoming audio frames.
    /// When set, frames are dispatched without emitting `Update::Voice`.
    pub fn set_voice_frame_sink(
        &self,
        sink: Option<Arc<dyn Fn(IncomingVoiceFrame) + Send + Sync>>,
    ) {
        *self
            .voice
            .frame_sink
            .write()
            .unwrap_or_else(|e| e.into_inner()) = sink;
    }

    /// Routes an incoming audio frame to the registered sink, or buffers it in
    /// the fallback inbox if no sink is set. Returns `true` when buffered so
    /// the caller only emits `Update::Voice` on the fallback path.
    pub(super) fn push_voice_frame(
        &self,
        peer: PeerId,
        call: [u8; 16],
        seq: u32,
        payload: Bytes,
    ) -> bool {
        let frame = IncomingVoiceFrame {
            peer,
            call,
            seq,
            payload,
        };
        let sink = self
            .voice
            .frame_sink
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(sink) = sink {
            sink(frame);
            return false;
        }
        let mut frames = self.voice.frames.lock().unwrap_or_else(|e| e.into_inner());
        if frames.len() >= MAX_INBOX {
            frames.pop_front();
        }
        frames.push_back(frame);
        true
    }

    pub(super) fn push_voice_control(&self, peer: PeerId, control: VoiceControl) {
        let mut controls = self
            .voice
            .controls
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if controls.len() >= MAX_INBOX {
            controls.pop_front();
        }
        controls.push_back(IncomingVoiceControl { peer, control });
    }

    /// Drains received call control events, oldest first.
    pub fn take_voice_controls(&self) -> Vec<IncomingVoiceControl> {
        self.voice
            .controls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    /// Drains fallback-buffered audio frames, oldest first.
    pub fn take_voice_frames(&self) -> Vec<IncomingVoiceFrame> {
        self.voice
            .frames
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }

    /// True when the peer is connected and its transport accepts datagrams.
    pub fn voice_ready(&self, peer: PeerId) -> bool {
        self.connection(peer)
            .is_some_and(|c| c.max_datagram_size().is_some())
    }

    /// Returns all currently connected peers whose transport accepts datagrams.
    pub fn voice_ready_peers(&self) -> Vec<PeerId> {
        self.peers
            .connections
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(&peer, conns)| {
                conns
                    .last()
                    .is_some_and(|c| c.max_datagram_size().is_some())
                    .then_some(peer)
            })
            .collect()
    }

    /// Sends one call control event on a reliable uni stream.
    pub async fn send_voice_control(&self, peer: PeerId, control: &VoiceControl) -> Result<()> {
        let conn = self.connection(peer).context("Peer offline")?;
        channel::open_tagged(
            &conn,
            channel::VOICE,
            &postcard::to_allocvec(control)?,
            MAX_CONTROL_FRAME,
        )
        .await
    }

    /// Sends one unreliable, unordered audio frame. A lost frame is simply
    /// never delivered; `seq` orders the payload for the receiving codec.
    pub fn send_voice_frame(
        &self,
        peer: PeerId,
        call: [u8; 16],
        seq: u32,
        payload: &[u8],
    ) -> Result<()> {
        let conn = self.connection(peer).context("Peer offline")?;
        let max = conn.max_datagram_size().context("Datagrams unsupported")?;
        let mut datagram = Vec::with_capacity(21 + payload.len());
        datagram.push(channel::VOICE);
        datagram.extend_from_slice(&call);
        datagram.extend_from_slice(&seq.to_be_bytes());
        datagram.extend_from_slice(payload);
        ensure!(datagram.len() <= max, "Voice frame exceeds datagram size");
        Ok(conn.send_datagram(datagram.into())?)
    }
}

#[cfg(test)]
mod tests {
    use super::{VoiceControl, voice_call_id};

    #[test]
    fn voice_call_id_is_deterministic_and_case_insensitive() {
        assert_eq!(
            voice_call_id(None, "General"),
            voice_call_id(None, "general")
        );
        assert_eq!(
            voice_call_id(Some("Engine"), "Engine"),
            voice_call_id(Some("engine"), "ENGINE")
        );
        assert_ne!(
            voice_call_id(None, "General"),
            voice_call_id(Some("General"), "General")
        );
        assert_ne!(
            voice_call_id(Some("Alpha"), "chat"),
            voice_call_id(Some("Beta"), "chat")
        );
    }

    #[test]
    fn controls_round_trip_and_new_ones_append_to_the_wire_format() {
        let call = [7; 16];
        // Existing variants keep their tags, so older peers still read them.
        assert_eq!(
            postcard::to_allocvec(&VoiceControl::Join { call }).unwrap()[0],
            0
        );
        for (tag, control) in [
            (4, VoiceControl::Move { call, x: 3, y: 4 }),
            (
                5,
                VoiceControl::Background {
                    call,
                    scene: 1,
                    at: 1 << 41,
                },
            ),
            (
                6,
                VoiceControl::Positional {
                    call,
                    on: true,
                    at: 1 << 41,
                },
            ),
            (7, VoiceControl::Share { call, on: true }),
            (8, VoiceControl::Watch { call, on: true }),
        ] {
            let bytes = postcard::to_allocvec(&control).unwrap();
            assert_eq!(bytes[0], tag);
            assert_eq!(
                postcard::from_bytes::<VoiceControl>(&bytes).unwrap(),
                control
            );
        }
    }
}
