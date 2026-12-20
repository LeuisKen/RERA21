//! Vehicle loss selection and fragment motion. All random choices are made at
//! creation, even for offscreen fragments. Rendering only reads the result.
use alloc::vec::Vec;

/// Positions and velocities are in thousandths of a lepton. Angles use the
/// same scale in degrees. This keeps the per-tick gravity of 1.4 exact.
pub const SCALE: i32 = 1_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub min: u32,
    pub max: u32,
    pub explosions: usize,
    pub force_last: bool,
    /// Indices follow rule order, including entries without mounted artwork.
    pub pieces: Vec<Launch>,
    /// Empty for sprite debris. Voxel types are visited in order, cyclically.
    pub voxel_maximums: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loss {
    pub explosion: Option<usize>,
    pub pieces: Vec<(usize, Motion)>,
    /// Leading fragments that moved behind the object cursor when slots
    /// were removed. Only the remaining suffix moves on its creation tick.
    pub deferred_pieces: usize,
    /// The explosion follows all fragments in the same queue.
    pub deferred_explosion: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Launch {
    pub horizontal: i32,
    pub vertical: (i32, i32),
    pub spin: (i32, i32),
    pub voxel: bool,
    /// Inclusive range of logic ticks between animation frames.
    pub delay: (u32, u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Motion {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub vx: i32,
    pub vy: i32,
    pub vz: i32,
    pub angle: i32,
    pub spin: i32,
    pub axis: [i32; 3],
    pub delay: u32,
}

// Inclusive scenario draws sort the endpoints and reject excess bit patterns.
// A singleton never advances the stream.
fn range(a: u32, b: u32, next: &mut impl FnMut() -> u32) -> u32 {
    let span = a.abs_diff(b);
    if span == 0 {
        return a;
    }
    let mask = u32::MAX >> span.leading_zeros();
    loop {
        let value = next() & mask;
        if value <= span {
            return a.min(b) + value;
        }
    }
}

pub fn count(min: u32, max: u32, next: &mut impl FnMut() -> u32) -> u32 {
    let max = max.max(min);
    if max == 0 {
        return 0;
    }
    range(min, max - 1, next)
}

pub fn pick_piece(len: usize, next: &mut impl FnMut() -> u32) -> Option<usize> {
    let last = u32::try_from(len.checked_sub(1)?).ok()?;
    Some(range(0, last, next) as usize)
}

pub fn pick_explosion(
    len: usize,
    force_last: bool,
    next: &mut impl FnMut() -> u32,
) -> Option<usize> {
    let last = len.checked_sub(1)?;
    // Explosion selection always consumes a raw word, even for one choice.
    let index = next() as usize % len;
    Some(if force_last { last } else { index })
}

pub fn voxel_count(maximum: u32, remaining: u32, next: &mut impl FnMut() -> u32) -> u32 {
    let value = (next() as i32).unsigned_abs();
    (value % maximum.saturating_add(1)).min(remaining)
}

impl Profile {
    pub fn roll(&self, next: &mut impl FnMut() -> u32) -> Loss {
        let mut remaining = count(self.min, self.max, next);
        let mut pieces = Vec::new();
        if self.voxel_maximums.is_empty() {
            while remaining > 0 {
                let Some(index) = pick_piece(self.pieces.len(), next) else {
                    break;
                };
                pieces.push((index, self.pieces[index].start(next)));
                remaining -= 1;
            }
        } else {
            let entries = self.pieces.iter().zip(&self.voxel_maximums);
            // Malformed lists with no productive entry cannot drain a budget.
            if entries.clone().any(|(_, &limit)| limit > 0) {
                while remaining > 0 {
                    for (index, (&launch, &limit)) in entries.clone().enumerate() {
                        let n = voxel_count(limit, remaining, next);
                        for _ in 0..n {
                            pieces.push((index, launch.start(next)));
                        }
                        remaining -= n;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
            }
        }
        let explosion = pick_explosion(self.explosions, self.force_last, next);
        // Outside the projectile pass there is no active object cursor.
        Loss {
            deferred_pieces: pieces.len(),
            deferred_explosion: false,
            pieces,
            explosion,
        }
    }
}

// The velocity divisor is truncated before the signed remainder operation.
// A zero-width range still has a draw, but cannot divide by zero.
fn offset(word: u32, width: i64) -> i32 {
    let divisor = width / i64::from(SCALE);
    let remainder = i64::from(word as i32).abs() % divisor.abs().max(1);
    (remainder * i64::from(SCALE)).min(i64::from(i32::MAX)) as i32
}

impl Launch {
    pub fn shp(horizontal: i32, min_z: i32, rate: u32, random_rate: Option<(u32, u32)>) -> Self {
        let ticks = |v| 900_u32.checked_div(v).unwrap_or(0);
        let delay = match random_rate {
            Some((lo, hi)) if ticks(hi) > 0 => (ticks(lo).min(ticks(hi)), ticks(hi)),
            _ => (ticks(rate), ticks(rate)),
        };
        Self {
            horizontal,
            vertical: (min_z, 3_500),
            spin: (0, 0),
            voxel: false,
            delay,
        }
    }

    pub fn start(self, next: &mut impl FnMut() -> u32) -> Motion {
        let delay = range(self.delay.0, self.delay.1, next).max(1);
        let spin = if self.voxel {
            // Angular bounds are authored in degrees but sampled in whole radians.
            let radians = (i64::from(self.spin.1) - i64::from(self.spin.0)) * 1_000 / 57_296;
            let extra = i64::from(offset(next(), radians + i64::from(SCALE))) * 57_296 / 1_000;
            (i64::from(self.spin.0) + extra).rem_euclid(360_000) as i32
        } else {
            0
        };
        let width = i64::from(self.vertical.1) - i64::from(self.vertical.0) + i64::from(SCALE);
        let vz = self.vertical.0.saturating_add(offset(next(), width));
        let lateral =
            |word| offset(word, 2 * i64::from(self.horizontal)).saturating_sub(self.horizontal);
        let vy = lateral(next());
        let vx = lateral(next());
        let mut axis = || range(0, 131_070, next) as i32 - 65_535;
        let [z, y, x] = [axis(), axis(), axis()];
        Motion {
            z: (if self.voxel { 10 } else { 30 }) * SCALE,
            vx,
            vy,
            vz,
            spin,
            axis: [x, y, z],
            delay,
            ..Motion::default()
        }
    }
}

impl Motion {
    pub fn step(&mut self) {
        self.vz = self.vz.saturating_sub(1_400);
        self.z = self.z.saturating_add(self.vz);
        self.x = self.x.saturating_add(self.vx);
        self.y = self.y.saturating_add(self.vy);
        self.angle = (self.angle + self.spin).rem_euclid(360_000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_three_piece_launch_keeps_the_body_and_shadow_together() {
        // Captured words beginning at the count draw, then the six words
        // belonging to each launch and finally the explosion selector.
        let mut words = [
            1_016_953_153_u32,
            1_815_723_745,
            327_978_865,
            3_400_500_773,
            1_665_649_698,
            3_738_835_947,
            5_824_720,
            1_737_384_182,
            3_537_378_862,
            3_913_564_789,
            615_389_033,
            3_617_510_740,
            1_769_498_129,
            1_905_018_454,
            3_033_917_039,
            2_468_430_824,
            4_244_515_991,
            3_775_120_508,
            3_697_767_266,
            1_781_225_037,
        ]
        .into_iter();
        let profile = Profile {
            min: 3,
            max: 3,
            explosions: 1,
            pieces: alloc::vec![Launch::shp(25_000, 25_000, 900, Some((220, 600)))],
            ..Profile::default()
        };
        let loss = profile.roll(&mut || words.next().expect("unexpected draw"));
        assert_eq!(words.next(), None);
        assert_eq!(loss.explosion, Some(0));
        assert_eq!(loss.pieces.len(), 3);
        let expected = [(-2, -10, 30, 48), (-18, 9, 27, 38), (-3, -18, 39, 78)];
        for ((index, mut m), (x, y, z, distance)) in loss.pieces.into_iter().zip(expected) {
            assert_eq!(index, 0);
            assert_eq!(m.delay, 1);
            assert_eq!(m.z, 30 * SCALE);
            assert_eq!((m.vx, m.vy, m.vz), (x * SCALE, y * SCALE, z * SCALE));
            for _ in 0..23 {
                m.step();
            }
            assert_eq!((m.x, m.y), (x * 23 * SCALE, y * 23 * SCALE));
            assert_eq!((m.z * 15 + 52 * SCALE) / (104 * SCALE), distance);
        }
    }

    #[test]
    fn count_sorts_the_reduced_ceiling_and_only_explosion_draws_for_a_singleton() {
        assert_eq!(count(0, 0, &mut || panic!()), 0);
        assert_eq!(count(0, 1, &mut || panic!()), 0);
        assert_eq!(count(3, 3, &mut || 0), 2);
        assert_eq!(pick_piece(1, &mut || panic!()), Some(0));
        let mut words = [3, 2, 7, 9].into_iter();
        let mut next = || words.next().unwrap();
        assert_eq!(pick_piece(3, &mut next), Some(2));
        assert_eq!(pick_explosion(1, false, &mut next), Some(0));
        assert_eq!(pick_explosion(4, true, &mut next), Some(3));
        assert_eq!(words.next(), None);
    }

    #[test]
    fn voxel_lists_wrap_until_the_budget_is_spent_and_zero_lists_do_not_loop() {
        let launch = Launch {
            voxel: true,
            spin: (12_000, 24_000),
            ..Launch::shp(10_000, 28_000, 900, None)
        };
        let mut profile = Profile {
            min: 3,
            max: 4,
            pieces: alloc::vec![launch, launch],
            voxel_maximums: alloc::vec![1, 1],
            ..Profile::default()
        };
        let loss = profile.roll(&mut || 1);
        assert_eq!(loss.pieces.len(), 3);
        for (i, (index, m)) in loss.pieces.into_iter().enumerate() {
            assert_eq!(index, i % 2);
            assert_eq!(m.z, 10 * SCALE);
            assert_eq!(m.spin, 12 * SCALE);
        }
        profile.voxel_maximums.fill(0);
        assert!(profile.roll(&mut || panic!()).pieces.is_empty());
    }
}
