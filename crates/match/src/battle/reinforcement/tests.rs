use super::super::{BattleResponse, BattleSession};
use serde_json::{Value, json};

const SIZE: usize = 60;

/// One team of a plane that starts after a second, by the given trigger action. The
/// house of the team has the eastern map edge.
fn session(plane: &str, action: u8, from: (i32, i32), script: Value) -> BattleSession {
    let at = |(x, y): (i32, i32)| (y * 1000 + x).to_string();
    let wing = |speed: &str, rot: &str, more: &[(&str, &str)]| {
        let mut rows = vec![
            ("Strength", "400"),
            ("Locomotor", "Aircraft"),
            ("Speed", speed),
            ("ROT", rot),
        ];
        rows.extend(more);
        json!(rows)
    };
    let start = json!({
        "op": "start",
        "profileId": "ra2",
        "width": SIZE,
        "height": SIZE,
        "blocked": [],
        "faction": 0,
        "campaign": true,
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": 50, "y": 50, "hp": 100},
            {"id": 2, "side": 1, "kind": 0, "x": 12, "y": 50, "hp": 100}
        ],
        "types": {"1": "E1", "2": "E1"},
        "rules": {
            "General": [["FlightLevel", "1500"], ["Stray", "2.0"], ["PadAircraft", "FIGHTER"]],
            "InfantryTypes": [["0", "E1"]],
            "AircraftTypes": [["0", "CARGO"], ["1", "SCOUT"], ["2", "LANDER"], ["3", "FIGHTER"]],
            "E1": [["Strength", "100"], ["Speed", "4"]],
            "CARGO": wing("15", "2", &[("Landable", "no")]),
            "SCOUT": wing("15", "2", &[("Landable", "no"), ("FlyBy", "yes")]),
            "LANDER": wing("12", "3", &[("Landable", "yes")]),
            "FIGHTER": wing("14", "3", &[("Landable", "yes"), ("AirportBound", "yes")])
        },
        "scenario": {
            "Basic": [["Player", "West"]],
            "Houses": [["0", "West"], ["1", "Red"]],
            "West": [["Country", "Americans"], ["PlayerControl", "yes"]],
            "Red": [["Country", "Russians"], ["Edge", "East"]],
            "Waypoints": [["0", at(from)], ["1", at((36, 25))], ["2", at((4, 25))]],
            "TaskForces": [["0", "force"]],
            "force": [["0", format!("1,{plane}")]],
            "ScriptTypes": [["0", "route"]],
            "route": script,
            "TeamTypes": [["0", "wing"]],
            "wing": [
                ["House", "Red"],
                ["TaskForce", "force"],
                ["Script", "route"],
                ["Waypoint", "A"]
            ],
            "Tags": [["tag", "0,go,go"]],
            "Triggers": [["go", "Red,<none>,go,0,1,1,1,0"]],
            "Events": [["go", "1,13,0,1"]],
            "Actions": [["go", format!("1,{action},1,wing,0,0,0,0,A")]]
        }
    });
    let mut s = BattleSession::new();
    assert!(matches!(
        s.handle(&serde_json::to_vec(&start).unwrap()),
        BattleResponse::State { .. }
    ));
    let inside = |i: usize| (10..50).contains(&(i % SIZE)) && (10..52).contains(&(i / SIZE));
    assert!(s.set_playable((0..SIZE * SIZE).map(inside).collect()));
    s
}

fn step(s: &mut BattleSession) -> Option<(i32, i32, u32)> {
    s.handle(br#"{"op":"step","ticks":1}"#);
    let b = s.battle.as_ref().unwrap();
    let id = b.units().iter().find(|u| u.id > 2)?.id;
    let ([x, y, _], _) = b.surface_position(id)?;
    Some((x, y, b.air_height(id)))
}

fn arrival(s: &mut BattleSession) -> (i32, i32, u32) {
    (0..40).find_map(|_| step(s)).expect("the plane arrives")
}

#[test]
fn a_plane_that_arrives_outside_the_play_area_is_already_at_its_flight_level() {
    let stay = json!([["0", "5,900"]]);
    for plane in ["CARGO", "SCOUT", "LANDER", "FIGHTER"] {
        for (from, height) in [((4, 30), 1500), ((22, 30), 0)] {
            let mut s = session(plane, 80, from, stay.clone());
            let start = arrival(&mut s);
            assert_eq!(start, (from.0 * 256, from.1 * 256, height), "{plane}");
            // The team does not send it anywhere.
            for _ in 0..100 {
                assert_eq!(step(&mut s), Some(start), "{plane}");
            }
        }
    }
}

/// The edge of the house gives the heading, except at a waypoint of the
/// trigger inside the play area.
#[test]
fn a_plane_arrives_with_its_back_to_the_edge_of_its_house() {
    let go = json!([["0", "3,1"]]);
    for (action, from, west) in [
        (7, (4, 30), true),
        (80, (4, 30), true),
        (7, (22, 30), true),
        (80, (22, 30), false),
    ] {
        let mut s = session("CARGO", action, from, go.clone());
        let start = arrival(&mut s);
        let next = (0..8).map(|_| step(&mut s).unwrap()).last().unwrap();
        let (dx, dy) = (next.0 - start.0, next.1 - start.1);
        assert_eq!(dx < -10, west, "{action} {from:?} {dx} {dy}");
        assert_eq!(dy > 10, !west, "{action} {from:?} {dx} {dy}");
    }
}

#[test]
fn a_cargo_plane_crosses_the_map_in_the_air_and_leaves_it() {
    let mut s = session("CARGO", 80, (22, 30), json!([["0", "3,2"], ["1", "37,0"]]));
    arrival(&mut s);
    let mut last = None;
    let mut steps = 0;
    while let Some(at) = step(&mut s) {
        last = Some(at);
        steps += 1;
        assert!(steps < 400);
    }
    let (x, _, height) = last.unwrap();
    // It is gone with the first step across the border.
    assert!((9 * 256..11 * 256).contains(&x), "{x}");
    assert_eq!(height, 1500);
}

/// The distance to the waypoint includes the height. A plane at the usual
/// flight level is never close enough. One that lands takes the next line,
/// which deletes it, on its way down.
#[test]
fn only_a_plane_that_comes_down_takes_the_next_line() {
    let route = json!([["0", "3,1"], ["1", "37,0"]]);
    for plane in ["CARGO", "SCOUT", "LANDER"] {
        let mut s = session(plane, 80, (22, 30), route.clone());
        let mut last = arrival(&mut s);
        let end = (0..600).find(|_| match step(&mut s) {
            Some(at) => {
                last = at;
                false
            }
            None => true,
        });
        assert_eq!(end.is_some(), plane == "LANDER", "{plane}");
        assert_eq!(last.2 < 1024, plane == "LANDER", "{plane}");
        assert!(last.2 > 800, "{plane}");
    }
}

#[test]
fn a_fighter_of_a_team_without_an_airfield_falls_at_its_waypoint() {
    let mut s = session(
        "FIGHTER",
        80,
        (22, 30),
        json!([["0", "3,1"], ["1", "5,900"]]),
    );
    let mut last = arrival(&mut s);
    while let Some(at) = step(&mut s) {
        last = at;
    }
    let distance = (last.0 - 36 * 256).pow(2) + (last.1 - 25 * 256).pow(2);
    assert!(distance < 90 * 90);
    let wreck = s.battle.as_ref().unwrap().wreck_poses().next();
    assert!(wreck.is_some());
}

#[test]
fn reinforcement_delivery_respects_the_task_force_and_the_trigger_kind() {
    for (action, flag, value, second, count) in [
        (7, "Refinery", "yes", "1,FOOT", 0),
        (80, "Refinery", "yes", "1,FOOT", 0),
        (80, "Refinery", "no", "1,FOOT", 3),
        (80, "Weeder", "yes", "1,FOOT", 0),
        (107, "Refinery", "yes", "1,FOOT", 3),
        (80, "Refinery", "yes", "1,CAR", 3),
    ] {
        let start = json!({
            "op":"start", "profileId":"yuri", "campaign":true,
            "width":SIZE, "height":SIZE, "blocked":[], "faction":0,
            "units":[
                {"id":1,"side":0,"kind":2,"x":40,"y":40,"hp":100},
                {"id":2,"side":1,"kind":2,"x":20,"y":20,"hp":100}
            ],
            "types":{"1":"YARD","2":"YARD"},
            "owners":{"1":"West","2":"Red"},
            "rules":{
                "BuildingTypes":[["0","YARD"]],
                "YARD":[["Strength","100"],["Foundation","2x2"],[flag,value]],
                "InfantryTypes":[["0","FOOT"]],
                "FOOT":[["Strength","100"],["Speed","4"]],
                "VehicleTypes":[["0","CAR"]],
                "CAR":[["Strength","200"],["Speed","6"]]
            },
            "scenario":{
                "Basic":[["Player","West"]],
                "Houses":[["0","West"],["1","Red"]],
                "West":[["Country","Americans"],["PlayerControl","yes"]],
                "Red":[["Country","Russians"]],
                "Waypoints":[["0","20019"],["1","30030"]],
                "TaskForces":[["0","force"]],
                "force":[["0","2,FOOT"],["1",second]],
                "TeamTypes":[["0","squad"]],
                "squad":[["House","Red"],["TaskForce","force"],["Waypoint","A"]],
                "Tags":[["tag","0,go,go"]],
                "Triggers":[["go","Red,<none>,go,0,1,1,1,0"]],
                "Events":[["go","1,47,0,1"]],
                "Actions":[["go",format!("2,{action},1,squad,0,0,0,0,A,80,1,squad,0,0,0,0,B")]]
            }
        });
        let mut s = BattleSession::new();
        assert!(matches!(
            s.handle(&serde_json::to_vec(&start).unwrap()),
            BattleResponse::State { .. }
        ));
        for _ in 0..15 {
            assert!(matches!(
                s.handle(br#"{"op":"step","ticks":1}"#),
                BattleResponse::State { .. }
            ));
        }
        let units = s.battle.as_ref().unwrap().units();
        assert_eq!(
            units.len(),
            2 + count + 3,
            "{action} {flag}={value} {second}"
        );
        assert_eq!(
            units
                .iter()
                .filter(|u| (u.x - 30).abs() <= 2 && (u.y - 30).abs() <= 2)
                .count(),
            3
        );
    }
}
