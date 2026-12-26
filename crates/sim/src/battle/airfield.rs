//! Fixed-wing traffic. Pad, transport and deck missions share continuous
//! position, steering and launch samples but own their flight phases.
use super::{Battle, KIND_BASE, MOBILITY_FLY, Order, turret};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

mod airlift;
mod deck;
mod stamp;
use deck::DeckPhase;
pub(super) mod steering;
use steering::{Heading, Thrust, bearing, displacement};

const CELL: i32 = 256;
pub(super) const CLIMB: u32 = 20;
const DESCENT: u32 = 50;
const FINAL_APPROACH: u32 = 85;
const ENTER_INTERVAL: u32 = 3;
/// Touchdown is acknowledged on the next aircraft visit. The facility
/// activates on the following visit, then checks the contact three ticks later.
const REPAIR_CONTACT_DELAY: u32 = 1 + 1 + 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FixedWingProfile {
    pub speed: u16,
    pub turn_step32: u16,
    pub flight_level: u16,
    pub ammo: u16,
    pub initial_ammo: u16,
    pub reload_ticks: u32,
    pub attack_rate_ticks: u32,
    pub slowdown_distance: u32,
    pub attitude: FlightAttitude,
}

/// Angular settings are in thousandths of a degree, speed is a fraction
/// of full thrust in thousandths. A speed above one disables inclination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FlightAttitude {
    pub pitch_mdeg: i32,
    pub roll_mdeg: i32,
    pub speed_milli: i32,
}

impl Default for FlightAttitude {
    fn default() -> Self {
        Self {
            pitch_mdeg: 20_000,
            roll_mdeg: 30_000,
            speed_milli: 250,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct LaunchAttitude {
    pub(super) course: u16,
    pub(super) pitch: i32,
    pub(super) roll: i32,
}

/// Authored offset relative to a pad's foundation center, in leptons.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AirfieldSlot {
    pub x: i16,
    pub y: i16,
    pub z: i16,
}

impl AirfieldSlot {
    /// Return an offset from the center of the anchor cell. A missing art
    /// slot falls back to the corresponding row-major foundation cell.
    pub fn offset(w: i32, h: i32, dock: u8, authored: Option<Self>) -> (i32, i32) {
        let (w, h) = (w.max(1), h.max(1));
        if let Some(point) = authored {
            return (
                (w - 1) * 128 + i32::from(point.x),
                (h - 1) * 128 + i32::from(point.y),
            );
        }
        let i = i32::from(dock) % w.saturating_mul(h);
        (i % w * CELL, i / w * CELL)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Berth {
    pad: u32,
    slot: u8,
    cell: usize,
    x: i32,
    y: i32,
    z: u32,
}

struct Airport {
    /// Primary facing, in the same clockwise circle used for flight.
    heading: u16,
    kind: u16,
    reload: bool,
    slots: Vec<Berth>,
}

/// A return establishes a service contact. Merely occupying a map slot
/// allows the guard to start a reload, but never starts a repair mission.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum PadService {
    #[default]
    Idle,
    Reload(u32),
    Repair {
        due: u32,
        active: bool,
    },
    WaitForExit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AirliftStage {
    Inbound,
    Releasing,
    Handoff,
    Departing,
    /// Continue across the target on the existing heading until map exit.
    FlyBy,
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
enum Leg {
    #[default]
    Parked,
    Airlift(AirliftStage),
    Deck(DeckPhase),
    Outbound,
    Approach {
        remaining: u32,
    },
    MissedApproach,
    Reposition {
        remaining: u32,
    },
    Release,
    BreakAway {
        remaining: u16,
    },
    Egress {
        remaining: u32,
    },
    Returning,
    Landing {
        center_at: u32,
    },
}

#[derive(Clone, Copy, Default)]
struct Flight {
    leg: Leg,
    home: Option<Berth>,
    enter_check: u32,
    course: Heading,
    mount: Heading,
    /// Pose at the end of displacement, before this step's navigation order.
    /// The hangar and flight can both set a waypoint in the same step.
    deck_pose: Option<(Heading, Heading)>,
    approach: Option<(i32, i32)>,
    aim: u16,
    previous_yaw: u16,
    launch_attitude: LaunchAttitude,
    previous_position: [i32; 3],
    offset: (i16, i16),
    delta: (i16, i16),
    height: u32,
    thrust: Thrust,
    target: u32,
    lift: u16,
    ammo: u16,
    service: PadService,
}

impl Flight {
    fn sample_mount(&mut self, rule: FixedWingProfile) {
        self.previous_yaw = self.mount.yaw();
        let tilt = rule.attitude;
        let moving = self.height != 0 && self.thrust.above(tilt.speed_milli);
        let turn = self.mount.target().wrapping_sub(self.mount.raw()) as i16;
        self.launch_attitude = LaunchAttitude {
            course: self.course.yaw(),
            pitch: if moving { tilt.pitch_mdeg } else { 0 },
            roll: if moving {
                i32::from(turn.signum()) * tilt.roll_mdeg
            } else {
                0
            },
        };
    }

    /// The dock handshake takes two visits. The enter mission then polls
    /// every three ticks. The visit after it observes descent starts centering.
    fn poll_entry(&mut self, tick: u32, descending: bool) {
        if tick < self.enter_check {
            return;
        }
        self.enter_check = tick.saturating_add(ENTER_INTERVAL);
        if descending {
            self.leg = Leg::Landing {
                center_at: self.enter_check,
            };
        }
    }
}

struct Aircraft {
    rule: FixedWingProfile,
    allowed: Option<Vec<u16>>,
    state: Flight,
}

#[derive(Default)]
pub(super) struct AirTraffic {
    pose_dir: u8,
    aircraft: BTreeMap<u32, Aircraft>,
    airports: BTreeMap<u32, Airport>,
    /// Derived from active departure orders. The owner distinguishes
    /// simultaneous orders to the same map-edge cell.
    deck_claims: BTreeSet<((i32, i32), u32)>,
}

impl AirTraffic {
    pub(super) fn forget(&mut self, id: u32) {
        self.release_deck_claim(id);
        self.aircraft.remove(&id);
        self.airports.remove(&id);
    }

    pub(super) fn samples(&self, id: u32) -> Option<[(i16, i16); 2]> {
        let flight = &self.aircraft.get(&id)?.state;
        let (x, y) = flight.offset;
        Some([
            (x, y),
            (
                x.saturating_add(flight.delta.0),
                y.saturating_add(flight.delta.1),
            ),
        ])
    }

    pub(super) fn seed_yaw(&mut self, id: u32, yaw: u16) -> bool {
        let Some(craft) = self.aircraft.get_mut(&id) else {
            return false;
        };
        craft.state.course = Heading::from_yaw(yaw);
        craft.state.mount = craft.state.course;
        craft.state.previous_yaw = yaw;
        true
    }

    pub(super) fn yaw(&self, id: u32) -> Option<u16> {
        Some(self.aircraft.get(&id)?.state.course.yaw())
    }

    /// Motion that a destroyed aircraft keeps. One that stands on its pad
    /// or deck has none. One that descends to its pad still has the thrust that
    /// was left when it began to land, although it only steps to the center.
    pub(super) fn glide(&self, id: u32) -> Option<steering::Glide> {
        let craft = self.aircraft.get(&id)?;
        let state = &craft.state;
        if matches!(state.leg, Leg::Parked | Leg::Deck(DeckPhase::Docked)) {
            return None;
        }
        let speed = (i32::from(craft.rule.speed) * CELL / 100).clamp(1, 255);
        Some(steering::Glide {
            course: state.course,
            mount: state.mount,
            pace: state.thrust.pace(speed),
        })
    }

    /// The mount can already be tracking a target while the airframe
    /// continues around its approach point.
    pub(super) fn previous_launch(&self, id: u32) -> Option<([i32; 3], u16, LaunchAttitude)> {
        let state = &self.aircraft.get(&id)?.state;
        Some((
            state.previous_position,
            state.previous_yaw,
            state.launch_attitude,
        ))
    }
}

/// One vertical step toward a level above the map.
fn approach_level(altitude: i32, goal: i32) -> i32 {
    if altitude > goal {
        let sink = ((altitude - goal) / 20).clamp(CLIMB as i32, DESCENT as i32);
        (altitude - sink).max(goal)
    } else {
        (altitude + CLIMB as i32).min(goal)
    }
}

pub(super) fn separation(dx: i32, dy: i32) -> i32 {
    // The same 13 fractional bits used for ballistic ranges also govern
    // when an approaching fighter changes speed.
    let square = u64::from(dx.unsigned_abs()).pow(2) + u64::from(dy.unsigned_abs()).pow(2);
    super::range_square(square).isqrt().min(i32::MAX as u64) as i32
}

impl Battle {
    pub fn configure_airfield(
        &mut self,
        id: u32,
        kind: u16,
        reload: bool,
        offsets: &[Option<AirfieldSlot>],
    ) {
        let Some(i) = self.index_of(id) else { return };
        let pad = self.units[i];
        if pad.kind != KIND_BASE || pad.hp <= 0 {
            return;
        }
        let (w, h) = self.structure_size(id).unwrap_or((1, 1));
        let mut slots = Vec::with_capacity(offsets.len());
        for (slot, &offset) in offsets.iter().enumerate() {
            let Ok(slot) = u8::try_from(slot) else { break };
            let (dx, dy) = AirfieldSlot::offset(w, h, slot, offset);
            let x = pad.x * CELL + dx;
            let y = pad.y * CELL + dy;
            let Some(cell) =
                self.cell_index((x + 128).div_euclid(CELL), (y + 128).div_euclid(CELL))
            else {
                continue;
            };
            slots.push(Berth {
                pad: id,
                slot,
                cell,
                x,
                y,
                z: offset.map_or(0, |v| v.z.max(0) as u32),
            });
        }
        let previous = self.airfield.airports.get(&id);
        self.airfield.airports.insert(
            id,
            Airport {
                heading: previous.map_or(0, |pad| pad.heading),
                kind,
                reload,
                slots,
            },
        );
    }

    /// A Guard visit starts service. The aircraft owns its subsequent reload timer.
    pub(super) fn inspect_airport(&mut self, ui: usize) {
        let depot = self.units[ui];
        let id = depot.id;
        let traffic = &mut self.airfield;
        let Some(pad) = traffic.airports.get(&id) else {
            return;
        };
        if !pad.reload {
            return;
        }
        for berth in &pad.slots {
            let Some(i) = self
                .air_occ
                .get(&berth.cell)
                .and_then(|mark| mark.checked_sub(1))
            else {
                continue;
            };
            let Some(unit) = self.units.get(i as usize) else {
                continue;
            };
            if unit.side != depot.side || unit.hp <= 0 {
                continue;
            }
            let Some(craft) = traffic.aircraft.get_mut(&unit.id) else {
                continue;
            };
            if craft.state.leg != Leg::Parked
                || craft.state.service != PadService::Idle
                || craft.state.ammo >= craft.rule.ammo
                || craft.state.home.is_some_and(|h| h.pad != id)
                || craft
                    .allowed
                    .as_ref()
                    .is_some_and(|v| !v.contains(&pad.kind))
            {
                continue;
            }
            craft.state.service = PadService::Reload(0);
        }
    }

    fn landing_service(&self, home: Berth, needs_ammo: bool) -> PadService {
        // A repair mission takes precedence on a dual-purpose facility.
        if self
            .index_of(home.pad)
            .is_some_and(|i| self.abilities.rows[i].dock.enabled)
        {
            PadService::Repair {
                due: self.tick.saturating_add(REPAIR_CONTACT_DELAY),
                active: false,
            }
        } else if needs_ammo && self.airfield.airports[&home.pad].reload {
            PadService::Reload(0)
        } else {
            PadService::Idle
        }
    }

    fn visit_aircraft_reload(&self, home: Berth, f: &mut Flight, rule: FixedWingProfile) {
        if f.ammo >= rule.ammo || !self.airfield.airports[&home.pad].reload {
            return;
        }
        let elapsed = match f.service {
            PadService::Reload(ticks) => ticks.saturating_add(1),
            PadService::Idle if !self.needs_service_visit(home.pad) => 1,
            _ => return,
        };
        if elapsed < rule.reload_ticks.max(1) {
            f.service = PadService::Reload(elapsed);
        } else {
            f.ammo += 1;
            f.service = if f.ammo < rule.ammo {
                PadService::Reload(0)
            } else {
                PadService::Idle
            };
        }
    }

    fn visit_aircraft_repair(&mut self, ui: usize, home: Berth, service: PadService) -> PadService {
        let Some(ti) = self.index_of(home.pad) else {
            return PadService::Idle;
        };
        if !self.abilities.rows[ti].dock.enabled {
            return PadService::Idle;
        }
        if let PadService::Repair { due, active } = service {
            if self.tick < due {
                return service;
            }
            let max = self.unit_max_hp(ui);
            if self.units[ui].hp < max {
                let (active, due) = self.service_step(ui, ti, active);
                if self.units[ui].hp < max {
                    return PadService::Repair { due, active };
                }
            }
        }
        // Movement consumes the new order on the next flight visit.
        // A blocked perimeter holds the berth without restarting billing.
        self.ensure_occupancy();
        if let Some((x, y)) = self.service_exit(self.units[ui].id, self.units[ti]) {
            self.agents[ui].order = Order::Move { x, y };
            PadService::Idle
        } else {
            PadService::WaitForExit
        }
    }

    fn needs_service_visit(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|ui| {
            matches!(
                self.agents[ui].building_guard,
                Some(super::bindings::BuildingGuard::Service(_))
            ) && !self.has_weapon(ui)
        })
    }

    pub fn set_aircraft_pose_dir(&mut self, pose_dir: u8) {
        self.airfield.pose_dir = pose_dir;
    }

    /// Map facing is a byte. Placed airports can be oriented independently
    /// from the aircraft delivered or assigned to them.
    pub fn seed_airport_heading(&mut self, pad: u32, facing: u8) {
        if self.tick == 0
            && let Some(airport) = self.airfield.airports.get_mut(&pad)
        {
            airport.heading = u16::from(facing) << 8;
        }
    }

    fn parking_heading(&self, berth: Berth) -> u16 {
        let pad = &self.airfield.airports[&berth.pad];
        let heading = self
            .body_yaw32(berth.pad)
            .map(turret::DriveTurn::heading)
            .unwrap_or(pad.heading);
        // Round the contact's current direction to the nearest octant.
        ((heading.wrapping_add(4096) >> 13) & 7) << 13
    }

    /// Fixed wings have a separate airframe angle. Navigation continues to
    /// steer toward the dock as the airframe rotates into its parked pose.
    pub fn airframe_yaw32(&self, id: u32) -> Option<u16> {
        Some(self.airfield.aircraft.get(&id)?.state.mount.yaw())
    }

    pub fn configure_fixed_wing(
        &mut self,
        id: u32,
        rule: FixedWingProfile,
        docks: Option<&[u16]>,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.agents[i].mobility != MOBILITY_FLY || self.units[i].hp <= 0 {
            return false;
        }
        let allowed = docks.map(<[u16]>::to_vec);
        // Creation consumes a map-facing byte. The same rule selects an
        // octant when an airframe has no contact near its waypoint.
        let initial = Heading::from_yaw(turret::DriveTurn::yaw_from_raw(
            u16::from(self.airfield.pose_dir) << 8,
        ));
        let state = self.airfield.aircraft.get(&id).map_or_else(
            || Flight {
                course: initial,
                mount: initial,
                previous_yaw: initial.yaw(),
                ammo: rule.initial_ammo.min(rule.ammo),
                previous_position: [self.units[i].x * CELL, self.units[i].y * CELL, 0],
                ..Flight::default()
            },
            |old| old.state,
        );
        self.airfield.aircraft.insert(
            id,
            Aircraft {
                rule,
                allowed,
                state,
            },
        );
        true
    }

    pub fn aircraft_offset_256(&self, id: u32) -> Option<(i16, i16)> {
        Some(self.airfield.aircraft.get(&id)?.state.offset)
    }

    pub fn aircraft_airborne(&self, id: u32) -> bool {
        self.airfield
            .aircraft
            .get(&id)
            .is_some_and(|a| a.state.leg != Leg::Parked)
    }

    pub fn aircraft_ammo(&self, id: u32) -> Option<(u16, u16)> {
        let craft = self.airfield.aircraft.get(&id)?;
        (craft.rule.ammo != 0).then_some((craft.state.ammo, craft.rule.ammo))
    }

    pub(super) fn fixed_wing_can_fire(&self, i: usize) -> bool {
        self.airfield
            .aircraft
            .get(&self.units[i].id)
            .is_none_or(|craft| {
                if let Leg::Deck(phase) = craft.state.leg {
                    return phase.can_fire() && self.agents[i].naval.ammo != 0;
                }
                (craft.state.leg == Leg::Release
                    || (craft.state.leg == Leg::Airlift(AirliftStage::Inbound)
                        && craft.rule.ammo != 0))
                    && craft.state.height != 0
                    && (craft.rule.ammo == 0 || craft.state.ammo > 0)
            })
    }

    pub(super) fn fixed_wing_fired(&mut self, i: usize, recipient: Option<usize>) {
        if self.bursting(i) {
            return;
        }
        let Some(craft) = self.airfield.aircraft.get_mut(&self.units[i].id) else {
            return;
        };
        let f = &mut craft.state;
        if matches!(f.leg, Leg::Deck(_)) {
            // The first release commits the pass. A subsequent release
            // updates the navigation object, sampled on the next visit.
            if f.leg == Leg::Deck(DeckPhase::Pass) {
                if let Some(ti) = recipient {
                    f.target = self.units[ti].id;
                } else if let Order::AttackGround { x, y, .. } = self.agents[i].order {
                    f.target = 0;
                    f.approach = Some((x * CELL, y * CELL));
                }
            }
            // The hangar owns the magazine. Keep the run straight throughout
            // a strafing pass, including the gaps between its discharges.
            f.leg = Leg::Deck(DeckPhase::Pass);
            return;
        }
        f.ammo = f.ammo.saturating_sub(1);
        if matches!(f.leg, Leg::Airlift(_)) {
            return;
        }
        // The maneuver waits the primary weapon's base interval. Random
        // rearm variation belongs to the next shot, not the flight path.
        f.leg = Leg::BreakAway {
            remaining: self.agents[i].spec.map_or(1, |spec| spec.rof.max(1)),
        };
        f.service = PadService::Idle;
    }

    fn berth_open(&self, spot: Berth, occupant: Option<usize>) -> bool {
        let mark = self.layer_mark(spot.cell, MOBILITY_FLY);
        if mark != 0 && Some(mark as usize - 1) != occupant {
            return false;
        }
        let own = occupant.map(|i| self.units[i].id);
        !self.airfield.aircraft.iter().any(|(&other, a)| {
            Some(other) != own
                && matches!(a.state.leg, Leg::Returning | Leg::Landing { .. })
                && a.state.home == Some(spot)
        })
    }

    /// Operational, unoccupied departures in producer id and authored slot order.
    /// Inbound aircraft keep their reservation through touchdown.
    pub fn open_airfield_slots(
        &self,
        side: u8,
    ) -> impl Iterator<Item = (u32, u16, u8, (i32, i32))> + '_ {
        self.airfield
            .airports
            .iter()
            .filter(move |&(&id, _)| {
                self.index_of(id).is_some_and(|i| {
                    self.units[i].side == side && self.units[i].hp > 0 && !self.building_up(i)
                })
            })
            .flat_map(move |(&id, pad)| {
                pad.slots
                    .iter()
                    .filter(move |&&spot| self.berth_open(spot, None))
                    .map(move |spot| (id, pad.kind, spot.slot, self.cell_xy(spot.cell)))
            })
    }

    fn available_berth(&self, i: usize, px: i32, py: i32, old: Option<Berth>) -> Option<Berth> {
        let unit = self.units[i];
        let profile = self.airfield.aircraft.get(&unit.id)?;
        let mut best = None;
        let mut closest = i64::MAX;
        for (&id, pad) in &self.airfield.airports {
            if profile
                .allowed
                .as_ref()
                .is_some_and(|types| !types.contains(&pad.kind))
            {
                continue;
            }
            let Some(p) = self.index_of(id) else { continue };
            if self.units[p].side != unit.side || self.units[p].hp <= 0 || self.building_up(p) {
                continue;
            }
            for &spot in &pad.slots {
                if !self.berth_open(spot, Some(i)) {
                    continue;
                }
                if old == Some(spot) {
                    return old;
                }
                let d = i64::from(spot.x - px).pow(2) + i64::from(spot.y - py).pow(2);
                if d < closest {
                    closest = d;
                    best = Some(spot);
                }
            }
        }
        best
    }

    fn valid_berth(&self, i: usize, home: Berth) -> bool {
        let Some(p) = self.index_of(home.pad) else {
            return false;
        };
        self.units[p].side == self.units[i].side
            && self.units[p].hp > 0
            && self
                .airfield
                .airports
                .get(&home.pad)
                .is_some_and(|pad| pad.slots.contains(&home))
    }

    /// Sample the firing ring once per approach. An airport-bound fighter
    /// can use an occupied ground cell as its airborne navigation point.
    fn firing_cell(&mut self, target: (i32, i32), from: (i32, i32), range: i32) -> (i32, i32) {
        // No point beyond the map diagonal can be in bounds. Skip whole
        // rings outside it, including the unlimited-range sentinel.
        let limit = self.width.saturating_add(self.height).saturating_mul(CELL);
        let mut radius = range.saturating_sub(CELL);
        if radius > limit {
            radius = limit.saturating_sub((limit - radius).rem_euclid(CELL));
        }
        while radius > CELL {
            let mut best = None;
            let mut previous = None;
            for dir in 0..16u16 {
                let (dx, dy) = displacement(dir << 12, radius);
                let x = target.0.saturating_add(dx);
                let y = target.1.saturating_add(dy);
                let cell = (
                    x.saturating_add(128).div_euclid(CELL),
                    y.saturating_add(128).div_euclid(CELL),
                );
                if !self.in_bounds(cell.0, cell.1) || !self.cell_playable(cell.0, cell.1) {
                    continue;
                }
                let distance = separation(x - from.0, y - from.1);
                if best.is_none_or(|(_, d)| distance < d) {
                    previous = best;
                    best = Some((cell, distance));
                }
            }
            if let Some(first) = best {
                let ((x, y), _) = if self.scenario_rng.range(0..=99) < 50 {
                    first
                } else {
                    previous.unwrap_or(first)
                };
                return (x * CELL, y * CELL);
            }
            radius -= CELL;
        }
        target
    }

    fn attack_delay(&mut self, rule: FixedWingProfile) -> u32 {
        rule.attack_rate_ticks
            .saturating_add(self.scenario_rng.range(0..=2))
    }

    /// The approach visit and the following weapon check run a step apart.
    /// A failed range check retries the attack search after the follow-up.
    fn update_approach(
        &mut self,
        f: &mut Flight,
        rule: FixedWingProfile,
        target: (i32, i32),
        from: (i32, i32),
        range: i32,
    ) {
        let distance = separation(
            target.0 - f.previous_position[0],
            target.1 - f.previous_position[1],
        );
        f.leg = match f.leg {
            Leg::Outbound | Leg::Reposition { remaining: 0 | 1 } => {
                f.approach = Some(self.firing_cell(target, from, range));
                Leg::Approach {
                    remaining: self.attack_delay(rule).saturating_add(1),
                }
            }
            Leg::Reposition { remaining } => Leg::Reposition {
                remaining: remaining - 1,
            },
            Leg::Approach { remaining } if remaining > 1 => Leg::Approach {
                remaining: remaining - 1,
            },
            Leg::Approach { .. } | Leg::Release if distance > range => Leg::MissedApproach,
            // Retry is scheduled at the mission visit after a failed shot.
            // Other units may consume scenario draws in between.
            Leg::MissedApproach => Leg::Reposition {
                remaining: self.attack_delay(rule),
            },
            Leg::Approach { .. } => Leg::Release,
            leg => leg,
        };
    }

    /// Navigation consumed the heading at the start of the step. The model
    /// turns at the resulting position, without changing that displacement
    /// or the launch orientation sampled by the weapon earlier this step.
    fn turn_airframe(
        &self,
        f: &mut Flight,
        position: (i32, i32),
        dest: Option<(i32, i32)>,
        step: u16,
    ) {
        let (x, y) = position;
        let waypoint = match f.leg {
            Leg::Returning => f.home.map(|h| (h.x, h.y)),
            Leg::Outbound => dest,
            _ => f.approach.or(dest),
        };
        let facing = if matches!(f.leg, Leg::Release | Leg::BreakAway { .. }) {
            f.aim
        } else if let Some((wx, wy)) = waypoint {
            let (dx, dy) = (wx - x, wy - y);
            if separation(dx, dy) >= CELL {
                bearing(dx, dy)
            } else if let Some(home) = f.home.filter(|_| f.leg == Leg::Returning) {
                self.parking_heading(home)
            } else if let Some((tx, ty)) =
                dest.filter(|_| f.target != 0 && !matches!(f.leg, Leg::Egress { .. }))
            {
                bearing(tx - x, ty - y)
            } else {
                u16::from(self.airfield.pose_dir & 7) << 13
            }
        } else {
            f.course.raw()
        };
        f.mount.set(facing, step);
        f.mount.advance();
    }

    /// In transit, aircraft share the map column but retain independent
    /// positions and altitude. Exclusive berths are reserved separately.
    fn move_airframe_column(&mut self, i: usize, x: i32, y: i32) -> bool {
        let unit = self.units[i];
        if (unit.x, unit.y) == (x, y) {
            return true;
        }
        let Some(new) = self.cell_index(x, y) else {
            return false;
        };
        let Some(old) = self.cell_index(unit.x, unit.y) else {
            return false;
        };
        let mark = i as u32 + 1;
        self.release_air_mark(old, mark);
        self.claim_air_mark(new, mark);
        self.units[i].x = x;
        self.units[i].y = y;
        true
    }

    /// Update only registered aircraft. Surface claims remain independent
    /// from the air layer, including when parked on an occupied foundation.
    pub(super) fn advance_fixed_wing(&mut self, i: usize) -> bool {
        let unit = self.units[i];
        let Some(craft) = self.airfield.aircraft.get(&unit.id) else {
            return false;
        };
        if let Leg::Deck(phase) = craft.state.leg {
            if self.agents[i].naval.crash_left == 0 {
                self.advance_deck_flight(i, phase);
                // A firing pass precedes the next aircraft's mission
                // visit. Resolve the real release here, including reload
                // variation, and let the combat pass skip this aircraft.
                if self.fixed_wing_can_fire(i) {
                    self.visit_weapon_release(i);
                }
            }
            return true;
        }
        if let Leg::Airlift(stage) = craft.state.leg {
            if self.agents[i].naval.crash_left == 0 {
                self.advance_airlift(i, stage);
            }
            return true;
        }
        let (rule, mut f) = (craft.rule, craft.state);
        f.sample_mount(rule);
        let px = unit.x * CELL + i32::from(f.offset.0);
        let py = unit.y * CELL + i32::from(f.offset.1);
        f.previous_position = [px, py, f.height as i32];
        let altitude = self.floor_at_offset(i, f.offset).0 + f.height as i32;
        let mut cruising = false;
        let mut nx = px;
        let mut ny = py;
        let mut dest = None;
        let mut approach_from = (px, py);
        let mut target = 0;
        let mut range = 0;
        match self.agents[i].order {
            Order::Attack { target: id } => {
                if let Some(ti) = self
                    .index_of(id)
                    .filter(|&ti| self.units[ti].hp > 0 && self.can_engage_target(i, ti))
                {
                    let enemy = self.units[ti];
                    target = id;
                    dest = Some((enemy.x * CELL, enemy.y * CELL));
                    if let Order::Move { x, y } = self.agents[ti].order {
                        approach_from = (x * CELL, y * CELL);
                    }
                    range = self
                        .select_engage_weapon(i, ti)
                        .map_or(0, |(_, weapon)| weapon.range_256);
                } else {
                    self.agents[i].order = Order::Idle;
                }
            }
            Order::Move { x, y } => dest = Some((x * CELL, y * CELL)),
            _ => {}
        }
        if f.home.is_some_and(|h| !self.valid_berth(i, h)) {
            f.home = None;
            f.service = PadService::Idle;
            if matches!(f.leg, Leg::Landing { .. }) {
                f.leg = Leg::Returning;
            }
        }
        let entering = f.leg == Leg::Returning && f.home.is_some();
        let mut steering = false;
        let armed = rule.ammo == 0 || f.ammo > 0;
        if f.leg == Leg::Parked {
            let departing = dest.is_some() && (target == 0 || armed);
            if f.home.is_none() {
                f.home = self.available_berth(i, px, py, None).filter(|h| {
                    (h.x + 128).div_euclid(CELL) == unit.x && (h.y + 128).div_euclid(CELL) == unit.y
                });
            }
            if let Some(home) = f.home {
                (nx, ny, f.height) = (home.x, home.y, home.z);
                match f.service {
                    PadService::Repair { .. } | PadService::WaitForExit => {
                        if !departing {
                            f.service = self.visit_aircraft_repair(i, home, f.service);
                        }
                    }
                    PadService::Idle | PadService::Reload(_) => {
                        self.visit_aircraft_reload(home, &mut f, rule);
                    }
                }
            }
            f.mount.advance();
            if departing {
                // A new sortie departs along the parked airframe heading,
                // regardless of the last inbound velocity.
                f.course = f.mount;
                f.leg = Leg::Outbound;
                f.lift = 0;
                f.service = PadService::Idle;
            }
        }
        if f.leg != Leg::Parked {
            let speed = (i32::from(rule.speed) * CELL / 100).clamp(1, 255);
            let turn = rule.turn_step32;
            if dest.is_none()
                && !matches!(
                    f.leg,
                    Leg::Returning | Leg::Landing { .. } | Leg::Egress { .. }
                )
            {
                f.leg = Leg::Returning;
                f.home = self.available_berth(i, px, py, f.home);
            } else if dest.is_some()
                && (target != f.target
                    || matches!(
                        f.leg,
                        Leg::Returning | Leg::Landing { .. } | Leg::Egress { .. }
                    ))
                && (target == 0 || armed)
            {
                f.leg = Leg::Outbound;
                f.approach = None;
            } else if f.leg == Leg::Returning && f.home.is_none() {
                f.home = self.available_berth(i, px, py, None);
            }
            f.target = target;
            // The movement step uses the navigation point from its start.
            // A new attack visit can replace that point for the next step.
            let active_approach = f.approach;
            if target != 0
                && let Some(point) = dest
            {
                self.update_approach(&mut f, rule, point, approach_from, range);
            }
            let inbound = f.home.filter(|_| f.leg == Leg::Returning).map(|home| {
                let (dx, dy) = (home.x - px, home.y - py);
                (dx, dy, separation(dx, dy))
            });
            if inbound.is_some() && !entering {
                f.enter_check = self.tick.saturating_add(2);
            }
            // Vertical movement and the enter mission run independently.
            let descending = inbound.is_some_and(|(_, _, d)| {
                let d = d as u32;
                d == 0 || (d <= FINAL_APPROACH && d * 10 < rule.slowdown_distance)
            });
            if inbound.is_some() {
                f.poll_entry(self.tick, descending);
            }
            if descending || matches!(f.leg, Leg::Landing { .. }) {
                if let Some(home) = f.home {
                    f.mount.set(self.parking_heading(home), turn);
                    f.mount.advance();
                    let dz = f.height.saturating_sub(home.z);
                    f.height = f
                        .height
                        .saturating_sub((dz / 20).clamp(CLIMB, DESCENT))
                        .max(home.z);
                    if matches!(f.leg, Leg::Landing { center_at } if self.tick >= center_at) {
                        nx += (home.x - px).clamp(-5, 5);
                        ny += (home.y - py).clamp(-5, 5);
                    }
                    if f.height == home.z && (nx, ny) == (home.x, home.y) {
                        f.leg = Leg::Parked;
                        f.service = self.landing_service(home, f.ammo < rule.ammo);
                        f.thrust = Thrust::default();
                        f.approach = None;
                    }
                }
            } else {
                cruising = true;
                f.lift = f.lift.saturating_add(1);
                steering = f.lift >= 2;
                if f.lift > 2 {
                    let waypoint = match f.leg {
                        Leg::Returning => f.home.map(|pad| (pad.x, pad.y)),
                        Leg::Outbound => dest,
                        _ => active_approach.or(f.approach).or(dest),
                    };
                    let mut distance = u32::MAX;
                    if let Some((x, y)) = waypoint {
                        let (dx, dy) = (x - px, y - py);
                        let toward = bearing(dx, dy);
                        distance = separation(dx, dy) as u32;
                        if matches!(f.leg, Leg::BreakAway { .. }) {
                            f.course.set(f.aim, turn);
                        } else {
                            if let Some((tx, ty)) = dest {
                                f.aim = bearing(tx - px, ty - py);
                            }
                            f.course.set(toward, turn);
                        }
                    } else {
                        // Keep circling while no friendly dock is free.
                        let orbit = f
                            .course
                            .raw()
                            .wrapping_add(turret::DriveTurn::heading(turn));
                        f.course.set(orbit, turn);
                    }
                    f.course.advance();
                    if f.leg == Leg::Outbound && target == 0 && distance <= speed as u32 {
                        self.agents[i].order = Order::Idle;
                        f.leg = Leg::Returning;
                        f.home = self.available_berth(i, px, py, f.home);
                        f.enter_check = self.tick.saturating_add(2);
                    } else {
                        let slowdown = if matches!(f.leg, Leg::Returning | Leg::Egress { .. }) {
                            rule.slowdown_distance
                        } else {
                            0
                        };
                        let velocity = f.thrust.advance(speed, distance, slowdown);
                        let delta = displacement(f.course.raw(), velocity);
                        nx = px.saturating_add(delta.0);
                        ny = py.saturating_add(delta.1);
                    }
                }
            }
            // The latch holds the release arc for the weapon's rearm time.
            // The next mission visit still flies the old approach before
            // assigning the pad. A fresh player order may interrupt it.
            if let Leg::BreakAway { remaining } = f.leg {
                if remaining > 1 {
                    f.leg = Leg::BreakAway {
                        remaining: remaining - 1,
                    };
                } else if !armed {
                    self.agents[i].order = Order::Idle;
                    f.leg = Leg::Egress {
                        remaining: self.attack_delay(rule),
                    };
                } else {
                    f.leg = Leg::Outbound;
                }
            } else if let Leg::Egress { remaining } = f.leg {
                f.leg = if remaining <= 1 {
                    f.home = self.available_berth(i, nx, ny, f.home);
                    f.enter_check = self.tick.saturating_add(2);
                    Leg::Returning
                } else {
                    Leg::Egress {
                        remaining: remaining - 1,
                    }
                };
            }
        }
        let (x, y) = ((nx + 128).div_euclid(CELL), (ny + 128).div_euclid(CELL));
        if !self.move_airframe_column(i, x, y) {
            nx = px;
            ny = py;
            let yaw =
                (f.course.yaw() + rule.turn_step32.min(turret::YAW_CIRCLE)) % turret::YAW_CIRCLE;
            f.course = Heading::from_yaw(yaw);
            if f.leg == Leg::Returning {
                f.home = None;
            }
        }
        if steering {
            self.turn_airframe(&mut f, (nx, ny), dest, rule.turn_step32);
        }
        f.offset = (
            (nx - self.units[i].x * CELL) as i16,
            (ny - self.units[i].y * CELL) as i16,
        );
        f.delta = ((nx - px) as i16, (ny - py) as i16);
        if cruising {
            // Rising or falling ground does not move the aircraft. It
            // returns to its clearance at the ordinary climb or sink rate.
            let floor = self.floor_at_offset(i, f.offset).0;
            f.height = (approach_level(altitude, floor + i32::from(rule.flight_level)) - floor)
                .max(0) as u32;
        }
        self.agents[i].motion.air_height = f.height;
        self.airfield.aircraft.get_mut(&unit.id).unwrap().state = f;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitSpec};
    use alloc::vec;

    fn battle(distance: i32) -> Battle {
        let mut b = Battle::new(
            32,
            24,
            vec![
                Unit {
                    id: 1,
                    kind: KIND_BASE,
                    side: SIDE_PLAYER,
                    hp: 600,
                    x: 8,
                    y: 10,
                },
                Unit {
                    id: 2,
                    kind: KIND_TANK,
                    side: SIDE_PLAYER,
                    hp: 150,
                    x: 9,
                    y: 10,
                },
                Unit {
                    id: 3,
                    kind: KIND_TANK,
                    side: SIDE_ENEMY,
                    hp: 400,
                    x: 9 + distance,
                    y: 10,
                },
            ],
            vec![false; 32 * 24],
        );
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.reserve_structure(1, 3, 2));
        let jet = UnitSpec {
            max_hp: 150,
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 150,
            rof: 10,
            speed: 14,
            armor: 3,
            verses: [1000; 11],
            secondary: None,
        };
        let idle = UnitSpec {
            targets: 0,
            damage: 0,
            speed: 0,
            ..jet
        };
        assert!(b.configure(1, idle));
        assert!(b.configure(2, jet));
        assert!(b.configure(3, idle));
        b.configure_airfield(
            1,
            7,
            true,
            &[Some(AirfieldSlot {
                x: 0,
                y: -128,
                z: 0,
            })],
        );
        assert!(b.configure_fixed_wing(
            2,
            FixedWingProfile {
                attitude: Default::default(),
                speed: 14,
                turn_step32: 135,
                flight_level: 1500,
                ammo: 1,
                initial_ammo: 1,
                reload_ticks: 6,
                attack_rate_ticks: 14,
                slowdown_distance: 500,
            },
            Some(&[7])
        ));
        assert!(b.seed_body_yaw(2, 64));
        b
    }

    #[test]
    fn production_rejects_occupied_pads_and_respects_inbound_flights() {
        let mut b = battle(6);
        b.seed_scenario(166);
        b.tick();
        assert_eq!(b.open_airfield_slots(SIDE_PLAYER).count(), 0);
        b.attack(&[2], 3);
        let mut inbound = false;
        for _ in 0..240 {
            b.tick();
            let state = &b.airfield.aircraft[&2].state;
            if matches!(state.leg, Leg::Returning | Leg::Landing { .. }) && state.home.is_some() {
                inbound = true;
                assert_eq!(b.open_airfield_slots(SIDE_PLAYER).count(), 0);
            }
            assert_eq!(b.open_airfield_slots(SIDE_ENEMY).count(), 0);
        }
        assert!(inbound);
    }

    #[test]
    fn pad_fighter_waits_for_orders_then_returns_and_reloads_at_its_slot() {
        // Exercise both the alternate approach and an initially out-of-range
        // direct approach that has to retry before it can release.
        for (distance, seed, fire_age, position, yaw, weapon_yaw, arrival) in [
            (6, 166, 17, (239, 238), 6480, 6480, 174),
            (8, 1537, 49, (1216, -462), 11436, 6880, 226),
            (6, 56, 18, (249, 271), 6328, 6328, 175),
            (8, 685, 51, (902, 1042), 5100, 10908, 225),
        ] {
            let mut b = battle(distance);
            b.seed_scenario(seed);
            for _ in 0..40 {
                b.tick();
                assert_eq!(b.air_height(2), 0);
                assert!(b.shots().is_empty());
            }
            assert_eq!(b.body_yaw32(2), Some(8640));
            b.attack(&[2], 3);
            let (mut launches, mut top, mut landed) = (0, 0, false);
            for age in 1..=320 {
                let craft = b.units[b.index_of(2).unwrap()];
                let (dx, dy) = b.aircraft_offset_256(2).unwrap();
                let mount = [
                    craft.x * CELL + i32::from(dx),
                    craft.y * CELL + i32::from(dy),
                    b.air_height(2) as i32,
                ];
                b.tick();
                let (launch_position, launch_yaw, _) = b.airfield.previous_launch(2).unwrap();
                assert_eq!(launch_position, mount);
                let height = b.air_height(2);
                top = top.max(height);
                if age <= 2 {
                    assert_eq!(height, age * CLIMB);
                    assert_eq!(b.aircraft_offset_256(2), Some((0, 0)));
                }
                if let Some(shot) = b.shots().iter().find(|s| s.from == 2) {
                    launches += 1;
                    assert_eq!(age, fire_age);
                    assert_eq!(shot.effect.source_air_height, height);
                    assert_eq!(b.body_yaw32(2), Some(shot.hull_yaw32));
                    assert_eq!(shot.hull_yaw32, yaw, "body, seed {seed}");
                    assert_eq!(launch_yaw, weapon_yaw, "mount, seed {seed}");
                    let craft = b.units[b.index_of(2).unwrap()];
                    let (dx, dy) = b.aircraft_offset_256(2).unwrap();
                    let dx = (craft.x - 9) * CELL + i32::from(dx);
                    let dy = (craft.y - 10) * CELL + i32::from(dy);
                    assert_eq!((dx, dy), position, "position, seed {seed}");
                    assert_eq!(b.aircraft_ammo(2), Some((0, 1)));
                }
                assert_eq!(b.script_team_ready(&[2]), launches == 0);
                if launches > 0 && !b.aircraft_airborne(2) {
                    assert!(
                        age.abs_diff(arrival) <= 1,
                        "seed {seed} docked at age {age}"
                    );
                    landed = true;
                    break;
                }
            }
            assert_eq!((launches, top, landed), (1, 1500, true));
            let craft = b.units[b.index_of(2).unwrap()];
            assert_eq!((craft.x, craft.y, b.air_height(2)), (9, 10, 0));
            assert_eq!(b.aircraft_offset_256(2), Some((0, 0)));
            assert_eq!(b.units[b.index_of(3).unwrap()].hp, 250);
            for _ in 0..5 {
                b.tick();
                assert_eq!(b.aircraft_ammo(2), Some((0, 1)));
            }
            b.tick();
            assert_eq!(b.aircraft_ammo(2), Some((1, 1)));
        }
    }

    #[test]
    fn creation_free_pose_and_reserved_pad_use_their_own_heading_units() {
        let mut b = battle(6);
        let rule = b.airfield.aircraft.remove(&2).unwrap().rule;
        b.set_aircraft_pose_dir(5);
        assert!(b.configure_fixed_wing(2, rule, Some(&[7])));
        assert_eq!(b.airframe_yaw32(2), Some(11_520 - 5 * 45));
        let mut f = b.airfield.aircraft[&2].state;
        f.leg = Leg::Egress { remaining: 3 };
        f.approach = Some((9 * CELL, 10 * CELL));
        let position = (9 * CELL, 10 * CELL);
        b.turn_airframe(&mut f, position, None, 0);
        assert_eq!(f.mount.raw(), 5 << 13);
        b.seed_airport_heading(1, 64);
        f.leg = Leg::Returning;
        f.home = Some(b.airfield.airports[&1].slots[0]);
        b.turn_airframe(&mut f, position, None, 0);
        assert_eq!(f.mount.raw(), 64 << 8);
    }

    #[test]
    fn descent_follows_the_existing_entry_clock() {
        // Arrival in different parts of the poll interval must not reset it.
        for (first_descent, centering) in [(8, 11), (9, 14), (10, 14), (11, 14)] {
            let mut f = Flight {
                leg: Leg::Returning,
                enter_check: 2,
                ..Flight::default()
            };
            for tick in 1..centering {
                if f.leg == Leg::Returning {
                    f.poll_entry(tick, tick >= first_descent);
                }
                assert!(!matches!(f.leg, Leg::Landing { center_at } if tick >= center_at));
            }
            assert_eq!(
                f.leg,
                Leg::Landing {
                    center_at: centering
                }
            );
        }
    }

    #[test]
    fn service_departure_does_not_eject_a_parked_fighter_on_a_shared_pad() {
        let mut b = battle(6);
        b.set_economy(100);
        b.configure_building_guard(1, false, true, 3);
        b.abilities.rows[0].dock.bind(true, true, 14, 8, 150, true);
        b.configure_driveway(1, Some(1), None, 71);
        b.units[1].hp = 128;
        b.airfield.aircraft.get_mut(&2).unwrap().state.ammo = 0;
        assert!(!b.can_enter(&[2], 1, crate::battle::BuildingUse::Service));
        for _ in 0..100 {
            b.tick();
            assert_eq!(b.air_height(2), 0);
            assert_eq!(b.entry_destination(2), None);
            assert!(b.facility_cues().is_empty());
        }
        assert_eq!(b.aircraft_ammo(2), Some((1, 1)));
        assert_eq!((b.units[1].x, b.units[1].y), (9, 10));
        assert_eq!(b.credits(), 100);
    }

    fn landed_fighter(repair: bool, hp: i32, credits: u32) -> Battle {
        let mut b = battle(6);
        b.seed_scenario(166);
        b.set_economy(credits);
        b.configure_building_guard(1, false, repair, 14);
        b.abilities.rows[0]
            .dock
            .bind(repair, true, 14, 8, 150, true);
        b.configure_driveway(1, Some(1), None, 71);
        b.abilities.rows[1].veteran.cost = 1200;
        b.units[1].hp = hp;
        b.attack(&[2], 3);
        for _ in 0..320 {
            b.tick();
            if !b.aircraft_airborne(2) && b.aircraft_ammo(2) == Some((0, 1)) {
                assert_eq!((b.units[1].hp, b.credits()), (hp, credits));
                return b;
            }
        }
        panic!("fighter did not land after its firing pass");
    }

    #[test]
    fn landing_at_a_repair_pad_bills_each_step_and_queues_a_flight_exit() {
        let mut b = landed_fighter(true, 128, 100);
        let mut payments = vec![];
        for age in 1..=105 {
            let before = b.credits();
            b.tick();
            assert_eq!(b.air_height(2), 0);
            assert_eq!(b.aircraft_ammo(2), Some((0, 1)));
            if before != b.credits() {
                payments.push((age, b.units[1].hp, b.credits()));
            }
        }
        assert_eq!(payments, [(5, 136, 91), (90, 144, 82), (105, 150, 73)]);
        assert_eq!(b.agents[1].order, Order::Move { x: 8, y: 12 });
        assert_eq!(b.entry_destination(2), None);
        b.tick();
        assert_eq!(b.air_height(2), CLIMB);
        assert_eq!(b.credits(), 73);
    }

    #[test]
    fn landing_at_a_reload_only_pad_never_bills_or_launches() {
        let mut b = landed_fighter(false, 128, 100);
        for _ in 0..120 {
            b.tick();
            assert_eq!(b.air_height(2), 0);
            assert!(b.facility_cues().is_empty());
        }
        assert_eq!(b.aircraft_ammo(2), Some((1, 1)));
        assert_eq!((b.units[1].hp, b.credits()), (128, 100));
    }

    #[test]
    fn healthy_return_uses_an_available_exit_without_a_charge() {
        let mut b = landed_fighter(true, 150, 100);
        b.playable = vec![true; b.cell_count()];
        let first = b.cell_index(8, 12).unwrap();
        b.playable[first] = false;
        for _ in 0..5 {
            b.tick();
            assert_eq!(b.air_height(2), 0);
            assert!(b.facility_cues().is_empty());
        }
        assert_eq!(b.agents[1].order, Order::Move { x: 9, y: 12 });
        b.tick();
        assert_eq!(b.air_height(2), CLIMB);
        assert_eq!(b.credits(), 100);
    }

    #[test]
    fn aircraft_repair_waits_for_funds_and_cancels_on_loss_of_the_pad() {
        let mut b = landed_fighter(true, 128, 8);
        for _ in 0..75 {
            b.tick();
            assert_eq!((b.units[1].hp, b.credits(), b.air_height(2)), (128, 8, 0));
        }
        b.grant(10);
        b.tick();
        assert_eq!((b.units[1].hp, b.credits()), (136, 9));
        b.units[0].side = SIDE_ENEMY;
        for _ in 0..90 {
            b.tick();
        }
        assert_eq!((b.units[1].hp, b.credits()), (136, 9));
        assert_eq!(b.airfield.aircraft[&2].state.service, PadService::Idle);
    }

    #[test]
    fn parked_fighters_wait_for_a_friendly_service_visit() {
        let mut b = battle(6);
        b.configure_building_guard(1, false, false, 3);
        b.airfield.aircraft.get_mut(&2).unwrap().state.ammo = 0;
        let depot = b.index_of(1).unwrap();
        b.agents[depot].scan.visit = 9;
        for _ in 1..=8 {
            b.tick();
            assert_eq!(b.airfield.aircraft[&2].state.service, PadService::Idle);
        }
        b.tick();
        assert_eq!(b.airfield.aircraft[&2].state.service, PadService::Reload(0));
        for _ in 0..6 {
            b.tick();
        }
        assert_eq!(b.aircraft_ammo(2), Some((1, 1)));
        let pad = b.index_of(1).unwrap();
        b.units[pad].side = SIDE_ENEMY;
        b.airfield.aircraft.get_mut(&2).unwrap().state.ammo = 0;
        for _ in 0..24 {
            b.tick();
            assert_eq!(b.aircraft_ammo(2), Some((0, 1)));
            assert_eq!(b.airfield.aircraft[&2].state.service, PadService::Idle);
        }
    }

    #[test]
    fn landing_uses_the_reserved_pad_and_the_next_sortie_keeps_that_facing() {
        for (pad, parked) in [(0, 0), (64, 8640), (79, 8640), (80, 7200), (250, 0)] {
            let mut b = battle(6);
            b.seed_scenario(166);
            b.seed_airport_heading(1, pad);
            b.attack(&[2], 3);
            let mut descent = false;
            let mut previous = 0;
            let mut aimed = false;
            for _ in 0..320 {
                b.tick();
                let z = b.air_height(2);
                if z < previous && z > 0 {
                    descent = true;
                    if z < 400 {
                        assert_eq!(b.airframe_yaw32(2), Some(parked));
                    }
                }
                if z == 1500 && b.airframe_yaw32(2) != b.body_yaw32(2) {
                    let f = b.airfield.aircraft[&2].state;
                    if f.leg == Leg::Returning {
                        aimed = true;
                    }
                }
                if descent && !b.aircraft_airborne(2) {
                    break;
                }
                previous = z;
            }
            assert!(aimed && descent);
            assert_eq!(b.air_height(2), 0);
            for _ in 0..10 {
                b.tick();
                assert_eq!(b.airframe_yaw32(2), Some(parked));
            }
            b.attack(&[2], 3);
            b.tick();
            assert_eq!(b.air_height(2), CLIMB);
            assert_eq!(b.body_yaw32(2), Some(parked));
        }
    }

    #[test]
    fn a_new_approach_is_steered_on_the_next_step() {
        let mut b = battle(8);
        b.seed_scenario(1340);
        b.attack(&[2], 3);
        for _ in 0..49 {
            b.tick();
        }
        let shot = b.shots().iter().find(|s| s.from == 2).unwrap();
        let unit = b.units[b.index_of(2).unwrap()];
        let (dx, dy) = b.aircraft_offset_256(2).unwrap();
        assert_eq!((unit.x - 9) * CELL + i32::from(dx), 1406);
        assert_eq!((unit.y - 10) * CELL + i32::from(dy), 143);
        assert_eq!(shot.hull_yaw32, 6957);
        assert_eq!(b.airfield.previous_launch(2).unwrap().1, 6404);
    }

    #[test]
    fn approach_distance_is_quantized_before_the_speed_change() {
        assert_eq!(separation(0, 0), 0);
        assert_eq!(separation(-315, 1), 314);
        assert_eq!(separation(256, 0), 256);
        assert_eq!(separation(i32::MIN, i32::MIN), i32::MAX);
    }

    #[test]
    fn attack_ring_is_seeded_and_rejects_cells_beyond_the_map() {
        let mut b = battle(6);
        let target = (15 * CELL, 10 * CELL);
        let from = (9 * CELL, 10 * CELL);
        for (seed, y) in [(2, 10), (166, 12)] {
            b.seed_scenario(seed);
            assert_eq!(b.firing_cell(target, from, 6 * CELL), (10 * CELL, y * CELL));
            let before = b.scenario_rng.clone();
            assert_eq!(b.firing_cell(target, from, CELL), target);
            assert_eq!(b.scenario_rng, before);
            let (x, y) = b.firing_cell((CELL, CELL), (0, 0), 6 * CELL);
            assert!(b.in_bounds(x / CELL, y / CELL));
        }
    }

    #[test]
    fn missing_pad_never_rearms_or_teleports_a_spent_fighter() {
        let mut b = battle(6);
        b.attack(&[2], 3);
        for _ in 0..20 {
            b.tick();
        }
        assert_eq!(b.aircraft_ammo(2), Some((0, 1)));
        b.units[0].hp = 0;
        for _ in 0..260 {
            b.tick();
            assert!(b.aircraft_airborne(2));
            assert!(b.locomotion_active(2));
            assert_eq!(b.aircraft_ammo(2), Some((0, 1)));
            assert!(b.shots().is_empty());
        }
    }

    #[test]
    fn pad_offsets_use_foundation_center_and_ordered_fallback() {
        let slot = |x, y| Some(AirfieldSlot { x, y, z: 0 });
        assert_eq!(AirfieldSlot::offset(3, 2, 0, slot(0, -128)), (256, 0));
        assert_eq!(AirfieldSlot::offset(3, 2, 1, slot(0, 128)), (256, 256));
        assert_eq!(AirfieldSlot::offset(3, 2, 2, slot(256, -128)), (512, 0));
        assert_eq!(AirfieldSlot::offset(3, 2, 3, slot(256, 128)), (512, 256));
        assert_eq!(AirfieldSlot::offset(3, 2, 3, None), (0, 256));
    }
}
