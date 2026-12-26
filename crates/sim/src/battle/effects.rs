//! Campaign scripted destroy / ownership transfer / cell damage / teleport / heal,
//! plus skirmish/campaign worker exact-cell recall.

use alloc::vec::Vec;

use super::{
    Battle, CombatVisualKind, KIND_BASE, LossCause, MOBILITY_AMPHIBIOUS, MOBILITY_FLY,
    MOBILITY_LAND, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, maneuvers::Maneuver,
    rings,
};
use crate::combat::debris::Blast;

impl Battle {
    /// Force a campaign loss without a specific infantry death sequence.
    pub fn scenario_destroy(&mut self, ids: &[u32]) {
        self.scenario_destroy_with(ids, 1);
    }

    /// A direct trigger deals the remaining health as damage, bypassing defenses.
    /// Its warhead selects the infantry sequence, but adds no splash of its own.
    pub fn scenario_destroy_with(&mut self, ids: &[u32], infantry_death: u8) {
        if !self.campaign || self.winner.is_some() || ids.is_empty() {
            return;
        }
        self.order_ids.clear();
        for &id in ids {
            if self.index_of(id).is_some_and(|i| self.units[i].hp > 0) || self.is_carried(id) {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        let doomed = core::mem::take(&mut self.order_ids);
        if !doomed.is_empty() {
            self.kill_scenario_ids(&doomed, Some((LossCause::Forced, infantry_death)));
        }
        self.order_ids = doomed;
    }

    /// Transfer living units to `side`. Returns live ids that flipped or were already on `side`.
    /// Rejects non-campaign, ended battles, and sides outside player / enemy / ally.
    pub fn scenario_transfer(&mut self, ids: &[u32], side: u8) -> Vec<u32> {
        if !self.campaign || self.winner.is_some() || !transfer_side_ok(side) || ids.is_empty() {
            return Vec::new();
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp > 0 {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        let batch = core::mem::take(&mut self.order_ids);

        // After gate checks: always detach control and update cargo, including cargo-only input.
        self.detach_scenario_control(ids);
        let cargo_hit = self.scenario_cargo(ids, Some(side));
        if batch.is_empty() && cargo_hit.is_empty() {
            return Vec::new();
        }

        if !batch.is_empty() {
            self.cancel_boarding(&batch);
            self.cancel_capture(&batch);
            self.cancel_garrison(&batch);
            for &id in &batch {
                let Some(i) = self.index_of(id) else {
                    continue;
                };
                if self.units[i].hp <= 0 {
                    continue;
                }
                // Same-side transfer still clears orders; side assign is idempotent.
                self.clear_scenario_orders(i);
                if self.units[i].kind == KIND_BASE && self.units[i].side != side {
                    self.set_auto_repair(id, false);
                }
                self.assign_side(i, side);
            }
        }

        let mut out = batch;
        out.extend(cargo_hit);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The scripted blast of a trigger. The warhead goes off five times: at the
    /// centre of the cell and a third of a cell away from it on both axes.
    /// A structure fills the cell and is in all five. Without CellSpread, a
    /// vehicle at the centre is in one, and infantry stand between them.
    pub fn scenario_blast(&mut self, x: i32, y: i32, blast: Blast, prone: Option<u16>) {
        const THIRD: i32 = 256 / 3;
        if !self.campaign || self.winner.is_some() || blast.damage <= 0 || !self.in_bounds(x, y) {
            return;
        }
        self.ensure_occupancy();
        let floor = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or(0, |c| c.surface_z(false, 0, 0));
        // An empty cell passes the damage on to a bridge deck.
        if self
            .cell_index(x, y)
            .is_some_and(|cell| self.layer_mark(cell, MOBILITY_LAND) == 0)
        {
            let _ = self.scenario_bridge_cell_damage(x, y);
        }
        for (dx, dy) in [(0, 0), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let point = [x * 256 + dx * THIRD, y * 256 + dy * THIRD, floor];
            for (id, applied) in self.scripted_hits(point, blast, prone) {
                self.scenario_wound(id, applied, blast.infantry_death);
            }
        }
    }

    /// A weapon detonated by a trigger hits once at the waypoint, on the
    /// bridge deck when present. It has no primary target or firing unit.
    pub fn scenario_detonate(&mut self, x: i32, y: i32, blast: Blast, prone: Option<u16>) {
        if !self.campaign || self.winner.is_some() || blast.damage <= 0 {
            return;
        }
        let Some(cell) = self.cell_index(x, y) else {
            return;
        };
        self.ensure_occupancy();
        let deck = self.high_deck_at(cell);
        let z = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map_or(0, |c| c.surface_z(deck, 0, 0));
        let hits = self.scripted_hits([x * 256, y * 256, z], blast, prone);
        if hits.is_empty() {
            let _ = self.scenario_bridge_cell_damage(x, y);
        }
        for (id, applied) in hits {
            self.scenario_wound(id, applied, blast.infantry_death);
        }
    }

    /// Apply positive damage to the living unit or building footprint covering `(x, y)`.
    /// Does not record shots or invent an attacker.
    pub fn scenario_damage(&mut self, x: i32, y: i32, amount: i32) {
        if !self.campaign || self.winner.is_some() || amount <= 0 {
            return;
        }
        self.ensure_occupancy();
        let Some(ci) = self.cell_index(x, y) else {
            return;
        };
        // Script cell damage prefers the ground layer; air only when ground is empty.
        let mark = {
            let ground = self.layer_mark(ci, MOBILITY_LAND);
            if ground != 0 {
                ground
            } else {
                self.layer_mark(ci, MOBILITY_FLY)
            }
        };
        if mark == 0 {
            // Empty cell: forward to bridge deck damage when field bridges are wired.
            let _ = self.scenario_bridge_cell_damage(x, y);
            return;
        }
        let ui = mark.saturating_sub(1) as usize;
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            let _ = self.scenario_bridge_cell_damage(x, y);
            return;
        }
        self.scenario_wound(self.units[ui].id, amount, 1);
    }

    fn scenario_wound(&mut self, id: u32, amount: i32, infantry_death: u8) {
        let Some(ui) = self.index_of(id) else { return };
        let before = self.units[ui].hp;
        if before <= 0 {
            return;
        }
        let after = before.saturating_sub(amount);
        // Script damage is attacker-less (`is_combat=false`); defer to pending so
        // post-observe calls survive until the next advance_projectiles cleanup.
        if after > 0 {
            self.push_campaign_health_change(id, ui, before, after, false);
            self.units[ui].hp = after;
            return;
        }
        self.kill_scenario_ids(&[id], Some((LossCause::Damage, infantry_death)));
    }

    /// Script / empty-cell damage against a bridge deck at `(x, y)`.
    ///
    /// Half-then-collapse through [`Battle::field_damage_bridge_cell`]: real overlay
    /// pieces, terrain deck clear, and ground passability sync on collapse.
    /// Source-free (no attacker id). Returns whether a piece collapsed.
    pub fn scenario_bridge_cell_damage(&mut self, x: i32, y: i32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        if !self.in_bounds(x, y) {
            return false;
        }
        self.field_damage_bridge_cell(x, y)
    }

    /// Chrono-teleport living ground units near `(x, y)`. Campaign only.
    ///
    /// Skips dead units, buildings, flyers, and limbo passengers (cargo stays with
    /// the carrier). Illegal / out-of-bounds destinations are a full no-op. Placement
    /// walks a map-bounded [`rings::Rings`] spiral per mobility, sharing
    /// occupancy so units never overlap. Each mode exhausts independently.
    /// Orders / boarding / capture / garrison clear only for units that actually move.
    pub fn scenario_teleport(&mut self, ids: &[u32], x: i32, y: i32) -> Vec<u32> {
        if !self.campaign || self.winner.is_some() || ids.is_empty() || !self.in_bounds(x, y) {
            return Vec::new();
        }
        self.ensure_occupancy();
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 || u.kind == KIND_BASE {
                continue;
            }
            if self.agents[i].mobility == MOBILITY_FLY {
                continue;
            }
            if self.is_carried(id) {
                continue;
            }
            self.order_ids.push(id);
        }
        self.order_ids.sort_unstable_by(|a, b| b.cmp(a));
        self.order_ids.dedup();
        let mut batch = core::mem::take(&mut self.order_ids);
        if batch.is_empty() {
            return Vec::new();
        }

        // Independent spiral cursors per mobility so land keeps searching after water
        // exhausts a dry waypoint (same pattern as assign_move_destinations).
        let mut spirals = [
            rings::Rings::new(x, y, self.width, self.height),
            rings::Rings::new(x, y, self.width, self.height),
            rings::Rings::new(x, y, self.width, self.height),
            rings::Rings::new(x, y, self.width, self.height),
        ];
        let mut mode_done = [false; 4];
        let mut wrote = 0usize;
        for idx in 0..batch.len() {
            let id = batch[idx];
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE {
                continue;
            }
            if self.agents[ui].mobility == MOBILITY_FLY {
                continue;
            }
            let mode = self.agents[ui].mobility;
            let slot = if mode <= MOBILITY_AMPHIBIOUS {
                mode as usize
            } else {
                MOBILITY_LAND as usize
            };
            if mode_done[slot] {
                continue;
            }
            let cell = loop {
                let Some((cx, cy)) = spirals[slot].next() else {
                    mode_done[slot] = true;
                    break None;
                };
                if !self.terrain_passable(cx, cy, mode) {
                    continue;
                }
                let Some(ci) = self.cell_index(cx, cy) else {
                    continue;
                };
                // Ground teleport only claims the ground layer; air occupants stay.
                let occ = self.layer_mark(ci, mode);
                if occ != 0 {
                    let oi = (occ as usize).saturating_sub(1);
                    if oi != ui {
                        continue;
                    }
                }
                break Some((cx, cy));
            };
            let Some((nx, ny)) = cell else {
                // This mobility's local spiral is exhausted; later units of other modes continue.
                continue;
            };

            self.leave_stance(ui);
            self.clear_scenario_orders(ui);
            self.occ_clear_unit_cells(ui);
            self.units[ui].x = nx;
            self.units[ui].y = ny;
            if let Some(ci) = self.cell_index(nx, ny) {
                self.set_layer_mark(ci, mode, (ui as u32).saturating_add(1));
            }
            self.occ_dirty = false;
            batch[wrote] = id;
            wrote += 1;
        }
        batch.truncate(wrote);
        if !batch.is_empty() {
            self.cancel_boarding(&batch);
            self.cancel_capture(&batch);
            self.cancel_garrison(&batch);
            self.invalidate_targeting_index();
        }
        batch
    }

    /// Restore a living building to [`Battle::unit_max_hp`]. Campaign only; no credit cost.
    pub fn scenario_heal_base(&mut self, id: u32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        let max = self.unit_max_hp(ui);
        self.units[ui].hp = max;
        self.set_auto_repair(id, false);
        true
    }

    /// Exact-cell recall for an armed worker. Works in skirmish and campaign.
    ///
    /// Allowed only when the battle is open, the unit is alive, mobile, land or amphibious,
    /// marked `worker`, and not carried. Destination must be a different in-bounds cell that
    /// is terrain-passable for the unit's mobility with a free ground occupancy layer (air
    /// occupants may remain). No neighbor/spiral search; does not open
    /// [`Battle::scenario_teleport`] for ordinary combat.
    ///
    /// On success: leave stance, clear conflicting orders / paths / boarding / capture /
    /// garrison, sync origin and destination occupancy, invalidate targeting. Failures leave
    /// the unit and commands unchanged.
    pub fn recall_worker(&mut self, id: u32, x: i32, y: i32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        if u.hp <= 0 || u.kind == KIND_BASE || !self.unit_mobile(ui) {
            return false;
        }
        if !self.agents[ui].worker {
            return false;
        }
        let mode = self.agents[ui].mobility;
        if mode != MOBILITY_LAND && mode != MOBILITY_AMPHIBIOUS {
            return false;
        }
        if self.is_carried(id) {
            return false;
        }
        if u.x == x && u.y == y {
            return false;
        }
        if !self.terrain_passable(x, y, mode) {
            return false;
        }
        self.ensure_occupancy();
        let Some(ci) = self.cell_index(x, y) else {
            return false;
        };
        // Ground layer must be free; air layer is left alone.
        if self.layer_mark(ci, mode) != 0 {
            return false;
        }

        if self.chrono_frozen(ui) {
            return false;
        }
        self.commit_warp(ui, (x, y), ci, false, false, None);
        true
    }

    /// Clear one skirmish combatant's on-map and limbo presence.
    ///
    /// Allowed only when non-campaign, open, seats configured, and `side` is a registered
    /// combatant (player or AI). `neutral_buildings` are ids the caller already filtered as
    /// returnable / wall buildings that should flip to [`SIDE_NEUTRAL`] instead of dying.
    ///
    /// After gates pass, marks `side` eliminated (combatant / team rows kept) before wipe.
    ///
    /// Phase 1 with an empty mind-control graph: split returnable buildings vs the rest, flip
    /// buildings to neutral, then one batched [`Self::kill_scenario_ids`]. When any control
    /// link exists, snapshot living on-map owners and reconfirm ownership / HP per id so a
    /// prior kill that restored victims cannot mis-kill them.
    ///
    /// Phase 2 flips still-owned living transport passengers to neutral without touching other
    /// riders, then destroys any remaining same-owner residue (on-map or limbo).
    ///
    /// TODO(compat): per-id wipe order and same-tick mind-control release while links exist
    /// are not verified yet — keep the ownership recheck path; do not invent a new order.
    pub fn eliminate_skirmish_owner(&mut self, side: u8, neutral_buildings: &[u32]) {
        if self.campaign || self.winner.is_some() || !self.skirmish_configured() {
            return;
        }
        if !self.is_combatant(side) {
            return;
        }
        self.mark_skirmish_eliminated(side);

        if self.control_links().next().is_none() {
            // No links: direct neutral split + one destroy batch (no per-id army walk).
            let mut neutrals: Vec<u32> = Vec::new();
            let mut doomed: Vec<u32> = Vec::new();
            for u in &self.units {
                if u.hp <= 0 || u.side != side {
                    continue;
                }
                if u.kind == KIND_BASE && neutral_buildings.contains(&u.id) {
                    neutrals.push(u.id);
                } else {
                    doomed.push(u.id);
                }
            }
            for id in neutrals {
                self.neutralize_skirmish_building(id);
            }
            if !doomed.is_empty() {
                self.kill_scenario_ids(&doomed, None);
            }
        } else {
            // Links present: reconfirm ownership before each action.
            let snapshot: Vec<u32> = self
                .units
                .iter()
                .filter(|u| u.hp > 0 && u.side == side)
                .map(|u| u.id)
                .collect();
            for id in snapshot {
                let Some(ui) = self.index_of(id) else {
                    continue;
                };
                if self.units[ui].hp <= 0 || self.units[ui].side != side {
                    continue;
                }
                if self.units[ui].kind == KIND_BASE && neutral_buildings.contains(&id) {
                    self.neutralize_skirmish_building(id);
                    continue;
                }
                self.kill_scenario_ids(&[id], None);
            }
        }

        // Phase 2: still-owned living cargo → neutral; leftover same-owner objects → destroy.
        self.skirmish_neutralize_cargo(side);
        let mut doomed: Vec<u32> = self
            .units
            .iter()
            .filter(|u| u.hp > 0 && u.side == side)
            .map(|u| u.id)
            .collect();
        let cargo_left: Vec<u32> = self
            .passengers()
            .filter(|(_, u)| u.hp > 0 && u.side == side)
            .map(|(_, u)| u.id)
            .collect();
        doomed.extend(cargo_left);
        doomed.sort_unstable();
        doomed.dedup();
        if doomed.is_empty() {
            return;
        }
        let _ = self.scenario_cargo(&doomed, None);
        self.kill_scenario_ids(&doomed, None);
    }

    /// Listed returnable / wall building: detach control, clear orders, flip to neutral.
    fn neutralize_skirmish_building(&mut self, id: u32) {
        let Some(ui) = self.index_of(id) else {
            return;
        };
        if self.units[ui].hp <= 0 {
            return;
        }
        self.detach_scenario_control(&[id]);
        let batch = [id];
        self.cancel_boarding(&batch);
        self.cancel_capture(&batch);
        self.cancel_garrison(&batch);
        self.clear_scenario_orders(ui);
        self.set_auto_repair(id, false);
        self.assign_side(ui, SIDE_NEUTRAL);
    }

    /// Heal a living mobile unit by direct HP `amount`, capped at [`Battle::unit_max_hp`].
    ///
    /// Uses the existing id index. Rejects missing / dead / building / non-mobile targets and
    /// non-positive `amount`. Returns `false` when HP would not change. Does not touch orders,
    /// side, vision, or credits.
    pub fn heal_mobile(&mut self, id: u32, amount: i32) -> bool {
        if amount <= 0 {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE || !self.unit_mobile(ui) {
            return false;
        }
        let max = self.unit_max_hp(ui);
        let before = self.units[ui].hp;
        if before >= max {
            return false;
        }
        let next = before.saturating_add(amount).min(max);
        if next == before {
            return false;
        }
        self.units[ui].hp = next;
        true
    }

    /// Elimination removes a defeated side without an incoming hit. Campaign
    /// damage carries the cause and the warhead's infantry death sequence.
    fn kill_scenario_ids(&mut self, ids: &[u32], hit: Option<(LossCause, u8)>) {
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        self.cancel_garrison(ids);
        self.cancel_entry(ids);
        let mut forced_carriers = Vec::new();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp <= 0 {
                continue;
            }
            let before = self.units[i].hp;
            self.units[i].hp = 0;
            if let Some((cause, code)) = hit {
                // The next target can already be dead when a payload chains.
                // Resolve each loss before compacting the roster or unbinding cargo.
                if self.units[i].in_parasite_limbo() {
                    self.take_charge(id);
                } else {
                    if cause == LossCause::Forced && self.carried_count() != 0 {
                        forced_carriers.push(id);
                    }
                    self.push_campaign_health_change(id, i, before, 0, false);
                    self.scripted_fall(i, code, cause);
                }
            }
            self.clear_scenario_orders(i);
            self.occ_clear_unit_cells(i);
            self.record_campaign_event(super::CampaignEvent::Destroyed { id, attacker: 0 });
        }
        // A house-wide purge can name passengers too. Keep gunners through
        // the carrier's death blast, then remove named riders before any
        // transport killed by a chain reaction can eject them.
        if matches!(hit, Some((LossCause::Forced, _))) {
            for id in self.scenario_cargo(ids, None) {
                self.record_campaign_event(super::CampaignEvent::Destroyed { id, attacker: 0 });
            }
        }
        self.release_lost_control();
        self.cull_passengers_without_escape(&forced_carriers);
        self.cull_dead();
    }

    pub(super) fn clear_scenario_orders(&mut self, ui: usize) {
        if ui >= self.agents.len() {
            return;
        }
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.agents[ui].maneuver = Maneuver::None;
        self.agents[ui].garrison_target = None;
        self.agents[ui].engineer_target = None;
        // Scenario order reset also drops sleep / hunt.
        self.agents[ui].sleeping = false;
        self.agents[ui].hunting = false;
    }
}

fn transfer_side_ok(side: u8) -> bool {
    matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY)
}

#[cfg(test)]
mod tests {
    use super::super::{
        CampaignEvent, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, MOBILITY_FLY,
        MOBILITY_LAND, MOBILITY_WATER, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER,
        Special, Unit, UnitSpec, default_hp,
    };
    use crate::battle::Battle;
    use crate::combat::debris::Blast;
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

    fn absolute(damage: i32, spread_256: u16, edge_1000: u16) -> Blast {
        Blast {
            damage,
            verses: [1000; 11],
            spread_256,
            edge_1000,
            ..Blast::default()
        }
    }

    /// Damage by CellSpread=2 and PercentAtMax=0 around a blast at (4, 4). The
    /// values are the health that the original game took from infantry there.
    #[test]
    fn scripted_blast_goes_off_at_the_centre_and_four_diagonal_points() {
        // Offsets from the centre of the cell, in leptons.
        for (dx, dy, expected) in [
            (64, -64, 374),
            (-64, 64, 374),
            (64, 64, 374),
            (-192, -64, 285),
            (-64, -192, 285),
            (192, 64, 285),
            (-320, 64, 170),
            (64, -320, 170),
            (320, -64, 170),
            (-192, -192, 224),
            (-192, -320, 127),
            (320, 192, 127),
            (320, -320, 62),
            (-320, 320, 62),
        ] {
            let units = vec![
                u(1, SIDE_PLAYER, KIND_TANK, 4, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 11, 11),
            ];
            let mut b = Battle::new(12, 12, units, open_map(12, 12));
            b.set_campaign(true);
            b.ensure_occupancy();
            // Move the blast instead of the target, which stands on (4, 4).
            let total: i32 = [(0, 0), (-1, -1), (1, -1), (-1, 1), (1, 1)]
                .into_iter()
                .flat_map(|(ox, oy)| {
                    let point = [1024 - dx + ox * 85, 1024 - dy + oy * 85, 0];
                    b.scripted_hits(point, absolute(100, 512, 0), None)
                })
                .map(|(id, hit)| {
                    assert_eq!(id, 1);
                    hit
                })
                .sum();
            assert!(
                (total - expected).abs() <= 1,
                "({dx}, {dy}): {total} instead of {expected}"
            );
        }
    }

    #[test]
    fn scripted_blast_hits_structures_five_times_vehicles_once_and_spares_infantry() {
        let units = vec![
            u(1, SIDE_ENEMY, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            u(4, SIDE_PLAYER, KIND_BASE, 8, 0),
        ];
        let mut b = Battle::new(10, 4, units, open_map(10, 4));
        b.set_campaign(true);
        assert!(b.reserve_structure(1, 3, 3));
        for unit in &mut b.units {
            unit.hp = 1000;
        }
        // Walking infantry stand on a spot beside the centre of the cell.
        assert!(b.configure_locomotor(3, crate::battle::LocomotorKind::Foot));
        let agent = &mut b.agents[2];
        agent.motion.walk = Some(Default::default());
        agent.motion.scale = 1;
        agent.spec = Some(UnitSpec {
            max_hp: 1000,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 1,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        });
        assert!(b.set_unit_sub_cell(3, 2));
        // Any cell of the foundation counts once. Its neighbour does not.
        for (x, y) in [(2, 2), (3, 0), (4, 0), (5, 0)] {
            b.scenario_blast(x, y, absolute(100, 0, 1000), None);
        }
        let hp: Vec<_> = b.units().iter().map(|unit| unit.hp).collect();
        assert_eq!(hp, [500, 900, 1000, 1000]);
    }

    #[test]
    fn destroy_removes_units_and_buildings_with_gates() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 2),
        );
        assert!(b.reserve_structure(2, 2, 1));
        b.scenario_destroy(&[1, 2]);
        assert!(b.units().iter().any(|x| x.id == 1));
        b.set_campaign(true);
        b.scenario_destroy(&[1, 2]);
        assert!(!b.units().iter().any(|x| x.id == 1));
        assert!(!b.units().iter().any(|x| x.id == 2));
        assert!(b.units().iter().any(|x| x.id == 3 && x.hp > 0));
        // Freed footprint cells accept a reinforce.
        assert!(b.reinforce(u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 0)));
        b.end_campaign(SIDE_PLAYER);
        let n = b.units().len();
        b.scenario_destroy(&[3]);
        assert_eq!(b.units().len(), n, "ended campaign rejects destroy");
    }

    #[test]
    fn destroy_releases_control_and_carrier_cargo() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(4, SIDE_PLAYER, KIND_TANK, 2, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let verses = [1000; 11];
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        let ai = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b.control_fire(ai, ti));
        assert!(b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);

        assert!(b.board(&[(3, 1)], 4, 4, 1));
        assert_eq!(b.carried_count(), 1);

        b.scenario_destroy(&[1, 4]);
        assert!(!b.is_controlled(2));
        assert_eq!(
            b.units().iter().find(|x| x.id == 2).map(|x| x.side),
            Some(SIDE_ENEMY),
            "victim restores when controller is destroyed"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(3).is_none(), "passenger dies with carrier");
        assert!(b.index_of(4).is_none());
    }

    #[test]
    fn destroy_hidden_passenger_spares_carrier() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert_eq!(b.carried_count(), 2);

        b.scenario_destroy(&[1]);
        assert!(!b.is_carried(1));
        assert!(b.is_carried(2));
        assert_eq!(b.carried_count(), 1);
        assert!(b.index_of(1).is_none(), "deleted cargo is not restored");
        assert!(
            b.index_of(3).is_some_and(|i| b.units[i].hp > 0),
            "carrier survives passenger-only destroy"
        );
        assert!(b.unload(3));
        assert!(b.index_of(2).is_some());
        assert!(b.index_of(1).is_none());
    }

    #[test]
    fn transfer_flips_side_clears_orders_same_side_returns() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.scenario_transfer(&[1], SIDE_PLAYER).is_empty());
        b.set_campaign(true);
        let idx = b.index_of(1).unwrap();
        b.agents[idx].order = Order::Attack { target: 3 };
        b.agents[idx].retaliate = true;

        let got = b.scenario_transfer(&[1, 2, 99], SIDE_PLAYER);
        assert_eq!(got, vec![1, 2]);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_PLAYER);
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
        assert!(b.order_idle(1));
        assert!(!b.agents[b.index_of(1).unwrap()].retaliate);

        // Same side still listed.
        let again = b.scenario_transfer(&[1, 3], SIDE_PLAYER);
        assert_eq!(again, vec![1, 3]);
        assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_PLAYER);

        assert!(b.scenario_transfer(&[1], SIDE_NEUTRAL).is_empty());
        assert!(b.scenario_transfer(&[1], 9).is_empty());
        b.end_campaign(SIDE_PLAYER);
        assert!(b.scenario_transfer(&[2], SIDE_ALLY).is_empty());
    }

    #[test]
    fn transfer_same_side_clears_control_and_orders() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let verses = [1000; 11];
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
        assert!(b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
        let vi = b.index_of(2).unwrap();
        b.agents[vi].order = Order::Attack { target: 3 };
        b.agents[vi].retaliate = true;

        let got = b.scenario_transfer(&[2], SIDE_PLAYER);
        assert_eq!(got, vec![2]);
        assert!(!b.is_controlled(2));
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_PLAYER,
            "same-side detach keeps takeover side"
        );
        assert!(b.order_idle(2));
        assert!(!b.agents[b.index_of(2).unwrap()].retaliate);
    }

    #[test]
    fn transfer_drops_control_without_restoring_new_side() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let verses = [1000; 11];
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
        assert!(b.is_controlled(2));
        let got = b.scenario_transfer(&[2], SIDE_ALLY);
        assert_eq!(got, vec![2]);
        assert!(!b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ALLY);
    }

    #[test]
    fn transfer_boarded_passenger_merges_ids_and_keeps_side() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));

        // Cargo-only input still transfers and returns the limbo id.
        let cargo_only = b.scenario_transfer(&[1], SIDE_ENEMY);
        assert_eq!(cargo_only, vec![1]);
        let sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
        assert_eq!(sides, vec![(1, SIDE_ENEMY), (2, SIDE_PLAYER)]);

        // Merge on-map + cargo hits, sorted unique.
        let merged = b.scenario_transfer(&[4, 2, 99], SIDE_ALLY);
        assert_eq!(merged, vec![2, 4]);
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ALLY);
        let sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
        assert_eq!(sides, vec![(1, SIDE_ENEMY), (2, SIDE_ALLY)]);

        assert!(b.unload(3));
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ALLY);
        assert!(b.index_of(3).is_some_and(|i| b.units[i].hp > 0));
    }

    #[test]
    fn damage_hits_cell_and_footprint_without_forged_shots() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 0),
            ],
            open_map(6, 2),
        );
        assert!(b.reserve_structure(2, 2, 1));
        b.scenario_damage(1, 0, 40);
        assert_eq!(
            b.units[b.index_of(1).unwrap()].hp,
            default_hp(KIND_INFANTRY)
        );
        b.set_campaign(true);

        let before = b.units[b.index_of(1).unwrap()].hp;
        b.scenario_damage(1, 0, 40);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, before - 40);
        assert!(b.shots().is_empty());
        assert!(b.hits().is_empty());

        // Footprint cell (4,0) covers building anchored at (3,0) with w=2.
        let bhp = b.units[b.index_of(2).unwrap()].hp;
        b.scenario_damage(4, 0, 25);
        assert_eq!(b.units[b.index_of(2).unwrap()].hp, bhp - 25);

        b.scenario_damage(1, 0, 0);
        b.scenario_damage(1, 0, -5);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, before - 40);

        // Lethal damage removes the unit and frees the cell.
        b.scenario_damage(1, 0, 10_000);
        assert!(b.index_of(1).is_none());
        assert!(b.reinforce(u(5, SIDE_PLAYER, KIND_INFANTRY, 1, 0)));
    }

    #[test]
    fn scenario_damage_health_pending_promotes_next_tick_not_early() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        let ui = b.index_of(1).unwrap();
        b.units[ui].hp = 80;
        let max = b.unit_max_hp(ui);

        // Post-observe script damage: readable stays empty until next advance.
        b.scenario_damage(1, 0, 30);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, 50);
        assert!(
            b.campaign_health_changes().is_empty(),
            "pending must not surface before next tick cleanup"
        );
        assert!(b.hits().is_empty());
        assert!(b.shots().is_empty());

        // Second script hit before promote must not duplicate or drop the first.
        b.scenario_damage(1, 0, 10);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, 40);

        b.tick();
        let ch = b.campaign_health_changes();
        assert_eq!(ch.len(), 2, "both pending entries promoted once");
        assert_eq!(ch[0], (1, 80.min(max), 50.min(max), max, false));
        assert_eq!(ch[1], (1, 50.min(max), 40.min(max), max, false));

        // Next cleanup clears the promoted buffer; no replay.
        b.tick();
        assert!(b.campaign_health_changes().is_empty());
    }

    #[test]
    fn scenario_damage_non_campaign_creates_no_health_events() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        let before = b.units[b.index_of(1).unwrap()].hp;
        b.scenario_damage(1, 0, 40);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, before);
        assert!(b.campaign_health_changes().is_empty());
    }

    #[test]
    fn scenario_bridge_cell_damage_gates_and_empty_cell_path() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 0)],
            open_map(4, 1),
        );
        // Non-campaign / ended: no bridge collapse.
        assert!(!b.scenario_bridge_cell_damage(1, 0));
        b.set_campaign(true);
        assert!(!b.scenario_bridge_cell_damage(-1, 0));
        // Empty cell with no piece: source-free no-op (no forged attacker / Destroyed).
        b.clear_campaign_events();
        b.scenario_damage(1, 0, 50);
        assert!(b.campaign_events().is_empty());
        assert!(!b.scenario_bridge_cell_damage(1, 0));
    }

    #[test]
    fn scenario_bridge_cell_damage_hits_deck_and_syncs_passability() {
        use super::super::overlay_ids;
        let mut b = Battle::new(
            6,
            2,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 0)],
            open_map(6, 2),
        );
        b.set_campaign(true);
        // Mid-span wood piece (not a head): first hit halves, second collapses.
        assert!(b.field_add_bridge(2, 0, overlay_ids::LOW_WOOD_MIN + 8, 100));
        assert!(b.terrain_passable(2, 0, MOBILITY_LAND));
        assert!(
            !b.scenario_bridge_cell_damage(2, 0),
            "first hit only damages"
        );
        let pieces = b.field_bridge_pieces();
        let hp = pieces
            .iter()
            .find(|p| p.x == 2 && p.y == 0)
            .map(|p| p.hp)
            .unwrap_or(0);
        assert_eq!(hp, 50);
        assert!(b.scenario_bridge_cell_damage(2, 0), "second hit collapses");
        let collapsed = b
            .field_bridge_pieces()
            .iter()
            .find(|p| p.x == 2 && p.y == 0)
            .map(|p| p.hp == 0)
            .unwrap_or(true);
        assert!(collapsed);
        // Collapse clears the terrain deck; empty-cell script path stays source-free.
        b.clear_campaign_events();
        b.scenario_damage(2, 0, 50);
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn scenario_damage_empty_cell_collapses_bridge_via_deck() {
        use super::super::overlay_ids;
        let mut b = Battle::new(
            4,
            1,
            vec![u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0)],
            open_map(4, 1),
        );
        b.set_campaign(true);
        assert!(b.field_add_bridge(1, 0, overlay_ids::LOW_WOOD_MIN + 8, 80));
        // Occupancy empty → scenario_damage forwards to bridge deck.
        b.scenario_damage(1, 0, 1);
        let hp = b
            .field_bridge_pieces()
            .iter()
            .find(|p| p.x == 1 && p.y == 0)
            .map(|p| p.hp)
            .unwrap_or(0);
        assert_eq!(hp, 40, "empty-cell script damage half-hits the deck");
        b.scenario_damage(1, 0, 1);
        let dead = b
            .field_bridge_pieces()
            .iter()
            .find(|p| p.x == 1 && p.y == 0)
            .map(|p| p.hp == 0)
            .unwrap_or(true);
        assert!(
            dead,
            "second empty-cell hit collapses through real bridge layer"
        );
    }

    #[test]
    fn scenario_damage_lethal_records_unsourced_destroyed_and_frees_cell() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        let before = b.units[b.index_of(1).unwrap()].hp;
        b.clear_campaign_events();

        // Non-lethal: HP drops, no Destroyed / Deleted.
        b.scenario_damage(1, 0, 40);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, before - 40);
        assert!(b.campaign_events().is_empty());

        b.clear_campaign_events();
        b.scenario_damage(1, 0, 10_000);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 1, attacker: 0 }],
            "script cell kill is unsourced Destroyed, never Deleted"
        );
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Deleted { .. }))
        );
        assert!(b.index_of(1).is_none());
        assert!(b.shots().is_empty());
        assert!(b.hits().is_empty());
        // Occupancy released so a new unit can enter the same cell.
        assert!(b.reinforce(u(9, SIDE_PLAYER, KIND_INFANTRY, 1, 0)));
    }

    #[test]
    fn scenario_damage_lethal_building_clears_footprint_and_events_once() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(2, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(7, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.reserve_structure(2, 2, 1));
        b.clear_campaign_events();

        // Hit via covered footprint cell (4,0), not only the anchor.
        b.scenario_damage(4, 0, 10_000);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 0 }]
        );
        assert_eq!(
            b.campaign_events()
                .iter()
                .filter(|e| matches!(e, CampaignEvent::Destroyed { id: 2, .. }))
                .count(),
            1,
            "one lethal application records Destroyed once"
        );
        assert!(b.index_of(2).is_none());
        assert!(!b.building_covers(2, 3, 0));
        assert!(!b.building_covers(2, 4, 0));
        // Both footprint cells free after prune.
        // reinforce_as requires fresh ids strictly above living max (here 7).
        assert!(b.reinforce(u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 0)));
        assert!(b.reinforce(u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 0)));
    }

    #[test]
    fn teleport_places_descending_without_overlap_and_gates() {
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
                u(3, SIDE_PLAYER, KIND_BASE, 6, 6),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            ],
            open_map(8, 8),
        );
        assert!(b.set_mobility(4, MOBILITY_FLY));
        assert!(b.scenario_teleport(&[1, 2], 4, 4).is_empty());

        b.set_campaign(true);
        assert!(b.scenario_teleport(&[1, 2], -1, 0).is_empty());
        assert!(b.scenario_teleport(&[1, 2], 99, 99).is_empty());

        let i1 = b.index_of(1).unwrap();
        b.agents[i1].order = Order::Move { x: 7, y: 7 };
        b.agents[i1].retaliate = true;

        let moved = b.scenario_teleport(&[1, 2, 3, 4, 99], 4, 4);
        assert_eq!(moved, vec![2, 1], "id descending; skip base/flyer/missing");
        let p1 = b.units[b.index_of(1).unwrap()];
        let p2 = b.units[b.index_of(2).unwrap()];
        assert_eq!((p2.x, p2.y), (4, 4), "highest id takes the waypoint");
        assert_ne!((p1.x, p1.y), (p2.x, p2.y));
        assert!((p1.x - 4).abs().max((p1.y - 4).abs()) <= 10);
        assert_eq!(b.units[b.index_of(3).unwrap()].x, 6, "building stays");
        assert_eq!(b.units[b.index_of(4).unwrap()].x, 2, "flyer stays");
        assert!(b.order_idle(1));
        assert!(!b.agents[b.index_of(1).unwrap()].retaliate);

        b.end_campaign(SIDE_PLAYER);
        let after = b.units[b.index_of(1).unwrap()];
        assert!(b.scenario_teleport(&[1], 0, 0).is_empty());
        assert_eq!(
            (
                b.units[b.index_of(1).unwrap()].x,
                b.units[b.index_of(1).unwrap()].y
            ),
            (after.x, after.y)
        );
    }

    #[test]
    fn teleport_skips_blocked_cells_and_keeps_cargo_with_carrier() {
        let mut blocked = open_map(5, 5);
        // Seal the waypoint; spiral must step to a free neighbor.
        blocked[2 * 5 + 2] = true;
        let mut b = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
            ],
            blocked,
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));

        let moved = b.scenario_teleport(&[3, 1, 2], 2, 2);
        assert_eq!(moved, vec![3], "cargo ids do not teleport alone");
        let tank = b.units[b.index_of(3).unwrap()];
        assert_ne!((tank.x, tank.y), (2, 2), "blocked waypoint skipped");
        assert!((tank.x - 2).abs().max((tank.y - 2).abs()) <= 10);
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        assert_eq!(b.carried_count(), 2);
    }

    #[test]
    fn teleport_uses_nearest_legal_map_cell_beyond_ten_rings() {
        let mut blocked = vec![true; 15];
        blocked[11] = false;
        blocked[14] = false;
        let mut b = Battle::new(
            15,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 14, 0)],
            blocked,
        );
        b.set_campaign(true);
        assert_eq!(b.scenario_teleport(&[1], 0, 0), vec![1]);
        assert_eq!(b.units[b.index_of(1).unwrap()].x, 11);
    }

    #[test]
    fn teleport_stops_when_local_spiral_is_full() {
        // Only two land-passable cells exist near the waypoint; third unit stays put.
        let mut blocked = vec![true; 25];
        blocked[2 * 5 + 2] = false;
        blocked[5 + 2] = false;
        let mut b = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            ],
            blocked,
        );
        b.set_campaign(true);
        let moved = b.scenario_teleport(&[1, 2, 3], 2, 2);
        assert_eq!(
            moved,
            vec![3, 2],
            "land spiral stops when local pocket is full"
        );
        assert_eq!(
            (
                b.units[b.index_of(1).unwrap()].x,
                b.units[b.index_of(1).unwrap()].y
            ),
            (0, 0)
        );
        let a = b.units[b.index_of(3).unwrap()];
        let c = b.units[b.index_of(2).unwrap()];
        assert_eq!((a.x, a.y), (2, 2));
        assert_eq!((c.x, c.y), (2, 1));
    }

    #[test]
    fn teleport_mixed_land_sea_skips_exhausted_water_only() {
        // Surfaces map with no water near the dry waypoint: highest-id ship fails,
        // but land units still place via their own Rings cursor.
        let w = 8;
        let h = 8;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
                u(5, SIDE_PLAYER, KIND_TANK, 0, 1),
            ],
            open_map(w, h),
        );
        b.set_surfaces(open_map(w, h), open_map(w, h));
        assert!(b.set_mobility(1, MOBILITY_LAND));
        assert!(b.set_mobility(2, MOBILITY_LAND));
        assert!(b.set_mobility(5, MOBILITY_WATER));
        b.set_campaign(true);

        let land = b.index_of(1).unwrap();
        b.agents[land].order = Order::Move { x: 7, y: 7 };
        b.agents[land].retaliate = true;
        let ship = b.index_of(5).unwrap();
        b.agents[ship].order = Order::Move { x: 6, y: 6 };
        b.agents[ship].retaliate = true;

        let moved = b.scenario_teleport(&[1, 2, 5], 4, 4);
        assert_eq!(
            moved,
            vec![2, 1],
            "water mode exhausts; land continues by id desc"
        );
        let p1 = b.units[b.index_of(1).unwrap()];
        let p2 = b.units[b.index_of(2).unwrap()];
        let p5 = b.units[b.index_of(5).unwrap()];
        assert_eq!((p2.x, p2.y), (4, 4));
        assert_ne!((p1.x, p1.y), (p2.x, p2.y));
        assert!((p1.x - 4).abs().max((p1.y - 4).abs()) <= 10);
        assert_eq!((p5.x, p5.y), (0, 1), "ship stays when no water cell");
        assert!(b.order_idle(1));
        assert!(!b.agents[b.index_of(1).unwrap()].retaliate);
        assert!(!b.order_idle(5), "unmoved ship keeps its order");
        assert!(b.agents[b.index_of(5).unwrap()].retaliate);
    }

    #[test]
    fn heal_base_fills_living_building_without_gates_bypass() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 2),
        );
        assert!(b.reserve_structure(1, 2, 1));
        let max = default_hp(KIND_BASE);
        let ui = b.index_of(1).unwrap();
        b.units[ui].hp = max / 2;
        assert!(!b.scenario_heal_base(1));

        b.set_campaign(true);
        assert!(b.scenario_heal_base(1));
        assert_eq!(b.units[ui].hp, max);
        assert!(!b.scenario_heal_base(2), "infantry rejected");
        assert!(!b.scenario_heal_base(99));

        b.units[ui].hp = 1;
        b.end_campaign(SIDE_PLAYER);
        assert!(!b.scenario_heal_base(1));
        assert_eq!(b.units[ui].hp, 1);
    }

    #[test]
    fn heal_mobile_rejects_full_hp_and_invalid_targets() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_BASE, 2, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 5, 0),
            ],
            open_map(6, 2),
        );
        assert!(b.reserve_structure(2, 2, 1));
        let max = default_hp(KIND_INFANTRY);
        let ui = b.index_of(1).unwrap();
        assert_eq!(b.units[ui].hp, max);
        assert!(!b.heal_mobile(1, 5), "full hp is no-op");
        assert_eq!(b.units[ui].hp, max);

        assert!(!b.heal_mobile(1, 0));
        assert!(!b.heal_mobile(1, -3));
        assert!(!b.heal_mobile(99, 10));
        assert!(!b.heal_mobile(2, 10), "building rejected");

        let dead = b.index_of(3).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.heal_mobile(3, 10), "dead rejected");
    }

    #[test]
    fn heal_mobile_restores_damaged_up_to_max_without_side_effects() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(6, 2),
        );
        let max = default_hp(KIND_INFANTRY);
        let ui = b.index_of(1).unwrap();
        b.units[ui].hp = max / 2;
        b.agents[ui].order = Order::Attack { target: 2 };
        b.agents[ui].retaliate = true;
        let side = b.units[ui].side;
        let credits_before = b.credits();

        assert!(b.heal_mobile(1, 10));
        assert_eq!(b.units[ui].hp, max / 2 + 10);
        assert_eq!(b.units[ui].side, side);
        assert_eq!(b.agents[ui].order, Order::Attack { target: 2 });
        assert!(b.agents[ui].retaliate);
        assert_eq!(b.credits(), credits_before);

        // Cap at unit_max_hp; still reports a change when some HP was applied.
        b.units[ui].hp = max - 3;
        assert!(b.heal_mobile(1, 50));
        assert_eq!(b.units[ui].hp, max);
        assert_eq!(b.agents[ui].order, Order::Attack { target: 2 });
        assert_eq!(b.units[ui].side, side);

        assert!(!b.heal_mobile(1, 1), "already at cap");
        assert_eq!(b.units[ui].hp, max);
    }

    #[test]
    fn damage_prefers_ground_over_stacked_air() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.set_mobility(2, MOBILITY_FLY));
        b.set_campaign(true);
        let g = b.index_of(1).unwrap();
        let a = b.index_of(2).unwrap();
        b.units[g].hp = 80;
        b.units[a].hp = 80;
        b.scenario_damage(1, 0, 30);
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, 50, "ground preferred");
        assert_eq!(
            b.units[b.index_of(2).unwrap()].hp,
            80,
            "air spared while ground lives"
        );
    }

    #[test]
    fn damage_hits_air_when_ground_layer_empty() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.set_mobility(2, MOBILITY_FLY));
        b.set_campaign(true);
        let a = b.index_of(2).unwrap();
        b.units[a].hp = 70;
        b.scenario_damage(1, 0, 25);
        assert_eq!(b.units[b.index_of(2).unwrap()].hp, 45);
    }

    #[test]
    fn teleport_claims_ground_under_flyer_without_moving_air() {
        let mut b = Battle::new(
            6,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
            ],
            open_map(6, 6),
        );
        assert!(b.set_mobility(4, MOBILITY_FLY));
        b.set_campaign(true);
        let flyer_before = b.units[b.index_of(4).unwrap()];
        let moved = b.scenario_teleport(&[1], 3, 3);
        assert_eq!(moved, vec![1]);
        let land = b.units[b.index_of(1).unwrap()];
        let flyer = b.units[b.index_of(4).unwrap()];
        assert_eq!((land.x, land.y), (3, 3), "ground may share flyer cell");
        assert_eq!(
            (flyer.x, flyer.y),
            (flyer_before.x, flyer_before.y),
            "flyer must stay put"
        );
        assert_eq!(b.agents[b.index_of(4).unwrap()].mobility, MOBILITY_FLY);
    }

    #[test]
    fn recall_worker_rejects_unreachable_oob_occupied_and_non_worker() {
        let mut blocked = open_map(6, 4);
        blocked[6 + 3] = true; // (3,1) impassable — y*w+x with y=1,w=6
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            blocked,
        );
        b.set_worker(1, true);
        let ui = b.index_of(1).unwrap();
        b.agents[ui].order = Order::Move { x: 5, y: 0 };
        b.agents[ui].retaliate = true;

        assert!(!b.recall_worker(1, 3, 1), "blocked terrain");
        assert!(!b.recall_worker(1, -1, 0), "out of bounds");
        assert!(!b.recall_worker(1, 99, 0), "out of bounds far");
        assert!(!b.recall_worker(1, 2, 0), "occupied ground");
        assert!(!b.recall_worker(3, 1, 1), "non-worker");
        assert!(!b.recall_worker(99, 1, 1), "missing id");
        assert_eq!(
            (
                b.units[b.index_of(1).unwrap()].x,
                b.units[b.index_of(1).unwrap()].y
            ),
            (0, 0)
        );
        assert_eq!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { x: 5, y: 0 },
            "failure must not clear orders"
        );
        assert!(b.agents[b.index_of(1).unwrap()].retaliate);
    }

    #[test]
    fn recall_worker_places_exact_cell_clears_orders_skirmish_and_campaign() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        b.set_worker(1, true);
        let ui = b.index_of(1).unwrap();
        b.agents[ui].order = Order::Attack { target: 9 };
        b.agents[ui].retaliate = true;

        // Skirmish (non-campaign) exact recall.
        assert!(b.recall_worker(1, 3, 2));
        let p = b.units[b.index_of(1).unwrap()];
        assert_eq!((p.x, p.y), (3, 2));
        assert!(b.order_idle(1));
        assert!(!b.agents[b.index_of(1).unwrap()].retaliate);

        // Same cell rejected; unit stays.
        assert!(!b.recall_worker(1, 3, 2));
        let events = b.combat_visuals();
        assert_eq!(events.len(), 2, "a rejected recall must not emit effects");
        assert_eq!((events[0].x, events[0].y), (0, 0));
        assert_eq!((events[1].x, events[1].y), (3, 2));
        assert!(events.iter().all(|event| event.tick == b.tick_count()));
        assert!(matches!(
            events[0].kind,
            super::CombatVisualKind::WarpOut(_)
        ));
        assert!(matches!(
            events[1].kind,
            super::CombatVisualKind::WarpArrival {
                defer_ring: false,
                ..
            }
        ));
        assert_eq!(
            (
                b.units[b.index_of(1).unwrap()].x,
                b.units[b.index_of(1).unwrap()].y
            ),
            (3, 2)
        );

        // Campaign path also works; shares flyer cell without moving air.
        assert!(b.set_mobility(2, MOBILITY_FLY));
        b.set_campaign(true);
        let flyer_before = b.units[b.index_of(2).unwrap()];
        assert!(b.recall_worker(1, 1, 0));
        assert_eq!(
            (
                b.units[b.index_of(1).unwrap()].x,
                b.units[b.index_of(1).unwrap()].y
            ),
            (1, 0)
        );
        assert_eq!(
            (
                b.units[b.index_of(2).unwrap()].x,
                b.units[b.index_of(2).unwrap()].y
            ),
            (flyer_before.x, flyer_before.y),
            "air layer preserved"
        );

        // Ended battle rejects further recall.
        b.end_campaign(SIDE_PLAYER);
        assert!(!b.recall_worker(1, 4, 1));
        assert_eq!(
            (
                b.units[b.index_of(1).unwrap()].x,
                b.units[b.index_of(1).unwrap()].y
            ),
            (1, 0)
        );
    }

    #[test]
    fn recall_worker_blocks_arbitrary_teleport_and_ineligible_modes() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 2, 0),
                u(4, SIDE_PLAYER, KIND_BASE, 4, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(6, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(7, SIDE_PLAYER, KIND_TANK, 2, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        b.set_worker(1, true);
        assert!(b.set_mobility(2, MOBILITY_FLY));
        b.set_worker(2, true);
        assert!(b.set_mobility(3, MOBILITY_WATER));
        b.set_worker(3, true);
        assert!(b.set_mobility(5, MOBILITY_AMPHIBIOUS));
        b.set_worker(5, true);
        b.set_worker(6, true);
        // Adjacent embark into limbo; carried ids leave the roster.
        assert!(b.board(&[(6, 1)], 7, 1, 1));
        assert!(b.is_carried(6));
        assert!(b.index_of(6).is_none());

        // Non-worker cannot exact-jump; scenario_teleport stays campaign-gated.
        assert!(!b.recall_worker(9, 3, 1));
        assert!(b.scenario_teleport(&[9], 3, 1).is_empty());
        assert_eq!(
            (
                b.units[b.index_of(9).unwrap()].x,
                b.units[b.index_of(9).unwrap()].y
            ),
            (5, 3)
        );

        assert!(!b.recall_worker(2, 3, 1), "flyer rejected");
        assert!(!b.recall_worker(3, 3, 1), "water-only rejected");
        assert!(!b.recall_worker(4, 3, 1), "building rejected");
        assert!(!b.recall_worker(6, 3, 1), "carried rejected");

        // Amphibious worker may land on an exact free cell.
        assert!(b.recall_worker(5, 3, 2));
        assert_eq!(
            (
                b.units[b.index_of(5).unwrap()].x,
                b.units[b.index_of(5).unwrap()].y
            ),
            (3, 2)
        );
    }

    #[test]
    fn eliminate_skirmish_owner_rejects_unconfigured_and_foreign_list() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_BASE, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
                u(4, SIDE_ENEMY, KIND_BASE, 6, 0),
            ],
            open_map(8, 3),
        );
        assert!(b.reserve_structure(2, 1, 1));
        assert!(b.reserve_structure(4, 1, 1));

        // Unconfigured seats: full no-op.
        b.eliminate_skirmish_owner(SIDE_ENEMY, &[4]);
        assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ENEMY);
        assert!(b.index_of(3).is_some_and(|i| b.units[i].hp > 0));

        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        // Foreign building in the neutral list must not flip the player's wall.
        b.eliminate_skirmish_owner(SIDE_ENEMY, &[2, 4]);
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_PLAYER,
            "non-own list entry ignored"
        );
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_NEUTRAL);
        assert!(b.index_of(3).is_none(), "enemy mobile cleared");
        assert!(b.index_of(1).is_some_and(|i| b.units[i].hp > 0));
    }

    #[test]
    fn eliminate_skirmish_owner_walls_neutral_and_frees_cells() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(6, 3),
        );
        assert!(b.reserve_structure(2, 2, 1));
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));

        b.eliminate_skirmish_owner(SIDE_ENEMY, &[2]);
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_NEUTRAL,
            "wall listed for return becomes neutral"
        );
        assert!(b.units[b.index_of(2).unwrap()].hp > 0);
        assert!(b.index_of(3).is_none());
        // Freed infantry cell accepts a reinforce.
        assert!(b.reinforce(u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 0)));
    }

    #[test]
    fn eliminate_skirmish_owner_neutralizes_own_cargo_only() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_TANK, 1, 2),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.scenario_board_one(SIDE_ENEMY, 1, 1, 3, 4, 1));
        assert!(b.scenario_board_one(SIDE_ENEMY, 2, 1, 3, 4, 1));
        // Simulate mixed limbo ownership without relaxing campaign board gates.
        let _ = b.scenario_cargo(&[1], Some(SIDE_PLAYER));
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));

        b.eliminate_skirmish_owner(SIDE_PLAYER, &[]);
        assert!(b.index_of(9).is_none(), "on-map player cleared");
        let cargo: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
        assert_eq!(
            cargo,
            vec![(1, SIDE_NEUTRAL), (2, SIDE_ENEMY)],
            "only eliminated-side passenger flips; peer rider stays"
        );
        assert!(
            b.index_of(3).is_some_and(|i| b.units[i].hp > 0),
            "foreign carrier survives"
        );
    }

    #[test]
    fn eliminate_skirmish_owner_batch_clears_marks_and_spares_others() {
        let mut b = Battle::new(
            12,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_BASE, 1, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
                u(6, SIDE_ENEMY, KIND_BASE, 6, 0),
                u(7, SIDE_ENEMY, KIND_TANK, 8, 0),
                u(8, 4, KIND_INFANTRY, 10, 0),
            ],
            open_map(12, 3),
        );
        assert!(b.reserve_structure(2, 1, 1));
        assert!(b.reserve_structure(6, 1, 1));
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        assert!(b.control_links().next().is_none());

        b.eliminate_skirmish_owner(SIDE_ENEMY, &[6]);
        assert!(b.skirmish_eliminated(SIDE_ENEMY));
        assert!(!b.skirmish_eliminated(SIDE_PLAYER));
        assert!(!b.skirmish_eliminated(4));
        assert!(b.is_combatant(SIDE_ENEMY), "seat row kept after defeat");
        assert!(b.hostile(SIDE_PLAYER, SIDE_ENEMY));

        assert!(b.index_of(3).is_none());
        assert!(b.index_of(4).is_none());
        assert!(b.index_of(5).is_none());
        assert!(b.index_of(7).is_none());
        assert_eq!(
            b.units[b.index_of(6).unwrap()].side,
            SIDE_NEUTRAL,
            "listed building batched to neutral"
        );
        assert!(b.units[b.index_of(6).unwrap()].hp > 0);
        assert_eq!(
            b.units[b.index_of(1).unwrap()].side,
            SIDE_PLAYER,
            "other combatant spared"
        );
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
        assert!(b.index_of(1).is_some_and(|i| b.units[i].hp > 0));
        assert_eq!(b.units[b.index_of(8).unwrap()].side, 4);
        assert!(b.index_of(8).is_some_and(|i| b.units[i].hp > 0));
    }

    #[test]
    fn eliminate_skirmish_owner_with_control_link_rechecks_restored_victim() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_BASE, 3, 0),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 6, 0),
            ],
            open_map(8, 3),
        );
        assert!(b.reserve_structure(3, 1, 1));
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let verses = [1000; 11];
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
        assert!(b.control_links().next().is_some());
        assert!(b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));

        b.eliminate_skirmish_owner(SIDE_PLAYER, &[3]);
        assert!(b.skirmish_eliminated(SIDE_PLAYER));
        assert!(b.index_of(1).is_none(), "controller cleared");
        assert!(
            b.control_links().next().is_none(),
            "link released with controller"
        );
        assert_eq!(
            b.units[b.index_of(2).unwrap()].side,
            SIDE_ENEMY,
            "restored victim not mis-killed after release"
        );
        assert!(b.units[b.index_of(2).unwrap()].hp > 0);
        assert_eq!(
            b.units[b.index_of(3).unwrap()].side,
            SIDE_NEUTRAL,
            "listed building neutralized under link path"
        );
        assert!(b.units[b.index_of(3).unwrap()].hp > 0);
        assert!(
            b.index_of(4).is_some_and(|i| b.units[i].hp > 0),
            "other combatant spared"
        );
    }

    #[test]
    fn scenario_destroy_records_unsourced_destroyed_for_unit_and_cargo() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(5, SIDE_ENEMY, KIND_BASE, 4, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        b.clear_campaign_events();

        b.scenario_destroy(&[3, 5]);
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 3, attacker: 0 },
                CampaignEvent::Destroyed { id: 5, attacker: 0 },
                CampaignEvent::Destroyed { id: 1, attacker: 0 },
            ],
            "script kill is unsourced; passenger inherits carrier attacker 0"
        );
        assert!(b.index_of(1).is_none());
        assert!(b.index_of(3).is_none());
        assert!(b.index_of(5).is_none());

        // Non-campaign must not grow the buffer.
        let mut plain = Battle::new(
            3,
            1,
            vec![u(7, SIDE_ENEMY, KIND_INFANTRY, 0, 0)],
            open_map(3, 1),
        );
        plain.scenario_destroy(&[7]);
        assert!(plain.campaign_events().is_empty());
        assert!(plain.index_of(7).is_some());
    }

    #[test]
    fn scenario_destroy_listed_passenger_only_is_unsourced() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        b.clear_campaign_events();
        b.scenario_destroy(&[1]);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 1, attacker: 0 }]
        );
        assert!(b.is_carried(2));
        assert!(b.index_of(3).is_some_and(|i| b.units[i].hp > 0));
    }
}
