//! Timed charge placement: footprint-aware chase range, one-hit stop, fuse
//! retention after the planter dies, and splash detonation via bound warhead knobs.
//!
//! Hit-time plant lives in [`super::control::warheads`]; fuse clocks live in
//! [`super::control::status`]. This module owns engage distance and chase
//! goals. A charge explodes in the shared chain of [`super::projectiles`].
//! FireOnce stop is applied in `warhead_hit` after plant.

use super::{Battle, KIND_BASE, KIND_INFANTRY, maneuvers::Maneuver};

impl Battle {
    /// The selected object that owns the pointer is chosen before filtering
    /// the receivers of its action. Keep encounter order on an exact tie.
    pub fn disarm_cursor(&self, ids: &[u32], target: u32) -> bool {
        if self.visible_ivan_ticks(target).is_none() {
            return false;
        }
        self.pointer_member(ids, target)
            .is_some_and(|id| self.is_player_engineer(id))
    }

    // Disarming is a directed contact shot. Keep engineers out of passive
    // acquisition and ordinary attacks, including against enemy carriers.
    fn disarm_pair(&self, ui: usize, ti: usize) -> bool {
        let id = self.units[ui].id;
        let target = self.units[ti];
        ui != ti
            && target.hp > 0
            && self.agents[ti].motion.bridge_fall == 0
            && self.is_player_engineer(id)
            && !self.is_berserk(id)
            && !self.factory_delivering(ui)
            && self.weapon_powered(ui)
            && self.has_ivan_charge(target.id)
            && self
                .select_engage_weapon(ui, ti)
                .is_some_and(|(slot, _)| self.warhead_effects(id, slot).bomb_disarm)
    }

    /// A visible attached bomb takes precedence over repair, capture and
    /// passenger entry. The firing order itself tracks the carrier object.
    pub fn can_disarm_charge(&self, id: u32, target: u32) -> bool {
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.winner.is_none()
            && self.ivan_ticks_for(target, self.units[ui].side).is_some()
            && self.disarm_pair(ui, ti)
    }

    pub fn order_disarm_charge(&mut self, ids: &[u32], target: u32) -> &[u32] {
        self.order_ids.clear();
        for &id in ids {
            if self.can_disarm_charge(id, target) {
                self.order_ids.push(id);
            }
        }
        if self.order_ids.is_empty() {
            return &[];
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        self.cancel_boarding_for_orders();
        self.cancel_engineer_for_orders();
        for n in 0..self.order_ids.len() {
            if let Some(ui) = self.index_of(self.order_ids[n]) {
                self.assign_explicit_attack(ui, target);
            }
        }
        &self.order_ids
    }

    pub(super) fn charge_weapon_vs(&self, ui: usize, ti: usize) -> bool {
        self.agents[ui].special.engineer || self.ivan_weapon_vs(ui, ti)
    }

    /// Detection gates the command. Once issued, recheck the weapon and
    /// physical charge, including a fuse that expired during the approach.
    pub(super) fn charge_action_ready(&self, ui: usize, ti: usize) -> bool {
        if self.agents[ui].special.engineer {
            self.disarm_pair(ui, ti)
        } else {
            self.charge_target_open(self.units[ti].id) && self.can_engage_target(ui, ti)
        }
    }

    pub fn can_plant_charge(&self, id: u32, target: u32) -> bool {
        if id == target || self.winner.is_some() || !self.warhead_effects(id, 0).ivan_bomb {
            return false;
        }
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.player_controls_at(ui)
            && self.units[ui].hp > 0
            && self.units[ti].hp > 0
            && !self.is_controlled(id)
            && self.charge_target_open(target)
            && self.can_engage_target(ui, ti)
    }

    /// True when `ui`'s selected (or primary) warhead plants timed charges.
    pub(super) fn ivan_weapon_vs(&self, ui: usize, ti: usize) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        if self.units[ui].hp <= 0 || self.units[ti].hp <= 0 {
            return false;
        }
        let id = self.units[ui].id;
        if self.warhead_effects(id, 0).ivan_bomb {
            return true;
        }
        let slot = self
            .select_engage_weapon(ui, ti)
            .map(|(s, _)| s)
            .unwrap_or(0);
        slot > 0 && self.warhead_effects(id, slot).ivan_bomb
    }

    /// A contact weapon can only be released from a completed step. The
    /// destination cell is already reserved while the planter walks to it.
    pub(super) fn ivan_in_range(&self, ui: usize, ti: usize) -> bool {
        let Some((slot, weapon)) = self.select_engage_weapon(ui, ti) else {
            return false;
        };
        let agent = &self.agents[ui];
        if agent.move_cooldown != 0 && self.units[ui].kind == KIND_INFANTRY {
            return false;
        }
        let gun = &agent.ballistics[usize::from(slot)];
        let reach = if gun.cell_rangefinding {
            self.cell_weapon_reach(ui, ti)
        } else {
            self.vehicle_reach(ui, ti)
        };
        if !reach.allows(weapon.range_256, gun.minimum_256, gun.style == 1) {
            return false;
        }
        // Direct fire gets a foundation allowance. A walk already in progress
        // has a separate destination: reach the weapon's cell range or the
        // nearest accessible face of a structure too wide to enter that range.
        let target = self.units[ti].id;
        if let Maneuver::ChargeStation { target: held, cell } = agent.maneuver
            && held == target
        {
            let u = self.units[ui];
            return (u.x, u.y) == cell;
        }
        if agent.maneuver != (Maneuver::ChargeApproach { target })
            || reach.within_horizontal(weapon.range_256 as u64)
        {
            return true;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        let (w, h) = self.footprint(target).map_or((1, 1), |f| (f.w, f.h));
        let along_x = (t.x..t.x + w).contains(&u.x);
        let along_y = (t.y..t.y + h).contains(&u.y);
        self.adjacent_to_capture_target(ui, ti) && (along_x || along_y)
    }

    /// Chase goal for a placement or disarm tool.
    /// `None` when already in range (stand and fire) or the pair is illegal.
    pub(super) fn ivan_chase_goal(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.charge_weapon_vs(ui, ti) {
            return None;
        }
        let target = self.units[ti].id;
        if self.has_ivan_charge(target) != self.agents[ui].special.engineer {
            return None;
        }
        if self.ivan_in_range(ui, ti) {
            return None;
        }
        self.ensure_occupancy();
        let building_walk = self.units[ti].kind == KIND_BASE && self.is_walking_infantry(ui);
        let measured = self
            .select_engage_weapon(ui, ti)
            .filter(|(slot, _)| {
                building_walk && self.agents[ui].ballistics[usize::from(*slot)].cell_rangefinding
            })
            .map(|(slot, weapon)| (slot, weapon.range_256));
        if let Some((slot, range)) = measured
            && range >= 512
        {
            let held = match self.agents[ui].maneuver {
                Maneuver::ChargeStation { target: old, cell } if old == target => Some(cell),
                _ => None,
            };
            let goal = self.infantry_firing_cell(ui, ti, slot, range, held);
            self.agents[ui].maneuver = goal.map_or(Maneuver::None, |cell| {
                Maneuver::ChargeStation { target, cell }
            });
            return goal;
        }
        if !self.adjacent_to_capture_target(ui, ti) {
            // Approach the live footprint from the planter's side. Sending
            // the occupied cell through ordinary move resolution picks the
            // first free cell in scan order, even behind a stationary victim.
            let goal = self.ingress_approach_cell(ui, ti);
            if measured.is_some() {
                // If the route closes, a legal shot from the current cell is
                // still allowed. Never hold a stale movement reservation.
                self.agents[ui].maneuver = if goal.is_some() {
                    Maneuver::ChargeApproach { target }
                } else {
                    Maneuver::None
                };
            }
            return goal;
        }
        // A diagonal neighbour can still be outside contact range. Move
        // along the perimeter only if the next cell improves the approach.
        let u = self.units[ui];
        let (cx, cy) = self.entry_goal(ti);
        let dx = (cx - u.x).signum();
        let dy = (cy - u.y).signum();
        let goal = [(u.x + dx, u.y), (u.x, u.y + dy)]
            .into_iter()
            .filter(|&(x, y)| (x, y) != (u.x, u.y) && self.capture_edge_cell_valid(ui, ti, x, y))
            .min_by_key(|&(x, y)| x.abs_diff(cx) + y.abs_diff(cy));
        if goal.is_none() && self.agents[ui].maneuver == (Maneuver::ChargeApproach { target }) {
            self.agents[ui].maneuver = Maneuver::None;
        }
        goal
    }
}

#[cfg(test)]
mod tests;
