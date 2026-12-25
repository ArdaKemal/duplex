//! One place for the newest picture. The system puts pictures in as they come and never
//! waits; one that nobody took in time makes room for the next.

use std::{
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// The source is gone.
    Ended,
    /// Nobody wants more.
    Stopped,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next<T> {
    Picture(T),
    /// None came for a while.
    Idle,
    Over(Over),
}

struct State<T> {
    picture: Option<T>,
    over: Option<Over>,
}

pub struct Latest<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

impl<T> Latest<T> {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                picture: None,
                over: None,
            }),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Replaces the picture and returns the old one, or the new one when it is over.
    pub fn put(&self, picture: T) -> Option<T> {
        let mut state = self.state();
        if state.over.is_some() {
            return Some(picture);
        }
        let old = state.picture.replace(picture);
        drop(state);
        self.changed.notify_one();
        old
    }

    /// Ends it for good, and lets go of a picture nobody took. The first reason counts,
    /// but stopping always wins, so that nothing is said about the end anymore.
    pub fn finish(&self, over: Over) {
        let mut state = self.state();
        if state.over != Some(Over::Stopped) {
            state.over = Some(over);
        }
        let old = state.picture.take();
        drop(state);
        self.changed.notify_one();
        drop(old);
    }

    /// Waits for a picture, and keeps the newest until `ready_at`. Gives up when none came
    /// for `idle`.
    pub fn next(&self, ready_at: Option<Instant>, idle: Duration) -> Next<T> {
        let gives_up = Instant::now() + idle;
        let mut state = self.state();
        loop {
            if let Some(over) = state.over {
                return Next::Over(over);
            }
            let now = Instant::now();
            let until = match ready_at.filter(|&at| at > now) {
                Some(at) if state.picture.is_some() => at,
                _ => match state.picture.take() {
                    Some(picture) => return Next::Picture(picture),
                    None if now >= gives_up => return Next::Idle,
                    None => gives_up,
                },
            };
            state = self
                .changed
                .wait_timeout(state, until - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOON: Duration = Duration::from_millis(20);

    #[test]
    fn only_the_newest_picture_is_handed_out() {
        let latest = Latest::new();
        assert_eq!(latest.put(1), None);
        assert_eq!(latest.put(2), Some(1));
        assert_eq!(latest.next(None, SOON), Next::Picture(2));
        assert_eq!(latest.next(None, SOON), Next::Idle);
    }

    #[test]
    fn a_picture_waits_until_it_is_due_and_can_still_be_replaced() {
        let latest = Latest::new();
        latest.put(1);
        let due = Instant::now() + SOON * 3;
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(SOON);
                latest.put(2);
            });
            assert_eq!(latest.next(Some(due), SOON), Next::Picture(2));
        });
        assert!(Instant::now() >= due);
    }

    #[test]
    fn stopping_wakes_the_wait_and_wins_over_the_end() {
        let latest = Latest::<u32>::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(SOON);
                latest.finish(Over::Ended);
            });
            let next = latest.next(None, Duration::from_secs(60));
            assert_eq!(next, Next::Over(Over::Ended));
        });
        latest.finish(Over::Stopped);
        latest.finish(Over::Ended);
        assert_eq!(latest.put(3), Some(3));
        assert_eq!(latest.next(None, SOON), Next::Over(Over::Stopped));
    }
}
