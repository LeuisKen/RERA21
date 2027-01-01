//! Lethal hits retire the combatant immediately. The remaining physical
//! motion owns the touchdown and carries no selection or occupancy rights.

use super::descent::Drift;
use crate::battle::airfield::steering::Glide;
use crate::battle::turret::spun_yaw;
use crate::battle::{Battle, CombatVisualKind, CrashPayload, Unit, VeteranLevel};

#[derive(Clone, Copy, Debug)]
pub struct WreckPose {
    pub id: u32,
    pub side: u8,
    pub house: Option<u32>,
    pub type_key: u16,
    pub aircraft: bool,
    pub position: [i32; 3],
    pub floor: i32,
    pub yaw: u16,
    pub turret: Option<u16>,
    pub roll_mrad: i16,
    pub pitch_mrad: i16,
}

/// An aircraft that was under way sinks by this much in addition to its
/// free fall.
const GLIDE_SINK: i32 = 20;
const TURN_URAD: i64 = 6_283_185;
/// Range of the scenario draws for spin and smoke.
const DRAW_LIMIT: u32 = i32::MAX as u32 - 1;

#[derive(Clone, Copy, Debug)]
struct Thrust {
    drift: Drift,
    start: [i32; 2],
    first: i32,
    stride: i32,
    balloon: bool,
}

#[derive(Clone, Copy)]
pub(in crate::battle) struct Wreck {
    pose: WreckPose,
    start: u32,
    roll: i32,
    pitch: i32,
    thrust: Option<Thrust>,
    glide: Option<Glide>,
    /// Turn rate of a turret that spins all the time, also during the fall.
    turret_spin: Option<u16>,
    elite: bool,
}

impl Wreck {
    fn step(&mut self, age: u32) {
        let p = &mut self.pose;
        let drop = if let Some(thrust) = &mut self.thrust {
            let (dx, dy, yaw) = thrust.drift.advance_to(age, u32::MAX);
            p.position[0] = thrust.start[0].saturating_add(dx);
            p.position[1] = thrust.start[1].saturating_add(dy);
            p.yaw = yaw;
            if age == 1 {
                thrust.first
            } else {
                thrust.stride
            }
        } else {
            age as i32
        };
        p.position[2] = p.position[2].saturating_sub(drop);
        self.spin(age);
    }

    /// Both axes keep turning until the impact. Only a balloon stops its
    /// roll at 45 degrees.
    fn spin(&mut self, age: u32) {
        let angle = |rate: i32| i64::from(age) * i64::from(rate);
        let p = &mut self.pose;
        p.roll_mrad = if self.thrust.is_some_and(|t| t.balloon) {
            (angle(self.roll) / 1000).clamp(-785, 785) as i16
        } else {
            (angle(self.roll) % TURN_URAD / 1000) as i16
        };
        p.pitch_mrad = (angle(self.pitch) % TURN_URAD / 1000) as i16;
    }
}

impl Battle {
    pub fn bind_crash_payloads(&mut self, key: u16, payloads: [Option<CrashPayload>; 2]) {
        self.bind_death_payloads(key, 0, payloads);
    }

    pub fn bind_death_payloads(&mut self, key: u16, mode: u8, payloads: [Option<CrashPayload>; 2]) {
        if key != 0 {
            self.death_payloads.insert((key, mode), payloads);
        }
    }

    pub fn wreck_poses(&self) -> impl Iterator<Item = &WreckPose> {
        self.wrecks.iter().map(|row| &row.pose)
    }

    pub(in crate::battle) fn crash_spin(&mut self) -> (i32, i32) {
        // Three scenario draws, in order. Store angular velocities as
        // microradians so camera visibility never advances the stream.
        let rate = |r: u32, span: u64| (u64::from(r) * span / u64::from(DRAW_LIMIT)) as i32;
        let roll = 100_000 + rate(self.scenario_rng.range(0..=DRAW_LIMIT), 150_000);
        let roll = if self.scenario_rng.range(0..=1) == 0 {
            -roll
        } else {
            roll
        };
        let pitch = rate(self.scenario_rng.range(0..=DRAW_LIMIT), 100_000);
        (roll, pitch)
    }

    pub(in crate::battle) fn release_wreck(&mut self, ui: usize, hit: bool) {
        let unit = self.units[ui];
        let agent = &self.agents[ui];
        let type_key = self.abilities.rows.get(ui).map_or(0, |r| r.type_key);
        let (mut position, _) = self.surface_position_at(ui);
        let floor = position[2];
        let height = agent.motion.air_height;
        position[2] = floor.saturating_add(height.min(i32::MAX as u32) as i32);
        let leg = agent.motion.jet_leg;
        let yaw = leg
            .station_heading()
            .map(|h| h.yaw())
            .or_else(|| self.body_yaw32(unit.id))
            .unwrap_or_default();
        let thrust = (agent.motion.jet != 0)
            .then(|| self.jet_profile(ui))
            .and_then(|jet| {
                let drop = jet.crash?;
                let next = jet
                    .approach_height(height, agent.motion.jet_target_height)
                    .saturating_sub(drop);
                Some(Thrust {
                    drift: Drift::new(leg, jet, yaw),
                    start: [position[0], position[1]],
                    first: (i64::from(height) - i64::from(next))
                        .clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    stride: jet.climb.saturating_add(drop).min(i32::MAX as u32) as i32,
                    balloon: jet.balloon_hover,
                })
            });
        let glide = if thrust.is_none() {
            self.airfield.glide(unit.id)
        } else {
            None
        };
        // Losing a carrier cuts propulsion without an incoming blast.
        if hit {
            self.admit_loss_at(type_key, unit, position);
        }
        self.emit_surface_loss(ui, CombatVisualKind::AirLoss { type_key }, position, false);
        let (roll, pitch) = self.crash_spin();
        self.wrecks.push(Wreck {
            pose: WreckPose {
                id: unit.id,
                side: unit.side,
                house: self.mission_house(unit.id),
                type_key,
                aircraft: thrust.is_none(),
                position,
                floor,
                yaw,
                turret: self.turret_yaw32(unit.id),
                roll_mrad: 0,
                pitch_mrad: 0,
            },
            start: self.tick,
            roll,
            pitch,
            thrust,
            glide,
            turret_spin: self.turret_spin(ui),
            elite: self.veteran_level(unit.id) == Some(VeteranLevel::Elite),
        });
    }

    /// A falling vehicle keeps its turret spin. This runs in the turret pass,
    /// so a vehicle that is shot down in this step does not miss a turn.
    pub(in crate::battle) fn spin_wreck_turrets(&mut self) {
        for row in &mut self.wrecks {
            if let (Some(rate), Some(yaw)) = (row.turret_spin, &mut row.pose.turret) {
                *yaw = spun_yaw(*yaw, rate);
            }
        }
    }

    pub(in crate::battle) fn advance_wrecks(&mut self) {
        // Compact in admission order. A blast can append new wrecks while
        // this batch is being visited. They begin falling on the next tick.
        let n = self.wrecks.len();
        if n == 0 {
            return;
        }
        let mut live = 0;
        for index in 0..n {
            let mut row = self.wrecks[index];
            let age = self.tick.saturating_sub(row.start);
            if age > 0 {
                if let Some(glide) = row.glide {
                    match self.glide_wreck(&mut row, glide, age) {
                        Some(None) => {
                            self.trail_smoke(&row.pose);
                            self.wrecks[live] = row;
                            live += 1;
                        }
                        Some(Some(deck)) => self.touch_down(row, deck),
                        None => {}
                    }
                    continue;
                }
                let previous = row.pose.position[2];
                row.step(age);
                let [x, y, z] = row.pose.position;
                let Some((floor, deck)) = self.fall_surface(x, y, previous) else {
                    continue;
                };
                if z <= floor {
                    row.pose.position[2] = floor;
                    self.touch_down(row, deck);
                    continue;
                }
                row.pose.floor = floor;
                if row.pose.aircraft {
                    self.trail_smoke(&row.pose);
                }
            }
            self.wrecks[live] = row;
            live += 1;
        }
        if live != n {
            self.wrecks.drain(live..n);
        }
    }

    /// Free fall comes first and can end on the surface below. Otherwise the
    /// wreck moves on and sinks, but does not reach the new surface before
    /// the next step. Returns the deck flag of a touchdown, or `None` when
    /// the wreck leaves the map.
    fn glide_wreck(&self, row: &mut Wreck, mut glide: Glide, age: u32) -> Option<Option<bool>> {
        let [x, y, z] = row.pose.position;
        let fallen = z.saturating_sub_unsigned(age);
        row.spin(age);
        let (floor, deck) = self.fall_surface(x, y, z)?;
        if fallen <= floor {
            row.pose.position[2] = floor;
            row.pose.floor = floor;
            return Some(Some(deck));
        }
        let (dx, dy) = glide.advance();
        let (x, y) = (x.saturating_add(dx), y.saturating_add(dy));
        let (floor, _) = self.fall_surface(x, y, fallen)?;
        row.pose.position = [x, y, (fallen - GLIDE_SINK).max(floor + 1)];
        row.pose.floor = floor;
        row.pose.yaw = glide.yaw();
        row.glide = Some(glide);
        Some(None)
    }

    /// Four steps in five leave a puff at the place the wreck has reached.
    fn trail_smoke(&mut self, pose: &WreckPose) {
        if self.scenario_rng.range(0..=DRAW_LIMIT) >= DRAW_LIMIT / 5 * 4 {
            return;
        }
        let [x, y, _] = pose.position;
        let unit = Unit {
            id: pose.id,
            side: pose.side,
            kind: crate::battle::KIND_TANK,
            x: (x + 128).div_euclid(256),
            y: (y + 128).div_euclid(256),
            hp: 0,
        };
        self.emit_visual_at(unit, false, CombatVisualKind::WreckSmoke(pose.position));
    }

    fn touch_down(&mut self, row: Wreck, deck: bool) {
        let pose = row.pose;
        let [x, y, _] = pose.position;
        let unit = Unit {
            id: pose.id,
            side: pose.side,
            kind: crate::battle::KIND_TANK,
            x: (x + 128).div_euclid(256),
            y: (y + 128).div_euclid(256),
            hp: 0,
        };
        if row.thrust.is_some_and(|t| !t.balloon) {
            self.admit_loss_at(pose.type_key, unit, pose.position);
        } else if let Some(payload) = self
            .death_payloads
            .get(&(pose.type_key, 0))
            .and_then(|pair| pair[usize::from(row.elite)])
        {
            self.detonate_wreck(unit, pose.position, deck, payload);
        }
        self.emit_visual_at(
            unit,
            deck,
            CombatVisualKind::WreckImpact {
                type_key: pose.type_key,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::airfield::FixedWingProfile;
    use crate::battle::{KIND_TANK, MOBILITY_FLY};
    use alloc::vec;
    use alloc::vec::Vec;

    /// A fighter that crosses the map at full speed, or stands still.
    fn fighter(level: u16, flying: bool) -> Battle {
        let unit = |id, side, x| Unit {
            id,
            side,
            kind: KIND_TANK,
            x,
            y: 20,
            hp: 150,
        };
        let units = vec![unit(1, 0, 10), unit(2, 1, 5)];
        let mut b = Battle::new(100, 40, units, vec![false; 4000]);
        b.set_campaign(true);
        assert!(b.set_mobility(1, MOBILITY_FLY));
        let profile = FixedWingProfile {
            landing: Default::default(),
            speed: 14,
            turn_step32: 135,
            flight_level: level,
            ammo: 0,
            initial_ammo: 0,
            reload_ticks: 0,
            attack_rate_ticks: 0,
            slowdown_distance: 0,
            attitude: Default::default(),
        };
        assert!(b.configure_fixed_wing(1, profile, None));
        b.agents[0].naval.crashable = true;
        if flying {
            b.move_to(&[1], 90, 20);
            for _ in 0..200 {
                b.tick();
            }
            assert_eq!(b.air_height(1), u32::from(level));
        } else {
            assert!(b.set_air_height(1, u32::from(level)));
        }
        b
    }

    fn lose(b: &mut Battle) {
        b.units[0].hp = 0;
        b.combat_fell(0, 1);
        b.cull_dead();
    }

    /// Poses until the impact, starting with the one at the loss.
    fn fall(b: &mut Battle) -> Vec<WreckPose> {
        let mut poses = vec![];
        loop {
            let Some(pose) = b.wreck_poses().next().copied() else {
                return poses;
            };
            poses.push(pose);
            b.tick += 1;
            b.advance_wrecks();
        }
    }

    #[test]
    fn destroyed_fighter_keeps_its_course_and_speed_and_sinks_faster_each_step() {
        let mut b = fighter(1084, true);
        lose(&mut b);
        let poses = fall(&mut b);
        // Flat ground 1084 below: the wreck moves for 30 steps and hits
        // the ground at the start of the next one.
        assert_eq!(poses.len(), 31);
        for (age, pair) in (1..).zip(poses.windows(2)) {
            let [from, to] = [pair[0].position, pair[1].position];
            assert_eq!((to[0] - from[0], to[1] - from[1]), (35, 0), "step {age}");
            assert_eq!(from[2] - to[2], age + 20, "step {age}");
        }
        let impact = b.combat_visuals().last().unwrap();
        assert!(matches!(impact.kind, CombatVisualKind::WreckImpact { .. }));
        let [x, _, _] = poses[30].position;
        assert_eq!(impact.x, (x + 128).div_euclid(256));
    }

    #[test]
    fn sinking_alone_does_not_end_the_fall() {
        // After 32 steps the wreck is 36 above the ground. Free fall leaves
        // 3, and the sink stops just above the ground until the next step.
        let mut b = fighter(1204, true);
        lose(&mut b);
        let heights: Vec<_> = fall(&mut b).iter().map(|p| p.position[2]).collect();
        assert_eq!(heights[32..], [36, 1]);
    }

    #[test]
    fn aircraft_climbs_gradually_over_a_ledge_and_its_wreck_starts_where_it_was_drawn() {
        let mut b = fighter(1500, true);
        // The ground rises by two levels a few cells ahead of the aircraft.
        let ledge = b.units[0].x + 3;
        let heights: Vec<u8> = (0..4000)
            .map(|i| if i % 100 >= ledge { 2 } else { 0 })
            .collect();
        let grid = crate::map::Grid::from_surface(100, 40, &[1; 4000], &heights).unwrap();
        assert!(b.bind_terrain(grid));
        let altitude = |b: &Battle| {
            // The picture moves between two samples, but not to another floor.
            let [now, next] = b.drive_samples(1).unwrap().heights.unwrap();
            assert_eq!(now, next);
            now + b.air_height(1) as i32
        };
        let mut last = altitude(&b);
        assert_eq!(last, 1500);
        let mut steps = 0;
        while last < 1708 {
            b.tick();
            let now = altitude(&b);
            assert!((0..=20).contains(&(now - last)), "{last} to {now}");
            steps += i32::from(now != last);
            last = now;
        }
        assert_eq!(steps, 11);
        lose(&mut b);
        assert_eq!(b.wreck_poses().next().unwrap().position[2], 1708);
    }

    #[test]
    fn stationary_aircraft_falls_straight_down() {
        let mut b = fighter(100, false);
        lose(&mut b);
        let poses = fall(&mut b);
        for (age, pair) in (1..).zip(poses.windows(2)) {
            let [from, to] = [pair[0].position, pair[1].position];
            assert_eq!([from[0] - to[0], from[1] - to[1]], [0, 0]);
            assert_eq!(from[2] - to[2], age);
        }
    }

    #[test]
    fn aircraft_roll_past_the_limit_of_a_balloon_and_leave_smoke() {
        let mut b = fighter(1500, true);
        lose(&mut b);
        let poses = fall(&mut b);
        assert!(poses.iter().any(|p| p.roll_mrad.unsigned_abs() > 1571));
        // Smoke appears where the wreck has moved to, not where it was.
        for puff in b.combat_visuals() {
            if let CombatVisualKind::WreckSmoke(position) = puff.kind {
                let age = puff.tick - (b.tick - poses.len() as u32);
                assert_eq!(position, poses[age as usize].position);
            }
        }
        let mut last = 0;
        let mut turned = 0;
        for pose in &poses[1..] {
            let step = i32::from(pose.roll_mrad) - last;
            last = i32::from(pose.roll_mrad);
            let step = if step.abs() > 3000 {
                step - step.signum() * 6283
            } else {
                step
            };
            assert!((99..=251).contains(&step.abs()), "roll step {step}");
            turned += step;
        }
        assert!(turned.abs() > 3142);
        let puffs = b
            .combat_visuals()
            .iter()
            .filter(|v| matches!(v.kind, CombatVisualKind::WreckSmoke(_)))
            .count();
        assert!(
            (poses.len() / 2..poses.len()).contains(&puffs),
            "{puffs} puffs"
        );
    }
}
