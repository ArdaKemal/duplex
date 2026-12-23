use anyhow::{Context, Result};
use opus::{Application, Bitrate, Channels, Decoder, Encoder, Signal};

use crate::resample::{FRAME_SAMPLES, INTERNAL_SAMPLE_RATE};

/// Recommended stack buffer size for a single encoded Opus VoIP packet.
pub const MAX_OPUS_PACKET_BYTES: usize = 1276;

/// Default target bitrate for Opus VoIP (bits per second).
pub const DEFAULT_OPUS_BITRATE: i32 = 28_000;

/// Replaceable full-duplex audio codec interface operating on 48 kHz mono `f32` frames.
pub trait AudioCodec: Send {
    /// Encodes one mono PCM frame (`pcm.len() == FRAME_SAMPLES`) into `out`.
    /// Returns the number of bytes written.
    fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize>;

    /// Decodes a compressed packet into `out`, returning decoded sample count.
    fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize>;

    /// Generates a packet-loss concealment (PLC) frame into `out`.
    fn decode_plc(&mut self, out: &mut [f32]) -> Result<usize>;

    /// Attempts in-band FEC recovery using the *next* received packet.
    /// Defaults to falling back to [`Self::decode_plc`].
    fn decode_fec(&mut self, _next_packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.decode_plc(out)
    }
}

/// Replaceable decoder-only interface used per remote peer inside the mixer.
pub trait AudioDecoder: Send {
    /// Decodes a compressed packet into `out`, returning decoded sample count.
    fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize>;

    /// Generates a packet-loss concealment (PLC) frame into `out`.
    fn decode_plc(&mut self, out: &mut [f32]) -> Result<usize>;

    /// Attempts in-band FEC recovery using the *next* received packet.
    /// Defaults to falling back to [`Self::decode_plc`].
    fn decode_fec(&mut self, _next_packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.decode_plc(out)
    }
}

/// Opus VoIP encoder configured for 48 kHz mono with DTX and in-band FEC enabled.
pub struct OpusEncoder {
    inner: Encoder,
}

impl OpusEncoder {
    pub fn new(bitrate: i32) -> Result<Self> {
        let mut inner = Encoder::new(INTERNAL_SAMPLE_RATE, Channels::Mono, Application::Voip)
            .context("failed to create Opus encoder")?;
        inner
            .set_bitrate(Bitrate::Bits(bitrate))
            .context("failed to set Opus bitrate")?;
        inner
            .set_signal(Signal::Voice)
            .context("failed to set Opus signal type")?;
        inner
            .set_inband_fec(true)
            .context("failed to enable Opus in-band FEC")?;
        inner
            .set_packet_loss_perc(10)
            .context("failed to set Opus expected packet loss")?;
        inner
            .set_dtx(true)
            .context("failed to enable Opus DTX")?;
        Ok(Self { inner })
    }

    pub fn set_bitrate(&mut self, bitrate: i32) -> Result<()> {
        self.inner
            .set_bitrate(Bitrate::Bits(bitrate))
            .context("failed to set Opus bitrate")
    }

    pub fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize> {
        self.inner
            .encode_float(pcm, out)
            .context("Opus encode failed")
    }
}

/// Opus decoder configured for 48 kHz mono.
pub struct OpusDecoder {
    inner: Decoder,
}

impl OpusDecoder {
    pub fn new() -> Result<Self> {
        let inner = Decoder::new(INTERNAL_SAMPLE_RATE, Channels::Mono)
            .context("failed to create Opus decoder")?;
        Ok(Self { inner })
    }

    pub fn decode_packet(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.inner
            .decode_float(packet, out, false)
            .context("Opus decode failed")
    }

    pub fn decode_plc_frame(&mut self, out: &mut [f32]) -> Result<usize> {
        let len = out.len().min(FRAME_SAMPLES);
        self.inner
            .decode_float(&[], &mut out[..len], false)
            .context("Opus PLC decode failed")
    }

    pub fn decode_fec_frame(&mut self, next_packet: &[u8], out: &mut [f32]) -> Result<usize> {
        let len = out.len().min(FRAME_SAMPLES);
        self.inner
            .decode_float(next_packet, &mut out[..len], true)
            .context("Opus FEC decode failed")
    }
}

impl AudioDecoder for OpusDecoder {
    fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.decode_packet(packet, out)
    }

    fn decode_plc(&mut self, out: &mut [f32]) -> Result<usize> {
        self.decode_plc_frame(out)
    }

    fn decode_fec(&mut self, next_packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.decode_fec_frame(next_packet, out)
    }
}

/// Combined Opus encoder and decoder implementing [`AudioCodec`].
pub struct OpusCodec {
    encoder: OpusEncoder,
    decoder: OpusDecoder,
}

impl OpusCodec {
    pub fn new(bitrate: i32) -> Result<Self> {
        Ok(Self {
            encoder: OpusEncoder::new(bitrate)?,
            decoder: OpusDecoder::new()?,
        })
    }
}

impl AudioCodec for OpusCodec {
    fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize> {
        self.encoder.encode(pcm, out)
    }

    fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.decoder.decode_packet(packet, out)
    }

    fn decode_plc(&mut self, out: &mut [f32]) -> Result<usize> {
        self.decoder.decode_plc_frame(out)
    }

    fn decode_fec(&mut self, next_packet: &[u8], out: &mut [f32]) -> Result<usize> {
        self.decoder.decode_fec_frame(next_packet, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
        (sum_sq / samples.len() as f32).sqrt()
    }

    #[test]
    fn opus_roundtrip_and_plc() {
        let mut codec = OpusCodec::new(DEFAULT_OPUS_BITRATE).expect("create OpusCodec");
        let mut packet = [0u8; MAX_OPUS_PACKET_BYTES];
        let mut decoded = [0.0f32; FRAME_SAMPLES];

        // Feed several frames of a 440 Hz sine wave so Opus converges and builds state.
        let mut last_rms = 0.0;
        for frame_idx in 0..8 {
            let pcm: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let t = (frame_idx * FRAME_SAMPLES + i) as f32 / INTERNAL_SAMPLE_RATE as f32;
                    0.5 * (TAU * 440.0 * t).sin()
                })
                .collect();

            let encoded_len = codec.encode(&pcm, &mut packet).expect("encode");
            assert!(encoded_len > 0);
            assert!(encoded_len <= MAX_OPUS_PACKET_BYTES);

            let decoded_len = codec.decode(&packet[..encoded_len], &mut decoded).expect("decode");
            assert_eq!(decoded_len, FRAME_SAMPLES);
            last_rms = rms(&decoded[..decoded_len]);
        }

        assert!(last_rms > 0.1, "decoded sine should be non-silent, got rms={last_rms}");

        // Verify PLC produces a full frame with non-zero concealed energy.
        let mut plc = [0.0f32; FRAME_SAMPLES];
        let plc_len = codec.decode_plc(&mut plc).expect("decode_plc");
        assert_eq!(plc_len, FRAME_SAMPLES);
        let plc_rms = rms(&plc[..plc_len]);
        assert!(plc_rms > 0.01, "PLC frame should conceal ongoing tone, got rms={plc_rms}");
    }

    #[test]
    fn opus_fec_recovery() {
        let mut encoder = OpusEncoder::new(DEFAULT_OPUS_BITRATE).expect("encoder");
        let mut decoder = OpusDecoder::new().expect("decoder");

        let mut prev_pkt = [0u8; MAX_OPUS_PACKET_BYTES];
        let mut prev_len = 0;
        let mut decoded = [0.0f32; FRAME_SAMPLES];

        for frame_idx in 0..6 {
            let pcm: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let t = (frame_idx * FRAME_SAMPLES + i) as f32 / INTERNAL_SAMPLE_RATE as f32;
                    0.5 * (TAU * 320.0 * t).sin()
                })
                .collect();
            prev_len = encoder.encode(&pcm, &mut prev_pkt).expect("encode");
            if frame_idx < 4 {
                decoder.decode_packet(&prev_pkt[..prev_len], &mut decoded).expect("decode");
            }
        }

        // Decode frame 5 as FEC source for missing frame 4.
        let mut fec_out = [0.0f32; FRAME_SAMPLES];
        let n = decoder.decode_fec_frame(&prev_pkt[..prev_len], &mut fec_out).expect("fec");
        assert_eq!(n, FRAME_SAMPLES);
        assert!(fec_out.iter().all(|s| s.is_finite()));
    }
}
