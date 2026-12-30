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

fn production_session(scenario: Value) -> BattleSession {
    production_session_with(scenario, &[], &[])
}

/// `extra` lists more objects of the remote house: id, type, kind and cell.
/// `ore` lists cells with their amounts.
fn production_session_with(
    scenario: Value,
    extra: &[(u32, &str, u8, i32, i32)],
    ore: &[[i32; 3]],
) -> BattleSession {
    production_with(scenario, extra, ore, |_| {})
}

fn production_with(
    mut scenario: Value,
    extra: &[(u32, &str, u8, i32, i32)],
    ore: &[[i32; 3]],
    customize: impl FnOnce(&mut Value),
) -> BattleSession {
    scenario["Basic"] = json!([["Player", "Local"]]);
    scenario["Houses"] = json!([["0", "Local"], ["1", "Remote"]]);
    let rules = json!({
        "General":[["BuildSpeed",".7"],["HarvesterUnit","MINER"],["HarvestersPerRefinery","2,2,1"]],
        "AI":[["BuildRefinery","DEPOT"]],
        "IQ":[["MaxIQLevels","5"],["Production","5"]],
        "BuildingTypes":[["0","HALL"],["1","BARRACKS"],["2","PLANT"],["3","DEPOT"],["4","POWER"],["5","POST"],["6","TOWER"]],
        "InfantryTypes":[["0","Soldier"]],
        "VehicleTypes":[["0","TANK"], ["1","MINER"]],
        "Soldier":[["Cost","200"],["Strength","100"],["Speed","4"]],
        "TANK":[["Cost","700"],["BuildTimeMultiplier","1.5"],["Strength","300"],["Speed","7"]],
        "MINER":[["Cost","1400"],["Strength","1000"],["Speed","6"],["Harvester","yes"],["Storage","20"]],
        "BARRACKS":[["Strength","500"],["Factory","InfantryType"],["Foundation","2x2"]],
        "PLANT":[["Strength","500"],["Factory","UnitType"],["WeaponsFactory","yes"],["Bib","yes"],["Foundation","5x3"]],
        "HALL":[["Strength","500"],["Factory","BuildingType"],["Power","500"]],
        "DEPOT":[["Strength","500"],["Cost","2000"],["FreeUnit","MINER"],["Foundation","3x3"],["Refinery","yes"]],
        "POWER":[["Strength","500"],["Cost","800"],["Power","200"]],
        "POST":[["Strength","500"],["Cost","500"]],
        "TOWER":[["Strength","500"],["Cost","1500"]]
    });
    let mut request = json!({
        "op":"start", "profileId":"yuri", "width":32, "height":32, "campaign":true,
        "blocked":[], "units":[
            {"id":1,"side":0,"kind":2,"x":1,"y":1,"hp":500},
            {"id":2,"side":1,"kind":2,"x":8,"y":8,"hp":500},
            {"id":3,"side":1,"kind":2,"x":12,"y":8,"hp":500},
            {"id":4,"side":1,"kind":2,"x":16,"y":8,"hp":500}
        ],
        "owners":{"1":"Local","2":"Remote","3":"Remote","4":"Remote"},
        "types":{"1":"HALL","2":"HALL","3":"BARRACKS","4":"PLANT"},
        "rules":rules, "scenario":scenario, "ore":ore
    });
    for &(id, name, kind, x, y) in extra {
        request["units"].as_array_mut().unwrap().push(json!({
            "id":id, "side":1, "kind":kind, "x":x, "y":y, "hp":500
        }));
        request["owners"][id.to_string()] = json!("Remote");
        request["types"][id.to_string()] = json!(name);
    }
    customize(&mut request);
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

fn training_requests(infantry: u32, tanks: u32) -> Value {
    json!({
        "Remote":[["Credits","100"],["IQ","1"]],
        "ScriptTypes":[["0","move"]],"move":[["0","42,2"]],
        "TaskForces":[["0","squad"],["1","column"]],
        "squad":[["0",format!("{infantry},SOLDIER")]],"column":[["0",format!("{tanks},TANK")]],
        "TeamTypes":[["0","foot"],["1","armor"]],
        "foot":[["House","Remote"],["TaskForce","squad"],["Script","move"],["Full","yes"]],
        "armor":[["House","Remote"],["TaskForce","column"],["Script","move"],["Full","yes"]],
        "Tags":[["tagstart","0,n,start"],["tagask","0,n,ask"]],
        "Triggers":[["start","Remote,<none>,training,0,1,1,1,0"],["ask","Remote,<none>,request,0,1,1,1,0"]],
        "Events":[["start","1,47,0,1"],["ask","1,47,0,5"]],
        "Actions":[["start","1,3,0,1,0,0,0,0,A"],["ask","2,4,1,foot,0,0,0,0,A,4,1,armor,0,0,0,0,A"]]
    })
}

#[test]
fn triggered_teams_fill_from_parallel_factories_and_stop_after_delivery() {
    let session = production_session(training_requests(5, 2));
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

fn add_factory(request: &mut Value, name: &str, house: &str, x: u32, y: u32) {
    let units = request["units"].as_array_mut().unwrap();
    let id = units.len() + 1;
    units.push(json!({"id":id,"side":1,"kind":2,"x":x,"y":y,"hp":500}));
    request["types"][id.to_string()] = json!(name);
    request["owners"][id.to_string()] = json!(house);
}

fn parallel_training(
    infantry: u32,
    tanks: u32,
    customize: impl FnOnce(&mut Value),
) -> BattleSession {
    production_with(training_requests(infantry, tanks), &[], &[], |request| {
        request["rules"]["General"]
            .as_array_mut()
            .unwrap()
            .push(json!(["MultipleFactory", ".8"]));
        add_factory(request, "BARRACKS", "Remote", 12, 18);
        add_factory(request, "PLANT", "Remote", 16, 18);
        customize(request);
    })
}

#[test]
fn simultaneous_exits_count_before_the_next_factory_turn() {
    let session = parallel_training(6, 4, |_| {});
    let (log, credits) = production_log(session, 1600);
    let times = |kind: &str| {
        log.iter()
            .filter_map(|(tick, name)| (name == kind).then_some(*tick))
            .collect::<Vec<_>>()
    };
    assert_eq!(times("SOLDIER"), [136, 136, 192, 192, 248, 248]);
    assert_eq!(times("TANK"), [568, 568, 1056, 1056]);
    assert_eq!(credits, 6000);
}

#[test]
fn classic_houses_choose_every_step_but_each_factory_acts_only_once() {
    let session = parallel_training(6, 2, |request| {
        request["profileId"] = json!("ra2");
    });
    let (log, credits) = production_log(session, 1000);
    let soldiers: Vec<_> = log
        .iter()
        .filter_map(|(tick, kind)| (kind == "SOLDIER").then_some(*tick))
        .collect();
    assert_eq!(soldiers, [131, 131, 187, 187, 243, 243]);
    assert_eq!(credits, 7400);
}

#[test]
fn one_remaining_request_still_starts_all_idle_producers() {
    let (log, credits) = production_log(parallel_training(5, 3, |_| {}), 1600);
    assert_eq!(log.iter().filter(|(_, name)| name == "SOLDIER").count(), 6);
    assert_eq!(log.iter().filter(|(_, name)| name == "TANK").count(), 4);
    assert_eq!(credits, 6000);
}

#[test]
fn free_copies_use_only_this_houses_sites_and_count_toward_the_request() {
    let session = parallel_training(4, 2, |request| {
        request["scenario"]["Houses"]
            .as_array_mut()
            .unwrap()
            .push(json!(["2", "Neighbor"]));
        request["scenario"]["Neighbor"] = json!([["IQ", "1"]]);
        request["rules"]["BuildingTypes"]
            .as_array_mut()
            .unwrap()
            .push(json!(["7", "VAT"]));
        request["rules"]["VAT"] = json!([
            ["Cloning", "yes"],
            ["Strength", "500"],
            ["Foundation", "2x2"],
            ["TechLevel", "-1"]
        ]);
        add_factory(request, "VAT", "Remote", 5, 14);
        add_factory(request, "VAT", "Remote", 5, 20);
        add_factory(request, "VAT", "Neighbor", 5, 26);
    });
    let (log, credits) = production_log(session, 1000);
    assert_eq!(log.len(), 6, "{log:?}");
    assert_eq!(
        log.iter()
            .filter(|(tick, name)| *tick == 136 && name == "SOLDIER")
            .count(),
        4
    );
    assert_eq!(credits, 8200);
}

#[test]
fn factories_share_the_live_balance_and_resume_without_reopening_jobs() {
    let mut session = parallel_training(2, 2, |request| {
        request["scenario"]["Remote"] = json!([["Credits", "2"], ["IQ", "1"]]);
    });
    assert!(products(&mut session, 400).is_empty());
    let mission = session.mission.as_mut().unwrap();
    assert_eq!(mission.recruit_jobs.len(), 2);
    let plan = mission
        .plans
        .iter_mut()
        .find(|p| p.owner == "REMOTE")
        .unwrap();
    let paid = mission
        .recruit_jobs
        .iter()
        .map(|job| 200 - job.charge.unpaid())
        .sum::<u32>();
    assert_eq!(paid + plan.credits, 200);
    plan.credits += 200;
    assert_eq!(products(&mut session, 160), ["SOLDIER"; 2]);
    assert!(session.mission.as_ref().unwrap().recruit_jobs.is_empty());
}

#[test]
fn a_captured_barracks_returns_its_own_installments_without_resetting_its_peer() {
    let mut session = parallel_training(2, 2, |_| {});
    assert!(session.advance_saved(110, &[]));
    let mission = session.mission.as_mut().unwrap();
    assert_eq!(mission.recruit_jobs.len(), 4);
    mission.bind_battle_owner(session.battle.as_mut().unwrap(), 5, "Local");
    let (log, credits) = production_log(session, 1000);
    // The running installment takes one more step. The last 24 each
    // take two steps with one barracks, then delivery takes one visit.
    assert_eq!(log.first(), Some(&(1 + 24 * 2 + 1, "SOLDIER".to_owned())));
    assert_eq!(log.len(), 4, "{log:?}");
    assert_eq!(credits, 8200);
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
        "Tags":[["tagask","0,n,ask"]],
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
            "Tags":[["tagask","0,n,ask"]],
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
        "Tags":[["tagask","0,n,ask"],["tagraise","0,n,raise"],["tagrestore","0,n,restore"]],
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
    // IQ takes the first house visit, then 54 installments and a delivery visit.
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

/// The remote house of [`production_session`] with a refinery, a quota of two
/// harvesters and a team that wants two tanks.
fn mining_session(iq: u8, credits: u32, miners: &[u32], production: bool) -> BattleSession {
    mining_session_with(iq, credits, miners, production, "2,TANK")
}

fn mining_session_with(
    iq: u8,
    credits: u32,
    miners: &[u32],
    production: bool,
    members: &str,
) -> BattleSession {
    let ore: Vec<_> = (26..31)
        .flat_map(|x| (20..28).map(move |y| [x, y, 1_000_000]))
        .collect();
    let mut extra = vec![(5, "DEPOT", 2, 20, 14)];
    extra.extend(
        (20..)
            .step_by(2)
            .zip(miners)
            .map(|(y, &id)| (id, "MINER", 1, 24, y)),
    );
    let request = "4,1,armor,0,0,0,0,A";
    let actions = if production {
        format!("2,3,0,1,0,0,0,0,A,{request}")
    } else {
        format!("1,{request}")
    };
    production_session_with(
        json!({
            "Remote":[["Credits",credits.to_string()],["IQ",iq.to_string()]],
            "ScriptTypes":[["0","move"]],"move":[["0","42,2"]],
            "TaskForces":[["0","column"]],"column":[["0",members]],
            "TeamTypes":[["0","armor"]],
            "armor":[["House","Remote"],["TaskForce","column"],["Script","move"],["Full","yes"]],
            "Tags":[["tagask","0,n,ask"]],
            "Triggers":[["ask","Remote,<none>,request,0,1,1,1,0"]],
            "Events":[["ask","1,47,0,5"]],
            "Actions":[["ask",actions]]
        }),
        &extra,
        &ore,
    )
}

fn products(session: &mut BattleSession, steps: u32) -> Vec<String> {
    let mut log = Vec::new();
    for _ in 0..steps {
        let next = session.next_id;
        assert!(session.advance_saved(1, &[]));
        log.extend(
            (next..session.next_id)
                .map(|id| session.unit_meta[&id].type_id.as_deref().unwrap())
                .map(str::to_ascii_uppercase),
        );
    }
    log
}

#[test]
fn missing_harvester_precedes_the_tanks_of_a_team() {
    // The new harvester gives up its search inside the factory, so the house
    // does not order the second one of its quota.
    let mut session = mining_session(2, 100, &[], true);
    assert_eq!(products(&mut session, 4_000), ["MINER", "TANK", "TANK"]);

    for (iq, miners) in [(1, &[][..]), (2, &[6, 7][..])] {
        let mut session = mining_session(iq, 100, miners, true);
        assert_eq!(products(&mut session, 4_000), ["TANK", "TANK"], "IQ {iq}");
    }
    let mut session = mining_session(2, 100, &[], false);
    assert!(
        products(&mut session, 4_000).is_empty(),
        "no production yet"
    );
}

#[test]
fn lost_harvesters_are_replaced_until_the_first_new_one_leaves_the_factory() {
    let mut session = mining_session(2, 100, &[6, 7], true);
    assert_eq!(products(&mut session, 3_000), ["TANK", "TANK"]);
    let lose = |session: &mut BattleSession, id| {
        session.battle.as_mut().unwrap().scenario_destroy(&[id]);
    };
    lose(&mut session, 6);
    let built = session.next_id;
    assert_eq!(products(&mut session, 3_000), ["MINER"]);
    lose(&mut session, built);
    lose(&mut session, 7);
    assert!(products(&mut session, 3_000).is_empty());
}

#[test]
fn factories_do_not_keep_money_back_for_each_other() {
    // The harvester costs 1400 and starts first, but the soldiers still come
    // on time for 200 each.
    let mut session = mining_session_with(2, 12, &[], true, "3,SOLDIER");
    assert_eq!(products(&mut session, 420), ["SOLDIER"; 3]);
    let mission = session.mission.as_ref().unwrap();
    assert_eq!(mission.recruit_jobs.len(), 1);
    assert_eq!(mission.recruit_jobs[0].type_id, "MINER");
    // The credits run out during the production of the harvester.
    assert!(products(&mut session, 2_000).is_empty());
    let mission = session.mission.as_ref().unwrap();
    let plan = mission.plans.iter().find(|p| p.owner == "REMOTE").unwrap();
    assert!(plan.credits < 50, "{}", plan.credits);
}

#[test]
fn harvester_without_a_refinery_does_not_end_the_replacements() {
    let mut session = mining_session(2, 100, &[], true);
    assert!(products(&mut session, 300).is_empty());
    session.battle.as_mut().unwrap().scenario_destroy(&[5]);
    // The order stands, but the new harvester has no reason to search for ore.
    assert_eq!(products(&mut session, 2_800), ["MINER", "TANK", "TANK"]);
    let slot = session.mission.as_ref().unwrap().house_slot("REMOTE");
    let short = |session: &mut BattleSession| {
        let houses = &session.mission.as_ref().unwrap().houses;
        houses.ore_is_short(slot.unwrap())
    };
    assert!(!short(&mut session));
    let mut session = mining_session(2, 100, &[], true);
    assert_eq!(products(&mut session, 1_000), ["MINER"]);
    assert!(short(&mut session));
}

#[test]
fn harvester_starts_before_the_house_can_pay_for_it() {
    // One hundred credits of the full price of 1400.
    let mut session = mining_session(2, 1, &[], true);
    assert!(products(&mut session, 2_000).is_empty());
    let mission = session.mission.as_mut().unwrap();
    assert_eq!(mission.recruit_jobs.len(), 1);
    assert_eq!(mission.recruit_jobs[0].type_id, "MINER");
    let plan = mission.plans.iter_mut().find(|p| p.owner == "REMOTE");
    let plan = plan.unwrap();
    assert!(plan.credits < 100, "the first installments are paid");
    plan.credits += 1_400;
    assert_eq!(products(&mut session, 2_000), ["MINER"]);
}

#[test]
fn a_sealed_barracks_refunds_once_and_does_not_release_the_paid_product_late() {
    let mut session = parallel_training(6, 2, |request| {
        for y in 7..=10 {
            for x in 11..=14 {
                if x == 11 || x == 14 || y == 7 || y == 10 {
                    add_factory(request, "POST", "Remote", x, y);
                }
            }
        }
    });
    let balance = |session: &BattleSession| {
        session
            .mission
            .as_ref()
            .unwrap()
            .plans
            .iter()
            .find(|p| p.owner == "REMOTE")
            .unwrap()
            .credits
    };
    assert!(session.advance_saved(135, &[]));
    let before = balance(&session);
    assert_eq!(products(&mut session, 1), ["SOLDIER"]);
    assert_eq!(balance(&session), before + 200);
    assert!(
        !session
            .mission
            .as_ref()
            .unwrap()
            .recruit_jobs
            .iter()
            .any(|job| job.producer_id == 3)
    );
    assert!(session.advance_saved(1, &[]));
    assert_eq!(balance(&session), before + 200);
    let next = session
        .mission
        .as_ref()
        .unwrap()
        .recruit_jobs
        .iter()
        .find(|job| job.producer_id == 3)
        .unwrap();
    assert_eq!(next.charge.unpaid(), 200);
}

#[test]
fn placement_delay_is_available_without_a_base_plan() {
    for (value, ticks) in [
        ("not-a-rate", 45),
        (".03", 26),
        ("3%", 27),
        ("10%", 90),
        ("0", 0),
    ] {
        let rules = Rules::new(&sections(&[("General", &[("PlacementDelay", value)])]));
        assert!(rules.ai_plan.is_none());
        assert_eq!(rules.general.placement_delay, ticks);
    }
}

#[test]
fn an_action_refreshing_the_roster_does_not_discard_sampled_capacity() {
    let mut session = parallel_training(2, 2, |_| {});
    assert!(session.advance_saved(110, &[]));
    let mission = session.mission.as_mut().unwrap();
    let slot = mission.house_slot("Remote").unwrap() as usize;
    let rules = session.rules.as_ref().unwrap();
    let product = rules.get("Soldier").unwrap();
    let duration = |mission: &Mission| {
        mission
            .houses
            .capacity(slot)?
            .duration(rules, product, super::factory::catalog::P_INFANTRY)
    };
    let battle = session.battle.as_ref().unwrap();
    crate::battle::houses::sample_capacity(mission, battle, rules, &session.unit_meta);
    mission.houses.begin_census();
    mission.houses.note_building(slot, 3);
    assert_eq!(duration(mission), Some(54));
    crate::battle::houses::sample_capacity(mission, battle, rules, &session.unit_meta);
    assert_eq!(duration(mission), Some(108));
}

#[test]
fn campaign_plan_builds_while_occupied_and_retries_placement_without_rebuilding() {
    for profile in ["ra2", "yuri"] {
        for still_blocked in [false, true] {
            let mut session = production_with(
                json!({
                    "Remote":[["Credits","100"],["IQ","1"],["NodeCount","1"],
                              ["000","POST,15,17"]],
                    "Tags":[["tagstart","0,n,start"]],
                    "Triggers":[["start","Remote,<none>,start,0,1,1,1,0"]],
                    "Events":[["start","1,47,0,1"]],
                    "Actions":[["start","1,3,0,1,0,0,0,0,A"]]
                }),
                &[(5, "POWER", KIND_BASE, 15, 17)],
                &[],
                |request| request["profileId"] = json!(profile),
            );
            let ready = 15 + 54 * 5 + 1;
            let release = if still_blocked { ready } else { 35 };
            let next = session.next_id;
            assert!(session.advance_saved(release, &[]));
            assert_eq!(session.next_id, next);
            assert!(
                session
                    .mission
                    .as_ref()
                    .unwrap()
                    .plans
                    .iter()
                    .any(|p| p.job.is_some())
            );
            let _ = session.battle.as_mut().unwrap().scenario_sell(&[5]);
            let wait = if still_blocked {
                super::RETRY_TICKS
            } else {
                ready - release
            };
            let (log, credits) = production_log(session, wait + 20);
            assert_eq!(log, [(wait, "POST".to_string())]);
            assert_eq!(credits, 9500);
        }
    }
}

#[test]
fn campaign_power_plan_starts_on_activation_then_returns_to_house_visits() {
    for delay in [1u32, 2, 3, 5] {
        let session = production_session(json!({
            "Remote":[["Credits","100"],["IQ","1"],["NodeCount","2"],
                      ["000","POST,15,17"],["001","POST,17,17"]],
            "Tags":[["tagstart","0,n,start"]],
            "Triggers":[["start","Remote,<none>,start,0,1,1,1,0"]],
            "Events":[["start",format!("1,47,0,{delay}")]],
            "Actions":[["start","1,3,0,1,0,0,0,0,A"]]
        }));
        let (log, credits) = production_log(session, 700);
        let first = 15 * delay + 54 * 5 + 1;
        let next_visit = first.div_ceil(8) * 8 + 1;
        assert_eq!(
            log,
            [
                (first, "POST".to_string()),
                (next_visit + 54 * 5 + 1, "POST".to_string())
            ]
        );
        assert_eq!(credits, 9000);
    }
}

#[test]
fn campaign_power_changes_only_the_remaining_installments_in_both_directions() {
    let run = |base: &str, next: &str| {
        let mut session = production_with(training_requests(1, 0), &[], &[], |request| {
            request["rules"]["BARRACKS"]
                .as_array_mut()
                .unwrap()
                .push(json!(["Power", "-1000"]));
            request["rules"]["POWER"][2][1] = json!("500");
            add_factory(request, "POWER", base, 20, 20);
            for unit in request["units"].as_array_mut().unwrap() {
                unit["hp"] = json!(default_hp(KIND_BASE));
            }
        });
        assert!(session.advance_saved(110, &[]));
        let mission = session.mission.as_mut().unwrap();
        assert_eq!(mission.recruit_jobs.len(), 1);
        if next != base {
            mission.bind_battle_owner(session.battle.as_mut().unwrap(), 5, next);
        }
        let (log, credits) = production_log(session, 350);
        assert_eq!(credits, 9800);
        assert_eq!(log.len(), 1);
        log[0].0 + 110
    };
    let powered = run("Remote", "Remote");
    let recovered = run("Local", "Remote");
    let dropped = run("Remote", "Local");
    let unpowered = run("Local", "Local");
    assert_eq!((powered, unpowered), (190, 298));
    assert!(powered < recovered && recovered < dropped && dropped < unpowered);
}

#[test]
fn campaign_power_connects_during_construction_without_opening_the_factory() {
    let mut session = production_with(training_requests(1, 0), &[], &[], |request| {
        request["rules"]["BARRACKS"]
            .as_array_mut()
            .unwrap()
            .push(json!(["Power", "-700"]));
        request["rules"]["POWER"][2][1] = json!("900");
        add_factory(request, "POWER", "Remote", 20, 20);
        add_factory(request, "BARRACKS", "Remote", 20, 25);
        for unit in request["units"].as_array_mut().unwrap() {
            unit["hp"] = json!(default_hp(KIND_BASE));
        }
    });
    let battle = session.battle.as_mut().unwrap();
    assert!(battle.begin_buildup_for(5, 300));
    assert!(battle.begin_buildup_for(6, 300));
    let (log, credits) = production_log(session, 300);
    assert_eq!(log, [(190, "SOLDIER".to_string())]);
    assert_eq!(credits, 9800);
}

#[test]
fn a_busy_exit_keeps_its_paid_order_until_the_configured_retry() {
    let mut session = parallel_training(2, 2, |request| {
        request["rules"]["General"]
            .as_array_mut()
            .unwrap()
            .push(json!(["PlacementDelay", ".01"]));
    });
    assert!(session.advance_saved(135, &[]));
    let delay = session.rules.as_ref().unwrap().general.placement_delay;
    assert!(session.battle.as_mut().unwrap().begin_buildup_for(3, 3));
    assert_eq!(products(&mut session, 1), ["SOLDIER"]);
    let job = session
        .mission
        .as_ref()
        .unwrap()
        .recruit_jobs
        .iter()
        .find(|job| job.producer_id == 3)
        .unwrap();
    assert_eq!(job.charge.unpaid(), 0);
    assert_eq!(job.retry, 136 + delay);
    assert!(products(&mut session, delay - 1).is_empty());
    assert_eq!(products(&mut session, 1), ["SOLDIER"]);
}
