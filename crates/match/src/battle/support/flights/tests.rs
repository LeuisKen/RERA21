use super::*;
use crate::rules::Sections;

fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = Sections::new();
    for (name, pairs) in entries {
        map.insert(
            (*name).to_string(),
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

fn paradrop_rules() -> Rules {
    let ini = sections(&[
        ("InfantryTypes", &[("0", "E1"), ("1", "E2")]),
        ("AircraftTypes", &[("0", "PDPLANE")]),
        ("E1", &[("Strength", "125"), ("Speed", "4"), ("Sight", "5")]),
        ("E2", &[("Strength", "100"), ("Speed", "4"), ("Sight", "4")]),
        (
            "PDPLANE",
            &[("Strength", "200"), ("Speed", "12"), ("Sight", "6")],
        ),
    ]);
    Rules::new(&ini)
}

fn battle_host() -> (Battle, HashMap<u32, UnitMeta>, u32) {
    let mut battle = Battle::new(
        16,
        16,
        vec![
            Unit {
                id: 1,
                side: 0,
                x: 2,
                y: 2,
                hp: 800,
                kind: 2,
            },
            Unit {
                id: 2,
                side: 1,
                x: 14,
                y: 14,
                hp: 200,
                kind: 1,
            },
        ],
        vec![false; 256],
    );
    battle.set_campaign(true);
    let mut meta = HashMap::new();
    meta.insert(
        1,
        UnitMeta {
            type_id: Some("GACNST".into()),
            max_hp: Some(800),
            sight: Some(8),
        },
    );
    meta.insert(
        2,
        UnitMeta {
            type_id: Some("TARGET".into()),
            max_hp: Some(200),
            sight: Some(5),
        },
    );
    (battle, meta, 3)
}

#[test]
fn launch_rejects_missing_pdplane_without_remnants() {
    let ini = sections(&[
        ("InfantryTypes", &[("0", "E1")]),
        ("E1", &[("Strength", "100"), ("Speed", "4")]),
    ]);
    let rules = Rules::new(&ini);
    let (mut battle, mut meta, mut next_id) = battle_host();
    let before = battle.units().len();
    let mut flights = Flights::default();
    assert!(!flights.launch(
        1,
        (8, 8),
        &["E1".into()],
        &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
    ));
    assert!(flights.active.is_empty());
    assert_eq!(battle.units().len(), before);
    assert!(meta.keys().all(|&id| id == 1 || id == 2));
}

#[test]
fn launch_rejects_all_illegal_infantry_without_plane() {
    let rules = paradrop_rules();
    let (mut battle, mut meta, mut next_id) = battle_host();
    let before = battle.units().len();
    let mut flights = Flights::default();
    assert!(!flights.launch(
        1,
        (8, 8),
        &["PDPLANE".into(), "MISSING".into()],
        &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
    ));
    assert!(flights.active.is_empty());
    assert_eq!(battle.units().len(), before);
}

#[test]
fn an_unusable_drop_zone_allows_launch_but_the_transport_returns_with_its_load() {
    let rules = paradrop_rules();
    let (mut b, mut meta, mut next) = battle_host();
    b.set_surfaces(vec![true; 256], vec![false; 256]);
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (8, 8),
        &[team(6)],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    let plane = flights.active[0].plane;
    assert_eq!(flights.active[0].target, (8, 8));
    let mut passes = 0;
    for _ in 0..2500 {
        let last = b.airlift_stage(plane);
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        if last == Some(AirliftStage::Inbound)
            && b.airlift_stage(plane) == Some(AirliftStage::Releasing)
        {
            passes += 1;
        }
        assert!(flights.descents.is_empty());
        if flights.active.is_empty() {
            break;
        }
        assert_eq!(flights.active[0].cargo.count, 6);
    }
    assert_eq!(passes, 5);
    assert!(flights.active.is_empty());
    assert!(!meta.contains_key(&plane));
}

#[test]
fn water_approach_and_door_checks_use_the_same_shore_target() {
    let rules = paradrop_rules();
    let (mut b, mut meta, mut next) = battle_host();
    b.set_surfaces((0..256).map(|i| i / 16 >= 6).collect(), vec![false; 256]);
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (8, 8),
        &[team(6)],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    assert_eq!(flights.active[0].target, (5, 5));
}

#[test]
fn launch_allows_when_target_center_blocked_but_neighbors_free() {
    let rules = paradrop_rules();
    let (mut battle, mut meta, mut next_id) = battle_host();
    // Enemy occupies the ordered center; adjacent land cells stay free.
    let enemy = Unit {
        id: 3,
        side: 1,
        x: 10,
        y: 10,
        hp: 240,
        kind: 1,
    };
    assert!(battle.reinforce_as(enemy, 0));
    next_id = next_id.max(4);
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (10, 10),
        &["E1".into()],
        &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
    ));
    assert_eq!(flights.active.len(), 1);
}

#[test]
fn blocked_outlet_keeps_the_passenger_and_retries_the_same_door() {
    let rules = paradrop_rules();
    let (mut b, mut meta, mut next) = battle_host();
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (8, 8),
        &[team(2)],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    let plane = flights.active[0].plane;
    let outlet = |b: &Battle| {
        let [x, y, _] = b.airlift_position(plane, Some(false)).unwrap();
        ((x + 128).div_euclid(256), (y + 128).div_euclid(256))
    };
    for _ in 0..300 {
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        if b.airlift_stage(plane) == Some(AirliftStage::Releasing) {
            break;
        }
    }
    assert_eq!(b.airlift_stage(plane), Some(AirliftStage::Releasing));
    b.tick();
    let (x, y) = outlet(&b);
    let blocked_tick = b.tick_count();
    let obstacle = Unit {
        id: next,
        side: 0,
        kind: 2,
        x,
        y,
        hp: 800,
    };
    assert!(b.reinforce_exact(obstacle, 0));
    assert!(b.reserve_structure(next, 1, 1));
    flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
    assert!(flights.descents.is_empty());
    assert_eq!(flights.active[0].cargo.count, 2);
    assert!(!flights.active[0].right);
    assert_eq!(flights.active[0].visit, blocked_tick + DROP_INTERVAL);
    assert_eq!(flights.active[0].passes_left, DROP_PASSES - 1);
    assert!(b.remove_structure(next));
    next += 1;
    for _ in 1..DROP_INTERVAL {
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert!(flights.descents.is_empty());
    }
    b.tick();
    let expected = outlet(&b);
    flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
    assert_eq!(flights.descents.len(), 1);
    let d = &flights.descents[0];
    assert_eq!(d.start, blocked_tick + DROP_INTERVAL);
    assert_eq!(d.source, (plane, b.airlift_position(plane, None).unwrap()));
    assert_ne!(d.source.1, b.airlift_position(plane, Some(false)).unwrap());
    assert_eq!((d.x, d.y), expected);
    assert_eq!((d.x, d.y), (d.from_x, d.from_y));
    assert!(flights.active[0].right);
    assert_eq!(flights.active[0].cargo.count, 1);
    assert_eq!(flights.active[0].passes_left, DROP_PASSES);
    assert!(b.airlift_outlet_open(d.x, d.y, 0, KIND_INFANTRY));
    assert!(!b.airlift_outlet_open(d.x, d.y, 0, rera21_sim::battle::KIND_TANK));
}

#[test]
fn filter_cargo_preserves_groups_and_skips_non_infantry() {
    let rules = paradrop_rules();
    let mut ids = vec![CargoGroup::from("E1"); 40];
    ids[0].count = 500_000;
    ids.push("PDPLANE".into());
    let cargo: Vec<_> = filter_cargo(&rules, &ids).collect();
    assert_eq!(cargo.len(), 40);
    assert_eq!(cargo[0].count, 500_000);
    assert!(cargo.iter().all(|group| group.infantry == "E1"));
}

fn team(remaining: u32) -> CargoGroup {
    CargoGroup {
        infantry: "E1".into(),
        count: remaining,
    }
}

#[test]
fn airborne_look_projects_at_release_without_revealing_the_landing_site() {
    use crate::battle::{BattleSession, ScreenSight, VisionState};
    let mut session = BattleSession::new();
    let mut battle = Battle::new(48, 48, vec![], vec![false; 48 * 48]);
    battle.set_campaign(true);
    session.battle = Some(battle);
    session.rules = Some(paradrop_rules());
    session.vision = Some(VisionState::new(48, 48));
    session.screen_sight = Some(ScreenSight::new(48, 48, false));
    session.support.flights.descents.push(DescentView {
        type_id: "E1".into(),
        kind: KIND_INFANTRY,
        house: None,
        local_rank: None,
        chassis_yaw32: None,
        turret_yaw32: None,
        side: 0,
        x: 24,
        y: 24,
        from_x: 24,
        from_y: 24,
        spot: 4,
        id: 6,
        source: (5, [6144, 6144, 1500]),
        activation: 1,
        held_at: None,
        start: 0,
        end: 501,
        height: 1500,
        fall_speed: 3,
    });
    session.refresh_session_vision();
    session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
    assert_eq!(
        session.round_batch().chute_cues(),
        &[(5, [6144, 6144, 1500])]
    );
    assert_eq!(session.sight_scratch.len(), 1);
    for plane in [
        session.vision.as_ref().unwrap(),
        &session.screen_sight.as_ref().unwrap().plane,
    ] {
        assert!(plane.is_explored(12, 17));
        assert!(!plane.is_explored(11, 17));
        assert!(!plane.is_explored(24, 24));
    }
    assert_eq!(session.support.released_at(1).count(), 0);
    session.support.flights.descents[0].side = 1;
    session.refresh_session_vision();
    session.chute_cues.clear();
    session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
    assert!(session.round_batch().chute_cues().is_empty());
    assert!(session.sight_scratch.is_empty());
}

fn descent_fixture() -> DescentView {
    DescentView {
        type_id: "E1".into(),
        kind: KIND_INFANTRY,
        house: None,
        local_rank: None,
        chassis_yaw32: None,
        turret_yaw32: None,
        side: 0,
        x: 2,
        y: 2,
        from_x: 2,
        from_y: 2,
        spot: 4,
        id: 6,
        source: (5, [6144, 6144, 1500]),
        activation: 0,
        held_at: None,
        start: 100,
        end: 601,
        height: 1500,
        fall_speed: 3,
    }
}

#[test]
fn descent_visuals_are_local_to_the_visible_copy() {
    for (side, kind) in [(0, KIND_INFANTRY), (0, 1), (1, 1), (1, KIND_INFANTRY)] {
        let d = DescentView {
            side,
            kind,
            ..descent_fixture()
        };
        let unit = Unit {
            id: d.id,
            side,
            x: d.x,
            y: d.y,
            hp: 60,
            kind,
        };
        let mut battle = Battle::new(8, 8, vec![unit], vec![false; 64]);
        battle.set_campaign(true);
        battle.assign_mission_house(d.id, 17);
        assert!(battle.seed_veterancy(d.id, 200));
        let mut copy = d.clone();
        copy.bind_visuals(&battle);
        assert_eq!(copy.house, Some(17));
        assert_eq!(copy.local_passenger(), side == 0);
        assert_eq!(copy.local_rank, (side == 0).then_some(2));
        assert_eq!(d.house, None);
        assert_eq!(d.local_rank, None);
        let json = serde_json::to_value(&copy).unwrap();
        assert_eq!(json, serde_json::to_value(&d).unwrap());
        for field in ["kind", "house", "localRank", "chassisYaw32", "turretYaw32"] {
            assert!(json.get(field).is_none());
        }
    }
}

#[test]
fn descent_is_accelerated_then_speed_limited() {
    let d = descent_fixture();
    assert_eq!(
        [100, 101, 102, 103, 104, 600, 601].map(|t| d.altitude(t)),
        [1500, 1499, 1497, 1494, 1491, 3, 0]
    );
    assert_eq!(DescentView::landing_delay(1500, 3), 501);
    assert_eq!(DescentView::landing_delay(1500, 6), 253);
    let ini = sections(&[("General", &[("ParachuteMaxFallRate", "-6")])]);
    assert_eq!(Rules::new(&ini).general.paradrop.fall_speed, 6);
}

#[test]
fn release_distance_keeps_subcell_precision() {
    assert!(in_drop_range((512, 512), (6, 2), 1024));
    assert!(!in_drop_range((511, 512), (6, 2), 1024));
    assert!(!in_drop_range((512, 511), (6, 2), 1024));
    assert!(in_drop_range((512, 512), (2, 2), 0));
}

#[test]
fn one_transport_per_group_enters_from_edge_and_keeps_the_squad_counted() {
    let rules = paradrop_rules();
    let (mut b, mut meta, mut next) = battle_host();
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (8, 8),
        &[team(8), "E2".into()],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    assert_eq!(flights.active.len(), 2);
    assert_eq!(flights.active[0].cargo.count, 8);
    assert_eq!(flights.active[1].cargo.infantry, "E2");
    let plane = flights.active[0].plane;
    assert_eq!(b.sortie_home(plane), Some(1));
    assert_eq!(unit_pos(&b, plane).unwrap().1, 0);
    assert_eq!(meta[&plane].type_id.as_deref(), Some("PDPLANE"));
    assert!(b.air_height(plane) > 0);
}

#[test]
fn configured_plane_and_owning_edge_are_used_for_a_gift() {
    let ini = sections(&[
        (
            "General",
            &[
                ("ParadropPlane", "LIFTER"),
                ("FlightLevel", "880"),
                ("ParadropRadius", "768"),
            ],
        ),
        ("InfantryTypes", &[("0", "E1")]),
        ("AircraftTypes", &[("0", "LIFTER")]),
        ("E1", &[("Strength", "100"), ("Speed", "4")]),
        ("LIFTER", &[("Strength", "200"), ("Speed", "12")]),
    ]);
    let rules = Rules::new(&ini);
    let (mut b, mut meta, mut next) = battle_host();
    let mut flights = Flights::default();
    flights.edges.insert(0, Edge::East);
    assert!(flights.launch_for(
        0,
        None,
        (8, 8),
        &[team(6)],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    let plane = flights.active[0].plane;
    assert_eq!(unit_pos(&b, plane).unwrap().0, 15);
    assert_eq!(b.air_height(plane), 880);
    assert_eq!(meta[&plane].type_id.as_deref(), Some("LIFTER"));
}

#[test]
fn departure_holds_only_the_immediately_displaced_visit() {
    for between in [false, true] {
        let rules = paradrop_rules();
        let (mut b, mut meta, mut next) = battle_host();
        b.start_object_visits(&[]);
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (8, 8),
            &[team(3)],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        if between {
            let other = Unit {
                id: next,
                side: 0,
                kind: 1,
                x: 3,
                y: 13,
                hp: 50,
            };
            assert!(b.reinforce_as(other, 0));
            next += 1;
        }
        for _ in 0..500 {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            if flights.active.is_empty() {
                break;
            }
        }
        assert!(flights.active.is_empty());
        assert_eq!(flights.descents.len(), 3);
        let t = b.tick_count();
        for (index, d) in flights.descents.iter().enumerate() {
            let held = !between && index == 0;
            assert_eq!(d.held_at, held.then_some(t));
            let duration = DescentView::landing_delay(d.height, d.fall_speed);
            assert_eq!(d.end - d.start, duration + u32::from(held));
            assert_eq!(
                d.altitude(t - 1) - d.altitude(t),
                if held { 0 } else { d.fall_speed }
            );
            assert_eq!(d.altitude(t) - d.altitude(t + 1), d.fall_speed);
            assert!(d.altitude(d.end - 1) > 0);
            assert_eq!(d.altitude(d.end), 0);
        }
    }
}

#[test]
fn rows_are_released_during_flight_then_survive_departure() {
    for count in [6, 8, 9] {
        let rules = paradrop_rules();
        let (mut b, mut meta, mut next) = battle_host();
        let mut flights = Flights::default();
        assert!(flights.launch(
            1,
            (8, 8),
            &[team(count)],
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        let plane = flights.active[0].plane;
        let mut releases = Vec::new();
        let mut last = (0, 0);
        let mut moved = false;
        for _ in 0..700 {
            b.tick();
            flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            for drop in flights
                .descents
                .iter()
                .filter(|d| d.start == b.tick_count())
            {
                let plane_cell = unit_pos(&b, plane).unwrap();
                moved |= !releases.is_empty() && plane_cell != last;
                last = plane_cell;
                releases.push(drop.start);
                assert!(drop.end > drop.start);
            }
            if flights.active.is_empty() && flights.descents.is_empty() {
                break;
            }
        }
        assert_eq!(releases.len(), count as usize);
        assert!(releases.windows(2).all(|rows| rows[1] - rows[0] == 5));
        assert!(moved);
        assert!(flights.active.is_empty() && flights.descents.is_empty());
        assert!(unit_pos(&b, plane).is_none());
        assert_eq!(
            b.units().iter().filter(|u| u.kind == KIND_INFANTRY).count(),
            count as usize
        );
    }
}

#[test]
fn paratrooper_killed_during_descent_never_respawns_at_touchdown() {
    let rules = paradrop_rules();
    let (mut b, mut meta, mut next) = battle_host();
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (8, 8),
        &[team(1)],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    for _ in 0..300 {
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        if !flights.descents.is_empty() {
            break;
        }
    }
    let first = flights.descents[0].clone();
    assert_eq!(unit_pos(&b, first.id), Some((first.x, first.y)));
    assert_eq!(b.unit_sub_cell(first.id), Some(first.spot));
    assert_eq!(meta[&first.id].type_id.as_deref(), Some("E1"));
    b.scenario_destroy(&[first.id]);
    b.tick();
    flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
    assert!(flights.descents.is_empty());
    while b.tick_count() <= first.end {
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
    }
    assert!(!unit_alive(&b, first.id));
    assert!(b.units().iter().all(|u| u.kind != KIND_INFANTRY));
}

#[test]
fn aircraft_loss_cancels_only_unreleased_cargo_and_spares_other_sorties() {
    let rules = paradrop_rules();
    let (mut b, mut meta, mut next) = battle_host();
    let mut flights = Flights::default();
    assert!(flights.launch(
        1,
        (8, 8),
        &[team(8)],
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
    ));
    let plane = flights.active[0].plane;
    for _ in 0..300 {
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        if !flights.descents.is_empty() {
            break;
        }
    }
    let first = flights.descents[0].clone();
    assert_eq!(unit_pos(&b, first.id), Some((first.x, first.y)));
    b.scenario_destroy(&[plane]);
    while b.tick_count() <= first.end {
        b.tick();
        flights.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
    }
    assert_eq!(
        b.units().iter().filter(|u| u.kind == KIND_INFANTRY).count(),
        1
    );
    assert_eq!(unit_pos(&b, first.id), Some((first.x, first.y)));
    assert_eq!(b.unit_sub_cell(first.id), Some(first.spot));
    assert!(flights.active.is_empty() && flights.descents.is_empty());
}
