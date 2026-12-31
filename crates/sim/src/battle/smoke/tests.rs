use super::*;
use crate::battle::{SIDE_ENEMY, SIDE_PLAYER, Unit, UnitAbilityBind, default_hp};
use alloc::vec;

fn profile(lifetime: u32) -> SmokeProfile {
    SmokeProfile {
        lifetime,
        interval: 10,
        radius: 5,
        slowdown: 2500,
        cutoff: 13 * ONE,
        fade: 12 * ONE + ONE / 2,
        max_ec: 80,
        translucency: 50,
        velocity: 9 * ONE,
        deceleration: ONE / 20,
        wind: [0; 2],
        start: 0,
        end: 20,
        advance: 4,
        delete_at_end: true,
    }
}

fn vehicle() -> Battle {
    let unit = Unit {
        id: 1,
        side: SIDE_PLAYER,
        kind: KIND_TANK,
        x: 1,
        y: 2,
        hp: default_hp(KIND_TANK),
    };
    let opponent = Unit {
        id: 2,
        side: SIDE_ENEMY,
        x: 3,
        ..unit
    };
    let mut battle = Battle::new(4, 4, vec![unit, opponent], vec![false; 16]);
    assert!(battle.winner.is_none());
    battle.seed_scenario(3);
    assert!(battle.configure_abilities(
        1,
        UnitAbilityBind {
            type_key: 1,
            ..Default::default()
        }
    ));
    battle.bind_damage_smoke(
        1,
        DamageVent {
            offset: [0, 0, 20],
            sources: vec![Arc::new(DamageSource {
                image: "Cloud".into(),
                damaging: false,
                profile: profile(u32::MAX),
            })],
            yellow: 500,
            red: 250,
        },
    );
    battle
}

#[test]
fn initial_health_does_not_emit_until_a_hit_crosses_a_band() {
    for kind in [KIND_BASE, KIND_TANK] {
        let mut b = vehicle();
        b.units[0].kind = kind;
        let max = b.unit_max_hp(0);
        b.units[0].hp = max / 2 - 1;
        let rng = b.scenario_rng.clone();
        b.tick = 1;
        b.visit_projectiles(0);
        assert_eq!(b.scenario_rng, rng);
        assert!(b.damage_smoke.active.is_empty());
        assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
        assert!(b.damage_smoke.active.is_empty());
        let hit = b.units[0].hp - max / 4;
        assert_eq!(b.power_damage(1, hit, 0, SIDE_ENEMY, true), hit);
        assert_eq!(b.damage_smoke.active.len(), 1);
        b.tick = 11;
        b.visit_projectiles(0);
        assert_eq!(b.damage_smoke().next().unwrap().owner, 1);
    }
}

#[test]
fn vehicle_smoke_starts_below_yellow_only() {
    let mut b = vehicle();
    let half = b.unit_max_hp(0) / 2;
    let rng = b.scenario_rng.clone();
    assert_eq!(b.power_damage(1, half, 0, SIDE_ENEMY, true), half);
    b.tick = 1;
    b.visit_projectiles(0);
    assert!(b.damage_smoke.active.is_empty());
    assert!(b.damage_smoke().next().is_none());
    assert_eq!(b.scenario_rng, rng);
    assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
    b.tick = 11;
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke().next().unwrap().owner, 1);
}

#[test]
fn building_smoke_still_starts_at_yellow() {
    let mut b = vehicle();
    b.units[0].kind = KIND_BASE;
    let max = b.unit_max_hp(0);
    b.units[0].hp = max;
    let half = max / 2;
    assert_eq!(b.power_damage(1, half, 0, SIDE_ENEMY, true), half);
    b.tick = 1;
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke().next().unwrap().owner, 1);
}

#[test]
fn repair_then_another_hit_restarts_smoke_while_previous_puffs_drift() {
    let mut b = vehicle();
    let half = b.unit_max_hp(0) / 2;
    assert_eq!(b.power_damage(1, half + 1, 0, SIDE_ENEMY, true), half + 1);
    b.tick = 1;
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke().count(), 1);
    assert!(b.heal_mobile(1, 2));
    b.tick = 2;
    b.visit_projectiles(0);
    assert!(b.damage_smoke.attached.is_empty());
    assert_eq!(b.damage_smoke().count(), 1);
    b.tick = 3;
    assert_eq!(b.power_damage(1, 2, 0, SIDE_ENEMY, true), 2);
    assert_eq!(b.damage_smoke.active.len(), 2);
    for tick in 3..=11 {
        b.tick = tick;
        b.visit_projectiles(0);
    }
    assert_eq!(b.damage_smoke().count(), 2);
    for tick in 12..=220 {
        b.tick = tick;
        b.visit_projectiles(0);
    }
    assert_eq!(b.damage_smoke.active.len(), 1);
    assert!(b.damage_smoke.attached.contains(&1));
    assert!(b.damage_smoke().next().is_some());
    b.power_damage(1, half / 2, 0, SIDE_ENEMY, true);
    assert_eq!(b.damage_smoke.active.len(), 1);
}

#[test]
fn power_hit_starts_one_system_on_the_scenario_grid_and_smoke_outlives_owner() {
    let mut b = vehicle();
    let mut rng = b.scenario_rng.clone();
    b.tick = 359;
    let max = default_hp(KIND_TANK);
    assert_eq!(
        b.power_damage(1, max / 2 - 1, 0, SIDE_ENEMY, true),
        max / 2 - 1
    );
    assert!(b.damage_smoke.active.is_empty());
    assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
    assert_eq!(b.units[0].hp, max / 2);
    assert!(b.damage_smoke.active.is_empty());
    // A hit ending exactly at the yellow boundary must not schedule smoke or
    // consume scenario RNG. The following hit crossing below it does.
    assert_eq!(b.scenario_rng, rng);
    assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
    assert_eq!(b.damage_smoke.active.len(), 1);
    for tick in 359..=360 {
        b.tick = tick;
        b.visit_projectiles(0);
        assert!(b.damage_smoke().next().is_none());
        assert_eq!(b.scenario_rng, rng);
    }
    b.tick = 361;
    b.visit_projectiles(0);
    for _ in 0..4 {
        rng.next_u32();
    }
    assert_eq!(b.scenario_rng, rng);
    let sample = b.damage_smoke().next().unwrap();
    assert_eq!(sample.position, [253, 512, 30]);
    assert_eq!(
        (sample.image, sample.frame, sample.translucency),
        ("Cloud", 0, 50)
    );
    b.tick = 362;
    assert_eq!(b.power_damage(1, max / 4, 0, SIDE_ENEMY, true), max / 4);
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke.active.len(), 1);
    if rng.next_u32() & 3 == 0 {
        rng.next_u32();
        rng.next_u32();
    }
    assert_eq!(b.scenario_rng, rng);
    assert_eq!(b.damage_smoke().next().unwrap().position[2], 37);
    assert_eq!(b.power_damage(1, max, 0, SIDE_ENEMY, true), max / 4 - 1);
    for tick in 363..=371 {
        b.tick = tick;
        b.visit_projectiles(0);
        assert_eq!(b.damage_smoke().count(), 1);
    }
    for tick in 372..=522 {
        b.tick = tick;
        b.visit_projectiles(0);
    }
    assert!(b.damage_smoke.active.is_empty());
    assert!(b.damage_smoke.attached.is_empty());
}

#[test]
fn adjacent_expirations_defer_smoke_age_and_drift_together() {
    let mut b = vehicle();
    b.tick = 359;
    // The newest animation ends first. Each expiration advances the
    // next older animation to the slot immediately before the emitter.
    for ticks in [59, 48, 28, 22] {
        b.admit_animation(ticks);
    }
    let max = default_hp(KIND_TANK);
    assert_eq!(
        b.power_damage(1, max / 2 + 1, 0, SIDE_ENEMY, true),
        max / 2 + 1
    );
    let mut held = Vec::new();
    for tick in 359..=442 {
        b.tick = tick;
        if tick == 364 {
            assert_eq!(b.power_damage(1, max, 0, SIDE_ENEMY, true), max / 2 - 1);
        }
        let rng = b.scenario_rng.clone();
        let before = b.damage_smoke().next().map(|p| p.position);
        b.visit_projectiles(0);
        let after = b.damage_smoke().next().map(|p| p.position);
        assert_eq!(after.is_some(), (361..442).contains(&tick), "tick {tick}");
        if before.is_some() && before == after {
            assert_eq!(rng, b.scenario_rng);
            held.push(tick);
        }
    }
    assert_eq!(held, [381, 387, 407, 418]);
    assert!(b.damage_smoke.attached.is_empty());
}

#[test]
fn earlier_animation_chooses_its_ground_effect_before_a_same_step_emission() {
    let mut b = vehicle();
    b.tick = 359;
    let earlier = b.admit_animation(6);
    let half = default_hp(KIND_TANK) / 2;
    assert_eq!(b.power_damage(1, half + 1, 0, SIDE_ENEMY, true), half + 1);
    b.visit_projectiles(0);
    let effect = crate::battle::GroundEffect {
        delay: 2,
        scorch: true,
        crater: true,
        ..Default::default()
    };
    b.schedule_ground_contact(earlier, 361, 1, 2, effect);
    let mut rng = b.scenario_rng.clone();
    b.tick = 360;
    b.visit_projectiles(0);
    assert_eq!(b.scenario_rng, rng);
    b.tick = 361;
    b.visit_projectiles(0);
    rng.range(0..=i32::MAX as u32 - 1);
    let expected = Puff::spawn(&mut rng, 0, [256, 512, 20], &profile(u32::MAX), 10 * ONE);
    assert_eq!(b.damage_smoke().next().unwrap().position, expected.offset);
    assert_eq!(b.scenario_rng, rng);
}

#[test]
fn repaired_before_first_emission_stops_without_a_particle_or_draw() {
    let mut b = vehicle();
    let rng = b.scenario_rng.clone();
    b.tick = 9;
    let max = default_hp(KIND_TANK);
    assert_eq!(
        b.power_damage(1, max * 3 / 4, 0, SIDE_ENEMY, true),
        max * 3 / 4
    );
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke.active.len(), 1);
    b.units[0].hp = max;
    for tick in 10..=11 {
        b.tick = tick;
        b.visit_projectiles(0);
    }
    assert!(b.damage_smoke.active.is_empty());
    assert_eq!(b.scenario_rng, rng);
}

#[test]
fn two_vents_consume_position_velocity_lifetime_then_drift_in_order() {
    let mut b = Battle::new(8, 8, vec![], vec![false; 64]);
    b.seed_scenario(3);
    let p = profile(1);
    let mut serial = 0;
    let mut a = SmokeEmitter::new([-92, -208, 312], &p);
    let mut c = SmokeEmitter::new([-92, 208, 312], &p);
    b.tick = 1;
    assert!(a.step(&mut b, &p, &mut serial));
    assert!(c.step(&mut b, &p, &mut serial));
    assert_eq!(a.puffs[0].offset, [-95, -208, 322]);
    assert_eq!(c.puffs[0].offset, [-92, 210, 322]);
    assert_eq!(a.puffs[0].remaining, 124);
    assert_eq!(c.puffs[0].remaining, 83);
    b.tick = 2;
    assert!(a.step(&mut b, &p, &mut serial));
    assert!(c.step(&mut b, &p, &mut serial));
    assert_eq!(a.puffs[0].offset[2], 329);
    assert_eq!(c.puffs[0].offset[2], 331);
    assert_eq!(b.scenario_rng.range(0..=255), 79);
    for frame in 3..=161 {
        b.tick = frame;
        a.step(&mut b, &p, &mut serial);
        c.step(&mut b, &p, &mut serial);
    }
    assert_eq!(serial, 2);
    assert!(a.puffs.is_empty() && c.puffs.is_empty());
}

#[test]
fn waypoint_smoke_uses_full_ordinals_and_stops_emission_only_in_the_target_cell() {
    let mut b = vehicle();
    let smoke = Arc::clone(&b.damage_smoke.vents[&1].sources[0]);
    b.bind_scenario_smoke(vec![None, Some(smoke)]);
    for (index, x, y) in [(0, 1, 2), (2, 1, 2), (1, -1, 2), (1, 1, 4)] {
        b.start_scenario_smoke(index, x, y);
    }
    assert!(b.damage_smoke.active.is_empty());
    for x in [1, 1, 2] {
        b.start_scenario_smoke(1, x, 2);
    }
    b.tick = 1;
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke().count(), 3);
    assert!(b.damage_smoke().all(|s| s.owner == 0));
    b.stop_cell_smoke(1, 2);
    b.stop_cell_smoke(1, 2);
    assert_eq!(b.damage_smoke().count(), 3);
    for tick in 2..=11 {
        b.tick = tick;
        b.visit_projectiles(0);
    }
    assert_eq!(b.damage_smoke().count(), 4);
    assert!(b.damage_smoke().all(|s| s.frame > 0 || s.position[0] > 384));
    b.start_scenario_smoke(1, 1, 2);
    for tick in 12..=140 {
        b.tick = tick;
        b.visit_projectiles(0);
    }
    assert_eq!(b.damage_smoke.active.len(), 2);
    assert!(b.damage_smoke.attached.is_empty());
}

#[test]
fn stopping_a_vent_uses_its_offset_from_the_building_anchor() {
    let mut vent = SmokeEmitter::new([-92, -208, 322], &profile(200));
    assert!(!vent.stop_in_cell((2, 2), (2, 2)));
    assert!(!vent.stop_in_cell((2, 2), (2, 3)));
    assert!(vent.stop_in_cell((2, 2), (2, 1)));
    assert!(!vent.stop_in_cell((2, 2), (2, 1)));
    assert_eq!(vent.remaining, 0);
}

#[test]
fn stopping_a_world_source_and_a_mobile_source_does_not_orphan_an_owner() {
    let mut b = vehicle();
    let smoke = Arc::clone(&b.damage_smoke.vents[&1].sources[0]);
    b.bind_scenario_smoke(vec![Some(smoke)]);
    b.start_scenario_smoke(0, 1, 2);
    let half = b.unit_max_hp(0) / 2;
    b.power_damage(1, half + 1, 0, SIDE_ENEMY, true);
    assert!(b.damage_smoke.attached.contains(&1));
    b.stop_cell_smoke(1, 2);
    assert!(b.damage_smoke.attached.is_empty());
    b.tick = 1;
    b.visit_projectiles(0);
    // Removing the stationary system defers the neighbouring visit. That
    // slot must already be inactive and must not claim its former owner.
    assert_eq!(b.damage_smoke.active.len(), 1);
    assert_eq!(b.damage_smoke.active[0].emitter.remaining, 0);
    assert!(b.damage_smoke.attached.is_empty());
    assert_eq!(b.damage_smoke().count(), 0);
    b.tick = 2;
    b.visit_projectiles(0);
    assert!(b.damage_smoke.active.is_empty());
    assert_eq!(b.damage_smoke().count(), 0);
}

#[test]
fn entering_a_host_stops_damage_smoke_at_the_last_surface_position() {
    let mut b = vehicle();
    let half = b.unit_max_hp(0) / 2;
    b.power_damage(1, half + 1, 0, SIDE_ENEMY, true);
    b.tick = 1;
    b.visit_projectiles(0);
    assert_eq!(b.damage_smoke().count(), 1);
    let bite = crate::battle::WarheadEffects {
        parasite: true,
        ..Default::default()
    };
    assert!(b.warhead_hit(0, 1, 1, 0, Some(bite)).applied_special);
    assert!(b.units[0].in_parasite_limbo());
    b.tick = 2;
    b.visit_projectiles(0);
    assert!(b.damage_smoke.attached.is_empty());
    assert_eq!(b.damage_smoke().count(), 1);
    let previous = b.scenario_rng.clone();
    b.observe_damage_smoke(0, half, half / 2);
    assert_eq!(previous, b.scenario_rng);
    assert!(b.damage_smoke.attached.is_empty());
}
