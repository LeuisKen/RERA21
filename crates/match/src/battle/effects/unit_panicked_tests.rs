use super::super::BattleSession;
use serde_json::json;

fn handle(session: &mut BattleSession, value: &serde_json::Value) {
    let resp = session.handle(&serde_json::to_vec(value).unwrap());
    assert!(
        matches!(resp, super::super::BattleResponse::State { .. }),
        "expected start state, got {resp:?}"
    );
}

#[test]
fn unit_panicked_gates_alive_visible_and_forwards() {
    let mut session = BattleSession::new();
    let body = json!({
        "op": "start",
        "profileId": "ra2",
        "width": 8,
        "height": 6,
        "blocked": [],
        "campaign": true,
        "shroud": true,
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100, "sight": 3},
            {"id": 2, "side": 0, "kind": 1, "x": 2, "y": 1, "hp": 240, "sight": 3},
            {"id": 3, "side": 1, "kind": 0, "x": 7, "y": 5, "hp": 100},
            {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1}
        ]
    });
    handle(&mut session, &body);

    // No battle / missing id → false (never fabricated).
    assert!(!BattleSession::new().unit_panicked(1));
    assert!(!session.unit_panicked(99));

    {
        let battle = session.battle.as_mut().unwrap();
        assert!(battle.set_script_panic(0, 1, true));
        // Vehicles reject script panic in sim; session must still report false.
        assert!(!battle.set_script_panic(0, 2, true));
        assert!(battle.set_script_panic(1, 3, true));
    }

    assert!(session.unit_panicked(1), "visible own infantry panic");
    assert!(!session.unit_panicked(2), "non-infantry never panicked");
    // Fogged enemy: sim holds the flag; session withholds.
    assert!(session.battle.as_ref().unwrap().unit_panicked(3));
    assert!(!session.unit_panicked(3), "fogged panic must not leak");

    // Destroyed / missing ids never report panic through the session gate.
    {
        let battle = session.battle.as_mut().unwrap();
        battle.scenario_destroy(&[1]);
    }
    assert!(!session.unit_panicked(1), "destroyed id is not living");
}

#[test]
fn unit_panicked_false_when_cleared_or_no_shroud_all_visible() {
    let mut session = BattleSession::new();
    let body = json!({
        "op": "start",
        "profileId": "ra2",
        "width": 8,
        "height": 6,
        "blocked": [],
        "campaign": true,
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100},
            {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]
    });
    handle(&mut session, &body);
    {
        let battle = session.battle.as_mut().unwrap();
        assert!(battle.set_script_panic(0, 1, true));
        assert!(battle.set_script_panic(1, 2, true));
    }
    // Shroud off → every living unit is visible to the reader.
    assert!(session.unit_panicked(1));
    assert!(session.unit_panicked(2));
    {
        let battle = session.battle.as_mut().unwrap();
        assert!(battle.set_script_panic(0, 1, false));
    }
    assert!(!session.unit_panicked(1), "Unpanic clears the session read");
    assert!(session.unit_panicked(2));
}
