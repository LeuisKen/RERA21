use super::super::{
    Ballistics, KIND_INFANTRY, KIND_TANK, OrderTarget, SIDE_ENEMY, SIDE_PLAYER, ScriptTarget,
    TARGETS_GROUND, Unit, UnitSpec, WeaponSpec,
};
use super::*;
use alloc::vec;

fn fixture(x: i32, y: i32) -> Battle {
    let mut b = Battle::new(
        12,
        10,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                x: 2,
                y: 3,
                hp: 200,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                x,
                y,
                hp: 75,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                kind: KIND_INFANTRY,
                x: 1,
                y: 3,
                hp: 60,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                kind: KIND_TANK,
                x: 9,
                y: 7,
                hp: 125,
            },
        ],
        vec![false; 120],
    );
    b.set_campaign(true);
    for id in [1, 2, 4] {
        assert!(b.configure(
            id,
            UnitSpec {
                max_hp: 300,
                targets: TARGETS_GROUND,
                range_256: 460,
                damage: if id == 1 { -50 } else { 0 },
                rof: 4,
                speed: 6,
                armor: 5,
                verses: [0, 0, 0, 1000, 1000, 1000, 0, 0, 0, 1000, 1000],
                secondary: None,
            }
        ));
    }
    b
}

#[test]
fn restorative_fire_rechecks_alliances_and_rejects_ineligible_receivers() {
    let mut b = fixture(3, 4);
    for id in [1, 3, 4] {
        assert!(!b.can_repair_target(1, id));
    }
    assert!(!b.can_player_attack(&[1], 4));
    assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, true));
    assert!(b.can_repair_target(1, 4));
    b.move_to(&[2], 5, 5);
    let keep = b.player_order_target(2);
    assert_eq!(b.order_repair_target(&[1, 2, 1], 4), &[1]);
    assert_eq!(b.player_order_target(2), keep);
    assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, false));
    b.tick();
    assert_eq!(b.player_order_target(1), None);
    assert_eq!(b.units[b.index_of(4).unwrap()].hp, 125);
}

#[test]
fn repairs_follow_the_current_owners_of_both_vehicles_until_release() {
    for (captives, release) in [
        (&[1][..], 1),
        (&[2][..], 2),
        (&[1, 2][..], 1),
        (&[1, 2][..], 2),
    ] {
        let mut b = fixture(3, 3);
        b.configure_mission_houses(Some(5), []);
        b.scenario_transfer(captives, SIDE_ENEMY);
        for &id in captives {
            b.assign_mission_house(id, 7);
            let i = b.index_of(id).unwrap();
            b.transfer_control(3, SIDE_PLAYER, Some(5), 2, i);
        }
        assert!(b.can_repair_target(1, 2));
        assert!(!b.can_repair_target(1, 4));
        assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        b.tick();
        assert_eq!(b.units[1].hp, 125);
        b.release_controlled_target(release);
        assert_eq!(b.mission_house(release), Some(7));
        assert!(!b.can_repair_target(1, 2));
        for _ in 0..5 {
            b.tick();
        }
        assert_eq!(b.units[1].hp, 125);
        assert_eq!(b.player_order_target(1), None);
    }
}

#[test]
fn automatic_repairs_do_not_require_player_command_rights() {
    let mut b = fixture(3, 3);
    // Include the nearby infantry so this exercises guard duty without combat.
    b.scenario_transfer(&[1, 2, 3], SIDE_ENEMY);
    b.configure_mission_houses(Some(5), []);
    for id in [1, 2, 3] {
        b.assign_mission_house(id, 7);
    }
    b.seed_scenario(7);
    b.set_infantry_guard_ticks(26, 40, 5, 36);
    b.set_passive_search(9, None);
    assert!(b.configure_motion(1, 65));
    assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
    assert!(!b.player_repair_weapon(1));
    assert!(!b.can_repair_target(1, 2));
    assert!(b.order_repair_target(&[1], 2).is_empty());
    // Computer houses receive their watch from the map's Guard mission.
    b.scenario_ground_guard(1, 26);
    for _ in 0..200 {
        b.tick();
    }
    assert_eq!(b.units[b.index_of(2).unwrap()].hp, 300);
}

#[test]
fn a_repair_unit_on_guard_serves_damaged_allies_without_an_order() {
    // A local watch and a stationary hold both use physical weapon reach.
    for (campaign, ordered, x, served) in [
        (true, false, 3, true),
        (true, false, 4, false),
        (true, true, 3, true),
        (true, true, 4, false),
        (false, false, 3, true),
        (false, true, 3, true),
    ] {
        let mut b = fixture(x, 3);
        b.seed_scenario(7);
        if !campaign {
            b.set_campaign(false);
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
            b.set_base_ai(true);
        }
        b.set_infantry_guard_ticks(26, 40, 5, 36);
        b.set_passive_search(9, None);
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        // Infantry has no entry in the repair table, and the enemy is no patient.
        b.units[2].hp = 5;
        if ordered {
            b.guard(&[1]);
        }
        for _ in 0..200 {
            b.tick();
        }
        let label = (campaign, ordered, x);
        assert_eq!(b.units[1].hp == 300, served, "{label:?}");
        assert_eq!((b.units[2].hp, b.units[3].hp), (5, 125));
        assert_eq!(b.units[0].x, 2, "{label:?}");
        assert_eq!(b.agents[0].order, Order::Idle, "{label:?}");
        assert_eq!(b.player_order_target(1), None);
    }
}

#[test]
fn player_guard_closes_for_repairs_but_respects_the_post_and_weapon_reach() {
    for (campaign, range, distance, served) in [
        (true, 0, 2, true),
        (true, 0, 3, false),
        (true, 3, 5, true),
        (true, 3, 6, false),
        (false, 3, 5, true),
        (false, 3, 6, false),
    ] {
        let mut b = fixture(2 + distance, 3);
        if !campaign {
            b.set_campaign(false);
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
            b.set_base_ai(true);
        }
        b.set_infantry_guard_ticks(26, 40, 5, 36);
        b.set_passive_search(27, None);
        assert!(b.configure_guard(1, range, false));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert_eq!(b.order_guard(&[1], false), 1);
        assert!(b.is_area_watch(0));
        let mut hp = 75;
        for _ in 0..240 {
            b.tick();
            if b.units[1].hp != hp {
                assert!(b.vehicle_reach(0, 1).within_horizontal(460));
                hp = (hp + 50).min(300);
                assert_eq!(b.units[1].hp, hp);
            }
        }
        let label = (campaign, range, distance);
        assert_eq!(hp, if served { 300 } else { 75 }, "{label:?}");
        assert_eq!(b.units[0].x > 2, served, "{label:?}");
        assert_eq!(b.units[3].hp, 125);
        // An idle sentry keeps its watch on Stop. A new route ends it.
        assert_eq!(b.order_stop(&[1]), 1);
        assert!(b.is_area_watch(0));
        assert_eq!(b.order_move(&[1], 2, 6, false), 1);
        assert!(!b.is_area_watch(0));
    }
}

#[test]
fn a_vehicle_that_was_just_teleported_is_not_repaired() {
    let mut b = fixture(3, 3);
    b.hold_chrono(2, 12);
    b.order_repair_target(&[1], 2);
    for _ in 0..11 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 75);
    for _ in 0..20 {
        b.tick();
    }
    assert!(b.units[1].hp > 75);
}

#[test]
fn restorative_fire_uses_physical_reach_rearm_and_max_health() {
    let mut b = fixture(3, 4);
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    assert_eq!(
        b.player_order_target(1),
        Some(OrderTarget::Repair { target: 2 })
    );
    let mut pulses = vec![];
    let mut health = 75;
    for _ in 0..32 {
        b.tick();
        let actual = b.units[b.index_of(2).unwrap()].hp;
        assert_eq!(b.shots().len(), usize::from(actual != health));
        if actual != health {
            pulses.push((b.tick_count(), actual));
            health = actual;
        }
    }
    assert_eq!(pulses, [(1, 125), (5, 175), (9, 225), (13, 275), (17, 300)]);
    assert!(b.order_repair_target(&[1], 2).is_empty());
    assert_eq!(b.player_order_target(1), None);
}

#[test]
fn each_dose_releases_one_reported_round_and_no_combat_events() {
    let mut b = fixture(3, 4);
    let shot = Ballistics {
        inviso: true,
        particle_stream: true,
        ..Default::default()
    };
    assert!(b.configure_ballistics(1, shot, Ballistics::default()));
    b.agents[0].report_variant = 7;
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    let mut doses = 0;
    for _ in 0..32 {
        let before = b.units[1].hp;
        b.tick();
        assert!(b.hits().is_empty() && b.combat_wounds().is_empty());
        assert!(b.projectiles.disclosures.is_empty());
        let restored = b
            .combat_visuals()
            .iter()
            .filter(|e| e.kind == CombatVisualKind::Restored)
            .map(|e| (e.target, e.tick));
        if b.units[1].hp == before {
            assert!(b.shots().is_empty());
            assert_eq!(restored.count(), 0);
            b.combat_visuals.clear();
            continue;
        }
        assert!(restored.eq([(2, b.tick_count())]));
        b.combat_visuals.clear();
        let [round] = b.shots() else {
            panic!("one round per dose")
        };
        assert_eq!((round.from, round.to, round.tick), (1, 2, b.tick_count()));
        assert_eq!(
            (round.effect.damage, round.flight, round.style),
            (-50, 0, 0)
        );
        assert_eq!(round.effect.report.map(|(_, variant)| variant), Some(7));
        assert!(round.effect.projectile_position.is_some());
        doses += 1;
    }
    assert_eq!((doses, b.units[1].hp), (5, 300));
    // The recipient never treats the round as an attack.
    assert_eq!(b.agents[1].order, Order::Idle);
}

#[test]
fn rank_changes_neither_the_dose_nor_the_reload() {
    use crate::battle::abilities::{VeteranLevel, VeteranRate, ability_bits};
    for (stream, reload) in [(true, 80), (false, 48)] {
        let mut b = fixture(3, 4);
        b.agents[0].spec.as_mut().unwrap().rof = 80;
        let shot = Ballistics {
            particle_stream: stream,
            ..Default::default()
        };
        assert!(b.configure_ballistics(1, shot, Ballistics::default()));
        let rates = &mut b.abilities.globals.veteran;
        rates.rof = VeteranRate::from_parts(VeteranRate::SCALE * 6 / 10);
        rates.combat = VeteranRate::from_parts(VeteranRate::SCALE * 11 / 10);
        let rank = &mut b.abilities.rows[0].veteran;
        rank.elite_bits = ability_bits::FIREPOWER | ability_bits::ROF;
        rank.level = VeteranLevel::Elite;
        assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        b.tick();
        assert_eq!(b.units[1].hp, 125);
        assert_eq!(b.agents[0].cooldown, reload);
    }
}

#[test]
fn mobile_repair_holds_fire_until_in_reach_and_stops_on_redirect() {
    let mut b = fixture(7, 4);
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    b.tick();
    assert_eq!(b.units[1].hp, 75);
    for _ in 0..160 {
        if b.units[1].hp > 75 {
            break;
        }
        b.tick();
    }
    assert_eq!(b.units[1].hp, 125);
    assert!(b.vehicle_reach(0, 1).allows(460, 0, false));
    b.move_to(&[1], 1, 1);
    for _ in 0..16 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 125);
}

#[test]
fn boarding_changes_guidance_and_removing_the_rider_revokes_repair() {
    let mut b = fixture(3, 3);
    let gun = |damage| WeaponSpec {
        targets: TARGETS_GROUND,
        damage,
        range_256: 460,
        rof: 5,
        verses: [1000; 11],
    };
    let mode = |d| (gun(d), gun(0), Ballistics::default(), Ballistics::default());
    assert!(b.configure_turret(1, 160, [true, false], [true, false]));
    assert!(b.configure_gunner_aim(
        1,
        &[mode(20), mode(-50)],
        [(true, true, 0), (false, false, 2)].into_iter()
    ));
    assert!(!b.can_repair_target(1, 2));
    assert!(b.configure_rider(3, 1, -1, true, true));
    assert!(b.board(&[(3, 1)], 1, 1, 1));
    let turret = b.agents[0].turret.unwrap();
    assert!(b.player_repair_weapon(1));
    assert_eq!(turret.model, 2);
    assert!(!turret.guided[0] && !turret.omni[0]);
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    b.tick();
    assert_eq!(b.units[1].hp, 75, "must turn before healing");
    assert!(b.unload_all(1));
    assert!(!b.player_repair_weapon(1));
    assert_eq!(b.agents[0].turret.unwrap().model, 0);
    assert!(b.agents[0].turret.unwrap().guided[0]);
    b.tick();
    assert_eq!(b.units[1].hp, 75);
    assert_eq!(b.player_order_target(1), None);
}

#[test]
fn a_scripted_waypoint_allows_restorative_fire_without_friendly_fire() {
    let mut b = fixture(5, 3);
    assert_eq!(b.script_waypoint_target(SIDE_PLAYER, &[3], 5, 3), None);
    assert_eq!(
        b.script_waypoint_target(SIDE_PLAYER, &[1, 3], 5, 3),
        Some(2)
    );
    b.script_attack(SIDE_PLAYER, &[1, 3], 2);
    assert_eq!(b.agents[0].order, Order::Repair { target: 2 });
    assert_eq!(b.agents[2].order, Order::Idle);
    for _ in 0..240 {
        b.tick();
        if b.units[1].hp == 300 {
            break;
        }
    }
    assert_eq!(b.units[1].hp, 300);
    assert!(!b.script_can_attack(SIDE_PLAYER, &[1], 2));
}

#[test]
fn a_new_repair_checks_live_house_treaties_and_transfers_between_doses() {
    let mut b = fixture(3, 3);
    b.configure_mission_houses(Some(5), [(5, 7)]);
    b.assign_mission_house(2, 7);
    // The declaration belongs to the repairer, not to its patient.
    assert!(b.can_repair_target(1, 2));
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    b.tick();
    assert_eq!(b.units[1].hp, 125);
    b.set_house_alliance(5, 7, false);
    assert!(!b.can_repair_target(1, 2));
    assert!(!b.script_can_attack(SIDE_PLAYER, &[1], 2));
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 125);
    assert_eq!(b.agents[0].order, Order::Idle);
    b.set_house_alliance(5, 7, true);
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    b.tick();
    assert_eq!(b.units[1].hp, 175);
    b.assign_mission_house(2, 8);
    assert!(b.order_repair_target(&[1], 2).is_empty());
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 175);
    assert_eq!(b.agents[0].order, Order::Idle);
    b.assign_mission_house(2, 5);
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    b.tick();
    assert_eq!(b.units[1].hp, 225);
}

#[test]
fn a_named_repair_ally_can_be_on_a_different_tactical_side() {
    let mut b = fixture(3, 3);
    b.configure_mission_houses(Some(5), [(8, 5)]);
    b.assign_mission_house(4, 8);
    assert!(!b.can_repair_target(1, 4));
    b.set_house_alliance(5, 8, true);
    assert!(b.can_repair_target(1, 4));
    assert!(b.script_can_attack(SIDE_PLAYER, &[1], 4));
    b.set_house_alliance(5, 8, false);
    assert!(!b.can_repair_target(1, 4));
}

#[test]
fn a_team_retains_only_its_assigned_patient_until_dismissal() {
    let mut b = fixture(3, 3);
    b.configure_mission_houses(Some(5), []);
    b.assign_mission_house(2, 7);
    b.script_attack(SIDE_PLAYER, &[1], 2);
    assert!(b.order_idle(1));
    b.set_house_alliance(5, 7, true);
    b.script_attack(SIDE_PLAYER, &[1], 2);
    let assigned = b.save_stamp();
    b.agents[0].explicit_fire = None;
    assert_ne!(assigned, b.save_stamp());
    b.agents[0].explicit_fire = Some(ExplicitFire::ScriptRepair);
    b.tick();
    assert_eq!(b.units[1].hp, 125);
    b.set_house_alliance(5, 7, false);
    assert!(!b.can_repair_target(1, 2));
    assert!(b.order_repair_target(&[1], 2).is_empty());
    for _ in 0..4 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 175);
    b.script_stop(SIDE_PLAYER, &[1]);
    assert!(!b.mends_from_here(0, 1));
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 175);
    b.set_house_alliance(5, 7, true);
    b.script_attack(SIDE_PLAYER, &[1], 2);
    assert_eq!(b.order_repair_target(&[1], 2), &[1]);
    b.set_house_alliance(5, 7, false);
    b.tick();
    assert!(b.order_idle(1));
    assert_eq!(b.units[1].hp, 175);
}

#[test]
fn a_waypoint_can_direct_a_repair_weapon_beyond_its_usual_allies() {
    let mut b = fixture(3, 3);
    b.configure_mission_houses(Some(5), []);
    b.assign_mission_house(2, 7);
    assert!(!b.can_repair_target(1, 2));
    assert!(!b.script_can_attack(SIDE_PLAYER, &[1], 2));
    assert_eq!(b.script_waypoint_target(SIDE_PLAYER, &[1], 4, 3), None);
    assert_eq!(b.script_waypoint_target(SIDE_PLAYER, &[1], 3, 3), Some(2));
    b.script_attack_target(SIDE_PLAYER, &[1], ScriptTarget::Waypoint(2));
    b.tick();
    assert_eq!(b.units[1].hp, 125);
    assert!(b.order_repair_target(&[1], 2).is_empty());
    b.script_stop(SIDE_PLAYER, &[1]);
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(b.units[1].hp, 125);
    b.units[1].hp = b.unit_max_hp(1);
    assert_eq!(b.script_waypoint_target(SIDE_PLAYER, &[1], 3, 3), None);
}
