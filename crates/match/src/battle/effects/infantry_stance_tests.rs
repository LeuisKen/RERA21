use super::super::{BattleResponse, BattleSession, InfantryStance};
use serde_json::json;

fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
    session.handle(&serde_json::to_vec(value).unwrap())
}

fn assert_state(resp: &BattleResponse) {
    assert!(
        matches!(resp, BattleResponse::State { .. }),
        "expected start state, got {resp:?}"
    );
}

fn deployed_ids(state: &BattleResponse) -> Vec<u32> {
    match state {
        BattleResponse::State {
            deployed: Some(ids),
            ..
        } => ids.to_vec(),
        BattleResponse::State { deployed: None, .. } => Vec::new(),
        other => panic!("expected state, got {other:?}"),
    }
}

/// Two brace GIs + vehicle filler + fogged enemy infantry + own yard.
fn brace_start(shroud: bool) -> serde_json::Value {
    json!({
        "op": "start",
        "profileId": "ra2",
        "width": 14,
        "height": 12,
        "blocked": [],
        "faction": 0,
        "campaign": shroud,
        "shroud": shroud,
        "infantryDeployTiming": {"GI": {"deploy": 0, "undeploy": 2, "fire": 6}},
        "rules": {
            "InfantryTypes": [["0", "GI"]],
            "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "GACNST"]],
            "GI": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Armor", "none"],
                ["Primary", "M60"],
                ["Secondary", "Para"],
                ["Deployer", "yes"],
                ["DeployFire", "yes"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["Armor", "heavy"],
                ["Primary", "105mm"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Cost", "5000"],
                ["Power", "0"],
                ["Sight", "8"],
                ["Armor", "concrete"],
                ["Factory", "BuildingType"],
                ["ConstructionYard", "yes"],
                ["Owner", "British,French,Germans,Americans,Alliance"],
                ["TechLevel", "-1"]
            ],
            "M60": [
                ["Damage", "15"],
                ["Range", "4"],
                ["ROF", "20"],
                ["Warhead", "SA"]
            ],
            "Para": [
                ["Damage", "20"],
                ["Range", "5"],
                ["ROF", "40"],
                ["Warhead", "SA"]
            ],
            "105mm": [
                ["Damage", "40"],
                ["Range", "4"],
                ["ROF", "40"],
                ["Warhead", "AP"]
            ],
            "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
            "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
        },
        "types": {
            "1": "GI",
            "2": "GI",
            "3": "HTK",
            "4": "GI",
            "9": "GACNST"
        },
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "sight": 5},
            {"id": 2, "side": 0, "kind": 0, "x": 3, "y": 2, "hp": 100, "sight": 5},
            {"id": 3, "side": 0, "kind": 1, "x": 4, "y": 4, "hp": 240, "sight": 6},
            {"id": 4, "side": 1, "kind": 0, "x": 12, "y": 10, "hp": 100},
            {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1}
        ]
    })
}

#[test]
fn infantry_stance_deploy_selected_batch_retract_move_timing_and_gates() {
    let mut session = BattleSession::new();
    assert_state(&handle(&mut session, &brace_start(false)));

    // No battle / missing / non-infantry / never-swapped → None.
    assert_eq!(BattleSession::new().infantry_stance(1), None);
    assert_eq!(session.infantry_stance(99), None);
    assert_eq!(session.infantry_stance(3), None, "vehicle never has stance");
    assert_eq!(session.infantry_stance(1), None, "configure starts empty");
    assert_eq!(session.infantry_stance(2), None);

    // Multi-infantry DeploySelected expands both; snapshot ids match display.
    let expanded = handle(
        &mut session,
        &json!({"op": "deploySelected", "ids": [1, 3, 99, 2, 1]}),
    );
    assert_state(&expanded);
    let braced = deployed_ids(&expanded);
    assert!(braced.contains(&1), "{braced:?}");
    assert!(braced.contains(&2), "{braced:?}");
    assert!(
        !braced.contains(&3),
        "non-infantry must not appear in deployed: {braced:?}"
    );
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );
    assert_eq!(
        session.infantry_stance(2),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );
    assert_eq!(session.infantry_stance(3), None);

    // Idle step ages both stances together.
    assert_state(&handle(&mut session, &json!({"op": "step", "ticks": 2})));
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 2
        })
    );
    assert_eq!(
        session.infantry_stance(2),
        Some(InfantryStance {
            deployed: true,
            elapsed: 2
        })
    );
    assert_eq!(
        deployed_ids(&handle(&mut session, &json!({"op": "state"}))),
        braced,
        "deployed_snapshot stays synced while idle"
    );

    // Pack both via DeploySelected; undeploy transition must still be readable.
    let packed = handle(
        &mut session,
        &json!({"op": "deploySelected", "ids": [2, 1]}),
    );
    assert_state(&packed);
    assert!(deployed_ids(&packed).is_empty(), "both retracted");
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        }),
        "undeploy transition must reach display"
    );
    assert_eq!(
        session.infantry_stance(2),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        })
    );

    // Re-expand one, then move auto-undeploys with age reset.
    assert_state(&handle(
        &mut session,
        &json!({"op": "deploySelected", "ids": [1]}),
    ));
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );
    assert_state(&handle(&mut session, &json!({"op": "step", "ticks": 3})));
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 3
        })
    );
    let moved = handle(
        &mut session,
        &json!({"op": "move", "ids": [1], "x": 6, "y": 2}),
    );
    assert_state(&moved);
    assert!(!deployed_ids(&moved).contains(&1));
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 0
        }),
        "move leave is a successful swap for Undeploy anim"
    );

    // Illegal-only batch rejects without clearing existing stance age.
    assert_state(&handle(&mut session, &json!({"op": "step", "ticks": 1})));
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 1
        })
    );
    let before = handle(&mut session, &json!({"op": "state"}));
    assert_eq!(
        handle(
            &mut session,
            &json!({"op": "deploySelected", "ids": [99, 3, 4]})
        ),
        BattleResponse::error("invalid_request")
    );
    assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: false,
            elapsed: 1
        })
    );

    // Fresh start resets stance reads.
    assert_state(&handle(&mut session, &brace_start(false)));
    assert_eq!(session.infantry_stance(1), None);
    assert_eq!(session.infantry_stance(2), None);
    assert!(deployed_ids(&handle(&mut session, &json!({"op": "state"}))).is_empty());
}

#[test]
fn infantry_stance_withholds_fogged_enemy_and_dead() {
    let mut session = BattleSession::new();
    assert_state(&handle(&mut session, &brace_start(true)));

    // Own GI expands under shroud; fogged far enemy never swapped → None.
    assert_state(&handle(
        &mut session,
        &json!({"op": "deploySelected", "ids": [1]}),
    ));
    assert_eq!(
        session.infantry_stance(1),
        Some(InfantryStance {
            deployed: true,
            elapsed: 0
        })
    );
    assert_eq!(session.infantry_stance(4), None, "enemy never swapped");

    // Force a swap on the fogged GI via temporary player ownership, then
    // return it to the enemy seat — sim keeps stance; session must not leak.
    {
        let battle = session.battle.as_mut().unwrap();
        assert_eq!(battle.scenario_transfer(&[4], 0), vec![4]);
        assert!(battle.toggle_stance(4));
        assert_eq!(
            battle.infantry_stance(4),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
        assert_eq!(battle.scenario_transfer(&[4], 1), vec![4]);
        assert_eq!(
            battle.infantry_stance(4),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            })
        );
    }
    assert_eq!(
        session.infantry_stance(4),
        None,
        "fogged stance must not leak"
    );
    assert!(!deployed_ids(&handle(&mut session, &json!({"op": "state"}))).contains(&4));

    // Destroy braced GI → session gate hides stance.
    {
        let battle = session.battle.as_mut().unwrap();
        battle.scenario_destroy(&[1]);
    }
    assert_eq!(
        session.infantry_stance(1),
        None,
        "destroyed id is not living"
    );
    assert!(!deployed_ids(&handle(&mut session, &json!({"op": "state"}))).contains(&1));
}
