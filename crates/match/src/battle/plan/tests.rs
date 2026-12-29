use super::*;

#[test]
fn forced_shots_preserve_the_kind_of_focus_in_the_plan() {
    let object = PlannedOrder::from_request(Request::ForceAttack {
        ids: vec![3],
        target: 6,
    })
    .unwrap();
    let cell = PlannedOrder::from_request(Request::AttackGround {
        ids: vec![3],
        x: 2,
        y: 4,
    })
    .unwrap();
    assert!(cell.attack() && object.attack());
    assert_eq!((object.target(), object.cell()), (Some(6), None));
    assert_eq!((cell.target(), cell.cell()), (None, Some((2, 4))));
}

fn setup(locked: bool) -> BattleSession {
    use serde_json::json;
    let mut body = json!({
        "op":"start", "profileId":"ra2", "width":32, "height":32, "blocked":[],
        "units":[
            {"id":1, "side":0, "kind":1, "x":2, "y":2, "hp":240},
            {"id":2, "side":0, "kind":1, "x":3, "y":2, "hp":240},
            {"id":3, "side":1, "kind":1, "x":29, "y":29, "hp":240},
            {"id":4, "side":0, "kind":2, "x":0, "y":0, "hp":800}
        ]
    });
    if locked {
        body["campaign"] = json!(true);
        body["scenario"] = json!({
            "Basic": [["Player","Greece"]],
            "Greece": [["Country","Greeks"], ["Allies","Greece"]],
            "Houses": [["0","Greece"]],
            "Tags": [["t","0,n,trig"]],
            "Triggers": [["trig","Greece,<none>,n,0,1,1,1,0"]],
            "Events": [["trig","1,8,0,0"]],
            "Actions": [["trig","1,46,0,0,0,0,0,0,A"]]
        });
    }
    let mut session = BattleSession::new();
    let response = session.handle(&serde_json::to_vec(&body).unwrap());
    assert!(matches!(
        response,
        super::super::BattleResponse::State { .. }
    ));
    session
}

fn step(request: Request) -> PlannedOrder {
    PlannedOrder::from_request(request).unwrap()
}

fn route() -> [PlannedOrder; 3] {
    [
        step(Request::Move {
            ids: vec![1, 2],
            x: 12,
            y: 11,
        }),
        step(Request::GroupTarget {
            ids: vec![1, 2],
            target: 3,
        }),
        step(Request::Move {
            ids: vec![1, 2],
            x: 12,
            y: 18,
        }),
    ]
}

#[test]
fn recording_and_committing_both_respect_the_campaign_lock() {
    let mut session = setup(true);
    assert!(session.mission.as_ref().is_some_and(Mission::input_locked));
    assert_eq!(
        session.check_waypoint(&[], &route()[0]),
        Err(PlanBlock::Locked)
    );
    assert!(!session.commit_plan(route().into_iter()));
    assert_eq!(session.actions.pending_len(), 0);
    assert_eq!(session.battle.as_ref().unwrap().unit_order_depth(1), 0);
}

#[test]
fn a_later_stop_or_retarget_supersedes_the_plan_in_the_same_tick() {
    use super::super::OrderTarget;
    for stop in [true, false] {
        let mut session = setup(false);
        let steps = route();
        for (i, step) in steps.iter().enumerate() {
            assert_eq!(session.check_waypoint(&steps[..i], step), Ok(()));
        }
        assert!(session.player_order_target(1).is_none());
        assert!(session.commit_plan(steps.into_iter()));
        assert!(matches!(
            session.player_order_target(1),
            Some(OrderTarget::Move { .. })
        ));
        assert_eq!(session.battle.as_ref().unwrap().unit_order_depth(1), 2);
        assert_eq!(session.actions.pending_len(), 0);
        let request = if stop {
            Request::Stop { ids: vec![1] }
        } else {
            Request::Move {
                ids: vec![1],
                x: 3,
                y: 24,
            }
        };
        session.dispatch(request);
        let replacement = session.player_order_target(1);
        if stop {
            assert_eq!(replacement, None);
        } else {
            assert_eq!(replacement, Some(OrderTarget::Move { x: 3, y: 24 }));
        }
        session.dispatch(Request::Step {
            ticks: 1,
            selected: vec![1, 2],
        });
        assert_eq!(session.player_order_target(1), replacement);
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.unit_order_depth(1), 0);
        assert_eq!(battle.unit_order_depth(2), 2);
    }
}

#[test]
fn guard_waypoints_keep_the_first_selection_order_across_a_round_trip() {
    for request in [
        Request::GuardArea {
            ids: vec![2, 1, 2],
            x: 20,
            y: 15,
        },
        Request::Escort {
            ids: vec![2, 1, 2],
            target: 4,
        },
    ] {
        let order = step(request);
        assert_eq!(order.ids(), &[1, 2]);
        assert_eq!(order.members(), &[2, 1]);
        let saved = serde_json::to_vec(&order).unwrap();
        let restored: PlannedOrder = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.members(), &[2, 1]);
        assert_eq!(restored.focus, order.focus);
    }
}

#[test]
fn waypoints_keep_a_sorted_member_index_and_move_in_selection_order() {
    use super::super::OrderTarget;
    use rera21_sim::{battle::LocomotorKind, map::terrain::Grid};

    let mut session = setup(false);
    let battle = session.battle.as_mut().unwrap();
    let mut terrain = Grid::default();
    terrain.resize(32, 32);
    assert!(battle.bind_terrain(terrain));
    for id in [1, 2] {
        assert!(battle.configure_locomotor(id, LocomotorKind::Drive));
        assert!(battle.configure_motion(id, 65));
    }
    let recorded = [12, 20].map(|x| {
        step(Request::Move {
            ids: vec![2, 1, 2],
            x,
            y: 15,
        })
    });
    assert_eq!(recorded[0].ids(), &[1, 2]);
    assert!(session.check_waypoint(&recorded[..1], &recorded[1]).is_ok());
    assert!(session.commit_plan(recorded.into_iter()));
    assert_eq!(
        session.player_order_target(1),
        Some(OrderTarget::Move { x: 12, y: 15 })
    );
    assert_eq!(
        session.player_order_target(2),
        Some(OrderTarget::Move { x: 13, y: 15 })
    );
    let battle = session.battle.as_ref().unwrap();
    assert_eq!(battle.unit_order_depth(1), 1);
    assert_eq!(battle.unit_order_depth(2), 1);
}

#[test]
fn grouped_fire_is_issued_once_on_commit_not_on_record() {
    let mut session = setup(false);
    let target = step(Request::GroupTarget {
        ids: vec![1, 2, 1],
        target: 3,
    });
    assert_eq!(session.check_waypoint(&[], &target), Ok(()));
    assert_eq!(session.player_order_target(1), None);
    assert!(session.commit_plan([target].into_iter()));
    for id in [1, 2] {
        assert_eq!(
            session.player_order_target(id),
            Some(super::super::OrderTarget::Attack { target: 3 })
        );
    }
}

#[test]
fn a_terminal_node_only_blocks_members_of_its_own_route() {
    let session = setup(false);
    let board = step(Request::Board {
        ids: vec![1],
        target: 2,
    });
    assert_eq!(
        session.check_waypoint(&[board], &route()[0]),
        Err(PlanBlock::Terminal)
    );
    let fire = [step(Request::AttackGround {
        ids: vec![2],
        x: 20,
        y: 18,
    })];
    assert_eq!(
        session.check_waypoint(&fire, &route()[0]),
        Err(PlanBlock::Continuous)
    );
    let other = step(Request::Move {
        ids: vec![1],
        x: 10,
        y: 10,
    });
    assert!(session.check_waypoint(&fire, &other).is_ok());
    let base = step(Request::Move {
        ids: vec![4],
        x: 10,
        y: 10,
    });
    assert_eq!(session.check_waypoint(&[], &base), Err(PlanBlock::Building));
}

#[test]
fn serialized_circuits_preserve_selection_and_validate_coordinates() {
    let legs = vec![(7, 3), (10, 9), (3, 10)];
    let route = [
        step(Request::Move {
            ids: vec![2, 1],
            x: 7,
            y: 4,
        }),
        PlannedOrder::patrol(vec![2, 1], legs),
        step(Request::GroupTarget {
            ids: vec![2, 1],
            target: 3,
        }),
    ];
    let data = serde_json::to_vec(&route).unwrap();
    assert_eq!(
        serde_json::from_slice::<Vec<PlannedOrder>>(&data).unwrap(),
        route
    );
    for bad in [
        PlannedOrder::patrol(vec![1], vec![(2, 2), (3, 3)]),
        PlannedOrder::patrol(vec![1], vec![(2, 2), (3, 3), (i32::MIN, 8)]),
        step(Request::Move {
            ids: vec![1],
            x: 2,
            y: i32::MAX,
        }),
    ] {
        let data = serde_json::to_vec(&bad).unwrap();
        assert!(serde_json::from_slice::<PlannedOrder>(&data).is_err());
    }
}

#[test]
fn one_way_entry_runs_once_and_the_circuit_survives_simulation_ticks() {
    use super::super::OrderTarget;
    let mut session = setup(false);
    let legs = vec![(7, 3), (10, 9), (3, 10)];
    let path = [
        step(Request::Move {
            ids: vec![1],
            x: 4,
            y: 4,
        }),
        PlannedOrder::patrol(vec![1], legs.clone()),
    ];
    let stored = serde_json::to_vec(&path).unwrap();
    let path: Vec<PlannedOrder> = serde_json::from_slice(&stored).unwrap();
    assert!(session.commit_plan(path.into_iter()));
    let mut visited = Vec::new();
    for _ in 0..800 {
        if let Some(OrderTarget::Move { x, y }) = session.player_order_target(1)
            && visited.last() != Some(&(x, y))
        {
            visited.push((x, y));
        }
        if visited.len() == 8 {
            break;
        }
        session.dispatch(Request::Step {
            ticks: 1,
            selected: vec![],
        });
    }
    let expected: Vec<_> = std::iter::once((4, 4))
        .chain(legs.into_iter().cycle().take(7))
        .collect();
    assert_eq!(visited, expected);
    assert_eq!(session.battle.as_ref().unwrap().unit_order_depth(1), 3);
    session.dispatch(Request::Stop { ids: vec![1] });
    assert_eq!(session.battle.as_ref().unwrap().unit_order_depth(1), 0);
}
