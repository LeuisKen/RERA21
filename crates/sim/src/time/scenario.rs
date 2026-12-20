//! Shared simulation draws for guard visits, aircraft navigation and firing.
//! Presentation, including frame interpolation, never advances this clock.

use core::ops::RangeInclusive;

const WORDS: usize = 250;
const OFFSET: usize = 103;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScenarioRng {
    state: [u32; WORDS],
    cursor: usize,
}

impl ScenarioRng {
    pub(crate) fn new(seed: u32) -> Self {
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

    pub(crate) fn next_u32(&mut self) -> u32 {
        let pos = self.cursor;
        self.state[pos] ^= self.state[(pos + OFFSET) % WORDS];
        self.cursor = (pos + 1) % WORDS;
        self.state[pos]
    }

    pub(crate) fn range(&mut self, bounds: RangeInclusive<u32>) -> u32 {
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

#[cfg(test)]
mod tests {
    use super::*;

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
