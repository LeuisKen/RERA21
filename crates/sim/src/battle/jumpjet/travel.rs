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
    fn rotor_goal(&self, ui: usize, profile: JumpjetProfile) -> Option<(i32, i32)> {
        match self.agents[ui].order {
            Order::Move { x, y } => Some((x, y)),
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
        let heading = if profile.balloon_hover && a.motion.air_height == 0 {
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
mod script_flights {
    use super::super::tests::craft;
    use super::*;
    use crate::battle::{CampaignEvent, KIND_TANK, SIDE_PLAYER, Unit};
    use alloc::vec;

    fn airframe() -> Battle {
        let mut b = Battle::new(
            28,
            24,
            vec![Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                hp: 100,
                x: 12,
                y: 10,
            }],
            vec![false; 28 * 24],
        );
        b.set_campaign(true);
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_jumpjet(1, craft()));
        assert!(b.configure_body_turn(1, 180));
        assert!(b.seed_body_yaw(1, 64));
        b
    }

    #[test]
    fn script_flight_same_path_inside_playable_area() {
        let mut direct = airframe();
        let mut scripted = airframe();
        direct.move_to(&[1], 20, 7);
        scripted.script_move(SIDE_PLAYER, &[1], 20, 7);
        for _ in 0..300 {
            direct.tick();
            scripted.tick();
            assert_eq!(
                (direct.units[0].x, direct.units[0].y),
                (scripted.units[0].x, scripted.units[0].y)
            );
            assert_eq!(direct.air_height(1), scripted.air_height(1));
            assert_eq!(direct.body_yaw32(1), scripted.body_yaw32(1));
            assert_eq!(direct.drive_offsets_256(1), scripted.drive_offsets_256(1));
            if scripted.script_move_settled(1) {
                break;
            }
        }
        assert_eq!(
            scripted.campaign_events(),
            &[CampaignEvent::Touchdown { id: 1, x: 20, y: 7 }]
        );
        assert!(!scripted.agents[0].path_outside);
    }

    #[test]
    fn script_flight_mask_permission_is_limited_to_active_move() {
        let mut b = airframe();
        let mut playable = vec![true; 28 * 24];
        for y in 0..24 {
            for x in 14..28 {
                playable[y * 28 + x] = false;
            }
        }
        assert!(b.set_playable(playable));
        let mut voids = vec![false; 28 * 24];
        voids[10 * 28 + 25] = true;
        b.set_surfaces(vec![], voids);
        assert!(!b.rotor_cell_open(0, 18, 10));
        b.script_move(SIDE_PLAYER, &[1], 18, 10);
        assert!(b.rotor_cell_open(0, 18, 10));
        assert!(!b.rotor_cell_open(0, 25, 10));
        assert!(!b.rotor_cell_open(0, 28, 10));
        for _ in 0..300 {
            b.tick();
            if b.script_move_settled(1) {
                break;
            }
        }
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Touchdown {
                id: 1,
                x: 18,
                y: 10
            }]
        );
        assert!(!b.agents[0].path_outside);
        assert!(!b.rotor_cell_open(0, 18, 10));
        b.script_move(SIDE_PLAYER, &[1], 12, 10);
        assert!(b.rotor_cell_open(0, 16, 10));
        b.stop(&[1]);
        assert!(!b.rotor_cell_open(0, 16, 10));
    }

    #[test]
    fn script_flight_force_move_keeps_its_own_path_in_both_modes() {
        use crate::battle::{KIND_BASE, SIDE_ENEMY};

        for campaign in [false, true] {
            let mut b = airframe();
            assert!(b.reinforce_exact(
                Unit {
                    id: 2,
                    side: SIDE_ENEMY,
                    kind: KIND_BASE,
                    hp: 100,
                    x: 1,
                    y: 1,
                },
                MOBILITY_LAND
            ));
            b.set_campaign(campaign);
            assert!(b.winner().is_none());
            let mut playable = vec![true; 28 * 24];
            playable[10 * 28 + 18] = false;
            assert!(b.set_playable(playable));
            if campaign {
                b.script_move(SIDE_PLAYER, &[1], 18, 10);
                assert!(b.script_rotor_move(0));
                assert!(b.rotor_cell_open(0, 18, 10));
            }
            // Input validation rejects a target outside the playable mask.
            // Rejection must preserve an existing script order. A legal
            // player order, on the other hand, must replace its authority.
            assert_eq!(b.order_force_move(&[1], 18, 10, false), 0);
            assert_eq!(b.script_rotor_move(0), campaign);
            assert_eq!(b.order_force_move(&[1], 17, 10, false), 1);
            assert!(b.rotor_cell_open(0, 17, 10));
            assert!(b.agents[0].path_outside);
            assert!(!b.script_rotor_move(0));
            assert!(!b.rotor_cell_open(0, 18, 10));
            assert!(!b.prepare_rotor_turn(0, craft()));
            assert!(b.agents[0].motion.jet_leg.turn.is_none());
            if campaign {
                b.script_move(SIDE_PLAYER, &[1], 18, 10);
                assert!(b.script_rotor_move(0));
            }
        }
    }

    fn loaded_members(carrier: u32) -> [(Unit, u8); 3] {
        [1, 2, 3].map(|id| {
            let (kind, mode) = if id == carrier {
                (KIND_TANK, MOBILITY_FLY)
            } else {
                (KIND_INFANTRY, MOBILITY_LAND)
            };
            (
                Unit {
                    id,
                    side: SIDE_PLAYER,
                    kind,
                    hp: 100,
                    x: 12,
                    y: 10,
                },
                mode,
            )
        })
    }

    fn spawn_loaded(b: &mut Battle, carrier: u32) {
        let members = loaded_members(carrier);
        let mut bound = [false; 3];
        assert!(b.reinforce_loaded_flight(&members, |b, i| {
            assert!(!bound[i]);
            bound[i] = true;
            let id = members[i].0.id;
            if id == carrier {
                assert!(b.configure_motion(id, 100));
                assert!(b.configure_jumpjet(id, craft()));
                assert!(b.configure_body_turn(id, 180));
                assert!(b.seed_body_yaw(id, 64));
                assert!(b.configure_lift(id, 2, 1, 3));
            } else {
                assert!(b.configure_lift(id, 0, 0, 1));
                assert!(b.spawn_cell_open(12, 10, MOBILITY_LAND));
            }
        }));
        assert_eq!(bound, [true; 3]);
    }

    #[test]
    fn script_flight_preloaded_order_does_not_change_initial_occupancy_or_climb() {
        for carrier in [1, 2, 3] {
            let mut b = Battle::new(28, 24, vec![], vec![false; 28 * 24]);
            b.set_campaign(true);
            spawn_loaded(&mut b, carrier);
            assert_eq!(b.units.len(), 1);
            assert_eq!(b.units[0].id, carrier);
            assert_eq!(b.cargo_count(carrier), 2);
            for id in 1..=3 {
                assert_eq!(b.is_carried(id), id != carrier);
            }
            assert!(b.campaign_events().is_empty());
            assert!(!b.spawn_cell_open(12, 10, MOBILITY_LAND));
            assert!(b.spawn_cell_open(12, 10, MOBILITY_FLY));
            assert_eq!(b.air_height(carrier), 0);
            b.script_move(SIDE_PLAYER, &[1, 2, 3], 20, 7);
            b.tick();
            assert_eq!(b.air_height(carrier), 0);
            b.tick();
            assert_eq!(b.air_height(carrier), craft().climb);
            assert!(b.campaign_events().is_empty());
            for _ in 0..300 {
                b.tick();
                if b.script_move_settled(carrier) {
                    break;
                }
            }
            assert_eq!(
                b.campaign_events(),
                &[CampaignEvent::Touchdown {
                    id: carrier,
                    x: 20,
                    y: 7
                }]
            );
            assert_eq!(b.cargo_count(carrier), 2);
        }
    }

    #[test]
    fn script_flight_preloaded_respects_blocked_ground() {
        let mut b = Battle::new(28, 24, vec![], vec![false; 28 * 24]);
        b.set_campaign(true);
        let mut water = vec![false; 28 * 24];
        water[10 * 28 + 12] = true;
        b.set_surfaces(water, vec![]);
        let members = loaded_members(3);
        assert!(b.reinforce_loaded_flight(&members, |b, i| {
            if i == 2 {
                assert!(b.configure_jumpjet(3, craft()));
                assert!(b.configure_lift(3, 2, 1, 3));
            } else {
                assert!(b.configure_lift(members[i].0.id, 0, 0, 1));
            }
        }));
        assert_eq!(b.air_height(3), craft().height);
        assert_eq!(b.cargo_count(3), 2);
        assert!(b.campaign_events().is_empty());
        assert!(!b.spawn_cell_open(12, 10, MOBILITY_FLY));
    }

    #[test]
    fn script_flight_preloaded_invalid_spawn_has_no_partial_members() {
        let mut b = Battle::new(28, 24, vec![], vec![false; 28 * 24]);
        let members = loaded_members(3);
        assert!(!b.reinforce_loaded_flight(&members, |_, _| panic!("non-campaign")));
        b.set_campaign(true);
        let mut duplicate = members;
        duplicate[1].0.id = duplicate[0].0.id;
        assert!(!b.reinforce_loaded_flight(&duplicate, |_, _| panic!("duplicate")));
        b.set_surfaces(vec![], vec![true; 28 * 24]);
        assert!(!b.reinforce_loaded_flight(&members, |_, _| panic!("no spawn cell")));
        assert!(b.units.is_empty());
        assert_eq!(b.cargo_count(3), 0);
        assert!(b.campaign_events().is_empty());
    }
}

#[cfg(test)]
mod hover_tests {
    use super::*;
    use crate::battle::{
        SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitSpec, jumpjet::FlightContact,
        maneuvers::Maneuver,
    };
    use alloc::vec;

    const ROW: i32 = 3;
    const NEAR: i32 = 13;
    const FAR: i32 = 19;

    fn flight(advance: bool, destination: i32) -> Battle {
        let flyer = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_INFANTRY,
            x: 2,
            y: ROW,
            hp: 125,
        };
        let target = Unit {
            id: 2,
            side: SIDE_ENEMY,
            x: 11,
            ..flyer
        };
        let mut b = Battle::new(23, 7, vec![flyer, target], vec![false; 23 * 7]);
        b.set_campaign(true);
        b.seed_scenario(3);
        let gun = UnitSpec {
            max_hp: flyer.hp,
            targets: TARGETS_GROUND,
            range_256: 5 * CELL,
            damage: 25,
            rof: 30,
            speed: 9,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        assert!(b.configure(1, gun));
        assert!(b.configure(
            2,
            UnitSpec {
                speed: 0,
                targets: 0,
                damage: 0,
                ..gun
            }
        ));
        b.scenario_sleep(&[2]);
        let profile = JumpjetProfile {
            balloon_hover: true,
            climb: 20,
            ..super::super::tests::craft()
        };
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_body_turn(1, profile.turn_rate * 45));
        assert!(b.configure_jumpjet(1, profile));
        assert!(b.seed_jumpjet_spot(1, 2));
        let accepted = if advance {
            b.order_attack_move(&[1], destination, ROW, false)
        } else {
            b.order_move(&[1], destination, ROW, false)
        };
        assert_eq!(accepted, 1);
        b
    }

    fn contact() -> Battle {
        let mut b = flight(true, FAR);
        for _ in 0..300 {
            b.tick();
            if b.agents[0].scan.flight == FlightContact::Queued(2) {
                assert_eq!(b.agents[0].order, Order::Move { x: FAR, y: ROW });
                assert!(b.agents[0].motion.jet_leg.turn.is_some());
                return b;
            }
        }
        panic!("enemy was never acquired on the active leg");
    }

    #[test]
    fn attack_move_flies_past_a_contact_on_the_same_route_as_move() {
        let mut advance = flight(true, FAR);
        let mut plain = flight(false, FAR);
        let mut queued = false;
        let mut lost = false;
        let mut settling = false;
        for _ in 0..320 {
            advance.tick();
            plain.tick();
            let a = &advance.agents[0];
            let u = advance.units[0];
            assert_eq!((u.x, u.y), (plain.units[0].x, plain.units[0].y));
            assert_eq!(advance.jumpjet_samples(0), plain.jumpjet_samples(0));
            assert_eq!(advance.air_height(1), plain.air_height(1));
            assert_eq!(
                a.motion.jet_leg.velocity,
                plain.agents[0].motion.jet_leg.velocity
            );
            assert_eq!(plain.agents[0].scan.flight, FlightContact::None);
            assert_eq!(advance.units[1].hp, 125);
            assert_eq!(plain.units[1].hp, 125);
            assert!(advance.shots().is_empty() && plain.shots().is_empty());
            assert_eq!(advance.order_bank.pending_total(), 0);
            if a.order == Order::Idle {
                assert_eq!((u.x, u.y), (FAR, ROW));
                assert_eq!(a.maneuver, Maneuver::None);
                assert_eq!(a.scan.flight, FlightContact::None);
                assert!(a.motion.jet_leg.turn.is_none());
                assert!(queued && lost && settling);
                return;
            }
            assert_eq!(a.order, Order::Move { x: FAR, y: ROW });
            assert_eq!(a.maneuver, Maneuver::Advance { x: FAR, y: ROW });
            queued |= a.scan.flight == FlightContact::Queued(2);
            lost |= queued && a.scan.flight == FlightContact::Lost;
            settling |= (u.x, u.y) == (FAR, ROW) && a.motion.jet_leg.turn.is_some();
        }
        panic!("flight did not reach the reserved spot");
    }

    #[test]
    fn both_commands_can_fire_at_a_near_destination_after_braking() {
        for advance in [false, true] {
            let mut b = flight(advance, NEAR);
            let mut tracked = false;
            let mut fired = false;
            for _ in 0..320 {
                b.tick();
                let a = &b.agents[0];
                if a.scan.flight.target() == Some(2) {
                    tracked = true;
                    assert_eq!(a.order, Order::Move { x: NEAR, y: ROW });
                    if !advance {
                        assert_eq!((b.units[0].x, b.units[0].y), (NEAR, ROW));
                    }
                }
                if b.shots().iter().any(|s| s.from == 1 && s.to == 2) {
                    assert!(!a.motion.jet_leg.infantry_in_motion());
                    assert_eq!((b.units[0].x, b.units[0].y), (NEAR, ROW));
                    fired = true;
                }
                if fired && a.motion.jet_leg.turn.is_none() {
                    assert_eq!(a.maneuver, Maneuver::None);
                    assert_eq!(a.scan.flight, FlightContact::None);
                    assert_eq!(a.order, Order::Guard { target: 2 });
                    break;
                }
            }
            assert!(tracked && fired);
            assert!(b.units[1].hp < 125);
        }
    }

    #[test]
    fn an_expired_target_does_not_clear_or_redraw_the_flight_leg() {
        let mut b = contact();
        let spot = b.agents[0].motion.jet_leg.to_spot;
        assert_eq!(b.scenario_teleport(&[2], 0, 0), vec![2]);
        b.tick();
        assert_eq!(b.agents[0].scan.flight, FlightContact::Lost);
        let rng = b.scenario_rng.clone();
        let profile = b.jet_profile(0);
        assert!(b.prepare_hover_move(0, profile));
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(b.agents[0].motion.jet_leg.to_spot, spot);
        assert_eq!(b.scenario_teleport(&[2], 10, ROW), vec![2]);
        b.tick();
        assert_eq!(b.agents[0].scan.flight, FlightContact::Queued(2));
        assert_eq!(b.agents[0].order, Order::Move { x: FAR, y: ROW });
        assert!(b.shots().is_empty());
    }

    #[test]
    fn stop_and_new_orders_discard_the_queued_contact() {
        for stop in [false, true] {
            let mut b = contact();
            let queued_stamp = b.sync_stamp();
            b.agents[0].scan.flight = FlightContact::Lost;
            assert_ne!(b.sync_stamp(), queued_stamp);
            b.agents[0].scan.flight = FlightContact::Queued(2);
            assert_eq!(b.order_move(&[1], -1, ROW, false), 0);
            assert_eq!(b.agents[0].scan.flight, FlightContact::Queued(2));
            if stop {
                assert_eq!(b.order_stop(&[1]), 1);
                assert_eq!(b.agents[0].order, Order::Idle);
            } else {
                let at = b.jumpjet_samples(0).unwrap()[0];
                assert_eq!(b.order_move(&[1], 3, ROW, false), 1);
                assert_eq!(b.jumpjet_samples(0).unwrap()[0], at);
            }
            assert_eq!(b.agents[0].scan.flight, FlightContact::None);
            assert_eq!(b.agents[0].maneuver, Maneuver::None);
            assert_eq!(b.scenario_teleport(&[2], 0, 0), vec![2]);
            for _ in 0..20 {
                b.tick();
                assert_ne!(b.agents[0].order, Order::Move { x: FAR, y: ROW });
                assert_eq!(b.agents[0].scan.flight, FlightContact::None);
                assert!(b.shots().is_empty());
            }
        }
    }

    #[test]
    fn firing_action_needs_the_approach_speed_and_full_windup() {
        let mut b = contact();
        let profile = b.jet_profile(0);
        assert_eq!(b.arrival_fire_target(0), None);
        b.agents[0].motion.jet_leg.velocity = profile.speed / 10 + 1;
        assert!(!b.flight_infantry_ready(0, 2, (0, 0)));
        assert_eq!(b.infantry_fire_stage(1), None);
        b.agents[0].motion.jet_leg.velocity = profile.speed / 10;
        assert_eq!(b.arrival_fire_target(0), None);
        assert!(!b.flight_infantry_ready(0, 2, (0, 0)));
        assert_eq!(b.infantry_fire_stage(1), Some(0));
        let due = b.tick + u32::from(profile.ground_fire_up);
        while b.tick < due {
            b.tick += 1;
            assert_eq!(b.flight_infantry_ready(0, 2, (2, due)), b.tick == due);
        }
    }
}
