//! Ground contact must follow the vehicle, even while the next tile is reserved.
use rera21_sim::battle::{
    Battle, KIND_BASE, KIND_TANK, LocomotorKind, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitSpec,
};
use rera21_sim::map::terrain::{BridgeDeck, Grid, LandKind};

fn fixture(start: i32) -> Battle {
    let tank = Unit {
        id: 1,
        x: start,
        y: 1,
        kind: KIND_TANK,
        side: SIDE_PLAYER,
        hp: 100,
    };
    let base = Unit {
        id: 2,
        x: 9,
        y: 2,
        kind: KIND_BASE,
        side: SIDE_ENEMY,
        hp: 100,
    };
    let mut battle = Battle::new(10, 3, vec![tank, base], vec![false; 30]);
    let mut terrain = Grid::default();
    terrain.resize(10, 3);
    for x in 0..10 {
        for y in 0..3 {
            let c = terrain.get_mut(x, y).unwrap();
            c.land = LandKind::from_terrain_byte(13);
            c.terrain = 13;
            c.ramp = if (3..=6).contains(&x) { 3 } else { 0 };
            c.z = (6_i32 - x).clamp(0, 4) as u8;
        }
    }
    assert!(battle.bind_terrain(terrain));
    assert!(battle.configure_locomotor(1, LocomotorKind::Drive));
    assert!(battle.configure_motion(1, 65));
    let spec = UnitSpec {
        max_hp: 100,
        targets: 0,
        range_256: 0,
        damage: 0,
        rof: 1,
        speed: 7,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    assert!(battle.configure(1, spec));
    assert!(battle.configure_body_turn(1, 225));
    assert!(battle.seed_body_yaw(1, 192));
    battle
}

#[test]
fn settled_vehicles_use_their_supporting_layer_and_only_ground_drives_bank() {
    let mut battle = fixture(4);
    assert_eq!(battle.vehicle_surfaces_at(0), [3; 4]);
    assert!(battle.set_terrain_bridge(4, 1, BridgeDeck::High, 4, Some(LandKind::Road)));
    assert_eq!(battle.vehicle_surfaces_at(0), [3; 4]);
    assert!(battle.set_unit_on_bridge(1, true));
    assert_eq!(battle.vehicle_surfaces_at(0), [0; 4]);
    assert!(battle.set_unit_on_bridge(1, false));
    for kind in [
        LocomotorKind::Jumpjet,
        LocomotorKind::Hover,
        LocomotorKind::Winged,
    ] {
        assert!(battle.configure_locomotor(1, kind));
        assert_eq!(battle.vehicle_surfaces_at(0), [0; 4]);
    }
}

#[test]
fn batched_steps_keep_both_ramp_edges_without_restarting_on_the_same_grade() {
    let mut battle = fixture(7);
    battle.move_to(&[1], 2, 1);
    let mut samples = Vec::new();
    for _ in 0..90 {
        battle.tick();
        let row = battle.vehicle_surfaces_at(0);
        if samples.last() != Some(&row) {
            samples.push(row);
        }
    }
    assert_eq!(
        samples,
        [
            [0; 4],
            [3, 0, 0, 0],
            [3, 3, 0, 0],
            [3, 3, 3, 0],
            [3; 4],
            [0, 3, 3, 3],
            [0, 0, 3, 3],
            [0, 0, 0, 3],
            [0; 4]
        ]
    );
    assert_eq!(battle.units()[0].x, 2);
    let mut sparse = fixture(7);
    sparse.move_to(&[1], 2, 1);
    for _ in 0..8 {
        sparse.tick();
    }
    let snapshot = sparse.vehicle_surfaces_at(0);
    assert_eq!(snapshot, sparse.vehicle_surfaces_at(0));
    assert_eq!(snapshot, [3, 3, 3, 3]);
}
