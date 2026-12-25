use nnnoiseless::DenoiseState;

use crate::resample::FRAME_SAMPLES;

/// Replaceable noise suppression for the microphone, on 48 kHz mono `f32` frames.
pub trait Denoiser: Send {
    /// Cleans one frame (`frame.len() == FRAME_SAMPLES`) in place.
    fn process(&mut self, frame: &mut [f32]);

    /// Forgets all audio heard so far.
    fn reset(&mut self);
}

/// Samples RNNoise takes at a time.
const CHUNK: usize = DenoiseState::FRAME_SIZE;
const _: () = assert!(FRAME_SAMPLES.is_multiple_of(CHUNK));

/// RNNoise reads samples on the scale of 16-bit integers.
const SCALE: f32 = 32_768.0;

/// RNNoise, a small recurrent network. Delays the audio by 10 ms.
pub struct RnnoiseDenoiser {
    state: Box<DenoiseState<'static>>,
}

impl RnnoiseDenoiser {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
        }
    }
}

impl Default for RnnoiseDenoiser {
    fn default() -> Self {
        Self::new()
    }
}

impl Denoiser for RnnoiseDenoiser {
    fn process(&mut self, frame: &mut [f32]) {
        let mut input = [0.0f32; CHUNK];
        for chunk in frame.as_chunks_mut::<CHUNK>().0 {
            for (scaled, &sample) in input.iter_mut().zip(chunk.iter()) {
                // The network remembers, so one bad sample would silence it for good.
                *scaled = if sample.is_finite() { sample * SCALE } else { 0.0 };
            }
            self.state.process_frame(chunk, &input);
            for sample in chunk {
                *sample /= SCALE;
            }
        }
    }

    fn reset(&mut self) {
        self.state = DenoiseState::new();
    }
}

/// The microphone's denoiser and whether it is running.
///
/// A denoiser holds back a little audio, so after a pause it starts afresh. Otherwise the
/// last words before a mute would be heard when it ends.
pub(crate) struct MicDenoiser {
    inner: Box<dyn Denoiser>,
    running: bool,
}

impl MicDenoiser {
    pub fn new(inner: Box<dyn Denoiser>) -> Self {
        Self {
            inner,
            running: false,
        }
    }

    pub fn process(&mut self, frame: &mut [f32]) {
        if !self.running {
            self.inner.reset();
            self.running = true;
        }
        self.inner.process(frame);
    }

    /// Call when frames are skipped, or when the next ones come from another device.
    pub fn pause(&mut self) {
        self.running = false;
    }
}

impl Default for MicDenoiser {
    fn default() -> Self {
        Self::new(Box::new(RnnoiseDenoiser::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::rms;

    /// A low rumble like a fan's, the same on every run.
    fn noise(len: usize, volume: f32) -> Vec<f32> {
        let mut x = 0x9E37_79B9u32;
        let mut low = 0.0;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let white = x as f32 / u32::MAX as f32 * 2.0 - 1.0;
                low += 0.03 * (white - low);
                low * volume
            })
            .collect()
    }

    #[test]
    fn steady_noise_is_suppressed() {
        let mut audio = noise(FRAME_SAMPLES * 100, 0.25);
        let settled = FRAME_SAMPLES * 50;
        let before = rms(&audio[settled..]);

        let mut denoiser = RnnoiseDenoiser::new();
        for frame in audio.as_chunks_mut::<FRAME_SAMPLES>().0 {
            denoiser.process(frame);
        }

        let after = rms(&audio[settled..]);
        assert!(after < before / 10.0, "noise went from {before} to {after}");
    }

    #[test]
    fn a_bad_sample_does_not_stick() {
        let mut denoiser = RnnoiseDenoiser::new();
        let mut bad = [0.0f32; FRAME_SAMPLES];
        bad[7] = f32::NAN;
        bad[500] = f32::INFINITY;
        denoiser.process(&mut bad);

        for frame in noise(FRAME_SAMPLES * 10, 0.25).as_chunks_mut::<FRAME_SAMPLES>().0 {
            denoiser.process(frame);
            assert!(frame.iter().all(|s| s.is_finite()));
        }
    }

    #[test]
    fn nothing_from_before_a_pause_is_heard_after_it() {
        let mut denoiser = MicDenoiser::default();
        for frame in noise(FRAME_SAMPLES * 5, 0.5).as_chunks_mut::<FRAME_SAMPLES>().0 {
            denoiser.process(frame);
        }
        denoiser.pause();

        let mut silence = [0.0f32; FRAME_SAMPLES];
        denoiser.process(&mut silence);
        assert!(silence.iter().all(|s| s.abs() < 1e-6));
    }
}
