use super::{Battle, Point};
use crate::battle::{
    KIND_INFANTRY, KIND_TANK, LocomotorKind, MOBILITY_LAND, NavalProfile, Order, SIDE_ENEMY,
    SIDE_PLAYER, ShipRules, Unit, UnitSpec,
};
use crate::map::terrain::{BridgeDeck, Grid};
use alloc::vec;
use alloc::vec::Vec;

fn field() -> Battle {
    let unit = Unit {
        id: 1,
        x: 5,
        y: 5,
        side: SIDE_PLAYER,
        hp: 100,
        kind: KIND_INFANTRY,
    };
    Battle::new(40, 40, vec![unit], vec![false; 1600])
}

fn route(b: &Battle, steps: &str) -> Vec<u32> {
    let (mut x, mut y): Point = (5, 5);
    let mut out = vec![b.cell_index(x, y).unwrap() as u32];
    for d in steps.bytes() {
        let (dx, dy) = match d {
            b'S' => (0, 1),
            b'D' => (1, 1),
            b'L' => (-1, 1),
            b'E' => (1, 0),
            _ => panic!("invalid direction"),
        };
        x += dx;
        y += dy;
        out.push(b.cell_index(x, y).unwrap() as u32);
    }
    out.reverse();
    out
}

fn check(b: &Battle, input: &str, expected: &str) {
    let mut actual = route(b, input);
    let mover = b.ground_mover_facts(1, MOBILITY_LAND);
    b.shortcut_ground_route(&mut actual, &mover, b.uses_miner_lane_assist(&mover));
    assert_eq!(actual, route(b, expected), "input {input}");
}

fn truck(side: u8) -> Battle {
    let unit = Unit {
        id: 1,
        x: 5,
        y: 5,
        side,
        hp: 100,
        kind: KIND_TANK,
    };
    let mut b = Battle::new(40, 40, vec![unit], vec![false; 1600]);
    assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
    b.manage_skirmish_end();
    b.set_worker(1, true);
    assert!(b.configure(
        1,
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
    assert!(b.configure_naval(
        1,
        NavalProfile {
            ship: Some(ShipRules::new(true, 30_000, 2_000, 500)),
            ..NavalProfile::default()
        }
    ));
    assert!(b.configure_locomotor(1, LocomotorKind::Drive));
    assert!(b.configure_motion(1, 65));
    b
}

#[test]
fn miner_lane_assist_is_opt_in_for_both_move_issuers() {
    for side in [SIDE_PLAYER, SIDE_ENEMY] {
        for enabled in [false, true] {
            let mut b = truck(side);
            assert!(!b.miner_lane_assist());
            b.set_miner_lane_assist(enabled);
            if side == SIDE_PLAYER {
                b.move_to(&[1], 8, 10);
            } else {
                b.ai_move_for(side, &[1], 8, 10);
            }
            assert_eq!(b.agents[0].order, Order::Move { x: 8, y: 10 });
            check(&b, "SDDSD", if enabled { "SSDDD" } else { "SDDSD" });
            // Exercise the real search as well as the controlled prefix.
            assert!(b.ground_step((5, 5), (8, 10), 1).is_some());
            assert_eq!(b.ground_path.routes[&1].lane_assist, enabled);
        }
    }
}

#[test]
fn miner_lane_assist_does_not_rewrite_scripted_or_other_drives() {
    let mut b = truck(SIDE_PLAYER);
    b.set_miner_lane_assist(true);
    b.set_worker(1, false);
    b.move_to(&[1], 5, 10);
    check(&b, "DSSLS", "DSSLS");
    b.set_worker(1, true);
    b.set_campaign(true);
    b.script_move(SIDE_PLAYER, &[1], 5, 10);
    assert_eq!(b.agents[0].order, Order::Move { x: 5, y: 10 });
    check(&b, "DSSLS", "DSSLS");
    b.move_to(&[1], 5, 10);
    check(&b, "DSSLS", "DSSLS");
}

#[test]
fn miner_route_cache_does_not_leak_into_an_attack_move_to_the_same_cell() {
    let mut b = truck(SIDE_PLAYER);
    b.set_miner_lane_assist(true);
    b.move_to(&[1], 8, 10);
    let mover = b.ground_mover_facts(1, MOBILITY_LAND);
    // Supply the same A* parent links to both route-finishing passes.
    let cells = route(&b, "SDDSD");
    for pair in cells.windows(2) {
        b.bfs_parent[pair[0] as usize] = pair[1] as i32;
    }
    let start = *cells.last().unwrap() as usize;
    let end = cells[0] as usize;
    assert!(b.retain_ground_route(start, end, false, &mover).is_some());
    assert_eq!(b.ground_path.routes[&1].cells, route(&b, "SSDDD"));
    b.attack_move(&[1], 8, 10);
    assert_eq!(b.agents[0].order, Order::Move { x: 8, y: 10 });
    assert_eq!(b.retained_ground_step((5, 5), (8, 10), &mover), None);
    assert!(b.retain_ground_route(start, end, false, &mover).is_some());
    assert_eq!(b.ground_path.routes[&1].cells, cells);
}

#[test]
fn miner_lane_assist_preserves_the_suffix_and_rechecks_replacement_edges() {
    let mut b = truck(SIDE_PLAYER);
    b.set_miner_lane_assist(true);
    b.move_to(&[1], 5, 10);
    check(&b, "DSSLS", "SSSSS");
    let tail = "DSSLS";
    let pad = "S".repeat(super::SHORTCUT_LOOKAHEAD - tail.len());
    let input = alloc::format!("{tail}{pad}{tail}");
    check(&b, &input, &("S".repeat(super::SHORTCUT_LOOKAHEAD) + tail));
    let mut levels = vec![0; 1600];
    levels[7 * 40 + 5] = 1;
    assert!(b.set_ground_levels(levels));
    check(&b, "DSSLS", "DSSLS");
    let mut grid = Grid::default();
    grid.resize(40, 40);
    assert!(grid.set_bridge(5, 7, BridgeDeck::High, 4, None));
    assert!(b.bind_terrain(grid));
    check(&b, "DSSLS", "DSSLS");
}

#[test]
fn straight_and_diagonal_turns_keep_their_approach() {
    let b = field();
    for (input, expected) in [
        ("SSSSSSSSSDDDDEEEE", "SSSSSDDDDDDDD"),
        ("DDDSLLSSSSSDDEEEEE", "DDDSSSSSSSDDDEE"),
        ("SSSSSSSSSSSDDEEEEEE", "SSSSSDDDDDDDD"),
        ("SSSSSDDDDDDDD", "SSSSSDDDDDDDD"),
        ("DDSLSSSDDDDEEDS", "DDSDDSSSSSDEDD"),
        ("SSSDDDDDDSSDD", "SSSDDDDDDSSDD"),
    ] {
        check(&b, input, expected);
    }
}

#[test]
fn blocked_shortcut_retries_axis_first_without_partial_edits() {
    let mut b = field();
    check(&b, "EDL", "DS");
    let mut levels = vec![0; 1600];
    levels[6 * 40 + 6] = 1;
    assert!(b.set_ground_levels(levels));
    check(&b, "EDL", "SD");
    let mut mask = vec![true; 1600];
    mask[6 * 40 + 5] = false;
    assert!(b.set_playable(mask));
    b.with_path_playable_gate(true, |b| check(b, "EDL", "EDL"));
    check(&b, "EDL", "SD");
}

#[test]
fn no_rewrite_across_an_unknown_deck_or_invalid_cell() {
    for (x, y) in [(6, 5), (6, 7)] {
        let mut b = field();
        let mut grid = Grid::default();
        grid.resize(40, 40);
        assert!(grid.set_bridge(x, y, BridgeDeck::High, 4, None));
        assert!(b.bind_terrain(grid));
        check(&b, "EDL", "EDL");
    }
    let b = field();
    let mut invalid = route(&b, "EDL");
    invalid[2] = u32::MAX;
    let saved = invalid.clone();
    let mover = b.ground_mover_facts(1, MOBILITY_LAND);
    b.shortcut_ground_route(&mut invalid, &mover, false);
    assert_eq!(invalid, saved);
}

#[test]
fn a_shortcut_keeps_the_suffix_and_its_starting_cell() {
    let b = field();
    check(&b, "SSSSSSSSSSSSSSSSSSSESESE", "SSSSSSSSSSSSSSSSSSDSESE");
}
