//! A stationary sentry that cannot answer a wound can still seek cover.
//! A nearby scatter reserves the first footstep during hit resolution.
//! The unit's next mission visit may change its goal without snapping that stride.

use super::{
    Battle, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, abilities::ability_bits,
    engineers::Errand, infantry_scatter::Scatter, maneuvers::Maneuver, motion::loco::LocomotorKind,
};

impl Battle {
    /// A reply order requires a living target, even when the hit itself
    /// was eligible for an armed response.
    pub(super) fn retaliation_source(&self, i: usize, source: u32, owner: u8) -> Option<usize> {
        self.response_source(i, source, owner)
            .filter(|&si| self.units[si].hp > 0)
    }

    fn response_source(&self, i: usize, source: u32, owner: u8) -> Option<usize> {
        let a = &self.agents[i];
        let guarding = a.order == Order::Idle || a.maneuver == Maneuver::GuardMove;
        if self.units[i].hp <= 0
            || a.sleeping
            || (guarding && !self.combat_damage_rules().guard_retaliate)
            || self
                .abilities
                .rows
                .get(i)
                .is_some_and(|row| row.no_retaliation)
        {
            return None;
        }
        let si = self.index_of(source)?;
        // A self-detonating source still owns its hit during the death
        // callback. A projectile outliving its owner has no such contact.
        ((self.units[si].hp > 0 || self.resolving_death_weapon())
            && self.hostile_damage_source(i, si, owner)
            && self.auto_target_visible(i, si)
            && self.answers_from_afar(i, si))
        .then_some(si)
    }

    /// Fire from a distance does not draw a person's unit out of its position.
    /// It answers what it can reach or see. Other houses answer everything.
    fn answers_from_afar(&self, i: usize, si: usize) -> bool {
        let Some(sight) = self.agents[i].search.sight else {
            return true;
        };
        let (u, t) = (self.units[i], self.units[si]);
        !self.person_controlled(i)
            || self.threat_distance(self.object_center_256(i), si) <= i128::from(sight) * 256 + 128
            || self.in_attack_range(i, si, super::chebyshev(u.x, u.y, t.x, t.y))
    }

    pub(super) fn scatter_on_wound(&mut self, i: usize, source: u32, source_side: u8) {
        let u = self.units[i];
        let a = &self.agents[i];
        // A surviving computer engineer queues Hunt from Guard or Area
        // Guard, even when the weapon has no live shooter or scatter fails.
        // Remember the mission before changing the locomotor destination.
        let hunt = u.hp > 0
            && u.kind == KIND_INFANTRY
            && a.special.engineer
            && !a.sleeping
            && !a.hunting
            && (if a.engineer_target.is_some() {
                a.scan.errand == Errand::Guard
            } else {
                matches!(a.order, Order::Idle | Order::Guard { .. })
                    && matches!(a.maneuver, Maneuver::None | Maneuver::Hold)
                    || a.maneuver == Maneuver::GuardMove
            })
            && self.computer_controlled(i);
        self.scatter_sentry(i, source, source_side);
        if hunt {
            let a = &mut self.agents[i];
            a.hunting = true;
            a.scan.visit = self.tick.saturating_add(1);
        }
    }

    fn scatter_sentry(&mut self, i: usize, source: u32, source_side: u8) {
        let u = self.units[i];
        let a = &self.agents[i];
        let rules = self.combat_damage_rules();
        if u.hp <= 0
            || !matches!(u.kind, KIND_INFANTRY | KIND_TANK)
            || a.order != Order::Idle
            || self.guard_unavailable(i)
            || !matches!(a.maneuver, Maneuver::None | Maneuver::Hold)
            || a.sleeping
            || a.hunting
            || a.move_cooldown != 0
            || a.ground_handoff
            || a.mobility == MOBILITY_FLY
            || a.motion.guard_station.is_some()
            || !rules.guard_scatter
            || !self.unit_mobile(i)
        {
            return;
        }
        let trained = self.abilities.rows.get(i).is_some_and(|row| {
            let rank = row.veteran;
            rank.has_ability(ability_bits::SCATTER)
                || (rank.is_elite() && rank.veteran_bits & ability_bits::SCATTER != 0)
        });
        if !rules.player_scatter && !trained && !self.computer_controlled(i) {
            return;
        }
        // Opportunity fire keeps the navigation order idle. A sentry with
        // a live firing contact still holds its ground between shots.
        if let Order::Guard { target } = self.weapon_order(i)
            && self.maneuver_target_valid(i, target)
        {
            return;
        }
        // An available counter takes priority over evasion. Existing fire
        // admission decides whether to hold position or pursue the attacker.
        if self.has_weapon(i)
            && let Some(si) = self.response_source(i, source, source_side)
            && self.can_engage_target(i, si)
        {
            let target = self.units[si];
            if target.hp <= 0
                && self.is_ground_drive(i)
                && a.ground_guard.is_some()
                && !a.worker
                && a.maneuver == Maneuver::None
                && self.in_attack_range(i, si, super::chebyshev(u.x, u.y, target.x, target.y))
            {
                self.finish_counterattack_at_visit(i);
            }
            return;
        }
        if self.factory_delivering(i)
            || self.facility_contact(u.id)
            || self.unloading_on_ground(u.id)
            || self.boarding_destination(u.id).is_some()
            || self.unit_order_depth(u.id) != 0
            || self.is_deployed(u.id)
            || self.changing_deployment(i)
            || (a.worker && a.ground_guard.is_none())
        {
            return;
        }
        let destination = if u.kind == KIND_INFANTRY {
            self.undirected_scatter(i, None)
        } else {
            if a.motion.kind == LocomotorKind::Chrono as u8 || !self.body_turn_idle(u.id) {
                return;
            }
            self.ensure_occupancy();
            self.nearby_ground_destination(i, self.tick.saturating_sub(1), |_, _| true)
                .map(|(x, y)| Scatter::Nearby(x, y))
        };
        let (x, y, maneuver) = match destination {
            Some(Scatter::Nearby(x, y)) => (x, y, Maneuver::GuardMove),
            Some(Scatter::Move(x, y)) => (x, y, Maneuver::None),
            None => return,
        };
        let agent = &mut self.agents[i];
        agent.order = Order::Move { x, y };
        agent.maneuver = maneuver;
        agent.path_outside = false;
        if u.kind == KIND_INFANTRY && agent.motion.jet != 0 {
            self.begin_scatter_flight(i);
        } else if maneuver == Maneuver::GuardMove && self.is_walking_infantry(i) {
            // Damage runs after the ordinary movement turn. Reserve the
            // destination now, but do not spend next turn's walking update.
            self.resolve_movers(i..i + 1, false);
            self.invalidate_targeting_index();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        CombatDamage, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitAbilityBind, VeteranLevel,
    };
    use alloc::vec;

    fn sentry(side: u8) -> Battle {
        let mut b = Battle::new(
            8,
            8,
            vec![
                Unit {
                    id: 1,
                    side,
                    kind: KIND_TANK,
                    x: 4,
                    y: 4,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: 1 - side,
                    kind: KIND_TANK,
                    x: 1,
                    y: 1,
                    hp: 100,
                },
            ],
            vec![false; 64],
        );
        b.scenario_ground_guard(1, 26);
        b.tick = 6;
        b
    }

    fn engineer_pair() -> Battle {
        use crate::battle::UnitSpec;
        let infantry = |id, x| Unit {
            id,
            x,
            y: 4,
            hp: 75,
            kind: KIND_INFANTRY,
            side: SIDE_ENEMY,
        };
        let mut b = Battle::new(
            9,
            9,
            vec![infantry(1, 4), infantry(2, 4), infantry(3, 5)],
            vec![false; 81],
        );
        b.set_campaign(true);
        b.set_combat_damage(CombatDamage {
            guard_scatter: true,
            ..Default::default()
        });
        for id in 1..=2 {
            assert!(b.configure(
                id,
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
            assert!(b.configure_locomotor(id, LocomotorKind::Foot));
            assert!(b.configure_motion(id, 100));
            b.scenario_ground_guard(id, 26);
            b.agents[id as usize - 1].special.engineer = true;
        }
        b.seed_infantry_spots(&[(1, 2), (2, 3)]);
        b
    }

    #[test]
    fn simultaneous_puffs_hit_bodies_while_scatter_reserves_distinct_steps() {
        for (tick, second) in [(82, (5, 3)), (99, (3, 3))] {
            let mut b = engineer_pair();
            b.tick = tick;
            let before = [b.surface_position_at(0), b.surface_position_at(1)];
            assert!(b.field_spawn_gas(4, 4, 0, 3, 0, 5, 1, 1));
            b.tick_field();
            assert_eq!((b.units[0].hp, b.units[1].hp, b.units[2].hp), (60, 60, 75));
            assert_eq!((b.units[1].x, b.units[1].y), second);
            assert_eq!((b.units[0].x, b.units[0].y), (4, 5));
            for (i, pose) in before.into_iter().enumerate() {
                assert_eq!(b.surface_position_at(i), pose);
                assert!(b.agents[i].move_cooldown > 0);
                assert!(b.agents[i].hunting);
                assert_eq!(b.agents[i].scan.visit, tick + 1);
            }
            // A pulse over the reserved spot cannot hit the departing body.
            assert!(b.field_spawn_gas(second.0, second.1, 0, 1, 0, 5, 1, 1));
            b.tick += 1;
            b.tick_cooldowns();
            b.tick_field();
            assert_eq!(b.units[1].hp, 60);
            assert_ne!(b.surface_position_at(1), before[1]);
        }
    }

    #[test]
    fn engineer_hunt_admission_is_independent_of_scatter_and_damage_source() {
        for source in [0, 3] {
            let mut b = engineer_pair();
            b.set_combat_damage(CombatDamage {
                guard_scatter: false,
                ..Default::default()
            });
            b.tick = 7;
            b.agents[1].order = Order::Move { x: 1, y: 1 };
            b.scatter_on_wound(0, source, SIDE_ENEMY);
            b.scatter_on_wound(1, source, SIDE_ENEMY);
            assert!(b.agents[0].hunting);
            assert_eq!(b.agents[0].scan.visit, 8);
            assert_eq!(b.agents[0].move_cooldown, 0);
            assert!(!b.agents[1].hunting);
            assert_eq!(b.agents[1].order, Order::Move { x: 1, y: 1 });
            b.agents[1].order = Order::Idle;
            b.units[1].side = SIDE_PLAYER;
            b.scatter_on_wound(1, source, SIDE_ENEMY);
            assert!(!b.agents[1].hunting);
        }
    }

    #[test]
    fn damage_scatter_retaliation_precedes_evasion_and_retains_guard() {
        let mut b = sentry(SIDE_ENEMY);
        let before = b.scenario_rng.clone();
        b.scatter_on_wound(0, 2, SIDE_PLAYER);
        assert_eq!(b.agents[0].order, Order::Idle);
        b.set_combat_damage(CombatDamage {
            guard_retaliate: false,
            ..Default::default()
        });
        b.scatter_on_wound(0, 2, SIDE_PLAYER);
        assert_eq!(b.agents[0].order, Order::Move { x: 5, y: 5 });
        assert_eq!(b.agents[0].maneuver, Maneuver::GuardMove);
        assert_eq!(b.retaliation_source(0, 2, SIDE_PLAYER), None);
        b.tick += 1;
        b.scatter_on_wound(0, 2, SIDE_PLAYER);
        assert_eq!(b.agents[0].order, Order::Move { x: 5, y: 5 });
        assert_eq!(b.scenario_rng, before);
    }

    #[test]
    fn a_unit_of_a_person_answers_only_what_it_reaches_or_sees() {
        use crate::battle::{SearchTraits, UnitSpec};
        // The attacker stands three cells away on both axes, 4.24 cells in all.
        for (side, sight, range, answers) in [
            (SIDE_PLAYER, Some(4), 1, true),
            (SIDE_PLAYER, Some(3), 1, false),
            (SIDE_PLAYER, Some(3), 5, true),
            (SIDE_PLAYER, None, 1, true),
            (SIDE_ENEMY, Some(3), 1, true),
        ] {
            for campaign in [false, true] {
                let mut b = sentry(side);
                b.set_campaign(campaign);
                assert!(b.configure(
                    1,
                    UnitSpec {
                        max_hp: 100,
                        targets: crate::battle::TARGETS_ALL,
                        range_256: range * 256,
                        damage: 10,
                        rof: 30,
                        speed: 6,
                        armor: 0,
                        verses: [1000; 11],
                        secondary: None,
                    }
                ));
                assert!(b.configure_search(
                    1,
                    SearchTraits {
                        sight,
                        ..Default::default()
                    }
                ));
                assert_eq!(
                    b.retaliation_source(0, 2, 1 - side).is_some(),
                    answers,
                    "{side} {sight:?} {range} {campaign}"
                );
            }
        }
    }

    fn drive_sentry() -> Battle {
        let mut b = sentry(SIDE_ENEMY);
        b.set_campaign(true);
        b.set_ground_move_ticks(9);
        b.set_infantry_attack_ticks(14);
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        b.visit_mobile_mission(0, &|_, _, _| true);
        b.tick += 1;
        b
    }

    fn irradiated_sentry() -> Battle {
        let mut b = drive_sentry();
        b.set_passive_search(28, None);
        b.set_radiation_rules(crate::battle::RadiationRules {
            application_delay: 16,
            level_delay: 90,
            level_factor: 10,
            ..Default::default()
        });
        b.tick = 56;
        b.tick_radiation(56);
        assert!(b.create_rad_site(4, 4, 500, 1));
        b
    }

    #[test]
    fn empty_attack_holds_until_its_visit_then_guard_can_scatter_on_a_dose() {
        let mut b = irradiated_sentry();
        b.agents[0].scan.visit = 107;
        b.begin_counterattack(0, 2);
        b.expire_combat_target(2);
        for tick in 57..=113 {
            b.tick = tick;
            b.tick_radiation(tick);
            b.visit_foot_attack_mission(0);
            if tick < 113 {
                assert_eq!(b.agents[0].order, Order::Idle, "step {tick}");
            }
        }
        assert_eq!(b.units[0].hp, 80);
        assert_eq!(b.agents[0].order, Order::Move { x: 3, y: 3 });
        assert_eq!(b.agents[0].maneuver, Maneuver::GuardMove);
    }

    #[test]
    fn dose_cannot_replace_a_contact_or_an_explicit_destination() {
        let mut b = irradiated_sentry();
        b.agents[0].order = Order::Guard { target: 2 };
        b.tick = 65;
        b.tick_radiation(65);
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        b.expire_combat_target(2);
        b.tick = 81;
        b.tick_radiation(81);
        assert_eq!(b.agents[0].order, Order::Move { x: 3, y: 3 });
        b.agents[0].order = Order::Move { x: 6, y: 5 };
        b.agents[0].maneuver = Maneuver::None;
        b.tick = 97;
        b.tick_radiation(97);
        assert_eq!(b.agents[0].order, Order::Move { x: 6, y: 5 });
        assert_eq!(b.units[0].hp, 85);
    }

    fn hit_sentry(b: &mut Battle) {
        let hp = b.units[0].hp;
        let index = b.shot_buf.len();
        b.collect_shot(1, 1, 4, 4);
        assert!(b.fire_shot(index, 1, 0));
        assert!(b.units[0].hp < hp && b.units[0].hp > 0);
    }

    #[test]
    fn drive_reply_inherits_guard_then_visits_attack_independently_of_reloading() {
        let mut b = drive_sentry();
        let mut due = b.agents[0].scan.visit;
        assert!(due > b.tick);
        b.agents[0].cooldown = 80;
        for _ in 0..2 {
            hit_sentry(&mut b);
            assert_eq!(b.agents[0].order, Order::Attack { target: 2 });
            let mut expected = b.scenario_rng.clone();
            b.visit_mobile_mission(0, &|_, _, _| true);
            assert_eq!(b.agents[0].scan.visit, due);
            assert_eq!(b.scenario_rng, expected);
            b.tick = due;
            b.visit_mobile_mission(0, &|_, _, _| true);
            due += 14 + expected.range(0..=2);
            b.visit_mobile_mission(0, &|_, _, _| true);
            assert_eq!(b.agents[0].scan.visit, due);
            assert_eq!(b.scenario_rng, expected);
            b.tick += 1;
        }
    }

    #[test]
    fn held_reply_keeps_guard_and_an_explicit_route_replaces_the_reply_clock() {
        let mut b = drive_sentry();
        b.agents[0].maneuver = Maneuver::Hold;
        hit_sentry(&mut b);
        assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
        b.agents[0].cooldown = 19;
        b.tick = b.agents[0].scan.visit;
        let before = b.scenario_rng.clone();
        b.visit_mobile_mission(0, &|_, _, _| true);
        assert_eq!(b.agents[0].scan.visit, b.tick + 19);
        assert_eq!(b.scenario_rng, before);

        let mut b = drive_sentry();
        hit_sentry(&mut b);
        assert_eq!(b.agents[0].order, Order::Attack { target: 2 });
        b.agents[0].order = Order::Move { x: 6, y: 4 };
        let mut expected = b.scenario_rng.clone();
        b.visit_mobile_mission(0, &|_, _, _| true);
        assert_eq!(b.agents[0].scan.visit, b.tick + 9 + expected.range(0..=2));
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn friendly_hit_scatters_an_idle_miner_only_without_a_live_firing_contact() {
        let tank = |id, side, x| Unit {
            id,
            side,
            kind: KIND_TANK,
            x,
            y: 4,
            hp: 100,
        };
        for (acquire, alive, scatter) in [
            (false, true, true),
            (true, true, false),
            (true, false, true),
        ] {
            let mut b = Battle::new(
                8,
                8,
                vec![
                    tank(1, SIDE_ENEMY, 4),
                    tank(2, SIDE_ENEMY, 2),
                    tank(3, SIDE_PLAYER, 3),
                ],
                vec![false; 64],
            );
            b.set_worker(1, true);
            b.scenario_ground_guard(1, 26);
            b.set_passive_search(27, None);
            assert!(b.configure_abilities(
                1,
                UnitAbilityBind {
                    opportunity_fire: true,
                    ..Default::default()
                }
            ));
            b.tick = 94;
            if acquire {
                b.visit_opportunity(0);
                assert_eq!(b.weapon_order(0), Order::Guard { target: 3 });
            }
            if !alive {
                // Damage can invalidate a target before the next search.
                b.units[2].hp = 0;
            }
            b.agents[0].cooldown = 12;
            assert_eq!(b.agents[0].order, Order::Idle);
            let before = b.scenario_rng.clone();
            b.scatter_on_wound(0, 2, SIDE_ENEMY);
            assert_eq!(b.agents[0].maneuver == Maneuver::GuardMove, scatter);
            assert_eq!(matches!(b.agents[0].order, Order::Move { .. }), scatter);
            assert_eq!(b.scenario_rng, before);
        }
    }

    #[test]
    fn damage_scatter_uses_the_receivers_house_and_current_detection() {
        use crate::battle::DisguiseKind;
        let mut b = sentry(SIDE_ENEMY);
        b.set_campaign(true);
        b.assign_mission_house(1, 10);
        b.assign_mission_house(2, 20);
        b.configure_mission_houses(Some(20), [(10, 20)]);
        assert_eq!(b.retaliation_source(0, 2, SIDE_PLAYER), None);
        b.configure_mission_houses(Some(20), [(20, 10)]);
        assert_eq!(b.retaliation_source(0, 2, SIDE_PLAYER), Some(1));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                can_disguise: true,
                disguise_when_still: true,
                ..Default::default()
            }
        ));
        assert!(b.abilities_disguise_as(2, DisguiseKind::Terrain, 1));
        // The shooter still recognizes house 10 as a friend, so its disguise
        // cannot fool the receiver until that declaration is withdrawn.
        assert_eq!(b.retaliation_source(0, 2, SIDE_PLAYER), Some(1));
        b.configure_mission_houses(Some(20), []);
        assert_eq!(b.retaliation_source(0, 2, SIDE_PLAYER), None);
        b.scatter_on_wound(0, 2, SIDE_PLAYER);
        assert_eq!(b.agents[0].maneuver, Maneuver::GuardMove);
    }

    #[test]
    fn damage_scatter_observes_owner_rank_and_mission() {
        for (human, promoted, player_scatter, guard_scatter, moves) in [
            (false, false, false, true, true),
            (false, false, false, false, false),
            (true, false, false, true, false),
            (true, true, false, true, true),
            (true, false, true, true, true),
            (true, true, true, false, false),
        ] {
            let side = if human { SIDE_PLAYER } else { SIDE_ENEMY };
            let mut b = sentry(side);
            b.set_combat_damage(CombatDamage {
                player_scatter,
                guard_scatter,
                ..Default::default()
            });
            assert!(b.configure_abilities(
                1,
                UnitAbilityBind {
                    no_retaliation: true,
                    veteran_bits: ability_bits::SCATTER,
                    initial_level: if promoted {
                        VeteranLevel::Veteran
                    } else {
                        VeteranLevel::None
                    },
                    ..Default::default()
                }
            ));
            b.scatter_on_wound(0, 2, 1 - side);
            assert_eq!(matches!(b.agents[0].order, Order::Move { .. }), moves);
        }
    }
}
