//! AV1 with libaom. All of the crate's unsafe code is here: calls into the C library, and
//! views of the memory it hands out.

use crate::codec::{Decoded, I420, Plane, VideoDecoder, VideoEncoder, check_size};
use anyhow::{Result, bail, ensure};
use libaom_sys as aom;
use std::{
    ffi::{CStr, c_int, c_ulong},
    mem::MaybeUninit,
    ptr,
};

/// Of 12. The picture is as good as at 10 and takes a third less to decode, and 12 gains
/// nothing more.
const SPEED: c_int = 11;
/// Timestamps count in this many steps a second.
const TIMEBASE: u32 = 90_000;
/// The codec's quantizer goes from 0, lossless, to 63. Text looks perfect well before 0,
/// and mush beyond the upper end is no use to anyone.
const MIN_QUANTIZER: u32 = 16;
const MAX_QUANTIZER: u32 = 58;
/// At this quantizer nobody sees a difference to the original anymore.
const SETTLED_QUANTIZER: c_int = 20;

/// Threads that are worth it for a picture, leaving at least half of the processor to
/// everything else.
fn threads_for(width: u32, height: u32) -> u32 {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get() as u32);
    let useful = match width * height {
        0..1_000_000 => 2,
        1_000_000..2_500_000 => 4,
        2_500_000..5_000_000 => 6,
        _ => 8,
    };
    useful.min(cores / 2).max(1)
}

/// How often to halve the width and height into tiles, so that each thread has one.
fn tiles_for(threads: u32) -> (c_int, c_int) {
    match threads {
        1 => (0, 0),
        2 | 3 => (1, 0),
        4..=6 => (1, 1),
        _ => (2, 1),
    }
}

/// An initialized codec, encoder or decoder.
struct Context(Box<aom::aom_codec_ctx_t>);

// SAFETY: libaom keeps no thread-local state in a context, and allows using it from any
// thread as long as calls do not overlap, which `&mut` guarantees.
unsafe impl Send for Context {}

impl Context {
    /// Turns the status of the last call into an error with everything libaom says about it.
    fn check(&self, status: aom::aom_codec_err_t, doing: &str) -> Result<()> {
        if status == aom::AOM_CODEC_OK {
            return Ok(());
        }
        // SAFETY: the context is initialized, and the text is copied before the next call.
        let detail = unsafe { text(aom::aom_codec_error_detail(&*self.0)) };
        bail!(
            "AV1: {doing} failed: {}{}",
            explain(status),
            detail.map_or(String::new(), |d| format!(" ({d})"))
        );
    }

    fn control(&mut self, id: aom::aome_enc_control_id, value: c_int) -> Result<()> {
        // SAFETY: the context is initialized, and every control used here takes one int or
        // unsigned int, which are passed the same way.
        let status = unsafe { aom::aom_codec_control(&mut *self.0, id as c_int, value) };
        self.check(status, &format!("setting {id}"))
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: a context is only wrapped once it is initialized, and dropped once.
        unsafe { aom::aom_codec_destroy(&mut *self.0) };
    }
}

/// # Safety
/// `text` must be null or a C string that stays valid during the call.
unsafe fn text(text: *const std::ffi::c_char) -> Option<String> {
    // SAFETY: the caller promises it.
    (!text.is_null()).then(|| {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    })
}

fn explain(status: aom::aom_codec_err_t) -> String {
    // SAFETY: takes any value and returns a constant string.
    unsafe { text(aom::aom_codec_err_to_string(status)) }.unwrap_or_else(|| status.to_string())
}

struct Config(aom::aom_codec_enc_cfg_t);

// SAFETY: the pointers in it are for encoding in two passes and stay null here.
unsafe impl Send for Config {}

pub struct AomEncoder {
    context: Context,
    config: Config,
    /// Of the next picture. Evenly spaced, whatever the clock says: a pause on screen must
    /// not turn into a burst of bits after it.
    time: i64,
    frame_time: c_ulong,
    /// How coarse the last picture was.
    quantizer: c_int,
}

impl AomEncoder {
    /// For pictures of exactly this size.
    pub fn new(width: u32, height: u32, fps: u32, bits_per_second: u32) -> Result<Self> {
        check_size(width, height)?;
        ensure!(
            (1..=240).contains(&fps),
            "{fps} frames a second are not supported"
        );
        let threads = threads_for(width, height);

        // SAFETY: returns the interface of the encoder, a constant.
        let interface = unsafe { aom::aom_codec_av1_cx() };
        let mut config = MaybeUninit::uninit();
        // SAFETY: fills the whole struct when it succeeds, which is checked before using it.
        let status = unsafe {
            aom::aom_codec_enc_config_default(
                interface,
                config.as_mut_ptr(),
                aom::AOM_USAGE_REALTIME,
            )
        };
        ensure!(
            status == aom::AOM_CODEC_OK,
            "AV1: no encoder: {}",
            explain(status)
        );
        // SAFETY: it succeeded.
        let mut config: aom::aom_codec_enc_cfg_t = unsafe { config.assume_init() };
        config.g_w = width;
        config.g_h = height;
        config.g_threads = threads;
        config.g_timebase = aom::aom_rational {
            num: 1,
            den: TIMEBASE as c_int,
        };
        config.g_pass = aom::AOM_RC_ONE_PASS;
        config.g_lag_in_frames = 0;
        // A lost frame is answered with a keyframe, so frames may rely on all before them.
        config.g_error_resilient = 0;
        config.kf_mode = aom::AOM_KF_DISABLED;
        config.rc_end_usage = aom::AOM_CBR;
        config.rc_target_bitrate = kilobits(bits_per_second);
        config.rc_min_quantizer = MIN_QUANTIZER;
        config.rc_max_quantizer = MAX_QUANTIZER;
        config.rc_undershoot_pct = 50;
        config.rc_overshoot_pct = 50;
        // In milliseconds of the bitrate: how far a busy moment may run ahead of it.
        config.rc_buf_sz = 1000;
        config.rc_buf_initial_sz = 600;
        config.rc_buf_optimal_sz = 600;
        config.rc_dropframe_thresh = 0;

        let mut context = Box::new(MaybeUninit::<aom::aom_codec_ctx_t>::zeroed());
        // SAFETY: the context is writable and the config complete. The version makes libaom
        // refuse if its structs differ from the ones the bindings were made for.
        let status = unsafe {
            aom::aom_codec_enc_init_ver(
                context.as_mut_ptr(),
                interface,
                &config,
                0,
                aom::AOM_ENCODER_ABI_VERSION as c_int,
            )
        };
        ensure!(
            status == aom::AOM_CODEC_OK,
            "AV1: starting the encoder failed: {}",
            explain(status)
        );
        // SAFETY: it succeeded, so the context is initialized.
        let mut context = Context(unsafe { context.assume_init() });

        let (columns, rows) = tiles_for(threads);
        for (id, value) in [
            (aom::AOME_SET_CPUUSED, SPEED),
            (aom::AV1E_SET_TUNE_CONTENT, aom::AOM_CONTENT_SCREEN as c_int),
            (aom::AV1E_SET_ENABLE_PALETTE, 1),
            // Copying within a picture makes a keyframe take three times as long for nothing.
            (aom::AV1E_SET_ENABLE_INTRABC, 0),
            (aom::AV1E_SET_TILE_COLUMNS, columns),
            (aom::AV1E_SET_TILE_ROWS, rows),
            (aom::AV1E_SET_ROW_MT, 1),
            (
                aom::AV1E_SET_COLOR_PRIMARIES,
                aom::AOM_CICP_CP_BT_709 as c_int,
            ),
            (
                aom::AV1E_SET_TRANSFER_CHARACTERISTICS,
                aom::AOM_CICP_TC_SRGB as c_int,
            ),
            (
                aom::AV1E_SET_MATRIX_COEFFICIENTS,
                aom::AOM_CICP_MC_BT_709 as c_int,
            ),
            (aom::AV1E_SET_COLOR_RANGE, aom::AOM_CR_FULL_RANGE as c_int),
            // The rest is what video calls turn off: tools that cost time and are for films
            // or for encoders that look ahead.
            (aom::AV1E_SET_AQ_MODE, 3),
            (aom::AV1E_SET_DELTAQ_MODE, 0),
            (aom::AV1E_SET_ENABLE_TPL_MODEL, 0),
            (aom::AV1E_SET_ENABLE_ORDER_HINT, 0),
            (aom::AV1E_SET_ENABLE_OBMC, 0),
            (aom::AV1E_SET_ENABLE_WARPED_MOTION, 0),
            (aom::AV1E_SET_ENABLE_GLOBAL_MOTION, 0),
            (aom::AV1E_SET_ENABLE_REF_FRAME_MVS, 0),
            (aom::AV1E_SET_ENABLE_RESTORATION, 0),
            (aom::AV1E_SET_COEFF_COST_UPD_FREQ, 3),
            (aom::AV1E_SET_MODE_COST_UPD_FREQ, 3),
            (aom::AV1E_SET_MV_COST_UPD_FREQ, 3),
            (aom::AV1E_SET_MAX_REFERENCE_FRAMES, 3),
        ] {
            context.control(id, value)?;
        }
        Ok(Self {
            context,
            config: Config(config),
            time: 0,
            frame_time: (TIMEBASE / fps) as c_ulong,
            quantizer: c_int::MAX,
        })
    }
}

fn kilobits(bits_per_second: u32) -> u32 {
    (bits_per_second / 1000).max(50)
}

impl VideoEncoder for AomEncoder {
    fn encode(&mut self, picture: &I420, keyframe: bool, out: &mut Vec<u8>) -> Result<bool> {
        out.clear();
        let size = (picture.width(), picture.height());
        ensure!(
            size == (self.config.0.g_w, self.config.0.g_h),
            "AV1: the picture has the wrong size"
        );
        let mut image = MaybeUninit::<aom::aom_image_t>::zeroed();
        // SAFETY: describes the picture's planes, which follow each other without gaps just
        // as this lays them out for a row alignment of 1; `I420` always has all of them.
        // The encoder only reads them, and only during the call below.
        let image = unsafe {
            let wrapped = aom::aom_img_wrap(
                image.as_mut_ptr(),
                aom::AOM_IMG_FMT_I420,
                size.0,
                size.1,
                1,
                picture.data().as_ptr().cast_mut(),
            );
            ensure!(!wrapped.is_null(), "AV1: the picture cannot be used");
            image.assume_init()
        };
        let flags = if keyframe {
            aom::AOM_EFLAG_FORCE_KF as aom::aom_enc_frame_flags_t
        } else {
            0
        };
        // SAFETY: the context is an initialized encoder and the image is described above.
        let status = unsafe {
            aom::aom_codec_encode(
                &mut *self.context.0,
                &image,
                self.time,
                self.frame_time,
                flags,
            )
        };
        self.context.check(status, "encoding")?;
        self.time += self.frame_time as i64;

        let mut is_keyframe = false;
        let mut position = ptr::null();
        loop {
            // SAFETY: the context is an initialized encoder; the packet stays valid until
            // the next call that encodes.
            let packet =
                unsafe { aom::aom_codec_get_cx_data(&mut *self.context.0, &mut position).as_ref() };
            let Some(packet) = packet else { break };
            if packet.kind != aom::AOM_CODEC_CX_FRAME_PKT {
                continue;
            }
            // SAFETY: a frame packet holds `sz` readable bytes at `buf`.
            let (frame, data) = unsafe {
                let frame = packet.data.frame;
                (
                    frame,
                    std::slice::from_raw_parts(frame.buf.cast::<u8>(), frame.sz),
                )
            };
            out.extend_from_slice(data);
            is_keyframe |= frame.flags & aom::AOM_FRAME_IS_KEY != 0;
        }
        ensure!(!out.is_empty(), "AV1: encoding gave no frame");

        // SAFETY: the context is an initialized encoder, and this control writes one int.
        let status = unsafe {
            aom::aom_codec_control(
                &mut *self.context.0,
                aom::AOME_GET_LAST_QUANTIZER_64 as c_int,
                &mut self.quantizer as *mut c_int,
            )
        };
        self.context.check(status, "reading the quantizer")?;
        Ok(is_keyframe)
    }

    fn settled(&self) -> bool {
        self.quantizer <= SETTLED_QUANTIZER
    }

    fn set_bitrate(&mut self, bits_per_second: u32) -> Result<()> {
        self.config.0.rc_target_bitrate = kilobits(bits_per_second);
        // SAFETY: the context is an initialized encoder and the config the one it started
        // with, apart from the bitrate.
        let status = unsafe { aom::aom_codec_enc_config_set(&mut *self.context.0, &self.config.0) };
        self.context.check(status, "changing the bitrate")
    }
}

pub struct AomDecoder {
    context: Context,
}

impl AomDecoder {
    pub fn new() -> Result<Self> {
        let config = aom::aom_codec_dec_cfg {
            threads: threads_for(1920, 1080),
            w: 0,
            h: 0,
            allow_lowbitdepth: 1,
        };
        let mut context = Box::new(MaybeUninit::<aom::aom_codec_ctx_t>::zeroed());
        // SAFETY: the context is writable and the config complete; the version guards
        // against bindings for another libaom.
        let status = unsafe {
            aom::aom_codec_dec_init_ver(
                context.as_mut_ptr(),
                aom::aom_codec_av1_dx(),
                &config,
                0,
                aom::AOM_DECODER_ABI_VERSION as c_int,
            )
        };
        ensure!(
            status == aom::AOM_CODEC_OK,
            "AV1: starting the decoder failed: {}",
            explain(status)
        );
        // SAFETY: it succeeded, so the context is initialized.
        let mut context = Context(unsafe { context.assume_init() });
        context.control(aom::AV1D_SET_ROW_MT as aom::aome_enc_control_id, 1)?;
        Ok(Self { context })
    }
}

impl VideoDecoder for AomDecoder {
    fn decode(&mut self, frame: &[u8]) -> Result<Decoded<'_>> {
        check_sizes_in(frame)?;
        // SAFETY: the context is an initialized decoder and the slice is only read during
        // the call.
        let status = unsafe {
            aom::aom_codec_decode(
                &mut *self.context.0,
                frame.as_ptr(),
                frame.len(),
                ptr::null_mut(),
            )
        };
        self.context.check(status, "decoding")?;
        let mut position = ptr::null();
        // SAFETY: the context is an initialized decoder. The image stays valid until the
        // next call on the context, which the borrow in the result rules out.
        let image =
            unsafe { aom::aom_codec_get_frame(&mut *self.context.0, &mut position).as_ref() };
        let Some(image) = image else {
            bail!("AV1: the frame has no picture");
        };
        let (width, height) = (image.d_w, image.d_h);
        check_size(width, height)?;
        ensure!(
            image.fmt == aom::AOM_IMG_FMT_I420
                && image.bit_depth == 8
                && image.monochrome == 0
                && image.mc == aom::AOM_CICP_MC_BT_709,
            "AV1: the picture has colors in a form that is not supported"
        );
        let plane = |index: usize, width: u32, height: u32| {
            let stride = usize::try_from(image.stride[index])?;
            let data = image.planes[index];
            ensure!(
                !data.is_null() && stride >= width as usize,
                "AV1: the picture is broken"
            );
            let len = stride * (height as usize - 1) + width as usize;
            // SAFETY: libaom holds `height` rows of `width` bytes in this plane, `stride`
            // apart; the last row is not taken to be padded.
            let data = unsafe { std::slice::from_raw_parts(data, len) };
            Ok(Plane { data, stride })
        };
        Ok(Decoded {
            width,
            height,
            y: plane(0, width, height)?,
            u: plane(1, width / 2, height / 2)?,
            v: plane(2, width / 2, height / 2)?,
            full_range: image.range == aom::AOM_CR_FULL_RANGE,
        })
    }
}

/// Checks every picture size a frame announces, because libaom allocates whatever they say.
/// A size is only ever set in a sequence header, and no picture may exceed the one in force.
fn check_sizes_in(mut frame: &[u8]) -> Result<()> {
    ensure!(!frame.is_empty(), "AV1: an empty frame");
    while !frame.is_empty() {
        let (kind, len) = unit(frame).ok_or_else(|| anyhow::anyhow!("AV1: a broken frame"))?;
        let (this, rest) = frame.split_at(len);
        if kind == aom::OBU_SEQUENCE_HEADER {
            // The other profiles hold colors in full size or more bits, which we never send.
            let payload = this.iter().skip(1).position(|byte| byte & 0x80 == 0);
            let profile = payload
                .and_then(|size_end| this.get(size_end + 2))
                .map(|b| b >> 5);
            ensure!(profile == Some(0), "AV1: the profile is not supported");
            let (width, height) = announced_size(this)?;
            check_size(width, height)?;
        }
        frame = rest;
    }
    Ok(())
}

/// The kind of the unit that data starts with, and its length with its header. Every unit
/// has to say its size and have the short header, as those of our encoder do.
fn unit(data: &[u8]) -> Option<(aom::OBU_TYPE, usize)> {
    let header = *data.first()?;
    let (forbidden, extended, sized) = (header & 0x80, header & 0x04, header & 0x02);
    if forbidden != 0 || extended != 0 || sized == 0 {
        return None;
    }
    let mut at = 1;
    let mut size = 0u64;
    for shift in (0..56).step_by(7) {
        let byte = *data.get(at)?;
        at += 1;
        size |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            let end = at.checked_add(usize::try_from(size).ok()?)?;
            return (end <= data.len()).then_some((aom::OBU_TYPE::from(header >> 3 & 0x0f), end));
        }
    }
    None
}

fn announced_size(sequence_header: &[u8]) -> Result<(u32, u32)> {
    let mut info = MaybeUninit::<aom::aom_codec_stream_info_t>::zeroed();
    // SAFETY: all zeros is a valid value of this plain struct, and says the data has no
    // extra framing. The slice is only read during the call.
    let (status, info) = unsafe {
        let status = aom::aom_codec_peek_stream_info(
            aom::aom_codec_av1_dx(),
            sequence_header.as_ptr(),
            sequence_header.len(),
            info.as_mut_ptr(),
        );
        (status, info.assume_init())
    };
    ensure!(
        status == aom::AOM_CODEC_OK,
        "AV1: a broken header: {}",
        explain(status)
    );
    Ok((info.w, info.h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FrameRate, Quality, Resolution,
        color::{Converter, Pixels, to_pixels},
    };

    /// Something like lines of text in a few colors, which `shift` moves down.
    fn page(width: u32, height: u32, shift: u32) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let (line, row) = ((y + shift) / 20, (y + shift) % 20);
            for x in 0..width {
                let (letter, column) = (x / 10, x % 10);
                let mark = letter.wrapping_mul(2_654_435_761) ^ line.wrapping_mul(40_503);
                let ink = (4..16).contains(&row)
                    && (1..9).contains(&column)
                    && !letter.is_multiple_of(7)
                    && (mark >> (row / 3 * 3 + column / 3)) & 1 == 1;
                let color = match (ink, line % 3) {
                    (false, _) => [14, 14, 14, 0],
                    (true, 0) => [216, 216, 216, 0],
                    (true, 1) => [120, 200, 240, 0],
                    _ => [240, 170, 110, 0],
                };
                data.extend(color);
            }
        }
        data
    }

    fn planes(width: u32, height: u32, data: &[u8]) -> I420 {
        let mut picture = I420::default();
        picture.resize(width, height).unwrap();
        let pixels = Pixels {
            width,
            height,
            stride: width as usize * 4,
            data,
        };
        Converter::default().convert(pixels, &mut picture).unwrap();
        picture
    }

    /// How close the brightness is, in decibels. 40 and more looks the same.
    fn closeness(picture: &I420, decoded: Decoded) -> f64 {
        let width = picture.width() as usize;
        let mut error = 0u64;
        for (a, b) in picture.planes()[0]
            .chunks_exact(width)
            .zip(decoded.y.data.chunks(decoded.y.stride))
        {
            error += a
                .iter()
                .zip(b)
                .map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2))
                .sum::<u64>();
        }
        let mean = error as f64 / picture.planes()[0].len() as f64;
        10. * (255. * 255. / mean.max(1e-9)).log10()
    }

    #[test]
    fn text_is_legible_at_once_and_perfect_when_it_stands_still() {
        let (w, h) = (640, 480);
        let mut encoder = AomEncoder::new(w, h, 30, 1_000_000).unwrap();
        let mut decoder = AomDecoder::new().unwrap();
        let mut data = Vec::new();
        for shift in 0..10 {
            let picture = planes(w, h, &page(w, h, shift * 7));
            let keyframe = encoder.encode(&picture, false, &mut data).unwrap();
            assert_eq!(keyframe, shift == 0);
            let quality = closeness(&picture, decoder.decode(&data).unwrap());
            assert!(quality > 28., "frame {shift} has only {quality} dB");
        }
        let still = planes(w, h, &page(w, h, 63));
        let mut passes = 0;
        let mut quality = 0.;
        while !encoder.settled() {
            encoder.encode(&still, false, &mut data).unwrap();
            quality = closeness(&still, decoder.decode(&data).unwrap());
            passes += 1;
            assert!(passes < 60, "it never settles, at {quality} dB");
        }
        assert!(quality > 38., "it settles at only {quality} dB");
    }

    #[test]
    fn colors_arrive_as_they_were() {
        for color in [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [60, 120, 200, 255],
        ] {
            let picture = planes(64, 64, &color.repeat(64 * 64));
            let mut data = Vec::new();
            let mut encoder = AomEncoder::new(64, 64, 30, 1_000_000).unwrap();
            encoder.encode(&picture, false, &mut data).unwrap();
            let mut decoder = AomDecoder::new().unwrap();
            let decoded = decoder.decode(&data).unwrap();
            assert!(decoded.full_range);
            let back = to_pixels(decoded);
            for (have, want) in back.pixels[..4].iter().zip(color) {
                assert!(
                    have.abs_diff(want) <= 5,
                    "{color:?} became {:?}",
                    &back.pixels[..4]
                );
            }
        }
    }

    #[test]
    fn a_keyframe_can_be_asked_for_and_starts_a_new_decoder() {
        let picture = planes(320, 240, &page(320, 240, 0));
        let mut encoder = AomEncoder::new(320, 240, 60, 500_000).unwrap();
        let mut data = Vec::new();
        assert!(encoder.encode(&picture, false, &mut data).unwrap());
        assert!(!encoder.encode(&picture, false, &mut data).unwrap());
        assert!(AomDecoder::new().unwrap().decode(&data).is_err());
        assert!(encoder.encode(&picture, true, &mut data).unwrap());
        AomDecoder::new().unwrap().decode(&data).unwrap();
        encoder.set_bitrate(100_000).unwrap();
        assert!(!encoder.encode(&picture, false, &mut data).unwrap());
    }

    #[test]
    fn every_quality_can_be_encoded() {
        for resolution in Resolution::ALL {
            for frame_rate in FrameRate::ALL {
                let quality = Quality {
                    resolution,
                    frame_rate,
                };
                let height = resolution.height();
                let width = (height * 16 / 9).next_multiple_of(2);
                let mut picture = I420::default();
                picture.resize(width, height).unwrap();
                let fps = frame_rate.fps();
                let mut encoder = AomEncoder::new(width, height, fps, quality.bitrate()).unwrap();
                let mut data = Vec::new();
                encoder.encode(&picture, false, &mut data).unwrap();
                let mut decoder = AomDecoder::new().unwrap();
                let decoded = decoder.decode(&data).unwrap();
                assert_eq!((decoded.width, decoded.height), (width, height));
            }
        }
    }

    #[test]
    fn small_and_uneven_shapes_work() {
        for (w, h) in [(2, 2), (2, 480), (480, 2), (18, 30), (4096, 16)] {
            let picture = planes(w, h, &page(w, h, 0));
            let mut encoder = AomEncoder::new(w, h, 30, 1_000_000).unwrap();
            let mut decoder = AomDecoder::new().unwrap();
            let mut data = Vec::new();
            for _ in 0..3 {
                encoder.encode(&picture, false, &mut data).unwrap();
                let decoded = decoder.decode(&data).unwrap();
                assert_eq!((decoded.width, decoded.height), (w, h));
            }
        }
        assert!(AomEncoder::new(33, 32, 30, 1_000_000).is_err());
        assert!(AomEncoder::new(0, 32, 30, 1_000_000).is_err());
    }

    #[test]
    fn absurd_sizes_are_refused_before_decoding() {
        // Made by hand: a sequence header for 65536×65536 pixels, after an innocent one.
        // Profile 0, not a still picture, no timing, one operating point at level 0; then
        // 16 bits each for the largest width and height, all ones.
        let mut bits = String::from("000" /* profile */);
        bits += "00"; // not still, a full header
        bits += "0"; // no timing
        bits += "0"; // no display delay
        bits += "00000"; // one operating point
        bits += "000000000000"; // for everything
        bits += "00000"; // its level
        bits += "1111"; // 16 bits for the width
        bits += "1111"; // 16 bits for the height
        bits += &"1".repeat(32);
        bits += &"0".repeat(64);
        let payload: Vec<u8> = bits
            .as_bytes()
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 2).unwrap())
            .collect();
        let mut huge = vec![1 << 3 | 2, payload.len() as u8];
        huge.extend(payload);
        assert_eq!(announced_size(&huge).unwrap(), (65536, 65536));

        let mut data = Vec::new();
        let picture = planes(64, 64, &page(64, 64, 0));
        let mut encoder = AomEncoder::new(64, 64, 30, 1_000_000).unwrap();
        encoder.encode(&picture, false, &mut data).unwrap();
        check_sizes_in(&data).unwrap();
        data.extend(&huge);
        let error = AomDecoder::new().unwrap().decode(&data).unwrap_err();
        assert!(error.to_string().contains("65536"), "{error}");
    }

    #[test]
    fn broken_frames_are_errors_at_worst() {
        let mut data = Vec::new();
        let mut frames = Vec::new();
        let mut encoder = AomEncoder::new(160, 120, 30, 500_000).unwrap();
        for shift in 0..3 {
            let picture = planes(160, 120, &page(160, 120, shift * 5));
            encoder.encode(&picture, false, &mut data).unwrap();
            frames.push(data.clone());
        }
        let mut random = 0x9E37_79B9u32;
        for _ in 0..300 {
            let mut decoder = AomDecoder::new().unwrap();
            for frame in &frames {
                let mut frame = frame.clone();
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                let at = random as usize % frame.len();
                match random >> 30 {
                    0 => frame.truncate(at),
                    1 => frame[at] ^= 1 << (random >> 8 & 7),
                    2 => frame.extend_from_within(at..),
                    _ => frame[at..].fill(random as u8),
                }
                if let Ok(picture) = decoder.decode(&frame) {
                    to_pixels(picture);
                }
            }
        }
    }
}
