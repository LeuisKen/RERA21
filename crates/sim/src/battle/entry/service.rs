//! Vehicles drive onto a live service pad. They retain their id, selectable
//! body, ground occupancy and damage throughout the contact.
use super::{Battle, BuildingUse, KIND_BASE, KIND_TANK, Order, SIDE_PLAYER};
use crate::battle::{
    AirfieldSlot, FacilityCue, MOBILITY_AMPHIBIOUS, SyncStamp, Unit, abilities::AbilityPulse,
    barracks::exit_ring,
};

#[derive(Clone, Copy)]
pub(super) enum Visit {
    Handoff { previous: u32, due: u32 },
    RepairAt { site: (i32, i32), due: u32 },
    Depart(Option<(i32, i32)>),
}

impl Battle {
    pub(in crate::battle) fn stamp_service_visits(&self, state: &mut SyncStamp) {
        for pending in &self.entries.pending {
            if pending.kind != BuildingUse::Service {
                continue;
            }
            state.word(pending.unit);
            state.word(pending.building);
            match pending.next_service {
                None => state.word(0),
                Some(Visit::RepairAt { site, due }) => {
                    state.word(1);
                    state.point(site);
                    state.word(due);
                }
                Some(Visit::Handoff { previous, due }) => {
                    state.word(4);
                    state.word(previous);
                    state.word(due);
                }
                Some(Visit::Depart(None)) => state.word(2),
                Some(Visit::Depart(Some(exit))) => {
                    state.word(3);
                    state.point(exit);
                }
            }
        }
    }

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
        if matches!(pending.next_service, Some(Visit::Depart(_))) {
            self.entries.service_departures -= 1;
        }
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
        if pending.landed.is_some() {
            self.clear_berth_track(pending.unit);
        }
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
        let empty_bunker = self.agents[ti]
            .quarters
            .as_ref()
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
            // A busy depot redirects the move around the requested dock.
            // Simultaneous requests see the same candidates. The ordinary
            // drive resolves their contention on arrival.
            self.nearby_ground_at(ui, Some((x, y)), self.tick, |gx, gy| {
                (!self.cell_on_shelter(ti, gx, gy)).then_some(false)
            })
        } else {
            Some((x, y))
        };
        if let Some((x, y)) = goal {
            self.agents[ui].order = Order::Move { x, y };
        }
    }

    /// Ground and air contacts buy the same full step, even when the
    /// remaining damage is smaller than that step.
    fn pay_for_service(&mut self, ui: usize, ti: usize) -> Option<i32> {
        let dock = self.abilities.rows[ti].dock;
        let heal = i32::from(dock.step.max(1));
        let purchase = self.abilities.rows[ui].veteran.cost;
        let share = purchase / (self.unit_max_hp(ui) / heal).max(1) as u32;
        let cost = (u64::from(share) * u64::from(dock.percent_1000) / 1000).max(1) as u32;
        (self.units[ui].side != SIDE_PLAYER || self.spend(cost)).then_some(heal)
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

    fn service_perimeter(&self, unit: u32, pad: Unit) -> impl Iterator<Item = (i32, i32)> + '_ {
        let (w, h) = self.footprint(pad.id).map_or((1, 1), |f| (f.w, f.h));
        exit_ring(w, h)
            .map(move |(dx, dy)| (pad.x + dx, pad.y + dy))
            .filter(move |&(x, y)| self.cell_playable(x, y) && self.passable_for(x, y, unit))
    }

    pub(in crate::battle) fn service_exit(&self, unit: u32, pad: Unit) -> Option<(i32, i32)> {
        self.service_perimeter(unit, pad).next()
    }

    /// The depot queues the exit on its last paid visit. A sealed perimeter
    /// keeps the berth occupied without restarting the arm or the billing clock.
    fn finish_service(&mut self, ti: usize, index: usize) {
        self.ensure_occupancy();
        let pad = self.units[ti];
        let unit = self.entries.pending[index].unit;
        let exit = self.service_exit(unit, pad);
        self.entries.pending[index].next_service = Some(Visit::Depart(exit));
        self.entries.service_departures += 1;
        let dock = &mut self.abilities.rows[ti].dock;
        if matches!(dock.arm, Some((true, _))) {
            dock.arm = Some((false, self.tick));
        }
    }

    /// Activate a queued departure before the vehicle's next movement visit.
    /// The drive owns the pivot, retained travel credit and cell reservations.
    pub(in crate::battle) fn release_serviced_vehicles(&mut self) {
        let mut i = 0;
        while self.entries.service_departures != 0 && i < self.entries.pending.len() {
            let pending = self.entries.pending[i];
            if let Some(Visit::Depart(exit)) = pending.next_service
                && let Some(ui) = self.index_of(pending.unit)
                && let Some(ti) = self.index_of(pending.building)
                && self.valid_entry_contact(pending, ui, ti)
                && !self.missed_contact_visit(pending.unit)
                && let Some((x, y)) = exit
                    .filter(|&(x, y)| self.passable_for(x, y, pending.unit))
                    .or_else(|| self.service_exit(pending.unit, self.units[ti]))
            {
                self.release_entry(i);
                self.agents[ui].order = Order::Move { x, y };
                self.abilities.pulses.push(AbilityPulse::RepairFinished {
                    unit: pending.unit,
                    pad: pending.building,
                });
                // A waiting client takes over the existing repair mission.
                // Its next visit runs independently of the incoming drive.
                if let Some(next) = self.entries.pending[i..]
                    .iter_mut()
                    .find(|p| p.kind == BuildingUse::Service && p.building == pending.building)
                {
                    let due = self
                        .tick
                        .saturating_add(self.abilities.rows[ti].dock.first_visit);
                    next.next_service = Some(Visit::Handoff {
                        previous: pending.unit,
                        due,
                    });
                }
            } else {
                i += 1;
            }
        }
    }

    /// When two clients meet head-on at the entrance, the one already in
    /// contact yields to the outgoing drive. Keep its reservation at the
    /// nearest free edge, clear of both cells of the outbound bend.
    fn yield_service_lane(&self, ui: usize, ti: usize, previous: u32) -> Option<(i32, i32)> {
        let other = self.index_of(previous)?;
        let Order::Move { x, y } = self.agents[other].order else {
            return None;
        };
        let leaving = self.units[other];
        let unit = self.units[ui];
        let pad = self.units[ti];
        let (gx, gy) = self.service_pad(ti);
        let ahead = (
            unit.x + (gx - unit.x).signum(),
            unit.y + (gy - unit.y).signum(),
        );
        if ahead != (leaving.x, leaving.y)
            || ahead == (gx, gy)
            || !self.adjacent_to_capture_target(ui, ti)
            || self.agents[ui].move_cooldown != 0
            || self.agents[ui].order != (Order::Move { x: gx, y: gy })
        {
            return None;
        }
        self.service_perimeter(unit.id, pad)
            .filter(|&cell| cell != (x, y) && cell != (unit.x, unit.y))
            .min_by_key(|&(a, b)| (a - unit.x).pow(2) + (b - unit.y).pow(2))
    }

    pub(super) fn tick_service(&mut self, ui: usize, ti: usize, index: usize) {
        let visit = self.entries.pending[index].next_service;
        let (site, due) = match visit {
            Some(Visit::Depart(_)) => return,
            Some(Visit::RepairAt { site, due }) => (site, due),
            Some(Visit::Handoff { previous, due }) => {
                if let Some(site @ (x, y)) = self.yield_service_lane(ui, ti, previous) {
                    self.agents[ui].order = Order::Move { x, y };
                    self.entries.pending[index].next_service = Some(Visit::RepairAt { site, due });
                    return;
                }
                (self.service_pad(ti), due)
            }
            None => (self.service_pad(ti), 0),
        };
        let unit = self.units[ui];
        let pad = self.units[ti];
        if visit.is_none()
            && let Order::Move { x, y } = self.agents[ui].order
            && (x, y) != site
            && self.drive_can_settle(ui, x, y)
            && let Some(c) = self.cell_index(x, y)
            && let Some(mark) = self.layer_mark(c, self.agents[ui].mobility).checked_sub(1)
            && self.units.get(mark as usize).is_some_and(|u| u.id != unit.id)
            && self.agents[mark as usize].order == Order::Idle
            // Only close the queue along an open entrance. Behind an
            // impassable row, leave the approach around the corner clear.
            && self.cell_on_shelter(ti, x + (site.0 - x).signum(), y + (site.1 - y).signum())
            && let Some(front) = self.cell_index(x + (site.0 - x).signum(), y + (site.1 - y).signum())
            && self.vehicle_lane(ti, front, unit.id)
        {
            // The requested waiting square was taken during the approach.
            // Stay outside the workshop when closing up behind that client.
            let other = self.service_perimeter(unit.id, pad).min_by_key(|&(a, b)| {
                (
                    x.abs_diff(a) + y.abs_diff(b),
                    unit.x.abs_diff(a) + unit.y.abs_diff(b),
                )
            });
            if let Some((x, y)) = other {
                self.agents[ui].order = if (x, y) == (unit.x, unit.y) {
                    Order::Idle
                } else {
                    Order::Move { x, y }
                };
            }
        }
        if (unit.x, unit.y) != site {
            if self.agents[ui].order == Order::Idle && self.agents[ui].move_cooldown == 0 {
                // If a drive settled short of its yield point, the next
                // approach targets the normal pad again. Keep the visit due.
                if matches!(visit, Some(Visit::RepairAt { .. })) {
                    self.entries.pending[index].next_service = Some(Visit::RepairAt {
                        site: self.service_pad(ti),
                        due,
                    });
                }
                self.dispatch_service(ui, ti, index);
            }
            return;
        }
        if self.agents[ui].move_cooldown != 0 || self.tick < due {
            return;
        }
        let max = self.unit_max_hp(ui);
        if unit.hp >= max {
            self.finish_service(ti, index);
            return;
        }
        let active = matches!(self.abilities.rows[ti].dock.arm, Some((true, _)));
        let (paid, due) = self.service_step(ui, ti, active);
        if paid != active {
            self.abilities.rows[ti].dock.arm = Some((paid, self.tick));
        }
        if self.units[ui].hp >= max {
            self.finish_service(ti, index);
        } else {
            self.entries.pending[index].next_service = Some(Visit::RepairAt { site, due });
        }
    }

    /// One visit to a damaged client. The contact owns the animation and
    /// departure, while billing, announcements and the repair clock are shared.
    pub(in crate::battle) fn service_step(
        &mut self,
        ui: usize,
        ti: usize,
        active: bool,
    ) -> (bool, u32) {
        let dock = self.abilities.rows[ti].dock;
        let Some(heal) = self.pay_for_service(ui, ti) else {
            return (false, self.tick.saturating_add(dock.first_visit.max(1)));
        };
        let mut interval = u32::from(dock.period) + 1;
        if !active {
            // The first step starts the independent repair mission. Its
            // progress counter only begins on the next mission visit.
            interval = interval.saturating_add(dock.first_visit.saturating_sub(1));
            self.push_service_cue(self.units[ti], false);
        }
        self.heal_hitpoints(self.units[ui].id, heal);
        if self.units[ui].hp >= self.unit_max_hp(ui) {
            self.push_service_cue(self.units[ti], true);
        }
        (true, self.tick.saturating_add(interval))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{LocomotorKind, SIDE_ENEMY, UnitSpec};
    use alloc::{vec, vec::Vec};

    fn depot(starts: &[(i32, i32)]) -> Battle {
        let mut units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_BASE,
            hp: 1200,
            x: 5,
            y: 6,
        }];
        for &(x, y) in starts {
            units.push(Unit {
                id: units.len() as u32 + 1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                hp: 283,
                x,
                y,
            });
        }
        units.push(Unit {
            id: 99,
            side: SIDE_ENEMY,
            kind: KIND_BASE,
            hp: 1200,
            x: 15,
            y: 15,
        });
        let mut b = Battle::new(16, 16, units, vec![false; 16 * 16]);
        b.set_economy(100);
        assert!(b.reserve_structure(1, 3, 3));
        b.abilities.rows[0].dock.bind(true, false, 14, 8, 150, true);
        b.configure_driveway(1, Some(1), None, 71);
        for i in 1..=starts.len() {
            let id = b.units[i].id;
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 300,
                    speed: 7,
                    targets: 0,
                    damage: 0,
                    range_256: 0,
                    rof: 1,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_motion(id, 65));
            assert!(b.configure_locomotor(id, LocomotorKind::Drive));
            assert!(b.configure_drive_accel(id, false, 30));
            assert!(b.configure_body_turn(id, 5 * 45));
            assert!(b.seed_body_yaw(id, 192));
            b.abilities.rows[i].veteran.cost = 700;
        }
        b
    }

    fn wait_for_health(b: &mut Battle, hp: i32) {
        for _ in 0..300 {
            b.tick();
            if b.units[1].hp == hp {
                return;
            }
        }
        panic!("did not reach {hp} HP");
    }

    #[test]
    fn service_dispatches_on_the_next_drive_visit_and_preserves_the_approach_heading() {
        // Input distance affects the credit left by the last track sample.
        // A pivot spends the ordinary hull turn time and clears that credit.
        for (start, heading, first_motion, crossing) in [
            ((6, 3), 5760, 1, 5),
            ((6, 2), 5760, 1, 4),
            ((10, 7), 2880, 13, 17),
            ((6, 12), 0, 26, 30),
        ] {
            let mut b = depot(&[start]);
            assert!(b.enter(&[2], 1, BuildingUse::Service));
            wait_for_health(&mut b, 291);
            let first = b.tick_count();
            assert_eq!(b.credits(), 98);
            assert!(matches!(
                b.facility_cues(),
                [FacilityCue::Serviced {
                    finished: false,
                    ..
                }]
            ));
            wait_for_health(&mut b, 299);
            assert_eq!((b.tick_count() - first, b.credits()), (85, 96));
            wait_for_health(&mut b, 300);
            assert_eq!((b.tick_count() - first, b.credits()), (100, 94));
            assert_eq!(b.body_yaw32(2), Some(heading));
            assert_eq!(b.service_arm(1), Some((false, 0)));
            assert_eq!(b.agents[1].order, Order::Idle);
            assert!(matches!(
                b.facility_cues(),
                [FacilityCue::Serviced { finished: true, .. }]
            ));
            for step in 1..=crossing {
                b.tick();
                assert_eq!(b.entry_destination(2), None);
                assert_eq!(b.agents[1].order, Order::Move { x: 5, y: 9 });
                let y = b.surface_position(2).unwrap().0[1] - 7 * 256;
                assert_eq!(y > 0, step >= first_motion, "{start:?} at step {step}");
                assert_eq!(y >= 128, step == crossing, "{start:?} at step {step}");
                assert!(b.facility_cues().is_empty());
                assert_eq!((b.units[1].hp, b.credits()), (300, 94));
            }
        }
    }

    #[test]
    fn service_queue_releases_one_vehicle_per_repair_and_uses_free_exits() {
        let mut b = depot(&[(6, 3), (8, 6), (8, 8)]);
        assert!(b.enter(&[2, 3, 4], 1, BuildingUse::Service));
        let mut releases = Vec::new();
        let mut announcements = Vec::new();
        for _ in 0..750 {
            b.tick();
            for cue in b.facility_cues() {
                if let FacilityCue::Serviced { finished, .. } = cue {
                    announcements.push(*finished);
                }
            }
            for pulse in b.ability_pulses() {
                if let AbilityPulse::RepairFinished { unit, pad: 1 } = pulse {
                    releases.push(*unit);
                }
            }
            b.clear_ability_pulses();
        }
        assert_eq!(releases, [2, 3, 4]);
        assert_eq!(b.entries.service_departures, 0);
        assert_eq!(announcements, [false, true, false, true, false, true]);
        assert_eq!(b.credits(), 82);
        for ui in 1..=3 {
            let u = b.units[ui];
            assert_eq!((u.hp, u.x, u.y), (300, 4 + ui as i32, 9));
            assert_eq!(b.entry_destination(u.id), None);
        }
    }

    #[test]
    fn service_queue_uses_the_approach_and_yields_to_the_outgoing_vehicle() {
        // The same three vehicles approach from the east. The command
        // frame changes the waiting square, and with it the incoming turn.
        for (frame, waiting, headings, crossings) in [
            (28, (4, 7), [2880, 5760, 5760], [17, 5, 14]),
            (29, (8, 7), [2880, 2880, 2880], [17, 17, 27]),
            (85, (6, 9), [2880, 1440, 0], [17, 32, 27]),
        ] {
            let mut b = depot(&[(10, 6), (11, 6), (12, 6)]);
            b.set_drive_stop_radius(576);
            for _ in 0..frame {
                b.tick();
            }
            assert!(b.enter(&[2, 3, 4], 1, BuildingUse::Service));
            let (x, y) = waiting;
            for agent in &b.agents[2..=3] {
                assert_eq!(agent.order, Order::Move { x, y });
            }
            for (n, (heading, cross)) in headings.into_iter().zip(crossings).enumerate() {
                let ui = n + 1;
                let id = b.units[ui].id;
                for _ in 0..300 {
                    b.tick();
                    if b.units[ui].hp == 300 {
                        break;
                    }
                }
                let u = b.units[ui];
                assert_eq!(u.hp, 300);
                assert_eq!(
                    b.body_yaw32(id),
                    Some(heading),
                    "frame {frame}, vehicle {id}"
                );
                // Compare the physical centre. The drive reserves its
                // destination cell several ticks before entering it.
                for step in 1..=cross {
                    b.tick();
                    if step == 1 {
                        assert_eq!(
                            b.agents[ui].order,
                            Order::Move {
                                x: 5 + n as i32,
                                y: 9
                            }
                        );
                    }
                    let pos = b.surface_position(id).unwrap().0;
                    if heading == 5760 && cross == 5 && step == 1 {
                        assert_eq!(pos[1] - u.y * 256, 40);
                    }
                    let cell = (
                        (pos[0] + 128).div_euclid(256),
                        (pos[1] + 128).div_euclid(256),
                    );
                    assert_eq!(
                        cell != (u.x, u.y),
                        step == cross,
                        "frame {frame}, vehicle {id}, step {step}"
                    );
                }
            }
        }
    }

    #[test]
    fn service_sealed_exit_waits_without_rebilling_or_repeating_cues() {
        let mut b = depot(&[(6, 3)]);
        assert!(b.enter(&[2], 1, BuildingUse::Service));
        wait_for_health(&mut b, 299);
        for (dx, dy) in exit_ring(3, 3) {
            let c = b.cell_index(5 + dx, 6 + dy).unwrap();
            b.blocked[c] = true;
        }
        wait_for_health(&mut b, 300);
        for _ in 0..40 {
            b.tick();
            assert!(b.facility_cues().is_empty());
            assert_eq!(b.entry_destination(2), Some(1));
            assert_eq!(b.agents[1].order, Order::Idle);
            assert_eq!(b.credits(), 94);
        }
        let c = b.cell_index(6, 9).unwrap();
        b.blocked[c] = false;
        b.tick();
        assert_eq!(b.entry_destination(2), None);
        assert_eq!(b.agents[1].order, Order::Move { x: 6, y: 9 });
        assert_eq!(b.credits(), 94);
        assert!(b.facility_cues().is_empty());
    }

    #[test]
    fn service_unpaid_last_step_keeps_the_vehicle_until_payment() {
        let mut b = depot(&[(6, 3)]);
        b.set_economy(4);
        assert!(b.enter(&[2], 1, BuildingUse::Service));
        wait_for_health(&mut b, 299);
        for _ in 0..20 {
            b.tick();
            assert_eq!((b.credits(), b.units[1].hp), (0, 299));
            assert_eq!(b.entry_destination(2), Some(1));
            assert!(b.facility_cues().is_empty());
        }
        b.grant(2);
        wait_for_health(&mut b, 300);
        assert_eq!(b.credits(), 0);
        assert!(matches!(
            b.facility_cues(),
            [
                FacilityCue::Serviced {
                    finished: false,
                    ..
                },
                FacilityCue::Serviced { finished: true, .. },
            ]
        ));
        b.tick();
        assert_eq!(b.entry_destination(2), None);
    }

    #[test]
    fn service_player_redirect_after_the_last_payment_supersedes_departure() {
        let mut b = depot(&[(6, 3)]);
        assert!(b.enter(&[2], 1, BuildingUse::Service));
        wait_for_health(&mut b, 300);
        assert_eq!(b.entries.service_departures, 1);
        b.move_to(&[2], 12, 7);
        assert_eq!(b.entries.service_departures, 0);
        b.tick();
        assert_eq!(b.entry_destination(2), None);
        assert_eq!(b.agents[1].order, Order::Move { x: 12, y: 7 });
    }

    #[test]
    fn service_sync_tracks_the_visit_and_exit_without_changing_the_save_stamp() {
        let mut b = depot(&[(6, 3)]);
        assert!(b.enter(&[2], 1, BuildingUse::Service));
        wait_for_health(&mut b, 300);
        let saved = b.save_stamp();
        let ready = b.sync_stamp();
        let exit = b.entries.pending[0].next_service;
        for visit in [
            Some(Visit::Depart(Some((6, 9)))),
            Some(Visit::Depart(None)),
            Some(Visit::RepairAt {
                site: (6, 7),
                due: b.tick_count(),
            }),
            None,
        ] {
            b.entries.pending[0].next_service = visit;
            assert_ne!(b.sync_stamp(), ready);
            assert_eq!(b.save_stamp(), saved);
        }
        b.entries.pending[0].next_service = exit;
        assert_eq!(b.sync_stamp(), ready);
    }
}
