//! Who steps onto a closed gate.
use super::*;

const GATE: u32 = 1;
const SAPPER: u32 = 2;
const ENGINEER: u32 = 3;
const PASSER: u32 = 4;
/// The gate closes the only gap of a wall of rocks.
const ROW: i32 = 5;
const WALK: &str = "{4A582744-9839-11d1-B709-00A024DDAFD1}";

fn start(owner: u8, hp: i32) -> BattleSession {
    let rocks = (0..16).filter(|x| !(6..9).contains(x));
    let blocked: Vec<i32> = rocks.map(|x| ROW * 16 + x).collect();
    let house = ["Blue", "Red"][owner as usize];
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true, "width": 16, "height": 12,
        "blocked": blocked,
        "units": [
            {"id":1, "side":owner, "kind":2, "x":6, "y":ROW, "hp":hp},
            {"id":2, "side":0, "kind":0, "x":7, "y":8, "hp":100},
            {"id":3, "side":0, "kind":0, "x":9, "y":8, "hp":100},
            {"id":4, "side":0, "kind":0, "x":5, "y":8, "hp":100},
            {"id":5, "side":1, "kind":0, "x":14,"y":1, "hp":100}
        ],
        "types": {"1":"Barrier","2":"Scout","3":"Fixer","4":"Recruit","5":"Recruit"},
        "foundations": {"1":[3,1]},
        "owners": {"1":house,"2":"Blue","3":"Blue","4":"Blue","5":"Red"},
        "scenario": {
            "Basic": [["Player","Blue"]],
            "Houses": [["0","Blue"],["1","Red"]],
            "Blue": [["Country","Americans"]],
            "Red": [["Country","Russians"]]
        },
        "rules": {
            "Countries": [["0","Americans"],["1","Russians"]],
            "Americans": [["Side","GDI"]],
            "Russians": [["Side","Nod"]],
            "CombatDamage": [["C4Delay",".1"]],
            "BuildingTypes": [["0","Barrier"]],
            "InfantryTypes": [["0","Scout"],["1","Fixer"],["2","Recruit"]],
            "Barrier": [["Strength","100"],["Cost","250"],["CanC4","yes"],["Repairable","yes"],
                        ["Gate","yes"],["DeployTime",".044"],["GateCloseDelay",".2"]],
            "Scout": [["Strength","100"],["C4","yes"],["Speed","4"],["Locomotor",WALK]],
            "Fixer": [["Strength","100"],["Engineer","yes"],["Speed","4"],["Locomotor",WALK]],
            "Recruit": [["Strength","100"],["Speed","4"],["Locomotor",WALK]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

fn place(session: &BattleSession, id: u32) -> Option<(i32, i32)> {
    unit_by_sorted_id(session.battle.as_ref().unwrap().units(), id).map(|u| (u.x, u.y))
}

/// Steps until `done`. Did the gate stay closed on the way?
fn closed_until(session: &mut BattleSession, done: impl Fn(&BattleSession) -> bool) -> bool {
    let mut closed = true;
    for _ in 0..240 {
        if done(session) {
            return closed;
        }
        closed &= session.gate_position(GATE).is_some_and(|(at, _)| at == 0);
        session.step(1, &[]);
    }
    panic!("the soldier is at {:?}", place(session, SAPPER))
}

fn order(session: &mut BattleSession, request: Request) {
    let state = session.dispatch(request);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
}

#[test]
fn a_charge_goes_onto_a_closed_enemy_gate() {
    let mut session = start(1, 100);
    let attack = Request::Attack {
        ids: vec![SAPPER],
        target: GATE,
    };
    order(&mut session, attack);
    let on_gate = |s: &BattleSession| place(s, SAPPER).unwrap().1 == ROW;
    assert!(closed_until(&mut session, on_gate));
    for _ in 0..200 {
        session.step(1, &[]);
    }
    assert_eq!(place(&session, GATE), None);
    assert!(place(&session, SAPPER).is_some());
}

#[test]
fn an_engineer_repairs_a_closed_gate_of_his_own_side() {
    let mut session = start(0, 40);
    let repair = Request::EngineerRepair {
        id: ENGINEER,
        target: GATE,
    };
    order(&mut session, repair);
    assert!(closed_until(&mut session, |s| place(s, ENGINEER).is_none()));
    let units = session.battle.as_ref().unwrap().units();
    assert_eq!(unit_by_sorted_id(units, GATE).unwrap().hp, 100);
}

#[test]
fn a_closed_gate_still_stops_an_enemy_and_opens_for_its_owner() {
    for (owner, passes) in [(0, true), (1, false)] {
        let mut session = start(owner, 100);
        let walk = Request::Move {
            ids: vec![PASSER],
            x: 7,
            y: 2,
        };
        order(&mut session, walk);
        for _ in 0..400 {
            session.step(1, &[]);
        }
        let (_, y) = place(&session, PASSER).unwrap();
        assert_eq!(y < ROW, passes, "row {y}");
    }
}
