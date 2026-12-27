use super::*;
use crate::battle::live::MissionHouses;
use crate::battle::spawn_arrivals;
use crate::mission::Sections;
use crate::rules::Rules;
use std::collections::HashMap;

fn sections() -> Sections {
    [
        ("Basic", vec![("Player", "Blue")]),
        ("Houses", vec![("0", "Blue"), ("1", "Red")]),
        ("Blue", vec![("Country", "Blue")]),
        ("Red", vec![("Country", "Red")]),
        ("TeamTypes", vec![("0", "Team")]),
        (
            "Team",
            vec![
                ("House", "Red"),
                ("TaskForce", "Force"),
                ("Waypoint", "B"),
                ("Droppod", "yes"),
                ("UseTransportOrigin", "yes"),
                ("TransportWaypoint", "C"),
            ],
        ),
        ("TaskForces", vec![("0", "Force")]),
        ("Force", vec![("0", "2,Scout"), ("1", "1,Truck")]),
        (
            "Waypoints",
            vec![("1", "10018"), ("2", "18018"), ("3", "11018")],
        ),
        ("Tags", vec![("t", "0,Send,trigger")]),
        ("Triggers", vec![("trigger", "Red,<none>,Send,0,1,1,1,0")]),
        ("Events", vec![("trigger", "1,8,0,0")]),
        ("Actions", vec![("trigger", "1,80,1,Team,0,0,0,0,D")]),
        (
            "General",
            vec![("ParadropPlane", "Carrier"), ("ParadropRadius", "1024")],
        ),
        ("InfantryTypes", vec![("0", "Scout")]),
        ("VehicleTypes", vec![("0", "Truck")]),
        ("AircraftTypes", vec![("0", "Carrier")]),
        ("Scout", vec![("Strength", "90"), ("Speed", "4")]),
        ("Truck", vec![("Strength", "100"), ("Speed", "6")]),
        (
            "Carrier",
            vec![("Strength", "200"), ("Speed", "12"), ("ROT", "2")],
        ),
    ]
    .into_iter()
    .map(|(k, rows)| {
        (
            k.to_owned(),
            rows.into_iter()
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .collect(),
        )
    })
    .collect()
}

#[test]
fn team_airlift_edge_uses_actual_house_even_without_starting_units() {
    let mut map = sections();
    map.insert(
        "Blue".into(),
        vec![
            ("Country".into(), "Red".into()),
            ("Edge".into(), "West".into()),
        ],
    );
    map.insert(
        "Red".into(),
        vec![
            ("Country".into(), "Delta".into()),
            ("Edge".into(), "South".into()),
        ],
    );
    let team = map.get_mut("Team").unwrap();
    for (key, value) in team {
        if key == "House" {
            *value = "Delta".into();
        }
        if key == "UseTransportOrigin" {
            *value = "no".into();
        }
    }
    let mut support = Support::default();
    support.flights.index_house_edges(&map);
    assert_eq!(support.flights.house_edges["RED"], Edge::South);
    assert_eq!(support.flights.house_edges["DELTA"], Edge::South);
    assert_eq!(support.flights.house_edges["BLUE"], Edge::West);
    let mut mission = Mission::new(&map);
    let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
    battle.set_campaign(true);
    let orders = mission.advance(0);
    let mut next_id = 1;
    spawn_arrivals(
        &mut LiveBattle::new(
            &mut battle,
            &Rules::new(&map),
            &mut HashMap::new(),
            &mut next_id,
        ),
        Some(MissionHouses {
            mission: &mut mission,
            registered: &mut HashSet::new(),
        }),
        &mut support,
        orders,
    );
    assert_eq!(battle.units().len(), 1);
    assert_eq!(battle.units()[0].y, battle.map_height() - 1);
    assert_eq!(support.flights.active[0].target, (18, 11));
}

#[test]
fn team_airlift_mixed_manifest_and_carrier_loss() {
    for interrupt in [false, true] {
        let mut map = sections();
        map.get_mut("Team")
            .unwrap()
            .push(("VeteranLevel".into(), "3".into()));
        let rules = Rules::new(&map);
        let mut mission = Mission::new(&map);
        let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
        battle.set_campaign(true);
        let mut registered = HashSet::new();
        let mut support = Support::default();
        let mut meta = HashMap::new();
        let mut next_id = 1;
        let orders = mission.advance(0);
        spawn_arrivals(
            &mut LiveBattle::new(&mut battle, &rules, &mut meta, &mut next_id),
            Some(MissionHouses {
                mission: &mut mission,
                registered: &mut registered,
            }),
            &mut support,
            orders,
        );
        assert_eq!(battle.units().len(), 1);
        assert_eq!(support.flights.active.len(), 1);
        assert_eq!(support.flights.active[0].target, (18, 11));
        let carrier = battle.units()[0];
        assert_eq!((carrier.x, carrier.y), (18, 18));
        assert_eq!(battle.mission_house(carrier.id), mission.house_slot("Red"));
        let mut released = Vec::new();
        for _ in 0..1600 {
            battle.tick();
            support.visit_transports(&mut LiveBattle::new(
                &mut battle,
                &rules,
                &mut meta,
                &mut next_id,
            ));
            support.bind_air_teams(&mut battle, &mut mission, &mut registered);
            for (drop, _) in support.released_at(battle.tick_count()) {
                assert_eq!(drop.source.0, carrier.id);
                assert!(registered.contains(&drop.id));
                assert_eq!(
                    battle.veteran_level(drop.id),
                    Some(rera21_sim::battle::VeteranLevel::Elite)
                );
                assert_eq!(battle.mission_house(drop.id), mission.house_slot("Red"));
                assert!(battle.air_height(drop.id) > 0);
                released.push(drop.id);
                if interrupt {
                    battle.scenario_destroy(&[carrier.id]);
                }
            }
            if support.flights.teams.is_empty() {
                break;
            }
        }
        assert!(support.flights.teams.is_empty());
        assert!(support.flights.descents.is_empty());
        assert_eq!(released.len(), if interrupt { 1 } else { 3 });
        for (i, id) in released.into_iter().enumerate() {
            let ui = battle.units().binary_search_by_key(&id, |u| u.id).unwrap();
            let passenger = battle.units()[ui];
            assert_eq!(
                passenger.kind,
                if i < 2 { KIND_INFANTRY } else { KIND_TANK }
            );
            assert_eq!(passenger.side, carrier.side);
            assert!(!battle.parachuting_at(ui));
            assert_eq!(battle.air_height(id), 0);
        }
    }
}

#[test]
fn team_airlift_bad_cargo_and_missing_plane_do_not_instant_spawn() {
    for missing in ["AircraftTypes", "VehicleTypes"] {
        let mut map = sections();
        map.remove(missing);
        let mut mission = Mission::new(&map);
        let mut battle = Battle::new(40, 40, vec![], vec![false; 1600]);
        battle.set_campaign(true);
        let mut support = Support::default();
        let mut next_id = 1;
        let orders = mission.advance(0);
        assert_eq!(orders.len(), 1);
        spawn_arrivals(
            &mut LiveBattle::new(
                &mut battle,
                &Rules::new(&map),
                &mut HashMap::new(),
                &mut next_id,
            ),
            Some(MissionHouses {
                mission: &mut mission,
                registered: &mut HashSet::new(),
            }),
            &mut support,
            orders,
        );
        assert!(battle.units().is_empty() && support.flights.active.is_empty());
        assert_eq!(next_id, 1);
    }
}
