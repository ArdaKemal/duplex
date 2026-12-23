use bytes::Bytes;

/// Default target playout delay in 20 ms frames (3 frames = 60 ms).
pub const DEFAULT_TARGET_DELAY_FRAMES: usize = 3;

/// Fixed ring capacity in 20 ms frames (32 frames = 640 ms).
const BUFFER_CAPACITY: usize = 32;

/// If an incoming packet jumps further ahead than this (10 s), assume a
/// stream restart / large discontinuity and resync to the new sequence number.
const MAX_SEQUENCE_JUMP: i32 = 500;

/// Returns `a - b` in signed modular sequence space.
#[inline]
pub fn seq_diff(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

/// Result of popping one 20 ms frame slot from [`JitterBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitterPop {
    /// An in-order packet payload is ready to decode.
    Packet(Bytes),
    /// The expected sequence number is missing while later packets are buffered;
    /// caller should run PLC (optionally using [`JitterBuffer::peek_next`]).
    Missing,
    /// Buffer is uninitialized, still priming, or drained (output silence).
    Empty,
}

#[derive(Debug, Default)]
pub struct JitterStats {
    pub dropped_stale: u64,
    pub dropped_duplicate: u64,
    pub dropped_overflow: u64,
    pub plc_frames: u64,
    pub resyncs: u64,
}

/// Per-peer jitter buffer keyed by wrapping `u32` sequence number.
pub struct JitterBuffer {
    slots: Vec<Option<(u32, Bytes)>>,
    target_delay_frames: usize,
    initialized: bool,
    priming: bool,
    prime_wait_ticks: usize,
    next_seq: u32,
    max_seq: u32,
    buffered: usize,
    stats: JitterStats,
}

impl JitterBuffer {
    pub fn new(target_delay_frames: usize) -> Self {
        let clamped = target_delay_frames.clamp(1, BUFFER_CAPACITY / 2);
        Self {
            slots: vec![None; BUFFER_CAPACITY],
            target_delay_frames: clamped,
            initialized: false,
            priming: true,
            prime_wait_ticks: 0,
            next_seq: 0,
            max_seq: 0,
            buffered: 0,
            stats: JitterStats::default(),
        }
    }

    pub fn buffered(&self) -> usize {
        self.buffered
    }

    pub fn target_delay_frames(&self) -> usize {
        self.target_delay_frames
    }

    pub fn stats(&self) -> &JitterStats {
        &self.stats
    }

    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            *slot = None;
        }
        self.initialized = false;
        self.priming = true;
        self.prime_wait_ticks = 0;
        self.next_seq = 0;
        self.max_seq = 0;
        self.buffered = 0;
    }

    /// Inserts a packet into the jitter buffer.
    pub fn push(&mut self, seq: u32, payload: Bytes) {
        if !self.initialized {
            self.initialized = true;
            self.priming = true;
            self.prime_wait_ticks = 0;
            self.next_seq = seq;
            self.max_seq = seq;
            self.store_unchecked(seq, payload);
            return;
        }

        let diff = seq_diff(seq, self.next_seq);

        if diff < 0 {
            if self.priming && seq_diff(self.max_seq, seq) < BUFFER_CAPACITY as i32 && diff >= -(BUFFER_CAPACITY as i32 - 1) {
                // While still priming (no frame played out yet), allow an earlier
                // out-of-order packet to pull `next_seq` backward.
                self.next_seq = seq;
                let idx = (seq as usize) % BUFFER_CAPACITY;
                self.slots[idx] = Some((seq, payload));
                self.buffered += 1;
                return;
            }
            if diff < -MAX_SEQUENCE_JUMP {
                // Sender likely restarted sequence numbering.
                self.stats.resyncs += 1;
                self.reset();
                self.initialized = true;
                self.next_seq = seq;
                self.max_seq = seq;
                self.store_unchecked(seq, payload);
            } else {
                self.stats.dropped_stale += 1;
            }
            return;
        }

        if diff > MAX_SEQUENCE_JUMP {
            self.stats.resyncs += 1;
            self.reset();
            self.initialized = true;
            self.next_seq = seq;
            self.max_seq = seq;
            self.store_unchecked(seq, payload);
            return;
        }

        // If `seq` would wrap past the oldest slot, advance `next_seq` and drop
        // old frames to keep the newest audio bounded inside `BUFFER_CAPACITY`.
        if diff >= BUFFER_CAPACITY as i32 {
            let advance = (diff - (BUFFER_CAPACITY as i32 - 1)) as u32;
            for _ in 0..advance {
                let idx = (self.next_seq as usize) % BUFFER_CAPACITY;
                if self.slots[idx].take().is_some() {
                    self.buffered -= 1;
                    self.stats.dropped_overflow += 1;
                }
                self.next_seq = self.next_seq.wrapping_add(1);
            }
            self.priming = false;
        }

        let idx = (seq as usize) % BUFFER_CAPACITY;
        if let Some((existing_seq, _)) = &self.slots[idx] {
            if *existing_seq == seq {
                self.stats.dropped_duplicate += 1;
                return;
            }
            // Should be unreachable because of the overflow loop above,
            // but overwrite safely and keep `buffered` consistent.
            self.slots[idx] = Some((seq, payload));
            self.stats.dropped_overflow += 1;
        } else {
            self.slots[idx] = Some((seq, payload));
            self.buffered += 1;
        }
        if seq_diff(seq, self.max_seq) > 0 {
            self.max_seq = seq;
        }
    }

    /// Pops the next frame due for playout (every 20 ms tick).
    pub fn pop(&mut self) -> JitterPop {
        if !self.initialized {
            return JitterPop::Empty;
        }

        if self.priming {
            if self.buffered == 0 {
                self.prime_wait_ticks = 0;
                return JitterPop::Empty;
            }
            if self.buffered >= self.target_delay_frames
                || self.prime_wait_ticks >= self.target_delay_frames
            {
                self.priming = false;
                self.prime_wait_ticks = 0;
            } else {
                self.prime_wait_ticks += 1;
                return JitterPop::Empty;
            }
        }

        let idx = (self.next_seq as usize) % BUFFER_CAPACITY;
        if let Some((seq, _)) = &self.slots[idx]
            && *seq == self.next_seq
        {
            let (_, payload) = self.slots[idx].take().expect("checked Some");
            self.buffered -= 1;
            self.next_seq = self.next_seq.wrapping_add(1);
            return JitterPop::Packet(payload);
        }

        if self.buffered > 0 {
            self.next_seq = self.next_seq.wrapping_add(1);
            self.stats.plc_frames += 1;
            JitterPop::Missing
        } else {
            // Drain finished (e.g., end of utterance / DTX); wait to re-prime.
            self.priming = true;
            self.prime_wait_ticks = 0;
            JitterPop::Empty
        }
    }

    /// Returns the payload of the immediately following sequence number if
    /// already buffered (useful for Opus in-band FEC when `pop()` returned
    /// [`JitterPop::Missing`]).
    pub fn peek_next(&self) -> Option<&[u8]> {
        let idx = (self.next_seq as usize) % BUFFER_CAPACITY;
        match &self.slots[idx] {
            Some((seq, payload)) if *seq == self.next_seq => Some(payload.as_ref()),
            _ => None,
        }
    }

    fn store_unchecked(&mut self, seq: u32, payload: Bytes) {
        let idx = (seq as usize) % BUFFER_CAPACITY;
        self.slots[idx] = Some((seq, payload));
        self.buffered = 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(tag: u8) -> Bytes {
        Bytes::from_static(Box::leak(Box::new([tag])))
    }

    #[test]
    fn in_order_playout_after_priming() {
        let mut jb = JitterBuffer::new(2);
        jb.push(0, Bytes::from_static(b"a"));
        assert_eq!(jb.pop(), JitterPop::Empty);
        jb.push(1, Bytes::from_static(b"b"));
        jb.push(2, Bytes::from_static(b"c"));

        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"a")));
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"b")));
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"c")));
        assert_eq!(jb.pop(), JitterPop::Empty);
    }

    #[test]
    fn out_of_order_reordering() {
        let mut jb = JitterBuffer::new(3);
        jb.push(0, Bytes::from_static(b"0"));
        jb.push(2, Bytes::from_static(b"2"));
        jb.push(1, Bytes::from_static(b"1"));

        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"0")));
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"1")));
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"2")));
    }

    #[test]
    fn packet_loss_signals_plc_and_exposes_fec_candidate() {
        let mut jb = JitterBuffer::new(2);
        jb.push(10, Bytes::from_static(b"p10"));
        // Packet 11 is lost.
        jb.push(12, Bytes::from_static(b"p12"));

        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"p10")));
        assert_eq!(jb.pop(), JitterPop::Missing);
        assert_eq!(jb.peek_next(), Some(&b"p12"[..]));
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"p12")));
        assert_eq!(jb.stats().plc_frames, 1);
    }

    #[test]
    fn stale_and_duplicate_packets_dropped() {
        let mut jb = JitterBuffer::new(2);
        jb.push(5, Bytes::from_static(b"5"));
        jb.push(6, Bytes::from_static(b"6"));
        jb.push(6, Bytes::from_static(b"6-dup"));
        assert_eq!(jb.stats().dropped_duplicate, 1);

        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"5")));
        jb.push(5, Bytes::from_static(b"5-late"));
        jb.push(4, Bytes::from_static(b"4-late"));
        assert_eq!(jb.stats().dropped_stale, 2);

        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"6")));
    }

    #[test]
    fn sequence_wrap_around() {
        let mut jb = JitterBuffer::new(3);
        let s0 = u32::MAX - 1;
        let s1 = u32::MAX;
        let s2 = 0;
        let s3 = 1;

        jb.push(s1, pkt(1));
        jb.push(s3, pkt(3));
        jb.push(s0, pkt(0));
        jb.push(s2, pkt(2));

        assert_eq!(jb.pop(), JitterPop::Packet(pkt(0)));
        assert_eq!(jb.pop(), JitterPop::Packet(pkt(1)));
        assert_eq!(jb.pop(), JitterPop::Packet(pkt(2)));
        assert_eq!(jb.pop(), JitterPop::Packet(pkt(3)));
        assert_eq!(jb.pop(), JitterPop::Empty);
    }

    #[test]
    fn overflow_advances_next_seq_bounded() {
        let mut jb = JitterBuffer::new(2);
        for seq in 0..(BUFFER_CAPACITY as u32 + 5) {
            jb.push(seq, Bytes::from(vec![seq as u8]));
        }
        assert!(jb.buffered() <= BUFFER_CAPACITY);
        assert!(jb.stats().dropped_overflow >= 5);

        let mut popped = Vec::new();
        while let JitterPop::Packet(p) = jb.pop() {
            popped.push(p[0]);
        }
        assert_eq!(popped.len(), BUFFER_CAPACITY);
        assert_eq!(*popped.first().unwrap(), 5);
        assert_eq!(*popped.last().unwrap(), (BUFFER_CAPACITY + 4) as u8);
    }

    #[test]
    fn short_burst_flushes_after_prime_wait() {
        let mut jb = JitterBuffer::new(3);
        jb.push(1, Bytes::from_static(b"solo"));

        assert_eq!(jb.pop(), JitterPop::Empty);
        assert_eq!(jb.pop(), JitterPop::Empty);
        assert_eq!(jb.pop(), JitterPop::Empty);
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"solo")));
    }

    #[test]
    fn large_sequence_jump_resyncs() {
        let mut jb = JitterBuffer::new(1);
        jb.push(10, Bytes::from_static(b"old"));
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"old")));

        jb.push(10_000, Bytes::from_static(b"new"));
        assert_eq!(jb.stats().resyncs, 1);
        assert_eq!(jb.pop(), JitterPop::Packet(Bytes::from_static(b"new")));
    }
}
