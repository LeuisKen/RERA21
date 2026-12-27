use super::*;
use std::collections::HashMap;

use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK, SIDE_PLAYER, Unit, default_hp};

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

fn battle(units: Vec<Unit>) -> Battle {
    Battle::new(20, 20, units, vec![false; 20 * 20])
}

fn mission_with(event_line: &str) -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        ("Tags", &[("t", "0,n,trig")]),
        ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
        ("Events", &[("trig", event_line)]),
        ("Actions", &[("trig", "1,8,0,0,0,0,0,0,A")]),
    ]);
    Mission::new(&secs)
}

fn rules_types() -> Sections {
    sections(&[
        ("InfantryTypes", &[("0", "E1")]),
        ("VehicleTypes", &[("0", "HTK"), ("1", "DEST"), ("2", "MCV")]),
        ("AircraftTypes", &[("0", "ORCA")]),
        ("BuildingTypes", &[("0", "FACT")]),
        ("DEST", &[("Naval", "yes")]),
        ("HTK", &[("Naval", "no")]),
        ("MCV", &[("Naval", "no")]),
        ("E1", &[("Naval", "no")]),
    ])
}

fn types_map(pairs: &[(u32, &str)]) -> HashMap<u32, String> {
    pairs
        .iter()
        .map(|(id, name)| (*id, (*name).to_string()))
        .collect()
}

fn resolve_from<'a>(map: &'a HashMap<u32, String>) -> impl Fn(u32) -> Option<&'a str> + 'a {
    move |id| map.get(&id).map(String::as_str)
}

#[test]
fn seed_then_unit_and_building_loss_count_once() {
    let mut mission = mission_with("1,16,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Greece");
    mission.register_owner(2, "Greece");
    let types = types_map(&[(1, "E1"), (2, "FACT")]);
    let b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        unit(2, SIDE_PLAYER, KIND_BASE, 2, 2),
    ]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 16, 1));
    assert!(!mission.loss_matches(0, 15, 1));

    let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(mission.loss_matches(0, 16, 1));
    assert!(!mission.loss_matches(0, 15, 1));
    // Same absence must not double-count.
    mission.observe_losses(&b, resolve_from(&types));
    assert!(mission.loss_matches(0, 16, 1));
    assert!(!mission.loss_matches(0, 16, 2));

    let b = battle(vec![]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(mission.loss_matches(0, 15, 1));
    assert!(!mission.loss_matches(0, 15, -1));
    // Wide i64 thresholds must not wrap via `as u32`.
    assert!(!mission.loss_matches(0, 15, i64::from(u32::MAX) + 1));
    assert!(!mission.loss_matches(0, 16, i64::from(u32::MAX) + 1));
}

#[test]
fn sale_board_unload_and_kind_change_are_not_combat_losses() {
    let mut mission = mission_with("1,15,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Greece");
    mission.register_owner(3, "Greece");
    let types = types_map(&[(1, "E1"), (3, "MCV")]);

    let mut b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        unit(3, SIDE_PLAYER, KIND_TANK, 2, 2),
    ]);
    b.set_campaign(true);
    mission.observe_losses(&b, resolve_from(&types));

    // Board passenger: still alive in cargo — not a unit loss.
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    assert!(b.is_carried(1));
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 16, 1));

    // Unload back onto the map.
    assert!(b.unload(3));
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 16, 1));

    // Same id MCV → base is not a unit or building loss.
    let types = types_map(&[(1, "E1"), (3, "FACT")]);
    let b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        unit(3, SIDE_PLAYER, KIND_BASE, 2, 2),
    ]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 16, 1));
    assert!(!mission.loss_matches(0, 15, 1));

    // Successful sale: drop from prev/next only — no permanent sold set.
    mission.forget_sale(3);
    let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 15, 1));
}

#[test]
fn sea_and_land_polls_accept_empty_houses_but_reject_unclassified_units() {
    let mut mission = mission_with("1,55,0,0");
    // Even without rules, known buildings do not count as mobile stock.
    mission.register_owner(2, "Greece");
    mission.observe_population(&[unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)], 0);

    let types = types_map(&[(2, "FACT")]);
    let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
    mission.observe_losses(&b, resolve_from(&types));
    for house in [0, 1] {
        assert!(mission.loss_matches(0, 55, house));
        assert!(mission.loss_matches(0, 56, house));
    }
    assert!(!mission.loss_matches(0, 55, 99));
    assert!(!mission.loss_matches(0, 56, 99));

    let mobile = battle(vec![unit(2, SIDE_PLAYER, KIND_TANK, 2, 2)]);
    mission.observe_losses(&mobile, |_| None);
    assert!(!mission.loss_matches(0, 55, 0));
    assert!(!mission.loss_matches(0, 56, 0));
}

#[test]
fn lowercase_type_id_resolves_via_scratch() {
    let mut mission = mission_with("1,56,0,0");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Greece");
    mission.observe_population(&[unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)], 0);
    let types = types_map(&[(1, "e1")]);
    let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 56, 0));
}

#[test]
fn transport_sink_counts_cargo_and_clear_polls_respect_roles() {
    let mut mission = mission_with("1,55,0,0");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Greece");
    mission.register_owner(3, "Greece");
    mission.observe_population(
        &[
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(3, SIDE_PLAYER, KIND_TANK, 2, 2),
        ],
        0,
    );

    let types = types_map(&[(1, "E1"), (3, "DEST")]);
    let mut b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        unit(3, SIDE_PLAYER, KIND_TANK, 2, 2),
    ]);
    b.set_campaign(true);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 55, 0));
    assert!(!mission.loss_matches(0, 56, 0));

    assert!(b.board(&[(1, 1)], 3, 4, 1));
    mission.observe_losses(&b, resolve_from(&types));
    // Cargo still counts as living land stock.
    assert!(!mission.loss_matches(0, 56, 0));

    // Carrier + cargo gone → unit losses and both clears.
    let empty = battle(vec![]);
    mission.observe_losses(&empty, resolve_from(&types));
    assert!(mission.loss_matches(0, 55, 0));
    assert!(mission.loss_matches(0, 56, 0));

    // Rebuild with only aircraft: neither class blocks, clears stay true.
    mission.register_owner(9, "Greece");
    let air = types_map(&[(9, "ORCA")]);
    let b = battle(vec![unit(9, SIDE_PLAYER, KIND_TANK, 0, 0)]);
    mission.observe_population(&[unit(9, SIDE_PLAYER, KIND_TANK, 0, 0)], 0);
    mission.observe_losses(&b, resolve_from(&air));
    assert!(mission.loss_matches(0, 55, 0));
    assert!(mission.loss_matches(0, 56, 0));

    // Unknown type must not false-clear.
    let mystery = types_map(&[(9, "????")]);
    mission.observe_losses(&b, resolve_from(&mystery));
    assert!(!mission.loss_matches(0, 55, 0));
    assert!(!mission.loss_matches(0, 56, 0));
}

#[test]
fn unrelated_events_skip_unit_scan() {
    let mut mission = mission_with("1,8,0,0");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Greece");
    let types = types_map(&[(1, "E1")]);
    let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.losses.observed);
    assert!(!mission.loss_matches(0, 16, 0));
    assert!(!mission.loss_matches(0, 55, 0));
}

#[test]
fn campaign_consumed_deleted_sold_excluded_from_loss_counts() {
    let mut mission = mission_with("2,15,0,1,16,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Greece");
    mission.register_owner(2, "Greece");
    mission.register_owner(3, "Greece");
    let types = types_map(&[(1, "E1"), (2, "FACT"), (3, "HTK")]);
    let b = battle(vec![
        unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        unit(2, SIDE_PLAYER, KIND_BASE, 2, 2),
        unit(3, SIDE_PLAYER, KIND_TANK, 3, 3),
    ]);
    mission.observe_losses(&b, resolve_from(&types));

    // Consumed / Deleted / Sold removals must not increment 15 / 16.
    let mut gone = battle(vec![]);
    gone.set_campaign(true);
    gone.record_campaign_event(CampaignEvent::Consumed { id: 1 });
    gone.record_campaign_event(CampaignEvent::Sold { id: 2 });
    gone.record_campaign_event(CampaignEvent::Deleted { id: 3 });
    mission.observe_losses(&gone, resolve_from(&types));
    assert!(!mission.loss_matches(0, 15, 1));
    assert!(!mission.loss_matches(0, 16, 1));

    // Ordinary absence (no exclude event) still counts once.
    let mut mission = mission_with("1,16,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(4, "Greece");
    let types = types_map(&[(4, "E1")]);
    let b = battle(vec![unit(4, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
    mission.observe_losses(&b, resolve_from(&types));
    mission.observe_losses(&battle(vec![]), resolve_from(&types));
    assert!(mission.loss_matches(0, 16, 1));
}

/// Greece / Soviets / Cuba triggers in INI order → indices 0 / 1 / 2.
fn mission_tri_house_loss(event_line: &str) -> Mission {
    let secs = sections(&[
        ("Basic", &[("Player", "Greece")]),
        ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
        ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
        ("Cuba", &[("Country", "Cubans"), ("Allies", "Soviets")]),
        (
            "Houses",
            &[("0", "Greece"), ("1", "Soviets"), ("2", "Cuba")],
        ),
        ("Waypoints", &[("0", "1001")]),
        ("TaskForces", &[("0", "tf")]),
        ("tf", &[("0", "1,E1")]),
        ("TeamTypes", &[("0", "tm")]),
        (
            "tm",
            &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
        ),
        (
            "Tags",
            &[
                ("tG", "0,n,trigG"),
                ("tS", "0,n,trigS"),
                ("tC", "0,n,trigC"),
            ],
        ),
        (
            "Triggers",
            &[
                ("trigG", "Greece,<none>,n,0,1,1,1,0"),
                ("trigS", "Soviets,<none>,n,0,1,1,1,0"),
                ("trigC", "Cuba,<none>,n,0,1,1,1,0"),
            ],
        ),
        (
            "Events",
            &[
                ("trigG", event_line),
                ("trigS", event_line),
                ("trigC", event_line),
            ],
        ),
        (
            "Actions",
            &[
                ("trigG", "1,8,0,0,0,0,0,0,A"),
                ("trigS", "1,8,0,0,0,0,0,0,A"),
                ("trigC", "1,8,0,0,0,0,0,0,A"),
            ],
        ),
    ]);
    Mission::new(&secs)
}

#[test]
fn same_turn_house_flip_then_destroy_counts_death_time_owner() {
    // Event 16 on each House; unit starts Soviets, flips to Cuba (same side),
    // then disappears before the next observe — credit Cuba, not Soviets.
    let mut mission = mission_tri_house_loss("1,16,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Soviets");
    let types = types_map(&[(1, "E1")]);
    let b = battle(vec![unit(1, 1, KIND_INFANTRY, 1, 1)]);
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(0, 16, 1));
    assert!(!mission.loss_matches(1, 16, 1));
    assert!(!mission.loss_matches(2, 16, 1));

    // Same-turn flip (no observe between register and absence).
    mission.register_owner(1, "Cuba");
    mission.observe_losses(&battle(vec![]), resolve_from(&types));
    assert!(
        !mission.loss_matches(1, 16, 1),
        "prior House must not receive the loss"
    );
    assert!(
        mission.loss_matches(2, 16, 1),
        "death-time House (Cuba) must receive the unit loss"
    );
    assert!(!mission.loss_matches(0, 16, 1));
    // Threshold 2 still unmet.
    assert!(!mission.loss_matches(2, 16, 2));

    // Event 15: building flip Greece → Soviets then destroy.
    let mut mission = mission_tri_house_loss("1,15,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(2, "Greece");
    let types = types_map(&[(2, "FACT")]);
    let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
    mission.observe_losses(&b, resolve_from(&types));
    mission.register_owner(2, "Soviets");
    mission.observe_losses(&battle(vec![]), resolve_from(&types));
    assert!(!mission.loss_matches(0, 15, 1), "old Greece must not count");
    assert!(
        mission.loss_matches(1, 15, 1),
        "death-time Soviets building"
    );
    assert!(!mission.loss_matches(2, 15, 1));
}

#[test]
fn alive_same_turn_house_flip_is_not_a_loss() {
    let mut mission = mission_tri_house_loss("1,16,0,1");
    mission.losses.configure(Some(&rules_types()));
    mission.register_owner(1, "Soviets");
    let types = types_map(&[(1, "E1")]);
    let b = battle(vec![unit(1, 1, KIND_INFANTRY, 1, 1)]);
    mission.observe_losses(&b, resolve_from(&types));
    mission.register_owner(1, "Cuba");
    // Still alive under the new House — transfer must not increment 16.
    mission.observe_losses(&b, resolve_from(&types));
    assert!(!mission.loss_matches(1, 16, 1));
    assert!(!mission.loss_matches(2, 16, 1));
}

#[test]
fn unscored_workers_keep_ownership_without_blocking_house_clear_checks() {
    use crate::mission::PopCheck;
    let mut mission = mission_with("1,56,0,1");
    let rules = sections(&[
        (
            "InfantryTypes",
            &[("0", "CREW"), ("1", "SCOUT"), ("2", "HELPER")],
        ),
        ("CREW", &[("DontScore", "yes"), ("Slaved", "yes")]),
        ("SCOUT", &[("Insignificant", "yes")]),
        ("HELPER", &[("Slaved", "yes")]),
        ("VehicleTypes", &[("0", "RAIDER")]),
        ("RAIDER", &[("DontScore", "yes"), ("Naval", "yes")]),
    ]);
    mission.losses.configure(Some(&rules));
    mission.register_owner(1, "Soviets");
    for (name, kind, clear, land_clear) in [
        ("crew", KIND_INFANTRY, true, true),
        ("SCOUT", KIND_INFANTRY, false, true),
        ("HELPER", KIND_INFANTRY, false, false),
        ("RAIDER", KIND_TANK, true, true),
    ] {
        let b = battle(vec![unit(1, 1, kind, 4, 5)]);
        mission.observe_population_iter(b.units().iter(), 0, |_| Some(name));
        mission.observe_losses(&b, |_| Some(name));
        assert_eq!(
            mission.house_population_cleared(1, PopCheck::Units),
            clear,
            "{name}"
        );
        assert_eq!(
            mission.house_population_cleared(1, PopCheck::All),
            clear,
            "{name}"
        );
        assert_eq!(mission.loss_matches(0, 56, 1), land_clear, "{name}");
        assert!(mission.loss_matches(0, 55, 1), "{name}");
        assert!(mission.known_owner_differs(1, "Greece"));
    }
}

#[test]
fn deployed_gatherers_contribute_to_the_land_tally_even_without_crew() {
    use crate::mission::PopCheck;
    let mut mission = mission_with("1,56,0,1");
    let rules = sections(&[
        ("VehicleTypes", &[("0", "TRUCK"), ("1", "MCV")]),
        (
            "BuildingTypes",
            &[("0", "MINE"), ("1", "YARD"), ("2", "PROP"), ("3", "POST")],
        ),
        ("TRUCK", &[("ResourceGatherer", "yes")]),
        ("MINE", &[("UndeploysInto", "truck"), ("Foundation", "2x2")]),
        ("YARD", &[("UndeploysInto", "MCV"), ("Foundation", "4x4")]),
        ("PROP", &[("DontScore", "yes")]),
        ("POST", &[("UndeploysInto", "MCV"), ("Foundation", "1x1")]),
    ]);
    mission.losses.configure(Some(&rules));
    mission.register_owner(1, "Soviets");
    let b = battle(vec![unit(1, 1, KIND_BASE, 4, 5)]);
    for (name, building_clear, land_clear) in [
        ("MINE", true, false),
        ("YARD", false, true),
        ("PROP", true, true),
        ("POST", true, false),
        ("UNKNOWN", false, true),
    ] {
        mission.observe_population_iter(b.units().iter(), 0, |_| Some(name));
        mission.observe_losses(&b, |_| Some(name));
        assert!(
            mission.house_population_cleared(1, PopCheck::Units),
            "{name}"
        );
        assert_eq!(
            mission.house_population_cleared(1, PopCheck::Buildings),
            building_clear,
            "{name}"
        );
        assert_eq!(
            mission.house_population_cleared(1, PopCheck::All),
            building_clear,
            "{name}"
        );
        assert_eq!(mission.loss_matches(0, 56, 1), land_clear, "{name}");
        mission.refresh_stock(b.units().iter(), |_| Some(name));
        assert_eq!(mission.loss_matches(0, 56, 1), land_clear, "{name}");
    }
}
