//! Who gets out of a building that an explosive charge destroys.
use super::*;

const YARD: u32 = 1;
const TANK: u32 = 2;
const SAPPER: u32 = 3;

fn start() -> BattleSession {
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true, "width": 24, "height": 16, "blocked": [],
        "units": [
            {"id":1, "side":1, "kind":2, "x":6, "y":5, "hp":1000},
            {"id":2, "side":0, "kind":1, "x":14,"y":6, "hp":300},
            {"id":3, "side":0, "kind":0, "x":4, "y":6, "hp":100},
            {"id":4, "side":1, "kind":1, "x":22,"y":14,"hp":300}
        ],
        "types": {"1":"Yard","2":"Gun","3":"Scout","4":"Gun"},
        "foundations": {"1":[4,4]},
        "owners": {"1":"Red","2":"Blue","3":"Blue","4":"Red"},
        "scenario": {
            "Basic": [["Player","Blue"]],
            "Houses": [["0","Blue"],["1","Red"]],
            "Blue": [["Country","Americans"]],
            "Red": [["Country","Russians"]]
        },
        "rules": {
            "General": [["AlliedCrew","Crew"],["SovietCrew","Crew"],
                        ["AlliedSurvivorDivisor","100"],["SovietSurvivorDivisor","100"]],
            "Countries": [["0","Americans"],["1","Russians"]],
            "Americans": [["Side","GDI"]],
            "Russians": [["Side","Nod"]],
            "CombatDamage": [["C4Delay",".1"]],
            "BuildingTypes": [["0","Yard"]],
            "InfantryTypes": [["0","Scout"],["1","Crew"]],
            "VehicleTypes": [["0","Gun"]],
            "Yard": [["Strength","1000"],["Cost","2000"],["Crewed","yes"],["CanC4","yes"]],
            "Scout": [["Strength","100"],["C4","yes"],["Speed","4"]],
            "Crew": [["Strength","100"],["Speed","4"]],
            "Gun": [["Strength","300"],["Primary","Shot"],["Turret","yes"],["Speed","4"]],
            "Shot": [["Damage","1200"],["Range","10"],["ROF","30"],["Projectile","Ray"],
                     ["Warhead","Direct"]],
            "Ray": [["Inviso","yes"]],
            "Direct": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

fn standing(session: &BattleSession) -> bool {
    unit_by_sorted_id(session.battle.as_ref().unwrap().units(), YARD).is_some()
}

/// Was the building lost to the charge, and how many soldiers of the computer
/// stand there shortly afterwards?
fn loss(session: &mut BattleSession) -> (bool, usize) {
    for _ in 0..200 {
        session.step(1, &[]);
        if !standing(session) {
            let charge = !session.battle.as_ref().unwrap().demolitions().is_empty();
            session.step(2, &[]);
            let units = session.battle.as_ref().unwrap().units();
            let crew = units.iter().filter(|u| u.side == 1 && u.kind == 0);
            return (charge, crew.count());
        }
    }
    panic!("the building still stands")
}

fn attack(session: &mut BattleSession, id: u32) {
    let state = session.dispatch(Request::Attack {
        ids: vec![id],
        target: YARD,
    });
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
}

#[test]
fn a_charge_kills_the_crew_and_a_shell_does_not() {
    let mut session = start();
    attack(&mut session, SAPPER);
    assert_eq!(loss(&mut session), (true, 0));
    let mut session = start();
    attack(&mut session, TANK);
    let (charge, crew) = loss(&mut session);
    assert!(!charge && crew > 0, "{crew} soldiers");
}

#[test]
fn a_shell_before_the_end_of_the_fuse_still_lets_the_crew_out() {
    let mut session = start();
    attack(&mut session, SAPPER);
    for _ in 0..90 {
        if session.battle.as_ref().unwrap().charged(YARD) {
            break;
        }
        session.step(1, &[]);
    }
    assert!(session.battle.as_ref().unwrap().charged(YARD));
    attack(&mut session, TANK);
    let (charge, crew) = loss(&mut session);
    assert!(!charge && crew > 0, "{crew} soldiers");
}
