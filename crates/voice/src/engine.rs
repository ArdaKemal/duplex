use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytes::Bytes;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use duplex_core::PeerId;
use ringbuf::traits::{Consumer, Producer};

use crate::audio::{InputStream, OutputStream, open_input_stream, open_output_stream};
use crate::codec::{DEFAULT_OPUS_BITRATE, MAX_OPUS_PACKET_BYTES, OpusEncoder};
use crate::denoise::MicDenoiser;
use crate::jitter::DEFAULT_TARGET_DELAY_FRAMES;
use crate::mixer::{DEFAULT_SPEAKING_THRESHOLD, Mixer, SPEAKING_HOLD_TICKS, rms, soft_clip};
use crate::resample::{FRAME_DURATION_MS, FRAME_SAMPLES, INTERNAL_SAMPLE_RATE, Resampler};
use crate::slot::{DeviceSlot, SlotChange};
use crate::spatial::Ears;

/// Default linear microphone input gain (100%).
pub const DEFAULT_INPUT_GAIN: f32 = 1.0;
/// Maximum linear microphone input gain (200%).
pub const MAX_INPUT_GAIN: f32 = 2.0;

const FRAME_TICK: Duration = Duration::from_millis(FRAME_DURATION_MS as u64);
const INBOUND_CHANNEL_CAPACITY: usize = 256;
const CONTROL_CHANNEL_CAPACITY: usize = 64;
const EVENT_CHANNEL_CAPACITY: usize = 128;
const ERROR_CHANNEL_CAPACITY: usize = 16;
const LEVEL_EMIT_EVERY_TICKS: u32 = 2; // 40 ms
const CLEANUP_EVERY_TICKS: u32 = 250; // 5 s

/// Configuration for [`VoiceEngine`].
#[derive(Debug, Clone)]
pub struct VoiceConfig {
    /// Serialized input device ID from [`crate::list_input_devices`], or `None` for default.
    pub input_device: Option<String>,
    /// Serialized output device ID from [`crate::list_output_devices`], or `None` for default.
    pub output_device: Option<String>,
    /// Target Opus VoIP bitrate in bits per second (default: `48_000`).
    pub bitrate: i32,
    /// Target per-peer jitter buffer playout delay in 20 ms frames (default: `3`).
    pub jitter_delay_frames: usize,
    /// Linear microphone input gain multiplier in `[0.0, 2.0]` (default: `1.0`).
    pub input_gain: f32,
    /// Remove background noise from the microphone (default: `true`).
    pub noise_suppression: bool,
    /// Local microphone RMS threshold for VAD / speaking indicator.
    pub vad_threshold: f32,
    /// Start muted (microphone suppressed).
    pub muted: bool,
    /// Start deafened (playback silenced).
    pub deafened: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            bitrate: DEFAULT_OPUS_BITRATE,
            jitter_delay_frames: DEFAULT_TARGET_DELAY_FRAMES,
            input_gain: DEFAULT_INPUT_GAIN,
            noise_suppression: true,
            vad_threshold: DEFAULT_SPEAKING_THRESHOLD,
            muted: false,
            deafened: false,
        }
    }
}

#[inline]
pub(crate) fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, MAX_INPUT_GAIN)
    } else {
        DEFAULT_INPUT_GAIN
    }
}

#[inline]
fn sanitize_threshold(threshold: f32) -> f32 {
    if threshold.is_finite() {
        threshold.clamp(0.0, 1.0)
    } else {
        DEFAULT_SPEAKING_THRESHOLD
    }
}

#[inline]
pub(crate) fn apply_input_gain(samples: &mut [f32], gain: f32) {
    if (gain - 1.0).abs() <= f32::EPSILON {
        return;
    }
    for sample in samples {
        *sample = soft_clip(*sample * gain);
    }
}

/// An encoded outbound Opus frame with its wrapping sequence number.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub seq: u32,
    pub payload: Bytes,
}

/// Throttled events emitted by [`VoiceEngine`] for UI display.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// Speaking indicator changed. `peer: None` represents the local user.
    Speaking { peer: Option<PeerId>, active: bool },
    /// Smoothed/throttled local microphone RMS level in `[0.0, 1.0+]`.
    LocalLevel(f32),
    /// Non-fatal audio device or codec error.
    Error(String),
}

enum Command {
    SetMuted(bool),
    SetDeafened(bool),
    SetPeerMuted(PeerId, bool),
    SetPeerGains(Vec<(PeerId, Ears)>),
    RemovePeer(PeerId),
    SetInputDevice(Option<String>),
    SetOutputDevice(Option<String>),
    Shutdown,
}

struct InboundPacket {
    peer: PeerId,
    seq: u32,
    payload: Bytes,
}

/// Dedicated voice engine running capture, encoding, jitter buffering, mixing,
/// and playback on a dedicated OS thread independent of GPUI.
pub struct VoiceEngine {
    control_tx: Sender<Command>,
    inbound_tx: Sender<InboundPacket>,
    event_rx: Receiver<VoiceEvent>,
    muted: Arc<AtomicBool>,
    deafened: Arc<AtomicBool>,
    input_gain: Arc<AtomicU32>,
    noise_suppression: Arc<AtomicBool>,
    vad_threshold: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl VoiceEngine {
    /// Starts the voice engine worker thread.
    ///
    /// Outbound Opus frames are delivered to `on_frame(seq, payload)` from the
    /// worker thread with monotonically wrapping sequence numbers.
    pub fn start(
        config: VoiceConfig,
        on_frame: Arc<dyn Fn(u32, Bytes) + Send + Sync>,
    ) -> Result<Self> {
        let (control_tx, control_rx) = bounded(CONTROL_CHANNEL_CAPACITY);
        let (inbound_tx, inbound_rx) = bounded(INBOUND_CHANNEL_CAPACITY);
        let (event_tx, event_rx) = bounded(EVENT_CHANNEL_CAPACITY);

        let muted = Arc::new(AtomicBool::new(config.muted));
        let deafened = Arc::new(AtomicBool::new(config.deafened));
        let input_gain = Arc::new(AtomicU32::new(sanitize_gain(config.input_gain).to_bits()));
        let noise_suppression = Arc::new(AtomicBool::new(config.noise_suppression));
        let vad_threshold = Arc::new(AtomicU32::new(
            sanitize_threshold(config.vad_threshold).to_bits(),
        ));
        let running = Arc::new(AtomicBool::new(true));

        let encoder = OpusEncoder::new(config.bitrate).context("failed to initialize encoder")?;
        let worker_running = Arc::clone(&running);
        let worker_gain = Arc::clone(&input_gain);
        let worker_suppression = Arc::clone(&noise_suppression);
        let worker_vad = Arc::clone(&vad_threshold);

        let worker = thread::Builder::new()
            .name("duplex-voice".to_string())
            .spawn(move || {
                run_worker(
                    config,
                    encoder,
                    on_frame,
                    control_rx,
                    inbound_rx,
                    event_tx,
                    worker_gain,
                    worker_suppression,
                    worker_vad,
                    worker_running,
                );
            })
            .context("failed to spawn voice worker thread")?;

        Ok(Self {
            control_tx,
            inbound_tx,
            event_rx,
            muted,
            deafened,
            input_gain,
            noise_suppression,
            vad_threshold,
            running,
            worker: Some(worker),
        })
    }

    /// Returns the receiver for throttled [`VoiceEvent`] notifications.
    pub fn events(&self) -> &Receiver<VoiceEvent> {
        &self.event_rx
    }

    /// Pushes an inbound remote frame without blocking.
    /// Returns `false` if the inbound queue is full or the engine has stopped.
    pub fn push_remote_frame(&self, peer: PeerId, seq: u32, payload: Bytes) -> bool {
        self.inbound_tx
            .try_send(InboundPacket { peer, seq, payload })
            .is_ok()
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
        let _ = self.control_tx.try_send(Command::SetMuted(muted));
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.deafened.store(deafened, Ordering::Release);
        let _ = self.control_tx.try_send(Command::SetDeafened(deafened));
    }

    pub fn is_deafened(&self) -> bool {
        self.deafened.load(Ordering::Acquire)
    }

    pub fn set_peer_muted(&self, peer: PeerId, muted: bool) {
        let _ = self.control_tx.try_send(Command::SetPeerMuted(peer, muted));
    }

    /// How loud peers play here in each ear, `1.0` being as sent; see
    /// [`Mixer::set_peer_gain`]. One step for all of them, because a move changes them all.
    pub fn set_peer_gains(&self, gains: Vec<(PeerId, Ears)>) {
        let _ = self.control_tx.try_send(Command::SetPeerGains(gains));
    }

    pub fn remove_peer(&self, peer: PeerId) {
        let _ = self.control_tx.try_send(Command::RemovePeer(peer));
    }

    pub fn set_input_device(&self, device_id: Option<String>) {
        let _ = self
            .control_tx
            .try_send(Command::SetInputDevice(device_id));
    }

    pub fn set_output_device(&self, device_id: Option<String>) {
        let _ = self
            .control_tx
            .try_send(Command::SetOutputDevice(device_id));
    }

    pub fn set_input_gain(&self, gain: f32) {
        self.input_gain
            .store(sanitize_gain(gain).to_bits(), Ordering::Release);
    }

    pub fn input_gain(&self) -> f32 {
        f32::from_bits(self.input_gain.load(Ordering::Acquire))
    }

    pub fn set_noise_suppression(&self, on: bool) {
        self.noise_suppression.store(on, Ordering::Release);
    }

    pub fn set_vad_threshold(&self, threshold: f32) {
        self.vad_threshold
            .store(sanitize_threshold(threshold).to_bits(), Ordering::Release);
    }

    pub fn vad_threshold(&self) -> f32 {
        f32::from_bits(self.vad_threshold.load(Ordering::Acquire))
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Stops the worker thread and closes audio streams cleanly.
    pub fn stop(&mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = self.control_tx.send(Command::Shutdown);
            let _ = handle.join();
        }
        self.running.store(false, Ordering::Release);
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

struct CaptureState {
    stream: InputStream,
    cons: ringbuf::HeapCons<f32>,
    resampler: Resampler,
}

struct PlaybackState {
    stream: OutputStream,
    prod: ringbuf::HeapProd<Ears>,
    /// One for each ear, always in step.
    resamplers: [Resampler; 2],
}

fn open_capture(device_id: Option<&str>, error_tx: &Sender<String>) -> Result<CaptureState> {
    let (stream, cons) = open_input_stream(device_id, error_tx.clone())?;
    let resampler = Resampler::new(stream.sample_rate, INTERNAL_SAMPLE_RATE);
    Ok(CaptureState {
        stream,
        cons,
        resampler,
    })
}

fn open_playback(device_id: Option<&str>, error_tx: &Sender<String>) -> Result<PlaybackState> {
    let (stream, prod) = open_output_stream(device_id, error_tx.clone())?;
    let resampler = Resampler::new(INTERNAL_SAMPLE_RATE, stream.sample_rate);
    Ok(PlaybackState {
        stream,
        prod,
        resamplers: [resampler.clone(), resampler],
    })
}

struct WorkerState {
    capture: DeviceSlot<CaptureState>,
    playback: DeviceSlot<PlaybackState>,
    mixer: Mixer,
    denoiser: MicDenoiser,
    muted: bool,
    deafened: bool,
    local_speaking: bool,
    local_hold_ticks: u32,
    last_emitted_level: f32,
    in_queue: VecDeque<f32>,
    err_tx: Sender<String>,
    event_tx: Sender<VoiceEvent>,
}

impl WorkerState {
    /// Opens the chosen devices, and reopens any whose stream was lost.
    fn poll_devices(&mut self) {
        let now = Instant::now();
        let err_tx = &self.err_tx;
        let capture = self.capture.poll(
            now,
            |c| c.stream.error_flag.load(Ordering::Acquire),
            |id| open_capture(id, err_tx),
        );
        if matches!(capture, SlotChange::Opened) {
            self.in_queue.clear();
            self.denoiser.pause();
        }
        let playback = self.playback.poll(
            now,
            |p| p.stream.error_flag.load(Ordering::Acquire),
            |id| open_playback(id, err_tx),
        );
        for (name, change) in [("capture", capture), ("playback", playback)] {
            match change {
                SlotChange::Unchanged => {}
                SlotChange::Opened => duplex_core::log_info!("voice", "{name} opened"),
                SlotChange::Failed(err) => {
                    duplex_core::log_warn!("voice", "{name} unavailable: {err:#}");
                    let _ = self
                        .event_tx
                        .try_send(VoiceEvent::Error(format!("{name} unavailable: {err}")));
                }
            }
        }
    }

    fn handle_command(&mut self, cmd: Command) -> bool {
        match cmd {
            Command::SetMuted(m) => {
                self.muted = m;
                if m && self.local_speaking {
                    self.local_speaking = false;
                    self.local_hold_ticks = 0;
                    let _ = self.event_tx.try_send(VoiceEvent::Speaking {
                        peer: None,
                        active: false,
                    });
                }
                if m && self.last_emitted_level > 0.0 {
                    self.last_emitted_level = 0.0;
                    let _ = self.event_tx.try_send(VoiceEvent::LocalLevel(0.0));
                }
            }
            Command::SetDeafened(d) => self.deafened = d,
            Command::SetPeerMuted(peer, m) => self.mixer.set_peer_muted(peer, m),
            Command::SetPeerGains(gains) => {
                for (peer, gain) in gains {
                    self.mixer.set_peer_gain(peer, gain);
                }
            }
            Command::RemovePeer(peer) => {
                if self.mixer.remove_peer(peer) == Some(true) {
                    let _ = self.event_tx.try_send(VoiceEvent::Speaking {
                        peer: Some(peer),
                        active: false,
                    });
                }
            }
            Command::SetInputDevice(id) => self.capture.select(id),
            Command::SetOutputDevice(id) => self.playback.select(id),
            Command::Shutdown => return true,
        }
        false
    }
}

fn run_worker(
    config: VoiceConfig,
    mut encoder: OpusEncoder,
    on_frame: Arc<dyn Fn(u32, Bytes) + Send + Sync>,
    control_rx: Receiver<Command>,
    inbound_rx: Receiver<InboundPacket>,
    event_tx: Sender<VoiceEvent>,
    input_gain: Arc<AtomicU32>,
    noise_suppression: Arc<AtomicBool>,
    vad_threshold: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
) {
    let (err_tx, err_rx) = bounded::<String>(ERROR_CHANNEL_CAPACITY);

    let mixer = Mixer::new(config.jitter_delay_frames);

    let mut state = WorkerState {
        capture: DeviceSlot::new(config.input_device),
        playback: DeviceSlot::new(config.output_device),
        mixer,
        denoiser: MicDenoiser::default(),
        muted: config.muted,
        deafened: config.deafened,
        local_speaking: false,
        local_hold_ticks: 0,
        last_emitted_level: 0.0,
        in_queue: VecDeque::with_capacity(FRAME_SAMPLES * 4),
        err_tx,
        event_tx,
    };

    let mut local_seq: u32 = 0;
    let mut ticks: u32 = 0;

    let mut in_raw_buf = vec![0.0f32; 4096];
    let mut in_resampled_buf = Vec::<f32>::with_capacity(FRAME_SAMPLES * 2);
    let mut frame_buf = [0.0f32; FRAME_SAMPLES];
    let mut encode_buf = [0u8; MAX_OPUS_PACKET_BYTES];

    let mut mix_buf = [[0.0f32; FRAME_SAMPLES]; 2];
    let mut out_resampled = [(); 2].map(|()| Vec::<f32>::with_capacity(FRAME_SAMPLES * 2));
    let mut speaking_changes = Vec::<(PeerId, bool)>::with_capacity(8);

    let mut next_tick = Instant::now() + FRAME_TICK;
    let mut shutdown = false;

    while !shutdown {
        // Process all pending control commands.
        while let Ok(cmd) = control_rx.try_recv() {
            if state.handle_command(cmd) {
                shutdown = true;
                break;
            }
        }
        if shutdown {
            break;
        }

        // Losing a stream is not an error for the user unless it cannot be reopened.
        while let Ok(msg) = err_rx.try_recv() {
            duplex_core::log_warn!("voice", "{msg}");
        }
        state.poll_devices();

        // Drain inbound network packets into the mixer.
        while let Ok(pkt) = inbound_rx.try_recv() {
            if let Err(err) = state.mixer.push_frame(pkt.peer, pkt.seq, pkt.payload) {
                let _ = state
                    .event_tx
                    .try_send(VoiceEvent::Error(format!("decoder error: {err}")));
            }
        }

        // Capture -> resample -> denoise -> VAD -> encode -> send.
        if let Some(cap) = state.capture.stream_mut() {
            loop {
                let n = cap.cons.pop_slice(&mut in_raw_buf);
                if n == 0 {
                    break;
                }
                in_resampled_buf.clear();
                cap.resampler
                    .process(&in_raw_buf[..n], &mut in_resampled_buf);
                state.in_queue.extend(in_resampled_buf.iter().copied());
            }

            // Cap capture backlog so an OS stall/sleep cannot leave permanent latency.
            if state.in_queue.len() > FRAME_SAMPLES * 5 {
                let drop_n = state.in_queue.len() - FRAME_SAMPLES * 2;
                state.in_queue.drain(..drop_n);
            }

            while state.in_queue.len() >= FRAME_SAMPLES {
                for sample in &mut frame_buf {
                    *sample = state.in_queue.pop_front().unwrap_or(0.0);
                }

                if noise_suppression.load(Ordering::Acquire) && !state.muted {
                    state.denoiser.process(&mut frame_buf);
                } else {
                    state.denoiser.pause();
                }

                let gain = f32::from_bits(input_gain.load(Ordering::Acquire));
                apply_input_gain(&mut frame_buf, gain);

                let level = if state.muted { 0.0 } else { rms(&frame_buf) };

                if !state.muted {
                    let threshold = f32::from_bits(vad_threshold.load(Ordering::Acquire));
                    let was_speaking = state.local_speaking;
                    if level >= threshold {
                        state.local_speaking = true;
                        state.local_hold_ticks = SPEAKING_HOLD_TICKS;
                    } else if state.local_hold_ticks > 0 {
                        state.local_hold_ticks -= 1;
                    } else {
                        state.local_speaking = false;
                    }

                    if state.local_speaking != was_speaking {
                        let _ = state.event_tx.try_send(VoiceEvent::Speaking {
                            peer: None,
                            active: state.local_speaking,
                        });
                    }

                    if state.local_speaking {
                        match encoder.encode(&frame_buf, &mut encode_buf) {
                            Ok(len) => {
                                let seq = local_seq;
                                local_seq = local_seq.wrapping_add(1);
                                on_frame(seq, Bytes::copy_from_slice(&encode_buf[..len]));
                            }
                            Err(err) => {
                                let _ = state
                                    .event_tx
                                    .try_send(VoiceEvent::Error(format!("encode error: {err}")));
                            }
                        }
                    }
                }

                if ticks.is_multiple_of(LEVEL_EMIT_EVERY_TICKS)
                    && ((level - state.last_emitted_level).abs() > 0.0005
                        || (level == 0.0 && state.last_emitted_level != 0.0))
                {
                    state.last_emitted_level = level;
                    let _ = state.event_tx.try_send(VoiceEvent::LocalLevel(level));
                }
            }
        }

        // Mix -> deafen -> resample -> playback.
        speaking_changes.clear();
        state.mixer.mix_frame(&mut mix_buf, &mut speaking_changes);
        for (peer, active) in speaking_changes.drain(..) {
            let _ = state.event_tx.try_send(VoiceEvent::Speaking {
                peer: Some(peer),
                active,
            });
        }

        if let Some(pb) = state.playback.stream_mut() {
            if state.deafened {
                mix_buf.as_flattened_mut().fill(0.0);
            }
            for ((ear, resampler), out) in
                mix_buf.iter().zip(&mut pb.resamplers).zip(&mut out_resampled)
            {
                out.clear();
                resampler.process(ear, out);
            }
            let [left, right] = &out_resampled;
            pb.prod
                .push_iter(left.iter().zip(right).map(|(&l, &r)| [l, r]));
        }

        // Periodically prune idle peers.
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(CLEANUP_EVERY_TICKS) {
            speaking_changes.clear();
            state.mixer.cleanup_idle(Instant::now(), &mut speaking_changes);
            for (peer, active) in speaking_changes.drain(..) {
                let _ = state.event_tx.try_send(VoiceEvent::Speaking {
                    peer: Some(peer),
                    active,
                });
            }
        }

        // Wait until the next 20 ms tick, waking early on control commands.
        let now = Instant::now();
        if next_tick > now {
            match control_rx.recv_timeout(next_tick - now) {
                Ok(cmd) => {
                    if state.handle_command(cmd) {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        next_tick += FRAME_TICK;
        let after_wait = Instant::now();
        if next_tick + FRAME_TICK < after_wait {
            // Avoid catch-up bursts if the OS stalled the thread.
            next_tick = after_wait + FRAME_TICK;
        }
    }

    drop(state.capture);
    drop(state.playback);
    running.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_gain_clamps_and_handles_non_finite() {
        assert_eq!(sanitize_gain(-0.5), 0.0);
        assert_eq!(sanitize_gain(0.0), 0.0);
        assert_eq!(sanitize_gain(1.25), 1.25);
        assert_eq!(sanitize_gain(5.0), MAX_INPUT_GAIN);
        assert_eq!(sanitize_gain(f32::NAN), DEFAULT_INPUT_GAIN);
        assert_eq!(sanitize_gain(f32::INFINITY), DEFAULT_INPUT_GAIN);
    }

    #[test]
    fn sanitize_threshold_clamps_and_handles_non_finite() {
        assert_eq!(sanitize_threshold(-0.1), 0.0);
        assert_eq!(sanitize_threshold(0.05), 0.05);
        assert_eq!(sanitize_threshold(2.0), 1.0);
        assert_eq!(sanitize_threshold(f32::NAN), DEFAULT_SPEAKING_THRESHOLD);
        assert_eq!(sanitize_threshold(f32::NEG_INFINITY), DEFAULT_SPEAKING_THRESHOLD);
    }

    #[test]
    fn apply_input_gain_scales_and_soft_clips() {
        let mut unity = [0.25, -0.5, 0.8];
        apply_input_gain(&mut unity, 1.0);
        assert_eq!(unity, [0.25, -0.5, 0.8]);

        let mut muted = [0.25, -0.5];
        apply_input_gain(&mut muted, 0.0);
        assert_eq!(muted, [0.0, 0.0]);

        let mut boosted = [0.2, -0.9];
        apply_input_gain(&mut boosted, 2.0);
        assert!((boosted[0] - 0.4).abs() < 1e-6);
        assert!(boosted[1] < -0.9 && boosted[1] >= -1.0);
    }
}
