//! A single controller owns the trajectory. The roster supplies target identity,
//! relations, health and occupancy from the start of the launch sequence.
use super::{AIR_TARGET_HEIGHT, Battle, Flight, KIND_TANK, MOBILITY_FLY, Rocket, Unit, UnitSpec};
use crate::battle::{LocomotorKind, MoveZone, StatusBind, idle_agent};

impl Battle {
    /// Embarked units and stored workers keep their ids off the active roster.
    /// Track insertions once instead of walking every cargo hold on launch.
    pub(in crate::battle) fn reserve_flight_ids_through(&mut self, id: u32) {
        let cursor = &mut self.projectiles.rockets.next_id;
        *cursor = (*cursor).max(id.saturating_add(1));
    }

    /// The session may already have reserved identities for off-map actors.
    /// Exchange the first unused id at the boundaries of the combat pass.
    pub fn sync_flight_ids(&mut self, next: &mut u32) {
        let cursor = &mut self.projectiles.rockets.next_id;
        *cursor = (*cursor).max(*next);
        *next = *cursor;
    }

    /// These actors already have a physical pose in the guided-round stream.
    pub fn rocket_aircraft_at(&self, i: usize) -> bool {
        self.agents.get(i).is_some_and(|a| a.naval.rocket_key != 0)
    }

    fn tracked_rocket(&self, i: usize) -> Option<&Rocket> {
        let id = self.agents.get(i)?.naval.rocket_key.checked_sub(1)?;
        let rocket = self.projectiles.rockets.live.get(id as usize)?;
        (rocket.aircraft == self.units[i].id).then_some(rocket)
    }

    pub fn rocket_sight_at(&self, i: usize) -> Option<u16> {
        Some(self.tracked_rocket(i)?.kind.sight)
    }

    pub(in crate::battle) fn rocket_is_high(&self, i: usize) -> bool {
        self.tracked_rocket(i).is_some_and(|rocket| {
            rocket.speed > 0
                && (!rocket.kind.height_gated
                    || self.agents[i].motion.air_height >= AIR_TARGET_HEIGHT)
        })
    }

    pub(in crate::battle) fn rocket_offset(&self, i: usize) -> Option<(i16, i16)> {
        let [x, y, _] = self.tracked_rocket(i)?.position;
        let u = self.units[i];
        Some(((x - u.x * 256) as i16, (y - u.y * 256) as i16))
    }

    fn admit_rocket(&mut self, flight: &Flight, x: i32, y: i32) -> Option<usize> {
        let id = self.projectiles.rockets.next_id.max(1);
        id.checked_add(1)?;
        let owner = self
            .index_of(flight.from_id)
            .and_then(|i| self.agents[i].house);
        let rocket = &mut self.projectiles.rockets.live[(flight.rocket - 1) as usize];
        rocket.aircraft = id;
        let rules = rocket.kind;
        let mut actor = idle_agent();
        actor.house = owner;
        actor.catalog_index = rules.type_key.checked_sub(1);
        actor.naval.rocket_key = flight.rocket;
        actor.naval.missile_spawn = true;
        actor.naval.spawned = true;
        actor.special.immune = rules.immune_psionics;
        actor.mobility = MOBILITY_FLY;
        actor.motion.kind = LocomotorKind::Missile as u8;
        actor.motion.zone = MoveZone::Air as u8;
        actor.no_passive = true;
        actor.sleeping = true;
        actor.spec = Some(UnitSpec {
            max_hp: rules.strength,
            armor: rules.armor,
            targets: 0,
            range_256: 0,
            damage: 0,
            speed: 0,
            rof: 0,
            verses: [0; 11],
            secondary: None,
        });
        let i = self.units.len();
        self.units.push(Unit {
            id,
            x,
            y,
            kind: KIND_TANK,
            hp: rules.strength,
            side: flight.firer_side,
        });
        self.agents.push(actor);
        self.occ_note_insert(i, x, y);
        self.note_spawned_id(id);
        self.activate_object(i);
        self.abilities.rows[i].type_key = rules.type_key;
        self.abilities.rows[i].dont_score = rules.dont_score;
        if rules.immune_psionics {
            self.configure_status(
                id,
                StatusBind {
                    parasiteable: false,
                    warpable: false,
                    bombable: false,
                    immune_psionics: true,
                    ..Default::default()
                },
            );
        }
        Some(i)
    }

    pub(super) fn track_rocket(&mut self, flight: &Flight, prior: Option<usize>, x: i32, y: i32) {
        let Some(i) = prior.or_else(|| self.admit_rocket(flight, x, y)) else {
            return;
        };
        let u = self.units[i];
        if (x, y) != (u.x, u.y) {
            let mark = i as u32 + 1;
            if let Some(cell) = self.cell_index(u.x, u.y) {
                self.release_air_mark(cell, mark);
            }
            self.units[i].x = x;
            self.units[i].y = y;
            if let Some(cell) = self.cell_index(x, y) {
                self.claim_air_mark(cell, mark);
            }
        }
        let rocket = &self.projectiles.rockets.live[(flight.rocket - 1) as usize];
        let [px, py, pz] = rocket.position;
        let offset = ((px - x * 256) as i16, (py - y * 256) as i16);
        let (floor, _) = self.floor_at_offset(i, offset);
        let height = pz.saturating_sub(floor).max(0) as u32;
        self.agents[i].motion.air_height = height;
        self.agents[i].search.barred = rocket.speed == 0
            || rocket.kind.ignore_auto
            || (rocket.kind.height_gated && height < AIR_TARGET_HEIGHT);
    }

    /// Digest flight order and physical coordinates, independent of pool slots.
    pub(in crate::battle) fn stamp_rockets(&self, mut mix: impl FnMut(u32)) {
        for (&id, rack) in &self.projectiles.racks {
            mix(id);
            mix(rack.refill);
            mix(rack.designate);
            mix(u32::from(rack.launched));
            if let Some((at, aim)) = rack.pending {
                mix(at);
                match aim {
                    super::Aim::Target(target) => mix(target),
                    super::Aim::Ground(x, y) => {
                        mix(0);
                        mix(x as u32);
                        mix(y as u32);
                    }
                }
            }
        }
        if self.projectiles.rockets.live.is_empty() {
            return;
        }
        mix(self.projectiles.rockets.next_id);
        for flight in &self.projectiles.flights {
            let Some(slot) = flight.rocket.checked_sub(1) else {
                continue;
            };
            let rocket = &self.projectiles.rockets.live[slot as usize];
            mix(flight.from_id);
            mix(rocket.launched);
            mix(rocket.aircraft);
            for &v in rocket.position.iter().chain(&rocket.target) {
                mix(v as u32);
            }
            mix(rocket.heading as u32);
            let mut yaw = rocket.yaw;
            mix(u32::from(yaw.sample(rocket.heading)));
            yaw.advance();
            mix(u32::from(yaw.sample(rocket.heading)));
            mix(u32::from(rocket.diving));
            mix(rocket.pitch_q8 as u32);
            mix(rocket.speed as u32);
            mix(rocket.cruise_distance as u32);
        }
    }
}
