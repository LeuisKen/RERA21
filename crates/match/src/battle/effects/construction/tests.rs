use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{KIND_BASE, Unit, default_hp};

use super::super::{Battle, Rules, UnitMeta};
use super::find_product_producer_free;
use crate::mission::{Mission, Sections};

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

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        x,
        y,
        hp: default_hp(kind),
        kind,
    }
}

fn dual_house_mission() -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[
                ("Country", "Greeks"),
                ("Allies", "Greece"),
                ("Credits", "50"),
                ("NodeCount", "1"),
                ("000", "GAPOWR,1,1"),
            ],
        ),
        (
            "Soviets",
            &[
                ("Country", "Russians"),
                ("Allies", "Soviets"),
                ("Credits", "50"),
                ("NodeCount", "1"),
                ("000", "NAPOWR,8,8"),
            ],
        ),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    mission
}

fn barracks_rules() -> Rules {
    Rules::new(&sections(&[
        ("InfantryTypes", &[("0", "E1")]),
        (
            "E1",
            &[
                ("Strength", "100"),
                ("Cost", "200"),
                ("Sight", "5"),
                ("Factory", "InfantryType"),
            ],
        ),
        ("BuildingTypes", &[("0", "GAPILE"), ("1", "NAHAND")]),
        (
            "GAPILE",
            &[
                ("Strength", "500"),
                ("Cost", "500"),
                ("Sight", "4"),
                ("Factory", "InfantryType"),
            ],
        ),
        (
            "NAHAND",
            &[
                ("Strength", "500"),
                ("Cost", "500"),
                ("Sight", "4"),
                ("Factory", "InfantryType"),
            ],
        ),
    ]))
}

#[test]
fn cross_faction_factory_is_not_borrowed() {
    let mut mission = dual_house_mission();
    mission.register_owner(1, "Greece");
    mission.register_owner(2, "Soviets");
    let mut battle = Battle::new(
        16,
        16,
        vec![
            unit(1, 0, KIND_BASE, 2, 2), // Allied barracks
            unit(2, 1, KIND_BASE, 9, 9), // Soviet barracks
        ],
        vec![false; 256],
    );
    battle.set_campaign(true);
    let rules = barracks_rules();
    let mut meta = HashMap::new();
    meta.insert(
        1,
        UnitMeta {
            type_id: Some("GAPILE".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    meta.insert(
        2,
        UnitMeta {
            type_id: Some("NAHAND".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    let e1 = rules.get("E1").expect("E1");
    // Soviets must use NAHAND (id 2), never Greece GAPILE (id 1).
    let got = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[]);
    assert_eq!(got, Some(2));
    let allied = find_product_producer_free(&battle, &meta, &mission, "Greece", &rules, e1, &[]);
    assert_eq!(allied, Some(1));
    assert_ne!(got, allied);
}

#[test]
fn ledger_without_nodes_keeps_credits_for_recruit_pay() {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        (
            "Greece",
            &[
                ("Country", "Greeks"),
                ("Allies", "Greece"),
                ("Credits", "10"),
            ],
        ),
        (
            "Soviets",
            &[
                ("Country", "Russians"),
                ("Allies", "Soviets"),
                ("Credits", "80"),
                // No NodeCount — ledger-only plan funds factory exits.
            ],
        ),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mission = Mission::new(&secs);
    let soviet = mission
        .plans
        .iter()
        .find(|p| p.owner == "SOVIETS")
        .expect("NodeCount-less AI must still have a ledger plan");
    assert!(soviet.nodes.is_empty());
    assert_eq!(soviet.credits, 8000);
    assert!(!soviet.enabled);
}

#[test]
fn busy_factory_is_skipped_for_second_exit() {
    let mut mission = dual_house_mission();
    mission.register_owner(2, "Soviets");
    mission.register_owner(5, "Soviets");
    let mut battle = Battle::new(
        16,
        16,
        vec![unit(2, 1, KIND_BASE, 9, 9), unit(5, 1, KIND_BASE, 10, 10)],
        vec![false; 256],
    );
    battle.set_campaign(true);
    let rules = barracks_rules();
    let mut meta = HashMap::new();
    meta.insert(
        2,
        UnitMeta {
            type_id: Some("NAHAND".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    meta.insert(
        5,
        UnitMeta {
            type_id: Some("NAHAND".into()),
            max_hp: Some(500),
            sight: Some(4),
        },
    );
    let e1 = rules.get("E1").expect("E1");
    let first = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[]);
    assert_eq!(first, Some(2));
    let second = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[2]);
    assert_eq!(
        second,
        Some(5),
        "free lane must take the next same-house factory"
    );
    let none = find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[2, 5]);
    assert!(none.is_none());
}
