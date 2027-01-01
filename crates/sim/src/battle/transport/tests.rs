use super::super::{KIND_INFANTRY, SIDE_ENEMY, UnitSpec, default_hp};
use super::*;
use alloc::vec;
use alloc::vec::Vec;

fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        x,
        y,
        hp: default_hp(kind),
        kind,
    }
}

fn open_map(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w * h) as usize]
}

/// Full battle tick so movement cooldowns advance with boarding.
fn step_approach(b: &mut Battle) {
    b.tick();
}

fn configure_walker(b: &mut Battle, id: u32) {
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
    assert!(b.configure_locomotor(id, super::super::LocomotorKind::Foot));
    assert!(b.configure_motion(id, 100));
}

fn walking_party(x: i32) -> Battle {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, x, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 1),
        ],
        open_map(8, 3),
    );
    b.set_campaign(true);
    // Seed 3 at the recorded boarding command. The next mission
    // interval and the first free quadrant share the scenario stream.
    b.seed_scenario(3);
    for _ in 0..466 {
        b.scenario_rng.next_u32();
    }
    configure_walker(&mut b, 1);
    b.seed_infantry_spots(&[(1, 1)]);
    assert_eq!(b.unit_sub_cell(1), Some(0));
    b
}

fn walking_boarder(x: i32) -> Battle {
    let mut b = walking_party(x);
    assert!(b.board(&[(1, 1)], 3, 1, 1));
    b
}

#[test]
fn team_enter_uses_the_same_walk_as_a_player_order() {
    for x in [2, 6] {
        let mut player = walking_boarder(x);
        let mut team = walking_party(x);
        assert!(team.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 1, 1));
        assert!(team.scenario_pending(1));
        assert!(!team.boarding_into(1, 3));
        for _ in 0..200 {
            player.tick();
            team.tick();
            assert_eq!(team.is_carried(1), player.is_carried(1));
            if team.is_carried(1) {
                break;
            }
            assert_eq!(team.stride_ticks(1), player.stride_ticks(1));
        }
        assert!(team.is_carried(1));
    }
}

#[test]
fn only_scripted_riders_can_share_the_last_stride_into_a_stationary_carrier() {
    for (side, player_order) in [
        (SIDE_PLAYER, true),
        (SIDE_PLAYER, false),
        (SIDE_ENEMY, false),
    ] {
        let other = if side == SIDE_PLAYER {
            SIDE_ENEMY
        } else {
            SIDE_PLAYER
        };
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, side, KIND_INFANTRY, 2, 1),
                u(2, side, KIND_INFANTRY, 1, 2),
                u(3, side, KIND_TANK, 1, 1),
                u(4, other, KIND_BASE, 7, 7),
            ],
            open_map(8, 8),
        );
        if side == SIDE_ENEMY {
            assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (SIDE_ENEMY, 2, true)]));
        } else {
            b.set_campaign(true);
        }
        for id in [1, 2] {
            assert!(b.configure_lift(id, 0, 1, 1));
            configure_walker(&mut b, id);
        }
        b.seed_infantry_spots(&[(1, 2), (2, 3)]);
        assert!(b.configure_lift(3, 2, 1, 1));
        if player_order {
            assert!(b.board(&[(1, 1), (2, 1)], 3, 2, 1));
        } else {
            for _ in 0..2 {
                let done = if side == SIDE_PLAYER {
                    b.script_load(side, &[1, 2, 3], false)
                } else {
                    b.ai_team_cargo(side, &[1, 2, 3], false)
                };
                assert!(!done);
                b.tick();
            }
        }
        let mut shared = false;
        for _ in 0..200 {
            b.tick();
            if b.is_carried(2) {
                assert!(b.is_carried(1));
                break;
            }
            if [1, 2].iter().all(|&id| {
                b.index_of(id)
                    .is_some_and(|i| (b.units[i].x, b.units[i].y) == (1, 1))
            }) {
                assert_ne!(b.unit_sub_cell(1), b.unit_sub_cell(2));
                shared = true;
            }
        }
        assert_eq!(shared, !player_order);
        assert_eq!(b.cargo_count(3), 2);
    }
}

#[test]
fn a_completed_stride_displaces_only_the_next_active_visit() {
    for adjacent in [true, false] {
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(5, SIDE_ENEMY, KIND_BASE, 7, 7),
            ],
            open_map(8, 8),
        );
        b.set_campaign(true);
        for id in [1, 2] {
            assert!(b.configure_lift(id, 0, 1, 1));
            configure_walker(&mut b, id);
        }
        b.seed_infantry_spots(&[(1, 3), (2, 2)]);
        assert!(b.configure_lift(3, 2, 1, 1));
        let order = if adjacent { [4, 1, 2] } else { [1, 4, 2] };
        b.start_object_visits(&order.map(|id| (id, 0)));
        // Align the final strides. The only variable is the position of
        // a non-passenger elsewhere on the map in the active roster.
        for id in [1, 2] {
            assert!(b.scenario_board_one(SIDE_PLAYER, id, 1, 3, 2, 1));
        }
        for _ in 0..100 {
            b.tick();
            if b.is_carried(1) {
                break;
            }
        }
        assert!(b.is_carried(1));
        assert_eq!(b.missed_contact_visit(2), adjacent);
        assert_eq!(b.is_carried(2), !adjacent);
        if !adjacent {
            assert!(b.missed_contact_visit(4));
        }
        b.tick();
        assert_eq!(b.cargo_count(3), 2);
    }
}

#[test]
fn walking_boarder_keeps_the_carrier_solid_and_consumes_the_last_stride() {
    let mut b = walking_boarder(6);
    for (tick, expected_x) in [(1, 5), (21, 4), (47, 3), (73, 2), (99, 1), (123, 1)] {
        while b.tick_count() < tick {
            b.tick();
        }
        let rider = b.units[b.index_of(1).unwrap()];
        assert_eq!((rider.x, rider.y), (expected_x, 1));
        assert_eq!(b.unit_sub_cell(1), Some(4));
        assert_eq!(b.cargo_count(3), 0);
        let cell = b.cell_index(1, 1).unwrap();
        assert_eq!(b.occ[cell], b.index_of(3).unwrap() as u32 + 1);
    }
    b.tick();
    assert!(b.is_carried(1));
    assert_eq!(
        b.occ[b.cell_index(1, 1).unwrap()],
        b.index_of(3).unwrap() as u32 + 1
    );
}

#[test]
fn workers_inside_a_lost_depot_perish_and_field_workers_join_the_attacker() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_TANK, 7, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 3),
    );
    b.watch_worker_depot(1);
    b.set_worker(2, true);
    b.set_worker(4, true);
    b.units[1].x = 1;
    b.occ_dirty = true;
    assert!(b.store_worker(1, 2));
    b.units[0].hp = 0;
    b.record_campaign_event(super::super::CampaignEvent::Destroyed { id: 1, attacker: 3 });
    b.cull_passengers();
    assert!(!b.is_carried(2) && b.index_of(2).is_none());
    b.free_crew(1, [4]);
    let i = b.index_of(4).unwrap();
    assert_eq!(b.units[i].side, SIDE_ENEMY);
    assert!(!b.agents[i].worker);
}

#[test]
fn depot_slots_hide_workers_from_ordinary_unload_and_preserve_identity() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_TANK, 7, 1),
        ],
        open_map(8, 3),
    );
    b.watch_worker_depot(1);
    b.units[1].x = 1;
    b.occ_dirty = true;
    assert!(!b.store_worker(1, 2));
    b.set_worker(2, true);
    let health = b.units()[1].hp;
    assert!(b.store_worker(1, 2));
    assert!(b.is_carried(2));
    assert_eq!(b.passengers().count(), 0);
    assert!(!b.unload_all(1));
    assert!(!b.release_worker(3, 2));
    assert!(b.release_worker(1, 2));
    assert!(!b.is_carried(2));
    assert_eq!(b.units()[1].hp, health);
    assert_eq!(b.units()[1].id, 2);
    assert!(b.agents[1].worker);
}

#[test]
fn cancelling_a_walking_boarder_preserves_both_units_and_releases_the_seat() {
    let mut team = walking_party(2);
    assert!(team.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 1, 1));
    for mut b in [walking_boarder(2), team] {
        b.tick();
        // One centered cell. There is no initial diagonal to a free street spot.
        assert_eq!(b.unit_sub_cell(1), Some(0));
        assert_eq!(b.stride_ticks(1), 25);
        let i = b.index_of(1).unwrap();
        assert_eq!(b.surface_position_at(i).0[..2], [2 * 256, 256]);
        b.cancel_boarding(&[1]);
        assert_eq!(b.transport_occupied_size(3), 0);
        assert!(!b.is_carried(1));
        assert_eq!(b.stride_ticks(1), 0);
        for (id, x) in [(1, 2), (3, 1)] {
            let i = b.index_of(id).unwrap();
            assert_eq!((b.units[i].x, b.units[i].y), (x, 1));
            assert_eq!(b.occ[b.cell_index(x, 1).unwrap()], i as u32 + 1);
        }
    }
}

#[test]
fn adjacent_board_removes_from_roster_and_unload_restores_ordered() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));
    assert_eq!(b.carried_count(), 2);
    assert!(b.index_of(1).is_none());
    assert!(b.index_of(2).is_none());
    assert!(b.index_of(3).is_some());
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    assert_eq!(cargo, vec![(3, 1), (3, 2)]);

    assert!(b.unload(3));
    assert_eq!(b.carried_count(), 0);
    assert!(!b.is_carried(1));
    let ids: Vec<_> = b.units().iter().map(|u| u.id).collect();
    assert_eq!(ids, vec![1, 2, 3, 9], "restore keeps global id order");
    // Unloaded cells must not overlap each other or the carrier.
    let p1 = b.units()[b.index_of(1).unwrap()];
    let p2 = b.units()[b.index_of(2).unwrap()];
    let tank = b.units()[b.index_of(3).unwrap()];
    assert!(!(p1.x == p2.x && p1.y == p2.y));
    assert!(!(p1.x == tank.x && p1.y == tank.y));
    assert!(!(p2.x == tank.x && p2.y == tank.y));
}

#[test]
fn every_entry_on_the_map_restarts_the_placement_age() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_BASE, 5, 3),
        ],
        open_map(6, 4),
    );
    let age = |b: &Battle, id| b.placement_age_at(b.index_of(id).unwrap());
    for expected in 1..=5 {
        b.tick();
        assert_eq!(age(&b, 1), Some(expected));
    }
    assert!(b.reinforce(u(10, SIDE_PLAYER, KIND_TANK, 4, 0)));
    assert_eq!(age(&b, 10), Some(1));
    assert!(b.board(&[(1, 1)], 3, 5, 1));
    assert!(b.is_carried(1));
    b.tick();
    assert_eq!((age(&b, 3), age(&b, 10)), (Some(6), Some(2)));
    assert!(b.unload(3));
    assert_eq!((age(&b, 1), age(&b, 3)), (Some(0), Some(6)));
    assert_eq!(b.placement_age_at(9), None);
}

#[test]
fn distant_passenger_paths_then_boards() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 7, 1),
        ],
        open_map(10, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(!b.is_carried(1));
    assert!(b.transport_pending_passenger(1));
    let mut boarded = false;
    for _ in 0..80 {
        step_approach(&mut b);
        if b.is_carried(1) {
            boarded = true;
            break;
        }
    }
    assert!(boarded, "distant infantry must reach and embark");
    assert_eq!(b.carried_count(), 1);
    assert!(b.unload(3));
    assert!(b.index_of(1).is_some());
}

#[test]
fn capacity_counts_size_and_size_limit_rejects() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(
        !b.board(&[(1, 2)], 3, 5, 1),
        "size above size_limit must reject"
    );
    assert!(b.index_of(1).is_some());
    assert!(!b.board(&[(1, 1), (2, 1)], 3, 1, 1), "overload rejects");
    assert_eq!(b.carried_count(), 0);
    assert!(b.board(&[(1, 1)], 3, 1, 1));
    assert_eq!(b.carried_count(), 1);
    assert!(
        !b.board(&[(2, 1)], 3, 1, 1),
        "second passenger exceeds capacity"
    );
    assert!(b.index_of(2).is_some());
}

#[test]
fn atomic_reject_foreign_dead_building_flyer_self() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(4, SIDE_PLAYER, KIND_BASE, 3, 1),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
        ],
        open_map(6, 4),
    );
    assert!(b.set_mobility(5, MOBILITY_FLY));
    assert!(!b.board(&[(2, 1)], 3, 4, 1), "enemy passenger");
    assert!(!b.board(&[(4, 1)], 3, 4, 1), "building passenger");
    assert!(!b.board(&[(5, 1)], 3, 4, 1), "flyer passenger");
    assert!(!b.board(&[(3, 1)], 3, 4, 1), "carrier cannot board self");
    assert!(!b.board(&[(1, 1)], 2, 4, 1), "enemy carrier");
    let dead = b.index_of(1).unwrap();
    b.units[dead].hp = 0;
    assert!(!b.board(&[(1, 1)], 3, 4, 1), "dead passenger");
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(5).is_some());
}

#[test]
fn cancel_boarding_clears_pending_without_embark() {
    let mut b = Battle::new(
        10,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
        ],
        open_map(10, 2),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.transport_pending_passenger(1));
    b.cancel_boarding(&[1]);
    assert!(!b.transport_pending_passenger(1));
    assert!(!b.is_carried(1));
    assert!(b.order_idle(1));
}

#[test]
fn carrier_destroyed_ejects_ground_cargo_on_cull_passengers() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        open_map(5, 3),
    );
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert_eq!(b.carried_count(), 1);
    // Seed last-known cell (boarding tick), then combat-kill + cull.
    b.tick_boarding();
    let ti = b.index_of(3).unwrap();
    b.units[ti].hp = 0;
    b.cull_dead();
    b.cull_passengers();
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(1).is_some(), "ground cull escape restores rider");
    assert!(b.index_of(3).is_none());
}

#[test]
fn reboard_same_unit_after_unload_and_fresh_battle_empty() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.unload(3));
    assert!(b.board(&[(1, 1)], 3, 4, 1), "same unit may board again");
    assert_eq!(b.carried_count(), 1);

    let fresh = Battle::new(
        3,
        3,
        vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
        open_map(3, 3),
    );
    assert_eq!(fresh.carried_count(), 0);
    assert!(fresh.passengers().next().is_none());
}

#[test]
fn nesting_carrier_with_cargo_rejected_as_passenger() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
        ],
        open_map(8, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 2, 4, 1));
    assert!(
        !b.board(&[(2, 1)], 3, 4, 1),
        "tank that already carries must not nest"
    );
    assert_eq!(b.carried_count(), 1);
    assert!(b.index_of(2).is_some());
}

#[test]
fn boarding_does_not_expire_on_long_routes_or_in_the_adjacent_queue() {
    let mut b = Battle::new(
        12,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
        ],
        open_map(12, 2),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 2, 1));
    let first = b.index_of(1).unwrap();
    let second = b.index_of(2).unwrap();
    b.units[second].x = 9;
    b.agents[second].order = Order::Idle;
    b.tick += 10_000;
    b.tick_boarding();
    assert_eq!(b.transport_occupied_size(3), 2);
    for x in 1..9 {
        b.units[first].x = x;
        b.tick += 10_000;
        b.tick_boarding();
        assert!(b.transport_pending_passenger(1));
        assert!(b.transport_pending_passenger(2));
    }
    b.units[first].x = 9;
    b.tick += 10_000;
    b.tick_boarding();
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));
}

#[test]
fn far_block_keeps_the_move_and_reservation_until_the_route_reopens() {
    let mut blocked = open_map(12, 1);
    blocked[1] = true;
    let mut b = Battle::new(
        12,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
        ],
        blocked,
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 1, 1));
    b.tick += 10_000;
    b.resolve_movement();
    b.tick_boarding();
    assert!(b.transport_pending_passenger(1));
    assert_eq!(b.transport_occupied_size(3), 1);
    b.blocked[1] = false;
    b.invalidate_path_caches();
    for _ in 0..100 {
        b.tick();
        if b.is_carried(1) {
            break;
        }
    }
    assert!(b.is_carried(1));
}

#[test]
fn settled_move_behind_a_wall_releases_the_seat() {
    let mut b = Battle::new(
        3,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
        ],
        vec![false, true, false, false, true, false, false, true, false],
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 1, 1));
    assert!(b.transport_pending_passenger(1));
    assert!(!b.board(&[(2, 1)], 3, 1, 1));
    // The carrier occupies the requested goal. Movement may first approach
    // its open neighbour, then settle at the best reachable cell on this
    // side of the wall. Run the actual stride and boarding phases together.
    let ui = b.index_of(1).unwrap();
    for _ in 0..(2 * u32::from(b.unit_move_period(ui)) + 3) {
        b.tick();
        assert!(!b.is_carried(1));
        assert_eq!(b.units[b.index_of(1).unwrap()].x, 0);
        if b.order_idle(1) {
            break;
        }
        assert!(b.transport_pending_passenger(1));
        assert_eq!(b.transport_occupied_size(3), 1);
    }
    assert!(b.order_idle(1), "movement must settle on the sealed side");
    assert!(!b.transport_pending_passenger(1));
    assert_eq!(b.transport_occupied_size(3), 0);
    assert!(b.board(&[(2, 1)], 3, 1, 1));
    assert!(b.is_carried(2));
}

#[test]
fn tick_boarding_empty_is_noop() {
    let mut b = Battle::new(
        3,
        3,
        vec![u(3, SIDE_PLAYER, KIND_TANK, 1, 1)],
        open_map(3, 3),
    );
    b.set_campaign(true);
    b.tick_boarding();
    b.cull_passengers();
    assert_eq!(b.carried_count(), 0);
}

#[test]
fn unload_keeps_remaining_when_map_full() {
    // 2×1: after both board, only the tank cell is free to leave — one seat left.
    let mut b = Battle::new(
        2,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 0, 0),
        ],
        open_map(2, 1),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert_eq!(b.carried_count(), 2);
    assert!(b.unload(3));
    assert_eq!(b.carried_count(), 1, "one passenger remains when no space");
    assert_eq!(b.units().len(), 2);
}

#[test]
fn pending_passenger_rejected_as_carrier_reverse_nesting() {
    // Tank 2 is approaching tank 3; it must not accept boarders meanwhile.
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 8, 1),
        ],
        open_map(10, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(2, 1)], 3, 4, 1));
    assert!(b.transport_pending_passenger(2));
    assert!(
        !b.board(&[(1, 1)], 2, 4, 1),
        "unit waiting to board cannot serve as carrier"
    );
    assert!(!b.is_carried(1));
    assert!(b.index_of(1).is_some());
    assert!(b.transport_pending_passenger(2));
}

#[test]
fn headcount_above_capacity_rejects_without_mutation() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(4, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 3),
    );
    b.set_campaign(true);
    assert!(
        !b.board(&[(1, 1), (2, 1), (3, 1)], 4, 2, 1),
        "three riders into capacity-2 must reject by headcount"
    );
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(1).is_some());
    assert!(b.index_of(2).is_some());
    assert!(b.index_of(3).is_some());
}

#[test]
fn unload_does_not_cross_walls_to_distant_open_cell() {
    // Tank at (2,1); wall the 8-neighborhood; leave a free cell at (4,1).
    let w = 5;
    let h = 3;
    let mut blocked = open_map(w, h);
    for dy in -1..=1 {
        for dx in -1..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let x = 2 + dx;
            let y = 1 + dy;
            if x >= 0 && y >= 0 && x < w && y < h {
                blocked[(y * w + x) as usize] = true;
            }
        }
    }
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
        ],
        blocked,
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert_eq!(b.carried_count(), 1);
    assert!(b.unload(3));
    assert_eq!(
        b.carried_count(),
        1,
        "passenger must stay aboard when adjacent ring is walled"
    );
    assert!(b.index_of(1).is_none());
}

#[test]
fn unload_lands_only_on_adjacent_cells() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert!(b.unload(3));
    assert_eq!(b.carried_count(), 0);
    let tank = b.units()[b.index_of(3).unwrap()];
    for id in [1u32, 2] {
        let p = b.units()[b.index_of(id).unwrap()];
        let dist = chebyshev(p.x, p.y, tank.x, tank.y);
        assert_eq!(dist, 1, "unloaded unit {id} must sit on adjacent ring");
    }
}

#[test]
fn board_leaves_stance_before_embark() {
    use super::super::{TARGETS_ALL, UnitSpec, WeaponSpec};
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    let dual = UnitSpec {
        max_hp: 100,
        targets: TARGETS_ALL,
        range_256: 3 * 256,
        damage: 10,
        rof: 8,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: Some(WeaponSpec {
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 12,
            rof: 10,
            verses: [1000; 11],
        }),
    };
    assert!(b.configure(1, dual));
    assert!(b.configure_stance(1, true));
    assert!(b.toggle_stance(1));
    assert!(b.is_deployed(1));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.is_carried(1));
    assert!(b.unload(3));
    assert!(!b.is_deployed(1), "board must undeploy before cargo");
}

#[test]
fn scenario_cargo_transfer_hits_only_listed_and_survives_unload() {
    use super::super::SIDE_ALLY;
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    // Roster unit 9 and missing 99 must not count; only listed cargo hits.
    let hit = b.scenario_cargo(&[1, 9, 99], Some(SIDE_ENEMY));
    assert_eq!(hit, vec![1]);
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));
    let cargo_sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
    assert_eq!(cargo_sides, vec![(1, SIDE_ENEMY), (2, SIDE_PLAYER)]);

    assert!(b.unload(3));
    assert_eq!(b.units()[b.index_of(1).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);

    // Ally transfer of already-unloaded unit is ignored (not in cargo).
    assert!(b.scenario_cargo(&[1], Some(SIDE_ALLY)).is_empty());
}

#[test]
fn scenario_cargo_delete_spares_other_passengers() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    let hit = b.scenario_cargo(&[1], None);
    assert_eq!(hit, vec![1]);
    assert!(!b.is_carried(1));
    assert!(b.is_carried(2));
    assert_eq!(b.carried_count(), 1);
    assert!(b.index_of(1).is_none(), "deleted cargo must not restore");
    assert!(b.unload(3));
    assert!(b.index_of(2).is_some());
    assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);
}

#[test]
fn scenario_cargo_invalid_side_and_empty_are_noop() {
    use super::super::SIDE_NEUTRAL;
    let mut empty = Battle::new(
        3,
        3,
        vec![u(3, SIDE_PLAYER, KIND_TANK, 1, 1)],
        open_map(3, 3),
    );
    assert!(empty.scenario_cargo(&[1], Some(SIDE_ENEMY)).is_empty());
    assert!(empty.scenario_cargo(&[1], None).is_empty());

    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.scenario_cargo(&[1], Some(SIDE_NEUTRAL)).is_empty());
    assert!(b.scenario_cargo(&[1], Some(9)).is_empty());
    assert_eq!(b.carried_count(), 1);
    let side = b.passengers().next().unwrap().1.side;
    assert_eq!(side, SIDE_PLAYER);
}

#[test]
fn player_board_keeps_side_and_rejects_flyer_carrier() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(4, SIDE_ENEMY, KIND_TANK, 3, 2),
            u(5, SIDE_PLAYER, KIND_TANK, 4, 1),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(5, MOBILITY_FLY));
    assert!(
        !b.board(&[(1, 1)], 5, 4, 1),
        "player API must reject flying carriers"
    );
    assert!(
        !b.board(&[(2, 1)], 3, 4, 1),
        "player API rejects enemy passenger"
    );
    assert!(
        !b.board(&[(1, 1)], 4, 4, 1),
        "player API rejects enemy carrier"
    );
    assert!(
        b.board(&[(1, 1)], 3, 4, 1),
        "ground player carrier still works"
    );
    assert_eq!(b.carried_count(), 1);
}

#[test]
fn scenario_board_allows_sides_and_flyer_carrier_not_passenger() {
    use super::super::{SIDE_ALLY, SIDE_NEUTRAL};
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 1, 2),
            u(3, SIDE_ALLY, KIND_INFANTRY, 3, 1),
            u(4, SIDE_ALLY, KIND_TANK, 3, 2),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            u(6, SIDE_ENEMY, KIND_TANK, 5, 2),
            u(7, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(6, MOBILITY_FLY));
    assert!(b.set_mobility(7, MOBILITY_FLY));

    assert!(b.scenario_board_one(SIDE_ENEMY, 1, 1, 2, 4, 1));
    assert!(b.is_carried(1));
    assert!(b.scenario_unload_one(SIDE_ENEMY, 2));
    assert!(b.index_of(1).is_some());

    assert!(b.scenario_board_one(SIDE_ALLY, 3, 1, 4, 4, 1));
    assert!(b.is_carried(3));
    assert!(b.scenario_unload_one(SIDE_ALLY, 4));

    assert!(
        b.scenario_board_one(SIDE_ENEMY, 5, 1, 6, 4, 1),
        "scenario allows flying carriers"
    );
    assert!(b.is_carried(5));
    assert!(
        !b.scenario_board_one(SIDE_ENEMY, 7, 1, 2, 4, 1),
        "flyer passengers stay rejected"
    );
    assert!(
        !b.scenario_board_one(SIDE_PLAYER, 1, 1, 2, 4, 1),
        "side mismatch"
    );
    assert!(!b.scenario_board_one(SIDE_NEUTRAL, 1, 1, 2, 4, 1));
    assert!(!b.scenario_unload_one(SIDE_ALLY, 6), "wrong side unload");
    assert!(b.scenario_unload_one(SIDE_ENEMY, 6));
}

#[test]
fn allied_transport_keeps_the_riders_owner_and_unload_authority() {
    let mut b = Battle::new(
        8,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(2, SIDE_ALLY, KIND_TANK, 2, 1),
            u(3, SIDE_ALLY, KIND_INFANTRY, 1, 2),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ],
        open_map(8, 5),
    );
    b.set_campaign(true);
    assert!(b.boarding_refused(2, 5, 2, [(1, 3)].into_iter()));
    assert!(!b.boarding_refused(2, 5, 2, [(1, 3), (4, 1)].into_iter()));
    assert!(
        !b.board(&[(3, 1)], 2, 5, 2),
        "cannot command an allied rider"
    );
    assert!(!b.board(&[(1, 3)], 2, 5, 2));
    assert!(b.board(&[(1, 3)], 2, 3, 3));
    assert!(b.boarding_refused(2, 3, 3, [(4, 1)].into_iter()));
    assert!(b.carrier_holds(2, 1));
    assert_eq!(b.passengers().next().unwrap().1.side, SIDE_PLAYER);
    assert!(!b.unload_all(2), "boarding grants no command over the host");
    assert!(b.scenario_unload_one(SIDE_ALLY, 2));
    assert_eq!(b.units()[b.index_of(1).unwrap()].side, SIDE_PLAYER);
}

#[test]
fn house_break_revokes_only_that_carriers_pending_seat() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ALLY, KIND_TANK, 8, 0),
            u(3, SIDE_ALLY, KIND_TANK, 8, 1),
        ],
        open_map(10, 3),
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(1), [(1, 2), (2, 1), (1, 3)]);
    b.assign_mission_house(2, 2);
    b.assign_mission_house(3, 3);
    assert!(b.board(&[(1, 1)], 2, 1, 1));
    b.set_house_alliance(1, 3, true);
    assert!(b.boarding_into(1, 2));
    b.set_house_alliance(1, 2, false);
    assert!(!b.boarding_into(1, 2));
    b.tick_boarding();
    assert!(b.order_idle(1));
    assert!(!b.board(&[(1, 1)], 2, 1, 1));
    assert!(b.board(&[(1, 1)], 3, 1, 1));
}

#[test]
fn breaking_the_alliance_revokes_the_walking_rider() {
    let mut b = Battle::new(
        10,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_ENEMY, KIND_TANK, 8, 0),
        ],
        open_map(10, 2),
    );
    b.set_campaign(true);
    assert!(!b.boarding_refused(3, 1, 1, [(1, 1)].into_iter()));
    assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, true));
    assert!(b.board(&[(1, 1)], 3, 1, 1));
    assert!(b.boarding_into(1, 3));
    assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, false));
    assert!(!b.boarding_into(1, 3));
    b.tick_boarding();
    assert!(!b.scenario_pending(1));
    assert!(b.order_idle(1));
}

#[test]
fn tick_boarding_cancels_when_sides_diverge() {
    let mut b = Battle::new(
        10,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
        ],
        open_map(10, 2),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.scenario_pending(1));
    // Flip only the carrier side so pending parties no longer match.
    let ti = b.index_of(3).unwrap();
    b.units[ti].side = SIDE_ENEMY;
    b.tick_boarding();
    assert!(!b.scenario_pending(1));
    assert!(!b.is_carried(1));
    assert!(b.index_of(1).is_some());
    assert!(b.order_idle(1));
}

#[test]
fn scenario_pending_tracks_approach() {
    let mut b = Battle::new(
        10,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
        ],
        open_map(10, 2),
    );
    b.set_campaign(true);
    assert!(!b.scenario_pending(1));
    assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
    assert!(b.scenario_pending(1));
    assert!(!b.is_carried(1));
}

/// Adjacent ring occupied only by an air unit must still accept a ground unload.
#[test]
fn unload_ground_passenger_under_air_occupant() {
    // Valid dual-layer stack: ground infantry + flying tank share (1,0) after lift
    // (same pattern as air occupancy fixtures — not two ground infantry).
    let mut b = Battle::new(
        3,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(5, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ],
        open_map(3, 2),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(5, MOBILITY_FLY));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert_eq!(b.carried_count(), 1);
    assert!(b.unload(3));
    assert_eq!(b.carried_count(), 0, "air above must not block ground exit");
    let p = b.units()[b.index_of(1).unwrap()];
    let flyer = b.units()[b.index_of(5).unwrap()];
    assert_eq!((p.x, p.y), (1, 0));
    assert_eq!((flyer.x, flyer.y), (1, 0));
    assert_eq!(b.agents[b.index_of(5).unwrap()].mobility, MOBILITY_FLY);
}

#[test]
fn flyer_passenger_still_rejected_with_dual_layers() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(5, MOBILITY_FLY));
    assert!(
        !b.board(&[(5, 1)], 3, 4, 1),
        "flying passengers stay rejected"
    );
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(5).is_some());
}

#[test]
fn player_board_rejects_moving_or_mid_stride_carrier() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
        ],
        open_map(8, 3),
    );
    b.set_campaign(true);
    let ti = b.index_of(3).unwrap();
    b.agents[ti].order = Order::Move { x: 7, y: 1 };
    assert!(b.boarding_refused(3, 4, 1, [(1, 1)].into_iter()));
    assert!(
        !b.board(&[(1, 1)], 3, 4, 1),
        "player must reject a pathing carrier"
    );
    assert_eq!(b.carried_count(), 0);
    assert!(!b.transport_pending_passenger(1));

    b.agents[ti].order = Order::Idle;
    b.agents[ti].move_cooldown = 3;
    assert!(
        !b.board(&[(1, 1)], 3, 4, 1),
        "player must reject mid-stride carrier"
    );
    assert_eq!(b.carried_count(), 0);
}

#[test]
fn player_pending_revoked_when_carrier_moves_before_arrival() {
    let mut b = Battle::new(
        12,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
        ],
        open_map(12, 2),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.transport_pending_passenger(1));
    // Carrier leaves the queued cell before the rider arrives.
    assert!(b.boarding_into(1, 3));
    let ti = b.index_of(3).unwrap();
    b.units[ti].x = 9;
    b.agents[ti].order = Order::Move { x: 8, y: 0 };
    assert!(!b.boarding_into(1, 3));
    b.tick_boarding();
    assert!(!b.transport_pending_passenger(1));
    assert!(!b.is_carried(1));
    assert!(b.index_of(1).is_some());
    assert!(b.order_idle(1), "board-follow only must clear");
    assert_eq!(b.transport_occupied_size(3), 0);
}

#[test]
fn player_pending_revoked_on_mid_stride_without_clearing_later_order() {
    let mut b = Battle::new(
        12,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 11, 0),
        ],
        open_map(12, 2),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.transport_pending_passenger(1));
    // Rider receives a later attack; revoke must not wipe it.
    let ui = b.index_of(1).unwrap();
    b.agents[ui].order = Order::Attack { target: 9 };
    let ti = b.index_of(3).unwrap();
    b.agents[ti].move_cooldown = 4;
    b.tick_boarding();
    assert!(!b.transport_pending_passenger(1));
    assert!(!b.is_carried(1));
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Attack { target: 9 }
    ));
    assert_eq!(b.transport_occupied_size(3), 0);
}

#[test]
fn full_load_rollback_rejects_without_partial_mutation() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
        ],
        open_map(6, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 1, 1));
    assert_eq!(b.carried_count(), 1);
    let before = b.units().len();
    assert!(
        !b.board(&[(2, 1)], 3, 1, 1),
        "full carrier must reject atomically"
    );
    assert_eq!(b.carried_count(), 1);
    assert_eq!(b.units().len(), before);
    assert!(b.index_of(2).is_some());
    assert!(!b.transport_pending_passenger(2));
}

#[test]
fn script_board_unaffected_by_moving_carrier() {
    let mut b = Battle::new(
        12,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
        ],
        open_map(12, 2),
    );
    b.set_campaign(true);
    let ti = b.index_of(3).unwrap();
    b.agents[ti].order = Order::Move { x: 8, y: 0 };
    b.agents[ti].move_cooldown = 2;
    // Script force-load may reserve while the host is mid-stride / pathing.
    assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
    assert!(b.scenario_pending(1));
    // The passenger settled at the last destination as the carrier moved.
    let pi = b.index_of(1).unwrap();
    b.agents[pi].order = Order::Idle;
    b.units[ti].x = 9;
    b.tick_boarding();
    assert_eq!(b.agents[pi].order, Order::Move { x: 9, y: 0 });
    assert!(
        b.scenario_pending(1),
        "script pending survives carrier motion"
    );
    assert!(!b.is_carried(1));
}

#[test]
fn controlled_passenger_rejected_and_pending_revoked() {
    use super::super::{Special, TARGETS_ALL, UnitSpec};
    // Valid mind-control primary: damage must be > 0 for weapon_can_hit (see control mind_controller).
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 4, 1),
        ],
        open_map(8, 3),
    );
    b.set_campaign(true);
    let verses = [1000; 11];
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let ai = b.index_of(1).unwrap();
    let vi = b.index_of(2).unwrap();
    let hp_a = b.units[ai].hp;
    let hp_v = b.units[vi].hp;
    assert!(b.control_fire(ai, vi));
    assert!(b.is_controlled(2));
    assert_eq!(b.units[ai].hp, hp_a);
    assert_eq!(b.units[vi].hp, hp_v);
    // Controlled victim cannot take a new player seat.
    assert!(!b.board(&[(2, 1)], 3, 4, 1));
    assert_eq!(b.carried_count(), 0);

    // Distant approach then enemy control mid-queue → revoke (side + control gates).
    let mut q = Battle::new(
        12,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(12, 2),
    );
    q.set_campaign(true);
    assert!(q.configure(
        4,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 12 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(q.configure_special(
        4,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    assert!(q.board(&[(1, 1)], 3, 4, 1));
    assert!(q.transport_pending_passenger(1));
    let ci = q.index_of(4).unwrap();
    let ti = q.index_of(1).unwrap();
    let hp_c = q.units[ci].hp;
    let hp_t = q.units[ti].hp;
    assert!(q.control_fire(ci, ti));
    assert!(q.is_controlled(1));
    assert_eq!(q.units[ci].hp, hp_c);
    assert_eq!(q.units[ti].hp, hp_t);
    q.tick_boarding();
    assert!(!q.transport_pending_passenger(1));
    assert!(!q.is_carried(1));
    assert_eq!(q.transport_occupied_size(3), 0);
}

#[test]
fn campaign_enter_adjacent_once_per_rider_ordered() {
    use super::super::CampaignEvent;
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Enter {
                target: 3,
                actor: 1
            },
            CampaignEvent::Enter {
                target: 3,
                actor: 2
            },
        ]
    );
    // Unload must not raise Enter / OwnerChanged.
    b.clear_campaign_events();
    assert!(b.unload(3));
    assert!(b.campaign_events().is_empty());
}

#[test]
fn campaign_enter_on_queued_arrival_not_on_reject_or_cancel() {
    use super::super::CampaignEvent;
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 7, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 9, 2),
        ],
        open_map(10, 3),
    );
    b.set_campaign(true);
    // Reject overload — no Enter.
    assert!(!b.board(&[(1, 1)], 3, 0, 1));
    assert!(b.campaign_events().is_empty());

    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(!b.is_carried(1));
    assert!(
        b.campaign_events().is_empty(),
        "pending approach must not Enter yet"
    );
    b.cancel_boarding(&[1]);
    assert!(b.campaign_events().is_empty());

    assert!(b.board(&[(1, 1)], 3, 4, 1));
    let mut boarded = false;
    for _ in 0..80 {
        step_approach(&mut b);
        if b.is_carried(1) {
            boarded = true;
            break;
        }
    }
    assert!(boarded);
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Enter {
            target: 3,
            actor: 1
        }]
    );
}

#[test]
fn campaign_enter_off_when_not_campaign() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        open_map(5, 3),
    );
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.is_carried(1));
    assert!(b.campaign_events().is_empty());
}

#[test]
fn passenger_inherits_sourced_destroyed_when_air_carrier_dies() {
    use super::super::CampaignEvent;
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(3, MOBILITY_FLY));
    // Player board rejects flyers — air death fixtures use script boarding.
    assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
    b.tick_boarding();
    b.clear_campaign_events();
    // Combat-style sourced kill of an air carrier; cargo is liquidated.
    b.record_campaign_event(CampaignEvent::Destroyed { id: 3, attacker: 9 });
    let ti = b.index_of(3).unwrap();
    b.units[ti].hp = 0;
    b.cull_dead();
    b.cull_passengers();
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Destroyed { id: 3, attacker: 9 },
            CampaignEvent::Destroyed { id: 1, attacker: 9 },
        ]
    );
    assert!(b.index_of(1).is_none());
}

#[test]
fn passenger_silent_when_air_carrier_script_deleted() {
    use super::super::CampaignEvent;
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(3, MOBILITY_FLY));
    // Player board rejects flyers — air death fixtures use script boarding.
    assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
    b.tick_boarding();
    b.clear_campaign_events();
    b.script_delete(SIDE_PLAYER, &[3]);
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Deleted { id: 3 },
            CampaignEvent::Deleted { id: 1 },
        ],
        "silent air carrier delete must silence cargo — not Destroyed"
    );
    assert!(b.index_of(1).is_none());
    assert!(b.index_of(3).is_none());
}

fn gun_mode(
    damage: i32,
    range_cells: i32,
    rof: u16,
) -> (WeaponSpec, WeaponSpec, Ballistics, Ballistics) {
    let primary = WeaponSpec {
        targets: super::super::TARGETS_ALL,
        range_256: range_cells.saturating_mul(256),
        damage,
        rof,
        verses: [1000; 11],
    };
    let secondary = WeaponSpec {
        targets: super::super::TARGETS_ALL,
        range_256: range_cells.saturating_mul(256),
        damage: damage / 2,
        rof: rof.saturating_add(2),
        verses: [1000; 11],
    };
    (
        primary,
        secondary,
        Ballistics::default(),
        Ballistics::default(),
    )
}

#[test]
fn gunner_accepts_seventeen_weapons_and_the_last_addressable_mode() {
    for mode in [16, u8::MAX] {
        let mut b = Battle::new(
            5,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 4),
        );
        b.set_campaign(true);
        let mut modes = vec![gun_mode(10, 5, 8); usize::from(mode) + 1];
        modes[usize::from(mode)] = gun_mode(42, 6, 10);
        assert!(b.configure(
            3,
            super::super::UnitSpec {
                max_hp: 300,
                targets: super::super::TARGETS_ALL,
                range_256: 5 * 256,
                damage: 10,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(modes[0].1),
            }
        ));
        assert!(b.configure_gunner(3, &modes));
        assert!(b.configure_rider(1, mode, -1, true, true));
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert_eq!(b.gunner_mode(3), Some(mode));
        assert_eq!(
            b.agents[b.index_of(3).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            42
        );
        assert!(b.unload_all(3));
        assert_eq!(b.gunner_mode(3), Some(0));
    }
}

#[test]
fn gunner_promotion_keeps_mount_yaw_and_fires_both_ranked_slots() {
    use crate::battle::{TARGETS_AIR, TARGETS_GROUND, UnitAbilityBind};
    let mode = |damage, model| {
        let (mut primary, mut secondary, pb, sb) = gun_mode(damage, 6, 8);
        primary.targets = TARGETS_GROUND;
        secondary.targets = TARGETS_AIR;
        GunnerMode {
            primary_aim: Some((false, false, model)),
            weapons: [primary, secondary],
            ballistics: [pb, sb],
        }
    };
    for (air, slot, damage) in [(false, 0, 40), (true, 1, 20)] {
        let mut b = Battle::new(
            7,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 5, 2),
            ],
            open_map(7, 5),
        );
        b.set_campaign(true);
        b.scenario_sleep(&[9]);
        if air {
            assert!(b.set_mobility(9, MOBILITY_FLY));
        }
        assert!(b.configure(
            3,
            UnitSpec {
                max_hp: 300,
                targets: TARGETS_GROUND,
                range_256: 6 * 256,
                damage: 10,
                rof: 8,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_abilities(
            3,
            UnitAbilityBind {
                trainable: true,
                type_key: 3,
                cost: 100,
                ..Default::default()
            }
        ));
        assert!(b.configure_gunner_loadout(
            3,
            [mode(10, 0), mode(20, 2)].into_iter(),
            [mode(18, 0), mode(40, 2)].into_iter(),
        ));
        assert!(b.configure_rider(1, 1, -1, true, true));
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert!(b.configure_turret(3, 512, [false; 2], [false; 2]));
        assert!(b.seed_turret(3, 0));
        let yaw = b.turret_yaw32(3).unwrap();
        assert_eq!(b.vehicle_mount(3), Some((yaw, 2)));
        assert!(b.abilities_promote(3, 2));
        assert_eq!(b.vehicle_mount(3), Some((yaw, 2)));
        let carrier = b.index_of(3).unwrap();
        assert_eq!(
            b.slot_damage(carrier, b.index_of(9).unwrap()),
            (slot, damage)
        );
        b.attack(&[3], 9);
        let mut fired = false;
        let mut hit = None;
        for _ in 0..60 {
            b.tick();
            if let Some(shot) = b.shots().iter().find(|s| s.from == 3 && s.to == 9) {
                assert_eq!(shot.slot, slot);
                assert!(shot.effect.elite);
                assert_eq!(shot.effect.gunner_mode, Some(1));
                fired = true;
            }
            if let Some(w) = b.combat_wounds().iter().find(|w| w.0 == 9 && w.3 == 3) {
                hit = Some(w.5);
                break;
            }
        }
        assert!(fired);
        assert_eq!(hit, Some(damage));
        let aimed = b.turret_yaw32(3).unwrap();
        assert_ne!(aimed, yaw);
        assert!(b.unload_all(3));
        assert_eq!(b.vehicle_mount(3), Some((aimed, 0)));
        assert_eq!(b.gunner_mode(3), Some(0));
        assert_eq!(b.agents[b.index_of(3).unwrap()].spec.unwrap().damage, 18);
    }
}

fn bind_test_carrier(b: &mut Battle, id: u32) {
    let modes = [gun_mode(10, 5, 8), gun_mode(25, 4, 6), gun_mode(40, 6, 10)];
    assert!(b.configure_lift(id, 1, 1, 3));
    assert!(b.configure(
        id,
        UnitSpec {
            max_hp: 300,
            targets: super::super::TARGETS_ALL,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(modes[0].1),
        },
    ));
    assert!(b.configure_gunner(id, &modes));
}

#[test]
fn preloading_is_not_a_gunner_order_even_after_binding_and_reboarding_is() {
    use super::super::MOBILITY_LAND;

    for manifest in [true, false] {
        let rider = u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1);
        let host = u(2, SIDE_PLAYER, KIND_TANK, 1, 2);
        let units = if manifest { vec![] } else { vec![rider, host] };
        let mut b = Battle::new(6, 4, units, open_map(6, 4));
        b.set_campaign(true);
        let bind = |b: &mut Battle, i: usize| {
            if i == 0 {
                assert!(b.configure_lift(1, 0, 1, 1));
                assert!(b.configure_rider(1, 1, -1, true, true));
            } else {
                bind_test_carrier(b, 2);
            }
        };
        if manifest {
            let members = [(rider, MOBILITY_LAND), (host, MOBILITY_LAND)];
            assert!(b.reinforce_loaded_team(&members, Some(1), bind));
        } else {
            bind(&mut b, 0);
            bind(&mut b, 1);
            assert!(b.script_load(SIDE_PLAYER, &[1, 2], true));
        }
        assert!(b.is_carried(1));
        assert_eq!(b.gunner_mode(2), Some(0));
        // Rebinding the rider and carrier after roster sync cannot synthesize
        // an Enter order. The actual passenger profile still has to survive.
        assert!(b.configure_rider(1, 2, -1, true, true));
        bind_test_carrier(&mut b, 2);
        assert_eq!(b.gunner_mode(2), Some(0));
        assert_eq!(
            b.agents[b.index_of(2).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            10
        );
        assert!(b.unload_all(2));
        assert!(!b.is_carried(1));
        assert_eq!(b.gunner_mode(2), Some(0));
        assert!(b.board(&[(1, 1)], 2, 1, 1));
        assert_eq!(b.gunner_mode(2), Some(2));
        assert_eq!(
            b.agents[b.index_of(2).unwrap()]
                .spec
                .as_ref()
                .unwrap()
                .damage,
            40
        );
        assert!(b.unload_all(2));
        assert_eq!(b.gunner_mode(2), Some(0));
        assert!(b.script_load(SIDE_PLAYER, &[1, 2], false));
        assert_eq!(b.gunner_mode(2), Some(2));
    }
}

#[test]
fn a_trained_computer_team_boards_normally_and_activates_the_rider_weapon() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 1, 2),
            u(3, SIDE_PLAYER, KIND_TANK, 5, 3),
        ],
        open_map(6, 4),
    );
    assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (SIDE_ENEMY, 2, true)]));
    bind_test_carrier(&mut b, 2);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_rider(1, 1, -1, true, true));
    assert!(b.ai_team_cargo(SIDE_ENEMY, &[1, 2], false));
    assert!(b.is_carried(1));
    assert_eq!(b.gunner_mode(2), Some(1));
}

#[test]
fn gunner_swaps_to_passenger_ifv_mode_and_restores_empty() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    let modes = [
        gun_mode(10, 5, 8),  // empty / rocket
        gun_mode(25, 4, 6),  // GI machinegun
        gun_mode(40, 6, 10), // sniper
    ];
    assert!(b.configure(
        3,
        super::super::UnitSpec {
            max_hp: 300,
            targets: super::super::TARGETS_ALL,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(modes[0].1),
        },
    ));
    assert!(b.configure_gunner(3, &modes));
    assert_eq!(
        b.agents[b.index_of(3).unwrap()]
            .spec
            .as_ref()
            .unwrap()
            .damage,
        10
    );

    assert!(b.configure_rider(1, 1, -1, true, true));
    assert!(b.configure_rider(2, 2, -1, true, true));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert_eq!(
        b.agents[b.index_of(3).unwrap()]
            .spec
            .as_ref()
            .unwrap()
            .damage,
        25,
        "first passenger IFVMode=1"
    );
    assert!(b.board(&[(2, 1)], 3, 4, 1));
    assert_eq!(
        b.agents[b.index_of(3).unwrap()]
            .spec
            .as_ref()
            .unwrap()
            .damage,
        25,
        "still first passenger mode"
    );
    // Soft unload would keep the last Gunner rider; empty-hold restore needs force.
    assert!(b.unload_all(3));
    assert_eq!(
        b.agents[b.index_of(3).unwrap()]
            .spec
            .as_ref()
            .unwrap()
            .damage,
        10,
        "empty hold restores mode 0"
    );
}

fn fire_riders(b: &mut Battle) {
    b.tick_boarding();
    b.advance_projectiles();
    b.tick_open_topped();
    b.visit_projectiles(0);
}

#[test]
fn psychic_guard_acquires_at_seven_but_not_at_eight_or_nine_with_transport_bonus() {
    use crate::battle::{Special, TARGETS_GROUND, UnitSpec};
    for distance in [7, 8, 9] {
        let mut b = Battle::new(
            12,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 1 + distance, 2),
            ],
            open_map(12, 4),
        );
        b.set_campaign(true);
        b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 7 * 256,
                damage: 1,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        );
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Default::default()
            }
        ));
        assert!(b.configure_open_topped(3, true));
        b.set_open_topped_combat(1200, 2);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        fire_riders(&mut b);
        assert_eq!(b.is_controlled(9), distance == 7, "distance {distance}");
    }
}

#[test]
fn open_controller_keeps_ownership_in_cargo_and_releases_when_removed() {
    use crate::battle::{Special, TARGETS_GROUND, UnitSpec};
    let mut b = Battle::new(
        9,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_TANK, 5, 2),
        ],
        open_map(9, 4),
    );
    b.set_campaign(true);
    b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 7 * 256,
            damage: 1,
            rof: 5,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    );
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Default::default()
        }
    ));
    assert!(b.configure_open_topped(3, true));
    let health = b.units[2].hp;
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    fire_riders(&mut b);
    b.release_lost_control();
    assert_eq!(b.shots().len(), 1);
    assert_eq!((b.shots()[0].from, b.shots()[0].to), (1, 9));
    assert_eq!(b.impacts().len(), 1);
    assert_eq!((b.impacts()[0].from, b.impacts()[0].to), (1, 9));
    assert!(b.hits().is_empty());
    assert_eq!(b.control_links().next(), Some((1, 9)));
    let victim = b.units[b.index_of(9).unwrap()];
    assert_eq!((victim.side, victim.hp), (SIDE_PLAYER, health));
    assert!(b.unload_all(3));
    b.release_lost_control();
    assert!(b.is_controlled(9));
    let i = b.index_of(1).unwrap();
    b.units[i].hp = 0;
    b.release_lost_control();
    assert_eq!(b.units[b.index_of(9).unwrap()].side, SIDE_ENEMY);
}

#[test]
fn open_topped_kill_promotes_one_recipient_and_survives_unload() {
    use crate::battle::{TARGETS_GROUND, UnitAbilityBind, UnitSpec, VeteranLevel};
    for trainable in [true, false] {
        let mut b = Battle::new(
            9,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 7, 2),
            ],
            open_map(9, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 4 * 256,
                damage: 20,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        for (id, cost, enabled) in [(1, 100, true), (3, 100, trainable), (9, 320, true)] {
            assert!(b.configure_abilities(
                id,
                UnitAbilityBind {
                    cost,
                    trainable: enabled,
                    ..Default::default()
                }
            ));
        }
        b.units[2].hp = 24;
        assert!(b.configure_open_topped(3, true));
        b.set_open_topped_combat(1200, 2);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        fire_riders(&mut b);
        assert_eq!(b.shots().len(), 1);
        let shot = b.shots()[0];
        assert_eq!((shot.from, shot.to, shot.effect.damage), (1, 9, 24));
        assert!(b.units[b.index_of(9).unwrap()].hp <= 0);
        assert_eq!(b.agents[b.index_of(3).unwrap()].cooldown, 0);
        assert!(!b.abilities_award_kill(1, 9));
        assert!(b.unload_all(3));
        let (winner, other) = if trainable { (3, 1) } else { (1, 3) };
        assert_eq!(b.veteran_level(winner), Some(VeteranLevel::Veteran));
        assert_eq!(b.veteran_level(other), Some(VeteranLevel::None));
        assert_eq!(b.abilities.rows[b.index_of(winner).unwrap()].veteran.xp, 20);
    }
}

#[test]
fn open_topped_uses_eligible_contact_and_secondary_projectile() {
    use crate::battle::{TARGETS_AIR, TARGETS_GROUND, UnitSpec};
    let mut b = Battle::new(
        10,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(4, SIDE_ENEMY, KIND_TANK, 2, 2),
            u(5, SIDE_ENEMY, KIND_TANK, 4, 5),
            u(9, SIDE_ENEMY, KIND_TANK, 5, 2),
        ],
        open_map(10, 8),
    );
    b.set_campaign(true);
    let air = WeaponSpec {
        targets: TARGETS_AIR,
        range_256: 4 * 256,
        damage: 23,
        rof: 6,
        verses: [1000; 11],
    };
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(air),
        }
    ));
    assert!(b.configure_ballistics(
        1,
        Ballistics::default(),
        Ballistics {
            style: 2,
            speed_256: 128,
            ..Default::default()
        }
    ));
    for id in [5, 9] {
        assert!(b.set_mobility(id, MOBILITY_FLY));
    }
    assert!(b.configure_open_topped(3, true));
    assert!(b.configure_rider(1, 0, 1, true, true));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    let before = b.units[b.index_of(9).unwrap()].hp;
    b.tick();
    let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
    assert_eq!((shot.to, shot.slot, shot.style), (9, 1, 2));
    assert!(shot.flight > 0);
    assert_eq!(b.units[b.index_of(9).unwrap()].hp, before);
}

#[test]
fn rider_fire_up_runs_before_each_volley_and_resets_on_lost_contact() {
    for delay in [0u16, 2, 4] {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 7, 2),
            ],
            open_map(10, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_GROUND,
                range_256: 6 * 256,
                damage: 10,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_ballistics(
            1,
            Ballistics {
                contact_fire_up: delay,
                ..Default::default()
            },
            Ballistics::default()
        ));
        // Hold the target at the range boundary. A mobile guard can
        // scatter out of range after the first hit, cancelling the test's
        // second volley independently of the scripted contact loss.
        assert!(b.configure(
            9,
            UnitSpec {
                max_hp: default_hp(KIND_TANK),
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_open_topped(3, true));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        if delay > 0 {
            b.tick();
            assert!(!b.shots().iter().any(|s| s.from == 1));
            assert!(b.set_mobility(9, MOBILITY_FLY));
            b.tick();
            assert!(b.set_mobility(9, super::super::MOBILITY_LAND));
        }
        let mut shots = Vec::new();
        for t in 0..=delay * 2 + 5 {
            b.tick();
            if b.shots().iter().any(|s| s.from == 1 && s.to == 9) {
                shots.push(t);
            }
        }
        assert_eq!(shots, [delay, 2 * delay + 5]);
    }
}

#[test]
fn open_topped_rider_fires_from_carrier_cell() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.configure(
        1,
        super::super::UnitSpec {
            max_hp: 100,
            targets: super::super::TARGETS_ALL,
            range_256: 4 * 256,
            damage: 20,
            rof: 5,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_open_topped(3, true));
    b.set_open_topped_combat(1000, 0);
    assert!(b.configure_rider(1, 0, 0, true, false));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.is_carried(1));
    let ti = b.index_of(3).unwrap();
    b.agents[ti].order = Order::Attack { target: 9 };
    let hp_before = b.units[b.index_of(9).unwrap()].hp;
    fire_riders(&mut b);
    let hp_after = b.units[b.index_of(9).unwrap()].hp;
    assert!(
        hp_after < hp_before,
        "open-topped rider must wound from carrier cell: {hp_before} → {hp_after}"
    );
    // Cooldown held on limbo agent — second tick without advance should not double-fire.
    let mid = hp_after;
    fire_riders(&mut b);
    assert_eq!(
        b.units[b.index_of(9).unwrap()].hp,
        mid,
        "rider ROF cooldown must block immediate re-fire"
    );
}

#[test]
fn dying_ground_carrier_ejects_passenger_before_cull() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert_eq!(b.carried_count(), 1);
    let ti = b.index_of(3).unwrap();
    b.units[ti].hp = 0;
    // Escape runs while the hull is still on the roster.
    b.tick_boarding();
    assert_eq!(b.carried_count(), 0, "passenger must leave limbo");
    assert!(b.index_of(1).is_some(), "ground escape restores rider");
    let p = b.units()[b.index_of(1).unwrap()];
    let dist = chebyshev(p.x, p.y, 1, 2);
    assert!(dist <= 1, "ejected onto carrier cell or adjacent ring");
}

#[test]
fn dying_air_carrier_kills_cargo() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.set_mobility(3, MOBILITY_FLY));
    // Player board rejects flyers — air death fixtures use script boarding.
    assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
    let ti = b.index_of(3).unwrap();
    b.units[ti].hp = 0;
    b.tick_boarding();
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(1).is_none(), "air death liquidates passengers");
}

#[test]
fn soft_gunner_unload_keeps_last_rider() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    let modes = [gun_mode(10, 5, 8), gun_mode(25, 4, 6)];
    assert!(b.configure(
        3,
        super::super::UnitSpec {
            max_hp: 300,
            targets: super::super::TARGETS_ALL,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(modes[0].1),
        },
    ));
    assert!(b.configure_gunner(3, &modes));
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert_eq!(b.carried_count(), 2);
    assert!(b.unload(3), "soft unload");
    assert_eq!(b.carried_count(), 1, "gunner keeps last rider");
    assert!(b.unload_all(3));
    assert_eq!(b.carried_count(), 0);
}

#[test]
fn open_topped_air_range_follows_the_passenger() {
    for (rider_bonus, carrier_bonus, airborne, hits) in [
        (3, 0, true, true),
        (3, 0, false, false),
        (0, 3, true, false),
    ] {
        let mut b = Battle::new(
            12,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 8, 2),
            ],
            open_map(12, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            super::super::UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_ALL,
                range_256: 4 * 256,
                damage: 20,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        if airborne {
            assert!(b.set_mobility(9, super::super::MOBILITY_FLY));
        }
        assert!(b.configure_air_range_bonus(1, rider_bonus * 256));
        assert!(b.configure_air_range_bonus(3, carrier_bonus * 256));
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 0, 0, true, false));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        let hp = b.units[b.index_of(9).unwrap()].hp;
        fire_riders(&mut b);
        assert_eq!(b.units[b.index_of(9).unwrap()].hp < hp, hits);
    }
}

#[test]
fn open_topped_passive_acquire_without_carrier_order() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.configure(
        1,
        super::super::UnitSpec {
            max_hp: 100,
            targets: super::super::TARGETS_ALL,
            range_256: 4 * 256,
            damage: 20,
            rof: 5,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_open_topped(3, true));
    assert!(b.configure_rider(1, 0, 0, true, false));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    // Carrier idle — rider must passive-acquire.
    let hp_before = b.units[b.index_of(9).unwrap()].hp;
    fire_riders(&mut b);
    let hp_after = b.units[b.index_of(9).unwrap()].hp;
    assert!(
        hp_after < hp_before,
        "passive open-topped fire must wound: {hp_before} → {hp_after}"
    );
}

#[test]
fn riders_join_when_a_mission_makes_the_map_owner_an_enemy() {
    for (allied, assigned) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, super::super::SIDE_NEUTRAL, KIND_INFANTRY, 3, 2),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(1), allied.then_some((1, 2)));
        b.assign_mission_house(9, 2);
        assert!(b.configure(
            1,
            super::super::UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_ALL,
                range_256: 4 * 256,
                damage: 20,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 0, 0, true, false));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        if assigned {
            let i = b.index_of(3).unwrap();
            b.agents[i].order = Order::Guard { target: 9 };
        }
        let hp = b.units[b.index_of(9).unwrap()].hp;
        fire_riders(&mut b);
        assert_eq!(
            b.units[b.index_of(9).unwrap()].hp < hp,
            !allied,
            "{allied} {assigned}"
        );
    }
}

#[test]
fn open_topped_respects_fire_in_transport_false() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.configure(
        1,
        super::super::UnitSpec {
            max_hp: 100,
            targets: super::super::TARGETS_ALL,
            range_256: 4 * 256,
            damage: 20,
            rof: 5,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_open_topped(3, true));
    assert!(b.configure_rider(1, 0, 0, false, false));
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    let ti = b.index_of(3).unwrap();
    b.agents[ti].order = Order::Attack { target: 9 };
    let hp_before = b.units[b.index_of(9).unwrap()].hp;
    fire_riders(&mut b);
    assert_eq!(
        b.units[b.index_of(9).unwrap()].hp,
        hp_before,
        "FireInTransport=no must not shoot"
    );
}

#[test]
fn board_and_unload_preserve_sub_cell_stayers() {
    // Open match (hostile present) so player board is not gated by auto-win.
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
        ],
        open_map(6, 3),
    );
    b.set_campaign(true);
    // Two infantry share the carrier cell with distinct sub-cells.
    for unit in &mut b.units[..2] {
        unit.x = 1;
        unit.y = 1;
    }
    b.reseed_infantry_subs();
    assert_eq!(b.occ_subs.sub_slots(1, 1).unwrap().occupied_count(), 2);
    // Board id=1; stayer id=2 must keep its sub-cell.
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.is_carried(1));
    assert!(
        b.occ_subs.sub_slots(1, 1).unwrap().slots().contains(&2),
        "stayer must remain after board"
    );
    assert!(
        !b.occ_subs.sub_slots(1, 1).unwrap().slots().contains(&1),
        "boarded rider must release sub-cell"
    );
    // Unload back onto a free adjacent / soft cell with a fresh sub-cell.
    assert!(b.unload(3));
    assert!(!b.is_carried(1));
    let ui = b.index_of(1).unwrap();
    let (x, y) = (b.units[ui].x, b.units[ui].y);
    assert!(
        b.occ_subs.sub_slots(x, y).unwrap().slots().contains(&1),
        "unload must claim a sub-cell"
    );
}

#[test]
fn workers_inherit_the_attackers_house_even_when_the_side_does_not_change() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_ENEMY, KIND_TANK, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_TANK, 4, 1),
        ],
        open_map(8, 3),
    );
    b.set_campaign(true);
    b.assign_mission_house(2, 4);
    b.assign_mission_house(3, 9);
    b.set_worker(2, true);
    b.watch_worker_depot(1);
    b.note_depot_loss(1, 3);
    b.assign_mission_house(3, 12);
    b.free_crew(1, [2]);
    assert_eq!(b.mission_house(2), Some(9));
    assert_eq!(
        b.campaign_events().last(),
        Some(&super::super::CampaignEvent::OwnerChanged { id: 2 })
    );
}

#[test]
fn mission_control_checks_rider_and_carrier_independently() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_ALLY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ALLY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ALLY, KIND_TANK, 1, 2),
            u(4, SIDE_PLAYER, KIND_TANK, 5, 0),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(0), [(0, 1), (1, 0), (1, 2), (2, 1)]);
    b.assign_mission_house(1, 1);
    b.assign_mission_house(2, 2);
    b.assign_mission_house(3, 1);
    b.set_mission_controlled_houses([1]);
    assert!(!b.board(&[(2, 1)], 3, 5, 1));
    assert!(!b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 5, 1));
    assert!(b.board(&[(1, 1)], 3, 5, 1));
    assert!(b.is_carried(1));
    b.set_mission_controlled_houses([]);
    assert!(!b.unload(3));
    assert!(!b.unload_all(3));
    b.set_mission_controlled_houses([1]);
    assert!(b.unload(3));
    assert!(b.player_controls(1));
    let i = b.index_of(1).unwrap();
    assert_eq!(b.units[i].side, SIDE_ALLY);
    assert_eq!(b.controlling_house(i), Some(1));
}

#[test]
fn preloaded_cargo_tracks_stored_ids_separately_from_living_patients() {
    use super::super::MOBILITY_LAND;
    let mut battle = Battle::new(6, 4, vec![], open_map(6, 4));
    battle.set_campaign(true);
    let members = [3, 7, 11, 12, 53, 60, 95].map(|id| {
        let kind = if id == 3 { KIND_TANK } else { KIND_INFANTRY };
        (u(id, SIDE_PLAYER, kind, 2, 2), MOBILITY_LAND)
    });
    assert!(battle.reinforce_loaded_team(&members, Some(0), |_, _| {}));
    assert_eq!(battle.cargo_count(3), 6);
    assert!(!battle.can_append_unit_id(95));
    assert!(battle.can_append_unit_id(96));
    assert_eq!(battle.max_roster_or_passenger_id(), 95);

    // A stored row remains reserved until it is removed. Inactive patients
    // must not fire, receive treatment or count toward the living total.
    battle.transport.cargo[5].unit.hp = 0;
    assert!(battle.is_carried(95));
    assert!(!battle.carrier_holds(3, 95));
    assert!(!battle.can_append_unit_id(95));
    assert_eq!(battle.cargo_count(3), 5);
    assert_eq!(battle.transport.firing_occupant(3, 5), None);
    assert!(!battle.treat_carried_patient(95, 1));
    assert!(!battle.heal_carried(95, 1));

    // Compact interleaved rows once, leaving the same living and inactive
    // passengers accessible in their original order.
    assert_eq!(
        battle.scenario_cargo(&[95, 53, 7, 12, 53, 4], None),
        [7, 12, 53]
    );
    assert_eq!(battle.cargo_count(3), 2);
    assert_eq!(battle.carried_count(), 3);
    assert_eq!(battle.transport.firing_occupant(3, 0), Some(0));
    assert_eq!(battle.transport.firing_occupant(3, 1), Some(1));
    assert_eq!(battle.transport.firing_occupant(3, 2), None);
    assert_eq!(battle.transport.cargo[0].unit.id, 11);
    assert_eq!(battle.transport.cargo[1].unit.id, 60);
    assert_eq!(battle.transport.cargo[2].unit.id, 95);
    assert_eq!(battle.passenger_count(3), 3);
    battle.transfer_living_passengers(SIDE_PLAYER, SIDE_ENEMY);
    assert_eq!(battle.passenger(60).unwrap().side, SIDE_ENEMY);
    assert_eq!(battle.passenger(95).unwrap().side, SIDE_PLAYER);
    battle.transport.cargo[1].unit.hp -= 2;
    assert!(battle.heal_carried(60, 1));
    let patient = battle.cargo_repair_view(60).unwrap();
    assert_eq!(patient.hp, patient.max_hp - 1);
    assert!(battle.treat_carried_patient(60, 1));
    assert_eq!(battle.cargo_repair_view(60).unwrap().hp, patient.max_hp);
    assert!(!battle.heal_carried(53, 1));
    assert!(battle.cargo_repair_view(53).is_none());
}

#[test]
fn simultaneous_air_losses_keep_first_boarded_host_order_and_reverse_seat_order() {
    use super::super::CampaignEvent;
    for before_cull in [true, false] {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
                u(10, SIDE_PLAYER, KIND_TANK, 5, 2),
                u(20, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(30, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        for carrier in [10, 20] {
            assert!(b.set_mobility(carrier, MOBILITY_FLY));
        }
        for (passenger, carrier) in [(1, 20), (2, 10), (3, 20), (4, 10)] {
            assert!(b.scenario_board_one(SIDE_PLAYER, passenger, 1, carrier, 4, 1));
        }
        b.tick_boarding();
        assert_eq!(b.carried_count(), 4);
        b.clear_campaign_events();
        for id in [10, 20] {
            b.record_campaign_event(CampaignEvent::Destroyed { id, attacker: 30 });
            let slot = b.index_of(id).unwrap();
            b.units[slot].hp = 0;
        }
        if before_cull {
            b.tick_boarding();
        }
        b.cull_dead();
        b.cull_passengers();
        assert_eq!(b.carried_count(), 0);
        assert_eq!(
            b.campaign_events(),
            [10, 20, 3, 1, 4, 2].map(|id| CampaignEvent::Destroyed { id, attacker: 30 })
        );
    }
}

#[test]
fn open_topped_fire_sorts_by_host_then_shooter_and_preserves_seat_order() {
    let mut b = Battle::new(
        8,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(10, SIDE_PLAYER, KIND_TANK, 5, 2),
            u(20, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(30, SIDE_ENEMY, KIND_TANK, 3, 3),
        ],
        open_map(8, 5),
    );
    b.set_campaign(true);
    for carrier in [20, 10] {
        assert!(b.configure_open_topped(carrier, true));
    }
    for (rider, carrier) in [(4, 20), (3, 10), (1, 20), (2, 10)] {
        assert!(b.configure(
            rider,
            UnitSpec {
                max_hp: 100,
                targets: super::super::TARGETS_ALL,
                range_256: 4 * 256,
                damage: 1,
                rof: 5,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_rider(rider, 0, 0, true, false));
        assert!(b.board(&[(rider, 1)], carrier, 4, 1));
    }
    for carrier in [20, 10] {
        let ui = b.index_of(carrier).unwrap();
        b.agents[ui].order = Order::Attack { target: 30 };
    }
    fire_riders(&mut b);
    let shots: Vec<_> = b.shots().iter().map(|shot| shot.from).collect();
    assert_eq!(shots, [2, 3, 1, 4]);
    for (carrier, first, last) in [(20, 4, 1), (10, 3, 2)] {
        let seats: Vec<_> = b.passengers_of(carrier).map(|u| u.id).collect();
        assert_eq!(seats, [first, last]);
        let front = b.transport.firing_occupant(carrier, 0).unwrap();
        assert_eq!(b.transport.cargo[front].unit.id, first);
        assert_eq!(b.cargo_head(carrier).unwrap().id, last);
        assert_eq!(b.passenger(first).unwrap().id, first);
    }
}

fn temporal_engagement(kind: u8, riders: u32) -> Battle {
    let mut roster = vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
        u(3, SIDE_PLAYER, KIND_TANK, 3, 4),
        u(9, SIDE_ENEMY, kind, 5, 4),
    ];
    if riders == 2 {
        roster.push(u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 4));
    }
    for unit in &mut roster {
        unit.hp = 100;
    }
    let mut b = Battle::new(12, 8, roster, open_map(12, 8));
    b.set_campaign(true);
    b.set_projectile_payloads(&[crate::battle::WarheadEffects {
        temporal: true,
        ..Default::default()
    }]);
    b.set_open_topped_combat(1200, 2);
    b.set_open_topped_warp_distance(7);
    assert!(b.configure_open_topped(3, true));
    // Disarm the host so its own cannon cannot mask a rider HP hit.
    for id in [3, 9].into_iter().chain(1..=riders.max(1)) {
        let armed = id < 3;
        assert!(b.configure(
            id,
            UnitSpec {
                max_hp: 100,
                targets: u8::from(armed),
                range_256: 5 * 256,
                damage: if armed { 8 } else { 0 },
                rof: 120,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        if armed {
            assert!(b.configure_ballistics(
                id,
                Ballistics {
                    payload_id: 1,
                    beam: Some([128, 200, 255]),
                    ..Default::default()
                },
                Ballistics::default()
            ));
            assert!(b.configure_rider(id, 0, -1, true, false));
        }
    }
    if riders == 0 {
        b.order_attack_now(&[1], 9);
    }
    for id in 1..=riders {
        assert!(b.board(&[(id, 1)], 3, 5, 1));
        assert!(b.is_carried(id));
    }
    b
}

#[test]
fn temporal_riders_freeze_and_erase_at_equipped_strength_without_hp_hits() {
    for kind in [KIND_INFANTRY, KIND_TANK, KIND_BASE] {
        for riders in 0..=2 {
            let mut b = temporal_engagement(kind, riders);
            b.tick();
            for id in 1..=riders.max(1) {
                assert!(
                    b.shots()
                        .iter()
                        .any(|s| s.from == id && s.to == 9 && s.beam.is_some())
                );
            }
            // The ordered projectile visit may defer a second contact when it
            // removes the first one. Count each emitter only after its impact.
            let mut landed = [false; 2];
            // Even after reloading, an emitter sustains the existing link.
            let mut budget = 1000u32;
            while budget > 0 {
                for id in 1..=riders.max(1) {
                    let active = &mut landed[(id - 1) as usize];
                    *active |= b.impacts().iter().any(|s| s.from == id && s.to == 9);
                    assert_eq!(b.temporal_target(id), active.then_some(9));
                }
                let emitters = landed.iter().filter(|&&hit| hit).count() as u32;
                assert!(emitters > 0 && b.is_warped(9));
                assert_eq!(b.units[b.index_of(9).unwrap()].hp, 100);
                assert!(!b.hits().iter().any(|hit| hit.to == 9));
                budget = budget.saturating_sub(8 * emitters);
                b.tick();
                assert!(!b.shots().iter().any(|s| s.to == 9));
            }
            assert_eq!(landed, [true, riders == 2]);
            assert!(!b.is_warped(9));
            assert!(b.index_of(9).is_none_or(|i| b.units[i].hp == 0));
        }
    }
}

#[test]
fn erased_contacts_reject_ordinary_guns_but_keep_other_temporal_emitters() {
    let mut b = temporal_engagement(KIND_TANK, 2);
    b.tick();
    assert!(b.is_warped(9));
    let host = b.index_of(3).unwrap();
    let target = b.index_of(9).unwrap();
    let gun = b.agents[host].spec.as_mut().unwrap();
    gun.targets = 1;
    gun.damage = 15;
    assert!(!b.can_player_attack(&[3], 9));
    assert!(!b.can_force_attack(&[3], 9));
    assert_eq!(b.order_attack(&[3], 9, true), 0);
    assert_eq!(b.order_force_attack(&[3], 9, false), 0);
    assert_eq!(
        b.group_pointer(&[3], 9),
        Some(crate::battle::MemberAction::NoFire)
    );
    assert!(b.opentop_weapon(1, host, target).is_some());
    b.transport.cargo[1].agent.ballistics[0] = Ballistics::default();
    assert!(b.opentop_weapon(1, host, target).is_none());
    for id in [1, 2] {
        b.temporal_release_attacker(id);
    }
    assert!(b.can_player_attack(&[3], 9));
    assert!(b.opentop_weapon(1, host, target).is_some());
}

#[test]
fn temporal_rider_uses_the_live_carrier_and_an_independent_inclusive_tether() {
    let mut b = temporal_engagement(KIND_TANK, 1);
    b.set_open_topped_warp_distance(3);
    b.tick();
    assert!(b.is_warped(9));
    let carrier = b.index_of(3).unwrap();
    b.units[carrier].x = 2;
    b.tick_status();
    assert!(b.is_warped(9));
    b.units[carrier].y -= 1;
    b.tick_status();
    assert!(!b.is_warped(9));
    assert_eq!(b.units[b.index_of(9).unwrap()].hp, 100);
}

#[test]
fn temporal_rider_switches_on_contact_not_when_the_carrier_retargets() {
    let mut b = temporal_engagement(KIND_TANK, 1);
    b.tick();
    assert_eq!(b.temporal_target(1), Some(9));
    assert!(b.reinforce(u(10, SIDE_ENEMY, KIND_TANK, 6, 4)));
    configure_walker(&mut b, 10);
    let carrier = b.index_of(3).unwrap();
    b.agents[carrier].order = Order::Guard { target: 10 };
    b.transport.cargo[0].agent.cooldown = 0;
    b.advance_projectiles();
    b.tick_open_topped();
    assert!(b.shots().iter().any(|s| s.from == 1 && s.to == 10));
    b.tick_status();
    assert_eq!(b.temporal_target(1), Some(9));
    assert!(b.is_warped(9) && !b.is_warped(10));
    b.visit_projectiles(0);
    assert!(b.impacts().iter().any(|s| s.from == 1 && s.to == 10));
    assert_eq!(b.temporal_target(1), Some(10));
    assert!(!b.is_warped(9) && b.is_warped(10));
}

#[test]
fn temporal_riders_release_independently_on_unload_or_loss_of_host() {
    let mut b = temporal_engagement(KIND_TANK, 2);
    b.tick();
    b.tick();
    assert_eq!(b.temporal_target(1), Some(9));
    assert_eq!(b.temporal_target(2), Some(9));
    assert!(b.exit_passenger(3, 2, 4));
    assert_eq!(b.cargo_count(3), 1);
    assert!(b.is_warped(9));
    assert!(b.unload_all(3));
    assert!(!b.is_warped(9));
    let mut b = temporal_engagement(KIND_TANK, 2);
    b.tick();
    let carrier = b.index_of(3).unwrap();
    b.units[carrier].hp = 0;
    b.tick_status();
    assert!(!b.is_warped(9));
}

#[test]
fn temporal_rider_cannot_damage_immune_targets_or_bypass_fire_permissions() {
    for immune in [false, true] {
        let mut b = temporal_engagement(KIND_TANK, 1);
        if immune {
            assert!(b.configure_status(
                9,
                crate::battle::StatusBind {
                    warpable: false,
                    ..Default::default()
                }
            ));
        } else {
            assert!(b.status_set_invulnerable(9, 200));
        }
        b.tick();
        assert!(!b.is_warped(9));
        assert_eq!(b.units[b.index_of(9).unwrap()].hp, 100);
    }
    let mut b = temporal_engagement(KIND_TANK, 1);
    assert!(b.configure_open_topped(3, false));
    b.tick();
    assert!(!b.is_warped(9));
    assert!(b.shots().is_empty());
}

#[test]
fn temporal_rider_progress_is_part_of_the_sync_stamp() {
    let mut a = temporal_engagement(KIND_TANK, 2);
    let mut b = temporal_engagement(KIND_TANK, 2);
    for _ in 0..30 {
        a.tick();
        b.tick();
        assert_eq!(a.sync_stamp(), b.sync_stamp());
    }
    a.tick_status();
    assert_ne!(a.sync_stamp(), b.sync_stamp());
    b.tick_status();
    assert_eq!(a.sync_stamp(), b.sync_stamp());
}

#[test]
fn temporal_contact_does_not_reappear_after_dismounting_between_projectile_visits() {
    let mut b = temporal_engagement(KIND_TANK, 2);
    b.tick();
    assert_eq!(b.temporal_target(1), Some(9));
    assert_eq!(b.temporal_target(2), None);
    assert!(b.unload_all(3));
    assert!(!b.is_warped(9));
    b.tick();
    assert!(b.impacts().iter().any(|s| s.from == 2 && s.to == 9));
    assert!(!b.is_warped(9));
    assert_eq!(b.units[b.index_of(9).unwrap()].hp, 100);
}
