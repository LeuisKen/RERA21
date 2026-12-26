use super::super::{
    KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, Special, TARGETS_AIR,
    TARGETS_GROUND, Unit, UnitSpec, default_hp,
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

fn wpn(targets: u8, range_cells: i32, damage: i32, rof: u16) -> WeaponSpec {
    WeaponSpec {
        targets,
        range_256: range_cells * 256,
        damage,
        rof,
        verses: [1000; 11],
    }
}

fn bal(tag: u8) -> Ballistics {
    let mut anim = [0u8; 16];
    anim[0] = tag;
    Ballistics {
        anim,
        edge_1000: 1000,
        ..Ballistics::default()
    }
}

fn stage(threshold: u32, ground_dmg: i32, air_dmg: i32, tag: u8) -> SpinStage {
    SpinStage {
        threshold,
        weapons: [
            wpn(TARGETS_GROUND, 5, ground_dmg, 8),
            wpn(TARGETS_AIR, 5, air_dmg, 8),
        ],
        ballistics: [bal(tag), bal(tag.wrapping_add(1))],
    }
}

/// Three-stage ladder: thresholds 10 / 20 / 30, rateUp 10 → one tracking tick per stage.
fn ladder3(up: u16, down: u16) -> SpinProfile {
    SpinProfile {
        stages: vec![
            stage(10, 10, 11, b'A'),
            stage(20, 20, 21, b'B'),
            stage(30, 30, 31, b'C'),
        ],
        up,
        down,
    }
}

fn base_spec() -> UnitSpec {
    UnitSpec {
        max_hp: 800,
        targets: TARGETS_GROUND,
        range_256: 5 * 256,
        damage: 10,
        rof: 8,
        speed: 0,
        armor: 0,
        verses: [1000; 11],
        secondary: Some(wpn(TARGETS_AIR, 5, 11, 8)),
    }
}

fn tank_spec() -> UnitSpec {
    UnitSpec {
        max_hp: 240,
        targets: TARGETS_GROUND,
        range_256: 5 * 256,
        damage: 10,
        rof: 8,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: Some(wpn(TARGETS_AIR, 5, 11, 8)),
    }
}

fn primary_damage(b: &Battle, id: u32) -> i32 {
    let i = b.index_of(id).unwrap();
    b.agents[i].spec.as_ref().unwrap().damage
}

fn primary_anim0(b: &Battle, id: u32) -> u8 {
    let i = b.index_of(id).unwrap();
    b.agents[i].ballistics[0].anim[0]
}

#[test]
fn configure_rejects_invalid_profiles_atomically() {
    let mut b = Battle::new(
        6,
        4,
        vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
        open_map(6, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.agents[b.index_of(1).unwrap()].spin.is_none());

    // Too few stages.
    assert!(!b.configure_spin(
        1,
        SpinProfile {
            stages: vec![stage(10, 10, 11, b'A')],
            up: 1,
            down: 1,
        }
    ));
    assert!(b.spin_stage(1).is_none());

    // Non-increasing thresholds.
    assert!(!b.configure_spin(
        1,
        SpinProfile {
            stages: vec![stage(10, 10, 11, b'A'), stage(10, 20, 21, b'B')],
            up: 1,
            down: 1,
        }
    ));
    assert!(b.spin_stage(1).is_none());

    // Decreasing.
    assert!(!b.configure_spin(
        1,
        SpinProfile {
            stages: vec![stage(20, 10, 11, b'A'), stage(10, 20, 21, b'B')],
            up: 1,
            down: 1,
        }
    ));

    // Nine ascending thresholds are valid.
    let mut stages = Vec::new();
    for i in 0..9u32 {
        stages.push(stage(10 * (i + 1), 10, 11, b'X'));
    }
    assert!(b.configure_spin(
        1,
        SpinProfile {
            stages,
            up: 1,
            down: 1
        }
    ));
    assert!(b.spin_stage(1).is_some());

    // Missing unit / dead / no spec.
    assert!(!b.configure_spin(99, ladder3(10, 5)));
    let mut bare = Battle::new(
        4,
        4,
        vec![u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
        open_map(4, 4),
    );
    assert!(!bare.configure_spin(2, ladder3(10, 5)));
    let di = b.index_of(1).unwrap();
    b.units[di].hp = 0;
    assert!(!b.configure_spin(1, ladder3(10, 5)));
}

#[test]
fn configure_applies_stage_zero_without_resetting_cooldown() {
    let mut b = Battle::new(
        6,
        4,
        vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
        open_map(6, 4),
    );
    assert!(b.configure(1, tank_spec()));
    let i = b.index_of(1).unwrap();
    b.agents[i].cooldown = 12;
    assert!(b.configure_spin(1, ladder3(10, 5)));
    assert_eq!(b.spin_stage(1), Some(0));
    assert_eq!(primary_damage(&b, 1), 10);
    assert_eq!(primary_anim0(&b, 1), b'A');
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 12);
    assert_eq!(b.units[b.index_of(1).unwrap()].id, 1);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, default_hp(KIND_TANK));
}

#[test]
fn idle_without_target_stays_stage_zero() {
    let mut b = Battle::new(
        6,
        4,
        vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
        open_map(6, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    for _ in 0..5 {
        b.tick_spin();
    }
    assert_eq!(b.spin_stage(1), Some(0));
    assert_eq!(primary_damage(&b, 1), 10);
}

#[test]
fn tracking_raises_stages_and_swaps_weapons() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    b.attack(&[1], 9);
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Attack { target: 9 }
    ));

    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(1));
    assert_eq!(primary_damage(&b, 1), 20);
    assert_eq!(primary_anim0(&b, 1), b'B');

    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(2));
    assert_eq!(primary_damage(&b, 1), 30);
    assert_eq!(primary_anim0(&b, 1), b'C');

    // Cap at last threshold; stage stays max.
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(2));
    assert_eq!(primary_damage(&b, 1), 30);
}

#[test]
fn cooldown_does_not_block_spin_up() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    b.attack(&[1], 9);
    let i = b.index_of(1).unwrap();
    b.agents[i].cooldown = 99;
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(1));
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 99);
}

#[test]
fn stop_attack_decays_back_to_first_stage() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    b.attack(&[1], 9);
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    b.tick_spin();
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(2));

    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Idle;
    // Three increments of ten, six decrements of five.
    for _ in 0..6 {
        b.tick_spin();
    }
    assert_eq!(b.spin_stage(1), Some(0));
    assert_eq!(primary_damage(&b, 1), 10);
    assert_eq!(primary_anim0(&b, 1), b'A');
}

#[test]
fn rate_down_zero_snaps_progress_when_not_tracking() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 0)));
    b.attack(&[1], 9);
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(1));
    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Idle;
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    assert_eq!(primary_damage(&b, 1), 10);
}

#[test]
fn power_loss_stops_spin_up_and_decays() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, base_spec()));
    assert!(b.configure_special(
        1,
        Special {
            powered: true,
            ..Special::default()
        }
    ));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    b.set_control_power(true);
    b.attack(&[1], 9);
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(1));

    b.set_control_power(false);
    // Unpowered: not tracking → decay.
    for _ in 0..3 {
        b.tick_spin();
    }
    assert_eq!(b.spin_stage(1), Some(0));
    assert_eq!(primary_damage(&b, 1), 10);
}

#[test]
fn ground_air_retarget_keeps_tracking_when_in_range() {
    let mut b = Battle::new(
        10,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(8, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
        ],
        open_map(10, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    // Air target.
    let air = b.index_of(9).unwrap();
    b.agents[air].mobility = MOBILITY_FLY;

    b.attack(&[1], 8);
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(1));

    // Switch to air target still in AA range — keep spinning up.
    b.attack(&[1], 9);
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(2));
    // Stage swap still writes the ground primary slot for this ladder rung.
    assert_eq!(primary_damage(&b, 1), 30);

    // Move air target out of range → decay path.
    let air_i = b.index_of(9).unwrap();
    b.units[air_i].x = 9;
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(2));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(2));
    b.tick_spin();
    // Progress is now 15, below the final threshold.
    assert_eq!(b.spin_stage(1), Some(1));
}

#[test]
fn out_of_range_target_does_not_spin_up() {
    let mut b = Battle::new(
        12,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 10, 1),
        ],
        open_map(12, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(10, 5)));
    // Force Attack even though out of range (attack() filters engage, not range).
    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Attack { target: 9 };
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
}

#[test]
fn a_held_trigger_starts_one_report_per_stage_and_releases_once() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(1, ladder3(40, 50)));
    b.attack(&[1], 9);
    for expected in [0, 1, 2, 2] {
        b.tick_spin();
        assert_eq!(b.spin_stage(1), Some(expected));
    }
    b.agents[0].order = Order::Idle;
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(1));
    b.tick_spin();
    assert_eq!(b.spin_stage(1), Some(0));
    assert_eq!(b.rotary_frame_at(0), Some(4));
    let reports: Vec<_> = b
        .combat_visuals()
        .iter()
        .filter_map(|event| match event.kind {
            super::super::CombatVisualKind::RotaryReport { stage, .. } => Some(stage),
            _ => None,
        })
        .collect();
    assert_eq!(reports, [Some(0), Some(1), Some(2), None]);
}

#[test]
fn eight_stage_strict_ladder_accepted() {
    let mut stages = Vec::new();
    for i in 0..8u32 {
        stages.push(stage(10 * (i + 1), 10 + i as i32, 11, b'0' + i as u8));
    }
    let mut b = Battle::new(
        4,
        4,
        vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
        open_map(4, 4),
    );
    assert!(b.configure(1, tank_spec()));
    assert!(b.configure_spin(
        1,
        SpinProfile {
            stages,
            up: 1,
            down: 1,
        }
    ));
    assert_eq!(b.spin_stage(1), Some(0));
}
