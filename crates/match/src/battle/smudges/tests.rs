use super::*;

impl GroundMarks {
    fn request(&mut self, tick: u32, x: i32, y: i32, effect: GroundEffect, id: u64) {
        self.pending.extend(Pending::new(tick, x, y, effect, id));
    }
}

fn template(kind: u16, size: u8, burn: bool) -> FieldSmudge {
    FieldSmudge {
        x: 0,
        y: 0,
        kind,
        width: size,
        height: size,
        crater: !burn,
        burn,
    }
}

#[test]
fn death_codes_bind_by_animation_name_without_consuming_other_loss_slots() {
    let mut marks = GroundMarks::default();
    let effect = GroundEffect {
        scorch: true,
        delay: 17,
        ..Default::default()
    };
    marks.animation("Burst", effect);
    marks.infantry(3, "Missing");
    marks.infantry(7, "BURST");
    marks.infantry(8, "burst");
    assert_eq!(marks.infantry[3], None);
    assert_eq!(marks.infantry[7..], [Some(effect), Some(effect)]);
    assert_eq!(marks.animations.get(&key("Burst")), Some(&effect));
}

#[test]
fn lightning_rolls_the_ground_effect_on_low_bridges_even_when_water_rejects_it() {
    use rera21_sim::battle::{Battle, PowerPhase, SIDE_PLAYER};

    let mut marks = GroundMarks::new(8, vec![false; 64], vec![template(1, 1, false)]);
    marks.animation(
        "Strike",
        GroundEffect {
            crater: true,
            scorch: true,
            ..Default::default()
        },
    );
    marks.lightning("Strike");
    let mut session = BattleSession::new();
    let mut battle = Battle::new(8, 8, vec![], vec![false; 64]);
    battle.field_seed_bridges(&[(2, 3, 74, 1), (5, 3, 24, 0)], 1500);
    battle.seed_scenario(42);
    for x in [2, 5] {
        battle.power_visual(SIDE_PLAYER, x, 3, PowerPhase::StormImpact { animation: 0 });
    }
    session.battle = Some(battle);
    session.configure_ground_marks(marks);
    session.settle_ground_marks();
    assert!(session.ground_marks().is_empty());

    // Only the low bridge is close enough to the ground for the family
    // choice. Neither location admits a mark or a subsequent variant draw.
    let mut expected = Battle::new(8, 8, vec![], vec![false; 64]);
    expected.seed_scenario(42);
    expected.field_mark_is_burn(true, true);
    assert_eq!(
        session.battle.as_mut().unwrap().power_variant(65536),
        expected.power_variant(65536)
    );
}

#[test]
fn shared_cell_and_family_draws_follow_animation_creation_order() {
    let mut marks = GroundMarks::new(
        4,
        vec![true; 4],
        vec![template(1, 1, false), template(2, 1, true)],
    );
    let mut battle = rera21_sim::battle::Battle::new(4, 1, vec![], vec![false; 4]);
    marks.bind(&mut battle);
    battle.seed_scenario(2);
    let crater = GroundEffect {
        crater: true,
        ..Default::default()
    };
    let scorch = GroundEffect {
        scorch: true,
        ..Default::default()
    };
    let mixed = GroundEffect {
        scorch: true,
        ..crater
    };
    // The older pending mark stays first. The loss beats its own impact
    // to cell 0, and the fragment takes the first mixed roll (scorch).
    marks.request(10, 3, 0, GroundEffect { delay: 1, ..crater }, 0);
    let at = |x, effect, id| Pending::new(11, x, 0, effect, id).unwrap();
    marks.pending.extend(visit_order(
        [at(0, crater, 22), at(2, mixed, 26)].into_iter(),
        std::iter::once(at(0, scorch, 20)),
        std::iter::once(at(1, mixed, 21)),
    ));
    marks.settle(&mut battle, 11);
    assert_eq!(
        battle
            .field_smudges()
            .iter()
            .map(|m| (m.x, m.kind))
            .collect::<Vec<_>>(),
        [(3, 1), (0, 2), (1, 2), (2, 1)]
    );
    assert!(marks.pending.is_empty());
}

#[test]
fn unclocked_requests_keep_source_order_without_masking_later_ids() {
    let e = GroundEffect {
        crater: true,
        ..Default::default()
    };
    let at = |x, id| Pending::new(4, x, 0, e, id).unwrap();
    let cells = visit_order(
        [at(0, 3), at(1, 0), at(2, 5)].into_iter(),
        [at(3, 0), at(4, 2), at(5, 6)].into_iter(),
        std::iter::once(at(6, 4)),
    )
    .map(|mark| mark.x)
    .collect::<Vec<_>>();
    assert_eq!(cells, [3, 4, 0, 1, 6, 2, 5]);
}

#[test]
fn ground_contact_tracks_the_actual_middle_visit_of_its_own_animation() {
    let mut marks = GroundMarks::default();
    let e = GroundEffect {
        crater: true,
        delay: 6,
        ..Default::default()
    };
    marks.request(82, 2, 2, e, 41);
    let row = marks.pending[0];
    assert_eq!(row.ready(87, |_| panic!()), Some(false));
    assert_eq!(row.ready(88, |_| Some(4)), Some(false));
    assert_eq!(row.ready(89, |_| Some(5)), Some(false));
    assert_eq!(row.ready(90, |id| (id == 41).then_some(6)), Some(true));
    assert_eq!(row.ready(90, |_| None), None);
}

#[test]
fn middle_frame_respects_footprint_and_falls_back_to_small_if_blocked() {
    let mut marks = GroundMarks::new(
        4,
        vec![true; 12],
        vec![
            template(1, 1, false),
            template(2, 2, false),
            template(3, 1, true),
        ],
    );
    let mut b = rera21_sim::battle::Battle::new(4, 3, vec![], vec![false; 12]);
    marks.bind(&mut b);
    let big = GroundEffect {
        crater: true,
        big: true,
        delay: 10,
        ..Default::default()
    };
    marks.request(2, 0, 0, big, 0);
    marks.request(2, 3, 0, big, 0);
    marks.request(2, -1, 0, big, 0);
    marks.settle(&mut b, 11);
    assert!(b.field_smudges().is_empty());
    marks.settle(&mut b, 12);
    assert_eq!(
        b.field_smudges().iter().map(|m| m.kind).collect::<Vec<_>>(),
        [2, 1]
    );
    marks.request(
        12,
        1,
        1,
        GroundEffect {
            scorch: true,
            ..Default::default()
        },
        0,
    );
    marks.settle(&mut b, 12);
    assert_eq!(b.field_smudges().len(), 2);
}

#[test]
fn mixed_effect_selects_family_before_available_variants() {
    let mut marks = GroundMarks::new(
        4,
        vec![true; 12],
        vec![template(1, 1, false), template(2, 2, true)],
    );
    let mut b = rera21_sim::battle::Battle::new(4, 3, vec![], vec![false; 12]);
    marks.bind(&mut b);
    let e = GroundEffect {
        crater: true,
        scorch: true,
        ..Default::default()
    };
    // A narrow scorch can use the only fitting scorch, even if large.
    // The same request at an edge must not switch to a small crater.
    b.seed_scenario(5);
    marks.request(1, 0, 0, e, 0);
    marks.request(1, 3, 2, e, 0);
    marks.settle(&mut b, 1);
    assert_eq!(b.field_smudges().len(), 1);
    assert_eq!(b.field_smudges()[0].kind, 2);
    marks.request(2, 3, 2, e, 0);
    marks.settle(&mut b, 2);
    assert_eq!(b.field_smudges()[1].kind, 1);
}

#[test]
fn rejected_ground_consumes_only_the_family_roll_at_the_middle() {
    let mut marks = GroundMarks::new(
        2,
        vec![false, true],
        vec![template(1, 1, false), template(2, 1, true)],
    );
    let mut battle = rera21_sim::battle::Battle::new(2, 1, vec![], vec![false; 2]);
    marks.bind(&mut battle);
    battle.seed_scenario(2);
    let mixed = GroundEffect {
        crater: true,
        scorch: true,
        delay: 3,
        ..Default::default()
    };
    // A cancelled animation never reaches its middle. The next two
    // effects resolve to a blocked scorch and a placeable crater.
    marks.request(1, 1, 0, mixed, 71);
    marks.request(1, 0, 0, mixed, 0);
    marks.request(1, 1, 0, mixed, 0);
    marks.settle(&mut battle, 3);
    assert!(battle.field_smudges().is_empty());
    marks.settle(&mut battle, 4);
    marks.settle(&mut battle, 4);
    assert!(marks.pending.is_empty());
    assert_eq!(
        battle.field_smudges(),
        &[FieldSmudge {
            x: 1,
            ..template(1, 1, false)
        }]
    );
}

#[test]
fn narrow_effect_prefers_a_small_mark_regardless_of_catalogue_order() {
    let effect = GroundEffect {
        scorch: true,
        ..Default::default()
    };
    for mut rows in [
        vec![template(1, 1, true), template(2, 2, true)],
        vec![template(2, 2, true), template(1, 1, true)],
    ] {
        rows.push(template(3, 2, true));
        let mut marks = GroundMarks::new(3, vec![true; 9], rows);
        let mut battle = rera21_sim::battle::Battle::new(3, 3, vec![], vec![false; 9]);
        marks.bind(&mut battle);
        marks.request(0, 0, 0, effect, 0);
        marks.settle(&mut battle, 0);
        assert_eq!(battle.field_smudges(), &[template(1, 1, true)]);
    }
}
