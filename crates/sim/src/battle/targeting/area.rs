//! Area sentries acquire around a fixed post and close with a contact using
//! the selected weapon. A longer scanning range never changes weapon reach.
use super::super::{
    Battle, KIND_BASE, MOBILITY_FLY, Order, SIDE_ENEMY, SIDE_PLAYER, maneuvers::Maneuver,
};

#[derive(Clone, Copy)]
pub(super) struct Search<'a> {
    pub explored: Option<&'a dyn Fn(u8, i32, i32) -> bool>,
    pub post: (i32, i32),
    pub radius: i32,
    /// The connected ground that the sentry stands on. It leaves its post for
    /// a contact, so it ignores contacts on other ground, except aircraft.
    pub island: Option<u16>,
}

impl Search<'_> {
    pub(super) fn rings(self) -> u16 {
        (self.radius / 256) as u16
    }
}

impl Battle {
    /// An idle unit stands guard. `DefaultToGuardArea=yes` makes that an area
    /// guard. In a mission this also covers units that the map did not place
    /// on guard, such as reinforcements after their script has ended.
    pub(in crate::battle) fn resume_default_watch(&mut self, i: usize) {
        let a = &self.agents[i];
        if a.ground_guard.is_some()
            || a.order != Order::Idle
            || a.maneuver != Maneuver::None
            || a.worker
            || a.sleeping
            || a.hunting
            || a.move_cooldown != 0
            || a.mobility == MOBILITY_FLY
            || self.units[i].kind == KIND_BASE
            || self.units[i].in_parasite_limbo()
            || self.guard_unavailable(i)
            || self.factory_delivering(i)
        {
            return;
        }
        if self.abilities.rows[i].guard_area {
            self.begin_area_watch(i, self.tick);
        } else if self.campaign
            && self.commanded_by_person(i)
            && let Some(rate) = self.infantry_guard_ticks
        {
            let id = self.units[i].id;
            self.scenario_ground_guard(id, rate);
        }
    }

    pub(in crate::battle) fn interrupt_watch(&mut self, i: usize) {
        if self.abilities.rows.get(i).is_some_and(|r| r.guard_area) {
            self.agents[i].ground_guard = None;
            self.set_sentry_post(i, None);
        } else if self.is_area_watch(i) {
            self.leave_sentry_post(i);
        }
    }

    fn area_search<'a>(
        &mut self,
        i: usize,
        post: (i32, i32),
        explored: &'a dyn Fn(u8, i32, i32) -> bool,
    ) -> Search<'a> {
        let u = self.units[i];
        let island = if self.agents[i].mobility == MOBILITY_FLY {
            None
        } else {
            self.island_id(u.x, u.y, self.unit_on_bridge(u.id), u.id)
        };
        let a = &self.agents[i];
        let range = if a.guard_range_256 > 0 {
            a.guard_range_256
        } else if let Some(spec) = a.spec {
            spec.range_256
                .max(spec.secondary.map_or(0, |s| s.range_256))
        } else {
            super::kind_stats(self.units[i].kind).range * 256
        };
        Search {
            explored: (!self.computer_controlled(i)).then_some(explored),
            post,
            radius: range.saturating_mul(2).clamp(0, 16 * 256),
            island,
        }
    }

    pub(super) fn visit_area_watch(
        &mut self,
        i: usize,
        post: (i32, i32),
        rate: u32,
        explored: &dyn Fn(u8, i32, i32) -> bool,
    ) {
        if self.units[i].in_parasite_limbo() {
            return;
        }
        let search = self.area_search(i, post, explored);
        let unit = self.units[i];
        let agent = &self.agents[i];
        let dx = i64::from(unit.x - post.0) * 256;
        let dy = i64::from(unit.y - post.1) * 256;
        let leash = i64::from(search.radius) * 11 / 10;
        if agent.maneuver == Maneuver::None
            && agent.move_cooldown == 0
            && dx * dx + dy * dy > leash * leash
            && search.radius > 0
            && !self.is_braced(i)
        {
            let a = &mut self.agents[i];
            a.scan.ordered();
            a.firing_goal = None;
            a.maneuver = Maneuver::GuardMove;
            a.order = Order::Move {
                x: post.0,
                y: post.1,
            };
        } else if let Order::Guard { target } = agent.order {
            if !self.index_of(target).is_some_and(|ti| {
                self.units[ti].hp > 0
                    && (self.combat_may_target(i, ti) || self.answers_fire(i, ti))
                    && self.tracked_target_visible(i, ti)
                    && self.can_engage_target(i, ti)
            }) {
                self.agents[i].order = Order::Idle;
                self.agents[i].firing_goal = None;
                self.agents[i].scan.lost(self.tick, &mut self.scenario_rng);
            }
        }
        let a = &self.agents[i];
        if (a.order == Order::Idle || self.walking_to_post(i))
            && self.tick >= a.scan.next
            && self.has_weapon(i)
            && !self.refuses_passive_acquire(i)
            && search.radius > 0
        {
            let delay = if self.area_search_ticks == 0 {
                self.targeting_delay
            } else {
                self.area_search_ticks
            };
            self.agents[i]
                .scan
                .schedule(self.tick, delay, &mut self.scenario_rng);
            let side = if unit.side == SIDE_PLAYER {
                SIDE_ENEMY
            } else {
                SIDE_PLAYER
            };
            if let Some(target) = super::acquire(self, i, side, Some(search)) {
                // The foot locomotor already visited this step. A new contact
                // can start firing now but cannot reserve a stride until the next step.
                self.agents[i].walk_visited = self.is_walking_infantry(i);
                self.agents[i].order = Order::Guard { target };
                self.agents[i].maneuver = Maneuver::None;
                self.agents[i].firing_goal = None;
            }
        }
        let mut delay = rate.saturating_add(self.scenario_rng.range(1..=5));
        let a = &self.agents[i];
        if let Order::Guard { target } = a.order
            && (a.close_range || a.spec.is_some_and(|s| s.range_256 <= 2 * 256))
            && let Some(ti) = self.index_of(target)
        {
            let reach = self.vehicle_reach(i, ti);
            if reach.within_horizontal(3 * 256) && !reach.within_horizontal(256 * 11 / 10) {
                delay /= 6;
            }
        }
        self.agents[i].scan.visit = self.tick.saturating_add(delay.max(1));
    }

    pub(in crate::battle) fn area_destination(
        &mut self,
        i: usize,
        ti: usize,
    ) -> Option<(i32, i32)> {
        let row = &self.abilities.rows[i];
        // A player patrol may pursue. Computer patrols also honour
        // CanApproachTarget when the target requires locomotion.
        if (row.hold_distance && self.computer_controlled(i)) || !self.tracked_target_visible(i, ti)
        {
            self.release_weapon_contact(i);
            return None;
        }
        let fixed = row.fixed_approach;
        if fixed && let Some((x, y)) = self.agents[i].firing_goal {
            let goal = (i32::from(x), i32::from(y));
            if goal != (self.units[i].x, self.units[i].y) {
                return Some(goal);
            }
            self.release_weapon_contact(i);
            return None;
        }
        let held = self.agents[i].firing_goal;
        let goal = self.ordered_firing_destination(i, ti)?;
        let sought = self.agents[i].firing_goal;
        if sought.is_some() && sought != held && !self.fires_from_cell(i, ti, goal) {
            // No open cell lets it fire. It gives the contact up and closes in
            // as far as it can, and its search goes on meanwhile.
            self.release_weapon_contact(i);
            let a = &mut self.agents[i];
            a.firing_goal = None;
            a.order = Order::Move {
                x: goal.0,
                y: goal.1,
            };
            a.maneuver = Maneuver::GuardMove;
            a.path_outside = false;
            return None;
        }
        if fixed {
            self.agents[i].firing_goal = Some((goal.0.try_into().ok()?, goal.1.try_into().ok()?));
        }
        Some(goal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_INFANTRY, LocomotorKind, TARGETS_GROUND, Unit, UnitSpec, WeaponSpec};
    use alloc::vec;

    fn patrol(distance: i32) -> Battle {
        let unit = |id, side, x| Unit {
            id,
            side,
            kind: KIND_INFANTRY,
            x,
            y: 2,
            hp: 100,
        };
        let mut b = Battle::new(
            20,
            5,
            vec![unit(1, SIDE_PLAYER, 2), unit(2, SIDE_ENEMY, 2 + distance)],
            vec![false; 100],
        );
        b.seed_scenario(3);
        b.set_passive_search(27, None);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 384,
                damage: 10,
                rof: 30,
                speed: 6,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(WeaponSpec {
                    targets: 0,
                    range_256: 1280,
                    damage: 99,
                    rof: 1,
                    verses: [1000; 11]
                }),
            }
        ));
        assert!(b.configure_locomotor(1, LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        b.abilities.rows[0].guard_area = true;
        b.agents[0].ballistics[0].cell_rangefinding = true;
        b.tick = 48;
        b.resume_default_watch(0);
        b
    }

    fn health(b: &Battle, id: u32) -> i32 {
        b.index_of(id).map_or(0, |i| b.units[i].hp)
    }

    #[test]
    fn an_area_guard_leaves_enemies_on_other_ground_alone() {
        use crate::map::terrain::{Grid, LandKind};
        for river in [true, false] {
            let mut b = patrol(2);
            // The whole river is within the reach of the weapon.
            let spec = b.agents[0].spec.as_mut().unwrap();
            spec.range_256 = 3 * 256;
            spec.secondary = None;
            let mut grid = Grid::default();
            grid.resize(20, 5);
            if river {
                for y in 0..5 {
                    grid.cells_mut()[y * 20 + 3].land = LandKind::Water;
                }
            }
            assert!(b.bind_terrain(grid));
            for _ in 0..90 {
                b.tick();
            }
            assert_eq!(health(&b, 2) == 100, river);
            if river {
                assert_eq!(b.agents[0].order, Order::Idle);
                // The first one to land is a target.
                (b.units[1].x, b.units[1].y) = (1, 3);
                b.rebuild_occupancy();
                for _ in 0..60 {
                    b.tick();
                }
                assert!(health(&b, 2) < 100);
            }
        }
    }

    #[test]
    fn an_area_guard_gives_up_a_target_that_offers_no_firing_position() {
        let mut b = patrol(2);
        b.agents[0].spec.as_mut().unwrap().secondary = None;
        let mut units = b.units.clone();
        // Scenery takes every cell from which the weapon reaches the target.
        for n in (0..9).filter(|&n| n != 4) {
            units.push(Unit {
                id: 10 + n as u32,
                side: crate::battle::SIDE_NEUTRAL,
                kind: KIND_BASE,
                x: 3 + n % 3,
                y: 1 + n / 3,
                hp: 100,
            });
        }
        let mut other = Battle::new(20, 5, units, vec![false; 100]);
        other.seed_scenario(3);
        other.set_passive_search(27, None);
        assert!(other.configure(1, b.agents[0].spec.unwrap()));
        assert!(other.configure_locomotor(1, LocomotorKind::Foot));
        assert!(other.configure_motion(1, 100));
        other.abilities.rows[0].guard_area = true;
        other.agents[0].ballistics[0].cell_rangefinding = true;
        let mut b = other;
        let mut released = false;
        for _ in 0..200 {
            b.tick();
            assert!((b.units[0].x - 2).abs() <= 4, "it stays near its post");
            released |= matches!(b.agents[0].order, Order::Move { x, y } if (x, y) != (2, 2))
                && b.walking_to_post(0);
        }
        assert_eq!(health(&b, 2), 100);
        assert!(released);
    }

    #[test]
    fn a_mission_unit_without_a_placed_guard_watches_its_surroundings() {
        for (guards, scripted, found) in [
            (true, false, true),
            (false, false, false),
            (true, true, false),
        ] {
            let mut b = patrol(1);
            b.set_campaign(true);
            assert!(b.configure(
                2,
                UnitSpec {
                    damage: 0,
                    targets: 0,
                    secondary: None,
                    ..b.agents[0].spec.unwrap()
                }
            ));
            b.abilities.rows[0].guard_area = false;
            b.agents[0].ground_guard = None;
            if guards {
                b.set_infantry_guard_ticks(26, 40, 5, 36);
            }
            if scripted {
                b.set_script_members(&[1]);
            }
            for _ in 0..60 {
                b.tick();
            }
            assert_eq!(b.units[1].hp < 100, found, "{guards} {scripted}");
        }
    }

    #[test]
    fn scanner_discovers_without_extending_fire_or_overriding_guard_range() {
        for (distance, override_range, found) in
            [(9, 0, true), (10, 0, false), (3, 2, true), (4, 2, false)]
        {
            let mut b = patrol(distance);
            assert!(b.configure_guard(1, override_range, false));
            b.visit_ground_guard(0);
            assert_eq!(
                b.agents[0].order == Order::Guard { target: 2 },
                found,
                "{distance}"
            );
            assert!(!b.in_attack_range(0, 1, distance));
            assert_eq!(b.select_engage_weapon(0, 1).unwrap().0, 0);
        }
    }

    #[test]
    fn area_scan_respects_exploration_and_computer_control() {
        for (human, revealed, found) in [
            (true, false, false),
            (false, false, true),
            (true, true, true),
        ] {
            let mut b = patrol(3);
            if !human {
                b.units[0].side = SIDE_ENEMY;
                b.units[1].side = SIDE_PLAYER;
            }
            b.visit_ground_guard_with_sight(0, &|_, x, y| revealed && (x, y) == (5, 2));
            assert_eq!(b.agents[0].order == Order::Guard { target: 2 }, found);
        }
    }

    #[test]
    fn stop_keeps_an_authored_local_post_but_finishing_move_starts_a_new_patrol() {
        let mut b = patrol(3);
        b.scenario_ground_guard(1, 26);
        b.stop(&[1]);
        b.resume_default_watch(0);
        assert!(!b.is_area_watch(0));
        b.agents[0].order = Order::Move { x: 4, y: 2 };
        b.stop(&[1]);
        b.resume_default_watch(0);
        assert!(b.is_area_watch(0));
    }

    #[test]
    fn fractional_patrol_radius_is_doubled_before_rounding_to_search_rings() {
        let mut b = patrol(4);
        assert!(b.configure_guard_256(1, 640, false));
        b.visit_ground_guard(0);
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        assert!(b.agents[0].walk_visited);
        b.agents[0].walk_visited = false;
        b.abilities.rows[0].hold_distance = true;
        assert!(b.area_destination(0, 1).is_some());
        b.units[0].side = SIDE_ENEMY;
        b.units[1].side = SIDE_PLAYER;
        assert!(b.area_destination(0, 1).is_none());
    }

    #[test]
    fn reserving_a_firing_cell_does_not_finish_the_stride() {
        let mut b = patrol(1);
        b.agents[0].move_cooldown = 1;
        assert!(!b.in_attack_range(0, 1, 1));
        b.agents[0].move_cooldown = 0;
        assert!(b.in_attack_range(0, 1, 1));
    }
}
