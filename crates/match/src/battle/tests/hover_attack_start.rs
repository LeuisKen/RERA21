//! Flying infantry with an attack order lifts off and leaves together.
use super::*;

const GROUP: u32 = 12;
const PREY: u32 = 20;
const GOAL: (i32, i32) = (33, 13);

/// Twelve guards on the ground. Some of them turn in place while they idle.
fn start() -> BattleSession {
    let mut units: Vec<_> = (0..GROUP)
        .map(|i| json!({"id":i + 1, "side":0, "kind":0, "x":10 + i % 4, "y":20 + i / 4, "hp":125}))
        .collect();
    units.push(json!({"id":PREY, "side":1, "kind":1, "x":GOAL.0, "y":GOAL.1, "hp":9000}));
    let mut types: serde_json::Map<_, _> = (1..=GROUP)
        .map(|id| (id.to_string(), json!("Flyer")))
        .collect();
    types.insert(PREY.to_string(), json!("Truck"));
    let guards: Vec<u32> = (1..=GROUP).collect();
    let body = json!({
        "op": "start", "profileId": "ra2", "campaign": true,
        "width": 50, "height": 40, "blocked": [],
        "units": units, "types": types, "guarding": guards,
        "rules": {
            "General": [["NormalTargetingDelay","27"],["GuardAreaTargetingDelay","36"]],
            "Guard": [["Rate",".030"]],
            "InfantryTypes": [["0","Flyer"]],
            "VehicleTypes": [["0","Truck"]],
            "Flyer": [["Strength","125"],["Speed","9"],["Sight","8"],["Primary","Gun"],
                      ["Locomotor","Jumpjet"],["MovementZone","Fly"],["SpeedType","Hover"],
                      ["BalloonHover","yes"],["HoverAttack","yes"],["ConsideredAircraft","yes"],
                      ["JumpjetHeight","500"],["JumpjetSpeed","30"],["JumpjetClimb","20"],
                      ["JumpjetCrash","15"],["JumpjetTurnRate","4"],["JumpjetAccel","10"]],
            "Truck": [["Strength","9000"]],
            "Gun": [["Damage","1"],["Range","5"],["ROF","20"],["Projectile","Shot"],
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

/// The first step in the air and the first step in another cell, for each.
fn departures(request: Request) -> Vec<(usize, usize)> {
    let mut session = start();
    for _ in 0..30 {
        session.step(1, &[]);
    }
    let cell = |session: &BattleSession, id| {
        let units = session.battle.as_ref().unwrap().units();
        unit_by_sorted_id(units, id).map(|unit| (unit.x, unit.y))
    };
    let homes: Vec<_> = (1..=GROUP).map(|id| cell(&session, id)).collect();
    let state = session.dispatch(request);
    assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
    let mut out = vec![(0, 0); homes.len()];
    for step in 1..=200 {
        session.step(1, &[]);
        for (id, (&home, (climb, leave))) in (1..).zip(homes.iter().zip(&mut out)) {
            if *climb == 0 && session.battle.as_ref().unwrap().air_height(id) > 0 {
                *climb = step;
            }
            if *leave == 0 && cell(&session, id) != home {
                *leave = step;
            }
        }
    }
    out
}

#[test]
fn a_group_leaves_together_for_every_kind_of_attack() {
    let ids: Vec<u32> = (1..=GROUP).collect();
    let (x, y) = GOAL;
    for request in [
        Request::Move {
            ids: ids.clone(),
            x,
            y,
        },
        Request::GroupTarget {
            ids: ids.clone(),
            target: PREY,
        },
        Request::ForceAttack {
            ids: ids.clone(),
            target: PREY,
        },
        Request::AttackGround { ids, x, y },
    ] {
        let name = format!("{request:?}");
        let steps = departures(request);
        assert!(steps.iter().all(|s| s.0 == 2), "{name}: {steps:?}");
        assert!(
            steps.iter().all(|s| (22..=23).contains(&s.1)),
            "{name}: {steps:?}"
        );
    }
}
