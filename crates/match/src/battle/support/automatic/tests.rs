use super::super::{PowerCue, Sections};
use super::*;
use rera21_sim::battle::{KIND_TANK, Unit};

fn catalog() -> Sections {
    let mut map = Sections::new();
    let mut section = |id: &str, fields: &[(&str, &str)]| {
        map.insert(
            id.into(),
            fields.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
        );
    };
    section(
        "SuperWeaponTypes",
        &[
            ("1", "Skip"),
            ("2", "Iron"),
            ("3", "Weather"),
            ("4", "Shield"),
            ("5", "Eye"),
        ],
    );
    section("Skip", &[("Type", "Unknown")]);
    section(
        "Weather",
        &[
            ("Type", "LightningStorm"),
            ("RechargeTime", "0"),
            ("IsPowered", "yes"),
            ("AIDefendAgainst", "yes"),
        ],
    );
    section("Iron", &[("Type", "IronCurtain")]);
    section("Shield", &[("Type", "ForceShield")]);
    section("Eye", &[("Type", "PsychicReveal")]);
    section(
        "BuildingTypes",
        &[("0", "Grid"), ("1", "Office"), ("2", "Pad")],
    );
    section("Grid", &[("Power", "500"), ("SuperWeapon", "Weather")]);
    section(
        "Office",
        &[("Factory", "BuildingType"), ("SuperWeapon2", "Iron")],
    );
    section("Pad", &[("SuperWeapon", "Shield")]);
    section(
        "General",
        &[
            ("AIIonCannonConYardValue", "90,70,50"),
            ("AIIonCannonPowerValue", "60,80,100"),
            ("AISuperDefenseProbability", "100,50,0"),
            ("AISuperDefenseFrames", "5"),
            ("AISuperDefenseDistance", "4"),
        ],
    );
    map
}
fn fixture() -> (Battle, HashMap<u32, UnitMeta>) {
    let actors = [
        (0, "Grid", 3, 4),
        (0, "Office", 6, 7),
        (1, "Office", 22, 19),
        (1, "Grid", 21, 19),
        (4, "Grid", 14, 14),
    ];
    let mut meta = HashMap::new();
    let units = actors
        .iter()
        .enumerate()
        .map(|(i, &(side, name, x, y))| {
            let id = i as u32 + 1;
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(name.into()),
                    max_hp: None,
                    sight: None,
                },
            );
            Unit {
                id,
                side,
                x,
                y,
                kind: KIND_BASE,
                hp: 900,
            }
        })
        .collect();
    let mut b = Battle::new(32, 32, units, vec![false; 1024]);
    assert!(b.set_skirmish_seats([(0, 1, false), (1, 0, true), (4, 1, false)]));
    b.seed_scenario(7);
    (b, meta)
}
#[test]
fn readiness_and_host_detection_are_distinct_edges() {
    let (mut b, mut meta) = fixture();
    let sections = catalog();
    let rules = Rules::new(&sections);
    let mut sw = Support::new(Some(&sections), 0);
    assert!(b.begin_buildup_for(4, 2));
    assert!(b.begin_buildup_for(5, 2));
    sw.sync_grid(&b, &meta, |s| s != 0);
    sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    assert!(sw.cues.is_empty());
    b.tick();
    sw.sync_grid(&b, &meta, |_| true);
    sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    assert_eq!(
        sw.cues,
        [
            PowerCue::Ready(PowerKind::IronCurtain),
            PowerCue::Ready(PowerKind::LightningStorm)
        ]
    );
    sw.cues.clear();
    b.tick();
    for _ in 0..3 {
        sw.sync_grid(&b, &meta, |_| true);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    }
    assert_eq!(sw.cues, [PowerCue::Detected { list_index: 2 }]);
    sw.cues.clear();
    sw.sync_grid(&b, &meta, |_| false);
    sw.sync_grid(&b, &meta, |_| true);
    sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    assert!(sw.cues.is_empty());
}
#[test]
fn weapon_choice_uses_difficulty_and_honors_live_authority_and_charge() {
    let (mut b, mut meta) = fixture();
    let sections = catalog();
    let rules = Rules::new(&sections);
    let mut sw = Support::new(Some(&sections), 0);
    let aim = Aim::seat(&b, 1, Some(0), None);
    assert_eq!(sw.strategy.strike(&mut b, &meta, aim, 0), Some((6, 7)));
    assert_eq!(sw.strategy.strike(&mut b, &meta, aim, 1), Some((3, 4)));
    let assigned = Aim {
        owner: (1, Some(4)).into(),
        quarry: 9,
        ..aim
    };
    assert_eq!(sw.strategy.strike(&mut b, &meta, assigned, 0), Some((3, 4)));
    sw.sync_grid(&b, &meta, |s| s != 1);
    sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    sw.fire_strategy(
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
        1,
        0,
        Some(0),
        None,
        true,
    );
    assert_eq!(sw.powers.storm_owner(), None);
    sw.sync_grid(&b, &meta, |_| true);
    sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    for (s, e) in [(4, Some(1)), (1, None), (1, Some(1))] {
        sw.fire_strategy(
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
            s,
            0,
            e,
            None,
            true,
        );
        assert_eq!(sw.powers.storm_owner(), None);
    }
    assert!(sw.gift_by_index(1, 1, true));
    sw.fire_strategy(
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
        1,
        0,
        Some(0),
        None,
        true,
    );
    assert_eq!(sw.powers.storm_owner(), Some(1));
    assert!(sw.team_super_gate(1, true).ready);
    assert!(!sw.owned[&(1.into(), sw.by_rule[&2])].ready);
    assert!(sw.owned[&(0.into(), sw.by_rule[&2])].ready);
}
#[test]
fn incoming_launch_arms_only_a_local_and_unexpired_defense() {
    let (mut b, mut meta) = fixture();
    let sections = catalog();
    let rules = Rules::new(&sections);
    let mut sw = Support::new(Some(&sections), 0);
    sw.bind_defenders(&[SkirmishSeat {
        side: 1,
        cpu: 3,
        team: 0,
    }]);
    sw.strategy.alert(&mut b, &meta, (3, 4));
    assert_eq!(sw.strategy.protection(1, 0), None);
    sw.sync_grid(&b, &meta, |_| true);
    sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
    assert!(sw.activate(
        "Weather",
        23,
        19,
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8)
    ));
    assert_eq!(sw.strategy.protection(1, 4), Some((22, 19)));
    assert_eq!(sw.strategy.protection(1, 5), None);
    b.tick();
    assert!(sw.gift_by_index(1, 3, true));
    sw.fire_strategy(
        &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
        1,
        0,
        Some(0),
        None,
        true,
    );
    assert!(!sw.owned.contains_key(&(1.into(), sw.by_rule[&3])));
}
#[test]
fn cluster_counts_share_cells_and_ignore_allied_and_wrong_kinds() {
    let mut units = Vec::new();
    for (i, (side, kind, x, y)) in [
        (0, KIND_INFANTRY, 5, 5),
        (0, KIND_INFANTRY, 6, 6),
        (1, KIND_INFANTRY, 8, 8),
        (0, KIND_TANK, 8, 7),
        (0, KIND_INFANTRY, 15, 15),
    ]
    .into_iter()
    .enumerate()
    {
        units.push(Unit {
            id: i as u32 + 1,
            side,
            kind,
            x,
            y,
            hp: 50,
        });
    }
    let mut b = Battle::new(24, 24, units, vec![false; 576]);
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    let rules = Rules::new(&catalog());
    let mut strategy = Strategy::default();
    let powers = powers::Powers::default();
    let aim = Aim::seat(&b, 1, None, Some((11, 3)));
    assert_eq!(
        strategy.crowded(&b, &rules, &HashMap::new(), &powers, aim, true),
        Some((6, 6))
    );
    assert_eq!(strategy.rally(&mut b, aim), Some((13, 5)));
    b.set_preferred_target_cell(1, Some((4, 4)));
    let aim = Aim::seat(&b, 1, None, None);
    assert_eq!(strategy.rally(&mut b, aim), Some((4, 4)));
    assert_eq!(
        strategy.crowded(&b, &rules, &HashMap::new(), &powers, aim, true),
        None
    );
}
