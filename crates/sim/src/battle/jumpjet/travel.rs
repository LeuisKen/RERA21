//! A turning helicopter travels along its own bearing. A straight stride
//! would place the body in the destination cell before it has turned.
use super::{
    Battle, FlightLeg, JetHeading, JumpjetProfile, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND,
    Order,
};
use crate::battle::airfield::steering::displacement;
use crate::battle::turret::{DriveTurn, YAW_CIRCLE, flight_vector, turn_toward, yaw32_from_delta};

const CELL: i32 = 256;
const APPROACH: i32 = 362;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct RotorTurn {
    offset: (i16, i16),
    delta: (i16, i16),
    heading: JetHeading,
    hover_cell: (i32, i32),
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
        if leg.turn.is_some_and(|turn| turn.hover_cell == (x, y)) {
            return true;
        }
        let unit = self.units[ui];
        if (x, y) == (unit.x, unit.y) && leg.turn.is_none() {
            return false;
        }
        let offset = self.jumpjet_samples(ui).map_or((0, 0), |pair| pair[0]);
        let heading = if a.mobility == MOBILITY_FLY {
            leg.station_heading()
                .unwrap_or_else(|| JetHeading::new(DriveTurn::heading(body.yaw32)))
        } else {
            // A fresh flight begins facing east independently of the
            // soldier's pose on the ground.
            JetHeading::new(16_384)
        };
        let Some(spot) = self.hover_spot(x, y) else { return false };
        let cruise = Self::scale_u16_q16(profile.speed, self.veteran_speed_q16(unit.id)).max(1);
        let a = &mut self.agents[ui];
        a.move_cooldown = 0;
        a.motion.stride = 0;
        a.motion.carry = 0;
        a.motion.jet_leg = FlightLeg {
            turn: Some(RotorTurn { offset, hover_cell: (x, y), ..Default::default() }),
            station: super::station::Approach::cruise(heading, cruise),
            cruise,
            velocity: leg.velocity,
            to_spot: spot,
            ..Default::default()
        };
        self.set_rolling_heading(ui, heading.yaw());
        true
    }

    pub(super) fn prepare_rotor_turn(&mut self, ui: usize, profile: JumpjetProfile) -> bool {
        let unit = self.units[ui];
        let a = &self.agents[ui];
        let (Order::Move { x, y }, Some(body)) = (a.order, a.body) else {
            self.agents[ui].motion.jet_leg.turn = None;
            return false;
        };
        if unit.kind == KIND_INFANTRY
            || profile.balloon_hover
            || profile.speed == 0
            || body.step32 == 0
            || body.scripted
            || a.path_outside
        {
            self.agents[ui].motion.jet_leg.turn = None;
            return false;
        }
        if a.motion.jet_leg.turn.is_some() {
            return true;
        }
        if body.turning || (x, y) == (unit.x, unit.y) {
            return false;
        }
        let desired = yaw32_from_delta(x - unit.x, y - unit.y);
        if desired == body.yaw32 {
            return false;
        }
        // Near a blocked edge keep the existing pivot and routed stride.
        let bearing = turn_toward(body.yaw32, desired, YAW_CIRCLE / 4);
        let (dx, dy) = flight_vector(bearing, CELL);
        let tx = unit.x + (dx + CELL / 2).div_euclid(CELL);
        let ty = unit.y + (dy + CELL / 2).div_euclid(CELL);
        if !self.player_dest_playable(tx, ty) || !self.spawn_cell_open_ready(tx, ty, MOBILITY_FLY) {
            return false;
        }
        let offset = self.jumpjet_samples(ui).map_or((0, 0), |s| s[0]);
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
                heading: JetHeading::new(DriveTurn::heading(body.yaw32)),
                hover_cell: (0, 0),
            }),
            velocity,
            ..FlightLeg::default()
        };
        true
    }

    pub(super) fn rotor_target_height(&self, ui: usize, profile: JumpjetProfile) -> u32 {
        let a = &self.agents[ui];
        let (Order::Move { x, y }, Some(turn)) = (a.order, a.motion.jet_leg.turn) else {
            return profile.height;
        };
        if profile.balloon_hover || profile.deploy_to_land
            || a.motion.air_height < profile.height / 2
            || !self.spawn_cell_open_ready(x, y, MOBILITY_LAND)
            || self.cell_is_water(x, y)
        {
            return profile.height;
        }
        let unit = self.units[ui];
        let (_, _, distance) = turn.remaining((x - unit.x, y - unit.y));
        if distance <= CELL / 4 {
            1
        } else if distance <= APPROACH {
            profile.height - profile.height / 4
        } else {
            profile.height
        }
    }

    pub(in crate::battle) fn advance_rotor_move(&mut self, ui: usize) -> bool {
        let a = &self.agents[ui];
        let (Order::Move { x, y }, Some(_), Some(mut turn)) =
            (a.order, a.body, a.motion.jet_leg.turn)
        else {
            return false;
        };
        let profile = self.jet_profile(ui);
        if profile.deploy_to_land && self.changing_deployment(ui) {
            return true;
        }
        let height = a.motion.air_height;
        let unit = self.units[ui];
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
        let departing = profile.deploy_to_land && a.motion.jet_leg.departure.is_some();
        // The bearing update reads the height before this vertical step.
        if height != profile.height && height.saturating_sub(profile.climb) <= profile.height / 4 {
            return true;
        }
        let before = turn.heading.yaw();
        let heading = turn.heading.advance(dx, dy, profile.turn_rate);
        let yaw = turn.heading.yaw();
        let prev = a.motion.jet_leg.velocity;
        let mut leg = a.motion.jet_leg;
        self.set_rolling_heading(ui, yaw);
        if height <= profile.height / 2 && prev == 0 {
            self.agents[ui].motion.jet_leg.turn = Some(turn);
            return true;
        }
        let cruise = Self::scale_u16_q16(profile.speed, self.veteran_speed_q16(unit.id)).max(1);
        let speed = if departing {
            // The destination is a hover point, not a landing site. During
            // lift the forward speed is unrestricted, even on a short leg.
            leg.remaining = u16::try_from(distance).unwrap_or(u16::MAX);
            leg.cruise = cruise;
            leg.braking = true;
            leg.brake_rotor(profile);
            leg.velocity
        } else if distance <= CELL / 4 {
            prev.saturating_sub(profile.brake()).max(1)
        } else if distance <= APPROACH && prev > cruise.div_ceil(2) {
            prev.saturating_sub(profile.brake()).max(cruise.div_ceil(2))
        } else {
            let cap = if distance <= APPROACH {
                cruise.div_ceil(2)
            } else {
                cruise
            };
            prev.saturating_add(profile.acceleration.max(1)).min(cap)
        };
        let arrived = if departing {
            leg.remaining == 0
        } else {
            distance <= i32::from(cruise)
        };
        let (vx, vy) = if arrived {
            (dx, dy)
        } else {
            // Slow down on tight reversals so the flight radius can shrink
            // inside the remaining distance instead of orbiting the target.
            let limit = if turn.heading.aligned() {
                i32::from(speed)
            } else {
                let change = before.abs_diff(yaw);
                let step = change.min(YAW_CIRCLE - change);
                (i64::from(distance) * i64::from(step) * 6 / i64::from(YAW_CIRCLE)).max(1) as i32
            };
            let magnitude = i32::from(speed).min(limit);
            match displacement(heading, magnitude) {
                (0, 0) if turn.heading.aligned() => (dx.signum(), dy.signum()),
                step => step,
            }
        };
        self.apply_air_step(ui, turn, (vx, vy), speed, arrived)
    }

    fn apply_air_step(
        &mut self, ui: usize, mut turn: RotorTurn, (vx, vy): (i32, i32), speed: u16, arrived: bool,
    ) -> bool {
        let unit = self.units[ui];
        let px = unit.x * CELL + i32::from(turn.offset.0) + vx;
        let py = unit.y * CELL + i32::from(turn.offset.1) + vy;
        let nx = (px + CELL / 2).div_euclid(CELL);
        let ny = (py + CELL / 2).div_euclid(CELL);
        if (nx, ny) != (unit.x, unit.y) {
            if !self.player_dest_playable(nx, ny)
                || !self.spawn_cell_open_ready(nx, ny, MOBILITY_FLY)
            {
                // Hand a newly blocked lane back to normal path selection.
                self.agents[ui].motion.jet_leg = FlightLeg::default();
                self.agents[ui].motion.pace = 0;
                return false;
            }
            let from = self.cell_index(unit.x, unit.y).unwrap();
            let to = self.cell_index(nx, ny).unwrap();
            let mark = ui as u32 + 1;
            self.occ_vacate_ground(from, MOBILITY_FLY, mark);
            self.set_layer_mark(to, MOBILITY_FLY, mark);
            self.units[ui].x = nx;
            self.units[ui].y = ny;
            self.on_cell_entered(ui, (unit.x, unit.y), (nx, ny));
        }
        if arrived {
            self.agents[ui].order = Order::Idle;
            if unit.kind == KIND_INFANTRY {
                self.agents[ui].motion.jet_leg.turn = None;
            } else {
                self.agents[ui].motion.jet_leg = FlightLeg::default();
            }
            self.agents[ui].motion.pace = 0;
            self.clear_maneuver(ui);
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
