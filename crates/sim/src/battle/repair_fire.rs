//! Restorative fire on an order or on watch. The active armament (including an
//! embarked gunner) determines the eligible armor, dose, reach and reload.
use super::{
    Battle, CombatVisualKind, ExplicitFire, KIND_BASE, MOBILITY_FLY, Order, SIDE_NEUTRAL,
    SIDE_PLAYER, WeaponRef, maneuvers::Maneuver, select_slot, targets_match, turret,
};

impl Battle {
    /// A repair-only armament has no hostile fallback when a damaged
    /// opponent is under the pointer.
    pub fn player_repair_weapon(&self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        unit.side == SIDE_PLAYER && unit.hp > 0 && self.mends(ui)
    }

    /// The armament restores and never harms. On watch such a unit looks for
    /// damaged allies instead of enemies.
    pub(super) fn mends(&self, ui: usize) -> bool {
        self.agents[ui].spec.as_ref().is_some_and(|s| {
            let secondary = s.secondary.as_ref().map_or(0, |gun| gun.damage);
            (s.damage < 0 || secondary < 0) && s.damage <= 0 && secondary <= 0
        })
    }

    /// The current target, ordered or found on watch, is to be repaired.
    pub(super) fn mending(&self, ui: usize) -> bool {
        match self.agents[ui].order {
            Order::Repair { .. } => true,
            Order::Guard { .. } => self.mends(ui),
            _ => false,
        }
    }

    /// `ui` can repair `ti` without moving.
    pub(super) fn mends_from_here(&self, ui: usize, ti: usize) -> bool {
        self.repair_weapon(ui, ti)
            .is_some_and(|(slot, gun)| self.repair_in_reach(ui, ti, slot, gun))
    }

    /// Read-only counterpart of the immediate order. A rider in limbo is
    /// never a separate weapon source or a target.
    pub fn can_repair_target(&self, id: u32, target: u32) -> bool {
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.winner.is_none() && self.accepts_repair_order(ui, ti)
    }

    fn accepts_repair_order(&self, ui: usize, ti: usize) -> bool {
        self.units[ui].side == SIDE_PLAYER
            && self.repair_allies(ui, ti)
            && self.repair_armament(ui, ti).is_some()
    }

    /// Only actual recipients relinquish pending movement and reservations.
    pub fn order_repair_target(&mut self, ids: &[u32], target: u32) -> &[u32] {
        self.order_ids.clear();
        let Some(ti) = self.index_of(target) else {
            return &[];
        };
        if self.winner.is_some() {
            return &[];
        }
        for &id in ids {
            if let Some(ui) = self.index_of(id)
                && self.accepts_repair_order(ui, ti)
            {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return &[];
        }
        self.cancel_boarding_for_orders();
        self.cancel_engineer_for_orders();
        for n in 0..self.order_ids.len() {
            let Some(ui) = self.index_of(self.order_ids[n]) else {
                continue;
            };
            let a = &mut self.agents[ui];
            turret::cancel_body_turning(&mut a.body);
            a.order = Order::Repair { target };
            a.explicit_fire = None;
            a.maneuver = Maneuver::None;
            a.retaliate = false;
            a.path_outside = false;
        }
        &self.order_ids
    }

    /// A new repair must follow the acting house's declaration even when
    /// several houses share a tactical side. Anonymous seats keep their treaties.
    fn repair_allies(&self, ui: usize, ti: usize) -> bool {
        if self.campaign
            && self.controlling_house(ui).is_some()
            && self.controlling_house(ti).is_some()
        {
            self.declared_ally(ui, ti)
        } else {
            self.orders_allied(self.units[ui].side, self.units[ti].side)
        }
    }

    /// This path handles direct ground repair, not airborne projectile
    /// simulation or the engineer's single-use building interaction.
    pub(super) fn repair_weapon(&self, ui: usize, ti: usize) -> Option<(u8, WeaponRef<'_>)> {
        // The team retains its assigned patient through a treaty change.
        // Dismissal or a new order ends this exception. Guard acquisition
        // and player orders always use the current alliance.
        let source = &self.agents[ui];
        let assigned = source.explicit_fire == Some(ExplicitFire::ScriptRepair)
            && source.order
                == (Order::Repair {
                    target: self.units[ti].id,
                });
        if !assigned && !self.repair_allies(ui, ti) {
            return None;
        }
        self.repair_armament(ui, ti)
    }

    pub(super) fn repair_armament(&self, ui: usize, ti: usize) -> Option<(u8, WeaponRef<'_>)> {
        let source = &self.agents[ui];
        let spec = source.spec.as_ref()?;
        if spec.damage >= 0 && !spec.secondary.as_ref().is_some_and(|gun| gun.damage < 0) {
            return None;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        if ui == ti
            || t.side == SIDE_NEUTRAL
            || u.kind == KIND_BASE
            || t.kind == KIND_BASE
            || !u.has_combat_position()
            || !t.has_combat_position()
            || t.hp >= self.unit_max_hp(ti)
            || source.mobility == MOBILITY_FLY
            || self.agents[ti].mobility == MOBILITY_FLY
            || source.motion.bridge_fall != 0
            || self.agents[ti].motion.bridge_fall != 0
            || self.factory_delivering(ui)
            || self.is_controlled(u.id)
            || !self.weapon_powered(ui)
        {
            return None;
        }
        let armor = self.agents[ti]
            .spec
            .as_ref()
            .map_or(0, |v| usize::from(v.armor.min(10)));
        let pref = self.weapon_preference(ui, ti, false);
        let (slot, weapon) = select_slot(spec, pref, source.naval.promoted, |weapon| {
            weapon.damage < 0
                && weapon.range_256 > 0
                && targets_match(weapon.targets, false)
                && weapon.verses[armor] > 0
        })?;
        let shot = source.ballistics[usize::from(slot)];
        (shot.style == 0 && shot.launch_ticks == 0).then_some((slot, weapon))
    }

    /// Mount aiming and terrain clearance must use the same slot as the order.
    pub(super) fn tracked_weapon(&self, ui: usize, ti: usize) -> Option<(u8, WeaponRef<'_>)> {
        if self.mending(ui) {
            self.repair_weapon(ui, ti)
        } else {
            self.select_engage_weapon(ui, ti)
        }
    }

    pub(super) fn repair_in_reach(
        &self,
        ui: usize,
        ti: usize,
        slot: u8,
        weapon: WeaponRef<'_>,
    ) -> bool {
        let shot = self.agents[ui].ballistics[usize::from(slot)];
        self.vehicle_reach(ui, ti)
            .allows(weapon.range_256, shot.minimum_256, false)
            && self.has_clear_shot(ui, ti, shot)
    }

    pub(super) fn repair_destination(&mut self, ui: usize, target: u32) -> Option<(i32, i32)> {
        let Some(ti) = self.index_of(target) else {
            self.agents[ui].order = Order::Idle;
            return None;
        };
        let Some((slot, weapon)) = self.repair_weapon(ui, ti) else {
            self.agents[ui].order = Order::Idle;
            return None;
        };
        let minimum = self.agents[ui].ballistics[usize::from(slot)].minimum_256;
        if self.repair_in_reach(ui, ti, slot, weapon)
            || self.vehicle_reach(ui, ti).below_minimum(minimum)
            || self.is_braced(ui)
        {
            self.agents[ui].firing_goal = None;
            return None;
        }
        self.ordered_firing_destination(ui, ti)
    }

    /// Whether a repair releases on this visit. The release itself
    /// shares the queue, reload and projectile pass of every other weapon.
    pub(super) fn repair_fire_ready(&mut self, ui: usize, ti: usize) -> bool {
        let Some((slot, weapon)) = self.repair_weapon(ui, ti) else {
            self.agents[ui].order = Order::Idle;
            return false;
        };
        self.agents[ui].cooldown == 0
            && self.agents[ti].warp_until <= self.tick
            && self.repair_in_reach(ui, ti, slot, weapon)
            && !self.entering_firing_position(ui, ti)
            && self.turret_may_fire(ui, ti)
            && self.body_may_fire(ui, ti)
    }

    /// A restorative round lands on its target with the full authored dose.
    /// Armor only decides whether the weapon may be used, never the amount.
    /// A target that a chrono weapon is erasing gains nothing.
    pub(super) fn restore_health(&mut self, target: u32, dose: i32) {
        if self.is_warped(target) || !self.heal_hitpoints(target, dose) {
            return;
        }
        if let Some(ti) = self.index_of(target) {
            self.emit_visual(ti, CombatVisualKind::Restored);
        }
    }
}

#[cfg(test)]
mod tests;
