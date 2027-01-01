use std::collections::BTreeMap;

use super::super::{Mission, Sections, TriggerAction};
use super::*;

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

fn action(kind: u32, p2: &str, p7: &str) -> TriggerAction {
    let mut params = std::array::from_fn(|_| String::new());
    params[1] = p2.to_string();
    params[6] = p7.to_string();
    TriggerAction { kind, params }
}

fn mission_with_tags() -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Neutral", &[("Country", "Neutral"), ("Allies", "Neutral")]),
        (
            "Houses",
            &[("0", "Greece"), ("1", "Soviets"), ("2", "Neutral")],
        ),
        ("Waypoints", &[("0", "1001"), ("5", "7008")]),
        ("Tags", &[("obj", "0,n,trig")]),
        ("Triggers", &[("trig", "Soviets,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut mission = Mission::new(&secs);
    let mut tags = BTreeMap::new();
    tags.insert("10".into(), "obj".into());
    tags.insert("3".into(), "obj".into());
    tags.insert("99".into(), "other".into());
    mission.configure_world(None, &tags);
    mission
}

#[test]
fn destroy_and_transfer_use_sorted_tagged_ids() {
    let mut mission = mission_with_tags();
    mission.queue_effect(0, &action(32, "0", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Destroy(vec![3, 10])]
    );

    mission.queue_effect(0, &action(14, "0", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Transfer {
            ids: vec![3, 10],
            owner: "GREECE".into(),
            side: 0,
        }]
    );
}

#[test]
fn transfer_house_purge_damage_create_and_neutral_side() {
    let mut mission = mission_with_tags();

    mission.queue_effect(0, &action(36, "0", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::TransferHouse {
            from: "Soviets".into(),
            owner: "GREECE".into(),
            side: 0,
        }]
    );

    mission.queue_effect(0, &action(36, "2", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::TransferHouse {
            from: "Soviets".into(),
            owner: "NEUTRAL".into(),
            side: SIDE_NON_ENEMY,
        }]
    );

    mission.queue_effect(0, &action(119, "8997", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Purge {
            owner: "Soviets".into(),
            kind: 119,
        }]
    );

    mission.queue_effect(0, &action(120, "1", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Purge {
            owner: "SOVIETS".into(),
            kind: 120,
        }]
    );

    mission.queue_effect(0, &action(63, "5", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Damage {
            x: 8,
            y: 7,
            amount: 100,
        }]
    );

    mission.queue_effect(0, &action(125, "GAPI", "A"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Create {
            type_id: "GAPI".into(),
            owner: "Soviets".into(),
            side: 1,
            x: 1,
            y: 1,
        }]
    );
}

#[test]
fn unknown_house_empty_tag_and_owns_edges() {
    let mut mission = mission_with_tags();
    mission.queue_effect(0, &action(14, "99", "0"));
    mission.queue_effect(0, &action(63, "AA", "0"));
    mission.queue_effect(0, &action(119, "-1", "0"));
    assert!(mission.drain_effects().is_empty());

    // Trigger without inherited tag yields no destroy/transfer ids.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("Triggers", &[("orphan", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("orphan", "1,13,0,99")]),
        ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut orphan = Mission::new(&secs);
    orphan.configure_world(None, &BTreeMap::new());
    orphan.queue_effect(0, &action(32, "0", "0"));
    assert!(orphan.drain_effects().is_empty());

    mission.register_owner(3, "Soviets");
    mission.register_owner(10, "Greece");
    assert!(mission.owns(3, "Soviets"));
    assert!(mission.owns(3, "soviets"));
    assert!(!mission.owns(3, "Greece"));
    assert!(!mission.owns(10, "Soviets"));
    assert!(!mission.owns(99, "Greece"));
    assert!(!mission.owns(3, "<none>"));
}

#[test]
fn effect_queue_preserves_every_mutation_and_drain_clears() {
    let mut mission = mission_with_tags();
    for _ in 0..520 {
        mission.queue_effect(0, &action(63, "5", "0"));
    }
    let got = mission.drain_effects();
    assert_eq!(got.len(), 520);
    assert!(mission.drain_effects().is_empty());
    assert!(matches!(
        got[0],
        WorldEffect::Damage {
            x: 8,
            y: 7,
            amount: 100
        }
    ));
}

#[test]
fn teleport_uses_owner_and_p7_waypoint_ignores_p2() {
    let mut mission = mission_with_tags();
    mission.bind_campaign_profile(&rera21_profiles::classic::RA2.module);
    mission.queue_effect(0, &action(128, "0", "A"));
    assert!(mission.drain_effects().is_empty());
    mission.bind_campaign_profile(&rera21_profiles::classic::YURI.module);

    // Letter P7 "A" -> waypoint 0 -> (1,1); P2 is ignored even if nonsense.
    mission.queue_effect(0, &action(128, "99", "A"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Teleport {
            owner: "Soviets".into(),
            x: 1,
            y: 1,
        }]
    );

    // Numeric P7 "5" -> (8,7).
    mission.queue_effect(0, &action(128, "0", "5"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Teleport {
            owner: "Soviets".into(),
            x: 8,
            y: 7,
        }]
    );
}

#[test]
fn restore_resolves_p2_house_and_neutral_side() {
    let mut mission = mission_with_tags();

    mission.queue_effect(0, &action(130, "1", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Restore {
            owner: "SOVIETS".into(),
            side: 1,
        }]
    );

    mission.queue_effect(0, &action(130, "2", "A"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Restore {
            owner: "NEUTRAL".into(),
            side: SIDE_NON_ENEMY,
        }]
    );
}

#[test]
fn teleport_restore_reject_unknown_waypoint_house_and_owner() {
    let mut mission = mission_with_tags();

    // Unknown / unmapped P7 waypoints.
    mission.queue_effect(0, &action(128, "0", "ZZ"));
    mission.queue_effect(0, &action(128, "0", "99"));
    // Unknown house id for Restore.
    mission.queue_effect(0, &action(130, "99", "0"));
    mission.queue_effect(0, &action(130, "AA", "0"));
    assert!(mission.drain_effects().is_empty());

    // Empty / <none> trigger owner refuses Teleport.
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("Triggers", &[("orphan", "<none>,<none>,n,0,1,1,1,0")]),
        ("Events", &[("orphan", "1,13,0,99")]),
        ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut orphan = Mission::new(&secs);
    orphan.configure_world(None, &BTreeMap::new());
    orphan.queue_effect(0, &action(128, "0", "A"));
    assert!(orphan.drain_effects().is_empty());
}

#[test]
fn wake_and_hunt_decode_tag_ids_and_purge_owner() {
    let mut mission = mission_with_tags();

    // Action 81: sorted tagged ids; empty tag set must not queue.
    mission.queue_effect(0, &action(81, "0", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Wake(vec![3, 10])]
    );

    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("Triggers", &[("orphan", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("orphan", "1,13,0,99")]),
        ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut orphan = Mission::new(&secs);
    orphan.configure_world(None, &BTreeMap::new());
    orphan.queue_effect(0, &action(81, "0", "0"));
    assert!(orphan.drain_effects().is_empty());

    // Action 6: numeric house via purge-owner rules (id / 8997).
    mission.queue_effect(0, &action(6, "1", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Hunt {
            owner: "SOVIETS".into(),
        }]
    );

    mission.queue_effect(0, &action(6, "8997", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Hunt {
            owner: "Soviets".into(),
        }]
    );

    // Unknown / invalid P2 must not false-match.
    mission.queue_effect(0, &action(6, "99", "0"));
    mission.queue_effect(0, &action(6, "-1", "0"));
    mission.queue_effect(0, &action(6, "AA", "0"));
    assert!(mission.drain_effects().is_empty());
}

#[test]
fn sell_firesale_evict_decode_tags_and_purge_owner() {
    let mut mission = mission_with_tags();

    // Action 60: sorted tagged ids; empty tag set must not queue.
    mission.queue_effect(0, &action(60, "0", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Sell(vec![3, 10])]
    );

    // Action 111: same tag filter as sell / destroy.
    mission.queue_effect(0, &action(111, "0", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::Evict(vec![3, 10])]
    );

    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Waypoints", &[("0", "1001")]),
        ("Triggers", &[("orphan", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("orphan", "1,13,0,99")]),
        ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
    ]);
    let mut orphan = Mission::new(&secs);
    orphan.configure_world(None, &BTreeMap::new());
    orphan.queue_effect(0, &action(60, "0", "0"));
    orphan.queue_effect(0, &action(111, "0", "0"));
    assert!(orphan.drain_effects().is_empty());

    // Action 9: numeric house via purge-owner (id / 8997); -1 / unknown skip.
    mission.queue_effect(0, &action(9, "1", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::FireSale {
            owner: "SOVIETS".into(),
        }]
    );

    mission.queue_effect(0, &action(9, "8997", "0"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::FireSale {
            owner: "Soviets".into(),
        }]
    );

    mission.queue_effect(0, &action(9, "99", "0"));
    mission.queue_effect(0, &action(9, "-1", "0"));
    mission.queue_effect(0, &action(9, "AA", "0"));
    assert!(mission.drain_effects().is_empty());
}

#[test]
fn set_object_tech_level_decodes_name_and_signed_level() {
    let mut mission = mission_with_tags();

    // Negative disable, unlock, and i32-clamped extremes keep the raw P2 name.
    mission.queue_effect(0, &action(106, "GAPILL", "-1"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::SetObjectTechLevel {
            type_id: "GAPILL".into(),
            level: -1,
        }]
    );
    mission.queue_effect(0, &action(106, "E1", "2"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::SetObjectTechLevel {
            type_id: "E1".into(),
            level: 2,
        }]
    );
    mission.queue_effect(0, &action(106, "MTNK", &i32::MIN.to_string()));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::SetObjectTechLevel {
            type_id: "MTNK".into(),
            level: i32::MIN,
        }]
    );

    // Missing / <none> name or non-integer P7 must not queue.
    mission.queue_effect(0, &action(106, "", "1"));
    mission.queue_effect(0, &action(106, "<none>", "1"));
    mission.queue_effect(0, &action(106, "E1", ""));
    mission.queue_effect(0, &action(106, "E1", "AA"));
    mission.queue_effect(0, &action(106, "E1", "1.5"));
    assert!(mission.drain_effects().is_empty());
}

#[test]
fn superweapon_charge_decodes_index_value_and_trigger_side() {
    let mut mission = mission_with_tags();
    // Trigger owner is Soviets → enemy side 1.
    mission.queue_effect(0, &action(129, "7", "90"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::SuperWeaponCharge {
            kind: 129,
            rule_index: 7,
            value: 90,
            side: 1,
            house: mission.house_slot("Soviets"),
        }]
    );
    mission.queue_effect(0, &action(132, "0", "4500"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::SuperWeaponCharge {
            kind: 132,
            rule_index: 0,
            value: 4500,
            side: 1,
            house: mission.house_slot("Soviets"),
        }]
    );
    // 133 ignores P7 (even garbage) once the index parses.
    mission.queue_effect(0, &action(133, "3", "AA"));
    assert_eq!(
        mission.drain_effects(),
        vec![WorldEffect::SuperWeaponCharge {
            kind: 133,
            rule_index: 3,
            value: 0,
            side: 1,
            house: mission.house_slot("Soviets"),
        }]
    );

    // Invalid index / non-integer value (129/132) / missing owner → no queue.
    mission.queue_effect(0, &action(129, "-1", "50"));
    mission.queue_effect(0, &action(129, "AA", "50"));
    mission.queue_effect(0, &action(129, "1", "1.5"));
    mission.queue_effect(0, &action(132, "1", ""));
    let mut orphan = Mission::new(&sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Houses", &[("0", "Greece")]),
        ("Triggers", &[("trig", "<none>,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", "1,13,0,99")]),
        ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
    ]));
    orphan.configure_world(None, &BTreeMap::new());
    orphan.queue_effect(0, &action(129, "0", "50"));
    assert!(mission.drain_effects().is_empty());
    assert!(orphan.drain_effects().is_empty());
}
