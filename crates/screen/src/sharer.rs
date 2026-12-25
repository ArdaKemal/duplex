//! The sending side: capture hands over its newest picture, and one thread encodes it.

use crate::{
    EncodedFrame, Quality, ShareEvent, SourceId,
    aom::AomEncoder,
    codec::{I420, VideoEncoder},
    color::{Converter, Pixels, target_size},
};
use anyhow::{Context, Result};
use bytes::Bytes;
use duplex_capture::{Capture, Event, Frame, Options};
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Keyframes are large, and everyone who watches gets each of them.
const KEYFRAME_GAP: Duration = Duration::from_millis(300);
/// A window being resized has a new size in every frame, and each one takes a new encoder
/// and a keyframe.
const RESIZE_GAP: Duration = Duration::from_millis(250);

type OnFrame = Box<dyn FnMut(Event<'_>) + Send>;
/// Starts a capture, which runs until what this returns is dropped. Tests bring their own.
type Start<C> = Box<dyn FnMut(Options, OnFrame) -> Result<C> + Send>;

/// Captures and encodes a source until dropped. Dropping waits for the frame at hand, so do
/// it away from a UI thread too.
pub struct Sharer {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    latest: Shot,
    /// `latest` has not been taken yet.
    fresh: bool,
    keyframe: bool,
    watched: bool,
    quality: Quality,
    limit: Option<u32>,
    ended: bool,
    stop: bool,
}

/// A copy of what was captured last.
#[derive(Default)]
struct Shot {
    width: u32,
    height: u32,
    stride: usize,
    data: Vec<u8>,
}

impl Shot {
    fn copy(&mut self, frame: &Frame) {
        self.width = frame.width;
        self.height = frame.height;
        self.stride = frame.stride;
        self.data.clear();
        self.data.extend_from_slice(frame.pixels);
    }

    fn pixels(&self) -> Pixels<'_> {
        Pixels {
            width: self.width,
            height: self.height,
            stride: self.stride,
            data: &self.data,
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.changed.notify_one();
    }

    /// What the capture calls with its events. Copies before it takes the lock, so nothing
    /// waits for a large picture.
    fn listener(self: &Arc<Self>) -> OnFrame {
        let shared = self.clone();
        let mut spare = Shot::default();
        Box::new(move |event| match event {
            // A window on its way in or out. The picture before it stays.
            Event::Frame(frame) if frame.width < 2 || frame.height < 2 => {}
            Event::Frame(frame) => {
                spare.copy(&frame);
                shared.change(|s| {
                    std::mem::swap(&mut s.latest, &mut spare);
                    s.fresh = true;
                });
            }
            Event::Ended => shared.change(|s| s.ended = true),
        })
    }
}

impl Sharer {
    /// Waits until the capture runs, which may be until the person has picked a source in
    /// the system's dialog, so never call it on a UI thread.
    pub fn start(
        source: Option<SourceId>,
        quality: Quality,
        on_event: Arc<dyn Fn(ShareEvent) + Send + Sync>,
    ) -> Result<Self> {
        // Starting over would bring the system's dialog back, so there the capture runs at
        // the highest rate from the start, and slower ones leave frames out.
        let once = duplex_capture::system_picks();
        let start = Box::new(move |mut options: Options, on_frame: OnFrame| {
            if once {
                options.fps = 60;
            }
            Capture::start(source.as_ref(), options, on_frame)
        });
        Self::with_capture(start, !once, quality, on_event)
    }

    /// `restart` is whether the capture may be started again for another frame rate.
    fn with_capture<C: 'static>(
        mut start: Start<C>,
        restart: bool,
        quality: Quality,
        on_event: Arc<dyn Fn(ShareEvent) + Send + Sync>,
    ) -> Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                latest: Shot::default(),
                fresh: false,
                keyframe: false,
                watched: true,
                quality,
                limit: None,
                ended: false,
                stop: false,
            }),
            changed: Condvar::new(),
        });
        let (started_tx, started) = mpsc::channel();
        let worker_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("duplex-screen-share".into())
            .spawn(move || {
                // It lives on this thread alone, so it does not have to be able to move.
                let capture = match start(options(quality), worker_shared.listener()) {
                    Ok(capture) => capture,
                    Err(error) => {
                        let _ = started_tx.send(Err(error));
                        return;
                    }
                };
                let _ = started_tx.send(Ok(()));
                let mut worker = Worker::new(worker_shared, on_event);
                let end = worker.run(capture, restart.then_some(start), quality);
                // The capture is gone by now.
                if let Some(end) = end {
                    (worker.on_event)(ShareEvent::Ended(end.err().map(|e| format!("{e:#}"))));
                }
            })
            .context("failed to start the screen sharing thread")?;
        let sharer = Self {
            shared,
            worker: Some(worker),
        };
        started.recv().context("screen sharing did not start")??;
        Ok(sharer)
    }

    /// Makes the next frame a keyframe, sent even if the picture does not change: someone
    /// started watching or lost a frame. Never blocks.
    pub fn request_keyframe(&self) {
        self.shared.change(|s| s.keyframe = true);
    }

    /// Encoding stops while nobody watches. On at first; turning it on makes a keyframe.
    /// Never blocks.
    pub fn set_watched(&self, watched: bool) {
        self.shared.change(|s| {
            s.keyframe |= watched && !s.watched;
            s.watched = watched;
        });
    }

    /// Never blocks.
    pub fn set_quality(&self, quality: Quality) {
        self.shared.change(|s| s.quality = quality);
    }

    /// Caps the bits per second below what the quality would use, for a connection that
    /// cannot keep up; `None` lifts it. Never blocks.
    pub fn set_bitrate_limit(&self, limit: Option<u32>) {
        self.shared.change(|s| s.limit = limit);
    }
}

impl Drop for Sharer {
    fn drop(&mut self) {
        self.shared.change(|s| s.stop = true);
        if let Some(worker) = self.worker.take()
            // The last owner may let go inside of an event.
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

fn options(quality: Quality) -> Options {
    Options {
        fps: quality.frame_rate.fps(),
        cursor: true,
    }
}

fn interval(quality: Quality) -> Duration {
    Duration::from_secs(1) / quality.frame_rate.fps()
}

/// An encoder and what it was made for.
struct Active {
    encoder: Box<dyn VideoEncoder>,
    size: (u32, u32),
    quality: Quality,
    bitrate: u32,
    since: Instant,
}

/// What to do next.
struct Job {
    keyframe: bool,
    quality: Quality,
    bitrate: u32,
}

struct Worker {
    shared: Arc<Shared>,
    on_event: Arc<dyn Fn(ShareEvent) + Send + Sync>,
    source: Shot,
    /// `source` has not been encoded yet.
    dirty: bool,
    converter: Converter,
    picture: I420,
    active: Option<Active>,
    /// How many more times to encode a picture that does not change, to make it sharper.
    refine: u32,
    seq: u32,
    last: Option<Instant>,
    last_keyframe: Option<Instant>,
}

impl Worker {
    fn new(shared: Arc<Shared>, on_event: Arc<dyn Fn(ShareEvent) + Send + Sync>) -> Self {
        Self {
            shared,
            on_event,
            source: Shot::default(),
            dirty: false,
            converter: Converter::default(),
            picture: I420::default(),
            active: None,
            refine: 0,
            seq: 0,
            last: None,
            last_keyframe: None,
        }
    }

    /// Encodes until told to stop, which gives `None`, or until the source is gone or
    /// something fails.
    fn run<C>(
        &mut self,
        mut capture: C,
        mut restart: Option<Start<C>>,
        mut captured: Quality,
    ) -> Option<Result<()>> {
        loop {
            let job = match self.next_job()? {
                Ok(job) => job,
                Err(Ended) => return Some(Ok(())),
            };
            if job.quality.frame_rate != captured.frame_rate {
                captured = job.quality;
                if let Some(start) = &mut restart {
                    // The new one first, so a source that is hard to get is not lost.
                    match start(options(captured), self.shared.listener()) {
                        Ok(new) => capture = new,
                        Err(error) => {
                            duplex_core::log_warn!("screen", "frame rate not changed: {error:#}");
                        }
                    }
                }
            }
            if let Err(error) = self.encode(job) {
                drop(capture);
                return Some(Err(error));
            }
        }
    }

    /// Waits for something to encode, and until it is time for it.
    fn next_job(&mut self) -> Option<Result<Job, Ended>> {
        let shared = self.shared.clone();
        let mut state = shared.lock();
        loop {
            if state.stop {
                return None;
            }
            if state.ended {
                return Some(Err(Ended));
            }
            let quality = state.quality;
            let changed = self.active.as_ref().is_some_and(|a| a.quality != quality);
            let picture = state.fresh || self.dirty;
            // Until the first picture there is nothing to make a keyframe of.
            let keyframe = state.keyframe && (picture || self.active.is_some());
            if !state.watched || !(picture || keyframe || changed || self.refine > 0) {
                state = shared
                    .changed
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner());
                continue;
            }

            let now = Instant::now();
            let after = |last: Option<Instant>, gap| last.map_or(now, |last: Instant| last + gap);
            let keyframe_due = after(self.last_keyframe, KEYFRAME_GAP);
            // The capture already keeps to the frame rate, give or take a little.
            let mut due = after(self.last, interval(quality) * 3 / 4);
            if !(picture || changed || self.refine > 0) {
                due = due.max(keyframe_due);
            }
            if self.dirty
                && let Some(active) = &self.active
            {
                // Held back by `encode` while its size keeps changing.
                due = due.max(active.since + RESIZE_GAP);
            }
            if due > now {
                let (guard, _) = shared
                    .changed
                    .wait_timeout(state, due - now)
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
                continue;
            }

            if state.fresh {
                state.fresh = false;
                std::mem::swap(&mut state.latest, &mut self.source);
                self.dirty = true;
            }
            let keyframe = keyframe && now >= keyframe_due;
            if keyframe {
                state.keyframe = false;
            }
            let bitrate = quality.bitrate();
            return Some(Ok(Job {
                keyframe,
                quality,
                bitrate: state.limit.map_or(bitrate, |limit| limit.min(bitrate)),
            }));
        }
    }

    fn encode(&mut self, job: Job) -> Result<()> {
        let now = Instant::now();
        let source = self.source.pixels();
        let size = target_size(source.width, source.height, job.quality.resolution.height());
        if let Some(active) = &self.active
            && active.size != size
            && active.quality == job.quality
            && now < active.since + RESIZE_GAP
        {
            self.dirty = true;
            if job.keyframe {
                self.shared.lock().keyframe = true;
            }
            return Ok(());
        }

        let fits = |a: &Active| a.size == size && a.quality.frame_rate == job.quality.frame_rate;
        let new = !self.active.as_ref().is_some_and(fits);
        if new {
            let fps = job.quality.frame_rate.fps();
            self.active = Some(Active {
                encoder: Box::new(AomEncoder::new(size.0, size.1, fps, job.bitrate)?),
                size,
                quality: job.quality,
                bitrate: job.bitrate,
                since: now,
            });
            self.picture.resize(size.0, size.1)?;
        }
        if new || self.dirty {
            self.converter.convert(source, &mut self.picture)?;
            // About a second's worth.
            self.refine = job.quality.frame_rate.fps();
        }
        self.dirty = false;
        let Some(active) = &mut self.active else {
            return Ok(());
        };
        active.quality = job.quality;
        if active.bitrate != job.bitrate {
            active.encoder.set_bitrate(job.bitrate)?;
            active.bitrate = job.bitrate;
        }

        let mut data = Vec::new();
        let keyframe = active
            .encoder
            .encode(&self.picture, job.keyframe || new, &mut data)?;
        self.refine = if active.encoder.settled() {
            0
        } else {
            self.refine.saturating_sub(1)
        };
        self.last = Some(now);
        if keyframe {
            self.last_keyframe = Some(now);
        }
        let seq = self.seq;
        self.seq = seq.wrapping_add(1);
        (self.on_event)(ShareEvent::Frame(EncodedFrame {
            seq,
            keyframe,
            data: Bytes::from(data),
        }));
        Ok(())
    }
}

/// The source is gone.
struct Ended;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FrameRate, Resolution, aom::AomDecoder, codec::VideoDecoder};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};

    const SOON: Duration = Duration::from_secs(20);

    /// A screen that shows what a test tells it to.
    struct Fake {
        sharer: Sharer,
        events: Receiver<ShareEvent>,
        /// The listener of each capture that was started, and its frame rate.
        captures: Receiver<(u32, OnFrame)>,
    }

    impl Fake {
        fn start(quality: Quality) -> (Self, OnFrame) {
            let (starts, captures) = channel();
            let (tx, events) = channel();
            let start = Box::new(move |options: Options, listener| {
                let _ = starts.send((options.fps, listener));
                Ok(())
            });
            let on_event = Arc::new(move |event| {
                let _ = tx.send(event);
            });
            let sharer = Sharer::with_capture(start, true, quality, on_event).unwrap();
            let (fps, listener) = captures.recv().unwrap();
            assert_eq!(fps, quality.frame_rate.fps());
            let fake = Self {
                sharer,
                events,
                captures,
            };
            (fake, listener)
        }

        fn frame(&self) -> EncodedFrame {
            match self.events.recv_timeout(SOON).expect("a frame") {
                ShareEvent::Frame(frame) => frame,
                ShareEvent::Ended(why) => panic!("ended: {why:?}"),
            }
        }

        /// Skips frames up to the next keyframe.
        fn keyframe(&self) -> EncodedFrame {
            loop {
                let frame = self.frame();
                if frame.keyframe {
                    return frame;
                }
            }
        }

        /// Waits until nothing more comes.
        fn quiet(&self) {
            let quiet = Duration::from_millis(700);
            while self.events.recv_timeout(quiet) != Err(RecvTimeoutError::Timeout) {}
        }
    }

    impl PartialEq for ShareEvent {
        fn eq(&self, _: &Self) -> bool {
            false
        }
    }

    impl std::fmt::Debug for ShareEvent {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a share event")
        }
    }

    fn show(listener: &mut OnFrame, width: u32, height: u32, gray: u8) {
        let pixels = vec![gray; (width * height * 4) as usize];
        listener(Event::Frame(Frame {
            width,
            height,
            stride: width as usize * 4,
            pixels: &pixels,
        }));
    }

    fn size(frame: &EncodedFrame) -> (u32, u32) {
        let mut decoder = AomDecoder::new().unwrap();
        let picture = decoder.decode(&frame.data).unwrap();
        (picture.width, picture.height)
    }

    fn small() -> Quality {
        Quality {
            resolution: Resolution::P480,
            frame_rate: FrameRate::Fps60,
        }
    }

    #[test]
    fn a_still_picture_is_sent_once_and_again_when_someone_asks() {
        let (fake, mut screen) = Fake::start(small());
        show(&mut screen, 320, 240, 90);
        let first = fake.frame();
        assert!(first.keyframe && first.seq == 0);
        assert_eq!(size(&first), (320, 240));
        fake.quiet();

        fake.sharer.request_keyframe();
        assert!(fake.frame().keyframe);
        fake.quiet();
    }

    #[test]
    fn nothing_is_encoded_while_nobody_watches() {
        let (fake, mut screen) = Fake::start(small());
        fake.sharer.set_watched(false);
        show(&mut screen, 320, 240, 90);
        show(&mut screen, 320, 240, 10);
        let wait = Duration::from_millis(300);
        assert!(fake.events.recv_timeout(wait).is_err());

        fake.sharer.set_watched(true);
        let frame = fake.frame();
        let mut decoder = AomDecoder::new().unwrap();
        let picture = decoder.decode(&frame.data).unwrap();
        assert!(picture.y.data[0].abs_diff(10) < 4, "it must be the newest");
    }

    #[test]
    fn a_new_size_or_quality_starts_over_with_a_keyframe() {
        let (fake, mut screen) = Fake::start(small());
        show(&mut screen, 320, 240, 90);
        assert_eq!(size(&fake.keyframe()), (320, 240));
        show(&mut screen, 1, 0, 90);
        // The window is dragged larger; only where it ends up has to arrive.
        for width in (322..=400).step_by(2) {
            show(&mut screen, width, 720, 90);
        }
        while size(&fake.keyframe()) != (266, 480) {}

        fake.sharer.set_quality(Quality {
            resolution: Resolution::P720,
            frame_rate: FrameRate::Fps30,
        });
        assert_eq!(size(&fake.keyframe()), (400, 720));
        let (fps, _screen) = fake.captures.recv_timeout(SOON).unwrap();
        assert_eq!(fps, 30);
    }

    #[test]
    fn numbers_go_on_through_every_change() {
        let (fake, mut screen) = Fake::start(small());
        for step in 0..12u8 {
            show(&mut screen, 200 + u32::from(step / 6) * 100, 200, step * 20);
            if step == 8 {
                fake.sharer.set_bitrate_limit(Some(200_000));
            }
            assert_eq!(fake.frame().seq, step.into());
        }
    }

    #[test]
    fn a_source_that_is_gone_ends_the_share_once() {
        let (fake, mut screen) = Fake::start(small());
        screen(Event::Ended);
        let event = fake.events.recv_timeout(SOON).unwrap();
        assert!(matches!(event, ShareEvent::Ended(None)));
        fake.sharer.request_keyframe();
        assert!(
            fake.events
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );
    }

    #[test]
    fn a_capture_that_does_not_start_is_an_error() {
        let start: Start<()> = Box::new(|_, _| anyhow::bail!("no permission"));
        let result = Sharer::with_capture(start, true, small(), Arc::new(|_| {}));
        let error = result.err().expect("an error");
        assert_eq!(error.to_string(), "no permission");
    }
}
