mod cache;

use crate::battle::{
    Ballistics, Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_WATER, Order, SIDE_ENEMY,
    SIDE_NEUTRAL, SIDE_PLAYER, Unit, UnitSpec, WeaponSpec, garrison::Quarters,
};
use crate::map::terrain::{BridgeDeck, Grid, LandKind, LandSpeeds, SpeedClass};
use crate::{battle::maneuvers::Maneuver, time::scenario::ScenarioRng};
use alloc::{collections::BTreeMap, vec, vec::Vec};

const W: i32 = 24;

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        kind,
        x,
        y,
        hp: 100,
    }
}

/// A square map. `water` marks the sea, everything else is clear land.
fn sea(units: Vec<Unit>, water: impl Fn(i32, i32) -> bool) -> Battle {
    world(W, units, true, water)
}

fn world(w: i32, units: Vec<Unit>, campaign: bool, water: impl Fn(i32, i32) -> bool) -> Battle {
    let cells = (w * w) as usize;
    let wet: Vec<bool> = (0..w * w).map(|i| water(i % w, i / w)).collect();
    let mut b = Battle::new(w, w, units, vec![false; cells]);
    b.set_campaign(campaign);
    b.set_surfaces(wet.clone(), vec![]);
    let mut grid = Grid::default();
    grid.resize(w as u16, w as u16);
    for (cell, wet) in grid.cells_mut().iter_mut().zip(&wet) {
        cell.land = if *wet {
            LandKind::Water
        } else {
            LandKind::Clear
        };
    }
    let mut speeds = LandSpeeds::default();
    speeds.set(LandKind::Clear, SpeedClass::Float, 0);
    speeds.set(LandKind::Water, SpeedClass::Wheel, 0);
    speeds.set(LandKind::Water, SpeedClass::Foot, 0);
    grid.set_land_speeds(speeds);
    assert!(b.bind_terrain(grid));
    let ships: Vec<u32> = b
        .units()
        .iter()
        .filter(|u| u.kind == KIND_TANK && wet[(u.y * w + u.x) as usize])
        .map(|u| u.id)
        .collect();
    for id in ships {
        assert!(b.set_mobility(id, MOBILITY_WATER));
    }
    b
}

/// A gun with a reach of five cells.
fn arm(b: &mut Battle, id: u32) {
    assert!(b.configure(
        id,
        UnitSpec {
            max_hp: 100,
            range_256: 5 * 256,
            damage: 12,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            targets: 1,
            secondary: None,
        }
    ));
}

fn run(b: &mut Battle, steps: u32) {
    for _ in 0..steps {
        b.tick();
    }
}

fn at(b: &Battle, id: u32) -> (i32, i32) {
    let u = b.units()[b.index_of(id).unwrap()];
    (u.x, u.y)
}

#[test]
fn only_a_diverted_selection_needs_a_goal_list() {
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 2, 8),
            unit(2, SIDE_PLAYER, KIND_TANK, 10, 9),
            unit(3, SIDE_PLAYER, KIND_TANK, 4, 9),
            unit(4, SIDE_PLAYER, KIND_TANK, 11, 8),
        ],
        |x, _| x >= 9,
    );
    let goal = (6, 11);
    for ids in [
        &[1, 3][..],
        &[81, 82],
        &[1, 2, 3, 4],
        &[2, 3],
        &[1, 81, 3, 4],
    ] {
        let admitted: Vec<_> = ids.iter().copied().filter(|&id| id <= 4).collect();
        let mut expected = Vec::new();
        for &id in &admitted {
            let ui = b.index_of(id).unwrap();
            let cell = b
                .reachable_goal(ui, goal, &mut super::GoalSearch::default(), true)
                .unwrap();
            expected.push((cell, id));
        }
        expected.sort_unstable();
        b.order_ids.extend_from_slice(ids);
        let found = b.group_goals(goal, true);
        assert_eq!(b.order_ids, admitted);
        if expected.iter().all(|&(cell, _)| cell == goal) {
            assert_eq!(found.capacity(), 0);
        } else {
            assert_eq!(found, expected);
        }
        b.order_ids.clear();
    }
}

#[test]
fn immediate_selection_matches_separate_prechecks_and_preserves_rejected_queues() {
    use crate::orders::{OrderFocus, OrderKind, OrderSpec};
    let create = || {
        let mut b = sea(
            vec![
                unit(1, SIDE_PLAYER, KIND_TANK, 2, 8),
                unit(2, SIDE_PLAYER, KIND_TANK, 5, 9),
                unit(3, SIDE_PLAYER, KIND_TANK, 20, 8),
            ],
            |x, _| (9..15).contains(&x),
        );
        for y in 0..W {
            for x in 15..W {
                b.terrain_grid_mut().unwrap().get_mut(x, y).unwrap().z = 5;
            }
        }
        assert_eq!(b.order_move(&[3], 17, 17, true), 1);
        b
    };
    let (mut first, mut second) = (create(), create());
    for kind in [OrderKind::Move, OrderKind::AttackMove] {
        let (x, y) = (6, 13);
        let mut ids = vec![3, 2, 1, 2];
        let targets = first.units_with_a_way(&ids, (x, y));
        assert_eq!(targets, [2, 1, 2]);
        let spec = OrderSpec::immediate(kind, OrderFocus::Cell { x, y });
        let count = first.issue_player_orders(&targets, spec);
        assert_eq!(second.issue_immediate_move(&mut ids, kind, x, y), count);
        assert_eq!(ids, targets);
        assert_eq!(first.sync_stamp(), second.sync_stamp());
        for _ in 0..32 {
            first.tick();
            second.tick();
            assert_eq!(first.sync_stamp(), second.sync_stamp());
        }
    }
    assert_eq!(at(&second, 3), (17, 17));
}

#[test]
fn a_ship_goes_to_the_nearest_water_of_its_own_sea() {
    // Two seas with land between the columns 10 and 13.
    let mut b = sea(vec![unit(1, SIDE_PLAYER, KIND_TANK, 2, 8)], |x, _| {
        !(10..=13).contains(&x)
    });
    assert_eq!(b.order_move(&[1], 16, 8, false), 1);
    run(&mut b, 60);
    assert_eq!(at(&b, 1).0, 9);
    assert!(b.order_idle(1));
    // The order can also name the land itself.
    assert_eq!(b.order_move(&[1], 11, 3, false), 1);
    run(&mut b, 60);
    assert_eq!(at(&b, 1).0, 9);
    assert!((1..=5).contains(&at(&b, 1).1));
}

#[test]
fn land_units_and_the_attack_move_follow_the_same_rule() {
    let units = vec![
        unit(1, SIDE_PLAYER, KIND_TANK, 11, 2),
        unit(2, SIDE_PLAYER, KIND_INFANTRY, 12, 2),
    ];
    let mut b = sea(units, |x, _| !(10..=13).contains(&x));
    assert_eq!(b.order_move(&[1], 18, 12, false), 1);
    assert_eq!(b.order_attack_move(&[2], 20, 20, false), 1);
    run(&mut b, 80);
    assert_eq!(at(&b, 1).0, 13);
    assert_eq!(at(&b, 2).0, 13);
}

#[test]
fn an_order_to_a_level_without_a_place_for_the_unit_changes_nothing() {
    let mut b = sea(vec![unit(1, SIDE_PLAYER, KIND_TANK, 2, 8)], |_, _| true);
    for y in 0..W {
        assert!(b.set_terrain_bridge(12, y, BridgeDeck::High, 4, Some(LandKind::Road)));
    }
    assert_eq!(b.order_move(&[1], 20, 8, false), 1);
    run(&mut b, 3);
    // A cell of the bridge means its road, which no ship can use.
    assert_eq!(b.order_move(&[1], 12, 8, false), 0);
    assert_eq!(b.agents[0].order, Order::Move { x: 20, y: 8 });
    run(&mut b, 80);
    assert_eq!(at(&b, 1), (20, 8));
}

fn barrier(side: u8) -> Battle {
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            unit(2, side, KIND_BASE, 8, 0),
        ],
        |_, y| y < 3,
    );
    assert!(b.reserve_starting_site(2, 2, 3));
    b
}

#[test]
fn an_armed_ship_attacks_the_hostile_structure_that_closes_its_way() {
    let mut b = barrier(SIDE_ENEMY);
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    let mut attacked = false;
    for _ in 0..40 {
        b.tick();
        attacked |= b.agents[0].order == Order::Attack { target: 2 };
        assert!(at(&b, 1).0 < 8 || b.units().iter().all(|u| u.id != 2 || u.hp <= 0));
    }
    assert!(attacked);
    assert_eq!(at(&b, 1).0, 7);
    // The move goes on when the structure is gone.
    let i = b.index_of(2).unwrap();
    b.units[i].hp = 1;
    run(&mut b, 120);
    assert_eq!(at(&b, 1), (16, 1));
}

#[test]
fn an_allied_structure_is_a_wall_and_the_ship_stays() {
    let mut b = barrier(SIDE_PLAYER);
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    run(&mut b, 40);
    assert_eq!(at(&b, 1), (2, 1));
    assert!(b.order_idle(1));
}

/// A land lane through the sea with a structure across it.
fn lane(side: u8, kind: u8) -> Battle {
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, kind, 2, 1),
            unit(2, side, KIND_BASE, 8, 0),
        ],
        |_, y| y >= 3,
    );
    assert!(b.reserve_starting_site(2, 2, 3));
    b
}

#[test]
fn land_units_treat_structures_on_their_way_like_ships() {
    for kind in [KIND_TANK, KIND_INFANTRY] {
        let mut b = lane(SIDE_PLAYER, kind);
        assert_eq!(b.order_move(&[1], 16, 1, false), 1);
        run(&mut b, 40);
        assert_eq!(at(&b, 1), (2, 1));
        assert!(b.order_idle(1));

        for attack_move in [false, true] {
            let mut b = lane(SIDE_ENEMY, kind);
            let sent = if attack_move {
                b.order_attack_move(&[1], 16, 1, false)
            } else {
                b.order_move(&[1], 16, 1, false)
            };
            assert_eq!(sent, 1);
            run(&mut b, 34);
            assert!(at(&b, 1).0 < 8);
            let i = b.index_of(2).unwrap();
            assert!(b.units[i].hp < 100);
            b.units[i].hp = 1;
            run(&mut b, 200);
            assert_eq!(at(&b, 1), (16, 1));
        }
    }
}

#[test]
fn a_captured_structure_changes_which_way_is_open() {
    let mut b = barrier(SIDE_PLAYER);
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    run(&mut b, 10);
    assert!(b.order_idle(1));
    b.assign_side(1, SIDE_ENEMY);
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    run(&mut b, 40);
    assert_eq!(at(&b, 1).0, 7);
}

#[test]
fn a_short_way_around_a_hostile_structure_is_better_than_an_attack() {
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            unit(2, SIDE_ENEMY, KIND_BASE, 8, 0),
        ],
        |_, y| y < 8,
    );
    assert!(b.reserve_starting_site(2, 2, 3));
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    for _ in 0..60 {
        b.tick();
        assert!(!matches!(b.agents[0].order, Order::Attack { .. }));
    }
    assert_eq!(at(&b, 1), (16, 1));
}

#[test]
fn an_attack_without_a_firing_place_ends_at_the_nearest_cell() {
    // The target lies ten cells inland, the ship reaches five.
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 2, 8),
            unit(2, SIDE_ENEMY, KIND_BASE, 16, 8),
        ],
        |x, _| x < 6,
    );
    arm(&mut b, 1);
    assert_eq!(b.order_attack(&[1], 2, false), 1);
    run(&mut b, 60);
    assert_eq!(at(&b, 1).0, 5);
    assert_eq!(b.agents[0].order, Order::Idle);
    assert_eq!(b.units()[1].hp, 100);
}

#[test]
fn an_attack_across_the_shore_goes_on_while_a_cell_has_the_target_in_reach() {
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 0, 8),
            unit(2, SIDE_ENEMY, KIND_BASE, 7, 8),
        ],
        |x, _| x < 6,
    );
    arm(&mut b, 1);
    assert_eq!(b.order_attack(&[1], 2, false), 1);
    run(&mut b, 80);
    assert!(b.units().iter().all(|u| u.id != 2 || u.hp < 100));
}

#[test]
fn a_mixed_group_splits_between_the_cell_and_the_nearest_water() {
    let units = vec![
        unit(1, SIDE_PLAYER, KIND_TANK, 2, 8),
        unit(2, SIDE_PLAYER, KIND_TANK, 14, 2),
        unit(3, SIDE_PLAYER, KIND_TANK, 2, 10),
    ];
    let mut b = sea(units, |x, _| x < 6);
    assert_eq!(b.order_move(&[1, 2, 3], 12, 9, false), 3);
    run(&mut b, 80);
    assert_eq!(at(&b, 2), (12, 9));
    assert_eq!(at(&b, 1).0, 5);
    assert!((4..=5).contains(&at(&b, 3).0));
    assert_ne!(at(&b, 1), at(&b, 3));
}

/// A ring of land three cells wide. A structure closes the short way from
/// unit 1 to unit 3.
fn ring(kind: u8, side: u8, owner: u8) -> Battle {
    ring_to(unit(3, SIDE_PLAYER, KIND_TANK, 16, 1), kind, side, owner)
}

fn ring_to(target: Unit, kind: u8, side: u8, owner: u8) -> Battle {
    let units = vec![
        unit(1, side, kind, 5, 1),
        unit(2, owner, KIND_BASE, 8, 0),
        target,
        unit(90, SIDE_PLAYER, KIND_BASE, 18, 18),
        unit(91, SIDE_ENEMY, KIND_BASE, 22, 22),
    ];
    let mut b = world(40, units, false, |x, y| {
        x >= 3 && y >= 3 && x < 37 && y < 37
    });
    assert!(b.reserve_starting_site(2, 2, 3));
    disarm(&mut b, &[2, 90, 91]);
    arm(&mut b, 1);
    b
}

fn disarm(b: &mut Battle, structures: &[u32]) {
    for &id in structures {
        let spec = UnitSpec {
            max_hp: 100,
            range_256: 0,
            damage: 0,
            rof: 8,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            targets: 0,
            secondary: None,
        };
        assert!(b.configure(id, spec));
    }
}

fn hp(b: &Battle, id: u32) -> i32 {
    b.index_of(id).map_or(0, |i| b.units[i].hp)
}

#[test]
fn a_queue_at_a_gap_waits_and_leaves_the_structure_beside_it_alone() {
    for owner in [SIDE_ENEMY, SIDE_NEUTRAL] {
        for count in [4, 12] {
            // A lane of four rows. The structure closes three of them.
            let mut units = vec![unit(2, owner, KIND_BASE, 8, 0)];
            units.extend((0..count).map(|i| {
                let (row, column) = (i as i32 % 4, i as i32 / 4);
                unit(i + 10, SIDE_PLAYER, KIND_TANK, 5 - column, row)
            }));
            units.push(unit(90, SIDE_PLAYER, KIND_BASE, 18, 18));
            units.push(unit(91, SIDE_ENEMY, KIND_BASE, 32, 32));
            let mut b = world(40, units, false, |_, y| y >= 4);
            assert!(b.reserve_starting_site(2, 2, 3));
            disarm(&mut b, &[2, 90, 91]);
            let ids: Vec<u32> = (10..10 + count).collect();
            for &id in &ids {
                arm(&mut b, id);
                assert!(b.configure_motion(id, 65));
            }
            assert_eq!(b.order_move(&ids, 25, 1, false), count);
            for _ in 0..1500 {
                b.tick();
                assert!(
                    b.agents
                        .iter()
                        .all(|a| !matches!(a.order, Order::Attack { .. }))
                );
            }
            assert!(ids.iter().all(|&id| at(&b, id).0 > 12), "{owner} {count}");
            assert_eq!(hp(&b, 2), 100);
        }
    }
}

#[test]
fn a_queue_at_a_structure_stays_on_its_side_and_leaves_when_it_falls() {
    let mut units = vec![unit(2, SIDE_ENEMY, KIND_BASE, 8, 0)];
    units.extend((0..12).map(|i| {
        unit(
            i + 10,
            SIDE_PLAYER,
            KIND_TANK,
            5 - i as i32 / 3,
            i as i32 % 3,
        )
    }));
    units.push(unit(90, SIDE_PLAYER, KIND_BASE, 18, 18));
    units.push(unit(91, SIDE_ENEMY, KIND_BASE, 22, 22));
    let mut b = world(40, units, false, |x, y| {
        x >= 3 && y >= 3 && x < 37 && y < 37
    });
    assert!(b.reserve_starting_site(2, 2, 3));
    disarm(&mut b, &[2, 90, 91]);
    let ids: Vec<u32> = (10..22).collect();
    for &id in &ids {
        arm(&mut b, id);
        assert!(b.configure_motion(id, 65));
    }
    b.units[0].hp = 1_000_000;
    assert_eq!(b.order_move(&ids, 25, 1, false), 12);
    for _ in 0..600 {
        b.tick();
        // The long way leads to the far side of the structure as well.
        assert!(ids.iter().all(|&id| at(&b, id).0 < 8 && at(&b, id).1 < 6));
    }
    let places: Vec<_> = ids.iter().map(|&id| at(&b, id)).collect();
    b.units[0].hp = 1;
    let mut left = vec![None; ids.len()];
    let mut fallen = None;
    for step in 0..900 {
        b.tick();
        if fallen.is_none() && b.index_of(2).is_none() {
            fallen = Some(step);
        }
        for (n, &id) in ids.iter().enumerate() {
            if left[n].is_none() && at(&b, id) != places[n] {
                left[n] = Some(step);
            }
        }
    }
    // The first row starts at once, and the last one has not lost its order.
    assert!(left.iter().flatten().min().unwrap() - fallen.unwrap() < 20);
    assert!(ids.iter().all(|&id| at(&b, id).0 > 12));
}

#[test]
fn a_unit_that_was_driven_off_returns_to_the_queue() {
    let mut units = vec![unit(2, SIDE_ENEMY, KIND_BASE, 70, 0)];
    units.extend((0..4).map(|i| {
        unit(
            i + 10,
            SIDE_PLAYER,
            KIND_TANK,
            66 - i as i32 / 3,
            i as i32 % 3,
        )
    }));
    units.push(unit(90, SIDE_PLAYER, KIND_BASE, 18, 18));
    units.push(unit(91, SIDE_ENEMY, KIND_BASE, 22, 22));
    // The structure closes the lane to a wide plain.
    let mut b = world(80, units, false, |x, y| y >= 3 && x < 72);
    assert!(b.reserve_starting_site(2, 2, 3));
    disarm(&mut b, &[2, 90, 91]);
    let ids = [10, 11, 12, 13];
    for id in ids {
        arm(&mut b, id);
    }
    b.units[0].hp = 1_000_000;
    assert_eq!(b.order_move(&ids, 76, 1, false), 4);
    run(&mut b, 100);
    let last = b.index_of(13).unwrap();
    assert!(matches!(b.agents[last].order, Order::Move { .. }));
    assert_eq!(at(&b, 13).0, 68);
    (b.units[last].x, b.units[last].y) = (1, 1);
    b.rebuild_occupancy();
    run(&mut b, 400);
    assert_eq!(at(&b, 13).0, 68);
}

/// The ring with a structure on its short way and tanks 10 and up in rows of
/// three behind each other.
fn queue(count: u32, health: i32) -> (Battle, Vec<u32>) {
    let mut units = vec![unit(2, SIDE_ENEMY, KIND_BASE, 12, 0)];
    units.extend((0..count).map(|i| {
        unit(
            i + 10,
            SIDE_PLAYER,
            KIND_TANK,
            9 - i as i32 / 3,
            i as i32 % 3,
        )
    }));
    units.push(unit(90, SIDE_PLAYER, KIND_BASE, 18, 18));
    units.push(unit(91, SIDE_ENEMY, KIND_BASE, 22, 22));
    let mut b = world(40, units, false, |x, y| {
        x >= 3 && y >= 3 && x < 37 && y < 37
    });
    assert!(b.reserve_starting_site(2, 2, 3));
    disarm(&mut b, &[2, 90, 91]);
    let ids: Vec<u32> = (10..10 + count).collect();
    for &id in &ids {
        arm(&mut b, id);
        assert!(b.configure_motion(id, 65));
    }
    b.units[0].hp = health;
    (b, ids)
}

#[test]
fn a_queue_goes_around_when_the_front_row_does_not_attack() {
    for effect in [0, 1000] {
        let (mut b, ids) = queue(9, 100);
        let (front, rest) = ids.split_at(3);
        for &id in front {
            let mut spec = b.agents[b.index_of(id).unwrap()].spec.unwrap();
            spec.verses = [effect; 11];
            assert!(b.configure(id, spec));
        }
        // Weapons without effect end their order there. Tanks just park.
        let place = if effect == 0 { 25 } else { 11 };
        assert_eq!(b.order_move(front, place, 1, false), 3);
        run(&mut b, 200);
        assert!(
            front
                .iter()
                .all(|&id| at(&b, id).0 == 11 && b.order_idle(id))
        );
        assert_eq!(b.order_move(rest, 25, 1, false), 6);
        run(&mut b, 250);
        // They wait at first, because the row in front may still attack.
        assert!(rest.iter().all(|&id| at(&b, id).0 < 11 && at(&b, id).1 < 3));
        run(&mut b, 3000);
        for &id in rest {
            assert!(
                b.order_idle(id) && at(&b, id).0 > 20,
                "{id} {:?}",
                at(&b, id)
            );
        }
        assert_eq!(hp(&b, 2), 100);
    }
}

#[test]
fn nothing_renews_the_wait_of_an_order() {
    for event in ["none", "structure", "order", "push", "enemy"] {
        let (mut b, ids) = queue(10, 100);
        let (front, rest) = ids.split_at(3);
        let (&enemy, rest) = rest.split_last().unwrap();
        let foe = b.index_of(enemy).unwrap();
        b.assign_side(foe, SIDE_ENEMY);
        disarm(&mut b, &[enemy]);
        // An attack-move fires at an enemy structure in any case.
        b.assign_side(0, SIDE_NEUTRAL);
        let place = |b: &mut Battle, (x, y): (i32, i32)| {
            (b.units[foe].x, b.units[foe].y) = (x, y);
            b.rebuild_occupancy();
        };
        place(&mut b, (30, 30));
        assert_eq!(b.order_move(front, 11, 1, false), 3);
        run(&mut b, 200);
        give(&mut b, rest, (25, 1), event == "enemy");
        for step in 1..1700 {
            b.tick();
            match event {
                "structure" if step % 100 == 0 => {
                    let base = b.index_of(91).unwrap();
                    b.assign_side(base, SIDE_ENEMY);
                }
                "order" if step % 100 == 0 => give(&mut b, rest, (25, 1), false),
                "push" if step % 40 == 0 && step < 600 => {
                    let last = b.index_of(rest[5]).unwrap();
                    if b.units[last].y < 3 {
                        (b.units[last].x, b.units[last].y) = (1, 1);
                        b.rebuild_occupancy();
                    }
                }
                "enemy" => {
                    b.units[foe].hp = 100;
                    match step % 150 {
                        0 => place(&mut b, (8, 4)),
                        20 => place(&mut b, (30, 30)),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for &id in rest {
            assert!(at(&b, id).0 > 20, "{event}: {id} {:?}", at(&b, id));
        }
        assert_eq!(hp(&b, 2), 100);
    }
}

#[test]
fn structures_beside_each_other_share_the_wait_of_an_order() {
    let mut units: Vec<Unit> = (0..3)
        .map(|y| unit(2 + y as u32, SIDE_ENEMY, KIND_BASE, 12, y))
        .collect();
    let ids: Vec<u32> = (10..22).collect();
    units.extend(ids.iter().map(|&id| {
        let n = id as i32 - 10;
        unit(id, SIDE_PLAYER, KIND_TANK, 9 - n / 3, n % 3)
    }));
    units.push(unit(90, SIDE_PLAYER, KIND_BASE, 18, 18));
    units.push(unit(91, SIDE_ENEMY, KIND_BASE, 22, 22));
    let mut b = world(40, units, false, |x, y| {
        x >= 3 && y >= 3 && x < 37 && y < 37
    });
    for id in 2..5 {
        assert!(b.reserve_starting_site(id, 1, 1));
    }
    disarm(&mut b, &[2, 3, 4, 90, 91]);
    for &id in &ids {
        arm(&mut b, id);
        assert!(b.configure_motion(id, 65));
    }
    assert_eq!(b.order_move(&ids, 25, 1, false), 12);
    for step in 0..4500 {
        if step % 400 == 0 {
            // A repair now and then makes up for the damage.
            b.units[..3].iter_mut().for_each(|u| u.hp = 5000);
        }
        b.tick();
    }
    assert_eq!(b.units[2].id, 4);
    assert!(ids.iter().all(|&id| at(&b, id).0 > 20));
}

#[test]
fn a_long_road_to_a_structure_is_no_wait() {
    // The road to the structure first leads away from it. The way without a
    // structure is much longer still.
    let units = vec![
        unit(1, SIDE_PLAYER, KIND_TANK, 28, 5),
        unit(2, SIDE_NEUTRAL, KIND_BASE, 30, 0),
        unit(90, SIDE_PLAYER, KIND_BASE, 18, 18),
        unit(91, SIDE_ENEMY, KIND_BASE, 22, 22),
    ];
    let mut b = world(40, units, false, |x, y| {
        !(y == 0 || x == 2 || y == 5 && x < 29 || y == 39 || x == 39)
    });
    assert!(b.reserve_starting_site(2, 1, 1));
    disarm(&mut b, &[2, 90, 91]);
    arm(&mut b, 1);
    assert!(b.configure_motion(1, 65));
    assert_eq!(b.order_move(&[1], 35, 0, false), 1);
    for _ in 0..1500 {
        b.tick();
        assert!(at(&b, 1).1 <= 5);
        let used = &b.agents[0].way.allowance;
        assert_eq!((used.idle, used.siege), (0, 0));
    }
    assert_eq!(at(&b, 1), (35, 0));
    assert_eq!(hp(&b, 2), 0);
}

#[test]
fn the_wait_of_an_order_is_part_of_the_battle_state() {
    let (mut b, ids) = queue(6, 1_000_000);
    assert_eq!(b.order_move(&ids, 25, 1, false), 6);
    run(&mut b, 300);
    let last = b.index_of(15).unwrap();
    assert!(b.agents[last].way.allowance.siege > 0);
    let stamp = b.save_stamp();
    b.agents[last].way.allowance.siege += 1;
    assert_ne!(b.save_stamp(), stamp);
}

#[test]
fn a_queue_lets_its_front_row_go_back() {
    let (mut b, ids) = queue(12, 1_000_000);
    assert_eq!(b.order_move(&ids, 25, 1, false), 12);
    run(&mut b, 300);
    assert!(hp(&b, 2) < 1_000_000);
    assert_eq!(b.order_move(&ids[..3], 2, 1, false), 3);
    run(&mut b, 4000);
    assert!(ids.iter().all(|&id| b.order_idle(id)));
    assert!(ids[..3].iter().all(|&id| at(&b, id).0 < 5));
    assert!(ids[3..].iter().all(|&id| at(&b, id).0 > 20));
}

#[test]
fn a_queue_without_another_way_attacks_as_soon_as_the_front_is_free() {
    let mut b = world(
        40,
        vec![
            unit(2, SIDE_NEUTRAL, KIND_BASE, 12, 1),
            unit(10, SIDE_PLAYER, KIND_INFANTRY, 8, 1),
            unit(11, SIDE_PLAYER, KIND_TANK, 7, 1),
            unit(90, SIDE_PLAYER, KIND_BASE, 18, 18),
            unit(91, SIDE_ENEMY, KIND_BASE, 22, 22),
        ],
        false,
        |x, y| y != 1 && (x, y) != (10, 2),
    );
    assert!(b.reserve_starting_site(2, 1, 1));
    disarm(&mut b, &[2, 90, 91]);
    for id in [10, 11] {
        arm(&mut b, id);
    }
    let mut spec = b.agents[1].spec.unwrap();
    spec.verses = [0; 11];
    assert!(b.configure(10, spec));
    assert_eq!(b.order_move(&[10, 11], 28, 1, false), 2);
    run(&mut b, 2000);
    assert_eq!((at(&b, 10), at(&b, 11)), ((11, 1), (10, 1)));
    assert!(matches!(b.agents[2].order, Order::Move { .. }));
    assert_eq!(b.order_move(&[10], 10, 2, false), 1);
    run(&mut b, 600);
    assert_eq!(hp(&b, 2), 0);
    assert!(at(&b, 11).0 > 20);
}

#[test]
fn a_unit_that_was_pushed_across_a_bend_comes_back_and_keeps_its_order() {
    // A hairpin. The other road is near the goal in a straight line.
    let mut units = vec![unit(2, SIDE_ENEMY, KIND_BASE, 30, 0)];
    units.extend((0..6).map(|i| {
        unit(
            i + 10,
            SIDE_PLAYER,
            KIND_TANK,
            27 - i as i32 / 3,
            i as i32 % 3,
        )
    }));
    units.push(unit(90, SIDE_PLAYER, KIND_BASE, 1, 36));
    units.push(unit(91, SIDE_ENEMY, KIND_BASE, 36, 36));
    let mut b = world(40, units, false, |x, y| {
        !(y < 3 || x < 3 && y < 10 || (7..10).contains(&y) && x < 34)
    });
    assert!(b.reserve_starting_site(2, 2, 3));
    disarm(&mut b, &[2, 90, 91]);
    let ids: Vec<u32> = (10..16).collect();
    for &id in &ids {
        arm(&mut b, id);
        assert!(b.configure_motion(id, 65));
    }
    b.units[0].hp = 1_000_000;
    assert_eq!(b.order_move(&ids, 37, 1, false), 6);
    run(&mut b, 200);
    let last = b.index_of(15).unwrap();
    let (place, order) = (at(&b, 15), b.agents[last].order);
    (b.units[last].x, b.units[last].y) = (31, 8);
    b.rebuild_occupancy();
    for _ in 0..1200 {
        b.tick();
        assert_eq!(b.agents[last].order, order);
    }
    assert_eq!(at(&b, 15), place);
    b.units[0].hp = 0;
    run(&mut b, 600);
    assert!(at(&b, 15).0 > 33 && at(&b, 15).1 < 3);
}

#[test]
fn deployed_infantry_stays_while_the_rest_of_the_group_moves() {
    let units = vec![
        unit(1, SIDE_PLAYER, KIND_TANK, 2, 8),
        unit(2, SIDE_PLAYER, KIND_TANK, 14, 2),
        unit(3, SIDE_PLAYER, KIND_INFANTRY, 14, 5),
        unit(4, SIDE_PLAYER, KIND_INFANTRY, 16, 5),
    ];
    for attack_move in [false, true] {
        let mut b = sea(units.clone(), |x, _| x < 6);
        for id in [3, 4] {
            arm(&mut b, id);
            let mut spec = b.agents[b.index_of(id).unwrap()].spec.unwrap();
            spec.secondary = Some(WeaponSpec {
                targets: 1,
                range_256: 6 * 256,
                damage: 12,
                rof: 8,
                verses: [1000; 11],
            });
            assert!(b.configure(id, spec));
            assert!(b.configure_stance(id, true));
        }
        assert!(b.toggle_stance(3));
        assert!(b.infantry_holds_ground(3));
        let ids = [1, 2, 3, 4];
        let sent = if attack_move {
            b.order_attack_move(&ids, 12, 9, false)
        } else {
            b.order_move(&ids, 12, 9, false)
        };
        assert_eq!(sent, 3);
        run(&mut b, 100);
        assert_eq!(at(&b, 1).0, 5, "the ship goes to the nearest water");
        assert_eq!(at(&b, 3), (14, 5));
        assert!(b.is_deployed(3));
        for id in [2, 4] {
            let (x, y) = at(&b, id);
            assert!((x - 12).abs() <= 1 && (y - 9).abs() <= 1, "{id} {x} {y}");
        }
        // Without a member that can go, nothing changes.
        assert_eq!(b.order_move(&[3], 12, 9, false), 0);
        assert!(b.is_deployed(3));
    }
}

#[test]
fn computer_units_do_not_break_through_a_structure() {
    for owner in [SIDE_PLAYER, SIDE_NEUTRAL] {
        let mut b = ring(KIND_TANK, SIDE_ENEMY, owner);
        b.ai_move(&[1], 16, 1);
        for _ in 0..200 {
            b.tick();
            assert_ne!(b.agents[0].order, Order::Attack { target: 2 });
        }
        assert_eq!(hp(&b, 2), 100);
    }
}

#[test]
fn a_passenger_walks_around_and_boards() {
    for owner in [SIDE_ENEMY, SIDE_NEUTRAL] {
        let mut b = ring(KIND_INFANTRY, SIDE_PLAYER, owner);
        // An earlier move to the same cell does not count for the boarding.
        assert_eq!(b.order_move(&[1], 16, 1, false), 1);
        assert!(b.board(&[(1, 1)], 3, 5, 2));
        run(&mut b, 900);
        assert_eq!(b.index_of(1), None);
        assert_eq!(hp(&b, 2), 100);
    }
}

#[test]
fn an_occupant_walks_around_and_enters_the_building() {
    for owner in [SIDE_ENEMY, SIDE_NEUTRAL] {
        let mut house = unit(3, SIDE_NEUTRAL, KIND_BASE, 16, 1);
        house.hp = 800;
        let mut b = ring_to(house, KIND_INFANTRY, SIDE_PLAYER, owner);
        assert!(b.configure_quarters(
            3,
            Quarters {
                capacity: 5,
                can_fire: true,
                red_percent: 25,
                ..Quarters::default()
            }
        ));
        assert!(b.configure_quarters(
            1,
            Quarters {
                occupier: true,
                weapon: Some(WeaponSpec {
                    targets: 1,
                    range_256: 1280,
                    damage: 5,
                    rof: 8,
                    verses: [1000; 11],
                }),
                ..Quarters::default()
            }
        ));
        assert_eq!(b.order_move(&[1], 15, 1, false), 1);
        assert!(b.garrison(&[1], 3));
        run(&mut b, 900);
        assert_eq!(b.index_of(1), None);
        assert_eq!(hp(&b, 2), 100);
    }
}

fn long_gun(b: &mut Battle, id: u32) {
    assert!(b.configure(
        id,
        UnitSpec {
            max_hp: 100,
            range_256: 10 * 256,
            damage: 12,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            targets: 1,
            secondary: None,
        }
    ));
    let gun = Ballistics {
        speed_256: 256,
        edge_1000: 1000,
        burst: 1,
        style: 1,
        minimum_256: 5 * 256,
        ..Ballistics::default()
    };
    assert!(b.configure_ballistics(id, gun, Ballistics::default()));
}

#[test]
fn a_gun_with_a_minimum_range_backs_off_and_destroys_the_structure() {
    let mut b = ring(KIND_TANK, SIDE_PLAYER, SIDE_ENEMY);
    long_gun(&mut b, 1);
    assert!(b.configure_motion(1, 65));
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    let mut contact = false;
    let mut west = i32::MAX;
    for _ in 0..3000 {
        b.tick();
        contact |= at(&b, 1).0 == 7;
        if contact && hp(&b, 2) > 0 {
            west = west.min(at(&b, 1).0);
        }
    }
    assert!(contact && west < 5, "{west}");
    assert_eq!(hp(&b, 2), 0);
    assert_ne!(at(&b, 1).0, 7);
    assert_eq!(b.agents[0].order, Order::Idle);
}

#[test]
fn a_weapon_that_cannot_back_off_goes_the_long_way() {
    let mut b = ring(KIND_TANK, SIDE_PLAYER, SIDE_ENEMY);
    long_gun(&mut b, 1);
    assert_eq!(b.order_move(&[1], 15, 1, false), 1);
    run(&mut b, 1500);
    assert_eq!(at(&b, 1), (15, 1));
    assert_eq!(hp(&b, 2), 100);
}

#[test]
fn a_weapon_without_effect_ends_the_order_in_front_of_the_structure() {
    let mut b = ring(KIND_INFANTRY, SIDE_PLAYER, SIDE_ENEMY);
    let mut spec = b.agents[0].spec.unwrap();
    spec.verses = [0; 11];
    assert!(b.configure(1, spec));
    assert_eq!(b.order_move(&[1], 16, 1, false), 1);
    run(&mut b, 200);
    assert_eq!(at(&b, 1).0, 7);
    assert_eq!(b.agents[0].order, Order::Idle);
    assert_eq!(hp(&b, 2), 100);
}

/// Cost of the best way in open cells. A cell of a structure in `cross` costs
/// twenty, other structures are walls.
fn way_cost(b: &Battle, from: (i32, i32), to: (i32, i32), cross: impl Fn(u32) -> bool) -> u32 {
    way_past(b, from, to, cross, &[])
}

/// The same with some units as walls.
fn way_past(
    b: &Battle,
    from: (i32, i32),
    to: (i32, i32),
    cross: impl Fn(u32) -> bool,
    walls: &[Unit],
) -> u32 {
    let grid = b.terrain_grid().unwrap();
    let land = |(x, y): (i32, i32)| grid.get(x, y).unwrap().land;
    let w = b.width;
    let index = |(x, y): (i32, i32)| (y * w + x) as usize;
    let mut price = vec![1u32; (w * w) as usize];
    for (cell, price) in price.iter_mut().enumerate() {
        if grid.cells()[cell].land != land(from) {
            *price = 0;
        }
    }
    for u in b.units.iter().filter(|u| u.kind == KIND_BASE && u.hp > 0) {
        let size = b.structure_size(u.id).unwrap_or((1, 1));
        for y in u.y..u.y + size.1 {
            for x in u.x..u.x + size.0 {
                price[index((x, y))] = if cross(u.id) { 20 } else { 0 };
            }
        }
    }
    for u in walls {
        price[index((u.x, u.y))] = 0;
    }
    let mut best = vec![u32::MAX; price.len()];
    let mut queue = alloc::collections::BTreeSet::from([(0, from)]);
    best[index(from)] = 0;
    while let Some((cost, (x, y))) = queue.pop_first() {
        if (x, y) == to {
            return cost;
        }
        for (nx, ny) in (x - 1..=x + 1).flat_map(|nx| (y - 1..=y + 1).map(move |ny| (nx, ny))) {
            if nx < 0 || ny < 0 || nx >= w || ny >= w || price[index((nx, ny))] == 0 {
                continue;
            }
            let next = cost + price[index((nx, ny))];
            if next < best[index((nx, ny))] {
                best[index((nx, ny))] = next;
                queue.insert((next, (nx, ny)));
            }
        }
    }
    u32::MAX
}

/// Rooms of land or sea with narrow openings. Structures stand in some of them.
fn maze(seed: u32, sea: bool) -> (Battle, Vec<u32>, ScenarioRng) {
    const SIDE: i32 = 36;
    let mut rng = ScenarioRng::new(seed);
    let mut walls = vec![false; (SIDE * SIDE) as usize];
    let mut units = Vec::new();
    for wall in [9, 18, 27] {
        for along in 0..SIDE {
            walls[(wall * SIDE + along) as usize] = true;
            walls[(along * SIDE + wall) as usize] = true;
        }
    }
    for wall in [9, 18, 27] {
        for room in 0..4 {
            for upright in [false, true] {
                let width = rng.range(0..=4) as i32;
                let first = room * 9 + rng.range(1..=4) as i32;
                let cell = |at: i32| if upright { (wall, at) } else { (at, wall) };
                for at in first..first + width {
                    let (x, y) = cell(at);
                    walls[(y * SIDE + x) as usize] = false;
                }
                if width > 0 && rng.range(0..=2) != 0 {
                    let (x, y) = cell(first);
                    let owner = [SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER][rng.range(0..=2) as usize];
                    units.push(unit(100 + units.len() as u32, owner, KIND_BASE, x, y));
                }
            }
        }
    }
    let structures: Vec<u32> = units.iter().map(|u| u.id).collect();
    let mut ids = Vec::new();
    for n in 0..24 {
        let (x, y) = (rng.range(0..=35) as i32, rng.range(0..=35) as i32);
        let taken = walls[(y * SIDE + x) as usize]
            || units.iter().any(|u| {
                (u.x, u.y) == (x, y)
                    || (u.kind == KIND_BASE
                        && (0..2).contains(&(x - u.x))
                        && (0..2).contains(&(y - u.y)))
            });
        if !taken {
            let kind = if n % 3 == 0 && !sea {
                KIND_INFANTRY
            } else {
                KIND_TANK
            };
            units.push(unit(n + 1, SIDE_PLAYER, kind, x, y));
            ids.push(n + 1);
        }
    }
    units.sort_unstable_by_key(|u| u.id);
    let mut b = world(SIDE, units, true, |x, y| {
        walls[(y * SIDE + x) as usize] != sea
    });
    for &id in &structures {
        b.reserve_starting_site(id, 2, 2);
    }
    disarm(&mut b, &structures);
    equip(&mut b, &ids);
    (b, ids, rng)
}

fn hostile(b: &Battle, id: u32) -> bool {
    b.units[b.index_of(id).unwrap()].side != SIDE_PLAYER
}

/// Guns, long guns with a minimum range, and weapons without effect.
fn equip(b: &mut Battle, ids: &[u32]) {
    for &id in ids {
        match id % 6 {
            4 => long_gun(b, id),
            _ => arm(b, id),
        }
        if id % 7 == 3 {
            let mut spec = b.agents[b.index_of(id).unwrap()].spec.unwrap();
            spec.verses = [0; 11];
            assert!(b.configure(id, spec));
        }
        if b.units[b.index_of(id).unwrap()].kind == KIND_TANK {
            assert!(b.configure_motion(id, 65));
        }
    }
}

/// Four streets each way, one to three cells wide. Structures close some of
/// them, but never the outer ring, so there is always an open way. The units
/// start in close groups.
fn city(seed: u32) -> (Battle, Vec<u32>, ScenarioRng) {
    const SIDE: i32 = 40;
    let mut rng = ScenarioRng::new(seed);
    let streets = |rng: &mut ScenarioRng| [1, 13, 25, 36].map(|at| (at, rng.range(1..=3) as i32));
    let (columns, rows) = (streets(&mut rng), streets(&mut rng));
    let on = |at: i32, streets: &[(i32, i32); 4]| {
        (streets.iter()).any(|&(first, width)| (first..first + width).contains(&at))
    };
    let mut units = Vec::new();
    let mut sizes = Vec::new();
    for (upright, (first, width)) in [columns[1], columns[2]]
        .map(|street| (true, street))
        .into_iter()
        .chain([rows[1], rows[2]].map(|street| (false, street)))
    {
        for block in 0..3 {
            if rng.range(0..=2) == 0 {
                continue;
            }
            let along = 1 + block * 12 + rng.range(5..=8) as i32;
            let owner =
                [SIDE_ENEMY, SIDE_NEUTRAL, SIDE_NEUTRAL, SIDE_PLAYER][rng.range(0..=3) as usize];
            let (x, y) = if upright {
                (first, along)
            } else {
                (along, first)
            };
            sizes.push(if upright { (width, 1) } else { (1, width) });
            units.push(unit(100 + units.len() as u32, owner, KIND_BASE, x, y));
        }
    }
    let structures: Vec<u32> = units.iter().map(|u| u.id).collect();
    let mut taken: Vec<(i32, i32)> = Vec::new();
    for (u, &(w, h)) in units.iter().zip(&sizes) {
        taken.extend((0..h).flat_map(|dy| (0..w).map(move |dx| (u.x + dx, u.y + dy))));
    }
    let mut ids = Vec::new();
    for group in 0..4 {
        let (column, row) = (rng.range(0..=3) as usize, rng.range(0..=3) as usize);
        let (x, y) = (columns[column].0, rows[row].0);
        let mut cells = (0..49).map(|n| (x + n % 7 - 3, y + n / 7 - 3));
        for n in 1..=6 {
            let free = cells.by_ref().find(|&(x, y)| {
                (0..SIDE).contains(&x)
                    && (0..SIDE).contains(&y)
                    && (on(x, &columns) || on(y, &rows))
                    && !taken.contains(&(x, y))
            });
            if let Some((x, y)) = free {
                let id = group * 6 + n;
                let kind = if id % 4 == 0 {
                    KIND_INFANTRY
                } else {
                    KIND_TANK
                };
                units.push(unit(id, SIDE_PLAYER, kind, x, y));
                ids.push(id);
                taken.push((x, y));
            }
        }
    }
    units.sort_unstable_by_key(|u| u.id);
    let mut b = world(SIDE, units, true, |x, y| !on(x, &columns) && !on(y, &rows));
    for (&id, &(w, h)) in structures.iter().zip(&sizes) {
        assert!(b.reserve_starting_site(id, w, h));
    }
    disarm(&mut b, &structures);
    equip(&mut b, &ids);
    (b, ids, rng)
}

/// Whether other units close every way of a unit that has an order.
fn waits_for_traffic(b: &Battle, id: u32) -> bool {
    let agent = &b.agents[b.index_of(id).unwrap()];
    let (x, y) = match (agent.order, agent.maneuver) {
        (Order::Move { x, y }, _) | (_, Maneuver::Breach { x, y, .. }) => (x, y),
        _ => return false,
    };
    let mut walls = b.units.clone();
    walls.retain(|u| u.kind != KIND_BASE && u.id != id);
    way_past(b, at(b, id), (x, y), |_| false, &walls) == u32::MAX
}

/// What came of five rounds of orders.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// Cost of the best way with and without the attacked structure.
    attacks: Vec<(u32, u32)>,
    /// Units with an order that stand still without a reason, and their place.
    stuck: BTreeMap<u32, (i32, i32)>,
    /// Longest time that a tank has stood still in a queue for one order before
    /// it looked for a way around.
    waited: u32,
    stamp: u64,
}

/// Events that have nothing to do with the way of a unit or do not open it.
/// Structures change, are repaired, an enemy comes into range and leaves, and
/// the player repeats orders.
struct Trouble {
    enemy: Option<u32>,
    orders: Vec<(Vec<u32>, (i32, i32), bool)>,
    rng: ScenarioRng,
}

impl Trouble {
    fn new(b: &mut Battle, parked: &[u32]) -> Self {
        // A parked unit changes sides.
        let enemy = parked.first().copied();
        if let Some(id) = enemy {
            b.assign_side(b.index_of(id).unwrap(), SIDE_ENEMY);
            disarm(b, &[id]);
        }
        Self {
            enemy,
            orders: Vec::new(),
            rng: ScenarioRng::new(1),
        }
    }

    fn step(&mut self, b: &mut Battle, walls: &[(i32, i32)]) {
        let bases: Vec<usize> = (0..b.units.len())
            .filter(|&i| b.units[i].kind == KIND_BASE)
            .collect();
        if b.tick.is_multiple_of(140) && !bases.is_empty() {
            let i = bases[self.rng.range(0..=bases.len() as u32 - 1) as usize];
            b.assign_side(i, b.units[i].side);
        }
        if b.tick.is_multiple_of(230) {
            for &i in &bases {
                b.units[i].hp = 100;
            }
        }
        if let Some(i) = self.enemy.and_then(|id| b.index_of(id)) {
            b.units[i].hp = 100;
            let place = match b.tick % 150 {
                0 => {
                    let near = b.units[self.rng.range(0..=b.units.len() as u32 - 1) as usize];
                    walls
                        .iter()
                        .copied()
                        .min_by_key(|&(x, y)| ((x - near.x).pow(2) + (y - near.y).pow(2), y, x))
                }
                20 => walls.first().copied(),
                _ => None,
            };
            if let Some(place) = place {
                (b.units[i].x, b.units[i].y) = place;
                b.rebuild_occupancy();
            }
        }
        if b.tick.is_multiple_of(170) {
            for (group, goal, attack) in &self.orders {
                give(b, group, *goal, *attack);
            }
        }
    }
}

fn give(b: &mut Battle, group: &[u32], (x, y): (i32, i32), attack: bool) {
    if attack {
        b.order_attack_move(group, x, y, false);
    } else {
        b.order_move(group, x, y, false);
    }
}

fn play((mut b, ids, mut rng): (Battle, Vec<u32>, ScenarioRng), trouble: bool) -> Outcome {
    let mut attacks = Vec::new();
    let mut attacked = Vec::new();
    // Every fifth unit gets one order only and is parked afterwards.
    let (parked, active): (Vec<u32>, Vec<u32>) = ids.iter().partition(|&&id| id % 5 == 0);
    b.order_move(&parked, 14, 14, false);
    let mut trouble = trouble.then(|| Trouble::new(&mut b, &parked));
    let walls: Vec<(i32, i32)> = (0..b.width * b.height)
        .map(|cell| (cell % b.width, cell / b.width))
        .filter(|&(x, y)| {
            let ships = b.agents.iter().any(|a| a.mobility == MOBILITY_WATER);
            b.cell_is_water(x, y) != ships
        })
        .collect();
    let mut standing: BTreeMap<u32, (Option<(i32, i32)>, u32)> = BTreeMap::new();
    let mut waited = 0;
    for round in 0..5 {
        if let Some(trouble) = &mut trouble {
            trouble.orders.clear();
        }
        for group in active.chunks(5) {
            let goal = (rng.range(0..=35) as i32, rng.range(0..=35) as i32);
            let (group, attack) = match rng.range(0..=5) {
                0 | 1 => (group, true),
                2 => (&group[..group.len().min(2)], false),
                _ => (group, false),
            };
            give(&mut b, group, goal, attack);
            if let Some(trouble) = &mut trouble {
                trouble.orders.push((group.to_vec(), goal, attack));
            }
        }
        // Orders also change while units queue or attack.
        for _ in 0..if round == 4 {
            4000
        } else {
            rng.range(60..=400)
        } {
            if let Some(trouble) = &mut trouble {
                trouble.step(&mut b, &walls);
            }
            let before: BTreeMap<u32, (Maneuver, [i32; 3])> = (b.units.iter().enumerate())
                .map(|(i, u)| (u.id, (b.agents[i].maneuver, b.surface_position_at(i).0)))
                .collect();
            b.tick();
            for i in 0..b.units.len() {
                let (u, agent) = (b.units[i], &b.agents[i]);
                let (maneuver, place) = before[&u.id];
                let way = &agent.way;
                let (ordered, steps) = standing.entry(u.id).or_default();
                if *ordered != way.allowance.ordered {
                    (*ordered, *steps) = (way.allowance.ordered, 0);
                }
                if way.obstacle.is_some()
                    && way.allowance.around.is_none()
                    && place == b.surface_position_at(i).0
                    && u.kind == KIND_TANK
                    && matches!(agent.order, Order::Move { .. })
                {
                    *steps += 1;
                    waited = waited.max(*steps);
                }
                let Maneuver::Breach { target, x, y, .. } = agent.maneuver else {
                    continue;
                };
                if maneuver == agent.maneuver {
                    continue;
                }
                attacked.push(target);
                if b.index_of(target).is_none() {
                    continue;
                }
                attacks.push((
                    way_cost(&b, (u.x, u.y), (x, y), |id| hostile(&b, id)),
                    way_cost(&b, (u.x, u.y), (x, y), |id| hostile(&b, id) && id != target),
                ));
            }
        }
    }
    // An attack-move also fires at enemies on its way, but not at these.
    let mut neutral = b.units.iter().filter(|u| u.side == SIDE_NEUTRAL);
    assert!(neutral.all(|u| u.hp == 100 || attacked.contains(&u.id)));
    // A unit may wait for others that stand on its best way. Two vehicles
    // that meet in a gap can also make room for each other again and again.
    let mut stuck: BTreeMap<u32, (i32, i32)> = (active.iter().copied())
        .filter(|&id| b.index_of(id).is_some())
        .map(|id| (id, at(&b, id)))
        .collect();
    for _ in 0..100 {
        b.tick();
        stuck.retain(|&id, place| at(&b, id) == *place);
    }
    stuck.retain(|&id, _| !b.order_idle(id) && !waits_for_traffic(&b, id));
    Outcome {
        attacks,
        stuck,
        waited,
        stamp: b.save_stamp(),
    }
}

#[test]
fn units_attack_only_structures_that_close_their_best_way_and_none_is_stuck() {
    // Queues form in these cities, some of them behind units that cannot
    // attack or that stay there.
    let cities = [54, 178, 387];
    let mut attacks = 0;
    for n in 0..6 {
        let start = || match cities.get(n) {
            Some(&seed) => city(seed),
            None => maze(n as u32, n % 3 == 2),
        };
        let trouble = n % 2 == 0;
        let result = play(start(), trouble);
        assert!((result.attacks.iter()).all(|(through, around)| through <= around));
        assert!(result.stuck.is_empty(), "{n} {result:?}");
        // Both allowances, the turn of the unit twice, and one pause.
        assert!(result.waited <= 300 + 1500 + 2 * 105 + 15, "{n} {result:?}");
        attacks += result.attacks.len();
        if n == 3 {
            assert_eq!(play(start(), trouble), result);
        }
    }
    assert!(attacks > 5);
}

#[test]
fn ground_hunt_reacquires_in_its_region_but_an_order_can_cross_the_shore() {
    for kind in [KIND_INFANTRY, KIND_TANK] {
        let mut b = sea(
            vec![
                unit(1, SIDE_PLAYER, kind, 6, 10),
                unit(2, SIDE_ENEMY, KIND_BASE, 8, 10),
                unit(3, SIDE_ENEMY, KIND_BASE, 2, 3),
            ],
            |x, _| x >= 8,
        );
        arm(&mut b, 1);
        assert_eq!(b.hunt_nearest_foe(0), Some(3));
        b.units[2].hp = 0;
        assert_eq!(b.hunt_nearest_foe(0), None);
        assert_eq!(b.order_attack(&[1], 2, false), 1);
        run(&mut b, 15);
        assert!(b.units.iter().any(|u| u.id == 2 && u.hp < 100));
    }
}

#[test]
fn hunt_uses_connectivity_instead_of_classifying_the_target_by_type() {
    let mut b = sea(
        vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 6, 10),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 9, 10),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 2, 3),
        ],
        |x, _| x == 8,
    );
    arm(&mut b, 1);
    assert_eq!(b.hunt_nearest_foe(0), Some(3));
    b.units[1].x = 7;
    assert_eq!(b.hunt_nearest_foe(0), Some(2));
}

#[test]
fn a_failed_hunt_search_keeps_its_mission_until_reassigned() {
    let mut b = sea(
        vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 6, 10),
            unit(2, SIDE_PLAYER, KIND_BASE, 8, 10),
        ],
        |x, _| x >= 8,
    );
    arm(&mut b, 1);
    b.scenario_hunt(&[1]);
    run(&mut b, 60);
    assert!(b.agents[0].hunting);
    assert_eq!(b.units[1].hp, 100);
    b.agents[0].hunting = false;
    assert_eq!(b.passive_target(0), Some(2));
}

#[test]
fn quarry_skips_an_unreachable_foundation_but_a_named_order_may_fire() {
    let mut b = sea(
        vec![
            unit(1, SIDE_ENEMY, KIND_TANK, 6, 10),
            unit(2, SIDE_PLAYER, KIND_BASE, 8, 10),
            unit(3, SIDE_PLAYER, KIND_BASE, 2, 3),
        ],
        |x, _| x >= 8,
    );
    arm(&mut b, 1);
    let search = |b: &mut Battle| b.script_quarry_target(SIDE_ENEMY, &[1], &[], |_, _, _| true);
    assert_eq!(search(&mut b), Some(3));
    b.units[2].hp = 0;
    assert_eq!(search(&mut b), None);
    assert!(b.script_can_attack(SIDE_ENEMY, &[1], 2));
    b.units[1].x = 7;
    assert_eq!(search(&mut b), Some(2));
}

fn blocked_attack(obstacle: u8, objective: u8) -> Battle {
    let mut b = sea(
        vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            unit(2, obstacle, KIND_BASE, 8, 0),
            unit(3, objective, KIND_BASE, 18, 0),
        ],
        |_, y| y >= 3,
    );
    assert!(b.reserve_starting_site(2, 2, 3));
    assert!(b.reserve_starting_site(3, 2, 3));
    disarm(&mut b, &[2, 3]);
    arm(&mut b, 1);
    b
}

#[test]
fn ground_attack_clears_a_hostile_blocker_and_resumes_its_original_target() {
    for forced in [false, true] {
        let mut b = blocked_attack(SIDE_ENEMY, if forced { SIDE_NEUTRAL } else { SIDE_ENEMY });
        let count = if forced {
            b.order_force_attack(&[1], 3, false)
        } else {
            b.order_attack(&[1], 3, false)
        };
        assert_eq!(count, 1);
        run(&mut b, 40);
        assert!(hp(&b, 2) < 100);
        assert_eq!(hp(&b, 3), 100);
        run(&mut b, 220);
        assert!(at(&b, 1).0 > 9);
        assert!(hp(&b, 3) < 100);
    }
}

#[test]
fn a_forced_order_does_not_authorize_attacking_allied_obstacles_or_survive_stop() {
    let mut b = blocked_attack(SIDE_PLAYER, SIDE_NEUTRAL);
    assert_eq!(b.order_force_attack(&[1], 3, false), 1);
    run(&mut b, 120);
    assert_eq!(hp(&b, 2), 100);
    assert_eq!(hp(&b, 3), 100);
    let mut b = blocked_attack(SIDE_ENEMY, SIDE_NEUTRAL);
    assert_eq!(b.order_force_attack(&[1], 3, false), 1);
    run(&mut b, 40);
    assert!(b.breaches(0));
    assert_eq!(b.order_stop(&[1]), 1);
    run(&mut b, 220);
    assert!(at(&b, 1).0 < 8);
    assert_eq!(hp(&b, 3), 100);
}

#[test]
fn bombardment_retains_the_clicked_cell_after_clearing_a_path() {
    let mut b = blocked_attack(SIDE_ENEMY, SIDE_NEUTRAL);
    assert!(b.order_ground_one(1, 16, 1));
    let player_stamp = b.sync_stamp();
    run(&mut b, 240);
    assert_eq!(hp(&b, 2), 0);
    assert!(at(&b, 1).0 > 9);
    assert!(matches!(
        b.agents[0].order,
        Order::AttackGround {
            x: 16,
            y: 1,
            scenery: false
        }
    ));
    let mut script = blocked_attack(SIDE_ENEMY, SIDE_NEUTRAL);
    assert!(script.script_attack_ground(SIDE_PLAYER, &[1], 16, 1));
    assert_ne!(player_stamp, script.sync_stamp());
    run(&mut script, 120);
    assert_eq!(hp(&script, 2), 100);
}
