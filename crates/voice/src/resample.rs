/// Internal codec sample rate (Hz).
pub const INTERNAL_SAMPLE_RATE: u32 = 48_000;

/// Internal codec frame duration in milliseconds.
pub const FRAME_DURATION_MS: u32 = 20;

/// Number of mono samples per 20 ms frame at 48 kHz.
pub const FRAME_SAMPLES: usize = (INTERNAL_SAMPLE_RATE * FRAME_DURATION_MS / 1000) as usize;

/// Downmixes interleaved multi-channel PCM into mono samples appended to `out`.
pub fn downmix_to_mono(input: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        0 => {}
        1 => out.extend_from_slice(input),
        _ => {
            let inv = 1.0 / channels as f32;
            let frames = input.len() / channels;
            out.reserve(frames);
            for frame in input.chunks_exact(channels) {
                let mut sum = 0.0f32;
                for &sample in frame {
                    sum += sample;
                }
                out.push(sum * inv);
            }
        }
    }
}

/// Upmixes mono PCM into interleaved multi-channel PCM written into `out`.
///
/// Writes `min(mono.len(), out.len() / channels)` frames and returns the
/// number of mono frames consumed.
pub fn upmix_from_mono(mono: &[f32], channels: usize, out: &mut [f32]) -> usize {
    if channels == 0 {
        return 0;
    }
    let frames = mono.len().min(out.len() / channels);
    if channels == 1 {
        out[..frames].copy_from_slice(&mono[..frames]);
    } else {
        for (src, dst) in mono[..frames].iter().zip(out.chunks_exact_mut(channels)) {
            dst.fill(*src);
        }
    }
    frames
}

/// Streaming mono linear resampler with continuity across chunk boundaries.
#[derive(Debug, Clone)]
pub struct Resampler {
    in_rate: u32,
    out_rate: u32,
    ratio: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        assert!(in_rate > 0, "input sample rate must be > 0");
        assert!(out_rate > 0, "output sample rate must be > 0");
        Self {
            in_rate,
            out_rate,
            ratio: in_rate as f64 / out_rate as f64,
            pos: 0.0,
            prev: 0.0,
        }
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    pub fn is_passthrough(&self) -> bool {
        self.in_rate == self.out_rate
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev = 0.0;
    }

    /// Resamples `input` mono samples and appends the resampled output to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.in_rate == self.out_rate {
            out.extend_from_slice(input);
            self.prev = input[input.len() - 1];
            return;
        }

        let n = input.len();
        let last = (n - 1) as f64;
        let estimated = ((n as f64 / self.ratio).ceil() as usize).saturating_add(2);
        out.reserve(estimated);

        let start_pos = self.pos;
        let in_rate = self.in_rate as f64;
        let out_rate = self.out_rate as f64;
        let mut k = 0u64;

        loop {
            let pos = start_pos + (k as f64 * in_rate) / out_rate;
            if pos > last {
                self.pos = pos - n as f64;
                break;
            }
            let sample = if pos < 0.0 {
                let frac = (pos + 1.0) as f32;
                let s0 = self.prev;
                let s1 = input[0];
                s0 + (s1 - s0) * frac
            } else {
                let idx = pos as usize;
                if idx + 1 < n {
                    let frac = (pos - idx as f64) as f32;
                    let s0 = input[idx];
                    let s1 = input[idx + 1];
                    s0 + (s1 - s0) * frac
                } else {
                    input[n - 1]
                }
            };
            out.push(sample);
            k += 1;
        }

        self.prev = input[n - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine_wave(sample_rate: u32, freq_hz: f32, num_samples: usize) -> Vec<f32> {
        (0..num_samples)
            .map(|i| (TAU * freq_hz * i as f32 / sample_rate as f32).sin())
            .collect()
    }

    /// The tone has to come out as if it had been recorded at the other rate.
    fn assert_tone(samples: &[f32], sample_rate: u32, freq_hz: f32) {
        let expected = sine_wave(sample_rate, freq_hz, samples.len());
        for (i, (a, b)) in samples.iter().zip(&expected).enumerate() {
            assert!((a - b).abs() < 0.01, "sample {i}: {a}, expected {b}");
        }
    }

    #[test]
    fn resampling_44k_to_48k_and_back_keeps_the_tone() {
        let mut up = Resampler::new(44_100, 48_000);
        let input = sine_wave(44_100, 440.0, 44_100);
        let mut mid = Vec::new();
        // Process in uneven chunks to exercise boundary continuity.
        for chunk in input.chunks(441) {
            up.process(chunk, &mut mid);
        }
        assert!(
            mid.len().abs_diff(48_000) <= 2,
            "expected ~48000 samples, got {}",
            mid.len()
        );
        assert_tone(&mid, 48_000, 440.0);

        let mut down = Resampler::new(48_000, 44_100);
        let mut output = Vec::new();
        for chunk in mid.chunks(960) {
            down.process(chunk, &mut output);
        }
        assert!(
            output.len().abs_diff(44_100) <= 3,
            "expected ~44100 samples, got {}",
            output.len()
        );
        assert_tone(&output, 44_100, 440.0);
    }

    #[test]
    fn resampler_chunk_continuity_matches_single_shot() {
        let input = sine_wave(44_100, 440.0, 4_410);

        let mut single = Resampler::new(44_100, 48_000);
        let mut out_single = Vec::new();
        single.process(&input, &mut out_single);

        let mut chunked = Resampler::new(44_100, 48_000);
        let mut out_chunked = Vec::new();
        for chunk in input.chunks(137) {
            chunked.process(chunk, &mut out_chunked);
        }

        assert_eq!(out_single.len(), out_chunked.len());
        for (i, (a, b)) in out_single.iter().zip(out_chunked.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-5,
                "mismatch at sample {i}: {a} vs {b}"
            );
        }
    }

    #[test]
    fn resampling_16k_and_96k_keeps_the_tone() {
        let input_16 = sine_wave(16_000, 300.0, 16_000);
        let mut r_up = Resampler::new(16_000, 48_000);
        let mut out_48 = Vec::new();
        r_up.process(&input_16, &mut out_48);
        assert!(out_48.len().abs_diff(48_000) <= 2);
        assert_tone(&out_48, 48_000, 300.0);

        let input_96 = sine_wave(96_000, 300.0, 96_000);
        let mut r_down = Resampler::new(96_000, 48_000);
        let mut out_48b = Vec::new();
        r_down.process(&input_96, &mut out_48b);
        assert!(out_48b.len().abs_diff(48_000) <= 2);
        assert_tone(&out_48b, 48_000, 300.0);
    }

    #[test]
    fn resampler_passthrough() {
        let input = vec![0.1, -0.2, 0.3, 0.4];
        let mut r = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        r.process(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn downmix_and_upmix() {
        let stereo = vec![0.2, 0.6, -0.4, 0.0, 1.0, -1.0];
        let mut mono = Vec::new();
        downmix_to_mono(&stereo, 2, &mut mono);
        assert_eq!(mono.len(), 3);
        assert!((mono[0] - 0.4).abs() < 1e-6);
        assert!((mono[1] - (-0.2)).abs() < 1e-6);
        assert!((mono[2] - 0.0).abs() < 1e-6);

        let mut back = vec![0.0; 6];
        let consumed = upmix_from_mono(&mono, 2, &mut back);
        assert_eq!(consumed, 3);
        assert_eq!(back, vec![0.4, 0.4, -0.2, -0.2, 0.0, 0.0]);
    }
}
