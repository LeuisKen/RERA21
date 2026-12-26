//! Entry checks belong to the start of the transition. A weapon that can
//! fire while concealed does not expose a unit when it acquires a target.
use crate::battle::{
    Battle, KIND_TANK, MOBILITY_FLY, Order, chebyshev, maneuvers::Maneuver,
    motion::loco::LocomotorKind,
};

impl Battle {
    pub(in crate::battle) fn can_start_cloak(&self, i: usize) -> bool {
        if self.agents[i].cooldown != 0 {
            return false;
        }
        let order = self.weapon_order(i);
        if let Order::AttackGround { x, y, .. } = order {
            return !self.in_ground_range(i, x, y);
        }
        if let Order::Guard { target } | Order::Attack { target } = order
            && let Some(ti) = self.index_of(target)
            && self.units[ti].hp > 0
        {
            let (a, t) = (self.units[i], self.units[ti]);
            return !self.in_attack_range(i, ti, chebyshev(a.x, a.y, t.x, t.y));
        }
        true
    }

    /// Becoming invisible gives a computer vehicle a destination, without
    /// issuing a new mission or resetting its existing Guard search clock.
    pub(in crate::battle) fn scatter_after_cloak(&mut self, i: usize) {
        let u = self.units[i];
        let a = &self.agents[i];
        if u.kind != KIND_TANK
            || !self.computer_controlled(i)
            || a.sleeping
            || a.hunting
            || self.is_sticky_watch(i)
            || a.order != Order::Idle
            || a.maneuver != Maneuver::None
            || a.mobility == MOBILITY_FLY
            || a.motion.kind == LocomotorKind::Chrono as u8
            || a.move_cooldown != 0
            || a.ground_handoff
            || self.guard_unavailable(i)
            || !self.unit_mobile(i)
            || !self.body_turn_idle(u.id)
            || self.is_deployed(u.id)
            || self.changing_deployment(i)
            || self.factory_delivering(i)
            || self.facility_contact(u.id)
            || self.boarding_destination(u.id).is_some()
            || self.unit_order_depth(u.id) != 0
            || (a.worker && a.ground_guard.is_none())
        {
            return;
        }

        self.ensure_occupancy();
        let Some((x, y)) =
            self.nearby_ground_destination(i, self.tick.saturating_sub(1), |_, _| true)
        else {
            return;
        };
        let a = &mut self.agents[i];
        a.order = Order::Move { x, y };
        a.maneuver = Maneuver::GuardMove;
        a.path_outside = false;
        // A dive completes after the ordinary movement pass. Admit the
        // new track now so its pivot starts on this simulation step.
        if self.is_ship_drive(i) && self.agents[i].naval.dive_enabled() {
            self.resolve_movers(i..i + 1, false);
            self.invalidate_targeting_index();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        MOBILITY_WATER, NavalProfile, SIDE_ENEMY, SIDE_PLAYER, ShipRules, TARGETS_ALL, Unit,
        UnitAbilityBind, UnitSpec,
    };
    use crate::map::terrain::{Grid, LandKind};
    use alloc::vec;

    fn guard(side: u8, target: (i32, i32)) -> Battle {
        let sentry = Unit {
            id: 1,
            side,
            kind: KIND_TANK,
            x: 7,
            y: 7,
            hp: 100,
        };
        let contact = Unit {
            id: 2,
            side: SIDE_PLAYER,
            x: target.0,
            y: target.1,
            ..sentry
        };
        let mut b = Battle::new(16, 16, vec![sentry, contact], vec![false; 256]);
        b.set_campaign(true);
        let mut grid = Grid::default();
        grid.resize(16, 16);
        for cell in grid.cells_mut() {
            cell.land = LandKind::Water;
            cell.z = 2;
        }
        assert!(b.bind_terrain(grid));
        b.set_surfaces(vec![true; 256], vec![false; 256]);
        for id in [1, 2] {
            assert!(b.set_mobility(id, MOBILITY_WATER));
            assert!(b.configure_naval(
                id,
                NavalProfile {
                    ship: Some(ShipRules::new(true, 30_000, 2_000, 500)),
                    naval: true,
                    floats: true,
                    ..Default::default()
                }
            ));
            assert!(b.configure_locomotor(id, LocomotorKind::Drive));
        }
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 6 * 256,
                damage: 12,
                rof: 8,
                speed: 8,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_dive(1, 1, 9, 18));
        assert!(b.configure_abilities(
            1,
            UnitAbilityBind {
                cloakable: true,
                needs_submerge: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_guard(1, 4, false));
        b.scenario_ground_guard(1, 27);
        b.set_passive_search(27, None);
        b
    }

    fn advance_cloak(b: &mut Battle, steps: u32) {
        for _ in 0..steps {
            b.tick += 1;
            b.tick_abilities();
            b.tick_dives();
        }
    }

    #[test]
    fn guard_contact_does_not_cancel_the_pivot_before_a_crossing() {
        let mut b = guard(SIDE_ENEMY, (5, 9));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 2 * 45));
        assert!(b.seed_body_yaw(1, 0));
        advance_cloak(&mut b, 6);
        let next = b.agents[0].order;
        assert_eq!(next, Order::Move { x: 8, y: 8 });
        for _ in 0..40 {
            b.tick += 1;
            b.resolve_movement();
        }
        assert!(!b.agents[0].motion.sail.underway());
        b.visit_mobile_search(0);
        assert_eq!(b.agents[0].order, next);
        assert_eq!(b.agents[0].scan.tracking(next), Some(2));
        while !b.agents[0].motion.sail.underway() {
            b.tick += 1;
            b.resolve_movement();
            assert!(b.tick < 100);
        }
        b.visit_mobile_search(0);
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        assert!(b.agents[0].motion.sail.underway());
    }

    #[test]
    fn fixed_mount_keeps_course_until_the_hull_reaches_the_next_cell() {
        let mut b = guard(SIDE_ENEMY, (5, 9));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_body_turn(1, 6 * 45));
        assert!(b.seed_body_yaw(1, 0));
        advance_cloak(&mut b, 6);
        assert!(!b.body_turn_idle(1));
        for _ in 0..16 {
            b.tick += 1;
            b.resolve_movement();
        }
        assert!(b.agents[0].motion.sail.underway());
        let course = b.agents[0].body.unwrap().yaw32;
        b.agents[0].order = Order::Guard { target: 2 };
        b.aim_turrets();
        b.turn_turrets();
        assert_eq!(b.agents[0].body.unwrap().yaw32, course);
        assert!(b.body_turn_idle(1));
        while b.agents[0].motion.sail.underway() {
            b.tick += 1;
            b.resolve_movement();
            assert!(b.tick < 100);
        }
        b.aim_turrets();
        assert!(!b.body_turn_idle(1));
        assert!(!b.body_may_fire(0, 1));
        while !b.body_may_fire(0, 1) {
            b.tick += 1;
            b.resolve_movement();
            b.aim_turrets();
            assert!(b.tick < 100);
        }
        assert_eq!(b.tick, 71);
    }

    #[test]
    fn underwater_type_keeps_its_class_but_only_fades_with_live_cloak_ability() {
        use crate::battle::ability_bits;
        let mut b = guard(SIDE_ENEMY, (4, 9));
        let inactive = UnitAbilityBind {
            needs_submerge: true,
            trainable: true,
            cost: 100,
            veteran_bits: ability_bits::CLOAK,
            ..Default::default()
        };
        assert!(b.configure_abilities(1, inactive));
        assert!(!b.prepare_dive_fire(1));
        assert!(b.emerge(1));
        advance_cloak(&mut b, 12);
        assert!(b.agents[0].naval.underwater_type);
        assert!(!b.diving(1));
        assert_eq!(b.underwater_opacity(1), 255);
        assert_eq!(b.agents[0].order, Order::Idle);
        assert!(b.abilities_promote(1, 1));
        advance_cloak(&mut b, 7);
        assert!(b.is_submerged(1));
        assert!(b.abilities.rows[0].cloak.active);
        assert!(b.underwater_opacity(1) < 255);
        assert!(matches!(b.agents[0].order, Order::Move { .. }));
    }

    #[test]
    fn disabling_cloak_mid_transition_clears_fade_and_prevents_late_scatter() {
        let mut b = guard(SIDE_ENEMY, (4, 9));
        advance_cloak(&mut b, 4);
        assert!(b.underwater_opacity(1) < 255);
        assert!(b.configure_abilities(
            1,
            UnitAbilityBind {
                needs_submerge: true,
                ..Default::default()
            }
        ));
        assert_eq!(b.underwater_opacity(1), 255);
        advance_cloak(&mut b, 6);
        assert!(!b.diving(1));
        assert_eq!(b.agents[0].order, Order::Idle);
    }

    #[test]
    fn zero_guard_uses_full_weapon_reach_including_the_last_ring() {
        let mut b = guard(SIDE_ENEMY, (1, 7));
        assert_eq!(b.nearest_hostile_in_weapon_range(0), None);
        assert!(b.configure_guard(1, 0, false));
        assert_eq!(b.nearest_hostile_in_weapon_range(0), Some(2));
    }

    #[test]
    fn dive_completion_supplies_one_destination_without_restarting_guard_or_rng() {
        let mut b = guard(SIDE_ENEMY, (4, 9));
        let scan = b.agents[0].scan;
        let rng = b.scenario_rng.clone();
        advance_cloak(&mut b, 5);
        assert_eq!(b.agents[0].order, Order::Idle);
        advance_cloak(&mut b, 1);
        assert!(b.is_submerged(1));
        assert_eq!(b.agents[0].order, Order::Move { x: 8, y: 8 });
        assert_eq!(b.agents[0].maneuver, Maneuver::GuardMove);
        assert_eq!(b.agents[0].scan, scan);
        assert_eq!(b.scenario_rng, rng);
        b.agents[0].order = Order::Idle;
        b.agents[0].maneuver = Maneuver::None;
        advance_cloak(&mut b, 3);
        assert!(b.abilities.rows[0].cloak.active);
        assert_eq!(b.agents[0].order, Order::Idle);
    }

    #[test]
    fn scatter_respects_the_controller_post_and_new_navigation_orders() {
        let mut player = guard(SIDE_PLAYER, (4, 9));
        let mut sleeper = guard(SIDE_ENEMY, (4, 9));
        sleeper.agents[0].sleeping = true;
        let mut sticky = guard(SIDE_ENEMY, (4, 9));
        sticky.scenario_sticky(1);
        for b in [&mut player, &mut sleeper, &mut sticky] {
            advance_cloak(b, 7);
            assert!(b.abilities.rows[0].cloak.active);
            assert_eq!(b.agents[0].order, Order::Idle);
        }
        let mut mover = guard(SIDE_ENEMY, (4, 9));
        advance_cloak(&mut mover, 3);
        let destination = Order::Move { x: 3, y: 8 };
        mover.agents[0].order = destination;
        advance_cloak(&mut mover, 4);
        assert_eq!(mover.agents[0].order, destination);
        assert_eq!(mover.agents[0].maneuver, Maneuver::None);
    }

    #[test]
    fn weapon_contact_and_reloading_hold_entry_but_not_an_existing_cloak() {
        let mut b = guard(SIDE_ENEMY, (2, 7));
        let attack = Order::Attack { target: 2 };
        b.agents[0].order = attack;
        advance_cloak(&mut b, 7);
        assert!(!b.diving(1) && !b.is_submerged(1));
        b.agents[0].order = Order::Idle;
        b.agents[0].cooldown = 1;
        advance_cloak(&mut b, 1);
        assert!(!b.diving(1));
        b.agents[0].cooldown = 0;
        advance_cloak(&mut b, 1);
        assert!(b.diving(1));
        b.agents[0].order = attack;
        advance_cloak(&mut b, 6);
        assert!(b.abilities.rows[0].cloak.active);
        assert_eq!(b.agents[0].order, attack);
        b.agents[0].cooldown = 1;
        advance_cloak(&mut b, 1);
        assert!(b.is_submerged(1));
        let mut far = guard(SIDE_ENEMY, (14, 7));
        far.agents[0].order = Order::Guard { target: 2 };
        assert!(!far.prepare_dive_fire(1));
        advance_cloak(&mut far, 1);
        assert!(far.diving(1));
    }

    #[test]
    fn guard_move_keeps_searching_without_cancelling_navigation_on_a_miss() {
        for (target, hit) in [((4, 7), true), ((3, 7), false), ((4, 4), false)] {
            let mut b = guard(SIDE_ENEMY, target);
            advance_cloak(&mut b, 6);
            let destination = b.agents[0].order;
            assert!(matches!(destination, Order::Move { .. }));
            assert!(b.in_attack_range(0, 1, chebyshev(7, 7, target.0, target.1)));
            let before = b.agents[0].scan;
            b.tick = 46;
            b.visit_mobile_search(0);
            assert_ne!(b.agents[0].scan, before);
            assert_eq!(
                b.agents[0].order,
                if hit {
                    Order::Guard { target: 2 }
                } else {
                    destination
                }
            );
        }
    }
}
