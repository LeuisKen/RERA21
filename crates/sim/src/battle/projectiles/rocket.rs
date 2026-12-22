//! Independently launched ordnance. A rack owns its occupied rails through
//! flight and regeneration. Ordinary rounds do not carry a flight controller.
use super::{
    Battle, Flight, MissileSample,
    guidance::{Course, SCALE, bearing, phase_wave},
};
use alloc::vec::Vec;

/// Pitch and turn rate are 8192ths of a revolution. Height and length are leptons.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RocketRules {
    pub count: u8,
    pub pause: u16,
    pub tilt: u16,
    pub raise: i16,
    pub initial: i16,
    pub final_pitch: i16,
    pub turn: u16,
    pub altitude: u16,
    pub body: u16,
    pub lazy: bool,
    pub regen: u16,
    pub alternate: bool,
}

#[derive(Default)]
pub(super) struct Rack {
    rails: Vec<Rail>,
    alternate: bool,
    retired: bool,
}

#[derive(Clone, Copy)]
enum Rail {
    Rebuilding(u32),
    InFlight(Rocket),
}

impl Rack {
    fn ready(&self, tick: u32) -> Option<usize> {
        self.rails
            .iter()
            .position(|r| matches!(r, Rail::Rebuilding(at) if *at <= tick))
    }
}

#[derive(Clone, Copy)]
struct Rocket {
    kind: RocketRules,
    launched: u32,
    position: [i32; 3],
    target: [i32; 3],
    ceiling: i32,
    heading: i32,
    pitch: i32,
    speed: i32,
    cap: i32,
    acceleration: i32,
    cruise_distance: i32,
}

fn direction(angle: i32) -> (i64, i64) {
    phase_wave(angle.rem_euclid(8192) as usize)
}

impl Rocket {
    fn direction(self) -> [i64; 3] {
        let (sy, cy) = direction(self.heading);
        let (sz, cz) = direction(self.pitch);
        [cy * cz / SCALE, sy * cz / SCALE, sz]
    }

    fn sample(self, tick: u32, from: u32, slot: u8) -> MissileSample {
        MissileSample {
            from,
            launched: self.launched,
            tick,
            slot,
            position: self.position,
            // During tilt the motor is off. Keep the nose direction for the
            // same pose consumer that handles a moving round.
            velocity: self
                .direction()
                .map(|n| (n * i64::from(self.speed.max(256)) * 16 / SCALE) as i32),
        }
    }

    fn advance(&mut self, tick: u32) -> bool {
        let k = self.kind;
        let t = tick.saturating_sub(self.launched);
        if t < u32::from(k.pause) {
            return false;
        }
        let age = t - u32::from(k.pause);
        if age < u32::from(k.tilt) {
            self.pitch = i32::from(k.initial)
                + ((i64::from(k.final_pitch - k.initial) * i64::from(age)) / i64::from(k.tilt))
                    as i32;
            self.position[2] += i32::from(k.raise);
            return false;
        }
        let [dx, dy, dz] = core::array::from_fn(|axis| {
            i64::from(self.target[axis]) - i64::from(self.position[axis])
        });
        let distance = (dx * dx + dy * dy).isqrt() as i32;
        let turn = i32::from(k.turn).max(1);
        // A boost follows the launch rail in both axes. In particular,
        // a broadside ship must not yaw the ascending round at its target.
        // Once level-off has begun, descending below the ceiling is terminal.
        let boosting = self.cruise_distance == 0 && self.position[2] < self.ceiling;
        if !boosting && distance != 0 {
            let desired = 2048 - i32::from(bearing(dy, dx)) / 8;
            let delta = (desired - self.heading + 4096).rem_euclid(8192) - 4096;
            self.heading = (self.heading + delta.clamp(-turn, turn)).rem_euclid(8192);
        }
        self.speed = if self.acceleration == 0 {
            self.cap
        } else {
            (self.speed + self.acceleration).min(self.cap)
        };
        if boosting {
            self.pitch = i32::from(k.final_pitch);
        } else {
            self.cruise_distance = self.cruise_distance.max(distance).max(1);
            let goal = (2048 - i32::from(bearing(dz, i64::from(distance))) / 8).clamp(-2048, 2048);
            let desired = if k.lazy {
                goal + ((i64::from(i32::from(k.final_pitch) - goal) * i64::from(distance))
                    / i64::from(self.cruise_distance)) as i32
            } else if i64::from(distance) <= -dz {
                goal
            } else {
                0
            };
            self.pitch += (desired - self.pitch).clamp(-turn, turn);
            // The nose, not the centre of the model, contacts the target.
            let reach = i64::from(k.body) + i64::from(self.speed / 256);
            if dx * dx + dy * dy + dz * dz <= reach * reach {
                return true;
            }
        }
        let step = self
            .direction()
            .map(|n| (n * i64::from(self.speed) / (SCALE * 256)) as i32);
        for (pos, delta) in self.position.iter_mut().zip(step) {
            *pos = pos.saturating_add(delta);
        }
        self.cruise_distance != 0 && step[2] < 0 && self.position[2] <= self.target[2]
    }
}

impl Battle {
    pub(in crate::battle) fn retire_launcher(&mut self, id: u32) {
        if let Some(rack) = self.projectiles.racks.get_mut(&id) {
            if rack.rails.iter().any(|r| matches!(r, Rail::InFlight(_))) {
                rack.retired = true;
            } else {
                self.projectiles.racks.remove(&id);
            }
        }
    }

    pub fn rocket_rack(&self, id: u32) -> Option<(usize, usize, bool)> {
        let rack = self.projectiles.racks.get(&id)?;
        let ready = rack
            .rails
            .iter()
            .filter(|r| matches!(r, Rail::Rebuilding(at) if *at <= self.tick))
            .count();
        Some((ready, rack.rails.len(), rack.alternate))
    }

    pub(super) fn available_rail(&self, id: u32) -> Option<usize> {
        self.projectiles
            .racks
            .get(&id)
            .map_or(Some(0), |rack| rack.ready(self.tick))
    }

    pub(super) fn launch_rocket(
        &mut self,
        id: u32,
        index: usize,
        kind: RocketRules,
        gun: super::Ballistics,
        origin: [i32; 3],
        target: [i32; 3],
        yaw: u16,
        floor: i32,
    ) {
        let rack = self.projectiles.racks.entry(id).or_default();
        rack.alternate = kind.alternate;
        rack.rails
            .resize(usize::from(kind.count), Rail::Rebuilding(0));
        rack.rails[index] = Rail::InFlight(Rocket {
            kind,
            launched: self.tick,
            position: origin,
            target,
            ceiling: floor + i32::from(kind.altitude),
            heading: (-2048 - i32::from(yaw) * 8192 / (360 * 32)).rem_euclid(8192),
            pitch: i32::from(kind.initial),
            speed: 0,
            cap: i32::from(gun.speed_256) * 256,
            acceleration: i32::from(gun.acceleration_q8),
            cruise_distance: 0,
        });
    }

    pub(super) fn rocket_sample(&self, flight: &Flight, rail: u8) -> Option<MissileSample> {
        let rack = self.projectiles.racks.get(&flight.from_id)?;
        let Rail::InFlight(rocket) = rack.rails.get(usize::from(rail - 1))? else {
            return None;
        };
        Some(rocket.sample(self.tick, flight.from_id, flight.slot))
    }

    pub(super) fn fly_rocket(&mut self, flight: &mut Flight) -> Course {
        let Some(rack) = self.projectiles.racks.get_mut(&flight.from_id) else {
            return Course::Expired;
        };
        let Some(rail) = rack.rails.get_mut(usize::from(flight.rail - 1)) else {
            return Course::Expired;
        };
        let Rail::InFlight(rocket) = rail else {
            return Course::Expired;
        };
        let hit = rocket.advance(self.tick);
        let x = rocket.position[0].saturating_add(128).div_euclid(256);
        let y = rocket.position[1].saturating_add(128).div_euclid(256);
        let outside = x < 0 || y < 0 || x >= self.width || y >= self.height;
        if !hit && !outside {
            return Course::Flying;
        }
        flight.flight = self
            .tick
            .saturating_sub(rocket.launched)
            .min(u32::from(u16::MAX)) as u16;
        flight.contact_point = Some(rocket.target);
        *rail = Rail::Rebuilding(self.tick.saturating_add(u32::from(rocket.kind.regen)));
        if rack.retired && !rack.rails.iter().any(|r| matches!(r, Rail::InFlight(_))) {
            self.projectiles.racks.remove(&flight.from_id);
        }
        if outside {
            Course::Expired
        } else {
            Course::Impact
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tilt_climb_and_terminal_flight_are_distinct_for_land_and_sea_rails() {
        for (pause, tilt, initial, final_pitch, raise, lazy) in [
            (0, 60, 430, 1024, 0, true),
            (20, 60, 0, 1024, 0, false),
            (20, 100, 2048, 2048, 1, false),
        ] {
            let mut r = Rocket {
                kind: RocketRules {
                    pause,
                    tilt,
                    initial,
                    final_pitch,
                    raise,
                    lazy,
                    turn: 65,
                    body: 128,
                    ..Default::default()
                },
                launched: 0,
                position: [0, 0, 0],
                target: [12 * 256, -6 * 256, 0],
                ceiling: 768,
                heading: 0,
                pitch: i32::from(initial),
                speed: 0,
                cap: 38 * 256,
                acceleration: 102,
                cruise_distance: 0,
            };
            for t in 0..u32::from(pause + tilt) {
                assert!(!r.advance(t));
                assert_eq!(r.position[0], 0);
            }
            assert_eq!(r.position[2], i32::from(raise) * i32::from(tilt));
            let mut high = 0;
            let impact = (u32::from(pause + tilt)..600).find(|&t| {
                high = high.max(r.position[2]);
                let boosting = high < r.ceiling;
                let hit = r.advance(t);
                if boosting {
                    assert_eq!(r.heading, 0);
                    assert_eq!(r.position[1], 0);
                }
                hit
            });
            assert!(impact.is_some());
            assert!(high >= 768 && r.pitch < 0 && r.position[1] < 0);
        }
    }
}
