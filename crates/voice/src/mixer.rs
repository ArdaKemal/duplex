use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;
use bytes::Bytes;
use duplex_core::PeerId;

use crate::codec::{AudioDecoder, OpusDecoder};
use crate::jitter::{DEFAULT_TARGET_DELAY_FRAMES, JitterBuffer, JitterPop};
use crate::resample::FRAME_SAMPLES;
use crate::spatial::Ears;

/// Default RMS threshold for considering a stream to be actively speaking.
pub const DEFAULT_SPEAKING_THRESHOLD: f32 = 0.015;

/// Number of silent 20 ms ticks (240 ms) to keep speaking indicator active after speech stops.
pub const SPEAKING_HOLD_TICKS: u32 = 12;

/// Default idle timeout after which silent peers are removed from the mixer.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Loudest a person can get in one ear: turned up to 200%, and all of it on that side.
pub const MAX_EAR_GAIN: f32 = 2.0 * std::f32::consts::SQRT_2;

/// Factory returning a fresh per-peer [`AudioDecoder`].
pub type DecoderFactory = Box<dyn Fn() -> Result<Box<dyn AudioDecoder>> + Send>;

/// Computes the root-mean-square amplitude of a PCM slice.
#[inline]
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

/// C1-smooth soft limiter: linear within `[-0.7, 0.7]`, smoothly saturating
/// toward `[-1.0, 1.0]` for louder summed signals.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.7;
    const HEADROOM: f32 = 1.0 - KNEE;
    let abs = x.abs();
    if abs <= KNEE {
        x
    } else {
        let shaped = KNEE + HEADROOM * ((abs - KNEE) / HEADROOM).tanh();
        shaped.copysign(x).clamp(-1.0, 1.0)
    }
}

struct PeerStream {
    decoder: Box<dyn AudioDecoder>,
    jitter: JitterBuffer,
    muted: bool,
    /// Gain the last frame ended on, so changes fade in instead of clicking.
    gain: Ears,
    speaking: bool,
    hold_ticks: u32,
    level: f32,
    last_packet_at: Instant,
}

/// Multi-peer audio mixer owning per-peer jitter buffers and decoders.
pub struct Mixer {
    streams: HashMap<PeerId, PeerStream>,
    muted_peers: HashSet<PeerId>,
    /// How loud the listener hears each peer; anyone missing plays as sent.
    gains: HashMap<PeerId, Ears>,
    target_delay_frames: usize,
    speaking_threshold: f32,
    idle_timeout: Duration,
    scratch: Vec<f32>,
    decoder_factory: DecoderFactory,
}

impl Mixer {
    pub fn new(target_delay_frames: usize) -> Self {
        Self::with_decoder_factory(
            target_delay_frames,
            Box::new(|| Ok(Box::new(OpusDecoder::new()?))),
        )
    }

    pub fn with_decoder_factory(
        target_delay_frames: usize,
        decoder_factory: DecoderFactory,
    ) -> Self {
        Self {
            streams: HashMap::new(),
            muted_peers: HashSet::new(),
            gains: HashMap::new(),
            target_delay_frames,
            speaking_threshold: DEFAULT_SPEAKING_THRESHOLD,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            scratch: vec![0.0; FRAME_SAMPLES],
            decoder_factory,
        }
    }

    pub fn set_speaking_threshold(&mut self, threshold: f32) {
        self.speaking_threshold = threshold.max(0.0);
    }

    pub fn set_idle_timeout(&mut self, timeout: Duration) {
        self.idle_timeout = timeout;
    }

    pub fn peer_count(&self) -> usize {
        self.streams.len()
    }

    pub fn push_frame(&mut self, peer: PeerId, seq: u32, payload: Bytes) -> Result<()> {
        let now = Instant::now();
        if let Some(stream) = self.streams.get_mut(&peer) {
            stream.last_packet_at = now;
            stream.jitter.push(seq, payload);
            return Ok(());
        }

        let decoder = (self.decoder_factory)()?;
        let mut jitter = JitterBuffer::new(self.target_delay_frames);
        jitter.push(seq, payload);
        let muted = self.muted_peers.contains(&peer);
        let gain = self.peer_gain(peer);
        self.streams.insert(
            peer,
            PeerStream {
                decoder,
                jitter,
                muted,
                gain,
                speaking: false,
                hold_ticks: 0,
                level: 0.0,
                last_packet_at: now,
            },
        );
        Ok(())
    }

    /// Removes a peer stream. Returns `Some(was_speaking)` if the peer existed.
    pub fn remove_peer(&mut self, peer: PeerId) -> Option<bool> {
        self.muted_peers.remove(&peer);
        self.streams.remove(&peer).map(|stream| stream.speaking)
    }

    pub fn set_peer_muted(&mut self, peer: PeerId, muted: bool) {
        if muted {
            self.muted_peers.insert(peer);
        } else {
            self.muted_peers.remove(&peer);
        }
        if let Some(stream) = self.streams.get_mut(&peer) {
            stream.muted = muted;
            if muted {
                stream.level = 0.0;
            }
        }
    }

    /// Sets how loud a peer plays in each of this listener's ears, from `0.0` to
    /// [`MAX_EAR_GAIN`]. It changes neither [`Self::is_speaking`] nor [`Self::peer_level`],
    /// and outlives the peer's stream, so someone who reconnects is as loud as before.
    pub fn set_peer_gain(&mut self, peer: PeerId, gain: Ears) {
        if gain.iter().all(|g| g.is_finite()) {
            let gain = gain.map(|g| g.clamp(0.0, MAX_EAR_GAIN));
            self.gains.insert(peer, gain);
        }
    }

    pub fn peer_gain(&self, peer: PeerId) -> Ears {
        self.gains.get(&peer).copied().unwrap_or([1.0; 2])
    }

    pub fn is_peer_muted(&self, peer: PeerId) -> bool {
        self.muted_peers.contains(&peer)
    }

    pub fn peer_level(&self, peer: PeerId) -> f32 {
        self.streams.get(&peer).map_or(0.0, |s| s.level)
    }

    pub fn is_speaking(&self, peer: PeerId) -> bool {
        self.streams.get(&peer).is_some_and(|s| s.speaking)
    }

    /// Removes peers that have not sent any packet within `idle_timeout`.
    /// Any peer that was marked speaking emits `(peer, false)` into `speaking_changes`.
    pub fn cleanup_idle(
        &mut self,
        now: Instant,
        speaking_changes: &mut Vec<(PeerId, bool)>,
    ) -> usize {
        let timeout = self.idle_timeout;
        let mut removed = 0;
        self.streams.retain(|&peer, stream| {
            let expired = now.saturating_duration_since(stream.last_packet_at) >= timeout;
            if expired {
                if stream.speaking {
                    speaking_changes.push((peer, false));
                }
                removed += 1;
                false
            } else {
                true
            }
        });
        removed
    }

    /// Advances all peers by one 20 ms frame, mixes unmuted audio into `out` for the left
    /// and the right ear, applies soft clipping to `[-1.0, 1.0]`, and appends any
    /// speaking-state transitions to `speaking_changes`.
    pub fn mix_frame(
        &mut self,
        out: &mut [[f32; FRAME_SAMPLES]; 2],
        speaking_changes: &mut Vec<(PeerId, bool)>,
    ) {
        for ear in out.iter_mut() {
            ear.fill(0.0);
        }
        let frames = FRAME_SAMPLES;
        let threshold = self.speaking_threshold;

        for (&peer, stream) in &mut self.streams {
            let decoded_len = match stream.jitter.pop() {
                JitterPop::Packet(packet) => {
                    stream
                        .decoder
                        .decode(&packet, &mut self.scratch[..frames])
                        .unwrap_or(0)
                }
                JitterPop::Missing => {
                    let result = if let Some(next_pkt) = stream.jitter.peek_next() {
                        stream
                            .decoder
                            .decode_fec(next_pkt, &mut self.scratch[..frames])
                    } else {
                        stream.decoder.decode_plc(&mut self.scratch[..frames])
                    };
                    result.unwrap_or(0)
                }
                JitterPop::Empty => 0,
            };

            let level = if decoded_len > 0 && !stream.muted {
                rms(&self.scratch[..decoded_len])
            } else {
                0.0
            };
            stream.level = level;

            let was_speaking = stream.speaking;
            if level >= threshold {
                stream.speaking = true;
                stream.hold_ticks = SPEAKING_HOLD_TICKS;
            } else if stream.hold_ticks > 0 {
                stream.hold_ticks -= 1;
            } else {
                stream.speaking = false;
            }

            if stream.speaking != was_speaking {
                speaking_changes.push((peer, stream.speaking));
            }

            let from = stream.gain;
            let to = self.gains.get(&peer).copied().unwrap_or([1.0; 2]);
            stream.gain = to;
            if !stream.muted && decoded_len > 0 {
                let n = decoded_len.min(frames);
                for ((out, from), to) in out.iter_mut().zip(from).zip(to) {
                    let step = (to - from) / n as f32;
                    for (i, (dst, &src)) in out.iter_mut().zip(&self.scratch[..n]).enumerate() {
                        *dst += src * (from + step * (i + 1) as f32);
                    }
                }
            }
        }

        for sample in out.as_flattened_mut() {
            *sample = soft_clip(*sample);
        }
    }
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new(DEFAULT_TARGET_DELAY_FRAMES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ConstDecoder;

    impl AudioDecoder for ConstDecoder {
        fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize> {
            let value = if packet.is_empty() {
                0.0
            } else {
                let mut bytes = [0u8; 4];
                bytes.copy_from_slice(&packet[..4]);
                f32::from_le_bytes(bytes)
            };
            out.fill(value);
            Ok(out.len())
        }

        fn decode_plc(&mut self, out: &mut [f32]) -> Result<usize> {
            out.fill(0.0);
            Ok(out.len())
        }
    }

    fn const_packet(v: f32) -> Bytes {
        Bytes::copy_from_slice(&v.to_le_bytes())
    }

    fn test_mixer() -> Mixer {
        Mixer::with_decoder_factory(1, Box::new(|| Ok(Box::new(ConstDecoder))))
    }

    #[test]
    fn mixes_two_peers_and_tracks_speaking() {
        let mut mixer = test_mixer();
        let p1 = PeerId::generate();
        let p2 = PeerId::generate();

        mixer.push_frame(p1, 0, const_packet(0.25)).unwrap();
        mixer.push_frame(p2, 0, const_packet(0.30)).unwrap();

        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        let mut changes = Vec::new();
        mixer.mix_frame(&mut out, &mut changes);

        for &s in out.as_flattened() {
            assert!((s - 0.55).abs() < 1e-5, "expected 0.55, got {s}");
        }
        assert_eq!(changes.len(), 2);
        assert!(mixer.is_speaking(p1));
        assert!(mixer.is_speaking(p2));
    }

    #[test]
    fn soft_clipping_bounds_sum_within_unit_range() {
        let mut mixer = test_mixer();
        let p1 = PeerId::generate();
        let p2 = PeerId::generate();

        mixer.push_frame(p1, 0, const_packet(0.9)).unwrap();
        mixer.push_frame(p2, 0, const_packet(0.9)).unwrap();

        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        let mut changes = Vec::new();
        mixer.mix_frame(&mut out, &mut changes);

        for &s in out.as_flattened() {
            assert!((-1.0..=1.0).contains(&s), "sample out of bounds: {s}");
            assert!(s > 0.9, "expected clipped peak near 1.0, got {s}");
        }

        assert_eq!(soft_clip(f32::NAN), 0.0);
        assert_eq!(soft_clip(f32::INFINITY), 0.0);
        assert_eq!(soft_clip(-100.0), -1.0);
        assert_eq!(soft_clip(100.0), 1.0);
    }

    #[test]
    fn peer_mute_and_removal() {
        let mut mixer = test_mixer();
        let p1 = PeerId::generate();
        let p2 = PeerId::generate();

        mixer.push_frame(p1, 0, const_packet(0.2)).unwrap();
        mixer.push_frame(p2, 0, const_packet(0.3)).unwrap();
        mixer.set_peer_muted(p1, true);

        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        let mut changes = Vec::new();
        mixer.mix_frame(&mut out, &mut changes);

        for &s in out.as_flattened() {
            assert!((s - 0.3).abs() < 1e-5, "muted peer should be excluded, got {s}");
        }

        assert_eq!(mixer.remove_peer(p2), Some(true));
        assert_eq!(mixer.remove_peer(p2), None);
        assert_eq!(mixer.peer_count(), 1);
    }

    #[test]
    fn peer_gain_scales_one_peer_and_outlives_the_stream() {
        let mut mixer = test_mixer();
        let (loud, quiet) = (PeerId::generate(), PeerId::generate());
        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        let mut changes = Vec::new();
        let mut play = |mixer: &mut Mixer, seq: u32| {
            mixer.push_frame(loud, seq, const_packet(0.2)).unwrap();
            mixer.push_frame(quiet, seq, const_packet(0.2)).unwrap();
            mixer.mix_frame(&mut out, &mut changes);
            // Alike in both ears, as the gains are here.
            assert_eq!(out[0], out[1]);
            (out[0][0], out[0][FRAME_SAMPLES - 1])
        };
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;

        // Set before the first packet: right from the start, with no fade.
        mixer.set_peer_gain(quiet, [0.5; 2]);
        let (first, last) = play(&mut mixer, 0);
        assert!(near(first, 0.3) && near(last, 0.3), "{first} {last}");

        // A change fades over one frame, then holds.
        mixer.set_peer_gain(quiet, [0.0; 2]);
        let (first, last) = play(&mut mixer, 1);
        assert!(near(first, 0.3) && near(last, 0.2), "{first} {last}");
        let (first, last) = play(&mut mixer, 2);
        assert!(near(first, 0.2) && near(last, 0.2), "{first} {last}");
        // Turned all the way down, they still show as talking.
        assert!(mixer.is_speaking(quiet));

        mixer.remove_peer(quiet);
        let (first, _) = play(&mut mixer, 3);
        assert!(near(first, 0.2), "{first}");

        mixer.set_peer_gain(quiet, [99.0; 2]);
        assert_eq!(mixer.peer_gain(quiet), [MAX_EAR_GAIN; 2]);
        mixer.set_peer_gain(quiet, [0.5, f32::NAN]);
        assert_eq!(mixer.peer_gain(quiet), [MAX_EAR_GAIN; 2]);
    }

    #[test]
    fn each_ear_hears_its_own_side() {
        let mut mixer = test_mixer();
        let (left, right) = (PeerId::generate(), PeerId::generate());
        mixer.set_peer_gain(left, [1.0, 0.25]);
        mixer.set_peer_gain(right, [0.0, 0.5]);
        mixer.push_frame(left, 0, const_packet(0.2)).unwrap();
        mixer.push_frame(right, 0, const_packet(0.4)).unwrap();
        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        mixer.mix_frame(&mut out, &mut Vec::new());
        for (ear, expected) in out.iter().zip([0.2, 0.25]) {
            assert!(ear.iter().all(|s| (s - expected).abs() < 1e-5), "{}", ear[0]);
        }
    }

    #[test]
    fn cleanup_idle_removes_expired_peers() {
        let mut mixer = test_mixer();
        mixer.set_idle_timeout(Duration::from_millis(10));
        let p1 = PeerId::generate();
        mixer.push_frame(p1, 0, const_packet(0.2)).unwrap();

        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        let mut changes = Vec::new();
        mixer.mix_frame(&mut out, &mut changes);
        changes.clear();

        let future = Instant::now() + Duration::from_secs(1);
        let removed = mixer.cleanup_idle(future, &mut changes);
        assert_eq!(removed, 1);
        assert_eq!(mixer.peer_count(), 0);
        assert_eq!(changes, vec![(p1, false)]);
    }

    #[test]
    fn peer_mute_persists_before_first_frame_and_across_idle_cleanup() {
        let mut mixer = test_mixer();
        mixer.set_idle_timeout(Duration::from_millis(10));
        let p1 = PeerId::generate();

        // Mute before any audio packet arrives.
        mixer.set_peer_muted(p1, true);
        assert!(mixer.is_peer_muted(p1));

        mixer.push_frame(p1, 0, const_packet(0.4)).unwrap();
        let mut out = [[0.0; FRAME_SAMPLES]; 2];
        let mut changes = Vec::new();
        mixer.mix_frame(&mut out, &mut changes);
        assert!(out.as_flattened().iter().all(|&s| s == 0.0));

        // Idle cleanup removes stream, but mute preference stays until remove_peer.
        mixer.cleanup_idle(Instant::now() + Duration::from_secs(1), &mut changes);
        assert!(mixer.is_peer_muted(p1));
        mixer.push_frame(p1, 1, const_packet(0.4)).unwrap();
        mixer.mix_frame(&mut out, &mut changes);
        assert!(out.as_flattened().iter().all(|&s| s == 0.0));

        mixer.remove_peer(p1);
        assert!(!mixer.is_peer_muted(p1));
    }
}
