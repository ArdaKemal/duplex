use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream,
    StreamConfig,
};
use crossbeam_channel::Sender;
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd};

use crate::spatial::Ears;

/// Public description of an available audio input or output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// Stable serialized device identifier (can be passed to `VoiceConfig`).
    pub id: String,
    /// Human-readable device name.
    pub name: String,
    /// Whether this is currently the system default device.
    pub is_default: bool,
}

/// Lists all available audio capture (input) devices.
pub fn list_input_devices() -> Vec<AudioDevice> {
    let host = cpal::default_host();
    let default_id = host
        .default_input_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            let name = device.to_string();
            let is_default = default_id.as_deref() == Some(id.as_str());
            Some(AudioDevice {
                id,
                name,
                is_default,
            })
        })
        .collect()
}

/// Lists all available audio playback (output) devices.
pub fn list_output_devices() -> Vec<AudioDevice> {
    let host = cpal::default_host();
    let default_id = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            let name = device.to_string();
            let is_default = default_id.as_deref() == Some(id.as_str());
            Some(AudioDevice {
                id,
                name,
                is_default,
            })
        })
        .collect()
}

/// Live capture stream backed by a lock-free SPSC ring buffer.
pub struct InputStream {
    _stream: Stream,
    pub sample_rate: u32,
    pub channels: usize,
    pub error_flag: Arc<AtomicBool>,
}

/// Live playback stream backed by a lock-free SPSC ring buffer.
pub struct OutputStream {
    _stream: Stream,
    pub sample_rate: u32,
    pub channels: usize,
    pub error_flag: Arc<AtomicBool>,
}

fn find_input_device(device_id: Option<&str>) -> Result<Device> {
    let host = cpal::default_host();
    if let Some(id_str) = device_id {
        let parsed = DeviceId::from_str(id_str)
            .with_context(|| format!("invalid input device id: {id_str}"))?;
        host.device_by_id(&parsed)
            .ok_or_else(|| anyhow!("input device not found: {id_str}"))
    } else {
        host.default_input_device()
            .ok_or_else(|| anyhow!("no default input audio device available"))
    }
}

fn find_output_device(device_id: Option<&str>) -> Result<Device> {
    let host = cpal::default_host();
    if let Some(id_str) = device_id {
        let parsed = DeviceId::from_str(id_str)
            .with_context(|| format!("invalid output device id: {id_str}"))?;
        host.device_by_id(&parsed)
            .ok_or_else(|| anyhow!("output device not found: {id_str}"))
    } else {
        host.default_output_device()
            .ok_or_else(|| anyhow!("no default output audio device available"))
    }
}

/// Returns `true` for transient or informational CPAL stream errors where the
/// underlying stream remains active and does not need to be torn down.
fn is_non_fatal_stream_error(err: &cpal::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
    )
}

/// Opens a capture stream producing mono `f32` samples at the device's sample rate.
///
/// The audio callback is strictly wait-free, lock-free, and allocation-free.
pub fn open_input_stream(
    device_id: Option<&str>,
    error_tx: Sender<String>,
) -> Result<(InputStream, HeapCons<f32>)> {
    let device = find_input_device(device_id)?;
    let supported = device
        .default_input_config()
        .context("failed to query default input device config")?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let channels = config.channels as usize;

    // ~200 ms mono ring buffer at the device's sample rate.
    let capacity = (sample_rate as usize / 5).max(4096);
    let rb = HeapRb::<f32>::new(capacity);
    let (prod, cons) = rb.split();

    let error_flag = Arc::new(AtomicBool::new(false));
    let err_flag_cb = Arc::clone(&error_flag);
    let err_cb = move |err: cpal::Error| {
        if is_non_fatal_stream_error(&err) {
            return;
        }
        err_flag_cb.store(true, Ordering::Release);
        let _ = error_tx.try_send(format!("input audio stream error: {err}"));
    };

    let stream = match sample_format {
        SampleFormat::F32 => build_input_typed::<f32>(&device, config, prod, channels, err_cb)?,
        SampleFormat::I16 => build_input_typed::<i16>(&device, config, prod, channels, err_cb)?,
        SampleFormat::U16 => build_input_typed::<u16>(&device, config, prod, channels, err_cb)?,
        SampleFormat::I32 => build_input_typed::<i32>(&device, config, prod, channels, err_cb)?,
        SampleFormat::I8 => build_input_typed::<i8>(&device, config, prod, channels, err_cb)?,
        SampleFormat::U8 => build_input_typed::<u8>(&device, config, prod, channels, err_cb)?,
        other => return Err(anyhow!("unsupported input sample format: {other:?}")),
    };

    stream
        .play()
        .context("failed to start input audio stream")?;

    Ok((
        InputStream {
            _stream: stream,
            sample_rate,
            channels,
            error_flag,
        },
        cons,
    ))
}

/// Opens a playback stream consuming mono `f32` samples at the device's sample rate.
///
/// The audio callback is strictly wait-free, lock-free, and allocation-free.
pub fn open_output_stream(
    device_id: Option<&str>,
    error_tx: Sender<String>,
) -> Result<(OutputStream, HeapProd<Ears>)> {
    let device = find_output_device(device_id)?;
    let supported = device
        .default_output_config()
        .context("failed to query default output device config")?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate;
    let channels = config.channels as usize;

    // ~200 ms ring buffer at the device's sample rate. It holds both ears together, so they
    // can never slip against each other.
    let capacity = (sample_rate as usize / 5).max(4096);
    let rb = HeapRb::<Ears>::new(capacity);
    let (prod, cons) = rb.split();

    let error_flag = Arc::new(AtomicBool::new(false));
    let err_flag_cb = Arc::clone(&error_flag);
    let err_cb = move |err: cpal::Error| {
        if is_non_fatal_stream_error(&err) {
            return;
        }
        err_flag_cb.store(true, Ordering::Release);
        let _ = error_tx.try_send(format!("output audio stream error: {err}"));
    };

    let stream = match sample_format {
        SampleFormat::F32 => build_output_typed::<f32>(&device, config, cons, channels, err_cb)?,
        SampleFormat::I16 => build_output_typed::<i16>(&device, config, cons, channels, err_cb)?,
        SampleFormat::U16 => build_output_typed::<u16>(&device, config, cons, channels, err_cb)?,
        SampleFormat::I32 => build_output_typed::<i32>(&device, config, cons, channels, err_cb)?,
        SampleFormat::I8 => build_output_typed::<i8>(&device, config, cons, channels, err_cb)?,
        SampleFormat::U8 => build_output_typed::<u8>(&device, config, cons, channels, err_cb)?,
        other => return Err(anyhow!("unsupported output sample format: {other:?}")),
    };

    stream
        .play()
        .context("failed to start output audio stream")?;

    Ok((
        OutputStream {
            _stream: stream,
            sample_rate,
            channels,
            error_flag,
        },
        prod,
    ))
}

fn build_input_typed<T>(
    device: &Device,
    config: StreamConfig,
    mut prod: HeapProd<f32>,
    channels: usize,
    err_cb: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let inv_channels = if channels > 0 {
        1.0 / channels as f32
    } else {
        0.0
    };
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                if channels == 0 {
                    return;
                }
                if channels == 1 {
                    for &sample in data {
                        let _ = prod.try_push(f32::from_sample(sample));
                    }
                } else {
                    for frame in data.chunks_exact(channels) {
                        let mut sum = 0.0f32;
                        for &sample in frame {
                            sum += f32::from_sample(sample);
                        }
                        let _ = prod.try_push(sum * inv_channels);
                    }
                }
            },
            err_cb,
            None,
        )
        .context("failed to build input audio stream")
}

/// What one of a device's channels plays. Pairs go left, right, and repeat, because the
/// headphones of an audio interface can be on any of them. Surround has the center and the
/// subwoofer third and fourth, which hear both ears, like a mono device.
fn channel_sample([left, right]: Ears, channel: usize, channels: usize) -> f32 {
    let shared = channels == 1 || (channels >= 6 && (2..4).contains(&channel));
    if shared {
        (left + right) / 2.0
    } else if channel.is_multiple_of(2) {
        left
    } else {
        right
    }
}

fn build_output_typed<T>(
    device: &Device,
    config: StreamConfig,
    mut cons: HeapCons<Ears>,
    channels: usize,
    err_cb: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                if channels == 0 {
                    return;
                }
                for frame in data.chunks_exact_mut(channels) {
                    let ears = cons.try_pop().unwrap_or_default();
                    for (i, slot) in frame.iter_mut().enumerate() {
                        *slot = T::from_sample(channel_sample(ears, i, channels));
                    }
                }
            },
            err_cb,
            None,
        )
        .context("failed to build output audio stream")
}

#[cfg(test)]
mod tests {
    use super::channel_sample;

    #[test]
    fn channels_play_their_side() {
        let device = |channels: usize| -> Vec<f32> {
            (0..channels)
                .map(|i| channel_sample([0.2, 0.6], i, channels))
                .collect()
        };
        assert_eq!(device(1), [0.4]);
        assert_eq!(device(2), [0.2, 0.6]);
        assert_eq!(device(4), [0.2, 0.6, 0.2, 0.6]);
        assert_eq!(device(6), [0.2, 0.6, 0.4, 0.4, 0.2, 0.6]);
    }
}
