use super::*;

#[test]
fn defenders_use_weapon_reach_and_time_to_contact() {
    assert_eq!(defense_score(256, 256, 64, 0), 0);
    assert_eq!(defense_score(256, 256, 64, 5), 5120);
    assert_eq!(defense_score(768, 256, 64, 5), 640);
    assert_eq!(defense_score(768, 256, 128, 5), 1280);
}

#[test]
fn defending_fire_reduces_the_uncommitted_budget() {
    let mut selection = DefenseSelection::new(13);
    selection.consider(2, -7, false, false);
    assert_eq!(selection.budget(), 6);
    assert!(selection.ranked().is_empty());
}

#[test]
fn selection_keeps_six_best_and_ranks() {
    let mut sel = DefenseSelection::new(100);
    for id in 1..=8 {
        sel.consider(id, id as i32 * 10, false, false);
    }
    assert_eq!(ids(sel.ranked()), [8, 7, 6, 5, 4, 3]);
}

#[test]
fn a_better_responder_displaces_only_one_member_of_a_tie() {
    let mut sel = DefenseSelection::new(100);
    for id in 1..=7 {
        sel.consider(id, 20, false, false);
    }
    sel.consider(8, 80, false, false);
    sel.consider(9, 40, false, false);
    assert_eq!(ids(sel.ranked()), [8, 9, 1, 2, 3, 4]);
}

#[test]
fn response_budget_scales_threat() {
    assert_eq!(response_budget(4, 3), 12);
    assert_eq!(response_budget(4, 0), 0);
    assert_eq!(combat_speed_lepton(4), 10);
}

fn ids(chosen: &[(u32, i32)]) -> Vec<u32> {
    chosen.iter().map(|&(id, _)| id).collect()
}

#[test]
fn help_stops_as_soon_as_its_threat_exceeds_the_budget() {
    let chosen = [(1, 50), (2, 40), (3, 30), (4, 20)];
    let mut sent = Vec::new();
    let mut send = |id| {
        sent.push(id);
        (id != 2).then_some(40)
    };
    assert!(commit(&chosen, 45, &mut send));
    assert_eq!(sent, [1, 2, 3]);
    assert!(!commit(&chosen[..1], 45, |_| Some(40)));
    assert!(!commit(&[], 0, |_| None));
    // Units that fight the attacker already can cover more than the budget.
    assert!(commit(&[], -35, |_| None));
}

#[test]
fn an_answered_attacker_waits() {
    let mut answered = Answered::default();
    for id in 1..=96 {
        answered.insert(id, id + 225);
    }
    answered.insert(1, 500);
    assert!(answered.contains(1, 499) && !answered.contains(1, 500));
    assert!(answered.contains(96, 320) && !answered.contains(97, 0));
    answered.expire(321);
    assert!(answered.contains(1, 321) && !answered.contains(96, 0));
}
