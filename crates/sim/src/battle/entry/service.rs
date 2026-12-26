//! Vehicles drive onto a live service pad. They retain their id, selectable
//! body, ground occupancy and damage throughout the contact.
use super::{Battle, BuildingUse, KIND_BASE, KIND_TANK, Order, SIDE_PLAYER};
use crate::battle::{
    AirfieldSlot, FacilityCue, MOBILITY_AMPHIBIOUS, Unit, abilities::AbilityPulse,
};

impl Battle {
    pub fn configure_driveway(
        &mut self,
        id: u32,
        rows: Option<u16>,
        offset: Option<AirfieldSlot>,
        visit: u32,
    ) {
        if let Some(i) = self.index_of(id)
            && let Some(row) = self.abilities.rows.get_mut(i)
        {
            row.dock.impassable_rows = rows;
            row.dock.offset = offset;
            row.dock.first_visit = visit;
        }
    }

    /// Whether the arm is servicing a vehicle and age of the current phase.
    pub fn service_arm(&self, id: u32) -> Option<(bool, u32)> {
        let i = self.index_of(id)?;
        let (active, since) = self.abilities.rows.get(i)?.dock.arm?;
        Some((active, self.tick.saturating_sub(since)))
    }

    pub(super) fn release_entry(&mut self, index: usize) -> super::PendingEnter {
        let pending = self.entries.pending.remove(index);
        if matches!(pending.kind, BuildingUse::BioReactor | BuildingUse::Grinder)
            && let Some(ui) = self.index_of(pending.unit)
            && self.agents[ui].facility_ingress.take().is_some()
        {
            self.ground_path.discard_route(pending.unit);
            self.agents[ui].ingress_visit = 0;
            if let Some(ti) = self.index_of(pending.building)
                && self.on_shelter_footprint(ui, ti)
            {
                self.eject_ingress_to_door(ui, ti);
            }
        }
        if pending.landed.is_some() { self.clear_berth_track(pending.unit); }
        if pending.kind == BuildingUse::Service
            && pending.next_service.is_some()
            && let Some(i) = self.index_of(pending.building)
            && let Some(dock) = self.abilities.rows.get_mut(i).map(|r| &mut r.dock)
            && matches!(dock.arm, Some((true, _)))
        {
            dock.arm = Some((false, self.tick));
        }
        pending
    }

    /// Do not punch holes in placement or infantry occupancy. Only the
    /// vehicle evaluating this particular building may ignore its apron.
    pub(in crate::battle) fn vehicle_lane(&self, ti: usize, cell: usize, mover: u32) -> bool {
        let Some(target) = self.units.get(ti).filter(|u| u.kind == KIND_BASE) else {
            return false;
        };
        let Some(dock) = self.abilities.rows.get(ti).map(|r| &r.dock) else {
            return false;
        };
        let Some(west) = dock.impassable_rows else {
            return false;
        };
        if self.cell_xy(cell).0 - target.x < i32::from(west) {
            return false;
        }
        let empty_bunker = self.agents[ti].quarters.as_ref()
            .is_some_and(|q| q.bunker && q.berth_partner.is_none());
        (dock.enabled || empty_bunker)
            && self
                .index_of(mover)
                .is_some_and(|i| self.units[i].kind == KIND_TANK)
    }

    pub(super) fn service_owner(&self, ti: usize, side: u8) -> bool {
        let owner = self.units[ti].side;
        owner == side || self.allied(owner, side)
    }

    pub(super) fn service_vehicle(&self, ui: usize, ti: usize) -> bool {
        self.units[ui].kind == KIND_TANK
            && (self.agents[ui].mobility == MOBILITY_AMPHIBIOUS
                || self.agents[ui].naval.naval == self.agents[ti].naval.naval)
    }

    fn service_pad(&self, ti: usize) -> (i32, i32) {
        let base = self.units[ti];
        let (w, h) = self.footprint(base.id).map_or((1, 1), |f| (f.w, f.h));
        let offset = self.abilities.rows[ti].dock.offset;
        let dx = offset.map_or(0, |p| i32::from(p.x));
        let dy = offset.map_or(0, |p| i32::from(p.y));
        (
            base.x + (w * 128 + dx).div_euclid(256),
            base.y + (h * 128 + dy).div_euclid(256),
        )
    }

    pub(super) fn service_goal(&self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        let (x, y) = self.service_pad(ti);
        let cell = self.cell_index(x, y)?;
        if !self.terrain_passable(x, y, self.agents[ui].mobility) {
            return None;
        }
        if self.cell_on_shelter(ti, x, y) && !self.vehicle_lane(ti, cell, self.units[ui].id) {
            return None;
        }
        Some((x, y))
    }

    pub(super) fn dispatch_service(&mut self, ui: usize, ti: usize, index: usize) {
        let base = self.units[ti];
        let waiting = self.entries.pending[..index]
            .iter()
            .any(|p| p.kind == BuildingUse::Service && p.building == base.id);
        let (x, y) = self.service_pad(ti);
        let at_pad = (self.units[ui].x, self.units[ui].y) == (x, y);
        if at_pad || (waiting && self.adjacent_to_capture_target(ui, ti)) {
            self.agents[ui].order = Order::Idle;
            return;
        }
        let goal = if waiting {
            self.ensure_occupancy();
            self.ingress_approach_cell(ui, ti)
        } else {
            Some((x, y))
        };
        if let Some((x, y)) = goal {
            self.agents[ui].order = Order::Move { x, y };
        }
    }

    fn push_service_cue(&mut self, pad: Unit, finished: bool) {
        self.facility_cues.push(FacilityCue::Serviced {
            tick: self.tick,
            building: pad.id,
            side: pad.side,
            x: pad.x,
            y: pad.y,
            finished,
        });
    }

    /// Return true only when the service contact is released. The final
    /// paid step is followed by one more status check before departure.
    pub(super) fn tick_service(&mut self, ui: usize, ti: usize, index: usize) -> bool {
        let unit = self.units[ui];
        let pad = self.units[ti];
        if (unit.x, unit.y) != self.service_pad(ti) {
            if self.agents[ui].order == Order::Idle && self.agents[ui].move_cooldown == 0 {
                self.dispatch_service(ui, ti, index);
            }
            return false;
        }
        if self.agents[ui].move_cooldown != 0
            || self.entries.pending[index]
                .next_service
                .is_some_and(|due| self.tick < due)
        {
            return false;
        }
        let max = self.unit_max_hp(ui);
        if unit.hp >= max {
            self.ensure_occupancy();
            let (w, h) = self.footprint(pad.id).map_or((1, 1), |f| (f.w, f.h));
            let mode = self.agents[ui].mobility;
            let front = (pad.x, pad.y + h);
            let exit = self
                .passable_for(front.0, front.1, unit.id)
                .then_some(front)
                .or_else(|| self.first_entry_perimeter_free(pad.x, pad.y, w, h, mode));
            let Some((x, y)) = exit else {
                return false;
            };
            self.agents[ui].order = Order::Move { x, y };
            self.abilities.pulses.push(AbilityPulse::RepairFinished {
                unit: unit.id,
                pad: pad.id,
            });
            return true;
        }
        let dock = self.abilities.rows[ti].dock;
        let heal = i32::from(dock.step.max(1));
        let purchase = self.abilities.rows[ui].veteran.cost;
        let share = purchase / (max / heal).max(1) as u32;
        let cost = (u64::from(share) * u64::from(dock.percent_1000) / 1000).max(1) as u32;
        let paid = unit.side != SIDE_PLAYER || self.spend(cost);
        let active = matches!(dock.arm, Some((true, _)));
        let mut interval = u32::from(dock.period) + 1;
        if paid {
            if !active {
                // The first step starts the independent repair mission. Its
                // progress counter only begins on the next mission visit.
                self.abilities.rows[ti].dock.arm = Some((true, self.tick));
                interval = interval.saturating_add(dock.first_visit.saturating_sub(1));
                self.push_service_cue(pad, false);
            }
            self.heal_hitpoints(unit.id, heal);
            if self.units[ui].hp >= max {
                self.push_service_cue(pad, true);
            }
        } else {
            if active {
                self.abilities.rows[ti].dock.arm = Some((false, self.tick));
            }
            interval = dock.first_visit.max(1);
        }
        self.entries.pending[index].next_service = Some(self.tick.saturating_add(interval));
        false
    }
}
