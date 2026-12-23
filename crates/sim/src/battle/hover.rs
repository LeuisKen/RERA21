//! Vertical suspension of surface hovercraft. This is relative to the
//! travel surface, never an aircraft height or a change of occupancy layer.

use super::projectiles::{WAVE_SCALE, phase_wave};
use super::{Battle, LocomotorKind};
use alloc::vec::Vec;

const ONE: i64 = 65_536;

#[derive(Clone, Copy, Debug, Default)]
struct Suspension {
    id: u32,
    clearance: i32,
    speed_q16: i64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct HoverFleet {
    bodies: Vec<Suspension>,
    height: i32,
    gravity: i64,
    damping: i64,
    cycles: [BobCycle; 2],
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
