use super::*;

fn setup() -> BattleSession {
    let mut s = BattleSession::new();
    let start = serde_json::json!({
        "op":"start","profileId":"ra2","width":32,"height":32,"blocked":[],
        "shroud":true,"simulationSeed":44,
        "units":[
            {"id":1,"side":0,"kind":1,"x":3,"y":3,"hp":240},
            {"id":2,"side":0,"kind":1,"x":4,"y":3,"hp":240},
            {"id":3,"side":1,"kind":1,"x":26,"y":27,"hp":240},
            {"id":4,"side":0,"kind":2,"x":1,"y":1,"hp":800}
        ]
    });
    assert!(matches!(
        s.handle(&serde_json::to_vec(&start).unwrap()),
        BattleResponse::State { .. }
    ));
    s
}

#[test]
fn local_force_clicks_same_step_order_and_route_survive_resave() {
    let mut original = setup();
    let mut record = Journal::default();
    for command in [
        Request::Move {
            ids: vec![2, 1],
            x: 10,
            y: 10,
        },
        Request::AttackGround {
            ids: vec![2, 1],
            x: 7,
            y: 5,
        },
        Request::ForceAttack {
            ids: vec![2],
            target: 1,
        },
        Request::GroupTarget {
            ids: vec![2, 1],
            target: 3,
        },
        Request::Stop { ids: vec![1, 2] },
    ] {
        record.record(0, &command, false, &original);
        original.dispatch(command);
    }
    let plan: Vec<_> = [(7, 7), (14, 12), (10, 15)]
        .into_iter()
        .map(|(x, y)| {
            PlannedOrder::from_request(Request::Move {
                ids: vec![2, 1],
                x,
                y,
            })
            .unwrap()
        })
        .collect();
    record.plan(0, &plan);
    assert!(original.commit_plan(plan.into_iter()));
    for count in [6, 1, 3] {
        original.dispatch(Request::Step {
            ticks: count,
            selected: vec![],
        });
    }
    let mut restored = setup();
    let mut record: Journal =
        serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
    record.play(10, &mut restored, |_| {}, |_| Ok(())).unwrap();
    assert_eq!(original.save_stamp(), restored.save_stamp());
    assert_eq!(original.saved_state(), restored.saved_state());
    let command = Request::Move {
        ids: vec![1],
        x: 5,
        y: 10,
    };
    record.record(10, &command, false, &restored);
    restored.dispatch(command);
    restored.dispatch(Request::Step {
        ticks: 6,
        selected: vec![],
    });
    let mut again = setup();
    record.play(16, &mut again, |_| {}, |_| Ok(())).unwrap();
    assert_eq!(restored.save_stamp(), again.save_stamp());
    assert_eq!(restored.saved_state(), again.saved_state());
    for _ in 0..6 {
        let advance = || Request::Step {
            ticks: 1,
            selected: vec![],
        };
        assert_eq!(restored.dispatch(advance()), again.dispatch(advance()));
    }
}

#[test]
fn primary_and_pending_yard_destination_survive_a_save_boundary() {
    let start = serde_json::json!({
        "op":"start", "profileId":"ra2", "width":32, "height":32, "blocked":[],
        "simulationSeed":13, "mcvRedeploys":true,
        "rules":{
            "General":[["BuildupTime","0.02"]],
            "VehicleTypes":[["0","AMCV"]],
            "BuildingTypes":[["0","GACNST"]],
            "GACNST":[["Strength","1000"],["ConstructionYard","yes"],
                ["Factory","BuildingType"],["UndeploysInto","AMCV"]],
            "AMCV":[["Strength","1000"],["Speed","4"],["DeploysInto","GACNST"]]
        },
        "types":{"1":"GACNST","2":"GACNST","3":"AMCV"},
        "units":[
            {"id":1,"side":0,"kind":2,"x":3,"y":3,"hp":800},
            {"id":2,"side":0,"kind":2,"x":12,"y":3,"hp":800},
            {"id":3,"side":1,"kind":1,"x":26,"y":27,"hp":240}
        ]
    });
    let new_session = || {
        let mut session = BattleSession::new();
        let response = session.handle(&serde_json::to_vec(&start).unwrap());
        assert!(matches!(response, BattleResponse::State { .. }));
        session
    };
    let mut live = new_session();
    let mut journal = Journal::default();
    for cmd in [
        Request::SetPrimary { id: 2 },
        Request::Move {
            ids: vec![1],
            x: 8,
            y: 8,
        },
    ] {
        journal.record(0, &cmd, false, &live);
        assert!(matches!(live.dispatch(cmd), BattleResponse::State { .. }));
    }
    live.dispatch(Request::Step {
        ticks: 6,
        selected: vec![],
    });
    assert!(live.buildup_animation(1).is_some());
    let encoded = serde_json::to_vec(&journal).unwrap();
    let mut decoded: Journal = serde_json::from_slice(&encoded).unwrap();
    let mut loaded = new_session();
    decoded.play(6, &mut loaded, |_| {}, |_| Ok(())).unwrap();
    assert_eq!(loaded.primary_action(2), Some(false));
    assert_eq!(live.buildup_animation(1), loaded.buildup_animation(1));
    for _ in 0..40 {
        for session in [&mut live, &mut loaded] {
            session.dispatch(Request::Step {
                ticks: 6,
                selected: vec![],
            });
        }
        assert_eq!(live.saved_state(), loaded.saved_state());
        assert_eq!(live.save_stamp(), loaded.save_stamp());
    }
    let BattleResponse::State { units, .. } = loaded.saved_state() else {
        panic!()
    };
    assert_eq!((units[0].x, units[0].y), (8, 8));
}

#[test]
fn campaign_selection_changes_are_not_lost_or_recorded_every_step() {
    let mut s = setup();
    let mut journal = Journal::default();
    for selected in [vec![2, 1], vec![2, 1], vec![1], vec![], vec![]] {
        let request = Request::Step { ticks: 1, selected };
        journal.record(0, &request, true, &s);
    }
    assert_eq!(journal.entries.len(), 3);
    assert!(journal.selection().is_empty());
    journal.play(1, &mut s, |_| {}, |_| Ok(())).unwrap();
    assert!(journal.selection().is_empty());
}

#[test]
fn invalid_gaps_out_of_order_boundaries_and_cancel_are_rejected() {
    let mut s = setup();
    let mut journal = Journal::default();
    assert!(journal.validate(u32::MAX).is_err());
    journal.entries.push((
        0,
        Event::Input(Decision::Move {
            ids: vec![1, 2],
            x: i32::MIN,
            y: 4,
        }),
    ));
    assert!(journal.validate(1).is_err());
    journal.entries.clear();
    journal.cheer(2);
    journal.cheer(1);
    assert!(journal.validate(3).is_err());
    let mut empty = Journal::default();
    let result = empty.play(40, &mut s, |_| {}, |_| Err(String::from("cancel")));
    assert_eq!(result.as_ref().err().map(String::as_str), Some("cancel"));
    assert!(matches!(
        s.saved_state(),
        BattleResponse::State { tick: 0, .. }
    ));
}
