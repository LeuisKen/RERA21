//! Shared simulation draws for guard visits, aircraft navigation and firing.
//! Presentation, including frame interpolation, never advances this clock.

use core::ops::RangeInclusive;

const WORDS: usize = 250;
const OFFSET: usize = 103;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScenarioRng {
    state: [u32; WORDS],
    cursor: usize,
}

impl ScenarioRng {
    pub fn new(seed: u32) -> Self {
        // These are the four input and output masks of the scenario seed
        // mixer. The high halves of both shifts sign-extend.
        const MIX: [(u32, u32); 4] = [
            (3_131_664_519, 1_259_289_432),
            (504_877_868, 3_899_977_923),
            (62_708_796, 1_767_228_838),
            (255_054_258, 1_437_059_654),
        ];
        let state = core::array::from_fn(|i| {
            let (mut a, mut b) = (seed, i as u32);
            for (key, mask) in MIX {
                let v = key ^ b;
                let top = ((v as i32) >> 16) as u32;
                let bottom = u32::from(v as u16);
                let diff = bottom
                    .wrapping_mul(bottom)
                    .wrapping_sub(top.wrapping_mul(top))
                    .wrapping_sub(1);
                let halves = (diff << 16) | ((diff as i32 >> 16) as u32);
                (a, b) = (
                    b,
                    a ^ (mask ^ halves).wrapping_add(bottom.wrapping_mul(top)),
                );
            }
            b
        });
        Self { state, cursor: 0 }
    }

    /// Save the circular window in draw order, independent of its in-memory cursor.
    pub fn window(&self) -> impl Iterator<Item = u32> + '_ {
        self.state[self.cursor..]
            .iter()
            .chain(&self.state[..self.cursor])
            .copied()
    }

    pub fn from_window(words: &[u32]) -> Option<Self> {
        let state = <[u32; WORDS]>::try_from(words).ok()?;
        state
            .iter()
            .any(|&v| v != 0)
            .then_some(Self { state, cursor: 0 })
    }

    pub fn next_u32(&mut self) -> u32 {
        let pos = self.cursor;
        self.state[pos] ^= self.state[(pos + OFFSET) % WORDS];
        self.cursor = (pos + 1) % WORDS;
        self.state[pos]
    }

    pub fn range(&mut self, bounds: RangeInclusive<u32>) -> u32 {
        let (a, b) = bounds.into_inner();
        let span = a.abs_diff(b);
        if span == 0 {
            return a;
        }
        let mask = u32::MAX >> span.leading_zeros();
        loop {
            let offset = self.next_u32() & mask;
            if offset <= span {
                return a.min(b) + offset;
            }
        }
    }
}

/// Reports assigned when a group boards, delivered in unloading order.
/// The last state window is sufficient even for large scripted manifests.
#[derive(Default)]
pub struct BoardingReports {
    words: alloc::vec::Vec<u16>,
    remaining: u32,
}

impl BoardingReports {
    pub fn disembark(&mut self) -> Option<u16> {
        self.remaining = self.remaining.checked_sub(1)?;
        let index = self.remaining as usize % WORDS;
        let report = self.words[index];
        if self.remaining as usize >= WORDS {
            // Undo the newest update for this slot. XOR is independent
            // across bits, so report selection needs only the low half.
            self.words[index] = report ^ self.words[(index + OFFSET) % WORDS];
        }
        Some(report)
    }
}

impl ScenarioRng {
    pub(crate) fn board(&mut self, count: u32) -> BoardingReports {
        let mut words = alloc::vec::Vec::with_capacity((count as usize).min(WORDS));
        for i in 0..count as usize {
            let report = self.next_u32() as u16;
            if i < WORDS {
                words.push(report);
            } else {
                words[i % WORDS] = report;
            }
        }
        BoardingReports {
            words,
            remaining: count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_belong_to_the_embarked_crew_and_unload_in_reverse_order() {
        for n in [0, 1, 8, 250, 251, 750, 2393] {
            let mut rng = ScenarioRng::new(3);
            for _ in 0..43 {
                rng.next_u32();
            }
            let mut single = rng.clone();
            let mut expected: alloc::vec::Vec<_> =
                (0..n).map(|_| single.next_u32() as u16).collect();
            let mut boarded = rng.board(n);
            assert_eq!(rng, single);
            assert!(boarded.words.len() <= WORDS);
            while let Some(variant) = expected.pop() {
                assert_eq!(boarded.disembark(), Some(variant));
            }
            assert_eq!(boarded.disembark(), None);
        }
    }

    #[test]
    fn scenario_seeds_include_zero_and_keep_signed_carries() {
        for (seed, draws) in [
            (
                0,
                [1_229_352_179, 1_781_224_790, 2_424_954_917, 2_632_964_923],
            ),
            (
                1,
                [2_025_287_381, 660_436_142, 3_663_968_561, 2_901_129_938],
            ),
            (
                1234,
                [1_957_614_067, 3_705_063_420, 2_554_278_387, 2_526_736_502],
            ),
        ] {
            let mut rng = ScenarioRng::new(seed);
            assert_eq!(core::array::from_fn(|_| rng.next_u32()), draws);
        }
    }

    #[test]
    fn fixed_bounds_consume_nothing_and_rejections_consume_a_full_draw() {
        let mut rng = ScenarioRng::new(0);
        assert_eq!(rng.range(2..=2), 2);
        // The first two low-bit samples are 3 and 2.
        assert_eq!(rng.range(10..=12), 12);
        assert_eq!(rng.next_u32(), 2_424_954_917);
    }
}

#[cfg(test)]
mod stream_vectors {
    use super::ScenarioRng;

    #[test]
    fn tap_and_cursor_wrap_preserve_the_stream() {
        let mut rng = ScenarioRng::new(u32::MAX);
        let mut draws = (0..1024).map(|i| (i, rng.next_u32()));
        for (index, expected) in [
            (0, 4_189_085_244),
            (1, 3_908_192_321),
            (146, 3_363_945_465),
            (147, 2_857_071_614),
            (249, 2_113_587_631),
            (250, 2_932_164_723),
            (1023, 3_569_847_567),
        ] {
            let (_, actual) = draws.find(|&(i, _)| i == index).unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn rejection_singletons_and_reversed_bounds_keep_the_next_draw_in_sync() {
        let mut rng = ScenarioRng::new(0);
        for (lo, hi, expected) in [
            (0, 7, 3),
            (0, 1, 0),
            (0, 99, 37),
            (0, 1, 1),
            (0, 99, 14), // Rejects two values above 99.
            (0, 3, 0),
            (0, 0, 0),
            (1, 0, 1),
            (7, 4, 6),
            (17, 17, 17),
            (5, 37, 21),
            (0, 6, 2),
        ] {
            assert_eq!(rng.range(lo..=hi), expected);
        }
        assert_eq!(rng.next_u32(), 3_709_087_347);
    }
}
