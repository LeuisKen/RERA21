use super::*;
use crate::battle::{KIND_INFANTRY, SIDE_PLAYER, Unit, default_hp};
use alloc::vec;

#[test]
fn foundation_chooses_its_footprint_before_the_first_blast() {
    use crate::battle::{KIND_BASE, UnitAbilityBind};
    use crate::combat::debris::Profile;
    let base = Unit {
        id: 1,
        side: SIDE_PLAYER,
        x: 1,
        y: 1,
        hp: 100,
        kind: KIND_BASE,
    };
    let mut battle = Battle::new(5, 5, vec![base], vec![false; 25]);
    assert!(battle.reserve_structure(1, 2, 2));
    assert!(battle.configure_abilities(
        1,
        UnitAbilityBind {
            type_key: 3,
            ..Default::default()
        }
    ));
    battle.set_loss_profiles(BTreeMap::from([(
        3,
        Profile {
            explosions: 4,
            ..Default::default()
        },
    )]));
    let mark = |kind, burn: bool| FieldSmudge {
        x: 0,
        y: 0,
        kind,
        width: 2,
        height: 2,
        crater: !burn,
        burn,
    };
    battle.field_configure_marks(
        5,
        vec![true; 25],
        vec![
            mark(1, true),
            mark(2, false),
            FieldSmudge {
                width: 1,
                height: 1,
                ..mark(5, false)
            },
            mark(3, true),
            mark(4, false),
        ],
    );
    // Normal impacts cannot put a mark beneath a standing building.
    assert!(!battle.field_resolve_mark(1, 1, false, false, true));
    battle.seed_scenario(3);
    let mut expected = battle.scenario_rng.clone();
    let burn = expected.range(0..=99) < 50;
    let first = if burn { 1 } else { 2 };
    let kind = first + 2 * expected.range(0..=1) as u16;
    battle.admit_combat_loss(0);
    assert_eq!(
        battle.field_smudges(),
        &[FieldSmudge {
            x: 1,
            y: 1,
            ..mark(kind, burn)
        }]
    );
    let bursts = &battle.combat_loss(1).unwrap().bursts;
    assert_eq!(bursts.len(), 4);
    for burst in bursts {
        expected.next_u32(); // heading
        assert_eq!(burst.delay, expected.range(0..=3));
        assert_eq!(burst.index, expected.next_u32() as usize % 4);
    }
    // The mark is already present when the next cell effect is visited.
    assert!(!battle.field_resolve_mark(2, 2, burn, true, true));
    assert_eq!(battle.scenario_rng, expected);
}

#[test]
fn catalog_install_respects_authored_cells_and_rejects_blocked_extensions() {
    let mut b = Battle::new(4, 4, vec![], vec![false; 16]);
    let small = FieldSmudge {
        x: 0,
        y: 0,
        kind: 1,
        width: 1,
        height: 1,
        crater: false,
        burn: true,
    };
    let existing = FieldSmudge {
        x: 2,
        y: 2,
        ..small
    };
    assert!(b.field_add_smudge(existing));
    let pair = FieldSmudge {
        width: 2,
        height: 2,
        kind: 2,
        ..small
    };
    let mut allowed = vec![true; 16];
    allowed[5] = false;
    b.field_configure_marks(
        4,
        allowed,
        vec![pair, small, FieldSmudge { kind: 3, ..pair }],
    );
    let expected = b.scenario_rng.clone();
    assert!(!b.field_resolve_mark(2, 2, true, true, true));
    assert!(!b.field_resolve_mark(1, 1, true, true, true));
    assert!(!b.field_resolve_mark(0, 0, false, true, true));
    assert!(b.field_resolve_mark(0, 0, true, true, true));
    assert_eq!(b.field_smudges(), &[existing, small]);
    assert_eq!(b.scenario_rng, expected);
}

#[test]
fn marks_share_the_scenario_stream_and_only_draw_for_real_choices() {
    let mut battle = Battle::new(4, 1, vec![], vec![false; 4]);
    let mut expected = battle.scenario_rng.clone();
    let mark = FieldSmudge {
        x: 0,
        y: 0,
        kind: 1,
        width: 1,
        height: 1,
        crater: true,
        burn: false,
    };
    assert!(!battle.field_mark_is_burn(false, true));
    assert!(battle.field_mark_is_burn(true, false));
    assert_eq!(battle.field_choose_mark(&[]), None);
    assert_eq!(battle.field_choose_mark(&[mark]), Some(mark));
    assert_eq!(battle.scenario_rng, expected);
    let candidates = [
        mark,
        FieldSmudge { kind: 2, ..mark },
        FieldSmudge { kind: 3, ..mark },
    ];
    for _ in 0..12 {
        let roll = expected.range(0..=2_147_483_646);
        assert_eq!(battle.field_mark_is_burn(true, true), roll < 1_073_741_824);
        let index = expected.range(0..=2);
        assert_eq!(
            battle.field_choose_mark(&candidates),
            Some(candidates[index as usize])
        );
        assert_eq!(battle.scenario_rng, expected);
    }
}

#[test]
fn large_surface_keeps_all_cells_and_reindexes_after_swap_and_clear() {
    let mut b = Battle::new(128, 64, vec![], vec![false; 8192]);
    for n in 0..5000 {
        let x = (n % 128) as i16;
        let y = (n / 128) as i16;
        assert!(b.field_add_overlay(FieldOverlay {
            x,
            y,
            overlay_id: 1,
            value: 0,
            wall_hp: 0,
        }));
        assert!(b.field_add_smudge(FieldSmudge {
            x,
            y,
            kind: 1,
            width: 1,
            height: 1,
            crater: true,
            burn: false,
        }));
    }
    assert_eq!(b.field_overlays().len(), 5000);
    assert_eq!(b.field_smudges().len(), 5000);
    let mut last = *b.field_overlays().last().unwrap();
    assert!(b.field_clear_overlay(0, 0));
    last.value = 42;
    assert!(b.field_add_overlay(last));
    assert_eq!(b.field_overlays().len(), 4999);
    assert_eq!(b.field_overlays()[0], last);
    assert!(b.field_clear_overlay(i32::from(last.x), i32::from(last.y)));
    assert!(!b.field_clear_overlay(i32::from(last.x), i32::from(last.y)));
    let smudge = *b.field_smudges().last().unwrap();
    b.field_clear_smudges();
    assert!(b.field_add_smudge(smudge));
    assert_eq!(b.field_smudges(), &[smudge]);
    let wide = FieldSmudge {
        x: 15,
        y: 50,
        width: 2,
        height: 2,
        ..smudge
    };
    assert!(b.field_place_mark(wide));
    let inside = FieldSmudge {
        x: 16,
        y: 51,
        ..smudge
    };
    assert!(!b.field_place_mark(inside));
    b.field_clear_smudges();
    assert!(b.field_place_mark(inside));
}

#[test]
fn particles_alive_during_fire_are_not_advanced_again_on_field_settlement() {
    let mut b = Battle::new(4, 4, vec![], vec![false; 16]);
    b.set_campaign(true);
    assert!(b.field_spawn_gas(0, 0, 1, 0, 2, 8));
    b.tick();
    let old = b.field.gas[0].remaining;
    assert!(b.field_spawn_gas(1, 1, 1, 0, 2, 8));
    b.tick();
    assert_eq!(b.field.gas.len(), 2);
    let mut events = Vec::new();
    b.field_drain_gas_events(&mut events);
    assert_eq!(events.len(), 3);
    assert_eq!(b.field.gas[0].remaining, old - 1);
    assert_eq!(b.field.gas[1].damage_left, 1);
}

#[test]
fn overlapping_gas_batches_keep_their_lifetimes_and_all_expiry_events() {
    let mut b = Battle::new(2, 1, vec![], vec![false; 2]);
    for _ in 0..65 {
        assert!(b.field_spawn_gas(0, 0, 8, 0, 1, 2));
    }
    assert!(b.field_spawn_gas(0, 0, 100, 0, 1, 1));
    b.tick_gas();
    assert_eq!(b.field.gas.len(), 520);
    b.tick += 1;
    b.tick_gas();
    assert!(b.field.gas.is_empty());
    let mut events = Vec::new();
    b.field_drain_gas_events(&mut events);
    assert_eq!(events.len(), 1140);
    let expired: alloc::collections::BTreeSet<_> =
        events.iter().filter(|e| e.expired).map(|e| e.id).collect();
    assert_eq!(expired.len(), 620);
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

#[test]
fn gas_scatter_honors_the_receivers_guard_and_human_settings() {
    use crate::battle::{CombatDamage, Order, SIDE_ENEMY};
    for (side, scatter, moves) in [
        (SIDE_ENEMY, true, true),
        (SIDE_ENEMY, false, false),
        (SIDE_PLAYER, true, false),
    ] {
        let mut b = Battle::new(9, 9, vec![u(1, side, KIND_INFANTRY, 4, 4)], vec![false; 81]);
        b.set_campaign(true);
        b.set_combat_damage(CombatDamage {
            mission_responses: crate::battle::MissionResponses::default().with(
                crate::battle::RecruitMission::Guard,
                scatter,
                true,
            ),
            player_scatter: false,
            ..Default::default()
        });
        b.scenario_ground_guard(1, 26);
        assert!(b.field_spawn_gas(4, 4, 3, 5, 1, 1));
        b.tick_gas();
        assert_eq!(b.units[0].hp, 85);
        assert_eq!(matches!(b.agents[0].order, Order::Move { .. }), moves);
    }
}

#[test]
fn each_death_releases_its_particles_before_choosing_its_ground_mark() {
    let mut b = Battle::new(
        4,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
        ],
        vec![false; 8],
    );
    b.seed_scenario(3);
    b.field_configure_marks(
        4,
        vec![true; 8],
        (1..=6)
            .map(|kind| FieldSmudge {
                x: 0,
                y: 0,
                kind,
                width: 1,
                height: 1,
                crater: false,
                burn: true,
            })
            .collect(),
    );
    b.set_death_gas(
        vec![GasProfile {
            lifetime: 1000,
            ..Default::default()
        }],
        vec![GasEmitter {
            infantry_death: 8,
            profile: 0,
            count: 3,
            delay: 2,
        }],
    );
    let mut marks = vec![None; 9];
    let effect = GroundEffect {
        delay: 2,
        scorch: true,
        ..Default::default()
    };
    marks[7] = Some(effect);
    marks[8] = Some(effect);
    b.set_death_marks(marks);
    let mut expected = b.scenario_rng.clone();
    for (i, code) in [8, 8, 7].into_iter().enumerate() {
        b.units[i].hp = 0;
        b.combat_fell(i, code);
    }
    b.tick = 2;
    b.tick_gas();
    assert!(b.field_smudges().is_empty() && b.field.gas.is_empty());
    assert_eq!(b.scenario_rng, expected);
    b.tick = 3;
    b.tick_gas();
    assert_eq!((b.field.gas.len(), b.field_smudges().len()), (6, 3));
    for i in 0..3 {
        if i < 2 {
            for p in &b.field.gas[i * 3..i * 3 + 3] {
                let roll = (expected.next_u32() as i32).unsigned_abs();
                assert_eq!(p.remaining, 1000 + (roll % 1000) as u16);
            }
        }
        let mark = b.field_smudges()[i];
        assert_eq!((mark.x, mark.y), (i as i16, 0));
        assert_eq!(mark.kind, expected.range(1..=6) as u16);
    }
    assert_eq!(b.scenario_rng, expected);
    assert!(b.field.gas_pending.is_empty());
}

#[test]
fn elevated_death_retains_particles_without_a_ground_mark_draw() {
    let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
    b.field_configure_marks(
        2,
        vec![true; 4],
        (1..=2)
            .map(|kind| FieldSmudge {
                x: 0,
                y: 0,
                kind,
                width: 1,
                height: 1,
                crater: true,
                burn: false,
            })
            .collect(),
    );
    b.set_death_gas(
        vec![GasProfile {
            lifetime: 3,
            ..Default::default()
        }],
        vec![GasEmitter {
            infantry_death: 3,
            profile: 0,
            count: 1,
            delay: 0,
        }],
    );
    let mut marks = vec![None; 4];
    marks[3] = Some(GroundEffect {
        crater: true,
        ..Default::default()
    });
    b.set_death_marks(marks);
    let mut expected = b.scenario_rng.clone();
    expected.next_u32();
    b.emit_death_effect(3, [0, 0, 512], false);
    b.tick = 1;
    b.tick_gas();
    assert_eq!(b.field.gas.len(), 1);
    assert_eq!(b.field.gas[0].z_lep, 512);
    assert!(b.field_smudges().is_empty());
    assert_eq!(b.scenario_rng, expected);
}

#[test]
fn death_gas_waits_for_animation_then_doses_every_occupant_and_chains_once() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
        ],
        vec![false; 12],
    );
    for unit in &mut b.units {
        unit.x = if unit.id == 4 { 2 } else { 1 };
        unit.hp = 75;
    }
    b.reseed_infantry_subs();
    b.set_campaign(true);
    b.set_death_gas(
        vec![GasProfile {
            advance: 4,
            end_state: 20,
            lifetime: 1000,
            damage: 5,
            period: 30,
            verses: [1000; 11],
            poison: true,
            infantry_death: 8,
            next: None,
            ..Default::default()
        }],
        vec![GasEmitter {
            infantry_death: 8,
            profile: 0,
            count: 3,
            delay: 17,
        }],
    );
    b.tick = 34;
    b.units[0].hp = 0;
    b.combat_fell(0, 8);
    b.units[2].hp = 15;
    let mut expected = b.scenario_rng.clone();
    for tick in 35..=81 {
        b.tick = tick;
        b.tick_gas();
        assert_eq!(b.units[1].hp, 75);
        assert_eq!(b.active_gas().count(), if tick < 52 { 0 } else { 3 });
        if tick == 52 {
            for p in &b.field.gas {
                let roll = (expected.next_u32() as i32).unsigned_abs();
                assert_eq!(p.remaining, 1000 + (roll % 1000) as u16);
                assert_eq!((p.state, p.damage_left), (0, 30));
            }
            assert_eq!(b.scenario_rng, expected);
        } else if tick == 53 {
            assert!(b.field.gas.iter().all(|p| p.damage_left == 29));
        }
    }
    b.tick = 82;
    b.tick_gas();
    assert_eq!((b.units[1].hp, b.units[2].hp, b.units[3].hp), (60, 0, 75));
    assert_eq!(b.field.gas_pending.len(), 1);
    for tick in 83..=100 {
        b.tick = tick;
        b.tick_gas();
        assert_eq!(b.active_gas().count(), if tick < 100 { 3 } else { 6 });
    }
    assert!(b.field.gas_pending.is_empty());
    assert_eq!(
        b.field.gas.iter().filter(|p| p.damage_left == 30).count(),
        3
    );
    assert!(b.field.gas_events.is_empty());
}

#[test]
fn gas_moves_after_dosing_and_successor_starts_on_the_following_step() {
    let mut b = Battle::new(
        2,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ],
        vec![false; 2],
    );
    b.set_campaign(true);
    b.set_death_gas(
        vec![
            GasProfile {
                lifetime: 1,
                damage: 5,
                period: 1,
                verses: [1000; 11],
                next: Some(1),
                ..Default::default()
            },
            GasProfile {
                lifetime: 1,
                period: 60,
                start_frame: 23,
                ..Default::default()
            },
        ],
        vec![],
    );
    b.field.gas_pending.push(GasPending {
        animation: 0,
        contact_age: 0,
        tick: 1,
        count: 1,
        profile: Some(0),
        mark: None,
        x_lep: LEPTONS - 1,
        y_lep: LEPTONS / 2,
        z_lep: 5,
        damage: 5,
        period: 1,
        lifetime: 1,
    });
    let hp = b.units[0].hp;
    b.tick = 1;
    b.tick_gas();
    let parent = b.field.gas[0].id;
    b.field.gas[0].drift_x = 2;
    assert_eq!(b.units[0].hp, hp);
    b.tick = 2;
    b.tick_gas();
    assert_eq!((b.units[0].hp, b.units[1].hp), (hp - 5, hp));
    assert_eq!(b.field.gas.len(), 1);
    let child = b.field.gas[0];
    assert_ne!(child.id, parent);
    assert_eq!((child.x_lep, child.drift_x), (LEPTONS + 1, 2));
    assert_eq!((child.remaining, child.damage_left), (1, 60));
    assert_eq!(b.active_gas().next().unwrap().frame, 23);
    b.tick = 3;
    b.tick_gas();
    assert!(b.field.gas.is_empty());
}

#[test]
fn collect_ground_returns_all_sub_cell_infantry() {
    let mut b = Battle::new(
        4,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ],
        vec![false; 8],
    );
    b.set_campaign(true);
    // Force three infantry onto one cell with distinct sub-cells.
    for u in &mut b.units {
        u.x = 1;
        u.y = 0;
    }
    b.reseed_infantry_subs();
    let mut ids = Vec::new();
    b.collect_ground_at_cell(1, 0, &mut ids);
    assert_eq!(
        ids,
        [1, 2, 3],
        "spatial query must list every sub-cell holder"
    );
    // Gas damage path uses the same collector — all three must be reachable.
    assert!(b.field_spawn_gas(1, 0, 1, 1, 1, 1));
    b.tick_gas();
    assert!(
        b.units
            .iter()
            .all(|u| u.hp == default_hp(KIND_INFANTRY) - 1)
    );
}

#[test]
fn release_does_not_leave_stayer_blocked() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ],
        vec![false; 3],
    );
    for u in &mut b.units {
        u.x = 0;
        u.y = 0;
    }
    b.reseed_infantry_subs();
    b.infantry_release_at(1, 0, 0);
    let slots = b.occ_subs.sub_slots(0, 0).unwrap();
    assert!(slots.slots().contains(&2), "stayer must keep its sub-cell");
    assert!(
        !slots.slots().contains(&1),
        "leaver must not leave a ghost claim"
    );
}

#[test]
fn ambient_rate_wait_then_step_reaches_target() {
    let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
    // rate 0.2 → wait = 60*15*200/1000 = 180; step 0.5 → 500 milli.
    b.field_set_globals(FieldGlobals {
        ambient_change_rate_1000: 200,
        ambient_change_step_1000: 500,
    });
    b.field_set_lighting(LightingState {
        ambient: 1000,
        red: 1000,
        green: 1000,
        blue: 1000,
    });
    b.field_set_target_ambient(500);
    assert!(b.field_lighting_pending());
    // First tick arms the wait and consumes one.
    b.tick_field();
    assert_eq!(b.field_lighting().ambient, 1000);
    for _ in 0..179 {
        b.tick_field();
        assert_eq!(b.field_lighting().ambient, 1000);
    }
    // Wait elapsed → one step of 500.
    b.tick_field();
    assert_eq!(b.field_lighting().ambient, 500);
    assert!(!b.field_lighting_pending());
}

#[test]
fn set_lighting_keeps_pending_rgb_targets() {
    let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
    b.field_set_globals(FieldGlobals {
        ambient_change_rate_1000: 0,
        ambient_change_step_1000: 1000,
    });
    b.field_set_target_red(300);
    b.field_set_lighting(LightingState {
        ambient: 870,
        red: 300,
        green: 400,
        blue: 750,
    });
    assert!(
        b.field_lighting_pending(),
        "ion snap must not drop retint targets"
    );
    assert_eq!(b.field_lighting().red, 300);
    // rate 0 → wait 0 → step immediately toward target (already there → clear).
    b.tick_field();
    assert!(!b.field_lighting_pending());
}

#[test]
fn rgb_channels_step_together_under_shared_wait() {
    let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
    b.field_set_globals(FieldGlobals {
        ambient_change_rate_1000: 0,
        ambient_change_step_1000: 250,
    });
    b.field_set_lighting(LightingState::default());
    b.field_set_target_red(500);
    b.field_set_target_green(500);
    b.field_set_target_blue(500);
    b.tick_field(); // arm + wait 0 + step
    let lit = b.field_lighting();
    assert_eq!((lit.red, lit.green, lit.blue), (750, 750, 750));
    b.tick_field();
    let lit = b.field_lighting();
    assert_eq!((lit.red, lit.green, lit.blue), (500, 500, 500));
    assert!(!b.field_lighting_pending());
}

#[test]
fn construction_clears_whole_overlapping_marks_only_on_success() {
    let unit = Unit {
        id: 1,
        side: SIDE_PLAYER,
        x: 2,
        y: 2,
        hp: 100,
        kind: crate::battle::KIND_BASE,
    };
    let mut b = Battle::new(8, 8, vec![unit], vec![false; 64]);
    let mark = |x, y, burn: bool| FieldSmudge {
        x,
        y,
        kind: 1,
        width: 2,
        height: 2,
        crater: !burn,
        burn,
    };
    let marks = [mark(1, 1, false), mark(3, 3, true), mark(4, 1, false)];
    for m in marks {
        assert!(b.field_add_smudge(m));
    }
    assert!(b.reserve_starting_site(1, 2, 2));
    assert!(!b.place_structure(1, 9, 2));
    assert_eq!(b.field_smudges(), marks);
    assert!(b.place_structure(1, 2, 2));
    assert_eq!(b.field_smudges(), &marks[2..]);
    assert!(b.remove_structure(1));
    assert_eq!(b.field_smudges(), &marks[2..]);
    assert!(!b.field_add_smudge(mark(5, 1, false)));
    assert!(b.field_add_smudge(marks[0]));
    assert!(b.field_add_smudge(marks[1]));
}
