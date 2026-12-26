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
