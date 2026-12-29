use super::*;
use crate::battle::{
    KIND_BASE, KIND_TANK, LocomotorKind, MOBILITY_LAND, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp,
};
use crate::map::terrain::{Grid, LandKind};
use alloc::vec;
const START: Point = (10, 12);
const GOAL: Point = (105, 17);

fn vehicle(wall: bool) -> Battle {
    let mut grid = Grid::default();
    grid.resize(128, 128);
    let mut blocked = vec![false; 128 * 128];
    for (i, c) in grid.cells_mut().iter_mut().enumerate() {
        blocked[i] = wall && i % 128 == 64 && i / 128 < 110;
        c.land = if blocked[i] {
            LandKind::Water
        } else {
            LandKind::Road
        };
    }
    let mut b = Battle::new(
        128,
        128,
        vec![
            Unit {
                id: 1,
                x: START.0,
                y: START.1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                hp: default_hp(KIND_TANK),
            },
            Unit {
                id: 2,
                x: 120,
                y: 119,
                side: SIDE_ENEMY,
                kind: KIND_BASE,
                hp: default_hp(KIND_BASE),
            },
        ],
        blocked,
    );
    assert!(b.bind_terrain(grid));
    assert!(b.configure_locomotor(1, LocomotorKind::Drive));
    assert!(b.configure_motion(1, 65));
    assert!(b.configure_body_turn(1, 225));
    b.move_to(&[1], GOAL.0, GOAL.1);
    b.ensure_occupancy();
    b
}

#[test]
fn borrowing_terrain_and_no_op_writes_do_not_change_plans_or_stamps() {
    let mut b = vehicle(true);
    let before = (b.save_stamp(), b.sync_stamp());
    let first = b.ground_step(START, GOAL, 1).unwrap();
    let planned = (b.save_stamp(), b.sync_stamp());
    assert_ne!(before.0, planned.0);
    assert_ne!(before.1, planned.1);
    let searches = b.ground_path.stamp;
    let generation = b.terrain_grid().unwrap().generation();
    let _ = b.terrain_grid_mut().unwrap();
    {
        let mut grid = b.terrain_grid_mut().unwrap();
        assert!(grid.get_mut(-1, 0).is_none());
        let mut cell = grid.get_mut(0, 0).unwrap();
        cell.land = LandKind::Water;
        cell.land = LandKind::Road;
    }
    assert!(b.set_ground_levels(b.ground_levels.clone()));
    assert_eq!(generation, b.terrain_grid().unwrap().generation());
    assert_eq!(planned, (b.save_stamp(), b.sync_stamp()));
    assert_eq!(b.ground_step(START, GOAL, 1), Some(first));
    assert_eq!(searches, b.ground_path.stamp);
    b.terrain_grid_mut().unwrap().cell_mut(0).unwrap().z = 3;
    assert_eq!(b.ground_levels[0], 3);
    assert_eq!(b.terrain_grid().unwrap().generation(), generation + 1);
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn blast_replans_only_when_scenery_opens() {
    use crate::combat::debris::Blast;
    use crate::map::terrain::TerrainObject;
    let mut b = vehicle(true);
    let tree = TerrainObject {
        x: 40,
        y: 32,
        width: 1,
        height: 1,
        mask: 4,
        hp: 40,
        armor: 6,
        immune: false,
        legal_target: false,
    };
    assert!(b.terrain_grid_mut().unwrap().place_object(tree));
    b.ground_step(START, GOAL, 1).unwrap();
    assert!(!b.terrain_grid_mut().unwrap().place_object(tree));
    let mut blast = Blast {
        damage: 40,
        wood: true,
        ..Blast::default()
    };
    blast.verses[6] = 500;
    b.detonate_power(0, 1, (40, 32), blast, Default::default());
    assert_eq!(b.terrain_grid().unwrap().object_at(40, 32).unwrap().hp, 20);
    assert!(b.ground_path.detours.contains_key(&1));
    b.detonate_power(0, 1, (40, 32), blast, Default::default());
    assert!(b.terrain_grid().unwrap().object_destroyed(40, 32));
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn costly_route_is_bounded_and_kept_during_hull_turns() {
    let mut b = vehicle(true);
    let first = b.ground_step(START, GOAL, 1).unwrap();
    let turn = b.following_ground_step();
    let stamp = b.ground_path.stamp;
    assert_eq!(b.ground_path.detours[&1].cells.len(), PREFIX + 1);
    assert_eq!(b.ground_step(START, GOAL, 1), Some(first));
    assert_eq!(turn, b.following_ground_step());
    assert_eq!(stamp, b.ground_path.stamp, "should not search twice");
    b.move_to(&[1], 18, 22);
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn short_or_straight_paths_and_chases_are_not_admitted() {
    let mut b = vehicle(false);
    assert!(b.ground_step(START, GOAL, 1).is_some());
    assert!(b.ground_path.detours.is_empty());
    let mut b = vehicle(true);
    let near = (START.0 + 6, START.1 + 5);
    b.move_to(&[1], near.0, near.1);
    assert!(!b.detour_move(0, START, near));
    b.agents[0].order = Order::Idle;
    assert!(b.ground_step(START, GOAL, 1).is_some());
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn terrain_edits_and_policy_changes_drop_old_geometry() {
    let mut b = vehicle(true);
    let at = b.ground_step(START, GOAL, 1).unwrap();
    assert!(b.set_terrain_wall(at.0, at.1, 100));
    assert!(b.ground_path.detours.is_empty());
    assert_ne!(b.ground_step(START, GOAL, 1), Some(at));
    assert!(!b.ground_path.detours.is_empty());
    b.terrain_grid_mut().unwrap().get_mut(0, 0).unwrap().land = LandKind::Water;
    assert!(b.ground_path.detours.is_empty());
    assert!(b.set_playable(vec![true; 128 * 128]));
    b.ground_step(START, GOAL, 1).unwrap();
    let m = b.ground_mover_at(1, MOBILITY_LAND, Some(0));
    assert_eq!(
        b.with_path_playable_gate(true, |b| b.detour_step(START, GOAL, &m)),
        None
    );
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn bridge_edits_and_unit_removal_invalidate_a_live_plan() {
    let mut b = vehicle(true);
    let prime = |b: &mut Battle| {
        assert!(b.ground_step(START, GOAL, 1).is_some());
        assert!(b.ground_path.detours.contains_key(&1));
    };
    prime(&mut b);
    b.field_seed_bridges(
        &[(113, 90, 94, 1), (114, 90, 74, 1), (115, 90, 92, 1)],
        1500,
    );
    assert!(b.ground_path.detours.is_empty());
    prime(&mut b);
    assert!(b.field_destroy_bridge_at(114, 90));
    assert!(b.ground_path.detours.is_empty());
    prime(&mut b);
    assert_eq!(b.field_repair_bridge(111, 90, 1500), 1);
    assert!(b.ground_path.detours.is_empty());
    prime(&mut b);
    b.forget_unit_systems(1);
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn occupied_cell_is_repaired_only_via_two_legal_edges() {
    let mut b = vehicle(false);
    let m = b.ground_mover_at(1, MOBILITY_LAND, Some(0));
    let ix = |x, y| (x + 128 * y) as usize;
    let (x, y) = START;
    let blocked = ix(x + 1, y);
    let to = ix(x + 2, y);
    let here = ix(x, y);
    b.occ[blocked] = 2;
    b.ground_path.detours.insert(
        1,
        Plan {
            pass_retry: None,
            crossing: None,
            goal: ix(GOAL.0, GOAL.1),
            gated: false,
            speed: m.speed,
            walls: m.crush_walls,
            cells: VecDeque::from([here as u32, blocked as u32, to as u32]),
        },
    );
    let next = b.detour_step(START, GOAL, &m).unwrap();
    let alt = ix(next.0, next.1);
    assert_ne!(alt, blocked);
    assert_eq!(b.ground_edge_arrive(here, alt, false, &m), Some(false));
    assert_eq!(b.ground_edge_arrive(alt, to, false, &m), Some(false));
    // Both possible substitutes are now occupied as well.
    b.occ[ix(x + 1, y + 1)] = 2;
    b.occ[ix(x + 1, y - 1)] = 2;
    assert_eq!(b.detour_step(START, GOAL, &m), None);
    assert!(b.ground_path.detours.is_empty());
}

#[test]
fn vehicle_rounds_the_water_barrier_without_crossing_blocked_cells() {
    let mut b = vehicle(true);
    let mut reached = false;
    for _ in 0..1800 {
        b.tick();
        let u = b.units()[0];
        assert!(u.x != 64 || u.y >= 110);
        if (u.x, u.y) == GOAL {
            reached = true;
            break;
        }
    }
    assert!(reached);
}
