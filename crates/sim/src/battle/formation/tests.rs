use super::*;
use crate::battle::{
    KIND_BASE, KIND_INFANTRY, KIND_TANK, LocomotorKind, Order, SIDE_PLAYER, Unit, UnitSpec,
};
use crate::map::terrain::Grid;
use alloc::{vec, vec::Vec};

fn squad(layout: &[(u8, i32, i32)]) -> Battle {
    let units = layout
        .iter()
        .enumerate()
        .map(|(i, &(kind, x, y))| Unit {
            id: i as u32 + 1,
            kind,
            side: SIDE_PLAYER,
            x,
            y,
            hp: 100,
        })
        .collect();
    let mut b = Battle::new(96, 96, units, vec![false; 96 * 96]);
    b.set_campaign(true);
    let mut grid = Grid::default();
    grid.resize(96, 96);
    assert!(b.bind_terrain(grid));
    for (i, &(kind, _, _)) in layout.iter().enumerate() {
        let id = i as u32 + 1;
        if kind == KIND_BASE {
            continue;
        }
        let foot = kind == KIND_INFANTRY;
        assert!(b.configure(
            id,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_locomotor(
            id,
            if foot {
                LocomotorKind::Foot
            } else {
                LocomotorKind::Drive
            }
        ));
        assert!(b.configure_motion(id, if foot { 100 } else { 65 }));
    }
    b
}

fn goal(b: &Battle, id: u32) -> Cell {
    match b.agents[b.index_of(id).unwrap()].order {
        Order::Move { x, y } => (x, y),
        other => panic!("expected a move, got {other:?}"),
    }
}

#[test]
fn drive_column_keeps_its_lane_and_reserves_each_slot_in_visit_order() {
    for rear_first in [true, false] {
        let mut layout = [(KIND_TANK, 8, 10); 6];
        for (i, (_, x, _)) in layout.iter_mut().enumerate() {
            *x += if rear_first { i } else { 5 - i } as i32;
        }
        let mut b = squad(&layout);
        let mut ids = [1, 2, 3, 4, 5, 6];
        if rear_first {
            ids.reverse();
        }
        for id in ids {
            let i = b.index_of(id).unwrap();
            b.agents[i].spec.as_mut().unwrap().speed = 7;
            assert!(b.configure_body_turn(id, 360));
            assert!(b.seed_body_yaw(id, 64));
        }
        assert_eq!(b.order_move(&ids, 26, 10, false), 6);
        let goals = ids.map(|id| goal(&b, id));
        let mut started = [0; 6];
        let mut stopped = [0; 6];
        for tick in 1..=180 {
            b.tick();
            let mut previous = i32::MAX;
            for (n, id) in ids.into_iter().enumerate() {
                let i = b.index_of(id).unwrap();
                let u = b.units[i];
                assert_eq!(u.y, 10);
                assert!(u.x < previous);
                previous = u.x;
                let cell = b.cell_index(u.x, u.y).unwrap();
                assert_eq!(b.occ[cell], i as u32 + 1);
                if started[n] == 0 && u.x != layout[i].1 {
                    started[n] = tick;
                }
                if stopped[n] == 0 && (u.x, u.y) == goals[n] && b.agents[i].move_cooldown == 0 {
                    stopped[n] = tick;
                }
            }
        }
        assert_eq!(
            started,
            if rear_first {
                [1, 2, 3, 4, 5, 6]
            } else {
                [1; 6]
            }
        );
        if rear_first {
            assert_eq!(stopped, [154, 156, 157, 158, 160, 161]);
        } else {
            assert!(stopped.iter().all(|t| (154..=161).contains(t)));
        }
    }
}

#[test]
fn drive_following_a_slower_vehicle_retains_the_passing_turn() {
    for (dx, dy, yaw) in [(1, 0, 64), (-1, 0, 192), (0, 1, 128), (0, -1, 0)] {
        for (x, y) in [(49, 68), (50, 69)] {
            let mut b = squad(&[(KIND_TANK, x - dx, y - dy), (KIND_TANK, x, y)]);
            for (i, speed) in [7, 6].into_iter().enumerate() {
                let id = i as u32 + 1;
                b.agents[i].spec.as_mut().unwrap().speed = speed;
                assert!(b.configure_body_turn(id, 225));
                assert!(b.seed_body_yaw(id, yaw));
            }
            assert_eq!(b.order_move(&[2, 1], x + 11 * dx, y + 11 * dy, false), 2);
            let goals = [1, 2].map(|id| goal(&b, id));
            for tick in 1..=260 {
                b.tick();
                let [rear, front] = [b.units[0], b.units[1]];
                assert_ne!((rear.x, rear.y), (front.x, front.y));
                if (2..18).contains(&tick) {
                    assert_eq!((rear.x, rear.y), (x, y));
                }
                if tick == 18 {
                    // Stay in the same two-cell corridor when either side is open.
                    let lane = if dx != 0 {
                        (x + dx, y ^ 1)
                    } else {
                        (x ^ 1, y + dy)
                    };
                    assert_eq!((rear.x, rear.y), lane, "direction {dx} {dy}");
                }
            }
            for (u, expected) in b.units.iter().zip(goals) {
                assert_eq!((u.x, u.y), expected);
            }
        }
    }
}

#[test]
fn drive_a_passing_vehicle_keeps_its_bend_exit_until_handoff() {
    for rear_first in [true, false] {
        let mut layout = [
            (KIND_TANK, 47, 68),
            (KIND_TANK, 48, 68),
            (KIND_TANK, 49, 68),
        ];
        if !rear_first {
            layout.reverse();
        }
        let mut b = squad(&layout);
        b.set_path_delays(8, 60);
        let mut ids = [1, 2, 3];
        if rear_first {
            ids.reverse();
        }
        for (id, speed) in ids.into_iter().zip([6, 7, 10]) {
            let i = b.index_of(id).unwrap();
            b.agents[i].spec.as_mut().unwrap().speed = speed;
            assert!(b.configure_body_turn(id, 225));
            assert!(b.seed_body_yaw(id, 64));
        }
        assert_eq!(b.order_move(&ids, 63, 68, false), 3);
        let goals = ids.map(|id| goal(&b, id));
        let middle = b.index_of(ids[1]).unwrap();
        let rear = b.index_of(ids[2]).unwrap();
        let pass = if rear_first { 16 } else { 14 };
        let resume = if rear_first { 26 } else { 25 };
        for tick in 1..=300 {
            b.tick();
            for (i, u) in b.units.iter().enumerate() {
                assert!(!b.claimed_bend_exit(i, (u.x, u.y)));
            }
            // The rear vehicle has taken the bend before the middle
            // one completes its pivot. The latter has to search again.
            if tick == pass {
                assert_eq!((b.units[rear].x, b.units[rear].y), (49, 69));
                assert!(b.claimed_bend_exit(middle, (50, 69)));
            }
            if (pass..resume).contains(&tick) {
                assert_eq!((b.units[middle].x, b.units[middle].y), (49, 68));
            }
            if tick == resume {
                assert_eq!((b.units[middle].x, b.units[middle].y), (50, 68));
                assert_eq!((b.units[rear].x, b.units[rear].y), (50, 69));
            }
        }
        for (id, expected) in ids.into_iter().zip(goals) {
            let u = b.units[b.index_of(id).unwrap()];
            assert_eq!((u.x, u.y), expected);
        }
    }
}

#[test]
fn drive_mixed_column_does_not_steal_a_pending_bend() {
    for (row, expected) in [
        (68, [202, 214, 119, 198, 201, 122]),
        (67, [202, 254, 119, 198, 226, 122]),
    ] {
        check_mixed_column(row, expected);
    }
}

fn check_mixed_column(row: i32, expected: [u32; 6]) {
    let mut layout = [(KIND_TANK, 44, row); 6];
    for (i, (_, x, _)) in layout.iter_mut().enumerate() {
        *x += i as i32;
    }
    let mut b = squad(&layout);
    b.set_path_delays(8, 60);
    let ids = [6, 5, 4, 3, 2, 1];
    for (id, speed) in ids.into_iter().zip([6, 7, 10, 6, 7, 10]) {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_mut().unwrap().speed = speed;
        assert!(b.configure_body_turn(id, 225));
        assert!(b.seed_body_yaw(id, 64));
    }
    assert_eq!(b.order_move(&ids, 62, row, false), 6);
    let goals = ids.map(|id| goal(&b, id));
    let mut stops = [0; 6];
    for tick in 1..=300 {
        b.tick();
        for (k, id) in ids.into_iter().enumerate() {
            let i = b.index_of(id).unwrap();
            let u = b.units[i];
            assert!(!b.claimed_bend_exit(i, (u.x, u.y)), "tick {tick} unit {id}");
            if row == 67 && k == 1 && (180..=187).contains(&tick) {
                // The peer leaves this path at an angle. Keep the next
                // diagonal step, but wait for the mark to actually clear.
                assert_eq!((u.x, u.y), if tick < 187 { (60, 66) } else { (61, 67) });
            }
            if stops[k] == 0 && b.agents[i].move_cooldown == 0 && (u.x, u.y) == goals[k] {
                stops[k] = tick;
            }
        }
    }
    assert_eq!(stops, expected);
}

#[test]
fn drive_overtake_penalties_are_local_to_the_projected_lane_and_layer() {
    use crate::battle::vehicle_column::Probe;
    let mut b = squad(&[
        (KIND_TANK, 10, 10),
        (KIND_TANK, 11, 10),
        (KIND_TANK, 12, 10),
        (KIND_TANK, 12, 11),
    ]);
    for id in 2..=4 {
        assert_eq!(b.order_move(&[id], 20, 10, false), 1);
    }
    b.ensure_occupancy();
    b.column_probe = Some(Probe::Overtake {
        ui: 0,
        oi: 1,
        span: 3,
    });
    for (at, cost) in [
        ((11, 10), 4),
        ((12, 10), 4),
        ((12, 11), 16),
        ((14, 10), 4),
        ((15, 10), 1),
    ] {
        let cell = b.cell_index(at.0, at.1).unwrap();
        assert_eq!(b.traffic_cost(cell, at, false, 1), cost);
        assert_eq!(b.traffic_cost(cell, at, true, 1), 1);
    }
}

#[test]
fn drive_turn_to_departing_goal_recovers_when_its_occupant_changes_orders() {
    for change in 0..3 {
        let mut b = squad(&[(KIND_TANK, 50, 69), (KIND_TANK, 50, 68)]);
        b.set_path_delays(8, 60);
        for id in [1, 2] {
            let i = b.index_of(id).unwrap();
            b.agents[i].spec.as_mut().unwrap().speed = 7;
            assert!(b.configure_body_turn(id, 225));
            assert!(b.seed_body_yaw(id, 64));
        }
        assert_eq!(b.order_move(&[2], 51, 69, false), 1);
        assert_eq!(b.order_move(&[1], 53, 69, false), 1);
        let mut stepped = None;
        for t in 1..=180 {
            if t == 3 {
                match change {
                    1 => {
                        assert_eq!(b.order_stop(&[1]), 1);
                    }
                    2 => {
                        assert_eq!(b.order_move(&[1], 48, 72, false), 1);
                    }
                    _ => {}
                }
            }
            b.tick();
            for (i, u) in b.units.iter().enumerate() {
                assert_eq!(b.occ[b.cell_index(u.x, u.y).unwrap()], i as u32 + 1);
                assert!(!b.claimed_bend_exit(i, (u.x, u.y)));
            }
            if (b.units[1].x, b.units[1].y) == (51, 69) {
                stepped.get_or_insert(t);
            }
        }
        assert!(b.order_idle(2));
        match change {
            0 => assert_eq!(stepped, Some(10)),
            1 => assert_eq!(stepped, None),
            _ => assert!(stepped.is_some()),
        }
        // A cancelled departure cannot leave a wait on the next order.
        assert_eq!(b.order_move(&[2], 55, 65, false), 1);
        assert!(b.agents[1].way.traffic_until.is_none());
        for _ in 0..180 {
            b.tick();
        }
        assert_eq!((b.units[1].x, b.units[1].y), (55, 65));
    }
}

#[test]
fn drive_column_rechecks_the_next_cell_after_turning_in_place() {
    let mut b = squad(&[
        (KIND_TANK, 44, 63),
        (KIND_TANK, 45, 64),
        (KIND_TANK, 46, 65),
        (KIND_TANK, 47, 66),
        (KIND_TANK, 48, 67),
        (KIND_TANK, 49, 68),
    ]);
    b.set_path_delays(8, 60);
    let ids = [6, 5, 4, 3, 2, 1];
    for id in ids {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_mut().unwrap().speed = 7;
        assert!(b.configure_body_turn(id, 225));
        assert!(b.seed_body_yaw(id, 96));
    }
    assert_eq!(b.order_move(&ids, 58, 77, false), 6);
    let goals = ids.map(|id| goal(&b, id));
    let follower = b.index_of(2).unwrap();
    let mut stops = [0; 6];
    for tick in 1..=260 {
        b.tick();
        let u = b.units[follower];
        match tick {
            109..=115 => assert_eq!((u.x, u.y), (52, 71)),
            116 => assert_eq!((u.x, u.y), (53, 72)),
            _ => {}
        }
        for (k, id) in ids.into_iter().enumerate() {
            let i = b.index_of(id).unwrap();
            let u = b.units[i];
            if tick == 132 && k == 2 {
                // Waiting for the bend exit changed the second leg of the turn.
                assert_eq!((u.x, u.y), (54, 73));
            }
            if stops[k] == 0 && b.agents[i].move_cooldown == 0 && (u.x, u.y) == goals[k] {
                stops[k] = tick;
            }
        }
    }
    assert_eq!(stops, [161, 174, 229, 181, 206, 207]);
}

fn diagonal_pair(x: i32, y: i32, leader_speed: u16) -> Battle {
    let mut b = squad(&[(KIND_TANK, x - 1, y - 1), (KIND_TANK, x, y)]);
    b.set_path_delays(8, 60);
    for (id, speed) in [(1, 7), (2, leader_speed)] {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_mut().unwrap().speed = speed;
        assert!(b.configure_body_turn(id, 225));
        assert!(b.seed_body_yaw(id, 96));
    }
    assert_eq!(b.order_move(&[2, 1], x + 10, y + 10, false), 2);
    b
}

#[test]
fn drive_column_refines_the_blocked_step_only_where_the_line_leaves_its_sectors() {
    // Moving the same order one cell shifts the first bend to a later handoff.
    for (x, first_bend, arrival) in [(49, 29, 166), (50, 69, 161)] {
        let mut b = diagonal_pair(x, 68, 7);
        let i = b.index_of(1).unwrap();
        let goal = goal(&b, 1);
        let mut turn = None;
        for tick in 1..=arrival {
            b.tick();
            let u = b.units[i];
            if b.agents[i].motion.track.bending() {
                turn.get_or_insert(tick);
            }
            assert!(!b.claimed_bend_exit(i, (u.x, u.y)));
            assert_eq!(
                (u.x, u.y) == goal && b.agents[i].move_cooldown == 0,
                tick == arrival
            );
        }
        assert_eq!(turn, Some(first_bend));
        assert!(!b.has_traffic_route(1));
    }
}

#[test]
fn drive_column_refinement_respects_playable_area() {
    let mut b = diagonal_pair(49, 68, 7);
    let mut playable = vec![true; b.cell_count()];
    // The direct line is playable, but the adjacent turn is outside the map.
    let edge = b.cell_index(51, 68).unwrap();
    playable[edge] = false;
    assert!(b.reopen_playable(playable));
    for _ in 0..28 {
        b.tick();
    }
    assert!(!b.has_traffic_route(1));
    let goal = goal(&b, 1);
    for _ in 0..220 {
        b.tick();
        assert_eq!(b.occ[edge], 0);
    }
    let u = b.units[b.index_of(1).unwrap()];
    assert_eq!((u.x, u.y), goal);
}

#[test]
fn drive_column_only_drops_the_route_when_replacing_the_active_order() {
    let mut b = diagonal_pair(49, 68, 7);
    for _ in 0..28 {
        b.tick();
    }
    assert!(b.has_traffic_route(1));
    assert_eq!(b.order_move(&[1], -1, 44, false), 0);
    assert!(b.has_traffic_route(1));
    assert_eq!(b.order_move(&[1], 30, 44, true), 1);
    assert!(b.has_traffic_route(1));
    assert_eq!(b.order_move(&[1], 50, 44, false), 1);
    assert!(!b.has_traffic_route(1));
    for _ in 0..300 {
        b.tick();
    }
    let u = b.units[b.index_of(1).unwrap()];
    assert_eq!((u.x, u.y), (50, 44));
}

#[test]
fn drive_column_retains_only_the_new_plan_when_overtaking() {
    // A pair catches a slower vehicle while following a diagonal route.
    let mut b = squad(&[
        (KIND_TANK, 39, 38),
        (KIND_TANK, 40, 39),
        (KIND_TANK, 42, 41),
    ]);
    b.set_path_delays(8, 60);
    for (id, speed) in [(1, 7), (2, 7), (3, 6)] {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_mut().unwrap().speed = speed;
        assert!(b.configure_body_turn(id, 225));
        assert!(b.seed_body_yaw(id, 96));
    }
    assert_eq!(b.order_move(&[2, 1], 65, 64, false), 2);
    assert_eq!(b.order_move(&[3], 70, 69, false), 1);
    let mut followed = false;
    let mut passed = false;
    for _ in 0..480 {
        b.tick();
        if b.has_passing_detour(2) {
            assert!(!b.has_traffic_route(2));
            if followed {
                passed = true;
                break;
            }
        }
        followed |= b.has_traffic_route(2);
    }
    assert!(passed);
    assert_eq!(b.order_move(&[2], 14, 17, false), 1);
    assert!(!b.has_passing_detour(2));
}

#[test]
fn drive_column_route_survives_the_wait_but_not_stop() {
    let mut b = diagonal_pair(49, 68, 7);
    for _ in 0..28 {
        b.tick();
    }
    assert!(b.has_traffic_route(1));
    let mut other = diagonal_pair(49, 68, 7);
    for _ in 0..28 {
        other.tick();
    }
    assert_eq!(b.sync_stamp(), other.sync_stamp());
    other.ground_path.discard_route(1);
    assert_ne!(b.save_stamp(), other.save_stamp());
    assert_ne!(b.sync_stamp(), other.sync_stamp());
    assert_eq!(b.order_stop(&[1]), 1);
    assert!(!b.has_traffic_route(1));
    for _ in 0..50 {
        b.tick();
    }
    let u = b.units[b.index_of(1).unwrap()];
    assert_eq!((u.x, u.y), (50, 69));
}

#[test]
fn drive_cannot_commit_a_turn_over_a_moving_peer() {
    let mut b = diagonal_pair(49, 48, 6);
    let goals = [goal(&b, 1), goal(&b, 2)];
    for _ in 0..300 {
        b.tick();
        for (i, u) in b.units.iter().enumerate() {
            assert!(!b.claimed_bend_exit(i, (u.x, u.y)));
            assert_eq!(b.occ[b.cell_index(u.x, u.y).unwrap()], i as u32 + 1);
        }
    }
    for (u, goal) in b.units.iter().zip(goals) {
        assert_eq!((u.x, u.y), goal);
    }
}

#[test]
fn drive_trapped_neighbours_cannot_keep_each_other_moving_forever() {
    let mut layout = vec![(KIND_TANK, 4, 4), (KIND_TANK, 5, 4)];
    for x in 3..=6 {
        for y in 3..=5 {
            if y != 4 || !matches!(x, 4 | 5) {
                layout.push((KIND_TANK, x, y));
            }
        }
    }
    for delay in [3, 8] {
        let mut b = squad(&layout);
        b.set_path_delays(2, delay);
        b.set_drive_stop_radius(3 * 256);
        assert_eq!(b.order_move(&[1], 6, 6, false), 1);
        assert_eq!(b.order_move(&[2], 3, 6, false), 1);
        for _ in 0..delay {
            b.tick();
            assert!(!b.order_idle(1));
            assert!(!b.order_idle(2));
        }
        b.tick();
        for id in [1, 2] {
            assert!(b.order_idle(id));
        }
        assert_eq!(b.order_move(&[1], 14, 4, false), 1);
        b.tick();
        assert!(!b.order_idle(1));
    }
}

#[test]
fn drive_detours_after_an_unmoving_leader_and_stop_cancels_the_wait() {
    for stop in [false, true] {
        let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 3, 2)]);
        b.set_path_delays(2, 4);
        assert_eq!(b.order_move(&[1, 2], 14, 2, false), 2);
        // Leave the leader's destination intact without advancing its drive.
        for tick in 1..=4 {
            b.tick = tick;
            b.resolve_movers(0..1, false);
            assert_eq!((b.units[0].x, b.units[0].y), (2, 2));
        }
        let stamp = b.sync_stamp();
        let deadline = b.agents[0].way.traffic_until.take();
        assert_ne!(stamp, b.sync_stamp());
        b.agents[0].way.traffic_until = deadline;
        if stop {
            assert_eq!(b.order_stop(&[1]), 1);
        }
        b.tick = 5;
        b.resolve_movers(0..1, false);
        assert!(b.agents[0].way.traffic_until.is_none());
        if stop {
            assert_eq!((b.units[0].x, b.units[0].y), (2, 2));
        } else {
            assert_ne!(b.units[0].y, 2);
        }
        assert_eq!((b.units[1].x, b.units[1].y), (3, 2));
    }
}

#[test]
fn drive_probe_never_grants_a_lease_or_waits_on_a_stopped_or_oncoming_vehicle() {
    let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 3, 2)]);
    assert_eq!(b.order_move(&[1, 2], 14, 2, false), 2);
    let cell = b.cell_index(3, 2).unwrap();
    b.column_probe = b.drive_probe(0);
    assert!(!b.route_layer_blocked(cell, MOBILITY_LAND, 1));
    assert!(!b.passable_for(3, 2, 1));
    b.agents[1].order = Order::Move { x: 1, y: 2 };
    assert!(b.route_layer_blocked(cell, MOBILITY_LAND, 1));
    b.column_probe = None;
    assert_eq!(b.order_stop(&[2]), 1);
    b.column_probe = b.drive_probe(0);
    assert!(b.route_layer_blocked(cell, MOBILITY_LAND, 1));
    b.agents[1].order = Order::Move { x: 15, y: 2 };
    b.units[1].side = crate::battle::SIDE_ENEMY;
    assert!(b.route_layer_blocked(cell, MOBILITY_LAND, 1));
}

#[test]
fn walkers_share_a_goal_until_all_three_spots_are_reserved() {
    let mut b = squad(&[
        (KIND_INFANTRY, 7, 8),
        (KIND_INFANTRY, 8, 7),
        (KIND_INFANTRY, 8, 8),
        (KIND_INFANTRY, 9, 8),
        (KIND_TANK, 9, 9),
    ]);
    b.seed_infantry_spots(&[(1, 2), (2, 2), (3, 2), (4, 2)]);
    for id in [1, 2] {
        assert!(b.passable_for(8, 8, id));
        assert_eq!(b.order_move(&[id], 8, 8, false), 1);
        assert_eq!(goal(&b, id), (8, 8));
        b.resolve_movement();
        let u = b.units[b.index_of(id).unwrap()];
        assert_eq!((u.x, u.y), (8, 8));
    }
    let mut spots = [1, 2, 3].map(|id| b.unit_sub_cell(id).unwrap());
    spots.sort_unstable();
    assert_eq!(spots, [2, 3, 4]);
    for id in [4, 5] {
        assert!(!b.passable_for(8, 8, id));
        assert_eq!(b.order_move(&[id], 8, 8, false), 1);
        assert_ne!(goal(&b, id), (8, 8));
    }
}

#[test]
fn an_enemy_is_not_a_free_walking_spot() {
    let mut b = squad(&[(KIND_INFANTRY, 7, 8), (KIND_INFANTRY, 8, 8)]);
    b.units[1].side = 1;
    assert!(!b.passable_for(8, 8, 1));
    assert_eq!(b.order_move(&[1], 8, 8, false), 1);
    assert_ne!(goal(&b, 1), (8, 8));
}

#[test]
fn wedge_keeps_its_center_and_shares_outer_goals() {
    let mut layout = Vec::new();
    for row in 0..=10 {
        for x in 59 - row..=59 {
            let kind = if row < 2 { KIND_TANK } else { KIND_INFANTRY };
            layout.push((kind, x, 62 + row));
        }
    }
    let mut b = squad(&layout);
    let ids: Vec<u32> = (1..=66).collect();
    b.seed_infantry_spots(&ids[3..].iter().map(|&id| (id, 1)).collect::<Vec<_>>());
    assert_eq!(b.order_move(&ids, 64, 82, false), 66);
    let mut goals = Vec::new();
    for (&id, &(_, x, y)) in ids.iter().zip(&layout) {
        let expected = match (x, y) {
            (59, 62) => (66, 76),
            (59, 63) => (67, 77),
            (49, 72) => (58, 84),
            (50, 72) => (59, 85),
            _ => (x + 8, y + 13),
        };
        assert_eq!(goal(&b, id), expected, "source ({x},{y})");
        goals.push(expected);
    }
    goals.sort_unstable();
    goals.dedup();
    assert_eq!(goals.len(), 62);
}

#[test]
fn replacement_uses_physical_grouping_without_breaking_a_stride() {
    let mut b = squad(&[
        (KIND_INFANTRY, 5, 5),
        (KIND_INFANTRY, 5, 5),
        (KIND_INFANTRY, 11, 5),
    ]);
    assert_eq!(b.order_move(&[1], 5, 6, false), 1);
    b.resolve_movement();
    assert_eq!((b.units[0].x, b.units[0].y), (5, 6));
    let position = b.surface_position_at(0);
    let remaining = b.agents[0].move_cooldown;
    let spot = b.unit_sub_cell(1);
    assert!(remaining > 0);
    assert_eq!((position.0[1] + 128) / 256, 5);
    assert_eq!(b.order_move(&[1, 2, 3], 15, 20, false), 3);
    assert_eq!(goal(&b, 1), (15, 20));
    assert_eq!(goal(&b, 2), goal(&b, 1));
    assert_eq!(goal(&b, 3), (16, 20));
    assert_eq!(b.surface_position_at(0), position);
    assert_eq!(b.agents[0].move_cooldown, remaining);
    assert_eq!(b.unit_sub_cell(1), spot);
}

#[test]
fn blocked_last_probe_keeps_the_last_claimed_navigation_cell() {
    let mut b = squad(&[(KIND_TANK, 69, 63), (KIND_BASE, 60, 71)]);
    assert!(b.reserve_structure(2, 4, 4));
    b.ensure_occupancy();
    let mut claimed = [false; SPAN * SPAN];
    for point in [(0, -1), (1, -2), (1, -3), (2, -4)] {
        claimed[mark(point)] = true;
    }
    assert_eq!(offset((5, -10), 6), (3, -5));
    assert_eq!(
        b.probe_formation_ray((57, 79), (5, -10), 0, &claimed),
        (2, -4)
    );
    assert!(b.remove_structure(2));
    b.ensure_occupancy();
    assert_eq!(
        b.probe_formation_ray((57, 79), (5, -10), 0, &claimed),
        (3, -5)
    );
}

#[test]
fn a_pair_uses_the_later_center_tie_and_single_moves_stay_exact() {
    let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2)]);
    assert_eq!(b.order_move(&[1, 2], 16, 16, false), 2);
    assert_eq!(goal(&b, 2), (16, 16));
    assert_eq!(goal(&b, 1), (15, 16));
    assert_eq!(b.order_move(&[1], 16, 16, false), 1);
    assert_eq!(goal(&b, 1), (16, 16));
    assert_eq!(b.order_attack_move(&[1, 2], 20, 20, false), 2);
    assert_eq!(goal(&b, 1), (20, 20));
}

#[test]
fn queued_guards_keep_selection_ties_and_recheck_members_when_ready() {
    let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2), (KIND_TANK, 9, 2)]);
    assert_eq!(b.order_guard_area(&[2, 3, 1, 2], 16, 16, true), 3);
    assert_eq!(b.order_guard_area(&[2, 1, 2], 16, 16, true), 2);
    assert_eq!(b.unit_order_depth(2), 2);
    b.units[2].side = crate::battle::SIDE_ENEMY;
    b.tick_order_queues();
    assert_eq!(goal(&b, 1), (16, 16));
    assert_eq!(goal(&b, 2), (17, 16));
    assert_eq!(b.agents[2].order, Order::Idle);
    assert_eq!(b.unit_order_depth(3), 0);
    assert_eq!(b.unit_order_depth(1), 1);
    assert_eq!(b.unit_order_depth(2), 1);
}

#[test]
fn formation_ties_preserve_first_occurrence_after_filtering_and_sorting() {
    let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2)]);
    assert_eq!(b.order_move(&[2, u32::MAX, 1, 2], 16, 16, false), 2);
    assert_eq!(goal(&b, 1), (16, 16));
    assert_eq!(goal(&b, 2), (17, 16));
    assert_eq!(b.order_ids, [1, 2]);
}

#[test]
fn formation_even_center_choices_follow_selection_and_odd_center_is_stable() {
    let mut b = squad(&[
        (KIND_TANK, 2, 2),
        (KIND_TANK, 3, 2),
        (KIND_TANK, 4, 2),
        (KIND_TANK, 5, 2),
    ]);
    for (ids, center) in [
        (&[1, 2, 3, 4][..], 3),
        (&[4, 3, 2, 1][..], 2),
        (&[1, 2, 3][..], 2),
        (&[3, 2, 1][..], 2),
    ] {
        assert_eq!(b.order_move(ids, 16, 16, false), ids.len() as u32);
        assert_eq!(goal(&b, center), (16, 16));
    }
}

#[test]
fn queued_moves_preserve_relative_order_and_deduplicate_each_command() {
    let mut b = squad(&[(KIND_TANK, 2, 2), (KIND_TANK, 8, 2)]);
    for _ in 0..2 {
        assert_eq!(b.order_move(&[2, u32::MAX, 1, 2], 16, 16, true), 2);
    }
    assert_eq!(b.unit_order_depth(1), 2);
    assert_eq!(b.unit_order_depth(2), 2);
    b.tick_order_queues();
    assert_eq!(goal(&b, 1), (16, 16));
    assert_eq!(goal(&b, 2), (17, 16));
    assert_eq!(b.order_ids, [1, 2]);
    assert_eq!(b.unit_order_depth(1), 1);
    assert_eq!(b.unit_order_depth(2), 1);
}

#[test]
fn ray_length_never_truncates_a_large_selection() {
    let layout: Vec<_> = (0..182)
        .map(|i| (KIND_TANK, 1 + i % 14, 1 + i / 14))
        .collect();
    let mut b = squad(&layout);
    let ids: Vec<u32> = (1..=182).collect();
    assert_eq!(b.order_move(&ids, 64, 64, false), 182);
    let storage = b.formation.as_ptr();
    assert_eq!(b.order_move(&ids, 72, 65, false), 182);
    assert_eq!(storage, b.formation.as_ptr());
    for id in ids {
        let (x, y) = goal(&b, id);
        assert!(x.abs_diff(72) <= REACH as u32 && y.abs_diff(65) <= REACH as u32);
    }
}

#[test]
fn drive_column_replans_from_the_last_visited_position() {
    let mut b = squad(&[
        (KIND_TANK, 62, 60),
        (KIND_TANK, 61, 61),
        (KIND_TANK, 60, 62),
        (KIND_TANK, 59, 63),
        (KIND_TANK, 58, 64),
        (KIND_TANK, 57, 65),
    ]);
    b.set_path_delays(8, 60);
    let ids = [6, 5, 4, 3, 2, 1];
    for id in ids {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_mut().unwrap().speed = 7;
        assert!(b.configure_body_turn(id, 225));
        assert!(b.seed_body_yaw(id, 160));
    }
    assert_eq!(b.order_move(&ids, 47, 75, false), 6);
    let goals = ids.map(|id| goal(&b, id));
    let mut stops = [0; 6];
    for tick in 1..=260 {
        b.tick();
        if tick == 147 {
            // The leader was still on its old cell during the third
            // vehicle's search. Its next bend goes through the west exit.
            let i = b.index_of(4).unwrap();
            assert!(b.agents[i].motion.track.bending());
        }
        for (k, id) in ids.into_iter().enumerate() {
            let i = b.index_of(id).unwrap();
            let u = b.units[i];
            assert!(!b.claimed_bend_exit(i, (u.x, u.y)));
            if stops[k] == 0 && b.agents[i].move_cooldown == 0 && (u.x, u.y) == goals[k] {
                stops[k] = tick;
            }
        }
    }
    assert_eq!(stops, [174, 188, 239, 195, 191, 196]);
}

#[test]
fn drive_rechecks_the_exit_after_turning_toward_a_free_corner() {
    for (extra_y, height, radius, expected) in [
        (0, 2, 576, (20, 20)),
        (0, 2, 384, (21, 21)),
        (1, 2, 576, (21, 21)),
        (1, 2, 640, (20, 20)),
        (1, 0, 576, (20, 20)),
    ] {
        let mut b = squad(&[
            (KIND_TANK, 20, 20),
            (KIND_TANK, 23, 20 + extra_y),
            (KIND_TANK, 20, 19),
            (KIND_TANK, 21, 19),
            (KIND_TANK, 22, 19),
            (KIND_TANK, 21, 20),
        ]);
        let mut grid = Grid::default();
        grid.resize(96, 96);
        for y in 0..96 {
            for x in 0..96 {
                grid.get_mut(x, y).unwrap().z = height;
            }
        }
        assert!(b.bind_terrain(grid));
        b.set_drive_stop_radius(radius);
        assert!(b.configure_body_turn(1, 225));
        assert!(b.seed_body_yaw(1, 224));
        assert_eq!(b.order_move(&[1], 22, 20 + extra_y, false), 1);
        b.tick();
        assert_eq!(b.agents[0].way.arrival_turn, Some((1, 1)));
        assert_eq!(b.order_move(&[2], 22, 20 + extra_y, false), 1);
        for _ in 0..120 {
            b.tick();
        }
        assert_eq!((b.units[1].x, b.units[1].y), (22, 20 + extra_y));
        assert_eq!(
            (b.units[0].x, b.units[0].y),
            expected,
            "dy={extra_y} height={height} radius={radius}"
        );
        assert!(b.order_idle(1));
        assert!(b.agents[0].way.arrival_turn.is_none());
    }
}

fn passing_pair(fast: Option<bool>, slow: Option<bool>, terrain: bool) -> Battle {
    use crate::battle::{NavalProfile, ShipRules};
    let mut b = squad(&[(KIND_TANK, 10, 18), (KIND_TANK, 14, 18)]);
    if !terrain {
        b.clear_terrain();
    }
    b.set_path_delays(8, 60);
    for (id, speed, throttle) in [(1, 10, fast), (2, 4, slow)] {
        let i = b.index_of(id).unwrap();
        b.agents[i].spec.as_mut().unwrap().speed = speed;
        assert!(b.configure_body_turn(id, 225));
        assert!(b.seed_body_yaw(id, 64));
        if let Some(accelerates) = throttle {
            assert!(b.configure_naval(
                id,
                NavalProfile {
                    ship: Some(ShipRules::new(accelerates, 30_000, 2_000, 500)),
                    ..Default::default()
                }
            ));
        }
    }
    assert_eq!(b.order_move(&[1], 42, 18, false), 1);
    assert_eq!(b.order_move(&[2], 65, 18, false), 1);
    b
}

#[test]
fn faster_drive_passes_throttle_and_fixed_leaders_without_sharing_a_cell() {
    for (fast, slow) in [
        (None, Some(true)),
        (None, Some(false)),
        (Some(true), None),
        (Some(true), Some(true)),
        (None, None),
    ] {
        for terrain in [false, true] {
            let mut b = passing_pair(fast, slow, terrain);
            let mut passed = false;
            let mut changed_lane = false;
            for _ in 0..600 {
                b.tick();
                let [rear, front] = [b.units[0], b.units[1]];
                assert_ne!((rear.x, rear.y), (front.x, front.y));
                changed_lane |= rear.y != 18;
                passed |= rear.x > front.x;
                if (rear.x, rear.y) == (42, 18) {
                    break;
                }
            }
            assert!(changed_lane && passed, "{fast:?} {slow:?} {terrain}");
            assert_eq!((b.units[0].x, b.units[0].y), (42, 18));
        }
    }
}

#[test]
fn passing_a_moving_leader_does_not_reverse_out_of_a_single_lane() {
    for terrain in [false, true] {
        let mut b = passing_pair(None, Some(true), terrain);
        // Open ends: a retreat to the entrance would also find a route.
        for x in 2..59 {
            for y in [17, 19] {
                let cell = b.cell_index(x, y).unwrap();
                b.blocked[cell] = true;
            }
        }
        let mut previous = b.units[0].x;
        for _ in 0..800 {
            b.tick();
            let [rear, front] = [b.units[0], b.units[1]];
            assert_eq!(rear.y, 18);
            assert!(previous <= rear.x && rear.x < front.x);
            previous = rear.x;
            if rear.x == 42 {
                break;
            }
        }
        assert_eq!(previous, 42);
    }
}

#[test]
fn single_layer_pass_is_stamped_and_invalidated_by_new_orders_or_terrain() {
    let planned = || {
        let mut b = passing_pair(None, Some(true), false);
        for _ in 0..180 {
            b.tick();
            if b.has_passing_detour(1) {
                return b;
            }
        }
        panic!("missing passing route");
    };
    let mut b = planned();
    let mut other = planned();
    assert_eq!(b.sync_stamp(), other.sync_stamp());
    other.ground_path.discard_detour(1);
    assert_ne!(b.sync_stamp(), other.sync_stamp());
    assert_ne!(b.save_stamp(), other.save_stamp());
    assert_eq!(b.order_move(&[1], 30, 25, false), 1);
    assert!(!b.has_passing_detour(1));
    let mut b = planned();
    let mut grid = Grid::default();
    grid.resize(96, 96);
    assert!(b.bind_terrain(grid));
    assert!(!b.has_passing_detour(1));
}
