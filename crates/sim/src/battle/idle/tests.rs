use super::*;

#[test]
fn timer_keeps_fractional_lower_endpoint_and_random_span() {
    let period = 135 << 16;
    assert_eq!(delay(period, 0), 67);
    assert_eq!(delay(period, 986_400_672), 160);
    assert_eq!(delay(period, MAX_DRAW), 270);
    assert_eq!(delay(0, MAX_DRAW), 0);
}

#[test]
fn sequence_and_turn_branches_draw_only_their_own_parameters() {
    for (seed, expected, facing, next) in [
        (0, Action::Idle2, None, 1),
        (2, Action::Ready, Some(3), 1),
        (3, Action::Idle1, None, 0),
        (8, Action::Ready, None, 1),
    ] {
        let mut rng = ScenarioRng::new(seed);
        let mut clock = Clock {
            period_q16: 135 << 16,
            fraidycat: false,
            cow: false,
            due: 2,
            start: 0,
            action: Action::Ready,
        };
        let before = rng.clone();
        assert_eq!(clock.visit(1, &mut rng, false), None);
        assert_eq!(rng, before);
        let now = 27 + rng.range(0..=2);
        assert_eq!(clock.visit(now, &mut rng, false).map(|t| t.octant), facing);
        assert_eq!(clock.action, expected);
        assert_eq!(rng.range(0..=2), next);
        let after = rng.clone();
        assert_eq!(clock.visit(clock.due - 1, &mut rng, false), None);
        assert_eq!(rng, after);
        let due = clock.due;
        clock.visit(due, &mut rng, false);
        assert_eq!(clock.start, due);
        assert_ne!(rng, after);
    }
}

fn foot_guard() -> Battle {
    use crate::battle::{LocomotorKind, SIDE_PLAYER, Unit, UnitSpec};
    let mut b = Battle::new(
        5,
        3,
        alloc::vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_INFANTRY,
            x: 1,
            y: 1,
            hp: 75
        }],
        alloc::vec![false; 15],
    );
    b.set_campaign(true);
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 75,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    ));
    assert!(b.configure_locomotor(1, LocomotorKind::Foot));
    assert!(b.configure_motion(1, 100));
    b.configure_sentry_idle(1, 135 << 16);
    assert_eq!(b.sentry_idle(1), None);
    b.scenario_ground_guard(1, 26);
    b
}

fn at_cursor(cursor: usize) -> ScenarioRng {
    let mut rng = ScenarioRng::new(3);
    for _ in 0..cursor {
        rng.next_u32();
    }
    rng
}

#[test]
fn teleport_infantry_keeps_the_guard_action_independent_of_a_walking_stride() {
    let mut b = foot_guard();
    assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Chrono));
    assert!(!b.is_walking_infantry(0));
    b.tick = 27;
    b.agents[0].scan.visit = 28;
    b.scenario_rng = at_cursor(172);
    b.tick();
    assert_eq!(b.sentry_idle(1), Some((1, 0)));
    assert_eq!(b.scenario_rng, at_cursor(178));
    b.agents[0].order = Order::Move { x: 3, y: 1 };
    b.visit_ground_guard(0);
    assert!(b.foot_sentry(0));
}

#[test]
fn ground_guard_resets_idle_before_visit_jitter_and_rendering_never_draws() {
    // Seed-3 checkpoints immediately before the first repeated Guard visit.
    // Different rejections can still produce the same Guard interval.
    for (tick, before, after, slot) in [
        (28, 193, 201, 0),
        (28, 197, 201, 1),
        (28, 167, 171, 1),
        (29, 194, 201, 1),
    ] {
        let mut b = foot_guard();
        b.tick = tick - 1;
        b.agents[0].scan.visit = tick;
        b.scenario_rng = at_cursor(before);
        b.tick();
        assert_eq!(b.scenario_rng, at_cursor(after));
        assert_eq!(b.agents[0].scan.visit, tick + 26);
        for _ in 0..4 {
            assert_eq!(b.sentry_idle(1), Some((slot, 0)));
            b.visit_ground_guard(0);
        }
        b.tick();
        assert_eq!(b.sentry_idle(1), Some((slot, 1)));
        assert_eq!(b.scenario_rng, at_cursor(after));
        // Next Guard visit is earlier than the idle deadline.
        b.tick = tick + 26;
        b.visit_ground_guard(0);
        let mut rng = at_cursor(after);
        let interval = 26 + rng.range(0..=2);
        assert_eq!(b.agents[0].scan.visit, b.tick + interval);
        assert_eq!(b.scenario_rng, rng);
    }
}

#[test]
fn opening_guard_and_interrupted_orders_do_not_start_a_fidget() {
    let mut b = foot_guard();
    b.scenario_rng = at_cursor(27);
    b.tick();
    assert_eq!(b.agents[0].scan.visit, 28);
    assert_eq!(b.scenario_rng, at_cursor(34));
    assert_eq!(b.sentry_idle(1), Some((0, 1)));
    b.tick = 28;
    b.move_to(&[1], 3, 1);
    b.visit_ground_guard(0);
    assert_eq!(b.scenario_rng, at_cursor(34));
    assert_eq!(b.sentry_idle(1), None);
    assert!(b.foot_sentry(0));
    b.order_stop(&[1]);
    assert!(b.sentry_idle(1).is_some());
}

#[test]
fn a_busy_ground_unit_cannot_schedule_or_show_a_new_idle_action() {
    let mut b = foot_guard();
    b.tick = 28;
    let before = b.scenario_rng.clone();
    b.agents[0].move_cooldown = 2;
    b.visit_sentry_idle(0);
    assert_eq!(b.sentry_idle(1), Some((0, 0)));
    b.agents[0].move_cooldown = 0;
    b.agents[0].scan.firing_at_id = 2;
    b.visit_sentry_idle(0);
    assert_eq!(b.sentry_idle(1), Some((0, 0)));
    b.agents[0].scan.firing_at_id = 0;
    b.agents[0].sleeping = true;
    b.visit_ground_guard(0);
    assert_eq!(b.scenario_rng, before);
}

#[test]
fn guard_scatter_reserves_before_rearming_and_keeps_the_mission() {
    use super::super::SIDE_NEUTRAL;
    let mut b = foot_guard();
    b.units[0].side = SIDE_NEUTRAL;
    b.configure_infantry_idle(1, 135 << 16, true, false);
    // One occupied corner leaves seven choices in this ring.
    b.blocked[0] = true;
    b.seed_infantry_spots(&[(1, 1)]);
    assert_eq!(b.unit_sub_cell(1), Some(0));
    b.tick = 245;
    b.agents[0].scan.visit = 246;
    b.scenario_rng = at_cursor(1290);
    b.tick();
    assert_eq!((b.units[0].x, b.units[0].y), (0, 2));
    assert_eq!(b.unit_sub_cell(1), Some(3));
    assert_eq!(b.agents[0].scan.visit, 274);
    assert_eq!(b.scenario_rng, at_cursor(1299));
    assert!(b.agents[0].move_cooldown > 0);
    let left = b.agents[0].move_cooldown;
    b.tick();
    assert_eq!(b.agents[0].move_cooldown, left - 1);
    assert!(b.foot_sentry(0));
    assert_eq!(b.scenario_rng, at_cursor(1299));
}

#[test]
fn a_turn_without_permission_to_scatter_never_draws_a_walking_spot() {
    for (side, afraid) in [(SIDE_PLAYER, true), (super::super::SIDE_NEUTRAL, false)] {
        let mut b = foot_guard();
        b.units[0].side = side;
        b.configure_infantry_idle(1, 135 << 16, afraid, false);
        b.tick = 245;
        b.agents[0].scan.visit = 246;
        b.scenario_rng = at_cursor(1290);
        b.tick();
        assert_eq!((b.units[0].x, b.units[0].y), (1, 1));
        assert_eq!(b.agents[0].scan.visit, 272);
        assert_eq!(b.scenario_rng, at_cursor(1296));
    }
}

#[test]
fn area_watch_runs_grounded_idle_before_visit_jitter() {
    let mut b = foot_guard();
    b.tick = 40;
    b.area_guard_ticks = 35;
    b.begin_area_watch(0, b.tick);
    b.scenario_rng = at_cursor(221);
    b.visit_ground_guard(0);
    assert_eq!(b.sentry_idle(1), Some((1, 0)));
    assert_eq!(b.agents[0].scan.visit, 79);
    assert_eq!(b.scenario_rng, at_cursor(226));
}

#[test]
fn escaped_crew_first_free_guard_uses_an_aged_clock_once() {
    let mut b = foot_guard();
    b.agents[0].sentry_idle = None;
    b.tick = 100;
    b.agents[0].order = Order::Move { x: 3, y: 1 };
    b.activate_survivor(1, 26);
    b.configure_survivor_idle(1, 135 << 16, true, false);
    assert!(b.foot_sentry(0));
    assert_eq!(b.agents[0].sentry_idle.unwrap().due, 102);
    let before = b.scenario_rng.clone();
    b.tick = 127;
    b.visit_sentry_idle(0);
    assert_eq!(b.scenario_rng, before);
    b.agents[0].order = Order::Idle;
    b.configure_survivor_idle(1, 0, false, true);
    b.visit_sentry_idle(0);
    let clock = b.agents[0].sentry_idle.unwrap();
    assert_eq!(clock.start, 127);
    assert!(clock.fraidycat && !clock.cow);
    assert!(clock.due > 127);
    assert_ne!(b.scenario_rng, before);
    let after = b.scenario_rng.clone();
    b.visit_sentry_idle(0);
    assert_eq!(b.scenario_rng, after);
}

#[test]
fn later_rebinds_and_non_sentries_do_not_gain_a_crew_clock() {
    let mut b = foot_guard();
    b.agents[0].sentry_idle = None;
    b.tick = 100;
    b.configure_infantry_idle(1, 135 << 16, false, false);
    assert!(b.agents[0].sentry_idle.is_none());
    b.set_campaign(false);
    b.configure_survivor_idle(1, 135 << 16, false, false);
    assert!(b.agents[0].sentry_idle.is_none());
    b.set_campaign(true);
    b.agents[0].motion.jet = 1;
    b.configure_survivor_idle(1, 135 << 16, false, false);
    assert!(b.agents[0].sentry_idle.is_none());
    b.agents[0].motion.jet = 0;
    b.agents[0].ground_guard = None;
    b.configure_survivor_idle(1, 135 << 16, false, false);
    assert!(b.agents[0].sentry_idle.is_none());
}
