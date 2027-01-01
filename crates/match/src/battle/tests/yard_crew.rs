//! Engineers among the crew of a sold construction yard.
use super::*;

const COLUMNS: u32 = 8;
const YARDS: u32 = COLUMNS * 3;
/// Each yard stands in the middle of its own square.
const PITCH: i32 = 12;
const WALK: &str = "{4A582744-9839-11d1-B709-00A024DDAFD1}";

/// A field of yards, or of vehicles that unfold into yards. The actions run
/// for each of them after a second.
fn start(house: &str, type_id: &str, actions: &str) -> BattleSession {
    let side = u8::from(house != "West");
    let kind = if type_id == "Base" { 1 } else { 2 };
    let field = (0..YARDS).map(|i| {
        let (x, y) = (
            (i % COLUMNS) as i32 * PITCH + 4,
            (i / COLUMNS) as i32 * PITCH + 4,
        );
        json!({"id":i + 1, "side":side, "kind":kind, "x":x, "y":y, "hp":1000})
    });
    let mut units: Vec<_> = field.collect();
    units.push(json!({"id":90, "side":0, "kind":1, "x":94, "y":1, "hp":200}));
    units.push(json!({"id":91, "side":1, "kind":1, "x":94, "y":34, "hp":200}));
    let named = |name: &str| -> serde_json::Map<String, serde_json::Value> {
        (1..=YARDS)
            .map(|id| (id.to_string(), json!(name)))
            .collect()
    };
    let mut types = named(type_id);
    types.extend([("90".into(), json!("Cart")), ("91".into(), json!("Cart"))]);
    let mut owners = named(house);
    owners.extend([("90".into(), json!("West")), ("91".into(), json!("Red"))]);
    let foundations: serde_json::Map<_, _> = (1..=YARDS)
        .filter(|_| kind == 2)
        .map(|id| (id.to_string(), json!([4, 3])))
        .collect();
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 96, "height": 36, "blocked": [],
        "units": units, "types": types, "owners": owners, "foundations": foundations,
        "objectTags": named("tag"),
        "rules": {
            "General": [["AlliedCrew","Hand"],["SovietCrew","Hand"],["Engineer","Fixer"],
                        ["AlliedSurvivorDivisor","500"],["SovietSurvivorDivisor","500"],
                        ["BaseUnit","Base"]],
            "Countries": [["0","Americans"],["1","Russians"],["2","Cubans"]],
            "Americans": [["Side","GDI"]],
            "Russians": [["Side","Nod"]],
            "Cubans": [["Side","Nod"]],
            "BuildingTypes": [["0","Yard"]],
            "InfantryTypes": [["0","Hand"],["1","Fixer"]],
            "VehicleTypes": [["0","Base"],["1","Cart"]],
            "Yard": [["Strength","1000"],["Cost","3000"],["Crewed","yes"],["Foundation","4x3"],
                     ["ConstructionYard","yes"],["Factory","BuildingType"],
                     ["UndeploysInto","Base"]],
            "Base": [["Strength","1000"],["Cost","3000"],["Crewed","yes"],["Speed","4"],
                     ["DeploysInto","Yard"]],
            "Hand": [["Strength","100"],["Speed","4"],["Locomotor",WALK]],
            "Fixer": [["Strength","100"],["Speed","4"],["Locomotor",WALK],["Engineer","yes"]],
            "Cart": [["Strength","200"],["Speed","4"]]
        },
        "scenario": {
            "Basic": [["Player","West"]],
            "Houses": [["0","West"],["1","Red"],["2","Rust"]],
            "West": [["Country","Americans"],["PlayerControl","yes"]],
            "Red": [["Country","Russians"]],
            "Rust": [["Country","Cubans"]],
            "Tags": [["tag","2,go,go"]],
            "Triggers": [["go", format!("{house},<none>,go,0,1,1,1,0")]],
            "Events": [["go","1,13,0,1"]],
            "Actions": [["go",actions]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

/// The number of Engineers in the crew of each yard, after all are sold.
fn engineers(session: &mut BattleSession, size: usize) -> Vec<usize> {
    for _ in 0..400 {
        session.step(1, &[]);
    }
    let units = session.battle.as_ref().unwrap().units();
    let mut crews = vec![(0, 0); YARDS as usize];
    for unit in units.iter().filter(|unit| unit.id < 90 || unit.id > 91) {
        assert_eq!(unit.kind, 0, "{unit:?} is not sold");
        let fixer = session.unit_meta[&unit.id].type_id.as_deref() == Some("Fixer");
        let crew =
            &mut crews[(unit.y / PITCH) as usize * COLUMNS as usize + (unit.x / PITCH) as usize];
        crew.0 += 1;
        crew.1 += usize::from(fixer);
    }
    assert!(crews.iter().all(|crew| crew.0 == size), "{crews:?}");
    crews.into_iter().map(|crew| crew.1).collect()
}

/// Everybody has a chance of 25 percent, but a sale has one Engineer at most.
/// That gives 58 percent of the sales for three and 76 percent for five.
fn by_chance(engineers: &[usize], expected: core::ops::RangeInclusive<usize>) {
    let count: usize = engineers.iter().sum();
    assert!(engineers.iter().all(|&n| n <= 1), "{engineers:?}");
    assert!(expected.contains(&count), "{count} of {}", engineers.len());
}

#[test]
fn an_engineer_leaves_a_sold_yard_by_chance_for_every_owner() {
    for (house, size, expected) in [("West", 3, 9..=19), ("Red", 5, 13..=22)] {
        let mut session = start(house, "Yard", "1,60,0,0,0,0,0,0,A");
        by_chance(&engineers(&mut session, size), expected);
    }
}

#[test]
fn no_engineer_leaves_a_yard_that_changed_its_owner() {
    for (new, size) in [(0, 3), (2, 5)] {
        let actions = format!("2,14,0,{new},0,0,0,0,A,60,0,0,0,0,0,0,A");
        let crews = engineers(&mut start("Red", "Yard", &actions), size);
        assert_eq!(crews.iter().sum::<usize>(), 0, "new owner {new}");
    }
}

#[test]
fn an_engineer_leaves_an_unfolded_yard_by_chance() {
    let mut session = start("West", "Base", "0");
    for request in [|id| Request::Deploy { id }, |id| Request::Sell { id }] {
        for id in 1..=YARDS {
            let state = session.dispatch(request(id));
            assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
        }
        for _ in 0..200 {
            session.step(1, &[]);
        }
    }
    by_chance(&engineers(&mut session, 3), 9..=19);
}
