use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{KIND_BASE, Unit, default_hp};

use serde_json::{Value, json};

use super::super::{Battle, Rules, UnitMeta};
use super::find_product_producer_free;
use crate::battle::{BattleResponse, BattleSession};
use crate::mission::{Mission, Sections};

fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = Sections::new();
    for (name, entries) in rows {
        map.insert(
            (*name).to_string(),
            entries
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        x,
        y,
        hp: default_hp(kind),
        kind,
    }
}

fn dual_house_mission() -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[
                ("Country", "Greeks"),
                ("Allies", "Greece"),
                ("Credits", "50"),
                ("NodeCount", "1"),
                ("000", "GAPOWR,1,1"),
            ],
        ),
        (
            "Soviets",
            &[
                ("Country", "Russians"),
                ("Allies", "Soviets"),
                ("Credits", "50"),
                ("NodeCount", "1"),
                ("000", "NAPOWR,8,8"),
            ],
        ),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    mission
}

fn barracks_rules() -> Rules {
    Rules::new(&sections(&[
        ("InfantryTypes", &[("0", "E1")]),
        (
            "E1",
            &[("Strength", "100"), ("Cost", "200"), ("Sight", "5")],
        ),
        ("BuildingTypes", &[("0", "GAPILE"), ("1", "NAHAND")]),
        (
            "GAPILE",
            &[
                ("Strength", "500"),
                ("Cost", "500"),
                ("Sight", "4"),
                ("Factory", "InfantryType"),
            ],
        ),
        (
            "NAHAND",
            &[
                ("Strength", "500"),
                ("Cost", "500"),
                ("Sight", "4"),
                ("Factory", "InfantryType"),
            ],
        ),
    ]))
}

#[test]
fn cross_faction_factory_is_not_borrowed() {
    let mut mission = dual_house_mission();
    mission.register_owner(1, "Greece");
    mission.register_owner(2, "Soviets");
    let mut battle = Battle::new(
        16,
        16,
        vec![
            unit(1, 0, KIND_BASE, 2, 2), // Allied barracks
            unit(2, 1, KIND_BASE, 9, 9), // Soviet barracks
        ],
        vec![false; 256],
    );
    battle.set_campaign(true);
    let rules = barracks_rules();
    let mut meta = HashMap::new();
    meta.insert(
        1,
        UnitMeta {
            type_id: Some("GAPILE".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    meta.insert(
        2,
        UnitMeta {
            type_id: Some("NAHAND".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    let e1 = rules.get("E1").expect("E1");
    // Soviets must use NAHAND (id 2), never Greece GAPILE (id 1).
    let got = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[])
        .map(|p| p.id);
    assert_eq!(got, Some(2));
    let allied = find_product_producer_free(&battle, &meta, &mission, "Greece", &rules, e1, &[])
        .map(|p| p.id);
    assert_eq!(allied, Some(1));
    assert_ne!(got, allied);
}

#[test]
fn ledger_without_nodes_keeps_credits_for_recruit_pay() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[
                ("Country", "Greeks"),
                ("Allies", "Greece"),
                ("Credits", "10"),
            ],
        ),
        (
            "Soviets",
            &[
                ("Country", "Russians"),
                ("Allies", "Soviets"),
                ("Credits", "80"),
                // No NodeCount — ledger-only plan funds factory exits.
            ],
        ),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mission = Mission::new(&secs);
    let soviet = mission
        .plans
        .iter()
        .find(|p| p.owner == "SOVIETS")
        .expect("NodeCount-less AI must still have a ledger plan");
    assert!(soviet.nodes.is_empty());
    assert_eq!(soviet.credits, 8000);
    assert!(!soviet.enabled);
}

#[test]
fn busy_factory_is_skipped_for_second_exit() {
    let mut mission = dual_house_mission();
    mission.register_owner(2, "Soviets");
    mission.register_owner(5, "Soviets");
    let mut battle = Battle::new(
        16,
        16,
        vec![unit(2, 1, KIND_BASE, 9, 9), unit(5, 1, KIND_BASE, 10, 10)],
        vec![false; 256],
    );
    battle.set_campaign(true);
    let rules = barracks_rules();
    let mut meta = HashMap::new();
    meta.insert(
        2,
        UnitMeta {
            type_id: Some("NAHAND".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    meta.insert(
        5,
        UnitMeta {
            type_id: Some("NAHAND".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    let e1 = rules.get("E1").expect("E1");
    let first = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[])
        .map(|p| p.id);
    assert_eq!(first, Some(2));
    let second = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[2])
        .map(|p| p.id);
    assert_eq!(
        second,
        Some(5),
        "free lane must take the next same-house factory"
    );
    let none = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[2, 5])
        .map(|p| p.id);
    assert!(none.is_none());
}

fn production_session(mut scenario: Value) -> BattleSession {
    scenario["Basic"] = json!([["Player", "Local"]]);
    scenario["Houses"] = json!([["0", "Local"], ["1", "Remote"]]);
    let rules = json!({
        "General":[["BuildSpeed",".7"]],
        "IQ":[["MaxIQLevels","5"],["Production","5"]],
        "BuildingTypes":[["0","HALL"],["1","BARRACKS"],["2","PLANT"],["3","DEPOT"],["4","POWER"],["5","POST"],["6","TOWER"]],
        "InfantryTypes":[["0","Soldier"]],
        "VehicleTypes":[["0","TANK"], ["1","MINER"]],
        "Soldier":[["Cost","200"],["Strength","100"],["Speed","4"]],
        "TANK":[["Cost","700"],["BuildTimeMultiplier","1.5"],["Strength","300"],["Speed","7"]],
        "MINER":[["Cost","1400"],["Strength","1000"],["Speed","6"],["Harvester","yes"]],
        "BARRACKS":[["Strength","500"],["Factory","InfantryType"],["Foundation","2x2"]],
        "PLANT":[["Strength","500"],["Factory","UnitType"],["WeaponsFactory","yes"],["Bib","yes"],["Foundation","5x3"]],
        "HALL":[["Strength","500"],["Factory","BuildingType"],["Power","500"]],
        "DEPOT":[["Strength","500"],["Cost","2000"],["FreeUnit","MINER"],["Foundation","3x3"]],
        "POWER":[["Strength","500"],["Cost","800"],["Power","200"]],
        "POST":[["Strength","500"],["Cost","500"]],
        "TOWER":[["Strength","500"],["Cost","1500"]]
    });
    let request = json!({
        "op":"start", "profileId":"yuri", "width":32, "height":32, "campaign":true,
        "blocked":[], "units":[
            {"id":1,"side":0,"kind":2,"x":1,"y":1,"hp":500},
            {"id":2,"side":1,"kind":2,"x":8,"y":8,"hp":500},
            {"id":3,"side":1,"kind":2,"x":12,"y":8,"hp":500},
            {"id":4,"side":1,"kind":2,"x":16,"y":8,"hp":500}
        ],
        "owners":{"1":"Local","2":"Remote","3":"Remote","4":"Remote"},
        "types":{"1":"HALL","2":"HALL","3":"BARRACKS","4":"PLANT"},
        "rules":rules, "scenario":scenario
    });
    let mut session = BattleSession::new();
    let response = session.handle(&serde_json::to_vec(&request).unwrap());
    assert!(
        matches!(response, BattleResponse::State { .. }),
        "{response:?}"
    );
    session
}

fn production_log(mut session: BattleSession, end: u32) -> (Vec<(u32, String)>, u32) {
    let mut log = Vec::new();
    for tick in 1..=end {
        let next = session.next_id;
        assert!(session.advance_saved(1, &[]));
        for id in next..session.next_id {
            let name = session.unit_meta[&id].type_id.as_deref().unwrap();
            assert!(session.mission.as_ref().unwrap().owns(id, "REMOTE"));
            log.push((tick, name.to_ascii_uppercase()));
        }
    }
    let mission = session.mission.as_ref().unwrap();
    let plan = mission.plans.iter().find(|p| p.owner == "REMOTE").unwrap();
    assert!(
        mission.recruit_jobs.is_empty(),
        "{log:?} {:?}",
        mission.recruit_jobs
    );
    (log, plan.credits)
}

#[test]
fn triggered_teams_fill_from_parallel_factories_and_stop_after_delivery() {
    let session = production_session(json!({
        "Remote":[["Credits","100"],["IQ","1"]],
        "ScriptTypes":[["0","move"]],"move":[["0","42,2"]],
        "TaskForces":[["0","squad"],["1","column"]],
        "squad":[["0","5,SOLDIER"]],"column":[["0","2,TANK"]],
        "TeamTypes":[["0","foot"],["1","armor"]],
        "foot":[["House","Remote"],["TaskForce","squad"],["Script","move"],["Full","yes"]],
        "armor":[["House","Remote"],["TaskForce","column"],["Script","move"],["Full","yes"]],
        "Triggers":[["start","Remote,<none>,training,0,1,1,1,0"],["ask","Remote,<none>,request,0,1,1,1,0"]],
        "Events":[["start","1,47,0,1"],["ask","1,47,0,5"]],
        "Actions":[["start","1,3,0,1,0,0,0,0,A"],["ask","2,4,1,foot,0,0,0,0,A,4,1,armor,0,0,0,0,A"]]
    }));
    let (log, credits) = production_log(session, 1600);
    let expected = [
        (190, "SOLDIER"),
        (302, "SOLDIER"),
        (414, "SOLDIER"),
        (526, "SOLDIER"),
        (638, "SOLDIER"),
        (730, "TANK"),
        (1386, "TANK"),
    ];
    assert_eq!(log, expected.map(|(tick, name)| (tick, name.to_owned())));
    assert_eq!(credits, 7600);
}

#[test]
fn recruits_walk_to_the_producing_houses_post_while_the_team_fills() {
    let mut session = production_session(json!({
        "Remote":[["Credits","100"],["IQ","1"]],
        "Waypoints":[["2","18024"]],
        "ScriptTypes":[["0","hold"]],"hold":[["0","5,600"]],
        "TaskForces":[["0","squad"]],"squad":[["0","10,SOLDIER"]],
        "TeamTypes":[["0","foot"]],
        "foot":[["House","Remote"],["TaskForce","squad"],["Script","hold"]],
        "Triggers":[["ask","Remote,<none>,request,0,1,1,1,0"]],
        "Events":[["ask","1,47,0,5"]],
        "Actions":[["ask","3,137,0,0,0,0,0,0,2,3,0,1,0,0,0,0,A,4,1,foot,0,0,0,0,A"]]
    }));
    let first = session.next_id;
    for _ in 0..900 {
        assert!(session.advance_saved(1, &[]));
    }
    let mission = session.mission.as_ref().unwrap();
    let base = mission
        .recruit_base(mission.house_slot("Remote").unwrap())
        .unwrap();
    assert_eq!(base.centre, (24, 18));
    // A single starting building has no earlier sites to form a base.
    assert_eq!(
        mission.recruit_base(mission.house_slot("Local").unwrap()),
        None
    );
    let b = session.battle.as_ref().unwrap();
    let u = b.units().iter().find(|u| u.id == first).unwrap();
    assert!(session.next_id < first + 10);
    assert!(u.x > 17 && u.y > 11, "recruit stayed at ({}, {})", u.x, u.y);
}

#[test]
fn campaign_team_training_obeys_the_live_type_level_and_map_house_ceiling() {
    for (level, delivered) in [(-1, false), (0, true), (3, true), (4, false)] {
        let mut session = production_session(json!({
            "Remote":[["Credits","100"],["IQ","1"],["techlevel","3"]],
            "ScriptTypes":[["0","move"]],"move":[["0","42,2"]],
            "TaskForces":[["0","squad"]],"squad":[["0","1,SOLDIER"]],
            "TeamTypes":[["0","foot"]],
            "foot":[["House","Remote"],["TaskForce","squad"],["Script","move"],["Full","yes"]],
            "Triggers":[["ask","Remote,<none>,request,0,1,1,1,0"]],
            "Events":[["ask","1,47,0,5"]],
            "Actions":[["ask","2,3,0,1,0,0,0,0,A,4,1,foot,0,0,0,0,A"]]
        }));
        session
            .rules
            .as_mut()
            .unwrap()
            .set_object_tech_level("Soldier", level);
        let (log, credits) = production_log(session, 500);
        assert_eq!(log.len(), usize::from(delivered), "level {level}: {log:?}");
        assert_eq!(credits, if delivered { 9800 } else { 10000 });
    }
}

#[test]
fn campaign_team_training_keeps_paid_work_when_a_trigger_changes_eligibility() {
    let session = production_session(json!({
        "Remote":[["Credits","100"],["IQ","1"]],
        "ScriptTypes":[["0","move"]],"move":[["0","42,2"]],
        "TaskForces":[["0","squad"]],"squad":[["0","2,SOLDIER"]],
        "TeamTypes":[["0","foot"]],
        "foot":[["House","Remote"],["TaskForce","squad"],["Script","move"],["Full","yes"]],
        "Triggers":[["ask","Remote,<none>,request,0,1,1,1,0"],
                    ["raise","Remote,<none>,raise,0,1,1,1,0"],
                    ["restore","Remote,<none>,restore,0,1,1,1,0"]],
        "Events":[["ask","1,47,0,5"],["raise","1,47,0,10"],["restore","1,47,0,30"]],
        "Actions":[["ask","2,3,0,1,0,0,0,0,A,4,1,foot,0,0,0,0,A"],
                   ["raise","1,106,9,Soldier,0,0,0,0,2"],
                   ["restore","1,106,9,Soldier,0,0,0,0,1"]]
    }));
    let (log, credits) = production_log(session, 750);
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0].0, 190, "the funded job must finish on schedule");
    assert!(log[1].0 > 30 * 15, "wait for the level to be restored");
    assert_eq!(credits, 9600);
}

#[test]
fn iq_starts_ordered_base_and_delivers_the_refinery_vehicle_to_its_house() {
    let session = production_session(json!({
        "Remote":[["Credits","100"],["IQ","5"],["NodeCount","6"],
                  ["000","DEPOT,10,17"],["001","POWER,15,17"],["002","POWER,17,17"],
                  ["003","POST,19,17"],["004","POST,21,17"],["005","TOWER,23,17"]]
    }));
    let (mut log, credits) = production_log(session, 4000);
    assert_eq!(
        log.iter().filter(|(_, name)| name == "MINER").count(),
        1,
        "{log:?}"
    );
    log.retain(|(_, name)| name != "MINER");
    let expected = [
        (1244, "DEPOT"),
        (1736, "POWER"),
        (2224, "POWER"),
        (2496, "POST"),
        (2768, "POST"),
        (3688, "TOWER"),
    ];
    assert_eq!(log, expected.map(|(tick, name)| (tick, name.to_owned())));
    assert_eq!(credits, 3900);
}

#[test]
fn changing_yard_owner_cancels_the_job_and_restores_only_paid_installments() {
    let mut session = production_session(json!({
        "Remote":[["Credits","30"],["IQ","5"],["NodeCount","1"],["000","DEPOT,10,17"]]
    }));
    assert!(session.advance_saved(121, &[]));
    let remote = |m: &Mission| {
        m.plans
            .iter()
            .position(|plan| plan.owner == "REMOTE")
            .unwrap()
    };
    let mission = session.mission.as_mut().unwrap();
    let idx = remote(mission);
    let credits = mission.plans[idx].credits;
    assert!(credits > 1000 && credits < 3000);
    mission.bind_battle_owner(session.battle.as_mut().unwrap(), 2, "Local");
    assert!(session.advance_saved(24, &[]));
    let plan = &session.mission.as_ref().unwrap().plans[idx];
    assert!(plan.job.is_none());
    assert_eq!(plan.credits, 3000);
}

#[test]
fn production_lane_follows_catalog_and_naval_flags_independently_of_flight() {
    use crate::battle::factory::{
        campaign_slot,
        catalog::{P_AIR, P_INFANTRY, P_SHIP, P_WAR},
    };
    let rules = Rules::new(&sections(&[
        ("AircraftTypes", &[("0", "PLANE")]),
        ("VehicleTypes", &[("0", "LIFTER"), ("1", "BOAT")]),
        ("InfantryTypes", &[("0", "FLYER")]),
        ("PLANE", &[("Strength", "100")]),
        (
            "LIFTER",
            &[("Strength", "100"), ("ConsideredAircraft", "yes")],
        ),
        ("BOAT", &[("Strength", "100"), ("Naval", "yes")]),
        (
            "FLYER",
            &[("Strength", "100"), ("ConsideredAircraft", "yes")],
        ),
    ]));
    for (name, lane) in [
        ("PLANE", P_AIR),
        ("LIFTER", P_WAR),
        ("BOAT", P_SHIP),
        ("FLYER", P_INFANTRY),
    ] {
        assert_eq!(
            campaign_slot(&rules, rules.get(name).unwrap()),
            Some(lane),
            "{name}"
        );
    }
}
