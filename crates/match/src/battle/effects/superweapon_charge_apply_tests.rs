use std::collections::{BTreeMap, HashMap, HashSet};

use rera21_sim::battle::{KIND_BASE, SIDE_PLAYER, Unit};

use super::Support;
use super::apply;
use super::{Battle, UnitMeta};
use crate::mission::{Mission, Sections, WorldEffect};
use crate::rules::Rules;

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
fn apply_charge_actions_cover_overlay_reset_and_reject_bad_side() {
    let secs = sections(&[
        ("SuperWeaponTypes", &[("0", "ParaDrop")]),
        (
            "ParaDrop",
            &[
                ("Type", "ParaDrop"),
                ("RechargeTime", "10"),
                ("SidebarImage", "PARAICON"),
                ("IsPowered", "no"),
            ],
        ),
        ("BuildingTypes", &[("0", "GAPAD")]),
        (
            "GAPAD",
            &[("Strength", "1000"), ("SuperWeapon", "ParaDrop")],
        ),
        ("InfantryTypes", &[("0", "E1")]),
        ("E1", &[("Strength", "125")]),
        (
            "General",
            &[
                ("AllyParaDropInf", "E1"),
                ("AllyParaDropNum", "1"),
                ("SovParaDropInf", "E1"),
                ("SovParaDropNum", "1"),
                ("YuriParaDropInf", "E1"),
                ("YuriParaDropNum", "1"),
                ("AmerParaDropInf", "E1"),
                ("AmerParaDropNum", "1"),
            ],
        ),
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut support = Support::new(Some(&secs), 0);
    let mut battle = Battle::new(
        8,
        8,
        vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 800,
            kind: KIND_BASE,
        }],
        vec![false; 64],
    );
    let mut meta = HashMap::new();
    meta.insert(
        1,
        UnitMeta {
            type_id: Some("GAPAD".into()),
            max_hp: None,
            sight: None,
        },
    );
    support.sync(&battle, &meta, true);
    assert_eq!(support.view().unwrap()[0].remaining, 9000);

    let mut mission = Mission::new(&secs);
    mission.configure_world(None, &BTreeMap::new());
    let mut rules = Rules::new(&secs);
    let mut next_id = 2;
    let mut registered = HashSet::new();

    mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
        kind: 132,
        rule_index: 0,
        value: 4500,
        side: SIDE_PLAYER,
        house: None,
    });
    mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
        kind: 129,
        rule_index: 0,
        value: 90,
        side: SIDE_PLAYER,
        house: None,
    });
    assert!(!apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut support,
    ));
    assert_eq!(support.view().unwrap()[0].total, 4500);
    assert_eq!(support.view().unwrap()[0].remaining, 451);

    // Enemy side must not clear the player overlay.
    mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
        kind: 133,
        rule_index: 0,
        value: 0,
        side: 1,
        house: None,
    });
    assert!(!apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut support,
    ));
    assert_eq!(support.view().unwrap()[0].total, 4500);

    mission.push_effect_for_test(WorldEffect::SuperWeaponCharge {
        kind: 133,
        rule_index: 0,
        value: 0,
        side: SIDE_PLAYER,
        house: None,
    });
    assert!(!apply(
        &mut battle,
        Some(&mut rules),
        &mut meta,
        &mut next_id,
        &mut mission,
        &mut registered,
        &mut support,
    ));
    assert_eq!(support.view().unwrap()[0].total, 9000);
    assert_eq!(support.view().unwrap()[0].remaining, 451);
}
