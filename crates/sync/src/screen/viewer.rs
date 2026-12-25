//! Sends one share to one viewer, on a task of its own so nobody waits for anybody else.
use super::*;
use rate::{INTERVAL, Rate, patience};
use std::{collections::VecDeque, future::Future, pin::Pin, task::Poll, time::Instant};

/// Frames on their way at once. Peers allow more streams than this, so there are always some
/// left for files.
const MAX_STREAMS: usize = 64;
/// Bytes on their way at once. Below the connection's send buffer, which would otherwise
/// fill up and block every other stream.
const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct Frame {
    pub seq: u32,
    pub keyframe: bool,
    pub data: Bytes,
}

/// A stream that is reset unless all of it was handed over: half a frame is worth nothing.
struct Unfinished(Option<SendStream>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(stream) = &mut self.0 {
            let _ = stream.reset(0u8.into());
        }
    }
}

/// Sends one frame and waits until the peer has it. Dropping it takes the frame back.
async fn deliver(conn: Connection, header: [u8; HEADER], data: Bytes, priority: i32) -> Result<()> {
    let (send, _) = conn.open_bi().await?;
    let mut stream = Unfinished(Some(send));
    if let Some(send) = &mut stream.0 {
        send.set_priority(priority)?;
        send.write_all(&header).await?;
        send.write_chunk(data).await?;
        send.finish()?;
        ensure!(send.stopped().await?.is_none(), "Frame refused");
    }
    stream.0 = None;
    Ok(())
}

/// A frame on its way.
struct Sending {
    arrives: Pin<Box<dyn Future<Output = Result<()>> + Send>>,
    keyframe: bool,
    bytes: usize,
    since: Instant,
    patience: Duration,
}

/// Everything on its way to a viewer, oldest first.
#[derive(Default)]
struct Queue(VecDeque<Sending>);

impl Queue {
    /// Whether `bytes` more can go, given the connection's `rtt`.
    fn takes(&self, bytes: usize, now: Instant, rtt: Duration) -> bool {
        let Some(oldest) = self.0.front() else {
            return true;
        };
        self.0.len() < MAX_STREAMS
            && self.0.iter().map(|s| s.bytes).sum::<usize>() + bytes <= MAX_BYTES
            && now.saturating_duration_since(oldest.since) <= oldest.patience + 2 * rtt
    }
}

enum Next {
    Frame(Frame),
    /// The frame at this place in the queue arrived or failed.
    Done(usize, Result<()>),
    Tick,
    /// They no longer watch.
    Gone,
}

pub(super) async fn run(
    changes: Changes,
    call: [u8; 16],
    peer: PeerId,
    share: Arc<Share>,
    frames: async_channel::Receiver<Frame>,
) {
    let mut frames = Box::pin(frames);
    let mut queue = Queue::default();
    let mut rate = Rate::new(Instant::now());
    let mut conn: Option<Connection> = None;
    // The only frame that is of use besides a keyframe; `None` waits for one.
    let mut next: Option<u32> = None;
    // Every frame goes after the one before it, and after all other streams.
    let mut priority = 0i32;
    let mut timer = Timer::after(INTERVAL);

    loop {
        // Nothing to do and nothing on its way: sleep until the next frame.
        let idle = queue.0.is_empty() && next.is_some() && rate.settled();
        let event = future::poll_fn(|cx| {
            for (i, sending) in queue.0.iter_mut().enumerate() {
                if let Poll::Ready(result) = sending.arrives.as_mut().poll(cx) {
                    return Poll::Ready(Next::Done(i, result));
                }
            }
            match futures_lite::Stream::poll_next(frames.as_mut(), cx) {
                Poll::Ready(Some(frame)) => return Poll::Ready(Next::Frame(frame)),
                Poll::Ready(None) => return Poll::Ready(Next::Gone),
                Poll::Pending => {}
            }
            if !idle && Future::poll(Pin::new(&mut timer), cx).is_ready() {
                return Poll::Ready(Next::Tick);
            }
            Poll::Pending
        })
        .await;

        let now = Instant::now();
        let rtt = conn.as_ref().map(Connection::min_rtt).unwrap_or_default();
        match event {
            Next::Gone => return,
            Next::Done(i, result) => {
                if let Some(sent) = queue.0.remove(i) {
                    match result {
                        Ok(()) => {
                            let took = now.saturating_duration_since(sent.since);
                            rate.arrived(sent.bytes, took.saturating_sub(rtt), sent.patience);
                        }
                        // Frames after it are of no use to them.
                        Err(_) => next = None,
                    }
                }
            }
            Next::Tick => {
                timer.set_after(INTERVAL);
                if let Some(oldest) = queue.0.front() {
                    let took = now.saturating_duration_since(oldest.since);
                    rate.waited(took.saturating_sub(rtt), oldest.patience);
                }
                share.limit(peer, rate.tick(now));
            }
            Next::Frame(frame) => {
                let current = changes.connection(peer);
                if current.as_ref().map(Connection::stable_id)
                    != conn.as_ref().map(Connection::stable_id)
                {
                    queue.0.clear();
                    next = None;
                    conn = current;
                }
                let Some(conn) = &conn else { continue };
                let wanted = frame.keyframe || next == Some(frame.seq);
                let bytes = HEADER + frame.data.len();
                if wanted && bytes <= HEADER + MAX_PAYLOAD && queue.takes(bytes, now, rtt) {
                    if queue.0.is_empty() {
                        timer.set_after(INTERVAL);
                    }
                    let behind_keyframe = frame.keyframe || queue.0.iter().any(|s| s.keyframe);
                    priority = priority.checked_sub(1).unwrap_or(-1);
                    let header = Header {
                        call,
                        seq: frame.seq,
                        keyframe: frame.keyframe,
                        len: frame.data.len() as u32,
                    };
                    queue.0.push_back(Sending {
                        arrives: Box::pin(deliver(
                            conn.clone(),
                            header.encode(),
                            frame.data,
                            priority,
                        )),
                        keyframe: frame.keyframe,
                        bytes,
                        since: now,
                        patience: patience(behind_keyframe),
                    });
                    rate.sent(bytes, now);
                    next = Some(frame.seq.wrapping_add(1));
                } else if next.take().is_some() {
                    // Too far behind. A keyframe on its way still helps them; the rest would
                    // only delay the next one.
                    queue.0.retain(|s| s.keyframe);
                }
            }
        }
        if next.is_none() && queue.0.is_empty() && changes.online(peer) {
            share.ask_for_keyframe(now);
        }
    }
}
