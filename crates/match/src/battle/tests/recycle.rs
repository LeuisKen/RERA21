//! Recycled response storage must be indistinguishable from fresh storage.
use super::*;

/// Yard and infantry in one corner, a hostile tank far outside their sight.
/// Unit 4 has no type, so its slot must not inherit a retired type id.
fn fixture(shroud: bool) -> serde_json::Value {
    let mut rules = rules_sections();
    rules["BuildingTypes"] = json!([["0", "GACNST"], ["1", "GAPOWR"]]);
    rules["GACNST"] = json!([
        ["Strength", "1000"],
        ["Cost", "5000"],
        ["Power", "0"],
        ["Factory", "BuildingType"],
        ["Owner", "British,French,Germans,Americans,Alliance"],
        ["TechLevel", "-1"],
        ["Sight", "4"]
    ]);
    rules["GAPOWR"] = json!([
        ["Strength", "750"],
        ["Cost", "800"],
        ["Power", "200"],
        ["Prerequisite", "GACNST"],
        ["Owner", "British,French,Germans,Americans,Alliance"],
        ["TechLevel", "1"],
        ["Sight", "4"],
        ["BuildCat", "Power"]
    ]);
    json!({
        "op": "start",
        "profileId": "ra2",
        "width": 24,
        "height": 12,
        "blocked": [],
        "shroud": shroud,
        "rules": rules,
        "types": {"1": "GACNST", "2": "HTK", "3": "E1"},
        "units": [
            {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
            {"id": 2, "side": 1, "kind": 1, "x": 20, "y": 9, "hp": 240},
            {"id": 3, "side": 0, "kind": 0, "x": 6, "y": 6, "hp": 100},
            {"id": 4, "side": 0, "kind": 1, "x": 8, "y": 9, "hp": 240}
        ]
    })
}

fn units(response: &BattleResponse) -> &[UnitDto] {
    let BattleResponse::State { units, .. } = response else {
        panic!("expected state, got {response:?}");
    };
    units
}

fn open(body: &serde_json::Value) -> (BattleSession, BattleResponse) {
    let mut session = BattleSession::new();
    let started = handle(&mut session, body);
    assert!(
        matches!(started, BattleResponse::State { .. }),
        "{started:?}"
    );
    (session, started)
}

/// The recycling host keeps one visible generation, like the desktop client.
/// The other session receives the same requests and never returns storage.
struct Pair {
    live: BattleSession,
    fresh: BattleSession,
    shown: BattleResponse,
    expected: BattleResponse,
}

impl Pair {
    fn open(body: &serde_json::Value) -> Self {
        let (live, shown) = open(body);
        let (fresh, expected) = open(body);
        assert_eq!(shown, expected);
        Self {
            live,
            fresh,
            shown,
            expected,
        }
    }

    fn spare(&self) -> Option<*const UnitDto> {
        self.live
            .retired
            .as_ref()
            .map(|buffers| buffers.units.as_ptr())
    }

    fn check_stamps(&self) {
        assert!(self.live.sync_stamp().is_some());
        assert_eq!(self.live.sync_stamp(), self.fresh.sync_stamp());
        assert_eq!(self.live.save_stamp(), self.fresh.save_stamp());
    }

    /// Returns the error code, if any. Errors leave the visible state in place.
    fn send(&mut self, value: &serde_json::Value) -> Option<&'static str> {
        let spare = self.spare();
        let got = handle(&mut self.live, value);
        let want = handle(&mut self.fresh, value);
        assert_eq!(got, want, "{value}");
        // The previous generation is still on screen while the next one is built.
        assert_eq!(self.shown, self.expected, "previous state after {value}");
        self.check_stamps();
        if let BattleResponse::Error { error } = want {
            assert_eq!(self.spare(), spare, "error consumed storage: {value}");
            self.live.recycle_response(got);
            assert_eq!(self.spare(), spare, "error replaced storage: {value}");
            return Some(error);
        }
        assert!(self.live.retired.is_none());
        let previous = std::mem::replace(&mut self.shown, got);
        self.expected = want;
        self.live.recycle_response(previous);
        assert_eq!(self.shown, self.expected, "recycling changed {value}");
        self.check_stamps();
        None
    }
}

#[test]
fn alternating_generations_match_fresh_responses_across_steps_and_errors() {
    for shroud in [false, true] {
        let mut pair = Pair::open(&fixture(shroud));
        let mut queues_seen = [false; 2];
        for (value, error) in [
            (json!({"op": "step", "ticks": 1}), None),
            (json!({"op": "step", "ticks": 0}), Some("invalid_ticks")),
            (json!({"op": "build", "typeId": "GAPOWR"}), None),
            (json!({"op": "pauseBuild", "typeId": "GAPOWR"}), None),
            (json!({"op": "nope"}), Some("invalid_request")),
            (json!({"op": "move", "ids": [3], "x": 10, "y": 6}), None),
            (json!({"op": "step", "ticks": 3, "selected": [3]}), None),
            (
                json!({"op": "cancelBuild", "typeId": "MISSING"}),
                Some("invalid_type"),
            ),
            (json!({"op": "step", "ticks": 9}), Some("invalid_ticks")),
            (json!({"op": "state"}), None),
            (json!({"op": "cancelBuild", "typeId": "GAPOWR"}), None),
            (json!({"op": "step", "ticks": 8}), None),
            (json!({"op": "build", "typeId": "GAPOWR"}), None),
            (json!({"op": "step", "ticks": 2}), None),
            (json!({"op": "state"}), None),
        ] {
            let spare = pair.spare();
            assert_eq!(pair.send(&value), error, "{value}");
            if error.is_some() {
                continue;
            }
            if let Some(spare) = spare {
                assert_eq!(units(&pair.shown).as_ptr(), spare, "not reused: {value}");
            }
            if let BattleResponse::State { queues, .. } = &pair.shown {
                queues_seen[usize::from(queues.is_some())] = true;
            }
        }
        assert_eq!(queues_seen, [true; 2]);
    }
}

/// A state from an unrelated battle, with every reusable roster slot poisoned.
fn stale(kind: usize) -> BattleResponse {
    let mut response = match kind {
        0 => {
            let (mut session, _) = open(&fixture(false));
            handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"}))
        }
        1 => open(&fixture(true)).1,
        _ => open(&start_body()).1,
    };
    let BattleResponse::State {
        units,
        queue,
        current,
        queues,
        ..
    } = &mut response
    else {
        panic!("expected state, got {response:?}");
    };
    if kind == 0 {
        assert!(units.iter().any(|unit| unit.id == 2));
        assert!(current.is_some() && queues.is_some());
    }
    for unit in units.iter_mut() {
        unit.type_id = Some("STALE".into());
        unit.max_hp = Some(-1);
        unit.sortie = true;
        unit.stride = 9;
        unit.flash_until = u32::MAX;
        unit.shared_control = true;
    }
    **queue = vec![9; 5];
    response
}

#[test]
fn stale_storage_from_another_roster_or_fog_never_reaches_the_next_state() {
    for body in [fixture(false), fixture(true), start_body()] {
        for kind in 0..3 {
            let mut pair = Pair::open(&body);
            let stamp = pair.live.sync_stamp();
            pair.live.recycle_response(stale(kind));
            assert_eq!(pair.live.sync_stamp(), stamp);
            assert_eq!(pair.shown, pair.expected);
            assert_eq!(pair.send(&json!({"op": "state"})), None);
            if body["shroud"] == json!(true) {
                assert!(units(&pair.shown).iter().all(|unit| unit.id != 2));
            }
            pair.live.recycle_response(stale(kind));
            assert_eq!(pair.send(&json!({"op": "step", "ticks": 2})), None);
        }
    }
}

#[test]
fn a_restart_ignores_storage_from_the_previous_battle() {
    let (mut session, previous) = open(&fixture(false));
    session.recycle_response(previous);

    let body = fixture(true);
    let shown = handle(&mut session, &body);
    let (fresh, expected) = open(&body);
    assert_eq!(shown, expected);
    let mut pair = Pair {
        live: session,
        fresh,
        shown,
        expected,
    };
    pair.check_stamps();
    // The host returns the last state of the old battle after the restart.
    pair.live.recycle_response(stale(0));
    assert_eq!(pair.send(&json!({"op": "step", "ticks": 1})), None);
    assert_eq!(pair.send(&json!({"op": "state"})), None);
}

#[test]
fn deployed_slice_reuses_storage_and_clears_after_undeploy() {
    let mut pair = Pair::open(&deploy_selected_start());
    let toggle = json!({"op": "deploySelected", "ids": [2, 1]});
    let state = json!({"op": "state"});
    let check = |pair: &Pair| {
        let battle = pair.live.battle.as_ref().unwrap();
        for (index, unit) in battle.units().iter().enumerate() {
            assert_eq!(battle.is_deployed_at(index), battle.is_deployed(unit.id));
        }
        assert!(!battle.is_deployed_at(battle.units().len()));
    };
    assert_eq!(pair.send(&toggle), None);
    check(&pair);
    let BattleResponse::State {
        deployed: Some(ids),
        ..
    } = &pair.shown
    else {
        panic!("missing braced infantry");
    };
    assert_eq!(&**ids, &[1, 2]);
    let storage = ids.as_ptr();
    assert_eq!(pair.send(&state), None);
    assert_eq!(pair.send(&state), None);
    let BattleResponse::State {
        deployed: Some(ids),
        ..
    } = &pair.shown
    else {
        panic!("lost braced infantry");
    };
    assert_eq!(ids.as_ptr(), storage);
    assert_eq!(pair.send(&toggle), None);
    check(&pair);
    assert!(matches!(
        pair.shown,
        BattleResponse::State { deployed: None, .. }
    ));
    assert_eq!(pair.send(&toggle), None);
    assert_eq!(deployed_ids(&pair.shown), [1, 2]);
}

#[test]
fn depleted_box_and_cells_survive_refill_and_rebuild() {
    let mut pair = Pair::open(&fixture(false));
    let state = json!({"op": "state"});
    let mut update = |frame: i32, expected: &[[i32; 2]]| {
        for session in [&mut pair.live, &mut pair.fresh] {
            let cells = [[5, 1, frame, 25], [2, 3, frame, 25], [2, 1, frame, 25]];
            session
                .harvest
                .refresh_map_ore(session.battle.as_mut().unwrap(), &cells);
        }
        // Rotate the displayed generation through the spare slot.
        assert_eq!(pair.send(&state), None);
        assert_eq!(pair.send(&state), None);
        let BattleResponse::State { depleted, .. } = &pair.shown else {
            panic!("expected state");
        };
        assert_eq!(depleted.as_slice(), expected);
        (std::ptr::from_ref(&**depleted), depleted.as_ptr())
    };
    let drained = [[2, 1], [2, 3], [5, 1]];
    let storage = update(-1, &drained);
    assert_eq!(update(2, &[]), storage);
    assert_eq!(update(-1, &drained), storage);
}
