//! Screen share transport. Every encoded frame travels on a stream of its own, below
//! everything else in priority, to the peers who watch. This module only moves bytes: it
//! knows nothing about the codec, and who shares and watches is call control, see
//! [`VoiceControl::Share`] and [`VoiceControl::Watch`].
//!
//! The streams are bidirectional although nothing comes back. Peers take streams of one kind
//! in the order they were opened, so a frame waiting for its turn on a unidirectional one
//! would hold up the call controls, typing and edits opened after it.
//!
//! [`VoiceControl::Share`]: crate::VoiceControl::Share
//! [`VoiceControl::Watch`]: crate::VoiceControl::Watch
mod rate;
mod viewer;

use super::*;
use async_channel::Sender;
use bytes::Bytes;
use std::{
    collections::HashMap,
    sync::{
        Mutex, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

/// The largest encoded frame, enough for a keyframe of a busy 2160p screen.
const MAX_PAYLOAD: usize = 7 * 1024 * 1024;
/// What one peer can make us hold in frames that have not fully arrived.
const MAX_INCOMING: usize = 32 * 1024 * 1024;
/// A frame that takes longer than this is of no use to anyone.
const RECEIVE_TIMEOUT: Duration = Duration::from_secs(15);
/// Keyframes are big and go to everyone, so they are not asked for more often than this.
const KEYFRAME_INTERVAL: Duration = Duration::from_secs(2);
/// Frames a viewer's task has not looked at yet. It hardly ever has more than one.
const HANDOVER: usize = 4;

const VERSION: u8 = 1;
/// The tag, version, call, seq, keyframe flag and payload length.
const HEADER: usize = 1 + 1 + 16 + 4 + 1 + 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    call: [u8; 16],
    seq: u32,
    keyframe: bool,
    len: u32,
}

impl Header {
    fn encode(self) -> [u8; HEADER] {
        let mut out = [0; HEADER];
        out[0] = channel::SCREEN;
        out[1] = VERSION;
        out[2..18].copy_from_slice(&self.call);
        out[18..22].copy_from_slice(&self.seq.to_be_bytes());
        out[22] = u8::from(self.keyframe);
        out[23..].copy_from_slice(&self.len.to_be_bytes());
        out
    }

    /// Reads what follows the tag.
    fn decode(bytes: &[u8; HEADER - 1]) -> Result<Self> {
        let (&version, rest) = bytes.split_first().context("Empty header")?;
        ensure!(version == VERSION, "Unknown screen frame version");
        let (call, rest) = rest.split_first_chunk().context("Short header")?;
        let (seq, rest) = rest.split_first_chunk().context("Short header")?;
        let (&[flag], rest) = rest.split_first_chunk().context("Short header")?;
        let len = u32::from_be_bytes(rest.try_into()?);
        ensure!(flag <= 1, "Unknown screen frame kind");
        ensure!(
            (1..=MAX_PAYLOAD).contains(&(len as usize)),
            "Screen frame size out of bounds"
        );
        Ok(Self {
            call: *call,
            seq: u32::from_be_bytes(*seq),
            keyframe: flag == 1,
            len,
        })
    }
}

/// A frame of a peer's screen. Frames can arrive out of order or not at all.
#[derive(Clone, Debug)]
pub struct IncomingScreenFrame {
    pub peer: PeerId,
    pub call: [u8; 16],
    pub seq: u32,
    pub keyframe: bool,
    pub payload: Bytes,
}

/// What [`ScreenOut`] wants from the encoder. Called from background tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenOutEvent {
    /// Someone skipped frames because their connection was behind, and is ready again, or
    /// someone new still waits for their first one.
    NeedsKeyframe,
    /// Bits per second the slowest viewer can take; `None` when nobody is held back. While
    /// someone else can take more, it does not go below 1 Mbit/s, and whoever cannot keep up
    /// with that only sees a picture now and then.
    BitrateLimit(Option<u32>),
}

/// What the tasks of all viewers of a share have in common.
struct Share {
    on_event: Arc<dyn Fn(ScreenOutEvent) + Send + Sync>,
    pace: Mutex<Pace>,
}

#[derive(Default)]
struct Pace {
    limits: HashMap<PeerId, Option<u32>>,
    /// The limit the encoder knows.
    told: Option<u32>,
    asked: Option<Instant>,
}

impl Share {
    fn pace(&self) -> std::sync::MutexGuard<'_, Pace> {
        self.pace.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut HashMap<PeerId, Option<u32>>)) {
        let limit = {
            let mut pace = self.pace();
            change(&mut pace.limits);
            let limit = rate::combined(pace.limits.values().copied());
            if !rate::differs(pace.told, limit) {
                return;
            }
            pace.told = limit;
            limit
        };
        (self.on_event)(ScreenOutEvent::BitrateLimit(limit));
    }

    /// What `peer` can take now, unless they stopped watching meanwhile.
    fn limit(&self, peer: PeerId, limit: Option<u32>) {
        self.change(|limits| {
            if let Some(known) = limits.get_mut(&peer) {
                *known = limit;
            }
        });
    }

    fn ask_for_keyframe(&self, now: Instant) {
        {
            let mut pace = self.pace();
            let recent = |at: Instant| now.saturating_duration_since(at) < KEYFRAME_INTERVAL;
            if pace.asked.is_some_and(recent) {
                return;
            }
            pace.asked = Some(now);
        }
        (self.on_event)(ScreenOutEvent::NeedsKeyframe);
    }
}

/// Sends one share to its viewers.
pub struct ScreenOut {
    changes: Changes,
    call: [u8; 16],
    share: Arc<Share>,
    /// Each one's task ends when its sender is dropped.
    viewers: Mutex<HashMap<PeerId, Sender<viewer::Frame>>>,
}

impl ScreenOut {
    /// Someone new gets nothing until the next keyframe.
    pub fn set_viewers(&self, viewers: Vec<PeerId>) {
        let Some(node) = self.changes.governance.node() else {
            return;
        };
        {
            let mut current = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
            current.retain(|peer, _| viewers.contains(peer));
            for &peer in &viewers {
                current.entry(peer).or_insert_with(|| {
                    let (send, frames) = async_channel::bounded(HANDOVER);
                    node.runtime.spawn(Box::pin(viewer::run(
                        self.changes.clone(),
                        self.call,
                        peer,
                        self.share.clone(),
                        frames,
                    )));
                    send
                });
            }
        }
        self.share.change(|limits| {
            limits.retain(|peer, _| viewers.contains(peer));
            for peer in viewers {
                limits.entry(peer).or_default();
            }
        });
    }

    /// Hands a frame to every viewer who keeps up. Never blocks: a viewer who is behind
    /// skips to a later keyframe, without holding up anyone else.
    pub fn send(&self, seq: u32, keyframe: bool, data: Bytes) {
        let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        for viewer in viewers.values() {
            // A frame that does not fit leaves a gap in the seqs, which counts as behind.
            let _ = viewer.try_send(viewer::Frame {
                seq,
                keyframe,
                data: data.clone(),
            });
        }
    }
}

type FrameSink = Arc<dyn Fn(IncomingScreenFrame) + Send + Sync>;

#[derive(Default)]
pub(super) struct ScreenState {
    sink: RwLock<Option<FrameSink>>,
}

impl ScreenState {
    fn sink(&self) -> Option<FrameSink> {
        self.sink.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Changes {
    /// Starts sending a share into a call, to nobody at first.
    pub fn screen_out(
        &self,
        call: [u8; 16],
        on_event: Arc<dyn Fn(ScreenOutEvent) + Send + Sync>,
    ) -> ScreenOut {
        ScreenOut {
            changes: self.clone(),
            call,
            share: Arc::new(Share {
                on_event,
                pace: Mutex::default(),
            }),
            viewers: Mutex::default(),
        }
    }

    /// Registers or clears who gets incoming frames. Without anyone they are dropped.
    pub fn set_screen_frame_sink(
        &self,
        sink: Option<Arc<dyn Fn(IncomingScreenFrame) + Send + Sync>>,
    ) {
        *self.screen.sink.write().unwrap_or_else(|e| e.into_inner()) = sink;
    }

    /// Reads a frame whose tag was already read. `incoming` counts the bytes of all frames
    /// arriving from the same peer. Returning early refuses the rest of the frame.
    pub(super) async fn receive_screen(
        &self,
        peer: PeerId,
        recv: &mut RecvStream,
        incoming: &AtomicUsize,
    ) -> Result<()> {
        ensure!(self.screen.sink().is_some(), "Not watching");
        let work = async {
            let mut header = [0; HEADER - 1];
            recv.read_exact(&mut header).await?;
            let header = Header::decode(&header)?;
            let len = header.len as usize;
            let _held = Held::take(incoming, len)?;
            let mut payload = vec![0; len];
            recv.read_exact(&mut payload).await?;
            // Also tells the sender that all of it was read.
            ensure!(recv.read(&mut [0]).await?.is_none(), "Frame too long");
            if let Some(sink) = self.screen.sink() {
                sink(IncomingScreenFrame {
                    peer,
                    call: header.call,
                    seq: header.seq,
                    keyframe: header.keyframe,
                    payload: payload.into(),
                });
            }
            Ok(())
        };
        crate::wire::with_timeout(RECEIVE_TIMEOUT, "Screen frame timed out", work).await
    }
}

/// Bytes set aside for a frame while it arrives.
struct Held<'a>(&'a AtomicUsize, usize);

impl<'a> Held<'a> {
    fn take(held: &'a AtomicUsize, len: usize) -> Result<Self> {
        let before = held.fetch_add(len, Ordering::Relaxed);
        let taken = Self(held, len);
        ensure!(before + len <= MAX_INCOMING, "Too many frames at once");
        Ok(taken)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Header = Header {
        call: [7; 16],
        seq: u32::MAX,
        keyframe: true,
        len: 1234,
    };

    fn rest(header: [u8; HEADER]) -> [u8; HEADER - 1] {
        assert_eq!(header[0], channel::SCREEN);
        *header.last_chunk().unwrap()
    }

    #[test]
    fn headers_round_trip() {
        let delta = Header {
            keyframe: false,
            seq: 0,
            ..FRAME
        };
        for header in [FRAME, delta] {
            assert_eq!(Header::decode(&rest(header.encode())).unwrap(), header);
        }
    }

    #[test]
    fn malformed_headers_are_refused() {
        let with = |at: usize, value: u8| {
            let mut bytes = rest(FRAME.encode());
            bytes[at] = value;
            Header::decode(&bytes)
        };
        assert!(with(0, VERSION + 1).is_err(), "another version");
        assert!(with(21, 2).is_err(), "neither a keyframe nor not one");
        for len in [0, MAX_PAYLOAD as u32 + 1, u32::MAX] {
            let header = Header { len, ..FRAME };
            assert!(Header::decode(&rest(header.encode())).is_err(), "{len}");
        }
    }

    #[test]
    fn a_peer_cannot_make_us_hold_more_than_the_limit() {
        let held = AtomicUsize::new(0);
        let frames: Vec<_> = (0..MAX_INCOMING / MAX_PAYLOAD)
            .map(|_| Held::take(&held, MAX_PAYLOAD).unwrap())
            .collect();
        assert!(Held::take(&held, MAX_PAYLOAD).is_err());
        drop(frames);
        assert_eq!(held.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn keyframes_are_asked_for_once_in_a_while() {
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let share = Share {
            on_event: Arc::new(move |_| {
                count.fetch_add(1, Ordering::Relaxed);
            }),
            pace: Mutex::default(),
        };
        let start = Instant::now();
        for ms in [0, 100, 1900, 2000, 2100] {
            share.ask_for_keyframe(start + Duration::from_millis(ms));
        }
        assert_eq!(asked.load(Ordering::Relaxed), 2);
    }
}
