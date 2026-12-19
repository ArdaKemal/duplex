//! Voice channel transport. Audio frames travel as tagged QUIC datagrams
//! (loss means dropped, never retransmitted, and no stream can head-of-line
//! block them); call control travels on a reliable uni stream. The codec and
//! call UI live in the app crate; this module only moves bytes.
use super::*;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, sync::Mutex};

const MAX_INBOX: usize = 256;
const MAX_CONTROL_FRAME: usize = 64 * 1024;

/// Reliable, ordered call control, postcard-encoded on a uni stream.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum VoiceControl {
    Start { call: [u8; 16] },
    Mute { call: [u8; 16], on: bool },
    End { call: [u8; 16] },
}

/// One received audio frame or control event, attributed to the sending peer.
#[derive(Debug, Clone)]
pub struct IncomingVoice {
    pub peer: PeerId,
    pub message: VoiceMessage,
}

#[derive(Debug, Clone)]
pub enum VoiceMessage {
    Control(VoiceControl),
    Frame {
        call: [u8; 16],
        seq: u32,
        payload: Bytes,
    },
}

#[derive(Default)]
pub(super) struct VoiceState {
    inbox: Mutex<VecDeque<IncomingVoice>>,
}

pub(super) type SharedVoice = Arc<VoiceState>;

impl VoiceState {
    fn push(&self, incoming: IncomingVoice) {
        let mut inbox = self.inbox.lock().unwrap();
        if inbox.len() >= MAX_INBOX {
            inbox.pop_front();
        }
        inbox.push_back(incoming);
    }
}

impl Changes {
    pub(super) fn push_voice_frame(
        &self,
        peer: PeerId,
        call: [u8; 16],
        seq: u32,
        payload: Bytes,
    ) {
        self.voice.push(IncomingVoice {
            peer,
            message: VoiceMessage::Frame {
                call,
                seq,
                payload,
            },
        });
    }

    pub(super) fn push_voice_control(&self, peer: PeerId, control: VoiceControl) {
        self.voice.push(IncomingVoice {
            peer,
            message: VoiceMessage::Control(control),
        });
    }

    /// Drains received voice frames and control events, oldest first.
    pub fn take_voice(&self) -> Vec<IncomingVoice> {
        std::mem::take(&mut *self.voice.inbox.lock().unwrap())
            .into_iter()
            .collect()
    }

    /// True when the peer is connected and its transport accepts datagrams.
    pub fn voice_ready(&self, peer: PeerId) -> bool {
        self.connection(peer).is_some_and(|c| c.max_datagram_size().is_some())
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
