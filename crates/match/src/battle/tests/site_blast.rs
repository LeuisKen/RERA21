//! Map buildings use the same loss payload before and after capture.
use super::*;

fn skirmish(profile: &str, explodes: &str, spread: &str) -> BattleSession {
    let body = json!({
        "op": "start", "profileId": profile, "width": 16, "height": 8, "blocked": [],
        "units": [
            {"id":1, "side":3, "kind":2, "x":3, "y":2, "hp":800},
            {"id":2, "side":0, "kind":1, "x":5, "y":3, "hp":240},
            {"id":3, "side":1, "kind":1, "x":6, "y":3, "hp":240},
            {"id":4, "side":0, "kind":1, "x":7, "y":3, "hp":240},
            {"id":5, "side":1, "kind":1, "x":8, "y":3, "hp":240},
            {"id":6, "side":0, "kind":1, "x":11,"y":3, "hp":240},
            {"id":7, "side":0, "kind":0, "x":2, "y":2, "hp":100},
            {"id":8, "side":0, "kind":0, "x":2, "y":3, "hp":100}
        ],
        "types": {"1":"Rig","2":"Hull","3":"Hull","4":"Hull","5":"Hull",
                  "6":"Gun","7":"Engineer","8":"Scout"},
        "owners": {"1":"Neutral"}, "foundations": {"1":[2,2]},
        "rules": {
            "BuildingTypes": [["0","Rig"]],
            "InfantryTypes": [["0","Engineer"],["1","Scout"]],
            "VehicleTypes": [["0","Hull"],["1","Gun"]],
            "CombatDamage": [["C4Delay",".03"]],
            "Rig": [["Strength","1000"],["Insignificant","yes"],["Capturable","yes"],
                    ["NeedsEngineer","yes"],["Explodes",explodes],["DeathWeapon","Burst"]],
            "Hull": [["Strength","300"],["Armor","heavy"]],
            "Engineer": [["Strength","75"],["Engineer","yes"],["Speed","4"]],
            "Scout": [["Strength","100"],["C4","yes"],["Speed","4"]],
            "Gun": [["Strength","300"],["Primary","Shot"],["Turret","yes"]],
            "Shot": [["Damage","1200"],["Range","10"],["ROF","30"],["Projectile","Ray"],
                     ["Warhead","Direct"],["OmniFire","yes"]],
            "Ray": [["Inviso","yes"]],
            "Direct": [["Verses","100%"]],
            "Burst": [["Damage","600"],["Warhead","Heat"],["Projectile","Ray"]],
            "Heat": [["Verses","150%,100%,100%,90%,70%,50%,200%,90%,50%,100%,100%"],
                     ["CellSpread",spread],["PercentAtMax",".5"],["CausesDelayKill","yes"]]
        }
    });
    let mut session = BattleSession::new();
    let response = handle(&mut session, &body);
    assert!(
        matches!(response, BattleResponse::State { .. }),
        "{response:?}"
    );
    session
}

fn destroy(mut session: BattleSession, request: Request) -> [i32; 4] {
    let response = session.dispatch(request);
    assert!(
        matches!(response, BattleResponse::State { .. }),
        "{response:?}"
    );
    for _ in 0..90 {
        session.step(1, &[]);
        let units = session.battle.as_ref().unwrap().units();
        if unit_by_sorted_id(units, 1).is_none() {
            return [2, 3, 4, 5].map(|id| unit_by_sorted_id(units, id).unwrap().hp);
        }
    }
    panic!("the site survived");
}

#[test]
fn neutral_and_captured_sites_hit_both_sides_from_the_foundation_center() {
    for profile in ["ra2", "yuri"] {
        for capture in [false, true] {
            let mut session = skirmish(profile, "yes", "4");
            if capture {
                session.dispatch(Request::Capture { id: 7, target: 1 });
                session.step(8, &[]);
                let units = session.battle.as_ref().unwrap().units();
                assert_eq!(unit_by_sorted_id(units, 1).unwrap().side, SIDE_PLAYER);
            }
            let attack = Request::ForceAttack {
                ids: vec![6],
                target: 1,
            };
            assert_eq!(destroy(session, attack), [60, 96, 133, 300]);
        }
    }
}

#[test]
fn demolition_uses_the_effective_site_and_warhead_rules() {
    for profile in ["ra2", "yuri"] {
        for (armed, radius, hp) in [
            ("yes", "4", [60, 96, 133, 300]),
            ("no", "4", [300; 4]),
            ("yes", "1", [300; 4]),
        ] {
            let session = skirmish(profile, armed, radius);
            let c4 = Request::Demolish { id: 8, target: 1 };
            assert_eq!(destroy(session, c4), hp);
        }
    }
}
