//! Workers that live in a depot. The door lies inside the foundation. It stays
//! closed to every other unit, while the crew walks in and out through it.

use super::{Admission, Battle, KIND_BASE, KIND_INFANTRY, Order, SIDE_NEUTRAL, Unit};
use crate::battle::{
    CombatVisualKind,
    infantry_scatter::{scatter_delta, scatter_octant},
    turret::yaw32_from_delta,
};
use crate::map::INFANTRY_SUB_CELLS;

impl Battle {
    pub fn watch_worker_depot(&mut self, id: u32) {
        self.transport
            .depots
            .entry(id)
            .or_insert((SIDE_NEUTRAL, None));
    }

    pub(in crate::battle) fn note_depot_loss(&mut self, id: u32, attacker: u32) {
        if self.transport.depots.is_empty() || attacker == 0 {
            return;
        }
        if !matches!(self.transport.depots.get(&id), Some((SIDE_NEUTRAL, _))) {
            return;
        }
        let owner = if let Some(i) = self.index_of(attacker) {
            (self.units[i].side, self.controlling_house(i))
        } else if let Some((idx, _, side)) = self.transport.open_rider(attacker) {
            (
                side,
                self.owner_slot(side, self.transport.cargo[idx].agent.house),
            )
        } else {
            return;
        };
        self.transport.depots.insert(id, owner);
    }

    /// Release the workers in the field once their depot is gone. They join the
    /// house of the unit that destroyed it. A sale and a loss without such a
    /// unit release them to the neutral side. The first worker is the source of
    /// the one sound of the crew.
    pub fn free_crew(&mut self, depot: u32, crew: impl IntoIterator<Item = u32>) {
        let (side, house) = self
            .transport
            .depots
            .remove(&depot)
            .unwrap_or((SIDE_NEUTRAL, None));
        let mut announced = false;
        for id in crew {
            let Some(i) = self.free_worker(id, side, house) else {
                continue;
            };
            if !core::mem::replace(&mut announced, true) {
                self.emit_visual(i, CombatVisualKind::WorkersFreed);
            }
        }
    }

    /// A liberated worker leaves its former harvest mission even when the
    /// attacker was its owner. It cheers at once, also in the middle of a stride.
    fn free_worker(&mut self, id: u32, side: u8, house: Option<u32>) -> Option<usize> {
        let i = self.index_of(id)?;
        if self.units[i].hp <= 0 || self.units[i].kind != KIND_INFANTRY || !self.agents[i].worker {
            return None;
        }
        self.clear_scenario_orders(i);
        self.set_worker(id, false);
        self.agents[i].depot = None;
        let previous = (self.units[i].side, self.controlling_house(i));
        self.assign_side(i, side);
        self.agents[i].house = house.map(|slot| (slot, side));
        if previous != (side, self.controlling_house(i)) {
            self.record_campaign_event(crate::battle::CampaignEvent::OwnerChanged { id });
        }
        self.agents[i].cheered = Some(self.tick);
        Some(i)
    }

    /// The cell where the crew of a depot is admitted and released. A vehicle
    /// takes its crew aboard in its own cell.
    pub fn depot_door(&self, depot: u32) -> Option<(i32, i32)> {
        let u = self.units[self.index_of(depot)?];
        if u.kind != KIND_BASE {
            return Some((u.x, u.y));
        }
        let (w, h) = self.structure_size(depot).unwrap_or((1, 1));
        Some((u.x + w - 1, u.y + h / 2))
    }

    /// The watched depot that stands on a cell, also below its own crew.
    pub(in crate::battle) fn depot_on(&self, cell: usize) -> Option<u32> {
        if self.transport.depots.is_empty() {
            return None;
        }
        [
            self.occ.get(cell).copied(),
            self.occ_covered.get(&cell).copied(),
        ]
        .into_iter()
        .flatten()
        .filter_map(|mark| self.units.get((mark as usize).checked_sub(1)?))
        .find(|u| u.hp > 0 && self.transport.depots.contains_key(&u.id))
        .map(|u| u.id)
    }

    /// Whether the depot itself is the topmost object on this cell.
    pub(super) fn bare_depot(&self, cell: usize) -> bool {
        self.occ[cell]
            .checked_sub(1)
            .and_then(|i| self.units.get(i as usize))
            .is_some_and(|u| self.transport.depots.contains_key(&u.id))
    }

    /// The crew passes the door and the cell north of it. The rest of the
    /// foundation is solid.
    pub(in crate::battle) fn crew_may_cross(&self, depot: u32, cell: usize, worker: u32) -> bool {
        self.index_of(worker)
            .is_some_and(|i| self.agents[i].depot == Some(depot))
            && self.depot_door(depot).is_some_and(|(x, y)| {
                let at = self.cell_xy(cell);
                at == (x, y) || at == (x, y - 1)
            })
    }

    /// Whether a worker could step on this cell now.
    pub fn worker_may_stand(&mut self, worker: u32, x: i32, y: i32) -> bool {
        self.ensure_occupancy();
        self.cell_playable(x, y) && self.passable_for(x, y, worker)
    }

    /// Move a returning worker out of spatial queries and mobile orders
    /// without losing its persistent ability data or allocating another ID.
    /// A depot under a new owner still admits its old crew.
    pub fn store_worker(&mut self, carrier: u32, worker: u32) -> bool {
        let (Some(ci), Some(ui)) = (self.index_of(carrier), self.index_of(worker)) else {
            return false;
        };
        let master = self.units[ci];
        let unit = self.units[ui];
        if !self.agents[ui].worker
            || unit.kind != KIND_INFANTRY
            || unit.hp <= 0
            || master.hp <= 0
            || master.id == unit.id
            || self.depot_door(carrier) != Some((unit.x, unit.y))
        {
            return false;
        }
        self.admit_cargo(ui, 0, carrier, Admission::Depot);
        true
    }

    /// Workers rest inside until their depot sends them out again. They leave
    /// healed and step off the door. A full door keeps them in.
    pub fn release_worker(&mut self, carrier: u32, worker: u32) -> bool {
        let Some(ci) = self.transport.cargo.slot(worker) else {
            return false;
        };
        let entry = &self.transport.cargo[ci];
        if entry.admission != Admission::Depot || entry.carrier_id != carrier {
            return false;
        };
        let Some((x, y)) = self.open_depot_door(carrier) else {
            return false;
        };
        let mut entry = self.transport.cargo.remove(ci);
        entry.unit.hp = entry
            .agent
            .spec
            .map_or(entry.unit.hp, |spec| spec.max_hp.max(entry.unit.hp));
        self.restore_passenger(entry.unit, entry.agent, entry.ability, x, y);
        self.leave_depot_door(carrier, worker);
        true
    }

    /// A new worker starts its service at the door.
    pub fn spawn_worker(&mut self, carrier: u32, unit: Unit, mode: u8) -> bool {
        let Some((x, y)) = self.open_depot_door(carrier) else {
            return false;
        };
        if !self.spawn_in_depot(Unit { x, y, ..unit }, mode, carrier) {
            return false;
        }
        self.infantry_claim_at(unit.id, x, y, None);
        self.set_worker(unit.id, true);
        self.leave_depot_door(carrier, unit.id);
        true
    }

    /// The door is open while the depot stands on it, alone or below its crew,
    /// and one of the infantry spots is free.
    fn open_depot_door(&mut self, depot: u32) -> Option<(i32, i32)> {
        self.ensure_occupancy();
        self.ensure_occ_subs();
        let (x, y) = self.depot_door(depot)?;
        let cell = self.cell_index(x, y)?;
        let slots = self.occ_subs.sub_slots(x, y)?;
        (self.depot_on(cell) == Some(depot)
            && INFANTRY_SUB_CELLS.into_iter().any(|sub| slots.is_free(sub)))
        .then_some((x, y))
    }

    /// Clear the door for the next worker. The direction leads away from the
    /// centre of the depot and varies by up to a quarter turn.
    fn leave_depot_door(&mut self, depot: u32, worker: u32) {
        let (Some(di), Some(ui)) = (self.index_of(depot), self.index_of(worker)) else {
            return;
        };
        self.agents[ui].depot = Some(depot);
        let ([cx, cy, _], u) = (self.object_center_256(di), self.units[ui]);
        let (ox, oy) = self.walk_spot_offset(ui);
        let yaw = yaw32_from_delta(u.x * 256 + ox - cx, u.y * 256 + oy - cy);
        let start = self.scatter_jitter(scatter_octant(yaw));
        let step = (0..8)
            .map(|turn| scatter_delta(start, turn))
            .map(|(dx, dy)| (u.x + dx, u.y + dy))
            .find(|&(x, y)| self.worker_may_stand(worker, x, y));
        if let Some((x, y)) = step {
            self.agents[ui].order = Order::Move { x, y };
        }
    }
}

#[cfg(test)]
mod tests;
