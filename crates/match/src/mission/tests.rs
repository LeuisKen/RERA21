use super::*;

pub(super) fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = Sections::new();
    for (name, entries) in rows {
        map.insert(
            (*name).to_string(),
            entries
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

fn action_line(kind: u32, team: &str, waypoint: &str) -> String {
    // count, type, p1..p7
    format!("1,{kind},0,{team},0,0,0,0,{waypoint}")
}

#[test]
fn campaign_control_is_per_house_even_for_allies_sharing_a_country() {
    use rera21_sim::battle::{Battle, KIND_INFANTRY, SIDE_ALLY, SIDE_ENEMY};
    let mut mission = Mission::new(&sections(&[
        ("Basic", &[("Player", "Local")]),
        (
            "Houses",
            &[
                ("0", "Local"),
                ("1", "West"),
                ("2", "East"),
                ("3", "North"),
                ("4", "South"),
            ],
        ),
        (
            "Local",
            &[("PlayerControl", "no"), ("Allies", "West,East,North")],
        ),
        ("West", &[("Country", "Shared"), ("PlayerControl", "yes")]),
        ("East", &[("Country", "Shared")]),
        (
            "North",
            &[("Country", "Reserve"), ("playercontrol", "TRUE")],
        ),
        ("South", &[("PlayerControl", "yes"), ("Allies", "South")]),
    ]));
    let mut units = Vec::new();
    for (id, name) in [
        (1, "Local"),
        (2, "West"),
        (3, "East"),
        (4, "Reserve"),
        (5, "South"),
    ] {
        let side = mission.side_of(name);
        mission.register_owner(id, name);
        units.push(Unit {
            id,
            side,
            kind: KIND_INFANTRY,
            x: id as i32,
            y: 1,
            hp: 100,
        });
    }
    let mut b = Battle::new(6, 3, units, vec![false; 18]);
    b.set_campaign(true);
    mission.seed_battle_houses(&mut b);
    assert!(b.player_controls(1));
    assert!(b.player_controls(2));
    assert!(!b.player_controls(3));
    assert!(b.player_controls(4));
    assert!(b.player_controls(5));
    assert_ne!(b.mission_house(2), b.mission_house(3));
    assert_eq!(b.mission_house(4), mission.house_slot("North"));
    assert!(b.units()[1..4].iter().all(|u| u.side == SIDE_ALLY));
    assert_eq!(b.units()[4].side, SIDE_ENEMY);
    assert!(!mission.houses_allied("Local", "South"));
    assert!(!mission.owns(2, "Local"));
    assert!(!mission.owns(2, "East"));
}

#[test]
fn same_side_script_transfer_updates_command_access_and_keeps_the_team() {
    use rera21_sim::battle::{Battle, KIND_INFANTRY, SIDE_ALLY};
    let rules = sections(&[("Countries", &[("0", "Home")])]);
    let map = sections(&[
        ("Basic", &[("Player", "Local")]),
        ("Countries", &[("0", "Partner"), ("1", "Transport")]),
        (
            "Houses",
            &[("0", "Local"), ("1", "Escort"), ("2", "Detachment")],
        ),
        (
            "Local",
            &[("Country", "Home"), ("Allies", "Escort,Detachment")],
        ),
        (
            "Escort",
            &[("Country", "Transport"), ("PlayerControl", "no")],
        ),
        (
            "Detachment",
            &[("Country", "Partner"), ("PlayerControl", "yes")],
        ),
        ("ScriptTypes", &[("0", "Transfer")]),
        ("Transfer", &[("0", "20,1"), ("1", "5,2")]),
        ("TeamTypes", &[("0", "Team")]),
        ("Team", &[("Script", "Transfer")]),
    ]);
    let mut mission = Mission::with_rules(&map, Some(&rules), "normal");
    let units = (1..=2)
        .map(|id| Unit {
            id,
            side: SIDE_ALLY,
            kind: KIND_INFANTRY,
            x: id as i32,
            y: 1,
            hp: 100,
        })
        .collect();
    let mut b = Battle::new(4, 3, units, vec![false; 12]);
    b.set_campaign(true);
    mission.register_owner(1, "Transport");
    mission.register_owner(2, "Transport");
    mission.seed_battle_houses(&mut b);
    assert!(!b.player_controls(1));
    let group = mission.scripted.start("Team", SIDE_ALLY);
    mission.bind_arrival(group, 1);
    mission.tick_teams(&mut b);
    assert!(mission.scripted.busy(1));
    assert!(mission.owns(1, "Partner"));
    assert_eq!(b.mission_house(1), mission.house_slot("Detachment"));
    assert!(b.player_controls(1));
    assert_eq!(b.mission_house(2), mission.house_slot("Escort"));
    assert!(!b.player_controls(2));
    assert!(b.units().iter().all(|u| u.side == SIDE_ALLY));
    mission.bind_battle_owner(&mut b, 1, "Escort");
    assert!(!b.player_controls(1));
    assert!(mission.owns(1, "Transport"));
}

#[test]
fn transport_consent_uses_named_houses_even_on_the_same_ally_side() {
    use rera21_sim::battle::{Battle, KIND_INFANTRY, KIND_TANK, SIDE_ALLY};
    let mut mission = Mission::new(&sections(&[
        ("Basic", &[("Player", "Local")]),
        ("Local", &[("Country", "Home"), ("Allies", "East,West")]),
        ("East", &[("Country", "West"), ("Allies", "Home")]),
        ("West", &[("Country", "West"), ("Allies", "West")]),
        ("North", &[("Country", "North"), ("Allies", "Local")]),
    ]));
    let mut b = Battle::new(
        10,
        4,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind: KIND_INFANTRY,
                x: 1,
                y: 1,
                hp: 100,
            },
            Unit {
                id: 2,
                side: SIDE_ALLY,
                kind: KIND_TANK,
                x: 8,
                y: 1,
                hp: 100,
            },
            Unit {
                id: 3,
                side: SIDE_ALLY,
                kind: KIND_TANK,
                x: 7,
                y: 1,
                hp: 100,
            },
        ],
        vec![false; 40],
    );
    b.set_campaign(true);
    mission.register_owner(1, "home");
    mission.register_owner(2, "East");
    mission.register_owner(3, "WEST");
    mission.seed_battle_houses(&mut b);
    let eligible = |b: &Battle, host| b.boarding_candidates(host, 1, 1, [(1, 1)].into_iter());
    assert_eq!(eligible(&b, 2), vec![1]);
    assert!(eligible(&b, 3).is_empty());
    assert!(!b.boarding_refused(3, 1, 1, [(1, 2)].into_iter()));
    assert!(!b.board(&[(1, 1)], 3, 1, 1));
    assert!(b.order_idle(1));
    assert!(b.board(&[(1, 1)], 2, 1, 1));
    assert!(b.boarding_into(1, 2));
    mission.bind_battle_owner(&mut b, 2, "North");
    assert!(!b.boarding_into(1, 2));
    assert_eq!(mission.house_slot("Local"), mission.house_slot("home"));
    assert_ne!(mission.house_slot("East"), mission.house_slot("West"));
}

#[test]
fn full_trigger_pass_keeps_every_action_and_reinforcement() {
    let mut secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
    ]);
    let many_events = format!("65{}", ",8,0,0".repeat(65));
    let many_actions = format!("260{}", ",7,0,tm,0,0,0,0,A".repeat(260));
    for i in 0..130 {
        let key = format!("trig{i}");
        secs.entry("Tags".into())
            .or_default()
            .push((format!("tag{i}"), format!("0,n,{key}")));
        secs.entry("Triggers".into())
            .or_default()
            .push((key.clone(), "Greece,<none>,n,0,1,1,1,0".into()));
        secs.entry("Events".into())
            .or_default()
            .push((key.clone(), many_events.clone()));
        let actions = if i == 0 {
            many_actions.clone()
        } else {
            action_line(7, "tm", "A")
        };
        secs.entry("Actions".into())
            .or_default()
            .push((key, actions));
    }
    let mut mission = Mission::new(&secs);
    assert_eq!(mission.advance(0).len(), 389);
    assert!(mission.triggers.iter().all(|t| t.execution_count == 1));
    assert!(mission.advance(0).is_empty());
}

#[test]
fn force_chain_unwinds_in_order_and_a_cycle_runs_once_per_tick() {
    let mut secs = Sections::new();
    for i in 0..130 {
        let key = format!("t{i}");
        secs.entry("Tags".into())
            .or_default()
            .push((format!("tag{i}"), format!("0,n,{key}")));
        secs.entry("Triggers".into())
            .or_default()
            .push((key.clone(), "Greece,<none>,n,0,1,1,1,0".into()));
        secs.entry("Events".into()).or_default().push((
            key.clone(),
            if i == 0 { "1,8,0,0" } else { "1,0,0,0" }.into(),
        ));
        let child = (i + 1) % 130;
        // A post-force action must resume at the caller, even through a cycle.
        let actions = format!("2,22,0,t{child},0,0,0,0,A,11,0,n{i},0,0,0,0,A");
        secs.entry("Actions".into())
            .or_default()
            .push((key, actions));
    }
    let mut mission = Mission::new(&secs);
    let _ = mission.advance(1);
    assert!(
        mission
            .triggers
            .iter()
            .all(|t| t.execution_count == 1 && t.actions.len() == 2)
    );
    assert_eq!(mission.texts.last().map(String::as_str), Some("n0"));
}

#[test]
fn scenario_timer_reinforces_via_action7_and_alpha_waypoint() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
        ),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        (
            "Houses",
            &[("0", "Greece"), ("1", "Soviets"), ("2", "GoodGuy")],
        ),
        (
            "GoodGuy",
            &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
        ),
        ("Waypoints", &[("0", "1005"), ("26", "20030")]), // AA → 26, (30,20)
        ("TaskForces", &[("0", "tf1")]),
        ("tf1", &[("0", "3,E1"), ("1", "1,HTK")]),
        ("TeamTypes", &[("0", "team1")]),
        (
            "team1",
            &[
                ("House", "Soviets"),
                ("TaskForce", "tf1"),
                ("Waypoint", "AA"),
            ],
        ),
        ("Tags", &[("tag1", "0,Timer,trig1")]),
        ("Triggers", &[("trig1", "Soviets,<none>,Rein,0,1,1,1,0")]),
        // Events=1,47,0,1 → one second ends on tick 15.
        ("Events", &[("trig1", "1,47,0,1")]),
        ("Actions", &[("trig1", &action_line(7, "team1", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(14).is_empty());
    let got = mission.advance(15);
    assert_eq!(got.len(), 2);
    assert_eq!(
        got[0],
        Arrival {
            type_id: "E1".into(),
            owner: "Soviets".into(),
            side: 1,
            x: 30,
            y: 20,
            count: 3,
            heading: 0,
            at_waypoint: false,
            ground_team_lines: 2,
            group: 0,
            veteran_percent: None,
            airlift: None,
        }
    );
    assert_eq!(got[1].group, got[0].group);
    assert_eq!(got[1].type_id, "HTK");
    assert_eq!(got[1].side, 1);
    // One-shot: no repeat.
    assert!(mission.advance(32).is_empty());
}

#[test]
fn relative_three_seconds_fires_on_the_deadline() {
    // Real map form Events=1,13,0,3: paramKind then seconds — not type-marker-as-value,
    // not ×6 Westwood tenths. Strict > at 15 Hz → first fire at tick 46.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,3")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(0).is_empty());
    assert!(mission.advance(44).is_empty());
    let got = mission.advance(45);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "E1");
    assert!(mission.advance(47).is_empty());
}

#[test]
fn repeat_relative_timer_rearms_without_per_tick_spam() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,DOG")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "2,n,trig")]), // Repeat
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,1")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(14).is_empty());
    assert_eq!(mission.advance(15).len(), 1);
    assert!(mission.advance(15).is_empty());
    assert!(mission.advance(16).is_empty());
    assert!(mission.advance(29).is_empty());
    assert_eq!(mission.advance(30).len(), 1);
}

#[test]
fn enabled_triggers_observe_their_turn_in_the_current_pass() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        (
            "Tags",
            &[
                ("tagearly", "0,n,early"),
                ("tagstart", "2,n,start"),
                ("tagrelay", "2,n,relay"),
                ("taglate", "0,n,late"),
                ("tagcancel", "0,n,cancel"),
            ],
        ),
        (
            "Triggers",
            &[
                ("early", "Greece,<none>,n,1,1,1,1,0"),
                ("start", "Greece,<none>,n,0,1,1,1,0"),
                ("relay", "Greece,<none>,n,1,1,1,1,0"),
                ("late", "Greece,<none>,n,1,1,1,1,0"),
                ("cancel", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("early", "1,13,0,0"),
                ("start", "1,13,0,0"),
                ("relay", "1,13,0,0"),
                ("late", "1,13,0,0"),
                ("cancel", "1,13,0,0"),
            ],
        ),
        (
            "Actions",
            &[
                ("early", "1,47,0,0,0,0,0,0,A"),
                ("start", "2,53,0,early,0,0,0,0,A,53,0,relay,0,0,0,0,A"),
                ("relay", "1,53,0,late,0,0,0,0,A"),
                ("late", "1,54,0,cancel,0,0,0,0,A"),
                ("cancel", "1,46,0,0,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    mission.advance(0);
    let last = |m: &Mission, id: &str| m.triggers[m.find_trigger(id).unwrap()].last_executed_tick;
    assert_eq!(last(&mission, "early"), None);
    assert_eq!(last(&mission, "relay"), Some(0));
    assert_eq!(last(&mission, "late"), Some(0));
    assert_eq!(last(&mission, "cancel"), None);
    mission.advance(1);
    assert_eq!(last(&mission, "early"), Some(1));
    assert_eq!(last(&mission, "late"), Some(0));
    assert_eq!(last(&mission, "cancel"), None);
}

#[test]
fn enable_restarts_an_active_relative_timer() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,SHAD")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t0", "0,n,late"), ("t1", "0,n,nudge")]),
        (
            "Triggers",
            &[
                ("late", "Greece,<none>,n,0,1,1,1,0"),
                ("nudge", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("late", "1,13,0,3"),
                ("nudge", "1,47,0,1"), // at tick 15, enable late again
            ],
        ),
        (
            "Actions",
            &[
                ("late", &action_line(7, "tm", "A")),
                ("nudge", "1,53,0,late,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    // The scenario clock stays absolute. The second enable starts a fresh 3s wait.
    assert!(mission.advance(15).is_empty());
    assert!(mission.advance(45).is_empty());
    assert!(mission.advance(59).is_empty());
    assert_eq!(mission.advance(60).len(), 1);
    assert!(mission.advance(61).is_empty());
}

#[test]
fn parse_events_supports_param_kind_two_extension() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E2")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        // type 47, paramKind 2 consumes two data fields; first data field is seconds.
        ("Events", &[("trig", "1,47,2,1,9")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(14).is_empty());
    assert_eq!(mission.advance(15).len(), 1);
}

#[test]
fn action80_uses_explicit_waypoint_and_ally_side() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
        ),
        (
            "GoodGuy",
            &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
        ),
        ("Houses", &[("0", "Greece"), ("1", "GoodGuy")]),
        ("Waypoints", &[("5", "7008")]), // (8,7)
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "2,ENGINEER")]),
        ("TeamTypes", &[("0", "allyteam")]),
        (
            "allyteam",
            &[
                ("House", "GoodGuy"),
                ("TaskForce", "tf"),
                ("Waypoint", "A"), // ignored when action supplies P7
            ],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "GoodGuy,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]), // AnyEvent
        ("Actions", &[("trig", &action_line(80, "allyteam", "5"))]),
    ]);
    let mut mission = Mission::new(&secs);
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].side, 2);
    assert_eq!(got[0].x, 8);
    assert_eq!(got[0].y, 7);
    assert_eq!(got[0].owner, "GoodGuy");
}

#[test]
fn arrival_heading_follows_authoring_house_and_country_alias() {
    for (edge, expected) in [("South", 128), (" east ", 64), ("WEST", 192), ("", 0)] {
        let data = sections(&[
            ("Houses", &[("0", "Alpha")]),
            ("Alpha", &[("Country", "Delta"), ("Edge", edge)]),
            ("Waypoints", &[("0", "2002")]),
            ("TaskForces", &[("0", "manifest")]),
            ("manifest", &[("0", "1,CAR")]),
            ("TeamTypes", &[("0", "team")]),
            (
                "team",
                &[
                    ("House", "Delta"),
                    ("TaskForce", "manifest"),
                    ("Waypoint", "A"),
                ],
            ),
        ]);
        let mut m = Mission::new(&data);
        let mut out = Vec::new();
        assert!(m.reinforce("team", None, false, &mut out));
        assert_eq!(out[0].heading, expected);
        assert!(m.reinforce("team", None, true, &mut out));
        assert_eq!(out[1].heading, 0);
    }
}

#[test]
fn action80_alpha_waypoint_overrides_team_default() {
    // P7 "AA" must beat TeamTypes Waypoint "A"; parse_waypoint_number alone drops letters.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001"), ("26", "20030")]), // A=(1,1), AA=(30,20)
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", &action_line(80, "tm", "AA"))]),
    ]);
    let mut mission = Mission::new(&secs);
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].x, got[0].y), (30, 20));
}

#[test]
fn action7_keeps_team_default_when_p7_is_letter() {
    // Action 7 ignores P7 and lands on the team waypoint.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001"), ("26", "20030")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", &action_line(7, "tm", "AA"))]),
    ]);
    let mut mission = Mission::new(&secs);
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].x, got[0].y), (1, 1));
}

#[test]
fn action107_lands_at_alpha_waypoint_and_pushes_cue() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001"), ("26", "20030")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", &action_line(107, "tm", "AA"))]),
    ]);
    let mut mission = Mission::new(&secs);
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].x, got[0].y), (30, 20));
    let st = mission.status();
    assert_eq!(st.cues.len(), 1);
    assert_eq!(st.cues[0].kind, 107);
    assert_eq!(st.cues[0].value, "");
    assert_eq!(st.cues[0].x, Some(30));
    assert_eq!(st.cues[0].y, Some(20));
}

#[test]
fn chrono_screen_stacks_with_manual_lock_and_expires_without_47() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        // P2 duration = 2 → total lock window 2*2+45 = 49 ticks.
        ("Actions", &[("trig", "1,127,0,2,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.advance(10);
    assert!(mission.input_locked());
    let st = mission.status();
    assert!(st.input_locked);
    assert_eq!(st.chrono_white, 0); // age 0 → fade-in starts at 0
    mission.advance(11);
    assert_eq!(mission.status().chrono_white, 127); // age 1 of 2 → 255/2
    mission.advance(12);
    assert_eq!(mission.status().chrono_white, 255); // white hold
    // Manual unlock must not clear chrono lock.
    mission.input_locked = false;
    assert!(mission.input_locked());
    // Manual lock stacks: set then chrono still active.
    mission.input_locked = true;
    assert!(mission.input_locked());
    mission.input_locked = false;
    // Last active tick: start=10, total=49 → age 48 at tick 58.
    mission.advance(58);
    assert!(mission.input_locked());
    assert_eq!(mission.status().chrono_white, 127); // fade-out step=1 → 255/2
    mission.advance(59);
    assert!(!mission.input_locked());
    assert_eq!(mission.status().chrono_white, 0);
    assert!(!mission.status().input_locked);
}

#[test]
fn radar_offline_only_for_local_player_and_auto_restores() {
    let local = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", "1,139,0,3,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&local);
    mission.advance(5);
    assert!(mission.status().radar_offline);
    mission.advance(7);
    assert!(mission.status().radar_offline); // until = 5+3 = 8
    mission.advance(8);
    assert!(!mission.status().radar_offline);

    let enemy = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Soviets,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", "1,139,0,3,0,0,0,0,A")]),
    ]);
    let mut enemy_mission = Mission::new(&enemy);
    enemy_mission.advance(5);
    assert!(!enemy_mission.status().radar_offline);
}

#[test]
fn chrono_and_radar_ignore_non_positive_durations() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        (
            "Tags",
            &[("ta", "0,a,zero"), ("tb", "0,b,neg"), ("tc", "0,c,bad")],
        ),
        (
            "Triggers",
            &[
                ("zero", "Greece,<none>,n,0,1,1,1,0"),
                ("neg", "Greece,<none>,n,0,1,1,1,0"),
                ("bad", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[("zero", "1,8,0,0"), ("neg", "1,8,0,0"), ("bad", "1,8,0,0")],
        ),
        (
            "Actions",
            &[
                ("zero", "1,127,0,0,0,0,0,0,A"),
                ("neg", "1,139,0,-1,0,0,0,0,A"),
                ("bad", "1,127,0,x,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    mission.advance(0);
    assert!(!mission.input_locked());
    assert_eq!(mission.status().chrono_white, 0);
    assert!(!mission.status().radar_offline);
}

#[test]
fn player_side_zero_and_transport_waypoint_fallback() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("3", "4002")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,MTNK")]),
        ("TeamTypes", &[("0", "pt")]),
        (
            "pt",
            &[
                ("House", "Greeks"), // country alias of player
                ("TaskForce", "tf"),
                ("TransportWaypoint", "D"), // D = 3
            ],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", &action_line(7, "pt", "0"))]),
    ]);
    let mut mission = Mission::new(&secs);
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].side, 0);
    assert_eq!((got[0].x, got[0].y), (2, 4));
}

#[test]
fn force_requires_a_live_enabled_instance_including_linked_triggers() {
    let mut mission = Mission::new(&sections(&[
        (
            "Tags",
            &[("a", "2,n,first"), ("b", "0,n,second"), ("c", "0,n,anchor")],
        ),
        (
            "Triggers",
            &[
                ("orphan", "A,<none>,n,0,1,1,1,0"),
                ("anchor", "A,linked,n,0,1,1,1,0"),
                ("linked", "A,<none>,n,1,1,1,1,0"),
                ("first", "A,<none>,n,0,1,1,1,0"),
                ("second", "A,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("orphan", "1,47,0,1"),
                ("anchor", "1,0,0,0"),
                ("linked", "1,0,0,0"),
                ("first", "1,13,0,2"),
                ("second", "1,47,0,3"),
            ],
        ),
        (
            "Actions",
            &[
                ("orphan", "1,11,0,UNBOUND,0,0,0,0,A"),
                ("linked", "1,11,0,LINKED,0,0,0,0,A"),
                (
                    "first",
                    "3,53,0,orphan,0,0,0,0,A,22,0,orphan,0,0,0,0,A,22,0,linked,0,0,0,0,A",
                ),
                ("second", "2,53,0,linked,0,0,0,0,A,22,0,linked,0,0,0,0,A"),
            ],
        ),
    ]));
    mission.advance(15);
    mission.advance(30);
    assert!(mission.texts.is_empty());
    mission.advance(45);
    assert_eq!(mission.texts, ["LINKED"]);
    mission.advance(60);
    assert_eq!(
        mission.triggers[2].execution_count, 2,
        "force keeps the tag alive"
    );
    assert_eq!(mission.triggers[0].execution_count, 0);
}

#[test]
fn unregistered_timer_never_arms_or_runs_without_a_tags_section() {
    let m = sections(&[
        ("Triggers", &[("unused", "A,<none>,n,0,1,1,1,0")]),
        ("Events", &[("unused", "1,51,0,1")]),
        ("Actions", &[("unused", "1,46,0,0,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&m);
    assert!(!mission.delays.needs_draw());
    mission.advance(100);
    assert!(!mission.input_locked());
}

#[test]
fn enable_disable_force_and_local_variable_gate() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "4,E2")]),
        ("TeamTypes", &[("0", "enemy")]),
        (
            "enemy",
            &[("House", "Soviets"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("VariableNames", &[("3", "flag,0")]),
        (
            "Tags",
            &[
                ("ta", "0,a,armed"),
                ("tb", "0,b,body"),
                ("tc", "0,c,control"),
            ],
        ),
        (
            "Triggers",
            &[
                // Initially disabled body.
                ("body", "Soviets,<none>,body,1,1,1,1,0"),
                // Controller: when local 3 set, enable body then force it.
                ("control", "Greece,<none>,ctrl,0,1,1,1,0"),
                // Arm: set local 3 after one second.
                ("armed", "Greece,<none>,arm,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("body", "1,36,0,3"), // LocalIsSet 3
                ("control", "1,36,0,3"),
                ("armed", "1,47,0,1"),
            ],
        ),
        (
            "Actions",
            &[
                ("body", &action_line(7, "enemy", "A")),
                ("control", "2,53,0,body,0,0,0,0,A,22,0,body,0,0,0,0,A"),
                // Real map layout: kind,P1,P2… — LocalSet index is P2 (params[1]).
                ("armed", "1,56,0,3,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(0).is_empty());
    // Arm retires, advancing past the disabled body and into control.
    assert!(mission.advance(14).is_empty());
    let got = mission.advance(15);
    // control enables+forces body → reinforcement
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].count, 4);
    assert_eq!(got[0].type_id, "E2");
    // Forcing the body did not retire its own tag. It polls once next step.
    assert_eq!(mission.advance(16).len(), 1);
    assert!(mission.advance(17).is_empty());
}

#[test]
fn local_set_clear_read_p2_and_reject_illegal_indexes() {
    // Real layout 1,56,0,47,… writes locals[47]; artificial 1,56,47,0,… must not.
    let set_secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("VariableNames", &[("47", "flag,0")]),
        ("Tags", &[("ts", "0,n,set"), ("tw", "0,n,wrong")]),
        (
            "Triggers",
            &[
                ("set", "Greece,<none>,n,0,1,1,1,0"),
                ("wrong", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("set", "1,8,0,0"), ("wrong", "1,47,0,1")]),
        (
            "Actions",
            &[
                ("set", "1,56,0,47,0,0,0,0,A"),
                // ElapsedScenarioTime 1s so wrong runs after set; P1 holds 47 by mistake.
                ("wrong", "1,56,47,0,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&set_secs);
    assert!(!mission.locals.get(&47).copied().unwrap_or(false));
    let _ = mission.advance(0);
    assert!(
        mission.locals.get(&47).copied().unwrap_or(false),
        "LocalSet must read P2"
    );
    // wrong trigger still blocked by elapsed gate.
    assert!(!mission.locals.get(&0).copied().unwrap_or(false));
    let _ = mission.advance(16);
    // Wrong layout writes params[1]=0, never 47-from-P1.
    assert!(mission.locals.get(&0).copied().unwrap_or(false));
    assert!(mission.locals.get(&47).copied().unwrap_or(false));

    let clear_secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("VariableNames", &[("47", "flag,1")]),
        ("Tags", &[("tc", "0,n,clear"), ("tg", "0,n,gate")]),
        (
            "Triggers",
            &[
                ("clear", "Greece,<none>,n,0,1,1,1,0"),
                ("gate", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("clear", "1,36,0,47"), ("gate", "1,37,0,47")]),
        (
            "Actions",
            &[
                ("clear", "1,57,0,47,0,0,0,0,A"),
                ("gate", "1,11,0,CLEARED,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut cleared = Mission::new(&clear_secs);
    assert!(cleared.locals.get(&47).copied().unwrap_or(false));
    let _ = cleared.advance(0);
    // Clearing is immediate. The adjacent one-shot runs on the next pass.
    assert!(!cleared.locals.get(&47).copied().unwrap_or(false));
    assert!(!cleared.texts.iter().any(|t| t == "CLEARED"));
    cleared.advance(1);
    assert!(cleared.texts.iter().any(|t| t == "CLEARED"));

    let bad_secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("tn", "0,n,neg"), ("tg", "0,n,garbage")]),
        (
            "Triggers",
            &[
                ("neg", "Greece,<none>,n,0,1,1,1,0"),
                ("garbage", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("neg", "1,8,0,0"), ("garbage", "1,8,0,0")]),
        (
            "Actions",
            &[
                ("neg", "1,56,0,-3,0,0,0,0,A"),
                ("garbage", "1,56,0,abc,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut bad = Mission::new(&bad_secs);
    let _ = bad.advance(0);
    assert!(!bad.locals.contains_key(&0));
    assert!(bad.locals.values().all(|&v| !v));
}

#[test]
fn global_set_clear_independent_of_locals_and_other_missions() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("VariableNames", &[("5", "localFlag,0")]),
        (
            "Tags",
            &[
                ("ta", "0,n,arm"),
                ("tb", "0,n,when_set"),
                ("tc", "0,n,after_clear"),
            ],
        ),
        (
            "Triggers",
            &[
                ("arm", "Greece,<none>,n,0,1,1,1,0"),
                ("when_set", "Greece,<none>,n,0,1,1,1,0"),
                ("after_clear", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("arm", "1,8,0,0"),
                ("when_set", "1,27,0,5"),
                ("after_clear", "1,28,0,5"),
            ],
        ),
        (
            "Actions",
            &[
                // GlobalSet P2=5 plus LocalSet P2=5 — distinct stores.
                ("arm", "2,28,0,5,0,0,0,0,A,56,0,5,0,0,0,0,A"),
                ("when_set", "2,11,0,GSET,0,0,0,0,A,29,0,5,0,0,0,0,A"),
                ("after_clear", "1,11,0,GCLEAR,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(!mission.globals.get(&5).copied().unwrap_or(false));
    let _ = mission.advance(0);
    assert!(mission.globals.get(&5).copied().unwrap_or(false));
    assert!(mission.texts.is_empty());
    mission.advance(1);
    assert!(mission.texts.iter().any(|t| t == "GSET"));
    assert!(!mission.texts.iter().any(|t| t == "GCLEAR"));
    assert!(!mission.globals.get(&5).copied().unwrap_or(false));
    mission.advance(2);
    assert!(mission.texts.iter().any(|t| t == "GCLEAR"));
    assert!(!mission.globals.get(&5).copied().unwrap_or(false));
    assert!(
        mission.locals.get(&5).copied().unwrap_or(false),
        "GlobalClear must not touch locals"
    );

    let other = Mission::new(&secs);
    assert!(
        !other.globals.get(&5).copied().unwrap_or(false),
        "globals must not leak across Mission instances"
    );
    assert!(!other.locals.get(&5).copied().unwrap_or(false));
}

#[test]
fn unknown_event_blocks_even_with_any_event_or_timer() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,DOG")]),
        ("TeamTypes", &[("0", "ok")]),
        (
            "ok",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t1", "0,n,mixed"), ("t2", "0,n,timed")]),
        (
            "Triggers",
            &[
                ("mixed", "Greece,<none>,n,0,1,1,1,0"),
                ("timed", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        // Unsupported 99 must not be ignored beside AnyEvent or ElapsedTime.
        (
            "Events",
            &[("mixed", "2,99,0,0,8,0,0"), ("timed", "2,99,0,0,13,0,1")],
        ),
        (
            "Actions",
            &[
                ("mixed", &action_line(7, "ok", "A")),
                ("timed", &action_line(7, "ok", "A")),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(0).is_empty());
    assert!(mission.advance(16).is_empty());
}

#[test]
fn missing_taskforce_and_malformed_trigger_lines_are_skipped() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,DOG")]),
        ("TeamTypes", &[("0", "ok"), ("1", "bad")]),
        (
            "ok",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "bad",
            &[
                ("House", "Greece"),
                ("TaskForce", "missing"),
                ("Waypoint", "A"),
            ],
        ),
        ("Tags", &[("t1", "0,n,good"), ("t2", "0,n,broken")]),
        (
            "Triggers",
            &[
                ("good", "Greece,<none>,n,0,1,1,1,0"),
                ("broken", "nope"), // malformed
            ],
        ),
        ("Events", &[("good", "1,8,0,0")]),
        (
            "Actions",
            &[("good", "2,7,0,bad,0,0,0,0,A,7,0,ok,0,0,0,0,A")],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "DOG");
}

#[test]
fn relative_timer_starts_when_enabled_and_force_depth_is_bounded() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,SHAD")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t0", "0,n,late"), ("t1", "0,n,loop")]),
        (
            "Triggers",
            &[
                ("late", "Greece,<none>,n,1,1,1,1,0"), // disabled; event 13 relative
                ("loop", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("late", "1,13,0,1"), ("loop", "1,8,0,0")]),
        (
            "Actions",
            &[
                ("late", &action_line(7, "tm", "A")),
                // Mutual force terminates at the same-tick latch.
                ("loop", "2,22,0,loop,0,0,0,0,A,53,0,late,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let _ = mission.advance(0); // enables late via loop force chain; no arrival yet
    assert!(mission.advance(14).is_empty());
    let got = mission.advance(15);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "SHAD");
}

#[test]
fn alphabetic_waypoint_codec_matches_catalog() {
    assert_eq!(parse_alpha_waypoint("A"), Some(0));
    assert_eq!(parse_alpha_waypoint("Z"), Some(25));
    assert_eq!(parse_alpha_waypoint("AA"), Some(26));
    assert_eq!(parse_alpha_waypoint("AB"), Some(27));
}

fn sight_action(kind: u32, waypoint_p2: &str) -> String {
    // Real maps store reveal/unreveal waypoint in P2 (params[1]), e.g. 1,17,0,99,0,0,0,0,A
    format!("1,{kind},0,{waypoint_p2},0,0,0,0,A")
}

fn sight_mission(actions: &str) -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        // Waypoint 5 → (8,7); 26/AA → (30,20)
        ("Waypoints", &[("5", "7008"), ("26", "20030")]),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", actions)]),
    ]);
    Mission::new(&secs)
}

#[test]
fn reveal_map_and_reshroud_queue_global_sight_effects() {
    let mut mission = sight_mission("2,16,0,0,0,0,0,0,A,51,0,0,0,0,0,0,A");
    assert!(mission.advance(0).is_empty());
    let effects = mission.drain_sight();
    assert_eq!(effects, vec![SightEffect::RevealAll, SightEffect::Reset]);
    assert!(mission.drain_sight().is_empty());
}

#[test]
fn waypoint_radius_obeys_scenario_overrides_and_zero() {
    let rules = sections(&[("General", &[("RevealTriggerRadius", "9")])]);
    for (value, radius) in [("", 9), ("4", 4), ("0", 0), ("17", 10)] {
        let map = sections(&[
            ("General", &[("revealtriggerradius", value)]),
            ("Waypoints", &[("5", "7008")]),
            ("Tags", &[("tag", "0,n,start")]),
            ("Triggers", &[("start", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("start", "1,8,0,0")]),
            ("Actions", &[("start", "1,17,0,5,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::with_rules(&map, Some(&rules), "normal");
        mission.advance(0);
        let effects = mission.drain_sight();
        if radius == 0 {
            assert!(effects.is_empty());
        } else {
            assert_eq!(effects, vec![SightEffect::Waypoint { x: 8, y: 7, radius }]);
        }
    }
}

#[test]
fn reveal_around_and_zone_use_waypoint_p2_but_only_around_uses_trigger_radius() {
    let mut mission = sight_mission("2,17,0,5,0,0,0,0,A,18,0,26,0,0,0,0,A");
    assert!(mission.advance(0).is_empty());
    assert_eq!(
        mission.drain_sight(),
        vec![
            SightEffect::Waypoint {
                x: 8,
                y: 7,
                radius: 5
            },
            SightEffect::Zone { x: 30, y: 20 },
        ]
    );
}

#[test]
fn unreveal_around_waypoint_queues_hide_and_skips_unknown_wp() {
    let mut mission = sight_mission("2,101,0,5,0,0,0,0,A,101,0,99,0,0,0,0,A");
    assert!(mission.advance(0).is_empty());
    assert_eq!(
        mission.drain_sight(),
        vec![SightEffect::Hide {
            x: 8,
            y: 7,
            radius: 5
        }]
    );
}

#[test]
fn sight_effects_accumulate_until_drained_across_advances() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("Tags", &[("t0", "0,n,first"), ("t1", "2,n,pulse")]),
        (
            "Triggers",
            &[
                ("first", "Greece,<none>,n,0,1,1,1,0"),
                ("pulse", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("first", "1,8,0,0"), ("pulse", "1,13,0,1")]),
        (
            "Actions",
            &[
                ("first", "1,16,0,0,0,0,0,0,A"),
                ("pulse", "1,17,0,0,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let _ = mission.advance(0);
    assert_eq!(mission.drain_sight(), vec![SightEffect::RevealAll]);
    assert!(mission.advance(16).is_empty());
    assert_eq!(
        mission.drain_sight(),
        vec![SightEffect::Waypoint {
            x: 1,
            y: 1,
            radius: 5
        }]
    );
}

#[test]
fn alpha_waypoint_in_p2_resolves_like_numeric() {
    let mut mission = sight_mission(&sight_action(17, "AA"));
    assert!(mission.advance(0).is_empty());
    assert_eq!(
        mission.drain_sight(),
        vec![SightEffect::Waypoint {
            x: 30,
            y: 20,
            radius: 5
        }]
    );
}

fn end_action(kind: u32, house_id: &str) -> String {
    format!("1,{kind},0,{house_id},0,0,0,0,A")
}

fn two_house_mission(actions: &str) -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
        ),
        (
            "GoodGuy",
            &[("Country", "Greeks"), ("Allies", "Greece,GoodGuy")],
        ),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        (
            "Houses",
            &[("0", "Greece"), ("1", "Soviets"), ("2", "GoodGuy")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", actions)]),
    ]);
    Mission::new(&secs)
}

#[test]
fn winner_is_player_house_sets_status_zero() {
    let mut mission = two_house_mission(&end_action(1, "0"));
    assert_eq!(mission.status().winner, None);
    let _ = mission.advance(0);
    assert_eq!(mission.status().winner, Some(0));
}

#[test]
fn winner_is_enemy_house_is_player_loss() {
    let mut mission = two_house_mission(&end_action(1, "1"));
    let _ = mission.advance(0);
    assert_eq!(mission.status().winner, Some(1));
}

#[test]
fn loser_is_enemy_is_player_win_until_the_enemy_wins() {
    for (actions, winner) in [
        ("1,2,0,1,0,0,0,0,A", Some(0)),
        ("2,2,0,1,0,0,0,0,A,1,0,1,0,0,0,0,A", Some(1)),
    ] {
        let mut mission = two_house_mission(actions);
        let _ = mission.advance(0);
        assert_eq!(mission.status().winner, winner);
    }
}

#[test]
fn only_the_players_own_house_shares_the_named_result() {
    // GoodGuy is allied with Basic.Player, but its result is the opposite one.
    for (action, winner) in [(1, Some(1)), (2, Some(0))] {
        let mut mission = two_house_mission(&end_action(action, "2"));
        let _ = mission.advance(0);
        assert_eq!(mission.status().winner, winner);
    }
}

#[test]
fn declared_results_lock_input_and_only_a_loss_replaces_a_win() {
    let end = |actions: &str| {
        let mut mission = two_house_mission(actions);
        let _ = mission.advance(0);
        assert!(mission.input_locked());
        let ending = mission.ending().unwrap();
        (ending.won, ending.due(89, 90), ending.due(90, 90))
    };
    // Naming a house leaves time to savour the result.
    assert_eq!(end("1,1,0,0,0,0,0,0,A"), (true, false, true));
    assert_eq!(end("1,2,0,0,0,0,0,0,A"), (false, false, true));
    // Declaring it outright does not.
    assert_eq!(end("1,67,0,0,0,0,0,0,A"), (true, true, true));
    assert_eq!(end("1,68,0,0,0,0,0,0,A"), (false, true, true));
    // A forced end is a win unless a result exists already.
    assert_eq!(end("1,69,0,0,0,0,0,0,A"), (true, false, true));
    assert_eq!(
        end("2,2,0,0,0,0,0,0,A,69,0,0,0,0,0,0,A"),
        (false, false, true)
    );
    assert_eq!(
        end("2,1,0,0,0,0,0,0,A,2,0,0,0,0,0,0,A"),
        (false, false, true)
    );
    assert_eq!(
        end("2,2,0,0,0,0,0,0,A,1,0,0,0,0,0,0,A"),
        (false, false, true)
    );
}

#[test]
fn global_variables_pass_to_the_next_mission() {
    let mut first = two_house_mission("3,28,0,13,0,0,0,0,A,28,0,12,0,0,0,0,A,29,0,12,0,0,0,0,A");
    let _ = first.advance(0);
    assert_eq!(first.globals(), 1 << 13);
    let mut next = two_house_mission("1,28,0,49,0,0,0,0,A");
    next.carry_globals(first.globals());
    let _ = next.advance(0);
    assert_eq!(next.globals(), 1 << 13 | 1 << 49);
    assert_eq!(two_house_mission("0").globals(), 0);
}

#[test]
fn text_trigger_keeps_last_six_keys_and_bumps_revision() {
    let keys: Vec<String> = (0..8).map(|i| format!("TXT_{i}")).collect();
    let mut parts = vec!["8".to_string()];
    for key in &keys {
        parts.push(format!("11,0,{key},0,0,0,0,A"));
    }
    let actions = parts.join(",");
    let mut mission = two_house_mission(&actions);
    assert_eq!(mission.status().revision, 0);
    let _ = mission.advance(0);
    let st = mission.status();
    assert_eq!(st.revision, 8);
    assert_eq!(st.draw_revision, 0);
    let _ = mission.advance(0);
    assert_eq!(mission.status().draw_revision, 0);
    let _ = mission.advance(1);
    assert_eq!(mission.status().draw_revision, 8);
    assert_eq!(
        st.texts,
        vec![
            "TXT_2".to_owned(),
            "TXT_3".to_owned(),
            "TXT_4".to_owned(),
            "TXT_5".to_owned(),
            "TXT_6".to_owned(),
            "TXT_7".to_owned(),
        ]
    );
}

#[test]
fn factory_handoffs_precede_house_notifications_and_run_once_per_step() {
    let mut mission = Mission::new(&sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Greece", &[("Country", "Greeks")]),
        ("Tags", &[("watch", "0,Check,air")]),
        ("Triggers", &[("air", "Greece,<none>,Air,0,1,1,1,0")]),
        ("Events", &[("air", "1,22,0,0")]),
    ]));
    let rules = sections(&[("AircraftTypes", &[("1", "JET")])]);
    mission.configure_world(Some(&rules), &BTreeMap::new());
    let slot = mission.house_slot("Greece").unwrap() as usize;
    let mut steps = Vec::new();
    for tick in [7, 8, 8, 9] {
        mission.advance_with(
            tick,
            &mut steps,
            |_, _, _| {},
            |seen, m| {
                seen.push(tick);
                if tick == 8 {
                    m.world
                        .record_product(slot, rera21_sim::battle::KIND_TANK, "JET");
                }
            },
        );
        if tick == 8 {
            assert_eq!(
                mission.triggers[mission.by_id["AIR"]].last_executed_tick,
                Some(8)
            );
        }
    }
    assert_eq!(steps, [7, 8, 9]);

    let mut empty = Mission::new(&sections(&[]));
    let mut visits = 0;
    empty.advance_with(1, &mut visits, |_, _, _| {}, |n, _| *n += 1);
    assert_eq!(visits, 1);
}

#[test]
fn a_production_condition_does_not_hide_countdown_expiry_between_house_visits() {
    let mut m = Mission::new(&sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Greece", &[("Country", "Greeks")]),
        ("Tags", &[("a", "0,Arm,arm"), ("b", "2,Check,check")]),
        (
            "Triggers",
            &[
                ("arm", "Greece,<none>,Arm,0,1,1,1,0"),
                ("check", "Greece,<none>,Check,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[("arm", "1,8,0,0"), ("check", "2,19,0,0,14,0,0")],
        ),
        ("Actions", &[("arm", "1,27,0,1,0,0,0,0,A")]),
    ]));
    let rules = sections(&[("BuildingTypes", &[("0", "POST")])]);
    m.configure_world(Some(&rules), &BTreeMap::new());
    let owner = m.house_slot("Greece").unwrap() as usize;
    m.advance(0);
    m.world.record_product(owner, KIND_BASE, "POST");
    m.advance(8);
    m.advance(TICKS_PER_SECOND);
    m.advance(16);
    assert_eq!(
        m.triggers[m.by_id["CHECK"]].last_executed_tick,
        Some(TICKS_PER_SECOND)
    );
}

#[test]
fn mission_timer_set_stop_extend_and_event14() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "Tags",
            &[("t0", "0,n,arm"), ("t1", "0,n,pause"), ("t2", "0,n,done")],
        ),
        (
            "Triggers",
            &[
                ("arm", "Greece,<none>,n,0,1,1,1,0"),
                ("pause", "Greece,<none>,n,0,1,1,1,0"),
                ("done", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("arm", "1,8,0,0"),
                ("pause", "1,47,0,1"),
                ("done", "1,14,0,0"),
            ],
        ),
        (
            "Actions",
            &[
                // Set 3s (which starts it), name it, then stop immediately.
                (
                    "arm",
                    "3,27,0,3,0,0,0,0,A,103,0,TIMER_KEY,0,0,0,0,A,24,0,0,0,0,0,0,A",
                ),
                // At 1s: start again and extend +1 → 4s from the frozen 3s value.
                ("pause", "2,23,0,0,0,0,0,0,A,25,0,1,0,0,0,0,A"),
                ("done", &action_line(7, "tm", "A")),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let _ = mission.advance(0);
    let st = mission.status();
    assert_eq!(st.timer_label.as_deref(), Some("TIMER_KEY"));
    assert_eq!(st.timer_seconds, None);
    assert!(st.winner.is_none());

    // Stopped: hidden, and simulation time alone must not expire or shrink it.
    assert!(mission.advance(14).is_empty());
    assert_eq!(mission.status().timer_seconds, None);

    // pause at tick 15: start + extend → 4 seconds, then run down.
    assert!(mission.advance(15).is_empty());
    assert_eq!(mission.status().timer_seconds, Some(4));
    let expire_at = 15 + 15 * 4;
    assert!(mission.advance(expire_at - 1).is_empty());
    assert_eq!(mission.status().timer_seconds, Some(0));
    let got = mission.advance(expire_at);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "E1");
    // The step that reports the expiry also takes the countdown away.
    assert_eq!(mission.status().timer_seconds, None);
}

#[test]
fn changing_a_stopped_countdown_sets_it_going_again() {
    let mut c = Countdown::default();
    assert!(!c.expired(9));
    c.run(10, 0, 5);
    assert_eq!((c.remaining(5), c.remaining(20)), (150, 135));
    c.stop(20);
    assert_eq!((c.since, c.remaining(900)), (None, 135));
    c.start(900);
    c.start(905);
    assert_eq!(c.remaining(910), 125);
    c.stop(910);
    // Extending or shortening a stopped countdown sets it going again.
    c.run(2, c.remaining(950), 950);
    assert_eq!((c.since, c.remaining(951)), (Some(950), 154));
    c.run(-60, c.remaining(951), 951);
    assert!(c.expired(951));
    c.run(i64::MAX, 0, 0);
    assert_eq!(c.remaining(0), u32::MAX);
}

#[test]
fn shortening_a_stopped_timer_shows_and_runs_it_again() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("t0", "0,n,arm"), ("t1", "0,n,cut")]),
        (
            "Triggers",
            &[
                ("arm", "Greece,<none>,n,0,1,1,1,0"),
                ("cut", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("arm", "1,8,0,0"), ("cut", "1,47,0,1")]),
        (
            "Actions",
            &[
                // Name, set 5s, stop, and show text — a stopped timer keeps its time.
                (
                    "arm",
                    "4,103,0,OLD,0,0,0,0,A,27,0,5,0,0,0,0,A,24,0,0,0,0,0,0,A,11,0,HELLO,0,0,0,0,A",
                ),
                ("cut", "1,26,0,2,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let _ = mission.advance(0);
    assert_eq!(mission.status().texts, vec!["HELLO".to_string()]);
    assert_eq!(mission.status().revision, 1);
    assert_eq!(mission.status().timer_seconds, None);
    // Setting a countdown drops the text of the previous one.
    assert_eq!(mission.status().timer_label, None);
    let _ = mission.advance(16);
    assert_eq!(mission.status().timer_seconds, Some(3));
    let _ = mission.advance(16 + 45);
    assert_eq!(mission.status().timer_seconds, None);
}

fn pop_unit(id: u32, side: u8, kind: u8, hp: i32) -> Unit {
    Unit {
        id,
        side,
        x: 0,
        y: 0,
        hp,
        kind,
    }
}

/// Houses.0=Player vs Countries.0=ExtraCountry — LoserIs(0) must hit the player house.
fn houses_vs_countries_sections(events: &str, actions: &str) -> Sections {
    sections(&[
        ("Basic", &[("Player", "Player")]),
        ("Player", &[("Country", "Americans"), ("Allies", "Player")]),
        (
            "ExtraCountry",
            &[("Country", "ExtraCountry"), ("Allies", "ExtraCountry")],
        ),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        (
            "Houses",
            &[("0", "Player"), ("1", "Soviets"), ("2", "ExtraCountry")],
        ),
        (
            "Countries",
            &[("0", "ExtraCountry"), ("1", "Americans"), ("2", "Russians")],
        ),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Soviets"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]), // Global conditions have no object attachment.
        ("Triggers", &[("trig", "Player,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", events)]),
        ("Actions", &[("trig", actions)]),
    ])
}

#[test]
fn houses_id_outranks_countries_for_loser_is() {
    // Timer-only LoserIs(0): Countries.0 is ExtraCountry, but Houses.0 is Player.
    let secs = houses_vs_countries_sections("1,13,0,1", &end_action(2, "0"));
    let mut mission = Mission::new(&secs);
    mission.observe_population(
        &[pop_unit(
            1,
            SIDE_PLAYER,
            rera21_sim::battle::KIND_INFANTRY,
            100,
        )],
        0,
    );
    assert!(mission.advance(0).is_empty());
    assert_eq!(mission.status().winner, None);
    let _ = mission.advance(16);
    // LoserIs(Player) → player loss.
    assert_eq!(mission.status().winner, Some(1));
}

#[test]
fn destroyed_all_and_timer_wait_until_house_cleared() {
    // Real map form: Events=2,11,0,0,13,0,1 with LoserIs(0).
    let secs = houses_vs_countries_sections("2,11,0,0,13,0,1", &end_action(2, "0"));
    let mut mission = Mission::new(&secs);
    mission.register_owner(1, "Player");
    mission.register_owner(2, "Player");
    let living = [
        pop_unit(1, SIDE_PLAYER, rera21_sim::battle::KIND_INFANTRY, 100),
        pop_unit(2, SIDE_PLAYER, rera21_sim::battle::KIND_BASE, 800),
    ];
    mission.observe_population(&living, 0);
    assert!(mission.advance(0).is_empty());
    // Timer alone must not settle while the player still has objects.
    mission.observe_population(&living, 0);
    assert!(mission.advance(16).is_empty());
    assert_eq!(mission.status().winner, None);

    // Clear population → DestroyedAll(0) + elapsed timer → LoserIs.
    mission.observe_population(&[], 0);
    let got = mission.advance(17);
    assert!(got.is_empty());
    assert_eq!(mission.status().winner, Some(1));
}

#[test]
fn empty_house_is_clear_before_its_first_unit_but_missing_house_is_not() {
    for (id, winner) in [(0, Some(1)), (99, None)] {
        let events = format!("3,9,0,{id},10,0,{id},11,0,{id}");
        let secs = houses_vs_countries_sections(&events, &end_action(2, "0"));
        let mut mission = Mission::new(&secs);
        mission.observe_population(&[], 0);
        assert!(mission.advance(0).is_empty());
        assert_eq!(mission.status().winner, winner);
    }
}

#[test]
fn population_counts_vehicles_including_fliers_but_excludes_aircraft() {
    let secs = houses_vs_countries_sections("1,11,0,0", &end_action(2, "0"));
    let mut mission = Mission::new(&secs);
    let rules = sections(&[
        ("AircraftTypes", &[("0", "PLANE")]),
        ("VehicleTypes", &[("0", "BLIMP")]),
        ("BLIMP", &[("ConsideredAircraft", "yes")]),
    ]);
    mission.configure_world(Some(&rules), &BTreeMap::new());
    let u = pop_unit(1, SIDE_PLAYER, rera21_sim::battle::KIND_TANK, 100);
    for (tick, name) in ["BLIMP", "UNKNOWN", "plane"].into_iter().enumerate() {
        mission.observe_population_iter([&u].into_iter(), 0, |_| Some(name));
        mission.advance(tick as u32);
        assert_eq!(mission.status().winner, (tick == 2).then_some(1));
    }
}

#[test]
fn units_buildings_and_credits_conditions() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "Tags",
            &[
                ("tu", "0,n,units"),
                ("tb", "0,n,builds"),
                ("tc", "0,n,creds"),
            ],
        ),
        (
            "Triggers",
            &[
                ("units", "Greece,<none>,n,0,1,1,1,0"),
                ("builds", "Greece,<none>,n,0,1,1,1,0"),
                ("creds", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("units", "1,9,0,1"),    // DestroyedAllUnits Soviets
                ("builds", "1,10,0,1"),  // DestroyedAllBuildings Soviets
                ("creds", "1,12,0,500"), // CreditsExceed 500
            ],
        ),
        (
            "Actions",
            &[
                ("units", &action_line(7, "tm", "A")),
                ("builds", "1,11,0,BASES_GONE,0,0,0,0,A"),
                ("creds", "1,11,0,RICH,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    mission.register_owner(10, "Soviets");
    mission.register_owner(11, "Soviets");
    // Tank + base: neither destroy condition holds; credits still low.
    mission.observe_population(
        &[
            pop_unit(10, 1, rera21_sim::battle::KIND_TANK, 100),
            pop_unit(11, 1, rera21_sim::battle::KIND_BASE, 800),
        ],
        100,
    );
    assert!(mission.advance(0).is_empty());
    assert!(mission.status().texts.is_empty());

    // Clear units only → event 9 reinforce; buildings remain so event 10 waits.
    mission.observe_population(&[pop_unit(11, 1, rera21_sim::battle::KIND_BASE, 800)], 100);
    let got = mission.advance(1);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "E1");
    assert!(mission.status().texts.is_empty());

    // Clear buildings → event 10 text; credits still low.
    mission.observe_population(&[], 100);
    let _ = mission.advance(2);
    assert_eq!(mission.status().texts, vec!["BASES_GONE".to_string()]);

    // CreditsExceed strict >: 500 is not enough, 501 is.
    mission.observe_population(&[], 500);
    let _ = mission.advance(3);
    assert_eq!(mission.status().texts, vec!["BASES_GONE".to_string()]);
    mission.observe_population(&[], 501);
    let _ = mission.advance(4);
    assert_eq!(
        mission.status().texts,
        vec!["BASES_GONE".to_string(), "RICH".to_string()]
    );
}

#[test]
fn side0_defaults_to_basic_player_other_sides_not_guessed() {
    let secs = houses_vs_countries_sections("1,11,0,0", &end_action(2, "0"));
    let mut mission = Mission::new(&secs);
    // Unregistered side-0 counts as Player; unregistered enemy must not.
    mission.observe_population(
        &[
            pop_unit(1, SIDE_PLAYER, rera21_sim::battle::KIND_INFANTRY, 100),
            pop_unit(9, 1, rera21_sim::battle::KIND_INFANTRY, 100),
        ],
        0,
    );
    assert!(mission.advance(0).is_empty());
    assert_eq!(mission.status().winner, None);
    // Drop only the player unit — DestroyedAll(Player) fires even if orphan enemy remains.
    mission.observe_population(&[pop_unit(9, 1, rera21_sim::battle::KIND_INFANTRY, 100)], 0);
    let _ = mission.advance(1);
    assert_eq!(mission.status().winner, Some(1));
}

#[test]
fn destroy_then_timed_reinforce_still_spawns() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "2,HTK")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Soviets"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        // DestroyedAllUnits(Soviets) AND 1s timer → reinforce.
        ("Events", &[("trig", "2,9,0,1,13,0,1")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.register_owner(5, "Soviets");
    mission.observe_population(&[pop_unit(5, 1, rera21_sim::battle::KIND_INFANTRY, 50)], 0);
    assert!(mission.advance(0).is_empty());
    mission.observe_population(&[pop_unit(5, 1, rera21_sim::battle::KIND_INFANTRY, 50)], 0);
    assert!(mission.advance(16).is_empty());
    mission.observe_population(&[], 0);
    let got = mission.advance(17);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "HTK");
    assert_eq!(got[0].count, 2);
    assert_eq!(got[0].owner, "Soviets");
}

fn tech_mission(events: &str) -> (Mission, crate::rules::Rules) {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,CARRIER")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", events)]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ("AircraftTypes", &[("0", "CARRIER")]),
        ("CARRIER", &[("Strength", "100"), ("Cost", "1")]),
    ]);
    let rules = crate::rules::Rules::new(&secs);
    (Mission::new(&secs), rules)
}

#[test]
fn tech_type_absent_carrier_reinforces_when_none_live() {
    // Real map form: Events=1,61,2,0,CARRIER
    let (mut mission, rules) = tech_mission("1,61,2,0,CARRIER");
    mission.observe_types(Some(&rules), std::iter::empty());
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "CARRIER");
}

#[test]
fn tech_type_absent_does_not_fire_while_carrier_lives() {
    let (mut mission, rules) = tech_mission("1,61,2,0,CARRIER");
    mission.observe_types(Some(&rules), ["CARRIER"].into_iter());
    assert!(mission.advance(0).is_empty());
}

#[test]
fn tech_type_unknown_never_fires_exists_or_absent() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("ta", "0,n,abs"), ("te", "0,n,ex")]),
        (
            "Triggers",
            &[
                ("abs", "Greece,<none>,n,0,1,1,1,0"),
                ("ex", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[("abs", "1,61,2,0,MISSING"), ("ex", "1,60,2,1,MISSING")],
        ),
        (
            "Actions",
            &[
                ("abs", &action_line(7, "tm", "A")),
                ("ex", &action_line(7, "tm", "A")),
            ],
        ),
        ("InfantryTypes", &[("0", "E1")]),
        ("E1", &[("Strength", "100")]),
    ]);
    let rules = crate::rules::Rules::new(&secs);
    let mut mission = Mission::new(&secs);
    mission.observe_types(Some(&rules), std::iter::empty());
    assert!(mission.advance(0).is_empty());
    mission.observe_types(Some(&rules), ["MISSING"].into_iter());
    assert!(mission.advance(1).is_empty());
}

#[test]
fn tech_type_exists_counts_globally_across_sides() {
    let (mut mission, rules) = tech_mission("1,60,2,2,CARRIER");
    // One each side — global tally must reach 2.
    mission.observe_types(Some(&rules), ["CARRIER", "carrier"].into_iter());
    let got = mission.advance(0);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "CARRIER");
}

#[test]
fn tech_type_exists_requires_at_least_one_even_when_p2_zero() {
    let (mut mission, rules) = tech_mission("1,60,2,0,CARRIER");
    mission.observe_types(Some(&rules), std::iter::empty());
    assert!(mission.advance(0).is_empty());
    mission.observe_types(Some(&rules), ["CARRIER"].into_iter());
    assert_eq!(mission.advance(1).len(), 1);
}

#[test]
fn tech_type_param_kind_two_does_not_squeeze_following_event() {
    // type string must not steal tokens from the next event (AnyEvent → reinforce).
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "2,61,2,0,CARRIER,8,0,0")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
        ("AircraftTypes", &[("0", "CARRIER")]),
        ("CARRIER", &[("Strength", "100")]),
    ]);
    let rules = crate::rules::Rules::new(&secs);
    let mut mission = Mission::new(&secs);
    // CARRIER present → event 61 false → AND AnyEvent must not fire.
    mission.observe_types(Some(&rules), ["CARRIER"].into_iter());
    assert!(mission.advance(0).is_empty());
    // Clear CARRIER → both events true → reinforce.
    mission.observe_types(Some(&rules), std::iter::empty());
    assert_eq!(mission.advance(1).len(), 1);
}

#[test]
fn parse_events_rejects_oversized_count_before_allocate() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        // Claim 999 events with almost no tokens — must not allocate / fire.
        ("Events", &[("trig", "999,8,0,0")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(0).is_empty());
}

#[test]
fn parse_actions_rejects_oversized_count_before_allocate() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        // Claim 999 actions with one action's worth of tokens.
        ("Actions", &[("trig", "999,7,0,tm,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(mission.advance(0).is_empty());
}

#[test]
fn observe_types_without_rules_keeps_conditions_false() {
    let (mut mission, _rules) = tech_mission("1,61,2,0,CARRIER");
    mission.observe_types(None, std::iter::empty());
    assert!(mission.advance(0).is_empty());
}

#[test]
fn credits_below_strict_less_than_threshold() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,creds")]),
        ("Triggers", &[("creds", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("creds", "1,52,0,500")]), // CreditsBelow 500
        ("Actions", &[("creds", "1,11,0,POOR,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    // Equal must not fire; strict < only.
    mission.observe_population(&[], 500);
    assert!(mission.advance(0).is_empty());
    assert!(mission.status().texts.is_empty());
    mission.observe_population(&[], 499);
    let _ = mission.advance(1);
    assert_eq!(mission.status().texts, vec!["POOR".to_string()]);
}

#[test]
fn unresolved_house_world_enter_does_not_fire() {
    // Event 1 with house id 99 missing from Houses — must stay false even with AnyEvent AND.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "2,1,0,99,8,0,0")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    let battle = rera21_sim::battle::Battle::new(4, 4, Vec::new(), vec![false; 16]);
    mission.observe_population(&[], 0);
    mission.observe_world(&battle, |_| None);
    assert!(mission.advance(0).is_empty());
}

#[test]
fn building_exists_unresolved_owner_house_blocks() {
    // Trigger house "Ghost" is not in house_pop_index → event 32 must not fire.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Ghost,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,32,0,0")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    let battle = rera21_sim::battle::Battle::new(4, 4, Vec::new(), vec![false; 16]);
    mission.observe_population(&[], 0);
    mission.observe_world(&battle, |_| None);
    assert!(mission.advance(0).is_empty());
}

#[test]
fn world_pulse_and_timer_require_both_gates() {
    // EnteredBy(any house) AND 1s timer — timer alone must not reinforce.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "2,1,0,-1,13,0,1")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    let battle = rera21_sim::battle::Battle::new(4, 4, Vec::new(), vec![false; 16]);
    mission.observe_population(&[], 0);
    mission.observe_world(&battle, |_| None);
    assert!(mission.advance(0).is_empty());
    mission.observe_population(&[], 0);
    mission.observe_world(&battle, |_| None);
    // No enter pulse → timer expiry alone must not fire.
    assert!(mission.advance(16).is_empty());
}

#[test]
fn unknown_event_still_blocks_with_world_sibling() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        // Unknown 99 AND AnyEvent — must never reinforce.
        ("Events", &[("trig", "2,99,0,0,8,0,0")]),
        ("Actions", &[("trig", &action_line(7, "tm", "A"))]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    assert!(mission.advance(0).is_empty());
}

fn cue_action(kind: u32, p2: &str, p7: &str) -> String {
    format!("1,{kind},0,{p2},0,0,0,0,{p7}")
}

fn cue_mission(actions: &str) -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001"), ("5", "7008")]),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", actions)]),
    ]);
    Mission::new(&secs)
}

#[test]
fn presentation_cues_emit_on_fire_and_keep_seq_across_frames() {
    // Tick 0: sound + speech; later relative timer fires camera at P7.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001"), ("5", "7008")]),
        ("Tags", &[("t0", "0,n,now"), ("t1", "0,n,later")]),
        (
            "Triggers",
            &[
                ("now", "Greece,<none>,n,0,1,1,1,0"),
                ("later", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("now", "1,8,0,0"), ("later", "1,13,0,1")]),
        (
            "Actions",
            &[
                ("now", "2,19,0,GUN13,0,0,0,0,A,21,0,EVA_QUAI,0,0,0,0,A"),
                ("later", &cue_action(48, "0", "5")),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    assert_eq!(mission.ending(), None);
    assert!(mission.status().cues.is_empty());
    let rev0 = mission.status().revision;
    let _ = mission.advance(0);
    let st0 = mission.status();
    assert_eq!(st0.cues.len(), 2);
    assert_eq!(st0.cues[0].seq, 1);
    assert_eq!(st0.cues[0].tick, 0);
    assert_eq!(st0.cues[0].kind, 19);
    assert_eq!(st0.cues[0].value, "GUN13");
    assert_eq!(st0.cues[0].x, None);
    assert_eq!(st0.cues[1].seq, 2);
    assert_eq!(st0.cues[1].kind, 21);
    assert_eq!(st0.cues[1].value, "EVA_QUAI");
    assert_eq!(st0.revision, rev0, "cues must not bump text_revision");
    let _ = mission.advance(14);
    assert_eq!(mission.status().cues.len(), 2);
    let _ = mission.advance(15);
    let st1 = mission.status();
    assert_eq!(st1.cues.len(), 3);
    assert_eq!(st1.cues[2].seq, 3);
    assert_eq!(st1.cues[2].tick, 15);
    assert_eq!(st1.cues[2].kind, 48);
    assert_eq!(st1.cues[2].x, Some(8));
    assert_eq!(st1.cues[2].y, Some(7));
    // Same snapshot again: seqs unchanged (no duplicate emission).
    assert_eq!(mission.status().cues[2].seq, 3);
}

#[test]
fn presentation_cues_skip_invalid_waypoint_and_disabled_trigger() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        (
            "Tags",
            &[("toff", "0,n,off"), ("ton", "0,n,on"), ("tbad", "0,n,bad")],
        ),
        (
            "Triggers",
            &[
                ("off", "Greece,<none>,n,1,1,1,1,0"),
                ("on", "Greece,<none>,n,0,1,1,1,0"),
                ("bad", "Greece,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[("off", "1,8,0,0"), ("on", "1,8,0,0"), ("bad", "1,8,0,0")],
        ),
        (
            "Actions",
            &[
                ("off", &cue_action(19, "NOSOUND", "A")),
                ("on", &cue_action(99, "AMB_BIRD", "A")),
                // 99 / 55 / 116 require P7; unknown wp must not emit.
                (
                    "bad",
                    "3,99,0,AMB_BIRD,0,0,0,0,99,55,0,1,0,0,0,0,ZZ,116,0,0,0,0,0,0,99",
                ),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let _ = mission.advance(0);
    let cues = mission.status().cues;
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].kind, 99);
    assert_eq!(cues[0].value, "AMB_BIRD");
    assert_eq!(cues[0].x, Some(1));
    assert_eq!(cues[0].y, Some(1));
}

#[test]
fn move_camera_never_uses_the_speed_as_a_missing_waypoint() {
    let mut mission = cue_mission(&cue_action(48, "0", "ZZ"));
    let _ = mission.advance(0);
    assert!(mission.status().cues.is_empty());
}

#[test]
fn presentation_cues_camera_falls_back_to_p2_and_restarts_seq() {
    // P7 none → fall back to P2 waypoint A → (1,1).
    let mut mission = cue_mission(&cue_action(112, "A", "<none>"));
    let _ = mission.advance(0);
    let cues = mission.status().cues;
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].seq, 1);
    assert_eq!(cues[0].kind, 112);
    assert_eq!(cues[0].x, Some(1));
    assert_eq!(cues[0].y, Some(1));

    // Fresh mission instance restarts seq at 1.
    let mut again = cue_mission(&cue_action(19, "GUN13", "A"));
    let _ = again.advance(0);
    assert_eq!(again.status().cues[0].seq, 1);
    assert_eq!(again.ending(), None);
}

#[test]
fn presentation_preserves_a_full_batch_and_blank_value_skips() {
    // Every cue remains available until the client presents this batch.
    let mut parts = Vec::with_capacity(33);
    for i in 0..33 {
        parts.push(format!("19,0,S{i},0,0,0,0,A"));
    }
    let actions = format!("33,{}", parts.join(","));
    let mut mission = cue_mission(&actions);
    let rev = mission.status().revision;
    let _ = mission.advance(0);
    let cues = mission.status().cues;
    assert_eq!(cues.len(), 33);
    assert_eq!(cues[0].seq, 1);
    assert_eq!(cues[0].value, "S0");
    assert_eq!(cues[32].seq, 33);
    assert_eq!(cues[32].value, "S32");
    assert_eq!(mission.status().revision, rev);
    mission.acknowledge_cues(32);
    assert_eq!(mission.status().cues[0].seq, 33);
    mission.acknowledge_cues(33);
    assert!(mission.status().cues.is_empty());

    // Empty / <none> sound must not emit and must not touch text_revision.
    let mut blank = cue_mission("2,19,0,,0,0,0,0,A,19,0,<none>,0,0,0,0,A");
    let rev_b = blank.status().revision;
    let _ = blank.advance(0);
    assert!(blank.status().cues.is_empty());
    assert_eq!(blank.status().revision, rev_b);
}

#[test]
fn discrete_destroy_disables_building_not_exists_before_fail() {
    // INI lists BuildingNotExists failure first; destroy pulse must still run first
    // and DisableTrigger it in the same tick so the mission does not lose.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("tf", "0,Fail,fail"), ("obj", "0,Kill,kill")]),
        (
            "Triggers",
            &[
                ("fail", "Greece,<none>,Fail,0,1,1,1,0"),
                ("kill", "Greece,<none>,Kill,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("fail", "1,57,0,0"), // BuildingNotExists index 0 (FACT)
                ("kill", "1,48,0,0"), // DestroyedByAnything on tagged target
            ],
        ),
        (
            "Actions",
            &[
                ("fail", &end_action(2, "0")),     // LoserIs(Player)
                ("kill", "1,54,0,fail,0,0,0,0,A"), // DisableTrigger fail
            ],
        ),
    ]);
    let rules = sections(&[("BuildingTypes", &[("0", "FACT")])]);
    let mut tags = BTreeMap::new();
    tags.insert("10".into(), "obj".into());

    let mut mission = Mission::new(&secs);
    mission.configure_world(Some(&rules), &tags);
    mission.register_owner(10, "Greece");

    let living = vec![pop_unit(10, SIDE_PLAYER, KIND_BASE, 800)];
    let mut battle = rera21_sim::battle::Battle::new(4, 4, living.clone(), vec![false; 16]);
    battle.set_campaign(true);
    mission.observe_population(&living, 0);
    mission.observe_world(&battle, |id| {
        if id == 10 {
            Some(("FACT", false))
        } else {
            None
        }
    });
    assert!(mission.advance(0).is_empty());
    assert_eq!(mission.status().winner, None);
    battle.clear_campaign_events();

    // Real script destroy: unsourced Destroyed raises 48; absence alone would not.
    battle.scenario_destroy(&[10]);
    assert!(
        battle.campaign_events().iter().any(|e| matches!(
            e,
            rera21_sim::battle::CampaignEvent::Destroyed {
                id: 10,
                attacker: 0
            }
        )),
        "scenario_destroy must record unsourced Destroyed"
    );
    mission.observe_population(&[], 0);
    mission.observe_world(&battle, |_| None);
    let _ = mission.advance(1);
    assert_eq!(
        mission.status().winner,
        None,
        "destroy must disable fail before BuildingNotExists can lose"
    );
}

#[test]
fn guidance_cues_41_114_115_and_reject_invalid() {
    let mut ok = cue_mission("3,41,0,0,0,0,0,0,A,114,0,2,0,0,0,0,A,115,0,GAPOWR,0,0,0,0,45");
    let _ = ok.advance(0);
    let cues = ok.status().cues;
    assert_eq!(cues.len(), 3);
    assert_eq!(cues[0].kind, 41);
    assert_eq!(cues[0].value, "0");
    assert_eq!(cues[0].x, Some(1));
    assert_eq!(cues[0].y, Some(1));
    assert_eq!(cues[0].duration, None);
    assert_eq!(cues[1].kind, 114);
    assert_eq!(cues[1].value, "2");
    assert_eq!(cues[1].x, None);
    assert_eq!(cues[2].kind, 115);
    assert_eq!(cues[2].value, "GAPOWR");
    assert_eq!(cues[2].duration, Some(45));

    // Invalid anim index / tab / blank name / zero duration → no flash duration.
    let mut bad = cue_mission(
        "4,41,0,-1,0,0,0,0,A,114,0,4,0,0,0,0,A,115,0,<none>,0,0,0,0,30,115,0,E1,0,0,0,0,0",
    );
    let _ = bad.advance(0);
    let cues = bad.status().cues;
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].kind, 115);
    assert_eq!(cues[0].value, "E1");
    assert_eq!(cues[0].duration, None);
}

#[test]
fn flash_actions_104_131_bind_once_without_raw_cues() {
    let mut mission = cue_mission("2,104,0,tm,0,0,0,0,20,131,0,GAPOWR,0,0,0,0,30");
    for id in [1, 2, 3, 9] {
        mission.register_owner(id, "Greece");
    }
    let _ = mission.advance(0);
    assert!(
        mission.status().cues.is_empty(),
        "104/131 must not emit fog-leaking cues"
    );

    // 131 binds only living kind-2 of that type at bind time.
    mission.bind_flashes(
        0,
        [(1u32, 2u8, "gapowr"), (2, 0, "E1"), (3, 2, "GACNST")].into_iter(),
    );
    assert_eq!(mission.flash_until(1), 30);
    assert_eq!(mission.flash_until(2), 0);
    assert_eq!(mission.flash_until(3), 0);

    // Later same-type spawn must not inherit the prior flash.
    mission.bind_flashes(1, [(9u32, 2u8, "GAPOWR")].into_iter());
    assert_eq!(mission.flash_until(9), 0);
    assert_eq!(mission.flash_until(1), 30);

    // Preserve the authored flash duration through mission binding.
    let mut long_flash = cue_mission(&cue_action(131, "FACT", "9999"));
    long_flash.register_owner(5, "Greece");
    let _ = long_flash.advance(0);
    long_flash.bind_flashes(0, [(5u32, 2u8, "FACT")].into_iter());
    assert_eq!(long_flash.flash_until(5), 9999);
}

#[test]
fn flash_action_131_lights_only_buildings_of_the_trigger_house() {
    let mut base = cue_mission(&cue_action(131, "GAPOWR", "30"));
    base.bind_campaign_profile(&rera21_profiles::classic::RA2.module);
    base.register_owner(1, "Greece");
    let _ = base.advance(0);
    base.bind_flashes(0, [(1, 2, "GAPOWR")].into_iter());
    assert_eq!(base.flash_until(1), 0);

    // Soviets and Cuba share the hostile side; only the trigger house counts.
    let flash = |owner: &str| {
        let trigger = format!("{owner},<none>,n,0,1,1,1,0");
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Cuba", &[("Country", "Consortium"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "Cuba")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", trigger.as_str())]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", "1,131,0,NAPOWR,0,0,0,0,30")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Soviets");
        mission.register_owner(3, "Cuba");
        let _ = mission.advance(0);
        // Building 4 has no registered owner.
        let buildings = [1u32, 2, 3, 4].map(|id| (id, 2u8, "NAPOWR"));
        mission.bind_flashes(0, buildings.into_iter());
        [1, 2, 3, 4].map(|id| mission.flash_until(id))
    };
    assert_eq!(flash("Soviets"), [0, 30, 0, 0]);
    // A trigger may name its house by country.
    assert_eq!(flash("Russians"), [0, 30, 0, 0]);
    assert_eq!(flash("Cuba"), [0, 0, 30, 0]);
    assert_eq!(flash("<none>"), [0; 4]);
}

#[test]
fn difficulty_filters_candidates_and_defaults_to_normal() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("te", "0,n,easyOnly"), ("tn", "0,n,normOnly")]),
        (
            "Triggers",
            &[
                // HOUSE,ATTACHED,NAME,DISABLED,EASY,NORMAL,HARD,_
                ("easyOnly", "Greece,<none>,n,0,1,0,0,0"),
                ("normOnly", "Greece,<none>,n,0,0,1,0,0"),
            ],
        ),
        (
            "Events",
            &[("easyOnly", "1,8,0,0"), ("normOnly", "1,8,0,0")],
        ),
        (
            "Actions",
            &[
                ("easyOnly", &action_line(7, "tm", "A")),
                ("normOnly", &action_line(7, "tm", "A")),
            ],
        ),
    ]);

    let mut easy = Mission::with_rules(&secs, None, "easy");
    let got = easy.advance(0);
    assert_eq!(got.len(), 1, "easy difficulty fires easy-only trigger");

    let mut normal = Mission::new(&secs);
    let got = normal.advance(0);
    assert_eq!(got.len(), 1, "Mission::new defaults to normal");
    assert!(
        normal.by_id.contains_key("EASYONLY"),
        "out-of-difficulty trigger remains in by_id"
    );
    assert_eq!(
        normal.triggers[normal.by_id["EASYONLY"]].execution_count, 0,
        "easy-only must not fire on normal"
    );

    let mut hard = Mission::with_rules(&secs, None, "hard");
    assert!(hard.advance(0).is_empty(), "neither flag matches hard");
}

#[test]
fn difficulty_blocks_force_and_enable_trigger() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "2,E2")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("tb", "0,b,body"), ("tc", "0,c,control")]),
        (
            "Triggers",
            &[
                // Hard-only body, starts disabled.
                ("body", "Greece,<none>,body,1,0,0,1,0"),
                ("control", "Greece,<none>,ctrl,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("body", "1,8,0,0"), ("control", "1,8,0,0")]),
        (
            "Actions",
            &[
                ("body", &action_line(7, "tm", "A")),
                ("control", "2,53,0,body,0,0,0,0,A,22,0,body,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::with_rules(&secs, None, "normal");
    assert!(mission.advance(0).is_empty());
    let body = mission.by_id["BODY"];
    assert!(
        mission.triggers[body].disabled,
        "EnableTrigger must not re-arm out-of-difficulty body"
    );
    assert_eq!(mission.triggers[body].execution_count, 0);
    assert!(mission.advance(1).is_empty());
    assert_eq!(
        mission.triggers[body].execution_count, 0,
        "ForceTrigger must not run out-of-difficulty body"
    );
}

#[test]
fn independent_repeat_visits_can_force_again_but_not_reenter_an_active_caller() {
    let mut m = Mission::new(&sections(&[
        ("Tags", &[("a", "2,Any,caller"), ("b", "2,Later,relay")]),
        (
            "Triggers",
            &[
                ("caller", "A,<none>,Caller,0,1,1,1,0"),
                ("relay", "A,<none>,Relay,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("caller", "1,8,0,0"), ("relay", "1,47,0,60")]),
        (
            "Actions",
            &[
                ("caller", "2,22,2,relay,0,0,0,0,A,22,2,relay,0,0,0,0,A"),
                ("relay", "2,22,2,caller,0,0,0,0,A,22,2,relay,0,0,0,0,A"),
            ],
        ),
    ]));
    for (tick, visits) in [(7, 1), (8, 3), (8, 3), (9, 4)] {
        m.advance(tick);
        assert_eq!(m.triggers[m.by_id["CALLER"]].execution_count, visits);
        assert_eq!(m.triggers[m.by_id["RELAY"]].execution_count, visits * 2);
    }
}

#[test]
fn force_reaches_a_child_attached_through_a_dormant_parent() {
    let mut mission = Mission::new(&sections(&[
        (
            "Tags",
            &[("t", "0,Chain,parent"), ("c", "0,Control,control")],
        ),
        (
            "Triggers",
            &[
                ("parent", "A,child,Parent,0,0,0,0,0"),
                ("child", "A,<none>,Child,0,1,1,1,0"),
                ("control", "A,<none>,Control,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("parent", "1,8,0,0"),
                ("child", "1,47,0,30"),
                ("control", "1,8,0,0"),
            ],
        ),
        (
            "Actions",
            &[("control", "2,22,2,parent,0,0,0,0,A,22,2,child,0,0,0,0,A")],
        ),
    ]));
    mission.advance(0);
    assert_eq!(mission.triggers[mission.by_id["PARENT"]].execution_count, 0);
    assert_eq!(mission.triggers[mission.by_id["CHILD"]].execution_count, 1);
}

#[test]
fn difficulty_keeps_attached_tag_chain_across_levels() {
    // Tag points at easy-only parent; attached child is normal-only and must
    // still inherit the tag through by_id even though the parent cannot fire.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,DOG")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("chain", "0,n,parent")]),
        (
            "Triggers",
            &[
                ("parent", "Greece,child,n,0,1,0,0,0"),
                ("child", "Greece,<none>,n,0,0,1,0,0"),
            ],
        ),
        ("Events", &[("parent", "1,8,0,0"), ("child", "1,8,0,0")]),
        (
            "Actions",
            &[
                ("parent", &action_line(11, "PARENT", "A")),
                ("child", &action_line(7, "tm", "A")),
            ],
        ),
        ("CellTags", &[("1001", "chain")]),
    ]);
    let mut mission = Mission::with_rules(&secs, None, "normal");
    assert!(mission.by_id.contains_key("PARENT"));
    assert!(mission.by_id.contains_key("CHILD"));
    let parent = mission.by_id["PARENT"];
    let child = mission.by_id["CHILD"];
    assert_eq!(
        mission.world.repeat(child),
        Some(RepeatMode::OnceAny),
        "attached child inherits tag repeat via chain"
    );
    assert_eq!(mission.world.repeat(parent), Some(RepeatMode::OnceAny));

    let got = mission.advance(0);
    assert_eq!(got.len(), 1, "normal child still fires");
    assert_eq!(got[0].type_id, "DOG");
    assert_eq!(
        mission.triggers[parent].execution_count, 0,
        "easy parent must stay dormant on normal"
    );
    assert_eq!(mission.status().texts.len(), 0);
}

#[test]
fn cross_vertical_line_1_26_0_1_threads_discrete_house_and_order() {
    // Real map event layout: count,kind,paramKind,param → 1,26,0,1 (house 1).
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        (
            "Tags",
            &[
                ("tc", "0,Cross,cross"),
                ("tp", "0,Poll,poll"),
                ("th", "0,Health,health"),
                ("tb", "0,Bad,bad"),
            ],
        ),
        (
            "Triggers",
            &[
                ("cross", "Greece,<none>,Cross,0,1,1,1,0"),
                ("poll", "Greece,<none>,Poll,0,1,1,1,0"),
                ("health", "Greece,<none>,Health,0,1,1,1,0"),
                ("bad", "Greece,<none>,Bad,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("cross", "1,26,0,1"),    // CrossesVerticalLine, house Soviets
                ("poll", "1,12,0,99999"), // CreditsExceed — state poll
                ("health", "1,38,0,0"),   // FirstDamagedCombat — discrete, no house
                ("bad", "1,26,0,99"),     // unresolved house id must never satisfy
            ],
        ),
        (
            "Actions",
            &[
                ("cross", "1,11,0,CROSS,0,0,0,0,A"),
                ("poll", "1,11,0,POLL,0,0,0,0,A"),
                ("health", "1,11,0,HEALTH,0,0,0,0,A"),
                ("bad", "1,11,0,BAD,0,0,0,0,A"),
            ],
        ),
        ("CellTags", &[("1001", "tc")]),
    ]);
    let mut mission = Mission::new(&secs);
    let cross = mission.by_id["CROSS"];
    let poll = mission.by_id["POLL"];
    let health = mission.by_id["HEALTH"];
    let bad = mission.by_id["BAD"];

    assert!(mission.triggers[cross].event_driven, "26 is discrete");
    assert!(mission.triggers[health].event_driven, "38 is discrete");
    assert!(
        !mission.triggers[poll].event_driven,
        "CreditsExceed stays a state poll"
    );
    assert_eq!(mission.triggers[cross].events[0].kind, 26);
    assert_eq!(mission.triggers[cross].events[0].param, 1);

    let cross_ord = mission
        .run_order
        .iter()
        .position(|&i| i == cross)
        .expect("cross in run_order");
    let health_ord = mission
        .run_order
        .iter()
        .position(|&i| i == health)
        .expect("health in run_order");
    let poll_ord = mission
        .run_order
        .iter()
        .position(|&i| i == poll)
        .expect("poll in run_order");
    assert!(
        cross_ord < poll_ord && health_ord < poll_ord,
        "discrete 26/38 must precede state polls"
    );

    // House 1 resolves; house 99 does not — both stay unsatisfied without a pulse.
    assert!(!mission.world_event_matches(cross, &mission.triggers[cross].events[0]));
    assert!(!mission.world_event_matches(bad, &mission.triggers[bad].events[0]));
    assert!(!mission.conditions_met(cross, 0));
    assert!(!mission.conditions_met(bad, 0));
    assert!(!mission.conditions_met(health, 0));
}

#[test]
fn destroy_tag_70_and_destroy_trigger_12_are_permanent() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "2,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "Tags",
            &[
                ("shared", "0,Shared,parent"),
                ("other", "0,Other,other"),
                ("soft", "0,Soft,soft"),
                ("kill", "0,Kill,kill"),
                ("revive", "0,Revive,revive"),
            ],
        ),
        (
            "Triggers",
            &[
                // Tag `shared` binds parent; attached child inherits.
                ("parent", "Greece,child,Shared,0,1,1,1,0"),
                ("child", "Greece,<none>,Shared,0,1,1,1,0"),
                ("other", "Greece,<none>,Other,0,1,1,1,0"),
                ("soft", "Greece,<none>,Soft,0,1,1,1,0"),
                ("kill", "Greece,<none>,Kill,0,1,1,1,0"),
                ("revive", "Greece,<none>,Revive,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("parent", "1,8,0,0"),
                ("child", "1,8,0,0"),
                ("other", "1,8,0,0"),
                ("soft", "1,8,0,0"),
                ("kill", "1,47,0,1"), // after 1s: DestroyTag shared + DestroyTrigger soft
                ("revive", "1,47,0,2"), // later: Enable+Force parent/child/soft/other
            ],
        ),
        (
            "Actions",
            &[
                ("parent", &action_line(7, "tm", "A")),
                ("child", &action_line(7, "tm", "A")),
                ("other", &action_line(7, "tm", "A")),
                ("soft", &action_line(7, "tm", "A")),
                // Real layout: DestroyTag P2 = tag id; DestroyTrigger P2 = trigger id.
                ("kill", "2,70,0,shared,0,0,0,0,A,12,0,soft,0,0,0,0,A"),
                (
                    "revive",
                    "8,53,0,parent,0,0,0,0,A,22,0,parent,0,0,0,0,A,53,0,child,0,0,0,0,A,22,0,child,0,0,0,0,A,53,0,soft,0,0,0,0,A,22,0,soft,0,0,0,0,A,53,0,other,0,0,0,0,A,22,0,other,0,0,0,0,A",
                ),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let parent = mission.by_id["PARENT"];
    let child = mission.by_id["CHILD"];
    let other = mission.by_id["OTHER"];
    let soft = mission.by_id["SOFT"];
    let n_before = mission.triggers.len();

    // Tick 0: AnyEvent bodies fire once (OnceAny → finished, not destroyed).
    let t0 = mission.advance(0);
    assert_eq!(t0.len(), 4, "parent/child/other/soft reinforce once");
    assert!(mission.triggers[parent].finished);
    assert!(!mission.triggers[parent].destroyed);
    assert!(mission.triggers[soft].finished);
    assert!(!mission.triggers[soft].destroyed);

    // Tick 16: DestroyTag(shared) + DestroyTrigger(soft); indices stay put.
    assert!(mission.advance(16).is_empty());
    assert_eq!(
        mission.triggers.len(),
        n_before,
        "destroy keeps index order"
    );
    assert!(mission.triggers[parent].destroyed);
    assert!(mission.triggers[child].destroyed);
    assert!(mission.triggers[soft].destroyed);
    assert!(
        !mission.triggers[other].destroyed,
        "negative: unrelated tag survives DestroyTag"
    );
    assert!(mission.triggers[other].finished);

    // Tick 31: neither deleted nor already spent listeners can be reopened.
    let got = mission.advance(31);
    assert!(
        mission.triggers[parent].destroyed && mission.triggers[parent].finished,
        "DestroyTag stays permanent under Enable/Force"
    );
    assert!(
        mission.triggers[child].destroyed && mission.triggers[child].finished,
        "inherited tag destroy stays permanent"
    );
    assert!(
        mission.triggers[soft].destroyed && mission.triggers[soft].finished,
        "DestroyTrigger stays permanent under Enable/Force"
    );
    assert!(!mission.triggers[other].destroyed && mission.triggers[other].finished);
    assert!(got.is_empty());
    assert_eq!(mission.triggers[parent].execution_count, 1);
    assert_eq!(mission.triggers[child].execution_count, 1);
    assert_eq!(mission.triggers[soft].execution_count, 1);
    assert_eq!(mission.triggers[other].execution_count, 1);
}

#[test]
fn disable_trigger_54_still_reopens_via_enable_unlike_destroy() {
    // 54 Disable is temporary; 53 Enable re-arms. Contrasts permanent 12 / 70.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E2")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "Tags",
            &[
                ("tb", "0,Body,body"),
                ("td", "0,Disabler,disabler"),
                ("te", "0,Enabler,enabler"),
            ],
        ),
        (
            "Triggers",
            &[
                ("body", "Greece,<none>,Body,0,1,1,1,0"),
                ("disabler", "Greece,<none>,Disabler,0,1,1,1,0"),
                ("enabler", "Greece,<none>,Enabler,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("body", "1,36,0,1"),
                ("disabler", "1,47,0,1"),
                ("enabler", "1,47,0,2"),
            ],
        ),
        (
            "Actions",
            &[
                ("body", &action_line(7, "tm", "A")),
                ("disabler", "2,54,0,body,0,0,0,0,A,56,0,1,0,0,0,0,A"),
                ("enabler", "2,53,0,body,0,0,0,0,A,22,0,body,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let body = mission.by_id["BODY"];
    assert!(mission.advance(0).is_empty());
    assert!(mission.advance(16).is_empty());
    assert!(mission.triggers[body].disabled);
    assert!(!mission.triggers[body].destroyed);
    let got = mission.advance(31);
    assert!(!mission.triggers[body].disabled);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].type_id, "E2");
}

fn once_all_cell_mission() -> (Mission, usize) {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "Tags",
            &[
                ("tb", "1,Body,body"), // OnceAll
                ("te", "0,Enabler,enabler"),
                ("td", "0,Disabler,disabler"),
                ("tx", "0,Destroyer,destroyer"),
            ],
        ),
        (
            "Triggers",
            &[
                ("body", "Greece,<none>,Body,0,1,1,1,0"),
                ("enabler", "Greece,<none>,Enabler,0,1,1,1,0"),
                ("disabler", "Greece,<none>,Disabler,0,1,1,1,0"),
                ("destroyer", "Greece,<none>,Destroyer,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("body", "1,1,0,-1"),     // EnteredBy any
                ("enabler", "1,47,0,2"),  // scenario 2s
                ("disabler", "1,47,0,1"), // scenario 1s
                ("destroyer", "1,47,0,1"),
            ],
        ),
        (
            "Actions",
            &[
                ("body", &action_line(7, "tm", "A")),
                ("enabler", "1,53,0,body,0,0,0,0,A"),
                ("disabler", "1,54,0,body,0,0,0,0,A"),
                ("destroyer", "1,12,0,body,0,0,0,0,A"),
            ],
        ),
        ("CellTags", &[("1001", "tb"), ("2002", "tb")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    let body = mission.by_id["BODY"];
    (mission, body)
}

fn move_unit(id: u32, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side: SIDE_PLAYER,
        x,
        y,
        hp: 100,
        kind: rera21_sim::battle::KIND_INFANTRY,
    }
}

#[test]
fn enable_53_cannot_reopen_completed_once_all() {
    let (mut mission, body) = once_all_cell_mission();
    mission.register_owner(1, "Greece");
    // Only the 2s Enable helper should run after finish.
    let disabler = mission.by_id["DISABLER"];
    let destroyer = mission.by_id["DESTROYER"];
    mission.triggers[disabler].disabled = true;
    mission.triggers[destroyer].disabled = true;
    let fog = vec![false; 20 * 20];
    let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
    mission.observe_world(&seed, |_| Some(("E1", false)));
    assert!(mission.advance(0).is_empty());

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(1).is_empty(), "one cell still open");

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    let got = mission.advance(2);
    assert_eq!(got.len(), 1);
    assert!(mission.triggers[body].finished);
    assert_eq!(mission.triggers[body].execution_count, 1);

    // Enable after the last debit must leave the trigger spent.
    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(31).is_empty());
    assert!(mission.triggers[body].finished);
    assert!(!mission.triggers[body].disabled);
    assert_eq!(
        mission.triggers[body].execution_count, 1,
        "Enable must not reset cumulative diagnostics"
    );

    // Re-enter both cells to verify there is no second fire.
    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(32).is_empty());
    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(33).is_empty());
    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog);
    mission.observe_world(&b, |_| Some(("E1", false)));
    let got = mission.advance(34);
    assert!(got.is_empty());
    assert_eq!(mission.triggers[body].execution_count, 1);
}

#[test]
fn enable_53_mid_disable_keeps_once_all_progress() {
    let (mut mission, body) = once_all_cell_mission();
    mission.register_owner(1, "Greece");
    // Disable the permanent destroyer so only disabler/enabler run.
    let destroyer = mission.by_id["DESTROYER"];
    mission.triggers[destroyer].disabled = true;

    let fog = vec![false; 20 * 20];
    let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
    mission.observe_world(&seed, |_| Some(("E1", false)));
    assert!(mission.advance(0).is_empty());

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(1).is_empty());
    assert!(!mission.triggers[body].finished);

    // Mid Disable at 1s, then Enable at 2s — deducted cell must stay gone.
    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(16).is_empty());
    assert!(mission.triggers[body].disabled);

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(31).is_empty());
    assert!(!mission.triggers[body].disabled);
    assert!(!mission.triggers[body].finished);

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog);
    mission.observe_world(&b, |_| Some(("E1", false)));
    let got = mission.advance(32);
    assert_eq!(
        got.len(),
        1,
        "mid-Disable Enable must keep prior OnceAll debit"
    );
    assert!(mission.triggers[body].finished);
}

#[test]
fn enable_53_cannot_wake_destroyed_once_all() {
    let (mut mission, body) = once_all_cell_mission();
    mission.register_owner(1, "Greece");
    // Only destroyer + enabler; leave disabler off.
    let disabler = mission.by_id["DISABLER"];
    mission.triggers[disabler].disabled = true;

    let fog = vec![false; 20 * 20];
    let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
    mission.observe_world(&seed, |_| Some(("E1", false)));
    assert!(mission.advance(0).is_empty());

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(1).is_empty());

    // Permanent destroy at 1s, Enable at 2s must not revive.
    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 1, 1)], fog.clone());
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(16).is_empty());
    assert!(mission.triggers[body].destroyed);

    let b = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 2, 2)], fog);
    mission.observe_world(&b, |_| Some(("E1", false)));
    assert!(mission.advance(31).is_empty());
    assert!(
        mission.triggers[body].destroyed && mission.triggers[body].finished,
        "Enable must not wake permanently destroyed OnceAll"
    );
}

#[test]
fn produce_events_fire_mission_actions_without_cross_swallow() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        (
            "Tags",
            &[
                ("tv", "0,Veh,veh"),
                ("ti", "0,Inf,inf"),
                ("ta", "0,Air,air"),
            ],
        ),
        (
            "Triggers",
            &[
                ("veh", "Greece,<none>,Veh,0,1,1,1,0"),
                ("inf", "Greece,<none>,Inf,0,1,1,1,0"),
                ("air", "Greece,<none>,Air,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("veh", "1,20,0,1"), // APC index 1
                ("inf", "1,21,0,1"), // E2 index 1
                ("air", "1,22,0,1"), // BEAG index 1
            ],
        ),
        (
            "Actions",
            &[
                ("veh", "1,11,0,VEHICLE_OK,0,0,0,0,A"),
                ("inf", "1,11,0,INFANTRY_OK,0,0,0,0,A"),
                ("air", "1,11,0,AIR_OK,0,0,0,0,A"),
            ],
        ),
    ]);
    let rules = sections(&[
        ("VehicleTypes", &[("0", "HTK"), ("5", "APC"), ("1", "HTK")]),
        ("InfantryTypes", &[("0", "E1"), ("4", "E2")]),
        ("AircraftTypes", &[("0", "ORCA"), ("8", "BEAG")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(Some(&rules), &BTreeMap::new());
    let fog = vec![false; 20 * 20];
    let seed = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 100,
            kind: rera21_sim::battle::KIND_INFANTRY,
        }],
        fog.clone(),
    );
    mission.register_owner(1, "Greece");
    mission.observe_world(&seed, |_| Some(("E1", false)));
    assert!(mission.advance(0).is_empty());

    // The on-field roster alone cannot establish production.
    mission.register_owner(2, "Greece");
    mission.register_owner(3, "Greece");
    mission.register_owner(4, "Greece");
    let live = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 240,
                kind: rera21_sim::battle::KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 100,
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 3,
                y: 0,
                hp: 240,
                kind: rera21_sim::battle::KIND_TANK,
            },
        ],
        fog,
    );
    mission.observe_world(&live, |id| match id {
        1 => Some(("E1", false)),
        2 => Some(("APC", false)),
        3 => Some(("E2", false)),
        4 => Some(("BEAG", true)),
        _ => None,
    });
    mission.advance(8);
    assert!(mission.status().texts.is_empty());
    let slot = mission.production_house_slot("GREECE").unwrap();
    mission
        .world
        .record_product(slot, rera21_sim::battle::KIND_TANK, "APC");
    mission
        .world
        .record_product(slot, rera21_sim::battle::KIND_INFANTRY, "E2");
    mission
        .world
        .record_product(slot, rera21_sim::battle::KIND_TANK, "BEAG");
    mission.advance(15);
    assert!(mission.status().texts.is_empty());
    let got = mission.advance(16);
    assert!(got.is_empty(), "produce fires texts, not arrivals");
    let status = mission.status();
    assert!(status.texts.iter().any(|t| t == "VEHICLE_OK"));
    assert!(status.texts.iter().any(|t| t == "INFANTRY_OK"));
    assert!(status.texts.iter().any(|t| t == "AIR_OK"));
}

#[test]
fn comes_near_waypoint_mission_fires_on_real_enter() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("5", "7008")]), // (8,7)
        ("Tags", &[("tn", "0,Near,near")]),
        ("Triggers", &[("near", "Greece,<none>,Near,0,1,1,1,0")]),
        ("Events", &[("near", "1,34,0,5")]),
        ("Actions", &[("near", "1,11,0,NEAR_OK,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    let fog = vec![false; 20 * 20];
    let seed = rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 0, 0)], fog.clone());
    mission.register_owner(1, "Greece");
    mission.observe_world(&seed, |_| Some(("E1", false)));
    assert!(mission.advance(0).is_empty());
    assert!(mission.status().texts.is_empty());

    // Spawn already on waypoint — birth must not fire.
    let birth = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![move_unit(1, 0, 0), move_unit(2, 8, 7)],
        fog.clone(),
    );
    mission.register_owner(2, "Greece");
    mission.observe_world(&birth, |_| Some(("E1", false)));
    assert!(mission.advance(1).is_empty());
    assert!(mission.status().texts.is_empty(), "birth ignored");

    // Real walk onto (8,7).
    let enter =
        rera21_sim::battle::Battle::new(20, 20, vec![move_unit(1, 8, 7), move_unit(2, 8, 7)], fog);
    mission.observe_world(&enter, |_| Some(("E1", false)));
    assert!(mission.advance(2).is_empty());
    assert!(
        mission.status().texts.iter().any(|t| t == "NEAR_OK"),
        "real EnterTile near waypoint must fire"
    );
}

#[test]
fn tick_teams_change_house_center_view_and_flash_via_mission_entry() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Cuba", &[("Country", "Consortium"), ("Allies", "Soviets")]),
        (
            "Houses",
            &[("0", "Greece"), ("1", "Soviets"), ("2", "Cuba")],
        ),
        ("ScriptTypes", &[("0", "scTeam")]),
        (
            "scTeam",
            &[
                ("0", "34,4"), // CenterViewOnTeam
                ("1", "50,9"), // Flash
                ("2", "20,2"), // ChangeHouse → Cuba (same side, different House)
                ("3", "5,2"),  // stay live for snapshot
            ],
        ),
        ("TeamTypes", &[("0", "tm")]),
        ("tm", &[("Script", "scTeam")]),
    ]);
    let mut mission = Mission::new(&secs);
    let group = mission.scripted.start("tm", 1);
    assert_ne!(group, 0);
    let mut battle = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            rera21_sim::battle::Unit {
                id: 1,
                side: 1,
                x: 6,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            rera21_sim::battle::Unit {
                id: 2,
                side: 1,
                x: 7,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
        ],
        vec![false; 20 * 20],
    );
    battle.set_campaign(true);
    mission.bind_arrival(group, 1);
    mission.bind_arrival(group, 2);
    mission.register_owner(1, "Soviets");
    mission.register_owner(2, "Soviets");

    let tick = battle.tick_count();
    mission.tick_teams(&mut battle);

    let cues = &mission.status().cues;
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].kind, 48);
    assert_eq!(cues[0].value, "4");
    assert_eq!(cues[0].x, Some(6));
    assert_eq!(cues[0].y, Some(5));

    assert_eq!(mission.flash_until(1), tick.saturating_add(9));
    assert_eq!(mission.flash_until(2), tick.saturating_add(9));
    assert!(mission.owns(1, "Cuba"));
    assert!(mission.owns(2, "Cuba"));
    assert_eq!(battle.units().iter().find(|u| u.id == 1).unwrap().side, 1);
    assert!(mission.scripted.busy(1));
    assert!(mission.scripted.group_alive(group));
}

#[test]
fn tick_teams_flash_param_zero_leaves_members_dark() {
    // Must not follow map actions 104/131 (positive duration only / no-op on 0).
    // Instance-bound limiting is covered in scripts tests; this gates the Mission entry.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("ScriptTypes", &[("0", "scPulse")]),
        ("scPulse", &[("0", "50,0"), ("1", "5,2")]),
        ("TeamTypes", &[("0", "tm")]),
        ("tm", &[("Script", "scPulse")]),
    ]);
    let mut mission = Mission::new(&secs);
    let pulse_g = mission.scripted.start("tm", 1);
    assert_ne!(pulse_g, 0);
    let mut battle = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            rera21_sim::battle::Unit {
                id: 1,
                side: 1,
                x: 4,
                y: 4,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            rera21_sim::battle::Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 4,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
        ],
        vec![false; 20 * 20],
    );
    battle.set_campaign(true);
    mission.bind_arrival(pulse_g, 1);
    mission.bind_arrival(pulse_g, 2);
    mission.register_owner(1, "Soviets");
    mission.register_owner(2, "Soviets");

    mission.tick_teams(&mut battle);

    assert_eq!(mission.flash_until(1), 0);
    assert_eq!(mission.flash_until(2), 0);
    assert_eq!(mission.flash_until(99), 0, "unbound id stays dark");
    assert!(
        mission.status().cues.is_empty(),
        "param-0 flash must not emit coordinate cues"
    );
}

#[test]
fn tick_teams_change_house_sees_late_register_slot_and_exact_owner() {
    // Simulates house_by_id ahead of pop slots (countries resolve / late register):
    // copied Teams tables would miss the new slot; ScriptFx borrows Mission truth.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("ScriptTypes", &[("0", "scLate")]),
        (
            "scLate",
            &[
                ("0", "20,9"), // ChangeHouse → LateHouse (id injected below)
                ("1", "5,2"),
            ],
        ),
        ("TeamTypes", &[("0", "tm")]),
        ("tm", &[("Script", "scLate")]),
    ]);
    let mut mission = Mission::new(&secs);
    // House id present, but no pop slot until late register_owner.
    mission.house_by_id.insert(9, "LATEHOUSE".into());

    let group = mission.scripted.start("tm", 1);
    assert_ne!(group, 0);
    let mut battle = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            rera21_sim::battle::Unit {
                id: 1,
                side: 1,
                x: 4,
                y: 4,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            rera21_sim::battle::Unit {
                id: 2,
                side: 1,
                x: 5,
                y: 4,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
        ],
        vec![false; 20 * 20],
    );
    battle.set_campaign(true);
    mission.bind_arrival(group, 1);
    mission.bind_arrival(group, 2);
    mission.register_owner(1, "Soviets");
    mission.register_owner(2, "Soviets");
    let soviets_slot = *mission.owner_by_unit.get(&1).expect("soviets owner");

    // Unrecognized target (id 9 has no pop slot yet): owners and side stay put.
    mission.tick_teams(&mut battle);
    assert_eq!(mission.owner_by_unit.get(&1), Some(&soviets_slot));
    assert_eq!(mission.owner_by_unit.get(&2), Some(&soviets_slot));
    assert_eq!(battle.units().iter().find(|u| u.id == 1).unwrap().side, 1);
    assert!(
        mission.scripted.group_alive(group),
        "unresolved ChangeHouse still advances into Guard"
    );

    // Late register creates the valid slot; next instance must see Mission truth.
    mission.register_owner(3, "LateHouse");
    let late_slot = *mission
        .house_pop_index
        .get("LATEHOUSE")
        .expect("late pop slot");
    assert_ne!(late_slot, soviets_slot);

    let again = mission.scripted.start("tm", 1);
    assert_ne!(again, 0);
    battle = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            rera21_sim::battle::Unit {
                id: 11,
                side: 1,
                x: 6,
                y: 6,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            rera21_sim::battle::Unit {
                id: 12,
                side: 1,
                x: 7,
                y: 6,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
        ],
        vec![false; 20 * 20],
    );
    battle.set_campaign(true);
    mission.bind_arrival(again, 11);
    mission.bind_arrival(again, 12);
    mission.register_owner(11, "Soviets");
    mission.register_owner(12, "Soviets");

    // Exact owner: only bound members move to the late slot; same-side transfer.
    mission.tick_teams(&mut battle);
    assert_eq!(mission.owner_by_unit.get(&11), Some(&late_slot));
    assert_eq!(mission.owner_by_unit.get(&12), Some(&late_slot));
    assert!(mission.owns(11, "LateHouse"));
    assert!(mission.owns(12, "LateHouse"));
    assert_eq!(
        battle.units().iter().find(|u| u.id == 11).unwrap().side,
        1,
        "LateHouse is non-player → enemy side retained"
    );
    // Prior instance owners untouched by the second team's ChangeHouse.
    assert_eq!(mission.owner_by_unit.get(&1), Some(&soviets_slot));
    assert_eq!(mission.owner_by_unit.get(&2), Some(&soviets_slot));
    assert!(mission.scripted.busy(11));
}

#[test]
fn tick_teams_enter_nearest_occupiable_via_mission_entry() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("ScriptTypes", &[("0", "scEnter")]),
        (
            "scEnter",
            &[
                ("0", "64,0"), // EnterNearestOccupiableBuilding
                ("1", "39,5"),
            ],
        ),
        ("TeamTypes", &[("0", "tm")]),
        ("tm", &[("Script", "scEnter")]),
    ]);
    let mut mission = Mission::new(&secs);
    let group = mission.scripted.start("tm", 1);
    assert_ne!(group, 0);
    let mut battle = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            rera21_sim::battle::Unit {
                id: 10,
                side: rera21_sim::battle::SIDE_NEUTRAL,
                x: 5,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_BASE),
                kind: rera21_sim::battle::KIND_BASE,
            },
            rera21_sim::battle::Unit {
                id: 1,
                side: 1,
                x: 4,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
            rera21_sim::battle::Unit {
                id: 2,
                side: 1,
                x: 6,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
        ],
        vec![false; 20 * 20],
    );
    battle.set_campaign(true);
    assert!(battle.configure_quarters(
        10,
        rera21_sim::battle::Quarters {
            capacity: 2,
            map_garrison: true,
            red_percent: 25,
            ..rera21_sim::battle::Quarters::default()
        },
    ));
    assert!(battle.configure_quarters(
        1,
        rera21_sim::battle::Quarters {
            occupier: true,
            ..rera21_sim::battle::Quarters::default()
        },
    ));
    assert!(battle.configure_quarters(
        2,
        rera21_sim::battle::Quarters {
            occupier: true,
            ..rera21_sim::battle::Quarters::default()
        },
    ));
    mission.bind_arrival(group, 1);
    mission.bind_arrival(group, 2);
    mission.register_owner(1, "Soviets");
    mission.register_owner(2, "Soviets");

    mission.tick_teams(&mut battle);
    assert_eq!(battle.garrison_target_of(1), Some(10));
    assert_eq!(battle.garrison_target_of(2), Some(10));
    assert!(
        !mission.scripted.group_alive(group),
        "all members detached → instance released"
    );
    assert!(!mission.scripted.busy(1));
    assert!(!mission.scripted.busy(2));
    // Player garrison auth stays closed for enemy occupants.
    assert!(!battle.can_garrison(&[1], 10));
    battle.tick();
    assert!(battle.is_carried(1));
    assert!(battle.is_carried(2));
    assert_eq!(battle.units().iter().find(|u| u.id == 10).unwrap().side, 1);
}

#[test]
fn tick_teams_with_deploy_none_compatible_with_tick_teams() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("ScriptTypes", &[("0", "scEnter")]),
        ("scEnter", &[("0", "64,0"), ("1", "39,5")]),
        ("TeamTypes", &[("0", "tm")]),
        ("tm", &[("Script", "scEnter")]),
    ]);
    let mut mission = Mission::new(&secs);
    let group = mission.scripted.start("tm", 1);
    let mut battle = rera21_sim::battle::Battle::new(
        20,
        20,
        vec![
            rera21_sim::battle::Unit {
                id: 10,
                side: rera21_sim::battle::SIDE_NEUTRAL,
                x: 5,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_BASE),
                kind: rera21_sim::battle::KIND_BASE,
            },
            rera21_sim::battle::Unit {
                id: 1,
                side: 1,
                x: 4,
                y: 5,
                hp: rera21_sim::battle::default_hp(rera21_sim::battle::KIND_INFANTRY),
                kind: rera21_sim::battle::KIND_INFANTRY,
            },
        ],
        vec![false; 20 * 20],
    );
    battle.set_campaign(true);
    assert!(battle.configure_quarters(
        10,
        rera21_sim::battle::Quarters {
            capacity: 2,
            map_garrison: true,
            red_percent: 25,
            ..rera21_sim::battle::Quarters::default()
        },
    ));
    assert!(battle.configure_quarters(
        1,
        rera21_sim::battle::Quarters {
            occupier: true,
            ..rera21_sim::battle::Quarters::default()
        },
    ));
    mission.bind_arrival(group, 1);
    mission.register_owner(1, "Soviets");
    mission.tick_teams_with_deploy(&mut battle, None);
    assert_eq!(battle.garrison_target_of(1), Some(10));
}

#[test]
fn known_owner_differs_requires_registered_houses() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,8,0,0")]),
        ("Actions", &[("trig", "1,8,0,0,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&secs);
    assert!(
        !mission.known_owner_differs(1, "Soviets"),
        "unregistered old owner"
    );
    mission.register_owner(1, "Greece");
    assert!(!mission.known_owner_differs(1, ""));
    assert!(!mission.known_owner_differs(1, "<none>"));
    assert!(
        !mission.known_owner_differs(1, "UnknownHouse"),
        "invalid new name"
    );
    assert!(
        !mission.known_owner_differs(1, "Greeks"),
        "alias of the same house is not a change"
    );
    assert!(mission.known_owner_differs(1, "Soviets"));
    assert!(mission.known_owner_differs(1, "soviets"));
}

#[test]
fn ambient_actions_drive_field_globals_targets_and_cues() {
    // 0.0f bits → rate wait 0; 0.5f bits → step 500 milli.
    const RATE_ZERO_BITS: &str = "0";
    const STEP_HALF_BITS: &str = "1056964608";
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("tag", "0,n,light")]),
        ("Triggers", &[("light", "Greece,<none>,Light,0,1,1,1,0")]),
        ("Events", &[("light", "1,8,0,0")]),
        (
            "Actions",
            &[(
                "light",
                &format!(
                    "5,71,0,{STEP_HALF_BITS},0,0,0,0,A,72,0,{RATE_ZERO_BITS},0,0,0,0,A,73,0,50,0,0,0,0,A,142,0,30,0,0,0,0,A,144,0,75,0,0,0,0,A"
                ),
            )],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let map = rera21_sim::battle::LightingState {
        ambient: 1000,
        red: 1000,
        green: 1000,
        blue: 1000,
    };
    let ion = rera21_sim::battle::LightingState {
        ambient: 870,
        red: 300,
        green: 400,
        blue: 750,
    };
    mission.set_map_lighting_profiles(map, ion);
    let mut battle = rera21_sim::battle::Battle::new(4, 4, vec![], vec![false; 16]);
    battle.field_set_globals(rera21_sim::battle::FieldGlobals {
        ambient_change_rate_1000: 100,
        ambient_change_step_1000: 10,
    });
    battle.field_set_lighting(map);

    let _ = mission.advance(0);
    mission.apply_pending_lighting(&mut battle);

    let g = battle.field_globals();
    assert_eq!(g.ambient_change_rate_1000, 0);
    assert_eq!(g.ambient_change_step_1000, 500);
    assert!(battle.field_lighting_pending());

    let cues = mission.status().cues;
    assert!(
        cues.iter().any(|c| c.kind == 142 && c.value == "3000"),
        "retint red cue"
    );
    assert!(
        cues.iter().any(|c| c.kind == 144 && c.value == "7500"),
        "retint blue cue"
    );

    // rate 0 → step 500: ambient 1000→500 (done); red 1000→500 (→300);
    // Blue is already within one step. Clamp to its target without overshoot.
    battle.tick_field();
    let lit = battle.field_lighting();
    assert_eq!(lit.ambient, 500);
    assert_eq!(lit.red, 500);
    assert_eq!(lit.blue, 750);
    assert!(battle.field_lighting_pending());
    battle.tick_field();
    let lit = battle.field_lighting();
    assert_eq!(lit.red, 300);
    assert_eq!(lit.blue, 750);
    assert!(!battle.field_lighting_pending());
}

#[test]
fn ion_storm_snap_and_expire_restore_map_lighting() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("tag", "0,n,storm")]),
        ("Triggers", &[("storm", "Greece,<none>,Storm,0,1,1,1,0")]),
        ("Events", &[("storm", "1,8,0,0")]),
        ("Actions", &[("storm", "1,44,0,3,0,0,0,0,A")]),
    ]);
    let mut mission = Mission::new(&secs);
    let map = rera21_sim::battle::LightingState::default();
    let ion = rera21_sim::battle::LightingState {
        ambient: 870,
        red: 300,
        green: 400,
        blue: 750,
    };
    mission.set_map_lighting_profiles(map, ion);
    let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
    battle.field_set_lighting(map);

    let _ = mission.advance(0);
    mission.apply_ion_storm_lighting(true, &mut battle);
    assert_eq!(battle.field_lighting(), ion);
    assert!(mission.ion_storm_active(0));
    assert!(mission.ion_storm_active(2));
    assert!(!mission.ion_storm_active(3));

    mission.expire_ion_storm_lighting(2, &mut battle);
    assert_eq!(battle.field_lighting(), ion, "still inside duration");
    mission.expire_ion_storm_lighting(3, &mut battle);
    assert_eq!(battle.field_lighting(), map);
    assert!(!mission.ion_storm_active(3));
}

#[test]
fn ambient_edge_detects_brightening_above_daylight() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        (
            "Tags",
            &[("tagbrighten", "0,n,brighten"), ("tagedge", "0,n,edge")],
        ),
        (
            "Triggers",
            &[
                ("brighten", "Greece,<none>,Brighten,0,1,1,1,0"),
                ("edge", "Greece,<none>,Edge,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("brighten", "1,8,0,0"), ("edge", "1,46,0,125")]),
        (
            "Actions",
            &[
                (
                    "brighten",
                    "3,72,0,0,0,0,0,0,A,71,0,1056964608,0,0,0,0,A,73,0,150,0,0,0,0,A",
                ),
                ("edge", "1,11,0,Above,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
    battle.field_set_globals(rera21_sim::battle::FieldGlobals {
        ambient_change_rate_1000: 0,
        ambient_change_step_1000: 500,
    });
    battle.field_set_lighting(rera21_sim::battle::LightingState::default());

    mission.sync_ambient_from_field(&battle);
    mission.clear_condition_pulses();

    let _ = mission.advance(0);
    mission.apply_pending_lighting(&mut battle);
    battle.tick_field();
    mission.sync_ambient_from_field(&battle);
    let _ = mission.advance(1);
    assert!(
        mission.triggers[1].execution_count >= 1,
        "ambient-above edge must fire after field reaches 150%"
    );
}

#[test]
fn ambient_edge_uses_live_field_sample() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Tags", &[("tagdim", "0,n,dim"), ("tagedge", "0,n,edge")]),
        (
            "Triggers",
            &[
                ("dim", "Greece,<none>,Dim,0,1,1,1,0"),
                ("edge", "Greece,<none>,Edge,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("dim", "1,8,0,0"), ("edge", "1,45,0,80")]),
        (
            "Actions",
            &[
                (
                    "dim",
                    "3,72,0,0,0,0,0,0,A,71,0,1056964608,0,0,0,0,A,73,0,50,0,0,0,0,A",
                ),
                ("edge", "1,11,0,Below,0,0,0,0,A"),
            ],
        ),
    ]);
    let mut mission = Mission::new(&secs);
    let mut battle = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
    battle.field_set_globals(rera21_sim::battle::FieldGlobals {
        ambient_change_rate_1000: 0,
        ambient_change_step_1000: 500,
    });
    battle.field_set_lighting(rera21_sim::battle::LightingState::default());

    mission.sync_ambient_from_field(&battle);
    mission.clear_condition_pulses();

    let _ = mission.advance(0);
    mission.apply_pending_lighting(&mut battle);
    battle.tick_field();
    mission.sync_ambient_from_field(&battle);
    let _ = mission.advance(1);
    assert!(
        mission.triggers[1].execution_count >= 1,
        "ambient-below edge must fire after field reaches 50%"
    );
}

#[test]
fn repeating_state_runs_each_tick_and_rechecks_after_a_gap() {
    let mut m = Mission::new(&sections(&[
        ("Tags", &[("loop", "2,Loop,start")]),
        (
            "Triggers",
            &[
                ("start", "A,child,Start,0,1,1,1,0"),
                ("child", "A,<none>,Child,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("start", "1,36,0,1"), ("child", "1,36,0,2")]),
        ("Actions", &[("child", &action_line(57, "2", "A"))]),
        ("VariableNames", &[("1", "hold,1"), ("2", "pulse,1")]),
    ]));
    for tick in [1, 1, 2, 3] {
        m.advance(tick);
    }
    assert_eq!(m.triggers[0].execution_count, 3);
    assert_eq!(m.triggers[1].execution_count, 1);
    m.locals.insert(2, true);
    m.advance(4);
    assert_eq!(m.triggers[1].execution_count, 2);
    assert!(!m.locals[&2]);
}

#[test]
fn once_tag_completes_after_simultaneous_peers_and_stays_closed() {
    let mut m = Mission::new(&sections(&[
        (
            "Tags",
            &[("one", "0,One,first"), ("again", "0,Other,reopen")],
        ),
        (
            "Triggers",
            &[
                ("first", "A,second,First,0,1,1,1,0"),
                ("second", "A,late,Second,0,1,1,1,0"),
                ("late", "A,<none>,Late,0,1,1,1,0"),
                ("reopen", "A,<none>,Reopen,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("first", "1,47,0,1"),
                ("second", "1,47,0,1"),
                ("late", "1,47,0,2"),
                ("reopen", "1,47,0,3"),
            ],
        ),
        (
            "Actions",
            &[("reopen", "2,53,0,first,0,0,0,0,A,53,0,late,0,0,0,0,A")],
        ),
    ]));
    for tick in [0, 15, 30, 45, 60] {
        m.advance(tick);
    }
    assert_eq!(
        m.triggers
            .iter()
            .map(|t| t.execution_count)
            .collect::<Vec<_>>(),
        [1, 1, 0, 1]
    );
}

#[test]
fn only_a_changed_watched_variable_restarts_relative_time() {
    for (event, set, clear) in [(36, 56, 57), (37, 57, 56), (27, 28, 29), (28, 29, 28)] {
        let mut m = Mission::new(&sections(&[
            (
                "Tags",
                &[
                    ("taginit", "0,n,init"),
                    ("tagset", "0,n,set"),
                    ("tagsame", "0,n,same"),
                    ("tagwait", "0,n,wait"),
                    ("tagclock", "0,n,clock"),
                    ("tagother", "0,n,other"),
                    ("tagabsolute", "0,n,absolute"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("init", "A,<none>,Init,0,1,1,1,0"),
                    ("set", "A,<none>,Set,0,1,1,1,0"),
                    ("same", "A,<none>,Same,0,1,1,1,0"),
                    ("wait", "A,<none>,Wait,0,1,1,1,0"),
                    ("clock", "A,<none>,Clock,0,1,1,1,0"),
                    ("other", "A,<none>,Other,0,1,1,1,0"),
                    ("absolute", "A,<none>,Absolute,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("init", "1,47,0,0"),
                    ("set", "1,47,0,15"),
                    ("same", "1,47,0,19"),
                    ("wait", &format!("2,{event},0,3,13,0,10")),
                    ("clock", "1,13,0,10"),
                    ("other", "2,13,0,30,37,0,4"),
                    ("absolute", &format!("2,{event},0,3,47,0,10")),
                ],
            ),
            (
                "Actions",
                &[
                    ("init", &action_line(clear, "3", "A")),
                    ("set", &action_line(set, "3", "A")),
                    ("same", &action_line(set, "3", "A")),
                ],
            ),
        ]));
        for tick in [0, 150, 225, 285, 374] {
            m.advance(tick);
        }
        assert_eq!(m.triggers[3].timer_origin, 225);
        assert_eq!(m.triggers[3].execution_count, 0);
        assert_eq!(m.triggers[4].last_executed_tick, Some(150));
        assert_eq!(m.triggers[5].timer_origin, 0);
        assert_eq!(m.triggers[6].last_executed_tick, Some(225));
        m.advance(375);
        assert_eq!(m.triggers[3].last_executed_tick, Some(375));
    }
}

#[test]
fn script_local_set_and_clear_rearm_only_on_changes() {
    let mut m = Mission::new(&sections(&[
        ("Tags", &[("tag", "0,n,wait")]),
        ("Triggers", &[("wait", "A,<none>,Wait,0,1,1,1,0")]),
        ("Events", &[("wait", "2,13,0,1,37,0,3")]),
        ("TeamTypes", &[("0", "team")]),
        ("team", &[("Script", "signal")]),
        ("ScriptTypes", &[("0", "signal")]),
        ("signal", &[("0", "39,3"), ("1", "39,3"), ("2", "40,3")]),
    ]));
    let mut b = rera21_sim::battle::Battle::new(10, 10, vec![move_unit(1, 1, 1)], vec![false; 100]);
    b.set_campaign(true);
    let group = m.scripted.start("team", 0);
    m.bind_arrival(group, 1);
    for origin in [1, 1, 3] {
        b.tick();
        m.tick_teams(&mut b);
        assert_eq!(m.triggers[0].timer_origin, origin);
    }
    m.advance(17);
    assert_eq!(m.triggers[0].execution_count, 0);
    m.advance(18);
    assert_eq!(m.triggers[0].execution_count, 1);
}

#[test]
fn crate_once_all_needs_distinct_tagged_collectors_and_global_pulses_do_not_stick() {
    let mut m = Mission::new(&sections(&[
        ("Tags", &[("group", "1,Group,tag"), ("any", "2,Any,global")]),
        (
            "Triggers",
            &[
                ("tag", "A,<none>,Tag,0,1,1,1,0"),
                ("global", "A,<none>,Any,0,1,1,1,0"),
            ],
        ),
        ("Events", &[("tag", "1,49,0,77"), ("global", "1,50,0,88")]),
    ]));
    m.configure_world(
        None,
        &BTreeMap::from([("1".into(), "group".into()), ("2".into(), "group".into())]),
    );
    for (tick, picker) in [(1, 1), (2, 1), (3, 3), (4, 2)] {
        m.observe_crate_pickup(picker);
        m.advance(tick);
        assert_eq!(m.triggers[0].execution_count, u32::from(tick == 4));
        assert_eq!(m.triggers[1].execution_count, tick - 1);
    }
    m.advance(5);
    m.advance(6);
    assert_eq!(m.triggers[1].execution_count, 4);
}

fn poll_steps(tags: &[(&str, &str)], kinds: [u32; 4]) -> [u32; 4] {
    let ids = ["a", "b", "c", "d"];
    let mut map = sections(&[
        (
            "Triggers",
            &[
                ("a", "A,<none>,A,0,1,1,1,0"),
                ("b", "A,<none>,B,0,1,1,1,0"),
                ("c", "A,<none>,C,0,1,1,1,0"),
                ("d", "A,<none>,D,0,1,1,1,0"),
                ("wait", "A,<none>,Later,0,1,1,1,0"),
            ],
        ),
        ("Tags", tags),
        ("Events", &[("wait", "1,13,0,20")]),
    ]);
    map.get_mut("Events").unwrap().extend(
        ids.into_iter()
            .zip(kinds)
            .map(|(key, kind)| (key.to_owned(), format!("1,{kind},0,10"))),
    );
    let mut mission = Mission::new(&map);
    let mut first = [u32::MAX; 4];
    for tick in 149..=153 {
        mission.advance(tick);
        for (i, id) in ids.iter().enumerate() {
            if mission.triggers[mission.find_trigger(id).unwrap()].last_executed_tick == Some(tick)
            {
                first[i] = first[i].min(tick);
            }
        }
    }
    first
}

#[test]
fn tag_cursor_follows_live_tag_order_when_one_shots_retire() {
    let mut tags = [
        ("x", "0,A,a"),
        ("y", "0,B,b"),
        ("z", "0,C,c"),
        ("w", "0,D,d"),
    ];
    assert_eq!(poll_steps(&tags, [13; 4]), [150, 151, 150, 152]);
    assert_eq!(poll_steps(&tags, [47; 4]), [150, 151, 150, 152]);
    assert_eq!(poll_steps(&tags, [47, 13, 47, 13]), [150, 151, 150, 152]);
    tags.reverse();
    assert_eq!(poll_steps(&tags, [13; 4]), [152, 150, 151, 150]);
}

#[test]
fn tag_cursor_counts_repeating_and_not_yet_ready_entries() {
    let mut tags = [
        ("x", "2,A,a"),
        ("y", "0,B,b"),
        ("z", "0,C,c"),
        ("w", "0,D,d"),
    ];
    assert_eq!(poll_steps(&tags, [13; 4]), [150, 150, 151, 150]);
    for (i, row) in ["2,A,a", "2,B,b", "2,C,c", "2,D,d"].into_iter().enumerate() {
        tags[i].1 = row;
    }
    assert_eq!(poll_steps(&tags, [13; 4]), [150; 4]);
    let gap = [
        ("x", "0,A,a"),
        ("t", "0,Later,wait"),
        ("y", "0,B,b"),
        ("z", "0,C,c"),
        ("w", "0,D,d"),
    ];
    assert_eq!(poll_steps(&gap, [13; 4]), [150, 150, 151, 150]);
}

#[test]
fn tag_cursor_keeps_attachment_and_house_delivery_order() {
    let mut m = Mission::new(&sections(&[
        (
            "Triggers",
            &[
                ("a", "A,child,A,0,1,1,1,0"),
                ("b", "A,<none>,B,0,1,1,1,0"),
                ("c", "A,<none>,C,0,1,1,1,0"),
                ("d", "A,<none>,D,0,1,1,1,0"),
                ("child", "A,<none>,Child,0,1,1,1,0"),
            ],
        ),
        (
            "Tags",
            &[
                ("x", "0,A,a"),
                ("y", "0,B,b"),
                ("z", "0,C,c"),
                ("w", "0,D,d"),
            ],
        ),
        (
            "Events",
            &[
                ("a", "1,8,0,0"),
                ("b", "1,8,0,0"),
                ("c", "1,8,0,0"),
                ("d", "1,8,0,0"),
                ("child", "1,8,0,0"),
            ],
        ),
        (
            "Actions",
            &[
                ("a", "1,11,4,A,0,0,0,0,A"),
                ("b", "1,11,4,B,0,0,0,0,A"),
                ("c", "1,11,4,C,0,0,0,0,A"),
                ("d", "1,11,4,D,0,0,0,0,A"),
                ("child", "1,11,4,CHILD,0,0,0,0,A"),
            ],
        ),
    ]));
    m.advance(0);
    assert_eq!(
        m.texts.iter().map(String::as_str).collect::<Vec<_>>(),
        ["CHILD", "A", "C", "D", "B"]
    );
    m.advance(1);
    assert_eq!(m.texts.len(), 5);
}

#[test]
fn waypoint_particles_start_by_ordinal_stop_by_cell_and_keep_trigger_order() {
    let mut mission = cue_mission(concat!(
        "5,88,0,0,0,0,0,0,F,89,0,-1,0,0,0,0,F,",
        "88,0,3,0,0,0,0,A,88,0,-1,0,0,0,0,A,89,0,0,0,0,0,0,ZZ"
    ));
    let _ = mission.advance(0);
    let expected = |system, x, y| WorldEffect::Particles { system, x, y };
    assert_eq!(
        mission.drain_effects(),
        [
            expected(Some(0), 8, 7),
            expected(None, 8, 7),
            expected(Some(3), 1, 1)
        ]
    );
    let cues = mission.status().cues;
    assert_eq!(
        cues.iter()
            .map(|c| (c.kind, c.value.as_str()))
            .collect::<Vec<_>>(),
        [(88, "0"), (89, ""), (88, "3")]
    );
}
