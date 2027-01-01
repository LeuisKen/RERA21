//! Campaign scripted destroy / ownership transfer / cell damage / teleport / heal,
//! plus skirmish/campaign worker exact-cell recall.

use alloc::vec::Vec;

use super::{
    Battle, KIND_BASE, LossCause, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, Order,
    SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, WarheadEffects, maneuvers::Maneuver, rings,
};
use crate::combat::debris::Blast;

pub(super) struct ScriptedWarp {
    id: u32,
    destination: (i32, i32),
    arrival: u32,
    recovery: u32,
}

impl ScriptedWarp {
    pub(super) fn stamp(&self, state: &mut super::SyncStamp) {
        state.word(self.id);
        state.point(self.destination);
        state.word(self.arrival);
        state.word(self.recovery);
    }
}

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
            self.kill_scenario_ids(&doomed, LossCause::Forced, infantry_death);
        }
        self.order_ids = doomed;
    }

    /// Transfer living units to `side`. Returns live ids that flipped or were already on `side`.
    /// Rejects non-campaign, ended battles, and sides outside player / enemy / ally.
    pub fn scenario_transfer(&mut self, ids: &[u32], side: u8) -> Vec<u32> {
        self.scenario_transfer_to_house(ids, side, None)
    }

    /// Publish an exact owner before observers reassess their contacts.
    /// Multiple campaign houses can share a tactical side.
    pub fn scenario_transfer_to_house(
        &mut self,
        ids: &[u32],
        side: u8,
        slot: Option<u32>,
    ) -> Vec<u32> {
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
                self.transfer_finished_hold(i, side);
                // Same-side transfer still clears orders; side assign is idempotent.
                self.clear_scenario_orders(i);
                if self.units[i].kind == KIND_BASE && self.units[i].side != side {
                    self.set_auto_repair(id, false);
                }
                let owner = slot.map(|s| (s, side)).or(self.agents[i].house);
                self.transfer_owner(i, side, owner);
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
        self.kill_scenario_ids(&[id], LossCause::Damage, infantry_death);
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

    /// The locomotor holds its source for sixty steps and transfers on
    /// the next visit. ChronoDelay controls recovery after a redirect.
    pub const CHRONO_TRANSIT_TICKS: u32 = 60 + 1;

    /// A house transfer shares one placement cursor across the entire roster.
    /// A site is consumed even when unsuitable for the current mover. No source
    /// is vacated until arrival, so occupied sites stay blocked during planning.
    pub fn scenario_teleport(
        &mut self,
        x: i32,
        y: i32,
        recovery: u32,
        mut selected: impl FnMut(u32) -> bool,
    ) -> Vec<u32> {
        if !self.campaign || self.winner.is_some() || !self.in_bounds(x, y) {
            return Vec::new();
        }
        let mut sites = rings::house_offsets();
        let mut moving = Vec::new();
        let arrival = self.tick.saturating_add(Self::CHRONO_TRANSIT_TICKS);
        self.ensure_occupancy();
        for ui in (0..self.units.len()).rev() {
            let u = self.units[ui];
            if !self.can_warp(ui)
                || !selected(u.id)
                || self.chrono_frozen(ui)
                || self.factory_delivering(ui)
                || self.status_invulnerable(u.id)
            {
                continue;
            }
            let Some(destination) = sites.find_map(|(dx, dy)| {
                let candidate = (x + dx, y + dy);
                self.warp_site(ui, candidate.0, candidate.1)
                    .map(|_| candidate)
            }) else {
                break;
            };
            self.scripted_warps.push(ScriptedWarp {
                id: u.id,
                destination,
                arrival,
                recovery,
            });
            moving.push(u.id);
        }
        if !moving.is_empty() {
            self.cancel_boarding(&moving);
            self.cancel_capture(&moving);
            self.cancel_garrison(&moving);
            // Arm after selection: releasing a naval grip can expose a new unit.
            for &id in moving.iter().rev() {
                self.power_clear_orders(id);
                self.hold_chrono(id, arrival);
                self.power_arm_invulnerable(id, arrival);
            }
        }
        moving
    }

    pub(super) fn advance_scripted_warps(&mut self) {
        if self
            .scripted_warps
            .first()
            .is_none_or(|p| self.tick < p.arrival)
        {
            return;
        }
        let mut pending = core::mem::take(&mut self.scripted_warps);
        pending.retain_mut(|p| {
            if self.tick < p.arrival {
                return true;
            }
            let Some(ui) = self.index_of(p.id).filter(|&ui| self.can_warp(ui)) else {
                return false;
            };
            let source = self.units[ui];
            let retry = (self.tick > p.arrival).then_some(p.recovery);
            let Some(next) = self.settle_warp(ui, p.destination, retry) else {
                // A suspended jumpjet resumes flight after placement. Vehicle
                // navigation retains its station, flight infantry hover at
                // their newly assigned spot. Neither is a new team order.
                let a = &mut self.agents[ui];
                if a.motion.jet != 0 && self.units[ui].has_combat_position() {
                    a.scan.hover_stopped = true;
                    if source.kind == super::KIND_TANK && (source.x, source.y) != p.destination {
                        a.order = Order::Move {
                            x: source.x,
                            y: source.y,
                        };
                    }
                }
                return false;
            };
            p.destination = next;
            let until = self.tick.saturating_add(1);
            self.hold_chrono(p.id, until);
            self.power_arm_invulnerable(p.id, until);
            true
        });
        self.scripted_warps = pending;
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
        let infantry_death = self.combat_damage_rules().c4_infantry_death;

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
                self.kill_scenario_ids(&doomed, LossCause::Forced, infantry_death);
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
                self.kill_scenario_ids(&[id], LossCause::Forced, infantry_death);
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
        self.kill_scenario_ids(&doomed, LossCause::Forced, infantry_death);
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

    /// Direct destruction is lethal without an attacker. A casualty can still
    /// detonate its own death weapon or a charge before the roster is compacted.
    fn kill_scenario_ids(&mut self, ids: &[u32], cause: LossCause, code: u8) {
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
            self.clear_scenario_orders(i);
            self.occ_clear_unit_cells(i);
            self.record_campaign_event(super::CampaignEvent::Destroyed { id, attacker: 0 });
        }
        // A house-wide purge can name passengers too. Keep gunners through
        // the carrier's death blast, then remove named riders before any
        // transport killed by a chain reaction can eject them.
        if cause == LossCause::Forced {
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
        // Neither a pending approach nor an aerial search belongs to the next owner.
        self.agents[ui].firing_goal = None;
        self.agents[ui].landing_search = false;
        self.agents[ui].sleeping = false;
        self.agents[ui].hunting = false;
    }
}

fn transfer_side_ok(side: u8) -> bool {
    matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY)
}

#[cfg(test)]
mod tests;
