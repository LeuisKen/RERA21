//! Vertical suspension of surface hovercraft. This is relative to the
//! travel surface, never an aircraft height or a change of occupancy layer.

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
    period: u32,
}

impl Battle {
    /// Apply scenario values once. HoverBob is a duration in minutes.
    pub fn set_hover_suspension(&mut self, height: i64, damping: i64, bob: i64, gravity: u32) {
        let fleet = &mut self.hover_fleet;
        fleet.height = (height / ONE).clamp(0, i64::from(u16::MAX)) as i32;
        fleet.damping = damping.clamp(0, ONE);
        fleet.gravity = i64::from(gravity.min(u32::from(u16::MAX)));
        fleet.period = ((bob.clamp(0, i64::from(i32::MAX)) * 900 + ONE / 2) / ONE) as u32;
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
            body.advance(&self.hover_fleet, self.tick, climbing);
            true
        });
        self.hover_fleet.bodies = bodies;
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
        let period = if self.id & 1 == 0 {
            fleet.period * 11 / 10
        } else {
            fleet.period
        };
        let phase = tick.wrapping_add(self.id.wrapping_mul(2));
        let raised = rest + i64::from(wave(phase, period));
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

/// Two leptons of sinusoidal displacement. Rational half-wave over a
/// fixed-point phase keeps replays identical without a platform math library.
fn wave(tick: u32, period: u32) -> i32 {
    if period == 0 {
        return 0;
    }
    let phase = i64::from(tick % period) * 2 * ONE / i64::from(period);
    let t = phase % ONE;
    let arc = t * (ONE - t);
    // Truncate the displaced *height*, not the signed wave separately.
    let signed = if phase < ONE { 32 * arc } else { -32 * arc };
    signed.div_euclid(5 * ONE * ONE - 4 * arc) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_is_clocked_by_simulation_and_reacts_to_climbs() {
        let rules = HoverFleet {
            height: 120,
            period: 36,
            gravity: 6,
            damping: 26_214,
            ..Default::default()
        };
        let mut a = Suspension {
            id: 7,
            ..Default::default()
        };
        let mut b = Suspension {
            id: 8,
            ..Default::default()
        };
        let mut low = i32::MAX;
        let mut high = 0;
        let mut dephased = false;
        for tick in 0..240 {
            a.advance(&rules, tick, false);
            b.advance(&rules, tick, false);
            if tick >= 120 {
                low = low.min(a.clearance);
                high = high.max(a.clearance);
                dephased |= a.clearance != b.clearance;
            }
        }
        assert!((75..=85).contains(&low) && (98..=106).contains(&high) && dephased);
        let mut climbing = a;
        for tick in 240..252 {
            a.advance(&rules, tick, false);
            climbing.advance(&rules, tick, true);
        }
        assert!(climbing.clearance > a.clearance);
        assert_eq!(wave(1, 0), 0);
        assert_eq!((wave(9, 36), wave(27, 36)), (2, -2));
    }
}
