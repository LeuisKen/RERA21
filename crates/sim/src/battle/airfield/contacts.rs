//! A radio link is distinct from a preferred base or physical occupancy.
//! A factory establishes one on delivery, a pilot on reserving a return.
//! A parked map object has neither until it makes its first return trip.

use super::{AirDock, AirTraffic, Battle, Berth, Flight, Leg, Order, PadService};
use crate::battle::MOBILITY_LAND;
use crate::map::terrain::SpeedClass;

impl Flight {
    pub(super) fn contact_berth(&self) -> Option<Berth> {
        match self.leg {
            Leg::Returning | Leg::Landing { .. } | Leg::Parked => self.home,
            _ => None,
        }
    }
}

impl AirTraffic {
    fn dock_mut(&mut self, berth: Berth) -> Option<&mut AirDock> {
        self.airports
            .get_mut(&berth.pad)?
            .slots
            .iter_mut()
            .find(|dock| dock.berth == berth)
    }

    pub(super) fn disconnect(&mut self, id: u32, berth: Berth) {
        if let Some(dock) = self.dock_mut(berth)
            && dock.contact == Some(id)
        {
            dock.contact = None;
        }
    }

    pub(super) fn update_contact(&mut self, id: u32, old: Option<Berth>, flight: &Flight) {
        let next = flight.contact_berth();
        if old == next {
            return;
        }
        if let Some(berth) = old {
            self.disconnect(id, berth);
        }
        if let Some(berth) = next
            && flight.leg != Leg::Parked
            && let Some(dock) = self.dock_mut(berth)
        {
            dock.contact = Some(id);
        }
    }
}

impl Battle {
    /// A return reserves a dock before the aircraft reaches its cell.
    pub fn airfield_slot_reserved(&self, pad: u32, slot: u8) -> bool {
        self.airfield.airports.get(&pad).is_some_and(|airport| {
            airport
                .slots
                .iter()
                .any(|dock| dock.berth.slot == slot && dock.contact.is_some())
        })
    }

    /// Connect factory output only. Scenario placement never calls this.
    pub fn dock_new_aircraft(&mut self, id: u32, pad: u32) {
        let Some(i) = self.index_of(id) else { return };
        let unit = self.units[i];
        let Some(cell) = self.cell_index(unit.x, unit.y) else {
            return;
        };
        let traffic = &mut self.airfield;
        let Some(dock) = traffic.airports.get_mut(&pad).and_then(|airport| {
            airport
                .slots
                .iter_mut()
                .find(|dock| dock.berth.cell == cell && dock.contact.is_none())
        }) else {
            return;
        };
        dock.contact = Some(id);
        if let Some(craft) = traffic.aircraft.get_mut(&id) {
            craft.state.home = Some(dock.berth);
        } else {
            traffic.deliveries.insert(id, dock.berth);
        }
    }

    /// A sale breaks the link immediately. A short move clears the pad,
    /// then normal navigation handles diversion, holding or loss.
    pub fn evacuate_airfield(&mut self, pad: u32) {
        let Some(airport) = self.airfield.airports.get(&pad) else {
            return;
        };
        for slot in 0..airport.slots.len() {
            let Some(id) = self
                .airfield
                .airports
                .get_mut(&pad)
                .and_then(|airport| airport.slots[slot].contact.take())
            else {
                continue;
            };
            self.airfield.deliveries.remove(&id);
            let Some(i) = self.index_of(id).filter(|&i| self.units[i].hp > 0) else {
                continue;
            };
            if let Some(craft) = self.airfield.aircraft.get_mut(&id) {
                craft.state.home = None;
                craft.state.service = PadService::Idle;
            }
            let (x, y) = self.evacuation_waypoint(i, pad);
            self.agents[i].order = Order::Move { x, y };
        }
    }

    /// Close to a base the departure is a single vacant ground cell.
    /// A distant inbound flight first stages near an owned installation.
    /// The first configured dock has four times the attraction of other sites.
    fn evacuation_waypoint(&self, i: usize, pad: u32) -> (i32, i32) {
        let unit = self.units[i];
        let here = (unit.x, unit.y);
        let preferred = self
            .airfield
            .aircraft
            .get(&unit.id)
            .and_then(|craft| craft.allowed.as_ref()?.first().copied());
        let origin = self.object_center_256(i);
        let distance_to = |p: usize| {
            let center = self.object_center_256(p);
            let mut distance = (0..3)
                .map(|axis| i64::from(origin[axis] - center[axis]).pow(2))
                .sum::<i64>()
                .isqrt();
            if preferred.is_some() && preferred == self.agents[p].catalog_index {
                distance /= 4;
            }
            distance
        };
        // Most sales release parked aircraft. A local departure does
        // not need a search over the owner's other installations.
        if self
            .index_of(pad)
            .is_some_and(|p| distance_to(p) < i64::from(super::CELL))
        {
            return self.open_base_cell(here, self.tick);
        }
        let mut best = i64::MAX;
        let mut staging = None;
        for site in &self.structures {
            let Some(p) = self.index_of(site.id) else {
                continue;
            };
            if self.units[p].hp <= 0 || !self.same_owner(i, p) {
                continue;
            }
            let distance = distance_to(p);
            if distance >= best {
                continue;
            }
            if distance < i64::from(super::CELL) {
                return self.open_base_cell(here, self.tick);
            }
            if let Some(point) = self.staging_area(
                (self.units[p].x, self.units[p].y),
                MOBILITY_LAND,
                SpeedClass::Foot,
                self.tick,
            ) {
                best = distance;
                staging = Some(point);
            }
        }
        staging.unwrap_or_else(|| self.open_base_cell(here, self.tick))
    }

    pub(in crate::battle) fn destroy_dock_contacts(&mut self, building: usize) {
        let pad = self.units[building].id;
        // Detach before resolving damage. Secondary blasts can kill other
        // docked units, or even destroy another facility on this same step.
        let airport = self.airfield.airports.remove(&pad);
        if let Some(client) = self.service_contact_in_range(building, airport.is_some()) {
            self.damage_dock_client(client);
        }
        if let Some(airport) = airport {
            for id in airport.slots.into_iter().filter_map(|dock| dock.contact) {
                self.damage_dock_client(id);
            }
        }
    }
}
