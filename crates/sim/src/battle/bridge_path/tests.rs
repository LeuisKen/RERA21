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
    b.order_ids = vec![1, 2];
    b.assign_move_destinations(1, 0);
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
    // An order to the bridge means its road, so only the tank accepts it.
    b.move_to(&[2, 1], 1, 0);
    assert_eq!(b.dests, [(1, 0)]);
    b.agents[1].order = crate::battle::Order::Move { x: 1, y: 0 };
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
fn occupancy_stamp_distinguishes_a_vehicle_on_a_span_from_one_below() {
    let mut b = crossing(vec![unit(1, 1, KIND_TANK)], BridgeDeck::High);
    let floor = b.sync_stamp();
    assert!(b.set_loco_bridge(1, true));
    let deck = b.sync_stamp();
    assert_ne!(floor, deck);
    b.rebuild_occupancy();
    assert_eq!(b.sync_stamp(), deck);
    assert!(b.set_loco_bridge(1, false));
    assert_eq!(b.sync_stamp(), floor);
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

/// A three-cell-wide span with a single ramp at its northern end. Both the
/// floor and the road are passable to the same movement class.
fn hover_span(starts: &[(i32, i32)]) -> Battle {
    let boats = starts
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| Unit {
            y,
            ..unit(i as u32 + 1, x, KIND_TANK)
        })
        .collect();
    let mut b = Battle::new(12, 12, boats, vec![false; 144]);
    b.set_campaign(true);
    let mut g = Grid::default();
    g.resize(12, 12);
    let mut water = vec![true; 144];
    for tile in g.cells_mut() {
        tile.land = LandKind::Water;
    }
    for x in 1..=7 {
        let tile = g.get_mut(x, 1).unwrap();
        tile.land = LandKind::Clear;
        tile.z = (x - 1).min(4) as u8;
        water[12 + x as usize] = false;
    }
    for y in 2..=9 {
        for x in 5..=7 {
            assert!(g.set_bridge(x, y, BridgeDeck::High, 4, Some(LandKind::Road)));
        }
    }
    b.set_surfaces(water, vec![false; 144]);
    assert!(b.bind_terrain(g));
    for id in 1..=starts.len() as u32 {
        assert!(b.set_mobility(id, MOBILITY_AMPHIBIOUS));
        assert!(b.configure_locomotor(id, super::super::LocomotorKind::Hover));
        assert!(b.configure_speed_class(id, Some(SpeedClass::Hover)));
    }
    b
}

#[test]
fn hover_bridge_move_uses_the_ramp_even_from_the_cell_below_the_goal() {
    for start in [(2, 6), (6, 6)] {
        let mut b = hover_span(&[start]);
        assert_eq!(b.order_move(&[1], 6, 6, false), 1);
        let mut via_ramp = false;
        for _ in 0..180 {
            b.tick();
            let u = b.units[0];
            via_ramp |= u.y == 1 && u.x >= 5;
            if b.unit_on_bridge(1) {
                assert!(via_ramp);
            }
        }
        assert!(via_ramp);
        assert_eq!((b.units[0].x, b.units[0].y), (6, 6));
        assert!(b.unit_on_bridge(1));
        assert_eq!(b.player_order_target(1), None);
        assert_eq!(b.order_stop(&[1]), 1);
    }
}

#[test]
fn hover_underpass_remains_open_for_transit_and_stop_does_not_cancel_waypoints() {
    let mut b = hover_span(&[(2, 6), (2, 8)]);
    assert_eq!(b.order_move(&[1], 10, 6, false), 1);
    assert_eq!(b.order_move(&[1], 10, 8, true), 1);
    let mut crossed = false;
    for _ in 0..100 {
        b.tick();
        if b.units[0].x == 6 && !crossed {
            assert!(!b.unit_on_bridge(1));
            assert_eq!(b.order_stop(&[1, 2]), 1);
            assert_eq!(b.unit_order_depth(1), 1);
            assert_eq!(b.agents[0].order, super::super::Order::Move { x: 10, y: 6 });
            crossed = true;
        }
    }
    assert!(crossed);
    assert_eq!((b.units[0].x, b.units[0].y), (10, 8));
    assert_eq!(b.order_stop(&[1]), 1);
}

#[test]
fn hover_group_keeps_slots_on_the_clicked_level_and_respects_closed_decks() {
    let mut b = hover_span(&[(1, 4), (2, 4), (1, 5), (2, 5), (1, 6), (2, 6)]);
    let ids = [1, 2, 3, 4, 5, 6];
    assert_eq!(b.order_move(&ids, 4, 6, false), 6);
    assert!(b.dests.iter().all(|&(x, _)| x < 5));
    for i in 0..6 {
        assert!(!b.dests[..i].contains(&b.dests[i]));
    }
    for _ in 0..120 {
        b.tick();
    }
    assert!(b.units.iter().all(|u| u.x < 5 && b.order_idle(u.id)));
    assert_eq!(b.order_move(&ids, 5, 6, false), 6);
    assert!(b.dests.iter().all(|&(x, y)| {
        b.terrain_grid()
            .unwrap()
            .get(x, y)
            .unwrap()
            .is_high_bridge()
    }));
    let mut speeds = LandSpeeds::default();
    speeds.set(LandKind::Road, SpeedClass::Hover, 0);
    b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
    assert_eq!(b.move_surface(5, 6, MOBILITY_AMPHIBIOUS, Some(1)), None);
    let mut b = hover_span(&[(2, 6)]);
    assert_eq!(b.order_move(&[1], 5, 6, false), 1);
    b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
    assert_eq!(b.ground_step((2, 6), (5, 6), 1), None);
    assert_eq!(b.order_move(&[1], 10, 6, false), 1);
    assert_eq!(b.ground_step((2, 6), (10, 6), 1), Some((3, 6)));
    assert!(!b.last_path_on_bridge());
}

#[test]
fn land_group_at_a_bridge_edge_never_spills_onto_the_connected_lower_road() {
    // Both roads are reachable through the ramp. A lower cell one step off
    // the side of the deck is not a slot in the formation on top.
    for kind in [KIND_INFANTRY, KIND_TANK] {
        let members = (1..=5)
            .map(|id| Unit {
                y: id as i32 + 3,
                ..unit(id, 2, kind)
            })
            .collect();
        let mut b = Battle::new(14, 12, members, vec![false; 168]);
        b.set_campaign(true);
        let mut g = Grid::default();
        g.resize(14, 12);
        for x in 1..=8 {
            g.get_mut(x, 1).unwrap().z = x.min(4) as u8;
        }
        for y in 2..=9 {
            for x in 5..=7 {
                assert!(g.set_bridge(x, y, BridgeDeck::High, 4, Some(LandKind::Road)));
            }
        }
        assert!(b.bind_terrain(g));
        let ids = [1, 2, 3, 4, 5];
        assert_eq!(b.order_move(&ids, 7, 6, false), 5);
        assert_eq!(b.dests.len(), ids.len());
        for (n, &(x, y)) in b.dests.iter().enumerate() {
            assert!(!b.dests[..n].contains(&(x, y)));
            assert!(
                b.terrain_grid()
                    .unwrap()
                    .get(x, y)
                    .unwrap()
                    .is_high_bridge()
            );
        }
    }
}

#[test]
fn disconnected_road_rejects_a_click_but_leaves_the_underpass_open() {
    let mut b = Battle::new(5, 1, vec![unit(1, 0, KIND_TANK)], vec![false; 5]);
    b.set_campaign(true);
    let mut g = Grid::default();
    g.resize(5, 1);
    assert!(g.set_bridge(2, 0, BridgeDeck::High, 4, Some(LandKind::Road)));
    assert!(b.bind_terrain(g));
    assert_eq!(b.order_move(&[1], 4, 0, false), 1);
    assert_eq!(b.order_move(&[1], 2, 0, false), 0);
    for _ in 0..64 {
        b.tick();
        assert!(!b.unit_on_bridge(1));
    }
    assert_eq!((b.units[0].x, b.units[0].y), (4, 0));
}
