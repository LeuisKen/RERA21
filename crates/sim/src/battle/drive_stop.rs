//! Ground vehicle responses after a failed path probe.

use super::{Battle, MOBILITY_LAND, Order, turret::yaw32_from_delta};
use crate::map::terrain::EdgeLink;

const CELL: u64 = 256;
const LEVEL: u64 = 104;
const TUNNEL_TERRAIN: u8 = 5;
const OCTANT: u16 = 45 * 32;

impl Battle {
    /// Configure CloseEnough in world units (256 per map cell).
    pub fn set_drive_stop_radius(&mut self, radius: u32) {
        self.drive_stop_radius = radius;
    }

    /// A pivot reserves neither edge. Once facing the chosen entry, a
    /// parked vehicle on the exit can invalidate the whole bend. The path
    /// request compares the hull's world position to a planar destination,
    /// independently of the height check when the drive itself is blocked.
    pub(super) fn finish_blocked_turn(
        &mut self,
        ui: usize,
        (dx, dy): (i32, i32),
        (gx, gy): (i32, i32),
    ) -> bool {
        if self.agents[ui].way.arrival_turn != Some((dx as i8, dy as i8)) || !self.directed_move(ui)
        {
            self.agents[ui].way.arrival_turn = None;
            return false;
        }
        if self.loco_facing_blocks(ui, dx, dy) {
            return false;
        }
        self.agents[ui].way.arrival_turn = None;
        let Some(cell) = self.cell_index(gx, gy) else {
            return false;
        };
        if self.high_deck_at(cell)
            || !self.occ[cell]
                .checked_sub(1)
                .is_some_and(|mark| self.friendly_roadblock(ui, mark as usize))
        {
            return false;
        }
        let u = self.units[ui];
        let ([x, y, z], _) = self.surface_position_at(ui);
        let ax = u64::from(x.abs_diff(gx * 256));
        let ay = u64::from(y.abs_diff(gy * 256));
        let az = u64::from(z.unsigned_abs());
        let distance = (ax * ax).saturating_add(ay * ay).saturating_add(az * az);
        self.drop_ground_lookahead(u.id);
        if distance.isqrt() <= u64::from(self.drive_stop_radius)
            && self.drive_can_settle(ui, gx, gy)
        {
            self.end_order(ui);
            return true;
        }
        // The entry is still clear and adjacent to the obstructed exit.
        self.agents[ui].order = Order::Move {
            x: u.x + dx,
            y: u.y + dy,
        };
        false
    }

    /// Only a blocked move may settle short of its destination. Compare
    /// three-dimensional cell centres, with a strict upper bound.
    pub(super) fn drive_can_settle(&self, ui: usize, gx: i32, gy: i32) -> bool {
        let Some(u) = self.units.get(ui) else {
            return false;
        };
        if u.hp <= 0 || !self.is_ground_drive(ui) {
            return false;
        }
        let (Some(from), Some(to)) = (self.cell_index(u.x, u.y), self.cell_index(gx, gy)) else {
            return false;
        };
        let dz = if let Some(grid) = self.terrain_grid() {
            let start = &grid.cells()[from];
            let goal = &grid.cells()[to];
            if start.terrain == TUNNEL_TERRAIN {
                return false;
            }
            start
                .height(self.unit_on_bridge(u.id))
                .abs_diff(goal.height(goal.has_bridge()))
        } else if self.ground_levels.is_empty() {
            0
        } else {
            u16::from(self.ground_levels[from].abs_diff(self.ground_levels[to]))
        };
        if dz >= 2 {
            return false;
        }
        let radius = u64::from(self.drive_stop_radius);
        let dx = u64::from(u.x.abs_diff(gx)) * CELL;
        let dy = u64::from(u.y.abs_diff(gy)) * CELL;
        let dz = u64::from(dz) * LEVEL;
        if dx >= radius || dy >= radius {
            return false;
        }
        (dx * dx).saturating_add(dy * dy).saturating_add(dz * dz) < radius * radius
    }

    /// A failed search has no path head to query. Inspect only adjacent
    /// exits toward the requested cell, using the live layer marks. A
    /// newly issued move counts even before that peer's first tick.
    pub(super) fn wait_for_friendly_traffic(&self, ui: usize, gx: i32, gy: i32) -> bool {
        let Some(u) = self.units.get(ui) else {
            return false;
        };
        if u.hp <= 0 || !self.is_ground_drive(ui) || !self.in_bounds(gx, gy) {
            return false;
        }
        let Some(from) = self.cell_index(u.x, u.y) else {
            return false;
        };
        let on_bridge = self.unit_on_bridge(u.id);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if i64::from(dx) * i64::from(gx - u.x) + i64::from(dy) * i64::from(gy - u.y) <= 0 {
                    continue;
                }
                let (x, y) = (u.x + dx, u.y + dy);
                let Some((cell, deck)) = self.move_surface(x, y, MOBILITY_LAND, Some(u.id)) else {
                    continue;
                };
                let upper = deck && self.high_deck_at(cell);
                let Some(mark) = self.deck_mark(cell, upper).checked_sub(1) else {
                    continue;
                };
                let other = mark as usize;
                let Some(peer) = self.units.get(other) else {
                    continue;
                };
                if peer.hp <= 0
                    || (peer.x, peer.y) != (x, y)
                    || !self.unit_mobile(other)
                    || !self.allied(u.side, peer.side)
                    || self.unit_on_bridge(peer.id) != deck
                    || (!self.agents[ui].path_outside && !self.cell_playable(x, y))
                {
                    continue;
                }
                let a = &self.agents[other];
                let navigating =
                    matches!(a.order, Order::Move { x: tx, y: ty } if (tx, ty) != (x, y));
                if !navigating
                    && a.move_cooldown == 0
                    && !a.body.is_some_and(|b| b.turning)
                    && !self.factory_delivering(other)
                {
                    continue;
                }
                if let Some(grid) = self.terrain_grid() {
                    if grid.edge_ok((u.x, u.y), on_bridge, (x, y), deck) == EdgeLink::Blocked
                        || grid.passable_speed(
                            x,
                            y,
                            self.loco_speed_class(ui),
                            false,
                            deck,
                            self.path_wall_pass(Some(ui)),
                        ) == 0
                    {
                        continue;
                    }
                } else if !self.ground_levels.is_empty()
                    && self.ground_levels[from].abs_diff(self.ground_levels[cell]) >= 2
                {
                    continue;
                }
                // A head-on encounter counts as a hard obstruction.
                if let (Some(ours), Some(theirs)) = (self.agents[ui].body, a.body) {
                    let ahead = yaw32_from_delta(dx, dy) / OCTANT;
                    // Opposite facings break half-octant ties in opposite directions.
                    if (ours.yaw32 + OCTANT / 2 - 1) / OCTANT % 8 == ahead
                        && (theirs.yaw32 + OCTANT / 2) / OCTANT % 8 == (ahead + 4) % 8
                    {
                        continue;
                    }
                }
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        Battle, KIND_BASE, KIND_TANK, MOBILITY_FLY, Order, OrderTarget, SIDE_ALLY, SIDE_ENEMY,
        SIDE_PLAYER, Unit,
    };
    use crate::map::terrain::{BridgeDeck, Grid};
    use alloc::vec;

    fn tank(id: u32, x: i32, y: i32) -> Unit {
        Unit {
            id,
            x,
            y,
            kind: KIND_TANK,
            side: SIDE_PLAYER,
            hp: 100,
        }
    }

    fn boxed_vehicle() -> Battle {
        let mut units = vec![tank(1, 3, 3)];
        for y in 2..=4 {
            for x in 2..=4 {
                if (x, y) != (3, 3) {
                    units.push(tank(units.len() as u32 + 1, x, y));
                }
            }
        }
        units.push(Unit {
            id: 10,
            x: 9,
            y: 6,
            kind: KIND_BASE,
            side: SIDE_ENEMY,
            hp: 1000,
        });
        let mut b = Battle::new(10, 7, units, vec![false; 70]);
        for id in 1..=9 {
            assert!(b.configure_motion(id, 65));
        }
        b
    }

    #[test]
    fn surrounded_drive_requests_a_free_step_from_one_idle_peer() {
        for refusal in [false, true] {
            let mut b = boxed_vehicle();
            let mut grid = Grid::default();
            grid.resize(10, 7);
            assert!(b.bind_terrain(grid));
            let east = b.index_of(6).unwrap();
            assert!(b.configure_guard(6, 1, true));
            b.agents[east].sleeping = refusal;
            assert_eq!(b.order_move(&[1], 7, 3, false), 1);
            b.tick();
            assert_eq!((b.units[0].x, b.units[0].y), (3, 3));
            if refusal {
                assert!(b.order_idle(6));
                assert!(!b.order_idle(1));
                // No new command to the trapped vehicle. A change of duty
                // unblocks the exit even after a long refusal.
                for _ in 0..=b.blockage_path_delay {
                    b.tick();
                }
                assert_eq!((b.units[0].x, b.units[0].y), (3, 3));
                assert!(b.order_idle(6));
                assert!(!b.order_idle(1));
                assert!(b.agents[0].way.traffic_until.is_none());
                assert_eq!(b.order_stop(&[6]), 1);
                b.tick();
                assert!(b.agents[east].sleeping);
                assert!(b.order_idle(6));
                assert!(!b.order_idle(1));
                assert_eq!(b.order_guard(&[6], false), 1);
                b.tick();
            }
            assert!(
                matches!(b.agents[east].order, Order::Move { x: 5, y: 2..=4 })
                    || b.units[east].x == 5
            );
            for _ in 0..120 {
                b.tick();
            }
            assert_eq!((b.units[0].x, b.units[0].y), (7, 3));
            for i in 1..9 {
                if i != east {
                    assert!(b.order_idle(b.units[i].id));
                }
            }
        }
    }

    #[test]
    fn surrounded_goal_can_require_clearance_even_with_an_open_retreat() {
        for sleep in [false, true] {
            let mut units = vec![tank(1, 2, 4)];
            let mut front = 0;
            for y in 2..=6 {
                for x in 5..=9 {
                    if (x, y) == (7, 4) {
                        continue;
                    }
                    let id = units.len() as u32 + 1;
                    if (x, y) == (5, 4) {
                        front = id;
                    }
                    units.push(tank(id, x, y));
                }
            }
            let mut b = Battle::new(12, 9, units, vec![false; 108]);
            b.set_campaign(true);
            let mut grid = Grid::default();
            grid.resize(12, 9);
            assert!(b.bind_terrain(grid));
            let last = b.units.len() as u32;
            for id in 1..=last {
                assert!(b.configure_motion(id, 65));
                if sleep && id != 1 {
                    b.scenario_sleep(&[id]);
                }
            }
            assert_eq!(b.order_move(&[1], 7, 4, false), 1);
            for _ in 0..160 {
                b.tick();
            }
            let mover = b.units[b.index_of(1).unwrap()];
            let blocker = b.units[b.index_of(front).unwrap()];
            assert_eq!((mover.x, mover.y), if sleep { (4, 4) } else { (5, 4) });
            assert_eq!((blocker.x, blocker.y) == (5, 4), sleep);
            assert_eq!(b.order_idle(1), !sleep);
            for id in 2..=last {
                assert!(b.order_idle(id));
            }
        }
    }

    #[test]
    fn blocked_drive_inside_stopping_radius_keeps_the_near_side() {
        let mut units = vec![tank(1, 2, 4)];
        for y in 3..=5 {
            for x in 6..=8 {
                if (x, y) != (7, 4) {
                    units.push(tank(units.len() as u32 + 1, x, y));
                }
            }
        }
        units.push(tank(units.len() as u32 + 1, 5, 4));
        let mut b = Battle::new(12, 9, units, vec![false; 108]);
        b.set_campaign(true);
        let mut grid = Grid::default();
        grid.resize(12, 9);
        assert!(b.bind_terrain(grid));
        for id in 1..=b.units.len() as u32 {
            assert!(b.configure_motion(id, 65));
        }
        assert_eq!(b.order_move(&[1], 7, 4, false), 1);
        for _ in 0..160 {
            b.tick();
        }
        let mover = b.units[b.index_of(1).unwrap()];
        assert_eq!(mover.x, 5);
        assert_eq!(mover.y.abs_diff(4), 1);
        assert!(b.order_idle(1));
    }

    #[test]
    fn an_expired_queue_cannot_recruit_parked_neighbours_for_a_detour() {
        let mut b = boxed_vehicle();
        let mut grid = Grid::default();
        grid.resize(10, 7);
        assert!(b.bind_terrain(grid));
        assert_eq!(b.order_move(&[1], 7, 3, false), 1);
        b.wait_for_leader(0);
        b.tick = b.agents[0].way.traffic_until.unwrap().get();
        b.tick();
        for id in 2..=9 {
            assert!(b.order_idle(id));
        }
        assert!(b.configure_body_turn(6, 225));
        let i = b.index_of(6).unwrap();
        assert!(b.friendly_roadblock(0, i));
        b.agents[i].body.as_mut().unwrap().turning = true;
        assert!(!b.friendly_roadblock(0, i));
    }

    #[test]
    fn blocked_centre_keeps_its_move_while_the_surrounding_squad_leaves() {
        let mut b = boxed_vehicle();
        b.move_to(&[1], 5, 3);
        b.move_to(&[2, 3, 4, 5, 6, 7, 8, 9], 7, 3);
        assert!(b.wait_for_friendly_traffic(0, 5, 3));
        b.tick();
        assert_eq!((b.units()[0].x, b.units()[0].y), (3, 3));
        assert_eq!(
            b.player_order_target(1),
            Some(OrderTarget::Move { x: 5, y: 3 })
        );
    }

    #[test]
    fn waiting_vehicle_uses_the_first_opening_without_another_command() {
        let mut b = boxed_vehicle();
        b.move_to(&[1], 5, 3);
        b.move_to(&[6], 7, 3);
        b.tick();
        assert_eq!((b.units()[0].x, b.units()[0].y), (3, 3));
        assert_eq!((b.units()[5].x, b.units()[5].y), (5, 3));
        b.tick();
        assert_eq!((b.units()[0].x, b.units()[0].y), (4, 3));
    }

    #[test]
    fn parked_squad_only_stops_blocked_vehicles_inside_the_radius() {
        for (goal, stops) in [
            ((5, 3), true),
            ((5, 4), true),
            ((5, 5), false),
            ((6, 3), false),
        ] {
            let mut b = boxed_vehicle();
            b.move_to(&[1], goal.0, goal.1);
            assert!(!b.wait_for_friendly_traffic(0, goal.0, goal.1));
            b.tick();
            assert_eq!(b.player_order_target(1).is_none(), stops);
        }
    }

    #[test]
    fn stop_radius_is_strict_and_measured_in_three_dimensions() {
        let mut b = boxed_vehicle();
        b.set_drive_stop_radius(512);
        assert!(!b.drive_can_settle(0, 5, 3));
        b.set_drive_stop_radius(513);
        assert!(b.drive_can_settle(0, 5, 3));
        b.set_drive_stop_radius(576);
        assert!(b.drive_can_settle(0, 5, 4));
        let mut levels = vec![0; 70];
        levels[45] = 1;
        levels[34] = 2;
        assert!(b.set_ground_levels(levels));
        assert!(!b.drive_can_settle(0, 5, 4));
        b.set_drive_stop_radius(u32::MAX);
        assert!(!b.drive_can_settle(0, 4, 3));
        assert!(!b.drive_can_settle(0, i32::MAX, 3));
        b.set_drive_stop_radius(0);
        assert!(!b.drive_can_settle(0, 4, 4));
    }

    #[test]
    fn bridge_deck_and_tunnel_affect_the_stop_band() {
        let mut b = boxed_vehicle();
        let mut grid = Grid::default();
        grid.resize(10, 7);
        assert!(grid.set_bridge(3, 3, BridgeDeck::High, 4, None));
        assert!(grid.set_bridge(4, 3, BridgeDeck::High, 4, None));
        assert!(b.bind_terrain(grid));
        assert!(!b.drive_can_settle(0, 4, 3));
        assert!(b.set_loco_bridge(1, true));
        assert!(b.drive_can_settle(0, 4, 3));
        b.terrain_grid_mut().unwrap().get_mut(3, 3).unwrap().terrain = super::TUNNEL_TERRAIN;
        assert!(!b.drive_can_settle(0, 4, 3));
    }

    #[test]
    fn traffic_requires_a_live_allied_ground_mover_on_the_approach() {
        let mut b = boxed_vehicle();
        let east = b.index_of(6).unwrap();
        assert_eq!((b.units[east].x, b.units[east].y), (4, 3));
        b.agents[east].order = Order::Move { x: 7, y: 3 };
        assert!(!b.wait_for_friendly_traffic(0, 1, 3));
        b.units[east].side = SIDE_ENEMY;
        assert!(!b.wait_for_friendly_traffic(0, 5, 3));
        b.units[east].side = SIDE_ALLY;
        assert!(b.wait_for_friendly_traffic(0, 5, 3));
        b.agents[east].order = Order::Idle;
        b.agents[east].move_cooldown = 1;
        assert!(b.wait_for_friendly_traffic(0, 5, 3));
        assert!(b.configure_body_turn(1, 225));
        assert!(b.configure_body_turn(6, 225));
        assert!(b.seed_body_yaw(1, 64));
        assert!(b.seed_body_yaw(6, 192));
        assert!(!b.wait_for_friendly_traffic(0, 5, 3));
        assert!(b.seed_body_yaw(6, 64));
        assert!(b.wait_for_friendly_traffic(0, 5, 3));
        assert!(b.set_mobility(6, MOBILITY_FLY));
        assert!(!b.wait_for_friendly_traffic(0, 5, 3));
    }
}
