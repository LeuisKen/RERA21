//! Ground sentries decide their idle action on a Guard visit. Presentation
//! only samples the chosen sequence; neither visibility nor FPS advances it.
use super::{
    Battle, KIND_INFANTRY, Order, SIDE_PLAYER, infantry_scatter::Scatter, maneuvers::Maneuver,
};
use crate::time::scenario::ScenarioRng;

const MAX_DRAW: u32 = i32::MAX as u32 - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Ready,
    Idle1,
    Idle2,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Clock {
    period_q16: u32,
    due: u32,
    start: u32,
    action: Action,
    fraidycat: bool,
    cow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Turn {
    octant: i32,
    scatter: bool,
}

fn delay(period_q16: u32, sample: u32) -> u32 {
    // Draw uniformly between half and twice the nominal period. Truncate
    // only the final result, including when the lower endpoint is fractional.
    let max = u128::from(MAX_DRAW);
    let numerator = u128::from(period_q16) * (max + 3 * u128::from(sample));
    (numerator / (2 * max * 65_536)) as u32
}

impl Clock {
    /// A turn returns a clockwise map octant; sequence actions have no turn.
    fn visit(&mut self, now: u32, rng: &mut ScenarioRng, human: bool) -> Option<Turn> {
        if now < self.due {
            return None;
        }
        self.start = now;
        self.due = now.saturating_add(delay(self.period_q16, rng.range(0..=MAX_DRAW)));
        let mut choice = rng.range(0..=10);
        if self.cow && rng.range(0..=10) < 5 {
            choice = 8;
        }
        self.action = match choice {
            1 | 2 | 7 => Action::Idle2,
            3..=5 => Action::Idle1,
            0 => Action::Ready,
            _ => {
                self.action = Action::Ready;
                // Random facings advance counterclockwise from north.
                return Some(Turn {
                    octant: (8 - rng.range(0..=7) as i32) & 7,
                    scatter: choice == 8 && (self.cow || (self.fraidycat && !human)),
                });
            }
        };
        None
    }
}

impl Battle {
    /// Bind before the opening orders. Later ability refreshes must not
    /// restart the animation or move a previously scheduled visit.
    pub fn configure_sentry_idle(&mut self, id: u32, period_q16: u32) {
        self.configure_infantry_idle(id, period_q16, false, false);
    }

    pub fn configure_infantry_idle(
        &mut self,
        id: u32,
        period_q16: u32,
        fraidycat: bool,
        cow: bool,
    ) {
        if !self.campaign || self.tick != 0 {
            return;
        }
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind == KIND_INFANTRY {
            self.agents[i].sentry_idle = Some(Clock {
                period_q16,
                fraidycat,
                cow,
                // The opening visit establishes Guard. The first repeat can
                // perform an idle action, even with a one-tick mission rate.
                due: 2,
                start: 0,
                action: Action::Ready,
            });
        }
    }

    pub(super) fn foot_sentry(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.sentry_idle.is_some()
            && a.ground_guard.is_some()
            && a.motion.jet == 0
            && self.uses_infantry_spots(i)
    }

    fn can_fidget(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.order == Order::Idle
            && a.motion.air_height == 0
            && a.move_cooldown == 0
            && !a.sleeping
            && !a.hunting
            && a.scan.firing_at_id == 0
            && !a.motion.posture.prone
            && !self.is_braced(i)
            && !self.changing_deployment(i)
            && a.motion.bridge_fall == 0
            && !a.motion.panic
    }

    pub(super) fn visit_sentry_idle(&mut self, i: usize) {
        if !self.can_fidget(i) {
            return;
        }
        let Some(clock) = self.agents[i].sentry_idle.as_mut() else {
            return;
        };
        let unit = self.units[i];
        let Some(turn) = clock.visit(self.tick, &mut self.scenario_rng, unit.side == SIDE_PLAYER)
        else {
            return;
        };
        self.script_force_facing(unit.side, &[unit.id], turn.octant);
        if !turn.scatter || !self.foot_sentry(i) {
            return;
        }
        match self.undirected_scatter(i, None) {
            Some(Scatter::Nearby(x, y)) => {
                self.agents[i].order = Order::Move { x, y };
                self.agents[i].maneuver = Maneuver::GuardMove;
                self.agents[i].path_outside = false;
                // Reserve the walking spot before rearming Guard. The first
                // stride already advances here, so the movement pass sees
                // the cooldown or the arrival stamp and will not step twice.
                self.resolve_movers(i..i + 1, true);
                self.invalidate_targeting_index();
            }
            Some(Scatter::Move(x, y)) => {
                self.agents[i].order = Order::Move { x, y };
                self.agents[i].maneuver = Maneuver::None;
                self.agents[i].path_outside = false;
            }
            None => {}
        }
    }

    /// Slot 0 is Ready, 1 and 2 are the authored idle sequences. A missing
    /// value means this unit has no active ground sentry mission.
    pub fn sentry_idle(&self, id: u32) -> Option<(u8, u32)> {
        let i = self.index_of(id)?;
        let agent = &self.agents[i];
        let clock = agent.sentry_idle?;
        // Foot orders keep their Guard schedule for later. While an
        // explicit mission owns the body, its own animation takes precedence.
        let guarding = matches!(agent.order, Order::Idle | Order::Guard { .. })
            || agent.maneuver == Maneuver::GuardMove;
        if (!agent.motion.parked_guard && !(guarding && self.foot_sentry(i)))
            || agent.motion.air_height != 0
            || self.units[i].hp <= 0
        {
            return None;
        }
        // Ready is an explicit simulation result. It suppresses any
        // independent fidget that would otherwise be driven by still time.
        if !self.can_fidget(i) {
            return Some((0, 0));
        }
        Some((clock.action as u8, self.tick.saturating_sub(clock.start)))
    }
}

#[cfg(test)]
mod tests {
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
}
