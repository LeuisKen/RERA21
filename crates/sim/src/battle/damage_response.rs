//! A stationary sentry that cannot answer a wound can still seek cover.
//! This is a navigation request. It retains Guard and does not issue a
//! player command, advance the locomotor twice, or replace an active route.

use super::{
    Battle, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, SIDE_PLAYER, abilities::AbilityBits,
    infantry_scatter::Scatter, maneuvers::Maneuver, motion::loco::LocomotorKind,
};

impl Battle {
    /// The same eligibility is used for the immediate reply, the deferred
    /// player response and the decision to scatter instead.
    pub(super) fn retaliation_source(&self, i: usize, source: u32, owner: u8) -> Option<usize> {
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
        (self.units[si].hp > 0
            && self.hostile_damage_source(i, si, owner)
            && self.auto_target_visible(i, si))
        .then_some(si)
    }

    pub(super) fn scatter_on_wound(&mut self, i: usize, source: u32, source_side: u8) {
        let u = self.units[i];
        let a = &self.agents[i];
        let rules = self.combat_damage_rules();
        if u.hp <= 0
            || !matches!(u.kind, KIND_INFANTRY | KIND_TANK)
            || a.order != Order::Idle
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
            rank.has_ability(AbilityBits::SCATTER)
                || (rank.is_elite() && rank.veteran_bits & AbilityBits::SCATTER != 0)
        });
        if u.side == SIDE_PLAYER && !rules.player_scatter && !trained {
            return;
        }
        // An available counter takes priority over evasion. Existing fire
        // admission decides whether to hold position or pursue the attacker.
        if self.has_weapon(i)
            && self
                .retaliation_source(i, source, source_side)
                .is_some_and(|si| self.can_engage_target(i, si))
        {
            return;
        }
        if self.factory_delivering(i)
            || self.facility_contact(u.id)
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{CombatDamage, SIDE_ENEMY, Unit, UnitAbilityBind, VeteranLevel};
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
                    veteran_bits: AbilityBits::SCATTER,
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
