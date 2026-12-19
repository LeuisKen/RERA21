//! Campaign TeamType script missions: assign / silent delete / building cover / threat.
//! Outer script layer reissues idle members on a 15-tick cadence when targets are lost.

use super::{
    Battle, KIND_BASE, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, kind_stats,
    maneuvers::Maneuver,
};

/// ScenarioMissionType::Sleep
const MISSION_SLEEP: i32 = 0;
/// ScenarioMissionType::Attack
const MISSION_ATTACK: i32 = 1;
/// ScenarioMissionType::Guard — in-range only, never chase.
const MISSION_GUARD: i32 = 5;
/// ScenarioMissionType::AreaGuard — weapon-range watch; Attack may chase briefly.
const MISSION_AREA_GUARD: i32 = 11;
/// ScenarioMissionType::Stop
const MISSION_STOP: i32 = 13;
/// ScenarioMissionType::Ambush
const MISSION_AMBUSH: i32 = 14;
/// ScenarioMissionType::Hunt — map-wide seek.
const MISSION_HUNT: i32 = 15;
/// ScenarioMissionType::Wait
const MISSION_WAIT: i32 = 28;
/// ScenarioMissionType::AttackMove
const MISSION_ATTACK_MOVE: i32 = 29;

impl Battle {
    /// Campaign script mission for living idle units of `side`.
    /// Side 0/1 only engage the opposing combatant; side 2 stays passive; neutrals ignored.
    pub fn script_assign(&mut self, side: u8, ids: &[u32], mission: i32) {
        if !self.campaign || self.winner.is_some() || side == SIDE_NEUTRAL {
            return;
        }
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.side != side || u.hp <= 0 {
                continue;
            }
            if !matches!(self.agents[i].order, Order::Idle) {
                continue;
            }
            self.assign_mission_at(i, mission);
        }
    }

    /// Silently remove living non-building members of `side`. Clears occupancy, cargo, and
    /// mind-control links; other units are left alone (victims of a deleted controller restore).
    pub fn script_delete(&mut self, side: u8, ids: &[u32]) {
        if !self.campaign || self.winner.is_some() || side == SIDE_NEUTRAL || ids.is_empty() {
            return;
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.side == side && u.hp > 0 && u.kind != KIND_BASE {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return;
        }
        let doomed = core::mem::take(&mut self.order_ids);
        self.cancel_boarding(&doomed);
        self.cancel_capture(&doomed);
        self.cancel_garrison(&doomed);
        for &id in &doomed {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            self.agents[i].order = Order::Idle;
            self.agents[i].retaliate = false;
            self.agents[i].maneuver = Maneuver::None;
            self.agents[i].garrison_target = None;
            self.agents[i].engineer_target = None;
            self.occ_clear_unit_cells(i);
            self.units[i].hp = 0;
            // Silent script removal only — not combat Destroyed / scenario_destroy.
            self.record_campaign_event(super::CampaignEvent::Deleted { id });
        }
        self.order_ids = doomed;
        self.release_lost_control();
        self.cull_passengers();
        self.cull_dead();
    }

    /// Whether cell `(x, y)` lies on the reserved footprint of living building `id`.
    /// Without a reserved footprint, only the anchor cell counts.
    pub fn building_covers(&self, id: u32, x: i32, y: i32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        if u.hp <= 0 || u.kind != KIND_BASE {
            return false;
        }
        match self.footprint(id) {
            Some(fp) => {
                x >= u.x && y >= u.y && x < u.x.saturating_add(fp.w) && y < u.y.saturating_add(fp.h)
            }
            None => u.x == x && u.y == y,
        }
    }

    /// Deterministic integer threat from the bound primary (or kind default) weapon damage.
    /// Not equivalent to the full skirmish / path threat system.
    pub fn script_threat(&self, id: u32) -> u32 {
        let Some(i) = self.index_of(id) else {
            return 0;
        };
        if self.units[i].hp <= 0 {
            return 0;
        }
        let damage = match self.agents[i].spec.as_ref() {
            Some(spec) => spec.damage,
            None => kind_stats(self.units[i].kind).damage,
        };
        damage.max(0) as u32
    }

    fn assign_mission_at(&mut self, ui: usize, mission: i32) {
        match mission {
            MISSION_SLEEP | MISSION_WAIT | MISSION_STOP => {
                self.agents[ui].order = Order::Idle;
                self.agents[ui].retaliate = false;
                self.agents[ui].maneuver = Maneuver::None;
            }
            MISSION_GUARD => {
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                if let Some(target) = self.script_local_foe(ui) {
                    self.agents[ui].order = Order::Guard { target };
                } else {
                    self.agents[ui].order = Order::Idle;
                }
            }
            MISSION_AREA_GUARD => {
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                // In-range acquire as Attack so brief chase is allowed; outer layer reassigns.
                if let Some(target) = self.script_local_foe(ui) {
                    self.agents[ui].order = Order::Attack { target };
                } else {
                    self.agents[ui].order = Order::Idle;
                }
            }
            MISSION_ATTACK | MISSION_HUNT | MISSION_AMBUSH | MISSION_ATTACK_MOVE => {
                self.agents[ui].maneuver = Maneuver::None;
                self.agents[ui].retaliate = false;
                if let Some(target) = self.script_hunt_foe(ui) {
                    self.agents[ui].order = Order::Attack { target };
                } else {
                    self.agents[ui].order = Order::Idle;
                }
            }
            _ => {}
        }
    }

    /// Opposing combatant side for scripted aggression (ally / neutral → none).
    fn script_foe_side(side: u8) -> Option<u8> {
        match side {
            SIDE_PLAYER => Some(SIDE_ENEMY),
            SIDE_ENEMY => Some(SIDE_PLAYER),
            SIDE_ALLY | SIDE_NEUTRAL => None,
            _ => None,
        }
    }

    /// Nearest engageable foe already inside weapon range (uses targeting when available).
    fn script_local_foe(&self, ui: usize) -> Option<u32> {
        if !self.has_weapon(ui) {
            return None;
        }
        let foe = Self::script_foe_side(self.units[ui].side)?;
        let target = self.nearest_living_in_weapon_range(ui, foe)?;
        let ti = self.index_of(target)?;
        if !self.can_engage_target(ui, ti) {
            return None;
        }
        Some(target)
    }

    /// Nearest engageable foe anywhere on the map (Hunt / Attack).
    fn script_hunt_foe(&self, ui: usize) -> Option<u32> {
        if !self.has_weapon(ui) {
            return None;
        }
        let foe = Self::script_foe_side(self.units[ui].side)?;
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        // Prefer an in-range quarry via the spatial index before a full nearest scan.
        if let Some(target) = self.nearest_living_in_weapon_range(ui, foe) {
            if let Some(ti) = self.index_of(target) {
                if self.can_engage_target(ui, ti) {
                    return Some(target);
                }
            }
        }
        let target = self.nearest_living(foe, ux, uy)?;
        let ti = self.index_of(target)?;
        if !self.can_engage_target(ui, ti) {
            return None;
        }
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        CampaignEvent, KIND_BASE, KIND_INFANTRY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL,
        SIDE_PLAYER, Unit, UnitSpec, default_hp,
    };
    use super::{MISSION_AREA_GUARD, MISSION_GUARD, MISSION_HUNT, MISSION_SLEEP};
    use crate::battle::Battle;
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
        vec![false; (w as usize).saturating_mul(h as usize)]
    }

    fn gun(range_cells: i32, damage: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof: 8,
            speed: 5,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn script_assign_guard_area_hunt_and_gates() {
        let mut b = Battle::new(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 10, 0),
                u(4, SIDE_ALLY, KIND_INFANTRY, 5, 0),
            ],
            open_map(12, 1),
        );
        assert!(b.configure(1, gun(3, 20)));
        assert!(b.configure(2, gun(3, 20)));
        assert!(b.configure(3, gun(3, 20)));
        assert!(b.configure(4, gun(3, 20)));

        // Non-campaign / neutral side ignored.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_HUNT);
        assert!(b.order_idle(1));
        b.set_campaign(true);
        b.script_assign(SIDE_NEUTRAL, &[1], MISSION_HUNT);
        assert!(b.order_idle(1));

        // Guard: only the in-range foe (id 2), never the distant one.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
        b.script_stop(SIDE_PLAYER, &[1]);
        assert!(b.order_idle(1));

        // AreaGuard uses Attack so chase is allowed.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_AREA_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));
        b.script_stop(SIDE_PLAYER, &[1]);

        // Hunt reaches the nearest foe even when another is farther.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_HUNT);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));

        // Ally stays passive under Hunt; Sleep clears aggression.
        b.script_stop(SIDE_PLAYER, &[1]);
        b.script_assign(SIDE_ALLY, &[4], MISSION_HUNT);
        assert!(b.order_idle(4));
        let idx = b.index_of(1).unwrap();
        b.agents[idx].order = Order::Attack { target: 2 };
        // Busy units are skipped.
        b.script_assign(SIDE_PLAYER, &[1], MISSION_SLEEP);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));
        b.script_stop(SIDE_PLAYER, &[1]);
        b.script_assign(SIDE_PLAYER, &[1], MISSION_SLEEP);
        assert!(b.order_idle(1));

        b.end_campaign(SIDE_PLAYER);
        b.script_assign(SIDE_ENEMY, &[2], MISSION_HUNT);
        assert!(b.order_idle(2), "ended campaign rejects assign");
    }

    #[test]
    fn script_delete_spares_buildings_and_others() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(3, 2, 1));
        let before = b.units().len();
        b.script_delete(SIDE_ENEMY, &[1, 3, 4]);
        // Building 3 and foreign 4 spared; only id 1 removed.
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 3 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 4 && u.hp > 0));
        assert!(!b.units().iter().any(|u| u.id == 1));
        assert_eq!(b.units().len(), before - 1);
        assert!(b.building_covers(3, 3, 0));
        assert!(b.building_covers(3, 4, 0));
        assert!(!b.building_covers(3, 5, 0));
        // Kind default infantry damage before configure.
        assert_eq!(b.script_threat(2), 12);
        assert!(b.configure(2, gun(2, 40)));
        assert_eq!(b.script_threat(2), 40);
        assert_eq!(b.script_threat(99), 0);
    }

    #[test]
    fn script_assign_enemy_guard_versus_area_guard() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            ],
            open_map(8, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gun(4, 15)));
        assert!(b.configure(2, gun(4, 15)));
        b.script_assign(SIDE_ENEMY, &[1], MISSION_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
        b.script_stop(SIDE_ENEMY, &[1]);
        b.script_assign(SIDE_ENEMY, &[1], MISSION_AREA_GUARD);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));
    }

    #[test]
    fn script_delete_records_deleted_only_for_silent_removals() {
        let mut b = Battle::new(
            8,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 6, 0),
            ],
            open_map(8, 2),
        );
        // Non-campaign: silent delete is a no-op and records nothing.
        b.script_delete(SIDE_ENEMY, &[1, 2]);
        assert!(b.campaign_events().is_empty());
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp > 0));

        b.set_campaign(true);
        // Building 3 + foreign 4 skipped; only living same-side non-bases deleted.
        b.script_delete(SIDE_ENEMY, &[1, 3, 4, 2, 99]);
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Deleted { id: 1 },
                CampaignEvent::Deleted { id: 2 },
            ]
        );
        assert!(!b.units().iter().any(|u| u.id == 1));
        assert!(!b.units().iter().any(|u| u.id == 2));
        assert!(b.units().iter().any(|u| u.id == 3 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 4 && u.hp > 0));
        assert!(b.units().iter().any(|u| u.id == 5 && u.hp > 0));
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Destroyed { .. })),
            "script silent delete must not look like combat death"
        );

        b.clear_campaign_events();
        // scenario_destroy is a different production entry — unsourced Destroyed, never Deleted.
        b.scenario_destroy(&[5]);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 5, attacker: 0 }],
            "scenario_destroy records unsourced Destroyed, not silent Deleted"
        );
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Deleted { .. })),
            "script silent delete must stay exclusive to script_delete"
        );
        assert!(!b.units().iter().any(|u| u.id == 5));
    }
}
