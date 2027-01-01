use super::*;
use crate::rules::Sections;
use rera21_sim::battle::{SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL, Unit, UnitSpec, default_hp};
use std::collections::HashMap;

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

fn open_map(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w * h) as usize]
}

fn meta(id: u32, type_id: &str) -> (u32, UnitMeta) {
    (
        id,
        UnitMeta {
            type_id: Some(type_id.to_string()),
            max_hp: None,
            sight: None,
        },
    )
}

fn armed(damage: i32, range_cells: i32, rof: u16) -> UnitSpec {
    UnitSpec {
        max_hp: 200,
        targets: TARGETS_ALL,
        range_256: range_cells.saturating_mul(256),
        damage,
        rof,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    }
}

#[test]
fn hunters_bind_type_weights_without_overwriting_general_or_other_types() {
    use rera21_sim::battle::OrderTarget;
    let rules = Rules::new(&sections(&[
        (
            "General",
            &[
                ("TargetEffectivenessCoefficientDefault", "-300"),
                ("TargetDistanceCoefficientDefault", "-1"),
                ("EnemyHouseThreatBonus", "3"),
            ],
        ),
        (
            "VehicleTypes",
            &[("0", "SCOUT"), ("1", "PATROL"), ("2", "RATED")],
        ),
        (
            "SCOUT",
            &[
                ("TargetEffectivenessCoefficient", "-350"),
                ("targeteffectivenesscoefficient", "0"),
                ("EnemyHouseThreatBonus", "0"),
            ],
        ),
        (
            "RATED",
            &[
                ("MyEffectivenessCoefficient", "2.5"),
                ("TargetSpecialThreatCoefficient", "-3"),
                ("TargetStrengthCoefficient", "4"),
                ("TargetDistanceCoefficient", "-0.5"),
            ],
        ),
    ]));
    assert_eq!(rules.threat_overrides.len(), 2);
    let weights = |id| {
        let index = rules.get(id).unwrap().index;
        rules
            .threat_overrides
            .iter()
            .find(|row| row.0 == index)
            .unwrap()
            .1
    };
    let rated = weights("RATED");
    assert_eq!(rated.my_effectiveness_q16, 5 << 15);
    assert_eq!(rated.target_effectiveness_q16, -300 << 16);
    assert_eq!(rated.target_special_threat_q16, -3 << 16);
    assert_eq!(rated.target_strength_q16, 4 << 16);
    assert_eq!(rated.target_distance_q16, -1 << 15);
    assert_eq!(weights("SCOUT").enemy_house_bonus_q16, 3 << 16);

    // The nearer contact is armed. Only one type ignores its return fire.
    let unit = |id, side, x| Unit {
        id,
        side,
        kind: KIND_TANK,
        x,
        y: 0,
        hp: 100,
    };
    let mut battle = Battle::new(
        8,
        1,
        vec![
            unit(1, SIDE_PLAYER, 0),
            unit(2, SIDE_ENEMY, 5),
            unit(3, SIDE_ENEMY, 6),
        ],
        open_map(8, 1),
    );
    battle.set_campaign(true);
    assert!(battle.configure(1, armed(1, 4, 1)));
    assert!(battle.configure(2, armed(1, 4, 1)));
    for (kind, target) in [("PATROL", 3), ("SCOUT", 2), ("PATROL", 3)] {
        let meta = HashMap::from([meta(1, kind)]);
        SessionAbilities::new(Some(&rules), &mut battle, &meta);
        battle.scenario_hunt(&[1]);
        assert_eq!(
            battle.player_order_target(1),
            Some(OrderTarget::Attack { target })
        );
    }
}

#[test]
fn experience_uses_victim_prices_and_truncates_each_type_before_dividing() {
    use crate::battle::factory::PriceBook;
    use crate::rules::CostBonus;
    let rules = Rules::new(&sections(&[
        ("General", &[("VeteranRatio", "3")]),
        ("VehicleTypes", &[("0", "A")]),
        ("InfantryTypes", &[("0", "B")]),
        (
            "A",
            &[("Cost", "101"), ("Strength", "100"), ("Trainable", "yes")],
        ),
        ("B", &[("Cost", "150"), ("Strength", "100")]),
    ]));
    let metadata = HashMap::from([meta(1, "A"), meta(2, "B")]);
    let units = vec![
        Unit {
            id: 1,
            kind: KIND_TANK,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 100,
        },
        Unit {
            id: 2,
            kind: KIND_INFANTRY,
            side: SIDE_ENEMY,
            x: 1,
            y: 0,
            hp: 100,
        },
    ];
    for (infantry_1000, promoted) in [(1000, true), (500, false), (0, false)] {
        let mut b = Battle::new(2, 1, units.clone(), open_map(2, 1));
        let mut session = SessionAbilities::new(Some(&rules), &mut b, &metadata);
        let mut own = PriceBook::default();
        own.add_plant(CostBonus {
            units_1000: 250,
            ..Default::default()
        });
        session.bind_crew_prices(&mut b, &rules, SIDE_PLAYER, 0, own);
        session.bind_crew_prices(&mut b, &rules, SIDE_ENEMY, 1, PriceBook::default());
        let mut victim = PriceBook::default();
        victim.add_plant(CostBonus {
            infantry_1000,
            units_1000: 500,
            ..Default::default()
        });
        session.bind_crew_prices(&mut b, &rules, SIDE_ENEMY, 1, victim);
        // Victim's book prices A at floor(101 / 2) = 50, even though
        // the attacker's own book prices the same vehicle at 25.
        assert_eq!(b.abilities_award_kill(1, 2), promoted);
    }
}

#[test]
fn self_healing_uses_the_global_rate_independently_of_repair_services() {
    for (rate, expected) in [
        (".016", 14),
        (".030", 26),
        ("0", 1),
        (".001", 1),
        ("100", 90_000),
    ] {
        let rules = Rules::new(&sections(&[(
            "General",
            &[
                ("RepairRate", rate),
                ("URepairRate", ".125"),
                ("IRepairRate", ".25"),
                ("SelfHealUnitFrames", "60"),
            ],
        )]));
        let repair = repair_from(rules.general.repair);
        assert_eq!(repair.self_heal_period, expected);
        assert_eq!(repair.u_repair_period, 112);
        assert_eq!(repair.i_repair_period, 225);
        assert_eq!(rules.general.repair.self_heal_unit_frames, 60);
    }
}

#[test]
fn mutation_binds_only_the_animation_requested_infantry() {
    let rules = Rules::new(&sections(&[
        ("General", &[("AnimToInfantry", "First,Second,Tank")]),
        ("InfantryTypes", &[("0", "First"), ("1", "Second")]),
        ("VehicleTypes", &[("0", "Tank")]),
        ("First", &[("Strength", "70")]),
        ("Second", &[("Strength", "90")]),
        ("Tank", &[("Strength", "100")]),
    ]));
    let mut session = SessionAbilities::default();
    let mut battle = Battle::new(4, 4, vec![], open_map(4, 4));
    session.bind_mutation(&mut battle, &rules, Some((1, 61)));
    assert_eq!(
        session.mutation_bind(),
        (rules.get("Second").unwrap().index + 1, 61)
    );
    for invalid in [Some((2, 61)), Some((3, 61)), Some((0, 0)), None] {
        session.bind_mutation(&mut battle, &rules, invalid);
        assert_eq!(session.mutation_bind(), (0, 0));
    }
}

#[test]
fn fortress_identity_and_crush_rules_survive_binding() {
    let rules = Rules::new(&sections(&[
        ("VehicleTypes", &[("0", "SREF"), ("1", "BFRT")]),
        ("InfantryTypes", &[("0", "GUARD")]),
        (
            "CombatDamage",
            &[
                ("OpenToppedDamageMultiplier", "1.2"),
                ("OpenToppedRangeBonus", "2"),
                ("OpenToppedWarpDistance", "7"),
            ],
        ),
        (
            "BFRT",
            &[
                ("Strength", "600"),
                ("Speed", "4"),
                ("Cost", "2000"),
                ("Size", "6"),
                ("Passengers", "5"),
                ("SizeLimit", "2"),
                ("OpenTopped", "yes"),
                ("Crusher", "yes"),
                ("OmniCrusher", "yes"),
                ("MovementZone", "CrusherAll"),
                ("OmniCrushResistant", "yes"),
            ],
        ),
        (
            "SREF",
            &[("Strength", "150"), ("Speed", "4"), ("Crusher", "yes")],
        ),
        (
            "GUARD",
            &[("Strength", "125"), ("Speed", "4"), ("Crushable", "no")],
        ),
    ]));
    let heavy = rules.get("BFRT").unwrap();
    let light = rules.get("SREF").unwrap();
    assert_ne!(heavy.index, light.index);
    assert_eq!(
        (
            heavy.strength,
            heavy.cost,
            heavy.passengers,
            heavy.size_limit
        ),
        (600, 2000, 5, 2)
    );
    assert_eq!(rules.general.combat.open_topped_damage_1000, 1200);
    assert_eq!(rules.general.combat.open_topped_range_bonus_cells, 2);
    assert_eq!(rules.general.combat.open_topped_warp_distance_cells, 7);
    assert!(rules.abilities(heavy.index).unwrap().crush_walls);
    let mut battle = Battle::new(
        8,
        3,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 600,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 1,
                hp: 150,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 3,
                y: 0,
                hp: 600,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 4,
                y: 0,
                hp: 150,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 5,
                y: 0,
                hp: 125,
                kind: KIND_INFANTRY,
            },
        ],
        open_map(8, 3),
    );
    let types = HashMap::from([
        meta(1, "BFRT"),
        meta(2, "SREF"),
        meta(3, "BFRT"),
        meta(4, "SREF"),
        meta(5, "GUARD"),
    ]);
    for id in 1..=5 {
        let ty = rules.get(types[&id].type_id.as_deref().unwrap()).unwrap();
        assert!(super::super::configure_techno(&mut battle, id, ty));
    }
    let _session = SessionAbilities::new(Some(&rules), &mut battle, &types);
    assert!(battle.is_open_topped(1));
    assert!(!battle.is_open_topped(2));
    assert!(!battle.can_move_over(&[1], 3));
    for id in [4, 5] {
        assert!(battle.can_move_over(&[1], id));
        assert!(!battle.can_move_over(&[2], id));
    }
}

#[test]
fn rules_to_gunner_rider_elite_fire_and_score_flags() {
    let ini = sections(&[
        ("VehicleTypes", &[("0", "FV"), ("1", "MTNK")]),
        ("InfantryTypes", &[("0", "E1")]),
        (
            "FV",
            &[
                ("Strength", "200"),
                ("Speed", "6"),
                ("Gunner", "yes"),
                ("WeaponCount", "2"),
                ("Weapon1", "Rocket"),
                ("Weapon2", "MachineGun"),
                ("EliteWeapon2", "EliteMG"),
                ("OpenTopped", "yes"),
                ("Passengers", "1"),
                ("Size", "1"),
                ("SizeLimit", "1"),
                ("Primary", "Rocket"),
                ("Trainable", "yes"),
                ("BerserkFriendly", "yes"),
                ("DontScore", "yes"),
            ],
        ),
        (
            "E1",
            &[
                ("Strength", "125"),
                ("Speed", "4"),
                ("IFVMode", "1"),
                ("OpenTransportWeapon", "-1"),
                ("Primary", "M1Carbine"),
                ("ElitePrimary", "EliteCarbine"),
                ("Trainable", "yes"),
            ],
        ),
        (
            "MTNK",
            &[
                ("Strength", "300"),
                ("Speed", "4"),
                ("Primary", "TankGun"),
                ("ElitePrimary", "EliteTank"),
                ("Trainable", "yes"),
                ("Cost", "100"),
            ],
        ),
        (
            "Rocket",
            &[
                ("Damage", "10"),
                ("Range", "5"),
                ("ROF", "8"),
                ("Warhead", "HE"),
            ],
        ),
        (
            "MachineGun",
            &[
                ("Damage", "25"),
                ("Range", "4"),
                ("ROF", "6"),
                ("Warhead", "SA"),
            ],
        ),
        (
            "EliteMG",
            &[
                ("Damage", "40"),
                ("Range", "5"),
                ("ROF", "5"),
                ("Warhead", "SA"),
            ],
        ),
        (
            "M1Carbine",
            &[
                ("Damage", "20"),
                ("Range", "4"),
                ("ROF", "5"),
                ("Warhead", "SA"),
                ("FireInTransport", "yes"),
            ],
        ),
        (
            "EliteCarbine",
            &[
                ("Damage", "35"),
                ("Range", "5"),
                ("ROF", "4"),
                ("Warhead", "SA"),
            ],
        ),
        (
            "TankGun",
            &[
                ("Damage", "30"),
                ("Range", "5"),
                ("ROF", "10"),
                ("Warhead", "HE"),
            ],
        ),
        (
            "EliteTank",
            &[
                ("Damage", "55"),
                ("Range", "6"),
                ("ROF", "8"),
                ("Warhead", "HE"),
            ],
        ),
        (
            "HE",
            &[(
                "Verses",
                "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
            )],
        ),
        (
            "SA",
            &[(
                "Verses",
                "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
            )],
        ),
    ]);
    let rules = Rules::new(&ini);
    let mut battle = Battle::new(
        10,
        4,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 1,
                y: 2,
                hp: 200,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_PLAYER,
                x: 4,
                y: 1,
                hp: 300,
                kind: KIND_TANK,
            },
            Unit {
                id: 9,
                side: SIDE_ENEMY,
                x: 6,
                y: 2,
                // Keep the target in the roster for both damage observations.
                hp: 1000,
                kind: KIND_INFANTRY,
            },
        ],
        open_map(10, 4),
    );
    battle.set_campaign(true);
    assert!(battle.configure(1, armed(20, 4, 5)));
    assert!(battle.configure(3, armed(10, 5, 8)));
    assert!(battle.configure(5, armed(30, 5, 10)));
    assert!(battle.configure_lift(3, 1, 1, 1));

    let mut meta_map = HashMap::new();
    meta_map.insert(meta(1, "E1").0, meta(1, "E1").1);
    meta_map.insert(meta(3, "FV").0, meta(3, "FV").1);
    meta_map.insert(meta(5, "MTNK").0, meta(5, "MTNK").1);
    meta_map.insert(meta(9, "E1").0, meta(9, "E1").1);

    let mut session = SessionAbilities::new(Some(&rules), &mut battle, &meta_map);
    assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 1, SIDE_PLAYER));
    assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 3, SIDE_PLAYER));
    assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 5, SIDE_PLAYER));
    assert!(session.bind_unit(&mut battle, &meta_map, Some(&rules), 9, SIDE_ENEMY));

    // BerserkFriendly / DontScore come from rules, not hard-coded false.
    let fv = rules.get("FV").unwrap();
    let fv_ab = rules.abilities(fv.index).unwrap();
    assert!(fv_ab.berserk_friendly);
    assert!(fv_ab.dont_score);
    assert!(battle.is_gunner(3));
    assert!(battle.is_open_topped(3));

    // Board GI → IFVMode=1 swaps host to MachineGun (damage 25).
    // Keep the tank idle until promotion. An earlier autonomous shot
    // could otherwise arrive during the ElitePrimary observation.
    battle.scenario_sleep(&[5, 9]);
    assert!(battle.board(&[(1, 1)], 3, 1, 1));
    let enemy_hp = |b: &Battle| b.units().iter().find(|u| u.id == 9).map(|u| u.hp).unwrap();
    let before_mg = enemy_hp(&battle);
    battle.attack(&[3], 9);
    // A launch and its contact can be separated by another round.
    // Check the firer's own damage, independent of other attackers.
    let mut mg_launched = false;
    let mut mg_hit = None;
    for _ in 0..48 {
        battle.tick();
        assert!(!battle.shots().iter().any(|s| s.from == 5));
        if let Some(s) = battle.shots().iter().find(|s| s.from == 3 && s.to == 9) {
            assert_eq!(s.effect.gunner_mode, Some(1));
            mg_launched = true;
        }
        if let Some(hit) = battle.combat_wounds().iter().find(|w| w.3 == 3 && w.0 == 9) {
            mg_hit = Some(hit.5);
            break;
        }
    }
    assert!(mg_launched);
    assert_eq!(mg_hit, Some(25));
    let after_mg = enemy_hp(&battle);
    assert!(
        before_mg - after_mg >= 20,
        "IFVMode=1 MachineGun (25) must land harder than empty Rocket (10); delta={}",
        before_mg - after_mg
    );

    // Promote tank → ElitePrimary (55) then fire.
    assert!(battle.abilities_promote(5, 2));
    assert_eq!(battle.veteran_level(5), Some(VeteranLevel::Elite));
    let before_elite = enemy_hp(&battle);
    battle.scenario_wake(&[5]);
    battle.attack(&[5], 9);
    // A launch and its contact can be separated by another round.
    // Check the firer's own damage, independent of other attackers.
    let mut elite_launched = false;
    let mut elite_hit = None;
    for _ in 0..48 {
        battle.tick();
        elite_launched |= battle.shots().iter().any(|s| s.from == 5 && s.to == 9);
        if let Some(hit) = battle.combat_wounds().iter().find(|w| w.3 == 5 && w.0 == 9) {
            elite_hit = Some(hit.5);
            break;
        }
    }
    assert!(elite_launched);
    assert_eq!(elite_hit, Some(55));
    let after_elite = enemy_hp(&battle);
    assert!(
        before_elite - after_elite >= 50,
        "ElitePrimary TankGun (55) must apply; delta={}",
        before_elite - after_elite
    );

    // DontScore IFV kill awards no XP.
    assert!(
        !battle.abilities_award_kill(5, 3),
        "DontScore victim must not grant XP"
    );

    // The occupied mode survives promotion without a second rules bind.
    assert!(battle.abilities_promote(3, 2));
    assert_eq!(battle.gunner_mode(3), Some(1));
    session.settle_after_sim(&mut battle, &meta_map, Some(&rules), true);
    assert!(battle.is_gunner(3));
}

/// The keys of the type decide, not its name. Only the airfield outranks
/// Landable, and FlyBy outranks Fighter.
#[test]
fn an_aircraft_type_names_the_end_of_its_flights() {
    let kinds = [
        ("BOUND", "AirportBound Landable", Landing::Airfield),
        ("PADS", "Landable", Landing::Airfield),
        ("OPEN", "Landable FlyBy", Landing::Ground),
        ("CARGO", "", Landing::Never(Passing::Never)),
        ("ACE", "Fighter", Landing::Never(Passing::Loaded)),
        ("SCOUT", "Fighter FlyBy", Landing::Never(Passing::Always)),
    ];
    let mut map = sections(&[("General", &[("PadAircraft", "PADS")])]);
    let mut list = Vec::new();
    for (name, keys, _) in kinds {
        let mut rows = vec![("Strength", "100"), ("Locomotor", "Aircraft")];
        rows.extend(keys.split_whitespace().map(|key| (key, "yes")));
        map.extend(sections(&[(name, &rows)]));
        list.push((list.len().to_string(), name.to_string()));
    }
    map.insert("AircraftTypes".into(), list);
    let rules = Rules::new(&map);
    for (name, _, expected) in kinds {
        let techno = rules.get(name).unwrap();
        let profile = rules.abilities(techno.index).unwrap();
        assert_eq!(landing(&rules, techno, profile), expected, "{name}");
    }
}

#[test]
fn temporal_passenger_obeys_bound_warp_distance_and_transport_permission() {
    use crate::battle::{BattleResponse, BattleSession};
    use serde_json::json;

    // A target six cells from the host is inside the extended weapon
    // range, but outside the default tether. An unarmed host isolates the beam.
    for (distance, permission, frozen) in [
        (None, "yes", false),
        (Some("7"), "yes", true),
        (Some("7"), "no", false),
    ] {
        let mut body = json!({
            "op": "start", "profileId": "yuri", "width": 12, "height": 8, "blocked": [],
            "rules": {
                "InfantryTypes": [["0","RIDER"]],
                "VehicleTypes": [["0","BUS"],["1","TRUCK"]],
                "CombatDamage": [["OpenToppedRangeBonus","2"],["OpenToppedDamageMultiplier","1.2"]],
                "RIDER": [["Strength","100"],["Speed","4"],["Size","1"],["Primary","Ray"]],
                "BUS": [["Strength","200"],["Speed","5"],["Sight","8"],["OpenTopped","yes"],
                    ["Passengers","2"],["SizeLimit","1"]],
                "TRUCK": [["Strength","300"],["Speed","5"],["Armor","heavy"]],
                "Ray": [["Damage","8"],["Range","5"],["ROF","120"],["Speed","100"],
                    ["Projectile","Beam"],["IsRadBeam","yes"],["Warhead","Shift"],
                    ["FireInTransport",permission]],
                "Beam": [["Inviso","yes"]],
                "Shift": [["Temporal","yes"],["Verses","100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,0%"]]
            },
            "types": {"1":"RIDER","2":"BUS","3":"TRUCK"},
            "units": [
                {"id":1,"side":0,"kind":0,"x":1,"y":3,"hp":100},
                {"id":2,"side":0,"kind":1,"x":2,"y":3,"hp":240},
                {"id":3,"side":1,"kind":1,"x":8,"y":3,"hp":240}
            ]
        });
        if let Some(value) = distance {
            body["rules"]["CombatDamage"]
                .as_array_mut()
                .unwrap()
                .push(json!(["OpenToppedWarpDistance", value]));
        }
        let mut session = BattleSession::new();
        let start = session.handle(&serde_json::to_vec(&body).unwrap());
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        let board = session.contextual_order(&[1], 2).unwrap();
        assert!(matches!(
            session.dispatch(board),
            BattleResponse::State { .. }
        ));
        let mut shot = false;
        for _ in 0..80 {
            session.step(1, &[]);
            let world = session.battle.as_ref().unwrap();
            shot |= world
                .shots()
                .iter()
                .any(|s| s.from == 1 && s.to == 3 && s.beam.is_some());
        }
        let world = session.battle.as_ref().unwrap();
        assert!(world.is_carried(1));
        assert_eq!(shot, permission == "yes");
        assert_eq!(world.is_warped(3), frozen);
        assert_eq!(world.units().iter().find(|u| u.id == 3).unwrap().hp, 300);
    }
}
