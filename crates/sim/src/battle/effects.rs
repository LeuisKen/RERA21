//! Campaign scripted destroy / ownership transfer / cell damage / teleport / heal,
//! plus skirmish/campaign worker exact-cell recall.

use alloc::vec::Vec;

use super::{
    Battle, KIND_BASE, LossCause, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, Order,
    SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, WarheadEffects, maneuvers::Maneuver, rings,
};
use crate::combat::debris::{self, Blast, Loss};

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
        let mut batch = core::mem::take(&mut self.order_ids);
        batch.clear();
        let mut includes_parked = false;
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp > 0 {
                batch.push(id);
                if self.units[i].kind == KIND_BASE {
                    let prior = batch.len();
                    batch.extend(self.parked_aircraft(i));
                    includes_parked |= batch.len() != prior;
                }
            }
        }
        batch.sort_unstable();
        batch.dedup();

        // After gate checks: always detach control and update cargo, including cargo-only input.
        self.detach_scenario_control(ids);
        if includes_parked {
            self.detach_scenario_control(&batch);
        }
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
    pub fn scenario_blast(&mut self, x: i32, y: i32, blast: Blast, effects: WarheadEffects) {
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
        if !effects.psychedelic
            && !effects.psychic_damage
            && self
                .cell_index(x, y)
                .is_some_and(|cell| self.layer_mark(cell, MOBILITY_LAND) == 0)
        {
            let _ = self.scenario_bridge_cell_damage(x, y);
        }
        for (dx, dy) in [(0, 0), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let point = [x * 256 + dx * THIRD, y * 256 + dy * THIRD, floor];
            for (id, applied) in self.scripted_hits(point, blast, effects) {
                self.scenario_wound(id, applied, blast.infantry_death);
            }
        }
    }

    /// A weapon detonated by a trigger hits once at the waypoint, on the
    /// bridge deck when present. It has no primary target or firing unit.
    pub fn scenario_detonate(&mut self, x: i32, y: i32, blast: Blast, effects: WarheadEffects) {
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
        let hits = self.scripted_hits([x * 256, y * 256, z], blast, effects);
        if hits.is_empty() && !effects.psychedelic && !effects.psychic_damage {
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
        if before <= 0 || self.damage_immune(ui) {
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
            if !u.has_combat_position() || u.kind == KIND_BASE {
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
        if !u.has_combat_position() || u.kind == KIND_BASE || !self.unit_mobile(ui) {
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

    /// Capture a skirmish casualty before the roster, bridge and foundation rows
    /// are removed. This is presentation only: no damage, death weapons, crew,
    /// scoring, or draws from the scenario RNG. The AI can also capture the
    /// last buildings immediately before a terminal fire sale.
    pub fn skirmish_defeat_effect(&self, id: u32) -> Option<(super::CombatVisual, Option<Loss>)> {
        use super::{CombatVisualKind, KIND_INFANTRY, KIND_TANK};
        let i = self.index_of(id)?;
        let mut unit = self.units[i];
        if self.campaign
            || !self.skirmish_configured()
            || unit.hp <= 0
            || unit.in_parasite_limbo()
            || self.rocket_aircraft_at(i)
        {
            return None;
        }
        let origin = self.object_center_256(i);
        if unit.kind != KIND_BASE {
            unit.x = (origin[0] + 128).div_euclid(256);
            unit.y = (origin[1] + 128).div_euclid(256);
        }
        let kind = match unit.kind {
            KIND_BASE => CombatVisualKind::BuildingDeath,
            KIND_TANK => CombatVisualKind::VehicleDeath,
            KIND_INFANTRY => CombatVisualKind::InfantryDeath {
                house: self.controlling_house(i),
                code: 3, // InfantryExplode
                position: origin,
            },
            _ => return None,
        };
        let event = self.visual_at(unit, self.unit_on_bridge(id), kind);
        let loss = (unit.kind != KIND_INFANTRY).then(|| {
            let profile = self
                .abilities
                .rows
                .get(i)
                .and_then(|row| self.loss_profiles.get(&row.type_key));
            // An unbound type can still have an explosion in the client's art.
            let explosion = debris::pick_explosion(
                profile.map_or(1, |p| p.explosions),
                profile.is_some_and(|p| p.force_last),
                &mut || id.wrapping_mul(2_654_435_761) ^ self.tick,
            );
            Loss {
                origin,
                explosion,
                ..Loss::default()
            }
        });
        Some((event, loss))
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
            if hit.is_none()
                && let Some((event, loss)) = self.skirmish_defeat_effect(id)
            {
                self.combat_visuals.push(event);
                if let Some(loss) = loss {
                    self.losses.insert(id, loss);
                }
            }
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
mod tests;
