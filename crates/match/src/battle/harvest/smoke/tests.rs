use super::*;
use rera21_sim::battle::{KIND_BASE, SIDE_PLAYER, Unit};

#[test]
fn vehicle_rules_filter_sparks_and_share_smoke_profiles_with_map_overrides() {
    let sections = |rows: &[(&str, &[(&str, &str)])]| -> MissionSections {
        rows.iter()
            .map(|(id, keys)| {
                (
                    (*id).into(),
                    keys.iter()
                        .map(|(k, v)| ((*k).into(), (*v).into()))
                        .collect(),
                )
            })
            .collect()
    };
    let rules = sections(&[
        (
            "AudioVisual",
            &[("ConditionYellow", "45%"), ("ConditionRed", ".2")],
        ),
        (
            "Tank",
            &[("DamageParticleSystems", "SparkSys,SmallGreySSys")],
        ),
        (
            "Scout",
            &[("DamageParticleSystems", "SmallGreySSys,Second")],
        ),
        ("Gun", &[("DamageParticleSystems", "SparkSys")]),
        ("SparkSys", &[("BehavesLike", "Spark"), ("Spawns", "yes")]),
        (
            "SmallGreySSys",
            &[
                ("BehavesLike", "Smoke"),
                ("Spawns", "yes"),
                ("HoldsWhat", "SmallGreySmoke"),
                ("SpawnFrames", "10"),
                ("SpawnRadius", "5"),
                ("Slowdown", ".0025"),
                ("SpawnCutoff", "13"),
                ("SpawnTranslucencyCutoff", "12.5"),
            ],
        ),
        (
            "Second",
            &[
                ("BehavesLike", "Smoke"),
                ("Spawns", "yes"),
                ("HoldsWhat", "SmallGreySmoke"),
                ("SpawnFrames", "1"),
                ("Lifetime", "5"),
            ],
        ),
        (
            "SmallGreySmoke",
            &[
                ("BehavesLike", "Smoke"),
                ("Image", "SGRYSMK1"),
                ("MaxEC", "80"),
                ("Velocity", "9"),
                ("Deacc", ".05"),
                ("Translucency", "50"),
                ("EndStateAI", "20"),
                ("StateAIAdvance", "4"),
                ("DeleteOnStateLimit", "yes"),
            ],
        ),
    ]);
    let map = sections(&[("Tank", &[("DamageSmokeOffset", "128,128,0")])]);
    let mut session = BattleSession::new();
    let vents = session.harvest.read_smoke(
        Some(&map),
        Some(&rules),
        [("Tank", 400), ("Scout", 175), ("Gun", 100)].into_iter(),
        None,
    );
    assert_eq!(vents.len(), 2);
    let tank = &vents[0].1;
    assert_eq!(
        (tank.yellow_max, tank.red_floor, tank.red_ceil, tank.offset),
        (180, 80, 81, [128, 128, 0])
    );
    assert_eq!(tank.sources.len(), 1);
    assert_eq!(&*tank.sources[0].image, "SGRYSMK1");
    let p = tank.sources[0].profile;
    assert_eq!((p.interval, p.radius, p.lifetime), (10, 5, u32::MAX));
    assert_eq!(
        (p.slowdown, p.cutoff, p.fade),
        (2500, 13 * ONE, 12 * ONE + ONE / 2)
    );
    assert_eq!(
        (p.max_ec, p.velocity, p.deceleration),
        (80, 9 * ONE, ONE / 20)
    );
    assert_eq!((p.end, p.advance, p.delete_at_end), (20, 4, true));
    let scout = &vents[1].1;
    assert_eq!(scout.sources[0].profile.lifetime, 5);
    assert!(Arc::ptr_eq(&scout.sources[1], &tank.sources[0]));

    let partial = sections(&[("smallgreyssys", &[("ParticleCap", "7")])]);
    let full = sections(&[(
        "SmallGreySSys",
        &[
            ("ParticleCap", "1"),
            ("BehavesLike", "Smoke"),
            ("HoldsWhat", "SmallGreySmoke"),
        ],
    )]);
    let mut reload = |map: &MissionSections| {
        session
            .harvest
            .read_smoke(Some(map), Some(&rules), [("Tank", 400)].into_iter(), None)
    };
    // Each condition inherits independently. 30% scales after parsing,
    // whereas .30 has already rounded to a slightly larger scalar.
    for (key, literal, expected) in [
        ("ConditionYellow", "37.5%", (150, 80, 81)),
        ("ConditionYellow", "0.3749", (149, 80, 81)),
        ("ConditionYellow", "0", (0, 80, 81)),
        ("ConditionRed", "30%", (180, 120, 120)),
        ("ConditionRed", ".30", (180, 120, 121)),
        ("ConditionRed", "", (180, 80, 81)),
    ] {
        let overlay = sections(&[("AudioVisual", &[(key, literal)])]);
        let loaded = reload(&overlay);
        let vent = &loaded[0].1;
        assert_eq!(
            (vent.yellow_max, vent.red_floor, vent.red_ceil),
            expected,
            "{literal}"
        );
    }
    assert!(reload(&partial).is_empty());
    assert_eq!(reload(&full)[0].1.sources[0].profile.interval, 10);

    let mut minimal = rules;
    minimal.remove("AudioVisual");
    let loaded =
        session
            .harvest
            .read_smoke(None, Some(&minimal), [("Tank", 401)].into_iter(), None);
    let vent = &loaded[0].1;
    assert_eq!(
        (vent.yellow_max, vent.red_floor, vent.red_ceil),
        (200, 200, 201)
    );
}

#[test]
fn completed_empty_dump_opens_vents_once_and_smoke_survives_the_berth() {
    let mut rules = crate::rules::Rules::new(&MissionSections::from([
        (
            "General".into(),
            vec![("ChronoHarvTooFarDistance".into(), "12".into())],
        ),
        ("VehicleTypes".into(), vec![("0".into(), "CMIN".into())]),
        ("BuildingTypes".into(), vec![("0".into(), "GAREFN".into())]),
        (
            "CMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Teleporter".into(), "yes".into()),
                ("Harvester".into(), "yes".into()),
                ("Storage".into(), "20".into()),
            ],
        ),
        (
            "GAREFN".into(),
            vec![
                ("Refinery".into(), "yes".into()),
                ("Strength".into(), "1000".into()),
            ],
        ),
    ]));
    let art = MissionSections::from([
        (
            "GAREFN".into(),
            vec![
                ("RefinerySmokeOffsetOne".into(), "-92,-208,312".into()),
                ("RefinerySmokeOffsetTwo".into(), "-92,208,312".into()),
                ("RefinerySmokeOffsetThree".into(), "128,128,0".into()),
                ("RefinerySmokeOffsetFour".into(), "0,0,0".into()),
                ("RefinerySmokeFrames".into(), "1".into()),
                ("RefinerySmokeParticleSystem".into(), "Chimney".into()),
            ],
        ),
        (
            "Chimney".into(),
            vec![
                ("BehavesLike".into(), "Smoke".into()),
                ("HoldsWhat".into(), "Wisp".into()),
                ("SpawnFrames".into(), "1".into()),
            ],
        ),
        (
            "Wisp".into(),
            vec![
                ("BehavesLike".into(), "Smoke".into()),
                ("Image".into(), "Cloud".into()),
                ("Damage".into(), "1".into()),
                ("Translucency".into(), "50".into()),
                ("Velocity".into(), "9".into()),
                ("MaxEC".into(), "80".into()),
            ],
        ),
    ]);
    rules.general.enter_ticks = 4;
    rules.general.unload_ticks = 7;
    rules.general.harvester_dump_ticks = 3;
    let mut s = BattleSession::new();
    assert!(
        s.harvest
            .read_smoke(None, Some(&art), std::iter::empty(), None)
            .is_empty()
    );
    let mut b = Battle::new(
        16,
        16,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 8,
                y: 3,
                hp: 100,
                kind: rera21_sim::battle::KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
        ],
        vec![false; 256],
    );
    b.set_economy(1000);
    b.set_campaign(true);
    assert!(b.configure_body_turn(1, 225));
    assert!(b.seed_body_yaw(1, 64));
    assert!(b.reserve_structure(2, 4, 3));
    assert!(b.set_refinery_dock(2));
    for (id, name) in [(1, "CMIN"), (2, "GAREFN")] {
        s.unit_meta.insert(
            id,
            super::super::UnitMeta {
                type_id: Some(name.into()),
                max_hp: None,
                sight: None,
            },
        );
    }
    s.harvest
        .bind_player_miners(&mut b, &rules, &s.unit_meta, &[]);
    s.harvest
        .dock_at(&mut b, &rules, &s.unit_meta, &[(1, 2)], 0);
    for _ in 0..35 {
        b.tick();
        s.harvest.visit_missions(&mut b, &rules, &s.unit_meta);
        s.harvest.tick(&mut b, &rules, &s.unit_meta);
        if s.refinery_smoke().next().is_some() {
            break;
        }
    }
    let seen = s.refinery_smoke().collect::<Vec<_>>();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|p| p.damaging));
    assert_eq!(
        (
            seen[0].owner,
            seen[0].cell,
            seen[0].image,
            seen[0].translucency
        ),
        (2, (2, 2), "Cloud", 50)
    );
    assert_eq!(seen[0].offset, [-92, -208, 322]);
    assert_eq!(seen[1].offset, [-92, 208, 322]);
    b.tick();
    s.harvest.visit_missions(&mut b, &rules, &s.unit_meta);
    assert_eq!(s.refinery_smoke().count(), 2);
    assert!(s.refinery_smoke().all(|p| p.offset[2] > 322));
}

#[test]
fn scenario_sources_keep_other_system_slots_and_honor_map_extensions() {
    let rules = MissionSections::from([
        (
            "ParticleSystems".into(),
            vec![("7".into(), "Flash".into()), ("8".into(), "Vent".into())],
        ),
        (
            "Vent".into(),
            vec![
                ("BehavesLike".into(), "Smoke".into()),
                ("HoldsWhat".into(), "Dust".into()),
                ("Spawns".into(), "yes".into()),
                ("SpawnFrames".into(), "4".into()),
            ],
        ),
        (
            "Dust".into(),
            vec![
                ("BehavesLike".into(), "Smoke".into()),
                ("Image".into(), "Cloud".into()),
                ("MaxEC".into(), "70".into()),
            ],
        ),
    ]);
    let map = MissionSections::from([
        (
            "ParticleSystems".into(),
            vec![("1".into(), "VENT".into()), ("2".into(), "Local".into())],
        ),
        (
            "Local".into(),
            vec![
                ("BehavesLike".into(), "Smoke".into()),
                ("HoldsWhat".into(), "Dust".into()),
                ("Spawns".into(), "yes".into()),
                ("SpawnFrames".into(), "1".into()),
            ],
        ),
        ("Dust".into(), vec![("Image".into(), "Override".into())]),
    ]);
    let mut b = Battle::new(
        8,
        8,
        vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_BASE,
            x: 2,
            y: 2,
            hp: 100,
        }],
        vec![false; 64],
    );
    b.set_campaign(true);
    let mut s = BattleSession::new();
    let _ = s
        .harvest
        .read_smoke(Some(&map), Some(&rules), std::iter::empty(), Some(&mut b));
    for id in 0..=3 {
        b.start_scenario_smoke(id, 3, 4);
    }
    b.tick();
    assert_eq!(b.damage_smoke().count(), 2);
    assert!(b.damage_smoke().all(|p| p.image == "Override"));
    b.tick();
    assert_eq!(b.damage_smoke().count(), 3);
}
