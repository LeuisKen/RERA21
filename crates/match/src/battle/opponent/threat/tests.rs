use super::*;
use rera21_sim::battle::Unit;

fn unit(id: u32, side: u8, x: i32, y: i32, kind: u8) -> Unit {
    Unit {
        id,
        side,
        x,
        y,
        hp: 100,
        kind,
    }
}

fn open_three_way() -> Battle {
    let units = vec![
        unit(1, 0, 20, 20, 2),
        unit(2, 1, 2, 2, 2),
        unit(3, 4, 8, 2, 2),
    ];
    let mut b = Battle::new(32, 32, units, vec![false; 1024]);
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
    b
}

#[test]
fn multi_faction_anger_picks_highest_then_side_order() {
    let b = open_three_way();
    let mut t = ThreatState::default();
    t.add_anger(0, 3);
    t.add_anger(4, 5);
    t.rescan_indexed(&b, 1, None);
    assert_eq!(t.enemy(), Some(4));
    t.add_anger(0, 3); // now 6 vs 5
    t.rescan_indexed(&b, 1, None);
    assert_eq!(t.enemy(), Some(0));
}

#[test]
fn no_threat_until_hate_delay_and_base() {
    let b = open_three_way();
    let mut t = ThreatState::default();
    // Medium hate delay = 50.
    t.advance(&b, 1, 2, 10, 3, true);
    assert!(t.enemy().is_none());
    assert!(!t.is_strategy_tick(10) || t.enemy().is_none());
    // Force strategy at tick 50 with base present.
    t.set_next_strategy_tick(50);
    t.advance(&b, 1, 2, 50, 3, true);
    assert_eq!(t.enemy(), Some(0), "first hostile peer in side order");
    assert!(t.is_strategy_tick(50));
}

#[test]
fn no_seed_without_base() {
    let b = open_three_way();
    let mut t = ThreatState::default();
    t.set_next_strategy_tick(50);
    t.advance(&b, 1, 2, 50, 3, false);
    assert!(t.enemy().is_none());
}

#[test]
fn threat_disappears_when_peer_gone() {
    let b = open_three_way();
    let mut t = ThreatState::default();
    t.add_anger(4, 4);
    t.rescan_indexed(&b, 1, None);
    assert_eq!(t.enemy(), Some(4));
    // Rebuild without side-4 presence; anger toward 4 must clear on strategy.
    let units = vec![unit(1, 0, 20, 20, 2), unit(2, 1, 2, 2, 2)];
    let mut b = Battle::new(32, 32, units, vec![false; 1024]);
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
    t.set_next_strategy_tick(0);
    t.advance(&b, 1, 2, 0, 1, true);
    assert!(!side_still_present(&b, 4));
    assert_ne!(t.enemy(), Some(4));
}

#[test]
fn repeated_strategy_keeps_enemy_until_anger_changes() {
    let b = open_three_way();
    let mut t = ThreatState::default();
    t.add_anger(4, 2);
    t.rescan_indexed(&b, 1, None);
    assert_eq!(t.enemy(), Some(4));
    t.set_next_strategy_tick(0);
    t.advance(&b, 1, 2, 100, 2, true);
    assert_eq!(t.enemy(), Some(4));
    assert!(t.is_strategy_tick(100));
    // Next gap must move the gate forward — second advance at same tick is a no-op.
    let next = t.next_strategy_tick();
    assert!(next > 100);
    t.advance(&b, 1, 2, 100, 2, true);
    assert_eq!(t.next_strategy_tick(), next);
    assert_eq!(t.enemy(), Some(4));
}

#[test]
fn prefers_nearest_seed_picks_closer_base() {
    let b = open_three_way();
    let mut t = ThreatState {
        prefers_nearest: true,
        ..ThreatState::default()
    };
    t.set_next_strategy_tick(50);
    t.advance(&b, 1, 2, 50, 1, true);
    assert_eq!(
        t.enemy(),
        Some(4),
        "side-4 base at 8,2 is nearer than player at 20,20"
    );
}

#[test]
fn base_index_one_pass_covers_all_sides() {
    let b = open_three_way();
    let mut index = BaseIndex::default();
    index.rebuild(&b, 7);
    assert_eq!(index.tick(), Some(7));
    assert_eq!(index.cell(1), Some((2, 2)));
    assert_eq!(index.cell(0), Some((20, 20)));
    assert_eq!(index.cell(4), Some((8, 2)));
    // Second ensure for the same tick is a no-op stamp check at StrategyShare.
    let again = index.cell(1);
    index.rebuild(&b, 7);
    assert_eq!(index.cell(1), again);
}

#[test]
fn faction_hits_bucket_by_victim_side_stable_order() {
    let wounds = [
        (10u32, 1u8, 2u8, 99u32, 4u8, 50i32),
        (11, 0, 1, 98, 4, 20),
        (12, 1, 0, 97, 0, 10),
        (13, 1, 2, 96, 4, 5),
    ];
    let mut hits = FactionHits::default();
    hits.rebuild(&wounds, 3);
    assert_eq!(hits.tick(), Some(3));
    let side1 = hits.for_side(1);
    assert_eq!(side1.len(), 3);
    assert_eq!(side1[0].victim_id, 10);
    assert_eq!((side1[1].victim_id, side1[1].firer_id), (12, 97));
    assert_eq!(side1[2].victim_id, 13);
    assert_eq!(hits.for_side(0).len(), 1);
    assert_eq!(hits.for_side(0)[0].victim_id, 11);
    assert!(hits.for_side(4).is_empty());
}

#[test]
fn support_damage_enters_the_next_shared_update_once() {
    let mut b = open_three_way();
    let mut share = StrategyShare::default();
    b.tick();
    share.ensure(&b, b.tick_count());
    assert_eq!(b.power_damage(2, 7, 0, 4, true), 7);
    assert!(b.settled_wounds().is_empty());
    assert!(share.hits.for_side(1).is_empty());
    b.tick();
    share.ensure(&b, b.tick_count());
    share.ensure(&b, b.tick_count());
    let hits = share.hits.for_side(1);
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].victim_id, hits[0].firer_side, hits[0].damage),
        (2, 4, 7)
    );
    assert!(b.combat_wounds().is_empty());
    b.tick();
    share.ensure(&b, b.tick_count());
    assert!(share.hits.for_side(1).is_empty());
}

#[test]
fn strategy_share_ensure_is_idempotent_per_tick() {
    let b = open_three_way();
    let mut share = StrategyShare::default();
    share.ensure(&b, 0);
    assert!(share.ready_for(0));
    let cell = share.bases.cell(1);
    share.ensure(&b, 0);
    assert_eq!(share.bases.cell(1), cell);
    share.ensure(&b, 1);
    assert!(share.ready_for(1));
}

#[test]
fn gap_roll_not_needed_while_strategy_pending() {
    let b = open_three_way();
    let mut t = ThreatState::default();
    t.set_next_strategy_tick(50);
    assert!(t.strategy_pending(10));
    t.age_anger(10);
    // advance with a sentinel roll must not move the gate while pending.
    t.advance(&b, 1, 2, 10, 99, true);
    assert_eq!(t.next_strategy_tick(), 50);
    assert!(!t.is_strategy_tick(10));
}

#[test]
fn more_than_sixteen_factions_keep_base_and_hit_ranges() {
    // 24 legal combatant seats (0, 1, 4..=25) — sides 2/3 are reserved
    // (passive / neutral) and must not appear in set_skirmish_teams.
    let mut seats = [0u8; 24];
    seats[0] = 0;
    seats[1] = 1;
    for (i, seat) in seats.iter_mut().enumerate().skip(2) {
        *seat = (i as u8).saturating_add(2); // 4..=25
    }
    let mut units = Vec::new();
    let mut teams = Vec::new();
    let mut wounds = Vec::new();
    for (i, &s) in seats.iter().enumerate() {
        units.push(unit(u32::from(s) + 1, s, i32::from(s) * 2, 2, 2));
        teams.push((s, 0u8));
        let firer = seats[(i + 1) % 24];
        wounds.push((
            u32::from(s) + 1,
            s,
            2u8,
            900u32,
            firer,
            10i32 + i32::from(s),
        ));
    }
    let mut b = Battle::new(64, 64, units, vec![false; 4096]);
    assert!(b.set_skirmish_teams(&teams));
    let mut bases = BaseIndex::default();
    bases.rebuild(&b, 1);
    for &s in &seats {
        assert!(
            bases.cell(s).is_some(),
            "faction {s} base must not be truncated"
        );
    }
    let mut hits = FactionHits::default();
    hits.rebuild(&wounds, 1);
    for &s in &seats {
        let slice = hits.for_side(s);
        assert_eq!(
            slice.len(),
            1,
            "faction {s} hit range must not be truncated"
        );
        assert_eq!(slice[0].victim_id, u32::from(s) + 1);
    }
}

#[test]
fn more_than_sixty_four_effective_hits_are_kept() {
    let mut wounds = Vec::with_capacity(96);
    for i in 0..96 {
        let victim_side = (i % 12) as u8;
        wounds.push((1000 + i as u32, victim_side, 1u8, 50u32, 4u8, 1 + i % 7));
    }
    let mut hits = FactionHits::default();
    hits.rebuild(&wounds, 9);
    let mut total = 0usize;
    for s in 0u8..12 {
        total += hits.for_side(s).len();
    }
    assert_eq!(total, 96, "all 96 effective wounds must be retained");
    // Stable order inside a side: first wound for side 0 is index 0, then 12, 24…
    let side0 = hits.for_side(0);
    assert_eq!(side0.len(), 8);
    assert_eq!(side0[0].victim_id, 1000);
    assert_eq!(side0[1].victim_id, 1012);
}

#[test]
fn side_roster_covers_high_seat_indices() {
    let units = vec![
        unit(1, 0, 1, 1, 2),
        unit(2, 160, 4, 4, 1),
        unit(3, SIDE_MAX, 8, 8, 2),
    ];
    let mut b = Battle::new(32, 32, units, vec![false; 1024]);
    assert!(b.set_skirmish_teams(&[(0, 0), (160, 1), (SIDE_MAX, 2)]));
    let mut roster = SideRoster::default();
    roster.rebuild(&b, 3);
    assert_eq!(roster.for_side(0).len(), 1);
    assert_eq!(roster.for_side(160).len(), 1);
    assert_eq!(roster.for_side(160)[0].id, 2);
    assert_eq!(roster.for_side(SIDE_MAX).len(), 1);
    assert_eq!(roster.entries.len(), 3);
    let mut bases = BaseIndex::default();
    bases.rebuild(&b, 3);
    assert_eq!(bases.cell(160), Some((4, 4)));
    assert_eq!(bases.cell(SIDE_MAX), Some((8, 8)));
}

#[test]
fn anger_toward_high_seat_is_not_capped_at_sixteen() {
    let mut t = ThreatState::default();
    // 20 distinct peers — old ANGER_CAP 16 would ignore the rest.
    for s in 1u8..=20 {
        t.add_anger(s, i32::from(s));
    }
    assert_eq!(t.anger_of(20), 20);
    assert_eq!(t.anger_of(16), 16);
    assert_eq!(t.enemy(), Some(20));
}
