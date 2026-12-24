//! A player-directed walk owns a mission deadline as well as a stride.
//! Navigation survives the reservation of the last spot until the body lands.

use super::{Battle, Order, maneuvers::Maneuver};

impl Battle {
    pub(super) fn start_move_maneuver(&mut self, ui: usize, ordinary: bool) {
        self.ground_path.discard_detour(self.units[ui].id);
        // Vehicles, workers, approaches and unscaled simulations have separate
        // mission owners. Only a typed ground walk takes over the visit clock.
        let timed = ordinary
            && self.ground_move_ticks.is_some()
            && !self.agents[ui].worker
            && self.is_walking_infantry(ui);
        let a = &mut self.agents[ui];
        if !timed {
            a.maneuver = Maneuver::None;
            return;
        }
        // Changing destination mid-stride keeps both the existing reservation
        // and the deadline of the running Move mission.
        if a.maneuver != Maneuver::WalkMove {
            a.scan.visit = self.tick.saturating_add(1);
            a.maneuver = Maneuver::WalkMove;
        }
    }

    /// Run next to the locomotor, before this walker chooses its next spot.
    /// While the mission sleeps, the locomotor still advances every update.
    pub(super) fn visit_walk_move(&mut self, ui: usize) {
        let a = &self.agents[ui];
        let Order::Move { x, y } = a.order else {
            return;
        };
        if a.ingress_visit != 0 || !self.is_walking_infantry(ui) {
            self.agents[ui].maneuver = Maneuver::None;
            return;
        }
        if a.move_cooldown == 0 && (self.units[ui].x, self.units[ui].y) == (x, y) {
            self.agents[ui].order = Order::Idle;
            self.agents[ui].path_outside = false;
            self.clear_maneuver(ui);
            return;
        }
        if self.tick >= a.scan.visit
            && let Some(period) = self.ground_move_ticks
        {
            let interval = self.next_mission_interval(period);
            self.agents[ui].scan.visit = self.tick.saturating_add(interval);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_INFANTRY, KIND_TANK, LocomotorKind, SIDE_PLAYER, Unit, UnitSpec};
    use crate::time::scenario::ScenarioRng;
    use alloc::vec;

    fn walkers(n: u32) -> Battle {
        let units = (1..=n)
            .map(|id| Unit {
                id,
                side: SIDE_PLAYER,
                kind: KIND_INFANTRY,
                x: 1,
                y: id as i32,
                hp: 100,
            })
            .collect();
        let mut b = Battle::new(10, 6, units, vec![false; 60]);
        b.set_campaign(true);
        b.set_ground_move_ticks(14);
        b.scenario_rng = ScenarioRng::new(3);
        for id in 1..=n {
            assert!(b.configure(
                id,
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
            assert!(b.configure_locomotor(id, LocomotorKind::Foot));
            assert!(b.configure_motion(id, 100));
            b.scenario_ground_guard(id, 26);
        }
        b.seed_infantry_spots(&(1..=n).map(|id| (id, 1)).collect::<alloc::vec::Vec<_>>());
        b
    }

    #[test]
    fn each_move_visit_precedes_its_own_spot_choice() {
        let mut b = walkers(3);
        let mut rng = b.scenario_rng.clone();
        for id in [3, 1, 2] {
            assert_eq!(b.order_move(&[id], 8, id as i32, false), 1);
        }
        assert_eq!(b.scenario_rng, rng);
        b.tick();
        for i in 0..3 {
            let due = 1 + 14 + rng.range(0..=2);
            let spot = [2, 2, 3, 4][rng.range(0..=3) as usize];
            assert_eq!(b.agents[i].scan.visit, due);
            assert_eq!(b.unit_sub_cell(i as u32 + 1), Some(spot));
            assert!(b.agents[i].ground_guard.is_some());
        }
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn retarget_preserves_the_live_stride_and_visit_during_motion() {
        let mut b = walkers(1);
        b.set_ground_move_ticks(4);
        assert_eq!(b.order_move(&[1], 8, 1, false), 1);
        b.tick();
        let landing = b.agents[0].motion.walk_arrival;
        let due = b.agents[0].scan.visit;
        let mut rng = b.scenario_rng.clone();
        b.tick();
        let point = b.surface_position(1);
        let spot = b.unit_sub_cell(1);
        assert_eq!(b.order_move(&[1], 1, 4, false), 1);
        assert_eq!(b.surface_position(1), point);
        assert_eq!(b.agents[0].scan.visit, due);
        assert!(due < landing);
        while b.tick < due - 1 {
            b.tick();
        }
        assert_eq!(b.scenario_rng, rng);
        b.tick();
        assert_eq!(b.agents[0].scan.visit, due + 4 + rng.range(0..=2));
        assert_eq!(b.agents[0].motion.walk_arrival, landing);
        assert_eq!(b.unit_sub_cell(1), spot);
        assert_ne!(b.surface_position(1), point);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn last_reservation_keeps_navigation_until_arrival_then_resumes_guard() {
        let mut b = walkers(1);
        b.seed_infantry_spots(&[(1, 2)]);
        assert_eq!(b.order_move(&[1], 2, 1, false), 1);
        b.tick();
        assert_eq!(b.units[0].x, 2);
        let arrival = b.agents[0].motion.walk_arrival;
        assert!(arrival > b.tick);
        while b.tick < arrival {
            assert_eq!(b.agents[0].order, Order::Move { x: 2, y: 1 });
            assert!(b.player_order_target(1).is_some());
            b.tick();
        }
        assert_eq!(b.agents[0].order, Order::Idle);
        assert_eq!(b.agents[0].maneuver, Maneuver::None);
        assert_eq!(b.player_order_target(1), None);
        assert_eq!(b.agents[0].scan.visit, arrival + 1);
        let mut rng = b.scenario_rng.clone();
        b.tick();
        assert_eq!(b.agents[0].scan.visit, b.tick + 26 + rng.range(0..=2));
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn stop_and_internal_moves_release_the_walk_mission() {
        let mut b = walkers(1);
        assert_eq!(b.order_move(&[1], 8, 1, false), 1);
        b.tick();
        b.stop(&[1]);
        assert_eq!(b.agents[0].maneuver, Maneuver::None);
        assert_eq!(b.agents[0].scan.visit, b.tick + 1);
        b.move_to(&[1], 2, 3);
        assert_eq!(b.agents[0].maneuver, Maneuver::None);
    }

    #[test]
    fn vehicle_uses_only_its_existing_move_timer() {
        let mut b = walkers(1);
        b.units[0].kind = KIND_TANK;
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        let mut rng = b.scenario_rng.clone();
        assert_eq!(b.order_move(&[1], 8, 1, false), 1);
        assert_eq!(b.agents[0].maneuver, Maneuver::None);
        b.tick();
        assert_eq!(b.agents[0].scan.visit, 1 + 14 + rng.range(0..=2));
        assert_eq!(b.scenario_rng, rng);
    }
}
