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
    pub(crate) deck: u8,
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
mod tests;
