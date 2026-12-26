//! Vehicle loss selection and fragment motion. All random choices are made at
//! creation, even for offscreen fragments. Rendering only reads the result.
use alloc::vec::Vec;

/// Launch offsets and velocities use thousandths of a lepton, angles use
/// thousandths of a degree. In-flight coordinates use absolute leptons.
pub const SCALE: i32 = 1_000;

/// Snapshot of a lightning contact before area damage is resolved.
#[derive(Clone, Copy)]
pub struct StrikeSite {
    pub(crate) occupant: Option<u32>,
    pub(crate) height: u8,
    pub(crate) infantry: bool,
    pub(crate) loose_material: bool,
}

/// Selects a material catalogue, independent of which unit was struck.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Weapon(u32),
    Metallic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    pub name: [u8; 16],
    pub ticks: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blast {
    pub damage: i32,
    pub verses: [i32; 11],
    pub spread_256: u16,
    pub edge_1000: u16,
    pub affects_allies: bool,
    pub infantry_death: u8,
    pub wall: bool,
    pub wall_absolute: bool,
    pub wood: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Material {
    /// A non-bouncing animation still has a place in the visit order.
    pub stationary: bool,
    pub blast: Option<Blast>,
    pub elasticity: i32,
    pub duration: u32,
    pub interval: u32,
    pub trailer: Effect,
    pub expire: Effect,
    pub splash: Effect,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub min: u32,
    pub max: u32,
    pub explosions: usize,
    pub explosions_ticks: Vec<u32>,
    pub force_last: bool,
    /// Indices follow rule order, including entries without mounted artwork.
    pub pieces: Vec<Launch>,
    pub materials: Vec<Material>,
    /// Empty for sprite debris. Voxel types are visited in order, cyclically.
    pub voxel_maximums: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loss {
    pub explosion: Option<usize>,
    pub pieces: Vec<(usize, Motion)>,
    pub origin: [i32; 3],
    pub first_piece_id: u64,
    pub explosion_id: u64,
    /// Structures use one independently timed blast per foundation cell.
    pub bursts: Vec<BuildingBurst>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildingBurst {
    pub position: [i32; 3],
    pub index: usize,
    pub delay: u32,
    pub animation_id: u64,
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

/// A running fragment, separate from the immutable result of a launch roll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    x: f32,
    y: f32,
    z: f32,
    vx: f32,
    vy: f32,
    vz: f32,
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

/// The launch site supplies the lift, independently of the selected art.
#[derive(Clone, Copy)]
enum LaunchSite {
    Blast,
    Surface,
}

impl LaunchSite {
    fn sprite_lift(self) -> i32 {
        match self {
            Self::Blast => 20 * SCALE,
            Self::Surface => 0,
        }
    }
}

impl Profile {
    pub fn roll(&self, next: &mut impl FnMut() -> u32) -> Loss {
        let mut loss = self.roll_pieces(next);
        loss.explosion = pick_explosion(self.explosions, self.force_last, next);
        loss
    }

    pub(crate) fn roll_pieces(&self, next: &mut impl FnMut() -> u32) -> Loss {
        self.roll_budget(count(self.min, self.max, next), LaunchSite::Blast, next)
    }

    pub(crate) fn roll_surface(&self, count: u32, next: &mut impl FnMut() -> u32) -> Loss {
        self.roll_budget(count, LaunchSite::Surface, next)
    }

    fn roll_budget(
        &self,
        mut remaining: u32,
        site: LaunchSite,
        next: &mut impl FnMut() -> u32,
    ) -> Loss {
        let mut pieces = Vec::new();
        if self.voxel_maximums.is_empty() {
            while remaining > 0 {
                let Some(index) = pick_piece(self.pieces.len(), next) else {
                    break;
                };
                let launch = self.pieces[index];
                let motion = if self.materials.get(index).is_some_and(|m| m.stationary) {
                    Motion {
                        z: site.sprite_lift(),
                        delay: range(launch.delay.0, launch.delay.1, next).max(1),
                        ..Motion::default()
                    }
                } else {
                    launch.start_at(site, next)
                };
                pieces.push((index, motion));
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
                            pieces.push((index, launch.start_at(site, next)));
                        }
                        remaining -= n;
                        if remaining == 0 {
                            break;
                        }
                    }
                }
            }
        }
        // The caller assigns the world origin and IDs when enqueuing the loss.
        Loss {
            pieces,
            ..Loss::default()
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
        self.start_at(LaunchSite::Blast, next)
    }

    fn start_at(self, site: LaunchSite, next: &mut impl FnMut() -> u32) -> Motion {
        // All bouncing objects clear the ground. Only sheet fragments from
        // a wreck or weapon detonation start above that contact plane.
        const GROUND_CLEARANCE: i32 = 10 * SCALE;
        let lift = if self.voxel { 0 } else { site.sprite_lift() };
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
            z: GROUND_CLEARANCE + lift,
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

#[expect(
    clippy::float_arithmetic,
    reason = "fragment velocity and absolute position each round to binary32 on every step"
)]
impl Flight {
    /// The origin is in world leptons before applying the launch offsets.
    pub fn new(motion: Motion, x: i32, y: i32, z: i32) -> Self {
        let leptons = |v: i32| v as f32 / SCALE as f32;
        Self {
            x: x as f32 + leptons(motion.x),
            y: y as f32 + leptons(motion.y),
            z: z as f32 + leptons(motion.z),
            vx: leptons(motion.vx),
            vy: leptons(motion.vy),
            vz: leptons(motion.vz),
            angle: motion.angle,
            spin: motion.spin,
            axis: motion.axis,
            delay: motion.delay,
        }
    }

    /// Quantize the complete coordinate, including the origin, only on read.
    pub fn position(&self) -> (i32, i32, i32) {
        (self.x as i32, self.y as i32, self.z as i32)
    }

    pub fn step(&mut self) {
        self.vz -= 1.4;
        self.z += self.vz;
        self.x += self.vx;
        self.y += self.vy;
        self.angle = (i64::from(self.angle) + i64::from(self.spin)).rem_euclid(360_000) as i32;
    }

    pub fn below(&self, ground: i32) -> bool {
        self.z < ground as f32
    }

    /// Clamp to the contact plane. Pass zero elasticity to suppress bouncing.
    /// Returns true if the fragment should keep flying after contact.
    pub fn land(&mut self, ground: i32, elasticity: i32) -> bool {
        self.z = ground as f32;
        if elasticity <= 0 {
            return false;
        }
        let factor = elasticity as f32 / SCALE as f32;
        self.vx *= factor;
        self.vy *= factor;
        self.vz *= -factor;
        self.spin = self.spin.saturating_neg();
        // Integer speed components decide whether there is a rebound. Any
        // component reaching three suffices, so bound only the squared test.
        [self.vx, self.vy, self.vz]
            .into_iter()
            .map(|v| (v as i32).clamp(-3, 3))
            .map(|v| v * v)
            .sum::<i32>()
            >= 9
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_site_changes_landing_time_without_rerolling_motion() {
        let mut launch = Launch::shp(25 * SCALE, 29 * SCALE, 900, None);
        launch.vertical.1 = launch.vertical.0;
        let run = |site| {
            let mut draws = 0;
            let motion = launch.start_at(site, &mut || {
                draws += 1;
                draws
            });
            let mut f = Flight::new(motion, 0, 0, 208);
            let mut z = [0; 3];
            for height in &mut z {
                *height = f.position().2;
                f.step();
            }
            let mut age = z.len();
            while !f.below(208) && age < 100 {
                f.step();
                age += 1;
            }
            (motion, draws, z, age)
        };
        let (surface, a, z, contact) = run(LaunchSite::Surface);
        let (blast, b, raised, later) = run(LaunchSite::Blast);
        assert_eq!(a, b);
        assert_eq!(
            Motion {
                z: blast.z,
                ..surface
            },
            blast
        );
        assert_eq!((z, contact), ([218, 245, 271], 41));
        assert_eq!((raised, later), ([238, 265, 291], 42));
        launch.voxel = true;
        let voxel = launch.start(&mut || 1);
        assert_eq!(voxel.z, surface.z);
    }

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
        for ((index, m), (x, y, z, distance)) in loss.pieces.into_iter().zip(expected) {
            assert_eq!(index, 0);
            assert_eq!(m.delay, 1);
            assert_eq!(m.z, 30 * SCALE);
            assert_eq!((m.vx, m.vy, m.vz), (x * SCALE, y * SCALE, z * SCALE));
            let mut flight = Flight::new(m, 55 * 256, 68 * 256, 208);
            for _ in 0..23 {
                flight.step();
            }
            let (px, py, pz) = flight.position();
            assert_eq!((px, py), (55 * 256 + x * 23, 68 * 256 + y * 23));
            assert_eq!(((pz - 208) * 15 + 52) / 104, distance);
        }
    }

    #[test]
    fn absolute_position_and_velocity_round_separately_before_landing() {
        // Ages count actual updates. Removal of another object can skip a visit.
        // The two bursts originate at a cell centre and a moving subcell point.
        for (x, vx, vy, vz, ages, heights, contact, hit) in [
            (
                14080,
                -2,
                -10,
                30,
                [4, 10, 14, 15, 42],
                [344, 461, 511, 520, 233],
                43,
                (13994, 16978),
            ),
            (
                14080,
                -18,
                9,
                27,
                [4, 10, 14, 15, 38],
                [332, 431, 469, 475, 226],
                39,
                (13378, 17759),
            ),
            (
                14080,
                -3,
                -18,
                39,
                [4, 10, 14, 54, 55],
                [379, 550, 636, 264, 226],
                56,
                (13912, 16400),
            ),
            (
                13418,
                21,
                -4,
                27,
                [4, 10, 14, 15, 38],
                [332, 431, 469, 475, 226],
                39,
                (14237, 17252),
            ),
            (
                13418,
                20,
                -5,
                36,
                [4, 10, 14, 15, 51],
                [367, 521, 595, 610, 217],
                52,
                (14458, 17148),
            ),
        ] {
            let m = Motion {
                z: 30 * SCALE,
                vx: vx * SCALE,
                vy: vy * SCALE,
                vz: vz * SCALE,
                ..Motion::default()
            };
            let mut f = Flight::new(m, x, 68 * 256, 208);
            assert_eq!(f.position(), (x, 68 * 256, 238));
            for age in 1..=contact {
                f.step();
                if let Some(i) = ages.iter().position(|&a| a == age) {
                    assert_eq!(f.position().2, heights[i], "vz={vz} age={age}");
                }
                assert_eq!(f.below(208), age == contact, "vz={vz} age={age}");
            }
            assert!(!f.land(208, 0));
            assert_eq!(f.position(), (hit.0, hit.1, 208));
        }
    }

    #[test]
    fn bounce_retains_fractional_motion_and_reverses_spin() {
        let motion = Motion {
            vx: 6 * SCALE,
            vy: -3 * SCALE,
            vz: -5 * SCALE,
            angle: 359 * SCALE,
            spin: SCALE,
            ..Motion::default()
        };
        let mut f = Flight::new(motion, 200, 300, 208);
        assert!(!f.below(208));
        f.step();
        assert!(f.below(208));
        assert_eq!(f.angle, 0);
        let mut slow = f;
        assert!(!slow.land(208, 200));
        assert!(f.land(208, 500));
        assert_eq!(f.position(), (206, 297, 208));
        f.step();
        assert_eq!(f.angle, 359 * SCALE);
        assert_eq!(f.position(), (209, 295, 209));
        f.step();
        assert_eq!(f.position(), (212, 294, 210));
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
