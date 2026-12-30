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
fn large_rosters_spread_opening_rivals_and_honor_alliances_and_nearest_rules() {
    use rera21_profiles::seats::{ONLINE_INITIAL_SEATS, SOLO_MAX_SEATS, side_for_row};

    for count in [ONLINE_INITIAL_SEATS, SOLO_MAX_SEATS] {
        let seats: Vec<_> = (0..count).map(|row| side_for_row(row).unwrap()).collect();
        let units = seats
            .iter()
            .enumerate()
            .map(|(i, &side)| unit(i as u32 + 1, side, i as i32, 1, KIND_BUILDING))
            .collect();
        let mut b = Battle::new(count as i32, 4, units, vec![false; count * 4]);
        let mut share = StrategyShare::default();
        share.ensure(&b, 0);
        for teamed in [false, true] {
            assert!(
                b.set_skirmish_seats(seats.iter().enumerate().map(|(rank, &side)| {
                    let team = if teamed { (rank / 4 + 1) as u8 } else { 0 };
                    (side, team, side != 0)
                }))
            );
            let mut hits = [0; SIDE_SLOTS];
            for &owner in &seats[1..] {
                let mut t = ThreatState::default();
                let peer = t
                    .pick_seed_peer_indexed(&b, owner, Some(&share.bases))
                    .unwrap();
                assert!(b.hostile(owner, peer));
                hits[usize::from(peer)] += 1;
                t.prefers_nearest = true;
                let near = t
                    .pick_seed_peer_indexed(&b, owner, Some(&share.bases))
                    .unwrap();
                let start = share.bases.cell(owner).unwrap().0;
                let expected = seats
                    .iter()
                    .copied()
                    .filter(|&s| b.hostile(owner, s))
                    .min_by_key(|&s| start.abs_diff(share.bases.cell(s).unwrap().0))
                    .unwrap();
                assert_eq!(near, expected);
            }
            assert!(hits[0] <= 1);
            if !teamed {
                assert_eq!(hits.iter().filter(|&&hits| hits == 1).count(), count - 1);
            }
        }
    }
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
    let mut share = StrategyShare::default();
    share.ensure(&b, 7);
    assert!(share.ready_for(7));
    assert_eq!(share.bases.cell(1), Some((2, 2)));
    assert_eq!(share.bases.cell(0), Some((20, 20)));
    assert_eq!(share.bases.cell(4), Some((8, 2)));
    for side in [0, 1, 4] {
        assert_eq!(share.bases.cell(side), base_center(&b, side));
    }
    let again = share.bases.cell(1);
    share.ensure(&b, 7);
    assert_eq!(share.bases.cell(1), again);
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
    SideRoster::default().rebuild(&b, 1, &mut bases);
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
    use rera21_profiles::seats::{SOLO_MAX_SEATS, side_for_row};
    let last = side_for_row(SOLO_MAX_SEATS - 1).unwrap();
    let previous = side_for_row(SOLO_MAX_SEATS - 2).unwrap();
    let units = vec![
        unit(1, 0, 1, 1, 2),
        unit(2, previous, 4, 4, 1),
        unit(3, last, 8, 8, 2),
    ];
    let mut b = Battle::new(32, 32, units, vec![false; 1024]);
    assert!(b.set_skirmish_teams(&[(0, 0), (previous, 1), (last, 2)]));
    let mut roster = SideRoster::default();
    let mut bases = BaseIndex::default();
    roster.rebuild(&b, 3, &mut bases);
    assert_eq!(roster.for_side(0).len(), 1);
    assert_eq!(roster.for_side(previous).len(), 1);
    assert_eq!(roster.for_side(previous)[0].id, 2);
    assert_eq!(roster.for_side(last).len(), 1);
    assert_eq!(roster.entries.len(), 3);

    assert_eq!(bases.cell(previous), Some((4, 4)));
    assert_eq!(bases.cell(last), Some((8, 8)));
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
