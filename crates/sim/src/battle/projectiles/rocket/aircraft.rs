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

    /// The rocket's own roster id. It keeps its house when the launcher is gone.
    pub(in crate::battle::projectiles) fn rocket_aircraft(&self, flight: &Flight) -> Option<u32> {
        let slot = flight.rocket.checked_sub(1)? as usize;
        Some(self.projectiles.rockets.live.get(slot)?.aircraft)
    }

    fn tracked_rocket(&self, i: usize) -> Option<&Rocket> {
        let id = self.agents.get(i)?.naval.rocket_key.checked_sub(1)?;
        let rocket = self.projectiles.rockets.live.get(id as usize)?;
        (rocket.aircraft == self.units[i].id).then_some(rocket)
    }

    pub(in crate::battle) fn begin_rocket_crash(&mut self, i: usize) {
        if self.agents[i].motion.air_height == 0
            || !self
                .tracked_rocket(i)
                .is_some_and(|r| r.crash_spin.is_none())
        {
            return;
        }
        let slot = self.agents[i].naval.rocket_key as usize - 1;
        let spin = self.crash_spin();
        self.projectiles.rockets.live[slot].crash_spin = Some(spin);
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
        actor.report_variant = rocket.report;
        actor.catalog_index = rules.type_key.checked_sub(1);
        actor.naval.rocket_key = flight.rocket;
        actor.naval.missile_spawn = true;
        actor.naval.spawned = true;
        actor.special.immune = rules.immune_psionics;
        actor.special.immune_psionic_weapons = rules.immune_psionic_weapons;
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
        self.projectiles.rockets.departures.push(Departure {
            id,
            slot: flight.rocket - 1,
            stage: Dispatch::Move,
        });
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
            mix(u32::from(rack.child_type));
            for &report in &rack.reports {
                mix(u32::from(report));
            }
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
        for &(at, id) in &self.projectiles.rockets.refills {
            mix(at);
            mix(id);
        }
        for departure in &self.projectiles.rockets.departures {
            departure.stamp(&mut mix);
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
            mix(u32::from(rocket.report));
            if let Some((roll, pitch)) = rocket.crash_spin {
                mix(roll as u32);
                mix(pitch as u32);
            }
            if let Some((x, y)) = rocket.exit {
                mix(x as u32);
                mix(y as u32);
            }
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

/// The aircraft mission and the missile locomotor are independent. The
/// latter keeps flying toward the designated impact point while the former
/// releases its landing claim and obtains the owner's withdrawal order.
#[derive(Clone, Copy)]
enum Dispatch {
    Move,
    Approach {
        waypoint: (i32, i32),
        next_move: u32,
    },
    Attack {
        waypoint: (i32, i32),
    },
    BreakOff {
        waypoint: (i32, i32),
    },
    Retreat,
}

pub(super) struct Departure {
    id: u32,
    slot: u32,
    stage: Dispatch,
}

impl Departure {
    fn stamp(&self, mix: &mut impl FnMut(u32)) {
        mix(self.id);
        match self.stage {
            Dispatch::Move => mix(0),
            Dispatch::Approach {
                waypoint: (x, y),
                next_move,
            } => {
                mix(1);
                mix(x as u32);
                mix(y as u32);
                mix(next_move);
            }
            Dispatch::Attack { waypoint: (x, y) } => {
                mix(2);
                mix(x as u32);
                mix(y as u32);
            }
            Dispatch::BreakOff { waypoint: (x, y) } => {
                mix(3);
                mix(x as u32);
                mix(y as u32);
            }
            Dispatch::Retreat => mix(4),
        }
    }

    fn claim(&self) -> Option<(i32, i32)> {
        match self.stage {
            Dispatch::Approach { waypoint, .. }
            | Dispatch::Attack { waypoint }
            | Dispatch::BreakOff { waypoint } => Some(waypoint),
            _ => None,
        }
    }
}

impl Battle {
    /// Previously placed objects visit before newly admitted aircraft.
    /// Keep only the active handoffs, in order of admission.
    pub(in crate::battle) fn visit_departures(&mut self) {
        if self.projectiles.rockets.departures.is_empty() {
            return;
        }
        let mut queue = core::mem::take(&mut self.projectiles.rockets.departures);
        queue.retain_mut(|d| {
            let slot = d.slot as usize;
            let rocket = &self.projectiles.rockets.live[slot];
            let Some(i) = self
                .index_of(d.id)
                .filter(|&i| self.units[i].hp > 0 && rocket.aircraft == d.id)
            else {
                self.airfield.update_deck_claim(d.id, d.claim(), None);
                return false;
            };
            d.stage = match d.stage {
                Dispatch::Move => {
                    let (x, y) = Self::deck_cell(rocket.target);
                    let waypoint = self.landing_waypoint(d.id, (x * 256, y * 256));
                    self.airfield.update_deck_claim(d.id, None, Some(waypoint));
                    Dispatch::Approach {
                        waypoint,
                        next_move: self.next_deck_move(),
                    }
                }
                Dispatch::Approach {
                    mut waypoint,
                    next_move,
                } => {
                    // The pending attack supersedes Move on its own visit.
                    if self.tick >= next_move {
                        let next = self.landing_waypoint(d.id, waypoint);
                        self.airfield
                            .update_deck_claim(d.id, Some(waypoint), Some(next));
                        waypoint = next;
                    }
                    Dispatch::Attack { waypoint }
                }
                Dispatch::Attack { waypoint } => {
                    // Self-propelled ordnance has no separate attack run.
                    // The move destination remains claimed until break-off.
                    Dispatch::BreakOff { waypoint }
                }
                Dispatch::BreakOff { waypoint } => {
                    self.airfield.update_deck_claim(d.id, Some(waypoint), None);
                    let exit = self.exit_course(Default::default());
                    self.projectiles.rockets.live[slot].exit = exit;
                    Dispatch::Retreat
                }
                Dispatch::Retreat => {
                    let exit = self.exit_course(self.withdrawal_edge(i));
                    self.projectiles.rockets.live[slot].exit = exit;
                    return false;
                }
            };
            true
        });
        self.projectiles.rockets.departures = queue;
    }
}
