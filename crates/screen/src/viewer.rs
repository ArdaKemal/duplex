//! The receiving side: frames come from the network in any order, or not at all, and one
//! thread puts them in order and decodes them.

use crate::{
    EncodedFrame, Picture, ViewEvent, aom::AomDecoder, codec::VideoDecoder, color::to_pixels,
};
use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Frames that wait for the decoder. More than this means it cannot keep up.
const INBOX: usize = 128;
/// Frames kept while an earlier one is missing.
const WINDOW: usize = 24;
/// How long a missing frame may take before it counts as lost.
const PATIENCE: Duration = Duration::from_millis(250);
/// The least time between two requests for a keyframe, and between repeating one that
/// brought nothing.
const ASK_GAP: Duration = Duration::from_millis(500);
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// Someone who cannot keep up still sees something this often.
const SHOW_ANYWAY: Duration = Duration::from_millis(200);
/// How often to look at the clock while something is missing.
const TICK: Duration = Duration::from_millis(50);

/// Decodes the frames of one share until dropped. Dropping waits for the frame at hand.
pub struct Viewer {
    /// Gone only while dropping.
    inbox: Option<Sender<EncodedFrame>>,
    picture: Arc<Mutex<Option<Picture>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Viewer {
    pub fn start(on_event: Arc<dyn Fn(ViewEvent) + Send + Sync>) -> Result<Self> {
        let decoder = AomDecoder::new()?;
        let (inbox, frames) = bounded(INBOX);
        let picture = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let mut worker = Worker {
            frames,
            on_event,
            picture: picture.clone(),
            stop: stop.clone(),
            decoder: Box::new(decoder),
            order: Order::default(),
            ask_at: Instant::now() + ASK_AGAIN,
            asked: None,
            shown: None,
        };
        let worker = thread::Builder::new()
            .name("duplex-screen-view".into())
            .spawn(move || worker.run())
            .context("failed to start the thread for a shared screen")?;
        Ok(Self {
            inbox: Some(inbox),
            picture,
            stop,
            worker: Some(worker),
        })
    }

    /// Frames may come out of order or not at all. Never blocks.
    pub fn push(&self, frame: EncodedFrame) {
        if let Some(inbox) = &self.inbox {
            // One that does not fit is missing later, which is dealt with like a lost one.
            let _ = inbox.try_send(frame);
        }
    }

    /// The newest picture, unless it was already taken. Older ones are skipped.
    pub fn take_picture(&self) -> Option<Picture> {
        self.picture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.inbox = None;
        if let Some(worker) = self.worker.take()
            // The last owner may let go inside of an event.
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

struct Worker {
    frames: Receiver<EncodedFrame>,
    on_event: Arc<dyn Fn(ViewEvent) + Send + Sync>,
    picture: Arc<Mutex<Option<Picture>>>,
    stop: Arc<AtomicBool>,
    decoder: Box<dyn VideoDecoder>,
    order: Order,
    /// When to ask for a keyframe, if there is none until then.
    ask_at: Instant,
    asked: Option<Instant>,
    shown: Option<Instant>,
}

impl Worker {
    fn run(&mut self) {
        loop {
            let received = if self.order.complete() {
                self.frames
                    .recv()
                    .map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                self.frames.recv_timeout(TICK)
            };
            match received {
                Ok(frame) => self.order.push(frame),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Some(frame) = self.order.pop() {
                if self.stop.load(Ordering::Relaxed) {
                    return;
                }
                self.decode(&frame);
            }
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            let now = Instant::now();
            if self.order.give_up(now) {
                self.lost(now);
            }
            if self.order.next.is_none() && now >= self.ask_at {
                self.asked = Some(now);
                self.ask_at = now + ASK_AGAIN;
                (self.on_event)(ViewEvent::NeedsKeyframe);
            }
        }
    }

    /// Nothing can be shown until a keyframe comes.
    fn lost(&mut self, now: Instant) {
        self.order = Order::default();
        self.ask_at = self.asked.map_or(now, |asked| now.max(asked + ASK_GAP));
    }

    fn decode(&mut self, frame: &EncodedFrame) {
        let now = Instant::now();
        // Only the last of several waiting ones is worth turning into pixels.
        let behind = self.order.ready() || !self.frames.is_empty();
        let skip = behind && self.shown.is_some_and(|shown| now < shown + SHOW_ANYWAY);
        let picture = match self.decoder.decode(&frame.data) {
            Ok(_) if skip => return,
            Ok(decoded) => to_pixels(decoded),
            Err(error) => {
                duplex_core::log_warn!("screen", "frame {}: {error:#}", frame.seq);
                self.lost(now);
                match AomDecoder::new() {
                    Ok(decoder) => self.decoder = Box::new(decoder),
                    Err(error) => duplex_core::log_warn!("screen", "{error:#}"),
                }
                return;
            }
        };
        self.shown = Some(now);
        *self.picture.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture);
        (self.on_event)(ViewEvent::Picture);
    }
}

/// Puts frames in order. Numbers wrap around, so they are only ever compared by how far
/// apart they are.
#[derive(Default)]
struct Order {
    /// The frame to decode next; none until a keyframe comes.
    next: Option<u32>,
    /// Frames that came before their turn.
    early: Vec<EncodedFrame>,
    /// Since when the next one is missing though later ones are here.
    missing: Option<Instant>,
}

/// How far `seq` is after `from`, or before it if negative.
fn ahead(seq: u32, from: u32) -> i32 {
    seq.wrapping_sub(from) as i32
}

impl Order {
    fn push(&mut self, frame: EncodedFrame) {
        let seq = frame.seq;
        if self.next.is_some_and(|next| ahead(seq, next) < 0)
            || self.early.iter().any(|f| f.seq == seq)
        {
            return;
        }
        if frame.keyframe {
            // Whatever is before it does not matter anymore, here or still on its way.
            self.next = Some(seq);
            self.early.retain(|f| ahead(f.seq, seq) > 0);
        }
        self.early.push(frame);
        // Frames can overtake the keyframe they need, but only so far.
        if self.next.is_none() && self.early.len() > WINDOW {
            let oldest = (0..self.early.len()).min_by_key(|&i| ahead(self.early[i].seq, seq));
            if let Some(oldest) = oldest {
                self.early.swap_remove(oldest);
            }
        }
    }

    fn position(&self) -> Option<usize> {
        let next = self.next?;
        self.early.iter().position(|f| f.seq == next)
    }

    fn ready(&self) -> bool {
        self.position().is_some()
    }

    fn pop(&mut self) -> Option<EncodedFrame> {
        let frame = self.early.swap_remove(self.position()?);
        self.next = Some(frame.seq.wrapping_add(1));
        self.missing = None;
        Some(frame)
    }

    /// Whether nothing is missing right now.
    fn complete(&self) -> bool {
        self.next.is_some() && self.early.is_empty()
    }

    /// Whether the next frame has to be given up on. Call when no more can be popped.
    fn give_up(&mut self, now: Instant) -> bool {
        if self.next.is_none() || self.early.is_empty() {
            return false;
        }
        let missing = *self.missing.get_or_insert(now);
        now >= missing + PATIENCE || self.early.len() >= WINDOW
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        aom::AomEncoder,
        codec::{I420, VideoEncoder},
    };
    use bytes::Bytes;
    use std::sync::mpsc::{Receiver as Events, channel};

    fn frame(seq: u32, keyframe: bool) -> EncodedFrame {
        EncodedFrame {
            seq,
            keyframe,
            data: Bytes::new(),
        }
    }

    fn popped(order: &mut Order) -> Vec<u32> {
        std::iter::from_fn(|| order.pop()).map(|f| f.seq).collect()
    }

    #[test]
    fn frames_are_put_in_order_across_the_wrap() {
        let mut order = Order::default();
        let start = u32::MAX - 1;
        // These two overtake their keyframe.
        order.push(frame(u32::MAX, false));
        order.push(frame(1, false));
        assert!(popped(&mut order).is_empty());
        order.push(frame(start, true));
        assert_eq!(popped(&mut order), [start, u32::MAX]);
        assert!(!order.complete());
        order.push(frame(u32::MAX, false));
        order.push(frame(0, false));
        assert_eq!(popped(&mut order), [0, 1]);
        assert!(order.complete());
    }

    #[test]
    fn a_missing_frame_is_waited_for_and_then_given_up_on() {
        let mut order = Order::default();
        order.push(frame(0, true));
        order.push(frame(2, false));
        assert_eq!(popped(&mut order), [0]);
        let now = Instant::now();
        assert!(!order.give_up(now));
        assert!(!order.give_up(now + PATIENCE / 2));
        assert!(order.give_up(now + PATIENCE));
        // A keyframe further on makes up for it.
        order.push(frame(5, true));
        assert_eq!(popped(&mut order), [5]);
        assert!(order.complete());
    }

    #[test]
    fn little_is_kept_while_there_is_no_keyframe() {
        let mut order = Order::default();
        for seq in 0..500 {
            order.push(frame(seq, false));
        }
        assert_eq!(order.early.len(), WINDOW);
        assert!(order.early.iter().all(|f| f.seq >= 500 - WINDOW as u32));
    }

    const SOON: Duration = Duration::from_secs(20);

    fn viewer() -> (Viewer, Events<ViewEvent>) {
        let (tx, events) = channel();
        let on_event = Arc::new(move |event| {
            let _ = tx.send(event);
        });
        (Viewer::start(on_event).unwrap(), events)
    }

    /// Frames of a small picture that gets brighter.
    fn stream(count: u8, keyframe_at: u8) -> Vec<EncodedFrame> {
        let mut encoder = AomEncoder::new(128, 96, 30, 1_000_000).unwrap();
        let mut picture = I420::default();
        picture.resize(128, 96).unwrap();
        for plane in picture.planes_mut() {
            plane.fill(128);
        }
        (0..count)
            .map(|i| {
                picture.planes_mut()[0].fill(40 + i * 15);
                let mut data = Vec::new();
                let keyframe = encoder
                    .encode(&picture, i == keyframe_at, &mut data)
                    .unwrap();
                EncodedFrame {
                    seq: i.into(),
                    keyframe,
                    data: data.into(),
                }
            })
            .collect()
    }

    #[test]
    fn a_lost_frame_asks_for_one_keyframe_and_recovers_with_it() {
        let (viewer, events) = viewer();
        let frames = stream(8, 6);
        viewer.push(frames[0].clone());
        assert_eq!(events.recv_timeout(SOON), Ok(ViewEvent::Picture));
        assert_eq!(viewer.take_picture().unwrap().width, 128);
        assert!(viewer.take_picture().is_none());
        // The second one is lost.
        for frame in &frames[2..6] {
            viewer.push(frame.clone());
        }
        assert_eq!(events.recv_timeout(SOON), Ok(ViewEvent::NeedsKeyframe));
        assert!(events.recv_timeout(ASK_GAP).is_err(), "it asks only once");
        assert!(viewer.take_picture().is_none());

        viewer.push(frames[7].clone());
        viewer.push(frames[6].clone());
        assert_eq!(events.recv_timeout(SOON), Ok(ViewEvent::Picture));
        // The last one may already have replaced it, or still be on its way.
        let gray = 40 + 7 * 15;
        let end = Instant::now() + SOON;
        loop {
            assert!(Instant::now() < end, "the last picture never came");
            if viewer
                .take_picture()
                .is_some_and(|p| p.pixels[0].abs_diff(gray) < 6)
            {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn garbage_is_survived() {
        let (viewer, events) = viewer();
        let good = stream(2, 0);
        for (seq, data) in [
            vec![],
            vec![0; 100],
            vec![0xff; 5000],
            good[0].data[..good[0].data.len() / 2].to_vec(),
        ]
        .into_iter()
        .enumerate()
        {
            viewer.push(EncodedFrame {
                seq: seq as u32,
                keyframe: true,
                data: data.into(),
            });
        }
        assert_eq!(events.recv_timeout(SOON), Ok(ViewEvent::NeedsKeyframe));
        viewer.push(EncodedFrame {
            seq: 10,
            ..good[0].clone()
        });
        while events.recv_timeout(SOON).unwrap() != ViewEvent::Picture {}
        assert!(viewer.take_picture().is_some());
    }
}
