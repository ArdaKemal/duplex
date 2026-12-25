//! Keeps a source that changes more often than wanted at the wanted rate.

use std::time::{Duration, Instant};

pub struct Pacer {
    interval: Duration,
    /// When the next frame is due, once there was one.
    due: Option<Instant>,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Self {
            interval: Duration::from_secs(1) / fps.max(1),
            due: None,
        }
    }

    /// The earliest time to hand out the next frame. A little before it is due, because a
    /// screen that refreshes at just this rate is never perfectly on time, and waiting for
    /// its next refresh would halve the rate.
    pub fn ready_at(&self) -> Option<Instant> {
        self.due.map(|due| due - self.interval / 4)
    }

    /// Notes a frame. Being early or late does not add up: frames stay on a fixed beat
    /// until one is a whole beat late, which starts a new one.
    pub fn sent(&mut self, now: Instant) {
        let beat = self
            .due
            .filter(|&due| now < due + self.interval)
            .unwrap_or(now);
        self.due = Some(beat + self.interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many frames of a source that changes `hz` times a second get through in ten.
    fn through(hz: f64, fps: u32) -> usize {
        let start = Instant::now();
        let mut pacer = Pacer::new(fps);
        (0..(hz * 10.) as u32)
            .map(|i| start + Duration::from_secs_f64(f64::from(i) / hz))
            .filter(|&now| {
                let ready = pacer.ready_at().is_none_or(|at| now >= at);
                if ready {
                    pacer.sent(now);
                }
                ready
            })
            .count()
    }

    #[test]
    fn frames_come_at_the_wanted_rate_and_never_faster() {
        for hz in [59.94, 60., 75., 120., 144., 240.] {
            for fps in [30, 60] {
                let frames = through(hz, fps);
                let wanted = fps as usize * 10;
                assert!(
                    (wanted - wanted / 100..=wanted + 1).contains(&frames),
                    "{hz} Hz at {fps} fps gave {frames} frames"
                );
            }
        }
    }

    #[test]
    fn a_slow_source_loses_nothing() {
        assert_eq!(through(24., 30), 240);
        assert_eq!(through(5., 60), 50);
    }

    #[test]
    fn a_pause_is_not_made_up_for() {
        let start = Instant::now();
        let mut pacer = Pacer::new(10);
        pacer.sent(start);
        let later = start + Duration::from_secs(5);
        pacer.sent(later);
        assert!(pacer.ready_at().unwrap() > later);
    }
}
