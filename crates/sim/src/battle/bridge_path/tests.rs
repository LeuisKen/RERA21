use super::super::{KIND_TANK, MOBILITY_AMPHIBIOUS, SIDE_PLAYER, Unit, default_hp};
use super::*;
use crate::map::terrain::{BridgeDeck, Grid, LandKind, LandSpeeds};
use alloc::{vec, vec::Vec};

fn unit(id: u32, x: i32, kind: u8) -> Unit {
    Unit {
        id,
        x,
        y: 0,
        kind,
        side: SIDE_PLAYER,
        hp: default_hp(kind),
    }
}

fn crossing(units: Vec<Unit>, deck: BridgeDeck) -> Battle {
    let mut b = Battle::new(4, 1, units, vec![false, true, true, false]);
    b.set_campaign(true);
    b.set_surfaces(vec![false, true, true, false], vec![false; 4]);
    let mut g = Grid::default();
    g.resize(4, 1);
    let elevation = if deck == BridgeDeck::High { 4 } else { 0 };
    g.cells_mut()[0].z = elevation;
    g.cells_mut()[3].z = elevation;
    for x in [1, 2] {
        g.cells_mut()[x as usize].land = LandKind::Water;
        assert!(g.set_bridge(x, 0, deck, elevation, Some(LandKind::Road)));
    }
    assert!(b.bind_terrain(g));
    b
}

#[test]
fn closed_deck_rejects_ground_travel_and_teleport_by_class() {
    use super::super::{ChronoRules, LocoStep};
    for deck in [BridgeDeck::High, BridgeDeck::Low] {
        let mut b = crossing(vec![unit(1, 0, KIND_TANK)], deck);
        let mut speeds = LandSpeeds::default();
        speeds.set(LandKind::Road, SpeedClass::Wheel, 0);
        b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
        assert!(b.configure_speed_class(1, Some(SpeedClass::Wheel)));
        assert_eq!(b.move_surface(1, 0, MOBILITY_LAND, Some(1)), None);
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), None);
        assert!(b.configure_locomotor(1, super::super::LocomotorKind::Chrono));
        let instant = ChronoRules {
            trigger: false,
            ..Default::default()
        };
        assert_eq!(b.chrono_move_to(1, 1, 0, instant, false), LocoStep::Held);
        assert_eq!(b.units[0].x, 0);
        assert!(b.configure_speed_class(1, Some(SpeedClass::Track)));
        assert_eq!(
            b.move_surface(1, 0, MOBILITY_LAND, Some(1)),
            Some((1, true))
        );
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
    }
}

#[test]
fn mixed_formation_keeps_a_skipped_deck_for_a_compatible_vehicle() {
    let mut b = crossing(
        vec![unit(1, 0, KIND_TANK), unit(2, 3, KIND_TANK)],
        BridgeDeck::Low,
    );
    let mut speeds = LandSpeeds::default();
    speeds.set(LandKind::Road, SpeedClass::Wheel, 0);
    b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
    assert!(b.configure_speed_class(1, Some(SpeedClass::Wheel)));
    assert!(b.configure_speed_class(2, Some(SpeedClass::Track)));
    b.move_to(&[2, 1], 1, 0);
    assert_eq!(b.dests, [(0, 0), (1, 0)]);
}

#[test]
fn amphibious_unit_checks_underpass_and_deck_independently() {
    let mut b = crossing(vec![unit(1, 1, KIND_TANK)], BridgeDeck::High);
    assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
    assert!(b.configure_speed_class(1, Some(SpeedClass::Amphibious)));
    let mut speeds = LandSpeeds::default();
    speeds.set(LandKind::Road, SpeedClass::Amphibious, 0);
    b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
    assert_eq!(
        b.move_surface(2, 0, MOBILITY_AMPHIBIOUS, Some(1)),
        Some((2, false))
    );
    assert!(!b.set_loco_bridge(1, true));

    speeds.set(LandKind::Road, SpeedClass::Amphibious, 1000);
    speeds.set(LandKind::Water, SpeedClass::Amphibious, 0);
    b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
    assert_eq!(
        b.move_surface(2, 0, MOBILITY_AMPHIBIOUS, Some(1)),
        Some((2, true))
    );
    assert!(b.set_loco_bridge(1, true));
}

#[test]
fn shore_vessels_can_reach_beaches_without_crossing_dry_land() {
    let mut b = Battle::new(3, 1, vec![unit(1, 0, KIND_TANK)], vec![true, false, false]);
    b.set_campaign(true);
    b.set_surfaces(vec![true, false, false], vec![false; 3]);
    assert!(b.bind_terrain(Grid::from_surface(3, 1, &[9, 10, 1], &[0; 3]).unwrap()));
    assert!(b.set_mobility(1, MOBILITY_WATER));
    assert!(b.configure_speed_class(1, Some(SpeedClass::Float)));
    assert_eq!(b.move_surface(1, 0, MOBILITY_WATER, Some(1)), None);
    assert_eq!(b.ground_step((0, 0), (1, 0), 1), None);
    assert!(b.configure_speed_class(1, Some(SpeedClass::FloatBeach)));
    assert_eq!(
        b.move_surface(1, 0, MOBILITY_WATER, Some(1)),
        Some((1, false))
    );
    assert_eq!(b.ground_step((0, 0), (1, 0), 1), Some((1, 0)));
    assert_eq!(b.move_surface(2, 0, MOBILITY_WATER, Some(1)), None);
    assert_eq!(b.ground_step((0, 0), (2, 0), 1), None);
    b.set_surfaces(vec![true, false, false], vec![false, true, false]);
    assert_eq!(b.move_surface(1, 0, MOBILITY_WATER, Some(1)), None);
    b.set_surfaces(vec![true, false, false], vec![false; 3]);
    let mut speeds = LandSpeeds::default();
    speeds.set(LandKind::Beach, SpeedClass::FloatBeach, 0);
    b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
    assert_eq!(b.move_surface(1, 0, MOBILITY_WATER, Some(1)), None);
    assert_eq!(b.ground_step((0, 0), (1, 0), 1), None);
    assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
    assert!(b.configure_speed_class(1, Some(SpeedClass::Amphibious)));
    assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
}

#[test]
fn terrain_at_destination_affects_ground_slots_only() {
    let mut b = Battle::new(
        5,
        1,
        vec![
            unit(1, 0, KIND_TANK),
            unit(2, 2, KIND_INFANTRY),
            unit(3, 3, KIND_INFANTRY),
            unit(4, 4, KIND_INFANTRY),
        ],
        vec![false; 5],
    );
    let mut grid = Grid::default();
    grid.resize(5, 1);
    assert!(grid.set_occupy_bits(1, 0, 4));
    assert!(b.bind_terrain(grid));
    assert!(!b.can_place(1, 0, 1, 1));
    assert_eq!(b.move_surface(1, 0, MOBILITY_LAND, Some(1)), None);
    assert_eq!(
        b.move_surface(1, 0, MOBILITY_FLY, Some(1)),
        Some((1, false))
    );
    assert_eq!(
        b.move_surface(1, 0, MOBILITY_LAND, Some(2)),
        Some((1, false))
    );
    assert_eq!(b.infantry_claim_at(2, 1, 0, Some(4)), Some(2));
    assert_eq!(b.infantry_claim_at(3, 1, 0, Some(2)), Some(3));
    assert!(!b.infantry_sub_free_at(1, 0));
    assert_eq!(b.infantry_claim_at(4, 1, 0, Some(0)), None);
    assert!(b.set_terrain_bridge(1, 0, BridgeDeck::High, 4, Some(LandKind::Road)));
    assert_eq!(
        b.move_surface(1, 0, MOBILITY_LAND, Some(1)),
        Some((1, true))
    );
}

#[test]
fn chrono_arrival_on_the_upper_deck_spares_the_ship_below() {
    let mut b = crossing(
        vec![unit(1, 0, KIND_TANK), unit(2, 1, KIND_TANK)],
        BridgeDeck::High,
    );
    assert!(b.set_mobility(2, MOBILITY_WATER));
    assert_eq!(b.settle_chrono(1, 1, 0, None), None);
    assert!(b.units().iter().all(|u| u.x == 1 && u.hp > 0));
    assert_eq!(b.deck_mark(1, true), 1);
    assert_eq!(b.deck_mark(1, false), 2);
}

#[test]
fn simultaneous_orders_cross_above_a_ship_without_overwriting_it() {
    let mut b = crossing(
        vec![unit(1, 0, KIND_TANK), unit(2, 2, KIND_TANK)],
        BridgeDeck::High,
    );
    assert!(b.set_mobility(2, MOBILITY_WATER));
    assert!(b.configure_motion(1, 100));
    assert!(b.configure_motion(2, 100));
    b.move_to(&[2, 1], 1, 0);
    assert_eq!(b.dests, [(1, 0), (1, 0)]);
    for _ in 0..32 {
        b.tick();
        if b.units.iter().all(|u| u.x == 1) {
            break;
        }
    }
    assert_eq!(b.deck_mark(1, true), 1);
    assert_eq!(b.deck_mark(1, false), 2);
    assert!(b.unit_on_bridge(1));
    assert!(!b.unit_on_bridge(2));
    b.move_to(&[1], 3, 0);
    for _ in 0..32 {
        b.tick();
        if b.units[0].x == 3 {
            break;
        }
    }
    assert_eq!(b.units[0].x, 3);
    assert!(!b.unit_on_bridge(1));
    assert_eq!(b.deck_mark(1, false), 2);
    assert_eq!(b.deck_mark(3, false), 1);
    assert!(b.deck_traffic.is_empty());
}

#[test]
fn two_vehicles_can_target_the_same_xy_from_distinct_road_heights() {
    let mut b = Battle::new(
        3,
        1,
        vec![unit(1, 0, KIND_TANK), unit(2, 2, KIND_TANK)],
        vec![false; 3],
    );
    b.set_campaign(true);
    let mut g = Grid::default();
    g.resize(3, 1);
    g.cells_mut()[0].z = 4;
    assert!(g.set_bridge(1, 0, BridgeDeck::High, 4, Some(LandKind::Road)));
    assert!(b.bind_terrain(g));
    b.move_to(&[1, 2], 1, 0);
    assert_eq!(b.dests, [(1, 0), (1, 0)]);
    for _ in 0..32 {
        b.tick();
        if b.units.iter().all(|u| u.x == 1) {
            break;
        }
    }
    assert_eq!(b.deck_mark(1, true), 1);
    assert_eq!(b.deck_mark(1, false), 2);
}

#[test]
fn deck_crush_reservation_survives_repaint_without_stealing_the_floor() {
    use super::super::SIDE_ENEMY;
    for abort in [true, false] {
        let mut b = crossing(
            vec![
                unit(1, 1, KIND_TANK),
                unit(2, 1, KIND_TANK),
                unit(3, 1, KIND_TANK),
            ],
            BridgeDeck::High,
        );
        b.units[1].side = SIDE_ENEMY;
        b.units[2].side = SIDE_ENEMY;
        assert!(b.configure_loco_flags(1, true, true, true, false, false));
        b.write_bridge_flag(0, true);
        b.write_bridge_flag(1, true);
        b.agents[0].motion.crush_layer = Some(true);
        b.agents[0].motion.from_x = 0;
        b.rebuild_occupancy();
        assert_eq!(b.deck_mark(1, true), 1);
        assert_eq!(b.deck_mark(1, false), 3);
        if abort {
            assert!(b.interrupt_move(1));
            assert_eq!(b.deck_mark(1, true), 2);
            assert_eq!(b.deck_mark(0, false), 1);
            assert!(b.units[1].hp > 0);
        } else {
            b.arrive_crush_stride(0);
            assert_eq!(b.deck_mark(1, true), 1);
            assert_eq!(b.units[1].hp, 0);
        }
        assert!(b.units[2].hp > 0);
        assert_eq!(b.deck_mark(1, false), 3);
        assert_eq!(b.deck_traffic[&1].covered, 0);
    }
}

#[test]
fn teleport_crush_and_departure_do_not_touch_the_underpass() {
    use super::super::{ChronoRules, LocoStep};
    let mut b = crossing(
        vec![unit(1, 0, KIND_TANK), unit(2, 1, KIND_INFANTRY)],
        BridgeDeck::High,
    );
    assert!(b.configure_loco_flags(1, true, true, true, false, false));
    assert!(b.configure_locomotor(1, super::super::LocomotorKind::Chrono));
    let rules = ChronoRules {
        trigger: false,
        ..Default::default()
    };
    for x in [1, 3] {
        if x == 3 {
            assert!(b.in_chrono_transition(1));
            for _ in 0..rules.min_delay {
                b.tick();
            }
            assert!(!b.in_chrono_transition(1));
        }
        assert_eq!(
            b.chrono_move_to(1, x, 0, rules, false),
            LocoStep::Teleported { x, y: 0 }
        );
        assert!(b.units[1].hp > 0);
        assert_eq!(b.deck_mark(1, false), 2);
        assert_eq!(b.unit_on_bridge(1), x == 1);
    }
    assert!(b.deck_traffic.is_empty());
}

#[test]
fn stationary_layers_survive_either_spawn_order_repaint_and_compaction() {
    for upper in [1, 2] {
        let mut b = crossing(
            vec![unit(1, 1, KIND_TANK), unit(2, 1, KIND_TANK)],
            BridgeDeck::High,
        );
        let lower = 3 - upper;
        assert!(b.set_mobility(lower, MOBILITY_WATER));
        assert!(b.set_loco_bridge(upper, true));
        assert_eq!(b.deck_mark(1, true), upper);
        assert_eq!(b.deck_mark(1, false), lower);
        assert!(!b.set_loco_bridge(upper, false));
        b.rebuild_occupancy();
        assert_eq!(b.deck_mark(1, true), upper);
        assert_eq!(b.deck_mark(1, false), lower);
        b.units[(lower - 1) as usize].hp = 0;
        b.cull_dead();
        assert_eq!(b.deck_mark(1, true), 1);
        assert_eq!(b.deck_mark(1, false), 0);
        assert!(b.destroy_terrain_bridge(1, 0));
        b.units[0].hp = 0;
        b.occ_clear_unit_cells(0);
        assert!(b.set_loco_bridge(upper, false));
        assert_eq!(b.deck_mark(1, true), 0);
        assert_eq!(b.deck_mark(1, false), 0);
    }
}

#[test]
fn same_layer_vehicle_blocks_even_if_the_other_floor_is_free() {
    let mut b = crossing(
        vec![unit(1, 0, KIND_TANK), unit(2, 1, KIND_TANK)],
        BridgeDeck::High,
    );
    assert!(b.set_loco_bridge(2, true));
    assert_eq!(b.ground_step((0, 0), (3, 0), 1), None);
    assert!(!b.passable_for(1, 0, 1));
    b.units[1].hp = 0;
    b.cull_dead();
    assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
    assert!(b.last_path_on_bridge());
    assert!(b.destroy_terrain_bridge(2, 0));
    assert_eq!(b.ground_step((0, 0), (3, 0), 1), None);
}

#[test]
fn infantry_can_hold_the_same_spot_on_opposite_levels() {
    let mut b = crossing(
        vec![unit(1, 1, KIND_INFANTRY), unit(2, 1, KIND_INFANTRY)],
        BridgeDeck::High,
    );
    let spot = b.unit_sub_cell(1).unwrap();
    assert!(b.set_unit_sub_cell(2, spot));
    assert!(b.set_loco_bridge(2, true));
    b.rebuild_occupancy();
    assert_eq!(b.deck_traffic[&1].slots.get(spot), Some(2));
    assert_eq!(b.occ_subs.sub_slots(1, 0).unwrap().get(spot), Some(1));
    assert!(b.set_mobility(2, MOBILITY_FLY));
    assert!(b.deck_traffic.is_empty());
    assert_eq!(b.deck_mark(1, false), 1);
    assert_eq!(b.layer_mark(1, MOBILITY_FLY), 2);
    b.units[0].hp = 0;
    b.cull_dead();
    assert_eq!(b.deck_mark(1, false), 0);
}

#[test]
fn low_spans_replace_the_floor_and_still_respect_map_limits() {
    let mut b = crossing(vec![unit(1, 0, KIND_INFANTRY)], BridgeDeck::Low);
    assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
    assert!(b.last_path_on_bridge());
    assert_eq!(b.move_surface(1, 0, MOBILITY_WATER, None), None);
    assert!(b.set_playable(vec![true, false, true, true]));
    b.with_path_playable_gate(true, |b| {
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), None);
    });
    b.set_surfaces(
        vec![false, true, true, false],
        vec![false, true, false, false],
    );
    assert_eq!(b.ground_step((0, 0), (3, 0), 1), None);
}

#[test]
fn bridge_structure_without_a_lane_is_not_a_destination() {
    let mut b = crossing(vec![unit(1, 0, KIND_TANK)], BridgeDeck::High);
    b.terrain_grid_mut()
        .unwrap()
        .cell_mut(1)
        .unwrap()
        .bridge_land = None;
    assert_eq!(b.move_surface(1, 0, MOBILITY_LAND, Some(1)), None);
    assert_eq!(b.ground_step((0, 0), (3, 0), 1), None);
}
