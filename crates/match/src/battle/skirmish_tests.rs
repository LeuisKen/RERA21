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
