use super::*;
use crate::battle::{
    CombatDamage, CrashPayload, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ENEMY,
    SIDE_PLAYER, Unit, UnitSpec, WarheadEffects, default_hp,
};
use crate::combat::debris::Blast;
use alloc::vec;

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

fn charge(spread_256: u16, edge_1000: u16) -> CrashPayload {
    CrashPayload {
        blast: Blast {
            verses: [1000; 11],
            spread_256,
            edge_1000,
            affects_allies: true,
            ..Blast::default()
        },
        ..CrashPayload::default()
    }
}

fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
    vec![false; (w * h) as usize]
}

fn bomber_spec(range_cells: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: 1,
        range_256: range_cells.saturating_mul(256),
        damage: 400,
        rof: 50,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    }
}

fn disarm_fixture(x: i32, kind: u8) -> Battle {
    let mut b = Battle::new(
        16,
        16,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, x, 5),
            u(2, SIDE_PLAYER, kind, 5, 5),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 10, 10),
            u(4, SIDE_ENEMY, KIND_BASE, 14, 14),
        ],
        open(16, 16),
    );
    if kind == KIND_BASE {
        assert!(b.reserve_structure(2, 2, 2));
    }
    b.set_combat_damage(CombatDamage {
        ivan_timed_delay: 240,
        ..CombatDamage::default()
    });
    let mut kit = bomber_spec(1);
    kit.damage = 1;
    kit.range_256 = 384;
    kit.rof = 20;
    assert!(b.configure(1, kit));
    b.agents[0].special.engineer = true;
    b.agents[0].ballistics[0].cell_rangefinding = true;
    b.configure_bomb_sight(1, 4);
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            bomb_disarm: true,
            ..WarheadEffects::default()
        }
    ));
    assert!(
        b.warhead_hit(
            3,
            1,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            })
        )
        .applied_special
    );
    b
}

#[test]
fn disarm_sight_is_strict_and_refreshes_independently_of_the_fuse() {
    let mut b = disarm_fixture(9, KIND_TANK);
    assert!(b.has_ivan_charge(2));
    assert_eq!(b.visible_ivan_ticks(2), None);
    b.tick_status();
    b.tick_status();
    assert_eq!(
        b.visible_ivan_ticks(2),
        None,
        "four cells is outside BombSight=4"
    );
    b.configure_bomb_sight(1, 5);
    for _ in 0..45 {
        b.tick_status();
        assert_eq!(b.visible_ivan_ticks(2), None);
    }
    b.tick_status();
    assert!(b.can_disarm_charge(1, 2));
    b.configure_bomb_sight(1, 0);
    for _ in 0..46 {
        b.tick_status();
    }
    assert!(!b.can_disarm_charge(1, 2));
    assert!(b.has_ivan_charge(2));
    // The planting owner sees the new bomb without a detector.
    b.warhead_hit(
        0,
        2,
        0,
        0,
        Some(WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }),
    );
    b.tick_status();
    assert_eq!(b.visible_ivan_ticks(3), None);
    b.tick_status();
    assert_eq!(b.visible_ivan_ticks(3), b.ivan_ticks_left(3));
    assert!(b.visible_ivan_ticks(3).is_some());
}

#[test]
fn multiplayer_detection_tracks_the_planting_owner_and_each_detector_independently() {
    let mut b = disarm_fixture(2, KIND_TANK);
    b.units[0].side = 4;
    assert!(b.set_skirmish_seats([(0, 0, false), (1, 0, false), (4, 0, false)]));
    assert!(b.register_human_bank(1, 100));
    assert!(b.register_human_bank(4, 100));
    b.tick_status();
    b.tick_status();
    assert_eq!(b.visible_ivan_ticks(2), None);
    assert!(b.detected_ivan_targets().next().is_none());
    assert!(!b.can_disarm_charge(1, 2));
    assert!(b.select_human(1)); // The planter has no detector.
    assert_eq!(
        b.detected_ivan_targets().collect::<alloc::vec::Vec<_>>(),
        [2]
    );
    assert!(b.select_human(4));
    assert!(b.can_disarm_charge(1, 2));
    b.configure_bomb_sight(1, 0);
    b.configure_bomb_sight(3, 10);
    for _ in 0..46 {
        b.tick_status();
    }
    assert_eq!(b.visible_ivan_ticks(2), None);
    assert!(b.order_disarm_charge(&[1], 2).is_empty());
    for side in [1, 0] {
        assert!(b.select_human(side));
        assert!(b.visible_ivan_ticks(2).is_some());
    }
}

#[test]
fn disarm_tracks_the_object_refuses_ordinary_units_and_clears_only_the_fuse() {
    for kind in [KIND_TANK, KIND_BASE] {
        let mut b = disarm_fixture(2, kind);
        let before = (b.units[0].hp, b.units[1].hp);
        assert!(b.order_disarm_charge(&[1], 2).is_empty());
        b.tick_status();
        b.tick_status();
        assert!(b.disarm_cursor(&[3, 1], 2));
        assert_eq!(b.order_disarm_charge(&[3, 1, 1], 2), &[1]);
        assert_eq!(
            b.player_order_target(1),
            Some(crate::battle::OrderTarget::Attack { target: 2 })
        );
        assert_eq!(b.player_order_target(3), None);
        assert!(!b.can_player_attack(&[1], 4));
        for _ in 0..160 {
            b.tick();
            if !b.has_ivan_charge(2) {
                break;
            }
        }
        assert!(!b.has_ivan_charge(2));
        assert_eq!(b.agents[0].cooldown, 20);
        assert_eq!(b.player_order_target(1), None);
        assert_eq!((b.units[0].hp, b.units[1].hp), before);
        assert_eq!(b.units[1].side, SIDE_PLAYER);
        assert!(b.order_disarm_charge(&[1], 2).is_empty());
    }
}

#[test]
fn disarm_rechecks_its_contact_weapon_and_cancels_on_stop_or_lost_charge() {
    let mut b = disarm_fixture(4, KIND_TANK);
    b.tick_status();
    b.tick_status();
    let before = b.units[1].hp;
    b.agents[0].ballistics[0].contact_fire_up = 5;
    assert_eq!(b.order_disarm_charge(&[1], 2), &[1]);
    b.tick();
    assert!(b.has_ivan_charge(2));
    b.stop(&[1]);
    for _ in 0..8 {
        b.tick();
    }
    assert!(b.has_ivan_charge(2));
    assert_eq!(b.order_disarm_charge(&[1], 2), &[1]);
    b.warhead_hit(0, 1, 0, 0, None);
    b.tick();
    assert_eq!(b.player_order_target(1), None);
    assert_eq!(b.units[1].hp, before);
    b.warhead_hit(
        3,
        1,
        0,
        0,
        Some(WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }),
    );
    b.tick_status();
    b.tick_status();
    assert!(b.configure_warhead(1, 0, WarheadEffects::default()));
    assert!(!b.can_disarm_charge(1, 2));
}

#[test]
fn disarm_cursor_keeps_first_on_equal_rank_and_distance_and_rejects_self_shots() {
    let mut b = disarm_fixture(4, KIND_TANK);
    b.tick_status();
    b.tick_status();
    assert!(b.configure(3, bomber_spec(2)));
    b.units[2].x = 6;
    b.units[2].y = 5;
    assert!(b.disarm_cursor(&[1, 3], 2));
    assert!(!b.disarm_cursor(&[3, 1], 2));
    b.warhead_hit(
        3,
        0,
        0,
        0,
        Some(WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }),
    );
    b.tick_status();
    b.tick_status();
    assert!(b.disarm_cursor(&[1], 1));
    assert!(b.order_disarm_charge(&[1], 1).is_empty());
}

#[test]
fn plant_order_replaces_an_idle_visit_before_the_first_step() {
    let mut b = Battle::new(
        12,
        12,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 8, 4),
            u(2, SIDE_ENEMY, KIND_BASE, 3, 4),
        ],
        open(12, 12),
    );
    b.set_campaign(true);
    b.seed_scenario(3);
    b.set_infantry_attack_ticks(14);
    assert!(b.configure(1, bomber_spec(1)));
    assert!(b.configure_motion(1, 100));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }
    ));
    b.seed_infantry_spots(&[(1, 0)]);
    b.agents[0].scan.visit = 90;
    assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
    assert_eq!(b.agents[0].scan.visit, 1);
    let mut rng = b.scenario_rng.clone();
    let next = 15 + rng.range(0..=2);
    b.tick = 1;
    b.tick_cooldowns();
    assert_eq!(b.agents[0].scan.visit, next);
    assert_eq!(b.scenario_rng, rng);
}

#[test]
fn close_attack_visits_use_the_planar_center_before_advancing() {
    for (gap, range, close, half) in [
        (1, 2, false, false),
        (2, 2, false, true),
        (3, 2, false, true),
        (4, 2, false, false),
        (2, 3, false, false),
        (2, 3, true, true),
    ] {
        let mut b = Battle::new(
            12,
            12,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 4 + gap),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            open(12, 12),
        );
        b.set_campaign(true);
        b.seed_scenario(3);
        b.set_infantry_attack_ticks(14);
        assert!(b.reserve_structure(2, 3, 1));
        assert!(b.configure(1, bomber_spec(range)));
        assert!(b.configure_motion(1, 100));
        assert!(b.configure_close_range(1, close));
        b.seed_infantry_spots(&[(1, 0)]);
        b.attack(&[1], 2);
        let mut rng = b.scenario_rng.clone();
        let period = 14 + rng.range(0..=2);
        b.tick = 1;
        b.tick_cooldowns();
        assert_eq!(
            b.agents[0].scan.visit,
            1 + if half { period / 2 } else { period }
        );
        assert_eq!(b.scenario_rng, rng);
    }
}

#[test]
fn a_stationary_plant_uses_direct_reach_but_an_approach_finishes_its_walk() {
    let mut b = Battle::new(
        12,
        12,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 7),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
        ],
        open(12, 12),
    );
    assert!(b.reserve_structure(2, 3, 2));
    let mut spec = bomber_spec(1);
    spec.range_256 = 384;
    assert!(b.configure(1, spec));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }
    ));
    b.agents[0].ballistics[0].cell_rangefinding = true;
    assert!(b.ivan_in_range(0, 1));
    b.agents[0].maneuver = Maneuver::ChargeApproach { target: 2 };
    assert!(!b.ivan_in_range(0, 1));
    b.agents[0].spec.as_mut().unwrap().range_256 = 640;
    assert!(b.ivan_in_range(0, 1));
    b.agents[0].spec.as_mut().unwrap().range_256 = 384;
    b.clear_maneuver(0);
    assert!(b.ivan_in_range(0, 1));
}

fn ranged_planter(from: (i32, i32)) -> Battle {
    let mut b = Battle::new(
        16,
        16,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, from.0, from.1),
            u(2, SIDE_ENEMY, KIND_BASE, 5, 5),
        ],
        open(16, 16),
    );
    assert!(b.reserve_structure(2, 3, 2));
    let mut spec = bomber_spec(2);
    spec.range_256 = 640;
    assert!(b.configure(1, spec));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }
    ));
    assert!(b.configure_motion(1, 1));
    assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Foot));
    b.agents[0].ballistics[0].cell_rangefinding = true;
    b
}

#[test]
fn ranged_planter_projects_before_rounding_the_foundation_center() {
    for (start, goal) in [((10, 5), (8, 5)), ((5, 10), (6, 8))] {
        let mut b = ranged_planter(start);
        assert_eq!(b.ivan_chase_goal(0, 1), Some(goal));
        assert_eq!(b.ivan_chase_goal(0, 1), Some(goal));
    }
    let mut stationary = ranged_planter((9, 6));
    assert!(stationary.ivan_in_range(0, 1));
    assert_eq!(stationary.ivan_chase_goal(0, 1), None);
}

#[test]
fn a_blocked_firing_cell_is_replaced_without_retargeting() {
    let mut b = ranged_planter((10, 5));
    assert_eq!(b.ivan_chase_goal(0, 1), Some((8, 5)));
    let mut mask = vec![true; 16 * 16];
    mask[5 * 16 + 8] = false;
    assert!(b.set_playable(mask));
    let next = b.ivan_chase_goal(0, 1).expect("open alternative");
    assert_ne!(next, (8, 5));
    assert!(b.cell_playable(next.0, next.1));
}

#[test]
fn contact_routes_follow_the_victim_instead_of_the_first_open_ring_cell() {
    for ((x, y), goal) in [
        ((10, 5), (6, 5)),
        ((5, 10), (5, 6)),
        ((0, 5), (4, 5)),
        ((5, 0), (5, 4)),
    ] {
        let mut b = Battle::new(
            12,
            12,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, x, y),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 5),
            ],
            open(12, 12),
        );
        assert!(b.configure(1, bomber_spec(1)));
        assert!(b.configure_warhead(
            1,
            0,
            WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }
        ));
        assert_eq!(b.ivan_chase_goal(0, 1), Some(goal));
        assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
        for _ in 0..32 {
            b.tick();
            if b.has_ivan_charge(2) {
                break;
            }
        }
        assert!(b.has_ivan_charge(2));
        assert_eq!((b.units[0].x, b.units[0].y), goal);
    }
}

#[test]
fn charge_reaches_the_configured_outer_ring_only() {
    let mut b = Battle::new(
        13,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 10, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 11, 0),
        ],
        open(13, 1),
    );
    b.set_charge_payload(charge(10 * 256, 1000));
    b.set_combat_damage(CombatDamage {
        ivan_damage: 10,
        ..CombatDamage::default()
    });
    let center = b.index_of(1).unwrap();
    b.queue_charge(center, 0, SIDE_PLAYER);
    b.resolve_death_chain();
    assert_eq!(
        b.units[b.index_of(2).unwrap()].hp,
        default_hp(KIND_INFANTRY) - 10
    );
    assert_eq!(
        b.units[b.index_of(3).unwrap()].hp,
        default_hp(KIND_INFANTRY)
    );
}

#[test]
fn explicit_charge_turns_and_arms_at_the_far_wall() {
    let mut b = Battle::new(
        12,
        9,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 8, 4),
            u(2, SIDE_ENEMY, KIND_BASE, 5, 3),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        ],
        open(12, 9),
    );
    assert!(b.reserve_structure(2, 3, 2));
    assert!(b.configure(1, bomber_spec(1)));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }
    ));
    assert!(b.configure_body_turn(1, 720));
    assert!(b.seed_body_yaw(1, 64));
    assert!(!b.can_plant_charge(1, 1));
    assert_eq!(b.order_place_bomb(&[3], 2, false), 0);
    assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
    let hp = b.units[b.index_of(2).unwrap()].hp;
    for _ in 0..24 {
        b.tick();
        if b.has_ivan_charge(2) {
            break;
        }
    }
    assert!(b.has_ivan_charge(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].hp, hp);
    assert!(!b.can_plant_charge(1, 2));
}

#[test]
fn arming_action_needs_continuous_contact_and_restarts_after_stop() {
    let mut b = Battle::new(
        12,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 3),
        ],
        open(12, 8),
    );
    assert!(b.configure(1, bomber_spec(1)));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }
    ));
    b.agents[0].ballistics[0].contact_fire_up = 6;
    assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
    for stage in 0..4 {
        b.tick();
        assert_eq!(b.infantry_fire_frame(1), Some(stage));
        assert!(!b.has_ivan_charge(2));
    }
    b.stop(&[1]);
    b.tick();
    assert_eq!(b.infantry_fire_frame(1), None);
    assert_eq!(b.order_place_bomb(&[1], 2, false), 1);
    for _ in 0..6 {
        b.tick();
        assert!(!b.has_ivan_charge(2));
    }
    b.tick();
    assert!(b.has_ivan_charge(2));
}

#[test]
fn footprint_range_lets_edge_plant_on_wide_base() {
    let mut b = Battle::new(
        12,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 2),
        ],
        open(12, 8),
    );
    assert!(b.configure(1, bomber_spec(5)));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        },
    ));
    assert!(b.reserve_structure(2, 3, 2));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(
        b.ivan_in_range(ai, ti),
        "direct reach includes the foundation"
    );
    b.agents[ai].ballistics[0].style = 1;
    assert!(!b.ivan_in_range(ai, ti), "an arc must reach the centre");
    b.agents[ai].ballistics[0].style = 0;
    b.agents[ai].move_cooldown = 1;
    assert!(
        !b.ivan_in_range(ai, ti),
        "do not plant from a reserved cell"
    );

    let mut far = Battle::new(
        16,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            u(2, SIDE_ENEMY, KIND_BASE, 10, 2),
        ],
        open(16, 8),
    );
    assert!(far.configure(1, bomber_spec(5)));
    assert!(far.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        },
    ));
    assert!(far.reserve_structure(2, 3, 2));
    let ai = far.index_of(1).unwrap();
    let ti = far.index_of(2).unwrap();
    assert!(!far.ivan_in_range(ai, ti));
    far.agents[ai].order = Order::Attack { target: 2 };
    assert!(
        far.ivan_chase_goal(ai, ti).is_some(),
        "out-of-range Ivan must chase"
    );
}

#[test]
fn plant_stops_attack_and_fuse_survives_planter_death() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ],
        open(8, 4),
    );
    b.set_combat_damage(CombatDamage {
        ivan_timed_delay: 5,
        ivan_damage: 50,
        ..CombatDamage::default()
    });
    assert!(b.configure(1, bomber_spec(5)));
    assert!(b.configure_warhead(
        1,
        0,
        WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        },
    ));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    b.agents[ai].order = Order::Attack { target: 2 };
    let r = b.warhead_hit(
        ai,
        ti,
        0,
        0,
        Some(WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }),
    );
    assert!(!r.detonate_normally);
    assert!(b.has_ivan_charge(2));
    assert!(
        matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
        "FireOnce stop after plant"
    );
    assert_eq!(b.ivan_ticks_left(2), Some(5));
    // Kill planter; charge must remain.
    let pi = b.index_of(1).unwrap();
    b.units[pi].hp = 0;
    b.status_forget(1);
    assert!(b.has_ivan_charge(2), "charge survives planter death");
    assert_eq!(b.ivan_ticks_left(2), Some(5));
}

#[test]
fn fuse_splash_hurts_neighbor() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open(8, 4),
    );
    b.set_combat_damage(CombatDamage {
        ivan_timed_delay: 1,
        ivan_damage: 80,
        ..CombatDamage::default()
    });
    b.set_charge_payload(charge(384, 250));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    let r = b.warhead_hit(
        ai,
        ti,
        0,
        0,
        Some(WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }),
    );
    assert!(r.applied_special);
    assert!(b.has_ivan_charge(2));
    // Re-arm fuse to 1 tick (plant used combat delay=1 already; tick once).
    let neighbor_before = b.units[b.index_of(3).unwrap()].hp;
    b.tick_status();
    assert!(!b.has_ivan_charge(2));
    let [blast] = b.impacts() else {
        panic!("one explosion")
    };
    assert_eq!((blast.from, blast.tx, blast.ty), (1, 2, 1));
    let neighbor_after = b.index_of(3).map(|i| b.units[i].hp).unwrap_or(0);
    assert!(
        neighbor_after < neighbor_before,
        "CellSpread must splash neighbor: {neighbor_before} → {neighbor_after}"
    );
}

#[test]
fn already_charged_target_rejects_second_plant() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
        ],
        open(6, 4),
    );
    b.set_combat_damage(CombatDamage {
        ivan_timed_delay: 9,
        ..CombatDamage::default()
    });
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(
        b.warhead_hit(
            ai,
            ti,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }),
        )
        .applied_special
    );
    assert!(b.has_ivan_charge(2));
    let left = b.ivan_ticks_left(2);
    let _ = b.warhead_hit(
        ai,
        ti,
        0,
        0,
        Some(WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        }),
    );
    assert_eq!(
        b.ivan_ticks_left(2),
        left,
        "second plant must not reset fuse"
    );
}

#[test]
fn charged_deaths_clear_all_secondary_occupants_before_compaction() {
    // The dying tank sets off another, lower-id charge. The splash
    // reaches a building on one side and the last infantry row on the other.
    let mut b = Battle::new(
        10,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 3, 1),
            u(3, SIDE_ENEMY, KIND_TANK, 4, 1),
            u(4, SIDE_ENEMY, KIND_TANK, 5, 1),
            u(5, SIDE_PLAYER, KIND_TANK, 9, 1),
            u(6, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
        ],
        open(10, 5),
    );
    assert!(b.reserve_structure(2, 1, 2));
    b.set_combat_damage(CombatDamage {
        ivan_timed_delay: 99,
        ivan_damage: 5000,
        ..CombatDamage::default()
    });
    b.set_charge_payload(charge(256, 1000));
    for target in [3, 4, 5] {
        let bomb = WarheadEffects {
            ivan_bomb: true,
            ..WarheadEffects::default()
        };
        let ti = b.index_of(target).unwrap();
        assert!(b.warhead_hit(0, ti, 0, 0, Some(bomb)).applied_special);
    }
    b.units[3].hp = 0;
    b.cull_dead();

    assert_eq!(
        b.units.iter().map(|u| u.id).collect::<alloc::vec::Vec<_>>(),
        [1, 5]
    );
    assert_eq!(b.structure_size(2), None);
    assert!(!b.has_ivan_charge(3) && !b.has_ivan_charge(4));
    assert_eq!(
        b.ivan_ticks_left(5),
        Some(99),
        "living fuses must not advance"
    );
    for (x, y) in [(3, 1), (3, 2), (4, 1), (5, 1), (6, 1)] {
        assert_eq!(b.occ[b.cell_index(x, y).unwrap()], 0, "occupied at {x},{y}");
    }
    assert_eq!(b.occ[b.cell_index(9, 1).unwrap()], 2);
    assert!(b.reinforce_exact(u(7, SIDE_PLAYER, KIND_TANK, 6, 1), 0));
    let marks = b.occ.clone();
    b.rebuild_occupancy();
    assert_eq!(b.occ, marks);
}

#[test]
fn charged_unit_death_detonates_on_forget() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open(8, 4),
    );
    b.set_combat_damage(CombatDamage {
        ivan_timed_delay: 99,
        ivan_damage: 60,
        ..CombatDamage::default()
    });
    b.set_charge_payload(charge(384, 250));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(
        b.warhead_hit(
            ai,
            ti,
            0,
            0,
            Some(WarheadEffects {
                ivan_bomb: true,
                ..WarheadEffects::default()
            }),
        )
        .applied_special
    );
    let neighbor_before = b.units[b.index_of(3).unwrap()].hp;
    // Premature death while fuse still running → splash on forget/cull.
    b.units[ti].hp = 0;
    b.status_forget(2);
    assert!(!b.has_ivan_charge(2));
    let neighbor_after = b.index_of(3).map(|i| b.units[i].hp).unwrap_or(0);
    assert!(
        neighbor_after < neighbor_before,
        "death of charged unit must splash"
    );
}
