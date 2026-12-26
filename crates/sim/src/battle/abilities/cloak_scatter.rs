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
mod tests;
