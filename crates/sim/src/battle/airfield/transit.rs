//! Flights to a point on the map. Only some aircraft go home to an airfield.
//! The others land at the point, stop above it or circle around it.
use super::{
    AirTraffic, Battle, CELL, FINAL_APPROACH, FixedWingProfile, Flight, Leg, Order, center_step,
};
use crate::battle::{
    MOBILITY_LAND,
    turret::{DriveTurn, YAW_CIRCLE},
};

/// Where an aircraft without orders can end its flight.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Landing {
    /// On a berth of an airfield. The aircraft is lost if its owner has none.
    #[default]
    Airfield,
    /// On the ground below its waypoint.
    Ground,
    /// Nowhere. It stays in the air.
    Never(Passing),
}

/// When an aircraft that never lands crosses its waypoint at full speed and
/// turns back. Otherwise it stops there.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Passing {
    #[default]
    Never,
    /// As long as it has ammunition for another attack run.
    Loaded,
    Always,
}

impl FixedWingProfile {
    /// Lepton per step at full speed.
    fn stride(&self) -> u32 {
        (u32::from(self.speed) * CELL as u32 / 100).clamp(1, 255)
    }

    /// The distance from the waypoint at which the aircraft starts to brake.
    fn braking(&self, ammo: u16) -> u32 {
        match self.landing {
            Landing::Never(Passing::Always) => 0,
            Landing::Never(Passing::Loaded) if ammo != 0 => 0,
            _ => self.slowdown_distance,
        }
    }

    /// The width of a full turn at full speed. A waypoint within it can stay
    /// out of reach forever.
    fn turning_circle(&self) -> u32 {
        let steps = u32::from(YAW_CIRCLE) / u32::from(self.turn_step32.max(1));
        self.stride() * steps * 113 / 355
    }

    pub(super) fn passes_waypoint(&self) -> bool {
        self.landing == Landing::Never(Passing::Always)
    }
}

impl Flight {
    pub(super) fn waypoint_center(&self) -> Option<(i32, i32)> {
        self.waypoint.map(|(x, y)| (x * CELL, y * CELL))
    }

    /// An aircraft that arrives in the air stays where it is until its first
    /// order.
    pub(super) fn waits(&self) -> bool {
        self.leg == Leg::Holding && self.waypoint.is_none()
    }

    /// On the way to a point on the map, or above it.
    pub(super) fn in_transit(&self) -> bool {
        self.target == 0 && matches!(self.leg, Leg::Outbound | Leg::Holding)
    }

    pub(super) fn transit_braking(&self, rule: &FixedWingProfile) -> u32 {
        match self.leg {
            Leg::Returning | Leg::Egress { .. } => rule.slowdown_distance,
            _ if self.in_transit() => rule.braking(self.ammo),
            _ => 0,
        }
    }
}

impl AirTraffic {
    /// Whether an airplane ends its flights on an airfield, or `None` for any
    /// other unit.
    pub(in crate::battle) fn homing(&self, id: u32) -> Option<bool> {
        Some(self.aircraft.get(&id)?.rule.landing == Landing::Airfield)
    }
}

impl Battle {
    /// Set up an aircraft of a reinforcement. It is already at its flight
    /// level if it arrives outside the play area, and on the ground otherwise.
    /// A team gives it an order later. Without a team it has to find a berth.
    pub fn deliver_aircraft(&mut self, id: u32, heading: u8, assigned: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        let yaw = DriveTurn::yaw_from_raw(u16::from(heading) << 8);
        if !self.airfield.seed_yaw(id, yaw) {
            return false;
        }
        if self.cell_playable(u.x, u.y) {
            return true;
        }
        let craft = self.airfield.aircraft.get_mut(&id).unwrap();
        let f = &mut craft.state;
        f.leg = if assigned || craft.rule.landing != Landing::Airfield {
            Leg::Holding
        } else {
            Leg::Returning
        };
        f.height = u32::from(craft.rule.flight_level);
        f.previous_position = [u.x * CELL, u.y * CELL, f.height as i32];
        // The climb is over, so the first order can take effect at once.
        f.lift = 2;
        self.agents[i].motion.air_height = f.height;
        true
    }

    /// The team of these aircraft is over. A fighter that still waits outside
    /// the play area for its first order goes home.
    pub fn dismiss_aircraft(&mut self, ids: &[u32]) {
        for id in ids {
            if let Some(craft) = self.airfield.aircraft.get_mut(id)
                && craft.state.leg == Leg::Holding
                && craft.rule.landing == Landing::Airfield
            {
                craft.state.leg = Leg::Returning;
            }
        }
    }

    /// Whether an aircraft of a team has come home before its move line was
    /// complete. The team sends it out again.
    pub fn script_flight_home(&self, id: u32) -> bool {
        self.airfield.homing(id) == Some(true) && !self.aircraft_airborne(id) && self.order_idle(id)
    }

    /// Accept a new waypoint. An aircraft that lands or stops there needs a
    /// free cell of its own. A waypoint outside the play area only gives the
    /// direction in which to leave.
    pub(super) fn admit_waypoint(
        &mut self,
        i: usize,
        f: &mut Flight,
        rule: &FixedWingProfile,
        goal: (i32, i32),
    ) -> (i32, i32) {
        if rule.landing == Landing::Airfield || f.waypoint == Some(goal) {
            return goal;
        }
        let goal = self.free_waypoint(self.units[i].id, goal);
        f.waypoint = Some(goal);
        self.agents[i].order = Order::Move {
            x: goal.0,
            y: goal.1,
        };
        goal
    }

    fn free_waypoint(&mut self, id: u32, goal: (i32, i32)) -> (i32, i32) {
        if !self.cell_playable(goal.0, goal.1) {
            return goal;
        }
        let (x, y) = self.landing_waypoint(id, (goal.0 * CELL, goal.1 * CELL));
        (x / CELL, y / CELL)
    }

    /// End a flight whose order is gone.
    pub(super) fn stand_down(
        &mut self,
        i: usize,
        f: &mut Flight,
        rule: &FixedWingProfile,
        (px, py): (i32, i32),
    ) {
        if rule.landing == Landing::Airfield {
            f.leg = Leg::Returning;
            f.home = self.available_berth(i, px, py, f.home);
            return;
        }
        let u = self.units[i];
        f.leg = Leg::Holding;
        f.waypoint = Some(self.free_waypoint(u.id, (u.x, u.y)));
    }

    /// An aircraft above its level has to come down. Meanwhile it also moves
    /// straight toward its waypoint.
    pub(super) fn sink_toward(
        &self,
        i: usize,
        (x, y): (i32, i32),
        point: (i32, i32),
        level: i32,
    ) -> (i32, i32) {
        let u = self.units[i];
        let offset = ((x - u.x * CELL) as i16, (y - u.y * CELL) as i16);
        if level <= self.floor_at_offset(i, offset).0 {
            return (x, y);
        }
        let step = center_step(point.0 - x, point.1 - y);
        (x + step.0, y + step.1)
    }

    /// End the order of a flight that has reached its waypoint. The aircraft
    /// then goes home, lands, stops or circles. Returns whether it stops here.
    ///
    /// Within the last tenth of the braking distance an aircraft counts as
    /// above the point. One that does not brake arrives with its next step.
    pub(super) fn end_transit(
        &mut self,
        i: usize,
        f: &mut Flight,
        rule: &FixedWingProfile,
        distance: u32,
    ) -> bool {
        if !f.in_transit() {
            return false;
        }
        let braking = rule.braking(f.ammo);
        let above = distance <= FINAL_APPROACH
            && (distance <= rule.stride() || distance.saturating_mul(10) < braking);
        match rule.landing {
            Landing::Never(_) => {
                if f.leg == Leg::Outbound && distance <= rule.turning_circle() {
                    f.leg = Leg::Holding;
                    self.agents[i].order = Order::Idle;
                }
                return above && braking != 0;
            }
            _ if !above => return false,
            Landing::Ground => {
                if !self.renew_waypoint(i, f) {
                    f.leg = Leg::Settling;
                    self.agents[i].order = Order::Idle;
                }
            }
            Landing::Airfield => {
                self.agents[i].order = Order::Idle;
                let [x, y, _] = f.previous_position;
                self.stand_down(i, f, rule, (x, y));
                f.enter_check = self.tick.saturating_add(2);
            }
        }
        true
    }

    /// Look for another cell if somebody has taken the waypoint.
    fn renew_waypoint(&mut self, i: usize, f: &mut Flight) -> bool {
        let Some(goal) = f.waypoint else { return false };
        let next = self.free_waypoint(self.units[i].id, goal);
        if next == goal {
            return false;
        }
        f.waypoint = Some(next);
        if f.leg == Leg::Outbound {
            self.agents[i].order = Order::Move {
                x: next.0,
                y: next.1,
            };
        }
        true
    }

    /// An aircraft that descends climbs again if a unit has moved below it.
    pub(super) fn keeps_settling(&mut self, i: usize, f: &mut Flight) -> bool {
        if f.leg != Leg::Settling {
            return false;
        }
        let blocked = f
            .waypoint
            .and_then(|(x, y)| self.cell_index(x, y))
            .is_some_and(|cell| self.layer_mark(cell, MOBILITY_LAND) != 0);
        if blocked && self.renew_waypoint(i, f) {
            f.leg = Leg::Holding;
        }
        f.leg == Leg::Settling
    }

    /// Without any airfield left there is no point in waiting for a berth.
    /// The aircraft falls where it is. Returns whether it is lost.
    pub(super) fn lose_stranded_aircraft(&mut self, i: usize, f: &Flight) -> bool {
        let unit = self.units[i];
        let craft = &self.airfield.aircraft[&unit.id];
        if f.leg != Leg::Returning || f.home.is_some() || craft.rule.landing != Landing::Airfield {
            return false;
        }
        let stranded = !self.airfield.airports.iter().any(|(&id, pad)| {
            craft
                .allowed
                .as_ref()
                .is_none_or(|kinds| kinds.contains(&pad.kind))
                && self.index_of(id).is_some_and(|p| {
                    self.units[p].side == unit.side && self.units[p].hp > 0 && !self.building_up(p)
                })
        });
        if !stranded || !self.detach_sortie_wreck(i) {
            return false;
        }
        // Movement occurs in the live damage window. Publish the unsourced
        // loss together with the destruction event, without deferring either.
        self.observe_hp_change(i, unit.hp, 0, None, false);
        self.record_combat_loss(unit.id, 0, None);
        true
    }
}

#[cfg(test)]
mod tests;
