//! The host asks where an order leads before it issues the order, which asks
//! again. A stored answer has to equal the answer of a battle that has never
//! been asked, for every movement class and after every change.
use super::super::GoalSearch;
use super::*;
use crate::battle::MOBILITY_AMPHIBIOUS;

type Cell = (i32, i32);

const SEA: Cell = (2, 10);
const LAND: Cell = (9, 8);
const STRAIT: Cell = (14, 3);
const HILL: Cell = (21, 12);
const GOALS: [Cell; 4] = [SEA, LAND, STRAIT, HILL];
const ALL: [u32; 6] = [1, 2, 3, 4, 5, 6];

/// From west to east: a sea, low land, a strait and a high plain. No way
/// leads from one to another.
fn shores() -> Battle {
    let units = vec![
        unit(1, SIDE_PLAYER, KIND_TANK, 2, 8),
        unit(2, SIDE_PLAYER, KIND_TANK, 3, 14),
        unit(3, SIDE_PLAYER, KIND_TANK, 13, 8),
        unit(4, SIDE_PLAYER, KIND_TANK, 8, 4),
        unit(5, SIDE_PLAYER, KIND_INFANTRY, 9, 12),
        unit(6, SIDE_PLAYER, KIND_TANK, 20, 8),
    ];
    let mut b = sea(units, |x, _| x < 6 || (12..18).contains(&x));
    for y in 0..W {
        for x in 18..W {
            b.terrain_grid_mut().unwrap().get_mut(x, y).unwrap().z = 4;
        }
    }
    b
}

/// The cell that each unit is sent to if one search serves the whole group.
fn goals(b: &mut Battle, goal: Cell) -> Vec<Option<Cell>> {
    let mut search = GoalSearch::default();
    (0..b.units.len())
        .map(|ui| b.reachable_goal(ui, goal, &mut search, true))
        .collect()
}

/// The same with a new search for each unit.
fn goals_apart(b: &mut Battle, goal: Cell) -> Vec<Option<Cell>> {
    (0..b.units.len())
        .map(|ui| b.reachable_goal(ui, goal, &mut GoalSearch::default(), true))
        .collect()
}

fn columns(goals: &[Option<Cell>]) -> Vec<Option<i32>> {
    goals.iter().map(|goal| goal.map(|(x, _)| x)).collect()
}

fn orders(b: &Battle) -> Vec<(u32, Order)> {
    b.units
        .iter()
        .zip(&b.agents)
        .map(|(u, a)| (u.id, a.order))
        .collect()
}

fn place(b: &mut Battle, id: u32, (x, y): Cell) {
    let ui = b.index_of(id).unwrap();
    (b.units[ui].x, b.units[ui].y) = (x, y);
    b.rebuild_occupancy();
}

#[test]
fn repeated_prechecks_agree_with_a_fresh_battle() {
    let mut b = shores();
    let (stamp, idle) = (b.save_stamp(), orders(&b));
    for round in 0..3 {
        for (goal, expected) in [
            (SEA, [Some(2), Some(2), Some(12), Some(6), Some(6), None]),
            (LAND, [Some(5), Some(5), Some(12), Some(9), Some(9), None]),
            (
                STRAIT,
                [Some(5), Some(5), Some(14), Some(11), Some(11), None],
            ),
            (HILL, [None, None, None, None, None, Some(21)]),
        ] {
            let able: Vec<u32> = (ALL.into_iter().zip(expected))
                .filter_map(|(id, column)| column.map(|_| id))
                .collect();
            for _ in 0..2 {
                assert_eq!(b.units_with_a_way(&ALL, goal), able, "{round} {goal:?}");
            }
            let found = goals(&mut b, goal);
            assert_eq!(columns(&found), expected, "{round} {goal:?}");
            assert_eq!(found, goals(&mut shores(), goal), "{round} {goal:?}");
            assert_eq!(found, goals_apart(&mut shores(), goal), "{round} {goal:?}");
        }
    }
    // A question is no order.
    assert_eq!(b.save_stamp(), stamp);
    assert_eq!(orders(&b), idle);
}

#[test]
fn a_precheck_answers_for_the_selection_at_hand() {
    let mut b = shores();
    for _ in 0..2 {
        assert_eq!(b.units_with_a_way(&ALL, LAND), [1, 2, 3, 4, 5]);
        // Order and repetitions of the selection stay as they are.
        assert_eq!(b.units_with_a_way(&[6, 4, 1, 4], LAND), [4, 1, 4]);
        assert!(b.units_with_a_way(&[6], LAND).is_empty());
        assert_eq!(b.units_with_a_way(&[6], HILL), [6]);
        assert!(b.units_with_a_way(&[3, 1], HILL).is_empty());
    }
}

#[test]
fn repeated_orders_give_the_goals_of_a_first_order() {
    let mut b = shores();
    for (n, goal) in [LAND, LAND, HILL, SEA, SEA, STRAIT, LAND, HILL, STRAIT]
        .into_iter()
        .enumerate()
    {
        let able = b.units_with_a_way(&ALL, goal);
        let before = orders(&b);
        let mut fresh = shores();
        let count = able.len() as u32;
        assert_eq!(b.order_move(&ALL, goal.0, goal.1, false), count);
        assert_eq!(fresh.order_move(&ALL, goal.0, goal.1, false), count);
        let expected: Vec<_> = (before.into_iter().zip(orders(&fresh)))
            .map(|(old, new)| if able.contains(&new.0) { new } else { old })
            .collect();
        // A unit without a way keeps its earlier order.
        assert_eq!(orders(&b), expected, "{n} {goal:?}");
    }
}

#[test]
fn a_new_order_redirects_a_mixed_group_on_its_way() {
    let mut b = shores();
    for (goal, steps) in [(LAND, 10), (STRAIT, 10), (HILL, 5), (SEA, 300)] {
        b.units_with_a_way(&ALL, goal);
        assert!(b.order_move(&ALL, goal.0, goal.1, false) > 0);
        run(&mut b, steps);
    }
    for id in [1, 2] {
        let (x, y) = at(&b, id);
        assert!((x - SEA.0).abs() <= 1 && (y - SEA.1).abs() <= 1, "{x} {y}");
    }
    assert_eq!(at(&b, 3).0, 12);
    for id in [4, 5] {
        assert!((6..=7).contains(&at(&b, id).0), "{id} {:?}", at(&b, id));
    }
    // The only unit on the plain has followed the order to go there.
    assert!(at(&b, 6).0 >= 18);
    assert!(ALL.iter().all(|&id| b.order_idle(id)));
}

#[test]
fn prechecks_do_not_change_the_course_of_a_battle() {
    let (mut asked, mut plain) = (shores(), shores());
    for step in 0..120 {
        for goal in GOALS {
            asked.units_with_a_way(&ALL, goal);
            asked.units_with_a_way(&ALL, goal);
        }
        let order = match step {
            0 | 5 => Some(LAND),
            15 => Some(SEA),
            40 => Some(HILL),
            55 => Some(STRAIT),
            _ => None,
        };
        if let Some((x, y)) = order {
            assert_eq!(
                asked.order_move(&ALL, x, y, false),
                plain.order_move(&ALL, x, y, false)
            );
        }
        asked.tick();
        plain.tick();
        assert_eq!(asked.sync_stamp(), plain.sync_stamp(), "{step}");
    }
}

#[test]
fn the_nearest_cell_follows_the_current_step() {
    let mut b = shores();
    let mut seen = Vec::new();
    for steps in 0..10 {
        let mut fresh = shores();
        run(&mut fresh, steps);
        let found = goals(&mut b, LAND);
        assert_eq!(found, goals(&mut b, LAND));
        assert_eq!(found, goals(&mut fresh, LAND), "{steps}");
        if !seen.contains(&found[2]) {
            seen.push(found[2]);
        }
        b.tick();
    }
    // Equal cells take turns, so an answer does not outlive its step.
    assert!(seen.len() > 1);
}

#[test]
fn a_cell_that_was_taken_after_the_precheck_is_no_goal() {
    let mut b = shores();
    assert_eq!(b.units_with_a_way(&[3], LAND), [3]);
    let first = goals(&mut b, LAND)[2].unwrap();
    place(&mut b, 1, first);
    let mut fresh = shores();
    place(&mut fresh, 1, first);

    assert_eq!(b.units_with_a_way(&[3], LAND), [3]);
    let found = goals(&mut b, LAND);
    assert_eq!(found, goals(&mut fresh, LAND));
    let (x, y) = found[2].unwrap();
    assert_ne!((x, y), first);
    assert_eq!(x, 12);
    // The other ship has changed its waters and gets the answer for these.
    assert_eq!(found[0], found[2]);
    assert_eq!(b.order_move(&[3], LAND.0, LAND.1, false), 1);
    assert_eq!(b.agents[2].order, Order::Move { x, y });

    // The cell is free again.
    place(&mut b, 1, (2, 8));
    assert_eq!(goals(&mut b, LAND), goals(&mut shores(), LAND));
}

#[test]
fn a_change_of_the_movement_class_changes_the_answer() {
    let mut b = shores();
    let before = goals(&mut b, SEA);
    assert_eq!(before[3].unwrap().0, 6);
    assert!(b.set_mobility(4, MOBILITY_AMPHIBIOUS));
    for _ in 0..2 {
        let found = goals(&mut b, SEA);
        assert_eq!(found[3], Some(SEA));
        // The walker beside it stays on land.
        assert_eq!(found[4], before[4]);
    }
    assert!(b.set_mobility(4, 0));
    assert_eq!(goals(&mut b, SEA), before);
}

/// Open or close a canal from the sea to the strait.
fn canal(b: &mut Battle, open: bool) {
    const ROW: i32 = 20;
    for x in 6..12 {
        b.water[(ROW * W + x) as usize] = open;
        b.terrain_grid_mut().unwrap().get_mut(x, ROW).unwrap().land = if open {
            LandKind::Water
        } else {
            LandKind::Clear
        };
    }
}

#[test]
fn a_canal_joins_and_parts_two_seas_after_the_precheck() {
    let mut b = shores();
    for open in [false, true, false, true] {
        let mut fresh = shores();
        if open {
            canal(&mut fresh, true);
        }
        // The first round closes a canal that is not there.
        canal(&mut b, open);
        for goal in GOALS {
            assert_eq!(
                b.units_with_a_way(&ALL, goal),
                fresh.units_with_a_way(&ALL, goal)
            );
            assert_eq!(goals(&mut b, goal), goals(&mut fresh, goal), "{open}");
        }
        let (west, east) = (goals(&mut b, STRAIT)[0], goals(&mut b, SEA)[2]);
        if open {
            assert_eq!((west, east), (Some(STRAIT), Some(SEA)));
        } else {
            assert_eq!((west.unwrap().0, east.unwrap().0), (5, 12));
        }
    }
}

#[test]
fn the_same_order_leads_on_when_a_canal_opens_and_back_only_to_the_shore() {
    let mut b = shores();
    let (x, y) = STRAIT;
    assert_eq!(b.order_move(&[1], x, y, false), 1);
    assert!(matches!(b.agents[0].order, Order::Move { x: 5, .. }));
    run(&mut b, 10);
    canal(&mut b, true);
    assert_eq!(b.units_with_a_way(&[1], STRAIT), [1]);
    assert_eq!(b.order_move(&[1], x, y, false), 1);
    assert_eq!(b.agents[0].order, Order::Move { x, y });
    run(&mut b, 800);
    assert_eq!(at(&b, 1), STRAIT);

    canal(&mut b, false);
    assert_eq!(b.units_with_a_way(&[1], SEA), [1]);
    assert_eq!(b.order_move(&[1], SEA.0, SEA.1, false), 1);
    assert!(matches!(b.agents[0].order, Order::Move { x: 12, .. }));
}

const EAST: Cell = (18, 8);
const SOUTH: Cell = (11, 20);

/// Land on both sides of a channel. A low bridge in row 8 joins the land and
/// parts the water.
fn channel() -> Battle {
    let units = vec![
        unit(1, SIDE_PLAYER, KIND_TANK, 4, 8),
        unit(2, SIDE_PLAYER, KIND_INFANTRY, 5, 12),
        unit(3, SIDE_PLAYER, KIND_TANK, 11, 3),
    ];
    sea(units, |x, _| (10..14).contains(&x))
}

fn build_bridge(b: &mut Battle) {
    for x in 10..14 {
        assert!(b.set_terrain_bridge(x, 8, BridgeDeck::Low, 0, Some(LandKind::Road)));
    }
}

fn destroy_bridge(b: &mut Battle) {
    for x in 10..14 {
        assert!(b.destroy_terrain_bridge(x, 8));
    }
}

#[test]
fn a_low_bridge_opens_the_land_and_closes_the_water_at_once() {
    let mut b = channel();
    for round in 0..2 {
        for bridge in [false, true] {
            let mut fresh = channel();
            if bridge {
                build_bridge(&mut b);
                build_bridge(&mut fresh);
            }
            for goal in [EAST, SOUTH, EAST] {
                let found = goals(&mut b, goal);
                assert_eq!(found, goals(&mut b, goal));
                assert_eq!(found, goals(&mut fresh, goal), "{round} {bridge}");
                assert_eq!(found, goals_apart(&mut b, goal), "{round} {bridge}");
            }
            let land = if bridge { 18 } else { 9 };
            assert_eq!(
                columns(&goals(&mut b, EAST)),
                [Some(land), Some(land), Some(13)]
            );
            let (_, row) = goals(&mut b, SOUTH)[2].unwrap();
            assert_eq!(row, if bridge { 7 } else { SOUTH.1 });
        }
        destroy_bridge(&mut b);
    }
}

#[test]
fn a_land_order_crosses_a_new_bridge_and_ends_at_the_shore_without_it() {
    let mut b = channel();
    let (x, y) = EAST;
    assert_eq!(b.units_with_a_way(&[1], EAST), [1]);
    assert_eq!(b.order_move(&[1], x, y, false), 1);
    assert!(matches!(b.agents[0].order, Order::Move { x: 9, .. }));
    run(&mut b, 5);
    build_bridge(&mut b);
    assert_eq!(b.order_move(&[1], x, y, false), 1);
    assert_eq!(b.agents[0].order, Order::Move { x, y });
    run(&mut b, 300);
    assert_eq!(at(&b, 1), EAST);

    destroy_bridge(&mut b);
    assert_eq!(b.units_with_a_way(&[1], (4, 8)), [1]);
    assert_eq!(b.order_move(&[1], 4, 8, false), 1);
    assert!(matches!(b.agents[0].order, Order::Move { x: 14, .. }));
}
