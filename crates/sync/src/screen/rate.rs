//! How fast a viewer's connection takes frames, and when it is too far behind to get more.
//! Plain numbers and times, tested without a network.
use std::time::{Duration, Instant};

/// How often [`Rate::tick`] looks at what happened.
pub(super) const INTERVAL: Duration = Duration::from_millis(500);

/// No viewer is ever estimated below this many bits per second.
const MIN: f64 = 200_000.;
/// Estimates above this limit nobody.
const MAX: f64 = 60_000_000.;
/// One slow viewer never takes the share below this for viewers who can have more; the slow
/// one then skips from keyframe to keyframe. Text at 1080p is still readable at this rate.
const SHARED_FLOOR: u32 = 1_000_000;
/// What is left of the measured rate, so the queue that built up can drain.
const BACK_OFF: f64 = 0.85;
/// Growth per interval: doubles in about 12 seconds.
const GROWTH: f64 = 1.03;
/// Intervals after backing off before doing it again: the encoder needs time to follow.
const HOLD: u32 = 2;

/// How long a frame may take on top of the round trip before the viewer counts as behind.
/// Keyframes are many times bigger, and so is the wait of whatever is sent behind one.
const PATIENCE: Duration = Duration::from_millis(300);
const KEYFRAME_PATIENCE: Duration = Duration::from_secs(1);

pub(super) const fn patience(behind_keyframe: bool) -> Duration {
    if behind_keyframe {
        KEYFRAME_PATIENCE
    } else {
        PATIENCE
    }
}

/// Estimates the bits per second one viewer can take. It only ever guesses once frames
/// arrive late: until then the connection takes whatever the encoder makes.
pub(super) struct Rate {
    limit: Option<f64>,
    /// Bytes handed over and bytes that arrived since the last tick.
    sent: usize,
    arrived: usize,
    /// Smoothed bits per second handed over.
    offered: f64,
    late: bool,
    hold: u32,
    ticked: Instant,
}

impl Rate {
    pub fn new(now: Instant) -> Self {
        Self {
            limit: None,
            sent: 0,
            arrived: 0,
            offered: 0.,
            late: false,
            hold: 0,
            ticked: now,
        }
    }

    pub fn sent(&mut self, bytes: usize, now: Instant) {
        // Nobody ticks while nothing happens, and that time says nothing about the rate.
        if self.settled() {
            self.ticked = now;
        }
        self.sent += bytes;
    }

    /// A frame arrived, `took` after it was handed over and with the round trip taken off.
    pub fn arrived(&mut self, bytes: usize, took: Duration, patience: Duration) {
        self.arrived += bytes;
        self.waited(took, patience);
    }

    /// A frame has been on its way for `took` so far.
    pub fn waited(&mut self, took: Duration, patience: Duration) {
        self.late |= took > patience / 2;
    }

    /// Whether anything can still change without new frames.
    pub fn settled(&self) -> bool {
        self.limit.is_none() && self.sent == 0 && self.arrived == 0 && !self.late
    }

    /// Takes the last interval into account, once it is over.
    pub fn tick(&mut self, now: Instant) -> Option<u32> {
        let passed = now.saturating_duration_since(self.ticked);
        if passed >= INTERVAL {
            let per_second = |bytes: usize| bytes as f64 * 8. / passed.as_secs_f64();
            let sent = per_second(self.sent);
            self.offered = if sent > self.offered {
                sent
            } else {
                self.offered * 0.8 + sent * 0.2
            };
            self.adjust(per_second(self.arrived));
            (self.sent, self.arrived, self.late) = (0, 0, false);
            self.ticked = now;
        }
        self.limit()
    }

    fn adjust(&mut self, arrived: f64) {
        self.hold = self.hold.saturating_sub(1);
        if self.late {
            if self.hold == 0 {
                let before = self.limit.unwrap_or(self.offered);
                // Never more than halved at once: a short stall says little about the rate.
                let limit = (arrived.min(before) * BACK_OFF).max(before / 2.);
                self.limit = Some(limit.max(MIN));
                self.hold = HOLD;
            }
        } else if self.hold == 0 {
            self.limit = self.limit.map(|l| l * GROWTH).filter(|&l| l < MAX);
        }
    }

    fn limit(&self) -> Option<u32> {
        self.limit.map(|l| l as u32)
    }
}

/// What the encoder should keep to for all viewers: what the slowest can take, but no less
/// than [`SHARED_FLOOR`] while someone can take that much.
pub(super) fn combined(limits: impl IntoIterator<Item = Option<u32>>) -> Option<u32> {
    let limits = limits.into_iter().map(|l| l.unwrap_or(u32::MAX));
    let (slowest, fastest) = limits.fold((u32::MAX, 0), |(lo, hi), l| (lo.min(l), hi.max(l)));
    let limit = slowest.max(fastest.min(SHARED_FLOOR));
    (limit != u32::MAX).then_some(limit)
}

/// Whether a new limit is worth telling the encoder.
pub(super) fn differs(old: Option<u32>, new: Option<u32>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => old.abs_diff(new) > old / 20,
        _ => old != new,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `seconds` of a link that takes `link` bits per second while the encoder makes
    /// `wanted`, or less once limited. Returns the last limit.
    fn run(rate: &mut Rate, now: &mut Instant, link: f64, wanted: f64, seconds: u32) -> Option<u32> {
        let step = INTERVAL.as_secs_f64();
        let mut queued = 0.;
        let mut limit = rate.limit();
        for _ in 0..seconds * 2 {
            let made = limit.map_or(wanted, |l| wanted.min(l.into())) * step;
            queued += made;
            let took = queued.min(link * step);
            queued -= took;
            rate.sent((made / 8.) as usize, *now);
            let wait = Duration::from_secs_f64(queued / link);
            rate.arrived((took / 8.) as usize, wait, PATIENCE);
            // Whoever is behind skips to a keyframe, which empties the queue.
            if wait > PATIENCE {
                queued = 0.;
            }
            *now += INTERVAL;
            limit = rate.tick(*now);
        }
        limit
    }

    #[test]
    fn a_connection_that_keeps_up_is_never_limited() {
        let mut now = Instant::now();
        let mut rate = Rate::new(now);
        assert_eq!(run(&mut rate, &mut now, 50e6, 8e6, 60), None);
    }

    #[test]
    fn the_limit_finds_what_the_connection_takes_and_recovers_slowly() {
        let mut now = Instant::now();
        let mut rate = Rate::new(now);
        let slow = run(&mut rate, &mut now, 2e6, 8e6, 30).expect("limited");
        assert!((1_000_000..3_000_000).contains(&slow), "{slow}");

        let soon = run(&mut rate, &mut now, 100e6, 8e6, 3).expect("still limited");
        assert!(soon < slow * 2, "{slow} jumped to {soon}");
        assert_eq!(run(&mut rate, &mut now, 100e6, 8e6, 120), None);
    }

    #[test]
    fn a_short_stall_only_halves_the_rate() {
        let mut now = Instant::now();
        let mut rate = Rate::new(now);
        rate.sent(500_000, now);
        rate.waited(Duration::from_secs(2), PATIENCE);
        now += INTERVAL;
        assert_eq!(rate.tick(now), Some(4_000_000));
        // Not again before the encoder had time to follow.
        rate.waited(Duration::from_secs(2), PATIENCE);
        now += INTERVAL;
        assert_eq!(rate.tick(now), Some(4_000_000));
    }

    #[test]
    fn a_dead_connection_stops_at_the_minimum() {
        let mut now = Instant::now();
        let mut rate = Rate::new(now);
        rate.sent(500_000, now);
        for _ in 0..60 {
            rate.waited(Duration::from_secs(9), PATIENCE);
            now += INTERVAL;
            rate.tick(now);
        }
        assert_eq!(rate.limit(), Some(MIN as u32));
    }

    #[test]
    fn the_slowest_viewer_sets_the_pace_down_to_a_floor() {
        assert_eq!(combined([]), None);
        assert_eq!(combined([None, None]), None);
        assert_eq!(combined([None, Some(3_000_000)]), Some(3_000_000));
        assert_eq!(combined([None, Some(200_000)]), Some(SHARED_FLOOR));
        assert_eq!(combined([Some(700_000), Some(200_000)]), Some(700_000));
        // Alone, even the slowest gets what it can take.
        assert_eq!(combined([Some(200_000)]), Some(200_000));
    }

    #[test]
    fn small_changes_are_not_worth_telling() {
        assert!(!differs(Some(1_000_000), Some(1_040_000)));
        assert!(differs(Some(1_000_000), Some(1_060_000)));
        assert!(differs(None, Some(1)) && differs(Some(1), None) && !differs(None, None));
    }
}
