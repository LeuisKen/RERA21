//! Deterministic RNG for openings, stock crates, and synced draws.
//!
//! Uses xorshift32 (same family as house AI / field). Not a Mersenne copy —
//! callers seed once from the match identity and advance in lockstep.

/// Inclusive integer draw state. `0` seed is remapped so the generator never stalls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Random {
    state: u32,
    last: Option<u32>,
}

impl Default for Random {
    fn default() -> Self {
        Self::from_seed(0)
    }
}

impl Random {
    /// Build from an explicit 32-bit seed (`0` → non-zero fallback).
    pub const fn from_seed(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0xC1A1_u32 } else { seed },
            last: None,
        }
    }

    /// Compose a seed from numeric game id + timestamp (digit concat, truncated).
    ///
    /// When `game_id` is already a compact integer key, this matches the
    /// baseline numeric factory path without string allocation.
    pub fn from_parts(game_id: u64, timestamp: u64) -> Self {
        Self::from_seed(compose_numeric_seed(game_id, timestamp))
    }

    /// FNV-1a 32 over raw bytes (string game ids / map digests).
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self::from_seed(fnv1a32(bytes))
    }

    pub const fn state(self) -> u32 {
        self.state
    }

    pub const fn last(self) -> Option<u32> {
        self.last
    }

    /// Next raw 32-bit value; never parks on zero.
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        if x == 0 {
            x = 0xC1A1;
        }
        self.state = x;
        self.last = Some(x);
        x
    }

    /// Inclusive range. Empty / inverted ranges collapse to `lo`.
    pub fn range_inclusive(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            self.last = Some(lo);
            return lo;
        }
        let span = hi.saturating_sub(lo).saturating_add(1);
        let draw = self.next_u32();
        let value = lo.saturating_add(draw % span);
        self.last = Some(value);
        value
    }

    /// Inclusive `i32` range (map / spiral offsets).
    pub fn range_i32(&mut self, lo: i32, hi: i32) -> i32 {
        if hi <= lo {
            return lo;
        }
        let span = (hi as i64) - (lo as i64) + 1;
        if span <= 0 || span > i64::from(u32::MAX) {
            return lo;
        }
        let draw = self.next_u32() % (span as u32);
        lo.saturating_add(draw as i32)
    }
}

/// Digit-concat seed: `game_id` decimal digits followed by `timestamp` digits,
/// folded into `u32`. Avoids heap; wrapping matches a truncated wire seed.
pub fn compose_numeric_seed(game_id: u64, timestamp: u64) -> u32 {
    let mut acc = 0u64;
    fold_decimal(&mut acc, game_id);
    fold_decimal(&mut acc, timestamp);
    acc as u32
}

fn fold_decimal(acc: &mut u64, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0usize;
    if value == 0 {
        digits[0] = 0;
        n = 1;
    } else {
        while value > 0 && n < 20 {
            digits[n] = (value % 10) as u8;
            value /= 10;
            n += 1;
        }
        digits[..n].reverse();
    }
    for &d in digits[..n].iter() {
        *acc = acc.wrapping_mul(10).wrapping_add(u64::from(d));
    }
}

/// FNV-1a 32-bit over a byte slice.
pub fn fnv1a32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_seed_is_nonzero_and_stable_sequence() {
        let mut a = Random::from_seed(0);
        let mut b = Random::from_seed(0);
        assert_ne!(a.state(), 0);
        for _ in 0..16 {
            assert_eq!(a.next_u32(), b.next_u32());
        }
    }

    #[test]
    fn range_inclusive_stays_in_bounds() {
        let mut r = Random::from_seed(7);
        for _ in 0..64 {
            let v = r.range_inclusive(3, 5);
            assert!((3..=5).contains(&v));
        }
        assert_eq!(r.range_inclusive(9, 2), 9);
    }

    #[test]
    fn parts_and_bytes_diverge() {
        let a = Random::from_parts(42, 1_700_000_000_000).state();
        let b = Random::from_bytes(b"demo-001").state();
        assert_ne!(a, 0);
        assert_ne!(b, 0);
        assert_ne!(a, b);
    }
}
