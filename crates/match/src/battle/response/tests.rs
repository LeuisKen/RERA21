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

/// Conscripts at the given cells against an attacker at (66, 64), in roster order.
fn conscripts(cells: &[(i32, i32)]) -> CallSelection {
    let mut selection = CallSelection::new(45);
    for (id, &(x, y)) in (1..).zip(cells) {
        let square = ((x - 66) * 256).pow(2) + ((y - 64) * 256).pow(2);
        let score = defense_score(square.isqrt(), 4 * 256, combat_speed_lepton(4), 5);
        selection.consider(id, score);
    }
    selection
}

#[test]
fn equal_scores_give_one_unit_several_places_in_a_mission() {
    // Cells and answers of a run of the reference client: only three of fourteen came.
    let cells = [
        (96, 100),
        (94, 98),
        (92, 96),
        (90, 94),
        (88, 92),
        (86, 90),
        (84, 88),
        (82, 86),
        (80, 84),
        (78, 82),
        (98, 102),
        (100, 104),
        (76, 84),
        (102, 106),
    ];
    assert_eq!(ids(conscripts(&cells).ranked()), [10, 10, 13, 13, 9, 9]);
    // A dense group has no better candidate after the first six.
    let group: Vec<_> = (0..14).map(|n| (84 + n % 3, 84 + n / 3)).collect();
    assert_eq!(ids(conscripts(&group).ranked()), [1, 2, 3, 4, 5, 6]);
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
