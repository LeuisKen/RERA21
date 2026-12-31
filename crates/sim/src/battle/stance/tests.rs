use super::super::{
    KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Special,
    TARGETS_GROUND, Unit, UnitSpec, WeaponSpec, default_hp, maneuvers::Maneuver,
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

fn dual_infantry() -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 3 * 256,
        damage: 10,
        rof: 8,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: Some(WeaponSpec {
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 25,
            rof: 14,
            verses: [1000; 11],
        }),
    }
}

fn primary_ballistics() -> Ballistics {
    Ballistics {
        style: 0,
        speed_256: 0,
        spread_256: 0,
        edge_1000: 1000,
        affects_allies: false,
        anim: *b"PRIMARY\0\0\0\0\0\0\0\0\0",
        ..Default::default()
    }
}

fn secondary_ballistics() -> Ballistics {
    Ballistics {
        style: 1,
        speed_256: 256,
        spread_256: 0,
        edge_1000: 1000,
        affects_allies: false,
        anim: *b"SECOND\0\0\0\0\0\0\0\0\0\0",
        ..Default::default()
    }
}

fn ready_brace(b: &mut Battle, id: u32) {
    assert!(b.configure(id, dual_infantry()));
    assert!(b.configure_ballistics(id, primary_ballistics(), secondary_ballistics()));
    assert!(b.configure_stance(id, true));
}

fn foot_profile() -> InfantryDeploy {
    InfantryDeploy {
        weapon: 1,
        undeploy_delay: -1,
        immune_to_radiation: false,
        deploy_frames: 4,
        pack_frames: 2,
        fire_frames: 6,
    }
}

fn sentry_battle(distance: i32, profile: InfantryDeploy, computer: bool) -> Battle {
    let mut b = Battle::new(
        24,
        5,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 1 + distance, 1),
        ],
        open_map(24, 5),
    );
    assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (SIDE_ENEMY, 2, computer)]));
    b.set_base_ai(true);
    b.set_passive_search(27, None);
    b.set_infantry_guard_ticks(8, 15, 5, 36);
    b.set_default_auto_deploy_delay(0);
    b.agents[1].sleeping = true;
    assert!(b.configure(1, dual_infantry()));
    let mut gun = primary_ballistics();
    gun.infantry_discharge = [2, 3];
    assert!(b.configure_ballistics(1, gun, gun));
    assert!(b.configure_stance(1, true));
    assert!(b.configure_infantry_deploy(1, profile));
    b
}

#[test]
fn sentry_deploys_without_contact_and_acquires_with_the_braced_gun() {
    let mut b = sentry_battle(4, foot_profile(), true);
    let hp = b.units[1].hp;
    b.tick();
    assert!(b.is_deployed(1));
    assert_eq!(b.agents[0].order, Order::Idle);
    assert_eq!(b.agents[0].scan.visit, 5);
    for _ in 2..=6 {
        b.tick();
        assert!(b.shots().is_empty());
    }
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    b.tick();
    assert_eq!((b.shots()[0].slot, b.units[1].hp), (1, hp - 25));
    assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 25);
}

#[test]
fn sentry_delay_is_strict_and_independent_of_a_held_contact() {
    let mut b = sentry_battle(3, foot_profile(), true);
    b.set_auto_deploy_delay(SIDE_ENEMY, 1);
    b.tick();
    assert!(!b.is_deployed(1));
    let next = b.agents[0].scan.visit;
    assert!((9..=11).contains(&next));
    b.agents[0].order = Order::Guard { target: 2 };
    while b.tick < next - 1 {
        b.tick();
        assert!(!b.is_deployed(1));
    }
    b.tick();
    assert!(b.is_deployed(1));
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
}

#[test]
fn assigned_attacks_sleep_and_remote_players_do_not_auto_deploy() {
    for case in 0..6 {
        let mut profile = foot_profile();
        if case == 3 {
            profile.immune_to_radiation = true;
        }
        if case == 4 {
            profile.undeploy_delay = 0;
        }
        let mut b = sentry_battle(2, profile, case != 2);
        match case {
            0 => b.agents[0].order = Order::Attack { target: 2 },
            1 => b.agents[0].sleeping = true,
            5 => b.agents[0].hunting = true,
            _ => {}
        }
        for _ in 0..20 {
            b.tick();
            assert!(!b.is_deployed(1), "case {case}");
        }
    }
}

fn campaign_sentry(side: u8, house: u32) -> Battle {
    let mut b = Battle::new(8, 4, vec![u(1, side, KIND_INFANTRY, 1, 1)], open_map(8, 4));
    b.set_campaign(true);
    b.configure_mission_houses(Some(0), [(0, 1), (1, 0), (0, 2), (2, 0)]);
    b.set_mission_controlled_houses([1, 3]);
    b.configure_mission_sight(false, [4]);
    b.assign_mission_house(1, house);
    b.set_infantry_guard_ticks(8, 15, 5, 36);
    b.set_default_auto_deploy_delay(0);
    ready_brace(&mut b, 1);
    assert!(b.configure_infantry_deploy(1, foot_profile()));
    b
}

#[test]
fn sentry_follows_house_command_rights_instead_of_alliances_or_passivity() {
    for (side, house, automatic) in [
        (SIDE_PLAYER, 0, false),
        (SIDE_ALLY, 1, false),
        (SIDE_ALLY, 2, true),
        (SIDE_ENEMY, 3, false),
        (SIDE_NEUTRAL, 4, true),
    ] {
        let mut b = campaign_sentry(side, house);
        b.tick();
        assert_eq!(b.is_deployed(1), automatic, "house {house}");
        assert_eq!(b.can_pack_for_mission(0), automatic, "house {house}");
    }
}

#[test]
fn deployed_sentry_rechecks_command_after_a_same_side_transfer() {
    let mut b = campaign_sentry(SIDE_ALLY, 2);
    for _ in 0..=foot_profile().deploy_frames {
        b.tick();
    }
    assert!(b.is_deployed(1));
    // Resume an existing route. A fresh move command would pack immediately.
    b.agents[0].order = Order::Move { x: 5, y: 1 };
    b.assign_mission_house(1, 1);
    assert!(!b.can_pack_for_mission(0));
    assert!(!b.visit_foot_deployment(0));
    assert!(b.is_deployed(1));
    b.assign_mission_house(1, 2);
    assert!(b.can_pack_for_mission(0));
    assert!(b.visit_foot_deployment(0));
    assert!(!b.is_deployed(1));
}

#[test]
fn skirmish_sentry_respects_remote_human_and_computer_seats() {
    for computer in [false, true] {
        let mut b = sentry_battle(20, foot_profile(), computer);
        b.tick();
        assert_eq!(b.is_deployed(1), computer);
        assert_eq!(b.can_pack_for_mission(0), computer);
    }
}

#[test]
fn an_assault_can_recruit_a_sentry_and_pack_before_the_first_stride() {
    let mut b = sentry_battle(20, foot_profile(), true);
    b.tick();
    assert!(b.is_deployed(1));
    assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[1], 1, 1), 0);
    assert!(b.is_deployed(1));
    assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[1], 5, 1), 1);
    assert!(!b.is_deployed(1));
    b.tick();
    assert_eq!(b.units[0].x, 1);
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 1
        })
    );
    for _ in 0..100 {
        b.tick();
        if b.is_deployed(1) {
            break;
        }
    }
    assert_eq!((b.units[0].x, b.units[0].y), (5, 1));
    assert!(b.is_deployed(1));
}

#[test]
fn primary_deploy_keeps_its_profile_across_rank_and_stance_changes() {
    let mut b = sentry_battle(
        2,
        InfantryDeploy {
            weapon: 0,
            ..foot_profile()
        },
        true,
    );
    b.tick();
    assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 10);
    let spec = dual_infantry();
    let mut gun = primary_as_weapon(&spec);
    gun.damage = 16;
    assert!(b.agents[0].equip_weapons(gun, spec.secondary, [primary_ballistics(); 2]));
    assert_eq!(b.stance_weapon_source(0, 0), 0);
    assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 16);
    b.leave_stance(0);
    assert_eq!(b.agents[0].spec.as_ref().unwrap().damage, 16);
    assert_eq!(b.agents[0].rider_secondary().unwrap().0.damage, 25);
}

#[test]
fn area_watch_visits_and_searches_use_distinct_deadlines() {
    let mut b = sentry_battle(4, foot_profile(), true);
    b.set_auto_deploy_delay(SIDE_ENEMY, 10);
    b.scenario_area_guard(1);
    let mut expected = b.scenario_rng.clone();
    let first = 1 + 15 + expected.range(1..=5);
    b.tick();
    assert_eq!(b.agents[0].scan.visit, first);
    while b.tick < first {
        b.tick();
    }
    assert!(b.is_deployed(1));
    assert_eq!(b.agents[0].scan.visit, first + 4);
    for _ in 0..4 {
        b.tick();
    }
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    assert!((first + 19..=first + 21).contains(&b.agents[0].scan.visit));
}

#[test]
fn explicit_attack_keeps_a_valid_braced_gun_but_packs_to_close_distance() {
    let mut b = sentry_battle(4, foot_profile(), true);
    for _ in 0..6 {
        b.tick();
    }
    b.ai_team_attack(SIDE_ENEMY, &[1], 2);
    b.tick();
    assert!(b.is_deployed(1));
    b.units[1].x = 13;
    b.tick();
    assert!(!b.is_deployed(1));
    assert_eq!(b.agents[0].order, Order::Attack { target: 2 });
}

#[test]
fn passive_search_can_expire_inside_a_deploy_action() {
    let mut b = sentry_battle(
        4,
        InfantryDeploy {
            deploy_frames: 60,
            ..foot_profile()
        },
        true,
    );
    for _ in 0..45 {
        b.tick();
    }
    assert_eq!(b.agents[0].order, Order::Idle);
    b.tick();
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    assert_eq!(b.agents[0].scan.visit, 61);
    b.tick();
    b.tick();
    assert_eq!(b.shots()[0].slot, 1);
    assert!(b.transitioning_on_foot(0));
}

fn landed_profile() -> crate::battle::JumpjetProfile {
    crate::battle::JumpjetProfile {
        height: 500,
        climb: 10,
        speed: 30,
        crash: None,
        acceleration: 2,
        turn_rate: 4,
        guard_ticks: 26,
        ground_fire_up: 0,
        fire_frames: 0,
        hover_frames: 0,
        hover_attack: true,
        turn_to_fire: false,
        balloon_hover: false,
        deploy_to_land: true,
        deploy_frames: 11,
        deploy_frame_ticks: 9,
        walk_rate: 1,
        idle_rate: 0,
    }
}

#[test]
fn player_deployment_wakes_an_idle_gun_only_when_accepted() {
    let mut b = Battle::new(
        10,
        7,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 4, 3),
            u(2, SIDE_ENEMY, KIND_TANK, 8, 3),
        ],
        open_map(10, 7),
    );
    b.set_campaign(true);
    b.set_passive_search(27, None);
    b.scenario_sleep(&[1, 2]);
    assert!(!b.toggle_stance(1));
    assert!(b.agents[0].sleeping);
    assert!(b.configure_jumpjet(1, landed_profile()));
    ready_brace(&mut b, 1);
    assert!(b.toggle_stance(1));
    assert!(!b.agents[0].sleeping);
    for _ in 0..200 {
        b.tick();
        if b.shots().iter().any(|s| s.from == 1 && s.to == 2) {
            return;
        }
    }
    panic!("the deployed gun never acquired the nearby enemy");
}

#[test]
fn deployed_gun_resumes_search_before_reloading_an_ordered_shot() {
    let mut b = Battle::new(
        10,
        7,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 4, 3),
            u(2, SIDE_ENEMY, KIND_TANK, 8, 3),
        ],
        open_map(10, 7),
    );
    b.set_campaign(true);
    b.seed_scenario(3);
    b.set_passive_search(27, None);
    b.agents[1].sleeping = true;
    assert!(b.configure_jumpjet(1, landed_profile()));
    ready_brace(&mut b, 1);
    b.scenario_jumpjet_guard(1);
    let mut expected = b.scenario_rng.clone();
    let first = 1 + 26 + expected.range(0..=2);
    b.tick();
    assert_eq!(b.agents[0].scan.visit, first);
    while b.tick < 31 {
        b.tick();
    }
    assert_eq!(b.agents[0].scan.visit, first + 26 + expected.range(0..=2));
    assert!(b.toggle_stance(1));
    while b.tick < 122 {
        if b.tick == 63 {
            b.attack(&[1], 2);
        }
        b.tick();
        assert!(b.shots().is_empty());
    }
    assert_eq!(b.agents[0].order, Order::Attack { target: 2 });
    assert_eq!(b.scenario_rng, expected);
    expected.range(0..=2);
    let reload = 14 + expected.range(0..=2) as u16;
    b.tick();
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    assert_eq!(b.shots()[0].tick, 123);
    assert_eq!(b.agents[0].cooldown, reload);
    assert_eq!(b.scenario_rng, expected);
}

#[test]
fn landed_deployment_locks_orders_then_hands_off_before_the_last_cel_expires() {
    let mut b = Battle::new(
        9,
        7,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 4, 3),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
        ],
        open_map(9, 7),
    );
    b.set_campaign(true);
    assert!(b.configure_jumpjet(1, landed_profile()));
    ready_brace(&mut b, 1);
    ready_brace(&mut b, 2);
    assert_eq!(b.rotor_pose(1), Some((0, None)));
    assert!(b.toggle_stance(2));
    assert_eq!(b.rotor_pose(2), None);
    assert!(b.toggle_stance(1));
    assert_eq!(b.rotor_pose(1), Some((0, None)));
    for _ in 0..91 {
        b.tick();
        assert!(!b.is_deployed(1));
        assert!(!b.can_toggle_stance(1));
        assert_eq!(b.air_height(1), 0);
    }
    b.tick();
    assert!(b.is_deployed(1));
    assert_eq!(b.rotor_pose(1), Some((0, Some((true, 91)))));
    b.move_to(&[1], 7, 3);
    assert!(b.is_deployed(1));
    assert_eq!(b.agents[0].order, Order::Idle);
    assert!(b.toggle_stance(1));
    for _ in 0..82 {
        b.tick();
        assert!(b.is_deployed(1));
        assert_eq!(b.air_height(1), 0);
    }
    b.tick();
    assert!(!b.is_deployed(1));
    assert_eq!(b.rotor_pose(1), Some((1, Some((false, 82)))));
    assert!(b.just_packed(0));
    assert_eq!(b.air_height(1), 0);
    b.tick();
    assert!(!b.just_packed(0));
    assert_eq!(b.air_height(1), 10);
    assert_eq!(b.rotor_pose(1), Some((2, Some((false, 83)))));
    b.units[0].hp = 0;
    assert_eq!(b.rotor_pose(1), None);
}

fn primary_damage(b: &Battle, id: u32) -> i32 {
    let i = b.index_of(id).unwrap();
    b.agents[i].spec.as_ref().unwrap().damage
}

fn primary_anim_prefix(b: &Battle, id: u32) -> [u8; 7] {
    let i = b.index_of(id).unwrap();
    let anim = b.agents[i].ballistics[0].anim;
    [
        anim[0], anim[1], anim[2], anim[3], anim[4], anim[5], anim[6],
    ]
}

fn falling_infantry() -> Battle {
    let mut b = Battle::new(
        16,
        12,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)],
        open_map(16, 12),
    );
    b.set_campaign(true);
    let mut reports = b.board_airlift(1);
    assert!(
        b.release_paratrooper(
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
            crate::battle::MOBILITY_LAND,
            4,
            450,
            false,
            &mut reports,
        )
        .is_some()
    );
    ready_brace(&mut b, 2);
    b.assign_drop_mission(2, false);
    assert!(!b.agents[1].hunting);
    b
}

#[test]
fn falling_computer_infantry_search_only_after_touchdown() {
    for campaign in [true, false] {
        let mut b = falling_infantry();
        b.units[1].side = SIDE_ENEMY;
        b.set_campaign(campaign);
        if !campaign {
            assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (SIDE_ENEMY, 2, true)]));
        }
        assert_eq!(b.winner(), None);
        b.assign_drop_mission(2, false);
        assert!(b.agents[1].hunting);
        for height in (1..=30).rev() {
            assert!(b.advance_paratrooper(2, height));
            b.tick();
            assert_eq!(b.agents[1].order, Order::Idle);
            assert!(b.agents[1].hunting);
        }
        assert!(!b.advance_paratrooper(2, 0));
        if campaign {
            assert_eq!(b.agents[1].order, Order::Attack { target: 1 });
        }
        b.tick();
        assert_eq!(
            b.agents[1].order,
            Order::Attack { target: 1 },
            "campaign={campaign}"
        );
    }
}

#[test]
fn falling_script_assignment_supersedes_only_an_uncommitted_search() {
    for assigned_before_search in [true, false] {
        let mut b = falling_infantry();
        b.units[1].side = SIDE_ENEMY;
        b.assign_drop_mission(2, true);
        assert!(b.advance_paratrooper(2, 1));
        b.tick();
        assert!(!b.advance_paratrooper(2, 0));
        assert!(b.order_idle(2));
        if !assigned_before_search {
            b.tick();
            assert!(matches!(b.agents[1].order, Order::Attack { target: 1 }));
        }
        b.script_assign(SIDE_ENEMY, &[2], 5);
        assert_eq!(b.agents[1].hunting, !assigned_before_search);
        if !assigned_before_search {
            assert!(matches!(b.agents[1].order, Order::Attack { target: 1 }));
        }
    }
}

#[test]
fn falling_mission_respects_map_control_and_later_orders() {
    let mut b = falling_infantry();
    b.units[1].side = SIDE_ALLY;
    b.configure_mission_houses(Some(0), []);
    b.assign_mission_house(2, 1);
    b.set_mission_controlled_houses([1]);
    b.assign_drop_mission(2, false);
    assert!(!b.agents[1].hunting);
    b.set_mission_controlled_houses([]);
    b.assign_drop_mission(2, false);
    assert!(b.agents[1].hunting);
    b.set_mission_controlled_houses([1]);
    assert_eq!(b.order_stop(&[2]), 1);
    assert!(!b.advance_paratrooper(2, 0));
    assert!(!b.agents[1].hunting);
}

#[test]
fn falling_move_has_feedback_but_only_steps_after_touchdown() {
    let mut b = falling_infantry();
    assert_eq!(b.order_move(&[2], 9, 4, false), 1);
    for height in [240, 1] {
        assert!(b.advance_paratrooper(2, height));
        b.tick();
        assert_eq!((b.units[1].x, b.units[1].y), (3, 4));
        assert!(b.player_order_target(2).is_some());
    }
    assert!(!b.advance_paratrooper(2, 0));
    b.tick();
    assert_ne!((b.units[1].x, b.units[1].y), (3, 4));
}

#[test]
fn falling_move_can_be_stopped_before_touchdown() {
    let mut b = falling_infantry();
    assert_eq!(b.order_move(&[2], 9, 4, false), 1);
    assert_eq!(b.order_stop(&[2]), 1);
    assert!(b.player_order_target(2).is_none());
    assert!(!b.advance_paratrooper(2, 0));
    b.tick();
    assert_eq!((b.units[1].x, b.units[1].y), (3, 4));
    assert!(!b.is_deployed(2));
}

#[test]
fn falling_deploy_survives_stop_but_move_replaces_it() {
    let mut b = falling_infantry();
    assert!(b.toggle_stance(2));
    assert!(b.landing_for_deploy(1));
    assert_eq!(b.order_move(&[2], 9, 4, false), 1);
    assert!(!b.landing_for_deploy(1));
    assert!(b.toggle_stance(2));
    assert!(b.player_order_target(2).is_none());
    b.tick();
    assert!(b.toggle_stance(2));
    assert_eq!(b.order_stop(&[2]), 1);
    assert!(b.landing_for_deploy(1));
    assert!(!b.is_deployed(2));
    assert!(!b.advance_paratrooper(2, 0));
    assert!(b.is_deployed(2));
    assert!(!b.landing_for_deploy(1));
}

#[test]
fn can_toggle_stance_matches_eligible_player_brace() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
        ],
        open_map(6, 4),
    );
    assert!(!b.can_toggle_stance(1), "no stance yet");
    ready_brace(&mut b, 1);
    assert!(b.can_toggle_stance(1));
    ready_brace(&mut b, 2);
    assert!(
        !b.can_toggle_stance(2),
        "enemy brace is not player-toggleable"
    );
    assert!(!b.can_toggle_stance(3));
    assert!(!b.can_toggle_stance(99));
    let dead = b.index_of(1).unwrap();
    b.units[dead].hp = 0;
    assert!(!b.can_toggle_stance(1));
}

#[test]
fn configure_stance_stashes_secondary_keeps_primary() {
    let mut b = Battle::new(
        6,
        4,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    let i = b.index_of(1).unwrap();
    let spec = b.agents[i].spec.as_ref().unwrap();
    assert!(spec.secondary.is_none());
    assert_eq!(spec.damage, 10);
    assert_eq!(spec.range_256, 3 * 256);
    assert!(!b.is_deployed(1));
    assert!(!b.is_braced(i));
    assert_eq!(primary_anim_prefix(&b, 1), *b"PRIMARY");
    assert_eq!(b.agents[i].ballistics[1], Ballistics::default());
}

#[test]
fn open_topped_reads_the_stashed_weapon_without_deploying_the_passenger() {
    for (deployed, elite) in [(false, false), (false, true), (true, true)] {
        let mut b = Battle::new(
            9,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 7, 2),
            ],
            open_map(9, 4),
        );
        b.set_campaign(true);
        ready_brace(&mut b, 1);
        let ui = b.index_of(1).unwrap();
        if deployed {
            assert!(b.toggle_stance(1));
        }
        let mut mobile = primary_as_weapon(&dual_infantry());
        let mut braced = dual_infantry().secondary.unwrap();
        let mut gun = secondary_ballistics();
        if elite {
            mobile.damage = 20;
            braced.damage = 50;
            gun.speed_256 = 128;
            assert!(b.agents[ui].equip_weapons(mobile, Some(braced), [primary_ballistics(), gun]));
        }
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 0, 1, true, true));
        b.set_open_topped_combat(1200, 1);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        b.tick();
        let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
        assert_eq!((shot.to, shot.slot, shot.anim), (9, 1, gun.anim));
        assert_eq!(shot.effect.damage, if elite { 60 } else { 30 });
        assert!(shot.flight > 0);
        assert!(b.unload_all(3));
        let ui = b.index_of(1).unwrap();
        assert!(!b.is_deployed(1));
        let packed = b.agents[ui].spec.as_ref().unwrap();
        assert!(packed.secondary.is_none());
        assert_eq!(primary_as_weapon(packed), mobile);
        assert!(b.toggle_stance(1));
        assert_eq!(
            primary_as_weapon(b.agents[ui].spec.as_ref().unwrap()),
            braced
        );
        assert_eq!(b.agents[ui].ballistics[0], gun);
    }
}

#[test]
fn packed_and_deployed_fire_report_the_bound_weapon() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    let ui = b.index_of(1).unwrap();
    assert!(b.toggle_stance(1));
    b.agents[ui].order = Order::Attack { target: 9 };
    b.tick();
    let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
    assert_eq!(shot.slot, 1);
    assert_eq!(shot.anim, secondary_ballistics().anim);
    let flight = shot.flight;
    assert!(flight > 0);
    assert!(b.toggle_stance(1));
    for _ in 0..flight {
        b.tick();
    }
    let hit = b.impacts().iter().find(|s| s.from == 1).unwrap();
    assert_eq!(hit.slot, 1);
    b.agents[ui].cooldown = 0;
    b.agents[ui].order = Order::Attack { target: 9 };
    b.tick();
    let shot = b.shots().iter().find(|s| s.from == 1).unwrap();
    assert_eq!(shot.slot, 0);
    assert_eq!(shot.anim, primary_ballistics().anim);
}

#[test]
fn toggle_swaps_weapon_and_ballistics_preserves_cooldown() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Attack { target: 99 };
    b.agents[i].maneuver = Maneuver::Hold;
    b.agents[i].cooldown = 7;
    b.agents[i].retaliate = true;

    assert!(b.toggle_stance(1));
    assert!(b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 25);
    assert_eq!(primary_anim_prefix(&b, 1), *b"SECOND\0");
    let i = b.index_of(1).unwrap();
    assert!(matches!(b.agents[i].order, Order::Idle));
    assert_eq!(b.agents[i].maneuver, Maneuver::None);
    assert!(!b.agents[i].retaliate);
    assert_eq!(b.agents[i].cooldown, 7);

    assert!(b.toggle_stance(1));
    assert!(!b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 10);
    assert_eq!(primary_anim_prefix(&b, 1), *b"PRIMARY");
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 7);
}

#[test]
fn leave_stance_restores_primary_without_clearing_order() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    assert!(b.toggle_stance(1));
    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Move { x: 4, y: 1 };
    b.agents[i].cooldown = 3;

    b.leave_stance(i);
    assert!(!b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 10);
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Move { x: 4, y: 1 }
    ));
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 3);

    // Already undeployed: no-op.
    b.leave_stance(b.index_of(1).unwrap());
    assert_eq!(primary_damage(&b, 1), 10);
}

#[test]
fn configure_and_toggle_reject_without_partial_mutation() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(5, SIDE_PLAYER, KIND_BASE, 4, 1),
        ],
        open_map(8, 4),
    );

    // enabled=false: living unit ok, no stance installed.
    assert!(b.configure_stance(1, false));
    assert!(b.agents[b.index_of(1).unwrap()].stance.is_none());

    // Missing / dead.
    assert!(!b.configure_stance(99, true));
    let dead = b.index_of(4).unwrap();
    b.units[dead].hp = 0;
    assert!(!b.configure_stance(4, true));
    assert!(b.agents[b.index_of(4).unwrap()].stance.is_none());

    // Tank / base cannot brace.
    assert!(b.configure(2, dual_infantry()));
    assert!(!b.configure_stance(2, true));
    assert!(b.agents[b.index_of(2).unwrap()].stance.is_none());
    assert!(
        b.agents[b.index_of(2).unwrap()]
            .spec
            .as_ref()
            .unwrap()
            .secondary
            .is_some()
    );

    // Infantry without secondary.
    assert!(b.configure(
        1,
        UnitSpec {
            secondary: None,
            ..dual_infantry()
        },
    ));
    assert!(!b.configure_stance(1, true));
    assert!(b.agents[b.index_of(1).unwrap()].stance.is_none());

    // Enemy can be configured by match, but player toggle rejects.
    ready_brace(&mut b, 3);
    assert!(!b.is_deployed(3));
    assert!(!b.toggle_stance(3));
    assert!(!b.is_deployed(3));
    assert_eq!(primary_damage(&b, 3), 10);

    // Player without stance.
    assert!(b.configure(1, dual_infantry()));
    assert!(!b.toggle_stance(1));
}

#[test]
fn toggle_keeps_the_control_link_and_cancels_pending_capture() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(4, SIDE_ENEMY, KIND_BASE, 5, 1),
        ],
        open_map(8, 4),
    );
    // Controller acquires unit 2; configure brace on the victim after transfer.
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(b.control_fire(ai, ti));
    assert!(b.is_controlled(2));
    // A stance change does not replace the controlled infantry object.
    ready_brace(&mut b, 2);
    assert!(b.can_toggle_stance(2));
    assert!(b.toggle_stance(2));
    assert!(b.is_deployed(2));
    assert_eq!(primary_damage(&b, 2), 25);
    assert!(b.is_controlled(2));
    assert!(b.toggle_stance(2));
    assert!(!b.is_deployed(2));
    assert_eq!(primary_damage(&b, 2), 10);

    // Capture cancel on successful toggle.
    ready_brace(&mut b, 3);
    let engineer = b.index_of(3).unwrap();
    b.agents[engineer].special.engineer = true;
    let base = b.index_of(4).unwrap();
    b.agents[base].special.capturable = true;
    assert!(b.capture(3, 4));
    assert!(b.agents[b.index_of(3).unwrap()].engineer_target.is_some());
    assert!(b.toggle_stance(3));
    assert!(b.is_deployed(3));
    assert!(b.agents[b.index_of(3).unwrap()].engineer_target.is_none());
    assert!(matches!(
        b.agents[b.index_of(3).unwrap()].order,
        Order::Idle
    ));
}

#[test]
fn toggle_cancels_boarding_reservation() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    assert!(b.board(&[(1, 1)], 3, 2, 1));
    assert!(b.toggle_stance(1));
    assert!(b.is_deployed(1));
    assert!(
        b.index_of(1).is_some(),
        "passenger must remain on map after cancel"
    );
    assert!(!b.is_carried(1));
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Idle
    ));
}

#[test]
fn infantry_stance_single_unit_records_swap_age() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    assert_eq!(b.infantry_stance(1), None, "configure starts empty");

    assert!(b.toggle_stance(1));
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );
    assert!(b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 25);

    b.tick();
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 1
        })
    );
    b.tick();
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 2
        })
    );
}

#[test]
fn infantry_stance_rapid_toggles_reset_elapsed() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);

    // Toggle must neither reset nor inflate fire cooldown (equality, not a zero prior).
    let cool0 = b.agents[b.index_of(1).unwrap()].cooldown;
    assert!(b.toggle_stance(1));
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, cool0);
    b.tick();
    b.tick();
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 2
        })
    );

    let cool1 = b.agents[b.index_of(1).unwrap()].cooldown;
    assert!(b.toggle_stance(1));
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, cool1);
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        })
    );
    assert_eq!(primary_damage(&b, 1), 10);

    b.tick();
    // Non-zero cooldown must survive the swap while the primary profile flips.
    let i = b.index_of(1).unwrap();
    b.agents[i].cooldown = 12;
    let cool2 = b.agents[i].cooldown;
    assert!(cool2 > 0);
    assert!(b.toggle_stance(1));
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, cool2);
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );
    assert_eq!(primary_damage(&b, 1), 25);
    assert_eq!(primary_anim_prefix(&b, 1), *b"SECOND\0");
}

#[test]
fn infantry_stance_rejects_movement_until_explicit_retraction() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    assert!(b.toggle_stance(1));
    b.tick();
    b.tick();
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 2
        })
    );

    b.move_to(&[1], 4, 1);
    assert!(b.is_deployed(1));
    assert_eq!(b.infantry_stance(1).unwrap().elapsed, 2);
    assert!(b.toggle_stance(1));
    b.move_to(&[1], 4, 1);
    assert!(matches!(b.agents[0].order, Order::Move { .. }));
    assert!(!b.is_deployed(1));
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        }),
        "move-site leave is a successful swap"
    );
    assert_eq!(primary_damage(&b, 1), 10);

    b.tick();
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 1
        })
    );

    // Already undeployed: leave must not restart Deploy / Undeploy age.
    let i = b.index_of(1).unwrap();
    b.leave_stance(i);
    b.leave_stance(i);
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 1
        }),
        "repeat leave must not restart animation age"
    );
}

#[test]
fn timed_area_keeps_a_due_passive_scan_until_the_weapon_is_free() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure(1, dual_infantry()));
    b.configure_area_deploy(1, Some(1));
    b.configure_area_profile(1, Some(60), 2, None);
    b.set_passive_search(9, None);
    b.scenario_ground_guard(1, 26);
    assert!(b.toggle_stance(1));
    b.tick();
    b.tick = 59;
    b.agents[0].cooldown = 0;
    let due = b.agents[0].scan;
    b.visit_mobile_search(0);
    assert_eq!(b.agents[0].scan, due);
    assert_eq!(b.agents[0].order, Order::Idle);
    b.tick = 60;
    b.visit_mobile_mission(0, &|_, _, _| true);
    assert_eq!(b.agents[0].order, Order::Idle);
    assert!(!b.timed_area_deployed(0));
    b.tick += 1;
    b.visit_mobile_mission(0, &|_, _, _| true);
    assert_ne!(b.agents[0].scan, due);
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
}

#[test]
fn refused_object_approach_packs_a_timed_area_without_moving_or_reloading() {
    for kind in [KIND_INFANTRY, KIND_TANK, KIND_BASE] {
        let mut b = Battle::new(
            16,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, kind, 12, 5),
            ],
            open_map(16, 8),
        );
        assert!(b.configure(1, dual_infantry()));
        b.configure_area_deploy(1, Some(1));
        b.configure_area_profile(1, Some(90), 2, None);
        assert!(b.toggle_stance(1));
        b.tick();
        assert_eq!(b.shots().len(), 1);
        b.order_stop(&[1]);
        assert_eq!(b.order_move(&[1], 4, 1, false), 0);
        assert!(b.is_deployed(1));
        let reload = b.agents[0].cooldown;
        assert!(reload > 0);
        assert_eq!(b.order_group_target(vec![1], 2), [1]);
        assert!(!b.is_deployed(1));
        assert_eq!(b.agents[0].cooldown, reload);
        assert!(!b.toggle_stance(1));
        for _ in 0..reload {
            b.tick();
            assert!(b.shots().is_empty());
            assert_eq!((b.units[0].x, b.units[0].y), (1, 1));
            assert_eq!(b.player_order_target(1), None);
        }
        assert!(b.toggle_stance(1));
    }
}

#[test]
fn timed_area_deployment_holds_only_until_the_mission_deadline() {
    for (delay, fire_up) in [(3, 0), (24, 4)] {
        let mut b = Battle::new(
            16,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 14, 6),
            ],
            open_map(16, 8),
        );
        assert!(b.configure(1, dual_infantry()));
        b.agents[0].ballistics[1].contact_fire_up = fire_up;
        b.configure_area_deploy(1, Some(1));
        b.configure_area_profile(1, Some(delay), 2, None);
        assert!(b.toggle_stance(1));
        for tick in 1..=delay {
            assert!(b.is_deployed(1));
            assert!(b.infantry_holds_ground(1));
            assert!(!b.toggle_stance(1));
            assert_eq!(b.order_move(&[1], 4, 1, false), 0);
            b.tick();
            assert_eq!(
                b.shots().len(),
                usize::from(tick == u32::from(fire_up).max(1))
            );
        }
        assert!(!b.is_deployed(1));
        assert_eq!(
            b.infantry_stance(1),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            })
        );
        assert_eq!(b.order_move(&[1], 4, 1, false), 1);
        b.tick();
        b.tick();
        assert_eq!(b.infantry_stance(1), None);
    }
}

#[test]
fn deployed_direct_fire_refuses_an_approach_but_keeps_in_range_targets() {
    use crate::battle::MemberAction;
    let mut b = Battle::new(
        16,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            u(10, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
        ],
        open_map(16, 8),
    );
    ready_brace(&mut b, 1);
    assert!(b.configure_infantry_deploy(1, foot_profile()));
    assert!(b.configure(2, dual_infantry()));
    assert!(b.toggle_stance(1));
    assert!(!b.can_player_attack(&[1], 9));
    assert_eq!(b.group_pointer(&[1], 9), Some(MemberAction::NoFire));
    assert_eq!(b.order_attack(&[1], 9, true), 0);
    assert!(b.order_attack_now(&[1], 9).is_empty());
    assert_eq!(b.order_group_target(vec![1, 2], 9), [2]);
    assert!(b.is_deployed(1));
    assert_eq!(b.agents[0].order, Order::Idle);

    assert!(b.can_player_attack(&[1], 10));
    assert_eq!(b.group_pointer(&[1], 10), Some(MemberAction::Fire));
    assert_eq!(b.order_attack_now(&[1], 10), &[1]);
    assert!(b.is_deployed(1));
}

#[test]
fn fixed_guns_decline_unreachable_cells_and_objects_without_interrupting_fire() {
    use crate::orders::{OrderFocus, OrderKind, OrderSpec};

    for kind in [KIND_BASE, KIND_INFANTRY, KIND_TANK] {
        let mut b = Battle::new(
            20,
            8,
            vec![
                u(1, SIDE_PLAYER, kind, 3, 2),
                u(2, SIDE_PLAYER, KIND_TANK, 4, 4),
                u(3, SIDE_ENEMY, KIND_TANK, 5, 2),
                u(4, SIDE_ENEMY, KIND_BASE, 15, 2),
            ],
            open_map(20, 8),
        );
        b.set_campaign(true);
        b.agents[2].sleeping = true;
        b.agents[3].sleeping = true;
        if kind == KIND_BASE {
            assert!(b.configure(
                1,
                UnitSpec {
                    speed: 0,
                    ..dual_infantry()
                }
            ));
        } else {
            if kind == KIND_TANK {
                assert!(b.configure_jumpjet(1, landed_profile()));
            }
            ready_brace(&mut b, 1);
            if kind == KIND_INFANTRY {
                assert!(b.configure_infantry_deploy(1, foot_profile()));
            }
            assert!(b.toggle_stance(1));
            for _ in 0..150 {
                if b.is_deployed(1) {
                    break;
                }
                b.tick();
            }
            assert!(b.is_deployed(1));
        }
        assert_eq!(b.order_attack_now(&[1], 3), &[1]);
        assert_eq!(b.ground_attack_reach(&[1], 4, 2), Some(true));
        assert_eq!(b.ground_attack_reach(&[1], 16, 2), None);
        assert!(!b.can_player_attack(&[1], 4));
        assert!(!b.can_force_attack(&[1], 4));
        assert_eq!(b.order_force_attack(&[1], 4, false), 0);
        assert_eq!(b.order_attack(&[1], 4, false), 0);
        assert!(b.order_group_target(vec![1], 4).is_empty());
        assert_eq!(b.order_group_target(vec![1, 2], 4), [2]);
        let far = OrderSpec::immediate(OrderKind::ForceAttack, OrderFocus::Cell { x: 16, y: 2 });
        assert_eq!(b.issue_player_orders(&[1, 2], far), 1);
        assert_eq!(b.agents[0].order, Order::Attack { target: 3 });
        assert!(matches!(
            b.agents[1].order,
            Order::AttackGround { x: 16, y: 2, .. }
        ));
    }
}

#[test]
fn a_fixed_gun_returns_to_local_contacts_when_its_designation_moves_away() {
    let mut b = Battle::new(
        20,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 3, 2),
            u(2, SIDE_ENEMY, KIND_TANK, 5, 2),
            u(3, SIDE_ENEMY, KIND_TANK, 3, 4),
        ],
        open_map(20, 8),
    );
    b.set_campaign(true);
    b.set_passive_search(27, Some(10));
    assert!(b.configure(
        1,
        UnitSpec {
            speed: 0,
            ..dual_infantry()
        }
    ));
    b.scenario_sleep(&[2, 3]);
    assert_eq!(b.order_attack_now(&[1], 2), &[1]);
    b.tick();
    b.units[1].x = 15;
    b.tick();
    assert_ne!(b.agents[0].order, Order::Attack { target: 2 });
    assert!((0..100).any(|_| {
        b.tick();
        b.shots().iter().any(|s| s.from == 1 && s.to == 3)
    }));
}

#[test]
fn a_ground_order_only_replaces_the_mobile_members_waypoints() {
    let mut b = Battle::new(
        16,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
        ],
        open_map(16, 8),
    );
    for id in [1, 2] {
        ready_brace(&mut b, id);
        assert!(b.configure_infantry_deploy(id, foot_profile()));
    }
    assert!(b.toggle_stance(1));
    assert!(b.infantry_holds_ground(1));
    assert!(!b.infantry_holds_ground(2));
    assert_eq!(b.order_attack(&[1], 9, true), 1);
    assert_eq!(b.order_move(&[1], 5, 2, true), 0);
    assert_eq!(b.order_force_move(&[1], 5, 2, false), 0);
    assert_eq!(b.order_attack_move(&[1], 5, 2, false), 0);
    assert_eq!(b.order_move(&[1, 2], 5, 2, false), 1);
    assert_eq!(b.unit_order_depth(1), 1);
    assert_eq!(b.agents[0].order, Order::Idle);
    assert_eq!(b.agents[1].order, Order::Move { x: 5, y: 2 });
    assert!(b.is_deployed(1));
    assert!(b.toggle_stance(1));
    assert_eq!(b.order_move(&[1], 7, 2, false), 1);
    assert_eq!(b.unit_order_depth(1), 0);
}

#[test]
fn infantry_stance_idle_advances_and_rejects_invalid() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
        ],
        open_map(8, 4),
    );
    ready_brace(&mut b, 1);
    ready_brace(&mut b, 3);
    assert!(b.configure(2, dual_infantry()));
    assert!(b.configure(4, dual_infantry()));

    assert_eq!(b.infantry_stance(1), None);
    assert_eq!(b.infantry_stance(99), None);
    assert_eq!(b.infantry_stance(2), None, "non-infantry");
    assert_eq!(b.infantry_stance(3), None, "enemy never swapped");
    assert_eq!(b.infantry_stance(4), None, "no stance box");

    assert!(b.toggle_stance(1));
    for _ in 0..5 {
        b.tick();
    }
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 5
        })
    );
    assert!(b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 25);

    let dead = b.index_of(1).unwrap();
    b.units[dead].hp = 0;
    // Living-only view blanks; slot query still sees the braced stash until cull.
    assert_eq!(b.infantry_stance(1), None, "dead after swap");
    assert!(b.is_deployed(1), "is_deployed reads slot, not alive filter");
    assert!(
        b.agents[dead]
            .stance
            .as_ref()
            .is_some_and(|s| s.deployed && s.switched_at.is_some()),
        "stance slot retained while corpse present"
    );
    assert!(!b.can_toggle_stance(1));
    assert!(!b.toggle_stance(1), "dead cannot toggle");
    assert_eq!(
        primary_damage(&b, 1),
        25,
        "dead toggle must not swap weapons"
    );
    // Clear any prior auto-engage so rejection of new orders is unambiguous.
    b.agents[dead].order = Order::Idle;
    b.move_to(&[1], 6, 1);
    b.attack(&[1], 9);
    assert!(
        matches!(b.agents[dead].order, Order::Idle),
        "dead cannot take move/attack orders"
    );
    assert_eq!(
        b.index_of(1),
        Some(dead),
        "corpse still indexed before cull"
    );

    // Normal tick cull removes the entity; slot queries then miss.
    b.tick();
    assert_eq!(b.index_of(1), None, "culled after one tick");
    assert_eq!(b.infantry_stance(1), None);
    assert!(!b.is_deployed(1));
    assert!(!b.can_toggle_stance(1));
    assert!(!b.toggle_stance(1));
}

#[test]
fn regroup_packs_only_the_braced_members_outside_the_rally_radius() {
    let mut b = Battle::new(
        16,
        4,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 13, 1),
        ],
        open_map(16, 4),
    );
    b.set_campaign(true);
    for id in 1..=3 {
        ready_brace(&mut b, id);
        assert!(b.script_toggle_stance(SIDE_ENEMY, id));
    }
    // The middle sentry joined first and is the assembly point.
    let team = &[2, 1, 3];
    assert!(!b.script_regroup(SIDE_ENEMY, team, 2 * 256));
    assert!(b.is_deployed(2));
    for id in [1, 3] {
        assert!(!b.is_deployed(id));
        assert_eq!(primary_damage(&b, id), 10);
        let i = b.index_of(id).unwrap();
        // The occupied anchor cell is approached from each side.
        let x = if id == 1 { 6 } else { 8 };
        assert_eq!(b.agents[i].order, Order::Move { x, y: 1 });
    }
    assert!(b.script_regroup(SIDE_ENEMY, team, 2 * 256));
    assert!(b.is_deployed(2));
}

#[test]
fn regroup_preserves_routes_and_only_stationary_members_brace() {
    let mut b = Battle::new(
        16,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 7, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 13, 1),
        ],
        open_map(16, 4),
    );
    b.set_campaign(true);
    for id in 1..=3 {
        ready_brace(&mut b, id);
    }
    assert!(!b.script_regroup(SIDE_PLAYER, &[2, 1, 3], 2 * 256));
    assert!(b.script_regroup(SIDE_PLAYER, &[2, 1, 3], 2 * 256));
    for id in 1..=3 {
        assert_eq!(b.script_toggle_stance(SIDE_PLAYER, id), id == 2);
        assert_eq!(b.order_idle(id), id == 2);
    }
    assert!(b.toggle_stance(1));
    assert!(b.is_deployed(1));
}

#[test]
fn script_toggle_stance_non_player_success_and_double_flip() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Attack { target: 9 };
    b.agents[i].maneuver = Maneuver::Hold;
    b.agents[i].cooldown = 5;
    b.agents[i].retaliate = true;

    assert!(b.script_toggle_stance(SIDE_ENEMY, 1));
    assert!(b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 25);
    assert_eq!(primary_anim_prefix(&b, 1), *b"SECOND\0");
    let i = b.index_of(1).unwrap();
    assert!(matches!(b.agents[i].order, Order::Idle));
    assert_eq!(b.agents[i].maneuver, Maneuver::None);
    assert!(!b.agents[i].retaliate);
    assert_eq!(b.agents[i].cooldown, 5);

    // Second toggle restores primary (script Deploy is a toggle).
    assert!(b.script_toggle_stance(SIDE_ENEMY, 1));
    assert!(!b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 10);
    assert_eq!(primary_anim_prefix(&b, 1), *b"PRIMARY");
    assert_eq!(b.agents[b.index_of(1).unwrap()].cooldown, 5);
}

#[test]
fn script_toggle_stance_requires_current_owner_and_live_configured_unit() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_ALLY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 7, 3),
        ],
        open_map(8, 4),
    );
    ready_brace(&mut b, 1);
    ready_brace(&mut b, 3);
    ready_brace(&mut b, 4);
    assert!(b.configure(5, dual_infantry()));

    // Ally is not owned by player / enemy sides.
    assert!(!b.script_toggle_stance(SIDE_PLAYER, 1));
    assert!(!b.script_toggle_stance(SIDE_ENEMY, 1));
    assert!(!b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 10);
    // Real owner side succeeds.
    assert!(b.script_toggle_stance(SIDE_ALLY, 1));
    assert!(b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 25);

    // Mind-controlled: only the current owner can issue an order.
    assert!(b.configure(
        2,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_special(
        2,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let ai = b.index_of(2).unwrap();
    let ti = b.index_of(3).unwrap();
    assert!(b.control_fire(ai, ti));
    assert!(b.is_controlled(3));
    assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_PLAYER);
    assert!(!b.script_toggle_stance(SIDE_ENEMY, 3));
    assert!(b.script_toggle_stance(SIDE_PLAYER, 3));
    assert!(b.is_deployed(3));
    assert!(b.is_controlled(3));
    assert_eq!(primary_damage(&b, 3), 25);

    // Dead / missing / unconfigured: atomic reject.
    let dead = b.index_of(4).unwrap();
    b.units[dead].hp = 0;
    assert!(!b.script_toggle_stance(SIDE_ENEMY, 4));
    assert!(!b.is_deployed(4));
    assert_eq!(primary_damage(&b, 4), 10);
    assert!(!b.script_toggle_stance(SIDE_ENEMY, 99));
    assert!(!b.script_toggle_stance(SIDE_PLAYER, 5));
    assert!(b.agents[b.index_of(5).unwrap()].stance.is_none());
}

#[test]
fn rad_deploy_shares_toggle_leave_and_is_deployed() {
    let mut b = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 5),
        ],
        open_map(8, 6),
    );
    b.set_radiation_rules(crate::battle::RadiationRules {
        application_delay: 15,
        duration_multiple: 1,
        level_delay: 20,
        level_factor: 200,
        level_max: 500,
        ..crate::battle::RadiationRules::default()
    });
    assert!(b.configure_rad_deploy(1, 80, 2, false, 0));
    assert!(b.can_toggle_stance(1));
    assert!(!b.is_deployed(1));
    assert_eq!(b.infantry_stance(1), None);

    assert!(b.toggle_stance(1));
    assert!(b.is_deployed(1));
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );

    // Prep 15 ticks then pulse.
    for _ in 0..16 {
        b.tick_field();
    }
    assert!(b.rad_site_level_at(3, 3) >= 80);
    assert!(b.radiation_active());

    // A ground click does not retract the emitter; an explicit toggle does.
    b.move_to(&[1], 5, 3);
    assert!(b.is_deployed(1));
    assert_eq!(b.order_move(&[1], 5, 3, false), 0);
    assert!(b.toggle_stance(1));
    b.move_to(&[1], 5, 3);
    assert!(!b.is_deployed(1));
    assert_eq!(
        b.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        })
    );
}

#[test]
fn rad_deploy_toggle_keeps_enemy_roster_alive() {
    // Mirror match bind fixture: without a living foe, refresh_winner ends the
    // battle and toggle_stance refuses before rad deploy can arm.
    let mut ended = Battle::new(
        4,
        4,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)],
        open_map(4, 4),
    );
    assert!(ended.configure_rad_deploy(1, 50, 2, false, 0));
    assert!(ended.winner().is_some());
    assert!(!ended.toggle_stance(1));
    assert!(!ended.is_deployed(1));

    let mut open = Battle::new(
        4,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
        ],
        open_map(4, 4),
    );
    assert!(open.configure_rad_deploy(1, 50, 2, false, 0));
    assert!(open.winner().is_none());
    assert!(open.toggle_stance(1));
    assert!(open.is_deployed(1));
}

#[test]
fn script_toggle_stance_player_cannot_operate_enemy() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    ready_brace(&mut b, 1);
    ready_brace(&mut b, 2);

    // Player API and player-side script both leave enemy brace untouched.
    assert!(!b.toggle_stance(2));
    assert!(!b.script_toggle_stance(SIDE_PLAYER, 2));
    assert!(!b.can_toggle_stance(2));
    assert!(!b.is_deployed(2));
    assert_eq!(primary_damage(&b, 2), 10);

    // Player unit still toggles via both entry points.
    assert!(b.script_toggle_stance(SIDE_PLAYER, 1));
    assert!(b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 25);
    assert!(b.toggle_stance(1));
    assert!(!b.is_deployed(1));
    assert_eq!(primary_damage(&b, 1), 10);
}

#[test]
fn mission_control_allows_manual_deploy_only_for_the_granted_house() {
    let mut b = campaign_sentry(SIDE_ALLY, 1);
    assert!(b.can_toggle_stance(1));
    assert!(!b.script_toggle_stance(SIDE_PLAYER, 1));
    assert!(b.toggle_stance(1));
    assert!(b.is_deployed(1));
    assert_eq!(b.units[0].side, SIDE_ALLY);

    let mut other = campaign_sentry(SIDE_ALLY, 2);
    assert!(!other.can_toggle_stance(1));
    assert!(!other.toggle_stance(1));
    other.set_mission_controlled_houses([2]);
    assert!(other.can_toggle_stance(1));
    other.set_mission_controlled_houses([]);
    assert!(!other.toggle_stance(1));
    assert!(other.script_toggle_stance(SIDE_ALLY, 1));
}
