//! A turning helicopter travels along its own bearing. A straight stride
//! would place the body in the destination cell before it has turned.
use super::{
    Battle, FlightLeg, JetHeading, JumpjetProfile, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND,
    Order,
};
use crate::battle::airfield::steering::displacement;
use crate::battle::turret::{DriveTurn, YAW_CIRCLE, flight_vector, turn_toward, yaw32_from_delta};

const CELL: i32 = 256;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct RotorTurn {
    offset: (i16, i16),
    delta: (i16, i16),
    pub(super) heading: JetHeading,
    destination: (i32, i32),
    pub(super) hold: bool,
}

impl RotorTurn {
    pub(super) fn samples(self) -> [(i16, i16); 2] {
        let (x, y) = self.offset;
        [
            self.offset,
            (
                x.saturating_add(self.delta.0),
                y.saturating_add(self.delta.1),
            ),
        ]
    }

    fn remaining(self, delta: (i32, i32)) -> (i32, i32, i32) {
        let dx = delta.0 * CELL - i32::from(self.offset.0);
        let dy = delta.1 * CELL - i32::from(self.offset.1);
        (
            dx,
            dy,
            (i64::from(dx).pow(2) + i64::from(dy).pow(2)).isqrt() as i32,
        )
    }
}

impl Battle {
    /// Reserve a quarter-cell once per destination. A changed order keeps
    /// the physical position, current steering arc and horizontal speed.
    pub(super) fn prepare_hover_move(&mut self, ui: usize, profile: JumpjetProfile) -> bool {
        let a = &self.agents[ui];
        let (Order::Move { x, y }, Some(body)) = (a.order, a.body) else {
            return false;
        };
        if !profile.balloon_hover || profile.speed == 0 || body.scripted || a.path_outside {
            return false;
        }
        let leg = a.motion.jet_leg;
        if leg.turn.is_some_and(|turn| turn.destination == (x, y)) {
            return true;
        }
        let unit = self.units[ui];
        if (x, y) == (unit.x, unit.y) && leg.turn.is_none() {
            return false;
        }
        let offset = self.jumpjet_samples(ui).map_or_else(
            || {
                // The first lift-off rises from the soldier's own spot.
                let (x, y) = self.walk_spot_offset(ui);
                (x as i16, y as i16)
            },
            |pair| pair[0],
        );
        let heading = if a.mobility == MOBILITY_FLY {
            leg.station_heading()
                .unwrap_or_else(|| JetHeading::new(DriveTurn::heading(body.yaw32)))
        } else {
            // A fresh flight begins facing east independently of the
            // soldier's pose on the ground.
            JetHeading::new(16_384)
        };
        let Some(spot) = self.hover_spot(x, y) else {
            return false;
        };
        let cruise = self.veteran_speed_at(ui).apply_u16(profile.speed).max(1);
        let a = &mut self.agents[ui];
        a.move_cooldown = 0;
        a.motion.stride = 0;
        a.motion.carry = 0;
        a.motion.jet_leg = FlightLeg {
            turn: Some(RotorTurn {
                offset,
                destination: (x, y),
                ..Default::default()
            }),
            station: super::station::Approach::cruise(heading, cruise),
            cruise,
            velocity: leg.velocity,
            to_spot: spot,
            ..Default::default()
        };
        self.set_rolling_heading(ui, heading.yaw());
        true
    }

    /// Sustained hover uses the same flight path to approach a weapon target
    /// and to move. The combat order stays live when the craft reaches range.
    pub(super) fn rotor_goal(&self, ui: usize, profile: JumpjetProfile) -> Option<(i32, i32)> {
        let a = &self.agents[ui];
        match a.order {
            Order::Move { x, y } => Some((x, y)),
            order
                if super::has_attack_order(order)
                    && self.units[ui].kind != KIND_INFANTRY
                    && a.motion.guard_station.is_some() =>
            {
                // The world destination stays fixed as the craft crosses
                // the boundary into its reserved hover cell.
                if let Some(turn) = a.motion.jet_leg.turn {
                    return Some(turn.destination);
                }
                let station = a.motion.guard_station?;
                let unit = self.units[ui];
                Some((
                    unit.x + i32::from(station.dx),
                    unit.y + i32::from(station.dy),
                ))
            }
            Order::Attack { target } if profile.balloon_hover => {
                let ti = self.index_of(target)?;
                let (a, t) = (self.units[ui], self.units[ti]);
                let distance = crate::battle::chebyshev(a.x, a.y, t.x, t.y);
                if t.hp <= 0
                    || (!self.combat_may_target(ui, ti) && !self.directed_fire(ui, ti))
                    || !self.can_engage_target(ui, ti)
                    || self.in_attack_range(ui, ti, distance)
                    || self.below_weapon_minimum(ui, ti, distance)
                {
                    return None;
                }
                let (slot, _) = self.select_engage_weapon(ui, ti)?;
                Some(self.drain_station(ui, ti, slot).unwrap_or((t.x, t.y)))
            }
            _ => None,
        }
    }

    fn script_rotor_move(&self, ui: usize) -> bool {
        let a = &self.agents[ui];
        self.campaign
            && a.path_outside
            && a.outside_source == crate::battle::MoveSource::Script
            && matches!(a.order, Order::Move { .. })
    }

    /// Script navigation may use real cells outside the playable mask.
    /// The flight controller still rejects voids and the physical map edge.
    fn rotor_cell_open(&self, ui: usize, x: i32, y: i32) -> bool {
        (self.script_rotor_move(ui) || self.player_dest_playable(x, y))
            && self.terrain_passable(x, y, MOBILITY_FLY)
    }

    pub(super) fn prepare_rotor_turn(&mut self, ui: usize, profile: JumpjetProfile) -> bool {
        let unit = self.units[ui];
        let a = &self.agents[ui];
        let Some(body) = a.body else {
            self.agents[ui].motion.jet_leg.turn = None;
            return false;
        };
        if unit.kind == KIND_INFANTRY
            || profile.speed == 0
            || body.step32 == 0
            || body.scripted
            || (a.path_outside
                && (profile.balloon_hover || profile.deploy_to_land || !self.script_rotor_move(ui)))
        {
            self.agents[ui].motion.jet_leg.turn = None;
            return false;
        }
        if a.motion.jet_leg.turn.is_some() {
            if matches!(a.order, Order::Move { .. })
                || (super::has_attack_order(a.order) && a.motion.guard_station.is_some())
                || (profile.balloon_hover && matches!(a.order, Order::Idle | Order::Attack { .. }))
            {
                return true;
            }
            self.agents[ui].motion.jet_leg.turn = None;
            return false;
        }
        let Some((x, y)) = self.rotor_goal(ui, profile) else {
            return false;
        };
        if (body.turning && !profile.balloon_hover) || (x, y) == (unit.x, unit.y) {
            return false;
        }
        let desired = yaw32_from_delta(x - unit.x, y - unit.y);
        // Near a blocked edge keep the existing pivot and routed stride.
        let bearing = turn_toward(body.yaw32, desired, YAW_CIRCLE / 4);
        let (dx, dy) = flight_vector(bearing, CELL);
        let tx = unit.x + (dx + CELL / 2).div_euclid(CELL);
        let ty = unit.y + (dy + CELL / 2).div_euclid(CELL);
        if !self.rotor_cell_open(ui, tx, ty) {
            return false;
        }
        let offset = self.jumpjet_samples(ui).map_or((0, 0), |s| s[0]);
        // At lift-off the controller owns an eastward bearing independent
        // of the parked hull. Retargeting in flight retains the live heading.
        let heading = if (profile.balloon_hover || a.motion.guard_station.is_some())
            && a.motion.air_height == 0
        {
            JetHeading::new(DriveTurn::heading(270 * 32))
        } else {
            JetHeading::new(DriveTurn::heading(body.yaw32))
        };
        let a = &mut self.agents[ui];
        let velocity = if a.move_cooldown == 0 {
            a.motion.pace
        } else {
            a.motion.jet_leg.velocity
        };
        a.move_cooldown = 0;
        a.motion.stride = 0;
        a.motion.carry = 0;
        a.motion.jet_leg = FlightLeg {
            departure: a.motion.jet_leg.departure,
            turn: Some(RotorTurn {
                offset,
                delta: (0, 0),
                hold: false,
                heading,
                destination: (x, y),
            }),
            velocity,
            ..FlightLeg::default()
        };
        true
    }

    fn rotor_approach(&self, ui: usize, profile: JumpjetProfile, distance: i32) -> FlightLeg {
        let mut leg = self.agents[ui].motion.jet_leg;
        let speed = self.veteran_speed_at(ui);
        leg.cruise = speed.apply_u16(profile.speed).max(1);
        leg.remaining = u16::try_from(distance).unwrap_or(u16::MAX);
        leg.braking = true;
        leg
    }

    pub(super) fn rotor_target_height(&self, ui: usize, profile: JumpjetProfile) -> u32 {
        let a = &self.agents[ui];
        let (Order::Move { x, y }, Some(turn)) = (a.order, a.motion.jet_leg.turn) else {
            return profile.height;
        };
        if profile.balloon_hover
            || profile.deploy_to_land
            || a.motion.air_height < profile.height / 2
            || !self.spawn_cell_open_ready(x, y, MOBILITY_LAND)
            || self.cell_is_water(x, y)
        {
            return profile.height;
        }
        let unit = self.units[ui];
        let (_, _, distance) = turn.remaining((x - unit.x, y - unit.y));
        self.rotor_approach(ui, profile, distance)
            .rotor_demand(profile)
            .1
    }

    pub(in crate::battle) fn advance_rotor_move(&mut self, ui: usize) -> bool {
        let a = &self.agents[ui];
        if a.motion.jet_leg.landing.is_some() {
            return true;
        }
        let Some(mut turn) = a.motion.jet_leg.turn else {
            return false;
        };
        let profile = self.jet_profile(ui);
        let Some((x, y)) = self.rotor_goal(ui, profile) else {
            // Hold the physical offset. Snapping back to cell centre would
            // move both the aim point of an incoming shot and the shadow.
            if profile.balloon_hover && self.units[ui].kind != KIND_INFANTRY {
                let motion = &mut self.agents[ui].motion;
                turn.delta = (0, 0);
                motion.jet_leg.turn = Some(turn);
                motion.jet_leg.velocity = 0;
                motion.pace = 0;
                // Let the order processor retire a lost or converted target.
                return self.agents[ui].order == Order::Idle;
            }
            return false;
        };
        if profile.deploy_to_land && self.changing_deployment(ui) {
            return true;
        }
        let height = a.motion.air_height;
        let unit = self.units[ui];
        if turn.hold {
            turn.delta = (0, 0);
            self.agents[ui].motion.jet_leg.turn = Some(turn);
            return true;
        }
        let (dx, dy, distance) = turn.remaining((x - unit.x, y - unit.y));
        if unit.kind == KIND_INFANTRY {
            if a.mobility != MOBILITY_FLY {
                return true;
            }
            let leg = &mut self.agents[ui].motion.jet_leg;
            let (tx, ty) = FlightLeg::spot(leg.to_spot);
            let (step, arrived) = leg.advance_route(profile, dx + tx, dy + ty, height);
            let speed = leg.velocity;
            let yaw = DriveTurn::yaw_from_raw(leg.station.raw_heading());
            self.set_rolling_heading(ui, yaw);
            self.advance_infantry_action(ui, profile);
            return self.apply_air_step(ui, turn, step, speed, arrived);
        }
        // Takeoff and a turn in progress finish their steering visit before
        // a new destination takes over. Level flight can redirect immediately.
        let (tx, ty) = if turn.heading.aligned() && a.motion.jet_leg.velocity != 0 {
            turn.destination = (x, y);
            (x, y)
        } else {
            core::mem::replace(&mut turn.destination, (x, y))
        };
        let gate = if profile.balloon_hover {
            profile.height / 2
        } else {
            profile.height / 4
        };
        if height != profile.height && height.saturating_sub(profile.climb) <= gate {
            self.agents[ui].motion.jet_leg.turn = Some(turn);
            if profile.balloon_hover {
                self.set_rolling_heading(ui, turn.heading.yaw());
            }
            return true;
        }
        let (hx, hy) = (dx + (tx - x) * CELL, dy + (ty - y) * CELL);
        let before = turn.heading.yaw();
        let heading = turn.heading.advance(hx, hy, profile.turn_rate);
        let yaw = turn.heading.yaw();
        let prev = a.motion.jet_leg.velocity;
        self.set_rolling_heading(ui, yaw);
        if height <= profile.height / 2 && prev == 0 {
            self.agents[ui].motion.jet_leg.turn = Some(turn);
            return true;
        }
        let mut leg = self.rotor_approach(ui, profile, distance);
        leg.brake_rotor(profile);
        self.agents[ui].motion.jet_leg.cruise = leg.cruise;
        let speed = leg.velocity;
        // Slow down on tight reversals so the flight radius can shrink
        // inside the remaining distance instead of orbiting the target.
        let limit = if turn.heading.aligned()
            || leg.departure.is_some_and(super::rotor::Departure::climbing)
        {
            i32::from(speed)
        } else {
            let change = before.abs_diff(yaw);
            let step = change.min(YAW_CIRCLE - change);
            (i64::from(distance) * i64::from(step) * 6 / i64::from(YAW_CIRCLE)).max(1) as i32
        };
        let magnitude = i32::from(speed).min(limit);
        let step = match displacement(heading, magnitude) {
            (0, 0) if turn.heading.aligned() => (dx.signum(), dy.signum()),
            step => step,
        };
        if leg.remaining != 0 {
            return self.apply_air_step(ui, turn, step, speed, false);
        }
        // Position snaps on the last visit. Facing still samples the
        // residual vector of the physical step on the following visit.
        let mut arrival = turn.heading;
        arrival.advance(dx - step.0, dy - step.1, profile.turn_rate);
        if !self.apply_air_step(ui, turn, (dx, dy), speed, true) {
            return false;
        }
        self.agents[ui].motion.jet_leg.arrival_yaw = Some(arrival.yaw());
        if !profile.balloon_hover && !profile.deploy_to_land && self.cell_is_water(x, y) {
            // The landing controller retains this cell independently of
            // the completed order. Queued orders may leave immediately.
            self.agents[ui].motion.jet_leg.landing = Some(super::LandingVisit::Descend);
        }
        true
    }

    fn apply_air_step(
        &mut self,
        ui: usize,
        mut turn: RotorTurn,
        (vx, vy): (i32, i32),
        speed: u16,
        arrived: bool,
    ) -> bool {
        let unit = self.units[ui];
        let px = unit.x * CELL + i32::from(turn.offset.0) + vx;
        let py = unit.y * CELL + i32::from(turn.offset.1) + vy;
        let nx = (px + CELL / 2).div_euclid(CELL);
        let ny = (py + CELL / 2).div_euclid(CELL);
        if (nx, ny) != (unit.x, unit.y) {
            if !self.rotor_cell_open(ui, nx, ny) {
                // No surface exists beyond the playable edge. Turn in place
                // with the fractional position intact until the arc is clear.
                turn.delta = (0, 0);
                let motion = &mut self.agents[ui].motion;
                motion.jet_leg.turn = Some(turn);
                motion.jet_leg.velocity = 0;
                motion.pace = 0;
                return true;
            }
            let from = self.cell_index(unit.x, unit.y).unwrap();
            let to = self.cell_index(nx, ny).unwrap();
            let mark = ui as u32 + 1;
            // Preserve absolute altitude while the underlying terrain changes.
            let ground = |cell| self.ground_levels.get(cell).copied().unwrap_or(0u8);
            let rise = (i32::from(ground(to)) - i32::from(ground(from)))
                * super::super::LEVEL_HEIGHT as i32;
            let m = &mut self.agents[ui].motion;
            m.air_height = m.air_height.saturating_add_signed(-rise);
            m.jet_target_height = m.jet_target_height.saturating_add_signed(-rise);
            self.occ_vacate_ground(from, MOBILITY_FLY, mark);
            self.set_layer_mark(to, MOBILITY_FLY, mark);
            self.units[ui].x = nx;
            self.units[ui].y = ny;
            self.on_cell_entered(ui, (unit.x, unit.y), (nx, ny));
        }
        if arrived {
            let moving = matches!(self.agents[ui].order, Order::Move { .. });
            if unit.kind == KIND_INFANTRY {
                self.agents[ui].motion.jet_leg.turn = None;
            } else {
                self.agents[ui].motion.jet_leg = FlightLeg::default();
                self.agents[ui].motion.guard_station = None;
            }
            if moving {
                // Revalidate from the settled subcell. A lost attack has no
                // chase destination and the saved Move has already arrived.
                let target = self.agents[ui]
                    .scan
                    .flight
                    .target()
                    .filter(|&id| self.maneuver_target_valid(ui, id));
                self.agents[ui].order =
                    target.map_or(Order::Idle, |target| Order::Guard { target });
                self.agents[ui].path_outside = false;
                self.clear_maneuver(ui);
            }
            self.agents[ui].motion.pace = 0;
        } else {
            turn.offset = ((px - nx * CELL) as i16, (py - ny * CELL) as i16);
            turn.delta = (vx as i16, vy as i16);
            let m = &mut self.agents[ui].motion;
            m.jet_leg.turn = Some(turn);
            m.jet_leg.velocity = speed;
            m.pace = speed;
        }
        true
    }
}

#[cfg(test)]
mod script_flights;

#[cfg(test)]
mod hover_tests;
