//! Surface-relative VTOL movement. Orders survive the vertical phase and
//! occupancy changes only when the corresponding layer can be claimed.
mod descent;
mod wreck;
pub(super) use wreck::Wreck;
pub use wreck::WreckPose;
mod animation;
pub(super) use animation::FlightAction;
mod rotor;
mod station;
mod travel;

use super::{
    Battle, KIND_BASE, KIND_INFANTRY, LocomotorKind, MOBILITY_FLY, MOBILITY_LAND, MoveZone, Order,
};
pub(super) use station::JetHeading;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JumpjetProfile {
    /// Cruise height and vertical step, in leptons.
    pub height: u32,
    pub climb: u32,
    /// Additional drop per step when a crash is enabled for this type.
    pub crash: Option<u32>,
    /// Horizontal cruise speed in leptons per tick, independent of ground Speed.
    pub speed: u16,
    pub acceleration: u16,
    pub turn_rate: u16,
    /// Polling interval of a placed ground sentry's Guard mission.
    pub guard_ticks: u32,
    /// Infantry action stage at which the weapon fires, on land or in flight.
    pub ground_fire_up: u16,
    /// Number of cels in the airborne firing sequence, including windup.
    pub fire_frames: u16,
    /// Cels per direction before a moving suit can restart its hover action.
    pub hover_frames: u16,
    pub balloon_hover: bool,
    pub deploy_to_land: bool,
    /// Authored deployment sequence length and cadence, excluding shadows.
    pub deploy_frames: u16,
    pub deploy_frame_ticks: u16,
    /// Persistent body frame cadence, in whole simulation steps.
    pub walk_rate: u32,
    pub idle_rate: u32,
    pub hover_attack: bool,
}

/// A lethal hit releases occupancy and targeting immediately. This snapshot
/// keeps the remaining descent independent of the deleted unit and render rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfantryFall {
    pub offset: (i16, i16),
    pub yaw32: u16,
    pub moving: bool,
    pub flight_frame: u32,
    /// Explosion at the point of loss, independent of the descending body.
    pub blast_id: u64,
    pub height: u32,
    first: u32,
    stride: u32,
    drift: descent::Drift,
}

impl InfantryFall {
    pub(super) fn intercept_deck(&mut self, levels: u8) -> bool {
        let lift = u32::from(levels) * super::LEVEL_HEIGHT;
        if self.height < lift {
            return false;
        }
        self.height -= lift;
        self.first = self.first.saturating_sub(lift);
        true
    }

    pub fn height_at(self, age: u32) -> u32 {
        if age == 0 {
            return self.height;
        }
        self.first
            .saturating_sub(self.stride.saturating_mul(age - 1))
    }

    pub fn touchdown(self) -> u32 {
        self.first.div_ceil(self.stride).saturating_add(1)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct HoverStation {
    dx: i8,
    dy: i8,
    spot: u8,
    pending: bool,
}

/// A destination can remain active over an unlandable surface. Descent
/// checks and stationary holds have distinct locomotor animation states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LandingVisit {
    Descend,
    Hold,
}

/// A moving infantryman may track a weapon contact before the flight
/// controller can hand over navigation. Losing that contact leaves a
/// queued attack awaiting a replacement until the end of the leg.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FlightContact {
    #[default]
    None,
    Approach(u32),
    Queued(u32),
    Lost,
}

impl FlightContact {
    pub(super) fn target(self) -> Option<u32> {
        match self {
            Self::Approach(id) | Self::Queued(id) => Some(id),
            Self::None | Self::Lost => None,
        }
    }

    pub(super) fn lost(self) -> Self {
        match self {
            Self::Queued(_) | Self::Lost => Self::Lost,
            _ => Self::None,
        }
    }
}

/// Current progress toward a reserved cell. Advance once per simulation
/// step. Rendering samples a copy so drawing cannot advance the craft.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FlightLeg {
    turn: Option<travel::RotorTurn>,
    arrival_yaw: Option<u16>,
    landing: Option<LandingVisit>,
    departure: Option<rotor::Departure>,
    station: station::Approach,
    remaining: u16,
    velocity: u16,
    cruise: u16,
    braking: bool,
    from_spot: u8,
    to_spot: u8,
}

impl FlightLeg {
    fn infantry_in_motion(&self) -> bool {
        u32::from(self.velocity) * 10 > u32::from(self.cruise)
    }

    /// Hovering infantry use the four quarter-cell positions. Spot zero
    /// remains the cell center for transit and other aircraft.
    fn spot(number: u8) -> (i32, i32) {
        match number {
            1 => (-64, -64),
            2 => (64, -64),
            3 => (-64, 64),
            4 => (64, 64),
            _ => (0, 0),
        }
    }

    fn vector(self, dx: i32, dy: i32) -> (i32, i32, i32) {
        let from = Self::spot(self.from_spot);
        let to = Self::spot(self.to_spot);
        let x = dx * 256 + from.0 - to.0;
        let y = dy * 256 + from.1 - to.1;
        (x, y, (x * x + y * y).isqrt().max(1))
    }

    fn advance(&mut self, profile: JumpjetProfile) -> u16 {
        if let Some(departure) = self.departure {
            if self.braking {
                self.brake_rotor(profile);
                self.departure = Some(departure.step());
                return 0;
            }
            self.departure = Some(departure.step());
        }
        if self.to_spot != 0 {
            self.advance_station(profile);
            return 0;
        } else if self.braking {
            let approach = self.cruise.div_ceil(2);
            let slowdown = u32::from(approach) * (u32::from(profile.braking_ticks()) + 1) / 2;
            if self.remaining <= self.cruise {
                self.remaining = 0;
                return 0;
            }
            let minimum = if u32::from(self.remaining) > slowdown {
                approach
            } else {
                1
            };
            self.velocity = self.velocity.saturating_sub(profile.brake()).max(minimum);
        } else {
            self.velocity = self
                .velocity
                .saturating_add(profile.acceleration.max(1))
                .min(self.cruise);
        }
        let residual = self.velocity.saturating_sub(self.remaining);
        self.remaining = self.remaining.saturating_sub(self.velocity);
        residual
    }
}

impl Battle {
    pub(super) fn infantry_fall(&self, ui: usize) -> Option<InfantryFall> {
        let agent = &self.agents[ui];
        let height = agent.motion.air_height;
        if agent.motion.jet == 0 || height == 0 || self.units[ui].kind != KIND_INFANTRY {
            return None;
        }
        let jet = self.jet_profile(ui);
        let drop = jet.crash?;
        // The normal vertical update precedes the crash transition. A unit
        // killed on the way up may still gain height on this first step.
        let first = jet
            .approach_height(height, agent.motion.jet_target_height)
            .saturating_sub(drop);
        // The target is lost at impact. Preserve the actual flight heading
        // even when the living sentry was aiming in a different direction.
        let yaw32 = agent
            .motion
            .jet_leg
            .station_heading()
            .map(|heading| heading.yaw())
            .or_else(|| self.body_yaw32(self.units[ui].id))
            .unwrap_or_default();
        let drift = descent::Drift::new(agent.motion.jet_leg, jet, yaw32);
        let (moving, flight_frame) = self
            .flight_infantry_pose(self.units[ui].id)
            .unwrap_or_default();
        Some(InfantryFall {
            offset: self.jumpjet_samples(ui).map_or((0, 0), |pair| pair[0]),
            yaw32,
            moving,
            flight_frame,
            blast_id: 0,
            height,
            first,
            stride: jet.climb.saturating_add(drop),
            drift,
        })
    }

    /// Each visit schedules the next relative to this one. The order on
    /// entry matters: a target found later this tick waits for another visit.
    pub(super) fn poll_jumpjet_guard(&mut self, ui: usize) {
        let a = &self.agents[ui];
        if a.hunting || a.sleeping || self.tick < a.scan.visit {
            return;
        }
        if a.motion.guard_station.is_some() {
            self.visit_ground_guard(ui);
            return;
        }
        if self.jet_profile(ui).hover_attack
            && let Order::Attack { target } | Order::Guard { target } = a.order
            && self.index_of(target).is_some_and(|i| self.units[i].hp > 0)
            && let Some(station) = self.open_hover_station(ui)
        {
            self.agents[ui].motion.guard_station = Some(station);
            // The locomotor takes the request on its next step. Guard keeps
            // visiting during flight, waking on rearm if a round is pending.
            self.agents[ui].ground_guard = Some(super::targeting::GroundGuard::new(
                self.jet_profile(ui).guard_ticks,
            ));
            self.visit_ground_guard(ui);
            return;
        }
        self.visit_sentry_idle(ui);
        let base = self.jet_profile(ui).guard_ticks;
        let delay = base.saturating_add(self.scenario_rng.range(0..=2)).max(1);
        self.agents[ui].scan.visit = self.tick.saturating_add(delay);
    }

    /// The pilot needs a landing cell even after the player's navigation
    /// target has been cancelled during vertical takeoff.
    pub(super) fn takeoff_stop_destination(&self, ui: usize) -> Option<Order> {
        let agent = &self.agents[ui];
        let unit = self.units[ui];
        let motion = &agent.motion;
        if unit.kind != super::KIND_TANK
            || motion.jet == 0
            || motion.jet_leg.departure.is_none()
            || motion.air_height == 0
            || !matches!(agent.order, Order::Move { .. })
        {
            return None;
        }
        let profile = self.jet_profile(ui);
        if profile.balloon_hover || profile.deploy_to_land || motion.air_height > profile.height / 2
        {
            return None;
        }
        let (dx, dy) = self.open_hover_cell(ui)?;
        Some(Order::Move {
            x: unit.x + i32::from(dx),
            y: unit.y + i32::from(dy),
        })
    }

    fn open_hover_cell(&self, ui: usize) -> Option<(i8, i8)> {
        let unit = self.units[ui];
        self.hover_neighbor((unit.x, unit.y), unit.kind == KIND_INFANTRY)
    }

    fn hover_neighbor(&self, origin: (i32, i32), infantry: bool) -> Option<(i8, i8)> {
        // Enumerate top and bottom edges column by column, then the sides.
        // The frame selects among legal cells. Only the subcell draws from
        // the simulation stream, once, when the destination is assigned.
        const RING: [(i8, i8); 8] = [
            (-1, -1),
            (-1, 1),
            (0, -1),
            (0, 1),
            (1, -1),
            (1, 1),
            (-1, 0),
            (1, 0),
        ];
        let mut open = [(0, 0); RING.len()];
        let mut count = 0;
        for (dx, dy) in RING {
            let x = origin.0 + i32::from(dx);
            let y = origin.1 + i32::from(dy);
            if self.player_dest_playable(x, y)
                && self.spawn_cell_open_ready(x, y, MOBILITY_FLY)
                && (!infantry
                    || self
                        .occ_subs
                        .sub_slots(x, y)
                        .is_none_or(|s| (2..=4).any(|spot| s.is_free(spot))))
            {
                open[count] = (dx, dy);
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        Some(open[self.tick.saturating_sub(1) as usize % count])
    }

    fn open_hover_station(&mut self, ui: usize) -> Option<HoverStation> {
        let (dx, dy) = self.open_hover_cell(ui)?;
        let unit = self.units[ui];
        let spot = self.hover_spot(unit.x + i32::from(dx), unit.y + i32::from(dy))?;
        Some(HoverStation {
            dx,
            dy,
            spot,
            pending: true,
        })
    }

    pub(super) fn hover_spot(&mut self, x: i32, y: i32) -> Option<u8> {
        let occupied = self.occ_subs.sub_slots(x, y);
        let start = self.scenario_rng.range(0..=3) as u8;
        (0..4)
            .map(|n| (start + n) % 4 + 1)
            .find(|&n| n >= 2 && occupied.is_none_or(|s| s.is_free(n)))
    }

    fn hover_cell_at(&self, ui: usize, (ox, oy): (i16, i16)) -> (i32, i32) {
        let unit = self.units[ui];
        (
            unit.x + (i32::from(ox) + 128).div_euclid(256),
            unit.y + (i32::from(oy) + 128).div_euclid(256),
        )
    }

    /// Stopping a hovering sentry selects a position in its physical cell.
    /// The next mission keeps the existing visit deadline. A repeated hit can
    /// pick the same spot, in which case the approach keeps its momentum.
    pub(super) fn answer_hover_fire(&mut self, ui: usize, attacker: u32) {
        let unit = self.units[ui];
        let a = &self.agents[ui];
        // A human's current target has priority. A campaign defender may
        // renew its existing engagement when that same enemy hits it.
        if !self.campaign
            || unit.side != super::SIDE_ENEMY
            || unit.kind != KIND_INFANTRY
            || a.motion.jet == 0
            || a.mobility != MOBILITY_FLY
            || a.ground_guard.is_none()
            || a.sleeping
            || a.hunting
            || !matches!(a.order, Order::Guard { target } | Order::Attack { target } if target == attacker)
            || !self.jet_profile(ui).hover_attack
        {
            return;
        }
        let (ox, oy) = self.jumpjet_samples(ui).map_or((0, 0), |v| v[0]);
        let (x, y) = self.hover_cell_at(ui, (ox, oy));
        let (dx, dy) = (x - unit.x, y - unit.y);
        let Some(cell) = self.cell_index(x, y) else {
            return;
        };
        let mark = ui as u32 + 1;
        let occupied = self.layer_mark(cell, MOBILITY_FLY);
        if occupied != 0 && occupied != mark {
            return;
        }
        let Some(spot) = self.hover_spot(x, y) else {
            return;
        };
        if (x, y) != (unit.x, unit.y)
            && let Some(old) = self.cell_index(unit.x, unit.y)
        {
            self.occ_vacate_ground(old, MOBILITY_FLY, mark);
            self.set_layer_mark(cell, MOBILITY_FLY, mark);
            self.units[ui].x = x;
            self.units[ui].y = y;
        }
        let profile = self.jet_profile(ui);
        let offset = (
            (i32::from(ox) - dx * 256) as i16,
            (i32::from(oy) - dy * 256) as i16,
        );
        let a = &mut self.agents[ui];
        a.order = Order::Attack { target: attacker };
        a.motion.guard_station = None;
        a.motion.parked_guard = false;
        if a.motion.jet_leg.redirect_station(offset, spot, profile) {
            a.move_cooldown = 2;
            a.motion.stride = 2;
        }
    }

    /// A scatter order is admitted after the movement pass. Reserve its
    /// subcell now, leaving the first climb to the next locomotor visit.
    pub(super) fn begin_scatter_flight(&mut self, ui: usize) {
        let profile = self.jet_profile(ui);
        if self.prepare_hover_move(ui, profile) {
            self.agents[ui].motion.parked_guard = false;
            self.agents[ui].motion.guard_station = None;
        }
    }

    pub(super) fn jumpjet_station(&mut self, ui: usize) -> Option<(i32, i32)> {
        let a = &self.agents[ui];
        if a.body.is_some_and(|b| b.scripted && b.turning) {
            return None;
        }
        let HoverStation { dx, dy, .. } = a.motion.guard_station?;
        let x = self.units[ui].x + i32::from(dx);
        let y = self.units[ui].y + i32::from(dy);
        if matches!(a.order, Order::Attack { .. } | Order::Guard { .. })
            && self.spawn_cell_open_ready(x, y, MOBILITY_FLY)
        {
            return Some((x, y));
        }
        self.agents[ui].motion.parked_guard = false;
        self.agents[ui].motion.guard_station = None;
        None
    }

    pub fn configure_jumpjet(&mut self, id: u32, profile: JumpjetProfile) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.hp <= 0 || unit.kind == KIND_BASE || profile.height == 0 || profile.climb == 0 {
            return false;
        }
        let index = self
            .jumpjet_profiles
            .iter()
            .position(|p| *p == profile)
            .unwrap_or_else(|| {
                self.jumpjet_profiles.push(profile);
                self.jumpjet_profiles.len() - 1
            });
        let motion = &mut self.agents[ui].motion;
        motion.kind = LocomotorKind::Jumpjet as u8;
        if motion.jet == 0 {
            motion.jet_target_height = profile.height;
        }
        motion.jet = index as u32 + 1;
        // Rebinding a live flyer (e.g. changed weapons) must not restart takeoff.
        if motion.air_height > 0 {
            return true;
        }
        if self.agents[ui].mobility == MOBILITY_FLY {
            if !self.land_jumpjet(ui) {
                self.agents[ui].motion.zone = MoveZone::Air as u8;
                self.agents[ui].motion.air_height = profile.height;
                if unit.kind == KIND_INFANTRY {
                    self.infantry_release_at(id, unit.x, unit.y);
                }
            }
        } else {
            self.agents[ui].motion.zone = MoveZone::Ground as u8;
        }
        true
    }

    pub(super) fn jet_profile(&self, ui: usize) -> JumpjetProfile {
        self.jumpjet_profiles[self.agents[ui].motion.jet as usize - 1]
    }

    /// A navigation order can clear on the last horizontal stride. A landing
    /// vehicle still owns that move until occupancy transfers to the ground.
    pub fn script_move_settled(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            let a = &self.agents[i];
            if a.order != Order::Idle || self.hover_crossing(i) {
                return false;
            }
            if a.motion.jet == 0 {
                return true;
            }
            let profile = self.jet_profile(i);
            profile.balloon_hover
                || profile.deploy_to_land
                || (a.mobility != MOBILITY_FLY && a.motion.air_height == 0 && a.move_cooldown == 0)
        })
    }

    pub(super) fn infantry_flight_leg(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.motion.jet != 0
            && self.units[i].kind == KIND_INFANTRY
            && a.motion.jet_leg.turn.is_some()
            && !a.path_outside
            && a.body.is_some_and(|body| !body.scripted)
            && self.jet_profile(i).balloon_hover
    }

    /// On the final approach the gun can act independently of navigation.
    /// A blocked leg or a slow climb short of the destination is still transit.
    pub(super) fn arrival_fire_target(&self, i: usize) -> Option<u32> {
        let a = &self.agents[i];
        let target = a.scan.flight.target()?;
        let Order::Move { x, y } = a.order else {
            return None;
        };
        let unit = self.units[i];
        ((unit.x, unit.y) == (x, y)
            && self.infantry_flight_leg(i)
            && !a.motion.jet_leg.infantry_in_motion())
        .then_some(target)
    }

    pub(super) fn jumpjet_in_motion(&self, i: usize) -> bool {
        let a = &self.agents[i];
        let m = &a.motion;
        let leg = &m.jet_leg;
        // The navigation visit can precede lift-off. A settled hover keeps
        // its bearing and offset, neither of which implies continued thrust.
        if m.air_height == 0 {
            return leg.departure.is_some() || leg.turn.is_some();
        }
        m.air_height != m.jet_target_height
            || a.move_cooldown != 0
            || (leg.turn.is_some() && leg.velocity != 0)
    }

    /// Body counter and optional (deployment direction, age) share one lookup.
    pub fn rotor_pose(&self, id: u32) -> Option<(u32, Option<(bool, u32)>)> {
        let i = self.index_of(id)?;
        let unit = self.units[i];
        let motion = &self.agents[i].motion;
        if unit.hp <= 0
            || unit.kind != super::KIND_TANK
            || motion.jet == 0
            || self.jet_profile(i).balloon_hover
        {
            return None;
        }
        Some((motion.rotor_frame, self.vehicle_stance(i)))
    }

    pub(super) fn advance_rotor_frame(&mut self, i: usize, previous_height: u32) {
        let profile = self.jet_profile(i);
        if self.units[i].kind == KIND_INFANTRY {
            self.advance_infantry_action(i, profile);
            return;
        }
        if self.units[i].kind != super::KIND_TANK || profile.balloon_hover {
            return;
        }
        let agent = &self.agents[i];
        let m = &agent.motion;
        // Both accepting the first flight leg and completing a descent are
        // movement visits, even with the grounded model at zero height.
        let moving = match m.jet_leg.landing {
            Some(visit) => visit == LandingVisit::Descend,
            None => {
                m.jet_leg.departure.is_some()
                    || m.air_height != previous_height
                    || agent.move_cooldown != 0
                    || (m.air_height != 0 && matches!(agent.order, Order::Move { .. }))
            }
        };
        let walking = moving
            || (profile.hover_attack
                && !self.is_braced(i)
                && matches!(agent.order, Order::Attack { .. } | Order::Guard { .. }));
        let step = self.tick.saturating_sub(1);
        if (walking && step.is_multiple_of(profile.walk_rate.max(1)))
            || (!moving && profile.idle_rate != 0 && step.is_multiple_of(profile.idle_rate))
            || (m.air_height != 0 && profile.deploy_to_land)
        {
            self.agents[i].motion.rotor_frame = m.rotor_frame.wrapping_add(1);
        }
    }

    /// Seed one map-placed flight infantryman's anchor before its first order.
    /// Map values 0 and 1 both start at the center. Hover destinations
    /// use the three playable quarter-cell positions.
    pub fn seed_jumpjet_spot(&mut self, id: u32, raw: u8) -> bool {
        if !self.campaign || self.tick != 0 || raw > 4 {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.hp <= 0 || unit.kind != KIND_INFANTRY || self.agents[ui].motion.jet == 0 {
            return false;
        }
        let requested = if raw <= 1 { 0 } else { raw };
        let spot = if self.agents[ui].mobility == MOBILITY_FLY {
            // A start over blocked ground must not reserve a surface slot.
            requested
        } else {
            self.infantry_release_at(id, unit.x, unit.y);
            let Some(slot) = self.infantry_claim_at(id, unit.x, unit.y, Some(requested)) else {
                return false;
            };
            slot
        };
        // The first horizontal stride departs from the existing leg endpoint.
        self.agents[ui].motion.jet_leg.to_spot = spot;
        if let Some(body) = self.agents[ui].body {
            let raw = super::turret::DriveTurn::heading(body.yaw32);
            self.agents[ui]
                .motion
                .jet_leg
                .station
                .face_from_rest(raw, 0, 0);
        }
        true
    }

    /// Keep authored sentries on their initial surface until the first order
    /// or engagement. After takeoff BalloonHover keeps them aloft.
    pub fn scenario_jumpjet_guard(&mut self, id: u32) {
        if !self.campaign || self.tick != 0 {
            return;
        }
        let Some(ui) = self.index_of(id) else { return };
        let unit = self.units[ui];
        if unit.hp <= 0
            || !matches!(unit.side, super::SIDE_PLAYER | super::SIDE_ENEMY)
            || self.agents[ui].motion.jet == 0
            || self.agents[ui].sleeping
        {
            return;
        }
        if unit.side == super::SIDE_PLAYER {
            self.guard(&[id]);
        }
        self.agents[ui].motion.parked_guard =
            unit.kind == KIND_INFANTRY && self.agents[ui].mobility != MOBILITY_FLY;
        // Grounded vehicles use the vehicle mission clock, independent of
        // whether the locomotor can land again after its first departure.
        let profile = self.jet_profile(ui);
        if unit.kind == super::KIND_TANK {
            // A map guard may be parked over water or another object.
            // Preserve its separate reservation without displacing that
            // occupant. Reinforcements do not go through scenario setup.
            if !profile.balloon_hover
                && self.agents[ui].mobility == MOBILITY_FLY
                && !self.loco_can_land(ui)
            {
                let m = &mut self.agents[ui].motion;
                m.zone = MoveZone::Ground as u8;
                m.air_height = 0;
            }
            self.scenario_ground_guard(id, profile.guard_ticks);
        }
    }

    pub(super) fn deploys_to_land(&self, ui: usize) -> bool {
        self.agents[ui].motion.jet != 0 && self.jet_profile(ui).deploy_to_land
    }

    /// Animation stage for a live infantry attack, including its release
    /// step. The renderer can sample repeatedly without advancing combat.
    pub fn infantry_fire_stage(&self, id: u32) -> Option<u16> {
        self.infantry_windup_at(self.index_of(id)?)
            .map(|(stage, _, _)| stage)
    }

    fn infantry_windup_at(&self, ui: usize) -> Option<(u16, u8, bool)> {
        let a = &self.agents[ui];
        if a.scan.firing_at_id == 0
            || a.scan.fire_at < self.tick
            || self.units[ui].hp <= 0
            || self.units[ui].kind != KIND_INFANTRY
        {
            return None;
        }
        let prone =
            a.motion.posture.prone && a.scan.discharge_slot.is_some() && !self.is_braced(ui);
        let (slot, delay) = if a.motion.jet != 0 {
            (0, self.jet_profile(ui).ground_fire_up)
        } else if let Some(slot) = a.scan.discharge_slot {
            (
                self.stance_weapon_source(ui, slot),
                u16::try_from(
                    a.ballistics[usize::from(slot)].infantry_discharge[usize::from(prone)],
                )
                .ok()?,
            )
        } else {
            let ti = self.index_of(a.scan.firing_at_id)?;
            let (slot, _) = self.select_engage_weapon(ui, ti)?;
            (slot, a.ballistics[usize::from(slot)].contact_fire_up)
        };
        Some((
            delay.saturating_sub((a.scan.fire_at - self.tick) as u16),
            slot,
            prone,
        ))
    }

    /// Reached only after the usual range, aim and target tests. The caller
    /// removes last tick's request first, so a failed test cancels the action.
    pub(super) fn flight_infantry_ready(
        &mut self,
        ui: usize,
        target: u32,
        prior: (u32, u32),
    ) -> bool {
        let a = &self.agents[ui];
        if a.motion.jet_leg.infantry_in_motion() {
            return false;
        }
        let delay = self.jet_profile(ui).ground_fire_up;
        let ready = self.infantry_release_ready(ui, target, prior, delay);
        if ready && self.agents[ui].motion.air_height > 0 {
            self.release_infantry_action(ui);
        }
        ready
    }

    fn land_jumpjet(&mut self, ui: usize) -> bool {
        let unit = self.units[ui];
        if !self.loco_can_land(ui) || !self.set_mobility(unit.id, MOBILITY_LAND) {
            return false;
        }
        self.agents[ui].motion.zone = MoveZone::Ground as u8;
        self.agents[ui].motion.jet_leg.departure = None;
        self.agents[ui].motion.jet_leg.landing = None;
        self.finish_deploy_landing(ui);
        if unit.kind == KIND_INFANTRY {
            let _ = self.infantry_claim_at(unit.id, unit.x, unit.y, None);
        }
        self.pickup_on_landing(ui);
        true
    }

    /// The cell stamp belongs to the first ground occupant. An apron can
    /// have a second owner underneath a departing vehicle.
    fn flight_roof_at(&self, cell: usize) -> u32 {
        if self.structures.is_empty() {
            return 0;
        }
        let mark = self.layer_mark(cell, MOBILITY_LAND);
        let roof = |index: u32| {
            let building = self.units.get(index.checked_sub(1)? as usize)?;
            if building.kind != KIND_BASE || building.hp <= 0 {
                return None;
            }
            Some(u32::from(self.footprint(building.id)?.roof_levels) * super::LEVEL_HEIGHT)
        };
        roof(mark)
            .or_else(|| self.occ_covered.get(&cell).copied().and_then(roof))
            .or_else(|| {
                let &owner = self.apron_cells.get(&cell)?;
                let building = self.units.get(self.index_of(owner)?)?;
                (building.hp > 0)
                    .then_some(u32::from(self.footprint(owner)?.roof_levels) * super::LEVEL_HEIGHT)
            })
            .unwrap_or(0)
    }

    fn flight_surface(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let cell = self.cell_index(x, y)?;
        let (ground, deck) = match self.terrain_grid().and_then(|grid| grid.cells().get(cell)) {
            Some(tile) => (
                tile.surface_z(false, 0, 0),
                tile.surface_z(tile.has_bridge(), 0, 0),
            ),
            None => {
                let level = self.ground_levels.get(cell).copied().unwrap_or(0);
                let floor = i32::from(level) * super::LEVEL_HEIGHT as i32;
                (floor, floor)
            }
        };
        Some((ground, deck + self.flight_roof_at(cell) as i32))
    }

    /// Flight is measured above the physical cell. Sample the leading edge
    /// on the course of travel, independent of where the weapon is aiming.
    /// Climb for the higher obstacle and ease down across a receding edge.
    fn flight_obstacle(&self, ui: usize, steering: bool) -> i32 {
        let u = self.units[ui];
        let leg = &self.agents[ui].motion.jet_leg;
        let (x, y) = if leg.turn.is_none() && leg.remaining != 0 {
            self.hover_cell_at(ui, self.jumpjet_samples(ui).map_or((0, 0), |s| s[0]))
        } else {
            (u.x, u.y)
        };
        let Some((floor, top)) = self.flight_surface(x, y) else {
            return 0;
        };
        let Some(turn) = leg.turn.filter(|_| steering) else {
            return top - floor;
        };
        let heading = leg.station_heading().unwrap_or(turn.heading);
        let octant = usize::from(heading.raw().wrapping_add(4096) >> 13);
        let (dx, dy) = super::infantry_scatter::scatter_delta(octant, 0);
        let Some((_, ahead)) = self.flight_surface(x + dx, y + dy) else {
            return top - floor;
        };
        ahead.max((top + ahead) / 2) - floor
    }

    pub(super) fn advance_jumpjet(&mut self, ui: usize) -> bool {
        let profile = self.jet_profile(ui);
        let unit = self.units[ui];
        // Reissuing the current destination completes that command without
        // restarting the landing controller or losing the last bearing.
        if self.agents[ui].motion.jet_leg.landing.is_some()
            && matches!(self.agents[ui].order, Order::Move { x, y } if (x, y) == (unit.x, unit.y))
        {
            self.agents[ui].order = Order::Idle;
        }
        if let Some(yaw) = self.agents[ui].motion.jet_leg.arrival_yaw.take()
            && self.agents[ui].order == Order::Idle
            && !self.agents[ui].body.is_some_and(|body| body.scripted)
        {
            self.set_rolling_heading(ui, yaw);
        }
        if let Some(visit) = self.agents[ui].motion.jet_leg.landing {
            if self.agents[ui].order == Order::Idle && self.cell_is_water(unit.x, unit.y) {
                // A refused descent returns to a hover without releasing
                // the navigation target. Holding retries the landing.
                let m = &mut self.agents[ui].motion;
                m.jet_leg.landing = Some(match visit {
                    LandingVisit::Descend => LandingVisit::Hold,
                    LandingVisit::Hold => LandingVisit::Descend,
                });
                m.jet_target_height = profile.height;
                m.air_height = profile.approach_height(m.air_height, profile.height);
                return true;
            }
            self.agents[ui].motion.jet_leg.landing = None;
        }
        if profile.deploy_to_land && self.changing_deployment(ui) {
            return true;
        }
        if profile.deploy_to_land
            && self.just_packed(ui)
            && self.agents[ui].order == Order::Idle
            && let Some((dx, dy)) = self.open_hover_cell(ui)
        {
            // Releasing a packed rotorcraft gives it a nearby hover cell.
            // Preserve any explicit destination already supplied by the player.
            self.agents[ui].order = Order::Move {
                x: unit.x + i32::from(dx),
                y: unit.y + i32::from(dy),
            };
        }
        if self.landing_for_deploy(ui)
            && (!self.loco_can_land(ui)
                || matches!(
                    self.agents[ui].order,
                    Order::Move { .. } | Order::Attack { .. }
                ))
        {
            self.cancel_deploy_landing(ui);
        }
        let agent = &self.agents[ui];
        let height = agent.motion.air_height;
        // A cell is reserved at stride start. During the last stride the
        // order can already be idle, but touchdown must wait for arrival.
        let moving = agent.move_cooldown != 0 || matches!(agent.order, Order::Move { .. });
        let attacking = matches!(agent.order, Order::Attack { .. } | Order::Guard { .. });
        let rotor = unit.kind == super::KIND_TANK
            && !profile.balloon_hover
            && (!agent.hunting || self.rotor_hunt_ticks.is_some());
        if !moving && height == 0 {
            if !attacking
                && (agent.sleeping
                    || agent.motion.parked_guard
                    || (profile.balloon_hover && agent.ground_guard.is_some() && !agent.hunting)
                    || (rotor && profile.deploy_to_land))
            {
                self.agents[ui].motion.jet_leg.departure = None;
                return true;
            }
            // A placed sentry can shoot on the ground. Its Guard mission
            // checks for takeoff on its own cadence, independently of ROF.
            // Direct orders clear parked_guard and never wait for this poll.
            if agent.motion.parked_guard && !agent.hunting {
                let Some(station) = self.agents[ui].motion.guard_station.as_mut() else {
                    return true;
                };
                if core::mem::take(&mut station.pending) {
                    return true;
                }
            }
        }
        let agent = &self.agents[ui];
        let deployed =
            profile.deploy_to_land && (self.is_braced(ui) || self.landing_for_deploy(ui));
        let stay_up = !deployed
            && (moving
                || profile.balloon_hover
                || profile.deploy_to_land
                || (attacking
                    && (profile.hover_attack || matches!(agent.order, Order::Attack { .. }))));
        if !moving && !attacking {
            self.agents[ui].motion.pace = 0;
            self.agents[ui].motion.carry = 0;
        }
        let starting = self.agents[ui].motion.jet_leg.turn.is_none();
        let hover_move = unit.kind == KIND_INFANTRY && self.prepare_hover_move(ui, profile);
        if self.agents[ui].mobility != MOBILITY_FLY
            || (rotor && height == 0 && self.agents[ui].motion.zone == MoveZone::Ground as u8)
        {
            if !stay_up {
                self.agents[ui].motion.jet_leg.departure = None;
                return true;
            }
            if hover_move && starting {
                // Navigation takes ownership before the first vertical step.
                return true;
            }
            if rotor && self.agents[ui].motion.jet_leg.departure.is_none() {
                // A new navigation request owns this visit. Do not vacate
                // the ground layer or climb until the next movement step.
                if self.agents[ui].mobility != MOBILITY_FLY
                    && !self.spawn_cell_open(unit.x, unit.y, MOBILITY_FLY)
                {
                    return false;
                }
                self.agents[ui].motion.jet_leg.departure = Some(rotor::Departure::new(profile));
                return true;
            }
            if !self.set_mobility(unit.id, MOBILITY_FLY) {
                return false;
            }
            if unit.kind == KIND_INFANTRY {
                self.infantry_release_at(unit.id, unit.x, unit.y);
            }
            self.agents[ui].motion.zone = MoveZone::Air as u8;
            let _ = self.set_loco_bridge(unit.id, false);
        }
        // A helicopter can turn as it climbs. Waiting for clearance before
        // starting a hull turn would add an entire pivot to each takeoff.
        let steering = hover_move || self.prepare_rotor_turn(ui, profile);
        let prior = self.agents[ui].motion.jet_leg;
        let mut level_off = false;
        if steering && let Some(departure) = prior.departure {
            let a = &mut self.agents[ui];
            let at_hover_cell = unit.kind == super::KIND_TANK
                && matches!(a.order, Order::Move { x, y } if (x, y) == (unit.x, unit.y));
            let (next, hold) = if at_hover_cell {
                departure.enter_hover_cell()
            } else if height == 0 {
                // The first vertical step uses the initial demand. Consume
                // elapsed visits before evaluating subsequent approaches.
                (departure, false)
            } else {
                (departure.step(), false)
            };
            a.motion.jet_leg.departure = Some(next);
            level_off = hold;
        }
        if !steering {
            let a = &mut self.agents[ui];
            if unit.kind == KIND_INFANTRY && profile.speed == 0 {
                if height == 0
                    && let Some(station) = a.motion.guard_station
                {
                    let (x, y, _) = FlightLeg {
                        from_spot: prior.to_spot,
                        to_spot: station.spot,
                        ..Default::default()
                    }
                    .vector(-i32::from(station.dx), -i32::from(station.dy));
                    a.motion
                        .jet_leg
                        .station
                        .face_from_rest(prior.station.raw_heading(), -x, -y);
                } else if height > profile.height / 4 {
                    a.motion.jet_leg.station.turn_at_rest(profile.turn_rate);
                }
            } else if unit.kind == KIND_INFANTRY
                && prior.to_spot != 0
                && prior.remaining > 0
                && height <= profile.height / 2
            {
                // A hit can request a new subcell during ascent. Keep the
                // reservation until there is clearance to start translation.
                a.move_cooldown = 2;
            } else if a.move_cooldown != 0
                || (unit.kind == KIND_INFANTRY && a.motion.jet_leg.remaining > 0)
            {
                // The cooldown expires before motion. Retain the speed of
                // this final step for the attack check, even on a snap.
                a.motion.jet_leg.advance(profile);
                if a.motion.jet_leg.to_spot != 0 {
                    a.move_cooldown = if a.motion.jet_leg.remaining == 0 {
                        0
                    } else {
                        2
                    };
                }
            } else if unit.kind == KIND_INFANTRY {
                a.motion.jet_leg.velocity = 0;
            } else if let Some(departure) = prior.departure {
                a.motion.jet_leg.departure = Some(departure.step());
            }
        }
        if !steering && height <= profile.height / 2 {
            let goal = match self.agents[ui].order {
                Order::Move { x, y } => Some((x, y)),
                Order::Attack { target } => self
                    .index_of(target)
                    .map(|ti| (self.units[ti].x, self.units[ti].y)),
                _ => None,
            };
            if let Some((x, y)) = goal
                && (x, y) != (unit.x, unit.y)
                && let Some(body) = self.agents[ui].body.as_mut()
                && !(body.scripted && body.turning)
            {
                body.desired_yaw32 = super::turret::yaw32_from_delta(x - unit.x, y - unit.y);
                body.turning = body.desired_yaw32 != body.yaw32;
            }
        }
        let cooldown = self.agents[ui].move_cooldown;
        let approach = cooldown != 0
            && matches!(self.agents[ui].order, Order::Idle)
            && !profile.balloon_hover
            && !profile.deploy_to_land
            && self.loco_can_land(ui);
        let descend = !stay_up && cooldown == 0 && self.loco_can_land(ui);
        if descend && height <= profile.climb {
            let landed = self.land_jumpjet(ui);
            // Binding a placed unit also claims a ground cell. Only a real
            // descent can generate a new arrival at an unchanged map cell.
            if landed && height > 0 {
                self.record_campaign_event(super::CampaignEvent::Touchdown {
                    id: unit.id,
                    x: unit.x,
                    y: unit.y,
                });
            }
            return landed;
        }
        let target = if descend {
            0
        } else if level_off {
            height
        } else if steering {
            self.rotor_target_height(ui, profile)
        } else if approach && prior.departure.is_some() {
            prior.rotor_demand(profile).1
        } else if approach {
            // Level off above the landing cell until the last braking steps.
            if cooldown < profile.braking_ticks() {
                1
            } else {
                profile.height - profile.height / 4
            }
        } else {
            profile.height
        };
        // A grounded hovering vehicle starts the ascent mission on its
        // first visit. Vertical thrust begins on the following visit.
        if steering
            && starting
            && profile.balloon_hover
            && height == 0
            && unit.kind == super::KIND_TANK
        {
            return true;
        }
        // Once the landing column is reached the surface below the craft
        // governs descent. A building past the destination is not on its route.
        let landing_column = !profile.balloon_hover
            && !profile.deploy_to_land
            && matches!(self.agents[ui].order, Order::Move { x, y } if (x, y) == (unit.x, unit.y))
            && self.loco_can_land(ui);
        let obstacle = if descend || level_off || landing_column {
            0
        } else {
            self.flight_obstacle(ui, steering)
        };
        let m = &mut self.agents[ui].motion;
        if let Some(turn) = &mut m.jet_leg.turn {
            // The previous clearance controls translation. Do not carry
            // horizontal momentum through the vertical leg of a climb.
            turn.hold = obstacle > 0 && height < (obstacle as u32).saturating_add(target / 2);
            if turn.hold {
                m.jet_leg.velocity = 0;
                m.pace = 0;
            }
        }
        let target = target.saturating_add_signed(obstacle);
        m.jet_target_height = target;
        m.air_height = profile.approach_height(height, target);
        true
    }

    pub(super) fn jumpjet_can_travel(&self, ui: usize) -> bool {
        let profile = self.jet_profile(ui);
        self.agents[ui].mobility == MOBILITY_FLY
            && !(profile.deploy_to_land && self.changing_deployment(ui))
            && profile.speed != 0
            && self.agents[ui]
                .motion
                .air_height
                .saturating_sub(self.flight_obstacle(ui, false).max(0) as u32)
                > profile.height / 2
    }

    pub(super) fn jumpjet_samples(&self, ui: usize) -> Option<[(i16, i16); 2]> {
        let a = &self.agents[ui];
        let m = &a.motion;
        if let Some(turn) = m.jet_leg.turn {
            return Some(turn.samples());
        }
        let (tx, ty) = FlightLeg::spot(m.jet_leg.to_spot);
        if a.move_cooldown == 0 || m.jet_leg.remaining == 0 {
            return (m.jet_leg.to_spot != 0).then_some([(tx as i16, ty as i16); 2]);
        }
        if m.jet_leg.to_spot != 0 {
            let mut next = m.jet_leg;
            next.advance_station(self.jet_profile(ui));
            return Some([
                m.jet_leg.station.sample(tx, ty),
                next.station.sample(tx, ty),
            ]);
        }
        let (dx, dy) = (
            i32::from(m.from_x) - self.units[ui].x,
            i32::from(m.from_y) - self.units[ui].y,
        );
        if dx.abs().max(dy.abs()) != 1 {
            return None;
        }
        let (dx, dy, distance) = m.jet_leg.vector(dx, dy);
        let offset = |remaining| {
            let remaining = i32::from(remaining);
            (
                (tx + dx * remaining / distance) as i16,
                (ty + dy * remaining / distance) as i16,
            )
        };
        let mut next = m.jet_leg;
        next.advance(self.jet_profile(ui));
        Some([offset(m.jet_leg.remaining), offset(next.remaining)])
    }

    /// Cells are reserved at the start of a stride. Firing at that cell
    /// boundary would let a moving aircraft shoot an entire stride early.
    /// Return squared distance to the target centre and the foundation
    /// allowance for direct fire. Only the range check flattens high flight.
    pub(super) fn jet_range(&self, ui: usize, ti: usize) -> (u64, u64) {
        let high = self.air_target(ui);
        let position = |i: usize| {
            let ([x, y, floor], _) = self.surface_position_at(i);
            let z = if high {
                0
            } else {
                i64::from(floor) + i64::from(self.agents[i].motion.air_height)
            };
            (i64::from(x), i64::from(y), z)
        };
        let (x, y, z) = position(ui);
        let (mut tx, mut ty, tz) = position(ti);
        let mut allowance = 0;
        if self.units[ti].kind == KIND_BASE {
            let (w, h) = self
                .footprint(self.units[ti].id)
                .map_or((1, 1), |f| (f.w, f.h));
            tx += (i64::from(w) - 1) * 128;
            ty += (i64::from(h) - 1) * 128;
            allowance = (w as u64 + h as u64) * 64;
        }
        let squared = x
            .abs_diff(tx)
            .saturating_pow(2)
            .saturating_add(y.abs_diff(ty).saturating_pow(2))
            .saturating_add(z.abs_diff(tz).saturating_pow(2));
        (super::range_square(squared), allowance)
    }

    /// Keep moving into range while braking after a running attack. Do not
    /// advance stationary guards or push an attacker inside minimum range.
    pub(super) fn jumpjet_coasts(&self, ui: usize, ti: usize, distance: i32) -> bool {
        let a = &self.agents[ui];
        if a.motion.jet == 0
            || a.motion.pace == 0
            || distance <= 1
            || (a.cooldown == 0 && a.motion.jet_leg.departure.is_none())
        {
            return false;
        }
        let pace = u32::from(a.motion.pace);
        let profile = self.jet_profile(ui);
        let brake = if a.motion.jet_leg.departure.is_some() {
            (u32::from(profile.acceleration) * 3).div_ceil(2).max(1)
        } else {
            u32::from(profile.brake())
        };
        let stop_distance = pace * pace.div_ceil(brake) / 2;
        stop_distance >= 128
            && !super::weapon_below_minimum(self.selected_ballistics_minimum(ui, ti), distance - 1)
    }

    pub(super) fn jumpjet_stride(&mut self, ui: usize, distance: u32, coasting: bool) -> u16 {
        let profile = self.jet_profile(ui);
        let speed = profile.speed.max(1);
        let speed = self.veteran_speed_at(ui).apply_u16(speed).max(1);
        let landing = !profile.balloon_hover
            && !profile.deploy_to_land
            && matches!(self.agents[ui].order, Order::Move { x, y }
                if (x, y) == (self.units[ui].x, self.units[ui].y))
            && self.loco_can_land(ui);
        let motion = &mut self.agents[ui].motion;
        let mut leg = FlightLeg {
            turn: None,
            arrival_yaw: None,
            landing: None,
            departure: motion.jet_leg.departure,
            station: Default::default(),
            remaining: 0,
            velocity: motion.pace,
            cruise: speed,
            braking: (landing || coasting) && motion.pace > 0,
            from_spot: motion.jet_leg.to_spot,
            to_spot: if motion.parked_guard {
                motion.parked_guard = false;
                motion
                    .guard_station
                    .take()
                    .map_or(0, |station| station.spot)
            } else {
                0
            },
        };
        let distance = if leg.from_spot != 0 || leg.to_spot != 0 {
            let dx = i32::from(motion.from_x) - self.units[ui].x;
            let dy = i32::from(motion.from_y) - self.units[ui].y;
            let (x, y, distance) = leg.vector(dx, dy);
            if leg.to_spot != 0 {
                leg.station = station::Approach::new(x, y, motion.air_height, profile);
            }
            distance as u32
        } else {
            distance
        };
        leg.remaining = (distance as u16).saturating_sub(motion.carry);
        if leg.departure.is_some() && leg.velocity == 0 && motion.carry == 0 {
            // Reaching horizontal clearance both starts the first leg and
            // applies its first acceleration. No extra stationary sample.
            leg.velocity = profile.acceleration.max(1).min(speed).min(leg.remaining);
            leg.remaining -= leg.velocity;
        }
        motion.jet_leg = leg;
        if leg.to_spot != 0 {
            // Keep the reservation until translation reports arrival. A
            // turn, climb or change to braking can change the time left.
            motion.carry = 0;
            motion.pace = 0;
            motion.stride = 2;
            return motion.stride;
        }
        // Predict the duration with the same integral as the live samples.
        // Once at cruise the rest of the leg is a single division.
        let mut residual = motion.carry.saturating_sub(distance as u16);
        let mut ticks = 0;
        while leg.remaining != 0 {
            if !leg.braking && leg.velocity == speed {
                let cruise = leg.remaining.div_ceil(speed);
                residual = cruise * speed - leg.remaining;
                ticks += cruise;
                break;
            }
            residual = leg.advance(profile);
            ticks += 1;
        }
        let stopped = leg.braking;
        motion.carry = if stopped { 0 } else { residual };
        motion.pace = if stopped { 0 } else { leg.velocity };
        motion.stride = ticks.max(1);
        motion.stride
    }
}

impl JumpjetProfile {
    fn approach_height(self, height: u32, target: u32) -> u32 {
        if height < target {
            height.saturating_add(self.climb).min(target)
        } else {
            height.saturating_sub(self.climb).max(target)
        }
    }

    fn brake(self) -> u16 {
        self.speed.div_ceil(10).max(1)
    }

    fn braking_ticks(self) -> u16 {
        self.speed.div_ceil(2).div_ceil(self.brake())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_AIR, Unit, UnitSpec};
    use alloc::vec;

    pub(super) fn craft() -> JumpjetProfile {
        JumpjetProfile {
            height: 500,
            climb: 10,
            crash: None,
            speed: 30,
            acceleration: 2,
            turn_rate: 4,
            guard_ticks: 27,
            ground_fire_up: 2,
            fire_frames: 6,
            hover_frames: 6,
            balloon_hover: false,
            deploy_to_land: false,
            deploy_frames: 0,
            deploy_frame_ticks: 0,
            walk_rate: 1,
            idle_rate: 0,
            hover_attack: true,
        }
    }

    #[test]
    fn lethal_jumpjet_keeps_thrust_and_terminates_on_the_physical_contact() {
        use crate::battle::{CombatVisualKind, MOBILITY_FLY};
        let mut b = runway(KIND_TANK);
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.set_air_height(1, 498));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                height: 750,
                climb: 6,
                crash: Some(12),
                balloon_hover: true,
                ..craft()
            }
        ));
        b.agents[0].naval.crashable = true;
        b.units[0].hp = 0;
        b.combat_fell(0, 1);
        b.cull_dead();
        b.advance_wrecks();
        assert!(b.units().is_empty());
        assert_eq!(
            b.combat_visuals()[0].kind,
            CombatVisualKind::AirLoss { type_key: 0 }
        );
        for (age, height) in [(0, 498), (1, 492), (2, 474), (27, 24), (28, 6)] {
            while b.tick < age {
                b.tick += 1;
                b.advance_wrecks();
            }
            assert_eq!(b.wreck_poses().next().unwrap().position[2], height);
            assert_eq!(b.combat_visuals().len(), 1);
        }
        b.tick += 1;
        b.advance_wrecks();
        b.advance_wrecks();
        assert_eq!(b.wreck_poses().count(), 0);
        assert_eq!(b.combat_visuals().len(), 2);
        assert_eq!(b.combat_visuals()[1].tick, 29);
        assert!(matches!(
            b.combat_visuals()[1].kind,
            CombatVisualKind::WreckImpact { .. }
        ));
    }

    #[test]
    fn falling_aircraft_releases_one_payload_only_at_the_surface() {
        use crate::battle::{CrashPayload, MOBILITY_FLY, UnitAbilityBind};
        use crate::combat::debris::Blast;
        let mut b = Battle::new(
            6,
            1,
            vec![unit(1, KIND_TANK, 1), unit(2, KIND_TANK, 2)],
            vec![false; 6],
        );
        b.set_campaign(true);
        b.configure_abilities(
            1,
            UnitAbilityBind {
                type_key: 9,
                ..Default::default()
            },
        );
        b.bind_crash_payloads(
            9,
            [Some(CrashPayload {
                blast: Blast {
                    damage: 80,
                    spread_256: 512,
                    edge_1000: 1000,
                    verses: [1000; 11],
                    ..Default::default()
                },
                ..Default::default()
            }); 2],
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.set_air_height(1, 10));
        b.agents[0].naval.crashable = true;
        b.units[0].hp = 0;
        b.combat_fell(0, 1);
        b.cull_dead();
        for height in [9, 7, 4] {
            b.tick += 1;
            b.advance_wrecks();
            assert_eq!(b.wreck_poses().next().unwrap().position[2], height);
            assert_eq!(b.units()[0].hp, 400);
            assert!(b.impacts().is_empty());
        }
        b.tick += 1;
        b.advance_wrecks();
        b.advance_wrecks();
        assert_eq!(b.impacts().len(), 1);
        assert_eq!(b.impacts()[0].tick, 4);
        assert_eq!(b.units()[0].hp, 320);
    }

    #[test]
    fn placed_hover_vehicle_waits_for_orders_then_stays_airborne() {
        let mut b = runway(KIND_TANK);
        assert!(b.set_mobility(1, super::super::MOBILITY_FLY));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                height: 750,
                climb: 6,
                crash: Some(12),
                balloon_hover: true,
                ..craft()
            }
        ));
        b.scenario_jumpjet_guard(1);
        for _ in 0..135 {
            b.tick();
            assert_eq!(b.air_height(1), 0);
        }
        b.move_to(&[1], 8, 0);
        b.tick();
        assert_eq!(b.air_height(1), 6);
        b.stop(&[1]);
        b.tick();
        assert_eq!(b.air_height(1), 12);
    }

    #[test]
    fn rotor_counter_keeps_its_phase_across_touchdown_and_relaunch() {
        let mut b = runway(KIND_TANK);
        assert!(b.configure_jumpjet(1, craft()));
        b.scenario_jumpjet_guard(1);
        for _ in 0..7 {
            b.tick();
        }
        assert_eq!(b.rotor_pose(1), Some((0, None)));
        b.move_to(&[1], 7, 0);
        b.tick();
        assert_eq!(b.air_height(1), 0);
        assert_eq!(b.rotor_pose(1), Some((1, None)));
        b.tick();
        assert_eq!(b.air_height(1), 10);
        assert_eq!(b.rotor_pose(1), Some((2, None)));
        b.stop(&[1]);
        b.tick();
        assert_eq!(b.air_height(1), 0);
        for _ in 0..8 {
            b.tick();
            assert_eq!(b.rotor_pose(1), Some((3, None)));
        }
        b.move_to(&[1], 8, 0);
        b.tick();
        assert_eq!(b.rotor_pose(1), Some((4, None)));
    }

    fn unit(id: u32, kind: u8, x: i32) -> Unit {
        Unit {
            id,
            kind,
            side: if id == 1 { SIDE_PLAYER } else { SIDE_ENEMY },
            x,
            y: 0,
            hp: 400,
        }
    }

    fn runway(kind: u8) -> Battle {
        let mut b = Battle::new(14, 1, vec![unit(1, kind, 1)], vec![false; 14]);
        b.set_campaign(true);
        assert!(b.configure_motion(1, 100));
        b
    }

    #[test]
    fn damage_scatter_reserves_a_jumpjet_spot_before_the_first_climb() {
        let mut b = runway(KIND_INFANTRY);
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                speed: 30,
                climb: 20,
                balloon_hover: true,
                ..craft()
            }
        ));
        assert!(b.configure_body_turn(1, 4));
        b.scenario_jumpjet_guard(1);
        b.set_combat_damage(crate::battle::CombatDamage {
            player_scatter: true,
            ..Default::default()
        });
        b.tick = 57;
        b.scatter_on_wound(0, 0, SIDE_ENEMY);
        assert_eq!(b.air_height(1), 0);
        assert!(matches!(b.agents[0].order, Order::Move { .. }));
        let spot = b.agents[0].motion.jet_leg.to_spot;
        assert!((2..=4).contains(&spot));
        let cursor = b.scenario_rng.clone();
        assert!(b.advance_jumpjet(0));
        assert_eq!(b.air_height(1), 20);
        assert_eq!(b.agents[0].motion.jet_leg.to_spot, spot);
        assert_eq!(b.scenario_rng, cursor);
    }

    fn helicopter() -> Battle {
        let mut vehicle = unit(1, KIND_TANK, 12);
        vehicle.y = 10;
        let mut b = Battle::new(28, 24, vec![vehicle], vec![false; 28 * 24]);
        b.set_campaign(true);
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_jumpjet(1, craft()));
        assert!(b.configure_body_turn(1, craft().turn_rate * 45));
        assert!(b.seed_body_yaw(1, 64));
        b
    }

    fn position(b: &Battle) -> (i32, i32) {
        let u = b.units[0];
        let (dx, dy) = b.drive_offsets_256(1).map_or((0, 0), |s| s[0]);
        (
            (u.x - 12) * 256 + i32::from(dx),
            (u.y - 10) * 256 + i32::from(dy),
        )
    }

    #[test]
    fn pursuing_balloon_keeps_course_and_thrust_through_interception() {
        let mut b = helicopter();
        b.set_rotor_hunt_ticks(14);
        b.set_passive_search(27, Some(14));
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: crate::battle::TARGETS_GROUND,
                range_256: 384,
                damage: 8,
                rof: 50,
                speed: 5,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                height: 750,
                climb: 6,
                speed: 5,
                crash: Some(12),
                balloon_hover: true,
                ..craft()
            }
        ));
        let mut target = unit(2, KIND_TANK, 8);
        target.y = 9;
        assert!(b.reinforce_exact(target, MOBILITY_LAND));
        b.scenario_sleep(&[2]);
        b.scenario_hunt(&[1]);
        assert!(!b.locomotion_active(1));
        for (tick, offset) in [
            (1, (0, 0)),
            (64, (0, 0)),
            (65, (1, -1)),
            (66, (4, -2)),
            (70, (20, -12)),
            (75, (33, -34)),
            (80, (34, -59)),
            (84, (26, -79)),
        ] {
            while b.tick < tick {
                b.tick();
                assert!(b.locomotion_active(1), "visit {}", b.tick);
                assert_eq!(b.stride_ticks(1), 0);
            }
            assert_eq!(b.air_height(1), (tick - 1) * 6);
            assert_eq!(position(&b), offset, "visit {tick}");
        }
        b.agents[0].naval.crashable = true;
        b.units[0].hp = 0;
        b.combat_fell(0, 1);
        b.cull_dead();
        b.advance_wrecks();
        assert!(!b.locomotion_active(1));
        for (tick, dx, dy, z) in [(85, 23, -84, 492), (98, 25, -148, 258), (112, 80, -161, 6)] {
            while b.tick < tick {
                b.tick += 1;
                b.advance_wrecks();
            }
            let point = b.wreck_poses().next().unwrap().position;
            assert_eq!(point, [12 * 256 + dx, 10 * 256 + dy, z], "visit {tick}");
        }
        b.tick += 1;
        b.advance_wrecks();
        assert_eq!(b.wreck_poses().count(), 0);
    }

    #[test]
    fn flight_infantry_turns_while_climbing_and_holds_the_ordered_subcell() {
        let mut flyer = unit(1, KIND_INFANTRY, 12);
        flyer.y = 10;
        let mut b = Battle::new(
            28,
            24,
            vec![flyer, unit(2, KIND_TANK, 25)],
            vec![false; 28 * 24],
        );
        let profile = JumpjetProfile {
            climb: 20,
            balloon_hover: true,
            ..craft()
        };
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_jumpjet(1, profile));
        assert!(b.configure_body_turn(1, profile.turn_rate * 45));
        assert!(b.seed_body_yaw(1, 192));
        // The samples are measured from the centre of the cell.
        b.infantry_release_at(1, 12, 10);
        assert_eq!(b.infantry_claim_at(1, 12, 10, Some(0)), Some(0));
        b.scenario_rng = crate::time::scenario::ScenarioRng::new(0);
        let mut rng = b.scenario_rng.clone();
        assert_eq!(rng.range(0..=3), 3);
        b.move_to(&[1], 5, 10);
        assert_eq!(b.agents[0].order, Order::Move { x: 5, y: 10 });
        let samples = [
            (0, 0, 0, 16_384),
            (7, 0, 0, 16_384),
            (8, 0, 0, 17_455),
            (13, 0, 0, 22_695),
            (14, 1, 1, 23_743),
            (24, 19, 117, 34_299),
            (36, -229, 330, 47_405),
            (80, -1489, 103, 50_670),
            (100, -1728, 64, 49_153),
        ];
        for tick in 0..=100 {
            assert!(b.advance_jumpjet(0));
            assert!(b.advance_rotor_move(0), "step {tick}");
            assert_eq!(b.air_height(1), (tick * 20).min(500));
            if tick == 0 || tick == 80 {
                assert!(b.locomotion_active(1));
            }
            if let Some(&(_, x, y, raw)) = samples.iter().find(|s| s.0 == tick) {
                assert_eq!(position(&b), (x, y), "step {tick}");
                assert_eq!(
                    b.agents[0].motion.jet_leg.station.raw_heading(),
                    raw,
                    "step {tick}"
                );
                assert_eq!(
                    b.body_yaw32(1),
                    Some(super::super::turret::DriveTurn::yaw_from_raw(raw))
                );
            }
        }
        assert_eq!(b.agents[0].order, Order::Idle);
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(b.layer_mark(10 * 28 + 5, MOBILITY_FLY), 1);
        assert!(!b.locomotion_active(1), "holding at the reserved spot");
    }

    #[test]
    fn a_first_lift_off_rises_from_the_soldiers_own_spot() {
        for (spot, offset) in [(0, (0, 0)), (2, (64, -64)), (3, (-64, 64)), (4, (64, 64))] {
            let mut flyer = unit(1, KIND_INFANTRY, 12);
            flyer.y = 10;
            let units = vec![flyer, unit(2, KIND_TANK, 25)];
            let mut b = Battle::new(28, 24, units, vec![false; 28 * 24]);
            let profile = JumpjetProfile {
                climb: 20,
                balloon_hover: true,
                ..craft()
            };
            assert!(b.configure_motion(1, 100));
            assert!(b.configure_jumpjet(1, profile));
            assert!(b.configure_body_turn(1, profile.turn_rate * 45));
            b.infantry_release_at(1, 12, 10);
            assert_eq!(b.infantry_claim_at(1, 12, 10, Some(spot)), Some(spot));
            b.move_to(&[1], 5, 10);
            for step in 0..8 {
                assert!(b.advance_jumpjet(0) && b.advance_rotor_move(0));
                assert_eq!(position(&b), offset, "spot {spot}, step {step}");
            }
        }
    }

    #[test]
    fn grounded_flight_gunner_keeps_aim_after_releasing_the_shot() {
        let mut b = runway(KIND_INFANTRY);
        assert!(b.reinforce_exact(unit(2, KIND_TANK, 5), MOBILITY_LAND));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                balloon_hover: true,
                ..craft()
            }
        ));
        assert!(b.configure_body_turn(1, 180));
        assert!(b.seed_body_yaw(1, 192));
        assert_eq!(b.infantry_body_yaw32(1), None);
        b.agents[0].order = Order::Guard { target: 2 };
        b.agents[0].cooldown = 26;
        assert_eq!(b.infantry_fire_stage(1), None);
        assert_eq!(b.scripted_body_yaw32(1), None);
        assert_eq!(b.infantry_body_yaw32(1), Some(270 * 32));
        assert_eq!(b.air_height(1), 0);
    }

    #[test]
    fn flight_infantry_faces_a_live_target_without_turning_its_course_or_firing() {
        let mut b = runway(KIND_INFANTRY);
        assert!(b.reinforce_exact(unit(2, KIND_TANK, 5), MOBILITY_LAND));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                balloon_hover: true,
                ..craft()
            }
        ));
        assert!(b.configure_body_turn(1, 180));
        assert!(b.seed_body_yaw(1, 192));
        let a = &mut b.agents[0];
        a.motion.air_height = 500;
        a.motion.jet_leg = FlightLeg {
            station: station::Approach::cruise(JetHeading::new(22_637), 30),
            cruise: 30,
            to_spot: 4,
            ..Default::default()
        };
        let course = JetHeading::new(22_637).yaw();
        assert_eq!(b.body_yaw32(1), Some(course));
        for order in [Order::Guard { target: 2 }, Order::Attack { target: 2 }] {
            b.agents[0].order = order;
            assert!(b.body_yaw32(1).unwrap().abs_diff(270 * 32) < 720);
            assert_eq!(b.agents[0].body.unwrap().yaw32, 90 * 32);
            assert_eq!(b.infantry_fire_stage(1), None);
        }
        b.units[1].hp = 0;
        assert_eq!(b.body_yaw32(1), Some(course));
    }

    #[test]
    fn balloon_leaves_on_door_axis_before_rally_and_respects_redirects() {
        use super::super::KIND_BASE;
        for redirect in [false, true] {
            let mut factory = unit(1, KIND_BASE, 1);
            factory.y = 1;
            let mut b = Battle::new(14, 12, vec![factory], vec![false; 168]);
            b.set_campaign(true);
            assert!(b.reserve_structure(1, 5, 3));
            assert!(b.set_factory_apron(1));
            let mut craft_unit = unit(2, KIND_TANK, 3);
            craft_unit.side = SIDE_PLAYER;
            craft_unit.y = 2;
            assert!(b.spawn_factory_aircraft(craft_unit, 1, 1, 2, (6, 3)));
            b.configure_motion(2, 100);
            b.configure_jumpjet(
                2,
                JumpjetProfile {
                    balloon_hover: true,
                    ..craft()
                },
            );
            b.configure_body_turn(2, 180);
            b.face_factory_exit(2);
            for _ in 0..19 {
                b.tick();
            }
            assert_eq!(b.body_yaw32(2), Some(270 * 32));
            assert!(b.air_height(2) > 0 && b.air_height(2) < craft().height / 2);
            let destination = if redirect {
                b.move_to(&[2], 9, 7);
                (9, 7)
            } else {
                (6, 3)
            };
            for _ in 0..200 {
                b.tick();
            }
            let u = b.units[b.index_of(2).unwrap()];
            assert_eq!((u.x, u.y), destination);
            assert!(!b.factory_roof_open(1));
        }
    }

    #[test]
    fn balloon_reversal_uses_continuous_heading_and_holds_altitude_at_arrival() {
        let mut b = helicopter();
        b.configure_jumpjet(
            1,
            JumpjetProfile {
                balloon_hover: true,
                turn_rate: 2,
                ..craft()
            },
        );
        b.configure_body_turn(1, 90);
        let mut last = b.body_yaw32(1).unwrap();
        let mut changes = 0;
        b.move_to(&[1], 5, 10);
        for _ in 0..260 {
            b.tick();
            let yaw = b.body_yaw32(1).unwrap();
            let delta = yaw.abs_diff(last);
            // Whole visits divide the arc. The last visit can absorb a partial step.
            assert!(delta.min(360 * 32 - delta) <= 2 * 90, "{last} -> {yaw}");
            changes += usize::from(yaw != last);
            last = yaw;
        }
        assert!(changes > 24);
        assert_eq!(position(&b), (-7 * 256, 0));
        assert!(b.air_height(1) > 400);
        assert_eq!(b.layer_mark(10 * 28 + 5, MOBILITY_FLY), 1);
    }

    #[test]
    fn reversing_helicopter_turns_during_climb_and_flies_its_bearing() {
        let mut b = helicopter();
        b.move_to(&[1], 5, 10);
        b.tick();
        assert_eq!((position(&b), b.air_height(1)), ((0, 0), 0));
        for age in 1..=142 {
            b.tick();
            let (x, y) = position(&b);
            if age < 14 {
                assert_eq!(b.body_yaw32(1), Some(270 * 32));
            }
            if age <= 25 {
                assert_eq!((x, y), (0, 0));
            } else if age == 26 {
                assert_eq!((x, y, b.air_height(1)), (0, -2, 260));
            } else if age == 36 {
                assert!(x.abs_diff(-59) < 12 && y.abs_diff(-119) < 12);
                assert!(b.body_yaw32(1).unwrap().abs_diff(45 * 32) <= 5 * 32);
            } else if age == 43 {
                assert!(x.abs_diff(-244) < 12 && y.abs_diff(-187) < 12);
            } else if age == 84 {
                assert!(x.abs_diff(-1471) < 16 && y.abs_diff(-54) < 16);
                assert_eq!(b.air_height(1), 490);
            } else if age == 105 {
                assert_eq!((x, y), (-1792, 0));
                assert!(b.air_height(1).abs_diff(335) <= 10);
            }
        }
        assert_eq!((position(&b), b.air_height(1)), ((-1792, 0), 0));
        assert_eq!(b.layer_mark(10 * 28 + 5, MOBILITY_LAND), 1);
        assert_eq!(b.layer_mark(10 * 28 + 5, MOBILITY_FLY), 0);
    }

    #[test]
    fn level_approach_holds_horizontal_position_until_the_roof_is_clear() {
        let mut b = Battle::new(
            20,
            2,
            vec![unit(1, KIND_INFANTRY, 1), unit(2, KIND_BASE, 6)],
            vec![false; 40],
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 4, 2));
        b.set_structure_roof(2, 10);
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                climb: 20,
                balloon_hover: true,
                ..craft()
            }
        ));
        assert!(b.configure_body_turn(1, 4));
        b.scenario_sleep(&[2]);
        b.move_to(&[1], 14, 0);
        let (mut peak, mut held) = (0, 0);
        for _ in 0..260 {
            let (p, h) = (position(&b), b.air_height(1));
            b.tick();
            let z = b.air_height(1);
            peak = peak.max(z);
            if z > h && (500..10 * super::super::LEVEL_HEIGHT + 250).contains(&h) {
                assert_eq!(position(&b), p);
                held += 1;
            }
        }
        assert!(held > 0);
        assert_eq!(peak, 10 * super::super::LEVEL_HEIGHT + 500);
        assert_eq!((b.units[0].x, b.air_height(1)), (14, 500));
    }

    #[test]
    fn walkable_apron_retains_the_roof_until_the_owner_leaves() {
        let mut b = Battle::new(12, 3, vec![unit(1, KIND_BASE, 2)], vec![false; 36]);
        assert!(b.reserve_structure(1, 5, 3));
        b.set_structure_roof(1, 4);
        assert!(b.set_factory_apron(1));
        let edge = b.cell_index(6, 1).unwrap();
        assert_eq!(b.layer_mark(edge, MOBILITY_LAND), 0);
        assert_eq!(b.flight_roof_at(edge), 4 * super::super::LEVEL_HEIGHT);
        assert_eq!(b.flight_roof_at(edge + 1), 0);
        b.units[0].hp = 0;
        b.cull_dead();
        assert_eq!(b.flight_roof_at(edge), 0);
        assert!(b.apron_cells.is_empty());
    }

    #[test]
    fn air_column_survives_compaction_rebuild_and_crossing_departure() {
        let mut b = Battle::new(
            12,
            1,
            (1..=4).map(|id| unit(id, KIND_TANK, id as i32)).collect(),
            vec![false; 12],
        );
        for id in 2..=4 {
            assert!(b.configure_jumpjet(id, craft()));
            assert!(b.set_mobility(id, MOBILITY_FLY));
            b.release_air_mark(id as usize, id);
            b.units[id as usize - 1].x = 5;
            b.claim_air_mark(5, id);
        }
        let occupants = |battle: &Battle| {
            let mut ids = vec![];
            battle.collect_layers_at_cell(5, 0, &mut ids);
            ids.sort_unstable();
            ids
        };
        assert_eq!(occupants(&b), [2, 3, 4]);
        b.units[0].hp = 0;
        b.cull_dead();
        assert_eq!(b.air_transit[&5], [1, 2]);
        assert_eq!(occupants(&b), [2, 3, 4]);
        b.rebuild_occupancy();
        assert_eq!(b.air_transit[&5], [1, 2]);
        assert_eq!(occupants(&b), [2, 3, 4]);
        b.release_air_mark(5, 2);
        assert_eq!(occupants(&b), [2, 4]);
        b.release_air_mark(5, 3);
        assert_eq!(occupants(&b), [2]);
        assert!(b.air_transit.is_empty());
    }

    #[test]
    fn mid_stride_redirect_preserves_position_and_takes_only_one_step() {
        let mut b = helicopter();
        b.move_to(&[1], 22, 10);
        for _ in 0..53 {
            b.tick();
        }
        let before = position(&b);
        assert!(before.0 > 0);
        b.move_to(&[1], 7, 14);
        b.tick();
        let after = position(&b);
        assert!(after.0.abs_diff(before.0) <= 30 && after.1.abs_diff(before.1) <= 30);
        assert_ne!(b.body_yaw32(1), Some(270 * 32));
        for _ in 0..240 {
            b.tick();
        }
        assert_eq!((position(&b), b.air_height(1)), ((-5 * 256, 4 * 256), 0));
    }

    #[test]
    fn helicopter_climbs_before_travel_and_lands_after_the_last_stride() {
        let mut b = runway(KIND_TANK);
        assert!(b.configure_jumpjet(1, craft()));
        assert!(b.configure_body_turn(1, 6 * 45));
        assert!(b.seed_body_yaw(1, 192));
        b.tick();
        assert_eq!(b.air_height(1), 0);
        b.move_to(&[1], 10, 0);
        b.tick();
        assert_eq!(b.air_height(1), 0);
        for tick in 1..=25 {
            b.tick();
            assert_eq!(b.air_height(1), tick * 10);
            assert_eq!(b.units[0].x, 1);
        }
        b.tick();
        assert_eq!(b.air_height(1), 260);
        // Occupy the physical column while accelerating, including when
        // pointing straight at the destination from takeoff.
        assert_eq!(b.units[0].x, 1);
        assert_eq!(b.layer_mark(1, MOBILITY_FLY), 1);
        assert_eq!(b.layer_mark(2, MOBILITY_FLY), 0);
        assert_eq!(b.stride_ticks(1), 0);
        assert_eq!(b.drive_offsets_256(1).unwrap()[0], (2, 0));
        b.tick();
        assert_eq!(b.drive_offsets_256(1).unwrap()[0], (6, 0));
        for _ in 27..50 {
            b.tick();
        }
        assert_eq!(b.air_height(1), 500);
        for _ in 0..160 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 10);
        assert_eq!(b.air_height(1), 0);
        assert_eq!(b.move_zone_of(1), MoveZone::Ground);
        assert_eq!(b.layer_mark(10, MOBILITY_LAND), 1);
        assert_eq!(b.layer_mark(10, MOBILITY_FLY), 0);
    }

    #[test]
    fn helicopter_finishes_climb_before_the_three_cell_approach_and_touchdown() {
        let mut b = helicopter();
        b.move_to(&[1], 15, 10);
        for t in 1..=103 {
            b.tick();
            let expected_z = match t {
                1..=51 => (t - 1) * 10,
                52..=53 => 500,
                _ => (103 - t) * 10,
            };
            let expected_x = match t {
                1..=26 => 0,
                27..=41 => (t - 26) * (t - 25),
                42..=53 => 240 + (t - 41) * 30,
                54..=62 => [627, 651, 672, 690, 705, 720, 732, 741, 747][(t - 54) as usize],
                _ => 768,
            };
            assert_eq!(position(&b), ((expected_x as i32), 0), "step {t}");
            assert_eq!(b.air_height(1), expected_z, "step {t}");
        }
        assert_eq!(b.move_zone_of(1), MoveZone::Ground);
        assert_eq!(b.layer_mark(10 * 28 + 15, MOBILITY_LAND), 1);
        assert_eq!(b.layer_mark(10 * 28 + 15, MOBILITY_FLY), 0);
    }

    #[test]
    fn departing_gunship_reaches_a_neighbor_while_still_climbing() {
        let mut b = helicopter();
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                deploy_to_land: true,
                ..craft()
            }
        ));
        b.tick = 236;
        assert_eq!(b.open_hover_cell(0), Some((0, 1)));
        b.tick = 245;
        assert_eq!(b.open_hover_cell(0), Some((1, -1)));
        b.move_to(&[1], 12, 11);
        b.tick();
        assert_eq!(b.air_height(1), 0);
        for age in 1..=60 {
            b.tick();
            let height = if age <= 36 { age } else { age - 1 };
            assert_eq!(b.air_height(1), (height * 10).min(500), "step {age}");
            let y = match age {
                1..=25 => 0,
                26..=43 => [
                    1, 4, 10, 18, 28, 40, 54, 70, 88, 108, 130, 154, 175, 193, 208, 220, 229, 235,
                ][(age - 26) as usize],
                _ => 256,
            };
            assert_eq!(position(&b), (0, y), "step {age}");
        }
        assert_eq!(b.move_zone_of(1), MoveZone::Air);
    }

    #[test]
    fn parked_map_rotor_does_not_displace_an_existing_ground_unit() {
        let mut b = runway(KIND_TANK);
        assert!(b.set_mobility(1, MOBILITY_FLY));
        let ground = Unit {
            side: SIDE_PLAYER,
            ..unit(2, KIND_TANK, 1)
        };
        assert!(b.reinforce_exact(ground, MOBILITY_LAND));
        assert!(b.configure_jumpjet(1, craft()));
        b.scenario_jumpjet_guard(1);
        for _ in 0..8 {
            b.tick();
            assert_eq!(b.air_height(1), 0);
            assert!(!b.air_target(0));
            assert_eq!(b.rotor_pose(1), Some((0, None)));
            assert_eq!(b.layer_mark(1, MOBILITY_LAND), 2);
            assert_eq!(b.layer_mark(1, MOBILITY_FLY), 1);
        }
        b.move_to(&[1], 8, 0);
        b.tick();
        assert_eq!(b.air_height(1), 0);
        b.tick();
        assert_eq!(b.air_height(1), 10);
        assert_eq!(b.layer_mark(1, MOBILITY_LAND), 2);
    }

    #[test]
    fn straight_water_approach_keeps_the_destination_until_a_new_order() {
        let mut b = helicopter();
        let mut water = vec![false; 28 * 24];
        water[10 * 28 + 16] = true;
        b.set_surfaces(water, vec![]);
        b.move_to(&[1], 16, 10);
        for step in 1..=80 {
            b.tick();
            let x = match step {
                27 => 2,
                55 => 660,
                56 => 687,
                73 => 960,
                74 => 975,
                75 => 987,
                76 => 996,
                77 => 1002,
                78..=80 => 1024,
                _ => continue,
            };
            assert_eq!(position(&b), (x, 0), "step {step}");
            assert_eq!(b.air_height(1), ((step - 1) * 10).min(500));
            if step < 78 {
                assert_eq!(b.agents[0].order, Order::Move { x: 16, y: 10 });
            } else {
                assert!(b.order_idle(1));
                assert!(b.agents[0].motion.jet_leg.landing.is_some());
            }
        }
        b.move_to(&[1], 19, 10);
        for _ in 0..150 {
            b.tick();
        }
        assert_eq!(position(&b), (1792, 0));
        assert_eq!(b.air_height(1), 0);
        assert_eq!(b.layer_mark(10 * 28 + 19, MOBILITY_LAND), 1);
    }

    #[test]
    fn player_stop_during_liftoff_finishes_the_climb_and_diverts_to_a_neighbor() {
        let cases = [
            (59, 64, (13, 10), 97, (156, 0), 360, 8640, 138),
            (60, 74, (11, 11), 103, (-168, 212), 410, 3713, 144),
        ];
        for (start, stop, dest, level_tick, offset, height, yaw, touchdown) in cases {
            let mut b = helicopter();
            b.tick = start;
            assert_eq!(b.order_move(&[1], 16, 7, false), 1);
            while b.tick < stop {
                b.tick();
            }
            let z = b.air_height(1);
            assert_eq!(b.order_stop(&[1]), 1);
            assert_eq!(b.unit_order_depth(1), 0);
            b.tick();
            assert_eq!(b.air_height(1), z + 10);
            while b.tick < level_tick - 1 {
                b.tick();
            }
            assert_eq!(b.air_height(1), height);
            b.tick();
            assert_eq!(b.air_height(1), height);
            assert_eq!(position(&b), offset);
            assert_eq!(b.body_yaw32(1), Some(yaw));
            while b.tick < touchdown {
                assert_ne!(b.air_height(1), 0, "early touchdown at {}", b.tick);
                b.tick();
            }
            assert_eq!((b.units[0].x, b.units[0].y), dest);
            assert_eq!(b.air_height(1), 0);
            assert!(b.order_idle(1));
        }
    }

    #[test]
    fn arriving_over_water_releases_the_next_queued_leg() {
        let mut b = helicopter();
        let mut water = vec![false; 28 * 24];
        water[7 * 28 + 16] = true;
        b.set_surfaces(water, vec![]);
        assert_eq!(b.order_move(&[1], 16, 7, false), 1);
        assert_eq!(b.order_move(&[1], 19, 7, true), 1);
        for _ in 0..88 {
            b.tick();
        }
        assert_eq!(position(&b), (1024, -768));
        assert_eq!(b.air_height(1), 500);
        for _ in 0..180 {
            b.tick();
        }
        assert_eq!(b.unit_order_depth(1), 0);
        assert_eq!(position(&b), (1792, -768));
        assert_eq!(b.air_height(1), 0);
        assert_eq!(b.layer_mark(7 * 28 + 19, MOBILITY_LAND), 1);
    }

    #[test]
    fn an_empty_hold_does_not_immediately_make_a_landed_carrier_idle() {
        use crate::battle::RecruitMission;
        for (rate, interrupt) in [(4, false), (19, false), (4, true)] {
            let mut b = helicopter();
            assert!(b.reinforce_exact(
                Unit {
                    side: SIDE_PLAYER,
                    y: 9,
                    ..unit(2, KIND_INFANTRY, 12)
                },
                MOBILITY_LAND
            ));
            b.set_unload_ticks(rate);
            assert!(b.configure_lift(1, 1, 1, 1));
            assert!(b.configure_lift(2, 0, 1, 1));
            assert!(b.script_load(SIDE_PLAYER, &[1, 2], true));
            assert!(b.unload_all(1));
            for _ in 0..60 {
                if !b.is_carried(2) {
                    break;
                }
                b.tick();
            }
            assert!(!b.is_carried(2));
            assert!(b.script_unload(SIDE_PLAYER, &[1, 2]));
            if interrupt {
                b.script_move(SIDE_PLAYER, &[1], 16, 10);
                assert!(b.recruit_mission(1, false) == Some(RecruitMission::Move));
                b.tick();
                assert!(b.recruit_mission(1, false) != Some(RecruitMission::Unload));
                continue;
            }
            let start = b.tick_count();
            while b.recruit_mission(1, false) == Some(RecruitMission::Unload) {
                assert!(b.tick_count() - start <= 2 * (rate + 2));
                b.tick();
            }
            assert!((2 * rate..=2 * (rate + 2)).contains(&(b.tick_count() - start)));
            assert!(b.recruit_mission(1, false) == Some(RecruitMission::Guard));
        }
    }

    #[test]
    fn landed_transport_rejects_airborne_exit_and_recovers_after_terrain_clears() {
        use crate::battle::CampaignEvent;
        let mut b = Battle::new(
            14,
            10,
            vec![
                Unit {
                    y: 5,
                    ..unit(1, KIND_TANK, 3)
                },
                Unit {
                    side: SIDE_PLAYER,
                    y: 4,
                    ..unit(2, KIND_INFANTRY, 3)
                },
            ],
            vec![false; 140],
        );
        b.set_campaign(true);
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.configure_jumpjet(1, craft()));
        assert!(b.campaign_events().is_empty(), "initial ground placement");
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_body_turn(1, 180));
        assert!(b.configure_lift(1, 1, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.script_load(SIDE_PLAYER, &[1, 2], true));
        let mut water = vec![false; 140];
        water[5 * 14 + 8] = true;
        b.set_surfaces(water, vec![]);
        b.script_move(SIDE_PLAYER, &[1], 8, 5);
        for _ in 0..200 {
            b.tick();
            assert!(!b.script_unload(SIDE_PLAYER, &[1, 2]));
            assert!(!b.unload_all(1));
        }
        assert!(b.order_idle(1));
        assert!(!b.script_move_settled(1));
        assert!(b.is_carried(2));
        assert!(b.campaign_events().is_empty());
        b.set_surfaces(vec![false; 140], vec![]);
        for _ in 0..100 {
            b.tick();
            if b.script_move_settled(1) {
                break;
            }
        }
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Touchdown { id: 1, x: 8, y: 5 }]
        );
        assert!(b.script_move_settled(1));
        assert!(b.unload_all(1));
        b.tick();
        b.script_move(SIDE_PLAYER, &[1], 5, 5);
        for _ in 0..200 {
            b.tick();
        }
        assert!(b.is_carried(2), "a new flight cancels the previous unload");
        assert_eq!(b.campaign_events().len(), 2);
        assert!(b.unload_all(1));
        for _ in 0..6 {
            b.tick();
        }
        assert!(!b.is_carried(2));
        assert_eq!(b.campaign_events().len(), 2, "no duplicate while parked");
    }

    #[test]
    fn landed_transport_settlement_excludes_permanent_hover_and_deploy_to_land() {
        for (balloon_hover, deploy_to_land) in [(true, false), (false, true)] {
            let mut b = runway(KIND_TANK);
            assert!(b.set_mobility(1, MOBILITY_FLY));
            assert!(b.set_air_height(1, 500));
            assert!(b.configure_jumpjet(
                1,
                JumpjetProfile {
                    balloon_hover,
                    deploy_to_land,
                    ..craft()
                }
            ));
            b.tick();
            assert!(b.script_move_settled(1));
            assert_eq!(b.air_height(1), 500);
            assert!(b.campaign_events().is_empty());
        }
    }

    #[test]
    fn helicopter_brakes_before_water_and_retains_the_last_physical_bearing() {
        let mut b = helicopter();
        let mut water = vec![false; 28 * 24];
        water[7 * 28 + 16] = true;
        b.set_surfaces(water, vec![]);
        b.move_to(&[1], 16, 7);
        for step in 1..=85 {
            b.tick();
            if step == 85 {
                assert_eq!(position(&b), (1000, -755));
            }
        }
        for (x, y, yaw) in [
            (1002, -757, 9544),
            (1004, -759, 9473),
            (1024, -768, 9399),
            (1024, -768, 9284),
        ] {
            b.tick();
            assert_eq!(position(&b), (x, y));
            assert_eq!(b.body_yaw32(1), Some(yaw));
            assert_eq!(b.air_height(1), 500);
        }
        let held = b.rotor_pose(1).unwrap().0;
        for t in 1..=12_u32 {
            if t == 3 || t == 8 {
                assert_eq!(b.order_move(&[1], 16, 7, false), 1);
            }
            b.tick();
            assert!(b.order_idle(1));
            assert_eq!(b.air_height(1), 500);
            assert_eq!(b.rotor_pose(1).unwrap().0 - held, t.div_ceil(2));
        }
    }

    #[test]
    fn diagonal_hover_uses_quantized_bearings_through_the_braking_step() {
        let mut b = helicopter();
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                deploy_to_land: true,
                ..craft()
            }
        ));
        b.move_to(&[1], 13, 9);
        b.tick();
        let samples = [
            (1, -2),
            (3, -5),
            (7, -10),
            (12, -16),
            (19, -23),
            (27, -32),
            (37, -42),
            (48, -54),
            (61, -67),
            (75, -81),
            (90, -97),
            (107, -114),
            (125, -132),
            (145, -152),
            (166, -173),
            (186, -192),
            (203, -209),
            (218, -223),
            (231, -235),
            (256, -256),
        ];
        for age in 1..=51 {
            b.tick();
            let height = if age <= 39 { age } else { age - 1 };
            assert_eq!(b.air_height(1), height * 10, "step {age}");
            let point = match age {
                1..=25 => (0, 0),
                26..=45 => samples[(age - 26) as usize],
                _ => (256, -256),
            };
            assert_eq!(position(&b), point, "step {age}");
            if age == 45 {
                assert_eq!(b.body_yaw32(1), Some(9910));
            } else if age > 45 {
                assert_eq!(b.body_yaw32(1), Some(9856));
            }
        }
    }

    #[test]
    fn airborne_hunt_visits_follow_placement_across_climb_and_retained_contact() {
        use crate::battle::TARGETS_GROUND;

        let mut b = runway(KIND_TANK);
        b.seed_scenario(3);
        b.set_rotor_hunt_ticks(14);
        b.set_passive_search(45, Some(14));
        let mut ally = unit(2, KIND_INFANTRY, 2);
        ally.side = SIDE_PLAYER;
        assert!(b.reinforce_exact(ally, MOBILITY_LAND));
        assert!(b.reinforce_exact(unit(3, KIND_TANK, 12), MOBILITY_LAND));
        for id in [1, 2] {
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 400,
                    targets: TARGETS_GROUND,
                    range_256: 256,
                    damage: 8,
                    rof: 40,
                    speed: 12,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_jumpjet(
                id,
                JumpjetProfile {
                    balloon_hover: true,
                    ..craft()
                }
            ));
        }
        b.configure_ground_hunt(14, 1, &[(2, 0), (1, 0)]);
        b.scenario_sleep(&[3]);
        let mut expected = b.scenario_rng.clone();
        b.scenario_hunt(&[1, 2]);
        assert!(b.agents[..2].iter().all(|a| a.order == Order::Idle));
        let mut due = [1, 1];
        for t in 1..=43 {
            b.tick();
            for i in [1, 0] {
                if t == due[i] {
                    expected.range(0..=2);
                    due[i] = t + 14 + expected.range(0..=2);
                }
                assert_eq!(b.agents[i].order, Order::Attack { target: 3 });
                assert_eq!(b.agents[i].scan.visit, due[i]);
                assert!(b.agents[i].firing_goal.is_none());
            }
            assert_eq!(b.scenario_rng, expected, "step {t}");
        }
    }

    #[test]
    fn hunting_rotorcraft_keeps_momentum_across_the_first_shot() {
        use crate::battle::TARGETS_GROUND;

        for deploy in [false, true] {
            let mut b = runway(KIND_TANK);
            b.set_rotor_hunt_ticks(14);
            b.set_passive_search(27, Some(14));
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 400,
                    targets: TARGETS_GROUND,
                    range_256: 6 * 256,
                    damage: 8,
                    rof: 40,
                    speed: 12,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_jumpjet(
                1,
                JumpjetProfile {
                    deploy_to_land: deploy,
                    ..craft()
                }
            ));
            assert!(b.reinforce_exact(unit(2, KIND_TANK, 9), MOBILITY_LAND));
            b.scenario_sleep(&[2]);
            b.scenario_hunt(&[1]);
            let mut expected = b.scenario_rng.clone();
            let mut due = 1;
            for t in 1..=64 {
                if t == due {
                    expected.range(0..=2);
                    due += 14 + expected.range(0..=2);
                }
                b.tick();
                if t < 51 {
                    assert_eq!(b.scenario_rng, expected, "step {t}");
                    assert_eq!(b.agents[0].scan.visit, due);
                }
                assert_eq!(b.air_height(1), ((t - 1) * 10).min(500));
                assert_eq!(b.shots().iter().any(|s| s.from == 1), t == 51, "step {t}");
                if t >= 50 {
                    let expected_x = [
                        510, 540, 570, 600, 627, 651, 672, 690, 705, 720, 732, 741, 747, 768, 768,
                    ][(t - 50) as usize];
                    let dx = b.drive_offsets_256(1).map_or(0, |s| i32::from(s[0].0));
                    assert_eq!((b.units[0].x - 1) * 256 + dx, expected_x, "step {t}");
                }
            }
        }
    }

    #[test]
    fn airborne_loss_keeps_the_final_hover_station_and_the_following_contact_draw() {
        // Moving, hovering and stationary sentries at the lethal hit. The
        // first value is the scenario stream position before order cleanup.
        for (cursor, speed, spot, next) in [
            (812, 30, 3, 160_942_496),
            (912, 30, 2, 241_453_066),
            (868, 0, 3, 191_783_866),
        ] {
            let mut b = runway(KIND_INFANTRY);
            let jet = JumpjetProfile {
                speed,
                climb: 20,
                crash: Some(25),
                balloon_hover: true,
                ..craft()
            };
            assert!(b.configure_jumpjet(1, jet));
            for _ in 0..25 {
                b.tick();
            }
            b.scenario_rng = crate::time::scenario::ScenarioRng::new(3);
            for _ in 0..cursor {
                b.scenario_rng.next_u32();
            }
            let before = b.infantry_fall(0).unwrap();
            b.units[0].hp = 0;
            b.combat_fell(0, 3);
            let station = b.agents[0].motion.guard_station.unwrap();
            assert_eq!((station.dx, station.dy, station.spot), (0, 0, spot));
            assert!(!station.pending);
            assert_eq!(b.scenario_rng.next_u32(), next);
            let crate::battle::CombatVisualKind::AirborneInfantryDeath(loss) =
                b.combat_visuals()[0].kind
            else {
                panic!("missing airborne loss")
            };
            assert_eq!(loss, before);
        }
    }

    #[test]
    fn airborne_loss_releases_the_unit_but_retains_the_descent() {
        let mut battle = runway(KIND_INFANTRY);
        let jet = JumpjetProfile {
            climb: 20,
            crash: Some(25),
            balloon_hover: true,
            ..craft()
        };
        assert!(battle.configure_jumpjet(1, jet));
        assert!(battle.infantry_fall(0).is_none());
        for _ in 0..25 {
            battle.tick();
        }
        battle.set_infantry_blast_ticks(8);
        battle.units[0].hp = 0;
        battle.combat_fell(0, 0);
        battle.cull_dead();
        assert!(battle.index_of(1).is_none());
        let crate::battle::CombatVisualKind::AirborneInfantryDeath(mut loss) =
            battle.combat_visuals()[0].kind
        else {
            panic!("missing airborne loss")
        };
        assert_ne!(loss.blast_id, 0);
        assert_eq!(battle.impact_age(loss.blast_id), Some(0));
        assert_eq!(loss.touchdown(), 12);
        assert_eq!(
            [0, 1, 2, 11, 12].map(|age| loss.height_at(age)),
            [500, 475, 430, 25, 0]
        );
        assert!(!loss.intercept_deck(5));
        assert!(loss.intercept_deck(4));
        assert_eq!((loss.height_at(0), loss.touchdown()), (84, 3));
    }

    #[test]
    fn a_climbing_casualty_finishes_the_vertical_step_before_dropping() {
        let mut battle = runway(KIND_INFANTRY);
        assert!(battle.configure_jumpjet(
            1,
            JumpjetProfile {
                height: 1000,
                climb: 20,
                crash: Some(10),
                balloon_hover: true,
                ..craft()
            }
        ));
        for _ in 0..42 {
            battle.tick();
        }
        let loss = battle.infantry_fall(0).unwrap();
        assert_eq!(
            [0, 1, 2, 29, 30].map(|age| loss.height_at(age)),
            [840, 850, 820, 10, 0]
        );
        assert_eq!(loss.touchdown(), 30);
        assert!(battle.configure_jumpjet(1, craft()));
        assert!(battle.infantry_fall(0).is_none());
    }

    #[test]
    fn hovering_infantry_releases_ground_and_reaches_cruise_in_25_steps() {
        let mut b = runway(KIND_INFANTRY);
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                climb: 20,
                balloon_hover: true,
                ..craft()
            }
        ));
        for tick in 1..=25 {
            b.tick();
            assert_eq!(b.air_height(1), tick * 20);
        }
        b.tick();
        assert_eq!(b.air_height(1), 500);
        assert_eq!(b.layer_mark(1, MOBILITY_LAND), 0);
        assert_eq!(b.layer_mark(1, MOBILITY_FLY), 1);
        assert!(b.reinforce_exact(unit(2, KIND_TANK, 1), MOBILITY_LAND));
        assert!(b.configure_jumpjet(1, craft()));
        b.tick();
        assert_eq!(b.air_height(1), 500);
        assert_eq!(b.layer_mark(1, MOBILITY_LAND), 2);
        assert_eq!(b.layer_mark(1, MOBILITY_FLY), 1);
    }

    #[test]
    fn mapped_flight_infantry_keep_their_ground_anchor_through_liftoff() {
        for (raw, slot, offset) in [
            (0, 0, (0, 0)),
            (1, 0, (0, 0)),
            (2, 2, (64, -64)),
            (3, 3, (-64, 64)),
            (4, 4, (64, 64)),
        ] {
            let mut b = runway(KIND_INFANTRY);
            let previous = b.unit_sub_cell(1);
            assert!(!b.seed_jumpjet_spot(1, raw));
            assert_eq!(b.unit_sub_cell(1), previous);
            assert!(b.configure_jumpjet(
                1,
                JumpjetProfile {
                    climb: 20,
                    ..craft()
                }
            ));
            assert!(b.seed_jumpjet_spot(1, raw));
            assert!(!b.seed_jumpjet_spot(1, 5));
            assert_eq!(b.unit_sub_cell(1), Some(slot));
            assert_eq!(b.drive_offsets_256(1).unwrap_or_default(), [offset; 2]);
            b.move_to(&[1], 8, 0);
            for _ in 0..12 {
                b.tick();
                assert_eq!(b.drive_offsets_256(1).unwrap_or_default(), [offset; 2]);
            }
            assert_eq!(b.air_height(1), 240);
            assert!(!b.seed_jumpjet_spot(1, raw));
            b.tick();
            assert_eq!(b.units[0].x, 2);
            assert_eq!(
                b.drive_offsets_256(1).unwrap()[0],
                (offset.0 - 256, offset.1)
            );
        }
    }

    #[test]
    fn map_guard_and_sleep_wait_on_the_ground_then_hover_after_a_move() {
        for sleep in [false, true] {
            let mut b = runway(KIND_INFANTRY);
            assert!(b.configure_jumpjet(
                1,
                JumpjetProfile {
                    climb: 20,
                    balloon_hover: true,
                    ..craft()
                }
            ));
            if sleep {
                b.scenario_sleep(&[1]);
            } else {
                b.scenario_jumpjet_guard(1);
            }
            for _ in 0..130 {
                b.tick();
            }
            assert_eq!(b.air_height(1), 0);
            b.move_to(&[1], 8, 0);
            b.tick();
            assert_eq!(b.air_height(1), 20);
            for _ in 1..12 {
                b.tick();
            }
            assert_eq!(b.units[0].x, 1);
            b.tick();
            // At clearance the next cell is reserved, but the first sample
            // remains at the takeoff point. Only the following tick moves.
            assert_eq!(b.air_height(1), 260);
            assert_eq!(b.units[0].x, 2);
            assert_eq!(b.drive_offsets_256(1), Some([(-256, 0), (-254, 0)]));
            b.tick();
            assert_eq!(b.air_height(1), 280);
            assert_eq!(b.units[0].x, 2);
            assert_eq!(b.drive_offsets_256(1), Some([(-254, 0), (-250, 0)]));
            for _ in 0..150 {
                b.tick();
            }
            assert_eq!(b.units[0].x, 8);
            assert_eq!(b.air_height(1), 500);
        }
    }

    #[test]
    fn ground_sentry_decides_before_guard_jitter_and_drawing_is_passive() {
        let mut b = runway(KIND_INFANTRY);
        b.scenario_rng = crate::time::scenario::ScenarioRng::new(3);
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                guard_ticks: 26,
                ..craft()
            }
        ));
        b.configure_sentry_idle(1, 135 << 16);
        assert_eq!(b.sentry_idle(1), None);
        b.scenario_jumpjet_guard(1);
        b.tick = 1;
        b.poll_jumpjet_guard(0);
        assert_eq!(b.agents[0].scan.visit, 28);
        assert_eq!(b.sentry_idle(1).unwrap().0, 0);
        b.tick = 28;
        b.poll_jumpjet_guard(0);
        assert_eq!(b.sentry_idle(1), Some((1, 0)));
        assert_eq!(b.agents[0].scan.visit, 54);
        let rng = b.scenario_rng.clone();
        b.tick = 40;
        for _ in 0..3 {
            assert_eq!(b.sentry_idle(1), Some((1, 12)));
        }
        assert_eq!(b.scenario_rng, rng);
        b.move_to(&[1], 8, 0);
        assert_eq!(b.sentry_idle(1), None);
    }

    #[test]
    fn parked_sentry_polls_independently_of_fire_and_direct_attack() {
        for direct in [false, true] {
            let mut b = runway(KIND_INFANTRY);
            assert!(b.reinforce_exact(unit(2, KIND_TANK, 3), MOBILITY_LAND));
            b.scenario_sleep(&[2]);
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 400,
                    targets: crate::battle::TARGETS_GROUND,
                    range_256: 5 * 256,
                    damage: 8,
                    rof: 30,
                    speed: 9,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_jumpjet(
                1,
                JumpjetProfile {
                    climb: 20,
                    balloon_hover: true,
                    guard_ticks: 90,
                    ..craft()
                }
            ));
            b.scenario_jumpjet_guard(1);
            if direct {
                b.attack(&[1], 2);
            }
            b.tick();
            assert_eq!(b.air_height(1), if direct { 20 } else { 0 });
            if direct {
                for stage in 0..=2 {
                    if stage > 0 {
                        b.tick();
                    }
                    assert_eq!(b.infantry_fire_stage(1), Some(stage));
                    assert_eq!(b.shots().iter().any(|s| s.from == 1), stage == 2);
                }
                b.tick();
                assert_eq!(b.infantry_fire_stage(1), None);
                continue;
            }
            let visit = b.agents[0].scan.visit;
            assert!((91..=93).contains(&visit));
            for step in 2..=visit {
                b.tick();
                let fired = b.shots().iter().find(|s| s.from == 1);
                if (46..=48).contains(&step) || (78..=80).contains(&step) {
                    let stage = if step < 78 { step - 46 } else { step - 78 };
                    assert_eq!(b.infantry_fire_stage(1), Some(stage as u16));
                }
                assert_eq!(fired.is_some(), matches!(step, 48 | 80));
                if let Some(shot) = fired {
                    assert_eq!(shot.effect.source_air_height, 0);
                }
                assert_eq!(b.air_height(1), 0);
            }
            assert!(b.units[1].hp < 400);
            b.tick();
            assert_eq!(b.air_height(1), 20);
        }
    }

    #[test]
    fn hover_fire_uses_subcells_and_the_building_centre() {
        let mut target = unit(2, KIND_BASE, 1);
        target.y = 1;
        let mut b = Battle::new(
            10,
            4,
            vec![unit(1, KIND_INFANTRY, 6), target],
            vec![false; 40],
        );
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: crate::battle::TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 8,
                rof: 30,
                speed: 9,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_jumpjet(1, craft()));
        assert!(b.set_mobility(1, MOBILITY_FLY));
        b.agents[0].motion.air_height = 500;
        b.agents[0].motion.jet_leg.to_spot = 4;
        let (distance, allowance) = b.jet_range(0, 1);
        assert_eq!((distance.isqrt(), allowance), (1357, 128));
        assert!(b.in_attack_range(0, 1, 5));
        b.agents[0].ballistics[0].style = 1;
        assert!(!b.in_attack_range(0, 1, 5));
        b.agents[0].ballistics[0].style = 0;
        b.agents[0].ballistics[0].minimum_256 = 1358;
        assert!(!b.in_attack_range(0, 1, 5));
        b.agents[0].ballistics[0].minimum_256 = 1357;
        assert!(b.in_attack_range(0, 1, 5));

        assert!(b.reserve_structure(2, 3, 2));
        let square = 1088_u64.pow(2) + 320_u64.pow(2);
        assert_eq!(b.jet_range(0, 1), (square, 320));
        b.agents[0].motion.air_height = 96;
        assert_eq!(b.jet_range(0, 1), (square + 96 * 96, 320));
    }

    #[test]
    fn only_the_defending_hover_guard_reselects_on_a_return_shot() {
        let mut b = Battle::new(
            10,
            1,
            vec![unit(1, KIND_INFANTRY, 1), unit(2, KIND_INFANTRY, 5)],
            vec![false; 10],
        );
        b.set_campaign(true);
        b.set_infantry_attack_ticks(14);
        for id in [1, 2] {
            assert!(b.configure_jumpjet(id, craft()));
            assert!(b.set_mobility(id, MOBILITY_FLY));
            let a = &mut b.agents[(id - 1) as usize];
            a.motion.air_height = 500;
            a.ground_guard = Some(crate::battle::targeting::GroundGuard::new(26));
            a.order = Order::Guard { target: 3 - id };
            a.scan.visit = 124;
            a.cooldown = 7;
        }
        b.tick = 117;
        let mut expected = b.scenario_rng.clone();
        b.answer_hover_fire(0, 2);
        b.answer_hover_fire(1, 3);
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        for _ in 0..2 {
            let spot = [2, 2, 3, 4][expected.range(0..=3) as usize];
            b.answer_hover_fire(1, 1);
            assert_eq!(b.agents[1].order, Order::Attack { target: 1 });
            assert_eq!(b.agents[1].motion.jet_leg.to_spot, spot);
            assert_eq!(b.agents[1].scan.visit, 124);
            assert_eq!(b.scenario_rng, expected);
            assert_eq!(b.jumpjet_samples(1).unwrap()[0], (0, 0));
        }
        b.tick = 124;
        b.visit_ground_guard(1);
        assert_eq!(b.agents[1].scan.visit, 138 + expected.range(0..=2));
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn guard_rechecks_on_rearm_without_delaying_liftoff() {
        let mut b = runway(KIND_INFANTRY);
        assert!(b.reinforce_exact(unit(2, KIND_TANK, 3), MOBILITY_LAND));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                guard_ticks: 26,
                ..craft()
            }
        ));
        b.scenario_jumpjet_guard(1);
        b.agents[0].order = Order::Guard { target: 2 };
        b.agents[0].cooldown = 24;
        b.tick = 54;
        b.poll_jumpjet_guard(0);
        assert_eq!(b.agents[0].scan.visit, 78);
        b.advance_jumpjet(0);
        assert_eq!(b.air_height(1), 0);
        b.tick += 1;
        b.advance_jumpjet(0);
        assert_eq!(b.air_height(1), 10);
        b.tick = 78;
        b.agents[0].cooldown = 0;
        let mut expected = b.scenario_rng.clone();
        let next = b.tick + 26 + expected.range(0..=2);
        b.visit_ground_guard(0);
        assert_eq!(b.agents[0].scan.visit, next);
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn guard_cell_follows_frame_order_and_only_subcell_consumes_a_draw() {
        let mut guard = unit(1, KIND_INFANTRY, 4);
        guard.y = 4;
        let mut b = Battle::new(9, 9, vec![guard], vec![false; 81]);
        for (tick, expected) in [(53, (1, -1)), (54, (1, 1)), (56, (1, 0))] {
            b.tick = tick;
            let mut expected_rng = b.scenario_rng.clone();
            let spot = [2, 2, 3, 4][expected_rng.range(0..=3) as usize];
            let station = b.open_hover_station(0).unwrap();
            assert_eq!((station.dx, station.dy), expected);
            assert_eq!(station.spot, spot);
            assert_eq!(b.scenario_rng, expected_rng);
        }
    }

    #[test]
    fn flight_fire_requires_a_continuous_action_on_the_same_target() {
        let mut b = runway(KIND_INFANTRY);
        assert!(b.configure_jumpjet(1, craft()));
        b.agents[0].motion.jet_leg.cruise = 30;
        b.agents[0].motion.jet_leg.velocity = 4;
        assert!(!b.flight_infantry_ready(0, 2, (0, 0)));
        assert_eq!(b.infantry_fire_stage(1), None);
        b.agents[0].motion.jet_leg.velocity = 3;
        assert!(!b.flight_infantry_ready(0, 2, (0, 0)));
        assert_eq!(b.infantry_fire_stage(1), Some(0));
        b.tick += 1;
        assert!(!b.flight_infantry_ready(0, 3, (2, 2)));
        assert_eq!(b.infantry_fire_stage(1), Some(0));
        b.tick += 1;
        assert!(!b.flight_infantry_ready(0, 3, (3, 3)));
        assert_eq!(b.infantry_fire_stage(1), Some(1));
        b.tick += 1;
        assert!(b.flight_infantry_ready(0, 3, (3, 3)));
        assert_eq!(b.infantry_fire_stage(1), Some(2));
    }

    #[test]
    fn airborne_guard_takes_one_seeded_free_station_and_holds_its_quarter_cell() {
        fn run(seed: u32, speed: u16) -> (i32, i32, i16, i16) {
            let mut guard = unit(1, KIND_INFANTRY, 4);
            guard.y = 4;
            let mut target = unit(2, KIND_TANK, 6);
            target.y = 4;
            let mut b = Battle::new(9, 9, vec![guard, target], vec![false; 81]);
            b.set_campaign(true);
            b.seed_scenario(seed);
            b.scenario_sleep(&[2]);
            assert!(b.configure_motion(1, 100));
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 400,
                    targets: crate::battle::TARGETS_GROUND,
                    range_256: 5 * 256,
                    damage: 8,
                    rof: 30,
                    speed: 9,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_jumpjet(
                1,
                JumpjetProfile {
                    climb: 20,
                    speed,
                    balloon_hover: true,
                    ..craft()
                }
            ));
            b.scenario_jumpjet_guard(1);
            let mut first_lift = 0;
            let mut releases = 0;
            for step in 1..=140 {
                b.tick();
                if b.air_height(1) > 0 && first_lift == 0 {
                    first_lift = step;
                }
                if b.shots().iter().any(|s| s.from == 1) {
                    assert_eq!(b.infantry_fire_stage(1), Some(2));
                    let leg = b.agents[0].motion.jet_leg;
                    assert!(leg.velocity * 10 <= leg.cruise);
                    releases += 1;
                }
                let u = b.units[0];
                let offset = b.drive_offsets_256(1).unwrap_or([(0, 0); 2]);
                if first_lift == 0 || step < first_lift + 13 || speed == 0 {
                    assert_eq!(
                        (
                            u.x * 256 + i32::from(offset[0].0),
                            u.y * 256 + i32::from(offset[0].1)
                        ),
                        (4 * 256, 4 * 256),
                        "seed {seed} speed {speed} lift {first_lift} step {step}: {:?}",
                        b.agents[0].motion.jet_leg
                    );
                }
                if first_lift != 0 && step == first_lift + 13 && speed != 0 {
                    assert_ne!(offset[0], offset[1]);
                    assert_eq!(b.layer_mark(40, MOBILITY_FLY), 0);
                    assert_eq!(
                        b.layer_mark(b.cell_index(u.x, u.y).unwrap(), MOBILITY_FLY),
                        1
                    );
                }
            }
            assert!((56..=60).contains(&first_lift));
            assert!(releases >= 2);
            assert_eq!(b.air_height(1), 500);
            let u = b.units[0];
            let samples = b.drive_offsets_256(1).unwrap_or([(0, 0); 2]);
            assert_eq!(samples[0], samples[1]);
            if speed != 0 {
                assert_eq!((u.x - 4).abs().max((u.y - 4).abs()), 1);
                assert_eq!((samples[0].0.abs(), samples[0].1.abs()), (64, 64));
            }
            (u.x, u.y, samples[0].0, samples[0].1)
        }
        assert_eq!(run(3, 30), run(3, 30));
        // Two distinct draws can legally select the same subcell.
        let stations: alloc::collections::BTreeSet<_> = (0..16).map(|seed| run(seed, 30)).collect();
        assert!(stations.len() >= 3);
        assert!(!stations.iter().any(|&(_, _, x, y)| (x, y) == (-64, -64)));
        assert_eq!(run(3, 0), (4, 4, 0, 0));
    }

    #[test]
    fn occupied_air_cell_blocks_lift_without_moving_or_cancelling_the_order() {
        let mut b = runway(KIND_TANK);
        assert!(b.configure_jumpjet(1, craft()));
        assert!(b.reinforce_exact(unit(2, KIND_TANK, 1), MOBILITY_FLY));
        b.move_to(&[1], 8, 0);
        assert!(!b.update_air_ground(1));
        b.resolve_movement();
        assert_eq!(b.move_zone_of(1), MoveZone::Ground);
        assert_eq!(b.air_height(1), 0);
        assert_eq!(b.units[0].x, 1);
        assert!(matches!(b.agents[0].order, Order::Move { .. }));
    }

    #[test]
    fn deployment_uses_the_ground_weapon_only_after_touchdown() {
        use crate::battle::{TARGETS_GROUND, WeaponSpec};
        let mut b = runway(KIND_TANK);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 8,
                rof: 4,
                speed: 12,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(WeaponSpec {
                    targets: TARGETS_GROUND,
                    range_256: 12 * 256,
                    damage: 100,
                    rof: 15,
                    verses: [1000; 11]
                }),
            }
        ));
        assert!(b.configure_jumpjet(
            1,
            JumpjetProfile {
                deploy_to_land: true,
                ..craft()
            }
        ));
        assert!(b.configure_stance(1, true));
        b.scenario_jumpjet_guard(1);
        for _ in 0..32 {
            b.tick();
            assert_eq!(b.air_height(1), 0);
        }
        b.move_to(&[1], 7, 0);
        b.tick();
        b.tick();
        assert_eq!(b.air_height(1), 10);
        b.stop(&[1]);
        for _ in 1..50 {
            b.tick();
        }
        assert!(b.toggle_stance(1));
        b.tick();
        assert_eq!(b.air_height(1), 490);
        assert!(!b.is_deployed(1));
        assert_eq!(b.agents[0].spec.unwrap().damage, 8);
        b.stop(&[1]);
        b.tick();
        assert_eq!(b.air_height(1), 500);
        assert!(b.toggle_stance(1));
        for _ in 0..49 {
            b.tick();
        }
        assert!(!b.is_deployed(1));
        assert_eq!(b.air_height(1), 10);
        b.tick();
        assert!(b.is_deployed(1));
        assert_eq!(b.air_height(1), 0);
        assert_eq!(b.agents[0].spec.unwrap().damage, 100);
        b.move_to(&[1], 7, 0);
        assert!(!b.is_deployed(1));
        assert_eq!(b.agents[0].spec.unwrap().damage, 8);
        b.tick();
        assert_eq!(b.air_height(1), 0);
        b.tick();
        assert_eq!(b.air_height(1), 10);
    }

    #[test]
    fn anti_air_tracks_live_layer_and_freezes_event_heights() {
        let mut b = Battle::new(
            5,
            1,
            vec![unit(1, KIND_TANK, 1), unit(2, KIND_INFANTRY, 3)],
            vec![false; 5],
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 400,
                targets: TARGETS_AIR,
                range_256: 5 * 256,
                damage: 10,
                rof: 4,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_jumpjet(
            2,
            JumpjetProfile {
                climb: 20,
                balloon_hover: true,
                ..craft()
            }
        ));
        assert!(!b.can_engage_target(0, 1));
        assert!(b.update_air_ground(2));
        assert_eq!(b.agents[1].mobility, MOBILITY_FLY);
        assert!(!b.can_engage_target(0, 1));
        assert!(b.set_air_height(2, 207));
        assert!(!b.can_engage_target(0, 1));
        assert!(b.set_air_height(2, 208));
        assert!(b.can_engage_target(0, 1));
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.set_air_height(1, 320));
        b.attack(&[1], 2);
        b.tick();
        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
        assert_eq!(shot.effect.source_air_height, 320);
        assert_eq!(shot.effect.target_air_height, 228);
        let impact = b.impacts().iter().find(|s| s.from == 1).unwrap();
        assert_eq!(impact.effect.target_air_height, 228);
        assert!(b.set_air_height(1, 420));
        assert!(b.update_air_ground(2));
        assert_eq!(b.air_height(2), 248);
        assert_eq!(
            b.shots()
                .iter()
                .find(|s| s.from == 1)
                .unwrap()
                .effect
                .source_air_height,
            320
        );
        assert_eq!(
            b.impacts()
                .iter()
                .find(|s| s.from == 1)
                .unwrap()
                .effect
                .target_air_height,
            228
        );
    }
}
