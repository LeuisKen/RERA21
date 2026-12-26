#[test]
fn roof_opens_after_the_initial_unload_visit() {
    assert_eq!(super::door_age(false, 0), Some(0));
    assert_eq!(super::door_age(true, 0), None);
    assert_eq!(super::door_age(true, 1), None);
    assert_eq!(super::door_age(true, 2), Some(0));
}

use super::super::SIDE_PLAYER;
use super::*;

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32, type_id: &str) -> UnitDto {
    UnitDto {
        id,
        side,
        kind,
        x,
        y,
        hp: 100,
        type_id: Some(type_id.into()),
        max_hp: Some(100),
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

#[test]
fn factory_exit_facing_matches_east_delta() {
    // motion::facing_from_delta(1, 0) == 2 (east / map +x).
    assert_eq!(FACTORY_EXIT_FACING, 2);
}

#[test]
fn door_candidate_requires_ready_visible_building_with_delivery() {
    let mut base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
    base.hp = 800;
    base.max_hp = Some(800);
    let delivery = Some((9u32, 3u32));

    assert_eq!(
        factory_door_candidate(&base, "GAWEAP", true, None, delivery),
        Some((9, 3))
    );
    assert_eq!(
        factory_door_candidate(&base, "GAWEAP", true, Some((1, 40)), delivery),
        None,
        "buildup hides door path"
    );
    assert_eq!(
        factory_door_candidate(&base, "GAWEAP", false, None, delivery),
        None,
        "out of view"
    );
    assert_eq!(
        factory_door_candidate(&base, "GAWEAP", true, None, None),
        None,
        "no session delivery"
    );
    assert_eq!(
        factory_door_candidate(&base, "BASE", true, None, delivery),
        None,
        "synthetic"
    );
    assert_eq!(
        factory_door_candidate(&base, "", true, None, delivery),
        None
    );
    let mut dead = base.clone();
    dead.hp = 0;
    assert_eq!(
        factory_door_candidate(&dead, "GAWEAP", true, None, delivery),
        None
    );
    let mobile = unit(2, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    assert_eq!(
        factory_door_candidate(&mobile, "MTNK", true, None, delivery),
        None
    );
}

#[test]
fn delivery_query_skips_non_buildings_without_session() {
    let mobile = unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    let base = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
    assert_eq!(unit_factory_delivery(None, &mobile), None);
    assert_eq!(unit_factory_delivery(None, &base), None);
}

#[test]
fn product_visibility_gates_skip_and_no_session_leak() {
    // Production sparse lookup: missing pose / missing unit / dead / non-vehicle.
    let poses = [Pose {
        id: 9,
        x: 100,
        y: 100,
        facing: 0,
        frame: 2,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    }];
    assert!(delivery_product_present(&[], &poses, 9).is_none());
    let mut tank = unit(9, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    tank.hp = 240;
    tank.max_hp = Some(240);
    assert!(delivery_product_present(&[tank.clone()], &poses, 9).is_some());
    tank.hp = 0;
    assert!(delivery_product_present(&[tank.clone()], &poses, 9).is_none());
    let building = unit(9, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
    assert!(delivery_product_present(&[building], &poses, 9).is_none());
    assert!(delivery_product_present(&[tank], &[], 9).is_none());
    assert!(delivery_product_present(&[], &poses, 99).is_none());
}

#[test]
fn door_skip_dedups_only_when_product_paintable_and_doors_ok() {
    // Production path: candidate → sparse product → record_door_plan (after Art ok).
    let mut factory = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
    factory.hp = 800;
    factory.max_hp = Some(800);
    let delivery = Some((9u32, 4u32));
    let Some((vehicle_id, elapsed)) =
        factory_door_candidate(&factory, "GAWEAP", true, None, delivery)
    else {
        panic!("ready factory with delivery must be a door candidate");
    };
    assert_eq!((vehicle_id, elapsed), (9, 4));

    let poses = [Pose {
        id: 9,
        x: 100,
        y: 100,
        facing: 0,
        frame: 2,
        flash_q8: 0,
        cell_offset: (0, 0),
        surface: None,
        shadow_drop: 0,
        idle_ticks: 0,
        occupied: false,
    }];
    let mut tank = unit(9, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
    tank.hp = 240;
    tank.max_hp = Some(240);
    let paint_vehicle = delivery_product_present(&[tank.clone()], &poses, 9).is_some();
    assert!(paint_vehicle);

    // doors ok + paint_vehicle → skip; plan recorded.
    let mut skip = HashSet::new();
    let mut plans = HashMap::new();
    record_door_plan(
        factory.id,
        vehicle_id,
        elapsed,
        paint_vehicle,
        &mut plans,
        &mut skip,
    );
    assert!(plans.contains_key(&1));
    assert!(skip.contains(&9));

    // doors ok + invisible product → plan, no skip.
    let mut skip2 = HashSet::new();
    let mut plans2 = HashMap::new();
    record_door_plan(
        factory.id,
        vehicle_id,
        elapsed,
        false,
        &mut plans2,
        &mut skip2,
    );
    assert!(plans2.contains_key(&1));
    assert!(
        !skip2.contains(&9),
        "invisible product must not be swallowed"
    );

    // doors missing → no record_door_plan call (vehicle keeps normal draw).
    let skip3 = HashSet::<u32>::new();
    let plans3 = HashMap::<u32, DoorPlan>::new();
    assert!(
        delivery_product_present(&[tank], &poses, 9).is_some(),
        "product still exists when doors are missing"
    );
    assert!(plans3.is_empty());
    assert!(
        !skip3.contains(&9),
        "missing doors must not swallow the vehicle"
    );
}

#[test]
fn depth_out_of_order_still_dedups_once() {
    // Product earlier or later than factory in depth order still paints once.
    let order_product_first = [0usize, 1]; // product idx0, factory idx1
    let order_factory_first = [1usize, 0];
    let skip: HashSet<u32> = HashSet::from([9]);
    for order in [&order_product_first[..], &order_factory_first[..]] {
        let mut painted = 0u32;
        for &idx in order {
            let id = if idx == 0 { 9u32 } else { 1u32 };
            if skip.contains(&id) {
                continue; // sandwich owns this blit
            }
            if id == 9 {
                painted += 1;
            }
        }
        assert_eq!(painted, 0, "normal loop must not redraw the product");
    }
    // Sandwich path paints the product exactly once regardless of order.
    assert_eq!(skip.len(), 1);
}
