use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use ringbuf::traits::Consumer;

use crate::audio::{InputStream, open_input_stream};
use crate::engine::{apply_input_gain, sanitize_gain};
use crate::resample::FRAME_DURATION_MS;

const MONITOR_TICK: Duration = Duration::from_millis(FRAME_DURATION_MS as u64);
const CONTROL_CHANNEL_CAPACITY: usize = 16;
const ERROR_CHANNEL_CAPACITY: usize = 8;

enum MonitorCommand {
    SetInputDevice(Option<String>),
    Shutdown,
}

/// Lightweight microphone capture monitor for live input level metering
/// outside of an active voice call.
pub struct InputLevelMonitor {
    control_tx: Sender<MonitorCommand>,
    input_gain: Arc<AtomicU32>,
    level: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl InputLevelMonitor {
    /// Starts capturing from `input_device` (or the system default when `None`)
    /// and continuously updates the RMS input level after applying `input_gain`.
    pub fn start(input_device: Option<String>, input_gain: f32) -> Result<Self> {
        let (control_tx, control_rx) = bounded(CONTROL_CHANNEL_CAPACITY);
        let gain = Arc::new(AtomicU32::new(sanitize_gain(input_gain).to_bits()));
        let level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let running = Arc::new(AtomicBool::new(true));

        let worker_gain = Arc::clone(&gain);
        let worker_level = Arc::clone(&level);
        let worker_running = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("duplex-voice-meter".to_string())
            .spawn(move || {
                run_monitor(
                    input_device,
                    control_rx,
                    worker_gain,
                    worker_level,
                    worker_running,
                );
            })
            .context("failed to spawn voice meter thread")?;

        Ok(Self {
            control_tx,
            input_gain: gain,
            level,
            running,
            worker: Some(worker),
        })
    }

    /// Returns the latest measured RMS input level in `[0.0, 1.0+]`.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Acquire))
    }

    /// Updates the linear input gain multiplier (`0.0..=2.0`) lock-free.
    pub fn set_input_gain(&self, gain: f32) {
        self.input_gain
            .store(sanitize_gain(gain).to_bits(), Ordering::Release);
    }

    /// Switches the monitored input device without restarting the thread.
    pub fn set_input_device(&self, device_id: Option<String>) {
        let _ = self
            .control_tx
            .try_send(MonitorCommand::SetInputDevice(device_id));
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Stops the monitor thread and releases the audio capture stream.
    pub fn stop(&mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = self.control_tx.send(MonitorCommand::Shutdown);
            let _ = handle.join();
        }
        self.level.store(0.0f32.to_bits(), Ordering::Release);
        self.running.store(false, Ordering::Release);
    }
}

impl Drop for InputLevelMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

struct CaptureHandle {
    stream: InputStream,
    cons: ringbuf::HeapCons<f32>,
}

fn try_open(device_id: Option<&str>, err_tx: &Sender<String>) -> Option<CaptureHandle> {
    open_input_stream(device_id, err_tx.clone())
        .ok()
        .map(|(stream, cons)| CaptureHandle { stream, cons })
}

fn accumulate_chunk_sq(samples: &mut [f32], gain: f32) -> f64 {
    apply_input_gain(samples, gain);
    let mut sum_sq = 0.0f64;
    for &s in samples.iter() {
        let v = f64::from(s);
        sum_sq += v * v;
    }
    sum_sq
}

fn run_monitor(
    initial_device: Option<String>,
    control_rx: Receiver<MonitorCommand>,
    input_gain: Arc<AtomicU32>,
    level: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
) {
    let (err_tx, err_rx) = bounded::<String>(ERROR_CHANNEL_CAPACITY);
    let mut capture = try_open(initial_device.as_deref(), &err_tx);
    let mut raw_buf = vec![0.0f32; 4096];
    let mut next_tick = Instant::now() + MONITOR_TICK;

    loop {
        let mut shutdown = false;
        while let Ok(cmd) = control_rx.try_recv() {
            match cmd {
                MonitorCommand::SetInputDevice(id) => {
                    capture = try_open(id.as_deref(), &err_tx);
                    level.store(0.0f32.to_bits(), Ordering::Release);
                }
                MonitorCommand::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }
        if shutdown {
            break;
        }

        while err_rx.try_recv().is_ok() {}
        if capture
            .as_ref()
            .is_some_and(|c| c.stream.error_flag.load(Ordering::Acquire))
        {
            capture = None;
            level.store(0.0f32.to_bits(), Ordering::Release);
        }

        if let Some(cap) = capture.as_mut() {
            let gain = f32::from_bits(input_gain.load(Ordering::Acquire));
            let mut sum_sq = 0.0f64;
            let mut count = 0usize;
            loop {
                let n = cap.cons.pop_slice(&mut raw_buf);
                if n == 0 {
                    break;
                }
                sum_sq += accumulate_chunk_sq(&mut raw_buf[..n], gain);
                count += n;
            }
            if count > 0 {
                let measured = (sum_sq / count as f64).sqrt() as f32;
                level.store(measured.to_bits(), Ordering::Release);
            }
        } else {
            level.store(0.0f32.to_bits(), Ordering::Release);
        }

        let now = Instant::now();
        if next_tick > now {
            match control_rx.recv_timeout(next_tick - now) {
                Ok(MonitorCommand::SetInputDevice(id)) => {
                    capture = try_open(id.as_deref(), &err_tx);
                    level.store(0.0f32.to_bits(), Ordering::Release);
                }
                Ok(MonitorCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        next_tick += MONITOR_TICK;
        let after_wait = Instant::now();
        if next_tick + MONITOR_TICK < after_wait {
            next_tick = after_wait + MONITOR_TICK;
        }
    }

    drop(capture);
    level.store(0.0f32.to_bits(), Ordering::Release);
    running.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulate_chunk_sq_applies_gain_and_handles_empty() {
        assert_eq!(accumulate_chunk_sq(&mut [], 1.0), 0.0);

        let mut samples = [0.2f32; 64];
        let unity = (accumulate_chunk_sq(&mut samples, 1.0) / 64.0).sqrt() as f32;
        assert!((unity - 0.2).abs() < 1e-6);

        let mut boosted = [0.2f32; 64];
        let doubled = (accumulate_chunk_sq(&mut boosted, 2.0) / 64.0).sqrt() as f32;
        assert!((doubled - 0.4).abs() < 1e-6);

        let mut muted = [0.5f32; 64];
        assert_eq!(accumulate_chunk_sq(&mut muted, 0.0), 0.0);
    }
}
