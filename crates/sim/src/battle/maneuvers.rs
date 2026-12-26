//! Attack-move, hold-ground guard, player scatter, and campaign script scatter.
//! Parent `Battle` owns `Agent::maneuver`, tick wiring, and clear sites.

use alloc::vec::Vec;

use super::jumpjet::FlightContact;
use super::{Battle, KIND_BASE, MOBILITY_FLY, Order, SIDE_PLAYER, chebyshev, turret};

/// The navigation order is independent of the active mission. A command
/// interrupt drops both the navigation and its pending transition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum C4Leg {
    /// Still sabotaging, with guard queued. The destination is now a cell.
    Sabotage,
    /// A directed scatter away from an already armed building.
    Resume,
    /// Ordinary scatter movement. Its arrival must not plant again.
    Move,
}

/// Persistent route / stance layered on top of [`Order`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Maneuver {
    None,
    /// Ordinary walking Move keeps navigation through the final stride.
    WalkMove,
    /// Attack-move destination (formation cell). Resume after temporary Guard.
    Advance {
        x: i32,
        y: i32,
    },
    /// Manual hold-ground: keep auto-acquiring in-range enemies without chase.
    Hold,
    /// Temporary repositioning under Guard. No player line or change of mission.
    GuardMove,
    /// Contact weapon walking to a building. A fresh attack may fire from
    /// rest without first receiving a destination.
    ChargeApproach {
        target: u32,
    },
    /// Stay on the chosen firing ring while the current attack is held.
    ChargeStation {
        target: u32,
        cell: (i32, i32),
    },
    /// Charge armed, awaiting the next sabotage mission visit.
    C4Planted,
    /// A temporary scatter move. A suspended mission can resume after landing.
    C4Retreat {
        target: u32,
        origin: (i32, i32),
        leg: C4Leg,
    },
}

impl Battle {
    /// The planner and order dispatcher use the same eligibility check. In
    /// particular, a unit waiting to resume an advance can briefly be Idle.
    #[must_use]
    pub fn can_ai_attack_move(&self, side: u8, id: u32) -> bool {
        self.idle_assault_member(side, id)
            .is_some_and(|i| !self.agents[i].no_passive)
    }

    fn idle_assault_member(&self, side: u8, id: u32) -> Option<usize> {
        if self.campaign || self.winner.is_some() || side == SIDE_PLAYER || !self.is_combatant(side)
        {
            return None;
        }
        let i = self.index_of(id)?;
        let u = self.units[i];
        let agent = &self.agents[i];
        (u.side == side
            && u.hp > 0
            && u.kind != KIND_BASE
            && !agent.worker
            && !agent.sleeping
            && !agent.hunting
            && agent.garrison_target.is_none()
            && agent.engineer_target.is_none()
            && ((agent.order == Order::Idle && agent.maneuver == Maneuver::None)
                || self.walking_to_post(i))
            && !self.in_factory_exit(i)
            && self.unit_mobile(i)
            && self.has_weapon(i)
            && (agent.special.capacity == 0 || self.control_can_auto_acquire(i))
            && (!self.is_deployed(id) || self.can_pack_for_mission(i)))
        .then_some(i)
    }

    /// An area guard on its way to its post follows no order of its own.
    pub(super) fn walking_to_post(&self, i: usize) -> bool {
        let agent = &self.agents[i];
        matches!(agent.order, Order::Move { .. })
            && agent.maneuver == Maneuver::GuardMove
            && self.is_area_watch(i)
    }

    /// A recruited weapon without passive acquisition needs a specific order.
    /// The team can name a base objective, but only pursue local mobile contacts.
    pub fn direct_assault_member(
        &mut self,
        side: u8,
        id: u32,
        sight: u16,
        targets: impl Iterator<Item = u32>,
    ) -> bool {
        let Some(i) = self.idle_assault_member(side, id) else {
            return false;
        };
        if !self.agents[i].no_passive || !self.ai_team_active(side) {
            return false;
        }
        let source = self.units[i];
        let sight = i32::from(self.effective_sight_cells(id, sight));
        for target in targets {
            let Some(t) = self.index_of(target) else {
                continue;
            };
            let u = self.units[t];
            if (u.kind != KIND_BASE && chebyshev(source.x, source.y, u.x, u.y) > sight)
                || !self.acquisition_candidate(i, t)
                || !self.worth_firing_at(i, t)
                || !self.auto_target_visible(i, t)
            {
                continue;
            }
            if self.ai_team_attack(side, &[id], target) != 0 {
                return true;
            }
        }
        false
    }

    /// Commit idle combatants to an assault. The return value counts distinct
    /// units given a new formation destination, not units already at their slot.
    /// Ordinary AI travel, including harvesting, remains a separate command.
    pub fn ai_attack_move_for(&mut self, side: u8, ids: &[u32], x: i32, y: i32) -> usize {
        if !self.in_bounds(x, y) || !self.player_dest_playable(x, y) {
            return 0;
        }
        self.order_ids.clear();
        for &id in ids {
            if self.can_ai_attack_move(side, id) {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return 0;
        }
        self.with_path_playable_gate(true, |b| b.assign_move_destinations(x, y));
        // Compact the two scratch lists together before cancelling pending
        // reservations. No-op destinations must not take ownership of a unit.
        let mut count = 0;
        for n in 0..self.order_ids.len() {
            let id = self.order_ids[n];
            let Some(i) = self.index_of(id) else { continue };
            let dest = self.dests[n];
            if dest == (self.units[i].x, self.units[i].y) {
                continue;
            }
            self.order_ids[count] = id;
            self.dests[count] = dest;
            count += 1;
        }
        self.order_ids.truncate(count);
        self.dests.truncate(count);
        self.cancel_boarding_for_orders();
        for n in 0..count {
            let Some(i) = self.index_of(self.order_ids[n]) else {
                continue;
            };
            let (x, y) = self.dests[n];
            if self.is_braced(i) {
                self.leave_stance(i);
            }
            self.clear_maneuver(i);
            self.interrupt_watch(i);
            let agent = &mut self.agents[i];
            agent.order = Order::Move { x, y };
            agent.maneuver = Maneuver::Advance { x, y };
            agent.retaliate = false;
            agent.path_outside = false;
        }
        count
    }

    /// Attack-move living player units toward `(x, y)`. Rejects non-player / missing /
    /// dead ids and out-of-bounds, unplayable, or extreme coordinates without changing orders.
    pub fn attack_move(&mut self, ids: &[u32], x: i32, y: i32) {
        if self.winner.is_some() {
            return;
        }
        if x == i32::MIN || y == i32::MIN || x == i32::MAX || y == i32::MAX {
            return;
        }
        if !self.in_bounds(x, y) {
            return;
        }
        // Playable-mask destinations: reject before canceling prior orders.
        if !self.player_dest_playable(x, y) {
            return;
        }
        if !self.player_command_ids_ok(ids) {
            return;
        }
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.agents[i].garrison_target = None;
                // Discard the old order and pending hull turn.
                self.agents[i].motion.end_run();
                turret::cancel_body_turning(&mut self.agents[i].body);
            }
        }
        // Legal attack-move undeploys braced infantry before pathing.
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.leave_stance(i);
            }
        }
        // Formation + Move orders; unarmed mobiles still receive a path.
        self.move_to(ids, x, y);
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            // Explicit player order wakes sleep / drops hunt.
            self.agents[i].sleeping = false;
            self.agents[i].hunting = false;
            // Recipients always drop prior maneuver; only pathing units Advance.
            if let Order::Move { x: dx, y: dy } = self.agents[i].order {
                self.agents[i].maneuver = Maneuver::Advance { x: dx, y: dy };
            } else {
                self.agents[i].maneuver = Maneuver::None;
            }
        }
    }

    /// Manual hold-ground for living player units. Rejects foreign / missing / dead ids
    /// without changing any orders. Does not undeploy braced infantry (hold in place).
    pub fn guard(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        if !self.player_command_ids_ok(ids) {
            return;
        }
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        self.cancel_unloading(ids);
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            self.agents[i].garrison_target = None;
            self.agents[i].order = Order::Idle;
            self.agents[i].retaliate = false;
            self.agents[i].path_outside = false;
            self.interrupt_watch(i);
            self.agents[i].maneuver = Maneuver::Hold;
            // Hold preempts an in-flight walk / chrono arm.
            self.agents[i].motion.end_run();
            turret::cancel_body_turning(&mut self.agents[i].body);
            // Explicit player order wakes sleep / drops hunt.
            self.agents[i].sleeping = false;
            self.agents[i].hunting = false;
        }
    }

    /// Scatter living player ground mobiles outward from the group center.
    /// Ignores flyers and buildings. Rejects foreign / missing / dead ids atomically.
    pub fn scatter(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        if !self.player_command_ids_ok(ids) {
            return;
        }
        let clear: Vec<u32> = ids
            .iter()
            .copied()
            .filter(|&id| !self.leaving_producer(id) && !self.unloading_on_ground(id))
            .collect();
        let ids = &clear[..];
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.agents[i].garrison_target = None;
                self.agents[i].motion.end_run();
                turret::cancel_body_turning(&mut self.agents[i].body);
            }
        }
        // Legal scatter undeploys braced infantry before dispersing.
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.leave_stance(i);
            }
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if !self.unit_mobile(i) || self.units[i].kind == KIND_BASE {
                continue;
            }
            if self.agents[i].mobility == MOBILITY_FLY {
                continue;
            }
            self.order_ids.push(id);
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return;
        }

        let mut sum_x: i64 = 0;
        let mut sum_y: i64 = 0;
        for &id in &self.order_ids {
            let i = self.index_of(id).unwrap();
            sum_x += i64::from(self.units[i].x);
            sum_y += i64::from(self.units[i].y);
        }
        let n = self.order_ids.len() as i64;
        let cx = (sum_x / n) as i32;
        let cy = (sum_y / n) as i32;

        self.ensure_occupancy();
        self.dests.clear();
        self.dests.reserve(self.order_ids.len());
        let mut claimed: Vec<usize> = Vec::new();
        self.with_path_playable_gate(true, |b| {
            for (slot, &id) in b.order_ids.iter().enumerate() {
                let i = b.index_of(id).unwrap();
                let ux = b.units[i].x;
                let uy = b.units[i].y;
                let mode = b.agents[i].mobility;
                let (sx, sy) = scatter_seed(ux, uy, cx, cy, slot);
                let cell = b
                    .first_free_spiral_for_claim(sx, sy, mode, &claimed)
                    .or_else(|| b.first_free_spiral_for_claim(ux, uy, mode, &claimed))
                    .unwrap_or((ux, uy));
                if let Some(ci) = b.cell_index(cell.0, cell.1) {
                    claimed.push(ci);
                }
                b.dests.push(cell);
            }
        });

        for (n, &id) in self.order_ids.iter().enumerate() {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let (dx, dy) = self.dests[n];
            self.agents[i].order = Order::Move { x: dx, y: dy };
            self.agents[i].retaliate = false;
            self.agents[i].path_outside = false;
            self.agents[i].maneuver = Maneuver::None;
            // Explicit player order wakes sleep / drops hunt.
            self.agents[i].sleeping = false;
            self.agents[i].hunting = false;
        }
    }

    /// Campaign script scatter for one same-side living ground mobile.
    ///
    /// Selects a cell from a fixed 3×3 stack pool (Chebyshev radius 1, center
    /// included then discarded when drawn) via `pick`, preferring an unblocked
    /// playable in-bounds candidate, then issues a single-unit Move without
    /// formation or `script_move` path-outside. Unplayable / off-map draws
    /// still consume a pick. `true` only when a Move order is issued.
    ///
    /// `pick(n)` must return `0..=n` inclusive (`n` = current pool length). The
    /// final pool entry is taken without calling `pick`; a draw of `n` is an
    /// empty draw and is retried with a hard cap against infinite loops.
    pub fn script_scatter_one(
        &mut self,
        side: u8,
        id: u32,
        pick: &mut impl FnMut(u32) -> u32,
    ) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        self.scatter_team_member(side, id, &mut |_, count| pick(count))
    }

    /// Consume the simulation stream only for valid scattering members.
    pub fn ai_team_scatter(&mut self, side: u8, ids: &[u32]) {
        if !self.ai_team_active(side) {
            return;
        }
        for &id in ids {
            self.scatter_team_member(side, id, &mut |b, count| b.next_ai_choice(0..=count - 1));
        }
    }

    /// Send one unit off a foundation, whoever controls it.
    pub(super) fn clear_site_member(&mut self, side: u8, id: u32) {
        self.scatter_team_member(side, id, &mut |b, count| b.next_ai_choice(0..=count - 1));
    }

    fn scatter_team_member(
        &mut self,
        side: u8,
        id: u32,
        pick: &mut impl FnMut(&mut Battle, u32) -> u32,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        if u.side != side || u.hp <= 0 {
            return false;
        }
        if !self.unit_mobile(i) || u.kind == KIND_BASE {
            return false;
        }
        if self.agents[i].mobility == MOBILITY_FLY {
            return false;
        }

        let ux = u.x;
        let uy = u.y;
        let mode = self.agents[i].mobility;
        self.ensure_occupancy();
        let Some((dx, dy)) = self.script_scatter_pick_cell(ux, uy, mode, id, pick) else {
            return false;
        };

        // Direct single-unit Move: no formation assign, no path_outside.
        self.cancel_boarding(&[id]);
        self.leave_stance(i);
        turret::cancel_body_turning(&mut self.agents[i].body);
        self.agents[i].order = Order::Move { x: dx, y: dy };
        self.agents[i].retaliate = false;
        self.agents[i].path_outside = false;
        self.agents[i].maneuver = Maneuver::None;
        true
    }

    /// Whether a previously issued script scatter Move for `id` is still in flight.
    ///
    /// One `index_of`: missing / dead / boarded (limbo, not on the active roster)
    /// → `false` without scanning cargo. `true` while `Order::Move` remains, or
    /// while the last cell's effective scaled stride is still cooling. Auto
    /// Guard / Attack without that in-transit stride must not keep this pending.
    pub fn script_scatter_pending(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if matches!(self.agents[i].order, Order::Move { .. }) {
            return true;
        }
        let a = &self.agents[i];
        // Last-cell scaled stride still cooling (same gate as stride_ticks > 0).
        a.motion.scale != 0 && a.move_cooldown != 0 && a.motion.stride != 0
    }

    /// 3×3 without-replacement pool around `(ux, uy)`. Prefers passable,
    /// unoccupied cells; falls back to the last playable in-bounds non-center
    /// draw. Unplayable / off-map draws still consume a pick and never become
    /// destinations (path gate may be off for other script moves).
    fn script_scatter_pick_cell(
        &mut self,
        ux: i32,
        uy: i32,
        mode: u8,
        self_id: u32,
        pick: &mut impl FnMut(&mut Battle, u32) -> u32,
    ) -> Option<(i32, i32)> {
        // Fixed stack order: offset 0..8 row-major over [-1,+1]² (center = 4).
        let mut pool = [0u8, 1, 2, 3, 4, 5, 6, 7, 8];
        let mut len: u32 = 9;
        let mut selected: Option<(i32, i32)> = None;
        // Bound empty draws so a stuck pick cannot spin forever.
        let mut empty_budget: u32 = 64;

        while len > 0 {
            let index = if len == 1 {
                0
            } else {
                let mut index = pick(self, len);
                while index >= len {
                    if empty_budget == 0 {
                        // Exhausted safe retries: stop drawing; keep best so far.
                        return selected;
                    }
                    empty_budget -= 1;
                    index = pick(self, len);
                }
                index
            };

            let offset = pool[index as usize];
            // Preserve remaining order (splice semantics).
            let mut i = index as usize;
            while i + 1 < len as usize {
                pool[i] = pool[i + 1];
                i += 1;
            }
            len -= 1;

            let ox = i32::from(offset % 3);
            let oy = i32::from(offset / 3);
            let tx = ux - 1 + ox;
            let ty = uy - 1 + oy;

            // Center stays in the pool but is discarded when drawn.
            if tx == ux && ty == uy {
                continue;
            }
            // Storage rectangle plus playable mask. Invalid cells still burn
            // this draw and must not overwrite a prior blocked fallback.
            if !self.in_bounds(tx, ty) || !self.cell_playable(tx, ty) {
                continue;
            }
            // Ordinary ground height: same rule as ground_edge_ok / isEligibleTile
            // (abs delta must be < 2). Empty ground_levels keeps flat behaviour.
            // Filter before recording a blocked fallback candidate.
            if !self.script_scatter_ground_height_ok(ux, uy, tx, ty) {
                continue;
            }
            // TODO(compat): bridge upper/lower elevation eligibility needs
            // bridge/layer surfaces; without them only ordinary ground_levels
            // deltas are checked (no fabricated bridge paths).
            // TODO(compat): deploy-delay undeploy gating needs undeployDelay;
            // brace undeploy still uses leave_stance only after a destination
            // is chosen.
            selected = Some((tx, ty));

            if self.script_scatter_cell_clear(tx, ty, mode, self_id) {
                return Some((tx, ty));
            }
        }

        selected
    }

    /// Ordinary ground height gate for scatter candidates. Empty `ground_levels`
    /// → unrestricted (flat). Otherwise `|z(from) - z(to)| < 2`.
    fn script_scatter_ground_height_ok(&self, fx: i32, fy: i32, tx: i32, ty: i32) -> bool {
        if self.ground_levels.is_empty() {
            return true;
        }
        let Some(from) = self.cell_index(fx, fy) else {
            return false;
        };
        let Some(to) = self.cell_index(tx, ty) else {
            return false;
        };
        self.ground_levels[from].abs_diff(self.ground_levels[to]) < 2
    }

    /// Unblocked candidate: terrain-passable and free of other living occupants
    /// on this mobility layer (self mark ignored).
    fn script_scatter_cell_clear(&self, x: i32, y: i32, mode: u8, self_id: u32) -> bool {
        if !self.terrain_passable(x, y, mode) {
            return false;
        }
        let Some(cell) = self.cell_index(x, y) else {
            return false;
        };
        let mark = self.layer_mark(cell, mode);
        if mark == 0 {
            return true;
        }
        let oi = (mark as usize).saturating_sub(1);
        if oi >= self.units.len() || self.units[oi].hp <= 0 {
            return false;
        }
        self.units[oi].id == self_id
    }

    /// Clear maneuver state by agent index.
    /// Stop the current run without charging a second terminal sample.
    pub(super) fn clear_maneuver(&mut self, ui: usize) {
        if ui < self.agents.len() {
            self.ground_path.discard_route(self.units[ui].id);
            if self.agents[ui].maneuver == Maneuver::WalkMove
                && self.agents[ui].order == Order::Idle
            {
                self.agents[ui].scan.visit = self.tick.saturating_add(1);
            }
            self.agents[ui].maneuver = Maneuver::None;
            self.agents[ui].scan.flight = FlightContact::None;
            self.agents[ui].motion.end_run();
            self.agents[ui].motion.flags &= !super::motion::loco::FLAG_STEP_PENDING;
            turret::cancel_body_turning(&mut self.agents[ui].body);
        }
    }

    /// Dispatch the mission before the next object starts its turn. A walker
    /// can reserve a sub-cell during that visit, immediately after its timer.
    pub(super) fn visit_mobile_mission(
        &mut self,
        ui: usize,
        explored: &dyn Fn(u8, i32, i32) -> bool,
    ) {
        if self.units[ui].in_parasite_limbo() {
            return;
        }
        if self.agents[ui].order == Order::AreaUnload {
            self.visit_area_unload(ui);
            return;
        }
        if self.agents[ui].stance.is_some() && self.visit_foot_deployment(ui) {
            // Unfolding holds the mission deadline. A sentry can still refresh
            // a contact and release the active weapon while the strip runs.
            if self.is_braced(ui) {
                self.visit_mobile_search(ui);
                self.visit_infantry_discharge(ui);
            }
            return;
        }
        // Deployed sentries finish the mission and search visits before
        // a simultaneous shot starts its reload.
        let deployed_gun = self.is_braced(ui) && self.foot_deployment(ui).is_some();
        if !deployed_gun {
            self.visit_infantry_discharge(ui);
        }
        let a = &self.agents[ui];
        if a.ingress_visit != 0 || a.maneuver == Maneuver::WalkMove {
            self.ensure_occupancy();
            let before = self.units[ui];
            self.resolve_movers(ui..ui + 1, false);
            self.agents[ui].walk_visited = true;
            self.note_walker_reservation(ui, before);
            return;
        }
        self.resume_default_watch(ui);
        self.admit_drive_order(ui);
        let a = &self.agents[ui];
        let hunting = self.timed_ground_hunter(ui);
        if hunting || self.timed_jet_hunter(ui) {
            self.visit_hunt(ui);
        } else if a.motion.parked_guard {
            self.poll_jumpjet_guard(ui);
        } else if a.ground_guard.is_some() {
            self.visit_ground_guard_with_sight(ui, explored);
        }
        self.visit_mobile_search(ui);
        if deployed_gun {
            self.visit_infantry_discharge(ui);
        }
        // A hunter with a firing position checks its weapon after its mission,
        // before the next object's search. Units still closing distance need
        // the post-movement pass to evaluate their new position.
        if hunting
            && self.agents[ui].firing_goal.is_none()
            && matches!(self.agents[ui].order, Order::Attack { .. })
        {
            self.visit_weapon_release(ui);
        }
    }

    /// Drive Advance / Hold against the current targeting index (read-only queries).
    /// Called after [`Battle::prepare_targeting_index`] and before [`Battle::base_defense`].
    /// Armed workers are owned by the shared harvest return / slave path — Hold/Advance
    /// must not cancel dock, chrono, gather, or slave-deposit moves between economy ticks.
    /// Harvest interrupt/resume lives in match `Harvest` (`Interrupted` → Idle after delay).
    /// Also ticks Jumpjet / Winged air↔ground and chrono warp
    /// before [`Battle::resolve_movement`].
    pub(super) fn update_maneuvers(&mut self, explored: &dyn Fn(u8, i32, i32) -> bool) {
        for ui in 0..self.units.len() {
            if self.units[ui].hp <= 0 {
                continue;
            }
            if self.units[ui].kind == super::KIND_INFANTRY {
                self.visit_infantry_posture(ui);
            }
            if self.agents[ui].opportunity_fire {
                self.visit_opportunity(ui);
            }
            let pending = !self.campaign
                || !self
                    .ground_hunt
                    .as_ref()
                    .is_some_and(|h| h.dispatched.get(ui) == Some(&true));
            if self.agents[ui].worker {
                if pending {
                    self.visit_placed_miner_guard(ui);
                }
                continue;
            }
            if pending {
                self.visit_mobile_mission(ui, explored);
            }
            if self.agents[ui].motion.jet != 0 && self.visit_flight_contact(ui) {
                continue;
            }
            match self.agents[ui].maneuver {
                Maneuver::None => {}
                Maneuver::ChargeApproach { target } | Maneuver::ChargeStation { target, .. } => {
                    if self.agents[ui].order != (Order::Attack { target }) {
                        self.agents[ui].maneuver = Maneuver::None;
                    }
                }
                Maneuver::C4Planted => {
                    if !matches!(self.agents[ui].order, Order::Attack { .. }) {
                        self.clear_maneuver(ui);
                    }
                }
                Maneuver::C4Retreat {
                    target,
                    origin,
                    leg,
                } => {
                    self.finish_c4_retreat(ui, target, origin, leg);
                }
                Maneuver::GuardMove | Maneuver::WalkMove => {
                    if !matches!(self.agents[ui].order, Order::Move { .. }) {
                        self.agents[ui].maneuver = Maneuver::None;
                    }
                }
                Maneuver::Advance { x, y } => self.update_advance(ui, x, y),
                Maneuver::Hold => self.update_hold(ui),
            }
        }
        // Air transitions precede ground traversal. Teleports use the resolved mission goal.
        for ui in 0..self.units.len() {
            if self.units[ui].hp <= 0 {
                continue;
            }
            if self.chrono_frozen(ui) {
                if self.tick % 24 == 0 && self.units[ui].kind != super::KIND_BASE {
                    // Ground sparkle origin is displaced equally along both
                    // map axes. Keep the real subcell and floor elevation.
                    let (mut origin, _) = self.surface_position_at(ui);
                    if self.agents[ui].mobility != super::MOBILITY_FLY {
                        const SPARKLE_OFFSET_LEPTONS: i32 = 120;
                        origin[0] += SPARKLE_OFFSET_LEPTONS;
                        origin[1] += SPARKLE_OFFSET_LEPTONS;
                    }
                    self.emit_visual(ui, super::CombatVisualKind::ChronoSparkle(origin));
                }
                continue;
            }
            let kind = self.agents[ui].motion.kind;
            let id = self.units[ui].id;
            if kind == super::motion::loco::LocomotorKind::Jumpjet as u8
                || kind == super::motion::loco::LocomotorKind::Winged as u8
            {
                let _ = self.update_air_ground(id);
            }
        }
    }

    /// The active Move owns the entire physical leg. An attack request
    /// cannot replace it while the locomotor is still approaching its spot.
    fn visit_flight_contact(&mut self, ui: usize) -> bool {
        let a = &self.agents[ui];
        let advance = matches!(a.maneuver, Maneuver::Advance { .. });
        let previous = a.scan.flight;
        let moving = matches!(a.order, Order::Move { .. }) && self.infantry_flight_leg(ui);
        if !moving || (!advance && a.maneuver != Maneuver::None) {
            self.agents[ui].scan.flight = FlightContact::None;
            return false;
        }
        let unit = self.units[ui];
        let arriving = matches!(a.order, Order::Move { x, y } if (x, y) == (unit.x, unit.y));
        if !(advance || arriving)
            || a.sleeping
            || a.hunting
            || a.worker
            || self.guard_unavailable(ui)
            || (!advance && a.no_passive && !self.is_berserk(unit.id))
        {
            self.agents[ui].scan.flight = FlightContact::None;
            return true;
        }
        let target = previous
            .target()
            .filter(|&id| self.maneuver_target_valid(ui, id))
            .or_else(|| self.pick_maneuver_target(ui));
        self.agents[ui].scan.flight = match target {
            Some(id) if advance => FlightContact::Queued(id),
            Some(id) => FlightContact::Approach(id),
            None if advance => previous.lost(),
            None => FlightContact::None,
        };
        true
    }

    fn update_advance(&mut self, ui: usize, dest_x: i32, dest_y: i32) {
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        if ux == dest_x && uy == dest_y {
            // Arrived: do not resume attack-move after this point; drop loco momentum.
            self.clear_maneuver(ui);
            return;
        }

        match self.agents[ui].order {
            Order::Guard { target } => {
                if !self.maneuver_target_valid(ui, target) {
                    self.agents[ui].order = Order::Move {
                        x: dest_x,
                        y: dest_y,
                    };
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Move { .. } | Order::Idle => {
                if let Some(target) = self.pick_maneuver_target(ui) {
                    self.agents[ui].order = Order::Guard { target };
                    self.agents[ui].retaliate = false;
                    return;
                }
                if matches!(self.agents[ui].order, Order::Idle) {
                    self.agents[ui].order = Order::Move {
                        x: dest_x,
                        y: dest_y,
                    };
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Attack { .. }
            | Order::AttackGround { .. }
            | Order::Repair { .. }
            | Order::AreaUnload
            | Order::Unfold { .. } => {
                // Explicit orders supersede advance. Their issuers clear the maneuver.
            }
        }
    }

    fn update_hold(&mut self, ui: usize) {
        match self.agents[ui].order {
            Order::Idle => {
                if let Some(target) = self.pick_maneuver_target(ui) {
                    self.agents[ui].order = Order::Guard { target };
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Guard { target } => {
                if !self.maneuver_target_valid(ui, target) {
                    // Drop to Idle; resolve_movement also clears chase. Reacquire next tick.
                    self.agents[ui].order = Order::Idle;
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Move { .. } => {
                // Hold is in-place; cancel leftover walk then reacquire.
                self.agents[ui].order = Order::Idle;
                self.agents[ui].retaliate = false;
                if let Some(target) = self.pick_maneuver_target(ui) {
                    self.agents[ui].order = Order::Guard { target };
                }
            }
            Order::Attack { .. }
            | Order::AttackGround { .. }
            | Order::Repair { .. }
            | Order::AreaUnload
            | Order::Unfold { .. } => {}
        }
    }

    fn pick_maneuver_target(&mut self, ui: usize) -> Option<u32> {
        let holding = self.agents[ui].maneuver == Maneuver::Hold;
        let mends = holding && self.mends(ui);
        if !self.has_weapon(ui) && !mends {
            return None;
        }
        let target = if holding {
            self.passive_target(ui)?
        } else {
            self.nearest_hostile_in_weapon_range(ui)?
        };
        let ti = self.index_of(target)?;
        if !mends && !self.can_engage_target(ui, ti) {
            return None;
        }
        Some(target)
    }

    /// A contact that a guard or an advance may keep without a chase: one that
    /// a search could pick, or the attacker that the unit is answering.
    pub(super) fn maneuver_target_valid(&self, ui: usize, target: u32) -> bool {
        self.index_of(target).is_some_and(|ti| {
            if self.mends(ui) {
                return self.mends_from_here(ui, ti);
            }
            (self.answers_fire(ui, ti)
                || (self.combat_may_target(ui, ti) && self.acquisition_candidate(ui, ti)))
                && self.fires_from_here(ui, ti)
        })
    }

    /// The target is alive, seen and within the reach of the weapon for it.
    pub(super) fn fires_from_here(&self, ui: usize, ti: usize) -> bool {
        if self.units[ti].hp <= 0
            || !self.tracked_target_visible(ui, ti)
            || !self.can_engage_target(ui, ti)
        {
            return false;
        }
        let dist = chebyshev(
            self.units[ui].x,
            self.units[ui].y,
            self.units[ti].x,
            self.units[ti].y,
        );
        self.in_attack_range(ui, ti, dist)
    }

    /// Every id must be a living player unit; otherwise the whole command is rejected.
    fn player_command_ids_ok(&self, ids: &[u32]) -> bool {
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                return false;
            };
            if !self.player_controls_at(i) {
                return false;
            }
        }
        true
    }
}

/// One step outward from the group center; stacked-on-center uses a stable cardinal.
fn scatter_seed(ux: i32, uy: i32, cx: i32, cy: i32, slot: usize) -> (i32, i32) {
    let dx = ux.saturating_sub(cx);
    let dy = uy.saturating_sub(cy);
    if dx == 0 && dy == 0 {
        return match slot % 4 {
            0 => (ux.saturating_add(1), uy),
            1 => (ux, uy.saturating_add(1)),
            2 => (ux.saturating_sub(1), uy),
            _ => (ux, uy.saturating_sub(1)),
        };
    }
    (
        ux.saturating_add(dx.signum()),
        uy.saturating_add(dy.signum()),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, SIDE_ENEMY, SIDE_PLAYER,
        TARGETS_ALL, Unit, UnitSpec, WeaponSpec, default_hp,
    };
    use super::Maneuver;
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
        vec![false; (w * h) as usize]
    }

    fn armed(range_cells: i32, damage: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn unarmed_mobile() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 4,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    #[test]
    fn ai_wave_shoots_en_route_ignores_ally_and_resumes_its_formation() {
        let mut defender = u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 0);
        defender.hp = 40;
        let mut b = Battle::new(
            12,
            2,
            vec![
                defender,
                u(2, 4, KIND_INFANTRY, 0, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 0, 1),
                u(4, SIDE_PLAYER, KIND_BASE, 11, 1),
            ],
            open_map(12, 2),
        );
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 1), (SIDE_ENEMY, 2), (4, 2)]));
        b.manage_skirmish_end();
        b.set_base_ai(true);
        assert!(b.configure(2, armed(2, 20, 3)));
        for id in [1, 3, 4] {
            assert!(b.configure(id, unarmed_mobile()));
        }
        assert_eq!(b.ai_attack_move_for(4, &[2], 8, 0), 1);
        let mut fired = false;
        let mut resumed = false;
        for _ in 0..100 {
            b.tick();
            let i = b.index_of(2).unwrap();
            for shot in b.shots().iter().filter(|s| s.from == 2) {
                assert_eq!(shot.to, 1);
                assert!(shot.x < 8);
                fired = true;
            }
            if fired && b.agents[i].order == (Order::Move { x: 8, y: 0 }) {
                resumed = true;
            }
            if b.units[i].x == 8 && b.units[i].y == 0 {
                break;
            }
        }
        assert!(fired && resumed);
        assert!(b.index_of(1).is_none());
        let i = b.index_of(2).unwrap();
        assert_eq!((b.units[i].x, b.units[i].y), (8, 0));
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
    }

    #[test]
    fn direct_assault_respects_manual_weapon_and_contact_limits() {
        let mut b = Battle::new(
            24,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 17, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, 4, KIND_TANK, 3, 0),
                u(4, SIDE_PLAYER, KIND_TANK, 4, 0),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            ],
            open_map(24, 2),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 2), (4, 2)]));
        for id in [2, 5] {
            assert!(b.configure(id, armed(3, 10, 4)));
        }
        assert!(b.configure_guard(2, 0, true));
        assert!(!b.can_ai_attack_move(SIDE_ENEMY, 2));
        assert!(!b.direct_assault_member(SIDE_ENEMY, 5, 5, [4].into_iter()));
        assert!(!b.direct_assault_member(SIDE_ENEMY, 2, 5, [1, 3].into_iter()));
        assert!(b.direct_assault_member(SIDE_ENEMY, 2, 5, [1, 3, 4].into_iter()));
        assert!(b.ai_team_attacking(SIDE_ENEMY, 2, 4));
        assert!(!b.direct_assault_member(SIDE_ENEMY, 2, 20, [1].into_iter()));
        assert!(b.ai_team_attacking(SIDE_ENEMY, 2, 4));
        assert!(b.agents[1].no_passive);
    }

    #[test]
    fn ai_wave_counts_only_idle_armed_recipients_and_preserves_other_orders() {
        let mut b = Battle::new(
            16,
            2,
            (1..=10)
                .map(|id| {
                    let side = match id {
                        1 => SIDE_PLAYER,
                        8 => 4,
                        _ => SIDE_ENEMY,
                    };
                    u(id, side, KIND_INFANTRY, id as i32, 0)
                })
                .collect(),
            open_map(16, 2),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 2), (4, 2)]));
        for id in 1..=10 {
            assert!(b.configure(id, armed(2, 10, 4)));
        }
        assert!(b.configure(3, unarmed_mobile()));
        b.set_worker(4, true);
        b.ai_move_for(SIDE_ENEMY, &[4, 6], 14, 1);
        let escort = b.index_of(5).unwrap();
        b.agents[escort].order = Order::Guard { target: 1 };
        let holder = b.index_of(7).unwrap();
        b.agents[holder].maneuver = Maneuver::Hold;
        let returning = b.index_of(9).unwrap();
        b.agents[returning].maneuver = Maneuver::Advance { x: 0, y: 0 };
        assert!(b.configure_guard(10, 0, true));
        let prior: Vec<_> = b.agents.iter().map(|a| (a.order, a.maneuver)).collect();
        assert_eq!(
            b.ai_attack_move_for(SIDE_ENEMY, &[10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 2, 99], 12, 0),
            1
        );
        for (i, unit) in b.units().iter().enumerate() {
            let a = &b.agents[i];
            if unit.id == 2 {
                assert_eq!(a.maneuver, Maneuver::Advance { x: 12, y: 0 });
                assert_eq!(a.order, Order::Move { x: 12, y: 0 });
            } else {
                assert_eq!((a.order, a.maneuver), prior[i]);
            }
        }
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[2], 1, 0), 0);
    }

    #[test]
    fn ai_wave_respects_playable_cells_and_legacy_enemy_direction() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            ],
            open_map(8, 1),
        );
        assert!(b.configure(1, unarmed_mobile()));
        assert!(b.configure(2, armed(3, 1, 10)));
        assert!(b.set_playable(vec![true, true, true, true, true, true, true, false]));
        assert_eq!(b.ai_attack_move_for(SIDE_PLAYER, &[1], 6, 0), 0);
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[2], 7, 0), 0);
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[2], 0, 0), 0);
        assert!(b.order_idle(2));
        assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[2], 6, 0), 1);
        b.tick();
        let i = b.index_of(2).unwrap();
        assert_eq!(b.agents[i].order, Order::Guard { target: 1 });
        assert!(b.shots().iter().any(|s| s.from == 2 && s.to == 1));
        b.tick();
        assert_eq!(b.agents[i].order, Order::Guard { target: 1 });
    }

    #[test]
    fn attack_move_fires_then_resumes_and_clears_on_arrival() {
        let mut b = Battle::new(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(9, SIDE_ENEMY, KIND_BASE, 11, 0),
            ],
            open_map(12, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(2, 50, 4)));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 40,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [0; 11],
                secondary: None,
            },
        ));

        b.attack_move(&[1], 8, 0);
        let i = b.index_of(1).unwrap();
        assert!(matches!(
            b.agents[i].maneuver,
            Maneuver::Advance { x: 8, y: 0 }
        ));
        assert!(matches!(b.agents[i].order, Order::Move { x: 8, y: 0 }));

        let mut saw_guard = false;
        let mut resumed = false;
        for _ in 0..80 {
            b.tick();
            let i = b.index_of(1).unwrap();
            if matches!(b.agents[i].order, Order::Guard { target: 2 }) {
                saw_guard = true;
            }
            if saw_guard && matches!(b.agents[i].order, Order::Move { x: 8, y: 0 }) {
                resumed = true;
            }
            if b.units().iter().find(|u| u.id == 1).unwrap().x == 8 {
                break;
            }
        }
        assert!(saw_guard, "attack-move must temporarily Guard in range");
        assert!(
            resumed,
            "must restore Advance destination after target dies"
        );
        let i = b.index_of(1).unwrap();
        assert_eq!(b.units[i].x, 8);
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
    }

    #[test]
    fn attack_move_unarmed_still_paths() {
        // 6x2 so the unarmed unit can path around a stationary blocker on row 0.
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.configure(1, unarmed_mobile()));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [0; 11],
                secondary: None,
            },
        ));
        b.attack_move(&[1], 5, 0);
        let i = b.index_of(1).unwrap();
        assert!(matches!(
            b.agents[i].maneuver,
            Maneuver::Advance { x: 5, y: 0 }
        ));
        for _ in 0..40 {
            b.tick();
            if matches!(b.agents[b.index_of(1).unwrap()].order, Order::Guard { .. }) {
                panic!("unarmed advance must not open Guard");
            }
            if b.units().iter().find(|u| u.id == 1).unwrap().x == 5 {
                break;
            }
        }
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 5);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);
    }

    #[test]
    fn guard_holds_and_does_not_chase() {
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 9, 0),
            ],
            open_map(10, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(2, 12, 8)));
        b.guard(&[1]);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::Hold);

        b.tick();
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
        let x0 = b.units().iter().find(|u| u.id == 1).unwrap().x;

        if let Some(i) = b.index_of(2) {
            b.units[i].x = 9;
        }
        b.tick();
        assert!(b.order_idle(1));
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, x0);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::Hold);
        assert!(
            !matches!(
                b.agents[b.index_of(1).unwrap()].order,
                Order::Guard { target: 3 }
            ),
            "hold must not acquire out-of-range foe"
        );
    }

    #[test]
    fn new_orders_cancel_advance() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
            ],
            open_map(8, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(3, 12, 8)));
        b.attack_move(&[1], 6, 0);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].maneuver,
            Maneuver::Advance { .. }
        ));

        b.move_to(&[1], 1, 0);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);

        b.attack_move(&[1], 6, 0);
        b.attack(&[1], 2);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);

        b.attack_move(&[1], 6, 0);
        b.stop(&[1]);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);
        assert!(b.order_idle(1));
    }

    #[test]
    fn rejects_foreign_id_and_oob_without_changes() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        b.attack_move(&[1], 4, 0);
        let i = b.index_of(1).unwrap();
        let saved_order = b.agents[i].order;
        let saved_maneuver = b.agents[i].maneuver;

        b.attack_move(&[1, 2], 5, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.guard(&[1, 2]);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.scatter(&[1, 2]);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.attack_move(&[1], 99, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.attack_move(&[1], i32::MAX, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        // Unplayable in-bounds destination must not cancel either.
        let mut mask = open_map(6, 1);
        mask[5] = false;
        for cell in mask.iter_mut().take(5) {
            *cell = true;
        }
        assert!(b.set_playable(mask));
        b.attack_move(&[1], 5, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);
    }

    #[test]
    fn scatter_is_stable_and_skips_fly_and_base() {
        let mut b = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(2, SIDE_PLAYER, KIND_TANK, 4, 4),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 8, 8),
            ],
            open_map(9, 9),
        );
        // Player-only setup already won; campaign clears winner so scatter runs.
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        let i5 = b.index_of(5).unwrap();
        let i4 = b.index_of(4).unwrap();
        b.agents[i5].maneuver = Maneuver::Advance { x: 8, y: 8 };
        b.agents[i4].maneuver = Maneuver::Hold;

        b.scatter(&[1, 2, 3, 4, 5]);
        assert_eq!(b.agents[i5].maneuver, Maneuver::Advance { x: 8, y: 8 });
        assert_eq!(b.agents[i4].maneuver, Maneuver::Hold);

        let mut cells = Vec::new();
        for id in [1u32, 2, 3] {
            let i = b.index_of(id).unwrap();
            assert_eq!(b.agents[i].maneuver, Maneuver::None);
            let Order::Move { x, y } = b.agents[i].order else {
                panic!("ground mobile {id} must receive Move");
            };
            cells.push((x, y));
        }
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), 3, "scatter destinations must not overlap");

        let first = cells;
        let mut b2 = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(2, SIDE_PLAYER, KIND_TANK, 4, 4),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 8, 8),
            ],
            open_map(9, 9),
        );
        b2.set_campaign(true);
        assert!(b2.set_mobility(5, MOBILITY_FLY));
        b2.scatter(&[1, 2, 3, 4, 5]);
        let mut second = Vec::new();
        for id in [1u32, 2, 3] {
            let Order::Move { x, y } = b2.agents[b2.index_of(id).unwrap()].order else {
                panic!("expected Move");
            };
            second.push((x, y));
        }
        second.sort_unstable();
        assert_eq!(first, second);
    }

    #[test]
    fn attack_move_preempts_loco_carry() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
            ],
            open_map(8, 1),
        );
        b.set_campaign(true);
        let i = b.index_of(1).unwrap();
        b.agents[i].motion.carry = 9;
        b.agents[i].motion.pace = 4;
        b.attack_move(&[1], 5, 0);
        let i = b.index_of(1).unwrap();
        assert_eq!(b.agents[i].motion.carry, 0);
        assert_eq!(b.agents[i].motion.pace, 0);
        assert!(matches!(
            b.agents[i].maneuver,
            Maneuver::Advance { x: 5, y: 0 }
        ));
    }

    #[test]
    fn clear_maneuver_by_index() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 1),
        );
        let i = b.index_of(1).unwrap();
        b.agents[i].maneuver = Maneuver::Hold;
        b.agents[i].motion.carry = 7;
        b.agents[i].motion.pace = 3;
        b.clear_maneuver(i);
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
        assert_eq!(b.agents[i].motion.carry, 0);
        assert_eq!(b.agents[i].motion.pace, 0);
        b.clear_maneuver(999);
    }

    #[test]
    fn worker_hold_does_not_cancel_dock_move() {
        // Harvest marks miners worker; Hold must not Idle their Move between economy ticks.
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(10, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(3, 12, 8)));
        b.set_worker(1, true);
        let i = b.index_of(1).unwrap();
        b.agents[i].maneuver = Maneuver::Hold;
        b.agents[i].order = Order::Move { x: 8, y: 0 };
        b.tick();
        let i = b.index_of(1).unwrap();
        assert!(
            matches!(b.agents[i].order, Order::Move { x: 8, y: 0 }),
            "worker Hold must not cancel harvest/dock Move"
        );
        assert_eq!(b.agents[i].maneuver, Maneuver::Hold);
    }

    #[test]
    fn worker_advance_does_not_steal_gather_move() {
        // Attack-move Advance on a worker must not rewrite harvest Move mid-route.
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            ],
            open_map(10, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(3, 12, 8)));
        b.set_worker(1, true);
        let i = b.index_of(1).unwrap();
        b.agents[i].maneuver = Maneuver::Advance { x: 9, y: 0 };
        b.agents[i].order = Order::Move { x: 3, y: 0 };
        b.tick();
        let i = b.index_of(1).unwrap();
        assert!(
            matches!(b.agents[i].order, Order::Move { x: 3, y: 0 }),
            "worker Advance must not replace harvest gather Move"
        );
        assert_eq!(b.agents[i].maneuver, Maneuver::Advance { x: 9, y: 0 });
    }

    #[test]
    fn attack_move_and_scatter_leave_stance_guard_keeps_it() {
        // Secondary + brace so leave_stance / is_deployed are meaningful once stance lands.
        let mut b = Battle::new(
            9,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            ],
            open_map(9, 3),
        );
        b.set_campaign(true);
        let dual = UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 12,
                rof: 10,
                verses: [1000; 11],
            }),
        };
        assert!(b.configure(1, dual));
        assert!(b.configure(2, dual));
        assert!(b.configure(3, dual));
        assert!(b.configure_stance(1, true));
        assert!(b.configure_stance(2, true));
        assert!(b.configure_stance(3, true));
        assert!(b.toggle_stance(1));
        assert!(b.toggle_stance(2));
        assert!(b.toggle_stance(3));
        assert!(b.is_deployed(1));
        assert!(b.is_deployed(2));
        assert!(b.is_deployed(3));

        b.guard(&[1]);
        assert!(b.is_deployed(1), "guard must not undeploy");

        b.attack_move(&[2], 7, 1);
        assert!(!b.is_deployed(2), "attack-move undeploys");

        b.scatter(&[3]);
        assert!(!b.is_deployed(3), "scatter undeploys");
    }

    /// Scripted pick sequence: each call consumes the next value (no clamp).
    struct Picks<'a> {
        values: &'a [u32],
        at: usize,
        calls: u32,
    }

    impl<'a> Picks<'a> {
        fn new(values: &'a [u32]) -> Self {
            Self {
                values,
                at: 0,
                calls: 0,
            }
        }

        fn call(&mut self, _n: u32) -> u32 {
            self.calls = self.calls.saturating_add(1);
            let v = self.values.get(self.at).copied().unwrap_or(0);
            self.at = self.at.saturating_add(1);
            v
        }
    }

    fn camp_open(w: i32, h: i32, units: Vec<Unit>) -> Battle {
        let mut b = Battle::new(w, h, units, open_map(w, h));
        b.set_campaign(true);
        b
    }

    fn order_xy(b: &Battle, id: u32) -> Option<(i32, i32)> {
        let i = b.index_of(id)?;
        match b.agents[i].order {
            Order::Move { x, y } => Some((x, y)),
            _ => None,
        }
    }

    #[test]
    fn script_scatter_one_eight_directions_and_real_step() {
        // Offset index → (dx, dy) for radius-1 row-major pool.
        let dirs: [(u32, i32, i32); 8] = [
            (0, -1, -1),
            (1, 0, -1),
            (2, 1, -1),
            (3, -1, 0),
            (5, 1, 0),
            (6, -1, 1),
            (7, 0, 1),
            (8, 1, 1),
        ];
        for (offset, dx, dy) in dirs {
            let mut b = camp_open(
                7,
                7,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                    u(9, SIDE_ENEMY, KIND_BASE, 6, 6),
                ],
            );
            assert!(b.configure(1, unarmed_mobile()));
            // Non-zero scale selects the real ground 8-neighbor step path.
            assert!(b.configure_motion(1, 100));
            let pick_vals = [offset];
            let mut picks = Picks::new(&pick_vals);
            assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
            assert_eq!(order_xy(&b, 1), Some((3 + dx, 3 + dy)));
            // One legal step on open ground (including diagonals).
            b.tick();
            let u1 = b.units().iter().find(|x| x.id == 1).unwrap();
            assert_eq!((u1.x, u1.y), (3 + dx, 3 + dy));
        }
    }

    #[test]
    fn script_scatter_one_discards_center_then_moves() {
        let mut b = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(b.configure(1, unarmed_mobile()));
        // Draw center (index 4), then east (offset 5 now at index 4).
        let mut picks = Picks::new(&[4, 4]);
        assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert_eq!(order_xy(&b, 1), Some((3, 2)));
        assert!(picks.calls >= 2);
    }

    #[test]
    fn script_scatter_one_skips_oob_empty_draw_and_last_unsampled() {
        // Corner unit: NW pool cells are OOB; empty draw then a valid east cell.
        let mut b = camp_open(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(9, SIDE_ENEMY, KIND_BASE, 3, 3),
            ],
        );
        assert!(b.configure(1, unarmed_mobile()));
        // len=9 empty draw (9), then index 5 → offset 5 → (1,0).
        let mut picks = Picks::new(&[9, 5]);
        assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert_eq!(order_xy(&b, 1), Some((1, 0)));

        // Last entry is taken without calling pick: corner unit, block the two
        // earlier in-bounds neighbors so only SE remains when len==1.
        let mut terrain = open_map(3, 3);
        terrain[1] = true; // (1,0)
        terrain[3] = true; // (0,1)
        let mut b2 = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(9, SIDE_ENEMY, KIND_BASE, 2, 2),
            ],
            terrain,
        );
        b2.set_campaign(true);
        assert!(b2.configure(1, unarmed_mobile()));
        // Remove 8 of 9 via head index; leave offset 8 → (1,1).
        let drain = [0u32, 0, 0, 0, 0, 0, 0, 0];
        let mut picks2 = Picks::new(&drain);
        let before = picks2.calls;
        assert!(b2.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks2.call(n)));
        assert_eq!(picks2.calls, before + 8);
        assert_eq!(order_xy(&b2, 1), Some((1, 1)));
    }

    #[test]
    fn script_scatter_one_prefers_clear_over_blocked_and_fallback() {
        // (3,2) blocked terrain; (4,3) occupied; prefer clear (2,3) via pick order.
        let mut blocked = open_map(7, 7);
        blocked[2 * 7 + 3] = true; // (3,2)
        let mut b = Battle::new(
            7,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 4, 3),
                u(9, SIDE_ENEMY, KIND_BASE, 6, 6),
            ],
            blocked,
        );
        b.set_campaign(true);
        assert!(b.configure(1, unarmed_mobile()));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [0; 11],
                secondary: None,
            },
        ));
        // First draw offset 1 → (3,2) blocked; then offset 5 → (4,3) occupied;
        // then offset 3 → (2,3) clear.
        // Pool shifts after each splice: pick 1 → offset 1; pick 4 → offset 5;
        // pick 2 → offset 3.
        let mut picks = Picks::new(&[1, 4, 2]);
        assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert_eq!(order_xy(&b, 1), Some((2, 3)), "must prefer clear cell");

        // All yielded neighbors blocked/occupied → still issues Move to last draw.
        let mut wall = open_map(3, 3);
        for cell in wall.iter_mut() {
            *cell = true;
        }
        wall[4] = false; // only center free (1,1)
        let mut stuck = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 0, 0),
            ],
            wall,
        );
        stuck.set_campaign(true);
        // Enemy base sits on blocked cell occupancy; neighbors are blocked terrain.
        assert!(stuck.configure(1, unarmed_mobile()));
        // First draw east (offset 5); later default head draws (0) leave SE last.
        let mut picks_fb = Picks::new(&[5]);
        assert!(stuck.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks_fb.call(n)));
        assert_eq!(
            order_xy(&stuck, 1),
            Some((2, 2)),
            "default-0 drain keeps SE fallback"
        );

        // Explicit sequence leaves east as the unsampled final entry.
        let mut wall_e = open_map(3, 3);
        for cell in wall_e.iter_mut() {
            *cell = true;
        }
        wall_e[4] = false; // only center free (1,1)
        let mut leave_east = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 0, 0),
            ],
            wall_e,
        );
        leave_east.set_campaign(true);
        assert!(leave_east.configure(1, unarmed_mobile()));
        // [0,0,0,0,0,1,1,1] removes all but offset 5; len==1 takes east without pick.
        let leave = [0u32, 0, 0, 0, 0, 1, 1, 1];
        let mut picks_e = Picks::new(&leave);
        let before_e = picks_e.calls;
        assert!(leave_east.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks_e.call(n)));
        assert_eq!(picks_e.calls, before_e + 8, "final cell must not re-draw");
        assert_eq!(order_xy(&leave_east, 1), Some((2, 1)));
    }

    #[test]
    fn script_scatter_one_rejects_fly_control_dead_side_and_no_cell() {
        let mut b = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 2),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(b.configure(1, unarmed_mobile()));
        assert!(b.configure(2, unarmed_mobile()));
        assert!(b.configure(3, unarmed_mobile()));
        assert!(b.set_mobility(3, MOBILITY_FLY));

        let mut idle = Picks::new(&[5]);
        let order1 = b.agents[b.index_of(1).unwrap()].order;

        // Non-campaign / wrong side / missing / fly.
        b.set_campaign(false);
        assert!(!b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| idle.call(n)));
        b.set_campaign(true);
        assert!(!b.script_scatter_one(SIDE_ENEMY, 1, &mut |n| idle.call(n)));
        assert!(!b.script_scatter_one(SIDE_PLAYER, 99, &mut |n| idle.call(n)));
        assert!(!b.script_scatter_one(SIDE_PLAYER, 3, &mut |n| idle.call(n)));
        assert_eq!(b.agents[b.index_of(1).unwrap()].order, order1);
        assert!(b.order_idle(3));

        // Dead.
        let i2 = b.index_of(2).unwrap();
        b.units[i2].hp = 0;
        assert!(!b.script_scatter_one(SIDE_ENEMY, 2, &mut |n| idle.call(n)));

        // Mind-controlled: side flips; old side rejected, new side may scatter.
        let mut mc = camp_open(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 5, 3),
            ],
        );
        let verses = [1000; 11];
        assert!(mc.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 3 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(mc.configure_special(
            1,
            super::super::Special {
                capacity: 1,
                ..super::super::Special::default()
            },
        ));
        assert!(mc.configure(2, unarmed_mobile()));
        let ai = mc.index_of(1).unwrap();
        let ti = mc.index_of(2).unwrap();
        assert!(mc.control_fire(ai, ti));
        assert!(mc.is_controlled(2));
        assert_eq!(mc.units[mc.index_of(2).unwrap()].side, SIDE_PLAYER);
        let mut p_old = Picks::new(&[5]);
        assert!(!mc.script_scatter_one(SIDE_ENEMY, 2, &mut |n| p_old.call(n)));
        let mut p_new = Picks::new(&[5]);
        assert!(mc.script_scatter_one(SIDE_PLAYER, 2, &mut |n| p_new.call(n)));
        assert_eq!(order_xy(&mc, 2), Some((3, 1)));

        // 1×1 map: only center in pool → discarded → no cell.
        let mut tiny = camp_open(
            1,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(9, SIDE_ENEMY, KIND_BASE, 0, 0),
            ],
        );
        assert!(tiny.configure(1, unarmed_mobile()));
        let mut p_none = Picks::new(&[0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(!tiny.script_scatter_one(SIDE_PLAYER, 1, &mut |n| p_none.call(n)));
        assert!(tiny.order_idle(1));
    }

    #[test]
    fn script_scatter_one_leaves_player_scatter_path_intact() {
        let mut b = camp_open(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(9, SIDE_ENEMY, KIND_BASE, 8, 8),
            ],
        );
        b.scatter(&[1, 2]);
        let mut cells = Vec::new();
        for id in [1u32, 2] {
            let Order::Move { x, y } = b.agents[b.index_of(id).unwrap()].order else {
                panic!("player scatter must still assign Move");
            };
            cells.push((x, y));
        }
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), 2);

        // Script path is independent and does not use group-center scatter.
        let mut s = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(s.configure(1, unarmed_mobile()));
        let mut picks = Picks::new(&[5]);
        assert!(s.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert_eq!(order_xy(&s, 1), Some((3, 2)));
        assert!(!s.agents[s.index_of(1).unwrap()].path_outside);
    }

    #[test]
    fn script_scatter_one_immobile_and_ended_reject() {
        let mut b = camp_open(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 3, 3),
            ],
        );
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [0; 11],
                secondary: None,
            },
        ));
        let mut picks = Picks::new(&[5]);
        assert!(!b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));

        let mut done = camp_open(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 3, 3),
            ],
        );
        assert!(done.configure(1, unarmed_mobile()));
        done.end_campaign(SIDE_PLAYER);
        assert!(!done.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
    }

    #[test]
    fn script_scatter_one_playable_mask_excludes_and_preserves_fallback() {
        // Non-rect mask: only a plus-shaped playable region around (2,2).
        // Neighbors NW/NE/SW/SE are in-bounds storage but unplayable.
        let mut mask = vec![false; 5 * 5];
        for &(x, y) in &[(2, 1), (1, 2), (2, 2), (3, 2), (2, 3)] {
            mask[(y as usize) * 5 + (x as usize)] = true;
        }
        let mut b = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            open_map(5, 5),
        );
        b.set_campaign(true);
        assert!(b.set_playable(mask));
        assert!(b.configure(1, unarmed_mobile()));

        // Draw unplayable NW (offset 0) then playable east (offset 5).
        // Pool after removing offset 0: [1,2,3,4,5,6,7,8]; index 4 → offset 5.
        let mut picks = Picks::new(&[0, 4]);
        assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert_eq!(order_xy(&b, 1), Some((3, 2)));
        assert!(!b.agents[b.index_of(1).unwrap()].path_outside);
        b.tick();
        let u1 = b.units().iter().find(|x| x.id == 1).unwrap();
        assert_eq!(
            (u1.x, u1.y),
            (3, 2),
            "must actually step onto playable cell"
        );

        // Sole legal neighbor: only east playable among the eight.
        let mut sole = vec![false; 5 * 5];
        sole[2 * 5 + 2] = true; // center
        sole[2 * 5 + 3] = true; // (3,2)
        let mut b_sole = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            open_map(5, 5),
        );
        b_sole.set_campaign(true);
        assert!(b_sole.set_playable(sole));
        assert!(b_sole.configure(1, unarmed_mobile()));
        // Drain head until only offset 5 remains among playable draws; pick east early.
        let mut p_sole = Picks::new(&[5]);
        assert!(b_sole.script_scatter_one(SIDE_PLAYER, 1, &mut |n| p_sole.call(n)));
        assert_eq!(order_xy(&b_sole, 1), Some((3, 2)));

        // Center playable, every neighbor unplayable → no destination.
        let mut island = vec![false; 5 * 5];
        island[2 * 5 + 2] = true;
        let mut b_none = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            open_map(5, 5),
        );
        b_none.set_campaign(true);
        assert!(b_none.set_playable(island));
        assert!(b_none.configure(1, unarmed_mobile()));
        let mut p_none = Picks::new(&[0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(!b_none.script_scatter_one(SIDE_PLAYER, 1, &mut |n| p_none.call(n)));
        assert!(b_none.order_idle(1));

        // Blocked playable fallback must survive later unplayable empty draws.
        // Only center + east are playable; east is blocked terrain. Other
        // in-bounds neighbors stay open but unplayable so later draws cannot
        // become a clear destination or overwrite the blocked fallback.
        let mut fb_mask = vec![false; 5 * 5];
        fb_mask[2 * 5 + 2] = true; // center
        fb_mask[2 * 5 + 3] = true; // (3,2)
        let mut fb_terrain = open_map(5, 5);
        fb_terrain[2 * 5 + 3] = true; // (3,2) blocked
        let mut b_fb = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            fb_terrain,
        );
        b_fb.set_campaign(true);
        assert!(b_fb.set_playable(fb_mask));
        assert!(b_fb.configure(1, unarmed_mobile()));
        // First: offset 5 → (3,2) blocked playable fallback.
        // Then: offset 0 → (1,1) in-bounds unplayable open — must not replace.
        // Remaining draws exhaust without a clear playable cell.
        let mut p_fb = Picks::new(&[5, 0, 0, 0, 0, 0, 0, 0]);
        assert!(b_fb.script_scatter_one(SIDE_PLAYER, 1, &mut |n| p_fb.call(n)));
        assert_eq!(
            order_xy(&b_fb, 1),
            Some((3, 2)),
            "unplayable empty must not displace blocked playable fallback"
        );

        // Empty-draw budget must terminate (no infinite loop on stuck pick).
        let mut stuck_calls = 0u32;
        let mut b_loop = camp_open(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 2, 2),
            ],
        );
        assert!(b_loop.configure(1, unarmed_mobile()));
        let _ = b_loop.script_scatter_one(SIDE_PLAYER, 1, &mut |_n| {
            stuck_calls = stuck_calls.saturating_add(1);
            255
        });
        assert!(
            stuck_calls <= 65,
            "empty-draw budget must bound pick retries, got {stuck_calls}"
        );
    }

    #[test]
    fn script_scatter_pending_waits_completes_and_death() {
        let mut b = camp_open(
            7,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(9, SIDE_ENEMY, KIND_BASE, 6, 6),
            ],
        );
        assert!(b.configure(1, unarmed_mobile()));
        assert!(b.configure_motion(1, 100));
        assert!(!b.script_scatter_pending(1));
        assert!(!b.script_scatter_pending(99), "missing id is not pending");

        let pick_vals = [5u32]; // east (4,3)
        let mut picks = Picks::new(&pick_vals);
        assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert!(
            b.script_scatter_pending(1),
            "issued Move must keep scatter pending"
        );
        assert_eq!(order_xy(&b, 1), Some((4, 3)));

        // Drive the real step; arrival may clear Move while scaled stride cools.
        b.tick();
        let u1 = b.units().iter().find(|x| x.id == 1).unwrap();
        assert_eq!((u1.x, u1.y), (4, 3));
        assert!(
            b.script_scatter_pending(1),
            "arrival tick must stay pending while Move or last stride cools"
        );

        // Drain cooldown / settle without re-issuing.
        for _ in 0..32 {
            if !b.script_scatter_pending(1) {
                break;
            }
            b.tick();
        }
        assert!(
            !b.script_scatter_pending(1),
            "settled idle unit must clear pending"
        );
        assert!(b.order_idle(1));

        // Auto Guard / Attack without this move's in-transit stride must not block.
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Guard { target: 9 };
        b.agents[i].move_cooldown = 0;
        b.agents[i].motion.stride = 0;
        assert!(
            !b.script_scatter_pending(1),
            "auto Guard without stride cool must not stay pending"
        );
        b.agents[i].order = Order::Attack { target: 9 };
        assert!(
            !b.script_scatter_pending(1),
            "auto Attack without stride cool must not stay pending"
        );
        // Scaled last-stride cool alone still counts as pending.
        b.agents[i].order = Order::Idle;
        b.agents[i].move_cooldown = 3;
        b.agents[i].motion.stride = 3;
        assert!(b.script_scatter_pending(1));

        // Death clears pending.
        b.units[i].hp = 0;
        assert!(!b.script_scatter_pending(1));
    }

    #[test]
    fn script_scatter_height_delta_one_ok_two_blocked_fallback_and_none() {
        // Height delta 1: east cell eligible and preferred.
        let mut b = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(b.configure(1, unarmed_mobile()));
        let mut levels = vec![2u8; 25];
        levels[2 * 5 + 3] = 3; // (3,2) delta 1
        assert!(b.set_ground_levels(levels));
        let pick_vals = [5u32];
        let mut picks = Picks::new(&pick_vals);
        assert!(b.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks.call(n)));
        assert_eq!(order_xy(&b, 1), Some((3, 2)));

        // Height delta 2: east rejected; next clear west (delta 0) wins.
        let mut b2 = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(b2.configure(1, unarmed_mobile()));
        let mut levels2 = vec![2u8; 25];
        levels2[2 * 5 + 3] = 4; // (3,2) cliff vs start
        assert!(b2.set_ground_levels(levels2));
        // First draw east (offset 5) burned as height-ineligible; then west (offset 3).
        // After removing offset 5 at index 5: pool [0,1,2,3,4,6,7,8]; index 3 → offset 3.
        let pick_vals2 = [5u32, 3];
        let mut picks2 = Picks::new(&pick_vals2);
        assert!(b2.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks2.call(n)));
        assert_eq!(order_xy(&b2, 1), Some((1, 2)));

        // Only east blocked; other neighbors same height and clear → prefer NW (1,1).
        let mut terrain = open_map(5, 5);
        terrain[2 * 5 + 3] = true; // (3,2) blocked
        let mut stuck = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            terrain,
        );
        stuck.set_campaign(true);
        assert!(stuck.configure(1, unarmed_mobile()));
        let mut levels_fb = vec![1u8; 25];
        levels_fb[2 * 5 + 3] = 2; // delta 1 keeps east height-ok but blocked
        assert!(stuck.set_ground_levels(levels_fb));
        let pick_fb = [5u32];
        let mut picks_fb = Picks::new(&pick_fb);
        assert!(stuck.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks_fb.call(n)));
        assert_eq!(
            order_xy(&stuck, 1),
            Some((1, 1)),
            "clear same-height neighbor preferred over blocked east"
        );

        // Other neighbors cliffed (delta >= 2); only east height-ok but blocked → fallback.
        let mut terrain_e = open_map(5, 5);
        terrain_e[2 * 5 + 3] = true; // (3,2) blocked
        let mut only_east = Battle::new(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            terrain_e,
        );
        only_east.set_campaign(true);
        assert!(only_east.configure(1, unarmed_mobile()));
        let mut levels_e = vec![0u8; 25];
        levels_e[2 * 5 + 2] = 2; // start
        for &(x, y) in &[(1, 1), (2, 1), (3, 1), (1, 2), (1, 3), (2, 3), (3, 3)] {
            levels_e[(y as usize) * 5 + (x as usize)] = 0; // delta 2 cliffs
        }
        levels_e[2 * 5 + 3] = 3; // east delta 1, still blocked
        assert!(only_east.set_ground_levels(levels_e));
        let pick_only = [5u32];
        let mut picks_only = Picks::new(&pick_only);
        assert!(only_east.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks_only.call(n)));
        assert_eq!(
            order_xy(&only_east, 1),
            Some((3, 2)),
            "sole height-ok blocked cell remains fallback"
        );

        // All eight neighbors cliffed → no destination.
        let mut none = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(none.configure(1, unarmed_mobile()));
        let mut cliff = vec![0u8; 25];
        cliff[2 * 5 + 2] = 0; // start
        for &(x, y) in &[
            (1, 1),
            (2, 1),
            (3, 1),
            (1, 2),
            (3, 2),
            (1, 3),
            (2, 3),
            (3, 3),
        ] {
            cliff[(y as usize) * 5 + (x as usize)] = 2; // delta 2
        }
        assert!(none.set_ground_levels(cliff));
        let pick_none = [0u32, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut picks_none = Picks::new(&pick_none);
        assert!(!none.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks_none.call(n)));
        assert!(none.order_idle(1));
        assert!(!none.script_scatter_pending(1));

        // Empty ground_levels keeps flat behaviour (no height gate).
        let mut flat = camp_open(
            5,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
        );
        assert!(flat.configure(1, unarmed_mobile()));
        assert!(flat.ground_levels.is_empty());
        let pick_flat = [5u32];
        let mut picks_flat = Picks::new(&pick_flat);
        assert!(flat.script_scatter_one(SIDE_PLAYER, 1, &mut |n| picks_flat.call(n)));
        assert_eq!(order_xy(&flat, 1), Some((3, 2)));
    }
}
