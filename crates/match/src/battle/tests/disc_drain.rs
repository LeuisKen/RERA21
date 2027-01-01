//! A Floating Disc drains a building from above its middle until it leaves.
use super::*;

const SAUCER: u32 = 1;
const SECOND: u32 = 2;
const PLANT: u32 = 3;
const MILL: u32 = 4;
const SITE: (i32, i32) = (20, 10);

fn start() -> BattleSession {
    let body = json!({
        "op": "start", "profileId": "yuri", "campaign": true,
        "width": 40, "height": 24, "blocked": [],
        "units": [
            {"id":1, "side":0, "kind":1, "x":11, "y":6, "hp":400},
            {"id":2, "side":0, "kind":1, "x":30, "y":16, "hp":400},
            {"id":3, "side":1, "kind":2, "x":4, "y":16, "hp":1000},
            {"id":4, "side":1, "kind":2, "x":SITE.0, "y":SITE.1, "hp":1000}
        ],
        "types": {"1":"Saucer","2":"Saucer","3":"Plant","4":"Mill"},
        "foundations": {"3":[2,2],"4":[4,3]},
        "rules": {
            "CombatDamage": [["DrainMoneyFrameDelay","30"],["DrainMoneyAmount","20"]],
            "BuildingTypes": [["0","Plant"],["1","Mill"]],
            "VehicleTypes": [["0","Saucer"]],
            "Plant": [["Strength","1000"],["Power","200"],["Drainable","yes"]],
            "Mill": [["Strength","1000"],["Refinery","yes"],["Drainable","yes"]],
            "Saucer": [["Strength","400"],["Speed","15"],["ROT","100"],["Sight","9"],
                       ["Primary","Heat"],["Secondary","Siphon"],
                       ["Locomotor","Jumpjet"],["MovementZone","Fly"],["BalloonHover","yes"],
                       ["HoverAttack","yes"],["JumpjetHeight","750"],["JumpjetSpeed","16"],
                       ["JumpjetClimb","8"],["JumpjetCrash","15"],["JumpjetTurnRate","100"]],
            "Heat": [["Damage","10"],["Range","4"],["ROF","20"],["Projectile","Shot"],
                     ["Warhead","Round"],["OmniFire","yes"]],
            "Siphon": [["Damage","1"],["Range","1.5"],["ROF","50"],["Projectile","Shot"],
                       ["Warhead","Round"],["CellRangefinding","yes"],["OmniFire","yes"],
                       ["FireOnce","yes"],["DrainWeapon","yes"],["FireWhileMoving","no"]],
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

fn attack(session: &mut BattleSession, id: u32, target: u32) {
    let ids = vec![id];
    order(session, Request::Attack { ids, target });
}

fn rays(session: &BattleSession) -> Vec<(u32, u32)> {
    session.visible_drains().collect()
}

fn money(session: &BattleSession) -> u32 {
    session.battle.as_ref().unwrap().credits()
}

fn place(session: &BattleSession, id: u32) -> (i32, i32) {
    let units = session.battle.as_ref().unwrap().units();
    unit_by_sorted_id(units, id)
        .map(|unit| (unit.x, unit.y))
        .unwrap()
}

fn run(session: &mut BattleSession, steps: usize) {
    for _ in 0..steps {
        session.step(1, &[]);
    }
}

/// Steps until the first ray appears.
fn until_ray(session: &mut BattleSession) {
    for _ in 0..600 {
        session.step(1, &[]);
        if !rays(session).is_empty() {
            return;
        }
    }
    panic!("no ray, the Disc is at {:?}", place(session, SAUCER))
}

#[test]
fn a_ray_of_the_player_stays_and_pays_every_thirty_steps() {
    let mut session = start();
    attack(&mut session, SAUCER, MILL);
    until_ray(&mut session);
    let before = money(&session);
    for step in 1..=300 {
        session.step(1, &[]);
        assert_eq!(rays(&session), [(SAUCER, MILL)], "step {step}");
        // The middle of a building of 4 by 3 cells.
        assert_eq!(place(&session, SAUCER), (SITE.0 + 2, SITE.1 + 1));
    }
    assert_eq!(money(&session) - before, 200);
}

#[test]
fn a_ray_ends_when_the_disc_leaves_or_stops() {
    let away = Request::Move {
        ids: vec![SAUCER],
        x: 30,
        y: 6,
    };
    let stop = Request::Stop { ids: vec![SAUCER] };
    for request in [away, stop] {
        let mut session = start();
        attack(&mut session, SAUCER, MILL);
        until_ray(&mut session);
        run(&mut session, 40);
        order(&mut session, request);
        run(&mut session, 90);
        assert_eq!(rays(&session), []);
        let before = money(&session);
        run(&mut session, 90);
        assert_eq!(money(&session), before);
    }
}

#[test]
fn a_second_disc_gets_nothing_from_the_same_building() {
    let mut session = start();
    attack(&mut session, SAUCER, MILL);
    attack(&mut session, SECOND, MILL);
    until_ray(&mut session);
    let first = rays(&session);
    for _ in 0..300 {
        session.step(1, &[]);
        assert_eq!(rays(&session), first);
    }
}

#[test]
fn a_drained_power_plant_cuts_the_power_of_its_owner() {
    let mut session = start();
    let cut = |s: &BattleSession| s.battle.as_ref().unwrap().grid_drained(1);
    attack(&mut session, SAUCER, PLANT);
    assert!(!cut(&session));
    until_ray(&mut session);
    for _ in 0..200 {
        session.step(1, &[]);
        assert!(cut(&session));
    }
}
