//! A stationary sentry that cannot answer a wound can still seek cover.
//! A nearby scatter reserves the first footstep during hit resolution.
//! The unit's next mission visit may change its goal without snapping that stride.

use super::{
    Battle, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, SIDE_PLAYER, abilities::ability_bits,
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
        let armed = self.has_weapon(i);
        // An unarmed vehicle of a named campaign house can seek cover even
        // when its owner is allied to the player. Command grants and passive
        // map owners are not independent computer controllers. Keep the
        // other scatter rules and legacy side-based fallback unchanged.
        let computer = if !armed
            && u.kind == KIND_TANK
            && self.viewer_house(SIDE_PLAYER).is_some()
            && self.controlling_house(i).is_some()
        {
            !self.person_controlled(i) && !self.passive_owner(i)
        } else {
            self.computer_controlled(i)
        };
        if !rules.player_scatter && !trained && !computer {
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
        if armed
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
mod tests;
