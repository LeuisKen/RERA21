use super::*;

fn rules() -> Rules {
    let sections = serde_json::from_value(serde_json::json!({
        "General": [["HarvesterUnit", "TRUCK"], ["HarvestersPerRefinery", "2,2,1"],
                    ["AISlaveMinerNumber", "4,3,2"]],
        "AI": [["BuildRefinery", "DEPOT,PIT"], ["BuildConst", "YARD"]],
        "Countries": [["0", "East"], ["1", "South"], ["2", "Rebels"], ["3", "Traitors"]],
        "East": [["Side", "Nod"]],
        "South": [["Side", "ThirdSide"]],
        "Rebels": [["Side", "Nod"], ["ParentCountry", "South"]],
        "Traitors": [["Side", "ThirdSide"], ["ParentCountry", "East"]],
        "VehicleTypes": [["0", "TRUCK"], ["1", "CRAWLER"], ["2", "TANK"]],
        "BuildingTypes": [["0", "DEPOT"], ["1", "PIT"]],
        "TRUCK": [["Strength", "100"], ["Owner", "East"], ["TechLevel", "3"],
                  ["Harvester", "yes"], ["ResourceGatherer", "yes"], ["Storage", "40"]],
        "CRAWLER": [["Strength", "100"], ["Owner", "South"], ["TechLevel", "3"],
                    ["ResourceGatherer", "yes"], ["DeploysInto", "PIT"],
                    ["Storage", "20"]],
        "TANK": [["Strength", "100"], ["Owner", "East,South"]],
        "DEPOT": [["Strength", "500"], ["Owner", "East,South"], ["AIBasePlanningSide", "1"],
                  ["ResourceDestination", "yes"]],
        "PIT": [["Strength", "500"], ["Owner", "South"], ["AIBasePlanningSide", "2"],
                ["UndeploysInto", "CRAWLER"], ["ResourceDestination", "yes"],
                ["ResourceGatherer", "yes"]]
    }))
    .unwrap();
    Rules::new(&sections)
}

fn policy<'a>(rules: &'a Rules, country: &str, row: usize) -> GathererPolicy<'a> {
    let types = rules.ore_types_of(country);
    GathererPolicy {
        miner: types.miner,
        refinery: types.refinery,
        row,
        replaces: true,
        ore_short: false,
        tech_level: 10,
    }
}

fn wanted(rules: &Rules, policy: &GathererPolicy<'_>, refineries: u32, gatherers: u32) -> String {
    let fleet = OreFleet {
        refineries,
        gatherers,
    };
    policy
        .wanted(rules, fleet)
        .map_or_else(String::new, |t| t.id.to_ascii_uppercase())
}

#[test]
fn harvesters_follow_the_refineries_and_the_difficulty() {
    let rules = rules();
    for (row, refineries, quota) in [(0, 2, 4), (1, 2, 4), (2, 2, 2), (0, 1, 2), (2, 3, 3)] {
        let policy = policy(&rules, "East", row);
        assert_eq!(wanted(&rules, &policy, refineries, quota - 1), "TRUCK");
        assert_eq!(wanted(&rules, &policy, refineries, quota), "");
    }
    let policy = policy(&rules, "East", 0);
    assert_eq!(wanted(&rules, &policy, 0, 0), "", "no refinery left");
}

#[test]
fn harvesters_need_iq_ore_and_tech_level_but_slave_miners_do_not() {
    let rules = rules();
    type Limit = fn(&mut GathererPolicy<'_>);
    let limits: [Limit; 3] = [
        |p| p.replaces = false,
        |p| p.ore_short = true,
        |p| p.tech_level = 2,
    ];
    for limit in limits {
        let mut truck = policy(&rules, "East", 0);
        limit(&mut truck);
        assert_eq!(wanted(&rules, &truck, 1, 0), "");
        let mut crawler = policy(&rules, "South", 0);
        limit(&mut crawler);
        assert_eq!(wanted(&rules, &crawler, 0, 0), "CRAWLER");
    }
}

#[test]
fn slave_miners_have_a_fixed_number() {
    let rules = rules();
    for (row, quota) in [(0, 4), (1, 3), (2, 2)] {
        let policy = policy(&rules, "South", row);
        assert_eq!(wanted(&rules, &policy, 0, quota - 1), "CRAWLER");
        assert_eq!(wanted(&rules, &policy, 5, quota), "");
    }
}

#[test]
fn parent_country_selects_the_vehicle_and_the_side_selects_the_refinery() {
    let rules = rules();
    let ids = |country| {
        let types = rules.ore_types_of(country);
        [types.miner, types.refinery].map(|t| t.map(|t| t.id.to_ascii_uppercase()))
    };
    let id = |name: &str| Some(name.to_owned());
    assert_eq!(ids("East"), [id("TRUCK"), id("DEPOT")]);
    assert_eq!(ids("South"), [None, id("PIT")]);
    assert_eq!(ids("Rebels"), [None, id("DEPOT")]);
    assert_eq!(ids("Traitors"), [id("TRUCK"), None]);
    // A house that can plan no refinery keeps the number of the slave miners.
    let traitors = policy(&rules, "Traitors", 1);
    assert_eq!(wanted(&rules, &traitors, 0, 2), "TRUCK");
    assert_eq!(wanted(&rules, &traitors, 0, 3), "");
    // The refinery of the rebels has no vehicle form.
    let rebels = policy(&rules, "Rebels", 1);
    assert_eq!(wanted(&rules, &rebels, 0, 0), "");
}

#[test]
fn a_deployed_slave_miner_counts_twice() {
    let rules = rules();
    let mut fleet = OreFleet::default();
    for id in ["TRUCK", "CRAWLER", "TANK", "DEPOT", "PIT"] {
        fleet.note(&rules, rules.get(id).unwrap());
    }
    assert_eq!((fleet.refineries, fleet.gatherers), (2, 3));
    assert!(starts_in_vain(&rules, rules.get("TRUCK").unwrap()));
    assert!(!starts_in_vain(&rules, rules.get("CRAWLER").unwrap()));
}
