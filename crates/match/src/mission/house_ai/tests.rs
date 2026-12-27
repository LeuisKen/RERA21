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

/// 32 zero bytes as hex (comparator Less/0 against operand 0).
fn cond_hex_ge_one() -> String {
    // operand = 1, comparator = GreaterOrEqual (3)
    let mut bytes = [0u8; 32];
    bytes[0] = 1;
    bytes[4] = 3;
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn trigger_csv(team: &str, owner: &str, cond: i32, object: &str) -> String {
    let hex = cond_hex_ge_one();
    format!("name,{team},{owner},0,{cond},{object},{hex},50,0,100,0,0,0,0,<none>,1,1,1")
}

fn fresh_ai(map: &Sections) -> (HouseAi, HashMap<String, u32>, Vec<String>) {
    let mut type_index = HashMap::new();
    let mut type_names = Vec::new();
    let ai = HouseAi::new(map, None, &mut type_index, &mut type_names);
    (ai, type_index, type_names)
}

#[test]
fn authored_decimal_weights_and_invalid_rows_are_atomic() {
    let csv = trigger_csv("team", "north", 1, "Scout");
    let row = csv.replace(",50,0,100,", ",49.999999,10.000000,7.5e1,");
    let (ai, types, _) = fresh_ai(&sections(&[("AITriggerTypes", &[("one", &row)])]));
    let t = &ai.triggers[0];
    assert_eq!(t.record.weight, 49.0);
    assert_eq!((t.weight_min, t.weight_max), (10, 75));
    assert!(types.contains_key("SCOUT"));
    assert_eq!(parse_weight("-1.9"), Some(u32::MAX));
    for field in ["49.999999", "10.000000", "7.5e1"] {
        for invalid in ["", "?", "NaN", "inf", "1e999", "2%"] {
            let bad = row.replace(field, invalid);
            let (ai, types, _) = fresh_ai(&sections(&[("AITriggerTypes", &[("bad", &bad)])]));
            assert!(ai.triggers.is_empty());
            assert!(types.is_empty());
        }
    }
}

#[test]
fn map_replaces_in_place_before_applying_campaign_switches() {
    let fixed = trigger_csv("old", "north", -1, "<none>");
    let local = trigger_csv("new", "north", -1, "<none>");
    let rules = sections(&[("AITriggerTypes", &[("A", &fixed), ("B", &fixed)])]);
    let map = sections(&[
        ("Basic", &[("IgnoreGlobalAITriggers", "yes")]),
        (
            "AITriggerTypes",
            &[("a", &local), ("C", &local), ("D", &local)],
        ),
        ("AITriggerTypesEnable", &[("b", "yes"), ("c", "no")]),
    ]);
    let ai = HouseAi::new(&map, Some(&rules), &mut HashMap::new(), &mut Vec::new());
    assert_eq!(ai.triggers.len(), 4);
    assert_eq!(ai.triggers[0].primary_team, "NEW");
    assert!(
        ai.triggers[0].enabled,
        "replacement inherits the enabled bit"
    );
    assert!(
        !ai.triggers[1].enabled,
        "an ignored global cannot be enabled"
    );
    assert!(!ai.triggers[2].enabled);
    assert!(
        !ai.triggers[3].enabled,
        "a new map row needs an explicit switch"
    );
    let map = sections(&[("AITriggerTypesEnable", &[("a", "no")])]);
    let ai = HouseAi::new(&map, Some(&rules), &mut HashMap::new(), &mut Vec::new());
    assert!(!ai.triggers[0].enabled);
    assert!(ai.triggers[1].enabled);
}

#[test]
fn campaign_timer_uses_map_delay_house_order_and_independent_switches() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    let row =
        format!("pick,team,country,0,-1,<none>,{hex},50.000000,1.0,100.0,1,0,2,0,<none>,0,1,0");
    let rules = sections(&[
        (
            "General",
            &[("TeamDelays", "20,30,40"), ("UseMinDefenseRule", "no")],
        ),
        ("Sides", &[("East", "other"), ("West", "country")]),
        ("country", &[("Side", "West")]),
    ]);
    let map = sections(&[
        ("General", &[("TeamDelays", "3,5,7")]),
        ("Houses", &[("0", "Player"), ("1", "North")]),
        (
            "Player",
            &[("PlayerControl", "yes"), ("Country", "country")],
        ),
        (
            "North",
            &[("Country", "country"), ("RatioAITriggerTeam", "0")],
        ),
        ("TeamTypes", &[("0", "team")]),
        ("team", &[("House", "north")]),
        ("AITriggerTypes", &[("T", &row)]),
        ("AITriggerTypesEnable", &[("t", "yes")]),
    ]);
    let mut ai = HouseAi::new(&map, Some(&rules), &mut HashMap::new(), &mut Vec::new());
    assert_eq!(ai.team_delays[AiDifficulty::Easy.ai_row()], 3);
    assert_eq!(ai.team_delays[AiDifficulty::Hard.ai_row()], 7);
    let houses = ["NORTH".into(), "PLAYER".into()];
    let slots = [0, 1];
    ai.set_ai_triggers("North", true);
    ai.set_ai_triggers("Player", true);
    assert!(ai.pick(&mut battle, 179, &houses, &slots).is_empty());
    assert!(!ai.next_tick.contains_key("PLAYER"));
    assert!(!ai.next_tick.contains_key("NORTH"));
    assert!(
        ai.pick(&mut battle, 180, &houses, &slots).is_empty(),
        "map ratio is zero"
    );
    ai.set_ai_ratio("North", 100);
    assert!(ai.pick(&mut battle, 184, &houses, &slots).is_empty());
    assert_eq!(ai.pick(&mut battle, 185, &houses, &slots)[0].house, "NORTH");
    ai.set_ai_triggers("North", false);
    assert!(ai.pick(&mut battle, 190, &houses, &slots).is_empty());
    ai.set_ai_triggers("North", true);
    assert!(ai.pick(&mut battle, 191, &houses, &slots).is_empty());
    assert_eq!(ai.pick(&mut battle, 195, &houses, &slots).len(), 1);
    ai.set_difficulty(AiDifficulty::Hard);
    assert!(
        ai.pick(&mut battle, 200, &houses, &slots).is_empty(),
        "normal only"
    );
}

#[test]
fn profile_controls_mixed_team_defense_admission() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    for (primary, secondary, expected_all, expected_any) in [
        ("patrol", "raid", 0, 2),
        ("raid", "patrol", 0, 2),
        ("patrol", "guard", 2, 2),
        ("patrol", "<none>", 1, 1),
        ("raid", "<none>", 0, 0),
    ] {
        let csv =
            format!("pair,{primary},north,0,-1,<none>,{hex},10,1,20,0,0,0,0,{secondary},1,1,1");
        let map = sections(&[
            (
                "TeamTypes",
                &[("0", "patrol"), ("1", "raid"), ("2", "guard")],
            ),
            ("patrol", &[("IsBaseDefense", "yes")]),
            ("raid", &[("IsBaseDefense", "no")]),
            ("guard", &[("IsBaseDefense", "yes")]),
            ("AITriggerTypes", &[("pair", &csv)]),
            ("AITriggerTypesEnable", &[("pair", "yes")]),
        ]);
        for (require_both, expected) in [(true, expected_all), (false, expected_any)] {
            let (mut ai, _, _) = fresh_ai(&map);
            ai.set_require_both_defense_teams(require_both);
            ai.set_ai_triggers("North", true);
            assert_eq!(
                ai.pick(&mut battle, 0, &["NORTH".into()], &[0]).len(),
                expected
            );
        }
    }
}

#[test]
fn fractional_feedback_accumulates_before_integer_draw_and_clamps() {
    let row = trigger_csv("team", "north", -1, "<none>").replace(",50,0,100,", ",50.0,48.0,52.0,");
    let (mut ai, _, _) = fresh_ai(&sections(&[
        ("AITriggerTypes", &[("T", &row)]),
        (
            "General",
            &[
                ("AITriggerSuccessWeightDelta", "0.25"),
                ("AITriggerFailureWeightDelta", "-0.50"),
                ("AITriggerTrackRecordCoefficient", "0.5"),
            ],
        ),
    ]));
    ai.record_team_outcome("team", true);
    assert_eq!(ai.triggers[0].record.weight, 50.25);
    ai.record_team_outcome("team", true);
    assert_eq!(ai.triggers[0].record.weight, 51.0);
    ai.record_team_outcome("team", true);
    assert_eq!(ai.triggers[0].record.weight, 52.0);
    for _ in 0..12 {
        ai.record_team_outcome("team", false);
    }
    assert_eq!(ai.triggers[0].record.weight, 48.0);
}

#[test]
fn missing_country_uses_type_zero_for_side_and_team_eligibility() {
    let rules = sections(&[
        ("Countries", &[("0", "First"), ("1", "Civil")]),
        ("Sides", &[("East", "Civil"), ("West", "First")]),
        ("First", &[("Side", "West")]),
        ("Civil", &[("Side", "East"), ("MultiplayPassive", "yes")]),
    ]);
    let map = sections(&[
        ("General", &[("TeamDelays", "7,7,7")]),
        (
            "Houses",
            &[
                ("0", "Civil"),
                ("1", "Other"),
                ("2", "Blank"),
                ("3", "Unknown"),
            ],
        ),
        ("Other", &[("Country", "Civil")]),
        ("Blank", &[("Country", " ")]),
        ("Unknown", &[("Country", "Unregistered")]),
    ]);
    let mut ai = HouseAi::new(&map, Some(&rules), &mut HashMap::new(), &mut Vec::new());
    for name in ["CIVIL", "BLANK", "UNKNOWN"] {
        assert_eq!(ai.houses[name].country, "FIRST");
        assert_eq!(ai.houses[name].side, Some(1));
        assert!(!ai.houses[name].passive);
    }
    assert!(ai.houses["OTHER"].passive);
    assert_eq!(ai.houses["OTHER"].side, Some(0));
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let mut expected = Battle::new(1, 1, vec![], vec![false]);
    ai.visit_team_clock(&mut battle, 7, "CIVIL");
    ai.visit_team_clock(&mut battle, 7 + HOUSE_PHASE_TICKS, "OTHER");
    expected.next_ai_choice(1..=100);
    assert_eq!(battle.save_stamp(), expected.save_stamp());
}

#[test]
fn team_clock_uses_one_shared_ratio_test_even_when_disabled() {
    let map = sections(&[
        ("Houses", &[("0", "Player"), ("1", "North")]),
        ("Basic", &[("Player", "Player")]),
        ("General", &[("TeamDelays", "7,7,7")]),
    ]);
    let (mut ai, _, _) = fresh_ai(&map);
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let mut expected = Battle::new(1, 1, vec![], vec![false]);
    let names: [String; 2] = ["PLAYER".into(), "NORTH".into()];
    let due = HOUSE_PHASE_TICKS + 7;
    for frame in [7, due - 1, due, due + 1, due + 7] {
        ai.visit_team_clock(&mut battle, frame, &names[0]);
        ai.visit_team_clock(&mut battle, frame, &names[1]);
        if frame == due || frame == due + 7 {
            expected.next_ai_choice(1..=100);
        }
        assert!(ai.pick(&mut battle, frame, &names, &[0, 1]).is_empty());
        assert_eq!(battle.save_stamp(), expected.save_stamp());
    }
}

#[test]
fn priority_band_uses_integer_draw_weights_and_requires_positive_total() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let csv = trigger_csv("team", "north", -1, "<none>");
    let priority = csv.replace(",50,0,100,", ",5000.50,1.0,6000.0,");
    let regular = csv.replace(",50,0,100,", ",5001.0,1.0,6000.0,");
    let zero = csv.replace(",50,0,100,", ",0.5,0.0,0.0,");
    let (mut ai, _, _) = fresh_ai(&sections(&[(
        "AITriggerTypes",
        &[
            ("low", &csv),
            ("priority", &priority),
            ("regular", &regular),
            ("zero", &zero),
        ],
    )]));
    ai.eligible.extend([0, 1, 2]);
    for _ in 0..16 {
        assert_eq!(ai.select_weighted(&mut battle), Some(1));
    }
    ai.eligible.clear();
    ai.eligible.push(3);
    let seed = battle.save_stamp();
    assert_eq!(ai.select_weighted(&mut battle), None);
    assert_eq!(battle.save_stamp(), seed);
}

#[test]
fn large_house_and_team_catalogs_keep_updates_to_late_rows() {
    let (mut ai, _, _) = fresh_ai(&Sections::new());
    for i in 1..=160 {
        let name = format!("HOUSE{i}");
        ai.set_preferred_target(&name, i);
        ai.make_ally(&name, "BASE");
    }
    ai.set_preferred_target("HOUSE160", 42);
    assert_eq!(ai.preferred_target("HOUSE160"), 42);
    assert!(ai.allied("BASE", "HOUSE160"));
    for i in 0..600 {
        ai.add_team_reserved(&format!("TEAM{i}"), 1);
    }
    assert_eq!(ai.reserved("TEAM599", 1), 1);
}

#[test]
fn parses_enable_and_picks_when_house_owns() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    let csv = format!("n,atkTeam,SOVIETS,0,1,E1,{hex},50,0,100,0,0,0,0,<none>,1,1,1");
    let map = sections(&[
        ("TeamTypes", &[("0", "atkTeam")]),
        (
            "atkTeam",
            &[
                ("House", "Soviets"),
                ("TaskForce", "tf"),
                ("Max", "3"),
                ("IsBaseDefense", "no"),
            ],
        ),
        ("AITriggerTypes", &[("trig1", csv.as_str())]),
        ("AITriggerTypesEnable", &[("trig1", "yes")]),
    ]);
    let (mut ai, type_index, _) = fresh_ai(&map);
    ai.set_difficulty(AiDifficulty::Medium);
    ai.set_use_min_defense(false);
    ai.set_ai_triggers("Soviets", true);
    let e1 = *type_index.get("E1").expect("E1 interned from trigger");
    ai.note_type_count(0, e1, 2);
    ai.observe_house(
        "Soviets",
        HouseObs {
            credits: 1000,
            power_surplus: 200,
            team_total: 0,
            team_defense: 0,
            country_side: 1,
            ..HouseObs::default()
        },
    );
    // Enemy present so non-defense triggers are eligible.
    ai.observe_house("GREECE", HouseObs::default());
    let houses = vec!["SOVIETS".into(), "GREECE".into()];
    let slots = vec![0usize, 1];
    let picks = ai.pick(&mut battle, 0, &houses, &slots);
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].team_id, "ATKTEAM");
    assert_eq!(picks[0].house, "SOVIETS");
    let _ = trigger_csv;
}

#[test]
fn make_ally_clears_anger_and_blocks_enemy_resolution() {
    let (mut ai, _, _) = fresh_ai(&sections(&[]));
    ai.make_enemy("Soviets", "Greece");
    assert_eq!(ai.anger_of("Soviets"), Some("GREECE"));
    ai.make_ally("Soviets", "Greece");
    assert!(ai.anger_of("Soviets").is_none());
    assert!(ai.allied("Soviets", "Greece"));
    let houses = ["SOVIETS".into(), "GREECE".into()];
    assert!(ai.resolve_enemy("SOVIETS", &houses).is_none());
}

#[test]
fn weight_priority_beats_lower_weights() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    let low = format!("n,lowTeam,SOVIETS,0,-1,<none>,{hex},10,0,100,0,0,0,0,<none>,1,1,1");
    let high = format!("n,hiTeam,SOVIETS,0,-1,<none>,{hex},5000,0,5000,0,0,0,0,<none>,1,1,1");
    let map = sections(&[
        ("TeamTypes", &[("0", "lowTeam"), ("1", "hiTeam")]),
        ("lowTeam", &[("House", "Soviets"), ("Max", "-1")]),
        ("hiTeam", &[("House", "Soviets"), ("Max", "-1")]),
        (
            "AITriggerTypes",
            &[("a", low.as_str()), ("b", high.as_str())],
        ),
        ("AITriggerTypesEnable", &[("a", "yes"), ("b", "yes")]),
    ]);
    let (mut ai, _, _) = fresh_ai(&map);
    ai.set_use_min_defense(false);
    ai.set_ai_triggers("Soviets", true);
    ai.observe_house("GREECE", HouseObs::default());
    ai.observe_house("SOVIETS", HouseObs::default());
    let houses = vec!["SOVIETS".into(), "GREECE".into()];
    let slots = vec![0usize, 1];
    let picks = ai.pick(&mut battle, 0, &houses, &slots);
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].team_id, "HITEAM");
}

#[test]
fn team_max_uses_reserved_not_house_total() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    let csv = format!("n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1");
    let map = sections(&[
        ("TeamTypes", &[("0", "atkTeam")]),
        (
            "atkTeam",
            &[("House", "Soviets"), ("Max", "1"), ("IsBaseDefense", "no")],
        ),
        ("AITriggerTypes", &[("trig1", csv.as_str())]),
        ("AITriggerTypesEnable", &[("trig1", "yes")]),
    ]);
    let (mut ai, _, _) = fresh_ai(&map);
    ai.set_use_min_defense(false);
    ai.set_ai_triggers("Soviets", true);
    ai.observe_house("GREECE", HouseObs::default());
    ai.observe_house(
        "SOVIETS",
        HouseObs {
            team_total: 0,
            ..HouseObs::default()
        },
    );
    let houses = vec!["SOVIETS".into(), "GREECE".into()];
    let slots = vec![0usize, 1];
    assert_eq!(ai.pick(&mut battle, 0, &houses, &slots).len(), 1);
    ai.next_tick.insert("SOVIETS".into(), 0);
    ai.clear_team_reserved();
    ai.add_team_reserved("ATKTEAM", 0);
    assert!(
        ai.pick(&mut battle, 1, &houses, &slots).is_empty(),
        "Max=1 blocks when this TeamType is already reserved"
    );
}

#[test]
fn success_and_failure_adjust_weights_with_attempts() {
    let hex = cond_hex_ge_one();
    let csv = format!("n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1");
    let map = sections(&[
        ("TeamTypes", &[("0", "atkTeam")]),
        ("atkTeam", &[("House", "Soviets")]),
        ("AITriggerTypes", &[("trig1", csv.as_str())]),
        ("AITriggerTypesEnable", &[("trig1", "yes")]),
    ]);
    let (mut ai, _, _) = fresh_ai(&map);
    ai.record_team_outcome("atkTeam", true);
    let w = ai.triggers[ai.by_id["TRIG1"]].record;
    assert_eq!(w.attempts, 1);
    assert_eq!(w.successes, 1);
    assert!(w.weight > 50.0, "success should raise weight from 50");
    ai.record_team_outcome("atkTeam", false);
    let w2 = ai.triggers[ai.by_id["TRIG1"]].record;
    assert_eq!(w2.attempts, 2);
    assert_eq!(w2.successes, 1);
    assert!(w2.weight < w.weight, "failure should lower weight");
}

#[test]
fn forced_defense_full_blocks_defense_after_cap_eviction() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    let def = format!("n,defTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,1,0,<none>,1,1,1");
    let atk = format!("n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1");
    let map = sections(&[
        ("TeamTypes", &[("0", "defTeam"), ("1", "atkTeam")]),
        (
            "defTeam",
            &[
                ("House", "Soviets"),
                ("Max", "-1"),
                ("IsBaseDefense", "yes"),
            ],
        ),
        (
            "atkTeam",
            &[("House", "Soviets"), ("Max", "-1"), ("IsBaseDefense", "no")],
        ),
        (
            "AITriggerTypes",
            &[("d", def.as_str()), ("a", atk.as_str())],
        ),
        ("AITriggerTypesEnable", &[("d", "yes"), ("a", "yes")]),
    ]);
    let (mut ai, _, _) = fresh_ai(&map);
    ai.set_use_min_defense(false);
    ai.set_ai_triggers("Soviets", true);
    ai.force_defense_full("Soviets");
    ai.observe_house("GREECE", HouseObs::default());
    ai.observe_house(
        "SOVIETS",
        HouseObs {
            team_total: 0,
            team_defense: 0,
            ..HouseObs::default()
        },
    );
    let houses = vec!["SOVIETS".into(), "GREECE".into()];
    let slots = vec![0usize, 1];
    let picks = ai.pick(&mut battle, 0, &houses, &slots);
    assert_eq!(picks.len(), 1, "freed slot should admit a non-defense team");
    assert_eq!(picks[0].team_id, "ATKTEAM");
}

#[test]
fn switches_off_until_ai_triggers_begin() {
    let mut battle = Battle::new(1, 1, vec![], vec![false]);
    let hex = cond_hex_ge_one();
    let csv = format!("n,atkTeam,SOVIETS,0,-1,<none>,{hex},50,0,100,0,0,0,0,<none>,1,1,1");
    let map = sections(&[
        ("TeamTypes", &[("0", "atkTeam")]),
        ("atkTeam", &[("House", "Soviets")]),
        ("AITriggerTypes", &[("trig1", csv.as_str())]),
        ("AITriggerTypesEnable", &[("trig1", "yes")]),
    ]);
    let (mut ai, _, _) = fresh_ai(&map);
    ai.set_use_min_defense(false);
    ai.observe_house("GREECE", HouseObs::default());
    ai.observe_house("SOVIETS", HouseObs::default());
    let houses = vec!["SOVIETS".into(), "GREECE".into()];
    let slots = vec![0usize, 1];
    assert!(ai.pick(&mut battle, 0, &houses, &slots).is_empty());
    ai.set_ai_triggers("Soviets", true);
    assert_eq!(ai.pick(&mut battle, 0, &houses, &slots).len(), 1);
    ai.set_ai_triggers("Soviets", false);
    // next_tick still in future from prior pick — force due.
    ai.next_tick.insert("SOVIETS".into(), 0);
    assert!(ai.pick(&mut battle, 10_000, &houses, &slots).is_empty());
}

#[test]
fn a_blocked_secondary_excludes_the_whole_pick_and_obeys_scenario_overrides() {
    let row =
        trigger_csv("escort", "North", -1, "<none>").replace(",<none>,1,1,1", ",strike,1,1,1");
    let rules = sections(&[("vehicle", &[("MovementZone", "Destroyer"), ("Naval", "no")])]);
    for (naval, seats, target, expected) in [
        ("no", "0", None, 0),
        ("yes", "0", None, 2),
        ("yes", "4", None, 0),
        ("no", "0", Some((2, 0)), 2),
    ] {
        let map = sections(&[
            ("TeamTypes", &[("0", "escort"), ("1", "strike")]),
            (
                "escort",
                &[
                    ("House", "North"),
                    ("IsBaseDefense", "yes"),
                    ("TaskForce", "tf"),
                ],
            ),
            ("strike", &[("House", "North"), ("TaskForce", "tf")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "2,vehicle")]),
            ("vehicle", &[("Naval", naval), ("Passengers", seats)]),
            ("AITriggerTypes", &[("T", &row)]),
            ("AITriggerTypesEnable", &[("T", "yes")]),
        ]);
        let mut rec = super::super::Recruiter::with_rules(&map, Some(&rules));
        let ai = rec.ai_mut();
        let mut battle = Battle::new(4, 1, vec![], vec![false; 4]);
        ai.set_use_min_defense(false);
        ai.set_ai_triggers("North", true);
        ai.observe_house(
            "NORTH",
            HouseObs {
                base: Some((1, 0)),
                rival: Some(2),
                ..Default::default()
            },
        );
        ai.observe_house(
            "DECOY",
            HouseObs {
                base: Some((3, 0)),
                ..Default::default()
            },
        );
        ai.observe_house(
            "SOUTH",
            HouseObs {
                base: target,
                ..Default::default()
            },
        );
        let houses = ["NORTH".into(), "DECOY".into(), "SOUTH".into()];
        assert_eq!(
            ai.pick(&mut battle, 0, &houses, &[0, 1, 2]).len(),
            expected,
            "{naval} {seats} {target:?}"
        );
    }
}

#[test]
fn trigger_owner_and_both_team_limits_follow_the_requesting_house() {
    for (owner, blocked, expected) in [
        ("<all>", None, 2usize),
        ("North", None, 1),
        ("Elsewhere", None, 0),
        ("<all>", Some("PATROL"), 1),
        ("<all>", Some("ESCORT"), 1),
    ] {
        let row =
            trigger_csv("patrol", owner, -1, "<none>").replace(",<none>,1,1,1", ",escort,1,1,1");
        let map = sections(&[
            ("TeamTypes", &[("0", "patrol"), ("1", "escort")]),
            (
                "patrol",
                &[("House", "Foreign"), ("Max", "1"), ("IsBaseDefense", "yes")],
            ),
            (
                "escort",
                &[
                    ("House", "Elsewhere"),
                    ("Max", "1"),
                    ("IsBaseDefense", "yes"),
                ],
            ),
            ("AITriggerTypes", &[("shared", &row)]),
            ("AITriggerTypesEnable", &[("shared", "yes")]),
        ]);
        let (mut ai, _, _) = fresh_ai(&map);
        let mut battle = Battle::new(1, 1, vec![], vec![false]);
        for h in ["North", "South"] {
            ai.set_ai_triggers(h, true);
        }
        if let Some(team) = blocked {
            ai.add_team_reserved(team, 9);
        }
        let picks = ai.pick(&mut battle, 0, &["NORTH".into(), "SOUTH".into()], &[5, 9]);
        assert_eq!(picks.len(), expected * 2);
        for (idx, [patrol, escort]) in picks.as_chunks::<2>().0.iter().enumerate() {
            assert_eq!(patrol.owner, [5, 9][idx]);
            assert_eq!(patrol.owner, escort.owner);
            assert_eq!(patrol.team_id, "PATROL");
            assert_eq!(escort.team_id, "ESCORT");
        }
    }
}
