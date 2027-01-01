use super::super::{
    CampaignEvent, Demolition, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, Order,
    Quarters, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, default_hp,
    maneuvers::Maneuver,
};
use super::*;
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
    vec![false; (w * h) as usize]
}

fn shelter(cap: u8) -> Quarters {
    Quarters {
        capacity: cap,
        red_percent: 25,
        ..Quarters::default()
    }
}

fn walking_planter(delay: u32) -> Battle {
    walking_planter_at(delay, 8, 3)
}

fn walking_planter_at(delay: u32, x: i32, y: i32) -> Battle {
    let mut b = Battle::new(
        12,
        7,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, x, y),
            u(2, SIDE_ENEMY, KIND_BASE, 3, 2),
        ],
        open_map(12, 7),
    );
    b.set_campaign(true);
    b.seed_scenario(3);
    assert!(b.reserve_structure(2, 3, 2));
    assert!(b.configure(
        1,
        super::super::UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 6,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    ));
    // Unbound campaign bases have a defensive weapon. A power plant
    // is unarmed, so bind its actual attack capability explicitly.
    let building = super::super::UnitSpec {
        max_hp: default_hp(KIND_BASE),
        speed: 0,
        ..b.agents[0].spec.unwrap()
    };
    assert!(b.configure(2, building));
    assert!(!b.has_weapon(1));
    assert!(b.configure_motion(1, 100));
    b.seed_infantry_spots(&[(1, 4)]);
    assert!(b.configure_c4(1, Some(delay), false));
    assert!(b.configure_c4(2, None, true));
    b.attack(&[1], 2);
    b
}

#[test]
fn sabotage_approaches_the_repair_dock_only_when_it_is_an_interior_pad() {
    use crate::battle::{AirfieldSlot, UnitAbilityBind};
    for (repair, east, expected) in [
        (true, 384, (6, 3)),
        (true, -384, (3, 3)),
        (true, 0, (5, 3)),
        (false, 384, (5, 4)),
        (true, 768, (5, 4)),
    ] {
        let mut b = walking_planter_at(27, 4, 6);
        assert!(b.reserve_structure(2, 4, 4));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                unit_repair: repair,
                ..Default::default()
            }
        ));
        b.configure_driveway(
            2,
            None,
            Some(AirfieldSlot {
                x: east,
                y: -128,
                z: 0,
            }),
            0,
        );
        assert_eq!(b.entry_goal(1), expected);
        assert_eq!(b.c4_goal(0, 1), Some(expected));
        assert_eq!(b.building_ingress_step(0), Some((expected.0.min(5), 5)));
    }
}

#[test]
fn exposed_dock_resumes_along_the_perimeter_after_planting() {
    use crate::battle::{AirfieldSlot, UnitAbilityBind};
    for (x, y) in [(1, 5), (6, 6)] {
        let mut b = walking_planter_at(27, x, y);
        assert!(b.reserve_structure(2, 4, 4));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                unit_repair: true,
                ..Default::default()
            }
        ));
        b.configure_driveway(
            2,
            None,
            Some(AirfieldSlot {
                x: 384,
                y: -128,
                z: 0,
            }),
            0,
        );
        let mut charged = None;
        let mut exited = false;
        for _ in 0..150 {
            b.tick();
            if b.charged(2) {
                charged.get_or_insert(b.tick_count());
                exited |= !b.on_shelter_footprint(0, 1);
            }
            if b.index_of(2).is_none() {
                break;
            }
        }
        assert!(exited);
        assert_eq!(b.tick_count(), charged.unwrap() + 26);
        assert!(b.index_of(2).is_none());
    }
}

#[test]
fn promoted_infantry_uses_scenario_fuse_and_receives_demolition_credit() {
    use crate::battle::{UnitAbilityBind, VeteranLevel};
    let mut b = walking_planter(27);
    assert!(b.configure_c4(1, None, false));
    let mut globals = *b.ability_globals();
    globals.c4_delay_ticks = 27;
    b.set_ability_globals(globals);
    let infantry = UnitAbilityBind {
        cost: 100,
        trainable: true,
        veteran_bits: super::super::ability_bits::C4,
        ..Default::default()
    };
    assert!(b.configure_abilities(1, infantry));
    assert!(b.configure_abilities(
        2,
        UnitAbilityBind {
            cost: 300,
            ..Default::default()
        }
    ));
    assert!(!b.c4_pair(0, 1));
    assert!(b.abilities_promote(1, 1));
    assert!(b.configure_abilities(1, infantry));
    assert!(b.c4_pair(0, 1));
    b.attack(&[1], 2);
    let mut planted = false;
    for _ in 0..120 {
        b.tick();
        if b.charged(2) {
            let target = b.index_of(2).unwrap();
            if !planted {
                assert_eq!(b.agents[target].charge_until, Some(b.tick + 26));
                planted = true;
            }
        }
        if b.index_of(2).is_none() {
            break;
        }
    }
    assert!(planted && b.index_of(2).is_none());
    assert_eq!(b.veteran_level(1), Some(VeteranLevel::Elite));
    assert_eq!(b.demolition_delay(0), Some(27));
}

#[test]
fn protecting_a_charged_building_removes_the_fuse() {
    let mut battle = walking_planter(27);
    for _ in 0..56 {
        battle.tick();
    }
    assert!(battle.charged(2));
    battle.apply_curtain(2, 3, true);
    assert!(!battle.charged(2));
    for _ in 0..25 {
        battle.tick();
    }
    assert!(battle.units().iter().any(|u| u.id == 2 && u.hp > 0));
}

#[test]
fn planted_charge_flashes_on_its_own_clock_and_defuse_clears_it() {
    let mut b = walking_planter(27);
    for frame in 1..=79 {
        b.tick();
        let expected = (54..67).contains(&frame) && (67 - frame) & 2 != 0;
        assert_eq!(
            b.flashing_charges().next(),
            expected.then_some(2),
            "tick {frame}"
        );
    }
    let mut b = walking_planter(27);
    for _ in 0..56 {
        b.tick();
    }
    assert_eq!(b.flashing_charges().next(), Some(2));
    assert!(b.clear_charge(2));
    assert_eq!(b.flashing_charges().next(), None);
}

#[test]
fn planting_rearms_the_bound_secondary_only() {
    let mut b = walking_planter(27);
    let mut rng = b.scenario_rng.clone();
    b.rearm_after_sabotage(0);
    assert_eq!(b.agents[0].cooldown, 1);
    assert_eq!(b.scenario_rng, rng);
    b.agents[0].spec.as_mut().unwrap().secondary = Some(super::super::WeaponSpec {
        targets: 1,
        range_256: 256,
        damage: 100,
        rof: 50,
        verses: [1000; 11],
    });
    b.rearm_after_sabotage(0);
    assert_eq!(u32::from(b.agents[0].cooldown), rng.range(3..=5));
    assert_eq!(b.scenario_rng, rng);
}

#[test]
fn sabotage_visit_precedes_first_spot_and_is_not_drawn_twice() {
    for seed in 1..=16 {
        let mut b = walking_planter(27);
        b.seed_scenario(seed);
        b.set_sabotage_ticks(14);
        b.seed_infantry_spots(&[(1, 0)]);
        b.tick = 1;
        let mut rng = b.scenario_rng.clone();
        let next = 15 + rng.range(0..=2);
        let spot = match rng.range(0..=3) {
            2 => 3,
            3 => 4,
            _ => 2,
        };
        b.tick_cooldowns();
        b.resolve_movement();
        assert_eq!(b.agents[0].scan.visit, next);
        assert_eq!(b.unit_sub_cell(1), Some(spot));
        b.plant_c4(0, 1);
        assert_eq!(b.scenario_rng, rng);
    }
}

#[test]
fn amphibious_foot_approach_uses_full_stride_on_admitted_ground() {
    use crate::map::terrain::{Grid, LandKind, LandSpeeds, SpeedClass};
    let mut b = walking_planter(27);
    let mut grid = Grid::default();
    grid.resize(12, 7);
    let mut speeds = LandSpeeds::default();
    speeds.set(LandKind::Rough, SpeedClass::Amphibious, 800);
    grid.set_land_speeds(speeds);
    for cell in grid.cells_mut() {
        cell.land = LandKind::Rough;
    }
    assert!(b.bind_terrain(grid));
    assert!(b.configure_speed_class(1, Some(SpeedClass::Amphibious)));
    assert_eq!(b.tile_speed_permille(0), 800);
    for (tick, x) in [(1, 7), (18, 7), (19, 6), (37, 5)] {
        while b.tick_count() < tick {
            b.tick();
        }
        assert_eq!((b.units[0].x, b.units[0].y), (x, 3));
    }
}

#[test]
fn sabotage_nearby_search_rotates_by_frame_and_keeps_the_fallback_draw() {
    // The caster stands on the lower right part of a two-wide
    // foundation. The candidates follow the perimeter visitor order.
    let square = [(3, 4), (4, 4), (5, 2), (5, 4), (5, 3)];
    let wide = [(3, 4), (4, 4), (5, 4)];
    for (width, exits) in [(2, square.as_slice()), (3, wide.as_slice())] {
        for frame in 0..exits.len() * 2 {
            let mut b = walking_planter(27);
            assert!(b.reserve_structure(2, width, 2));
            b.units[0].x = 4;
            b.rebuild_occupancy();
            b.tick = frame as u32 + 1;
            b.agents[0].scan.visit = b.tick + 1;
            let mut rng = b.scenario_rng.clone();
            let _ = rng.range(0..=4);
            assert_eq!(
                b.start_c4_retreat(0, 1, false),
                Some(exits[frame % exits.len()])
            );
            assert_eq!(b.scenario_rng, rng);
            assert!(matches!(
                b.agents[0].maneuver,
                Maneuver::C4Retreat {
                    leg: C4Leg::Sabotage,
                    ..
                }
            ));
            assert!(b.player_order_target(1).is_none());
        }
    }
}

#[test]
fn nearby_scatter_walks_on_reservation_but_approach_and_directed_scatter_wait() {
    // Cover both signed rounding directions for a diagonal stride.
    for (width, cycle, slot, first_x, step_x, duration) in
        [(2, 5, 3, 5, 10, 26u16), (3, 3, 0, 3, -11, 25u16)]
    {
        let mut b = walking_planter_at(120, 4, 4);
        assert!(b.reserve_structure(2, width, 2));
        b.seed_infantry_spots(&[(1, 2)]);
        let position = |b: &Battle| b.surface_position(1).unwrap().0;
        let occupant = |b: &Battle, x, y| b.occ_subs.sub_slots(x, y).and_then(|s| s.get(2));
        let start = position(&b);
        b.tick();
        assert_eq!(position(&b), start);
        assert_eq!(b.stride_age(1), 0);
        assert_eq!(occupant(&b, 4, 3), Some(1));
        for _ in 0..b.stride_ticks(1) {
            b.tick();
        }
        assert!(b.charged(2));
        assert_eq!(b.agents[0].maneuver, Maneuver::C4Planted);
        let origin = position(&b);

        // Pick the nearby search phase, leaving both the walk and
        // subsequent direction choice to the normal simulation.
        let wait = (slot + cycle - b.tick % cycle) % cycle;
        b.agents[0].scan.visit = b.tick + wait + 1;
        for _ in 0..wait {
            b.tick();
            assert_eq!(position(&b), origin);
        }
        b.tick();
        assert_eq!(occupant(&b, 4, 3), None);
        assert_eq!(occupant(&b, first_x, 4), Some(1));
        assert_eq!(b.stride_ticks(1), duration);
        assert_eq!(b.stride_age(1), 1);
        assert_eq!(
            b.agents[0].motion.walk_arrival,
            b.tick + u32::from(duration) - 1
        );
        assert_eq!(&position(&b)[..2], &[origin[0] + step_x, origin[1] + 10]);

        for _ in 1..duration {
            b.tick();
        }
        let landed = position(&b);
        assert_eq!(occupant(&b, first_x, 4), Some(1));
        assert_eq!(b.agents[0].move_cooldown, 0);
        let Order::Move { x, y } = b.agents[0].order else {
            panic!()
        };
        assert_eq!(occupant(&b, x, y), None);
        b.tick();
        assert_eq!(occupant(&b, first_x, 4), None);
        assert_eq!(occupant(&b, x, y), Some(1));
        assert_eq!(position(&b), landed);
        assert_eq!(b.stride_age(1), 0);
        b.tick();
        assert_ne!(position(&b), landed);
    }
}

#[test]
fn sabotage_cell_scatter_uses_arrival_facing_and_waits_for_the_next_walk() {
    let compass = [
        (0, -1),
        (1, -1),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
    ];
    for facing in 0..8 {
        let mut b = walking_planter(27);
        assert!(b.configure_body_turn(1, 0));
        assert!(b.seed_body_yaw(1, (facing * 32) as u8));
        b.tick = 1;
        b.agents[0].motion.walk_arrival = b.tick;
        b.agents[0].scan.visit = b.tick + 1;
        b.agents[0].order = Order::Move { x: 8, y: 3 };
        b.agents[0].maneuver = Maneuver::C4Retreat {
            target: 2,
            origin: (7, 3),
            leg: C4Leg::Sabotage,
        };
        let mut rng = b.scenario_rng.clone();
        let jitter = rng.range(0..=4) as usize;
        let (dx, dy) = compass[(facing + 4 + jitter - 2) % 8];
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(
            b.agents[0].order,
            Order::Move {
                x: 8 + dx,
                y: 3 + dy
            }
        );
        assert!(matches!(
            b.agents[0].maneuver,
            Maneuver::C4Retreat {
                leg: C4Leg::Move,
                ..
            }
        ));
        assert!(b.player_order_target(1).is_none());
        b.resolve_movement();
        assert_eq!((b.units[0].x, b.units[0].y), (8, 3));
        b.tick += 1;
        b.resolve_movement();
        assert_eq!((b.units[0].x, b.units[0].y), (8 + dx, 3 + dy));
    }
}

#[test]
fn sabotage_abort_cancels_the_pending_cell_scatter() {
    let mut b = walking_planter(27);
    b.agents[0].order = Order::Move { x: 8, y: 3 };
    b.agents[0].maneuver = Maneuver::C4Retreat {
        target: 2,
        origin: (7, 3),
        leg: C4Leg::Sabotage,
    };
    b.move_to(&[1], 10, 3);
    assert_eq!(b.agents[0].maneuver, Maneuver::None);
    b.update_maneuvers(&|_, _, _| true);
    assert_eq!(b.agents[0].order, Order::Move { x: 10, y: 3 });
}

#[test]
fn foot_sabotage_arms_on_landing_and_uses_a_building_owned_fuse() {
    for delay in [27, 54] {
        let mut b = walking_planter(delay);
        for (tick, x) in [(1, 7), (19, 6), (37, 5), (53, 5)] {
            while b.tick_count() < tick {
                b.tick();
            }
            assert_eq!((b.units[0].x, b.units[0].y), (x, 3));
            assert!(!b.charged(2));
        }
        b.tick();
        assert!(b.charged(2));
        assert_eq!(b.agents[1].charge_until, Some(53 + delay));
        assert_eq!(b.agents[1].charge_attacker, Some(1));
        let mut crossed = false;
        let mut withdrew = false;
        for _ in 0..110 {
            b.tick();
            if b.tick_count() == 53 + delay {
                assert_eq!(b.demolitions()[0].target, 2);
                assert_eq!(b.demolitions()[0].attacker, 1);
            }
            if b.units[0].x == 4 && b.units[0].y == 3 {
                crossed = true;
            }
            if crossed && b.units[0].y == 4 {
                withdrew = true;
            }
        }
        assert!(crossed && withdrew);
        assert!(b.index_of(2).is_none());
        assert_eq!((b.units[0].x, b.units[0].y), (4, 3), "delay {delay}");
    }
}

#[test]
fn a_sale_during_forced_sabotage_sends_the_planter_away_unless_cancelled() {
    for cancelled in [false, true] {
        let mut b = walking_planter(27);
        b.units[1].side = SIDE_PLAYER;
        assert!(b.configure_quarters(2, Quarters::default()));
        assert_eq!(b.order_force_attack(&[1], 2, false), 1);
        while !b.on_shelter_footprint(0, 1) && b.tick_count() < 80 {
            b.tick();
        }
        assert!(b.on_shelter_footprint(0, 1));
        assert!(!b.charged(2));
        assert!(b.begin_buildup(2, 180));
        b.set_garrison_sale_pending(2, true);
        b.tick();
        if cancelled {
            b.set_garrison_sale_pending(2, false);
            assert!(b.begin_buildup_for(2, 0));
        }
        let mut withdrew = false;
        for _ in 0..140 {
            b.tick();
            if cancelled && b.charged(2) {
                break;
            }
            assert!(!b.charged(2));
            withdrew |= matches!(b.agents[0].maneuver, Maneuver::C4Retreat { .. });
        }
        if cancelled {
            assert!(b.charged(2));
        } else {
            assert!(withdrew && !b.on_shelter_footprint(0, 1));
            assert!(b.charges.is_empty());
        }
    }
}

#[test]
fn construction_allows_planting_and_a_subsequent_sale_keeps_the_fuse() {
    let mut b = walking_planter(27);
    assert!(b.configure_quarters(2, Quarters::default()));
    assert!(b.begin_buildup(2, 180));
    while !b.charged(2) && b.tick_count() < 80 {
        b.tick();
    }
    let expiry = b.agents[1].charge_until.expect("armed during construction");
    b.set_garrison_sale_pending(2, true);
    while b.tick_count() < expiry {
        assert_eq!(b.agents[1].charge_until, Some(expiry));
        assert_eq!(b.agents[1].charge_attacker, Some(1));
        b.tick();
    }
    assert_eq!(b.demolitions()[0].target, 2);
    assert!(b.index_of(2).is_none());
}

#[test]
fn sabotage_cancel_before_and_after_planting_never_restores_an_old_order() {
    for cancel in [40, 54] {
        let mut b = walking_planter(27);
        for _ in 0..cancel {
            b.tick();
        }
        b.move_to(&[1], 9, 3);
        for _ in 0..120 {
            b.tick();
        }
        assert_eq!(b.index_of(2).is_some(), cancel < 54);
        assert_eq!((b.units[0].x, b.units[0].y), (9, 3));
        assert_eq!(b.agents[0].maneuver, Maneuver::None);
    }
}

#[test]
fn demolition_keeps_one_centered_loss_after_the_foundation_disappears() {
    use crate::battle::{CombatVisualKind, UnitAbilityBind};
    use crate::combat::debris::{Launch, Profile};
    use alloc::collections::BTreeMap;
    let mut b = walking_planter(27);
    assert!(b.configure_abilities(
        2,
        UnitAbilityBind {
            type_key: 6,
            ..Default::default()
        }
    ));
    b.set_loss_profiles(BTreeMap::from([(
        6,
        Profile {
            explosions: 1,
            explosions_ticks: vec![25],
            min: 1,
            max: 2,
            pieces: vec![Launch::shp(15_000, 25_000, 900, None)],
            ..Default::default()
        },
    )]));
    for _ in 0..79 {
        b.tick();
        assert!(b.combat_visuals().is_empty());
    }
    b.tick();
    assert!(b.index_of(2).is_none());
    assert_eq!(b.combat_visuals().len(), 1);
    let event = b.combat_visuals()[0];
    assert_eq!(event.kind, CombatVisualKind::BuildingDeath);
    assert_eq!((event.tick, event.target, event.side), (80, 2, SIDE_ENEMY));
    assert_eq!((event.x, event.y, event.footprint), (3, 2, (3, 2)));
    let loss = b.combat_loss(2).unwrap();
    assert_eq!(&loss.origin[..2], &[4 * 256, 2 * 256 + 128]);
    assert_eq!(loss.explosion, Some(0));
    assert_eq!(loss.bursts.len(), 6);
    for (i, burst) in loss.bursts.iter().enumerate() {
        let x = (3 + i as i32 % 3) * 256;
        let y = (2 + i as i32 / 3) * 256;
        assert!(burst.position[0].abs_diff(x) <= 64);
        assert!(burst.position[1].abs_diff(y) <= 64);
        assert!(burst.delay <= 3);
        assert!(b.impact_age(burst.animation_id).is_some());
    }
    assert_eq!(loss.pieces.len(), 1);
    assert!(b.fragment_sample(loss.first_piece_id).is_some());
    assert!(b.impact_age(loss.explosion_id).is_some());
    b.tick();
    assert!(b.combat_visuals().is_empty());
    assert!(b.combat_loss(2).is_none());
}

#[test]
fn capturing_and_selling_a_structure_create_no_loss() {
    let mut b = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            u(2, SIDE_ENEMY, KIND_BASE, 3, 2),
        ],
        open_map(8, 6),
    );
    b.set_campaign(true);
    b.agents[0].special.engineer = true;
    b.agents[1].special.capturable = true;
    assert!(b.reserve_structure(2, 3, 2));
    assert!(b.capture(1, 2));
    b.tick();
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    assert!(b.combat_visuals().is_empty());
    assert!(b.remove_structure(2));
    assert!(b.combat_visuals().is_empty());
    assert!(b.combat_loss(2).is_none());
}

#[test]
fn dead_planter_does_not_cancel_a_charge_or_leave_a_ghost() {
    let mut b = walking_planter(27);
    for _ in 0..54 {
        b.tick();
    }
    assert!(b.charged(2));
    b.units[0].hp = 0;
    for _ in 0..26 {
        b.tick();
    }
    assert_eq!(b.demolitions()[0].attacker, 1);
    assert!(b.units.is_empty());
}

#[test]
fn withdrawal_does_not_overwrite_blockers_or_enter_unplayable_cells() {
    let mut b = walking_planter(54);
    for _ in 0..54 {
        b.tick();
    }
    b.ensure_occupancy();
    for x in 4..=6 {
        for y in 2..=4 {
            if !b.cell_on_shelter(1, x, y) {
                let cell = b.cell_index(x, y).unwrap();
                b.occ[cell] = 2;
            }
        }
    }
    assert_eq!(b.start_c4_retreat(0, 1, true), None);
    let exit = b.cell_index(6, 3).unwrap();
    b.occ[exit] = 0;
    b.blocked[exit] = true;
    assert_eq!(b.start_c4_retreat(0, 1, true), None);
    b.blocked[exit] = false;
    assert_eq!(b.start_c4_retreat(0, 1, true), Some((6, 3)));
    assert!(b.charged(2));
}

#[test]
fn c4_amphib_from_water_reaches_two_wide_building() {
    // Left half water, right half land. Amphib SEAL starts on water and must
    // reach a standable edge of a 2×1 C4-vulnerable building on land.
    // Row: W W W L L L L L  (y = 1)
    let w = 8;
    let h = 3;
    let mut water = open_map(w, h);
    for y in 0..h {
        for x in 0..3 {
            water[(y * w + x) as usize] = true;
        }
    }
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 1),
        ],
        open_map(w, h),
    );
    b.set_surfaces(water, open_map(w, h));
    assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
    assert!(b.reserve_structure(2, 2, 1));
    assert!(b.configure_c4(1, Some(3), false));
    assert!(b.configure_c4(2, None, true));
    b.attack(&[1], 2);
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Attack { target: 2 }
    ));

    let mut planted = false;
    let mut n = 0;
    while n < 64 {
        let ai = b.index_of(1).unwrap();
        b.agents[ai].move_cooldown = 0;
        b.tick();
        if b.charged(2) {
            planted = true;
            break;
        }
        // Planter must survive and keep closing from water onto the land edge.
        assert!(
            b.units().iter().any(|x| x.id == 1 && x.hp > 0),
            "planter died before plant"
        );
        n += 1;
    }
    assert!(
        planted,
        "amphib C4 must plant on 2-wide building from water"
    );
    let seal = b.units().iter().find(|x| x.id == 1).unwrap();
    assert!(seal.hp > 0, "planter survives");
    assert!(
        matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
        "planter drops Attack after plant"
    );
    // Must have left open water (x<=2) onto a land/edge cell by the 2-wide footprint.
    assert!(
        seal.x >= 3,
        "expected approach onto land-side edge, got ({},{})",
        seal.x,
        seal.y
    );
}

#[test]
fn demolish_sets_attack_and_plants_empty_neutral_shelter() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
        ],
        open_map(6, 4),
    );
    // Player+neutral only → auto-winner; campaign keeps demolish/tick live.
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(2), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_quarters(2, shelter(5)));
    assert!(b.demolish(1, 2));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(matches!(b.agents[ui].order, Order::Attack { target: 2 }));
    assert!(b.c4_pair(ui, ti));
    b.tick();
    assert!(b.charged(2), "adjacent demolish plants on the next tick");
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Idle
    ));
    assert_eq!(
        b.units().iter().find(|x| x.id == 2).unwrap().hp,
        default_hp(KIND_BASE)
    );
    b.tick();
    b.tick();
    assert!(
        !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
        "fuse destroys the shelter"
    );
}

#[test]
fn demolish_cancels_garrison_boarding_capture_maneuver() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_NEUTRAL, KIND_BASE, 3, 1),
            u(3, SIDE_ENEMY, KIND_BASE, 5, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure_c4(1, Some(3), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_quarters(2, shelter(3)));
    let ui = b.index_of(1).unwrap();
    b.agents[ui].garrison_target = Some(2);
    b.agents[ui].engineer_target = Some(3);
    b.agents[ui].maneuver = Maneuver::Hold;
    b.agents[ui].order = Order::Move { x: 0, y: 0 };
    b.agents[ui].sleeping = true;
    b.agents[ui].hunting = true;
    assert!(b.demolish(1, 2));
    let ui = b.index_of(1).unwrap();
    assert!(b.agents[ui].garrison_target.is_none());
    assert!(b.agents[ui].engineer_target.is_none());
    assert_eq!(b.agents[ui].maneuver, Maneuver::None);
    assert!(!b.agents[ui].sleeping);
    assert!(!b.agents[ui].hunting);
    assert!(matches!(b.agents[ui].order, Order::Attack { target: 2 }));
}

#[test]
fn demolish_rejects_invalid_pairs_and_ordinary_attack_skips_neutral() {
    let mut b = Battle::new(
        10,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_NEUTRAL, KIND_BASE, 2, 1),
            u(4, SIDE_NEUTRAL, KIND_BASE, 4, 1),
            u(5, SIDE_NEUTRAL, KIND_INFANTRY, 6, 1),
            u(6, SIDE_ENEMY, KIND_BASE, 7, 1),
            u(7, SIDE_ALLY, KIND_BASE, 8, 1),
            u(8, SIDE_PLAYER, KIND_TANK, 9, 1),
        ],
        open_map(10, 4),
    );
    assert!(b.configure_c4(1, Some(3), false));
    assert!(b.configure_c4(3, None, true));
    assert!(b.configure_quarters(3, shelter(4)));
    assert!(b.configure_c4(4, None, true));
    assert!(b.configure_quarters(4, shelter(0)));
    assert!(b.configure_c4(6, None, true));
    assert!(b.configure_quarters(6, shelter(2)));
    assert!(b.configure_c4(7, None, true));
    assert!(b.configure_quarters(7, shelter(2)));

    assert!(!b.demolish(2, 3), "non-C4 infantry");
    assert!(!b.demolish(8, 3), "tank cannot demolish");
    assert!(!b.demolish(1, 5), "civilian mobile is not a structure");
    assert!(
        !b.demolish(1, 6),
        "enemy building uses attack, not demolish"
    );
    assert!(!b.demolish(1, 7), "ally building");
    assert!(!b.demolish(1, 99), "missing target");
    assert!(!b.demolish(99, 3), "missing planter");
    assert!(
        b.demolish(1, 4),
        "a structure without quarters takes charges too"
    );

    // Ordinary attack must not latch onto neutrals.
    b.attack(&[1], 3);
    assert!(
        !matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 3 }
        ),
        "attack must not accept neutral shelters"
    );

    let ui = b.index_of(1).unwrap();
    b.units[ui].hp = 0;
    assert!(!b.demolish(1, 3));
    b.units[ui].hp = default_hp(KIND_INFANTRY);
    let ti = b.index_of(3).unwrap();
    b.units[ti].hp = 0;
    assert!(!b.demolish(1, 3));
}

#[test]
fn demolish_cancels_when_target_turns_friendly() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_NEUTRAL, KIND_BASE, 3, 1),
        ],
        open_map(6, 4),
    );
    // Player+neutral only → auto-winner; campaign keeps demolish/tick live.
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(5), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_quarters(2, shelter(3)));
    assert!(b.demolish(1, 2));
    // Simulate occupy / transfer: shelter becomes friendly before plant.
    let ti = b.index_of(2).unwrap();
    b.units[ti].side = SIDE_PLAYER;
    b.tick();
    assert!(!b.charged(2), "friendly shelter must not receive a charge");
    assert!(
        matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
        "Attack must cancel when the target turns friendly"
    );
    assert_eq!(
        b.units().iter().find(|x| x.id == 2).unwrap().hp,
        default_hp(KIND_BASE)
    );
}

#[test]
fn guard_and_forced_attack_without_pair_never_plant_neutral() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
        ],
        open_map(6, 4),
    );
    // Player+neutral only → auto-winner; campaign keeps tick live for Guard/Attack.
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(3), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_quarters(2, shelter(2)));
    let ui = b.index_of(1).unwrap();
    let hp0 = b.units[b.index_of(2).unwrap()].hp;

    b.agents[ui].order = Order::Guard { target: 2 };
    b.tick();
    assert!(!b.charged(2), "Guard never plants");
    assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().hp, hp0);

    // Attack on a can_c4=false shelter: c4_pair fails; neutral gate idles.
    assert!(b.configure_c4(2, None, false));
    let ui = b.index_of(1).unwrap();
    b.agents[ui].order = Order::Attack { target: 2 };
    b.tick();
    assert!(!b.charged(2));
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Idle
    ));
    assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().hp, hp0);
}

#[test]
fn group_pointer_uses_the_nearest_members_demolition_ability() {
    use crate::battle::MemberAction;
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_c4(3, Some(4), false));
    for ids in [[1, 3], [3, 1]] {
        assert_eq!(b.group_pointer(&ids, 2), Some(MemberAction::Fire));
    }
    assert!(b.configure_c4(1, Some(4), false));
    for ids in [[1, 3], [3, 1]] {
        assert_eq!(b.group_pointer(&ids, 2), Some(MemberAction::Sabotage));
    }
    assert!(b.configure_c4(2, None, false));
    assert_eq!(b.group_pointer(&[1, 3], 2), Some(MemberAction::Fire));
}

#[test]
fn forced_sabotage_applies_only_to_the_designated_building_and_planter() {
    use crate::battle::{MemberAction, OrderTarget};

    for owner in [SIDE_PLAYER, SIDE_ALLY, SIDE_NEUTRAL, SIDE_ENEMY] {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, owner, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(4, SIDE_PLAYER, KIND_BASE, 3, 1),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        if owner == SIDE_NEUTRAL {
            b.set_common_ally(2);
        }
        assert!(b.configure_c4(1, Some(4), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_c4(4, None, true));
        assert!(!b.can_demolish(1, 2));
        assert_eq!(b.can_player_attack(&[1], 2), owner == SIDE_ENEMY);
        assert_eq!(b.c4_pair(0, 1), owner == SIDE_ENEMY);
        assert!(b.can_force_attack(&[1], 2));
        assert_eq!(b.attack_pointer(&[1], 2), Some(MemberAction::Sabotage));
        assert_eq!(b.attack_pointer(&[3], 2), Some(MemberAction::Fire));
        assert_eq!(b.order_force_attack(&[1, 3], 2, false), 2);
        assert_eq!(
            b.player_order_target(1),
            Some(OrderTarget::Approach { target: 2 })
        );
        assert_eq!(
            b.player_order_target(3),
            Some(OrderTarget::Attack { target: 2 })
        );
        assert!(!b.c4_pair(0, 3));
        b.tick();
        assert!(b.charged(2));
        assert_eq!(b.agents[1].charge_attacker, Some(1));
        assert!(!b.charged(4));
    }
}

#[test]
fn forced_sabotage_respects_cancellation_owner_change_and_site_immunity() {
    use crate::battle::MemberAction;
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ALLY, KIND_BASE, 2, 1),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(4), false));
    assert!(b.configure_c4(2, None, true));
    assert_eq!(b.order_force_attack(&[1], 2, false), 1);
    assert!(b.c4_pair(0, 1));
    assert_eq!(b.order_stop(&[1]), 1);
    assert!(!b.c4_pair(0, 1));
    assert_eq!(b.order_force_attack(&[1], 2, false), 1);
    b.units[1].side = SIDE_PLAYER;
    assert!(!b.c4_pair(0, 1));
    b.tick();
    assert!(!b.charged(2));
    assert!(b.configure_c4(2, None, false));
    assert_eq!(b.attack_pointer(&[1], 2), Some(MemberAction::Fire));
    assert_eq!(b.order_force_attack(&[1], 2, false), 1);
    b.tick();
    assert!(!b.charged(2));
}

#[test]
fn skirmish_c4_pair_hostile_side_four_not_teammate() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, 4, KIND_BASE, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
    assert!(b.configure_c4(1, Some(1), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_c4(3, None, true));
    let ui = b.index_of(1).unwrap();
    assert!(
        !b.c4_pair(ui, b.index_of(2).unwrap()),
        "same-team building blocked"
    );
    assert!(
        b.c4_pair(ui, b.index_of(3).unwrap()),
        "hostile side 4 C4-ok"
    );
}

#[test]
fn zero_delay_does_not_arm_or_block_sell() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(0), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_quarters(2, shelter(2)));
    assert!(b.demolish(1, 2));
    b.tick();
    assert!(!b.charged(2), "non-positive fuse must not arm");
    assert!(b.charges.is_empty(), "sparse list stays empty");
    assert!(
        matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
        "planter still completes plant step"
    );
    assert!(
        b.units().iter().any(|x| x.id == 1 && x.hp > 0),
        "planter not consumed"
    );
    // Sell gates (match layer) key off charged(); unarmed ⇒ not blocked.
    assert!(!b.charged(2));
}

#[test]
fn repeat_plant_keeps_first_attacker_and_fuse() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ],
        open_map(8, 4),
    );
    assert!(b.configure_c4(1, Some(5), false));
    assert!(b.configure_c4(3, Some(1), false));
    assert!(b.configure_c4(2, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    let uj = b.index_of(3).unwrap();
    b.agents[ui].order = Order::Attack { target: 2 };
    b.plant_c4(ui, ti);
    assert!(b.charged(2));
    let until = b.agents[ti].charge_until;
    assert_eq!(b.agents[ti].charge_attacker, Some(1));
    assert_eq!(b.agents[ti].charge_owner, Some(SIDE_PLAYER));
    // Second planter with a shorter fuse must not refresh or steal ownership.
    b.agents[uj].order = Order::Attack { target: 2 };
    b.plant_c4(uj, ti);
    assert_eq!(b.agents[ti].charge_until, until);
    assert_eq!(b.agents[ti].charge_attacker, Some(1));
    assert_eq!(b.agents[ti].charge_owner, Some(SIDE_PLAYER));
    assert_eq!(b.charges, vec![2]);
    assert!(matches!(
        b.agents[b.index_of(3).unwrap()].order,
        Order::Idle
    ));
}

#[test]
fn fuse_expiry_records_typed_demolition() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
        ],
        open_map(6, 4),
    );
    assert!(b.configure_c4(1, Some(2), false));
    assert!(b.configure_c4(2, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    b.agents[ui].order = Order::Attack { target: 2 };
    b.plant_c4(ui, ti);
    assert!(b.charged(2));
    assert!(b.demolitions().is_empty());
    b.tick();
    assert!(b.charged(2), "still armed before deadline");
    assert!(b.demolitions().is_empty());
    b.tick();
    assert!(
        !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
        "deadline destroys the building"
    );
    assert_eq!(
        b.demolitions(),
        &[Demolition {
            target: 2,
            attacker: 1,
            owner: SIDE_PLAYER,
        }]
    );
    assert!(b.charges.is_empty());
    assert!(b.shots().is_empty(), "demolition must not forge Shot rows");
}

#[test]
fn early_remove_and_id_reuse_does_not_hit_new_occupant() {
    // Target id must exceed every survivor after cull so reinforce accepts reuse.
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure_c4(1, Some(4), false));
    assert!(b.configure_c4(9, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(9).unwrap();
    b.agents[ui].order = Order::Attack { target: 9 };
    b.plant_c4(ui, ti);
    assert!(b.charged(9));
    // Premature death before fuse: no Demolition, sparse entry dropped on tick.
    b.units[ti].hp = 0;
    b.tick();
    assert!(b.index_of(9).is_none());
    assert!(b.demolitions().is_empty());
    assert!(!b.charges.contains(&9));
    // Reuse id 9 for a fresh vulnerable building (9 > survivors 1,2).
    assert!(b.reinforce(u(9, SIDE_ENEMY, KIND_BASE, 2, 1)));
    assert!(b.configure_c4(9, None, true));
    assert!(!b.charged(9), "reuse must start uncharged");
    b.tick();
    b.tick();
    b.tick();
    b.tick();
    assert!(
        b.units().iter().any(|x| x.id == 9 && x.hp > 0),
        "reused id must not inherit the old fuse"
    );
    assert!(
        b.demolitions().iter().all(|d| d.target != 9),
        "stale fuse must not attribute demolition to the new occupant"
    );
}

#[test]
fn multi_target_batch_tick_stable_id_order() {
    let mut b = Battle::new(
        10,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(5, SIDE_ENEMY, KIND_BASE, 5, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 7, 1),
            u(8, SIDE_ENEMY, KIND_BASE, 8, 1),
        ],
        open_map(10, 4),
    );
    assert!(b.configure_c4(1, Some(1), false));
    assert!(b.configure_c4(3, Some(1), false));
    assert!(b.configure_c4(4, Some(1), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_c4(5, None, true));
    assert!(b.configure_c4(8, None, true));
    // Plant in non-id order; sparse list must still advance by stable id.
    for (planter, target) in [(4, 8), (1, 2), (3, 5)] {
        let ui = b.index_of(planter).unwrap();
        let ti = b.index_of(target).unwrap();
        b.agents[ui].order = Order::Attack { target };
        b.plant_c4(ui, ti);
    }
    assert_eq!(b.charges, vec![2, 5, 8]);
    b.tick();
    assert_eq!(
        b.demolitions(),
        &[
            Demolition {
                target: 2,
                attacker: 1,
                owner: SIDE_PLAYER,
            },
            Demolition {
                target: 5,
                attacker: 3,
                owner: SIDE_PLAYER,
            },
            Demolition {
                target: 8,
                attacker: 4,
                owner: SIDE_PLAYER,
            },
        ]
    );
    assert!(b.charges.is_empty());
    // Same batch again with clear_charge mid-way must stay consistent for leftovers.
    let mut b2 = Battle::new(
        10,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(5, SIDE_ENEMY, KIND_BASE, 5, 1),
        ],
        open_map(10, 4),
    );
    assert!(b2.configure_c4(1, Some(1), false));
    assert!(b2.configure_c4(3, Some(1), false));
    assert!(b2.configure_c4(2, None, true));
    assert!(b2.configure_c4(5, None, true));
    for (planter, target) in [(1, 2), (3, 5)] {
        let ui = b2.index_of(planter).unwrap();
        let ti = b2.index_of(target).unwrap();
        b2.agents[ui].order = Order::Attack { target };
        b2.plant_c4(ui, ti);
    }
    assert!(b2.clear_charge(2));
    assert!(!b2.charged(2));
    b2.tick();
    assert_eq!(
        b2.demolitions(),
        &[Demolition {
            target: 5,
            attacker: 3,
            owner: SIDE_PLAYER,
        }]
    );
}

#[test]
fn campaign_c4_fuse_records_destroyed_with_charge_attacker() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(2), false));
    assert!(b.configure_c4(2, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    b.agents[ui].order = Order::Attack { target: 2 };
    b.plant_c4(ui, ti);
    assert!(b.charged(2));
    assert!(b.campaign_events().is_empty(), "plant is not Destroyed");
    b.tick();
    assert!(b.charged(2));
    assert!(b.campaign_events().is_empty());
    b.tick();
    assert!(
        !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
        "fuse still destroys"
    );
    assert_eq!(
        b.demolitions(),
        &[Demolition {
            target: 2,
            attacker: 1,
            owner: SIDE_PLAYER,
        }]
    );
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
    );
    assert!(b.shots().is_empty());
    b.clear_campaign_events();
    assert!(b.campaign_events().is_empty());
}

#[test]
fn campaign_c4_destroyed_keeps_first_planter_not_second() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(2), false));
    assert!(b.configure_c4(3, Some(1), false));
    assert!(b.configure_c4(2, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    let uj = b.index_of(3).unwrap();
    b.agents[ui].order = Order::Attack { target: 2 };
    b.plant_c4(ui, ti);
    b.agents[uj].order = Order::Attack { target: 2 };
    b.plant_c4(uj, ti);
    assert_eq!(b.agents[ti].charge_attacker, Some(1));
    b.tick();
    b.tick();
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Destroyed { id: 2, attacker: 1 }],
        "Destroyed must use first charge attacker"
    );
    assert_eq!(
        b.demolitions(),
        &[Demolition {
            target: 2,
            attacker: 1,
            owner: SIDE_PLAYER,
        }]
    );
}

#[test]
fn non_campaign_c4_fuse_creates_no_destroyed_events() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
        ],
        open_map(6, 4),
    );
    assert!(b.configure_c4(1, Some(1), false));
    assert!(b.configure_c4(2, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    b.agents[ui].order = Order::Attack { target: 2 };
    b.plant_c4(ui, ti);
    b.tick();
    assert!(
        !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
        "demolition still applies"
    );
    assert_eq!(
        b.demolitions(),
        &[Demolition {
            target: 2,
            attacker: 1,
            owner: SIDE_PLAYER,
        }]
    );
    assert!(
        b.campaign_events().is_empty(),
        "non-campaign must not record Destroyed"
    );
}

#[test]
fn campaign_c4_early_remove_does_not_record_destroyed_from_fuse() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
        ],
        open_map(8, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(4), false));
    assert!(b.configure_c4(9, None, true));
    let ui = b.index_of(1).unwrap();
    let ti = b.index_of(9).unwrap();
    b.agents[ui].order = Order::Attack { target: 9 };
    b.plant_c4(ui, ti);
    // Premature death before fuse: no Demolition and no Destroyed from charge.
    b.units[ti].hp = 0;
    b.tick();
    assert!(b.index_of(9).is_none());
    assert!(b.demolitions().is_empty());
    assert!(
        !b.campaign_events()
            .iter()
            .any(|e| matches!(e, CampaignEvent::Destroyed { id: 9, .. })),
        "early remove must not forge fuse Destroyed"
    );
}

#[test]
fn campaign_multi_c4_batch_destroyed_stable_id_order() {
    let mut b = Battle::new(
        10,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(5, SIDE_ENEMY, KIND_BASE, 5, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 7, 1),
            u(8, SIDE_ENEMY, KIND_BASE, 8, 1),
        ],
        open_map(10, 4),
    );
    b.set_campaign(true);
    assert!(b.configure_c4(1, Some(1), false));
    assert!(b.configure_c4(3, Some(1), false));
    assert!(b.configure_c4(4, Some(1), false));
    assert!(b.configure_c4(2, None, true));
    assert!(b.configure_c4(5, None, true));
    assert!(b.configure_c4(8, None, true));
    for (planter, target) in [(4, 8), (1, 2), (3, 5)] {
        let ui = b.index_of(planter).unwrap();
        let ti = b.index_of(target).unwrap();
        b.agents[ui].order = Order::Attack { target };
        b.plant_c4(ui, ti);
    }
    b.tick();
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Destroyed { id: 2, attacker: 1 },
            CampaignEvent::Destroyed { id: 5, attacker: 3 },
            CampaignEvent::Destroyed { id: 8, attacker: 4 },
        ]
    );
    assert_eq!(b.demolitions().len(), 3);
}

#[test]
fn sabotage_uses_a_diagonal_entrance_only_while_open() {
    use crate::map::terrain::Grid;
    let mut b = walking_planter_at(27, 9, 3);
    let mut grid = Grid::default();
    grid.resize(12, 7);
    assert!(b.bind_terrain(grid));
    // Two staggered fences, with no cardinal crossing between them.
    for y in 0..7 {
        for x in [6, 7] {
            if (x, y) != (7, 3) {
                assert!(b.set_terrain_wall(x, y, 100));
            }
        }
    }
    assert_eq!(b.c4_goal(0, 1), None);
    assert!(b.damage_terrain_wall(6, 2, 100));
    assert_eq!(b.c4_goal(0, 1), Some((6, 2)));
    for _ in 0..180 {
        b.tick();
        if b.charged(2) {
            return;
        }
    }
    panic!("the planter did not reach the building");
}

#[test]
fn a_charge_kills_the_soldiers_inside_an_absorbing_building() {
    // The same building and soldier, lost to a charge and to plain damage.
    for (charge, survivors) in [(true, 0), (false, 1)] {
        let mut b = walking_planter(9);
        let rider = u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 3);
        assert!(b.reinforce(rider));
        assert!(b.configure_quarters(
            2,
            Quarters {
                infantry_absorb: true,
                ..Quarters::default()
            }
        ));
        assert!(b.configure_lift(2, 5, 1, 1));
        assert!(b.configure_lift(3, 0, 1, 1));
        assert!(b.script_facility_enter(
            SIDE_ENEMY,
            3,
            2,
            crate::battle::scenario::FACILITY_BIO_REACTOR,
            4
        ));
        assert!(b.is_carried(3));
        for _ in 0..200 {
            if !charge && b.charged(2) {
                assert!(b.power_damage(2, 9999, 2, SIDE_PLAYER, true) > 0);
            }
            b.tick();
            if b.index_of(2).is_none() {
                break;
            }
        }
        assert!(b.index_of(2).is_none());
        assert_eq!(b.demolitions().len(), usize::from(charge));
        assert!(!b.is_carried(3));
        let out = b.units().iter().filter(|u| u.id == 3).count();
        assert_eq!(out, survivors, "charge {charge}");
    }
}
