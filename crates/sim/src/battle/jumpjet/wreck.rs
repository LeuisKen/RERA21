//! Lethal hits retire the combatant immediately. The remaining physical
//! motion owns the touchdown and carries no selection or occupancy rights.

use super::descent::Drift;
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

#[derive(Clone, Copy, Debug)]
struct Thrust {
    drift: Drift,
    start: [i32; 2],
    first: i32,
    stride: i32,
    balloon: bool,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::battle) struct Wreck {
    pose: WreckPose,
    start: u32,
    roll: i32,
    pitch: i32,
    thrust: Option<Thrust>,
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
        let elapsed = i64::from(age);
        p.roll_mrad = ((elapsed * i64::from(self.roll)) / 1000).clamp(-785, 785) as i16;
        p.pitch_mrad = ((elapsed * i64::from(self.pitch) % 6_283_185) / 1000) as i16;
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
        // Losing a carrier cuts propulsion without an incoming blast.
        if hit {
            self.admit_loss_at(type_key, unit, position);
        }
        self.emit_surface_loss(ui, CombatVisualKind::AirLoss { type_key }, position, false);
        // Three scenario draws, in order. Store angular velocities as
        // microradians so camera visibility never advances the stream.
        const LIMIT: u32 = i32::MAX as u32 - 1;
        let rate = |r: u32, span: u64| (u64::from(r) * span / u64::from(LIMIT)) as i32;
        let roll = 100_000 + rate(self.scenario_rng.range(0..=LIMIT), 150_000);
        let roll = if self.scenario_rng.range(0..=1) == 0 {
            -roll
        } else {
            roll
        };
        let pitch = rate(self.scenario_rng.range(0..=LIMIT), 100_000);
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
            elite: self.veteran_level(unit.id) == Some(VeteranLevel::Elite),
        });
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
            }
            self.wrecks[live] = row;
            live += 1;
        }
        if live != n {
            self.wrecks.drain(live..n);
        }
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
