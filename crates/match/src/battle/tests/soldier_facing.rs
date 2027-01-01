//! A soldier looks where he walks, also when he has a target behind him.
use super::*;

const SOLDIER: u32 = 1;
const FOE: u32 = 3;

/// The foe stands north of the vehicle and has no weapon. Riders leave
/// through the rear.
fn start() -> BattleSession {
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 24, "height": 24, "blocked": [],
        "units": [
            {"id":1, "side":0, "kind":0, "x":10, "y":13, "hp":100},
            {"id":2, "side":0, "kind":1, "x":10, "y":12, "hp":300},
            {"id":3, "side":1, "kind":1, "x":10, "y":9, "hp":800}
        ],
        "types": {"1":"Rifle","2":"Track","3":"Dummy"},
        "sleeping": [3], "guarding": [1],
        "rules": {
            "General": [["NormalTargetingDelay","27"]],
            "Guard": [["Rate",".030"]],
            "InfantryTypes": [["0","Rifle"]],
            "VehicleTypes": [["0","Track"],["1","Dummy"]],
            "Rifle": [["Strength","100"],["Speed","4"],["Primary","Gun"],["Size","1"],
                      ["Locomotor","{4A582744-9839-11d1-B709-00A024DDAFD1}"]],
            "Track": [["Strength","300"],["Speed","6"],["Passengers","5"],["SizeLimit","2"],
                      ["Locomotor","{4A582741-9839-11d1-B709-00A024DDAFD1}"]],
            "Dummy": [["Strength","800"],["ThreatPosed","20"]],
            "Gun": [["Damage","10"],["Range","8"],["ROF","20"],["Projectile","Shot"],
                    ["Warhead","Round"]],
            "Shot": [["Inviso","yes"]],
            "Round": [["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        }
    });
    let mut session = BattleSession::new();
    let state = handle(&mut session, &body);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    session
}

fn order(session: &mut BattleSession, request: Request) {
    let state = session.dispatch(request);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
}

/// Steps through the next walk and checks the body on the way. The picture
/// follows the walk unless the body has a direction of its own.
fn walk(session: &mut BattleSession, mut from: Option<(i32, i32)>) {
    let soldier = |session: &BattleSession| {
        let units = session.battle.as_ref().unwrap().units();
        unit_by_sorted_id(units, SOLDIER).map(|unit| (unit.x, unit.y))
    };
    let health = |session: &BattleSession| {
        let units = session.battle.as_ref().unwrap().units();
        unit_by_sorted_id(units, FOE).unwrap().hp
    };
    let full = health(session);
    let mut held = Vec::new();
    for _ in 0..200 {
        session.step(1, &[]);
        from = from.or(soldier(session));
        let battle = session.battle.as_ref().unwrap();
        if battle.stride_ticks(SOLDIER) != 0 {
            held.push(battle.infantry_body_yaw32(SOLDIER));
        } else if !held.is_empty() {
            break;
        }
    }
    assert!(held.len() > 10, "{held:?}");
    let (from, to) = (from.unwrap(), soldier(session).unwrap());
    // South is 180 degrees, west is 90. The foe is in the north.
    let south = 180 * 32;
    let ahead = match ((to.0 - from.0).signum(), to.1 - from.1) {
        (0, 1..) => south,
        (-1, 1..) => south - 45 * 32,
        (1, 1..) => south + 45 * 32,
        step => panic!("the walk does not lead away from the foe: {step:?}"),
    };
    assert!(
        held.iter().flatten().all(|&yaw| yaw == ahead),
        "{ahead}: {held:?}"
    );
    // He has stopped. Now he turns to the foe and shoots.
    for _ in 0..3 {
        session.step(60, &[]);
    }
    let battle = session.battle.as_ref().unwrap();
    let yaw = battle.infantry_body_yaw32(SOLDIER).unwrap();
    assert!(!(45 * 32..=315 * 32).contains(&yaw), "{yaw}");
    assert!(health(session) < full);
}

#[test]
fn a_rider_walks_out_forwards_with_an_enemy_behind_him() {
    let mut session = start();
    let ids = vec![SOLDIER];
    order(&mut session, Request::Board { ids, target: 2 });
    for _ in 0..60 {
        session.step(1, &[]);
    }
    assert!(session.battle.as_ref().unwrap().is_carried(SOLDIER));
    order(&mut session, Request::Unload { id: 2 });
    walk(&mut session, None);
}

#[test]
fn an_attack_order_does_not_turn_a_walking_soldier() {
    let mut session = start();
    let ids = vec![SOLDIER];
    order(&mut session, Request::Move { ids, x: 10, y: 15 });
    session.step(5, &[]);
    let (ids, target) = (vec![SOLDIER], FOE);
    order(&mut session, Request::Attack { ids, target });
    walk(&mut session, Some((10, 13)));
}
