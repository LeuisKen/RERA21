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
mod tests {
    use super::super::{
        KIND_INFANTRY, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER, SIDE_ALLY,
        SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, default_hp,
    };
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn with_enemy(mut units: Vec<Unit>) -> Battle {
        if !units.iter().any(|u| u.side == SIDE_ENEMY && u.hp > 0) {
            units.push(u(99, SIDE_ENEMY, KIND_INFANTRY, 7, 7));
        }
        let mut b = Battle::new(8, 8, units, open_map(8, 8));
        b.set_campaign(true);
        b
    }

    #[test]
    fn script_carrier_requires_live_tank_capacity() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
        ]);
        assert!(b.configure_lift(1, 5, 1, 1));
        assert!(b.configure_lift(3, 0, 1, 1));
        assert!(b.script_carrier(1));
        assert!(!b.script_carrier(2));
        assert!(!b.script_carrier(3));
        assert!(!b.script_carrier(404));
        let dead = b.index_of(1).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.script_carrier(1));
    }

    #[test]
    fn instant_prefers_last_carrier_and_splits_capacity() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(10, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(11, SIDE_PLAYER, KIND_TANK, 1, 1),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 0, 1, 1));
        assert!(b.configure_lift(10, 1, 1, 1));
        assert!(b.configure_lift(11, 2, 1, 1));
        let ids = [1, 2, 3, 10, 11];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        assert!(b.is_carried(3));
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        // Last suitable (11) fills first (capacity 2), remainder on 10.
        assert!(cargo.contains(&(11, 1)));
        assert!(cargo.contains(&(11, 2)));
        assert!(cargo.contains(&(10, 3)));
        assert!(b.index_of(1).is_none());
        assert!(b.index_of(10).is_some());
        assert!(b.index_of(11).is_some());
    }

    #[test]
    fn instant_prefers_naval_over_ground_when_team_has_water() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            u(2, SIDE_PLAYER, KIND_TANK, 2, 3),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 3),
        ]);
        assert!(b.set_mobility(2, MOBILITY_LAND));
        assert!(b.set_mobility(3, MOBILITY_WATER));
        assert!(b.configure_lift(1, 0, 1, 1));
        // Empty land APC is not a preferred naval carrier — it rides as cargo.
        assert!(b.configure_lift(2, 5, 1, 1));
        assert!(b.configure_lift(3, 5, 1, 1));
        let ids = [1, 2, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        assert_eq!(cargo, vec![(3, 1), (3, 2)]);
        assert!(b.index_of(3).is_some());
        assert!(b.index_of(2).is_none());
    }

    #[test]
    fn instant_skips_flyer_building_foreign_and_size_limit() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_BASE, 3, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
            u(9, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        assert!(b.set_mobility(4, MOBILITY_FLY));
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(5, 0, 1, 3));
        assert!(b.configure_lift(9, 4, 1, 1));
        let ids = [1, 2, 3, 4, 5, 9];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(b.is_carried(1));
        assert!(!b.is_carried(2));
        assert!(!b.is_carried(3));
        assert!(!b.is_carried(4));
        assert!(!b.is_carried(5), "size above carrier size_limit");
        assert!(b.index_of(2).is_some());
        assert!(b.index_of(9).is_some());
    }

    #[test]
    fn approach_waits_on_pending_without_reset_then_completes() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 6, 1),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(3, 4, 1, 1));
        let ids = [1, 3];
        assert!(!b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.scenario_pending(1));
        assert!(!b.is_carried(1));
        // Pending must not be re-issued.
        assert!(!b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.scenario_pending(1));
        let mut boarded = false;
        for _ in 0..80 {
            b.tick();
            if b.is_carried(1) {
                boarded = true;
                break;
            }
        }
        assert!(boarded);
        assert!(b.script_load(SIDE_PLAYER, &ids, false));
        assert!(!b.scenario_pending(1));
    }

    #[test]
    fn script_load_unload_reject_non_campaign_ended_and_bad_side() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 4, 1, 1));
        let ids = [1, 3];

        b.set_campaign(false);
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(!b.is_carried(1), "non-campaign must not embark");
        assert!(b.index_of(1).is_some());

        b.set_campaign(true);
        assert!(b.script_load(SIDE_NEUTRAL, &ids, true));
        assert!(!b.is_carried(1), "side 3 must not embark");

        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(b.is_carried(1));
        b.end_campaign(SIDE_PLAYER);
        assert!(b.script_unload(SIDE_PLAYER, &ids));
        assert!(b.is_carried(1), "ended campaign must not unload");
        assert!(b.script_load(SIDE_ALLY, &[2, 3], true));
        assert!(!b.is_carried(2), "ended campaign must not load");
        assert!(b.index_of(2).is_some());
    }

    #[test]
    fn capacity_size_blocks_second_size_two_on_capacity_three() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        // Size=2 already aboard a capacity-3 hold leaves only 1 free — second Size=2 fails.
        assert!(b.configure_lift(1, 0, 1, 2));
        assert!(b.configure_lift(2, 0, 1, 2));
        assert!(b.configure_lift(3, 3, 2, 1));
        let first = [1, 3];
        assert!(b.script_load(SIDE_PLAYER, &first, true));
        assert!(b.is_carried(1));
        assert_eq!(b.lift_cargo_slots(3), 2);
        let second = [2, 3];
        assert!(b.script_load(SIDE_PLAYER, &second, true));
        assert!(
            !b.is_carried(2),
            "occupied size 2 + size 2 exceeds capacity 3"
        );
        assert!(b.index_of(2).is_some());
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        assert_eq!(cargo, vec![(3, 1)]);
    }

    #[test]
    fn approach_skips_excess_when_no_seat() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 1, 1, 1));
        let ids = [1, 2, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.is_carried(1));
        assert!(!b.is_carried(2));
        assert!(b.index_of(2).is_some());
        // Excess remains boardable only if seats free — capacity full → done.
        assert!(b.script_load(SIDE_PLAYER, &ids, false));
    }

    #[test]
    fn a_team_vehicle_lets_its_riders_out_one_per_mission_visit() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 6),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 6, 6),
            u(3, SIDE_PLAYER, KIND_TANK, 5, 5),
            // A target in range does not keep an armed car from opening its door.
            u(4, SIDE_ENEMY, KIND_BASE, 7, 5),
        ]);
        b.set_unload_ticks(14);
        for id in 1..=3 {
            assert!(b.configure_motion(id, 100));
        }
        assert!(b.configure_body_turn(3, 180));
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 2, 1, 1));
        let ids = [1, 2, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        let mut out = Vec::new();
        for _ in 0..80 {
            // The team asks on every step without hurrying the driver.
            let empty = b.script_unload(SIDE_PLAYER, &ids);
            assert_eq!(empty, out.len() == 2);
            b.tick();
            for id in [1, 2] {
                if !b.is_carried(id) && !out.iter().any(|&(seen, _)| seen == id) {
                    out.push((id, b.tick_count()));
                }
            }
        }
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, 2, "the last one in is the first one out");
        assert!((14..=16).contains(&(out[1].1 - out[0].1)), "{out:?}");
    }

    #[test]
    fn unload_retries_when_adjacent_blocked() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 3, 4),
            // Fill the entire Chebyshev-1 ring around the carrier.
            u(10, SIDE_PLAYER, KIND_INFANTRY, 2, 3),
            u(11, SIDE_PLAYER, KIND_INFANTRY, 2, 4),
            u(12, SIDE_PLAYER, KIND_INFANTRY, 2, 5),
            u(13, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            u(14, SIDE_PLAYER, KIND_INFANTRY, 3, 5),
            u(15, SIDE_PLAYER, KIND_INFANTRY, 4, 3),
            u(16, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
            u(17, SIDE_PLAYER, KIND_INFANTRY, 4, 5),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(3, 2, 1, 1));
        let ids = [1, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(b.is_carried(1));
        assert!(
            !b.script_unload(SIDE_PLAYER, &ids),
            "blocked ring must leave cargo aboard"
        );
        assert!(b.is_carried(1));
        // Clear one adjacent cell, then unload succeeds.
        let blocker = b.index_of(10).unwrap();
        b.units[blocker].hp = 0;
        b.tick();
        assert!(b.script_unload(SIDE_PLAYER, &ids));
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
    }

    #[test]
    fn air_class_selected_when_team_has_flying_carrier() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 2),
        ]);
        assert!(b.set_mobility(2, MOBILITY_LAND));
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 5, 1, 1));
        assert!(b.configure_lift(3, 5, 1, 1));
        let ids = [1, 2, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        // Ground APC is cargo under an air preferred band.
        assert_eq!(cargo, vec![(3, 1), (3, 2)]);
    }

    #[test]
    fn amphibious_counts_as_naval_carrier_band() {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 2),
        ]);
        assert!(b.set_mobility(2, MOBILITY_LAND));
        assert!(b.set_mobility(3, MOBILITY_AMPHIBIOUS));
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 5, 1, 1));
        assert!(b.configure_lift(3, 5, 1, 1));
        assert!(b.script_load(SIDE_PLAYER, &[1, 2, 3], true));
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        assert_eq!(cargo, vec![(3, 1), (3, 2)]);
    }

    #[test]
    fn full_preload_never_records_campaign_enter() {
        use super::super::CampaignEvent;
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 4, 1, 1));
        let ids = [1, 2, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        assert!(
            b.campaign_events().is_empty(),
            "Full instant preload must not Enter"
        );
        assert!(b.script_unload(SIDE_PLAYER, &ids));
        assert!(b.campaign_events().is_empty());
        // Contrast: approach board raises Enter on real embark.
        let _ = b.script_load(SIDE_PLAYER, &ids, false);
        if !b.is_carried(1) {
            assert!(b.scenario_pending(1));
            let mut boarded = false;
            for _ in 0..80 {
                b.tick();
                if b.is_carried(1) {
                    boarded = true;
                    break;
                }
            }
            assert!(boarded);
        }
        assert_eq!(
            b.campaign_events()
                .iter()
                .filter(|e| matches!(
                    e,
                    CampaignEvent::Enter {
                        target: 3,
                        actor: 1
                    }
                ))
                .count(),
            1,
            "opcode-14 approach must Enter once on embark"
        );
    }

    #[test]
    fn approach_adjacent_enter_once_unload_silent() {
        use super::super::CampaignEvent;
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(3, 4, 1, 1));
        let ids = [1, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.is_carried(1));
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Enter {
                target: 3,
                actor: 1
            }]
        );
        b.clear_campaign_events();
        assert!(b.script_unload(SIDE_PLAYER, &ids));
        assert!(b.campaign_events().is_empty());
    }

    /// Instant load/unload must reinsert the same ability row (purchase / auto-repair).
    #[test]
    fn script_load_unload_preserves_ability_row() {
        use super::super::{UnitAbilityBind, VeteranLevel};
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 2),
        ]);
        assert!(b.configure_lift(1, 0, 1, 1));
        assert!(b.configure_lift(3, 4, 1, 1));
        let bind = UnitAbilityBind {
            purchase: 777,
            cost: 777,
            self_healing: true,
            initial_level: VeteranLevel::Veteran,
            ..Default::default()
        };
        assert!(b.configure_abilities(1, bind));
        let before = b.veteran_level(1);
        let ids = [1, 3];
        assert!(b.script_load(SIDE_PLAYER, &ids, true));
        assert!(b.is_carried(1));
        assert!(b.index_of(1).is_none(), "limbo drops roster ability row");
        assert!(b.script_unload(SIDE_PLAYER, &ids));
        assert!(!b.is_carried(1));
        let ui = b.index_of(1).expect("restored");
        assert_eq!(b.veteran_level(1), before);
        assert!(
            ui < b.abilities.rows.len() && b.abilities.rows[ui].purchase == 777,
            "purchase survives limbo ownership"
        );
        assert!(
            b.abilities.rows[ui].self_heal.enabled,
            "self-heal survives exit so off-carrier repair still works"
        );
    }
}
