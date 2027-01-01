//! Which defences take an order to attack an aircraft.
use super::*;

const GUN: u32 = 1;
const AIRSHIPS: [u32; 2] = [2, 3];
const HEALTH: i32 = 30_000;

/// Two airships of the computer come close to a defence of the player. The
/// shells of the defence can hit aircraft, and the ground if `ground` says so.
fn start(ground: &str) -> BattleSession {
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 40, "height": 40, "blocked": [],
        "units": [
            {"id":1, "side":0, "kind":2, "x":20, "y":20, "hp":1000},
            {"id":2, "side":1, "kind":1, "x":10, "y":20, "hp":HEALTH},
            {"id":3, "side":1, "kind":1, "x":30, "y":20, "hp":HEALTH}
        ],
        "types": {"1":"Defence","2":"Airship","3":"Airship"},
        "foundations": {"1":[1,1]}, "hunting": AIRSHIPS,
        "rules": {
            "BuildingTypes": [["0","Defence"]],
            "VehicleTypes": [["0","Airship"]],
            "Defence": [["Strength","1000"],["Primary","Flak"],["Turret","yes"]],
            "Airship": [["Strength","30000"],["Speed","10"],["ROT","100"],["Primary","Horn"],
                        ["Locomotor","Jumpjet"],["MovementZone","Fly"],["BalloonHover","yes"],
                        ["ConsideredAircraft","yes"],["JumpjetHeight","750"],
                        ["JumpjetSpeed","16"],["JumpjetClimb","20"],["JumpjetTurnRate","100"]],
            "Flak": [["Damage","100"],["Range","12"],["ROF","10"],["Projectile","Shell"],
                     ["Warhead","Round"]],
            "Horn": [["Damage","1"],["Range","4"],["ROF","90"],["Projectile","Sound"],
                     ["Warhead","Round"]],
            "Shell": [["Inviso","yes"],["AA","yes"],["AG",ground]],
            "Sound": [["Inviso","yes"]],
            "Round": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    for _ in 0..200 {
        session.step(1, &[]);
    }
    session
}

/// The loss of each airship during the next steps.
fn losses(session: &mut BattleSession) -> [i32; 2] {
    let health = |session: &BattleSession| {
        let units = session.battle.as_ref().unwrap().units();
        AIRSHIPS.map(|id| unit_by_sorted_id(units, id).unwrap().hp)
    };
    let before = health(session);
    for _ in 0..100 {
        session.step(1, &[]);
    }
    let after = health(session);
    [before[0] - after[0], before[1] - after[1]]
}

/// The airship that the defence chose itself, and the other one.
fn chosen(session: &mut BattleSession) -> (usize, usize) {
    let loss = losses(session);
    let first = usize::from(loss[0] == 0);
    assert!(loss[first] > 0 && loss[1 - first] == 0, "{loss:?}");
    (first, 1 - first)
}

#[test]
fn a_defence_that_only_hits_aircraft_keeps_its_own_target() {
    let mut session = start("no");
    let (first, other) = chosen(&mut session);
    for target in AIRSHIPS {
        assert!(!session.can_attack(&[GUN], target));
        assert!(!session.can_force_attack(&[GUN], target));
    }
    let (ids, target) = (vec![GUN], AIRSHIPS[other]);
    for request in [
        Request::GroupTarget {
            ids: ids.clone(),
            target,
        },
        Request::Attack {
            ids: ids.clone(),
            target,
        },
        Request::ForceAttack { ids, target },
    ] {
        session.dispatch(request);
        let loss = losses(&mut session);
        assert!(loss[first] > 0 && loss[other] == 0, "{loss:?}");
    }
}

#[test]
fn a_defence_that_also_hits_the_ground_changes_to_the_ordered_aircraft() {
    let mut session = start("yes");
    let (first, other) = chosen(&mut session);
    assert!(session.can_attack(&[GUN], AIRSHIPS[other]));
    session.dispatch(Request::Attack {
        ids: vec![GUN],
        target: AIRSHIPS[other],
    });
    let loss = losses(&mut session);
    assert!(loss[other] > 0 && loss[first] <= 100, "{loss:?}");
}

/// A Soviet crew uses the second weapon of the house, and the first slot stays
/// empty.
#[test]
fn an_occupied_house_takes_an_attack_order_with_either_weapon() {
    for country in ["Americans", "Russians"] {
        let body = json!({
            "op": "start", "profileId": "ra2", "campaign": true,
            "width": 24, "height": 16, "blocked": [],
            "units": [
                {"id":1, "side":0, "kind":0, "x":9, "y":8, "hp":100},
                {"id":2, "side":1, "kind":1, "x":13, "y":8, "hp":900},
                {"id":3, "side":3, "kind":2, "x":10, "y":8, "hp":400}
            ],
            "types": {"1":"Trooper","2":"Target","3":"House"},
            "owners": {"1":"West","2":"Red"}, "foundations": {"3":[1,1]}, "sleeping": [2],
            "rules": {
                "Countries": [["0","Americans"],["1","Russians"]],
                "Americans": [["Side","GDI"]], "Russians": [["Side","Nod"]],
                "InfantryTypes": [["0","Trooper"]], "VehicleTypes": [["0","Target"]],
                "BuildingTypes": [["0","House"]],
                "Trooper": [["Strength","100"],["Speed","4"],["Occupier","yes"],["Primary","First"]],
                "Target": [["Strength","900"]],
                "House": [["Strength","400"],["CanBeOccupied","yes"],["MaxNumberOccupants","5"],
                          ["Primary","First"],["Secondary","Second"]],
                "First": [["Damage","10"],["Range","6"],["ROF","20"],["Projectile","Shot"],
                          ["Warhead","Round"]],
                "Second": [["Damage","10"],["Range","6"],["ROF","20"],["Projectile","Shot"],
                           ["Warhead","Round"]],
                "Shot": [["Inviso","yes"]],
                "Round": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
            },
            "scenario": {
                "Basic": [["Player","West"]],
                "Houses": [["0","West"],["1","Red"]],
                "West": [["Country",country],["PlayerControl","yes"]],
                "Red": [["Country","Russians"]]
            }
        });
        let mut session = BattleSession::new();
        let state = handle(&mut session, &body);
        assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
        let (ids, house) = (vec![1], 3);
        session.dispatch(Request::Garrison { ids, target: house });
        for _ in 0..120 {
            session.step(1, &[]);
        }
        let units = session.battle.as_ref().unwrap().units();
        assert_eq!(unit_by_sorted_id(units, house).unwrap().side, 0);
        assert!(session.can_attack(&[house], 2), "{country}");
        assert!(session.can_force_attack(&[house], 2), "{country}");
    }
}
