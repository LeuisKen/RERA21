use super::*;
use crate::battle::live::LiveBattle;
use crate::rules::Sections;
use rera21_sim::battle::{KIND_BASE, KIND_TANK, Unit};

fn rules() -> Rules {
    rules_for_refill("no")
}

fn rules_for_refill(flag: &str) -> Rules {
    rules_for_scouts(flag, "2,Scout")
}

fn rules_for_scouts(flag: &str, scouts: &str) -> Rules {
    let mut table = Sections::new();
    let mut put = |section: &str, entries: &[(&str, &str)]| {
        table.insert(
            section.into(),
            entries
                .iter()
                .map(|&(key, value)| (key.into(), value.into()))
                .collect(),
        );
    };
    put("AI", &[("BuildConst", "Yard")]);
    put("BuildingTypes", &[("0", "Yard"), ("1", "Mill")]);
    put("Yard", &[("Factory", "BuildingType")]);
    put("Mill", &[("Power", "100")]);
    put(
        "VehicleTypes",
        &[("0", "Scout"), ("1", "Guard"), ("2", "Truck")],
    );
    put("Truck", &[("DeploysInto", "Yard"), ("Strength", "500")]);
    for name in ["Scout", "Guard"] {
        put(
            name,
            &[("Cost", "300"), ("TechLevel", "1"), ("Owner", "Americans")],
        );
    }
    put(
        "TeamTypes",
        &[
            ("0", "Hit"),
            ("1", "Cover"),
            ("2", "Watch"),
            ("3", "Branch"),
        ],
    );
    put(
        "Hit",
        &[
            ("TaskForce", "Scouts"),
            ("Script", "Attack"),
            ("Reinforce", flag),
        ],
    );
    put(
        "Cover",
        &[
            ("TaskForce", "Guards"),
            ("Script", "Defend"),
            ("OnlyTargetHouseEnemy", "yes"),
            ("IsBaseDefense", "yes"),
        ],
    );
    put("Watch", &[("TaskForce", "Guards"), ("Script", "Observe")]);
    put("Branch", &[("TaskForce", "Guards"), ("Script", "Change")]);
    put("Scouts", &[("0", scouts)]);
    put("Guards", &[("0", "1,Guard")]);
    put(
        "ScriptTypes",
        &[
            ("0", "Attack"),
            ("1", "Defend"),
            ("2", "Observe"),
            ("3", "Change"),
            ("4", "Redirect"),
        ],
    );
    put("Attack", &[("0", "0,4"), ("1", "46,131073"), ("2", "49,0")]);
    put("Defend", &[("0", "11,11")]);
    put("Observe", &[("0", "5,1"), ("1", "6,1")]);
    put("Change", &[("0", "17,4")]);
    put("Redirect", &[("0", "18,2")]);
    let row = format!(
        "Raid,Hit,<all>,1,-1,<none>,{},70,1,100,1,0,1,0,Cover,1,1,1",
        "00".repeat(32)
    );
    put("AITriggerTypes", &[("One", &row)]);
    Rules::new(&table)
}

fn arena() -> (Battle, HashMap<u32, UnitMeta>) {
    let mut meta = HashMap::new();
    let mut units = Vec::new();
    for (id, x, side, kind, name) in [
        (1, 7, 0, KIND_BASE, "Yard"),
        (2, 17, 0, KIND_BASE, "Mill"),
        (3, 19, 0, KIND_BASE, "Mill"),
        (4, 5, 1, KIND_BASE, "Mill"),
        (5, 1, 4, KIND_TANK, "Scout"),
        (6, 2, 4, KIND_TANK, "Scout"),
        (7, 3, 4, KIND_TANK, "Guard"),
        (8, 4, 4, KIND_TANK, "Guard"),
    ] {
        units.push(Unit {
            id,
            x,
            y: 4,
            hp: 500,
            side,
            kind,
        });
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(name.into()),
                max_hp: None,
                sight: None,
            },
        );
    }
    let mut b = Battle::new(24, 10, units, vec![false; 240]);
    assert!(b.set_skirmish_seats([(0, 0, false), (1, 1, false), (4, 1, true)]));
    (b, meta)
}

const AMERICANS: TeamOwner<'_> = TeamOwner {
    country: Some("Americans"),
    faction: 0,
    level: 1,
    max_tech: 10,
};

#[test]
fn primary_and_support_use_distinct_slots_and_only_attack_the_requested_objective() {
    let rules = rules();
    let p = &rules.ai_plan.as_ref().unwrap().programs;
    let (mut b, mut meta) = arena();
    let mut powers = crate::battle::support::Support::default();
    let share = StrategyShare::default();
    let mut engine = TriggerEngine::default();
    engine.bind_teams(&rules, Some("Americans"), 1);
    let pick = engine.tick(100, 1, Default::default(), true).unwrap();
    engine.request_support(pick, 100, &rules, AMERICANS, |_, _| true);
    assert_eq!(engine.total_team_count(), 2);
    engine.accept_delivery("Guard", false, 7);
    engine.accept_delivery("Scout", false, 6);
    engine.accept_delivery("Scout", false, 5);
    assert!(engine.launch_ready(&rules, &b));
    assert_eq!(engine.deployed[0].ids, [5, 6]);
    assert_eq!(engine.deployed[1].ids, [7]);
    engine.run_scripts(&mut ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    });
    assert!(b.order_idle(5) && b.order_idle(6));
    assert!(matches!(
        engine.deployed[1].route.as_ref().unwrap().phase,
        Phase::Mission(11)
    ));
    engine.run_scripts(&mut ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    });
    assert_eq!(
        engine.deployed[0].route.as_ref().unwrap().attack,
        Some((2, 2))
    );
    assert!(b.ai_team_attacking(4, 5, 2) && b.ai_team_attacking(4, 6, 2));
    // The guard engages the nearby yard. The unattached unit stays free.
    assert!(b.ai_team_attacking(4, 7, 1));
    assert!(b.order_idle(8));
    b.ai_team_stop(4, &[5, 6]);
    engine.run_scripts(&mut ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    });
    assert!(engine.deployed[0].route.as_ref().unwrap().success);
    engine.run_scripts(&mut ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    });
    assert_eq!(engine.total_team_count(), 1);
    assert_eq!(engine.deployed[0].team, 1);
    assert_eq!(engine.defense_team_count(), 1);
}

#[test]
fn a_recruit_walks_clear_before_its_team_takes_command() {
    use rera21_sim::battle::{KIND_INFANTRY, LocomotorKind, MOBILITY_LAND, UnitSpec};

    let rules = rules();
    for support in [false, true] {
        let (mut b, _) = arena();
        let mut teams = TriggerEngine::default();
        teams.bind_teams(&rules, Some("Americans"), 1);
        let pick = teams.tick(100, 1, Default::default(), true).unwrap();
        teams.request_support(pick, 100, &rules, AMERICANS, |_, _| true);

        let base = Unit {
            id: 9,
            side: 4,
            kind: KIND_BASE,
            x: 11,
            y: 3,
            hp: 500,
        };
        assert!(b.reinforce_exact(base, MOBILITY_LAND));
        assert!(b.reserve_structure(9, 3, 2));
        let foot = Unit {
            id: 10,
            kind: KIND_INFANTRY,
            x: 12,
            y: 4,
            hp: 100,
            ..base
        };
        assert!(b.spawn_barracks_infantry(foot, MOBILITY_LAND, 9, 0));
        assert!(b.configure(
            10,
            UnitSpec {
                max_hp: 100,
                speed: 4,
                targets: 1,
                damage: 1,
                range_256: 256,
                rof: 10,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_locomotor(10, LocomotorKind::Foot));
        assert!(b.configure_motion(10, 100));
        b.ai_move_for(4, &[10], 13, 5);
        teams.accept_delivery("Scout", false, 5);
        teams.accept_delivery("Scout", false, if support { 6 } else { 10 });
        teams.accept_delivery("Guard", false, if support { 10 } else { 7 });

        // Only the independent team can start on the delivery tick.
        assert!(teams.launch_ready(&rules, &b));
        assert_eq!(teams.deployed.len(), 1);
        assert!(!teams.deployed[0].ids.contains(&10));
        assert!(!b.order_idle(10));
        b.tick();
        assert!(b.stride_ticks(10) > 0);
        assert!(!teams.launch_ready(&rules, &b));
        assert!(!b.can_ai_attack_move(4, 10));
        for _ in 0..b.stride_ticks(10) {
            b.tick();
        }
        assert!(teams.launch_ready(&rules, &b));
        assert!(teams.deployed[1].ids.contains(&10));
        assert!(!teams.launch_ready(&rules, &b));
        assert!(b.spawn_barracks_infantry(Unit { id: 11, ..foot }, MOBILITY_LAND, 9, 0));
    }
}

#[test]
fn branch_loop_and_lost_member_conserve_the_team_slot() {
    let rules = rules();
    let p = &rules.ai_plan.as_ref().unwrap().programs;
    let (mut b, mut meta) = arena();
    let mut powers = crate::battle::support::Support::default();
    let share = StrategyShare::default();
    let mut engine = TriggerEngine {
        total_teams: 1,
        ..TriggerEngine::default()
    };
    engine.launch(p, 3, None, false, &mut vec![(7, 0), (4, 0), (255, 1)]);
    for _ in 0..3 {
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
    }
    assert_eq!(engine.deployed[0].team, 2);
    assert_eq!(engine.deployed[0].ids, [7]);
    assert!(matches!(
        engine.deployed[0].route.as_ref().unwrap().phase,
        Phase::Guard(15)
    ));
    for _ in 0..15 {
        b.tick();
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
    }
    assert_eq!(engine.deployed[0].route.as_ref().unwrap().pc, 0);
    engine.run_scripts(&mut ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    });
    assert!(matches!(
        engine.deployed[0].route.as_ref().unwrap().phase,
        Phase::Guard(30)
    ));
    assert_eq!(engine.total_team_count(), 1);
}

#[test]
fn route_ranks_only_units_with_a_world_position() {
    let rules = rules();
    let programs = &rules.ai_plan.as_ref().unwrap().programs;
    let team = programs.team("Hit").unwrap();
    let (b, mut meta) = arena();
    let mut units = b.units().to_vec();
    // A launched parasite remains alive until the host or the effect releases it.
    let mut absent = units[4];
    absent.x = i32::MIN;
    absent.y = i32::MIN;
    assert!(absent.in_parasite_limbo());
    units[4] = absent;
    units.push(Unit {
        id: 9,
        side: 0,
        ..absent
    });
    let mut b = Battle::new(24, 10, units, vec![false; 240]);
    assert!(b.set_skirmish_seats([(0, 0, false), (1, 1, false), (4, 1, true)]));
    let mut share = StrategyShare::default();
    share.ensure(&b, b.tick_count());
    let mut context = ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs,
        meta: &mut meta,
        powers: &mut crate::battle::support::Support::default(),
        side: 4,
        enemy: Some(0),
        share: &share,
    };
    assert_eq!(context.objective(team, (2, 4), 0, 5), None);
    assert!(!context.b.ai_team_target(4, 9));
    assert_eq!(share.bases.cell(4), Some((2, 4)));
    assert_eq!(
        crate::battle::opponent::threat::base_center(context.b, 4),
        share.bases.cell(4)
    );
    assert_eq!(share.roster.for_side(4).len(), 4);
    let mut engine = TriggerEngine::default();
    engine.launch(programs, team, None, false, &mut vec![(5, 0), (6, 0)]);
    engine.run_scripts(&mut context);
    engine.run_scripts(&mut context);
    assert!(context.b.ai_team_attacking(4, 6, 2));
}

#[test]
fn route_house_filter_distinguishes_the_rival_from_other_opponents() {
    let rules = rules();
    let programs = &rules.ai_plan.as_ref().unwrap().programs;
    let open = programs.team("Hit").unwrap();
    let limited = programs.team("Cover").unwrap();
    for allied in [false, true] {
        let (mut b, mut meta) = arena();
        let team = u8::from(allied);
        assert!(b.set_skirmish_seats([(0, 0, false), (1, team, false), (4, team, true)]));
        let mut context = ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs,
            meta: &mut meta,
            powers: &mut crate::battle::support::Support::default(),
            side: 4,
            enemy: Some(0),
            share: &StrategyShare::default(),
        };
        for (kind, arg) in [(0, 9), (46, 131073), (47, 131073)] {
            let anchor = (1, 4);
            let rival = Some((2, 17, 4));
            let nearest = if allied { rival } else { Some((4, 5, 4)) };
            context.enemy = Some(0);
            assert_eq!(context.objective(limited, anchor, kind, arg), rival);
            assert_eq!(context.objective(open, anchor, kind, arg), nearest);
            context.enemy = None;
            assert_eq!(context.objective(limited, anchor, kind, arg), None);
            assert_eq!(context.objective(open, anchor, kind, arg), nearest);
        }
        assert_eq!(context.objective(open, (1, 4), 58, 131073), None);
    }
}

#[test]
fn remote_human_and_allied_targets_are_not_commanded() {
    let (mut b, _) = arena();
    assert!(!b.ai_team_active(1));
    assert_eq!(b.ai_team_attack(1, &[4], 1), 0);
    assert_eq!(b.ai_team_attack(4, &[5], 4), 0);
    assert_eq!(b.ai_team_attack(4, &[5], 6), 0);
    assert!(b.order_idle(5));
    assert_eq!(b.ai_team_attack(4, &[5, 5, 6, 7, 4, 222], 1), 3);
    assert!(b.order_idle(8));
}

fn special_weapons() -> crate::battle::support::Support {
    let mut data = Sections::new();
    data.insert(
        "SuperWeaponTypes".into(),
        vec![
            ("0".into(), "Curtain".into()),
            ("1".into(), "Sphere".into()),
        ],
    );
    for (id, kind) in [("Curtain", "IronCurtain"), ("Sphere", "ChronoSphere")] {
        data.insert(
            id.into(),
            vec![
                ("Type".into(), kind.into()),
                ("RechargeTime".into(), "2".into()),
                ("IsPowered".into(), "no".into()),
            ],
        );
    }
    data.insert(
        "General".into(),
        vec![("AIMinorSuperReadyPercent".into(), ".7".into())],
    );
    data.insert(
        "CombatDamage".into(),
        vec![("IronCurtainDuration".into(), "30".into())],
    );
    crate::battle::support::Support::new(Some(&data), 0)
}

#[test]
fn charged_team_actions_wait_spend_and_reach_the_battle_once() {
    use rera21_sim::battle::CombatVisualKind;
    for (kind, arg, weapon) in [(55, 0, 0), (56, 131073, 1), (57, 9, 1)] {
        let rules = rules();
        let mut p = rules.ai_plan.as_ref().unwrap().programs.clone();
        p.actions[0] = vec![
            crate::mission::TeamAction { kind, param: arg },
            crate::mission::TeamAction { kind: 49, param: 0 },
        ];
        let (mut b, mut meta) = arena();
        let mut powers = special_weapons();
        assert!(powers.gift_by_index(4, weapon, false));
        assert!(powers.gift_by_index(0, weapon, true));
        powers.apply_charge_action(129, weapon, 80, 4);
        let share = StrategyShare::default();
        let mut engine = TriggerEngine::default();
        engine.launch(&p, 0, None, false, &mut vec![(5, 0), (6, 0)]);
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
        assert_eq!(engine.deployed[0].route.as_ref().unwrap().pc, 0);
        assert!(b.combat_visuals().is_empty());
        assert!(powers.gift_by_index(4, weapon, true));
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
        assert_eq!(engine.deployed[0].route.as_ref().unwrap().pc, 1);
        assert!(!powers.team_super_gate(4, weapon == 0).ready);
        assert!(powers.team_super_gate(0, weapon == 0).ready);
        let mut next_id = 20;
        powers.tick(&mut LiveBattle::new(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
        ));
        if kind == 55 {
            assert!(b.status_invulnerable(5) && b.status_invulnerable(6));
            assert!(!b.status_invulnerable(8));
        } else {
            let blasts: Vec<_> = b
                .combat_visuals()
                .iter()
                .filter_map(|event| match event.kind {
                    CombatVisualKind::ChronoBlast { destination } => {
                        Some((destination, event.x, event.y))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(blasts, [(false, 2, 4), (true, 17, 4)]);
        }
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
        assert!(engine.deployed[0].route.as_ref().unwrap().success);
    }
}

#[test]
fn unavailable_power_and_missing_destination_never_spend_another_charge() {
    let rules = rules();
    let mut p = rules.ai_plan.as_ref().unwrap().programs.clone();
    p.actions[0] = vec![
        crate::mission::TeamAction { kind: 55, param: 0 },
        crate::mission::TeamAction { kind: 57, param: 4 },
    ];
    let (mut b, mut meta) = arena();
    let mut powers = special_weapons();
    assert!(powers.gift_by_index(4, 1, true));
    assert!(powers.gift_by_index(0, 0, true));
    let mut engine = TriggerEngine::default();
    engine.launch(&p, 0, None, false, &mut vec![(5, 0)]);
    for pc in 1..=2 {
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &StrategyShare::default(),
        });
        assert_eq!(engine.deployed[0].route.as_ref().unwrap().pc, pc);
    }
    assert!(powers.team_super_gate(4, false).ready && powers.team_super_gate(0, true).ready);
    assert!(b.combat_visuals().is_empty());
}

#[test]
fn formation_radius_uses_the_live_goal_and_restarts_stopped_members() {
    use rera21_sim::battle::TeamDestination::{Building, Gather};
    let rules = rules();
    let p = &rules.ai_plan.as_ref().unwrap().programs;
    let (mut b, _) = arena();
    let goal = Gather(1, 7);
    assert!(!b.ai_team_coordinate(4, &[5], goal, p.relaxed_stray_256, false, true));
    assert!(b.order_idle(5));
    assert!(b.ai_team_coordinate(4, &[5], goal, p.relaxed_stray_256 - 1, false, true));
    assert!(!b.order_idle(5));
    b.ai_team_stop(4, &[5]);
    assert!(b.order_idle(5));
    assert!(b.ai_team_coordinate(4, &[5], goal, 256, false, false));
    assert!(!b.order_idle(5));
    assert!(!b.ai_team_coordinate(4, &[8], Building(1), 640, false, true));
    assert!(b.ai_team_coordinate(4, &[8], Building(1), 639, false, true));
    assert!(!b.ai_team_coordinate(4, &[8], Building(99), 639, false, false));
    for _ in 0..150 {
        b.tick();
        if !b.ai_team_coordinate(4, &[5], goal, 256, false, false) {
            break;
        }
    }
    assert!(b.order_idle(5));
    let u = b.units().iter().find(|u| u.id == 5).unwrap();
    assert!(u.y >= 6);
}

#[test]
fn aggressive_team_retains_an_active_attack_during_assembly() {
    use rera21_sim::battle::TeamDestination::Gather;
    let (mut b, _) = arena();
    assert_eq!(b.ai_team_attack(4, &[5], 1), 1);
    assert!(!b.ai_team_coordinate(4, &[5], Gather(14, 5), 256, true, true));
    assert!(b.ai_team_attacking(4, 5, 1));
    assert!(b.ai_team_coordinate(4, &[5], Gather(14, 5), 256, false, true));
    assert!(!b.ai_team_attacking(4, 5, 1));
}

#[test]
fn formation_deployment_waits_for_conversion_then_keeps_the_escort() {
    let rules = rules();
    let mut p = rules.ai_plan.as_ref().unwrap().programs.clone();
    p.actions[0] = vec![
        crate::mission::TeamAction { kind: 9, param: 0 },
        crate::mission::TeamAction { kind: 49, param: 0 },
    ];
    let (mut b, mut meta) = arena();
    meta.get_mut(&5).unwrap().type_id = Some("Truck".into());
    assert!(crate::battle::configure_techno(
        &mut b,
        5,
        rules.get("Truck").unwrap()
    ));
    let mut powers = crate::battle::support::Support::default();
    let mut engine = TriggerEngine::default();
    engine.launch(&p, 0, None, false, &mut vec![(5, 0), (6, 0)]);
    let share = StrategyShare::default();
    for _ in 0..120 {
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
        if engine.deployed[0].route.as_ref().unwrap().success {
            break;
        }
        b.tick();
        b.visit_unfolds(|b, side, id| {
            crate::battle::deploy::deploy_ai_vehicle(b, &rules, &mut meta, side, id)
        });
    }
    assert!(engine.deployed[0].route.as_ref().unwrap().success);
    assert_eq!(engine.deployed[0].ids, [6]);
    assert_eq!(meta[&5].type_id.as_deref(), Some("Yard"));
    assert_eq!(
        b.units().iter().find(|u| u.id == 5).unwrap().kind,
        KIND_BASE
    );
}

#[test]
fn facility_handoff_detaches_only_the_accepted_member_and_finishes_in_world() {
    use rera21_sim::battle::{BuildingPulse, KIND_INFANTRY, Quarters};
    for kind in [60, 61, 62, 63] {
        let rules = rules();
        let mut p = rules.ai_plan.as_ref().unwrap().programs.clone();
        p.actions[0] = vec![
            crate::mission::TeamAction { kind, param: 0 },
            crate::mission::TeamAction { kind: 49, param: 0 },
        ];
        let mut engine = TriggerEngine::default();
        engine.launch(&p, 0, None, false, &mut vec![(5, 0), (6, 0)]);
        let unit = |id, side, kind, x, y| Unit {
            id,
            side,
            kind,
            x,
            y,
            hp: 500,
        };
        let actor = if kind == 61 { KIND_TANK } else { KIND_INFANTRY };
        let mut b = Battle::new(
            14,
            8,
            vec![
                unit(1, 0, KIND_BASE, 12, 6),
                unit(2, 4, KIND_BASE, 7, 3),
                unit(3, 1, KIND_BASE, 2, 2),
                unit(5, 4, actor, 2, 3),
                unit(6, 4, actor, 1, 4),
            ],
            vec![false; 112],
        );
        b.set_economy(1000);
        assert!(b.set_skirmish_seats([(0, 0, false), (1, 1, false), (4, 1, true)]));
        for id in [2, 3] {
            assert!(b.configure_quarters(
                id,
                Quarters {
                    grinding: kind == 60,
                    bunker: kind == 61,
                    infantry_absorb: kind == 62,
                    capacity: if kind == 63 { 1 } else { 0 },
                    ..Default::default()
                }
            ));
            if kind == 61 {
                b.configure_driveway(id, Some(0), None, 0);
            }
            if matches!(kind, 61 | 62) {
                assert!(b.configure_lift(id, 1, 1, 1));
            }
        }
        for id in [5, 6] {
            b.configure_quarters(
                id,
                Quarters {
                    occupier: kind == 63,
                    bunkerable: kind == 61,
                    refund: if id == 5 { 80 } else { 0 },
                    ..Default::default()
                },
            );
            b.configure_lift(id, 0, 1, 1);
        }
        let mut share = StrategyShare::default();
        share.ensure(&b, b.tick_count());
        let mut meta = HashMap::new();
        let mut powers = crate::battle::support::Support::default();
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
        assert_eq!(engine.deployed[0].ids, [6], "action {kind}");
        assert!(!b.is_carried(5) && b.bunker_host(5).is_none());
        assert!(b.order_idle(6));
        b.tick();
        engine.run_scripts(&mut ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: &p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        });
        assert!(engine.deployed[0].route.as_ref().unwrap().success);
        for _ in 0..200 {
            if match kind {
                60 => b.building_pulses().iter().any(|p| {
                    matches!(
                        p,
                        BuildingPulse::Recycled {
                            actor: 5,
                            side: 4,
                            refund: 80,
                            grinding: true
                        }
                    )
                }),
                61 => b.bunker_host(5) == Some(2),
                _ => b.is_carried(5),
            } {
                break;
            }
            b.tick();
        }
        match kind {
            60 => {
                assert_eq!(b.credits(), 1000);
                assert!(b.building_pulses().iter().any(|p| matches!(
                    p,
                    BuildingPulse::Recycled {
                        actor: 5,
                        side: 4,
                        refund: 80,
                        grinding: true
                    }
                )));
            }
            61 => {
                assert_eq!(b.bunker_host(5), Some(2));
                assert!(!b.is_carried(5));
            }
            _ => {
                assert!(b.is_carried(5), "action {kind}");
                assert_eq!(b.cargo_count(2), 1);
            }
        }
        assert!(!b.is_carried(6));
    }
}

#[test]
fn skirmish_reinforcements_join_the_live_attack_without_borrowing_another_roster() {
    for (flag, enabled) in [("yes", true), ("no", false)] {
        let rules = rules_for_refill(flag);
        let p = &rules.ai_plan.as_ref().unwrap().programs;
        let (mut b, mut meta) = arena();
        let mut powers = crate::battle::support::Support::default();
        let share = StrategyShare::default();
        let mut engine = TriggerEngine {
            total_teams: 2,
            ..Default::default()
        };
        engine.launch(p, 0, None, false, &mut vec![(5, 0), (6, 0)]);
        engine.launch(p, 2, None, false, &mut vec![(7, 0)]);
        let mut c = ScriptContext {
            refresh_missions: true,
            b: &mut b,
            rules: &rules,
            programs: p,
            meta: &mut meta,
            powers: &mut powers,
            side: 4,
            enemy: Some(0),
            share: &share,
        };
        engine.run_scripts(&mut c);
        engine.run_scripts(&mut c);
        assert!(c.b.ai_team_attacking(4, 5, 2));
        c.meta.get_mut(&7).unwrap().type_id = Some("Scout".into());
        c.meta.get_mut(&8).unwrap().type_id = Some("Scout".into());
        assert!(c.b.power_destroy(6, 0));
        engine.run_scripts(&mut c);
        assert_eq!(engine.controller_team(7), Some(2));
        assert_eq!(engine.controller_team(8), enabled.then_some(0));
        assert_eq!(c.b.ai_team_attacking(4, 8, 2), enabled);
        assert!(c.b.ai_team_attacking(4, 5, 2));
        let mut due = 0;
        engine.emit_needs(&mut |n| due += n.count);
        assert_eq!(due, 0);
    }
}

#[test]
fn depleted_skirmish_team_waits_and_reopens_one_factory_slot() {
    let rules = rules_for_refill("yes");
    let p = &rules.ai_plan.as_ref().unwrap().programs;
    let (mut b, mut meta) = arena();
    let mut powers = crate::battle::support::Support::default();
    let share = StrategyShare::default();
    let mut engine = TriggerEngine {
        total_teams: 1,
        ..Default::default()
    };
    engine.launch(p, 0, None, false, &mut vec![(5, 0), (6, 0)]);
    let mut c = ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    };
    engine.run_scripts(&mut c);
    engine.run_scripts(&mut c);
    assert!(c.b.power_destroy(6, 0));
    for _ in 0..3 {
        engine.run_scripts(&mut c);
        let mut due = 0;
        engine.emit_needs(&mut |n| {
            assert!(n.type_id().unwrap().eq_ignore_ascii_case("Scout"));
            assert_eq!(n.cost, 300);
            due += n.count;
        });
        assert_eq!(due, 1);
        assert!(!c.b.ai_team_attacking(4, 5, 2));
        assert_eq!(engine.deployed[0].route.as_ref().unwrap().pc, 2);
    }
    c.meta.get_mut(&8).unwrap().type_id = Some("Scout".into());
    engine.accept_delivery("Scout", false, 8);
    assert_eq!(engine.controller_team(8), Some(0));
    engine.emit_needs(&mut |_| panic!("A reserved delivery must not be ordered twice"));
    engine.run_scripts(&mut c);
    assert!(c.b.ai_team_attacking(4, 5, 2) && c.b.ai_team_attacking(4, 8, 2));
    engine.emit_needs(&mut |_| panic!("Filled team still requesting units"));
    assert!(c.b.power_destroy(5, 0));
    assert!(c.b.power_destroy(8, 0));
    engine.run_scripts(&mut c);
    assert_eq!(engine.total_team_count(), 0);
    engine.emit_needs(&mut |_| panic!("Retired team still requesting units"));
}

#[test]
fn depleted_skirmish_force_regroups_until_full_even_after_crossing_the_threshold() {
    let rules = rules_for_scouts("yes", "4,Scout");
    let p = &rules.ai_plan.as_ref().unwrap().programs;
    let (mut b, mut meta) = arena();
    for id in [7, 8] {
        meta.get_mut(&id).unwrap().type_id = Some("Scout".into());
    }
    let mut engine = TriggerEngine {
        total_teams: 1,
        ..Default::default()
    };
    engine.launch(p, 0, None, false, &mut vec![(5, 0), (6, 0), (7, 0), (8, 0)]);
    let mut c = ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: p,
        meta: &mut meta,
        powers: &mut crate::battle::support::Support::default(),
        side: 4,
        enemy: Some(0),
        share: &StrategyShare::default(),
    };
    engine.run_scripts(&mut c);
    engine.run_scripts(&mut c);
    for id in [7, 8] {
        assert!(c.b.power_destroy(id, 0));
    }
    engine.run_scripts(&mut c);
    assert!(c.b.ai_team_attacking(4, 5, 2));
    assert!(c.b.power_destroy(6, 0));
    engine.run_scripts(&mut c);
    assert!(!c.b.ai_team_attacking(4, 5, 2));

    for id in 9..=11 {
        let replacement = Unit {
            id,
            x: 2,
            y: (id - 8) as i32,
            hp: 500,
            side: 4,
            kind: KIND_TANK,
        };
        assert!(c.b.reinforce_exact(replacement, rera21_sim::battle::MOBILITY_LAND));
        c.meta.insert(id, c.meta[&5].clone());
        engine.run_scripts(&mut c);
        assert_eq!(engine.controller_team(id), Some(0));
        let mut due = 0;
        engine.emit_needs(&mut |n| due += n.count);
        assert_eq!(due, (11 - id) as i32);
        assert_eq!(c.b.ai_team_attacking(4, 5, 2), id == 11);
        assert_eq!(c.b.ai_team_attacking(4, id, 2), id == 11);
    }
}

#[test]
fn fear_and_scatter_advance_on_successive_team_visits() {
    let rules = rules();
    let mut p = rules.ai_plan.as_ref().unwrap().programs.clone();
    p.actions[0] = [19, 21, 41, 49]
        .into_iter()
        .map(|kind| crate::mission::TeamAction { kind, param: 0 })
        .collect();
    let (original, mut meta) = arena();
    let mut units = original.units().to_vec();
    units.iter_mut().find(|u| u.id == 5).unwrap().kind = rera21_sim::battle::KIND_INFANTRY;
    let mut b = Battle::new(24, 10, units, vec![false; 240]);
    assert!(b.set_skirmish_seats([(0, 0, false), (1, 1, false), (4, 1, true)]));
    let mut engine = TriggerEngine::default();
    engine.launch(&p, 0, None, false, &mut vec![(5, 0), (6, 0)]);
    let mut powers = crate::battle::support::Support::default();
    let share = StrategyShare::default();
    let mut c = ScriptContext {
        refresh_missions: true,
        b: &mut b,
        rules: &rules,
        programs: &p,
        meta: &mut meta,
        powers: &mut powers,
        side: 4,
        enemy: Some(0),
        share: &share,
    };
    engine.run_scripts(&mut c);
    assert!(c.b.unit_panicked(5));
    assert!(!c.b.unit_panicked(6));
    assert!(c.b.order_idle(5));
    engine.run_scripts(&mut c);
    assert!(c.b.script_scatter_pending(5));
    engine.run_scripts(&mut c);
    assert!(!c.b.unit_panicked(5));
    assert!(c.b.script_scatter_pending(5));
}
