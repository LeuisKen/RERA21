//! A turret with `TurretSpins` turns all the time, whatever the vehicle does.
use super::*;

const SAUCER: u32 = 1;
const HALL: u32 = 2;
const TURN: u16 = 11_520;

fn start(spins: &str) -> BattleSession {
    let body = json!({
        "op": "start", "profileId": "yuri", "campaign": true,
        "width": 40, "height": 24, "blocked": [],
        "units": [
            {"id":1, "side":0, "kind":1, "x":6, "y":6, "hp":400},
            {"id":2, "side":1, "kind":2, "x":14,"y":6, "hp":1000},
            {"id":3, "side":1, "kind":1, "x":20,"y":18,"hp":300}
        ],
        "types": {"1":"Saucer","2":"Hall","3":"Flak"},
        "foundations": {"2":[2,2]},
        "rules": {
            "BuildingTypes": [["0","Hall"]],
            "VehicleTypes": [["0","Saucer"],["1","Flak"]],
            "Hall": [["Strength","1000"]],
            "Saucer": [["Strength","400"],["Speed","15"],["ROT","100"],["Turret","yes"],
                       ["TurretSpins",spins],["Primary","Ray"],["Crashable","yes"],
                       ["Locomotor","Jumpjet"],["MovementZone","Fly"],["BalloonHover","yes"],
                       ["HoverAttack","yes"],["JumpjetHeight","750"],["JumpjetSpeed","16"],
                       ["JumpjetClimb","8"],["JumpjetCrash","15"],["JumpjetTurnRate","100"]],
            "Flak": [["Strength","300"],["Primary","Burst"],["Turret","yes"]],
            "Ray": [["Damage","10"],["Range","4"],["ROF","20"],["Projectile","Shot"],
                    ["Warhead","Round"],["OmniFire","yes"]],
            "Burst": [["Damage","5000"],["Range","6"],["ROF","20"],["Projectile","Shell"],
                      ["Warhead","Round"]],
            "Shot": [["Inviso","yes"]],
            "Shell": [["Inviso","yes"],["AA","yes"]],
            "Round": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

/// The turret of the Saucer, also while the wreck falls.
fn yaw(session: &BattleSession) -> Option<u16> {
    let battle = session.battle.as_ref().unwrap();
    let wreck = battle.wreck_poses().find(|w| w.id == SAUCER);
    battle
        .turret_yaw32(SAUCER)
        .or_else(|| wreck.and_then(|w| w.turret))
}

/// The clockwise turn of each step, in units of 1/32 degree.
fn turns(session: &mut BattleSession, steps: usize) -> Vec<u16> {
    let mut last = yaw(session).unwrap();
    let mut out = Vec::new();
    for _ in 0..steps {
        session.step(1, &[]);
        let Some(now) = yaw(session) else { break };
        out.push((last + TURN - now) % TURN);
        last = now;
    }
    out
}

fn health(session: &BattleSession, id: u32) -> i32 {
    let units = session.battle.as_ref().unwrap().units();
    unit_by_sorted_id(units, id).map_or(0, |unit| unit.hp)
}

fn order(session: &mut BattleSession, request: Request) {
    let state = session.dispatch(request);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
}

#[test]
fn a_spinning_turret_turns_by_the_same_angle_in_every_step() {
    const STEP: u16 = TURN / 32;
    let mut session = start("yes");
    assert_eq!(turns(&mut session, 40), [STEP; 40], "idle on the ground");
    let ids = vec![SAUCER];
    order(&mut session, Request::Move { ids, x: 6, y: 18 });
    assert_eq!(turns(&mut session, 150), [STEP; 150], "in flight");
    let full = health(&session, HALL);
    let (ids, target) = (vec![SAUCER], HALL);
    order(&mut session, Request::Attack { ids, target });
    assert_eq!(turns(&mut session, 200), [STEP; 200], "with a target");
    assert!(health(&session, HALL) < full, "the gun must still fire");
    let ids = vec![SAUCER];
    order(&mut session, Request::Move { ids, x: 18, y: 18 });
    let fall = turns(&mut session, 400);
    assert!(fall.len() < 400);
    assert!(fall.iter().all(|&turn| turn == STEP), "{fall:?}");
    assert_eq!(health(&session, SAUCER), 0);
}

#[test]
fn a_turret_without_the_key_aims() {
    let mut session = start("no");
    assert_eq!(turns(&mut session, 40), [0; 40]);
}
