//! Launch rails regenerate independently of missiles in flight.
//! Ordinary rounds do not carry a flight controller.
use super::{
    Battle, Flight, MissileSample,
    guidance::{Course, SCALE, bearing, phase_wave, wave},
};
use crate::battle::turret::DriveTurn;
use crate::battle::{AIR_TARGET_HEIGHT, KIND_TANK, MOBILITY_FLY, Unit, UnitSpec};
use crate::map::terrain::Cell;
use alloc::vec::Vec;

mod aircraft;

/// Pitch and turn rate are 8192ths of a revolution. Height and length are leptons.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RocketRules {
    /// One-based aircraft type in the session catalog, or zero when unlisted.
    pub type_key: u16,
    /// The child aircraft owns its armour and health independently of the hull.
    pub strength: i32,
    pub armor: u8,
    pub sight: u16,
    pub dont_score: bool,
    pub immune_psionics: bool,
    pub ignore_auto: bool,
    /// Vertical launchers use the ordinary height gate, even with a running motor.
    pub height_gated: bool,
    pub count: u8,
    pub pause: u16,
    pub tilt: u16,
    pub raise: i16,
    pub initial: i16,
    pub final_pitch: i16,
    pub turn: u16,
    /// Signed Q8 remainder after rounding the pitch step to a phase bin.
    pub turn_fraction: i8,
    /// Aircraft yaw rate in 256ths of a turn per tick. Zero snaps to the new bearing.
    pub rot: u8,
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
        Self {
            refill: tick.saturating_add(FIRST_FILL),
            count: kind.count,
            launched: kind.count,
            alternate: kind.alternate,
        }
    }

    fn used(&self, tick: u32) -> u8 {
        if tick >= self.refill {
            0
        } else {
            self.launched
        }
    }

    fn ready(&self, tick: u32) -> Option<usize> {
        let next = self.used(tick);
        if next >= self.count
            || (next == 0 && tick < self.refill.saturating_add(2 * MANAGER_PERIOD))
        {
            return None;
        }
        Some(usize::from(next))
    }

    fn fire(&mut self, index: usize, tick: u32, kind: RocketRules) {
        self.launched = index as u8 + 1;
        self.refill = tick
            .saturating_add(kind.release)
            .saturating_add(u32::from(kind.regen));
    }
}

/// In-flight ordnance outlives the launching slot and even the launcher.
/// Slot zero in a Flight means ordinary ordnance. Reuse storage without
/// enlarging every conventional projectile by a full rocket controller.
#[derive(Default)]
pub(super) struct Rockets {
    live: Vec<Rocket>,
    free: Vec<u32>,
    next_id: u32,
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
    /// Stable roster id from ignition until detonation. Independent of rack reuse.
    aircraft: u32,
    kind: RocketRules,
    launched: u32,
    position: [i32; 3],
    target: [i32; 3],
    ceiling: i32,
    heading: u16,
    yaw: DriveTurn,
    pitch_q8: i32,
    speed: i32,
    cap: i32,
    acceleration: i32,
    cruise_distance: i32,
    diving: bool,
}

fn direction(phase_q8: i32) -> (i64, i64) {
    let phase = (phase_q8 + 128).div_euclid(256);
    phase_wave(phase.rem_euclid(8192) as usize)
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
    fn azimuth(&self) -> (i64, i64) {
        let (s, c) = wave(self.yaw.sample(self.heading) as i16);
        (c, -s)
    }

    fn direction(self) -> [i64; 3] {
        let (cy, sy) = self.azimuth();
        let (sz, cz) = direction(self.pitch_q8);
        [cy * cz / SCALE, sy * cz / SCALE, sz]
    }

    // The motor and the warhead project along the same axis. Quantize
    // horizontal reach first, then truncate the absolute world coordinates.
    fn along_axis(&self, length: i32) -> [i32; 3] {
        let (s, c) = direction(self.pitch_q8);
        let reach = c * i64::from(length) / SCALE;
        let (x, y) = self.azimuth();
        let offset = [x * reach, y * reach, s * i64::from(length)];
        core::array::from_fn(|axis| {
            let bias = if axis < 2 { 128 } else { 0 };
            let world = i64::from(self.position[axis]) + bias;
            ((world * SCALE + offset[axis]) / SCALE - bias) as i32
        })
    }

    fn nose(&self) -> [i32; 3] {
        self.along_axis(i32::from(self.kind.body))
    }

    fn sample(self, tick: u32, from: u32, slot: u8) -> MissileSample {
        MissileSample {
            motor_age: tick
                .checked_sub(self.launched)
                .and_then(|age| age.checked_sub(self.kind.motor_start())),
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

    fn advance(&mut self, tick: u32, surface: Option<Cell>) -> bool {
        let k = self.kind;
        let t = tick.saturating_sub(self.launched);
        let Some(age) = t.checked_sub(k.tilt_start()) else {
            return false;
        };
        if t < k.motor_start() {
            self.pitch_q8 = i32::from(k.initial) * 256
                + ((i64::from(k.final_pitch - k.initial) * 256 * i64::from(age))
                    / i64::from(k.tilt)) as i32;
            // A vertical tube spends the final preparation visit igniting.
            if t + 1 < k.motor_start() {
                self.position[2] += i32::from(k.raise);
            }
            return false;
        }
        let [dx, dy, dz] = core::array::from_fn(|axis| {
            i64::from(self.target[axis]) - i64::from(self.position[axis])
        });
        let distance = (dx * dx + dy * dy).isqrt() as i32;
        let turn = (i32::from(k.turn) * 256 + i32::from(k.turn_fraction)).max(0);
        let [x, y, z] = self.position;
        let floor = surface.map_or(0, |c| {
            c.surface_z(
                false,
                (x + 128).rem_euclid(256) - 128,
                (y + 128).rem_euclid(256) - 128,
            )
        });
        self.yaw.advance();
        if !self.diving {
            self.speed = if self.acceleration == 0 {
                self.cap
            } else {
                (self.speed + self.acceleration).min(self.cap)
            };
        }
        if self.cruise_distance == 0 {
            // The climb visit still travels along the launch rail. Levelling
            // begins on the next visit, after crossing the local altitude.
            self.pitch_q8 = i32::from(k.final_pitch) * 256;
            let ceiling = surface.map_or(self.ceiling, |_| floor + i32::from(k.altitude));
            if z >= ceiling {
                self.cruise_distance = distance.max(1);
            }
        } else {
            if z <= floor {
                return true;
            }
            // Test the current nose before changing pitch or advancing.
            // A bridge over the destination's floor presents its deck.
            if k.lazy || self.diving {
                let nose = self.nose()[2];
                if nose <= self.target[2]
                    || surface.is_some_and(|c| {
                        c.is_high_bridge()
                            && c.surface_z(false, 0, 0) == self.target[2]
                            && nose <= c.surface_z(true, 0, 0)
                    })
                {
                    return true;
                }
                let goal = if distance == 0 {
                    -2048
                } else {
                    (2048 - i32::from(bearing(dz, i64::from(distance))) / 8).clamp(-2048, 2048)
                } * 256;
                if k.lazy {
                    self.pitch_q8 = goal
                        + ((i64::from(i32::from(k.final_pitch) * 256 - goal) * i64::from(distance))
                            / i64::from(self.cruise_distance)) as i32;
                } else {
                    self.pitch_q8 += (goal - self.pitch_q8).clamp(-turn, turn);
                }
            }
            if !self.diving {
                if !k.lazy {
                    self.pitch_q8 = (self.pitch_q8 - turn).max(0);
                    self.diving = i64::from(distance) <= -dz;
                }
                let desired = bearing(-dy, dx) as u16;
                if desired != self.heading {
                    self.yaw = DriveTurn::begin(
                        self.yaw.sample(self.heading),
                        desired,
                        u16::from(k.rot) * 45,
                    );
                    self.heading = desired;
                }
            }
        }
        self.position = self.along_axis(self.speed / 256);
        false
    }
}

impl Battle {
    pub(in crate::battle) fn retire_launcher(&mut self, id: u32) {
        self.projectiles.racks.remove(&id);
    }

    pub(super) fn bind_rails(&mut self, id: u32, kind: Option<RocketRules>) {
        if let Some(kind) = kind {
            let rack = self
                .projectiles
                .racks
                .entry(id)
                .or_insert_with(|| Rack::new(kind, self.tick));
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
        Some((
            usize::from(rack.count - rack.used(self.tick)),
            usize::from(rack.count),
            rack.alternate,
        ))
    }

    pub(super) fn available_rail(&self, id: u32) -> Option<usize> {
        self.projectiles.racks.get(&id)?.ready(self.tick)
    }

    /// Empty one rail of the launcher `id` and start its reload.
    pub(super) fn fire_rail(&mut self, id: u32, rail: usize, kind: RocketRules) {
        self.projectiles
            .racks
            .get_mut(&id)
            .expect("reserved rail")
            .fire(rail, self.tick, kind);
    }

    pub(super) fn launch_rocket(
        &mut self,
        kind: RocketRules,
        gun: super::Ballistics,
        origin: [i32; 3],
        target: [i32; 3],
        yaw: u16,
        floor: i32,
    ) -> u32 {
        self.projectiles.rockets.launch(Rocket {
            aircraft: 0,
            kind,
            launched: self.tick,
            position: origin,
            target,
            ceiling: floor + i32::from(kind.altitude),
            heading: DriveTurn::heading(yaw),
            yaw: DriveTurn::default(),
            pitch_q8: i32::from(kind.initial) * 256,
            speed: 0,
            cap: i32::from(gun.speed_256) * 256,
            acceleration: i32::from(gun.acceleration_q8),
            cruise_distance: 0,
            diving: false,
        })
    }

    pub(super) fn rocket_sample(&self, flight: &Flight) -> Option<MissileSample> {
        let rocket = self
            .projectiles
            .rockets
            .live
            .get(flight.rocket.checked_sub(1)? as usize)?;
        if rocket.aircraft != 0
            && self
                .index_of(rocket.aircraft)
                .is_none_or(|i| self.units[i].hp <= 0)
        {
            return None;
        }
        Some(rocket.sample(self.tick, flight.from_id, flight.slot))
    }

    pub(super) fn fly_rocket(&mut self, flight: &mut Flight) -> Course {
        let slot = (flight.rocket - 1) as usize;
        let [x, y, _] = self.projectiles.rockets.live[slot].position;
        let surface = self
            .terrain_grid()
            .and_then(|g| g.get((x + 128).div_euclid(256), (y + 128).div_euclid(256)))
            .copied();
        let rocket = &mut self.projectiles.rockets.live[slot];
        let hit = rocket.advance(self.tick, surface);
        let x = rocket.position[0].saturating_add(128).div_euclid(256);
        let y = rocket.position[1].saturating_add(128).div_euclid(256);
        let outside = x < 0 || y < 0 || x >= self.width || y >= self.height;
        let aircraft = rocket.aircraft;
        let airborne = rocket.speed > 0 && rocket.kind.strength > 0;
        let index = (aircraft != 0).then(|| self.index_of(aircraft)).flatten();
        let intercepted = aircraft != 0 && index.is_none_or(|i| self.units[i].hp <= 0);
        if !hit && !outside && !intercepted {
            if airborne {
                self.track_rocket(flight, index, x, y);
            }
            return Course::Flying;
        }
        if let Some(i) = index.filter(|_| !intercepted) {
            self.expire_combat_target(aircraft);
            self.units[i].hp = 0;
        }
        let rocket = &self.projectiles.rockets.live[slot];
        flight.flight = self
            .tick
            .saturating_sub(rocket.launched)
            .min(u32::from(u16::MAX)) as u16;
        // Both normal and intercepted warheads explode at their actual nose.
        // A still-live target does not pull the explosion back to its centre.
        let nose = rocket.nose();
        flight.contact_point = Some(nose);
        flight.aim_x = nose[0].saturating_add(128).div_euclid(256);
        flight.aim_y = nose[1].saturating_add(128).div_euclid(256);
        if intercepted
            || !self.index_of(flight.to_id).is_some_and(|i| {
                self.units[i].hp > 0 && self.unit_covers_cell(i, flight.aim_x, flight.aim_y)
            })
        {
            flight.to_id = 0;
            flight.collision = super::ImpactCollision::None;
        }
        if intercepted {
            flight.targets = super::TARGETS_ALL;
        }
        let floor = self.ground_aim_point(flight.aim_x, flight.aim_y)[2];
        if nose[2].saturating_sub(floor) > i32::from(flight.spread_256) {
            flight.wall = false;
            flight.wall_absolute = false;
            flight.wood = false;
        }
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

    fn descending_round() -> Rocket {
        Rocket {
            aircraft: 0,
            kind: RocketRules {
                body: 128,
                turn: 65,
                ..Default::default()
            },
            launched: 0,
            position: [768, 768, 101],
            target: [790, 768, 0],
            ceiling: 768,
            heading: DriveTurn::heading(270 * 32),
            yaw: DriveTurn::default(),
            pitch_q8: -1024 * 256,
            speed: 32 * 256,
            cap: 32 * 256,
            acceleration: 0,
            cruise_distance: 2048,
            diving: true,
        }
    }

    #[test]
    fn terminal_contact_samples_the_nose_before_steering_and_ignores_planar_proximity() {
        let mut r = descending_round();
        // Already closer than one body length, but the nose is still clear.
        assert_eq!(r.nose(), [858, 768, 10]);
        assert!(!r.advance(1, None));
        let point = r.nose();
        assert!(point[2] < 0 && point[0] > r.target[0]);
        assert!(r.advance(2, None));
        assert_eq!(r.nose(), point);
    }

    #[test]
    fn bridge_contact_requires_the_destination_to_share_the_cell_floor() {
        let bridge = Cell {
            bridge: crate::map::terrain::BridgeDeck::High,
            bridge_elev: 4,
            ..Cell::default()
        };
        let mut r = descending_round();
        r.position[2] = bridge.surface_z(true, 0, 0) + 60;
        assert!(r.nose()[2] < bridge.surface_z(true, 0, 0));
        assert!(r.advance(1, Some(bridge)));
        r.target[2] += 104;
        assert!(!r.advance(1, Some(bridge)));
    }

    #[test]
    fn pitch_and_yaw_have_independent_rates_and_a_dive_keeps_its_course() {
        let mut r = descending_round();
        r.position[2] = 768;
        r.target = [768, 3072, 0];
        r.diving = false;
        r.pitch_q8 = 1024 * 256;
        r.kind.turn_fraction = 67;
        r.kind.rot = 4;
        let mut snap = r;
        snap.kind.rot = 0;
        assert!(!r.advance(1, None));
        assert!(!snap.advance(1, None));
        assert_eq!(r.pitch_q8, 1024 * 256 - 65 * 256 - 67);
        assert_eq!(r.pitch_q8, snap.pitch_q8);
        assert!(r.position[0] > snap.position[0] && r.position[1] < snap.position[1]);
        r.diving = true;
        let course = r.heading;
        r.target[0] += 1024;
        assert!(!r.advance(2, None));
        assert_eq!(r.heading, course);
    }

    #[test]
    fn salvo_replaces_both_children_before_starting_another_attack() {
        let kind = RocketRules {
            count: 2,
            release: 80,
            regen: 80,
            ..Default::default()
        };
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
                aircraft: 0,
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
                heading: 16384,
                yaw: DriveTurn::default(),
                pitch_q8: i32::from(initial) * 256,
                speed: 0,
                cap: 38 * 256,
                acceleration: 102,
                cruise_distance: 0,
                diving: false,
            };
            let ignition = u32::from(pause + tilt) + u32::from(raise != 0);
            for t in 0..ignition {
                assert!(!r.advance(t, None));
                assert_eq!(r.position[0], 0);
                assert!(r.sample(t, 1, 0).motor_age.is_none());
            }
            assert_eq!(r.position[2], i32::from(raise) * i32::from(tilt - 1));
            let mut high = 0;
            let impact = (ignition..600).find(|&t| {
                assert_eq!(r.sample(t, 1, 0).motor_age, Some(t - ignition));
                high = high.max(r.position[2]);
                let boosting = high < r.ceiling;
                let hit = r.advance(t, None);
                if boosting {
                    assert_eq!(r.heading, 16384);
                    assert_eq!(r.position[1], 0);
                }
                hit
            });
            assert!(impact.is_some());
            assert!(high >= 768 && r.pitch_q8 < 0 && r.position[1] < 0);
        }
    }
}
