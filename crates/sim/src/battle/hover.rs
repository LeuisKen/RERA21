//! Travel and vertical suspension of surface hovercraft. This is relative to the
//! travel surface, never an aircraft height or a change of occupancy layer.

use super::projectiles::{WAVE_SCALE, phase_wave};
use super::{Battle, LocomotorKind, Order, motion, turret::DriveTurn};
use alloc::vec::Vec;

const ONE: i64 = 65_536;

#[derive(Clone, Copy, Debug, Default)]
struct Suspension {
    id: u32,
    clearance: i32,
    speed_q16: i64,
    travel: Glide,
}

#[derive(Clone, Debug, Default)]
pub(super) struct HoverFleet {
    bodies: Vec<Suspension>,
    height: i32,
    gravity: i64,
    damping: i64,
    cycles: [BobCycle; 2],
    thrust: Option<Thrust>,
}

/// Wrapping uses whole steps. Angular velocity depends on the full duration.
/// Keep one reciprocal per cadence so the hot path needs just a remainder
/// and an integer lookup in the shared angle table.
#[derive(Clone, Copy, Debug, Default)]
struct BobCycle {
    steps: u32,
    samples_per_tick_q32: u64,
}

impl BobCycle {
    const SAMPLES: u64 = 8192;

    fn new(ticks_q32: u128) -> Self {
        let steps = (ticks_q32 >> 32).min(u128::from(u32::MAX)) as u32;
        if steps == 0 {
            return Self::default();
        }
        Self {
            steps,
            samples_per_tick_q32: ((u128::from(Self::SAMPLES) << 64) / ticks_q32) as u64,
        }
    }

    fn offset(self, tick: u32) -> i64 {
        if self.steps == 0 {
            return 0;
        }
        let phase = u64::from(tick % self.steps) * self.samples_per_tick_q32;
        let index = ((phase + (1 << 31) - 1) >> 32).min(Self::SAMPLES - 1);
        let (sin, _) = phase_wave(index as usize);
        // Two leptons of displacement, rounded down after adding to the height.
        (2 * sin).div_euclid(WAVE_SCALE)
    }
}

impl Battle {
    /// Apply scenario values once. Height and damping use Q16.
    pub fn set_hover_suspension(
        &mut self,
        height: i64,
        damping: i64,
        bob_ticks_q32: u64,
        gravity: u32,
    ) {
        let fleet = &mut self.hover_fleet;
        fleet.height = (height / ONE).clamp(0, i64::from(u16::MAX)) as i32;
        fleet.damping = damping.clamp(0, ONE);
        fleet.gravity = i64::from(gravity.min(u32::from(u16::MAX)));
        let duration = u128::from(bob_ticks_q32);
        fleet.cycles = [BobCycle::new(duration * 11 / 10), BobCycle::new(duration)];
    }

    pub(super) fn bind_hover(&mut self, id: u32, kind: LocomotorKind) {
        let bodies = &mut self.hover_fleet.bodies;
        if kind != LocomotorKind::Hover && bodies.is_empty() {
            return;
        }
        match (bodies.binary_search_by_key(&id, |body| body.id), kind) {
            (Err(i), LocomotorKind::Hover) => bodies.insert(
                i,
                Suspension {
                    id,
                    ..Default::default()
                },
            ),
            (Ok(i), _) if kind != LocomotorKind::Hover => {
                bodies.remove(i);
            }
            _ => {}
        }
    }

    pub(super) fn tick_hovercraft(&mut self) {
        if self.hover_fleet.bodies.is_empty() {
            return;
        }
        // The counter was advanced when the step opened. Suspension samples
        // the start of that interval, including frame zero at scenario start.
        let frame = self.tick.saturating_sub(1);
        let mut bodies = core::mem::take(&mut self.hover_fleet.bodies);
        bodies.retain_mut(|body| {
            let Some(i) = self.index_of(body.id) else {
                return false;
            };
            let a = &self.agents[i];
            if self.units[i].hp <= 0 || a.motion.kind != LocomotorKind::Hover as u8 {
                return false;
            }
            if self.offline_at(i) {
                body.speed_q16 = body.speed_q16.min(0) - self.hover_fleet.gravity * ONE;
                body.clearance = (i64::from(body.clearance) + body.speed_q16 / ONE).max(0) as i32;
                if body.clearance == 0 {
                    body.speed_q16 = 0;
                }
                return true;
            }
            let climbing = a.move_cooldown != 0
                && self.terrain_grid().is_some_and(|grid| {
                    let m = &a.motion;
                    let target = self.units[i];
                    let origin = grid.get(i32::from(m.from_x), i32::from(m.from_y));
                    let destination = grid.get(target.x, target.y);
                    origin.zip(destination).is_some_and(|(from, to)| {
                        from.surface_z(m.from_bridge, 0, 0)
                            < to.surface_z(m.flags & super::FLAG_ON_BRIDGE != 0, 0, 0)
                    })
                });
            body.advance(&self.hover_fleet, frame, climbing);
            true
        });
        self.hover_fleet.bodies = bodies;
    }

    /// Suspension changes the physical aim point, never the occupancy layer.
    pub(super) fn hover_clearance_at(&self, i: usize) -> i32 {
        if self.agents[i].motion.kind != LocomotorKind::Hover as u8 {
            return 0;
        }
        let bodies = &self.hover_fleet.bodies;
        bodies
            .binary_search_by_key(&self.units[i].id, |body| body.id)
            .map_or(0, |j| bodies[j].clearance)
    }

    pub fn hover_clearances(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.hover_fleet
            .bodies
            .iter()
            .map(|b| (b.id, b.clearance as u32))
    }
}

const FULL: u64 = 1 << 32;
const EIGHTH: u16 = 8192;

#[derive(Clone, Copy, Debug)]
struct Thrust {
    rise: u64,
    fall: u64,
    boost_q16: u64,
}

impl Thrust {
    fn rate(ticks_q32: u64) -> u64 {
        ((1u128 << 64) / u128::from(ticks_q32.max(FULL))) as u64
    }
}

/// Horizontal motion is independent of hull facing. Keep it only on hovercraft.
/// Offsets are relative to the current reservation, including any overshoot
/// from the preceding leg. The script sees arrival only at the physical handoff.
#[derive(Clone, Copy, Default, Debug)]
struct Glide {
    throttle: u64,
    desired: u16,
    turn: DriveTurn,
    offset: (i16, i16),
    active: bool,
    remainder: u8,
    paid: Option<u32>,
}

impl Glide {
    fn step(&mut self, thrust: Thrust, rot: u16, top: u16, approach: bool, straight: bool) -> u16 {
        let (dx, dy) = (-i32::from(self.offset.0), -i32::from(self.offset.1));
        let desired = motion::bearing(dx, dy);
        self.turn.advance();
        let current = self.turn.sample(self.desired);
        if desired != self.desired {
            self.turn = DriveTurn::begin(current, desired, rot.saturating_mul(2));
            self.desired = desired;
        }
        let heading = self.turn.sample(desired);
        let mut limit = if approach { FULL / 2 } else { FULL };
        if straight {
            limit = ((limit * thrust.boost_q16) >> 16).min(FULL);
        }
        if (heading.wrapping_sub(desired) as i16).unsigned_abs() > EIGHTH {
            limit = 0;
        }
        self.throttle = if self.throttle < limit {
            (self.throttle + thrust.rise).min(limit)
        } else {
            self.throttle.saturating_sub(thrust.fall).max(limit)
        };
        let speed = ((u64::from(top) * self.throttle) >> 32) as i32;
        let (mut x, mut y) = motion::displacement(heading, speed);
        // At one lepton per step both projected components may truncate
        // to zero indefinitely. Carry the fractional step at cruising pace.
        if speed == 1 && x == 0 && y == 0 && self.throttle == limit {
            self.remainder += 1;
            if self.remainder == 2 {
                (x, y) = motion::displacement(heading, 2);
                self.remainder = 0;
            }
        } else {
            self.remainder = 0;
        }
        let distance2 = i64::from(dx).pow(2) + i64::from(dy).pow(2);
        if speed > 0 && distance2 < i64::from(speed + 1).pow(2) {
            self.active = false;
        }
        self.offset = ((x - dx) as i16, (y - dy) as i16);
        heading
    }
}

impl Battle {
    pub fn set_hover_travel(
        &mut self,
        acceleration_ticks_q32: u64,
        brake_ticks_q32: u64,
        boost_q16: i64,
    ) {
        self.hover_fleet.thrust =
            (acceleration_ticks_q32 != 0 || brake_ticks_q32 != 0).then(|| Thrust {
                rise: Thrust::rate(acceleration_ticks_q32),
                fall: Thrust::rate(brake_ticks_q32),
                boost_q16: if boost_q16 > 0 {
                    boost_q16.min(2 * ONE) as u64
                } else {
                    ONE as u64
                },
            });
    }

    #[inline]
    pub(super) fn is_hovercraft(&self, i: usize) -> bool {
        self.agents[i].motion.kind == LocomotorKind::Hover as u8
    }

    #[inline]
    pub(super) fn has_hover_travel(&self, i: usize) -> bool {
        let a = &self.agents[i];
        self.is_hovercraft(i)
            && a.motion.scale != 0
            && self.hover_fleet.thrust.is_some()
            && a.spec.is_some_and(|s| s.speed != 0)
    }

    pub(super) fn hover_crossing(&self, i: usize) -> bool {
        self.has_hover_travel(i)
            && self
                .hover_index(i)
                .is_some_and(|j| self.hover_fleet.bodies[j].travel.active)
    }

    fn hover_index(&self, i: usize) -> Option<usize> {
        self.hover_fleet
            .bodies
            .binary_search_by_key(&self.units[i].id, |b| b.id)
            .ok()
    }

    fn glide_sample(&self, i: usize, body: &Suspension, travel: &mut Glide) -> u16 {
        let a = &self.agents[i];
        let u = &self.units[i];
        let (dx, dy) = (
            u.x - i32::from(a.motion.from_x),
            u.y - i32::from(a.motion.from_y),
        );
        let (tx, ty) = match a.order {
            Order::Move { x, y } => (x.saturating_sub(u.x), y.saturating_sub(u.y)),
            _ => (0, 0),
        };
        let straight =
            (tx.signum(), ty.signum()) == (dx, dy) && tx.unsigned_abs().max(ty.unsigned_abs()) > 1;
        let (x, y) = travel.offset;
        let near = tx == 0
            && ty == 0
            && i64::from(x).pow(2) + i64::from(y).pow(2) + i64::from(body.clearance).pow(2)
                < 256 * 256;
        let base = (a.spec.map_or(0, |s| s.speed).min(100) * 256 / 100).min(255);
        let top = self.veteran_speed_at(i).apply_u16(base);
        let rot = a.body.map_or(0, |b| b.step32);
        travel.step(self.hover_fleet.thrust.unwrap(), rot, top, near, straight)
    }

    pub(super) fn start_hover(&mut self, i: usize) -> u16 {
        let Some(j) = self.hover_index(i) else {
            return 0;
        };
        let u = &self.units[i];
        let m = &self.agents[i].motion;
        let travel = &mut self.hover_fleet.bodies[j].travel;
        travel.offset.0 -= ((u.x - i32::from(m.from_x)) * 256) as i16;
        travel.offset.1 -= ((u.y - i32::from(m.from_y)) * 256) as i16;
        travel.active = true;
        self.advance_hover(i);
        self.agents[i].move_cooldown
    }

    pub(super) fn advance_hover(&mut self, i: usize) -> bool {
        let Some(j) = self.hover_index(i) else {
            return false;
        };
        let body = &self.hover_fleet.bodies[j];
        let mut travel = body.travel;
        if !travel.active {
            return false;
        }
        if travel.paid != Some(self.tick) {
            let heading = self.glide_sample(i, body, &mut travel);
            travel.paid = Some(self.tick);
            self.hover_fleet.bodies[j].travel = travel;
            if !self.agents[i].body.is_some_and(|b| b.scripted && b.turning) {
                self.set_rolling_heading(i, DriveTurn::yaw_from_raw(heading));
            }
        }
        let a = &mut self.agents[i];
        a.move_cooldown = u16::from(travel.active);
        a.motion.stride = a.move_cooldown;
        travel.active
    }

    pub(super) fn hover_samples(&self, i: usize) -> Option<[(i16, i16); 2]> {
        let body = &self.hover_fleet.bodies[self.hover_index(i)?];
        let mut travel = body.travel;
        let offset = travel.offset;
        if travel.active {
            self.glide_sample(i, body, &mut travel);
        }
        Some([offset, travel.offset])
    }
}

impl Suspension {
    fn advance(&mut self, fleet: &HoverFleet, tick: u32, climbing: bool) {
        if fleet.height == 0 {
            self.clearance = 0;
            self.speed_q16 = 0;
            return;
        }
        let measured = if climbing {
            self.clearance - fleet.height
        } else {
            self.clearance
        };
        let rest = (i64::from(self.clearance) * ONE + self.speed_q16) / ONE;
        let cycle = fleet.cycles[(self.id & 1) as usize];
        let phase = tick.wrapping_add(self.id.wrapping_mul(2));
        let raised = rest + cycle.offset(phase);
        if raised < 0 {
            self.speed_q16 = 0;
        }
        self.clearance = raised.clamp(0, i64::from(i32::MAX)) as i32;
        let acceleration = if measured < fleet.height {
            let lift =
                i64::from(fleet.height - measured) * ONE * fleet.gravity / i64::from(fleet.height);
            lift + if measured < fleet.height / 4 {
                fleet.gravity / 3 * ONE
            } else {
                0
            }
        } else {
            -fleet.gravity * ONE
        };
        self.speed_q16 = (self.speed_q16 + acceleration).clamp(-(1_i64 << 45), 1_i64 << 45)
            * fleet.damping
            / ONE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_wrap_point_discards_fractional_ticks() {
        let duration = (36_u128 << 32) - 1;
        let short = BobCycle::new(duration);
        let long = BobCycle::new(duration * 11 / 10);
        assert_eq!((short.steps, long.steps), (35, 39));
        assert_eq!((short.offset(9), short.offset(27)), (2, -2));
        assert_eq!((short.offset(34), short.offset(35)), (-1, 0));
        assert_eq!((long.offset(23), long.offset(24)), (-1, -2));
        assert_eq!((long.offset(36), long.offset(37)), (-2, -1));
        assert_eq!(BobCycle::new(0).offset(1), 0);
        assert_eq!(BobCycle::new(1).offset(u32::MAX), 0);
    }

    #[test]
    fn first_step_uses_the_initial_unit_phase() {
        use crate::battle::{KIND_TANK, Unit};
        let vehicle = |id, x| Unit {
            id,
            x,
            y: 0,
            side: 0,
            hp: 100,
            kind: KIND_TANK,
        };
        let mut battle = Battle::new(2, 1, alloc::vec![vehicle(1, 0), vehicle(2, 1)], Vec::new());
        battle.set_campaign(true);
        battle.set_hover_suspension(120 * ONE, ONE * 2 / 5, (36_u64 << 32) - 1, 6);
        for id in [1, 2] {
            assert!(battle.configure_locomotor(id, LocomotorKind::Hover));
        }
        for (a, b) in [(0, 1), (4, 5), (9, 10), (14, 15)] {
            battle.tick();
            assert!(battle.hover_clearances().eq([(1, a), (2, b)]));
        }
    }

    #[test]
    fn hovering_is_clocked_by_simulation_and_reacts_to_climbs() {
        let mut battle = Battle::new(1, 1, Vec::new(), alloc::vec![false]);
        battle.set_hover_suspension(120 * ONE, ONE * 2 / 5, (36_u64 << 32) - 1, 6);
        let rules = battle.hover_fleet;
        let mut a = Suspension {
            id: 7,
            ..Default::default()
        };
        let mut b = Suspension {
            id: 8,
            ..Default::default()
        };
        let mut steady = [(0, 0); 80];
        for tick in 0..240 {
            a.advance(&rules, tick, false);
            b.advance(&rules, tick, false);
            if tick >= 160 {
                steady[(tick - 160) as usize] = (a.clearance, b.clearance);
            }
        }
        let short = steady.map(|v| v.0);
        let long = steady.map(|v| v.1);
        assert_eq!((&short[..45], &long[..41]), (&short[35..], &long[39..]));
        assert_eq!(
            (short.iter().min(), short.iter().max()),
            (Some(&80), Some(&103))
        );
        assert_eq!(
            (long.iter().min(), long.iter().max()),
            (Some(&78), Some(&101))
        );
        let mut climbing = a;
        for tick in 240..252 {
            a.advance(&rules, tick, false);
            climbing.advance(&rules, tick, true);
        }
        assert!(climbing.clearance > a.clearance);
    }
}
