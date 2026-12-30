use super::*;
use crate::battle::{BattleResponse, BattleSession};
use crate::rules::{Rules, Sections};

#[test]
fn skirmish_start_binds_seat_difficulty_and_staggers_only_first_team_check() {
    let mut session = BattleSession::new();
    let request = serde_json::json!({
        "op": "start", "profileId": "yuri", "width": 24, "height": 18, "blocked": [],
        "skirmishAi": true,
        "skirmishSeats": [
            {"side": 0, "team": 0, "cpu": 0},
            {"side": 4, "team": 0, "cpu": 3},
            {"side": 7, "team": 0, "cpu": 2},
            {"side": 9, "team": 0, "cpu": 1}
        ],
        "units": [
            {"id": 1, "side": 0, "kind": 2, "x": 1,  "y": 1,  "hp": 800},
            {"id": 2, "side": 4, "kind": 2, "x": 16, "y": 1,  "hp": 800},
            {"id": 3, "side": 7, "kind": 2, "x": 1,  "y": 10, "hp": 800},
            {"id": 4, "side": 9, "kind": 2, "x": 16, "y": 10, "hp": 800}
        ],
        "rules": {
            "General": [
                ["TeamDelays","2000,2500,3500"], ["AIHateDelays","15,37,83"],
                ["FillEarliestTeamProbability","95,55,5"],
                ["AITriggerSuccessWeightDelta","20"], ["AITriggerFailureWeightDelta","-50"],
                ["AITriggerTrackRecordCoefficient","1"], ["UseMinDefenseRule","yes"]
            ]
        }
    });
    let state = session.handle(&serde_json::to_vec(&request).unwrap());
    assert!(matches!(state, BattleResponse::State { .. }));
    let b = session.battle.as_mut().unwrap();
    let rules = session.rules.as_ref().unwrap();
    let meta = &session.unit_meta;
    assert_eq!(session.opponents.len(), 3);
    for (op, (side, level, first, interval, hate, fill)) in session.opponents.iter_mut().zip([
        (4, 3, 2175, 2000, 15, 95),
        (7, 2, 2850, 2500, 37, 55),
        (9, 1, 4025, 3500, 83, 5),
    ]) {
        assert_eq!((op.side(), op.level), (side, level));
        assert_eq!(op.kit.fill_earliest_percent(level), fill);
        op.threat.set_next_strategy_tick(hate - 1);
        op.threat.advance(b, side, level, hate - 1, 3, true);
        assert_eq!(op.threat.enemy(), None);
        op.threat.set_next_strategy_tick(hate);
        op.threat.advance(b, side, level, hate, 3, true);
        assert_eq!(op.threat.enemy(), Some(0));

        op.ai_clock = first - 1;
        op.advance_triggers(b, rules, meta);
        assert_eq!(op.triggers.next_tick, first);
        assert!(op.triggers.active.is_none());
        op.bind_rules(rules);
        op.ai_clock = first;
        op.advance_triggers(b, rules, meta);
        assert!(op.triggers.active.is_some());
        assert_eq!(op.triggers.next_tick, first + interval);
        op.triggers.record_outcome(true);
        assert_eq!(op.triggers.weights[0].weight, 90);
        op.bind_rules(rules);
        op.ai_clock = first + interval - 1;
        op.advance_triggers(b, rules, meta);
        assert!(op.triggers.active.is_none());
        op.ai_clock += 1;
        op.advance_triggers(b, rules, meta);
        assert!(op.triggers.active.is_some());
        op.triggers.record_outcome(false);
        assert_eq!(op.triggers.weights[0].weight, 40);
    }
}

#[test]
fn extended_rosters_share_one_opening_window_and_keep_the_authored_interval() {
    use rera21_profiles::seats::{CLASSIC_MAX_SEATS, SOLO_MAX_SEATS, side_for_row};
    let rules = Rules::new(&Sections::from([(
        "General".into(),
        vec![("TeamDelays".into(), "2000,2500,3500".into())],
    )]));
    let window_end = OPENING_SEAT_SPACING * (CLASSIC_MAX_SEATS as u32 - 1);
    for count in 2..=SOLO_MAX_SEATS {
        let mut b = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
        assert!(b.set_skirmish_seats((0..count).rev().map(|row| (
            side_for_row(row).unwrap(),
            0,
            row != 0
        ))));
        let mut prior = 2500;
        for rank in 1..count {
            let side = side_for_row(rank).unwrap();
            let mut eng = TriggerEngine::default();
            eng.bind_loaded(&rules.general);
            eng.arm_opening(&b, side, 2, &rules.general);
            let first = eng.next_tick;
            assert!(first > prior && first <= 2500 + window_end);
            if count <= CLASSIC_MAX_SEATS || rank == 1 {
                assert_eq!(first, 2500 + rank as u32 * OPENING_SEAT_SPACING);
            }
            prior = first;
        }
        if count >= CLASSIC_MAX_SEATS {
            assert_eq!(prior, 2500 + window_end);
        }
        let mut engine = TriggerEngine::default();
        engine.bind_loaded(&rules.general);
        engine.ensure_default_assault("A", "B", 50, 100, 0);
        let last = side_for_row(count - 1).unwrap();
        engine.arm_opening(&b, last, 2, &rules.general);
        assert!(
            engine
                .tick(prior - 1, 2, TriggerObs::default(), true)
                .is_none()
        );
        assert!(engine.tick(prior, 2, TriggerObs::default(), true).is_some());
        engine.arm_opening(&b, last, 2, &rules.general);
        assert_eq!(engine.next_tick, prior + 2500);
    }
}

#[test]
fn sparse_team_parameters_override_only_present_difficulty_rows() {
    let rules = Rules::new(&Sections::from([(
        "General".into(),
        vec![
            ("TeamDelays".into(), "0,,7".into()),
            ("AIHateDelays".into(), "0".into()),
            ("TotalAITeamCap".into(), "4,0".into()),
            ("MinimumAIDefensiveTeams".into(), "2,3,0".into()),
            ("MaximumAIDefensiveTeams".into(), "4,6,0".into()),
            ("UseMinDefenseRule".into(), "no".into()),
        ],
    )]));
    let mut op = super::super::Opponent::new(1000);
    op.bind_rules(&rules);
    assert_eq!(op.kit.hate_delays, [0, 50, 70]);
    assert_eq!(op.triggers.team_delays, [1, 60, 7]);
    assert_eq!(op.triggers.total_cap, [4, 0, 30]);
    assert_eq!(op.triggers.min_defense, [2, 3, 0]);
    assert_eq!(op.triggers.max_defense, [4, 6, 0]);
    assert!(!op.triggers.use_min_defense);
    op.triggers.ensure_default_assault("A", "B", 50, 100, 0);
    assert!(
        op.triggers
            .tick(0, 2, TriggerObs::default(), true)
            .is_none()
    );
    assert_eq!(op.triggers.next_tick, 60, "a zero cap excludes recruitment");
}

#[test]
fn missing_team_delay_preserves_immediate_legacy_recruitment() {
    let mut b = rera21_sim::battle::Battle::new(2, 2, vec![], vec![false; 4]);
    let rules = Rules::new(&Sections::new());
    for (level, interval) in [(3, 45), (2, 60), (1, 90)] {
        let mut op = super::super::Opponent::for_side(1000, 1, level);
        op.bind_rules(&rules);
        op.advance_triggers(&mut b, &rules, &Default::default());
        assert!(op.triggers.active.is_some());
        assert_eq!(op.triggers.next_tick, interval);
        assert_eq!(op.kit.hate_delays, [30, 50, 70]);
        assert_eq!(op.kit.fill_earliest, [10, 20, 40]);
        assert_eq!(op.triggers.total_cap, DEFAULT_TOTAL_CAP);
    }
}

#[test]
fn default_assault_emits_needs_and_releases() {
    let mut eng = TriggerEngine::default();
    eng.ensure_default_assault("E1", "HTNK", 200, 900, 1);
    assert!(eng.has_catalog());
    let obs = TriggerObs {
        country_side: 1,
        ..TriggerObs::default()
    };
    let pick = eng.tick(0, 2, obs, true);
    assert!(pick.is_some());
    let mut needs = 0u32;
    eng.emit_needs(&mut |_| needs += 1);
    assert_eq!(needs, 2);
    for id in ["HTNK", "E1", "htnk", "E1", "E1"] {
        eng.note_mobile_exit(id, false);
    }
    assert!(eng.team_ready_to_attack(5));
    eng.emit_needs(&mut |_| panic!("completed request still has unfilled slots"));
    eng.record_outcome(true);
    assert!(eng.active.is_none());
    assert!(eng.tick(eng.next_tick, 2, obs, true).is_some());
    let mut fresh = 0;
    eng.emit_needs(&mut |need| fresh += need.count);
    assert_eq!(fresh, 5, "the next request still has the original roster");
}

#[test]
fn large_recruitment_counts_stay_compact_and_debit_once() {
    let mut engine = TriggerEngine::default();
    let member = ForceMember {
        count: 70_000,
        cost: 100,
        ..ForceMember::default()
    }
    .with_type("E1");
    engine.push_authored(TriggerDef {
        condition: ConditionKind::None,
        weight_min: 10,
        weight_max: 100,
        force: vec![member],
        ..TriggerDef::default()
    });
    assert!(engine.tick(0, 2, TriggerObs::default(), true).is_some());
    assert_eq!(engine.active_desired(), Some(70_000));
    engine.note_mobile_exit("E1", false);
    let mut remaining = Vec::new();
    engine.emit_needs(&mut |need| remaining.push(need.count));
    assert_eq!(remaining, [69_999]);
}

#[test]
fn recruitment_matches_exact_types_and_consumes_duplicate_rows_once() {
    let mut eng = TriggerEngine::default();
    let infantry = ForceMember {
        count: 1,
        cost: 200,
        ..ForceMember::default()
    };
    eng.push_authored(TriggerDef {
        condition: ConditionKind::None,
        weight_min: 10,
        weight_max: 100,
        force: vec![
            infantry.clone(),
            infantry.clone().with_type("B"),
            infantry.with_type("E1"),
        ],
        ..TriggerDef::default()
    });
    assert!(eng.tick(0, 2, TriggerObs::default(), true).is_some());
    eng.note_mobile_exit("B", true);
    eng.note_mobile_exit("unrelated", false);
    assert_eq!(eng.active_produced(), 0);
    eng.note_mobile_exit("b", false);
    eng.note_mobile_exit("B", false);
    eng.note_mobile_exit("e1", false);
    assert_eq!(eng.active_produced(), 2);
    assert!(!eng.team_ready_to_attack(10));
    let mut remaining = Vec::new();
    eng.emit_needs(&mut |need| remaining.push((need.index, need.count)));
    assert_eq!(remaining, [(2, 1)]);
    eng.note_mobile_exit("E1", false);
    assert!(eng.team_ready_to_attack(3));
}

#[test]
fn condition_enemy_cash_gates_selection() {
    let mut eng = TriggerEngine::default();
    let member = ForceMember {
        class: 0,
        count: 1,
        cost: 100,
        ..ForceMember::default()
    }
    .with_type("E1");
    eng.push_authored(TriggerDef {
        condition: ConditionKind::EnemyCashExceeds,
        cmp: Some((Comparator::Greater, 500)),
        weight_min: 10,
        weight_max: 100,
        force: vec![member],
        ..TriggerDef::default()
    });
    let poor = TriggerObs {
        enemy_credits: 100,
        country_side: 0,
        ..TriggerObs::default()
    };
    assert!(eng.tick(0, 2, poor, true).is_none());
    eng.next_tick = 0;
    let rich = TriggerObs {
        enemy_credits: 900,
        country_side: 0,
        ..TriggerObs::default()
    };
    assert!(eng.tick(0, 2, rich, true).is_some());
}

#[test]
fn defense_full_blocks_defense_triggers() {
    let mut eng = TriggerEngine {
        use_min_defense: true,
        ..TriggerEngine::default()
    };
    let member = ForceMember {
        class: 0,
        count: 1,
        cost: 100,
        ..ForceMember::default()
    }
    .with_type("E1");
    eng.push_authored(TriggerDef {
        condition: ConditionKind::None,
        weight_min: 10,
        weight_max: 100,
        base_defense: true,
        force: vec![member],
        ..TriggerDef::default()
    });
    eng.defense_teams = 10;
    let obs = TriggerObs {
        team_defense: 10,
        country_side: 0,
        ..TriggerObs::default()
    };
    // Defense-full blocks further IsBaseDefense picks.
    assert!(eng.tick(0, 2, obs, false).is_none());
}
