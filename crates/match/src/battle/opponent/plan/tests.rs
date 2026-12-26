use super::*;
use crate::rules::Sections;

fn sections() -> Sections {
    let mut sections = Sections::new();
    let mut section = |name: &str, entries: &[(&str, &str)]| {
        sections.insert(
            name.to_string(),
            entries
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
    };
    section(
        "General",
        &[
            ("HarvesterUnit", "Miner"),
            ("AIExtraRefineries", "2,1,0"),
            ("AlliedBaseDefenseCounts", "3,1,0"),
        ],
    );
    section(
        "AI",
        &[
            ("BuildConst", "Yard"),
            ("BuildPower", "OtherGen,Gen"),
            ("BuildRefinery", "OtherMill,Mill"),
            ("BuildBarracks", "School"),
            ("BuildWeapons", "Plant"),
            ("BuildRadar", "Scanner"),
            ("AlliedBaseDefenses", "Gun"),
            ("AIForcePredictionFudge", "5,25,80"),
            ("PowerSurplus", "50"),
        ],
    );
    section("VehicleTypes", &[("1", "Miner")]);
    section("Miner", &[("Harvester", "yes"), ("Cost", "1600")]);
    section(
        "BuildingTypes",
        &[
            ("0", "Yard"),
            ("1", "OtherGen"),
            ("2", "Gen"),
            ("3", "School"),
            ("4", "Plant"),
            ("5", "Mill"),
            ("6", "OtherMill"),
            ("7", "Dock"),
            ("8", "Scanner"),
            ("9", "Gun"),
            ("10", "Special"),
            ("11", "Cycle"),
            ("12", "Blocked"),
            ("13", "Hidden"),
        ],
    );
    section(
        "Yard",
        &[
            ("Factory", "BuildingType"),
            ("TechLevel", "-1"),
            ("ConstructionYard", "yes"),
            ("AIBuildThis", "yes"),
        ],
    );
    section(
        "Gen",
        &[
            ("Power", "200"),
            ("AIBasePlanningSide", "0"),
            ("Prerequisite", "Yard"),
        ],
    );
    section("OtherGen", &[("Power", "500"), ("AIBasePlanningSide", "1")]);
    section(
        "School",
        &[
            ("AIBuildThis", "yes"),
            ("Factory", "InfantryType"),
            ("Power", "-20"),
            ("Prerequisite", "POWER"),
        ],
    );
    section(
        "Plant",
        &[
            ("AIBuildThis", "yes"),
            ("Factory", "UnitType"),
            ("Prerequisite", "BARRACKS,PROC"),
        ],
    );
    section(
        "Mill",
        &[
            ("AIBuildThis", "yes"),
            ("AIBasePlanningSide", "0"),
            ("Prerequisite", "POWER"),
        ],
    );
    section(
        "OtherMill",
        &[
            ("AIBuildThis", "yes"),
            ("AIBasePlanningSide", "1"),
            ("Prerequisite", "POWER"),
        ],
    );
    section(
        "Dock",
        &[
            ("AIBuildThis", "yes"),
            ("Factory", "UnitType"),
            ("WaterBound", "yes"),
            ("Adjacent", "8"),
            ("Prerequisite", "PROC"),
        ],
    );
    section(
        "Scanner",
        &[("AIBuildThis", "yes"), ("Prerequisite", "PROC")],
    );
    section(
        "Gun",
        &[
            ("IsBaseDefense", "yes"),
            ("AntiInfantryValue", "25"),
            ("AntiArmorValue", "10"),
            ("Primary", "GunShot"),
            ("Prerequisite", "BARRACKS"),
        ],
    );
    section(
        "GunShot",
        &[("Damage", "40"), ("Range", "4"), ("ROF", "20")],
    );
    section(
        "Special",
        &[
            ("AIBuildThis", "yes"),
            ("Prerequisite", "RADAR"),
            ("RequiredHouses", "French"),
        ],
    );
    section(
        "Cycle",
        &[("AIBuildThis", "yes"), ("Prerequisite", "Blocked")],
    );
    section(
        "Blocked",
        &[("AIBuildThis", "yes"), ("Prerequisite", "Cycle")],
    );
    section("Hidden", &[("AIBuildThis", "no")]);
    for (_, name) in sections["BuildingTypes"].clone() {
        sections.get_mut(&name).unwrap().extend([
            ("Cost".into(), "100".into()),
            ("Strength".into(), "1000".into()),
            ("Foundation".into(), "2x2".into()),
        ]);
        if name != "Yard" {
            sections
                .get_mut(&name)
                .unwrap()
                .push(("TechLevel".into(), "1".into()));
        }
    }
    sections
}

fn house(rules: &Rules, level: u8) -> (Opponent, Battle, HashMap<u32, UnitMeta>) {
    let mut b = Battle::new(
        32,
        32,
        vec![
            Unit {
                id: 1,
                side: 0,
                x: 27,
                y: 27,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 2,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
        ],
        vec![false; 1024],
    );
    assert!(b.reserve_structure(2, 2, 2));
    let mut meta = HashMap::new();
    meta.insert(
        2,
        UnitMeta {
            type_id: Some("Yard".into()),
            max_hp: Some(1000),
            sight: None,
        },
    );
    let mut ai = Opponent::for_side(100000, 1, level);
    ai.set_country("British");
    ai.bind_rules(rules);
    ai.refresh(&b, rules, &meta);
    (ai, b, meta)
}

fn names(ai: &Opponent, b: &mut Battle, rules: &Rules) -> Vec<String> {
    ai.generate_plan(b, rules, rules.ai_plan.as_ref().unwrap())
        .iter()
        .map(|slot| {
            slot.and_then(|i| rules.get_by_index(i))
                .map_or_else(String::new, |t| t.id.clone())
        })
        .collect()
}

#[test]
fn house_uses_authored_order_and_dependencies_instead_of_the_first_owner_match() {
    let rules = Rules::new(&sections());
    let (mut ai, mut b, _) = house(&rules, 1);
    assert_eq!(ai.refinery(&rules).unwrap().id, "Mill");
    assert_eq!(
        names(&ai, &mut b, &rules),
        ["Yard", "Gen", "School", "Mill", "Plant", "Dock", "Scanner"]
    );
    ai.set_country("French");
    assert_eq!(names(&ai, &mut b, &rules).last().unwrap(), "Special");
}

#[test]
fn slots_and_random_stream_repeat_by_difficulty() {
    let rules = Rules::new(&sections());
    for (level, extra, defenses) in [(1, 0, 0), (2, 1, 1), (3, 2, 3)] {
        let run = || {
            let (ai, mut b, _) = house(&rules, level);
            (names(&ai, &mut b, &rules), b.next_ai_choice(0..=1000))
        };
        let sample = run();
        assert_eq!(sample, run());
        let order = sample.0;
        assert_eq!(&order[..4], ["Yard", "Gen", "School", "Mill"]);
        assert_eq!(order.iter().filter(|s| *s == "Mill").count(), extra + 1);
        assert_eq!(order.iter().filter(|s| s.is_empty()).count(), defenses);
    }
}

#[test]
fn explicit_empty_is_not_a_request_for_default_providers() {
    let mut table = sections();
    table
        .get_mut("AI")
        .unwrap()
        .push(("BuildPower".into(), String::new()));
    let rules = Rules::new(&table);
    let (ai, mut b, _) = house(&rules, 3);
    assert_eq!(
        names(&ai, &mut b, &rules)
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
        ["Yard"]
    );
    let mut table = sections();
    table
        .get_mut("General")
        .unwrap()
        .push(("PrerequisitePower".into(), String::new()));
    let rules = Rules::new(&table);
    let (mut ai, _, _) = house(&rules, 1);
    ai.build_plan.note(rules.get("Gen").unwrap().index);
    assert!(!ai.prerequisites_met(&rules, rules.get("School").unwrap()));
}

#[test]
fn defenses_use_authored_weights_even_for_unarmed_buildings() {
    let mut config = sections();
    config.get_mut("Gun").unwrap().retain(|(key, _)| key != "Primary");
    let rules = Rules::new(&config);
    let plan = rules.ai_plan.as_ref().unwrap();
    assert_eq!(plan.prediction_fudge, [5, 25, 80]);
    assert_eq!(plan.defense(rules.get("Gun").unwrap().index), [0, 10, 25]);
    assert_eq!(plan.defense(rules.get("Yard").unwrap().index), [0; 3]);
    let (mut ai, mut b, meta) = house(&rules, 2);
    ai.build_plan.note(rules.get("School").unwrap().index);
    let choice = ai.select_defense(&mut b, &rules, &meta, &StrategyShare::default()).unwrap();
    assert_eq!(choice.index, rules.get("Gun").unwrap().index);
    assert_eq!(choice.category, 2);
}

#[test]
fn construction_counts_duplicates_and_keeps_moving_on_an_inland_map() {
    let rules = Rules::new(&sections());
    let (mut ai, mut b, mut meta) = house(&rules, 2);
    let share = StrategyShare::default();
    let mut next_id = 3;
    let mut placed = Vec::new();
    while ai.plan_building(&mut b, &rules, &meta, &share) {
        let job = ai.job.as_mut().unwrap();
        placed.push(job.type_id.clone());
        job.ready = true;
        ai.try_place(&mut b, &rules, &mut meta, &mut next_id);
        assert!(ai.job.is_none());
        assert!(placed.len() <= 7, "{placed:?}");
    }
    assert_eq!(&placed[..3], ["Gen", "School", "Mill"]);
    assert_eq!(placed.iter().filter(|s| *s == "Mill").count(), 2);
    assert!(placed.iter().any(|s| s == "Scanner"));
    assert!(placed.iter().any(|s| s == "Gun"));
    assert!(!placed.iter().any(|s| s == "Dock"));
}

#[test]
fn reserve_margin_is_checked_before_ordering_a_consumer() {
    let rules = Rules::new(&sections());
    let (mut ai, mut b, meta) = house(&rules, 1);
    ai.build_plan.note(rules.get("Gen").unwrap().index);
    ai.power_out = 69;
    assert!(ai.plan_building(&mut b, &rules, &meta, &StrategyShare::default()));
    assert_eq!(ai.job.take().unwrap().type_id, "Gen");
    ai.power_out = 70;
    assert!(ai.plan_building(&mut b, &rules, &meta, &StrategyShare::default()));
    assert_eq!(ai.job.take().unwrap().type_id, "School");
}

#[test]
fn shipyard_is_placed_on_open_water_only_and_cannot_produce_land_units() {
    let rules = Rules::new(&sections());
    let (mut ai, mut b, mut meta) = house(&rules, 1);
    let mut water = vec![false; 1024];
    for y in 3..10 {
        for x in 8..16 {
            water[y * 32 + x] = true;
        }
    }
    b.set_surfaces(water, vec![false; 1024]);
    ai.build_plan.note(rules.get("Mill").unwrap().index);
    assert!(ai.try_start(&rules, "Dock"));
    ai.job.as_mut().unwrap().ready = true;
    let mut next_id = 3;
    ai.try_place(&mut b, &rules, &mut meta, &mut next_id);
    assert!(ai.job.is_none());
    let dock = b.units().iter().find(|u| u.id == 3).unwrap();
    assert!((8..16).contains(&dock.x) && (3..10).contains(&dock.y));
    assert!(!ai.has_factory(&rules, FACTORY_UNIT));
}

#[test]
fn missing_trigger_table_in_a_planned_house_does_not_invent_a_wave() {
    let rules = Rules::new(&sections());
    let (mut ai, mut b, meta) = house(&rules, 1);
    ai.advance_triggers(&mut b, &rules, &meta);
    assert!(!ai.triggers.has_catalog());
    assert_eq!(ai.triggers.active_desired(), None);
}

#[test]
fn a_house_orders_both_team_classes_while_building_and_refunds_only_the_lost_factory() {
    let mut table = sections();
    table.insert("InfantryTypes".into(), vec![("1".into(), "Guard".into())]);
    table
        .get_mut("VehicleTypes")
        .unwrap()
        .push(("2".into(), "Scout".into()));
    for (name, req) in [("Guard", "BARRACKS"), ("Scout", "FACTORY")] {
        table.insert(
            name.into(),
            vec![
                ("Cost".into(), "250".into()),
                ("Strength".into(), "100".into()),
                ("Primary".into(), "GunShot".into()),
                ("Prerequisite".into(), req.into()),
            ],
        );
    }
    let row = format!(
        "Patrol,Pair,<all>,1,-1,<none>,{},70,1,100,1,0,1,0,<none>,1,1,1",
        "00".repeat(32)
    );
    table.insert("AITriggerTypes".into(), vec![("Patrol".into(), row)]);
    table.insert(
        "Pair".into(),
        vec![
            ("TaskForce".into(), "PairList".into()),
            ("Max".into(), "1".into()),
        ],
    );
    table.insert(
        "PairList".into(),
        vec![
            ("0".into(), "1,Scout".into()),
            ("1".into(), "1,Guard".into()),
        ],
    );
    let rules = Rules::new(&table);
    let (mut ai, mut b, mut meta) = house(&rules, 1);
    let mut next = 3;
    for id in ["Gen", "School", "Mill", "Plant"] {
        assert!(ai.try_start(&rules, id));
        ai.job.as_mut().unwrap().ready = true;
        ai.try_place(&mut b, &rules, &mut meta, &mut next);
        assert!(ai.job.is_none());
    }
    let before = ai.credits;
    ai.plan_factories(&mut b, &rules, &mut meta, &StrategyShare::default());
    assert_eq!(ai.job.as_ref().unwrap().type_id, "Scanner");
    assert_eq!(ai.mobiles[0].as_ref().unwrap().type_id, "Guard");
    assert_eq!(ai.mobiles[1].as_ref().unwrap().type_id, "Scout");
    assert_eq!(ai.credits, before - 600);
    ai.plan_factories(&mut b, &rules, &mut meta, &StrategyShare::default());
    assert_eq!(ai.credits, before - 600);
    ai.progress_job(&mut b, &rules, &mut meta, &mut next);
    for job in ai.mobiles.iter().flatten() {
        assert_eq!(job.remaining, ticks_for(250) - 1);
    }
    meta.retain(|_, info| info.type_id.as_deref() != Some("Plant"));
    ai.guard_job(&b, &rules, &meta);
    assert!(ai.job.is_some() && ai.mobiles[0].is_some() && ai.mobiles[1].is_none());
    assert_eq!(ai.credits, before - 350);
    ai.refund_all_jobs();
    assert_eq!(ai.credits, before);
}

#[test]
fn a_busy_producer_is_asked_again_after_the_placement_delay() {
    let mut table = sections();
    table.insert("InfantryTypes".into(), vec![("1".into(), "Guard".into())]);
    table.insert(
        "Guard".into(),
        [
            ("Cost", "250"),
            ("Strength", "100"),
            ("Speed", "4"),
            ("Primary", "GunShot"),
            ("Prerequisite", "BARRACKS"),
        ]
        .map(|(key, value)| (key.into(), value.into()))
        .into(),
    );
    let general = table.entry("General".into()).or_default();
    general.push(("PlacementDelay".into(), ".1".into()));
    let rules = Rules::new(&table);
    let (mut ai, mut b, mut meta) = house(&rules, 1);
    let mut next = 3;
    for id in ["Gen", "School"] {
        assert!(ai.try_start(&rules, id));
        ai.job.as_mut().unwrap().ready = true;
        ai.try_place(&mut b, &rules, &mut meta, &mut next);
        assert!(ai.job.is_none());
    }
    let order = |ai: &mut Opponent| {
        assert!(ai.try_start(&rules, "Guard"));
        ai.mobiles[0].as_mut().unwrap().ready = true;
    };
    order(&mut ai);
    ai.progress_job(&mut b, &rules, &mut meta, &mut next);
    assert!(ai.mobiles[0].is_none());
    // The second one is ready while the first is still inside.
    let (credits, first) = (ai.credits, next);
    order(&mut ai);
    ai.progress_job(&mut b, &rules, &mut meta, &mut next);
    for _ in 1..90 {
        assert!(ai.mobiles[0].is_some());
        b.tick();
        ai.progress_job(&mut b, &rules, &mut meta, &mut next);
    }
    assert_eq!((next, ai.mobiles[0].is_some()), (first, true));
    b.tick();
    ai.progress_job(&mut b, &rules, &mut meta, &mut next);
    assert_eq!((next, ai.mobiles[0].is_some()), (first + 1, false));
    assert_eq!(ai.credits, credits - 250);
}
