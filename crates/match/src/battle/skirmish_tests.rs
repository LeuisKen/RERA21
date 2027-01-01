//! Multi-side skirmish integration via real [`BattleSession`].

use super::{BattleResponse, BattleSession, UnitDto};
use serde_json::json;

fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
    session.handle(&serde_json::to_vec(value).unwrap())
}

fn step(session: &mut BattleSession, ticks: u32) -> BattleResponse {
    assert!((1..=8).contains(&ticks));
    handle(session, &json!({"op": "step", "ticks": ticks}))
}

fn step_n(session: &mut BattleSession, batches: u32, ticks: u32) -> BattleResponse {
    let mut last = BattleResponse::error("no_session");
    for _ in 0..batches {
        last = step(session, ticks);
        assert!(
            matches!(last, BattleResponse::State { .. }),
            "expected state during drive, got {last:?}"
        );
    }
    last
}

/// Merged allied + soviet techno tables (same shape as opponent.rs fixtures).
fn mixed_nation_rules() -> serde_json::Value {
    json!({
        "BuildingTypes": [
            ["0", "GACNST"], ["1", "GAPOWR"], ["2", "GAPILE"], ["3", "GAREFN"], ["4", "GAWEAP"],
            ["5", "NACNST"], ["6", "NAPOWR"], ["7", "NAHAND"], ["8", "NAREFN"], ["9", "NAWEAP"]
        ],
        "InfantryTypes": [["0", "E1"], ["1", "E2"], ["2", "GI"]],
        "VehicleTypes": [["0", "MTNK"], ["1", "CMIN"], ["2", "HTNK"], ["3", "HARV"]],
        "GACNST": [
            ["Strength", "1000"], ["Cost", "5000"], ["Power", "0"],
            ["Factory", "BuildingType"], ["ConstructionYard", "yes"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "-1"], ["Sight", "4"]
        ],
        "GAPOWR": [
            ["Strength", "750"], ["Cost", "800"], ["Power", "200"],
            ["Prerequisite", "GACNST"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "1"], ["Sight", "4"]
        ],
        "GAPILE": [
            ["Strength", "500"], ["Cost", "500"], ["Power", "-20"],
            ["Prerequisite", "POWER"], ["Factory", "InfantryType"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "1"], ["Sight", "4"]
        ],
        "GAREFN": [
            ["Strength", "1000"], ["Cost", "2000"], ["Power", "-50"],
            ["Prerequisite", "POWER"], ["Refinery", "yes"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "1"], ["Sight", "4"]
        ],
        "GAWEAP": [
            ["Strength", "1000"], ["Cost", "2000"], ["Power", "-30"],
            ["Prerequisite", "BARRACKS,PROC"], ["Factory", "UnitType"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "2"], ["Sight", "4"]
        ],
        "NACNST": [
            ["Strength", "1000"], ["Cost", "5000"],
            ["Factory", "BuildingType"], ["ConstructionYard", "yes"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "-1"], ["Sight", "4"]
        ],
        "NAPOWR": [
            ["Strength", "750"], ["Cost", "600"], ["Power", "150"],
            ["Prerequisite", "NACNST"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "1"], ["Sight", "4"]
        ],
        "NAHAND": [
            ["Strength", "500"], ["Cost", "500"], ["Power", "-20"],
            ["Prerequisite", "POWER"], ["Factory", "InfantryType"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "1"], ["Sight", "4"]
        ],
        "NAREFN": [
            ["Strength", "1000"], ["Cost", "2000"], ["Power", "-50"],
            ["Prerequisite", "POWER"], ["Refinery", "yes"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "1"], ["Sight", "4"]
        ],
        "NAWEAP": [
            ["Strength", "1000"], ["Cost", "2000"], ["Power", "-30"],
            ["Prerequisite", "BARRACKS,PROC"], ["Factory", "UnitType"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "2"], ["Sight", "4"]
        ],
        "E1": [
            ["Strength", "125"], ["Cost", "200"], ["Speed", "4"], ["Sight", "5"],
            ["Prerequisite", "BARRACKS"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "1"], ["Primary", "M1Carbine"]
        ],
        "E2": [
            ["Strength", "125"], ["Cost", "100"], ["Speed", "4"], ["Sight", "5"],
            ["Prerequisite", "BARRACKS"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "1"], ["Primary", "M1Carbine"]
        ],
        "GI": [
            ["Strength", "125"], ["Cost", "200"], ["Speed", "4"], ["Sight", "5"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "1"], ["Primary", "M1Carbine"], ["Armor", "none"]
        ],
        "MTNK": [
            ["Strength", "300"], ["Cost", "700"], ["Speed", "6"], ["Sight", "6"],
            ["Prerequisite", "FACTORY"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "2"]
        ],
        "CMIN": [
            ["Strength", "1000"], ["Cost", "1400"], ["Speed", "4"], ["Sight", "4"],
            ["Harvester", "yes"], ["Prerequisite", "PROC"],
            ["Owner", "British,French,Germans,Americans,Alliance"],
            ["TechLevel", "1"]
        ],
        "HTNK": [
            ["Strength", "400"], ["Cost", "900"], ["Speed", "4"], ["Sight", "6"],
            ["Prerequisite", "FACTORY"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "2"]
        ],
        "HARV": [
            ["Strength", "1000"], ["Cost", "1400"], ["Speed", "4"], ["Sight", "4"],
            ["Harvester", "yes"], ["Prerequisite", "PROC"],
            ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
            ["TechLevel", "1"]
        ],
        "M1Carbine": [
            ["Damage", "100"], ["Range", "5.5"], ["ROF", "5"], ["Warhead", "SA"]
        ],
        "SA": [["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
    })
}

fn independent_seats() -> serde_json::Value {
    json!([
        {"side": 0, "team": 0, "cpu": 0},
        {"side": 1, "team": 0, "cpu": 2},
        {"side": 4, "team": 0, "cpu": 2}
    ])
}

fn allied_player_seats() -> serde_json::Value {
    json!([
        {"side": 0, "team": 1, "cpu": 0},
        {"side": 1, "team": 1, "cpu": 2},
        {"side": 4, "team": 0, "cpu": 2}
    ])
}

/// Player + CPU1 (allied yard/power/…) + CPU4 (soviet yard/power/…).
fn dual_cpu_start(seats: serde_json::Value, starting_credits: u32) -> serde_json::Value {
    json!({
        "op": "start",
        "profileId": "ra2",
        "width": 32,
        "height": 32,
        "blocked": [],
        "faction": 0,
        "skirmishAi": true,
        "startingCredits": starting_credits,
        "skirmishSeats": seats,
        "rules": mixed_nation_rules(),
        "types": {
            "1": "GACNST", "2": "GI", "3": "GI",
            "10": "GACNST", "11": "GAPOWR", "12": "GAREFN", "13": "GAPILE", "14": "GAWEAP",
            "20": "NACNST", "21": "NAPOWR", "22": "NAREFN", "23": "NAHAND", "24": "NAWEAP"
        },
        "units": [
            {"id": 1, "side": 0, "kind": 2, "x": 28, "y": 28, "hp": 800},
            {"id": 2, "side": 0, "kind": 0, "x": 8, "y": 4, "hp": 100},
            {"id": 3, "side": 0, "kind": 0, "x": 4, "y": 20, "hp": 100},
            {"id": 10, "side": 1, "kind": 2, "x": 2, "y": 2, "hp": 800},
            {"id": 11, "side": 1, "kind": 2, "x": 6, "y": 2, "hp": 800},
            {"id": 12, "side": 1, "kind": 2, "x": 6, "y": 5, "hp": 800},
            {"id": 13, "side": 1, "kind": 2, "x": 10, "y": 2, "hp": 800},
            {"id": 14, "side": 1, "kind": 2, "x": 10, "y": 5, "hp": 800},
            {"id": 20, "side": 4, "kind": 2, "x": 18, "y": 2, "hp": 800},
            {"id": 21, "side": 4, "kind": 2, "x": 22, "y": 2, "hp": 800},
            {"id": 22, "side": 4, "kind": 2, "x": 22, "y": 5, "hp": 800},
            {"id": 23, "side": 4, "kind": 2, "x": 26, "y": 2, "hp": 800},
            {"id": 24, "side": 4, "kind": 2, "x": 26, "y": 5, "hp": 800}
        ]
    })
}

/// Last power plant, one tank and a GI, well away from either other base.
fn liquidation_start(short: bool, shroud: bool) -> serde_json::Value {
    let mut body = dual_cpu_start(independent_seats(), 0);
    body["shortGame"] = json!(short);
    body["shroud"] = json!(shroud);
    body["units"] = json!([
        {"id":1, "side":0, "kind":2, "x":28, "y":28, "hp":800,"sight":3},
        {"id":10,"side":1, "kind":2, "x":2, "y":2, "hp":750},
        {"id":11,"side":1, "kind":1, "x":6, "y":2, "hp":300},
        {"id":12,"side":1, "kind":0, "x":7, "y":2, "hp":100},
        {"id":20,"side":4, "kind":2, "x":18, "y":22, "hp":800}
    ]);
    body["types"] = json!({"1":"GACNST","10":"GAPOWR","11":"MTNK","12":"E1","20":"NACNST"});
    body["rules"]["CombatDamage"] = json!([["C4Warhead", "Super"]]);
    body["rules"]["Warheads"] = json!([["0", "SA"], ["1", "Super"]]);
    body["rules"]["Super"] = json!([["InfDeath", "2"]]);
    body
}

#[test]
fn short_game_defeat_survives_tick_reset_and_multi_tick_batches() {
    use super::{CombatVisualKind, ExitKind, LifeEvent, debris};
    for batch in [1, 8] {
        let mut session = BattleSession::new();
        let start = handle(&mut session, &liquidation_start(true, false));
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        session.configure_combat_losses(|_, _| debris::Profile {
            explosions: 2,
            force_last: true,
            ..Default::default()
        });
        let mut fx = Vec::new();
        for _ in 0..(24 / batch) {
            step(&mut session, batch);
            fx.extend(
                session
                    .drain_combat_effects()
                    .filter(|(event, _, _)| event.side == 1),
            );
        }
        assert_eq!(session.skirmish_announcement(), None);
        assert_eq!(
            session.drain_life_events(),
            [LifeEvent::Defeated {
                side: 1,
                kind: ExitKind::Wipe
            }]
        );
        assert!(session.drain_life_events().is_empty());
        assert_eq!(fx.len(), 2, "{fx:?}");
        let (tank, name, plan) = &fx[0];
        assert_eq!(
            (tank.tick, tank.target, tank.kind),
            (15, 11, CombatVisualKind::VehicleDeath)
        );
        assert_eq!(name.as_deref(), Some("MTNK"));
        assert_eq!(plan.as_ref().unwrap().explosion, Some(1));
        let (gi, name, _) = &fx[1];
        assert_eq!((gi.tick, gi.target, name.as_deref()), (15, 12, Some("E1")));
        assert!(matches!(
            gi.kind,
            CombatVisualKind::InfantryDeath { code: 2, .. }
        ));
    }
}

#[test]
fn wipe_carries_death_weapon_damage_and_one_visible_impact_across_tick_reset() {
    for profile in ["ra2", "yuri"] {
        for armed in [false, true] {
            let mut body = liquidation_start(true, false);
            body["profileId"] = json!(profile);
            body["units"]
                .as_array_mut()
                .unwrap()
                .retain(|u| u["id"] != 12);
            body["units"].as_array_mut().unwrap().extend([
                json!({"id":30,"side":0,"kind":1,"x":8,"y":2,"hp":240}),
                json!({"id":31,"side":0,"kind":1,"x":16,"y":2,"hp":240}),
            ]);
            body["types"]["11"] = json!("Truck");
            body["types"]["30"] = json!("Heavy");
            body["types"]["31"] = json!("Heavy");
            let rules = &mut body["rules"];
            rules["VehicleTypes"]
                .as_array_mut()
                .unwrap()
                .extend([json!(["4", "Truck"]), json!(["5", "Heavy"])]);
            rules["Truck"] = json!([
                ["Strength", "75"],
                ["Explodes", if armed { "yes" } else { "no" }],
                ["DeathWeapon", "Burst"]
            ]);
            rules["Heavy"] = json!([["Strength", "1000"], ["Armor", "heavy"]]);
            rules["Burst"] = json!([
                ["Damage", "300"],
                ["Warhead", "Heat"],
                ["Projectile", "Hidden"]
            ]);
            rules["Hidden"] = json!([["Inviso", "yes"]]);
            rules["Heat"] = json!([
                ["CellSpread", "8"],
                ["PercentAtMax", ".1"],
                ["AnimList", "FLASH"],
                [
                    "Verses",
                    "100%,100%,100%,100%,50%,50%,100%,100%,100%,100%,100%"
                ]
            ]);
            let mut single = BattleSession::new();
            let mut batch = BattleSession::new();
            let mut replay = BattleSession::new();
            for s in [&mut single, &mut batch, &mut replay] {
                let start = handle(s, &body);
                assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
                s.configure_impact_timing(|_| 12);
            }
            let before = step_n(&mut single, 15, 1);
            assert_eq!(live(units_of(&before), 30).hp, 1000);
            let after = step(&mut single, 1);
            let batched = step_n(&mut batch, 2, 8);
            assert!(replay.advance_saved(16, &[]));
            for state in [&after, &batched] {
                let units = units_of(state);
                assert!(!units.iter().any(|u| u.id == 11));
                assert_eq!(live(units, 30).hp, if armed { 884 } else { 1000 });
                assert_eq!(live(units, 31).hp, 1000);
                let BattleResponse::State { impacts, .. } = state else {
                    unreachable!()
                };
                let hits = impacts.as_deref().map_or(&[][..], Vec::as_slice);
                assert_eq!(hits.len(), usize::from(armed), "{hits:?}");
                if armed {
                    assert_eq!((hits[0].from, hits[0].tx, hits[0].ty), (11, 6, 2));
                }
            }
            assert_eq!(single.sync_stamp(), batch.sync_stamp());
            assert_eq!(single.sync_stamp(), replay.sync_stamp());
            assert!(matches!(
                step(&mut single, 1),
                BattleResponse::State { impacts: None, .. }
            ));
        }
    }
}

#[test]
fn short_game_defeat_respects_shroud_and_discards_historical_announcements() {
    use super::{ExitKind, LifeEvent};
    for replay in [false, true] {
        let mut session = BattleSession::new();
        let start = handle(&mut session, &liquidation_start(true, !replay));
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        if replay {
            assert!(session.advance_saved(16, &[]));
            assert!(session.drain_life_events().is_empty());
        } else {
            for _ in 0..2 {
                step(&mut session, 8);
                assert!(!session.drain_combat_effects().any(|(e, _, _)| e.side == 1));
            }
            assert_eq!(
                session.drain_life_events(),
                [LifeEvent::Defeated {
                    side: 1,
                    kind: ExitKind::Wipe
                }]
            );
        }
        step(&mut session, 1);
        assert!(!session.drain_combat_effects().any(|(e, _, _)| e.side == 1));
        assert!(session.drain_life_events().is_empty());
    }
}

#[test]
fn defeat_effects_survive_the_deciding_turn_with_and_without_a_delay() {
    use super::{CombatVisualKind, ExitKind, LifeEvent};
    for delay in [0, 90] {
        let mut body = liquidation_start(true, false);
        body["skirmishSeats"].as_array_mut().unwrap().pop();
        body["units"].as_array_mut().unwrap().pop();
        body["types"].as_object_mut().unwrap().remove("20");
        let mut session = BattleSession::new();
        let start = handle(&mut session, &body);
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        session.settlement.set_savour_delay(delay);
        step(&mut session, 8);
        let final_state = step(&mut session, 8);
        if delay == 0 {
            assert_eq!(after_state_winner(&final_state), Some(0));
        } else {
            assert_eq!(session.skirmish_announcement(), Some(0));
            assert_eq!(session.skirmish_announced_defeats(), &[1]);
        }
        let mut losses = session.drain_combat_effects().map(|(e, _, _)| e.kind);
        assert_eq!(losses.next(), Some(CombatVisualKind::VehicleDeath));
        assert!(matches!(
            losses.next(),
            Some(CombatVisualKind::InfantryDeath { .. })
        ));
        assert!(losses.next().is_none());
        drop(losses);
        assert_eq!(
            session.drain_life_events(),
            [LifeEvent::Defeated {
                side: 1,
                kind: ExitKind::Wipe
            }]
        );
        step(&mut session, 1);
        assert_eq!(session.drain_combat_effects().count(), 0);
        assert!(session.drain_life_events().is_empty());
    }
}

#[test]
fn fire_sale_runs_in_reverse_and_pays_once_before_the_next_wipe_check() {
    use super::{ExitKind, LifeEvent};
    for profile in ["ra2", "yuri"] {
        let mut body = liquidation_start(true, false);
        body["profileId"] = json!(profile);
        body["rules"]["General"] = json!([["BuildupTime", ".06"]]);
        body["rules"]["GAPOWR"]
            .as_array_mut()
            .unwrap()
            .extend([json!(["BuildupFrames", "25"]), json!(["Soylent", "350"])]);
        let mut session = BattleSession::new();
        let start = handle(&mut session, &body);
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        for tick in 1..=60 {
            let state = step(&mut session, 1);
            assert_eq!(
                units_of(&state).iter().any(|u| u.id == 10),
                tick < 51,
                "{tick}"
            );
            assert_eq!(session.sale_animation(10), (tick < 51).then_some(tick >= 3));
            assert_eq!(
                session.buildup_animation(10),
                (3..51).contains(&tick).then(|| (52 - tick, 50)),
                "{tick}"
            );
            assert_eq!(
                session.opponents[0].credits(),
                if tick < 51 { 0 } else { 350 },
                "{tick}"
            );
            assert!(session.drain_sale_cues().next().is_none());
            assert!(session.drain_life_events().is_empty(), "{tick}");
            assert!(session.drain_combat_effects().next().is_none(), "{tick}");
        }
        // Wipe checks run at the start of the turn, before advancing the clock.
        step(&mut session, 1);
        assert_eq!(
            session.drain_life_events(),
            [LifeEvent::Defeated {
                side: 1,
                kind: ExitKind::Wipe
            }]
        );
        let effects: Vec<_> = session
            .drain_combat_effects()
            .map(|(e, _, _)| (e.tick, e.target))
            .collect();
        assert_eq!(effects, [(60, 11), (60, 12)]);
    }
}

#[test]
fn pending_sale_stamp_distinguishes_deadlines_and_quotes_before_any_removal() {
    let pending = |frames, refund| {
        let mut body = liquidation_start(true, false);
        body["rules"]["General"] = json!([["BuildupTime", ".06"]]);
        body["rules"]["GAPOWR"]
            .as_array_mut()
            .unwrap()
            .extend([json!(["BuildupFrames", frames]), json!(["Soylent", refund])]);
        let mut session = BattleSession::new();
        handle(&mut session, &body);
        step(&mut session, 1);
        assert_eq!(session.sale_animation(10), Some(false));
        assert_eq!(session.opponents[0].credits(), 0);
        (session.save_stamp().unwrap(), session.sync_stamp().unwrap())
    };
    let (save, sync) = pending("25", "350");
    for (other_save, other_sync) in [pending("26", "350"), pending("25", "351")] {
        assert_eq!(save, other_save);
        assert_ne!(sync, other_sync);
    }
}

#[test]
fn simultaneous_liquidations_settle_by_owner_across_batches_and_replay() {
    let mut body = liquidation_start(false, false);
    body["types"]["20"] = json!("NAPOWR");
    body["units"].as_array_mut().unwrap().extend([
        json!({"id":21,"side":4,"kind":1,"x":21,"y":25,"hp":300}),
        json!({"id":22,"side":1,"kind":2,"x":2,"y":6,"hp":750}),
    ]);
    body["types"]["21"] = json!("HTNK");
    body["types"]["22"] = json!("GAPOWR");
    let mut single = BattleSession::new();
    let mut batch = BattleSession::new();
    let mut replay = BattleSession::new();
    for session in [&mut single, &mut batch, &mut replay] {
        let start = handle(session, &body);
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
    }
    for (ticks, credits) in [(3, [0, 0]), (1, [1600, 600]), (8, [1600, 600])] {
        step_n(&mut single, ticks, 1);
        step(&mut batch, ticks);
        assert!(replay.advance_saved(ticks, &[]));
        assert_eq!(single.sync_stamp(), batch.sync_stamp());
        assert_eq!(single.sync_stamp(), replay.sync_stamp());
        for session in [&single, &batch, &replay] {
            assert_eq!(
                [
                    session.opponents[0].credits(),
                    session.opponents[1].credits()
                ],
                credits
            );
            assert_eq!(session.battle.as_ref().unwrap().credits(), 0);
        }
    }
}

#[test]
fn interrupted_fire_sale_keeps_other_quotes_and_releases_their_crew() {
    let mut body = liquidation_start(false, false);
    body["rules"]["General"] = json!([
        ["BuildupTime", ".01"],
        ["AlliedCrew", "E1"],
        ["SovietCrew", "E1"],
        ["AlliedSurvivorDivisor", "250"],
        ["SovietSurvivorDivisor", "250"]
    ]);
    body["rules"]["GAPOWR"].as_array_mut().unwrap().extend([
        json!(["BuildupFrames", "4"]),
        json!(["Crewed", "yes"]),
        json!(["Soylent", "500"]),
    ]);
    body["units"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":13,"side":1,"kind":2,"x":2,"y":6,"hp":750}));
    body["types"]["13"] = json!("GAPOWR");
    let mut session = BattleSession::new();
    let start = handle(&mut session, &body);
    assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
    step(&mut session, 1);
    assert_eq!(session.sales.len(), 2);
    assert!(
        session
            .battle
            .as_mut()
            .unwrap()
            .power_damage(10, 2000, 2, 2, true)
            > 0
    );
    step(&mut session, 1);
    assert_eq!(session.sale_animation(10), None);
    assert_eq!(session.sale_animation(13), Some(false));
    let state = step(&mut session, 1);
    assert_eq!(session.sale_animation(13), Some(true));
    let crew = units_of(&state)
        .iter()
        .filter(|u| u.side == 1 && u.id > 20 && u.type_id.as_deref() == Some("E1"))
        .count();
    assert_eq!(crew, 2);
    assert_eq!(session.opponents[0].credits(), 0);
    step(&mut session, 6);
    assert!(session.sales.is_empty());
    assert_eq!(session.opponents[0].credits(), 500);
    step(&mut session, 8);
    assert_eq!(session.opponents[0].credits(), 500);
}

#[test]
fn transfer_during_sale_cancels_the_order_and_restores_the_building() {
    let mut session = BattleSession::new();
    let start = handle(&mut session, &liquidation_start(false, false));
    assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
    step(&mut session, 3);
    assert_eq!(session.sale_animation(10), Some(true));
    assert_eq!(
        session
            .battle
            .as_mut()
            .unwrap()
            .skirmish_transfer_assets(1, 0),
        3
    );
    let state = step(&mut session, 2);
    assert_eq!(live(units_of(&state), 10).side, 0);
    assert_eq!(session.sale_animation(10), None);
    assert_eq!(session.building_operational(10, false), Some(true));
    assert_eq!(session.opponents[0].credits(), 0);
    assert_eq!(session.battle.as_ref().unwrap().credits(), 0);
}

#[test]
fn mcv_returned_after_sale_before_wipe_prevents_defeat() {
    let mut body = liquidation_start(true, false);
    body["rules"]["General"] = json!([["BaseUnit", "AMCV"]]);
    body["rules"]["VehicleTypes"]
        .as_array_mut()
        .unwrap()
        .push(json!(["4", "AMCV"]));
    body["rules"]["AMCV"] = json!([["Strength", "1000"]]);
    body["units"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":21,"side":4,"kind":1,"x":18,"y":24,"hp":1000}));
    body["types"]["21"] = json!("AMCV");
    let mut session = BattleSession::new();
    let start = handle(&mut session, &body);
    assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
    let state = step(&mut session, 8);
    assert!(!units_of(&state).iter().any(|u| u.id == 10));
    assert!(!session.drain_combat_effects().any(|(e, _, _)| e.side == 1));
    assert!(session.battle.as_mut().unwrap().power_capture(21, 1));
    let state = step(&mut session, 8);
    assert_eq!(live(units_of(&state), 21).side, 1);
    assert!(units_of(&state).iter().any(|u| u.id == 11));
    assert!(!session.drain_combat_effects().any(|(e, _, _)| e.side == 1));
    assert!(session.drain_life_events().is_empty());
}

#[test]
fn surviving_mcv_prevents_short_game_fire_sale_effects() {
    let mut body = liquidation_start(true, false);
    body["rules"]["General"] = json!([["BaseUnit", "AMCV"]]);
    body["rules"]["VehicleTypes"]
        .as_array_mut()
        .unwrap()
        .push(json!(["4", "AMCV"]));
    body["rules"]["AMCV"] = json!([["Strength", "1000"]]);
    body["types"]["11"] = json!("AMCV");
    let mut session = BattleSession::new();
    let start = handle(&mut session, &body);
    assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
    for _ in 0..2 {
        let state = step(&mut session, 8);
        assert!(!units_of(&state).iter().any(|u| u.id == 10));
        assert_eq!(live(units_of(&state), 11).type_id.as_deref(), Some("AMCV"));
        assert!(!session.drain_combat_effects().any(|(e, _, _)| e.side == 1));
        assert!(session.drain_life_events().is_empty());
    }
}

#[test]
fn ordinary_fire_sale_with_surviving_army_does_not_announce_defeat() {
    let mut session = BattleSession::new();
    let start = handle(&mut session, &liquidation_start(false, false));
    assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
    for _ in 0..3 {
        let state = step(&mut session, 8);
        assert!(!units_of(&state).iter().any(|u| u.id == 10));
        assert!(units_of(&state).iter().any(|u| u.id == 11));
        assert!(!session.drain_combat_effects().any(|(e, _, _)| e.side == 1));
        assert!(session.drain_life_events().is_empty());
    }
}

fn units_of(resp: &BattleResponse) -> &[UnitDto] {
    match resp {
        BattleResponse::State { units, .. } => units,
        other => panic!("expected state, got {other:?}"),
    }
}

fn live(units: &[UnitDto], id: u32) -> &UnitDto {
    units
        .iter()
        .find(|u| u.id == id && u.hp > 0)
        .unwrap_or_else(|| panic!("missing live unit {id}"))
}

fn count_type(units: &[UnitDto], side: u8, type_id: &str) -> usize {
    units
        .iter()
        .filter(|u| {
            u.side == side
                && u.hp > 0
                && u.type_id
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(type_id))
        })
        .count()
}

/// Owned roster fingerprint so closures can return keys without borrowing locals.
/// Named alias keeps the 6-field row under clippy `type_complexity`.
type RosterKey = Vec<(u32, u8, i32, i32, i32, Option<String>)>;

fn roster_key(units: &[UnitDto]) -> RosterKey {
    let mut rows: RosterKey = units
        .iter()
        .map(|u| (u.id, u.side, u.x, u.y, u.hp, u.type_id.clone()))
        .collect();
    rows.sort_by_key(|r| r.0);
    rows
}

#[test]
fn mixed_nations_keep_raw_sides_yards_and_power() {
    let mut session = BattleSession::new();
    let started = handle(&mut session, &dual_cpu_start(independent_seats(), 4_000));
    let units = units_of(&started);

    assert_eq!(live(units, 10).side, 1);
    assert_eq!(live(units, 10).type_id.as_deref(), Some("GACNST"));
    assert_eq!(live(units, 11).side, 1);
    assert_eq!(live(units, 11).type_id.as_deref(), Some("GAPOWR"));

    assert_eq!(live(units, 20).side, 4);
    assert_eq!(live(units, 20).type_id.as_deref(), Some("NACNST"));
    assert_eq!(live(units, 21).side, 4);
    assert_eq!(live(units, 21).type_id.as_deref(), Some("NAPOWR"));

    // Raw side 4 must not collapse into the first computer seat.
    assert!(units.iter().any(|u| u.side == 4 && u.hp > 0));
    assert!(!units.iter().any(|u| u.id == 20 && u.side == 1));
    assert!(matches!(
        started,
        BattleResponse::State { winner: None, .. }
    ));
}

#[test]
fn independent_budgets_survive_peer_power_loss() {
    let mut body = dual_cpu_start(independent_seats(), 2_500);
    // Near-dead side-1 plant; side-4 plant stays full. Limited opening credits.
    body["units"] = json!([
        {"id": 1, "side": 0, "kind": 2, "x": 28, "y": 28, "hp": 800},
        {"id": 2, "side": 0, "kind": 0, "x": 8, "y": 3, "hp": 100},
        {"id": 3, "side": 0, "kind": 0, "x": 4, "y": 20, "hp": 100},
        {"id": 10, "side": 1, "kind": 2, "x": 2, "y": 2, "hp": 800},
        {"id": 11, "side": 1, "kind": 2, "x": 6, "y": 2, "hp": 1},
        {"id": 12, "side": 1, "kind": 2, "x": 6, "y": 5, "hp": 800},
        {"id": 13, "side": 1, "kind": 2, "x": 10, "y": 2, "hp": 800},
        {"id": 14, "side": 1, "kind": 2, "x": 10, "y": 5, "hp": 800},
        {"id": 20, "side": 4, "kind": 2, "x": 18, "y": 2, "hp": 800},
        {"id": 21, "side": 4, "kind": 2, "x": 22, "y": 2, "hp": 800},
        {"id": 22, "side": 4, "kind": 2, "x": 22, "y": 5, "hp": 800},
        {"id": 23, "side": 4, "kind": 2, "x": 26, "y": 2, "hp": 800},
        {"id": 24, "side": 4, "kind": 2, "x": 26, "y": 5, "hp": 800}
    ]);

    let mut session = BattleSession::new();
    let started = handle(&mut session, &body);
    let before = units_of(&started);
    let side4_power_hp = live(before, 21).hp;
    let side4_yard_hp = live(before, 20).hp;
    assert!(live(before, 11).hp > 0);

    assert!(matches!(
        handle(
            &mut session,
            &json!({"op": "attack", "ids": [2], "target": 11})
        ),
        BattleResponse::State { .. }
    ));
    let after_resp = step_n(&mut session, 4, 8);
    let after = units_of(&after_resp);

    assert!(
        after.iter().all(|u| u.id != 11 || u.hp <= 0),
        "side-1 power plant must fall"
    );
    assert_eq!(live(after, 21).hp, side4_power_hp, "side-4 power untouched");
    assert_eq!(live(after, 20).hp, side4_yard_hp, "side-4 yard untouched");
    assert_eq!(live(after, 20).side, 4);
    let state = handle(&mut session, &json!({"op": "state"}));
    assert!(after_state_winner(&state).is_none());
}

fn after_state_winner(resp: &BattleResponse) -> Option<u8> {
    match resp {
        BattleResponse::State { winner, .. } => *winner,
        other => panic!("expected state, got {other:?}"),
    }
}

#[test]
fn alliance_blocks_ally_attack_hostile_side4_accepted() {
    let mut session = BattleSession::new();
    let started = handle(&mut session, &dual_cpu_start(allied_player_seats(), 4_000));
    assert!(matches!(
        started,
        BattleResponse::State { winner: None, .. }
    ));

    assert_eq!(
        handle(
            &mut session,
            &json!({"op": "attack", "ids": [2], "target": 11})
        ),
        BattleResponse::error("invalid_request"),
        "same-team side 1 is not a legal attack target"
    );
    assert!(
        matches!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [2], "target": 21})
            ),
            BattleResponse::State { .. }
        ),
        "hostile side 4 remains attackable"
    );

    // Independent teams: every computer seat is hostile to the player.
    let mut free = BattleSession::new();
    handle(&mut free, &dual_cpu_start(independent_seats(), 4_000));
    assert!(matches!(
        handle(
            &mut free,
            &json!({"op": "attack", "ids": [2], "target": 11})
        ),
        BattleResponse::State { .. }
    ));
    assert!(matches!(
        handle(
            &mut free,
            &json!({"op": "attack", "ids": [3], "target": 21})
        ),
        BattleResponse::State { .. }
    ));
}

#[test]
fn dual_ai_production_keeps_owner_sides() {
    // Full dual production bases; zero miner quota so plan time goes to infantry,
    // not HarvestersPerRefinery top-up (CMIN/HARV alone exceeds a short drive).
    // Squad order prefers vehicle then infantry; default MTNK/HTNK charge ticks
    // exceed this drive, so price tanks above the seat purse while keeping yards.
    let mut body = dual_cpu_start(independent_seats(), 8_000);
    body["rules"]["General"] = json!([
        ["HarvestersPerRefinery", "0,0,0"],
        ["AISlaveMinerNumber", "0,0,0"]
    ]);
    body["rules"]["MTNK"] = json!([
        ["Strength", "300"],
        ["Cost", "9000"],
        ["Speed", "6"],
        ["Sight", "6"],
        ["Prerequisite", "FACTORY"],
        ["Owner", "British,French,Germans,Americans,Alliance"],
        ["TechLevel", "2"]
    ]);
    body["rules"]["HTNK"] = json!([
        ["Strength", "300"],
        ["Cost", "9000"],
        ["Speed", "6"],
        ["Sight", "6"],
        ["Prerequisite", "FACTORY"],
        ["Owner", "Russians,Confederation,Africans,Arabs,Latin"],
        ["TechLevel", "2"]
    ]);
    // Keep both CPU production chains; move player GI far from exits so high-damage
    // hero infantry at (8,4) cannot scrub newly trained E1/E2 mid-drive.
    body["units"] = json!([
        {"id": 1, "side": 0, "kind": 2, "x": 28, "y": 28, "hp": 800},
        {"id": 2, "side": 0, "kind": 0, "x": 28, "y": 24, "hp": 100},
        {"id": 3, "side": 0, "kind": 0, "x": 24, "y": 28, "hp": 100},
        {"id": 10, "side": 1, "kind": 2, "x": 2, "y": 2, "hp": 800},
        {"id": 11, "side": 1, "kind": 2, "x": 6, "y": 2, "hp": 800},
        {"id": 12, "side": 1, "kind": 2, "x": 6, "y": 5, "hp": 800},
        {"id": 13, "side": 1, "kind": 2, "x": 10, "y": 2, "hp": 800},
        {"id": 14, "side": 1, "kind": 2, "x": 10, "y": 5, "hp": 800},
        {"id": 20, "side": 4, "kind": 2, "x": 18, "y": 2, "hp": 800},
        {"id": 21, "side": 4, "kind": 2, "x": 22, "y": 2, "hp": 800},
        {"id": 22, "side": 4, "kind": 2, "x": 22, "y": 5, "hp": 800},
        {"id": 23, "side": 4, "kind": 2, "x": 26, "y": 2, "hp": 800},
        {"id": 24, "side": 4, "kind": 2, "x": 26, "y": 5, "hp": 800}
    ]);

    let mut session = BattleSession::new();
    let started = handle(&mut session, &body);
    let (mut prev_e1, mut prev_e2, credits_before) = {
        let before = units_of(&started);
        assert!(
            count_type(before, 1, "GAPILE") >= 1 && count_type(before, 1, "GAWEAP") >= 1,
            "side 1 needs its own barracks and war factory"
        );
        assert!(
            count_type(before, 4, "NAHAND") >= 1 && count_type(before, 4, "NAWEAP") >= 1,
            "side 4 needs its own barracks and war factory"
        );
        let credits_before = match &started {
            BattleResponse::State { credits, .. } => *credits,
            other => panic!("expected state, got {other:?}"),
        };
        (
            count_type(before, 1, "E1"),
            count_type(before, 4, "E2"),
            credits_before,
        )
    };
    let mut e1_gained = 0usize;
    let mut e2_gained = 0usize;

    // Track per-batch production deltas (not end-frame survivors).
    let mut after_resp = started;
    for _ in 0..20 {
        after_resp = step(&mut session, 8);
        let after = units_of(&after_resp);
        let e1 = count_type(after, 1, "E1");
        let e2 = count_type(after, 4, "E2");
        if e1 > prev_e1 {
            e1_gained += e1 - prev_e1;
        }
        if e2 > prev_e2 {
            e2_gained += e2 - prev_e2;
        }
        prev_e1 = e1;
        prev_e2 = e2;
        assert_eq!(
            count_type(after, 4, "E1"),
            0,
            "allied infantry must not appear under side 4"
        );
        assert_eq!(
            count_type(after, 1, "E2"),
            0,
            "soviet infantry must not appear under side 1"
        );
        assert!(after.iter().any(|u| u.side == 4 && u.hp > 0));
    }

    assert!(
        e1_gained > 0,
        "allied CPU (side 1) must train its own infantry"
    );
    assert!(
        e2_gained > 0,
        "soviet CPU (side 4) must train its own infantry"
    );
    let final_units = units_of(&after_resp);
    assert_eq!(
        count_type(final_units, 1, "MTNK") + count_type(final_units, 4, "HTNK"),
        0,
        "priced-out tanks must not consume the short infantry drive"
    );
    // Player ledger is independent of AI seat spends.
    let credits_after = match &after_resp {
        BattleResponse::State { credits, .. } => *credits,
        other => panic!("expected state, got {other:?}"),
    };
    assert_eq!(
        credits_after, credits_before,
        "AI production must not debit the player ledger"
    );
}

#[test]
fn replay_and_selected_order_do_not_change_outcome() {
    let body = dual_cpu_start(independent_seats(), 5_000);

    let run = |selected: serde_json::Value| {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        for _ in 0..6 {
            let stepped = handle(
                &mut session,
                &json!({"op": "step", "ticks": 8, "selected": selected}),
            );
            assert!(matches!(stepped, BattleResponse::State { .. }));
        }
        let state = handle(&mut session, &json!({"op": "state"}));
        roster_key(units_of(&state))
    };

    let a: RosterKey = run(json!([2, 3]));
    let b: RosterKey = run(json!([2, 3]));
    let c: RosterKey = run(json!([3, 2]));
    assert_eq!(a, b, "identical queues must replay identically");
    assert_eq!(a, c, "selected id order must not affect the sim");
    assert!(!a.is_empty(), "roster key must capture live units");
}

#[test]
fn disjoint_command_order_is_commutative() {
    let body = dual_cpu_start(independent_seats(), 4_000);

    let finish = |first_move: serde_json::Value, second_move: serde_json::Value| {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(&mut session, &first_move),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(&mut session, &second_move),
            BattleResponse::State { .. }
        ));
        // Settle pathing with short step batches only.
        let _ = step_n(&mut session, 5, 8);
        let state = handle(&mut session, &json!({"op": "state"}));
        roster_key(units_of(&state))
    };

    let move_a = json!({"op": "move", "ids": [2], "x": 9, "y": 4});
    let move_b = json!({"op": "move", "ids": [3], "x": 5, "y": 20});
    assert_eq!(
        finish(move_a.clone(), move_b.clone()),
        finish(move_b, move_a),
        "disjoint moves must commute"
    );
}

#[test]
fn lobby_power_switch_governs_construction_existing_hosts_and_secondary_mounts() {
    let mut rules = mixed_nation_rules();
    rules["AI"] = json!([["BuildTech", "lab"]]);
    rules["SuperWeaponTypes"] = json!([["1", "Storm"], ["2", "Scout"]]);
    rules["Storm"] = json!([
        ["Type", "LightningStorm"],
        ["DisableableFromShell", "yes"],
        ["RechargeTime", "0"],
        ["ShowTimer", "yes"],
        ["IsPowered", "no"]
    ]);
    rules["Scout"] = json!([
        ["Type", "SpyPlane"],
        ["DisableableFromShell", "no"],
        ["RechargeTime", "0"],
        ["IsPowered", "no"]
    ]);
    for (name, primary, secondary) in [
        ("LAB", "Storm", "Scout"),
        ("HOST", "Storm", ""),
        ("AUX", "Scout", "Storm"),
    ] {
        let list = rules["BuildingTypes"].as_array_mut().unwrap();
        list.push(json!([list.len().to_string(), name]));
        rules[name] = json!([
            ["TechLevel", "1"],
            ["Strength", "100"],
            ["Cost", "100"],
            ["Owner", "Americans"],
            ["SuperWeapon", primary],
            ["SuperWeapon2", secondary],
        ]);
    }
    for (profile, enabled) in [("yuri", false), ("ra2", false), ("yuri", true)] {
        rules["MultiplayerDialogSettings"] =
            json!([["SuperWeapons", if enabled { "yes" } else { "no" }]]);
        let mut session = BattleSession::new();
        let start = json!({
            "op": "start", "profileId": profile, "width": 48, "height": 48, "blocked": [],
            "rules": rules, "playerCountry": "Americans",
            "types": {"1":"GACNST","2":"LAB","3":"HOST","4":"AUX","5":"NACNST"},
            "units": [
                {"id":1,"side":0,"kind":2,"hp":500,"x":5,"y":5},
                {"id":2,"side":0,"kind":2,"hp":100,"x":12,"y":5},
                {"id":3,"side":0,"kind":2,"hp":100,"x":5,"y":12},
                {"id":4,"side":0,"kind":2,"hp":100,"x":12,"y":12},
                {"id":5,"side":1,"kind":2,"hp":500,"x":40,"y":40}
            ]
        });
        let BattleResponse::State { catalog, .. } = handle(&mut session, &start) else {
            panic!("match start failed");
        };
        let present = |key: &str| catalog.iter().any(|card| card.type_id == key);
        assert_eq!(present("LAB"), enabled || profile == "yuri");
        assert_eq!(present("HOST"), enabled);
        assert!(present("AUX"));
        let BattleResponse::State {
            support: Some(powers),
            ..
        } = step(&mut session, 2)
        else {
            panic!("scout must remain granted");
        };
        assert!(powers.iter().any(|p| p.key == "Scout" && p.ready));
        assert_eq!(powers.iter().any(|p| p.key == "Storm"), enabled);
        assert_eq!(
            session
                .tactical_clocks()
                .any(|clock| clock.weapon == Some("Storm")),
            enabled
        );
        if !enabled {
            assert!(matches!(
                handle(&mut session, &json!({"op":"build","typeId":"HOST"})),
                BattleResponse::Error { .. }
            ));
            assert!(matches!(
                handle(
                    &mut session,
                    &json!({"op":"support","key":"Storm","x":18,"y":20})
                ),
                BattleResponse::Error { .. }
            ));
        }
    }
    let mut sections: crate::rules::Sections = serde_json::from_value(rules).unwrap();
    sections.insert(
        "MultiplayerDialogSettings".to_string(),
        vec![("SuperWeapons".into(), "no".into())],
    );
    let campaign = crate::rules::Rules::for_session(&sections, true, false);
    assert!(campaign.available_to_country(campaign.get("HOST").unwrap(), Some("Americans")));
    assert!(campaign.power_access.granted("storm"));
}

fn network_roster(n: usize, humans: usize) -> serde_json::Value {
    let mut body = dual_cpu_start(json!([]), 4000);
    body["online"] = json!(true);
    body["units"] = json!([]);
    body["types"] = json!({});
    for i in 0..n {
        let side = rera21_profiles::seats::side_for_row(i).unwrap();
        let id = i + 1;
        body["skirmishSeats"].as_array_mut().unwrap().push(json!({
            "side": side, "team": i % 3 + 1, "cpu": if i < humans {0} else {2}
        }));
        body["units"].as_array_mut().unwrap().push(json!({
            "id":id,"kind":2,"side":side,"x":i%4*7+2,"y":i/4*7+2,"hp":800
        }));
        body["types"][id.to_string()] = json!("GACNST");
    }
    body
}

#[test]
fn online_human_rows_are_bounded_independently_of_computers() {
    use rera21_profiles::seats::ONLINE_INITIAL_SEATS as MAX;
    for humans in [1, 2, MAX] {
        let mut peer = BattleSession::new();
        let mut host = BattleSession::new();
        let good = network_roster(MAX, humans);
        for client in [&mut host, &mut peer] {
            assert!(matches!(
                handle(client, &good),
                BattleResponse::State { .. }
            ));
            assert_eq!(client.opponents.len(), MAX - humans);
        }
        for _ in 0..32 {
            assert_eq!(step(&mut host, 1), step(&mut peer, 1));
            assert!(host.sync_stamp().is_some());
            assert_eq!(host.sync_stamp(), peer.sync_stamp());
        }
        // One more AI is legal. Changing that same row to a human is not.
        let mut extra = network_roster(MAX + 1, humans);
        assert!(matches!(
            handle(&mut host, &extra),
            BattleResponse::State { .. }
        ));
        let before = host.sync_stamp();
        extra["skirmishSeats"][MAX]["cpu"] = json!(0);
        assert_eq!(
            handle(&mut host, &extra),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(host.sync_stamp(), before);
    }
}

// Test-only transport. Each process owns a full session and steps it locally.
// Only scheduled player input goes to the peer. No world state is copied.
#[cfg(not(target_arch = "wasm32"))]
mod loopback {
    use super::{BattleResponse, BattleSession, handle, network_roster, step};
    use rera21_profiles::seats::ONLINE_INITIAL_SEATS;
    use serde_json::{Value, json};
    use std::io::{ErrorKind, Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    const PORT: &str = "RERA21_TEST_PEER_PORT";
    const TIMEOUT: Duration = Duration::from_secs(15);
    const STEPS: u32 = 256;
    const CHANGE: u32 = 129;

    // Reap the test peer even if the host times out or an assertion fails.
    struct Peer(Child);
    impl Drop for Peer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn start() -> BattleSession {
        let mut body = network_roster(ONLINE_INITIAL_SEATS, 2);
        body["simulationSeed"] = json!(741);
        for (id, x) in [(101, 6), (102, 7)] {
            body["units"].as_array_mut().unwrap().push(json!({
                "id":id,"kind":0,"side":0,"x":x,"y":28,"hp":125
            }));
            body["types"][id.to_string()] = json!("GI");
        }
        let mut s = BattleSession::new();
        assert!(matches!(
            handle(&mut s, &body),
            BattleResponse::State { tick: 0, .. }
        ));
        assert_eq!(s.opponents.len(), ONLINE_INITIAL_SEATS - 2);
        s
    }

    fn scripted_input_at(tick: u32) -> Option<Value> {
        // Canonicalize this fixture's unordered selection before transmission.
        let mut ids = vec![102, 101, 102];
        ids.sort_unstable();
        ids.dedup();
        match tick {
            1 | 73 => Some(json!({"op":"move","ids":ids,"x":if tick==1 {16} else {6},"y":28})),
            65 | CHANGE => Some(json!({"op":"stop","ids":ids})),
            _ => None,
        }
    }

    fn advance(s: &mut BattleSession, tick: u32, command: Option<Value>) -> u64 {
        if let Some(input) = command {
            let reply = handle(s, &input);
            assert!(
                matches!(reply, BattleResponse::State { .. }),
                "{tick}: {input} => {reply:?}"
            );
        }
        assert!(matches!(step(s, 1), BattleResponse::State {tick: now, ..} if now == tick));
        // The normal stamp includes the scenario RNG and player production.
        // Compare the AI ledgers too, before a purchase changes the live roster.
        let mut stamp = rera21_sim::battle::SyncStamp::new(s.sync_stamp().unwrap());
        for ai in &s.opponents {
            stamp.word(u32::from(ai.side()));
            stamp.word(ai.credits());
            stamp.word(u32::from(ai.grid_online()));
        }
        stamp.finish()
    }

    fn run(mut socket: TcpStream, host: bool) {
        socket.set_nonblocking(false).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        let deadline = Instant::now() + TIMEOUT;
        for change in [None, Some(CHANGE)] {
            let mut s = start();
            let mut first = None;
            let initial = s
                .opponents
                .iter()
                .map(|ai| ai.credits())
                .collect::<Vec<_>>();
            for tick in 1..=STEPS {
                assert!(Instant::now() < deadline, "peer timeout at tick {tick}");
                if host {
                    let input = scripted_input_at(tick);
                    let wire = if change == Some(tick) {
                        Some(json!({"op":"build","typeId":"GAPOWR"}))
                    } else {
                        input.clone()
                    };
                    let bytes = serde_json::to_vec(&(tick, wire)).unwrap();
                    let len = u16::try_from(bytes.len()).unwrap();
                    socket.write_all(&len.to_be_bytes()).unwrap();
                    socket.write_all(&bytes).unwrap();
                    let local = advance(&mut s, tick, input);
                    let mut reply = [0; 8];
                    socket.read_exact(&mut reply).unwrap();
                    if local != u64::from_be_bytes(reply) {
                        first.get_or_insert(tick);
                    }
                } else {
                    let mut len = [0; 2];
                    socket.read_exact(&mut len).unwrap();
                    let mut bytes = vec![0; usize::from(u16::from_be_bytes(len))];
                    socket.read_exact(&mut bytes).unwrap();
                    let (frame, input): (u32, Option<Value>) =
                        serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(frame, tick);
                    let stamp = advance(&mut s, tick, input);
                    socket.write_all(&stamp.to_be_bytes()).unwrap();
                }
            }
            assert!(s.opponents.iter().map(|ai| ai.credits()).ne(initial));
            if host {
                assert_eq!(first, change);
                eprintln!(
                    "seats={ONLINE_INITIAL_SEATS} steps={STEPS} changed={change:?} first_mismatch={first:?}"
                );
            }
        }
    }

    #[test]
    #[ignore = "manual two-process TCP check on loopback"]
    fn two_process_lockstep() {
        if let Ok(port) = std::env::var(PORT) {
            let addr = (Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap());
            run(
                TcpStream::connect_timeout(&addr.into(), TIMEOUT).unwrap(),
                false,
            );
            return;
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut peer = Peer(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "battle::skirmish_tests::loopback::two_process_lockstep",
                ])
                .env(PORT, listener.local_addr().unwrap().port().to_string())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + TIMEOUT;
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "peer did not connect");
                    assert!(peer.0.try_wait().unwrap().is_none(), "peer exited early");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("accept failed: {e}"),
            }
        };
        drop(listener);
        run(socket, true);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = peer.0.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            assert!(Instant::now() < deadline, "peer did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn opening_refunds_credit_the_actual_accounts_once_and_validate_seats() {
    for profile in ["ra2", "yuri"] {
        let mut body = dual_cpu_start(independent_seats(), 4000);
        body["profileId"] = json!(profile);
        body["openingRefunds"] = json!([[1, 1300], [0, 350], [4, 77]]);
        let mut session = BattleSession::new();
        for _ in 0..2 {
            let reply = handle(&mut session, &body);
            assert!(matches!(reply, BattleResponse::State { .. }), "{reply:?}");
            assert_eq!(session.battle.as_ref().unwrap().credits(), 4350);
            assert_eq!(session.opponents[0].credits(), 5300);
            assert_eq!(session.opponents[1].credits(), 4077);
        }
        let before = session.sync_stamp();
        for invalid in [
            json!([[4, 0], [4, 8]]),
            json!([[2, 100]]),
            json!([[255, 1]]),
        ] {
            body["openingRefunds"] = invalid;
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::Error { .. }
            ));
            assert_eq!(session.sync_stamp(), before);
        }
    }
}

#[cfg(test)]
mod humans {
    mod presentation;
    use super::*;
    use crate::battle::Request;

    fn room() -> serde_json::Value {
        let mut start = dual_cpu_start(
            json!([
                {"side":0, "team":0, "cpu":0},
                {"side":1, "team":0, "cpu":0},
                {"side":4, "team":0, "cpu":0}
            ]),
            10000,
        );
        start["online"] = json!(true);
        start["shroud"] = json!(true);
        start["playerCountry"] = json!("Americans");
        start["skirmishCountries"] = json!([[0, "Americans"], [1, "Americans"], [4, "Russians"]]);
        start["rules"]["Countries"] = json!([["0", "Americans"], ["1", "Russians"]]);
        start["rules"]["Americans"] = json!([["Side", "GDI"]]);
        start["rules"]["Russians"] = json!([["Side", "Nod"]]);
        start["units"].as_array_mut().unwrap().extend([
            json!({"id":15,"side":1,"kind":0,"x":5,"y":7,"hp":100}),
            json!({"id":25,"side":4,"kind":0,"x":20,"y":10,"hp":100}),
        ]);
        start["types"]["15"] = json!("GI");
        start["types"]["25"] = json!("E2");
        start
    }

    fn open(body: &serde_json::Value, local: u8) -> BattleSession {
        let mut session = BattleSession::new();
        if let BattleResponse::Error { error } = handle(&mut session, body) {
            panic!("opening: {error}");
        }
        assert!(session.set_local_human(local));
        session
    }

    fn command(peers: &mut [BattleSession], side: u8, order: serde_json::Value) {
        for peer in peers.iter_mut() {
            if let BattleResponse::Error { error } =
                peer.dispatch_human(side, serde_json::from_value(order.clone()).unwrap())
            {
                panic!("{side} command {order}: {error}");
            }
            assert_eq!(peer.actor(), peer.local_side());
        }
        assert!(
            peers
                .iter()
                .all(|p| p.sync_stamp() == peers[0].sync_stamp())
        );
    }

    fn advance(peers: &mut [BattleSession], ticks: u32) {
        for tick in 0..ticks {
            for peer in peers.iter_mut() {
                assert!(matches!(step(peer, 1), BattleResponse::State { .. }));
            }
            for peer in &peers[1..] {
                assert_eq!(peers[0].sync_stamp(), peer.sync_stamp(), "tick {tick}");
            }
        }
    }

    #[test]
    fn perspectives_share_a_world_without_sharing_authority_or_fog() {
        let start = room();
        let mut peers = [open(&start, 0), open(&start, 1), open(&start, 4)];
        for peer in &mut peers {
            let own = match peer.local_side() {
                0 => 1,
                1 => 10,
                _ => 20,
            };
            let BattleResponse::State { units, .. } = peer.saved_state() else {
                panic!()
            };
            assert!(units.iter().any(|u| u.id == own && u.player_commands()));
            let distant = if own == 1 { 20 } else { 1 };
            assert!(!units.iter().any(|u| u.id == distant));
            assert!(!peer.set_local_human(3));
            let stamp = peer.sync_stamp();
            for bad in [
                Request::Move {
                    ids: vec![2],
                    x: 10,
                    y: 12,
                },
                Request::Attack {
                    ids: vec![15],
                    target: 2,
                },
                Request::Sell { id: 10 },
                Request::Step {
                    ticks: 1,
                    selected: vec![],
                },
            ] {
                assert!(matches!(
                    peer.dispatch_human(4, bad),
                    BattleResponse::Error { .. }
                ));
            }
            assert_eq!(stamp, peer.sync_stamp());
        }
        command(&mut peers, 4, json!({"op":"move","ids":[25],"x":18,"y":14}));
        command(&mut peers, 0, json!({"op":"move","ids":[3],"x":8,"y":22}));
        command(&mut peers, 1, json!({"op":"attack","ids":[15],"target":2}));
        advance(&mut peers, 100);
        for peer in &peers {
            let world = peer.battle.as_ref().unwrap();
            assert!(
                world
                    .units()
                    .iter()
                    .any(|u| u.id == 25 && (u.x, u.y) != (20, 10) && u.side == 4)
            );
            assert!(
                world
                    .units()
                    .iter()
                    .any(|u| u.id == 3 && (u.x, u.y) != (4, 20) && u.side == 0)
            );
            assert!(world.units().iter().all(|u| u.id != 2 || u.hp < 100));
        }
    }

    #[test]
    fn independent_wallets_countries_fifos_and_remote_victory() {
        let start = room();
        let mut peers = [open(&start, 0), open(&start, 1), open(&start, 4)];
        let player_credits = |peer: &BattleSession| peer.battle.as_ref().unwrap().credits();
        command(&mut peers, 4, json!({"op":"build","typeId":"NAPOWR"}));
        assert_eq!(player_credits(&peers[0]), 10000);
        assert_eq!(player_credits(&peers[1]), 10000);
        assert_eq!(player_credits(&peers[2]), 9400);
        command(&mut peers, 1, json!({"op":"build","typeId":"GAPOWR"}));
        command(&mut peers, 0, json!({"op":"build","typeId":"GAPOWR"}));
        command(&mut peers, 0, json!({"op":"cancelBuild","typeId":"GAPOWR"}));
        command(&mut peers, 4, json!({"op":"build","typeId":"E2"}));
        command(&mut peers, 1, json!({"op":"build","typeId":"E1"}));
        assert_eq!(player_credits(&peers[0]), 10000);
        assert_eq!(player_credits(&peers[1]), 9000);
        assert_eq!(player_credits(&peers[2]), 9300);
        advance(&mut peers, 300);
        command(
            &mut peers,
            4,
            json!({"op":"place","x":22,"y":8,"typeId":"NAPOWR"}),
        );
        for peer in &mut peers {
            let world = peer.battle.as_ref().unwrap();
            for (side, kind) in [(1, "E1"), (4, "E2"), (4, "NAPOWR")] {
                assert!(
                    world.units().iter().any(|u| u.side == side
                        && u.id > 25
                        && peer.unit_meta[&u.id].type_id.as_deref() == Some(kind)),
                    "missing {kind}"
                );
            }
            assert!(peer.resign_human(0));
            assert!(peer.battle.as_ref().unwrap().winner().is_none());
            assert!(peer.resign_human(1));
            let BattleResponse::State { winner, .. } = peer.saved_state() else {
                panic!()
            };
            assert_eq!(winner, Some(u8::from(peer.local_side() != 4)));
        }
        assert_eq!(peers[0].sync_stamp(), peers[2].sync_stamp());
    }

    #[test]
    fn remote_plan_keeps_authority_across_waypoints_and_deserialization() {
        let start = room();
        let mut peers = [open(&start, 0), open(&start, 4)];
        let orders: Vec<_> = [(20, 14), (23, 15)]
            .into_iter()
            .map(|(x, y)| {
                super::super::PlannedOrder::from_request(Request::Move {
                    ids: vec![25],
                    x,
                    y,
                })
                .unwrap()
            })
            .collect();
        let bytes = serde_json::to_vec(&orders).unwrap();
        for peer in &mut peers {
            assert!(!peer.commit_human_plan(0, orders.clone()));
            assert!(peer.commit_human_plan(4, serde_json::from_slice(&bytes).unwrap()));
            assert_eq!(peer.battle.as_ref().unwrap().unit_order_depth(25), 1);
        }
        let mut ids = vec![3, 25, 15];
        peers[1].retain_ground_movers(&mut ids);
        assert_eq!(ids, [25]);
        assert!(peers[1].placement_cell_clear(22, 8, false));
        assert!(peers[1].placement_adjacent(22, 8, 2, 2, 1));
        assert!(!peers[0].placement_cell_clear(22, 8, false));
        assert!(!peers[0].placement_adjacent(22, 8, 2, 2, 1));
        advance(&mut peers, 260);
        let world = peers[0].battle.as_ref().unwrap();
        let actor = world.units().iter().find(|u| u.id == 25).unwrap();
        assert_eq!((actor.x, actor.y), (23, 15));
        assert_eq!(world.unit_order_depth(25), 0);
    }

    #[test]
    fn remote_mobile_base_unlocks_its_own_construction_and_miner_income() {
        let mut start = room();
        start["rules"]["VehicleTypes"]
            .as_array_mut()
            .unwrap()
            .push(json!(["4", "SMCV"]));
        start["rules"]["SMCV"] = json!([
            ["Strength", "1000"],
            ["DeploysInto", "NACNST"],
            ["Sight", "7"],
            ["Speed", "4"],
            ["Owner", "Russians"]
        ]);
        start["rules"]["HARV"] = json!([
            ["Strength", "1000"],
            ["Harvester", "yes"],
            ["Sight", "4"],
            ["Speed", "5"],
            ["Storage", "1"],
            ["Dock", "NAREFN"]
        ]);
        start["units"]
            .as_array_mut()
            .unwrap()
            .retain(|u| u["side"] != 4);
        start["units"].as_array_mut().unwrap().extend([
            json!({"id":20,"side":4,"kind":1,"x":20,"y":7,"hp":1000}),
            json!({"id":22,"side":4,"kind":2,"x":23,"y":4,"hp":1000}),
            json!({"id":26,"side":4,"kind":1,"x":27,"y":6,"hp":1000}),
        ]);
        start["types"]["20"] = json!("SMCV");
        start["types"]["26"] = json!("HARV");
        start["guarding"] = json!([26]);
        let mut peers = [open(&start, 0), open(&start, 4)];
        for peer in &mut peers {
            assert!(peer.set_map_resources(&[[27, 6, 1, 37]], &[]));
        }
        assert!(peers[1].can_deploy_mcv(20));
        assert!(!peers[0].can_deploy_mcv(20));
        command(&mut peers, 4, json!({"op":"deploy","id":20}));
        command(
            &mut peers,
            4,
            json!({"op":"gather","ids":[26],"x":27,"y":6}),
        );
        advance(&mut peers, 350);
        for peer in &peers {
            assert_eq!(peer.unit_meta[&20].type_id.as_deref(), Some("NACNST"));
            let world = peer.battle.as_ref().unwrap();
            assert_eq!(world.human_credits(0), Some(10000));
            assert_eq!(world.human_credits(4), Some(10037));
        }
        command(&mut peers, 4, json!({"op":"build","typeId":"NAPOWR"}));
    }

    #[test]
    fn refinery_drains_conserve_credits_with_human_and_computer_payers() {
        use rera21_sim::battle::{CombatDamage, StatusBind};
        for (attacker, target, human_after, cpu_after) in [(15, 22, 30, 0), (25, 12, 0, 30)] {
            let mut start = room();
            start["skirmishSeats"][2]["cpu"] = json!(1);
            start["startingCredits"] = json!(15);
            let mut peers = [open(&start, 0), open(&start, 1)];
            for peer in &mut peers {
                let world = peer.battle.as_mut().unwrap();
                world.set_combat_damage(CombatDamage {
                    drain_money_amount: 50,
                    drain_money_frame_delay: 1,
                    ..Default::default()
                });
                world.configure_status(
                    target,
                    StatusBind {
                        drainable: true,
                        ..Default::default()
                    },
                );
                world.configure_drain_target(target, true, false);
                assert!(world.drain_attach(attacker, target, 32));
            }
            advance(&mut peers, 3);
            for peer in &peers {
                let world = peer.battle.as_ref().unwrap();
                assert_eq!(world.human_credits(0), Some(15));
                assert_eq!(world.human_credits(1), Some(human_after));
                assert_eq!(peer.opponents[0].credits(), cpu_after);
            }
        }
    }

    #[test]
    fn selling_a_foreign_building_is_audible_only_to_its_owner() {
        let start = room();
        let mut peers = [open(&start, 0), open(&start, 1), open(&start, 4)];
        command(&mut peers, 4, json!({"op":"sell","id":21}));
        for peer in &mut peers {
            let cues: Vec<_> = peer.drain_sale_cues().collect();
            assert_eq!(cues.len(), if peer.local_side() == 4 { 2 } else { 0 });
        }
        advance(&mut peers, 2);
    }

    #[test]
    fn cheers_use_live_infantry_and_per_side_cooldowns() {
        let mut start = room();
        start["rules"]["General"] = json!([["MaximumCheerRate", "101"]]);
        // Keep the guard at (5, 7) out of combat while the initial timer runs.
        for unit in start["units"].as_array_mut().unwrap() {
            if unit["id"] == 2 {
                unit["x"] = json!(28);
                unit["y"] = json!(26);
            }
        }
        let mut peers = [open(&start, 0), open(&start, 1), open(&start, 4)];
        advance(&mut peers, 1);
        for peer in &mut peers {
            assert!(!peer.cheer_human(4));
            assert!(!peer.cheer_human(1));
        }
        advance(&mut peers, 1);
        for peer in &mut peers {
            assert!(peer.cheer_human(4));
            assert_eq!(peer.cheer_age(25), Some(0));
            assert_eq!(peer.cheer_age(15), None);
            assert!(!peer.cheer_human(4));
            assert!(peer.cheer_human(1));
            assert_eq!(peer.cheer_age(15), Some(0));
            assert!(peer.drop_player(4));
            assert_eq!(peer.actor(), peer.local_side());
            assert!(!peer.cheer_human(4));
        }
        advance(&mut peers, 2);
    }

    #[test]
    fn locked_allies_receive_a_departing_players_actual_balance() {
        let mut start = room();
        start["skirmishSeats"][1]["team"] = json!(1);
        start["skirmishSeats"][2]["team"] = json!(1);
        let mut peers = [open(&start, 0), open(&start, 1), open(&start, 4)];
        command(&mut peers, 1, json!({"op":"build","typeId":"GAPOWR"}));
        for peer in &mut peers {
            peer.settlement.set_mp_dialog(true, false);
            assert!(peer.resign_human(1));
            let world = peer.battle.as_ref().unwrap();
            assert_eq!(world.human_credits(0), Some(10000));
            assert_eq!(world.human_credits(1), Some(0));
            assert_eq!(world.human_credits(4), Some(19200));
            assert!(!peer.resign_human(1));
        }
        advance(&mut peers, 2);
    }

    #[test]
    fn twelve_humans_and_148_computers_share_a_full_map() {
        use rera21_profiles::seats::{
            ONLINE_INITIAL_SEATS as HUMANS, SOLO_MAX_SEATS as TOTAL, side_for_row,
        };
        let mut body = network_roster(TOTAL, HUMANS);
        body["width"] = json!(112);
        body["height"] = json!(70);
        body["shroud"] = json!(true);
        body["simulationSeed"] = json!(741);
        for (index, unit) in body["units"].as_array_mut().unwrap().iter_mut().enumerate() {
            unit["x"] = json!(index % 16 * 7 + 2);
            unit["y"] = json!(index / 16 * 7 + 2);
        }
        for (row, seat) in body["skirmishSeats"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            seat["team"] = json!(if row < HUMANS { 1 } else { 2 });
        }
        let last = side_for_row(HUMANS - 1).unwrap();
        let mut peers = [open(&body, 0), open(&body, last)];
        for peer in &mut peers {
            assert_eq!(peer.opponents.len(), TOTAL - HUMANS);
            assert_eq!(peer.humans.len() + 1, HUMANS);
            assert!(!peer.set_local_human(side_for_row(HUMANS).unwrap()));
            assert!(!peer.set_local_human(side_for_row(TOTAL - 1).unwrap()));
        }
        command(&mut peers, last, json!({"op":"build","typeId":"GAPOWR"}));
        advance(&mut peers, 16);
        assert_eq!(peers[0].battle.as_ref().unwrap().credits(), 4000);
        assert_eq!(peers[1].battle.as_ref().unwrap().credits(), 3200);
    }
}
