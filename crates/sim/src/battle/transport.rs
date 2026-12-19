//! Passenger boarding / unload for player transports (kind-1 carriers).
//! Cargo and pending reservations live in compact vecs; empty pending is O(1).
//! Parent owns `Battle::transport`, tick wiring, and Techno defaults.

use alloc::vec::Vec;

use super::{
    Agent, Battle, KIND_BASE, KIND_TANK, MOBILITY_FLY, Order, Quarters, SIDE_ALLY, SIDE_ENEMY,
    SIDE_NEUTRAL, SIDE_PLAYER, TICKS_PER_SECOND, UNIT_CAP, Unit, chebyshev, maneuvers::Maneuver,
};

/// Ticks before a pending board reservation is cancelled.
const BOARDING_TIMEOUT_TICKS: u32 = 30 * TICKS_PER_SECOND;

/// Compact limbo cargo + pending board queue for one battle.
#[derive(Default)]
pub(super) struct Transport {
    /// Boarded passengers (Unit + Agent), sparse-compact by append / ordered remove.
    cargo: Vec<CargoEntry>,
    /// Reservations still approaching a carrier.
    pending: Vec<PendingBoard>,
}

#[derive(Clone)]
struct CargoEntry {
    carrier_id: u32,
    size: u8,
    unit: Unit,
    agent: Agent,
}

#[derive(Clone, Copy)]
struct PendingBoard {
    passenger_id: u32,
    size: u8,
    carrier_id: u32,
    capacity: u8,
    size_limit: u8,
    deadline: u32,
    /// Player reservation: revoked if the carrier leaves the origin cell or leaves idle.
    /// Script approach keeps tracking through carrier motion (force-load path).
    player: bool,
    /// Carrier cell captured when the reservation was created.
    origin_x: i32,
    origin_y: i32,
    /// Last board-follow Move destination issued for this reservation only.
    follow_x: i32,
    follow_y: i32,
}

impl Battle {
    /// Atomically order living player passengers to board a living player tank.
    /// `ids` are `(unit_id, size)`; `capacity` / `size_limit` come from Techno.
    /// Rejects foreign / dead / flyer / building / nesting / overload without mutation.
    /// Player API keeps ground-only carriers; campaign scripts use [`Self::scenario_board_one`].
    pub fn board(&mut self, ids: &[(u32, u8)], target: u32, capacity: u8, size_limit: u8) -> bool {
        if self.winner.is_some() || ids.is_empty() || capacity == 0 {
            return false;
        }
        // Headcount above seat capacity is always overload (each size ≥ 1 when accepted).
        if ids.len() > usize::from(capacity) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let carrier = self.units[ti];
        if carrier.side != SIDE_PLAYER || carrier.hp <= 0 || carrier.kind != KIND_TANK {
            return false;
        }
        // Player transports reject flying carriers; scenario boarding may allow them.
        if self.agents[ti].mobility == MOBILITY_FLY {
            return false;
        }
        // Player reservations require an idle ground host (moving / mid-stride rejected).
        if !self.transport_carrier_idle(ti) {
            return false;
        }
        // Reverse nesting: a unit already waiting to board cannot serve as a carrier.
        if self.transport_pending_passenger(target) {
            return false;
        }

        // Dedup + validate every passenger before any mutation.
        let mut seen: Vec<u32> = Vec::with_capacity(ids.len());
        let mut new_size: u32 = 0;
        for &(id, size) in ids {
            if !self.board_passenger_ok(SIDE_PLAYER, id, size, target, size_limit) {
                return false;
            }
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            new_size = new_size.saturating_add(u32::from(size));
        }

        let occupied = self.transport_occupied_size(target);
        if occupied.saturating_add(new_size) > u32::from(capacity) {
            return false;
        }

        // Valid board cancels engineer capture / garrison approach on these passengers.
        self.cancel_capture(&seen);
        self.cancel_garrison(&seen);

        let cx = carrier.x;
        let cy = carrier.y;
        // Apply in request order: adjacent embark immediately, else queue + path.
        for &(id, size) in ids {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            self.commit_board_one(ui, size, target, (capacity, size_limit), (cx, cy), true);
        }
        true
    }

    /// Unload living cargo of a living player tank onto adjacent free cells.
    /// Player API only; campaign sides use [`Self::scenario_unload_one`].
    pub fn unload(&mut self, target: u32) -> bool {
        self.scenario_unload_one(SIDE_PLAYER, target)
    }

    /// Side-validated single board for campaign / script carriers (sides 0/1/2).
    /// Allows flying carriers; passengers stay ground-only (no building / flyer / nesting).
    pub(super) fn scenario_board_one(
        &mut self,
        side: u8,
        id: u32,
        size: u8,
        target: u32,
        capacity: u8,
        limit: u8,
    ) -> bool {
        if self.winner.is_some() || capacity == 0 {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let carrier = self.units[ti];
        if carrier.side != side || carrier.hp <= 0 || carrier.kind != KIND_TANK {
            return false;
        }
        if self.transport_pending_passenger(target) {
            return false;
        }
        if !self.board_passenger_ok(side, id, size, target, limit) {
            return false;
        }
        let occupied = self.transport_occupied_size(target);
        if occupied.saturating_add(u32::from(size)) > u32::from(capacity) {
            return false;
        }

        self.cancel_capture(&[id]);
        self.cancel_garrison(&[id]);

        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let cx = carrier.x;
        let cy = carrier.y;
        // Script / campaign force-load: no idle gate; pending is not revoked on carrier motion.
        self.commit_board_one(ui, size, target, (capacity, limit), (cx, cy), false);
        true
    }

    /// Side-validated unload for a living kind-1 carrier (sides 0/1/2).
    /// Only searches the Chebyshev-1 ring; keeps leftovers when adjacent space runs out.
    pub(super) fn scenario_unload_one(&mut self, side: u8, target: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let carrier = self.units[ti];
        if carrier.side != side || carrier.hp <= 0 || carrier.kind != KIND_TANK {
            return false;
        }
        if !self.transport.cargo.iter().any(|e| e.carrier_id == target) {
            return false;
        }

        self.ensure_occupancy();
        let cx = carrier.x;
        let cy = carrier.y;
        // LIFO exit (last boarded first), matching evacuate pop-from-end.
        while let Some(ci) = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == target)
        {
            if self.units.len() >= UNIT_CAP {
                break;
            }
            let mode = self.transport.cargo[ci].agent.mobility;
            let Some((x, y)) = self.first_free_adjacent_open_for(cx, cy, mode) else {
                break;
            };
            let entry = self.transport.cargo.remove(ci);
            self.restore_passenger(entry.unit, entry.agent, x, y);
        }
        true
    }

    /// Whether `id` still has a pending board reservation.
    pub(super) fn scenario_pending(&self, id: u32) -> bool {
        self.transport_pending_passenger(id)
    }

    /// Drop pending board reservations for the given passenger ids (best-effort).
    /// Frees reserved capacity; clears only the board-follow Move for that reservation.
    pub fn cancel_boarding(&mut self, ids: &[u32]) {
        if ids.is_empty() || self.transport.pending.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.transport.pending.len() {
            let pid = self.transport.pending[i].passenger_id;
            if ids.contains(&pid) {
                self.release_pending_at(i);
            } else {
                i += 1;
            }
        }
    }

    /// Living limbo passengers as `(carrier_id, unit)`.
    pub fn passengers(&self) -> impl Iterator<Item = (u32, &Unit)> + '_ {
        self.transport.cargo.iter().map(|e| (e.carrier_id, &e.unit))
    }

    /// Number of units currently carried in limbo.
    pub fn carried_count(&self) -> usize {
        self.transport.cargo.len()
    }

    /// Whether `id` is stored in transport cargo (not on the active roster).
    pub fn is_carried(&self, id: u32) -> bool {
        self.transport.cargo.iter().any(|e| e.unit.id == id)
    }

    /// Skirmish eliminate helper: living limbo passengers still on `side` become neutral.
    /// Other riders are left unchanged. Does not widen campaign [`Self::scenario_cargo`] sides.
    pub(super) fn skirmish_neutralize_cargo(&mut self, side: u8) {
        if self.transport.cargo.is_empty() {
            return;
        }
        for e in &mut self.transport.cargo {
            if e.unit.hp > 0 && e.unit.side == side {
                e.unit.side = SIDE_NEUTRAL;
            }
        }
    }

    /// Update living limbo passengers listed in `ids`.
    /// `Some(side)` reassigns ownership; `None` removes them from cargo (no map restore).
    /// Returns sorted unique hit ids. Invalid transfer sides and empty cargo are no-ops.
    pub(super) fn scenario_cargo(&mut self, ids: &[u32], side: Option<u8>) -> Vec<u32> {
        if self.transport.cargo.is_empty() || ids.is_empty() {
            return Vec::new();
        }
        if let Some(s) = side {
            if !matches!(s, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
                return Vec::new();
            }
        }
        let mut hit = Vec::new();
        match side {
            Some(s) => {
                for e in &mut self.transport.cargo {
                    if e.unit.hp > 0 && ids.contains(&e.unit.id) {
                        e.unit.side = s;
                        hit.push(e.unit.id);
                    }
                }
            }
            None => {
                let mut i = 0;
                while i < self.transport.cargo.len() {
                    let id = self.transport.cargo[i].unit.id;
                    let alive = self.transport.cargo[i].unit.hp > 0;
                    if alive && ids.contains(&id) {
                        hit.push(id);
                        self.transport.cargo.remove(i);
                    } else {
                        i += 1;
                    }
                }
            }
        }
        hit.sort_unstable();
        hit.dedup();
        hit
    }

    /// Advance pending boarders: track carrier, embark when adjacent, timeout cancel.
    /// Player reservations revoke when the host leaves idle or its origin cell.
    /// Script reservations keep following a moving host. O(1) when pending is empty.
    pub(super) fn tick_boarding(&mut self) {
        if self.transport.pending.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.transport.pending.len() {
            let pending = self.transport.pending[i];
            if self.tick >= pending.deadline {
                self.release_pending_at(i);
                continue;
            }
            let Some(ti) = self.index_of(pending.carrier_id) else {
                self.release_pending_at(i);
                continue;
            };
            if self.units[ti].hp <= 0 || self.units[ti].kind != KIND_TANK {
                self.release_pending_at(i);
                continue;
            }
            let Some(ui) = self.index_of(pending.passenger_id) else {
                self.transport.pending.remove(i);
                continue;
            };
            if self.units[ui].hp <= 0 {
                self.transport.pending.remove(i);
                continue;
            }
            // Ownership change: cancel when passenger and carrier sides diverge.
            if self.units[ui].side != self.units[ti].side {
                self.release_pending_at(i);
                continue;
            }
            if self.transport_blocked_by_control(pending.passenger_id) {
                self.release_pending_at(i);
                continue;
            }
            if pending.size == 0 || pending.size > pending.size_limit {
                self.release_pending_at(i);
                continue;
            }
            // Player only: host left the queued cell or is no longer idle → free seat.
            if pending.player {
                let hx = self.units[ti].x;
                let hy = self.units[ti].y;
                if hx != pending.origin_x
                    || hy != pending.origin_y
                    || !self.transport_carrier_idle(ti)
                {
                    self.release_pending_at(i);
                    continue;
                }
            }
            // Occupied without this reservation; ensure it still fits (full-load rollback).
            let others = self.transport_occupied_size_excluding_pending(pending.carrier_id, i);
            if others.saturating_add(u32::from(pending.size)) > u32::from(pending.capacity) {
                self.release_pending_at(i);
                continue;
            }

            let cx = self.units[ti].x;
            let cy = self.units[ti].y;
            let dist = chebyshev(self.units[ui].x, self.units[ui].y, cx, cy);
            // FIFO: only the first pending for this carrier may embark.
            let first_for_carrier = !self.transport.pending[..i]
                .iter()
                .any(|p| p.carrier_id == pending.carrier_id);
            if dist <= 1 && first_for_carrier {
                self.transport.pending.remove(i);
                // Real arrival embark — campaign Enter once per rider.
                self.embark_at(ui, pending.size, pending.carrier_id, true);
                continue;
            }
            // Track moving carriers without resetting an identical Move every tick.
            self.ensure_board_move(ui, cx, cy);
            self.transport.pending[i].follow_x = cx;
            self.transport.pending[i].follow_y = cy;
            i += 1;
        }
    }

    /// After [`Battle::cull_dead`]: drop cargo whose carrier is gone (passengers die)
    /// and scrub pending tied to missing units. O(cargo + pending), not a map scan.
    ///
    /// Passenger fate follows the carrier's campaign loss: same `Destroyed` attacker
    /// (including unsourced `0`), or `Deleted` when the carrier was silently removed.
    pub(super) fn cull_passengers(&mut self) {
        if self.transport.cargo.is_empty() && self.transport.pending.is_empty() {
            return;
        }
        // Dead carriers: discard cargo (passengers die with the vehicle).
        let mut c = 0;
        while c < self.transport.cargo.len() {
            let carrier = self.transport.cargo[c].carrier_id;
            let alive = self
                .index_of(carrier)
                .is_some_and(|ti| self.units[ti].hp > 0);
            if alive {
                c += 1;
            } else {
                let entry = self.transport.cargo.remove(c);
                if entry.unit.hp > 0 {
                    self.record_passenger_carrier_loss(entry.unit.id, carrier);
                }
            }
        }
        // Pending against dead / missing parties.
        let mut p = 0;
        while p < self.transport.pending.len() {
            let pend = self.transport.pending[p];
            let carrier_ok = self
                .index_of(pend.carrier_id)
                .is_some_and(|ti| self.units[ti].hp > 0 && self.units[ti].kind == KIND_TANK);
            let passenger_ok = self
                .index_of(pend.passenger_id)
                .is_some_and(|ui| self.units[ui].hp > 0);
            if carrier_ok && passenger_ok {
                p += 1;
            } else if passenger_ok {
                // Carrier gone: free capacity and stop only the board-follow Move.
                self.release_pending_at(p);
            } else {
                self.transport.pending.remove(p);
            }
        }
    }

    /// Inherit the carrier's campaign loss for a discarded limbo passenger.
    /// Last matching event wins when both kinds somehow appear.
    fn record_passenger_carrier_loss(&mut self, passenger: u32, carrier: u32) {
        let mut destroyed: Option<u32> = None;
        let mut deleted = false;
        for event in self.campaign_events() {
            match *event {
                super::CampaignEvent::Destroyed { id, attacker } if id == carrier => {
                    destroyed = Some(attacker);
                    deleted = false;
                }
                super::CampaignEvent::Deleted { id } if id == carrier => {
                    deleted = true;
                    destroyed = None;
                }
                _ => {}
            }
        }
        if let Some(attacker) = destroyed {
            self.record_campaign_event(super::CampaignEvent::Destroyed {
                id: passenger,
                attacker,
            });
        } else if deleted {
            self.record_campaign_event(super::CampaignEvent::Deleted { id: passenger });
        }
    }

    fn transport_pending_passenger(&self, id: u32) -> bool {
        self.transport.pending.iter().any(|p| p.passenger_id == id)
    }

    /// Host is idle for player boarding: not pathing and not mid-stride.
    fn transport_carrier_idle(&self, ti: usize) -> bool {
        if self.agents[ti].move_cooldown > 0 {
            return false;
        }
        !matches!(self.agents[ti].order, Order::Move { .. })
    }

    /// Shared passenger gates for player batch board and scenario single board.
    fn board_passenger_ok(&self, side: u8, id: u32, size: u8, target: u32, size_limit: u8) -> bool {
        if id == target {
            return false;
        }
        if size == 0 || size > size_limit {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        // TODO(compat): same-owner boarding restriction pending verification for skirmish
        // eliminate / mixed-cargo cases; do not relax campaign-facing gates here.
        if u.side != side || u.hp <= 0 {
            return false;
        }
        // Passengers stay restricted even for campaign air carriers.
        if u.kind == KIND_BASE || self.agents[ui].mobility == MOBILITY_FLY {
            return false;
        }
        if self.is_carried(id) || self.transport_pending_passenger(id) {
            return false;
        }
        if self.transport_is_active_carrier(id) {
            return false;
        }
        if self.transport_blocked_by_control(id) {
            return false;
        }
        true
    }

    /// Embark when adjacent, else queue approach. Caller already validated.
    /// `player` marks reservations that revoke on host motion / cell change.
    fn commit_board_one(
        &mut self,
        ui: usize,
        size: u8,
        target: u32,
        (capacity, size_limit): (u8, u8),
        (cx, cy): (i32, i32),
        player: bool,
    ) {
        // Legal board undeploys first so cargo never stores a braced stance.
        self.leave_stance(ui);
        let id = self.units[ui].id;
        let dist = chebyshev(self.units[ui].x, self.units[ui].y, cx, cy);
        if dist <= 1 {
            // Adjacent board is a real embark (not Full preload).
            self.embark_at(ui, size, target, true);
        } else {
            let deadline = self.tick.saturating_add(BOARDING_TIMEOUT_TICKS);
            self.transport.pending.push(PendingBoard {
                passenger_id: id,
                size,
                carrier_id: target,
                capacity,
                size_limit,
                deadline,
                player,
                origin_x: cx,
                origin_y: cy,
                follow_x: cx,
                follow_y: cy,
            });
            self.ensure_board_move(ui, cx, cy);
        }
    }

    /// Controlled victims and units currently controlling others cannot board.
    fn transport_blocked_by_control(&self, id: u32) -> bool {
        if self.is_controlled(id) {
            return true;
        }
        self.control_links().any(|(controller, _)| controller == id)
    }

    fn transport_is_active_carrier(&self, id: u32) -> bool {
        self.transport.cargo.iter().any(|e| e.carrier_id == id)
            || self.transport.pending.iter().any(|p| p.carrier_id == id)
    }

    pub(super) fn transport_occupied_size(&self, carrier: u32) -> u32 {
        let mut total: u32 = 0;
        for e in &self.transport.cargo {
            if e.carrier_id == carrier {
                total = total.saturating_add(u32::from(e.size));
            }
        }
        for p in &self.transport.pending {
            if p.carrier_id == carrier {
                total = total.saturating_add(u32::from(p.size));
            }
        }
        total
    }

    fn transport_occupied_size_excluding_pending(&self, carrier: u32, skip: usize) -> u32 {
        let mut total: u32 = 0;
        for e in &self.transport.cargo {
            if e.carrier_id == carrier {
                total = total.saturating_add(u32::from(e.size));
            }
        }
        for (i, p) in self.transport.pending.iter().enumerate() {
            if i == skip {
                continue;
            }
            if p.carrier_id == carrier {
                total = total.saturating_add(u32::from(p.size));
            }
        }
        total
    }

    fn ensure_board_move(&mut self, ui: usize, cx: i32, cy: i32) {
        match self.agents[ui].order {
            Order::Move { x, y } if x == cx && y == cy => {}
            _ => {
                self.agents[ui].order = Order::Move { x: cx, y: cy };
                self.agents[ui].retaliate = false;
                self.agents[ui].maneuver = Maneuver::None;
            }
        }
    }

    /// Free a reservation seat; stop only the follow Move started for that seat.
    fn release_pending_at(&mut self, index: usize) {
        let pending = self.transport.pending.remove(index);
        if let Some(ui) = self.index_of(pending.passenger_id) {
            self.clear_board_follow(ui, pending.follow_x, pending.follow_y);
        }
    }

    /// Clear the board-follow Move only; leave later player orders untouched.
    fn clear_board_follow(&mut self, ui: usize, follow_x: i32, follow_y: i32) {
        match self.agents[ui].order {
            Order::Move { x, y } if x == follow_x && y == follow_y => {
                self.agents[ui].order = Order::Idle;
                self.agents[ui].retaliate = false;
                self.clear_maneuver(ui);
            }
            _ => {}
        }
    }

    /// First free Chebyshev-adjacent cell (8-neighborhood). Does not spiral
    /// across blocked terrain to distant openings.
    fn first_free_adjacent_open_for(&self, x: i32, y: i32, mode: u8) -> Option<(i32, i32)> {
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let cx = x.saturating_add(dx);
                let cy = y.saturating_add(dy);
                if !self.terrain_passable(cx, cy, mode) {
                    continue;
                }
                let i = self.cell_index(cx, cy)?;
                // Same-layer only: ground riders may unload under an air occupant.
                if self.layer_mark(i, mode) == 0 {
                    return Some((cx, cy));
                }
            }
        }
        None
    }

    /// Pull unit `ui` into cargo for `carrier_id`. Incremental occupancy update
    /// (clear + remap) avoids a full-map rebuild; clears stale orders.
    /// Takes ownership via `remove` (Agent is not `Copy`).
    ///
    /// `record_enter`: real board / garrison arrival records one campaign
    /// [`super::CampaignEvent::Enter`] per rider. Full (instant) preload passes
    /// `false` so spawn-time cargo does not raise EnteredBy.
    pub(super) fn embark_at(&mut self, ui: usize, size: u8, carrier_id: u32, record_enter: bool) {
        let actor = self.units[ui].id;
        self.leave_stance(ui);
        self.ensure_occupancy();
        // Clear then remap later indices before remove so occ marks stay coherent.
        self.occ_clear_unit_cells(ui);
        let n = self.units.len();
        for i in (ui + 1)..n {
            self.occ_remap_unit_index(i, i - 1);
        }
        let mut unit = self.units.remove(ui);
        let mut agent = self.agents.remove(ui);
        agent.order = Order::Idle;
        agent.retaliate = false;
        agent.maneuver = Maneuver::None;
        agent.engineer_target = None;
        agent.garrison_target = None;
        // Preserve id / hp / kind / spec / mobility inside limbo.
        unit.hp = unit.hp.max(1);
        self.transport.cargo.push(CargoEntry {
            carrier_id,
            size,
            unit,
            agent,
        });
        self.clear_stale_attack_orders();
        if record_enter {
            self.record_campaign_event(super::CampaignEvent::Enter {
                target: carrier_id,
                actor,
            });
        }
    }

    /// Restore one limbo passenger of `carrier` onto a caller-validated empty cell.
    /// LIFO (last boarded first), matching vehicle unload / building evacuate.
    pub(super) fn exit_passenger(&mut self, carrier: u32, x: i32, y: i32) -> bool {
        if self.units.len() >= UNIT_CAP {
            return false;
        }
        let Some(ci) = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == carrier)
        else {
            return false;
        };
        let entry = self.transport.cargo.remove(ci);
        self.restore_passenger(entry.unit, entry.agent, x, y);
        true
    }

    /// First passenger's quarters for an occupied shelter (fire profile source).
    pub(super) fn occupant_weapon(&self, carrier: u32) -> Option<Quarters> {
        self.transport
            .cargo
            .iter()
            .find(|e| e.carrier_id == carrier)
            .and_then(|e| e.agent.quarters.as_deref().copied())
    }

    /// Rotate the first passenger of `carrier` to the end of that building's queue.
    pub(super) fn cycle_occupant(&mut self, carrier: u32) {
        let Some(i) = self
            .transport
            .cargo
            .iter()
            .position(|e| e.carrier_id == carrier)
        else {
            return;
        };
        let entry = self.transport.cargo.remove(i);
        let insert_at = self
            .transport
            .cargo
            .iter()
            .rposition(|e| e.carrier_id == carrier)
            .map(|j| j + 1)
            .unwrap_or(self.transport.cargo.len());
        self.transport.cargo.insert(insert_at, entry);
    }

    fn restore_passenger(&mut self, mut unit: Unit, mut agent: Agent, x: i32, y: i32) {
        unit.x = x;
        unit.y = y;
        if unit.hp <= 0 {
            unit.hp = 1;
        }
        agent.order = Order::Idle;
        agent.retaliate = false;
        agent.maneuver = Maneuver::None;
        let id = unit.id;
        let pos = self.units.partition_point(|u| u.id < id);
        self.units.insert(pos, unit);
        self.agents.insert(pos, agent);
        self.occ_note_insert(pos, x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{KIND_INFANTRY, SIDE_ENEMY, default_hp};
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

    /// Full battle tick so movement cooldowns advance with boarding.
    fn step_approach(b: &mut Battle) {
        b.tick();
    }

    #[test]
    fn adjacent_board_removes_from_roster_and_unload_restores_ordered() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        assert_eq!(b.carried_count(), 2);
        assert!(b.index_of(1).is_none());
        assert!(b.index_of(2).is_none());
        assert!(b.index_of(3).is_some());
        let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
        assert_eq!(cargo, vec![(3, 1), (3, 2)]);

        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 0);
        assert!(!b.is_carried(1));
        let ids: Vec<_> = b.units().iter().map(|u| u.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 9], "restore keeps global id order");
        // Unloaded cells must not overlap each other or the carrier.
        let p1 = b.units()[b.index_of(1).unwrap()];
        let p2 = b.units()[b.index_of(2).unwrap()];
        let tank = b.units()[b.index_of(3).unwrap()];
        assert!(!(p1.x == p2.x && p1.y == p2.y));
        assert!(!(p1.x == tank.x && p1.y == tank.y));
        assert!(!(p2.x == tank.x && p2.y == tank.y));
    }

    #[test]
    fn distant_passenger_paths_then_boards() {
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 7, 1),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(!b.is_carried(1));
        assert!(b.transport_pending_passenger(1));
        let mut boarded = false;
        for _ in 0..80 {
            step_approach(&mut b);
            if b.is_carried(1) {
                boarded = true;
                break;
            }
        }
        assert!(boarded, "distant infantry must reach and embark");
        assert_eq!(b.carried_count(), 1);
        assert!(b.unload(3));
        assert!(b.index_of(1).is_some());
    }

    #[test]
    fn capacity_counts_size_and_size_limit_rejects() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(
            !b.board(&[(1, 2)], 3, 5, 1),
            "size above size_limit must reject"
        );
        assert!(b.index_of(1).is_some());
        assert!(!b.board(&[(1, 1), (2, 1)], 3, 1, 1), "overload rejects");
        assert_eq!(b.carried_count(), 0);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert_eq!(b.carried_count(), 1);
        assert!(
            !b.board(&[(2, 1)], 3, 1, 1),
            "second passenger exceeds capacity"
        );
        assert!(b.index_of(2).is_some());
    }

    #[test]
    fn atomic_reject_foreign_dead_building_flyer_self() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_PLAYER, KIND_BASE, 3, 1),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            ],
            open_map(6, 4),
        );
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(!b.board(&[(2, 1)], 3, 4, 1), "enemy passenger");
        assert!(!b.board(&[(4, 1)], 3, 4, 1), "building passenger");
        assert!(!b.board(&[(5, 1)], 3, 4, 1), "flyer passenger");
        assert!(!b.board(&[(3, 1)], 3, 4, 1), "carrier cannot board self");
        assert!(!b.board(&[(1, 1)], 2, 4, 1), "enemy carrier");
        let dead = b.index_of(1).unwrap();
        b.units[dead].hp = 0;
        assert!(!b.board(&[(1, 1)], 3, 4, 1), "dead passenger");
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(5).is_some());
    }

    #[test]
    fn cancel_boarding_clears_pending_without_embark() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        b.cancel_boarding(&[1]);
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(b.order_idle(1));
    }

    #[test]
    fn carrier_destroyed_kills_cargo_on_cull_passengers() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        b.cull_dead();
        b.cull_passengers();
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(1).is_none(), "passenger dies with carrier");
        assert!(b.index_of(3).is_none());
    }

    #[test]
    fn reboard_same_unit_after_unload_and_fresh_battle_empty() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.unload(3));
        assert!(b.board(&[(1, 1)], 3, 4, 1), "same unit may board again");
        assert_eq!(b.carried_count(), 1);

        let fresh = Battle::new(
            3,
            3,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(3, 3),
        );
        assert_eq!(fresh.carried_count(), 0);
        assert!(fresh.passengers().next().is_none());
    }

    #[test]
    fn nesting_carrier_with_cargo_rejected_as_passenger() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 2, 4, 1));
        assert!(
            !b.board(&[(2, 1)], 3, 4, 1),
            "tank that already carries must not nest"
        );
        assert_eq!(b.carried_count(), 1);
        assert!(b.index_of(2).is_some());
    }

    #[test]
    fn boarding_timeout_cancels_pending() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        b.tick = b.tick.saturating_add(BOARDING_TIMEOUT_TICKS);
        b.tick_boarding();
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
    }

    #[test]
    fn tick_boarding_empty_is_noop() {
        let mut b = Battle::new(
            3,
            3,
            vec![u(3, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(3, 3),
        );
        b.set_campaign(true);
        b.tick_boarding();
        b.cull_passengers();
        assert_eq!(b.carried_count(), 0);
    }

    #[test]
    fn unload_keeps_remaining_when_map_full() {
        // 2×1: after both board, only the tank cell is free to leave — one seat left.
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 0),
            ],
            open_map(2, 1),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert_eq!(b.carried_count(), 2);
        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 1, "one passenger remains when no space");
        assert_eq!(b.units().len(), 2);
    }

    #[test]
    fn pending_passenger_rejected_as_carrier_reverse_nesting() {
        // Tank 2 is approaching tank 3; it must not accept boarders meanwhile.
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 1),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(2, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(2));
        assert!(
            !b.board(&[(1, 1)], 2, 4, 1),
            "unit waiting to board cannot serve as carrier"
        );
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
        assert!(b.transport_pending_passenger(2));
    }

    #[test]
    fn headcount_above_capacity_rejects_without_mutation() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(4, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(
            !b.board(&[(1, 1), (2, 1), (3, 1)], 4, 2, 1),
            "three riders into capacity-2 must reject by headcount"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(1).is_some());
        assert!(b.index_of(2).is_some());
        assert!(b.index_of(3).is_some());
    }

    #[test]
    fn unload_does_not_cross_walls_to_distant_open_cell() {
        // Tank at (2,1); wall the 8-neighborhood; leave a free cell at (4,1).
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let x = 2 + dx;
                let y = 1 + dy;
                if x >= 0 && y >= 0 && x < w && y < h {
                    blocked[(y * w + x) as usize] = true;
                }
            }
        }
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            blocked,
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        assert!(b.unload(3));
        assert_eq!(
            b.carried_count(),
            1,
            "passenger must stay aboard when adjacent ring is walled"
        );
        assert!(b.index_of(1).is_none());
    }

    #[test]
    fn unload_lands_only_on_adjacent_cells() {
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
        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 0);
        let tank = b.units()[b.index_of(3).unwrap()];
        for id in [1u32, 2] {
            let p = b.units()[b.index_of(id).unwrap()];
            let dist = chebyshev(p.x, p.y, tank.x, tank.y);
            assert_eq!(dist, 1, "unloaded unit {id} must sit on adjacent ring");
        }
    }

    #[test]
    fn board_leaves_stance_before_embark() {
        use super::super::{TARGETS_ALL, UnitSpec, WeaponSpec};
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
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
        assert!(b.configure_stance(1, true));
        assert!(b.toggle_stance(1));
        assert!(b.is_deployed(1));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.unload(3));
        assert!(!b.is_deployed(1), "board must undeploy before cargo");
    }

    #[test]
    fn scenario_cargo_transfer_hits_only_listed_and_survives_unload() {
        use super::super::SIDE_ALLY;
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        // Roster unit 9 and missing 99 must not count; only listed cargo hits.
        let hit = b.scenario_cargo(&[1, 9, 99], Some(SIDE_ENEMY));
        assert_eq!(hit, vec![1]);
        assert!(b.is_carried(1));
        assert!(b.is_carried(2));
        let cargo_sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
        assert_eq!(cargo_sides, vec![(1, SIDE_ENEMY), (2, SIDE_PLAYER)]);

        assert!(b.unload(3));
        assert_eq!(b.units()[b.index_of(1).unwrap()].side, SIDE_ENEMY);
        assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);

        // Ally transfer of already-unloaded unit is ignored (not in cargo).
        assert!(b.scenario_cargo(&[1], Some(SIDE_ALLY)).is_empty());
    }

    #[test]
    fn scenario_cargo_delete_spares_other_passengers() {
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
        let hit = b.scenario_cargo(&[1], None);
        assert_eq!(hit, vec![1]);
        assert!(!b.is_carried(1));
        assert!(b.is_carried(2));
        assert_eq!(b.carried_count(), 1);
        assert!(b.index_of(1).is_none(), "deleted cargo must not restore");
        assert!(b.unload(3));
        assert!(b.index_of(2).is_some());
        assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn scenario_cargo_invalid_side_and_empty_are_noop() {
        use super::super::SIDE_NEUTRAL;
        let mut empty = Battle::new(
            3,
            3,
            vec![u(3, SIDE_PLAYER, KIND_TANK, 1, 1)],
            open_map(3, 3),
        );
        assert!(empty.scenario_cargo(&[1], Some(SIDE_ENEMY)).is_empty());
        assert!(empty.scenario_cargo(&[1], None).is_empty());

        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.scenario_cargo(&[1], Some(SIDE_NEUTRAL)).is_empty());
        assert!(b.scenario_cargo(&[1], Some(9)).is_empty());
        assert_eq!(b.carried_count(), 1);
        let side = b.passengers().next().unwrap().1.side;
        assert_eq!(side, SIDE_PLAYER);
    }

    #[test]
    fn player_board_keeps_side_and_rejects_flyer_carrier() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_ENEMY, KIND_TANK, 3, 2),
                u(5, SIDE_PLAYER, KIND_TANK, 4, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(
            !b.board(&[(1, 1)], 5, 4, 1),
            "player API must reject flying carriers"
        );
        assert!(
            !b.board(&[(2, 1)], 3, 4, 1),
            "player API rejects enemy passenger"
        );
        assert!(
            !b.board(&[(1, 1)], 4, 4, 1),
            "player API rejects enemy carrier"
        );
        assert!(
            b.board(&[(1, 1)], 3, 4, 1),
            "ground player carrier still works"
        );
        assert_eq!(b.carried_count(), 1);
    }

    #[test]
    fn scenario_board_allows_sides_and_flyer_carrier_not_passenger() {
        use super::super::{SIDE_ALLY, SIDE_NEUTRAL};
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 2),
                u(3, SIDE_ALLY, KIND_INFANTRY, 3, 1),
                u(4, SIDE_ALLY, KIND_TANK, 3, 2),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                u(6, SIDE_ENEMY, KIND_TANK, 5, 2),
                u(7, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(6, MOBILITY_FLY));
        assert!(b.set_mobility(7, MOBILITY_FLY));

        assert!(b.scenario_board_one(SIDE_ENEMY, 1, 1, 2, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.scenario_unload_one(SIDE_ENEMY, 2));
        assert!(b.index_of(1).is_some());

        assert!(b.scenario_board_one(SIDE_ALLY, 3, 1, 4, 4, 1));
        assert!(b.is_carried(3));
        assert!(b.scenario_unload_one(SIDE_ALLY, 4));

        assert!(
            b.scenario_board_one(SIDE_ENEMY, 5, 1, 6, 4, 1),
            "scenario allows flying carriers"
        );
        assert!(b.is_carried(5));
        assert!(
            !b.scenario_board_one(SIDE_ENEMY, 7, 1, 2, 4, 1),
            "flyer passengers stay rejected"
        );
        assert!(
            !b.scenario_board_one(SIDE_PLAYER, 1, 1, 2, 4, 1),
            "side mismatch"
        );
        assert!(!b.scenario_board_one(SIDE_NEUTRAL, 1, 1, 2, 4, 1));
        assert!(!b.scenario_unload_one(SIDE_ALLY, 6), "wrong side unload");
        assert!(b.scenario_unload_one(SIDE_ENEMY, 6));
    }

    #[test]
    fn tick_boarding_cancels_when_sides_diverge() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.scenario_pending(1));
        // Flip only the carrier side so pending parties no longer match.
        let ti = b.index_of(3).unwrap();
        b.units[ti].side = SIDE_ENEMY;
        b.tick_boarding();
        assert!(!b.scenario_pending(1));
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
        assert!(b.order_idle(1));
    }

    #[test]
    fn scenario_pending_tracks_approach() {
        let mut b = Battle::new(
            10,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 8, 0),
            ],
            open_map(10, 2),
        );
        b.set_campaign(true);
        assert!(!b.scenario_pending(1));
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        assert!(b.scenario_pending(1));
        assert!(!b.is_carried(1));
    }

    /// Adjacent ring occupied only by an air unit must still accept a ground unload.
    #[test]
    fn unload_ground_passenger_under_air_occupant() {
        // 2×1: tank at (0,0); passenger + flyer share (1,0). After board, ground at (1,0)
        // is empty while air remains — unload must still land there.
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            ],
            open_map(2, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 1);
        assert!(b.unload(3));
        assert_eq!(b.carried_count(), 0, "air above must not block ground exit");
        let p = b.units()[b.index_of(1).unwrap()];
        let flyer = b.units()[b.index_of(5).unwrap()];
        assert_eq!((p.x, p.y), (1, 0));
        assert_eq!((flyer.x, flyer.y), (1, 0));
        assert_eq!(b.agents[b.index_of(5).unwrap()].mobility, MOBILITY_FLY);
    }

    #[test]
    fn flyer_passenger_still_rejected_with_dual_layers() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        assert!(
            !b.board(&[(5, 1)], 3, 4, 1),
            "flying passengers stay rejected"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(b.index_of(5).is_some());
    }

    #[test]
    fn player_board_rejects_moving_or_mid_stride_carrier() {
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        let ti = b.index_of(3).unwrap();
        b.agents[ti].order = Order::Move { x: 7, y: 1 };
        assert!(
            !b.board(&[(1, 1)], 3, 4, 1),
            "player must reject a pathing carrier"
        );
        assert_eq!(b.carried_count(), 0);
        assert!(!b.transport_pending_passenger(1));

        b.agents[ti].order = Order::Idle;
        b.agents[ti].move_cooldown = 3;
        assert!(
            !b.board(&[(1, 1)], 3, 4, 1),
            "player must reject mid-stride carrier"
        );
        assert_eq!(b.carried_count(), 0);
    }

    #[test]
    fn player_pending_revoked_when_carrier_moves_before_arrival() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        // Carrier leaves the queued cell before the rider arrives.
        let ti = b.index_of(3).unwrap();
        b.units[ti].x = 9;
        b.agents[ti].order = Order::Move { x: 8, y: 0 };
        b.tick_boarding();
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(b.index_of(1).is_some());
        assert!(b.order_idle(1), "board-follow only must clear");
        assert_eq!(b.transport_occupied_size(3), 0);
    }

    #[test]
    fn player_pending_revoked_on_mid_stride_without_clearing_later_order() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 11, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.transport_pending_passenger(1));
        // Rider receives a later attack; revoke must not wipe it.
        let ui = b.index_of(1).unwrap();
        b.agents[ui].order = Order::Attack { target: 9 };
        let ti = b.index_of(3).unwrap();
        b.agents[ti].move_cooldown = 4;
        b.tick_boarding();
        assert!(!b.transport_pending_passenger(1));
        assert!(!b.is_carried(1));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 9 }
        ));
        assert_eq!(b.transport_occupied_size(3), 0);
    }

    #[test]
    fn full_load_rollback_rejects_without_partial_mutation() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert_eq!(b.carried_count(), 1);
        let before = b.units().len();
        assert!(
            !b.board(&[(2, 1)], 3, 1, 1),
            "full carrier must reject atomically"
        );
        assert_eq!(b.carried_count(), 1);
        assert_eq!(b.units().len(), before);
        assert!(b.index_of(2).is_some());
        assert!(!b.transport_pending_passenger(2));
    }

    #[test]
    fn script_board_unaffected_by_moving_carrier() {
        let mut b = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
            ],
            open_map(12, 2),
        );
        b.set_campaign(true);
        let ti = b.index_of(3).unwrap();
        b.agents[ti].order = Order::Move { x: 8, y: 0 };
        b.agents[ti].move_cooldown = 2;
        // Script force-load may reserve while the host is mid-stride / pathing.
        assert!(b.scenario_board_one(SIDE_PLAYER, 1, 1, 3, 4, 1));
        assert!(b.scenario_pending(1));
        // Carrier cell change must not revoke script approach.
        b.units[ti].x = 9;
        b.tick_boarding();
        assert!(
            b.scenario_pending(1),
            "script pending survives carrier motion"
        );
        assert!(!b.is_carried(1));
    }

    #[test]
    fn controlled_passenger_rejected_and_pending_revoked() {
        use super::super::{Special, TARGETS_ALL, UnitSpec};
        // Valid mind-control primary: damage must be > 0 for weapon_can_hit (see control mind_controller).
        let mut b = Battle::new(
            8,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 4, 1),
            ],
            open_map(8, 3),
        );
        b.set_campaign(true);
        let verses = [1000; 11];
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(b.configure_special(
            1,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let ai = b.index_of(1).unwrap();
        let vi = b.index_of(2).unwrap();
        let hp_a = b.units[ai].hp;
        let hp_v = b.units[vi].hp;
        assert!(b.control_fire(ai, vi));
        assert!(b.is_controlled(2));
        assert_eq!(b.units[ai].hp, hp_a);
        assert_eq!(b.units[vi].hp, hp_v);
        // Controlled victim cannot take a new player seat.
        assert!(!b.board(&[(2, 1)], 3, 4, 1));
        assert_eq!(b.carried_count(), 0);

        // Distant approach then enemy control mid-queue → revoke (side + control gates).
        let mut q = Battle::new(
            12,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 10, 0),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(12, 2),
        );
        q.set_campaign(true);
        assert!(q.configure(
            4,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_ALL,
                range_256: 12 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses,
                secondary: None,
            },
        ));
        assert!(q.configure_special(
            4,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        assert!(q.board(&[(1, 1)], 3, 4, 1));
        assert!(q.transport_pending_passenger(1));
        let ci = q.index_of(4).unwrap();
        let ti = q.index_of(1).unwrap();
        let hp_c = q.units[ci].hp;
        let hp_t = q.units[ti].hp;
        assert!(q.control_fire(ci, ti));
        assert!(q.is_controlled(1));
        assert_eq!(q.units[ci].hp, hp_c);
        assert_eq!(q.units[ti].hp, hp_t);
        q.tick_boarding();
        assert!(!q.transport_pending_passenger(1));
        assert!(!q.is_carried(1));
        assert_eq!(q.transport_occupied_size(3), 0);
    }

    #[test]
    fn campaign_enter_adjacent_once_per_rider_ordered() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Enter {
                    target: 3,
                    actor: 1
                },
                CampaignEvent::Enter {
                    target: 3,
                    actor: 2
                },
            ]
        );
        // Unload must not raise Enter / OwnerChanged.
        b.clear_campaign_events();
        assert!(b.unload(3));
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn campaign_enter_on_queued_arrival_not_on_reject_or_cancel() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            10,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 7, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 9, 2),
            ],
            open_map(10, 3),
        );
        b.set_campaign(true);
        // Reject overload — no Enter.
        assert!(!b.board(&[(1, 1)], 3, 0, 1));
        assert!(b.campaign_events().is_empty());

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(!b.is_carried(1));
        assert!(
            b.campaign_events().is_empty(),
            "pending approach must not Enter yet"
        );
        b.cancel_boarding(&[1]);
        assert!(b.campaign_events().is_empty());

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        let mut boarded = false;
        for _ in 0..80 {
            step_approach(&mut b);
            if b.is_carried(1) {
                boarded = true;
                break;
            }
        }
        assert!(boarded);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Enter {
                target: 3,
                actor: 1
            }]
        );
    }

    #[test]
    fn campaign_enter_off_when_not_campaign() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn passenger_inherits_sourced_destroyed_when_carrier_dies() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        b.clear_campaign_events();
        // Combat-style sourced kill of the carrier; passenger must share the firer.
        b.record_campaign_event(CampaignEvent::Destroyed { id: 3, attacker: 9 });
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        b.cull_dead();
        b.cull_passengers();
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 3, attacker: 9 },
                CampaignEvent::Destroyed { id: 1, attacker: 9 },
            ]
        );
        assert!(b.index_of(1).is_none());
    }

    #[test]
    fn passenger_silent_when_carrier_script_deleted() {
        use super::super::CampaignEvent;
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open_map(5, 3),
        );
        b.set_campaign(true);
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        b.clear_campaign_events();
        b.script_delete(SIDE_PLAYER, &[3]);
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Deleted { id: 3 },
                CampaignEvent::Deleted { id: 1 },
            ],
            "silent carrier delete must silence cargo — not Destroyed"
        );
        assert!(b.index_of(1).is_none());
        assert!(b.index_of(3).is_none());
    }
}
