use super::super::{Rules, Sections};
use super::{FactoryLane, leptons_to_rel_cell, parse_exit_coord_cells};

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

#[test]
fn each_family_tag_fixes_one_exit_and_keeps_the_authored_standing_point() {
    let rules = Rules::new(&sections(&[
        (
            "BuildingTypes",
            &[
                ("0", "PILE"),
                ("1", "HAND"),
                ("2", "BRCK"),
                ("3", "VATS"),
                ("4", "BARE"),
            ],
        ),
        (
            "PILE",
            &[
                ("Factory", "InfantryType"),
                ("GDIBarracks", "yes"),
                ("ExitCoord", "-64,64,0"),
            ],
        ),
        (
            "HAND",
            &[
                ("Factory", "InfantryType"),
                ("NODBarracks", "yes"),
                ("ExitCoord", "0,0,0"),
            ],
        ),
        (
            "BRCK",
            &[
                ("Factory", "InfantryType"),
                ("YuriBarracks", "yes"),
                ("ExitCoord", "-64,64,0"),
            ],
        ),
        ("VATS", &[("Cloning", "yes"), ("YuriBarracks", "yes")]),
        (
            "BARE",
            &[("Factory", "InfantryType"), ("ExitCoord", "-64,64,0")],
        ),
    ]));
    let door = |id| rules.barracks_door(rules.get(id).unwrap().index);
    let first = |id| door(id).exits.into_iter().flatten().collect::<Vec<_>>();
    assert_eq!(
        (first("PILE"), door("PILE").stand),
        (vec![(1, 2)], (-64, 64))
    );
    assert_eq!((first("HAND"), door("HAND").stand), (vec![(2, 2)], (0, 0)));
    assert_eq!(
        (first("BRCK"), door("BRCK").stand),
        (vec![(2, 1)], (-64, 64))
    );
    assert_eq!((first("VATS"), door("VATS").stand), (vec![(2, 1)], (0, 0)));
    assert_eq!(door("BARE"), Default::default());
}

#[test]
fn real_war_factory_exit_offset_apron_and_delay() {
    // Verified 5x3 ground factory: ExitCoord 512,256,0 → (2,1); Bib door end x=4; .044 → 39.
    let ini = sections(&[
        ("BuildingTypes", &[("0", "GAWEAP")]),
        ("VehicleTypes", &[("0", "MTNK"), ("1", "BEAG")]),
        (
            "GAWEAP",
            &[
                ("Strength", "1000"),
                ("Foundation", "5x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                ("Bib", "yes"),
                ("ExitCoord", "512,256,0"),
                ("DeployTime", ".044"),
            ],
        ),
        ("MTNK", &[("Strength", "240"), ("Speed", "6")]),
        (
            "BEAG",
            &[
                ("Strength", "240"),
                ("Speed", "8"),
                ("ConsideredAircraft", "yes"),
            ],
        ),
    ]);
    let rules = Rules::new(&ini);
    let fact = rules.get("GAWEAP").unwrap();
    assert_eq!(fact.foundation, Some((5, 3)));
    let lane = rules
        .factory_lane(fact.index)
        .expect("ground weapons factory lane");
    assert_eq!(
        lane,
        FactoryLane {
            offset: Some((2, 1)),
            rest: [0; 3],
            apron: true,
            delay: 39,
            unload_rate: 0,
        }
    );
    // Door parking relative x = w - 1 when apron (Bib).
    let (w, _h) = fact.foundation.unwrap();
    let (sx, sy) = lane.offset.unwrap();
    assert_eq!((w - 1, sy), (4, 1));
    assert_eq!((sx, sy), (2, 1));

    let tank = rules.get("MTNK").unwrap();
    assert!(!rules.considered_aircraft(tank.index));
    let air = rules.get("BEAG").unwrap();
    assert!(rules.considered_aircraft(air.index));
}

#[test]
fn waiting_position_is_independent_of_apron_and_foundation() {
    assert_eq!(
        parse_exit_coord_cells("384,96,15"),
        Some(((2, 0), [-128, 96, 15]))
    );
    assert_eq!(
        parse_exit_coord_cells("400,100,-1"),
        Some(((2, 0), [-112, 100, -1]))
    );
    let offset = |size: &str, bib: &str, exit: &str| {
        let ini = sections(&[
            ("BuildingTypes", &[("0", "WEAP")]),
            (
                "WEAP",
                &[
                    ("Strength", "1000"),
                    ("Foundation", size),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("Bib", bib),
                    ("ExitCoord", exit),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let id = rules.get("WEAP").unwrap().index;
        rules.factory_lane(id).unwrap().offset
    };
    assert_eq!(offset("5x3", "yes", "384, 96, 0"), Some((2, 0)));
    assert_eq!(offset("5x3", "no", "384,96,0"), Some((2, 0)));
    assert_eq!(offset("4x3", "yes", "384,96,0"), Some((2, 0)));
    assert_eq!(offset("5x3", "yes", "384,96,1"), Some((2, 0)));
    assert_eq!(offset("5x3", "yes", "384,96.5,0"), Some((2, 0)));
    assert_eq!(offset("5x3", "yes", "512,0,0"), Some((2, 0)));
    assert_eq!(offset("5x3", "yes", "512,256,0"), Some((2, 1)));
    assert_eq!(offset("5x3", "yes", "512,512,0"), Some((2, 2)));
}

#[test]
fn malformed_exit_coord_falls_back_to_none_center() {
    let ini = sections(&[
        (
            "BuildingTypes",
            &[("0", "BAD1"), ("1", "BAD2"), ("2", "BAD3"), ("3", "OK")],
        ),
        (
            "BAD1",
            &[
                ("Strength", "800"),
                ("Foundation", "4x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                ("ExitCoord", "512,256"),
                ("DeployTime", "0"),
            ],
        ),
        (
            "BAD2",
            &[
                ("Strength", "800"),
                ("Foundation", "4x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                ("ExitCoord", "abc,1,0"),
                ("DeployTime", "1"),
            ],
        ),
        (
            "BAD3",
            &[
                ("Strength", "800"),
                ("Foundation", "4x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                ("ExitCoord", "1,2,3,4"),
                ("DeployTime", ".03"),
            ],
        ),
        (
            "OK",
            &[
                ("Strength", "800"),
                ("Foundation", "4x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                // Missing ExitCoord → center.
                ("Bib", "no"),
                ("DeployTime", "0"),
            ],
        ),
    ]);
    let rules = Rules::new(&ini);
    for id in ["BAD1", "BAD2", "BAD3", "OK"] {
        let t = rules.get(id).unwrap();
        let lane = rules.factory_lane(t.index).unwrap();
        assert_eq!(lane.offset, None, "{id} uses center fallback");
    }
    assert_eq!(
        rules
            .factory_lane(rules.get("BAD3").unwrap().index)
            .unwrap()
            .delay,
        27
    );
    assert!(
        !rules
            .factory_lane(rules.get("OK").unwrap().index)
            .unwrap()
            .apron
    );
}

#[test]
fn naval_and_non_factory_excluded() {
    let ini = sections(&[
        (
            "BuildingTypes",
            &[
                ("0", "NAVAL"),
                ("1", "YARD"),
                ("2", "NOWEAP"),
                ("3", "LAND"),
            ],
        ),
        (
            "NAVAL",
            &[
                ("Strength", "1000"),
                ("Foundation", "4x4"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                ("Naval", "yes"),
                ("ExitCoord", "512,256,0"),
                ("DeployTime", ".044"),
            ],
        ),
        (
            "YARD",
            &[
                ("Strength", "1000"),
                ("Foundation", "4x4"),
                ("Factory", "BuildingType"),
                ("WeaponsFactory", "yes"),
            ],
        ),
        (
            "NOWEAP",
            &[
                ("Strength", "1000"),
                ("Foundation", "5x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "no"),
                ("ExitCoord", "512,256,0"),
            ],
        ),
        (
            "LAND",
            &[
                ("Strength", "1000"),
                ("Foundation", "5x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                ("Naval", "no"),
                ("Bib", "yes"),
                ("ExitCoord", "512,256,0"),
                ("DeployTime", ".044"),
            ],
        ),
    ]);
    let rules = Rules::new(&ini);
    assert!(
        rules
            .factory_lane(rules.get("NAVAL").unwrap().index)
            .is_none()
    );
    assert!(
        rules
            .factory_lane(rules.get("YARD").unwrap().index)
            .is_none()
    );
    assert!(
        rules
            .factory_lane(rules.get("NOWEAP").unwrap().index)
            .is_none()
    );
    let land = rules
        .factory_lane(rules.get("LAND").unwrap().index)
        .unwrap();
    assert_eq!(land.offset, Some((2, 1)));
    assert!(land.apron);
    assert_eq!(land.delay, 39);
}

#[test]
fn case_insensitive_factory_keys() {
    let ini = sections(&[
        ("BuildingTypes", &[("0", "Weap")]),
        ("VehicleTypes", &[("0", "AirThing")]),
        (
            "Weap",
            &[
                ("Strength", "1000"),
                ("Foundation", "5x3"),
                ("Factory", "unittype"),
                ("WeaponsFactory", "YES"),
                ("Bib", "Yes"),
                ("ExitCoord", " 512 , 256 , 0 "),
                ("DeployTime", "0.044"),
            ],
        ),
        (
            "AirThing",
            &[("Strength", "100"), ("ConsideredAircraft", "YES")],
        ),
    ]);
    let rules = Rules::new(&ini);
    let lane = rules
        .factory_lane(rules.get("Weap").unwrap().index)
        .expect("case-folded UnitType factory");
    assert_eq!(lane.offset, Some((2, 1)));
    assert!(lane.apron);
    assert_eq!(lane.delay, 39);
    assert!(rules.considered_aircraft(rules.get("AirThing").unwrap().index));
}

#[test]
fn base_normal_defaults_yes_walls_excluded() {
    let ini = sections(&[
        (
            "BuildingTypes",
            &[("0", "YARD"), ("1", "WALL"), ("2", "GATE")],
        ),
        ("VehicleTypes", &[("0", "MTNK")]),
        (
            "YARD",
            &[
                ("Strength", "1000"),
                ("Foundation", "4x4"),
                ("ConstructionYard", "yes"),
            ],
        ),
        (
            "WALL",
            &[
                ("Strength", "300"),
                ("Foundation", "1x1"),
                ("Wall", "yes"),
                ("BaseNormal", "no"),
            ],
        ),
        (
            "GATE",
            &[
                ("Strength", "400"),
                ("Foundation", "1x2"),
                ("BaseNormal", "NO"),
            ],
        ),
        ("MTNK", &[("Strength", "240"), ("BaseNormal", "no")]),
    ]);
    let rules = Rules::new(&ini);
    let yard = rules.get("YARD").unwrap().index;
    let wall = rules.get("WALL").unwrap().index;
    let gate = rules.get("GATE").unwrap().index;
    let tank = rules.get("MTNK").unwrap().index;
    assert!(rules.base_normal(yard), "missing BaseNormal stays yes");
    assert!(!rules.base_normal(wall));
    assert!(!rules.base_normal(gate), "case-insensitive no");
    // Vehicles never enter the non-base-normal set; lookup still false for non-buildings.
    assert!(!rules.base_normal(tank));
    assert!(!rules.base_normal(u16::MAX));
}

#[test]
fn index_bounds_and_negative_exit_floor() {
    let ini = sections(&[
        ("BuildingTypes", &[("0", "NEG")]),
        (
            "NEG",
            &[
                ("Strength", "800"),
                ("Foundation", "3x3"),
                ("Factory", "UnitType"),
                ("WeaponsFactory", "yes"),
                // -385 → floor((128-385)/256) = floor(-257/256) = -2
                ("ExitCoord", "-385,-129,0"),
                ("DeployTime", "0"),
            ],
        ),
    ]);
    let rules = Rules::new(&ini);
    let idx = rules.get("NEG").unwrap().index;
    assert_eq!(rules.factory_lane(idx).unwrap().offset, Some((-2, -1)));
    // Out-of-range techno index.
    assert!(rules.factory_lane(u16::MAX).is_none());
    assert!(!rules.considered_aircraft(u16::MAX));
    assert!(!rules.considered_aircraft(idx));

    assert_eq!(leptons_to_rel_cell(512), Some(2));
    assert_eq!(leptons_to_rel_cell(256), Some(1));
    assert_eq!(leptons_to_rel_cell(-385), Some(-2));
    assert_eq!(leptons_to_rel_cell(-129), Some(-1));
    // Overflowing lepton sum → None (malformed center path).
    assert_eq!(parse_exit_coord_cells(&format!("{},0,0", i64::MAX)), None);
    assert_eq!(leptons_to_rel_cell(i64::MAX), None);
}
