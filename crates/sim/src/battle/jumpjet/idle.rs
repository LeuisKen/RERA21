//! Ground sentries decide their idle action on a Guard visit. Presentation
//! only samples the chosen sequence; neither visibility nor FPS advances it.
use super::{Battle, KIND_INFANTRY, Order};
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
    fn visit(&mut self, now: u32, rng: &mut ScenarioRng) -> Option<i32> {
        if now < self.due {
            return None;
        }
        self.start = now;
        self.due = now.saturating_add(delay(self.period_q16, rng.range(0..=MAX_DRAW)));
        self.action = match rng.range(0..=10) {
            1 | 2 | 7 => Action::Idle2,
            3..=5 => Action::Idle1,
            0 => Action::Ready,
            _ => {
                self.action = Action::Ready;
                // Random facings advance counterclockwise from north.
                return Some((8 - rng.range(0..=7) as i32) & 7);
            }
        };
        None
    }
}

impl Battle {
    /// Bind before the opening orders. Later ability refreshes must not
    /// restart the animation or move a previously scheduled visit.
    pub fn configure_sentry_idle(&mut self, id: u32, period_q16: u32) {
        if !self.campaign || self.tick != 0 {
            return;
        }
        let Some(i) = self.index_of(id) else { return };
        if self.units[i].kind == KIND_INFANTRY {
            self.agents[i].motion.jet_leg.idle = Some(Clock {
                period_q16,
                // The opening visit establishes Guard. The first repeat can
                // perform an idle action, even with a one-tick mission rate.
                due: 2,
                start: 0,
                action: Action::Ready,
            });
        }
    }

    pub(super) fn visit_sentry_idle(&mut self, i: usize) {
        let agent = &mut self.agents[i];
        if agent.order != Order::Idle || agent.motion.air_height != 0 || agent.move_cooldown != 0 {
            return;
        }
        let Some(clock) = agent.motion.jet_leg.idle.as_mut() else {
            return;
        };
        if let Some(octant) = clock.visit(self.tick, &mut self.scenario_rng) {
            let unit = self.units[i];
            self.script_force_facing(unit.side, &[unit.id], octant);
        }
    }

    /// Slot 0 is Ready, 1 and 2 are the authored idle sequences. A missing
    /// value means this unit has no active ground sentry mission.
    pub fn sentry_idle(&self, id: u32) -> Option<(u8, u32)> {
        let i = self.index_of(id)?;
        let agent = &self.agents[i];
        if !agent.motion.parked_guard || agent.motion.air_height != 0 || self.units[i].hp <= 0 {
            return None;
        }
        let clock = agent.motion.jet_leg.idle?;
        if agent.order != Order::Idle
            || agent.sleeping
            || agent.hunting
            || agent.scan.firing_at_id != 0
        {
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
                due: 2,
                start: 0,
                action: Action::Ready,
            };
            let before = rng.clone();
            assert_eq!(clock.visit(1, &mut rng), None);
            assert_eq!(rng, before);
            let now = 27 + rng.range(0..=2);
            assert_eq!(clock.visit(now, &mut rng), facing);
            assert_eq!(clock.action, expected);
            assert_eq!(rng.range(0..=2), next);
            let after = rng.clone();
            assert_eq!(clock.visit(clock.due - 1, &mut rng), None);
            assert_eq!(rng, after);
            let due = clock.due;
            clock.visit(due, &mut rng);
            assert_eq!(clock.start, due);
            assert_ne!(rng, after);
        }
    }
}
