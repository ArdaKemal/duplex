//! Deterministic choices drawn from a BLAKE3 extendable output.
//!
//! The XOF is keyed by a fixed derivation context, so the same identity always rolls the same
//! creature on every peer. This is a layout source, not a security boundary.

pub(crate) struct Dice {
    xof: blake3::OutputReader,
    buf: [u8; 64],
    pos: usize,
}

impl Dice {
    pub fn new(context: &str, identity: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(context);
        hasher.update(identity);
        Self {
            xof: hasher.finalize_xof(),
            buf: [0; 64],
            pos: 64,
        }
    }

    fn u32(&mut self) -> u32 {
        if self.pos + 4 > self.buf.len() {
            self.xof.fill(&mut self.buf);
            self.pos = 0;
        }
        let bytes = [
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ];
        self.pos += 4;
        u32::from_le_bytes(bytes)
    }

    /// Uniform in `0..n`. The modulo bias is below 2^-16 for every `n` used here.
    pub fn below(&mut self, n: u32) -> u32 {
        self.u32() % n
    }

    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo + 1) as u32) as i32
    }

    pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u32) as usize]
    }

    pub fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}
