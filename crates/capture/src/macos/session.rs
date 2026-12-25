//! A running capture of one screen or window.

use super::list::{Target, failed};
use crate::{
    Event, Frame, OnEvent, Options,
    latest::{Latest, Over},
};
use anyhow::{Context, Result, ensure};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_foundation::{CFDictionary, CFRetained, CGRect};
use objc2_core_graphics::{CGRectMakeWithDictionaryRepresentation, kCGColorSpaceSRGB};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use objc2_screen_capture_kit::{
    SCFrameStatus, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoContentRect,
    SCStreamFrameInfoContentScale, SCStreamFrameInfoScaleFactor, SCStreamFrameInfoStatus,
    SCStreamOutput, SCStreamOutputType,
};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

/// One being read, one waiting to be, and two for the system to draw into.
const BUFFERS: isize = 4;
/// A window's size in points rarely comes out as whole pixels.
const ROUNDING: usize = 2;

/// A buffer that goes back to the system as soon as it is dropped.
pub struct Picture {
    pixels: CFRetained<CVPixelBuffer>,
    part: Part,
}

// SAFETY: pixel buffers may be used from any thread, and a picture has one owner at a time.
unsafe impl Send for Picture {}

/// Where the source is in a buffer, in pixels, and how large it really is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    full: (usize, usize),
}

impl Part {
    /// `rect` is in points of the buffer, `pixels` is how many make up a point, and `shrunk`
    /// is how much smaller than it is the source was drawn to fit.
    fn new(rect: CGRect, pixels: f64, shrunk: f64, buffer: (usize, usize)) -> Self {
        let pixels = if pixels > 0. { pixels } else { 1. };
        let shrunk = if shrunk > 0. { shrunk } else { 1. };
        let x = ((rect.origin.x * pixels).round() as usize).min(buffer.0);
        let y = ((rect.origin.y * pixels).round() as usize).min(buffer.1);
        let (width, height) = (rect.size.width * pixels, rect.size.height * pixels);
        Self {
            x,
            y,
            width: (width.round() as usize).min(buffer.0 - x),
            height: (height.round() as usize).min(buffer.1 - y),
            full: (
                (width / shrunk).round() as usize,
                (height / shrunk).round() as usize,
            ),
        }
    }
}

struct Ivars {
    latest: Arc<Latest<Picture>>,
}

define_class!(
    // SAFETY: NSObject has no requirements for subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "DuplexCaptureOutput"]
    #[ivars = Ivars]
    struct Output;

    // SAFETY: nothing to uphold.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the signature is the one of the protocol.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Screen
                && let Some(picture) = picture(sample)
            {
                self.ivars().latest.put(picture);
            }
        }
    }

    // SAFETY: the signature is the one of the protocol.
    unsafe impl SCStreamDelegate for Output {
        /// Also when the person stops it from the menu bar.
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _: &SCStream, _: &NSError) {
            self.ivars().latest.finish(Over::Ended);
        }
    }
);

/// What came, if it is a new picture and not just a note that nothing changed.
fn picture(sample: &CMSampleBuffer) -> Option<Picture> {
    // SAFETY: reads a live sample. Its attachments are an array of dictionaries whose keys
    // are strings, as documented; the values are checked below.
    let (pixels, info) = unsafe {
        let info = sample.sample_attachments_array(false)?;
        if info.count() == 0 {
            return None;
        }
        let info = info
            .value_at_index(0)
            .cast::<NSDictionary<NSString, AnyObject>>();
        let info = Retained::retain(info.cast_mut())?;
        (sample.image_buffer()?, info)
    };
    let number = |key: &NSString| info.objectForKey(key)?.downcast::<NSNumber>().ok();
    // SAFETY: constants of the framework.
    let (status, scale, shrunk, rect) = unsafe {
        (
            SCStreamFrameInfoStatus,
            SCStreamFrameInfoScaleFactor,
            SCStreamFrameInfoContentScale,
            SCStreamFrameInfoContentRect,
        )
    };
    if number(status)?.integerValue() != SCFrameStatus::Complete.0 {
        return None;
    }
    let buffer = (
        CVPixelBufferGetWidth(&pixels),
        CVPixelBufferGetHeight(&pixels),
    );
    let content = info
        .objectForKey(rect)
        .and_then(|o| o.downcast::<NSDictionary>().ok())
        .and_then(|dict| {
            let mut rect = CGRect::default();
            // SAFETY: NSDictionary and CFDictionary are the same thing to the system, and the
            // function itself checks what is in it.
            unsafe {
                let dict = &*Retained::as_ptr(&dict).cast::<CFDictionary>();
                CGRectMakeWithDictionaryRepresentation(Some(dict), &mut rect)
            }
            .then_some(rect)
        });
    let value = |key| number(key).map_or(1., |n| n.doubleValue());
    let part = match content {
        Some(rect) => Part::new(rect, value(scale), value(shrunk), buffer),
        None => Part {
            x: 0,
            y: 0,
            width: buffer.0,
            height: buffer.1,
            full: buffer,
        },
    };
    Some(Picture { pixels, part })
}

pub struct Session {
    stream: Retained<SCStream>,
    config: Retained<SCStreamConfiguration>,
    /// The size asked for.
    size: (usize, usize),
    /// Follows the size of a window; a screen keeps the one it started with.
    window: bool,
    /// Where pictures come in, one after the other.
    queue: DispatchRetained<DispatchQueue>,
    /// The stream does not keep these alive.
    _output: Retained<Output>,
}

impl Session {
    pub fn open(target: Target, options: Options, latest: &Arc<Latest<Picture>>) -> Result<Self> {
        let found = target.find()?;
        let output = Output::alloc().set_ivars(Ivars {
            latest: latest.clone(),
        });
        // SAFETY: the initializer of NSObject.
        let output: Retained<Output> = unsafe { msg_send![super(output), init] };
        let queue = DispatchQueue::new("duplex.capture", None);
        // SAFETY: plain setters and initializers with live arguments; the output lives as
        // long as the stream, see `Session`.
        let (stream, config) = unsafe {
            let config = SCStreamConfiguration::new();
            config.setWidth(found.width);
            config.setHeight(found.height);
            config.setPixelFormat(kCVPixelFormatType_32BGRA);
            config.setColorSpaceName(kCGColorSpaceSRGB);
            config.setMinimumFrameInterval(CMTime::new(1, options.fps as i32));
            config.setShowsCursor(options.cursor);
            config.setQueueDepth(BUFFERS);
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &found.filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| failed(Some(&e)))?;
            (stream, config)
        };
        let (tell, told) = mpsc::channel();
        let started = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: null, or an error that is valid during this call.
            let error = unsafe { error.as_ref() };
            let _ = tell.send(error.map_or(Ok(()), |e| Err(failed(Some(e)))));
        });
        // SAFETY: the block takes what this passes, and only holds a sender.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&started)) };
        drop(started);
        told.recv().context("the capture did not start")??;
        Ok(Self {
            stream,
            config,
            size: (found.width, found.height),
            window: matches!(target, Target::Window(_)),
            queue,
            _output: output,
        })
    }

    pub fn show(&mut self, picture: &Picture, on_event: &mut OnEvent) -> Result<bool> {
        let Picture { pixels, part } = picture;
        if self.window {
            self.follow(part.full);
        }
        if part.width == 0 || part.height == 0 {
            return Ok(false);
        }
        let read = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: a live buffer, unlocked below with the same flags.
        let locked = unsafe { CVPixelBufferLockBaseAddress(pixels, read) };
        ensure!(locked == 0, "a picture that cannot be read");
        let base = CVPixelBufferGetBaseAddress(pixels)
            .cast::<u8>()
            .cast_const();
        let stride = CVPixelBufferGetBytesPerRow(pixels);
        let len = stride * CVPixelBufferGetHeight(pixels);
        let shown = if base.is_null() {
            Ok(false)
        } else {
            // SAFETY: a locked BGRA buffer has this many bytes, and stays until unlocked.
            let all = unsafe { std::slice::from_raw_parts(base, len) };
            // Within the buffer, see `Part::new`.
            let from = &all[part.y * stride + part.x * 4..];
            Frame::new(part.width as u32, part.height as u32, stride, from).map(|frame| {
                on_event(Event::Frame(frame));
                true
            })
        };
        // SAFETY: locked above, and the bytes are not used anymore.
        unsafe { CVPixelBufferUnlockBaseAddress(pixels, read) };
        shown
    }

    /// Asks for pictures as large as the window is now. Until they come, a window that grew
    /// is drawn smaller, and one that shrank fills a part.
    fn follow(&mut self, full: (usize, usize)) {
        let near = |a: usize, b: usize| a.abs_diff(b) <= ROUNDING;
        if full.0 == 0 || full.1 == 0 || near(full.0, self.size.0) && near(full.1, self.size.1) {
            return;
        }
        self.size = full;
        // SAFETY: plain setters, and an update that needs no answer.
        unsafe {
            self.config.setWidth(full.0);
            self.config.setHeight(full.1);
            self.stream
                .updateConfiguration_completionHandler(&self.config, None);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let (tell, told) = mpsc::channel();
        let stopped = RcBlock::new(move |_: *mut NSError| {
            let _ = tell.send(());
        });
        // SAFETY: the block takes what this passes, and only holds a sender.
        unsafe { self.stream.stopCaptureWithCompletionHandler(Some(&stopped)) };
        drop(stopped);
        let _ = told.recv_timeout(Duration::from_secs(2));
        // Whatever still runs there uses the output.
        self.queue.exec_sync(|| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CGPoint, CGSize};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
        CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
    }

    #[test]
    fn a_window_that_grew_is_known_in_its_full_size() {
        // 1000 points at two pixels each, drawn at half size into 1000 pixels.
        let part = Part::new(rect(0., 0., 500., 250.), 2., 0.5, (1000, 800));
        assert_eq!((part.width, part.height), (1000, 500));
        assert_eq!(part.full, (2000, 1000));
    }

    #[test]
    fn a_part_never_reaches_past_the_buffer() {
        let part = Part::new(rect(10., 0., 500.4, 400.), 2., 1., (1000, 700));
        assert_eq!((part.x, part.width, part.height), (20, 980, 700));
        assert_eq!(part.full, (1001, 800));
    }
}
