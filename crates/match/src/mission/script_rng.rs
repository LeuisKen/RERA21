//! Ordered MT19937 source for campaign scripted teams.
//!
//! One stream per mission load. Callers reset via [`ScriptRng::new`] (or Teams
//! `set_script_seed`) once per replay — never per member or per script line.
//! Integer high-word scaling maps a 32-bit draw onto `0..=upper` without floats.

/// State length of MT19937 (period parameters from the 2002 reference).
const STATE_WORDS: usize = 624;
/// Middle-word offset in the twist recurrence.
const MIDDLE_WORD: usize = 397;
/// Twist matrix A when the selected LSB is 1.
const MATRIX_A: u32 = 2_567_483_615;
/// Isolates the most-significant bit of a state word.
const UPPER_MASK: u32 = 2_147_483_648;
/// Isolates the lower 31 bits of a state word.
const LOWER_MASK: u32 = 2_147_483_647;
/// Tempering mask B.
const TEMPER_MASK_B: u32 = 2_636_928_640;
/// Tempering mask C.
const TEMPER_MASK_C: u32 = 4_022_730_752;
/// Initialization multiplier from the improved 2002 seed expansion.
const INIT_MULTIPLIER: u32 = 1_812_433_253;

/// Deterministic campaign script RNG (standard MT19937, single u32 seed).
#[derive(Clone, Debug)]
pub(super) struct ScriptRng {
    mt: [u32; STATE_WORDS],
    /// Next index into `mt`; equals `STATE_WORDS` when a twist is due.
    index: usize,
}

impl ScriptRng {
    /// Build a fresh generator from `seed`. Same seed ⇒ same sequence.
    pub(super) fn new(seed: u32) -> Self {
        let mut mt = [0_u32; STATE_WORDS];
        mt[0] = seed;
        let mut i = 1_usize;
        while i < STATE_WORDS {
            // x_{i} = f * (x_{i-1} xor (x_{i-1} >> 30)) + i  (mod 2^32)
            let prev = mt[i - 1];
            mt[i] = INIT_MULTIPLIER
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
            i += 1;
        }
        Self {
            mt,
            index: STATE_WORDS,
        }
    }

    /// Uniform draw in `0..=upper` (inclusive). `pick(0)` returns `0`.
    ///
    /// Uses the high 32 bits of a 64-bit product so the span never needs a
    /// float divide and `upper == u32::MAX` does not overflow the multiplier.
    pub(super) fn pick(&mut self, upper: u32) -> u32 {
        let span = u64::from(upper).wrapping_add(1);
        let sample = u64::from(self.next_u32());
        ((sample * span) >> 32) as u32
    }

    /// Next tempered 32-bit value from the MT19937 stream.
    fn next_u32(&mut self) -> u32 {
        if self.index >= STATE_WORDS {
            self.twist();
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        // Tempering transforms (same bit shifts / masks as the reference).
        y ^= y >> 11;
        y ^= (y << 7) & TEMPER_MASK_B;
        y ^= (y << 15) & TEMPER_MASK_C;
        y ^= y >> 18;
        y
    }

    fn twist(&mut self) {
        let mut kk = 0_usize;
        while kk < STATE_WORDS - MIDDLE_WORD {
            let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
            self.mt[kk] = self.mt[kk + MIDDLE_WORD] ^ (y >> 1) ^ mag01(y);
            kk += 1;
        }
        while kk < STATE_WORDS - 1 {
            let y = (self.mt[kk] & UPPER_MASK) | (self.mt[kk + 1] & LOWER_MASK);
            self.mt[kk] = self.mt[kk + MIDDLE_WORD - STATE_WORDS] ^ (y >> 1) ^ mag01(y);
            kk += 1;
        }
        let y = (self.mt[STATE_WORDS - 1] & UPPER_MASK) | (self.mt[0] & LOWER_MASK);
        self.mt[STATE_WORDS - 1] = self.mt[MIDDLE_WORD - 1] ^ (y >> 1) ^ mag01(y);
        self.index = 0;
    }
}

#[inline]
fn mag01(y: u32) -> u32 {
    // MATRIX_A when LSB is set; else 0.
    if y & 1 == 0 { 0 } else { MATRIX_A }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent standard vector for seed 5489 (first tempered outputs).
    const SEED_5489_HEAD: [u32; 10] = [
        3_499_211_612,
        581_869_302,
        3_890_346_734,
        3_586_334_585,
        545_404_204,
        4_161_255_391,
        3_922_919_429,
        949_333_985,
        2_715_962_298,
        1_323_567_403,
    ];

    #[test]
    fn seed_5489_matches_standard_head_vector() {
        let mut rng = ScriptRng::new(5489);
        let mut got = [0_u32; 10];
        for slot in &mut got {
            *slot = rng.next_u32();
        }
        assert_eq!(got, SEED_5489_HEAD);
    }

    #[test]
    fn pick_zero_is_always_zero_and_consumes_stream() {
        let mut rng = ScriptRng::new(5489);
        assert_eq!(rng.pick(0), 0);
        assert_eq!(rng.pick(0), 0);
        // Two draws consumed; third raw value is the third head entry.
        assert_eq!(rng.next_u32(), SEED_5489_HEAD[2]);
    }

    #[test]
    fn pick_inclusive_upper_stays_in_range() {
        let mut rng = ScriptRng::new(1);
        for upper in [1_u32, 7, 100, 255, u32::MAX] {
            for _ in 0..64 {
                let v = rng.pick(upper);
                assert!(v <= upper, "pick({upper}) -> {v}");
            }
        }
    }

    #[test]
    fn pick_uses_high_multiply_on_known_stream() {
        // First tempered word for 5489 is 3499211612; high-mul into 0..=7 → 6.
        let mut rng = ScriptRng::new(5489);
        assert_eq!(rng.pick(7), 6);
        assert_eq!(rng.pick(7), 1);
        assert_eq!(rng.pick(7), 7);
    }

    #[test]
    fn same_seed_replays_identical_picks() {
        let uppers = [0_u32, 1, 3, 7, 99, 10_000, u32::MAX];
        let mut a = ScriptRng::new(42);
        let mut b = ScriptRng::new(42);
        for &upper in &uppers {
            for _ in 0..8 {
                assert_eq!(a.pick(upper), b.pick(upper));
            }
        }
        let mut c = ScriptRng::new(42);
        let mut d = ScriptRng::new(99);
        assert_ne!(c.pick(1_000), d.pick(1_000));
    }

    #[test]
    fn new_resets_stream_for_mission_replay() {
        let mut rng = ScriptRng::new(5489);
        let first = rng.pick(100);
        let _ = rng.pick(100);
        rng = ScriptRng::new(5489);
        assert_eq!(rng.pick(100), first);
    }
}
