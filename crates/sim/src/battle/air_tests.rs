//! Air vs ground occupancy layer behavior.
//! Protocol: only `MOBILITY_FLY` uses the sparse air layer; ground
//! (land / water / amphibious / buildings) shares `occ`. Layers may
//! co-occupy one cell; same-layer stacking is always forbidden.

use super::{
    Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND,
    MOBILITY_WATER, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp,
};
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
    vec![false; (w as usize).saturating_mul(h as usize)]
}

fn duel(w: i32, h: i32, units: Vec<Unit>) -> Battle {
    Battle::new(w, h, units, open_map(w, h))
}

fn mark_of(b: &Battle, id: u32) -> u32 {
    (b.index_of(id).unwrap() as u32).saturating_add(1)
}

fn step_once(b: &mut Battle, id: u32) {
    if let Some(i) = b.index_of(id) {
        b.agents[i].move_cooldown = 0;
    }
    b.resolve_movement();
}

#[test]
fn flyer_overflies_closed_base_wall() {
    // Corridor sealed by a fixed KIND_BASE wall; flight ignores that ground wall.
    let mut b = duel(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
    );
    assert!(b.set_mobility(1, MOBILITY_FLY));
    let wall = b.cell_index(2, 0).unwrap();
    assert_eq!(b.layer_mark(wall, MOBILITY_LAND), mark_of(&b, 2));
    assert_eq!(b.layer_mark(wall, MOBILITY_FLY), 0);

    b.move_to(&[1], 4, 0);
    for _ in 0..4 {
        step_once(&mut b, 1);
    }
    let flyer = b.units().iter().find(|x| x.id == 1).unwrap();
    assert!(
        flyer.x >= 2,
        "flyer must cross or land on the base wall cell, got x={}",
        flyer.x
    );
    let at = b.cell_index(flyer.x, flyer.y).unwrap();
    assert_eq!(b.layer_mark(at, MOBILITY_FLY), mark_of(&b, 1));
    // Ground wall occupancy stays on the building cell.
    assert_eq!(b.layer_mark(wall, MOBILITY_LAND), mark_of(&b, 2));
}

#[test]
fn ground_unit_stays_under_flyer_on_same_cell() {
    let mut b = duel(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 3, 0),
        ],
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.move_to(&[2], 1, 0);
    step_once(&mut b, 2);
    let flyer = b.units().iter().find(|x| x.id == 2).unwrap();
    let ground = b.units().iter().find(|x| x.id == 1).unwrap();
    assert_eq!((flyer.x, flyer.y), (1, 0));
    assert_eq!((ground.x, ground.y), (1, 0));
    let cell = b.cell_index(1, 0).unwrap();
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 2));
    assert_eq!(b.occ[cell], mark_of(&b, 1));
    assert_eq!(b.air_occ.get(&cell).copied(), Some(mark_of(&b, 2)));
}

#[test]
fn shared_cell_air_and_ground_each_move() {
    let mut b = duel(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.move_to(&[2], 2, 0);
    step_once(&mut b, 2);
    assert_eq!(
        (
            b.units().iter().find(|x| x.id == 1).unwrap().x,
            b.units().iter().find(|x| x.id == 2).unwrap().x
        ),
        (2, 2)
    );

    b.move_to(&[1], 3, 0);
    b.move_to(&[2], 1, 0);
    step_once(&mut b, 1);
    step_once(&mut b, 2);
    let ground = b.units().iter().find(|x| x.id == 1).unwrap();
    let flyer = b.units().iter().find(|x| x.id == 2).unwrap();
    assert_eq!((ground.x, ground.y), (3, 0));
    assert_eq!((flyer.x, flyer.y), (1, 0));
    assert_eq!(
        b.layer_mark(b.cell_index(3, 0).unwrap(), MOBILITY_LAND),
        mark_of(&b, 1)
    );
    assert_eq!(
        b.layer_mark(b.cell_index(1, 0).unwrap(), MOBILITY_FLY),
        mark_of(&b, 2)
    );
    assert_eq!(b.layer_mark(b.cell_index(2, 0).unwrap(), MOBILITY_LAND), 0);
    assert_eq!(b.layer_mark(b.cell_index(2, 0).unwrap(), MOBILITY_FLY), 0);
}

#[test]
fn building_place_and_ground_path_ignore_air() {
    let mut b = duel(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(3, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 2),
        ],
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    let air_cell = b.cell_index(2, 1).unwrap();
    assert_eq!(b.layer_mark(air_cell, MOBILITY_FLY), mark_of(&b, 2));
    assert_eq!(b.layer_mark(air_cell, MOBILITY_LAND), 0);

    // Placement reads ground layer only.
    assert!(
        b.can_place(2, 1, 1, 1),
        "air alone must not block building place"
    );

    // Ground corridor under the flyer stays open.
    b.move_to(&[1], 4, 1);
    for _ in 0..4 {
        step_once(&mut b, 1);
    }
    let walker = b.units().iter().find(|x| x.id == 1).unwrap();
    assert!(
        walker.x >= 2,
        "ground path must ignore overhead flyer, got x={}",
        walker.x
    );
    // Flyer still holds air at the original cell unless it moved.
    let flyer = b.units().iter().find(|x| x.id == 2).unwrap();
    assert_eq!((flyer.x, flyer.y), (2, 1));
}

#[test]
fn same_layer_forbids_stacking() {
    let mut b = duel(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 0),
            u(4, SIDE_PLAYER, KIND_TANK, 4, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
    );
    // Ground: unit 1 cannot step onto unit 2.
    b.move_to(&[1], 1, 0);
    step_once(&mut b, 1);
    assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 0);
    assert_eq!(
        b.layer_mark(b.cell_index(1, 0).unwrap(), MOBILITY_LAND),
        mark_of(&b, 2)
    );

    // Air: two flyers cannot share a cell.
    assert!(b.set_mobility(3, MOBILITY_FLY));
    assert!(b.set_mobility(4, MOBILITY_FLY));
    b.move_to(&[3], 4, 0);
    step_once(&mut b, 3);
    let a = b.units().iter().find(|x| x.id == 3).unwrap();
    let peer = b.units().iter().find(|x| x.id == 4).unwrap();
    assert_eq!((peer.x, peer.y), (4, 0));
    assert_ne!(
        (a.x, a.y),
        (4, 0),
        "second flyer must not stack on air layer"
    );
    assert_eq!(
        b.layer_mark(b.cell_index(4, 0).unwrap(), MOBILITY_FLY),
        mark_of(&b, 4)
    );
}

#[test]
fn landing_fails_when_ground_occupied_without_moving() {
    let mut b = duel(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.move_to(&[2], 1, 0);
    step_once(&mut b, 2);
    assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().x, 1);

    let before = *b.units().iter().find(|x| x.id == 2).unwrap();
    assert!(!b.set_mobility(2, MOBILITY_LAND), "ground cell occupied");
    let after = b.units().iter().find(|x| x.id == 2).unwrap();
    assert_eq!(
        (after.x, after.y, after.hp),
        (before.x, before.y, before.hp)
    );
    assert_eq!(b.agents[b.index_of(2).unwrap()].mobility, MOBILITY_FLY);
    let cell = b.cell_index(1, 0).unwrap();
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 2));
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
}

#[test]
fn air_then_ground_death_and_cull_keep_layer_marks() {
    let mut b = duel(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.move_to(&[2], 0, 0);
    step_once(&mut b, 2);
    let cell0 = b.cell_index(0, 0).unwrap();
    assert_eq!(b.layer_mark(cell0, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(cell0, MOBILITY_FLY), mark_of(&b, 2));

    // Kill air first; ground mark must survive compact.
    let i2 = b.index_of(2).unwrap();
    b.units[i2].hp = 0;
    b.cull_dead();
    assert!(b.index_of(2).is_none());
    assert_eq!(b.layer_mark(cell0, MOBILITY_FLY), 0);
    assert!(!b.air_occ.contains_key(&cell0));
    assert_eq!(b.layer_mark(cell0, MOBILITY_LAND), mark_of(&b, 1));
    let cell3 = b.cell_index(3, 0).unwrap();
    assert_eq!(b.layer_mark(cell3, MOBILITY_LAND), mark_of(&b, 3));
}

#[test]
fn ground_then_air_death_and_cull_keep_layer_marks() {
    let mut b = duel(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.move_to(&[2], 1, 0);
    step_once(&mut b, 2);
    let cell = b.cell_index(1, 0).unwrap();
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 2));

    let i1 = b.index_of(1).unwrap();
    b.units[i1].hp = 0;
    b.cull_dead();
    assert!(b.index_of(1).is_none());
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), 0);
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 2));
    assert_eq!(b.air_occ.get(&cell).copied(), Some(mark_of(&b, 2)));
    // Surviving ground peer remapped after compact.
    assert_eq!(
        b.layer_mark(b.cell_index(3, 0).unwrap(), MOBILITY_LAND),
        mark_of(&b, 3)
    );
}

#[test]
fn reinforce_as_fly_reaches_ground_occupied_cell() {
    let mut b = duel(
        3,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 2),
        ],
    );
    assert!(b.reinforce_as(u(3, SIDE_PLAYER, KIND_TANK, 1, 1), MOBILITY_FLY));
    let flyer = b.units().iter().find(|x| x.id == 3).unwrap();
    assert_eq!(
        (flyer.x, flyer.y),
        (1, 1),
        "fly reinforce must sit on the requested ground-occupied cell"
    );
    assert_eq!(b.agents[b.index_of(3).unwrap()].mobility, MOBILITY_FLY);
    let cell = b.cell_index(1, 1).unwrap();
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 3));
}

#[test]
fn flight_rejects_void_cells() {
    let w = 3;
    let h = 1;
    let mut voids = open_map(w, h);
    voids[1] = true;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
        open_map(w, h),
    );
    b.set_surfaces(open_map(w, h), voids);
    assert!(b.set_mobility(1, MOBILITY_FLY));
    b.move_to(&[1], 2, 0);
    for _ in 0..4 {
        step_once(&mut b, 1);
    }
    let flyer = b.units().iter().find(|x| x.id == 1).unwrap();
    assert_eq!(flyer.x, 0, "flight must not enter void");
    assert_eq!(b.layer_mark(1, MOBILITY_FLY), 0);
    assert_eq!(b.layer_mark(0, MOBILITY_FLY), mark_of(&b, 1));
}

#[test]
fn cross_mode_set_mobility_and_base_cannot_fly() {
    let mut b = duel(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(3, SIDE_PLAYER, KIND_BASE, 2, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 3, 0),
        ],
    );
    // KIND_BASE never takes flight.
    assert!(!b.set_mobility(3, MOBILITY_FLY));
    assert_eq!(b.agents[b.index_of(3).unwrap()].mobility, MOBILITY_LAND);
    assert_eq!(b.layer_mark(b.cell_index(2, 0).unwrap(), MOBILITY_FLY), 0);

    // Solo lift / land transfers layers.
    assert!(b.set_mobility(1, MOBILITY_FLY));
    let c0 = b.cell_index(0, 0).unwrap();
    assert_eq!(b.layer_mark(c0, MOBILITY_LAND), 0);
    assert_eq!(b.layer_mark(c0, MOBILITY_FLY), mark_of(&b, 1));
    assert!(b.set_mobility(1, MOBILITY_LAND));
    assert_eq!(b.layer_mark(c0, MOBILITY_FLY), 0);
    assert!(!b.air_occ.contains_key(&c0));
    assert_eq!(b.layer_mark(c0, MOBILITY_LAND), mark_of(&b, 1));

    // Overlap: ground under flyer cannot lift; flyer cannot land on ground.
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.move_to(&[2], 0, 0);
    step_once(&mut b, 2);
    assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().x, 0);
    assert!(!b.set_mobility(1, MOBILITY_FLY));
    assert_eq!(b.agents[b.index_of(1).unwrap()].mobility, MOBILITY_LAND);
    assert!(!b.set_mobility(2, MOBILITY_LAND));
    assert_eq!(b.agents[b.index_of(2).unwrap()].mobility, MOBILITY_FLY);

    // Water / amphibious stay on the ground layer and may share with air.
    assert!(b.set_mobility(1, MOBILITY_WATER));
    assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
    assert_eq!(b.layer_mark(c0, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(c0, MOBILITY_FLY), mark_of(&b, 2));
}

#[test]
fn air_occ_is_sparse_not_map_sized() {
    let w = 128;
    let h = 128;
    let cells = (w as usize).saturating_mul(h as usize);
    let mut b = duel(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 10, 10),
        ],
    );
    assert_eq!(b.occ.len(), cells);
    assert!(b.air_occ.is_empty(), "no flyers → empty sparse map");
    assert_eq!(b.air_occ.len(), 0);

    assert!(b.set_mobility(1, MOBILITY_FLY));
    assert_eq!(b.air_occ.len(), 1, "one flyer → one air entry");
    assert!(b.air_occ.len() < cells);

    // Clearing the air mark removes the entry instead of leaving a zero.
    let cell = b.cell_index(0, 0).unwrap();
    b.set_layer_mark(cell, MOBILITY_FLY, 0);
    assert!(!b.air_occ.contains_key(&cell));
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), 0);
    assert_eq!(b.air_occ.len(), 0);
}

#[test]
fn same_cell_start_set_mobility_keeps_precise_layer_marks() {
    // Ground id < flyer id: both spawn on one cell, then lift the flyer.
    let mut lo_ground = duel(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
    );
    assert!(lo_ground.set_mobility(2, MOBILITY_FLY));
    let cell = lo_ground.cell_index(1, 0).unwrap();
    assert_eq!(
        lo_ground.layer_mark(cell, MOBILITY_LAND),
        mark_of(&lo_ground, 1)
    );
    assert_eq!(
        lo_ground.layer_mark(cell, MOBILITY_FLY),
        mark_of(&lo_ground, 2)
    );
    assert_eq!(lo_ground.occ[cell], mark_of(&lo_ground, 1));
    assert_eq!(
        lo_ground.air_occ.get(&cell).copied(),
        Some(mark_of(&lo_ground, 2))
    );

    // Flyer id < ground id: same spawn cell, lift the lower id.
    let mut lo_flyer = duel(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
    );
    assert!(lo_flyer.set_mobility(1, MOBILITY_FLY));
    let cell = lo_flyer.cell_index(1, 0).unwrap();
    assert_eq!(
        lo_flyer.layer_mark(cell, MOBILITY_LAND),
        mark_of(&lo_flyer, 2)
    );
    assert_eq!(
        lo_flyer.layer_mark(cell, MOBILITY_FLY),
        mark_of(&lo_flyer, 1)
    );
    assert_eq!(lo_flyer.occ[cell], mark_of(&lo_flyer, 2));
    assert_eq!(
        lo_flyer.air_occ.get(&cell).copied(),
        Some(mark_of(&lo_flyer, 1))
    );
}

#[test]
fn middle_insert_remaps_air_occupancy_marks() {
    // reinforce rejects id <= max_id; use real transport board/unload so a
    // small-id passenger restores via partition insert and remaps air marks.
    let mut b = duel(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
            u(4, SIDE_PLAYER, KIND_TANK, 0, 2),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 2),
        ],
    );
    assert!(b.set_mobility(3, MOBILITY_FLY));
    b.move_to(&[3], 2, 1);
    step_once(&mut b, 3);
    let cell = b.cell_index(2, 1).unwrap();
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 3));

    // Embark removes id 2; flyer index slides down and air mark must follow.
    assert!(b.board(&[(2, 1)], 4, 4, 1));
    assert!(b.is_carried(2));
    assert!(b.index_of(2).is_none());
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
    assert_eq!(b.layer_mark(cell, MOBILITY_FLY), mark_of(&b, 3));

    let flyer_idx_before = b.index_of(3).unwrap();
    let air_mark_before = b.layer_mark(cell, MOBILITY_FLY);
    assert_eq!(air_mark_before, (flyer_idx_before as u32).saturating_add(1));

    // Unload middle-inserts id 2 between 1 and 3 → flyer index and air mark bump.
    assert!(b.unload(4));
    assert!(!b.is_carried(2));
    assert!(b.index_of(2).is_some());
    let flyer_idx_after = b.index_of(3).unwrap();
    assert_eq!(
        flyer_idx_after,
        flyer_idx_before.saturating_add(1),
        "id-ordered middle insert must shift the flyer"
    );
    assert_eq!(
        b.layer_mark(cell, MOBILITY_FLY),
        mark_of(&b, 3),
        "air mark remapped after sorted middle insert"
    );
    assert_ne!(
        air_mark_before,
        mark_of(&b, 3),
        "air occupancy value must change with the shifted index"
    );
    assert_eq!(b.layer_mark(cell, MOBILITY_LAND), mark_of(&b, 1));
    let passenger = b.units().iter().find(|x| x.id == 2).unwrap();
    assert_eq!(
        b.layer_mark(
            b.cell_index(passenger.x, passenger.y).unwrap(),
            MOBILITY_LAND
        ),
        mark_of(&b, 2)
    );
}
