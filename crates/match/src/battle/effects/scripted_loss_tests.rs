use super::super::{BattleResponse, BattleSession, Request};
use rera21_sim::battle::{CampaignEvent, CombatVisualKind};
use rera21_sim::combat::debris::Profile;
use serde_json::json;

#[test]
fn trigger_losses_reach_the_battle_and_the_presentation_batch() {
    for action in [32, 42, 63, 119, 121] {
        let request = json!({
            "op": "start", "profileId": "ra2", "campaign": true,
            "width": 16, "height": 8, "blocked": [],
            "units": [
                {"id": 1, "side": 1, "kind": 1, "hp": 240, "x": 3, "y": 3},
                {"id": 2, "side": 0, "kind": 1, "hp": 240, "x": 5, "y": 3},
                {"id": 3, "side": 0, "kind": 1, "hp": 240, "x": 13, "y": 3}
            ],
            "types": {"1": "Truck", "2": "Heavy", "3": "Heavy"},
            "owners": {"1": "Soviets", "2": "Greece", "3": "Greece"},
            "objectTags": {"1": "marked"},
            "rules": {
                "VehicleTypes": [["0", "Truck"], ["1", "Heavy"]],
                "Truck": [["Strength", "75"], ["Explodes", "yes"], ["DeathWeapon", "Burst"]],
                "Heavy": [["Strength", "1000"], ["Armor", "heavy"]],
                "Burst": [["Damage", "300"], ["Warhead", "Heat"], ["RadLevel", "100"],
                          ["Projectile", "Hidden"]],
                "Hidden": [["Inviso", "yes"]],
                "Heat": [["CellSpread", "8"], ["PercentAtMax", ".1"], ["AnimList", "FLASH"],
                         ["Verses", "100%,100%,100%,100%,50%,50%,100%,100%,100%,100%,100%"]],
                "General": [["DropPodWeapon", "Strike"]],
                "Strike": [["Damage", "100"], ["Warhead", "Direct"]],
                "CombatDamage": [["C4Warhead", "Direct"]],
                "Direct": [["Verses", "100%"]]
            },
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]],
                "Greece": [["Country", "Greeks"]], "Soviets": [["Country", "Russians"]],
                "Tags": [["marked", "0,Marked,trigger"]],
                "Triggers": [["trigger", "Soviets,<none>,Trigger,0,1,1,1,0"]],
                "Events": [["trigger", "1,13,0,1"]],
                "Actions": [["trigger", format!("1,{action},0,{},0,0,0,0,A", u8::from(action >= 119))]],
                "Waypoints": [["0", "3003"]]
            }
        });
        let mut session = BattleSession::new();
        let start = session.handle(&serde_json::to_vec(&request).unwrap());
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        session.configure_impact_timing(|_| 12);
        session.configure_vehicle_losses(|_, _| Profile {
            explosions: 1,
            explosions_ticks: vec![12],
            ..Default::default()
        });
        assert!(matches!(
            session.step(8, &[]),
            BattleResponse::State { tick: 8, .. }
        ));
        let BattleResponse::State {
            units,
            impacts,
            shots,
            ..
        } = session.step(7, &[])
        else {
            panic!("missing state for action {action}");
        };
        let hp: Vec<_> = units.iter().map(|u| (u.id, u.hp)).collect();
        assert_eq!(hp, [(2, 884), (3, 1000)], "action {action}");
        assert!(shots.is_empty());
        let impacts = impacts.unwrap();
        assert_eq!(impacts.len(), 1);
        assert_eq!((impacts[0].from, impacts[0].tx, impacts[0].ty), (1, 3, 3));
        let [x, y, _] = impacts[0].projectile_position.unwrap();
        let distance = (x - 3 * 256).pow(2) + (y - 3 * 256).pow(2);
        assert!((30 * 30..=34 * 34).contains(&distance));
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.rad_site_level_at(3, 3), 100);
        assert_eq!(
            battle.campaign_events(),
            &[CampaignEvent::Destroyed { id: 1, attacker: 0 }]
        );
        let wrecks: Vec<_> = session
            .drain_combat_effects()
            .filter(|(event, _, _)| event.kind == CombatVisualKind::VehicleDeath)
            .collect();
        assert_eq!(wrecks.len(), 1);
        assert_eq!(wrecks[0].0.target, 1);
        let wreck = wrecks[0].2.as_ref().unwrap();
        assert_eq!(wreck.explosion, Some(0));
        assert_eq!(wreck.origin[..2], [3 * 256, 3 * 256]);
        assert!(impacts[0].animation_id > 0 && impacts[0].animation_id < wreck.explosion_id);
    }
}

fn trigger_session(actions: &str, check: &str, at_start: bool, repeat: bool) -> BattleSession {
    let request = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 16, "height": 8, "blocked": [],
        "units": [
            {"id": 1, "side": 1, "kind": 2, "hp": 800, "x": 3, "y": 3},
            {"id": 2, "side": 0, "kind": 1, "hp": 200, "x": 12, "y": 3}
        ],
        "types": {"1": "Generator", "2": "Truck"},
        "owners": {"1": "Red", "2": "Blue"},
        "objectTags": {"1": "marked"},
        "rules": {
            "BuildingTypes": [["0", "Generator"]], "Generator": [["Strength", "800"], ["Cost", "500"]],
            "VehicleTypes": [["0", "Truck"]], "Truck": [["Strength", "200"], ["Speed", "4"]],
            "InfantryTypes": [["0", "Scout"]], "Scout": [["Strength", "90"], ["Speed", "4"]]
        },
        "scenario": {
            "Basic": [["Player", "Blue"]],
            "Houses": [["0", "Blue"], ["1", "Red"]],
            "Blue": [["Country", "Greeks"]], "Red": [["Country", "Russians"]],
            "Waypoints": [["0", "2008"]],
            "TeamTypes": [["0", "Team"]],
            "Team": [["House", "Red"], ["TaskForce", "Force"], ["Waypoint", "A"]],
            "TaskForces": [["0", "Force"]], "Force": [["0", "1,Scout"]],
            "Tags": [["marked", if repeat { "2,Marked,root" } else { "0,Marked,root" }], ["watch", "0,Watch,check"]],
            "Triggers": [["root", "Red,loss,Root,0,1,1,1,0"], ["loss", "Red,gone,Loss,0,1,1,1,0"],
                ["gone", "Red,<none>,Gone,0,1,1,1,0"], ["check", "Blue,<none>,Check,1,1,1,1,0"]],
            "Events": [["root", if at_start { "1,8,0,0" } else { "1,13,0,1" }], ["loss", "1,29,0,0"],
                ["gone", "1,48,0,0"], ["check", check]],
            "Actions": [["root", actions], ["check", "1,28,0,0,0,0,0,0,A"],
                ["loss", "1,28,0,1,0,0,0,0,A"], ["gone", "1,28,0,2,0,0,0,0,A"]]
        }
    });
    let mut session = BattleSession::new();
    let state = session.handle(&serde_json::to_vec(&request).unwrap());
    assert!(
        matches!(state, BattleResponse::State { tick: 0, .. }),
        "{state:?}"
    );
    if !at_start {
        session.step(8, &[]);
        assert!(matches!(
            session.step(7, &[]),
            BattleResponse::State { tick: 15, .. }
        ));
    }
    session
}

#[test]
fn enabled_conditions_see_committed_arrivals_and_transfers() {
    for at_start in [false, true] {
        for (action, check, expected) in [
            ("80,1,Team,0,0,0,0,A", "1,61,2,0,Scout", 0),
            ("7,0,Team,0,0,0,0,A", "1,60,2,1,Scout", 1),
            ("80,1,Missing,0,0,0,0,A", "1,61,2,0,Scout", 1),
            ("14,0,0,0,0,0,0,A", "1,57,0,0", 0),
            ("36,0,0,0,0,0,0,A", "1,32,0,0", 1),
            ("14,0,1,0,0,0,0,A", "1,57,0,0", 1),
        ] {
            let actions = format!("2,{action},53,0,check,0,0,0,0,A");
            let mut session = trigger_session(&actions, check, at_start, false);
            assert_eq!(
                session.mission.as_ref().unwrap().globals(),
                expected,
                "{action}"
            );
            session.step(1, &[]);
            assert_eq!(
                session.mission.as_ref().unwrap().globals(),
                expected,
                "{action}"
            );
        }
    }
}

#[test]
fn scripted_loss_notifications_do_not_reenter_the_executing_tag() {
    // A sale ends after the action, so it still notifies a repeating chain.
    // Every other loss happens while the tag of the building runs.
    for (action, repeat, expected) in [
        ("14,0,0", false, 0),
        ("36,0,0", false, 0),
        ("32,0,0", false, 0),
        ("60,0,0", false, 0),
        ("119,0,1", false, 0),
        ("60,0,0", true, 6),
        ("14,0,0", true, 0),
        ("36,0,0", true, 0),
        ("32,0,0", true, 0),
        ("119,0,1", true, 0),
    ] {
        let mut session =
            trigger_session(&format!("1,{action},0,0,0,0,A"), "1,8,0,0", false, repeat);
        let events = session.battle.as_ref().unwrap().campaign_events();
        assert!(!events.is_empty(), "{action}");
        if action.starts_with("32,") {
            assert_eq!(events, &[CampaignEvent::Destroyed { id: 1, attacker: 0 }]);
        }
        session.step(2, &[]);
        assert_eq!(
            session.mission.as_ref().unwrap().globals(),
            expected,
            "{action}"
        );
    }
}

/// Two generators of Red with the tags `own` and `other`, both repeating. The
/// losses of `own` set the globals 0 and 1, the losses of `other` 2 and 3.
fn two_tag_session(root: &str, extra: &[(&str, &str, &str)]) -> BattleSession {
    let mut tags = vec![
        json!(["own", "2,Own,root"]),
        json!(["other", "2,Other,other48"]),
    ];
    let mut triggers = vec![
        json!(["root", "Red,own48,Root,0,1,1,1,0"]),
        json!(["own48", "Red,own29,Own,0,1,1,1,0"]),
        json!(["own29", "Red,<none>,Own,0,1,1,1,0"]),
        json!(["other48", "Red,other29,Other,0,1,1,1,0"]),
        json!(["other29", "Red,<none>,Other,0,1,1,1,0"]),
    ];
    let mut events = vec![
        json!(["own48", "1,48,0,0"]),
        json!(["own29", "1,29,0,0"]),
        json!(["other48", "1,48,0,0"]),
        json!(["other29", "1,29,0,0"]),
    ];
    let mut actions = vec![
        json!(["own48", "1,28,0,0,0,0,0,0,A"]),
        json!(["own29", "1,28,0,1,0,0,0,0,A"]),
        json!(["other48", "1,28,0,2,0,0,0,0,A"]),
        json!(["other29", "1,28,0,3,0,0,0,0,A"]),
    ];
    let (event, action) = root.split_once('|').unwrap();
    events.push(json!(["root", event]));
    actions.push(json!(["root", action]));
    for &(id, event, action) in extra {
        tags.push(json!([format!("t{id}"), format!("0,{id},{id}")]));
        triggers.push(json!([id, format!("Red,<none>,{id},0,1,1,1,0")]));
        events.push(json!([id, event]));
        actions.push(json!([id, action]));
    }
    let request = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 16, "height": 8, "blocked": [],
        "units": [
            {"id": 1, "side": 1, "kind": 2, "hp": 800, "x": 3, "y": 3},
            {"id": 2, "side": 1, "kind": 2, "hp": 800, "x": 6, "y": 3},
            {"id": 3, "side": 0, "kind": 1, "hp": 200, "x": 12, "y": 3}
        ],
        "types": {"1": "Generator", "2": "Generator", "3": "Truck"},
        "owners": {"1": "Red", "2": "Red", "3": "Blue"},
        "objectTags": {"1": "own", "2": "other"},
        "rules": {
            "BuildingTypes": [["0", "Generator"]], "Generator": [["Strength", "800"]],
            "VehicleTypes": [["0", "Truck"]], "Truck": [["Strength", "200"], ["Speed", "4"]]
        },
        "scenario": {
            "Basic": [["Player", "Blue"]],
            "Houses": [["0", "Blue"], ["1", "Red"]],
            "Blue": [["Country", "Greeks"]], "Red": [["Country", "Russians"]],
            "Tags": tags, "Triggers": triggers, "Events": events, "Actions": actions
        }
    });
    let mut session = BattleSession::new();
    let state = session.handle(&serde_json::to_vec(&request).unwrap());
    assert!(
        matches!(state, BattleResponse::State { tick: 0, .. }),
        "{state:?}"
    );
    session
}

fn run_to(session: &mut BattleSession, tick: u32) -> u64 {
    while session.battle.as_ref().unwrap().tick_count() < tick {
        session.step(1, &[]);
    }
    session.mission.as_ref().unwrap().globals()
}

#[test]
fn an_action_reports_losses_to_every_tag_except_the_running_one() {
    for action in ["36,0,0", "119,0,1"] {
        let root = format!("1,13,0,1|1,{action},0,0,0,0,A");
        let mut session = two_tag_session(&root, &[]);
        assert_eq!(run_to(&mut session, 17), 0b1100, "{action}");
    }
}

#[test]
fn a_forced_action_reports_the_losses_of_its_objects() {
    // The tag of the forcing trigger runs. The tag of the forced one does not.
    for action in ["14,0,0", "32,0,0"] {
        let root = format!("1,13,0,900|1,{action},0,0,0,0,A");
        let force = ("force", "1,13,0,1", "1,22,2,root,0,0,0,0,A");
        let mut session = two_tag_session(&root, &[force]);
        assert_eq!(run_to(&mut session, 17), 0b0011, "{action}");
    }
}

#[test]
fn a_repeating_tag_without_a_clock_runs_once_for_each_loss() {
    // The tag `other` has no clock. The building survives the change of owner.
    let clear = ("clear", "1,13,0,2", "2,29,0,2,0,0,0,0,A,29,0,3,0,0,0,0,A");
    let mut session = two_tag_session("1,13,0,1|1,36,0,0,0,0,0,0,A", &[clear]);
    assert_eq!(run_to(&mut session, 17), 0b1100);
    assert_eq!(run_to(&mut session, 60), 0);
}

/// Three soldiers enter a house and three a truck. Then a trigger runs.
#[test]
fn soldiers_walk_out_of_a_house_that_a_trigger_destroys() {
    const GARRISON: [u32; 3] = [11, 12, 13];
    const RIDERS: [u32; 3] = [21, 22, 23];
    for action in ["32,0,0", "120,0,0"] {
        let soldier = |id: u32, x: i32, y: i32| json!({"id": id, "side": 0, "kind": 0, "x": x, "y": y, "hp": 100});
        let mut units = vec![
            json!({"id": 1, "side": 3, "kind": 2, "x": 8, "y": 8, "hp": 400}),
            json!({"id": 2, "side": 0, "kind": 1, "x": 20, "y": 8, "hp": 240}),
        ];
        for (i, (walker, rider)) in GARRISON.into_iter().zip(RIDERS).enumerate() {
            units.push(soldier(walker, 11, 7 + i as i32));
            units.push(soldier(rider, 22, 7 + i as i32));
        }
        let mut types = json!({"1": "House", "2": "Truck"});
        let mut owners = json!({"1": "Town", "2": "Greece"});
        for id in GARRISON.into_iter().chain(RIDERS) {
            types[id.to_string()] = json!("Soldier");
            owners[id.to_string()] = json!("Greece");
        }
        let request = json!({
            "op": "start", "profileId": "ra2", "campaign": true,
            "width": 32, "height": 16, "blocked": [], "units": units,
            "types": types, "owners": owners, "foundations": {"1": [2, 2]},
            "objectTags": {"1": "marked", "2": "marked"},
            "rules": {
                "InfantryTypes": [["0", "Soldier"]], "VehicleTypes": [["0", "Truck"]],
                "BuildingTypes": [["0", "House"]],
                "Soldier": [["Strength", "100"], ["Speed", "4"], ["Size", "1"],
                            ["Occupier", "yes"], ["Primary", "Gun"]],
                "Truck": [["Strength", "240"], ["Speed", "4"], ["Passengers", "3"],
                          ["SizeLimit", "2"]],
                "House": [["Strength", "400"], ["CanBeOccupied", "yes"], ["TechLevel", "-1"],
                          ["MaxNumberOccupants", "5"]],
                "Gun": [["Damage", "10"], ["Range", "4"], ["ROF", "20"]]
            },
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Houses": [["0", "Greece"], ["1", "Town"]],
                "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                "Town": [["Country", "Neutral"], ["Allies", "Town,Greece"]],
                "Tags": [["marked", "0,Marked,trigger"]],
                "Triggers": [["trigger", "Greece,<none>,Trigger,0,1,1,1,0"]],
                "Events": [["trigger", "1,13,0,20"]],
                "Actions": [["trigger", format!("1,{action},0,0,0,0,A")]]
            }
        });
        let mut session = BattleSession::new();
        let start = session.handle(&serde_json::to_vec(&request).unwrap());
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        for request in [
            Request::Garrison {
                ids: GARRISON.to_vec(),
                target: 1,
            },
            Request::Board {
                ids: RIDERS.to_vec(),
                target: 2,
            },
        ] {
            session.dispatch(request);
        }
        let outside = |session: &BattleSession, ids: [u32; 3]| {
            let battle = session.battle.as_ref().unwrap();
            let living = battle
                .units()
                .iter()
                .filter(|u| ids.contains(&u.id) && u.hp > 0);
            living.cloned().collect::<Vec<_>>()
        };
        let house = |session: &BattleSession| {
            let battle = session.battle.as_ref().unwrap();
            battle.units().iter().any(|u| u.id == 1 && u.hp > 0)
        };
        let mut inside = false;
        while house(&session) {
            let battle = session.battle.as_ref().unwrap();
            assert!(battle.tick_count() < 600, "{action}");
            inside = battle.passengers().count() == 6;
            session.step(1, &[]);
        }
        assert!(inside, "{action}");
        let walkers = outside(&session, GARRISON);
        assert_eq!(walkers.len(), 3, "{action}");
        for unit in &walkers {
            assert_eq!(unit.hp, 100, "{action}");
            assert!(
                (6..=11).contains(&unit.x) && (6..=11).contains(&unit.y),
                "{unit:?}"
            );
        }
        assert!(outside(&session, RIDERS).is_empty(), "{action}");
        let battle = session.battle.as_ref().unwrap();
        let riders = if action.starts_with("32,") { 0 } else { 3 };
        assert_eq!(battle.passengers().count(), riders, "{action}");
    }
}
