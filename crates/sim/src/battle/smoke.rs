//! Drifting smoke. The emitter runs on the scenario frame grid and its
//! particles continue moving after the source has stopped producing smoke.
use super::Battle;
use crate::time::scenario::ScenarioRng;
use alloc::vec::Vec;

/// Fixed-point scale for rates and velocities.
pub const ONE: i64 = 1_000_000;

#[derive(Debug, Clone, Copy)]
pub struct SmokeProfile {
    pub lifetime: u32,
    pub interval: u32,
    pub radius: u16,
    pub slowdown: i64,
    pub cutoff: i64,
    pub fade: i64,
    pub max_ec: u16,
    pub translucency: u8,
    pub velocity: i64,
    pub deceleration: i64,
    pub wind: [i32; 2],
    pub start: u16,
    pub end: u16,
    pub advance: u16,
    pub delete_at_end: bool,
}

#[derive(Debug)]
pub struct Puff {
    pub offset: [i32; 3],
    pub frame: u16,
    pub translucency: u8,
    remaining: u32,
    velocity: i64,
    drift: [i32; 2],
    serial: u32,
}

impl Puff {
    fn spawn(
        rng: &mut ScenarioRng,
        serial: u32,
        origin: [i32; 3],
        profile: &SmokeProfile,
        timer: i64,
    ) -> Self {
        let radius = i32::from(profile.radius) + 1;
        let mut offset = origin;
        for coord in &mut offset[..2] {
            *coord = coord.saturating_add((rng.next_u32() as i32) % radius);
        }
        offset[2] = offset[2].saturating_add(10);
        let delta = i64::from((rng.next_u32() as i32) % 2);
        let extra = (rng.next_u32() as i32).unsigned_abs() % u32::from(profile.max_ec.max(1));
        let slowdown = (timer - i64::from(profile.interval) * ONE).saturating_mul(35) / 100;
        Self {
            offset,
            frame: profile.start,
            translucency: if timer > profile.fade {
                profile.translucency.saturating_add(25).min(100)
            } else {
                profile.translucency
            },
            remaining: u32::from(profile.max_ec) + extra,
            drift: [0; 2],
            serial,
            velocity: (profile.velocity + delta * ONE - slowdown).max(2 * ONE),
        }
    }

    fn update(&mut self, frame: u32, rng: &mut ScenarioRng, p: &SmokeProfile) -> bool {
        if frame % 2 != 0 && rng.next_u32() & 3 == 0 {
            let axis = (rng.next_u32() & 1) as usize;
            let adjustment = (rng.next_u32() as i32).unsigned_abs() % 3;
            self.drift[axis] = (self.drift[axis] + adjustment as i32 - 1).clamp(-5, 5);
        }
        let phase = self
            .serial
            .wrapping_add(u32::from(p.max_ec))
            .wrapping_sub(self.remaining) as i32;
        let stride = i32::from(p.advance) + (self.serial & 1) as i32;
        if self.frame < p.end && phase.checked_rem(stride) == Some(0) {
            self.frame += 1;
            if self.frame == p.end && p.delete_at_end {
                return false;
            }
        }
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining == 0 {
            return false;
        }
        if self.velocity > 3 * ONE {
            self.velocity = self.velocity.saturating_sub(p.deceleration);
        }
        for axis in 0..2 {
            self.offset[axis] = self.offset[axis]
                .saturating_add(p.wind[axis])
                .saturating_add(self.drift[axis]);
        }
        self.offset[2] = self.offset[2].saturating_add((self.velocity / ONE) as i32);
        true
    }
}

#[derive(Debug)]
pub struct SmokeEmitter {
    origin: [i32; 3],
    timer: i64,
    remaining: u32,
    puffs: Vec<Puff>,
}

impl SmokeEmitter {
    pub fn new(origin: [i32; 3], p: &SmokeProfile) -> Self {
        Self {
            origin,
            timer: i64::from(p.interval) * ONE,
            remaining: p.lifetime,
            puffs: Vec::new(),
        }
    }
    pub fn particles(&self) -> &[Puff] {
        &self.puffs
    }
    /// Called once per simulation frame, after object missions, before
    /// house decisions. A birth does not visit its own motion until next frame.
    pub fn step(&mut self, b: &mut Battle, p: &SmokeProfile, serial: &mut u32) -> bool {
        let frame = b.tick_count().saturating_sub(1);
        let rng = &mut b.scenario_rng;
        self.puffs.retain_mut(|puff| puff.update(frame, rng, p));
        if self.remaining > 0 {
            let interval = (self.timer / ONE).max(1) as u32;
            if frame % interval == 0 {
                let id = *serial;
                *serial = serial.wrapping_add(1);
                self.puffs
                    .push(Puff::spawn(rng, id, self.origin, p, self.timer));
            }
            self.timer = self.timer.saturating_add(p.slowdown);
            self.remaining -= 1;
            if self.timer > p.cutoff {
                self.remaining = 0;
            }
        }
        self.remaining != 0 || !self.puffs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn two_vents_consume_position_velocity_lifetime_then_drift_in_order() {
        let mut b = Battle::new(8, 8, vec![], vec![false; 64]);
        b.seed_scenario(3);
        let p = SmokeProfile {
            lifetime: 1,
            interval: 10,
            radius: 5,
            slowdown: 2500,
            cutoff: 13 * ONE,
            fade: 12 * ONE + ONE / 2,
            max_ec: 80,
            translucency: 50,
            velocity: 9 * ONE,
            deceleration: ONE / 20,
            wind: [0; 2],
            start: 0,
            end: 20,
            advance: 4,
            delete_at_end: true,
        };
        let mut serial = 0;
        let mut a = SmokeEmitter::new([-92, -208, 312], &p);
        let mut c = SmokeEmitter::new([-92, 208, 312], &p);
        b.tick = 1;
        assert!(a.step(&mut b, &p, &mut serial));
        assert!(c.step(&mut b, &p, &mut serial));
        assert_eq!(a.puffs[0].offset, [-95, -208, 322]);
        assert_eq!(c.puffs[0].offset, [-92, 210, 322]);
        assert_eq!(a.puffs[0].remaining, 124);
        assert_eq!(c.puffs[0].remaining, 83);
        b.tick = 2;
        assert!(a.step(&mut b, &p, &mut serial));
        assert!(c.step(&mut b, &p, &mut serial));
        assert_eq!(a.puffs[0].offset[2], 329);
        assert_eq!(c.puffs[0].offset[2], 331);
        assert_eq!(b.scenario_rng.range(0..=255), 79);
        for frame in 3..=161 {
            b.tick = frame;
            a.step(&mut b, &p, &mut serial);
            c.step(&mut b, &p, &mut serial);
        }
        assert_eq!(serial, 2);
        assert!(a.puffs.is_empty() && c.puffs.is_empty());
    }
}
