use super::*;
use crate::battle::{
    KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp,
};
use crate::map::terrain::Grid as TerrainGrid;
use alloc::vec;
use alloc::vec::Vec;

#[test]
fn random_crate_draws_once_on_entry_before_expiry() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
        ],
        vec![false; 8],
    );
    b.field_set_powerups(&[money_weight()]);
    let initial = b.field.crates.rng;
    assert!(b.field_spawn_random_crate(1, 0, false, false));
    assert_eq!(b.field.crates.rng, initial);
    assert_eq!(b.field_crates()[0].kind, None);
    b.field.crates.crates[0].ticks_left = 1;
    b.move_to(&[1], 1, 0);
    b.tick();
    assert!(b.field_crates().is_empty());
    let mut grants = Vec::new();
    b.field_drain_crate_grants(&mut grants);
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].kind, PowerupKind::Money);
    assert!((1000..=1900).contains(&grants[0].data));
    let after = b.field.crates.rng;
    assert_ne!(after, initial);
    b.tick();
    b.field_drain_crate_grants(&mut grants);
    assert_eq!(grants.len(), 1);
    assert_eq!(b.field.crates.rng, after);
}

#[test]
fn crate_teleport_claims_only_the_arrival_tile_without_a_field_tick() {
    use crate::battle::{ChronoRules, LocoStep, LocomotorKind};
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
        ],
        vec![false; 8],
    );
    assert!(b.configure_locomotor(1, LocomotorKind::Chrono));
    assert!(b.field_seed_crate(1, 0, Some(PowerupKind::Money), false, Some(123)));
    assert!(b.field_seed_crate(5, 0, Some(PowerupKind::Money), false, Some(456)));
    assert_eq!(
        b.chrono_move_to(1, 5, 0, ChronoRules::default(), false),
        LocoStep::Teleported { x: 5, y: 0 }
    );
    let mut grants = Vec::new();
    b.field_drain_crate_grants(&mut grants);
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].data, 456);
    assert_eq!(b.field_peek_crate(1, 0), Some(PowerupKind::Money));
    assert_eq!(b.field_peek_crate(5, 0), None);
}

#[test]
fn lethal_crate_does_not_commit_the_collectors_stride() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
        ],
        vec![false; 8],
    );
    assert!(b.field_spawn_crate(1, 0, PowerupKind::Explosion, i32::MAX, false, false));
    b.move_to(&[1], 2, 0);
    // Inspect the rejected step before the end-of-tick casualty sweep.
    b.resolve_movement();
    assert!(b.field_crates().is_empty());
    assert_eq!(b.units()[0].hp, 0);
    assert_eq!(b.units()[0].x, 0);
    b.tick();
    assert!(b.index_of(1).is_none());
}

#[test]
fn vehicle_reward_occupies_the_prize_cell_before_the_collecting_stride() {
    let units = vec![
        u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
        u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
    ];
    let mut battle = Battle::new(8, 1, units, vec![false; 8]);
    assert!(battle.field_seed_crate(1, 0, Some(PowerupKind::Unit), false, None));
    assert!(battle.field_seed_crate(2, 0, Some(PowerupKind::Money), false, Some(120)));
    battle.move_to(&[1], 1, 0);
    battle.tick();
    assert_eq!(battle.units()[0].x, 0);
    assert_eq!(battle.field_peek_crate(1, 0), None);
    assert_eq!(battle.field_peek_crate(2, 0), Some(PowerupKind::Money));
    let mut grants = Vec::new();
    battle.field_drain_crate_grants(&mut grants);
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].kind, PowerupKind::Unit);
    assert!(battle.reinforce(u(3, SIDE_PLAYER, KIND_TANK, 1, 0)));
    battle.field_finish_unit_reward(grants[0], true);
    battle.tick();
    assert_eq!(battle.units()[0].x, 0);
    assert_eq!(battle.units()[2].x, 1);
}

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

fn money_weight() -> PowerupWeight {
    PowerupWeight {
        kind: PowerupKind::Money,
        shares: 1,
        water_ok: true,
        data: 1000,
    }
}

fn explosion_weight() -> PowerupWeight {
    PowerupWeight {
        kind: PowerupKind::Explosion,
        shares: 1,
        water_ok: true,
        data: 500,
    }
}

#[test]
fn global_bounds_apply_to_player_count_and_every_supported_weight() {
    let mut crates = Crates::default();
    crates.set_rules(CrateRules {
        minimum: 3,
        maximum: 180,
        ..CrateRules::default()
    });
    for (humans, expected) in [(160, 160), (255, 180), (1, 3)] {
        crates.configure(humans, true, 11);
        assert_eq!(crates.min_crates(), expected);
    }
    let mut weights = vec![money_weight(); 40];
    weights.push(explosion_weight());
    crates.set_weights(&weights);
    assert_eq!(crates.weights, weights);
    for x in 0..180 {
        assert!(crates.spawn_random_at(x, 0, false, false));
    }
    assert!(!crates.spawn_random_at(180, 0, false, false));
    let mut crates = Crates::default();
    crates.set_rules(CrateRules {
        maximum: 0,
        ..CrateRules::default()
    });
    assert_eq!(crates.min_crates(), 0);
    assert!(!crates.spawn_random_at(0, 0, false, false));
}

/// Occupied tank cell must not receive a random crate (turret (1,1) underfoot fix).
#[test]
fn random_spawn_skips_occupied_ground_cell() {
    let mut b = Battle::new(
        4,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 3, 3),
        ],
        vec![false; 16],
    );
    b.field_configure_crates(CrateRules::default(), 1, true, 0xC7A7E);
    b.field_set_powerups(&[explosion_weight()]);
    let hp_before = b.units[0].hp;
    b.tick_field();
    assert!(
        b.field_peek_crate(1, 1).is_none(),
        "crate must not land under the tank at (1,1)"
    );
    assert_eq!(
        b.units[0].hp, hp_before,
        "explosion crate underfoot must not kill the tank"
    );
    assert!(
        !b.field_crates().is_empty(),
        "generator should still place a crate on a free cell"
    );
}

/// Building footprint cells painted into occupancy block placement.
#[test]
fn building_footprint_blocks_crate_placement() {
    let mut b = Battle::new(
        6,
        6,
        vec![u(1, SIDE_PLAYER, KIND_BASE, 2, 2)],
        vec![false; 36],
    );
    assert!(b.reserve_structure(1, 2, 2));
    b.ensure_occupancy();
    let mut occupants = Vec::new();
    b.collect_ground_square(0, 0, u8::MAX, &mut occupants);
    assert_eq!(
        occupants,
        [1],
        "a multi-cell building contributes only once"
    );
    assert!(
        !b.crate_cell_ok(2, 2) && !b.crate_cell_ok(3, 2) && !b.crate_cell_ok(2, 3),
        "footprint cells must reject crates"
    );
    assert!(
        b.crate_cell_ok(0, 0),
        "clear cell outside footprint stays placeable"
    );
    // Scripted fixed-point API: origin blocked → radius-3 lands off the pad.
    assert!(
        b.field_spawn_crate(2, 2, PowerupKind::Money, 500, false, false),
        "scripted API keeps working via radial fallback"
    );
    assert!(
        b.field_peek_crate(2, 2).is_none(),
        "footprint origin must stay empty"
    );
    let placed = b.field_crates()[0];
    let on_pad = (i32::from(placed.x) >= 2 && i32::from(placed.x) <= 3)
        && (i32::from(placed.y) >= 2 && i32::from(placed.y) <= 3);
    assert!(!on_pad, "relocated crate must sit outside the footprint");
}

/// Infantry sub-cell holders occupy the tile for crate placement.
#[test]
fn infantry_sub_cells_block_crate() {
    let mut b = Battle::new(
        3,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        ],
        vec![false; 9],
    );
    for unit in &mut b.units {
        unit.x = 1;
        unit.y = 1;
    }
    b.occ_dirty = true;
    b.ensure_occupancy();
    assert!(
        !b.crate_cell_ok(1, 1),
        "shared infantry cell must block crates"
    );
    assert!(
        b.crate_cell_ok(0, 0),
        "vacated cell must accept crates after occupancy rebuild"
    );
}

/// No placeable cell → random fill spawns nothing (empty-tile fallback fails).
#[test]
fn no_empty_tile_yields_no_random_crate() {
    let mut b = Battle::new(
        2,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(3, SIDE_ENEMY, KIND_TANK, 0, 1),
            u(4, SIDE_ENEMY, KIND_TANK, 1, 1),
        ],
        vec![false; 4],
    );
    b.field_configure_crates(CrateRules::default(), 1, true, 0xC7A7E);
    b.field_set_powerups(&[money_weight()]);
    b.tick_field();
    assert!(
        b.field_crates().is_empty(),
        "full occupancy must leave the map without crates"
    );
    assert!(b.resolve_crate_tile(0, 0, SCRIPT_CRATE_RADIUS).is_none());
}

/// Air-layer units do not count as ground objects for canPlace.
#[test]
fn air_unit_does_not_block_crate() {
    let mut b = Battle::new(
        3,
        3,
        vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
        vec![false; 9],
    );
    assert!(b.set_mobility(1, MOBILITY_FLY));
    assert!(
        b.crate_cell_ok(1, 1),
        "flying unit must not block ground crate placement"
    );
    assert!(b.field_spawn_crate(1, 1, PowerupKind::Money, 200, false, false));
    assert_eq!(b.field_peek_crate(1, 1), Some(PowerupKind::Money));
}

/// Unplayable mask cells are outside battlefield bounds for crates.
#[test]
fn playable_mask_enforces_battlefield_bounds() {
    let mut b = Battle::new(3, 3, Vec::new(), vec![false; 9]);
    let mut mask = vec![true; 9];
    mask[4] = false; // (1,1)
    assert!(b.set_playable(mask));
    assert!(!b.crate_cell_ok(1, 1));
    assert!(b.crate_cell_ok(0, 0));
}

/// Shore / Beach terrain rejects crates even when amphibious-passable.
#[test]
fn beach_terrain_rejects_crate() {
    let mut b = Battle::new(2, 2, Vec::new(), vec![false; 4]);
    let mut g = TerrainGrid::default();
    g.resize(2, 2);
    g.cells_mut()[0].land = LandKind::Clear;
    g.cells_mut()[1].land = LandKind::Beach;
    assert!(b.bind_terrain(g));
    assert!(b.crate_cell_ok(0, 0));
    assert!(!b.crate_cell_ok(1, 0));
}

/// Scripted fixed-point entry still places on a free cell without relocating.
#[test]
fn scripted_spawn_keeps_exact_free_cell() {
    let mut b = Battle::new(4, 4, Vec::new(), vec![false; 16]);
    assert!(b.field_spawn_crate(2, 1, PowerupKind::Reveal, 0, false, false));
    assert_eq!(b.field_peek_crate(2, 1), Some(PowerupKind::Reveal));
    assert_eq!(b.field_crates().len(), 1);
}
