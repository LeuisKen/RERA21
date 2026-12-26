use super::*;

fn crossing(high: bool) -> Battle {
    use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
    let mut b = Battle::new(
        9,
        7,
        (1..=3)
            .map(|id| Unit {
                id,
                x: 4,
                y: id as i32 + 1,
                hp: 100,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
            })
            .collect(),
        alloc::vec![false; 63],
    );
    b.set_campaign(true);
    let mut g = Grid::default();
    g.resize(9, 7);
    let mut water = alloc::vec![false; 63];
    for y in 0..7 {
        for x in 3..=5 {
            g.get_mut(x, y).unwrap().land = LandKind::Water;
            water[(9 * y + x) as usize] = true;
        }
    }
    b.set_surfaces(water, alloc::vec![false; 63]);
    assert!(b.bind_terrain(g));
    if high {
        b.field_seed_bridges(&[(3, 3, 24, 0), (4, 3, 24, 0), (5, 3, 24, 0)], 1500);
    } else {
        b.field_seed_bridges(&[(3, 3, 94, 1), (4, 3, 74, 1), (5, 3, 92, 1)], 1500);
    }
    b
}

#[test]
fn low_span_sabotage_leaves_both_ramps_and_can_only_fire_once() {
    let mut b = crossing(false);
    b.configure_bridge_damage(true, 1500);
    assert!(b.can_sabotage_span(1, 3));
    b.sabotage_bridge(1, 3);
    assert!(!b.can_sabotage_span(1, 3));
    assert!(b.field_bridge_overlay(3, 3).unwrap().2);
    assert!(!b.field_bridge_overlay(4, 3).unwrap().2);
    assert!(b.field_bridge_overlay(5, 3).unwrap().2);
    assert_eq!(b.field_repair_bridge(1, 3, 1500), 1);
    assert!(b.can_sabotage_span(1, 3));
}

#[test]
fn low_bridge_uses_own_mobility_on_collapse_and_restoration() {
    let mut b = crossing(false);
    assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
    assert!(b.set_loco_bridge(1, true));
    assert!(b.set_loco_bridge(2, true));
    assert!(b.set_mobility(3, MOBILITY_WATER));
    assert!(b.field_destroy_bridge_at(4, 3));
    assert_eq!(b.units[0].hp, 100);
    assert!(!b.unit_on_bridge(1));
    assert_eq!(b.units[1].hp, 0);
    assert_eq!(b.units[2].hp, 100);
    assert_eq!(b.field_repair_bridge(1, 3, 1500), 1);
    assert!(b.unit_on_bridge(1));
    assert_eq!(b.units[2].hp, 0);
    assert!(!b.field_bridge_repairable(1, 3));
}

#[test]
fn high_bridge_repair_displaces_large_idle_ship_and_skips_aircraft() {
    let mut b = crossing(true);
    assert!(b.set_mobility(1, MOBILITY_WATER));
    assert!(b.configure_quarters(
        1,
        crate::battle::Quarters {
            too_big_to_fit_under_bridge: true,
            ..Default::default()
        }
    ));
    assert!(b.set_loco_bridge(2, true));
    assert!(b.set_mobility(3, MOBILITY_FLY));
    assert!(b.field_destroy_bridge_at(4, 3));
    assert_eq!(b.units[0].hp, 100);
    assert_eq!(b.units[1].hp, 100);
    assert_eq!(b.bridge_fall_height(2), Some(416));
    assert_eq!(b.units[2].hp, 100);
    assert_eq!(b.field_repair_bridge(1, 3, 1500), 1);
    assert!(matches!(b.agents[0].order, Order::Move { .. }));
    assert_eq!(b.units[2].hp, 100);
    assert_eq!(b.agents[2].order, Order::Idle);
}

#[test]
fn high_bridge_live_descent_keeps_health_and_id_without_occupancy_until_touchdown() {
    use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
    let mut b = Battle::new(
        5,
        3,
        alloc::vec![
            Unit {
                id: 1,
                x: 2,
                y: 1,
                hp: 6000,
                side: SIDE_PLAYER,
                kind: KIND_TANK
            },
            Unit {
                id: 2,
                x: 2,
                y: 1,
                hp: 5282,
                side: SIDE_PLAYER,
                kind: KIND_TANK
            },
        ],
        alloc::vec![false; 15],
    );
    b.set_campaign(true);
    assert!(b.field_add_bridge(2, 1, 24, 1500));
    assert!(b.set_loco_bridge(2, true));
    b.move_to(&[2], 3, 1);
    assert!(b.field_destroy_bridge_at(2, 1));
    assert_eq!(b.units[0].hp, 0);
    assert_eq!(b.units[1].hp, 5282);
    assert_eq!(b.bridge_fall_height(2), Some(416));
    assert!(b.bridge_falls().eq([2]));
    b.rebuild_occupancy();
    assert_eq!((b.deck_mark(7, false), b.deck_mark(7, true)), (0, 0));
    for elapsed in 1u32..30 {
        b.move_to(&[2], 4, 1);
        b.tick();
        let u = b.units[b.index_of(2).unwrap()];
        assert_eq!((u.x, u.y, u.hp), (2, 1, 5282));
        assert_eq!(
            b.bridge_fall_height(2),
            Some(416 - elapsed * (elapsed - 1) / 2)
        );
        assert_eq!(b.air_height(2), 0);
        assert!(b.agents[0].order == Order::Idle);
        assert!(!b.set_mobility(2, MOBILITY_FLY));
        assert_eq!(b.deck_mark(7, false), 0);
    }
    b.tick();
    assert!(b.index_of(2).is_none());
    assert_eq!(b.bridge_fall_height(2), None);
    assert!(b.field.bridges.falls.is_empty());
}

#[test]
fn high_bridge_material_hits_three_lanes_but_not_structure_or_neighbour_section() {
    use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
    let coords = [(4, 1), (4, 2), (4, 3), (4, 4), (4, 5), (5, 3)];
    let mut b = Battle::new(
        9,
        7,
        coords
            .into_iter()
            .enumerate()
            .map(|(n, (x, y))| Unit {
                id: (n + 1) as u32,
                x,
                y,
                hp: 6000,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
            })
            .collect(),
        alloc::vec![false; 63],
    );
    b.set_campaign(true);
    let mut g = Grid::default();
    g.resize(9, 7);
    assert!(b.bind_terrain(g));
    b.field_seed_bridges(&[(3, 3, 24, 0), (4, 3, 24, 0), (5, 3, 24, 0)], 1500);
    assert!(b.field_destroy_bridge_at(4, 3));
    assert_eq!(
        b.units.iter().map(|u| u.hp).collect::<Vec<_>>(),
        [6000, 0, 0, 0, 6000, 6000]
    );
    assert!(b.field.bridges.falls.is_empty());
}

#[test]
fn early_loss_during_bridge_fall_does_not_repeat_touchdown_or_reserve_a_cell() {
    use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
    let mut b = Battle::new(
        3,
        1,
        alloc::vec![Unit {
            id: 5,
            x: 1,
            y: 0,
            hp: 100,
            side: SIDE_PLAYER,
            kind: KIND_TANK
        },],
        alloc::vec![false; 3],
    );
    b.set_campaign(true);
    assert!(b.field_add_bridge(1, 0, 24, 1500));
    assert!(b.set_loco_bridge(5, true));
    assert!(b.field_destroy_bridge_at(1, 0));
    assert_eq!(b.bridge_fall_height(5), Some(416));
    b.units[0].hp = 0;
    b.tick();
    assert_eq!(b.bridge_fall_height(5), None);
    assert!(b.field.bridges.falls.is_empty());
    assert_eq!(b.deck_mark(1, false), 0);
}

#[test]
fn a_blocking_structure_prevents_restoring_a_missing_section() {
    use crate::battle::{SIDE_NEUTRAL, Unit};
    let mut b = crossing(true);
    assert!(b.field_destroy_bridge_at(4, 3));
    b.units[1] = Unit {
        id: 2,
        x: 4,
        y: 3,
        hp: 800,
        side: SIDE_NEUTRAL,
        kind: KIND_BASE,
    };
    b.rebuild_occupancy();
    assert!(!b.field_bridge_repairable(1, 3));
    assert_eq!(b.field_repair_bridge(1, 3, 1500), 0);
}

#[test]
fn large_bridge_sets_reuse_slots_after_damage() {
    let mut bridges = Bridges::default();
    let wood = overlay_ids::LOW_WOOD_MIN;
    for i in 0..1152 {
        assert_eq!(bridges.upsert(i * 3, 0, wood, 50, false), Some(i as usize));
    }
    for _ in 0..4 {
        assert!(bridges.destroy_piece(1030));
        assert_eq!(bridges.piece_at(3090, 0), None);
        assert_eq!(bridges.upsert(3090, 0, wood, 50, false), Some(1030));
        assert_eq!(bridges.pieces().len(), 1152);
    }
}
