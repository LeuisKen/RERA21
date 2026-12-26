use std::collections::{BTreeMap, HashMap, HashSet};

use super::Support;
use super::apply;
use super::{Battle, Rules};
use crate::mission::{Mission, Sections, WorldEffect};

fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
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

#[test]
fn scripted_detonation_obeys_configured_radius_beyond_sixteen_cells() {
    use rera21_sim::battle::{KIND_TANK, SIDE_ENEMY, Unit};

    let rules = Rules::new(&sections(&[
        ("General", &[("DropPodWeapon", "Detonator")]),
        ("Detonator", &[("Warhead", "Wide"), ("Damage", "20")]),
        (
            "Wide",
            &[
                ("CellSpread", "19"),
                ("PercentAtMax", "100%"),
                ("Verses", "100%"),
            ],
        ),
    ]));
    let units = [19, 20]
        .into_iter()
        .map(|x| Unit {
            id: x as u32,
            side: SIDE_ENEMY,
            kind: KIND_TANK,
            x,
            y: 3,
            hp: 100,
        })
        .collect();
    let mut battle = Battle::new(32, 8, units, vec![false; 32 * 8]);
    battle.set_campaign(true);
    super::detonate_warhead_action(&mut battle, Some(&rules), 0, 0, 3);
    assert_eq!(battle.units()[0].hp, 80);
    assert_eq!(battle.units()[1].hp, 100);
}

fn tech_mission() -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    mission
}

fn tech_rules() -> Rules {
    Rules::new(&sections(&[
        ("InfantryTypes", &[("0", "E1")]),
        ("BuildingTypes", &[("0", "GAPILL")]),
        (
            "E1",
            &[("TechLevel", "1"), ("Cost", "200"), ("Strength", "125")],
        ),
        (
            "GAPILL",
            &[
                ("TechLevel", "2"),
                ("Cost", "300"),
                ("Strength", "400"),
                ("Owner", "Americans"),
            ],
        ),
    ]))
}

fn set_tech(type_id: &str, level: i32) -> WorldEffect {
    WorldEffect::SetObjectTechLevel {
        type_id: type_id.into(),
        level,
    }
}

#[test]
fn apply_set_tech_level_change_repeat_unknown_and_none_rules() {
    let mut battle = Battle::new(8, 8, vec![], vec![false; 64]);
    let mut rules = tech_rules();
    let mut meta = HashMap::new();
    let mut next_id = 1;
    let mut registered = HashSet::new();
    let mut mission = tech_mission();

    assert_eq!(rules.get("E1").unwrap().tech_level, 1);

    // Negative disable.
    mission.push_effect_for_test(set_tech("E1", -1));
    assert!(apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert_eq!(rules.get("E1").unwrap().tech_level, -1);

    // Unlock.
    mission.push_effect_for_test(set_tech("E1", 2));
    assert!(apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert_eq!(rules.get("E1").unwrap().tech_level, 2);

    // Repeat same level → false; effect still consumed.
    mission.push_effect_for_test(set_tech("E1", 2));
    assert!(!apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert!(mission.drain_effects().is_empty());

    // Unknown object: consume, do not invent.
    mission.push_effect_for_test(set_tech("NOPE", 5));
    assert!(!apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert!(rules.get("NOPE").is_none());

    // Disable another indexed techno.
    mission.push_effect_for_test(set_tech("GAPILL", -1));
    assert!(apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert_eq!(rules.get("GAPILL").unwrap().tech_level, -1);

    // Mixed with a no-op destroy: both consumed; tech change still reports true.
    mission.push_effect_for_test(WorldEffect::Destroy(vec![]));
    mission.push_effect_for_test(set_tech("E1", 3));
    assert!(apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert_eq!(rules.get("E1").unwrap().tech_level, 3);
    assert!(mission.drain_effects().is_empty());

    // None rules: effect drained, session rules untouched.
    mission.push_effect_for_test(set_tech("E1", 9));
    assert!(!apply(
        &mut battle,
        None,
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut Support::default(),
    ));
    assert_eq!(rules.get("E1").unwrap().tech_level, 3);
    assert!(mission.drain_effects().is_empty());
}
