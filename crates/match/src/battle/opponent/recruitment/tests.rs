use super::*;
use crate::rules::Sections;
use rera21_sim::battle::{KIND_BASE, KIND_INFANTRY, Unit};

fn specialist_catalog(engineer: &str, script: &str) -> Rules {
    let mut input = Sections::new();
    let mut put = |name: &str, pairs: &[(&str, &str)]| {
        input.insert(
            name.into(),
            pairs.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
        );
    };
    put("AI", &[("BuildConst", "Yard")]);
    put("BuildingTypes", &[("0", "Yard"), ("1", "School")]);
    put("Yard", &[("Factory", "BuildingType")]);
    put("School", &[("Factory", "InfantryType")]);
    put("InfantryTypes", &[("0", "Specialist")]);
    put(
        "Specialist",
        &[
            ("Engineer", engineer),
            ("Cost", "500"),
            ("TechLevel", "1"),
            ("Prerequisite", "School"),
        ],
    );
    put("TeamTypes", &[("0", "Raid")]);
    put("Raid", &[("TaskForce", "Crew"), ("Script", script)]);
    put("Crew", &[("0", "2,Specialist")]);
    put("ScriptTypes", &[("0", "Approach")]);
    put("Approach", &[("0", "54,0"), ("1", "0,6")]);
    let condition = format!("0000000003000000{}", "00".repeat(24));
    let trigger = format!("Team,Raid,<all>,1,4,<none>,{condition},30,10,30,1,0,0,0,<none>,0,1,1");
    put("AITriggerTypes", &[("T", &trigger)]);
    Rules::new(&input)
}

#[test]
fn engineering_teams_need_a_script_and_factory_but_not_a_damaging_weapon() {
    for (engineer, script, factory, admitted) in [
        ("yes", "Approach", "School", true),
        ("no", "Approach", "School", false),
        ("yes", "Missing", "School", false),
        ("yes", "Approach", "Yard", false),
    ] {
        let rules = specialist_catalog(engineer, script);
        let side = rera21_profiles::seats::side_for_row(rera21_profiles::seats::SOLO_MAX_SEATS - 1)
            .unwrap();
        let unit = |id, side, kind, x| Unit {
            id,
            side,
            kind,
            x,
            y: 2,
            hp: 100,
        };
        let units = vec![unit(1, 0, KIND_BASE, 22), unit(2, side, KIND_BASE, 2)];
        let mut b = Battle::new(24, 8, units, vec![false; 192]);
        assert!(b.set_skirmish_seats([(0, 0, false), (side, 0, true)]));
        let meta = HashMap::from([(
            2,
            UnitMeta {
                type_id: Some(factory.into()),
                max_hp: None,
                sight: None,
            },
        )]);
        let mut ai = Opponent::for_side(10_000, side, 2);
        ai.refresh(&b, &rules, &meta);
        ai.threat.add_anger(0, 5);
        ai.threat.rescan_indexed(&b, side, None);
        assert_eq!(ai.threat.enemy(), Some(0));
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(
            ai.triggers.active_desired(),
            admitted.then_some(2),
            "engineer={engineer}, script={script}, factory={factory}"
        );
        if admitted {
            for id in [3, 4] {
                assert!(b.reinforce(unit(id, side, KIND_INFANTRY, id as i32)));
                ai.triggers.accept_delivery("Specialist", false, id);
                assert_eq!(ai.triggers.launch_ready(&rules, &b), id == 4);
            }
            for id in [3, 4] {
                assert_eq!(ai.triggers.controller_team(id), Some(0));
            }
        }
    }
}

fn assault_catalog(capacity: &str) -> Rules {
    let mut input = Sections::new();
    let mut put = |name: &str, pairs: &[(&str, &str)]| {
        input.insert(
            name.into(),
            pairs.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
        );
    };
    put("AI", &[("BuildConst", "Yard")]);
    put(
        "BuildingTypes",
        &[("0", "Yard"), ("1", "School"), ("2", "Dock")],
    );
    put(
        "Yard",
        &[("Factory", "BuildingType"), ("ConstructionYard", "yes")],
    );
    put("School", &[("Factory", "InfantryType")]);
    put(
        "Dock",
        &[
            ("Factory", "UnitType"),
            ("Naval", "yes"),
            ("WaterBound", "yes"),
        ],
    );
    put("InfantryTypes", &[("0", "Rifle")]);
    put(
        "Rifle",
        &[
            ("Cost", "100"),
            ("Primary", "Gun"),
            ("TechLevel", "1"),
            ("Size", "1"),
        ],
    );
    put("Gun", &[("Range", "3"), ("Damage", "10"), ("ROF", "10")]);
    put("VehicleTypes", &[("0", "Ferry")]);
    put(
        "Ferry",
        &[
            ("Cost", "500"),
            ("TechLevel", "1"),
            ("Prerequisite", "Dock"),
            ("Naval", "yes"),
            ("Passengers", capacity),
            ("SizeLimit", "1"),
            ("SpeedType", "Hover"),
            ("MovementZone", "Amphibious"),
        ],
    );
    put("TeamTypes", &[("0", "Raid")]);
    put("Raid", &[("TaskForce", "Crew"), ("Script", "Assault")]);
    put("Crew", &[("0", "2,Rifle")]);
    put("ScriptTypes", &[("0", "Assault")]);
    put("Assault", &[("0", "54,0"), ("1", "53,0"), ("2", "0,2")]);
    let row = format!(
        "Team,Raid,<all>,1,-1,<none>,{},60,10,60,1,0,1,0,<none>,1,1,1",
        "00".repeat(32)
    );
    put("AITriggerTypes", &[("T", &row)]);
    Rules::new(&input)
}

#[test]
fn archipelago_recruits_embarks_and_resumes_the_attack_after_landing() {
    use super::super::ScriptContext;
    use rera21_sim::battle::{KIND_TANK, MOBILITY_AMPHIBIOUS};
    use rera21_sim::map::terrain::{Grid, LandKind};
    let side =
        rera21_profiles::seats::side_for_row(rera21_profiles::seats::SOLO_MAX_SEATS - 1).unwrap();
    for (islands, dock, capacity, expected) in [
        (false, false, "1", Some(2)),
        (true, false, "4", None),
        (true, true, "0", None),
        (true, true, "1", Some(3)),
        (true, true, "4", Some(3)),
    ] {
        let rules = assault_catalog(capacity);
        let unit = |id, side, kind, x, y| Unit {
            id,
            side,
            kind,
            x,
            y,
            hp: 2000,
        };
        let mut houses = vec![
            unit(1, 0, KIND_BASE, 24, 6),
            unit(2, side, KIND_BASE, 3, 6),
            unit(3, side, KIND_BASE, 4, 4),
        ];
        if dock {
            houses.push(unit(4, side, KIND_BASE, 11, 3));
        }
        let mut b = Battle::new(28, 14, houses, vec![false; 28 * 14]);
        assert!(b.set_skirmish_seats([(0, 0, false), (side, 0, true)]));
        let mut grid = Grid::default();
        grid.resize(28, 14);
        let mut water = vec![false; 28 * 14];
        if islands {
            for y in 0..14 {
                for x in 10..18 {
                    water[y * 28 + x] = true;
                    grid.cells_mut()[y * 28 + x].land = LandKind::Water;
                }
            }
        }
        b.set_surfaces(water, vec![false; 28 * 14]);
        assert!(b.bind_terrain(grid));
        let mut meta = HashMap::new();
        for (id, name) in [
            (1, "Yard"),
            (2, "Yard"),
            (3, "School"),
            (4, "Dock"),
            (5, "Rifle"),
            (6, "Rifle"),
            (7, "Ferry"),
        ] {
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(name.into()),
                    max_hp: None,
                    sight: None,
                },
            );
        }
        let mut ai = Opponent::for_side(10000, side, 2);
        ai.refresh(&b, &rules, &meta);
        ai.threat.add_anger(0, 5);
        ai.threat.rescan_indexed(&b, side, None);
        assert_eq!(ai.threat.enemy(), Some(0));
        ai.advance_triggers(&mut b, &rules, &meta);
        assert_eq!(
            ai.triggers.active_desired(),
            expected,
            "islands={islands},dock={dock},capacity={capacity}"
        );
        if expected != Some(3) {
            continue;
        }
        for id in [5, 6] {
            assert!(b.reinforce(unit(id, side, KIND_INFANTRY, 5, id as i32)));
            assert!(b.configure_lift(id, 0, 1, 1));
            ai.triggers.accept_delivery("Rifle", false, id);
        }
        assert!(b.reinforce_as(unit(7, side, KIND_TANK, 13, 6), MOBILITY_AMPHIBIOUS));
        let seats = capacity.parse().unwrap();
        assert!(b.configure_lift(7, seats, 1, 1));
        ai.triggers.accept_delivery("Ferry", false, 7);
        assert!(ai.triggers.launch_ready(&rules, &b));
        let mut share = StrategyShare::default();
        let mut powers = crate::battle::support::Support::default();
        let mut embarked = false;
        let mut crossed = false;
        let mut attacked = false;
        for _ in 0..1000 {
            b.tick();
            Opponent::prepare_strategy_share(&mut share, &b);
            ai.triggers.run_scripts(&mut ScriptContext {
                refresh_missions: true,
                b: &mut b,
                rules: &rules,
                programs: &rules.ai_plan.as_ref().unwrap().programs,
                meta: &mut meta,
                powers: &mut powers,
                side,
                enemy: Some(0),
                share: &share,
            });
            embarked |= b.cargo_count(7) == usize::from(seats.min(2));
            crossed |= b.cargo_count(7) == usize::from(seats.min(2))
                && b.units().iter().any(|u| u.id == 7 && u.x >= 18);
            attacked = b.ai_team_attacking(side, 5, 1) && b.ai_team_attacking(side, 6, 1);
            if attacked {
                break;
            }
        }
        assert!(
            embarked && crossed && attacked,
            "embarked={embarked},crossed={crossed}, attack={attacked}, units={:?}",
            b.units()
        );
        assert_eq!(b.cargo_count(7), 0);
        assert!(ai.triggers.controller_team(7).is_none());
    }
}
