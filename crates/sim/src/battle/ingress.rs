//! Infantry approach missions run on a deadline independent of stride length.
//! Their first visit precedes the first spot reservation. The landing itself
//! is settled by boarding, engineers or garrison on the ordinary movement tick.

use super::Battle;

impl Battle {
    pub fn set_ingress_ticks(&mut self, capture: u32, enter: u32) {
        self.capture_ticks = capture;
        self.enter_ticks = enter;
    }

    pub(super) fn begin_ingress(&mut self, ui: usize) {
        self.agents[ui].ingress_visit = if self.is_walking_infantry(ui) {
            self.tick.saturating_add(1)
        } else {
            0
        };
    }

    /// Invalid reservations are released by the normal settlement pass.
    /// Skip movement as well as the timer draw on the rejection tick.
    pub(super) fn visit_ingress(&mut self, ui: usize) -> bool {
        let agent = &self.agents[ui];
        if self.tick < agent.ingress_visit {
            return true;
        }
        let (valid, period) = if let Some(target) = agent.engineer_target {
            (self.engineer_visit_valid(ui, target), self.capture_ticks)
        } else if let Some(target) = agent.garrison_target {
            (
                self.pending_shelter(ui, target).is_some(),
                self.capture_ticks,
            )
        } else if let Some(target) = agent.facility_ingress {
            (
                self.index_of(target).is_some_and(|ti| {
                    self.units[ti].hp > 0 && self.units[ti].side == self.units[ui].side
                }),
                self.enter_ticks,
            )
        } else if let Some(valid) = self.pending_board_visit(ui) {
            (valid, self.enter_ticks)
        } else {
            // A scripted replacement may clear the old approach directly.
            self.agents[ui].ingress_visit = 0;
            return true;
        };
        if !valid {
            return false;
        }
        let interval = self.next_mission_interval(period);
        self.agents[ui].ingress_visit = self.tick.saturating_add(interval);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, LocomotorKind, Quarters, SIDE_ENEMY,
        SIDE_NEUTRAL, SIDE_PLAYER, Unit, UnitSpec, default_hp,
    };
    use alloc::vec;

    #[derive(Clone, Copy, Debug)]
    enum Action {
        Capture,
        Repair,
        Spy,
        Garrison,
        Board,
    }

    fn pending(action: Action, initial: u8, draws: usize) -> Battle {
        pending_from(action, initial, draws, 6)
    }

    fn pending_from(action: Action, initial: u8, draws: usize, x: i32) -> Battle {
        let (side, kind) = match action {
            Action::Board => (SIDE_PLAYER, KIND_TANK),
            Action::Capture | Action::Garrison => (SIDE_NEUTRAL, KIND_BASE),
            Action::Repair => (SIDE_PLAYER, KIND_BASE),
            Action::Spy => (SIDE_ENEMY, KIND_BASE),
        };
        let mut b = Battle::new(
            8,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x,
                    y: 1,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side,
                    kind,
                    x: 1,
                    y: 1,
                    hp: default_hp(kind),
                },
            ],
            vec![false; 32],
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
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
        b.seed_infantry_spots(&[(1, initial)]);
        b.seed_scenario(3);
        for _ in 0..draws {
            b.scenario_rng.next_u32();
        }
        let before = b.scenario_rng.clone();
        match action {
            Action::Capture => {
                b.agents[0].special.engineer = true;
                b.agents[1].special.capturable = true;
                assert!(b.capture(1, 2));
            }
            Action::Repair => {
                b.agents[0].special.engineer = true;
                b.units[1].hp -= 1;
                assert!(b.configure_quarters(
                    2,
                    Quarters {
                        repairable: true,
                        ..Default::default()
                    }
                ));
                assert!(b.repair_building(1, 2));
            }
            Action::Spy => {
                assert!(b.configure_quarters(
                    1,
                    Quarters {
                        infiltrate: true,
                        ..Default::default()
                    }
                ));
                assert!(b.configure_quarters(
                    2,
                    Quarters {
                        spyable: true,
                        ..Default::default()
                    }
                ));
                assert!(b.infiltrate(1, 2));
            }
            Action::Garrison => {
                assert!(b.configure_quarters(
                    1,
                    Quarters {
                        occupier: true,
                        ..Default::default()
                    }
                ));
                assert!(b.configure_quarters(
                    2,
                    Quarters {
                        capacity: 2,
                        ..Default::default()
                    }
                ));
                assert!(b.garrison(&[1], 2));
            }
            Action::Board => assert!(b.board(&[(1, 1)], 2, 2, 1)),
        }
        assert_eq!(b.scenario_rng, before);
        assert_eq!(b.agents[0].ingress_visit, 1);
        b
    }

    #[test]
    fn capture_and_guard_deadlines_follow_the_placed_object_order() {
        for order in [[1, 3], [3, 1]] {
            let mut b = pending(Action::Capture, 2, 0);
            assert!(b.reinforce(Unit {
                id: 3,
                side: SIDE_PLAYER,
                kind: KIND_INFANTRY,
                x: 6,
                y: 3,
                hp: 100,
            }));
            assert!(b.configure(3, b.agents[0].spec.unwrap()));
            assert!(b.configure_locomotor(3, LocomotorKind::Foot));
            assert!(b.configure_motion(3, 100));
            b.scenario_ground_guard(3, 26);
            b.configure_ground_hunt(14, 1, &order.map(|id| (id, 0)));
            b.set_ingress_ticks(14, 14);
            b.agents[0].move_cooldown = 3;
            b.agents[2].scan.visit = 1;

            b.seed_scenario(3);
            let mut expected = b.scenario_rng.clone();
            let first = expected.range(0..=2);
            let second = expected.range(0..=2);
            assert_ne!(first, second);
            b.tick = 1;
            b.tick_hunters(&|_, _, _| true);
            b.update_maneuvers(&|_, _, _| true);
            b.resolve_movement();
            let (capture, guard) = if order[0] == 1 {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(b.agents[0].ingress_visit, 1 + 14 + capture);
            assert_eq!(b.agents[2].scan.visit, 1 + 26 + guard);
            assert_eq!(b.scenario_rng, expected);
        }
    }

    #[test]
    fn boarding_the_neighbor_keeps_the_departure_offset_until_embarkation() {
        for spot in [0, 2, 3, 4] {
            let mut b = pending_from(Action::Board, spot, 466, 2);
            let origin = b.surface_position(1).unwrap().0;
            b.tick();
            assert_eq!(b.surface_position(1).unwrap().0, origin);
            assert_eq!(b.unit_sub_cell(1), Some(spot));
            for step in 1..=24 {
                b.tick();
                let pos = b.surface_position(1).unwrap().0;
                assert_eq!(pos[0], origin[0] - 10 * step);
                assert_eq!(pos[1], origin[1]);
                assert!(!b.is_carried(1));
            }
            b.tick();
            assert!(b.is_carried(1));
        }
    }

    #[test]
    fn first_visit_precedes_the_spot_draw_and_preserves_established_spots() {
        use Action::*;
        // Independent seed-3 samples at the start of the first active visit.
        // Cursor, previous slot, destination slot, visit duration, words consumed.
        for (action, cursor, from, to, delay, count) in [
            (Capture, 309, 0, 3, 15, 3),
            (Repair, 273, 0, 2, 15, 3),
            (Garrison, 262, 0, 2, 15, 4),
            (Board, 466, 0, 4, 15, 2),
            (Spy, 383, 0, 4, 15, 2),
            (Capture, 273, 3, 3, 15, 2),
            (Garrison, 231, 2, 2, 14, 1),
        ] {
            let mut b = pending(action, from, cursor);
            let mut expected = b.scenario_rng.clone();
            for _ in 0..count {
                expected.next_u32();
            }
            b.tick = 1;
            b.resolve_movement();
            assert_eq!(b.unit_sub_cell(1), Some(to), "{action:?}");
            assert_eq!(b.agents[0].ingress_visit, 1 + delay, "{action:?}");
            assert_eq!(b.scenario_rng, expected, "{action:?}");
        }
    }

    #[test]
    fn capture_and_enter_revisit_mid_stride_only_when_due() {
        for (action, period) in [(Action::Garrison, 3), (Action::Board, 7)] {
            let mut b = pending(action, 2, 231);
            b.set_ingress_ticks(3, 7);
            let mut expected = b.scenario_rng.clone();
            let mut due = 1;
            for t in 1..=18 {
                if t == due {
                    due += period + expected.range(0..=2);
                }
                b.tick();
                assert_eq!(b.agents[0].ingress_visit, due);
                assert_eq!(b.scenario_rng, expected);
            }
            assert_eq!(b.units[0].x, 5);
        }
    }

    #[test]
    fn cancelled_replaced_or_invalid_orders_cannot_spend_a_visit() {
        for action in [
            Action::Capture,
            Action::Repair,
            Action::Spy,
            Action::Garrison,
            Action::Board,
        ] {
            for interrupt in 0..3 {
                let mut b = pending(action, 2, 231);
                let before = b.scenario_rng.clone();
                match interrupt {
                    0 => b.stop(&[1]),
                    1 => b.move_to(&[1], 6, 2),
                    _ => b.units[1].hp = 0,
                }
                b.tick = 1;
                b.resolve_movement();
                b.tick_boarding();
                b.tick_engineers();
                b.tick_garrisons();
                assert_eq!(b.scenario_rng, before, "{action:?} {interrupt}");
                assert_eq!(b.agents[0].ingress_visit, 0);
                if interrupt == 1 {
                    assert_eq!((b.units[0].x, b.units[0].y), (6, 2));
                }
            }
        }
    }

    #[test]
    fn a_revoked_seat_cannot_draw_again_on_its_deadline() {
        let mut b = pending(Action::Board, 2, 231);
        b.tick();
        let before = b.scenario_rng.clone();
        let due = b.agents[0].ingress_visit;
        assert_eq!(due, 15);
        for _ in 2..due {
            b.tick();
        }
        b.units[1].x = 2;
        b.tick();
        assert_eq!(b.agents[0].ingress_visit, 0);
        assert_eq!(b.scenario_rng, before);
        assert!(!b.is_carried(1));
    }
}
