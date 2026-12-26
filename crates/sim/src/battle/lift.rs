//! Campaign script load / unload over team member ids.
//! Prefers air / naval carriers, then ordinary vehicles; Full preload embarks
//! instantly, opcode 14 approaches via [`Battle::scenario_board_one`].
//!
//! Script boarding may use flying carriers; the player [`Battle::board`] API
//! rejects Air-zone hosts (c3459be EnterTransport contract). Script unload
//! force-clears holds ([`Battle::scenario_unload_one`]); player DeploySelected
//! soft-unload (Gunner keeps last rider) lives on transport / match deploy.
//! Dying-carrier escape / air liquidation is handled in [`super::transport`]
//! before cull.

use alloc::vec::Vec;

use super::{
    Battle, KIND_BASE, KIND_TANK, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_WATER, SIDE_ALLY,
    SIDE_ENEMY, SIDE_PLAYER,
};

/// Preferred carrier band for one team load.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CarrierClass {
    Air,
    Naval,
    Ground,
}

impl Battle {
    /// Whether `id` is a living on-map kind-1 unit with lift capacity.
    pub fn script_carrier(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        u.hp > 0 && u.kind == KIND_TANK && self.agents[i].lift[0] > 0
    }

    /// Load team members onto preferred carriers among `ids`.
    ///
    /// Returns `true` when nothing remains to board and no passenger in `ids`
    /// is still pending approach. `instant` embarks with [`Battle::embark_at`]
    /// (Full preload, no campaign Enter); otherwise one eligible passenger
    /// approaches per call (real board may raise Enter on arrival).
    /// Rejects non-campaign, ended battles, and sides outside 0/1/2 (no mutation).
    pub fn script_load(&mut self, side: u8, ids: &[u32], instant: bool) -> bool {
        if !self.lift_script_ok(side) {
            return true;
        }
        if ids.is_empty() {
            return true;
        }
        if instant {
            self.script_load_instant(side, ids);
            return !ids.iter().any(|&id| self.scenario_pending(id));
        }
        self.script_load_approach(side, ids)
    }

    /// Unload carriers listed in `ids`. Returns `true` when every listed
    /// carrier hold is empty; blocked exits leave cargo for the next tick.
    /// Rejects non-campaign, ended battles, and sides outside 0/1/2 (no mutation).
    pub fn script_unload(&mut self, side: u8, ids: &[u32]) -> bool {
        if !self.lift_script_ok(side) {
            return true;
        }
        for &id in ids {
            let _ = self.scenario_unload_one(side, id);
        }
        !ids.iter().any(|&id| self.lift_carrier_has_cargo(id))
    }

    /// Team boarding always approaches in play. Instant preload belongs to
    /// reinforcements and is not available through the house command path.
    pub fn ai_team_cargo(&mut self, side: u8, ids: &[u32], unload: bool) -> bool {
        if !self.ai_team_active(side) {
            return false;
        }
        if !unload {
            return self.script_load_approach(side, ids);
        }
        for &id in ids {
            let _ = self.scenario_unload_one(side, id);
        }
        !ids.iter().any(|&id| self.lift_carrier_has_cargo(id))
    }

    /// Campaign script gate: active campaign, no winner, side in {0,1,2}.
    fn lift_script_ok(&self, side: u8) -> bool {
        self.campaign
            && self.winner.is_none()
            && matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY)
    }

    fn script_load_instant(&mut self, side: u8, ids: &[u32]) {
        let class = self.lift_class(ids);
        let carriers = self.lift_carriers(ids, class);
        if carriers.is_empty() {
            return;
        }

        let mut used: Vec<(u32, u32)> = Vec::new();
        for &carrier in &carriers {
            let seed = self.lift_cargo_slots(carrier);
            if seed > 0 {
                used.push((carrier, seed));
            }
        }

        let mut passengers = Vec::new();
        for &id in ids {
            if carriers.contains(&id) {
                continue;
            }
            if self.lift_passenger_ok(side, id) {
                passengers.push(id);
            }
        }

        for pid in passengers {
            let Some(ui) = self.index_of(pid) else {
                continue;
            };
            let size = self.agents[ui].lift[2];
            if size == 0 {
                continue;
            }
            let mut chosen = None;
            for &carrier in carriers.iter().rev() {
                let Some(ci) = self.index_of(carrier) else {
                    continue;
                };
                if self.units[ci].side != side || self.units[ci].hp <= 0 {
                    continue;
                }
                let capacity = self.agents[ci].lift[0];
                let limit = self.agents[ci].lift[1];
                if size > limit {
                    continue;
                }
                let occupied = lift_used_get(&used, carrier);
                if occupied.saturating_add(u32::from(size)) > u32::from(capacity) {
                    continue;
                }
                chosen = Some(carrier);
                break;
            }
            let Some(carrier) = chosen else {
                continue;
            };
            self.cancel_capture(&[pid]);
            self.cancel_garrison(&[pid]);
            let Some(ui) = self.index_of(pid) else {
                continue;
            };
            // Full / instant preload: same cargo path, never campaign Enter.
            self.embark_at(ui, size, carrier, false);
            lift_used_add(&mut used, carrier, size);
        }
    }

    fn script_load_approach(&mut self, side: u8, ids: &[u32]) -> bool {
        if ids.iter().any(|&id| self.scenario_pending(id)) {
            return false;
        }
        let class = self.lift_class(ids);
        let carriers = self.lift_carriers(ids, class);
        if carriers.is_empty() {
            return true;
        }

        for &pid in ids {
            if carriers.contains(&pid) || !self.lift_passenger_ok(side, pid) {
                continue;
            }
            let Some(ui) = self.index_of(pid) else {
                continue;
            };
            let size = self.agents[ui].lift[2];
            if size == 0 {
                continue;
            }
            let mut boarded = false;
            for &carrier in carriers.iter().rev() {
                let Some(ci) = self.index_of(carrier) else {
                    continue;
                };
                if self.units[ci].side != side || self.units[ci].hp <= 0 {
                    continue;
                }
                let capacity = self.agents[ci].lift[0];
                let limit = self.agents[ci].lift[1];
                if self.scenario_board_one(side, pid, size, carrier, capacity, limit) {
                    boarded = true;
                    break;
                }
            }
            if !boarded {
                // No seat for this passenger — try the next; excess is skipped.
                continue;
            }
            if ids.iter().any(|&id| self.scenario_pending(id)) {
                return false;
            }
            // Adjacent embark finished this foot; more eligible → wait next tick.
            return !self.lift_has_boardable(side, ids, &carriers);
        }
        true
    }

    fn lift_class(&self, ids: &[u32]) -> CarrierClass {
        let mut air = false;
        let mut naval = false;
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp <= 0 {
                continue;
            }
            let mobility = self.agents[i].mobility;
            if mobility == MOBILITY_WATER || mobility == MOBILITY_AMPHIBIOUS {
                naval = true;
            }
            if self.script_carrier(id) && mobility == MOBILITY_FLY {
                air = true;
            }
        }
        if air {
            CarrierClass::Air
        } else if naval {
            CarrierClass::Naval
        } else {
            CarrierClass::Ground
        }
    }

    fn lift_carriers(&self, ids: &[u32], class: CarrierClass) -> Vec<u32> {
        let mut out = Vec::new();
        for &id in ids {
            if self.lift_carrier_in_class(id, class) {
                out.push(id);
            }
        }
        out
    }

    fn lift_carrier_in_class(&self, id: u32, class: CarrierClass) -> bool {
        if !self.script_carrier(id) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let mobility = self.agents[i].mobility;
        match class {
            CarrierClass::Air => mobility == MOBILITY_FLY,
            CarrierClass::Naval => mobility == MOBILITY_WATER || mobility == MOBILITY_AMPHIBIOUS,
            CarrierClass::Ground => mobility != MOBILITY_FLY,
        }
    }

    fn lift_passenger_ok(&self, side: u8, id: u32) -> bool {
        if self.is_carried(id) || self.scenario_pending(id) {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        if u.side != side || u.hp <= 0 {
            return false;
        }
        if u.kind == KIND_BASE || self.agents[ui].mobility == MOBILITY_FLY {
            return false;
        }
        if self.is_controlled(id) {
            return false;
        }
        if self.control_links().any(|(controller, _)| controller == id) {
            return false;
        }
        // Already hauling cargo — no nested boarding.
        if self.lift_carrier_has_cargo(id) {
            return false;
        }
        true
    }

    fn lift_has_boardable(&self, side: u8, ids: &[u32], carriers: &[u32]) -> bool {
        for &pid in ids {
            if carriers.contains(&pid) || !self.lift_passenger_ok(side, pid) {
                continue;
            }
            let Some(ui) = self.index_of(pid) else {
                continue;
            };
            let size = self.agents[ui].lift[2];
            if size == 0 {
                continue;
            }
            for &carrier in carriers {
                let Some(ci) = self.index_of(carrier) else {
                    continue;
                };
                if self.units[ci].side != side || self.units[ci].hp <= 0 {
                    continue;
                }
                let capacity = self.agents[ci].lift[0];
                let limit = self.agents[ci].lift[1];
                if size > limit {
                    continue;
                }
                let occupied = self.lift_cargo_slots(carrier);
                if occupied.saturating_add(u32::from(size)) <= u32::from(capacity) {
                    return true;
                }
            }
        }
        false
    }

    fn lift_carrier_has_cargo(&self, id: u32) -> bool {
        // Encapsulated count — no private cargo walk / passengers() scan.
        self.cargo_count(id) > 0
    }

    /// Occupied lift size for `carrier` (cargo + pending reservations).
    fn lift_cargo_slots(&self, carrier: u32) -> u32 {
        self.transport_occupied_size(carrier)
    }
}

fn lift_used_get(used: &[(u32, u32)], carrier: u32) -> u32 {
    used.iter()
        .find(|(id, _)| *id == carrier)
        .map(|(_, n)| *n)
        .unwrap_or(0)
}

fn lift_used_add(used: &mut Vec<(u32, u32)>, carrier: u32, size: u8) {
    if let Some((_, n)) = used.iter_mut().find(|(id, _)| *id == carrier) {
        *n = n.saturating_add(u32::from(size));
    } else {
        used.push((carrier, u32::from(size)));
    }
}

#[cfg(test)]
mod tests;
