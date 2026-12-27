use super::*;

#[test]
fn large_base_sales_cover_all_plan_entries() {
    let mut cands: Vec<_> = (1..=96)
        .map(|id| SellCandidate {
            id,
            refund: 1,
            plan_order: id as usize,
        })
        .collect();
    let mut ids = vec![0; 96];
    assert_eq!(
        pick_recovery_sales(&mut cands, 0, 96, &mut ids, |_, _| true),
        (96, 96)
    );
    assert_eq!((ids[0], ids[95]), (96, 1));
    assert_eq!(pick_liquidation_sales(&cands, &mut ids), 96);
    assert_eq!((ids[0], ids[95]), (1, 96));
}

#[test]
fn production_mode_starved_clears_above_cutoff() {
    let next = next_production_mode(ProductionMode::Starved, false, 1001, 1000, true, false);
    assert_eq!(next, ProductionMode::BuildFirst);
    let stay = next_production_mode(ProductionMode::Starved, true, 500, 1000, true, true);
    assert_eq!(stay, ProductionMode::Starved);
}

#[test]
fn production_mode_build_exit_goes_units() {
    let next = next_production_mode(ProductionMode::BuildFirst, true, 100, 1000, false, false);
    assert_eq!(next, ProductionMode::UnitsFirst);
}

#[test]
fn emergency_under_attack_window() {
    let mode = next_emergency_mode(EmergencyMode::Calm, 500, 100, 50);
    assert_eq!(mode, EmergencyMode::UnderAttack);
    let cleared = next_emergency_mode(EmergencyMode::UnderAttack, 500, 1000, 50);
    assert_eq!(cleared, EmergencyMode::Calm);
}

#[test]
fn emergency_broke_when_poor() {
    assert_eq!(
        next_emergency_mode(EmergencyMode::Calm, 10, 1000, 0),
        EmergencyMode::Broke
    );
}

#[test]
fn can_make_money_with_pair() {
    assert!(can_make_money(EconomyResources {
        credits: 0,
        has_base: true,
        has_destination: true,
        has_gatherer: true,
        has_war_factory: false,
        refinery_cost: Some(2000),
        war_factory_cost: Some(2000),
        miner_cost: Some(1400),
    }));
    assert!(!can_make_money(EconomyResources {
        credits: 100,
        has_base: true,
        has_destination: false,
        has_gatherer: false,
        has_war_factory: false,
        refinery_cost: Some(2000),
        war_factory_cost: Some(2000),
        miner_cost: Some(1400),
    }));
}

#[test]
fn recovery_rebuild_skips_when_economy_lists_missing() {
    assert_eq!(
        recovery_rebuild_target::<u32>(None, None, None, false, false),
        None,
        "missing economy lists must not invent a sell need"
    );
    assert_eq!(
        recovery_rebuild_target(Some(2000), Some(1400), Some(2000), true, true),
        Some(1400),
        "miner rebuild when war factory + destination present"
    );
    assert_eq!(
        recovery_rebuild_target(Some(2000), Some(1400), Some(2000), false, false),
        Some(2000),
        "refinery rebuild when war factory absent"
    );
    assert_eq!(
        recovery_rebuild_target(None, None, Some(2000), true, false),
        None
    );
    assert_eq!(
        recovery_rebuild_target(None, None, Some(2000), false, false),
        Some(2000),
        "war factory is the last rebuild fallback"
    );
}

#[test]
fn opening_grant_chops_percent() {
    assert_eq!(opening_grant(10, 10_000), 1_000);
    assert_eq!(opening_grant(0, 10_000), 0);
}

#[test]
fn house_strategy_notes_and_liquidates() {
    let mut h = HouseStrategy::new();
    h.note_building_attack(40, 4);
    assert_eq!(h.last_attacker_side, 4);
    // Under attack with a factory: keep producing (do not skip).
    assert!(!h.advance_emergency(500, 50, true));
    assert_eq!(h.emergency, EmergencyMode::UnderAttack);
    // Under attack without factory still stays under-attack (not liquidating).
    assert!(!h.advance_emergency(500, 50, false));
    // Calm + no factory + never attacked → keep expanding (MCV deploy path).
    h.emergency = EmergencyMode::Calm;
    h.last_building_attack = 0;
    assert!(!h.advance_emergency(500, 2000, false));
    // Broke + no factory → liquidate.
    assert!(h.advance_emergency(10, 2000, false));
    assert!(h.emergency.liquidating());
}

#[test]
fn ai_rule_kit_difficulty_gates() {
    let kit = AiRuleKit::default();
    assert!(kit.allows_harvester());
    let kit_below = AiRuleKit { iq: 1, ..kit };
    assert!(!kit_below.allows_harvester());
    assert!(kit.admits_tech(10));
    assert!(!kit.admits_tech(11));
    assert_eq!(kit.fill_earliest_percent(3), 10);
    assert_eq!(
        kit.opening_coefficient(2),
        0,
        "unset MultiplayerAICM must not invent a medium subsidy"
    );
}

#[test]
fn opening_coefficient_default_zero_and_explicit_aicm() {
    let kit = AiRuleKit::default();
    assert_eq!(kit.opening_coefficient(3), 0);
    assert_eq!(kit.opening_coefficient(2), 0);
    assert_eq!(kit.opening_coefficient(1), 0);

    let mut kit = AiRuleKit::default();
    kit.bind_general(500, None, [400, 0, 0]);
    assert_eq!(kit.refund_percent_1000, 500);
    assert_eq!(kit.opening_coefficient(3), 400);
    assert_eq!(kit.opening_coefficient(2), 0);
    assert_eq!(kit.opening_coefficient(1), 0);
    assert_eq!(opening_grant(400, 10_000), 40_000);
    assert_eq!(opening_grant(10, 10_000), 1_000);
}

#[test]
fn seat_in_range_covers_one_sixty_computer_seats() {
    assert!(seat_in_range(0));
    assert!(seat_in_range(160));
    assert!(seat_in_range(super::super::threat::SIDE_MAX));
    assert!(!seat_in_range(255));
}

#[test]
fn recovery_and_liquidation_sales() {
    let mut cands = [
        SellCandidate {
            id: 3,
            refund: 500,
            plan_order: 1,
        },
        SellCandidate {
            id: 5,
            refund: 800,
            plan_order: 4,
        },
        SellCandidate {
            id: 4,
            refund: 0,
            plan_order: 9,
        },
    ];
    let mut out = [0u32; 4];
    let (n, cash) = pick_recovery_sales(&mut cands, 100, 600, &mut out, |_, _| true);
    assert_eq!(n, 1);
    assert_eq!(out[0], 5);
    assert_eq!(cash, 900);
    // Starting cash equal to the quote never enters emergency recovery.
    assert_eq!(
        pick_recovery_sales(&mut cands, 900, 900, &mut out, |_, _| true),
        (0, 900)
    );
    // Reaching equality *during* sales still visits the next plan node.
    assert_eq!(
        pick_recovery_sales(&mut cands, 100, 900, &mut out, |_, _| true),
        (2, 1400)
    );
    assert_eq!(&out[..2], &[5, 3]);
    let n = pick_liquidation_sales(&cands, &mut out);
    assert_eq!(n, 3, "fire-sale keeps zero-refund walls");
    assert_eq!(&out[..3], &[3, 4, 5]);
    assert_eq!(ai_sell_refund(1000, true, false), 0);
    assert_eq!(ai_sell_refund(1000, false, false), 1000);
}
