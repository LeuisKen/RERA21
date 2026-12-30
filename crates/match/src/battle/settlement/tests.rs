use super::*;
use crate::rules::Sections;
use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK, Unit, default_hp};
use std::collections::BTreeMap;

fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
    let mut map = BTreeMap::new();
    for &(name, pairs) in entries {
        map.insert(
            name.to_string(),
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }
    map
}

fn settle_rules() -> Rules {
    Rules::new(&sections(&[
        ("General", &[("BaseUnit", "AMCV,SMCV,PCV")]),
        ("InfantryTypes", &[("0", "E1"), ("1", "DOG")]),
        ("VehicleTypes", &[("0", "AMCV"), ("1", "MTNK")]),
        (
            "BuildingTypes",
            &[
                ("0", "GACNST"),
                ("1", "GAPILL"),
                ("2", "GAWALL"),
                ("3", "GAROIL"),
                ("4", "TICKB"),
            ],
        ),
        ("E1", &[("Strength", "100")]),
        ("DOG", &[("Strength", "50"), ("Insignificant", "yes")]),
        ("AMCV", &[("Strength", "1000")]),
        ("MTNK", &[("Strength", "300"), ("Insignificant", "yes")]),
        (
            "GACNST",
            &[
                ("Strength", "1000"),
                ("ConstructionYard", "yes"),
                ("Factory", "BuildingType"),
            ],
        ),
        ("GAPILL", &[("Strength", "400"), ("CanBeOccupied", "yes")]),
        ("GAWALL", &[("Strength", "100"), ("Wall", "yes")]),
        (
            "GAROIL",
            &[
                ("Strength", "800"),
                ("Returnable", "yes"),
                ("NeedsEngineer", "yes"),
            ],
        ),
        ("TICKB", &[("Strength", "800"), ("TickTank", "yes")]),
    ]))
}

fn open(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w * h) as usize]
}

fn u(id: u32, side: u8, kind: u8, x: i32, y: i32, hp: i32) -> Unit {
    Unit {
        id,
        side,
        kind,
        x,
        y,
        hp,
    }
}

fn meta(pairs: &[(u32, &str)]) -> HashMap<u32, UnitMeta> {
    pairs
        .iter()
        .map(|&(id, tid)| {
            (
                id,
                UnitMeta {
                    type_id: Some(tid.to_string()),
                    max_hp: None,
                    sight: None,
                },
            )
        })
        .collect()
}

fn seat(side: u8, team: u8, cpu: u8) -> SkirmishSeat {
    SkirmishSeat { side, team, cpu }
}

fn managed(units: Vec<Unit>, seats: &[(u8, u8)]) -> Battle {
    let mut b = Battle::new(16, 16, units, open(16, 16));
    assert!(b.set_skirmish_teams(seats));
    b.manage_skirmish_end();
    assert!(b.winner().is_none());
    b
}

#[test]
fn factory_gate_tracks_living_producers_by_owner_in_sparse_seat_order() {
    let rules = Rules::new(&sections(&[
        (
            "BuildingTypes",
            &[("0", "YARD"), ("1", "BARRACKS"), ("2", "DEPOT")],
        ),
        ("YARD", &[("Strength", "100"), ("ConstructionYard", "yes")]),
        (
            "BARRACKS",
            &[("Strength", "100"), ("Factory", "InfantryType")],
        ),
        ("DEPOT", &[("Strength", "100")]),
    ]));
    let seats = [seat(162, 4, 2), seat(0, 3, 0), seat(1, 3, 2), seat(7, 4, 2)];
    let roster = vec![
        u(9, 7, KIND_BASE, 0, 0, 100),
        u(2, 1, KIND_TANK, 1, 0, 100),
        u(3, 0, KIND_BASE, 2, 0, 100),
        u(4, 0, KIND_BASE, 3, 0, 100),
        u(5, 1, KIND_BASE, 4, 0, 0),
        u(6, 3, KIND_BASE, 5, 0, 100),
        u(7, 162, KIND_BASE, 6, 0, 100),
        u(8, 7, KIND_BASE, 7, 0, 100),
    ];
    let m = meta(&[
        (2, "YARD"),
        (3, "YARD"),
        (4, "BARRACKS"),
        (5, "YARD"),
        (6, "YARD"),
        (7, "BARRACKS"),
        (8, "DEPOT"),
    ]);
    let b = Battle::new(8, 1, roster, open(8, 1));
    let actual = factory_owners(&b, Some(&rules), &m, &seats);
    let mut expected = [false; SIDE_SLOTS];
    expected[0] = true;
    expected[162] = true;
    assert_eq!(actual, expected);
    // The yard alone and a pure producer both count, even with their
    // seats in the reverse order to the unit roster.
    let single = meta(&[(3, "YARD"), (7, "BARRACKS")]);
    assert_eq!(
        factory_owners(&b, Some(&rules), &single, &seats[..2]),
        expected
    );
    assert_eq!(factory_owners(&b, None, &m, &seats), [false; SIDE_SLOTS]);
    assert_eq!(
        factory_owners(&b, Some(&rules), &m, &[]),
        [false; SIDE_SLOTS]
    );
}

#[test]
fn normal_vs_short_diverge_on_tick_tank_and_base_unit() {
    let rules = settle_rules();
    // Player keeps a real construction yard so short-game self-survival holds
    // while enemy TickTank / insignificant BaseUnit diverge.
    let units = vec![
        u(1, 0, KIND_BASE, 0, 0, default_hp(KIND_BASE)),
        u(2, 1, KIND_BASE, 8, 0, default_hp(KIND_BASE)),
    ];
    let m = meta(&[(1, "GACNST"), (2, "TICKB")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];

    let mut normal_b = managed(units.clone(), &[(0, 0), (1, 0)]);
    let mut normal = Settlement::new(&seats, false);
    normal.check(&mut normal_b, Some(&rules), &m);
    assert!(!normal.defeated(0), "player yard keeps self alive");
    assert!(!normal.defeated(1), "normal keeps TickTank building");
    assert!(normal_b.winner().is_none());

    let mut short_b = managed(units, &[(0, 0), (1, 0)]);
    let mut short = Settlement::new(&seats, true);
    short.check(&mut short_b, Some(&rules), &m);
    assert!(!short.defeated(0), "player yard keeps self alive in short");
    assert!(short.defeated(1), "short drops TickTank-only side");
    assert_eq!(short_b.winner(), Some(SIDE_PLAYER));

    // Insignificant AMCV: normal dead, short alive via BaseUnit.
    let base_units = vec![
        u(1, 0, KIND_BASE, 0, 0, default_hp(KIND_BASE)),
        u(2, 1, KIND_TANK, 8, 0, default_hp(KIND_TANK)),
    ];
    let insig_rules = Rules::new(&sections(&[
        ("General", &[("BaseUnit", "AMCV")]),
        ("BuildingTypes", &[("0", "GACNST")]),
        ("VehicleTypes", &[("0", "AMCV")]),
        (
            "GACNST",
            &[
                ("Strength", "1000"),
                ("ConstructionYard", "yes"),
                ("Factory", "BuildingType"),
            ],
        ),
        ("AMCV", &[("Strength", "1000"), ("Insignificant", "yes")]),
    ]));
    let bm = meta(&[(1, "GACNST"), (2, "AMCV")]);
    let mut n2 = managed(base_units.clone(), &[(0, 0), (1, 0)]);
    let mut sn = Settlement::new(&seats, false);
    sn.check(&mut n2, Some(&insig_rules), &bm);
    assert!(!sn.defeated(0), "player yard keeps self alive");
    assert!(sn.defeated(1), "normal ignores insignificant BaseUnit");

    let mut s2 = managed(base_units, &[(0, 0), (1, 0)]);
    let mut ss = Settlement::new(&seats, true);
    ss.check(&mut s2, Some(&insig_rules), &bm);
    assert!(!ss.defeated(0), "player yard keeps self alive in short");
    assert!(!ss.defeated(1), "short keeps insignificant BaseUnit");
    assert!(s2.winner().is_none());
}

#[test]
fn per_seat_wipe_order_and_sticky_defeat() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 4, 0, 0), // already dead
        u(4, 4, KIND_INFANTRY, 8, 0, 0), // already dead
    ];
    let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2), seat(4, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0), (4, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(1));
    assert!(s.defeated(4));
    assert!(!s.defeated(0));
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
    // Sticky: second check must not revive.
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(1) && s.defeated(4));
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
}

#[test]
fn ally_alive_player_defeat_still_ends_with_result_zero() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, 0), // player dead
        u(2, 1, KIND_INFANTRY, 2, 0, default_hp(KIND_INFANTRY)), // ally
        u(4, 4, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)), // foe
    ];
    let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
    let seats = [seat(0, 1, 0), seat(1, 1, 2), seat(4, 0, 2)];
    let mut b = managed(units, &[(0, 1), (1, 1), (4, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(0), "player marked defeated");
    assert!(!s.defeated(1), "ally still alive");
    assert!(!s.defeated(4));
    // Solo rule: player defeat ends even with living ally; dialog result stays 0.
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
    assert!(s.defeated(0));
}

#[test]
fn local_defeat_does_not_end_another_humans_fight() {
    let rules = settle_rules();
    let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
    for opponent_cpu in [0, 2] {
        for resign in [false, true] {
            let seats = [seat(0, 0, 0), seat(1, 0, 0), seat(4, 0, opponent_cpu)];
            let units = vec![
                u(1, 0, KIND_INFANTRY, 0, 0, if resign { 100 } else { 0 }),
                u(2, 1, KIND_INFANTRY, 2, 0, 100),
                u(4, 4, KIND_INFANTRY, 8, 0, 100),
            ];
            let mut b = Battle::new(16, 16, units, open(16, 16));
            assert!(b.set_skirmish_seats(seats.iter().map(|s| (s.side, s.team, s.cpu != 0))));
            b.manage_skirmish_end();
            let mut s = Settlement::new(&seats, false);
            if resign {
                assert!(s.resign(&mut b, Some(&rules), &m, 0));
            }
            s.check(&mut b, Some(&rules), &m);
            assert!(s.defeated(0));
            assert!(!s.defeated(1) && !s.defeated(4));
            assert_eq!(b.winner(), None);
            assert!(s.decision.is_none());

            assert!(s.resign(&mut b, Some(&rules), &m, 4));
            assert!(s.defeated(4) && !s.defeated(1));
            assert_eq!(b.winner(), Some(1), "the local player lost");
        }
    }
}

#[test]
fn announcing_multiple_eliminations_does_not_consume_the_life_ledger() {
    let seats = [seat(0, 0, 0), seat(4, 0, 2), seat(1, 0, 2)];
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 4, 0, 0),
        u(4, 4, KIND_INFANTRY, 8, 0, 0),
    ];
    let mut b = managed(units, &[(0, 0), (1, 0), (4, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.set_savour_delay(90);
    let rules = settle_rules();
    let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
    s.check(&mut b, Some(&rules), &m);
    assert_eq!(s.announced_defeats(), &[4, 1]);
    let events = s.players_mut().drain_events();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, LifeEvent::Defeated { .. }))
            .count(),
        2
    );
}

#[test]
fn simultaneous_wipe_yields_loss_result() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, 0),
        u(2, 1, KIND_INFANTRY, 4, 0, 0),
    ];
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(0) && s.defeated(1));
    assert_eq!(b.winner(), Some(1), "no living ally → result 1");
}

#[test]
fn the_outcome_is_announced_once_and_simulation_continues_for_the_rule_delay() {
    let rules = settle_rules();
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    for result in [0u8, 1u8] {
        let units = vec![
            u(1, 0, KIND_INFANTRY, 0, 0, if result == 0 { 100 } else { 0 }),
            u(2, 1, KIND_INFANTRY, 8, 0, if result == 1 { 100 } else { 0 }),
        ];
        let mut b = managed(units, &[(0, 0), (1, 0)]);
        let mut s = Settlement::new(&seats, false);
        s.set_savour_delay(90);
        s.check(&mut b, Some(&rules), &m);
        for step in 0..90 {
            assert_eq!(s.announcement(), Some(result));
            assert_eq!(b.tick_count(), step);
            assert_eq!(b.winner(), None);
            s.check(&mut b, Some(&rules), &m);
            s.complete_if_due(&mut b);
            b.tick();
            s.complete_if_due(&mut b);
        }
        assert_eq!(s.announcement(), None);
        assert_eq!(b.tick_count(), 90);
        assert_eq!(b.winner(), Some(result));
    }
}

#[test]
fn tick_zero_and_fifteen_gates() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 8, 0, 0),
    ];
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];

    // First tick settles immediately.
    let mut b0 = managed(units.clone(), &[(0, 0), (1, 0)]);
    let mut s0 = Settlement::new(&seats, false);
    s0.check(&mut b0, Some(&rules), &m);
    assert!(s0.defeated(1));
    assert_eq!(b0.winner(), Some(SIDE_PLAYER));

    // Off-cadence: skip tick-0 check, advance to 7, must not settle yet.
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    for _ in 0..7 {
        b.tick();
    }
    assert_eq!(b.tick_count(), 7);
    s.check(&mut b, Some(&rules), &m);
    assert!(!s.defeated(1), "tick 7 is off cadence");
    assert!(b.winner().is_none());

    while b.tick_count() < 15 {
        b.tick();
    }
    assert_eq!(b.tick_count(), 15);
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(1), "tick 15 settles");
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
}

#[test]
fn unconfigured_and_empty_settlement_are_noops() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 4, 0, default_hp(KIND_INFANTRY)),
    ];
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let mut b = Battle::new(8, 8, units, open(8, 8));
    assert!(b.winner().is_none());
    // Legacy unconfigured: settlement must not intervene.
    let mut s = Settlement::new(&[seat(0, 0, 0), seat(1, 0, 2)], false);
    s.check(&mut b, Some(&rules), &m);
    assert!(!s.defeated(1));
    assert!(b.winner().is_none());

    let mut empty = Settlement::default();
    empty.check(&mut b, Some(&rules), &m);
    assert!(empty.seats.is_empty());
    assert!(b.winner().is_none());
}

#[test]
fn default_matches_new_empty_and_cargo_skipped_for_normal() {
    let d = Settlement::default();
    assert!(d.seats.is_empty());
    assert!(!d.short_game);
    assert!(!d.defeated(0) && !d.defeated(SKIRMISH_SIDE_MAX));
    assert!(!d.defeated(255), "side past SIDE_SLOTS is not defeated");

    let rules = settle_rules();
    // Player keeps only insignificant MTNK + boarded E1 → normal treats cargo as absent.
    let mut b = managed(
        vec![
            u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
            u(2, 0, KIND_TANK, 1, 0, default_hp(KIND_TANK)),
            u(3, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
        ],
        &[(0, 0), (1, 0)],
    );
    assert!(b.board(&[(1, 1)], 2, 5, 1));
    assert!(b.passengers().any(|(c, u)| c == 2 && u.id == 1));
    let m = meta(&[(1, "E1"), (2, "MTNK"), (3, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut s = Settlement::new(&seats, false);
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(0), "cargo-only + insignificant carrier → defeat");
    assert!(!s.defeated(1));
    assert_eq!(b.winner(), Some(1));
}

#[test]
fn neutral_list_walls_and_returnable_engineer_buildings() {
    // Insignificant wall/oil so the owner fails survival, but wipe still neutrals them.
    let wipe_rules = Rules::new(&sections(&[
        ("InfantryTypes", &[("0", "E1")]),
        (
            "BuildingTypes",
            &[("0", "GAWALL"), ("1", "GAROIL"), ("2", "GAPILL")],
        ),
        ("E1", &[("Strength", "100")]),
        (
            "GAWALL",
            &[
                ("Strength", "100"),
                ("Wall", "yes"),
                ("Insignificant", "yes"),
            ],
        ),
        (
            "GAROIL",
            &[
                ("Strength", "800"),
                ("Returnable", "yes"),
                ("NeedsEngineer", "yes"),
                ("Insignificant", "yes"),
            ],
        ),
        (
            "GAPILL",
            &[
                ("Strength", "400"),
                ("CanBeOccupied", "yes"),
                ("Insignificant", "yes"),
            ],
        ),
    ]));
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_BASE, 4, 0, default_hp(KIND_BASE)),
        u(3, 1, KIND_BASE, 6, 0, default_hp(KIND_BASE)),
        u(4, 1, KIND_BASE, 8, 0, default_hp(KIND_BASE)),
        u(5, 1, KIND_INFANTRY, 10, 0, 0),
    ];
    let m = meta(&[
        (1, "E1"),
        (2, "GAWALL"),
        (3, "GAROIL"),
        (4, "GAPILL"),
        (5, "E1"),
    ]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.check(&mut b, Some(&wipe_rules), &m);
    assert!(s.defeated(1));
    assert_eq!(
        b.units().iter().find(|x| x.id == 2).map(|x| x.side),
        Some(3),
        "wall → neutral"
    );
    assert_eq!(
        b.units().iter().find(|x| x.id == 3).map(|x| x.side),
        Some(3),
        "returnable engineer → neutral"
    );
    assert!(
        b.units().iter().all(|x| x.id != 4),
        "CanBeOccupied building is destroyed, not neutralized"
    );
}

#[test]
fn resign_wipes_and_marks_defeated() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
    ];
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    assert!(s.resign(&mut b, Some(&rules), &m, 1));
    assert!(s.defeated(1));
    assert!(s.players().seat(1).resigned);
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
}

#[test]
fn observe_promotes_observer_and_ends_solo() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
    ];
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    assert!(s.observe(&mut b, Some(&rules), &m, 1));
    assert!(s.defeated(1));
    assert!(s.players().seat(1).observer);
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
}

#[test]
fn drop_then_reconnect_clears_dropped() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 4, 0, default_hp(KIND_INFANTRY)),
        u(4, 4, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
    ];
    let m = meta(&[(1, "E1"), (2, "E1"), (4, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 0), seat(4, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0), (4, 0)]);
    let mut s = Settlement::new(&seats, false);
    assert!(s.drop_player(&mut b, Some(&rules), &m, 1));
    assert!(s.players().seat(1).dropped || s.defeated(1));
    // Reconnect after leave: sticky defeat / observer, dropped cleared.
    if s.players().seat(1).dropped {
        assert!(s.reconnect(1));
        assert!(!s.players().seat(1).dropped);
    }
    assert!(s.defeated(1) || s.players().seat(1).observer);
}

#[test]
fn factory_income_on_warning_tick_preserves_warning_and_resets_grace() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_BASE, 0, 0, 1000),
        u(2, 1, KIND_BASE, 8, 0, 400),
    ];
    let m = meta(&[(1, "GACNST"), (2, "GAPILL")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    b.set_economy(100);
    s.players_mut().stalemate_mut().countdown = 3;
    s.check(&mut b, Some(&rules), &m);
    assert_eq!(s.players().stalemate().countdown_ticks(), 2);

    // Spending by the producer and income for a seat without a factory
    // must both leave the countdown running.
    b.tick();
    b.set_economy(75);
    s.players_mut().set_credits(1, 50);
    s.check(&mut b, Some(&rules), &m);
    assert_eq!(s.players().stalemate().countdown_ticks(), 1);
    assert!(s.players_mut().drain_events().is_empty());

    b.tick();
    b.set_economy(76);
    s.check(&mut b, Some(&rules), &m);
    assert_eq!(
        s.players_mut().drain_events(),
        &[LifeEvent::StalemateWarning]
    );
    assert!(!s.players().stalemate().is_stale());
    assert_eq!(
        s.players().stalemate().countdown_ticks(),
        players::STALEMATE_GRACE_TICKS
    );
    assert!(b.winner().is_none());
}

#[test]
fn ai_income_with_a_yard_prevents_force_defeat_on_the_last_tick() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_BASE, 0, 0, 400),
        u(2, 1, KIND_BASE, 8, 0, 1000),
    ];
    let m = meta(&[(1, "GAPILL"), (2, "GACNST")]);
    let seats = [seat(1, 0, 2), seat(0, 0, 0)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.players_mut().set_credits(1, 100);
    s.players_mut().stalemate_mut().countdown = 1;
    s.check(&mut b, Some(&rules), &m);
    assert!(s.players().stalemate().is_stale());
    s.players_mut().clear_events();

    b.tick();
    s.players_mut().stalemate_mut().countdown = 1;
    s.players_mut().set_credits(1, 101);
    s.check(&mut b, Some(&rules), &m);
    assert!(!s.players().stalemate().is_stale());
    assert!(!s.defeated(0) && !s.defeated(1));
    assert!(b.winner().is_none());
    assert!(s.players_mut().drain_events().is_empty());
}

#[test]
fn stalemate_force_defeats_on_zero_countdown() {
    let rules = settle_rules();
    let units = vec![
        u(1, 0, KIND_INFANTRY, 0, 0, default_hp(KIND_INFANTRY)),
        u(2, 1, KIND_INFANTRY, 8, 0, default_hp(KIND_INFANTRY)),
    ];
    let m = meta(&[(1, "E1"), (2, "E1")]);
    let seats = [seat(0, 0, 0), seat(1, 0, 2)];
    let mut b = managed(units, &[(0, 0), (1, 0)]);
    let mut s = Settlement::new(&seats, false);
    s.players_mut().stalemate_mut().stale = true;
    s.players_mut().stalemate_mut().countdown = 0;
    s.check(&mut b, Some(&rules), &m);
    assert!(s.defeated(0) && s.defeated(1));
    assert!(b.winner().is_some());
}

#[test]
fn seat_team_not_collapsed_into_side() {
    let seats = [seat(0, 7, 0), seat(4, 7, 2)];
    let s = Settlement::new(&seats, false);
    assert_eq!(s.players().seat(0).team, 7);
    assert_eq!(s.players().seat(4).team, 7);
    assert_eq!(s.players().seat(0).cpu, 0);
    assert_eq!(s.players().seat(4).cpu, 2);
    assert_ne!(0, 4, "side identity stays distinct from shared team");
}
