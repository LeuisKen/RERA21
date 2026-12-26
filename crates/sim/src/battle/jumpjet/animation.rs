//! The suit keeps a local action clock. Flight and hover can refer to the
//! same artwork with different frame periods.
use super::{Battle, JumpjetProfile, KIND_INFANTRY};

const HOVER_FRAME_TICKS: u32 = 3;

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::battle) enum FlightAction {
    #[default]
    Ground,
    Hover(u32),
    Fly(u32),
    Firing {
        started: u32,
        until: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{SIDE_PLAYER, Unit, jumpjet::tests::craft};
    use alloc::vec;

    #[test]
    fn hover_and_flight_own_their_clock_and_the_firing_tail_returns_to_hover() {
        let unit = Unit {
            id: 1,
            kind: KIND_INFANTRY,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 100,
        };
        let mut b = Battle::new(3, 3, vec![unit], vec![false; 9]);
        let profile = JumpjetProfile {
            balloon_hover: true,
            ..craft()
        };
        assert!(b.configure_jumpjet(1, profile));
        assert_eq!(b.flight_infantry_pose(1), None);
        for (tick, speed, expected) in [
            (55, 0, (false, 0)),
            (57, 0, (false, 0)),
            (58, 0, (false, 1)),
            (72, 10, (false, 5)),
            (73, 12, (false, 0)),
            (79, 24, (false, 2)),
            (80, 26, (true, 0)),
            (82, 25, (true, 2)),
            (83, 22, (false, 0)),
            (86, 13, (false, 1)),
        ] {
            b.tick = tick;
            let m = &mut b.agents[0].motion;
            m.air_height = 500;
            m.jet_leg.cruise = profile.speed;
            m.jet_leg.velocity = speed;
            b.advance_infantry_action(0, profile);
            assert_eq!(b.flight_infantry_pose(1), Some(expected));
            assert_eq!(b.flight_infantry_pose(1), Some(expected));
        }
        b.tick = 94;
        b.release_infantry_action(0);
        for tick in 94..=101 {
            b.tick = tick;
            b.advance_infantry_action(0, profile);
            if tick < 98 {
                assert_eq!(b.infantry_fire_frame(1), Some((tick - 92) as u16));
                assert_eq!(b.infantry_fire_stage(1), None);
            } else {
                assert_eq!(b.infantry_fire_stage(1), None);
                assert_eq!(b.flight_infantry_pose(1), Some((false, (tick - 98) / 3)));
            }
        }
    }

    #[test]
    fn movement_restarts_expired_hover_but_keeps_an_unfinished_strip() {
        let unit = Unit {
            id: 1,
            kind: KIND_INFANTRY,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 100,
        };
        let mut b = Battle::new(3, 3, vec![unit], vec![false; 9]);
        let profile = JumpjetProfile {
            balloon_hover: true,
            ..craft()
        };
        assert!(b.configure_jumpjet(1, profile));
        for (tick, speed, expected) in [
            (98, 0, 0),
            (116, 0, 6),
            (119, 0, 7),
            (120, 2, 7),
            (121, 4, 0),
            (123, 6, 0),
            (124, 8, 1),
            (130, 0, 3),
            (134, 2, 4),
            (135, 4, 4),
            (138, 6, 5),
            (139, 3, 6),
            (140, 4, 0),
        ] {
            b.tick = tick;
            let m = &mut b.agents[0].motion;
            m.air_height = profile.height;
            m.jet_leg.cruise = profile.speed;
            m.jet_leg.velocity = speed;
            b.advance_infantry_action(0, profile);
            assert_eq!(
                b.flight_infantry_pose(1),
                Some((false, expected)),
                "tick {tick}"
            );
        }
    }

    #[test]
    fn hover_uses_its_own_strip_length_and_keeps_time_when_unspecified() {
        for (frames, expected) in [(0, 5), (5, 0), (6, 5)] {
            let unit = Unit {
                id: 1,
                kind: KIND_INFANTRY,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 100,
            };
            let mut b = Battle::new(3, 3, vec![unit], vec![false; 9]);
            let profile = JumpjetProfile {
                hover_frames: frames,
                balloon_hover: true,
                ..craft()
            };
            assert!(b.configure_jumpjet(1, profile));
            let m = &mut b.agents[0].motion;
            m.air_height = profile.height;
            m.jet_leg.cruise = profile.speed;
            m.jet_leg.velocity = 6;
            for tick in 1..=16 {
                b.tick = tick;
                b.advance_infantry_action(0, profile);
            }
            assert_eq!(b.flight_infantry_pose(1), Some((false, expected)));
        }
    }
}

impl FlightAction {
    pub(super) fn fire_stage(self, tick: u32) -> Option<u16> {
        match self {
            Self::Firing { started, until } if tick < until => {
                Some(tick.saturating_sub(started) as u16)
            }
            _ => None,
        }
    }
}

impl Battle {
    /// The rendered sequence includes recovery after release. This cannot
    /// delay rearming or extend the combat windup.
    pub fn infantry_fire_frame(&self, id: u32) -> Option<u16> {
        self.infantry_fire_pose(id).map(|(stage, _, _)| stage)
    }

    /// Current firing action as (stage, weapon slot, prone). The flight
    /// action has a single strip independent of the weapon's ground art.
    pub fn infantry_fire_pose(&self, id: u32) -> Option<(u16, u8, bool)> {
        let i = self.index_of(id)?;
        let a = &self.agents[i];
        if a.motion.jet == 0 {
            return self.infantry_windup_at(i);
        }
        if self.units[i].hp <= 0 {
            return None;
        }
        if let Some(frame) = a.motion.flight_action.fire_stage(self.tick) {
            return Some((frame, 0, false));
        }
        if a.scan.fire_at == self.tick && a.motion.air_height > 0 && self.jet_profile(i).speed == 0
        {
            return None;
        }
        self.infantry_windup_at(i)
    }

    /// The first hovering cel is already visible on accepting a destination
    /// on the ground. Its timer starts with the first vertical step.
    pub fn flight_infantry_pose(&self, id: u32) -> Option<(bool, u32)> {
        let i = self.index_of(id)?;
        let m = &self.agents[i].motion;
        if m.jet == 0 || self.units[i].kind != KIND_INFANTRY {
            return None;
        }
        Some(match m.flight_action {
            FlightAction::Hover(start) => {
                (false, self.tick.saturating_sub(start) / HOVER_FRAME_TICKS)
            }
            FlightAction::Fly(start) => (true, self.tick.saturating_sub(start)),
            FlightAction::Firing { .. } => (false, 0),
            FlightAction::Ground
                if m.air_height != 0
                    || m.jet_leg.turn.is_some()
                    || m.guard_station.is_some_and(|s| !s.pending) =>
            {
                (false, 0)
            }
            FlightAction::Ground => return None,
        })
    }

    pub(super) fn advance_infantry_action(&mut self, i: usize, profile: JumpjetProfile) {
        let m = &mut self.agents[i].motion;
        if m.air_height == 0 {
            m.flight_action = FlightAction::Ground;
            return;
        }
        if m.flight_action.fire_stage(self.tick).is_some() {
            return;
        }
        let leg = &m.jet_leg;
        let flying = m.air_height >= profile.height
            && u32::from(leg.velocity) * 5 > u32::from(leg.cruise) * 4;
        match (m.flight_action, flying) {
            (FlightAction::Hover(start), false) => {
                // At rest the counter outlives the strip. Only drawing wraps
                // the cel. Renewing motion restarts an expired action once.
                if profile.hover_frames != 0
                    && leg.infantry_in_motion()
                    && self.tick.saturating_sub(start)
                        >= u32::from(profile.hover_frames) * HOVER_FRAME_TICKS
                {
                    m.flight_action = FlightAction::Hover(self.tick);
                }
            }
            (FlightAction::Fly(_), true) => {}
            (_, true) => m.flight_action = FlightAction::Fly(self.tick),
            (_, false) => m.flight_action = FlightAction::Hover(self.tick),
        }
    }

    pub(super) fn release_infantry_action(&mut self, i: usize) {
        let profile = self.jet_profile(i);
        let tail = profile.fire_frames.saturating_sub(profile.ground_fire_up);
        self.agents[i].motion.flight_action = if profile.speed == 0 || tail == 0 {
            FlightAction::Hover(self.tick)
        } else {
            FlightAction::Firing {
                started: self.tick.saturating_sub(u32::from(profile.ground_fire_up)),
                until: self.tick.saturating_add(u32::from(tail)),
            }
        };
    }
}
