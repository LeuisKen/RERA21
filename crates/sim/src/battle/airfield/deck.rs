//! Carrier aircraft share fixed-wing motion and ballistic launch samples.
//! A carrier's berth follows the ship. It never reserves an airport pad.
use super::{
    Battle, CELL, CLIMB, FINAL_APPROACH, FixedWingProfile, Heading, Leg, Order, bearing,
    displacement, separation, turret,
};
use crate::battle::{MOBILITY_FLY, MOBILITY_LAND};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeckPhase {
    Forming,
    Assembling,
    /// A formation waypoint has resolved to a landing surface. The
    /// aircraft still belongs to the active formation until reassigned.
    Settling,
    /// An interrupted landing still follows its ship until Attack
    /// designates a new flight path.
    Rejoin,
    Depart,
    Designate,
    Approach(u32),
    Retry(u32),
    Check,
    Release,
    Pass,
    Clear(u32),
    Egress(u32),
    Returning,
    Docked,
}

impl DeckPhase {
    pub(super) fn can_fire(self) -> bool {
        matches!(self, Self::Release | Self::Pass)
    }
}

impl super::Flight {
    /// The point that this flight keeps free for itself.
    pub(super) fn move_goal(&self) -> Option<(i32, i32)> {
        match self.leg {
            Leg::Deck(
                DeckPhase::Forming
                | DeckPhase::Assembling
                | DeckPhase::Settling
                | DeckPhase::Egress(_),
            ) => self.approach,
            _ => self.waypoint_center(),
        }
    }

    /// The last accepted destination wins. A hangar order replaces the
    /// flight's proposed turn from the same pose, without rotating twice.
    fn assign_deck_goal(
        &mut self,
        u: super::super::Unit,
        goal: (i32, i32),
        step: u16,
        landing: Option<u16>,
    ) {
        if let Some((course, mount)) = self.deck_pose {
            self.course = course;
            self.mount = mount;
        }
        let x = u.x * CELL + i32::from(self.offset.0);
        let y = u.y * CELL + i32::from(self.offset.1);
        self.steer_deck((x, y), goal, step, landing);
        if self.deck_pose.is_some() {
            self.mount.advance();
        }
    }

    /// An aircraft can keep sight of a nearby point behind it while the
    /// airframe finishes its current turn. Only the mount takes the deck
    /// facing during the last cell of an approach.
    fn steer_deck(
        &mut self,
        position: (i32, i32),
        waypoint: (i32, i32),
        step: u16,
        landing: Option<u16>,
    ) {
        let (dx, dy) = (waypoint.0 - position.0, waypoint.1 - position.1);
        let desired = bearing(dx, dy);
        let distance = separation(dx, dy);
        if can_bank(self.course.raw(), desired, distance) {
            self.course.set(desired, step);
        }
        self.mount
            .set(landing.filter(|_| distance < CELL).unwrap_or(desired), step);
    }
}

impl super::AirTraffic {
    pub(in crate::battle) fn update_deck_claim(
        &mut self,
        id: u32,
        old: Option<(i32, i32)>,
        new: Option<(i32, i32)>,
    ) {
        if old == new {
            return;
        }
        if let Some(point) = old {
            self.deck_claims.remove(&(point, id));
        }
        if let Some(point) = new {
            self.deck_claims.insert((point, id));
        }
    }

    pub(in crate::battle) fn release_deck_claim(&mut self, id: u32) {
        if !self.deck_claims.is_empty()
            && let Some(craft) = self.aircraft.get(&id)
            && let Some(point) = craft.state.move_goal()
        {
            self.deck_claims.remove(&(point, id));
        }
    }
}

impl Battle {
    /// Ship movement reserves the next cell before leaving the old one.
    /// Flight orders use the cell under the deck, while launch and recovery
    /// keep the exact position within that cell.
    pub(in crate::battle) fn deck_cell([x, y, _]: [i32; 3]) -> (i32, i32) {
        (
            (x + CELL / 2).div_euclid(CELL),
            (y + CELL / 2).div_euclid(CELL),
        )
    }

    /// The catapult starts at the host, with no horizontal thrust yet.
    pub fn start_deck_flight(&mut self, id: u32, rule: FixedWingProfile) -> bool {
        let Some(home) = self.sortie_home(id).and_then(|host| self.index_of(host)) else {
            return false;
        };
        if rule.speed == 0 || rule.flight_level == 0 || !self.configure_fixed_wing(id, rule, None) {
            return false;
        }
        let i = self.index_of(id).unwrap();
        let u = self.units[i];
        let center @ [hx, hy, hz] = self.object_center_256(home);
        let column = Self::deck_cell(center);
        let offset = if (u.x, u.y) == column {
            ((hx - u.x * CELL) as i16, (hy - u.y * CELL) as i16)
        } else {
            (0, 0)
        };
        let clearance = (hz - self.floor_at_offset(i, offset).0).max(0) as u32;
        let host = self.units[home];
        let heading = self
            .body_yaw32(host.id)
            .map_or_else(Heading::default, Heading::from_yaw);
        let f = &mut self.airfield.aircraft.get_mut(&id).unwrap().state;
        let prior = f.move_goal();
        f.deck_pose = None;
        f.leg = Leg::Deck(DeckPhase::Forming);
        // The launch inherits the deck's heading. The hold points, in
        // contrast, are adjacent map cells and do not rotate with the hull.
        f.course = heading;
        f.enter_check = 0;
        f.approach = Some((column.0 * CELL, (column.1 - 1) * CELL));
        f.mount = f.course;
        f.previous_yaw = f.mount.yaw();
        f.offset = offset;
        f.height = clearance
            .saturating_add(CLIMB)
            .min(u32::from(rule.flight_level));
        f.previous_position = [
            u.x * CELL + i32::from(offset.0),
            u.y * CELL + i32::from(offset.1),
            f.height as i32,
        ];
        f.lift = 1;
        self.agents[i].motion.air_height = f.height;
        self.agents[i].order = Order::Idle;
        let next = f.move_goal();
        self.airfield.update_deck_claim(id, prior, next);
        true
    }

    /// The carrier can direct a descending formation member back into the
    /// air before that member takes its next motion sample.
    pub fn resume_deck_formation(&mut self, id: u32) {
        let Some(a) = self.airfield.aircraft.get_mut(&id) else {
            return;
        };
        if a.state.leg != Leg::Deck(DeckPhase::Settling) {
            return;
        }
        a.state.leg = Leg::Deck(DeckPhase::Assembling);
        a.state.lift = 0;
        a.state.thrust = Default::default();
        self.assemble_deck_flight(id);
    }

    /// The hangar releases waiting aircraft to form up while it launches
    /// the remaining berths. This transition is driven by the service visit.
    pub fn assemble_deck_flight(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        let host = self.agents[i].sortie_home;
        let Some(home) = self.index_of(host) else {
            return;
        };
        let column = Self::deck_cell(self.object_center_256(home));
        let Some(a) = self.airfield.aircraft.get_mut(&id) else {
            return;
        };
        let prior = a.state.move_goal();
        if a.state.leg == Leg::Deck(DeckPhase::Forming) {
            a.state.leg = Leg::Deck(DeckPhase::Assembling);
            a.state.lift = 1;
            a.state.height = a
                .state
                .height
                .saturating_add(CLIMB)
                .min(u32::from(a.rule.flight_level));
            self.agents[i].motion.air_height = a.state.height;
        }
        if a.state.leg == Leg::Deck(DeckPhase::Assembling) {
            let pos = self.units[i];
            let x = pos.x * CELL + i32::from(a.state.offset.0);
            let y = pos.y * CELL + i32::from(a.state.offset.1);
            let goal = (column.0 * CELL, (column.1 + 1) * CELL);
            a.state.approach = Some(goal);
            a.state.steer_deck((x, y), goal, a.rule.turn_step32, None);
            self.airfield.update_deck_claim(id, prior, Some(goal));
        }
    }

    pub(in crate::battle) fn deck_aircraft(&self, id: u32) -> bool {
        self.airfield
            .aircraft
            .get(&id)
            .is_some_and(|a| matches!(a.state.leg, Leg::Deck(_)))
    }

    /// A recalled aircraft remains available until the hangar takes it.
    /// Keep its flight path, weapon cooldown and magazine through reassignment.
    pub(in crate::battle) fn resume_deck_attack(
        &mut self,
        i: usize,
        host: u32,
        target: u32,
    ) -> bool {
        let id = self.units[i].id;
        let Some(craft) = self.airfield.aircraft.get(&id) else {
            return true;
        };
        let Leg::Deck(phase) = craft.state.leg else {
            return true;
        };
        if !matches!(phase, DeckPhase::Returning | DeckPhase::Docked) {
            return !matches!(phase, DeckPhase::Clear(_) | DeckPhase::Egress(_));
        }
        if self.agents[i].naval.ammo == 0 || !self.wing_order_active(host, target) {
            return false;
        }
        let f = &mut self.airfield.aircraft.get_mut(&id).unwrap().state;
        if phase == DeckPhase::Docked {
            // The airframe has physically stopped, but berth service has
            // yet to remove it. A climb here starts from rest.
            f.thrust = Default::default();
            f.lift = 0;
            f.delta = (0, 0);
        }
        // An airborne return keeps braking towards its host while the
        // replacement mission is admitted. A parked craft lifts from rest.
        f.leg = Leg::Deck(if phase == DeckPhase::Returning {
            DeckPhase::Rejoin
        } else {
            DeckPhase::Assembling
        });
        f.target = target;
        f.approach = None;
        f.enter_check = 0;
        true
    }

    /// A completed pass receives at most one map-edge order.
    pub fn deck_needs_egress(&self, id: u32) -> bool {
        self.airfield
            .aircraft
            .get(&id)
            .is_some_and(|a| matches!(a.state.leg, Leg::Deck(DeckPhase::Clear(0))))
    }

    pub fn route_deck_egress(&mut self, id: u32, edge: (i32, i32), recall: u32) {
        let Some(a) = self.airfield.aircraft.get_mut(&id) else {
            return;
        };
        if a.state.leg == Leg::Deck(DeckPhase::Clear(0)) {
            a.state.leg = Leg::Deck(DeckPhase::Egress(recall));
            let goal = (edge.0.saturating_mul(CELL), edge.1.saturating_mul(CELL));
            a.state.approach = Some(goal);
            // The first move step accepts the destination. The next one
            // resolves it against the landing zone and starts the visit clock.
            a.state.enter_check = self.tick.saturating_add(2);
            self.airfield.update_deck_claim(id, None, Some(goal));
        }
    }

    pub(in crate::battle) fn next_deck_move(&mut self) -> u32 {
        // The session binds [Move].Rate in minutes. Standalone simulations
        // without a rule set use the same .016-minute movement default.
        const DEFAULT_MOVE: u32 = 16 * 60 * crate::time::BASE_TICKS_PER_SECOND / 1000;
        let period = self.ground_move_ticks.unwrap_or(DEFAULT_MOVE);
        self.tick.saturating_add(self.next_mission_interval(period))
    }

    /// A sortie can share a launch platform or a parked sortie. The deck
    /// supplies the landing surface even when the underlying cell is water.
    /// An ordinary destination requires free ground and an unclaimed column.
    fn waypoint_open(&self, id: u32, x: i32, y: i32, home: Option<(i32, i32)>) -> bool {
        let Some(cell) = self.cell_index(x, y) else {
            return false;
        };
        if !self.cell_playable(x, y) || !self.terrain_passable_at(cell, MOBILITY_FLY) {
            return false;
        }
        if home == Some((x, y)) {
            return true;
        }
        if let Some(mark) = self.layer_mark(cell, MOBILITY_LAND).checked_sub(1) {
            let i = mark as usize;
            return self.units[i].hp > 0
                && (self.agents[i].sortie_home != 0
                    || (self.agents[i].wing_slots != 0
                        && Self::deck_cell(self.object_center_256(i)) == (x, y)));
        }
        if let Some(mark) = self.layer_mark(cell, MOBILITY_FLY).checked_sub(1) {
            let i = mark as usize;
            if self.units[i].id != id {
                return self.units[i].hp > 0
                    && self.agents[i].sortie_home != 0
                    && self.agents[i].motion.air_height == 0;
            }
            if self.air_transit.contains_key(&cell) {
                return false;
            }
        }
        if !self.terrain_passable_at(cell, MOBILITY_LAND) {
            return false;
        }
        let waypoint = (x * CELL, y * CELL);
        self.airfield
            .deck_claims
            .range((waypoint, 0)..=(waypoint, u32::MAX))
            .all(|&(_, owner)| owner == id)
    }

    pub(in crate::battle) fn landing_waypoint(
        &mut self,
        id: u32,
        requested: (i32, i32),
    ) -> (i32, i32) {
        let (x, y) = (requested.0 / CELL, requested.1 / CELL);
        // A ship reserves its next path cell before the hull crosses the
        // boundary. Sample the flight's own deck once for the entire search.
        let home = self
            .sortie_home(id)
            .and_then(|host| self.index_of(host))
            .filter(|&i| self.units[i].hp > 0 && self.agents[i].wing_slots != 0)
            .map(|i| Self::deck_cell(self.object_center_256(i)));
        if self.waypoint_open(id, x, y, home) {
            return requested;
        }
        // The air mission examines eight bearings per ring, including
        // the origin. Only the starting bearing consumes a scenario draw.
        const LANDING_RINGS: i32 = 32;
        let mut previous = Some((x, y));
        for radius in 0..LANDING_RINGS {
            let first = self.scenario_rng.range(0..=7) as u16;
            for step in 0..8 {
                let (dx, dy) = displacement(((first + step) & 7) << 13, radius);
                let point = (x + dx, y + dy);
                if previous == Some(point) {
                    continue;
                }
                previous = Some(point);
                if self.waypoint_open(id, point.0, point.1, home) {
                    return (point.0 * CELL, point.1 * CELL);
                }
            }
        }
        requested
    }

    /// Validate the destination before sampling the next Move interval.
    /// Each ring consumes one direction even if its first candidate succeeds.
    fn visit_deck_move(&mut self, id: u32, f: &mut super::Flight) {
        if self.tick >= f.enter_check
            && let Some(goal) = f.approach
        {
            f.approach = Some(self.landing_waypoint(id, goal));
            // Subsequent formation searches also traverse the two dispatch visits.
            f.enter_check = self.next_deck_move().saturating_add(2);
        }
    }

    /// A completed strafing run clears the victim by the primary weapon's
    /// reach plus four cells of run-out at full speed. A revoked attack
    /// before release can turn for the ship immediately.
    pub fn recover_deck_flight(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let Some(home) = self.index_of(self.agents[i].sortie_home) else {
            return false;
        };
        let [hx, hy, _] = self.object_center_256(home);
        let Some(a) = self.airfield.aircraft.get_mut(&id) else {
            return false;
        };
        let Leg::Deck(phase) = a.state.leg else {
            return false;
        };
        let prior = a.state.move_goal();
        match phase {
            DeckPhase::Docked => return true,
            DeckPhase::Clear(_) | DeckPhase::Egress(_) | DeckPhase::Returning => return false,
            DeckPhase::Pass if self.agents[i].naval.ammo == 0 => {
                let speed = (i32::from(a.rule.speed) * CELL / 100).clamp(1, 255);
                let range = self.agents[i].spec.as_ref().map_or(0, |s| s.range_256);
                let travel = range.max(0).saturating_add(4 * CELL) / speed;
                a.state.leg = Leg::Deck(DeckPhase::Clear(travel as u32));
            }
            _ => {
                a.state.leg = Leg::Deck(DeckPhase::Returning);
                a.state.enter_check = 0;
                let landing = u16::from(self.airfield.pose_dir & 7) << 13;
                a.state.assign_deck_goal(
                    self.units[i],
                    (hx, hy),
                    a.rule.turn_step32,
                    Some(landing),
                );
            }
        }
        self.airfield.update_deck_claim(id, prior, None);
        self.agents[i].order = Order::Idle;
        false
    }

    pub(super) fn advance_deck_flight(&mut self, i: usize, mut phase: DeckPhase) {
        let unit = self.units[i];
        let Some(home) = self.index_of(self.agents[i].sortie_home) else {
            return;
        };
        let a = &self.airfield.aircraft[&unit.id];
        let (rule, mut f) = (a.rule, a.state);
        let prior = f.move_goal();
        let px = unit.x * CELL + i32::from(f.offset.0);
        let py = unit.y * CELL + i32::from(f.offset.1);
        f.previous_position = [px, py, f.height as i32];
        f.sample_mount(rule);
        let speed = (i32::from(rule.speed) * CELL / 100).clamp(1, 255);
        let [hx, hy, hz] = self.object_center_256(home);
        let mut waypoint = None;
        let mut distance = u32::MAX;
        let mut braking = 0;
        match phase {
            DeckPhase::Docked => return,
            DeckPhase::Clear(left) if left > 0 => {
                if left == 1 {
                    // The hangar replaces a lost objective with the host.
                    // Its position can change during the run-out.
                    waypoint = if self
                        .index_of(f.target)
                        .is_some_and(|j| self.units[j].hp > 0)
                        || f.target == 0
                    {
                        f.approach
                    } else {
                        Some((hx, hy))
                    };
                }
                phase = DeckPhase::Clear(left - 1);
            }
            DeckPhase::Egress(recall) if self.tick < recall => {
                self.visit_deck_move(unit.id, &mut f);
                waypoint = f.approach;
            }
            DeckPhase::Clear(_) | DeckPhase::Egress(_) | DeckPhase::Returning => {
                // A recall is a new Move mission, even when the landing
                // surface is already in sight. Once accepted it follows the
                // live ship, without repeating the formation search.
                if phase != DeckPhase::Returning || f.enter_check == 0 {
                    f.enter_check = self.next_deck_move();
                }
                phase = DeckPhase::Returning;
                distance = separation(hx - px, hy - py) as u32;
                braking = rule.slowdown_distance;
                waypoint = Some((hx, hy));
            }
            _ => {
                let aim = match self.agents[i].order {
                    Order::Attack { target } => self.index_of(target).and_then(|ti| {
                        let [x, y, _] = self.object_center_256(ti);
                        self.select_engage_weapon(i, ti)
                            .map(|(slot, w)| (target, x, y, slot, w.range_256))
                    }),
                    Order::AttackGround { x, y, .. } => self
                        .ground_weapon(i, x, y)
                        .map(|(slot, w)| (0, x * CELL, y * CELL, slot, w.range_256)),
                    _ => None,
                };
                // The current step still uses the previous waypoint for
                // thrust. The Move visit changes the next step's destination.
                if matches!(
                    phase,
                    DeckPhase::Forming | DeckPhase::Assembling | DeckPhase::Settling
                ) {
                    if let Some((x, y)) = f.approach {
                        distance = separation(x - px, y - py) as u32;
                        braking = rule.slowdown_distance;
                    }
                    let moving = phase == DeckPhase::Forming || f.enter_check != 0;
                    if moving && aim.is_none() {
                        self.visit_deck_move(unit.id, &mut f);
                    }
                    // Accepting Attack leaves the current formation point
                    // active until the mission selects its destination.
                    if matches!(phase, DeckPhase::Assembling | DeckPhase::Settling) {
                        waypoint = f.approach;
                    }
                }
                if matches!(phase, DeckPhase::Rejoin | DeckPhase::Depart) {
                    distance = separation(hx - px, hy - py) as u32;
                    braking = rule.slowdown_distance;
                }
                if let Some((target, x, y, slot, range)) = aim {
                    // A new sight does not turn a committed approach. Follow
                    // the navigation object until the flight accepts a new run.
                    if matches!(
                        phase,
                        DeckPhase::Designate | DeckPhase::Depart | DeckPhase::Retry(0 | 1)
                    ) {
                        f.target = target;
                        f.approach = Some((x, y));
                    } else if f.target != 0
                        && let Some(ti) = self.index_of(f.target)
                    {
                        let [nx, ny, _] = self.object_center_256(ti);
                        f.approach = Some((nx, ny));
                    }
                    let (dx, dy) = (x - px, y - py);
                    let in_range = separation(dx, dy) <= range;
                    let aligned = phase != DeckPhase::Check
                        || self.agents[i].ballistics[usize::from(slot)].omni_fire
                        || turret::within_fire_arc(f.mount.raw(), bearing(dx, dy), false);
                    // The attack mission schedules an approach visit before
                    // testing the firing arc. Missing that arc costs another
                    // run, even when the weapon remains in range throughout.
                    phase = match phase {
                        DeckPhase::Forming | DeckPhase::Assembling | DeckPhase::Settling => {
                            DeckPhase::Designate
                        }
                        DeckPhase::Rejoin => DeckPhase::Depart,
                        DeckPhase::Designate | DeckPhase::Depart | DeckPhase::Retry(0 | 1) => {
                            DeckPhase::Approach(self.attack_delay(rule))
                        }
                        DeckPhase::Retry(left) => DeckPhase::Retry(left - 1),
                        DeckPhase::Approach(left) if left > 1 => DeckPhase::Approach(left - 1),
                        DeckPhase::Approach(_) if in_range => DeckPhase::Check,
                        DeckPhase::Check | DeckPhase::Release if !in_range => {
                            DeckPhase::Approach(0)
                        }
                        DeckPhase::Check if !aligned => {
                            DeckPhase::Retry(3 * crate::time::BASE_TICKS_PER_SECOND)
                        }
                        DeckPhase::Check => DeckPhase::Release,
                        DeckPhase::Pass if !in_range => DeckPhase::Designate,
                        other => other,
                    };
                    // The aircraft clears a missed approach before banking
                    // back. Its sight can already turn toward the target
                    // during that run-out. Freeze both goals during release.
                    if phase == DeckPhase::Depart {
                        waypoint = Some((hx, hy));
                    } else if phase != DeckPhase::Designate && !phase.can_fire() {
                        waypoint = f.approach;
                    }
                }
            }
        }

        // An undirected craft still belongs at its host until the hangar
        // orders formation. It must not race away while other bays launch.
        let waiting = phase == DeckPhase::Forming && f.lift >= 2;
        let close = distance <= FINAL_APPROACH
            && (distance <= speed as u32 || distance.saturating_mul(10) < braking);
        let settling = phase == DeckPhase::Settling;
        let descending = waiting || settling || (phase == DeckPhase::Returning && close);
        let world = self.floor_at_offset(i, f.offset).0 + f.height as i32;
        let (dx, dy) = if settling {
            // Coasting and centring are successive operations. Projecting
            // the correction after the drift also preserves diagonal speed.
            let drift = f.thrust.coast(speed);
            f.course.advance();
            let (dx, dy) = displacement(f.course.raw(), drift);
            let (x, y) = f.approach.unwrap_or((hx, hy));
            let correction = center_step(x - px - dx, y - py - dy);
            (dx + correction.0, dy + correction.1)
        } else if descending {
            ((hx - px).clamp(-5, 5), (hy - py).clamp(-5, 5))
        } else if f.lift >= 2 {
            let velocity = f.thrust.advance(speed, distance, braking);
            f.course.advance();
            displacement(f.course.raw(), velocity)
        } else {
            (0, 0)
        };
        f.lift = f.lift.saturating_add(1);
        let (nx, ny) = (px + dx, py + dy);
        let (x, y) = ((nx + 128).div_euclid(CELL), (ny + 128).div_euclid(CELL));
        if self.move_airframe_column(i, x, y) {
            f.offset = ((nx - x * CELL) as i16, (ny - y * CELL) as i16);
            f.delta = (dx as i16, dy as i16);
        } else {
            f.delta = (0, 0);
        }
        f.deck_pose = Some((f.course, f.mount));
        if let Some(goal) = waypoint {
            // Steering prepares the next step from the accepted position.
            // A rejected column move leaves the aircraft where it started.
            let position = (px + i32::from(f.delta.0), py + i32::from(f.delta.1));
            // A Move visit can replace the goal after the current thrust
            // sample. The new destination sets the next requested altitude.
            if phase == DeckPhase::Assembling {
                let remaining = separation(goal.0 - position.0, goal.1 - position.1) as u32;
                if remaining <= FINAL_APPROACH && remaining.saturating_mul(10) < braking {
                    f.thrust.reduce_for_approach();
                    phase = DeckPhase::Settling;
                }
            }
            let landing = (phase == DeckPhase::Returning)
                .then_some(u16::from(self.airfield.pose_dir & 7) << 13);
            f.steer_deck(position, goal, rule.turn_step32, landing);
        }
        f.mount.advance();
        let floor = self.floor_at_offset(i, f.offset).0;
        let goal = if settling {
            floor
        } else if descending {
            hz
        } else {
            floor + i32::from(rule.flight_level)
        };
        let altitude = super::approach_level(world, goal);
        f.height = (altitude - floor).max(0) as u32;
        if descending
            && phase == DeckPhase::Returning
            && altitude == hz
            && (px + i32::from(f.delta.0), py + i32::from(f.delta.1)) == (hx, hy)
        {
            phase = DeckPhase::Docked;
        }
        f.leg = Leg::Deck(phase);
        self.airfield
            .update_deck_claim(unit.id, prior, f.move_goal());
        self.agents[i].motion.air_height = f.height;
        self.airfield.aircraft.get_mut(&unit.id).unwrap().state = f;
    }
}

pub(super) fn center_step(dx: i32, dy: i32) -> (i32, i32) {
    const STEP: i32 = 5;
    if separation(dx, dy) <= STEP {
        (dx, dy)
    } else {
        displacement(bearing(dx, dy), STEP)
    }
}

pub(super) fn can_bank(course: u16, desired: u16, distance: i32) -> bool {
    const EIGHTH_TURN: u16 = 1 << 13;
    distance > 3 * CELL || (course.wrapping_sub(desired) as i16).unsigned_abs() <= EIGHTH_TURN
}

#[cfg(test)]
mod tests;
