//! Launch rails regenerate independently of missiles in flight.
//! Ordinary rounds do not carry a flight controller.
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
    /// Time before the spawn manager detaches the child. This can differ
    /// from the aerodynamic pause and tilt of the missile itself.
    pub release: u32,
    pub second_offset: [i16; 3],
    pub regen: u16,
    pub alternate: bool,
}

// The manager visits all children as one group. After the last launch it
// hands them off together, then replaces them on the same visit. Returning
// to idle and acquiring a new volley each take one manager update.
const MANAGER_PERIOD: u32 = 10;
const FIRST_FILL: u32 = 20;

pub(super) struct Rack {
    refill: u32,
    count: u8,
    launched: u8,
    alternate: bool,
}

impl Rack {
    fn new(kind: RocketRules, tick: u32) -> Self {
        Self { refill: tick.saturating_add(FIRST_FILL), count: kind.count,
            launched: kind.count, alternate: kind.alternate }
    }

    fn used(&self, tick: u32) -> u8 {
        if tick >= self.refill { 0 } else { self.launched }
    }

    fn ready(&self, tick: u32) -> Option<usize> {
        let next = self.used(tick);
        if next >= self.count || (next == 0 && tick < self.refill.saturating_add(2 * MANAGER_PERIOD)) {
            return None;
        }
        Some(usize::from(next))
    }

    fn fire(&mut self, index: usize, tick: u32, kind: RocketRules) {
        self.launched = index as u8 + 1;
        self.refill = tick.saturating_add(kind.release).saturating_add(u32::from(kind.regen));
    }
}

/// In-flight ordnance outlives the launching slot and even the launcher.
/// Slot zero in a Flight means ordinary ordnance. Reuse storage without
/// enlarging every conventional projectile by a full rocket controller.
#[derive(Default)]
pub(super) struct Rockets {
    live: Vec<Rocket>,
    free: Vec<u32>,
}

impl Rockets {
    fn launch(&mut self, rocket: Rocket) -> u32 {
        if let Some(key) = self.free.pop() {
            self.live[(key - 1) as usize] = rocket;
            key
        } else {
            self.live.push(rocket);
            self.live.len() as u32
        }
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

impl RocketRules {
    // Vertical tubes begin to rise on the visit following the pause.
    fn tilt_start(self) -> u32 {
        u32::from(self.pause) + u32::from(self.raise != 0)
    }

    fn motor_start(self) -> u32 {
        self.tilt_start() + u32::from(self.tilt)
    }
}

impl Rocket {
    fn direction(self) -> [i64; 3] {
        let (sy, cy) = direction(self.heading);
        let (sz, cz) = direction(self.pitch);
        [cy * cz / SCALE, sy * cz / SCALE, sz]
    }

    fn sample(self, tick: u32, from: u32, slot: u8) -> MissileSample {
        MissileSample {
            motor_age: tick.checked_sub(self.launched).and_then(|age| age.checked_sub(self.kind.motor_start())),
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
        let Some(age) = t.checked_sub(k.tilt_start()) else { return false };
        if t < k.motor_start() {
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
        self.projectiles.racks.remove(&id);
    }

    pub(super) fn bind_rails(&mut self, id: u32, kind: Option<RocketRules>) {
        if let Some(kind) = kind {
            let rack = self.projectiles.racks.entry(id).or_insert_with(|| Rack::new(kind, self.tick));
            if rack.count != kind.count {
                *rack = Rack::new(kind, self.tick);
            }
            rack.alternate = kind.alternate;
        } else if !self.projectiles.racks.is_empty() {
            self.projectiles.racks.remove(&id);
        }
    }

    pub fn rocket_rack(&self, id: u32) -> Option<(usize, usize, bool)> {
        let rack = self.projectiles.racks.get(&id)?;
        Some((usize::from(rack.count - rack.used(self.tick)), usize::from(rack.count), rack.alternate))
    }

    pub(super) fn available_rail(&self, id: u32) -> Option<usize> {
        self.projectiles.racks.get(&id)?.ready(self.tick)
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
    ) -> u32 {
        self.projectiles.racks.get_mut(&id).expect("reserved rail").fire(index, self.tick, kind);
        self.projectiles.rockets.launch(Rocket {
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
        })
    }

    pub(super) fn rocket_sample(&self, flight: &Flight) -> Option<MissileSample> {
        let rocket = self.projectiles.rockets.live.get(flight.rocket.checked_sub(1)? as usize)?;
        Some(rocket.sample(self.tick, flight.from_id, flight.slot))
    }

    pub(super) fn fly_rocket(&mut self, flight: &mut Flight) -> Course {
        let rocket = &mut self.projectiles.rockets.live[(flight.rocket - 1) as usize];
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
        self.projectiles.rockets.free.push(flight.rocket);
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
    fn salvo_replaces_both_children_before_starting_another_attack() {
        let kind = RocketRules { count: 2, release: 80, regen: 80, ..Default::default() };
        let mut rack = Rack::new(kind, 1);
        assert_eq!(rack.used(20), 2);
        assert_eq!(rack.used(21), 0);
        assert_eq!(rack.ready(51), Some(0));
        rack.fire(0, 51, kind);
        assert_eq!(rack.ready(71), Some(1));
        rack.fire(1, 71, kind);
        assert_eq!(rack.used(230), 2);
        assert_eq!(rack.used(231), 0);
        assert_eq!(rack.ready(250), None);
        assert_eq!(rack.ready(251), Some(0));
    }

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
            let ignition = u32::from(pause + tilt) + u32::from(raise != 0);
            for t in 0..ignition {
                assert!(!r.advance(t));
                assert_eq!(r.position[0], 0);
                assert!(r.sample(t, 1, 0).motor_age.is_none());
            }
            assert_eq!(r.position[2], i32::from(raise) * i32::from(tilt));
            let mut high = 0;
            let impact = (ignition..600).find(|&t| {
                assert_eq!(r.sample(t, 1, 0).motor_age, Some(t - ignition));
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
