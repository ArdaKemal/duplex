//! The thread of a capture, and the loop that hands out its pictures.

use super::{Event, OnEvent};
use crate::{
    latest::{Latest, Next, Over},
    pace::Pacer,
};
use anyhow::{Context, Result};
use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// How often a source that shows nothing new is checked for being gone.
const CHECK: Duration = Duration::from_millis(250);

/// Tells whoever starts the capture that it runs.
pub struct Ready(mpsc::Sender<Result<()>>);

impl Ready {
    pub fn tell(self) {
        let _ = self.0.send(Ok(()));
    }
}

/// Stops its thread and waits for it when dropped.
pub struct Worker {
    stop: Box<dyn Fn() + Send + Sync>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Runs `run` on a thread of its own and waits until it is ready or fails. `stop` has
    /// to make it return, whenever it is called.
    pub fn spawn(
        stop: impl Fn() + Send + Sync + 'static,
        run: impl FnOnce(Ready) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let (tell, told) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("duplex-capture".into())
            .spawn(move || {
                // Nobody listens anymore once it was ready.
                if let Err(e) = run(Ready(tell.clone())) {
                    let _ = tell.send(Err(e));
                }
            })
            .context("no thread for the capture")?;
        let worker = Self {
            stop: Box::new(stop),
            thread: Some(thread),
        };
        told.recv().context("the capture did not start")??;
        Ok(worker)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        (self.stop)();
        // Whoever drops it while handling an event cannot wait for that same event.
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }
}

/// Hands out pictures until it is over. `show` turns one into a frame and returns whether
/// the next one has to wait its turn after it; an error ends the capture, as does a source that is no longer `alive`.
pub fn hand_out<T>(
    latest: &Latest<T>,
    fps: u32,
    mut on_event: OnEvent,
    mut show: impl FnMut(T, &mut OnEvent) -> Result<bool>,
    mut alive: impl FnMut() -> bool,
) {
    let mut pacer = Pacer::new(fps);
    loop {
        let over = match latest.next(pacer.ready_at(), CHECK) {
            Next::Picture(picture) => {
                let now = Instant::now();
                match show(picture, &mut on_event) {
                    Ok(true) => {
                        pacer.sent(now);
                        continue;
                    }
                    Ok(false) => continue,
                    Err(_) => Over::Ended,
                }
            }
            Next::Idle if alive() => continue,
            Next::Idle => Over::Ended,
            Next::Over(over) => over,
        };
        // Whatever comes now is not wanted, and must not keep the source busy.
        latest.finish(over);
        if over == Over::Ended {
            on_event(Event::Ended);
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;
    use std::sync::{Arc, Mutex};

    /// The pictures that came, and `None` for the end.
    type Seen = Arc<Mutex<Vec<Option<u8>>>>;

    /// A capture of a source that puts in one-pixel pictures by hand.
    fn capture(
        fps: u32,
        busy: Duration,
        alive: impl FnMut() -> bool + Send + 'static,
    ) -> (Arc<Latest<u8>>, Worker, Seen) {
        let latest = Arc::new(Latest::new());
        let seen = Seen::default();
        let (from, to) = (latest.clone(), seen.clone());
        let stop = latest.clone();
        let worker = Worker::spawn(
            move || stop.finish(Over::Stopped),
            move |ready| {
                ready.tell();
                let on_event = move |event: Event| {
                    thread::sleep(busy);
                    to.lock().unwrap().push(match event {
                        Event::Frame(f) => Some(f.pixels[0]),
                        Event::Ended => None,
                    });
                };
                let show = |value: u8, on_event: &mut OnEvent| {
                    let pixels = [value; 4];
                    on_event(Event::Frame(Frame::new(1, 1, 4, &pixels)?));
                    Ok(true)
                };
                hand_out(&from, fps, Box::new(on_event), show, alive);
                Ok(())
            },
        );
        (latest, worker.unwrap(), seen)
    }

    #[test]
    fn a_busy_receiver_skips_to_the_newest_picture() {
        let (latest, worker, seen) = capture(1000, Duration::from_millis(60), || true);
        for value in 1..=10 {
            latest.put(value);
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(200));
        drop(worker);
        let seen = seen.lock().unwrap();
        assert!(seen.len() < 5, "{seen:?}");
        assert_eq!(seen.last(), Some(&Some(10)));
    }

    #[test]
    fn a_source_that_is_gone_ends_once_and_stopping_says_nothing() {
        let (_, worker, seen) = capture(30, Duration::ZERO, || false);
        thread::sleep(CHECK * 2);
        drop(worker);
        assert_eq!(*seen.lock().unwrap(), [None]);

        let (latest, worker, seen) = capture(30, Duration::ZERO, || true);
        latest.put(1);
        thread::sleep(Duration::from_millis(50));
        drop(worker);
        latest.put(2);
        assert_eq!(*seen.lock().unwrap(), [Some(1)]);
    }

    #[test]
    fn a_failed_start_is_reported() {
        let failed = Worker::spawn(|| {}, |_| anyhow::bail!("no such screen"));
        assert_eq!(failed.err().unwrap().to_string(), "no such screen");
    }
}
