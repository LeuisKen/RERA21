//! Shared building enter / exit for players and campaign squads.
//! Covers tank bunker, grinder / recycle, bio reactor, hospital, and battle-bunker
//! garrison hand-off. Progress, admission, ownership, and destruction clearing.
//!

mod absorber;
mod bunker;
pub use bunker::BerthPose;
mod service;

use alloc::vec::Vec;

use super::{
    Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_ALLY,
    SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, TICKS_PER_SECOND, maneuvers::Maneuver,
};

/// Hospital limbo heal length: 5 game-seconds at [`TICKS_PER_SECOND`].
const HOSPITAL_HEAL_TICKS: u32 = 5 * TICKS_PER_SECOND;

/// Building enter kind shared by player orders and script facility actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum BuildingUse {
    /// Infantry garrison / occupy (neutral or own shelter).
    Garrison = 0,
    /// Own-side tank bunker (`Bunker=yes`).
    TankBunker = 1,
    /// Own-side grinder / recycler (`Grinding` / `Cloning`).
    Grinder = 2,
    /// Own-side bio reactor / absorb building.
    BioReactor = 3,
    /// Own-side hospital enter / heal.
    Hospital = 4,
    /// Own-side faction battle bunker (not TechLevel=-1 map shelter).
    BattleBunker = 5,
    /// A vehicle remains a live battlefield unit while being serviced.
    Service = 6,
}

/// Match-visible pulses from enter / repair / infiltrate / recycle completions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildingPulse {
    Infiltrated {
        building: u32,
        actor: u32,
        side: u8,
    },
    Recycled {
        actor: u32,
        side: u8,
        refund: u32,
        grinding: bool,
    },
    Repaired {
        building: u32,
        actor: u32,
    },
    /// Hospital finished healing and evacuated `actor`.
    Healed {
        building: u32,
        actor: u32,
    },
}

#[derive(Clone, Copy)]
struct PendingEnter {
    unit: u32,
    building: u32,
    kind: BuildingUse,
    side: u8,
    /// Player reservations; script approaches keep path_outside.
    player: bool,
    next_service: Option<service::Visit>,
    landed: Option<u32>,
}

#[derive(Clone, Copy)]
struct HospitalJob {
    building: u32,
    patient: u32,
    ready_at: u32,
    /// HP already restored; exit may still be blocked (keep job, retry perimeter).
    healed: bool,
}

/// Contiguous enter / hospital / pulse buffers owned by [`Battle`].
#[derive(Default)]
pub(super) struct Entries {
    /// Bound in acquisition order. Ownership and liveness are checked on delivery.
    pub(super) cloning_sites: Vec<u32>,
    recycle_at_cloning_sites: bool,
    pending: Vec<PendingEnter>,
    /// Number of queued depot exits in pending. Only these need a pre-drive visit.
    service_departures: usize,
    departures: Vec<bunker::Departure>,
    tracks: Vec<bunker::Track>,
    hospital: Vec<HospitalJob>,
    unloading: Vec<absorber::Unload>,
    /// Stable IDs displaced by a preceding arrival during this visit.
    displaced: Vec<u32>,
    pulses: Vec<BuildingPulse>,
    scratch: Vec<u32>,
}

impl Battle {
    /// Some rulesets also allow infantry to be returned at a cloning facility.
    pub fn set_clone_recycling(&mut self, enabled: bool) {
        self.entries.recycle_at_cloning_sites = enabled;
    }

    fn recycler(&self, q: &super::Quarters) -> bool {
        q.grinding || (self.entries.recycle_at_cloning_sites && q.cloning)
    }

    pub(super) fn has_berth_tracks(&self) -> bool {
        !self.entries.tracks.is_empty()
    }

    pub(super) fn facility_contact(&self, id: u32) -> bool {
        self.entries.pending.iter().any(|entry| entry.unit == id)
    }

    /// Read-only pulses since the last clear (infiltrate / recycle / repair / heal).
    pub fn building_pulses(&self) -> &[BuildingPulse] {
        self.entries.pulses.as_slice()
    }

    /// Clear the pulse buffer (caller observes then drains).
    pub fn clear_building_pulses(&mut self) {
        self.entries.pulses.clear();
    }

    pub(super) fn push_building_pulse(&mut self, pulse: BuildingPulse) {
        self.entries.pulses.push(pulse);
    }

    /// The building owns the action. A client may supply only actors and target.
    pub fn facility_kind(&self, target: u32) -> Option<BuildingUse> {
        let i = self.index_of(target)?;
        if self.service_owner(i, SIDE_PLAYER) && self.facility_structure_ok(i, BuildingUse::Service)
        {
            return Some(BuildingUse::Service);
        }
        let q = self.agents[i].quarters.as_ref()?;
        let kind = if q.bunker {
            BuildingUse::TankBunker
        } else if q.infantry_absorb || q.unit_absorb {
            BuildingUse::BioReactor
        } else if self.recycler(q) {
            BuildingUse::Grinder
        } else if q.hospital {
            BuildingUse::Hospital
        } else {
            return None;
        };
        (self.units[i].side == SIDE_PLAYER && self.facility_structure_ok(i, kind)).then_some(kind)
    }

    pub fn can_exit_facility(&self, target: u32) -> bool {
        self.facility_kind(target) == Some(BuildingUse::BioReactor) && self.cargo_count(target) != 0
    }

    /// Pick the eligible members of a mixed selection without making reservations.
    /// Sorted unit ids resolve contention for a final slot deterministically.
    pub fn facility_entrants(&self, ids: &[u32], target: u32) -> Option<Vec<u32>> {
        if self.winner.is_some() || ids.is_empty() {
            return None;
        }
        let kind = self.facility_kind(target)?;
        let ti = self.index_of(target)?;
        let mut room = self.facility_room(ti, kind);
        let mut batch = ids.to_vec();
        batch.sort_unstable();
        batch.dedup();
        batch.retain(|&id| {
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            if self.units[ui].side != SIDE_PLAYER || !self.can_request_entry(ui, ti, kind, true) {
                return false;
            }
            let cost = u32::from(self.entry_cost(ui, kind));
            if let Some(slots) = &mut room {
                if *slots < cost {
                    return false;
                }
                *slots -= cost;
            }
            true
        });
        (!batch.is_empty()).then_some(batch)
    }

    /// Static admission for a whole batch (player) or one unit (script path via side).
    pub fn can_enter(&self, ids: &[u32], target: u32, kind: BuildingUse) -> bool {
        self.enter_admission(ids, target, kind, SIDE_PLAYER, true)
            .is_some()
    }

    /// Player enter order. Whole-batch validation; no partial mutate on failure.
    pub fn enter(&mut self, ids: &[u32], target: u32, kind: BuildingUse) -> bool {
        let Some(batch) = self.enter_admission(ids, target, kind, SIDE_PLAYER, true) else {
            return false;
        };
        self.commit_enter_batch(&batch, target, kind, SIDE_PLAYER, true)
    }

    /// Campaign / squad enter for one living member of `side`.
    pub fn script_enter(&mut self, side: u8, id: u32, target: u32, kind: BuildingUse) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
            return false;
        }
        let Some(batch) = self.enter_admission(&[id], target, kind, side, false) else {
            return false;
        };
        self.commit_enter_batch(&batch, target, kind, side, false)
    }

    /// Unload bunker / bio / hospital cargo onto the footprint perimeter.
    /// Player-owned buildings only for the player path; script uses [`Self::script_exit`].
    pub fn exit_building(&mut self, id: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ti) = self.index_of(id) else {
            return false;
        };
        if self.units[ti].side != SIDE_PLAYER || self.units[ti].hp <= 0 {
            return false;
        }
        if self.units[ti].kind != KIND_BASE {
            return false;
        }
        self.exit_building_cargo(id)
    }

    /// Campaign unload of a living same-side facility carrier.
    pub fn script_exit(&mut self, side: u8, id: u32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        if !matches!(side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
            return false;
        }
        let Some(ti) = self.index_of(id) else {
            return false;
        };
        if self.units[ti].side != side || self.units[ti].hp <= 0 || self.units[ti].kind != KIND_BASE
        {
            return false;
        }
        self.exit_building_cargo(id)
    }

    /// Drop pending facility approaches for the listed unit ids.
    pub(super) fn cancel_entry(&mut self, ids: &[u32]) {
        if ids.is_empty() || self.entries.pending.is_empty() {
            return;
        }
        self.entries.scratch.clear();
        for &id in ids {
            self.entries.scratch.push(id);
        }
        self.entries.scratch.sort_unstable();
        self.entries.scratch.dedup();
        let mut i = 0;
        while i < self.entries.pending.len() {
            let unit = self.entries.pending[i].unit;
            if self.entries.scratch.binary_search(&unit).is_ok() {
                let pending = self.release_entry(i);
                if let Some(ui) = self.index_of(pending.unit) {
                    if self.agents[ui].order != Order::Idle {
                        // Only clear approach moves; leave later player orders.
                        if matches!(self.agents[ui].order, Order::Move { .. }) {
                            self.agents[ui].order = Order::Idle;
                            self.agents[ui].retaliate = false;
                            self.clear_maneuver(ui);
                        }
                    }
                    self.agents[ui].path_outside = false;
                }
            } else {
                i = i.saturating_add(1);
            }
        }
    }

    /// Drop pending approaches and hospital jobs aimed at a destroyed / sold building.
    pub(super) fn clear_entries_for_building(&mut self, building: u32) {
        self.entries
            .unloading
            .retain(|job| job.building != building);
        let mut i = 0;
        while i < self.entries.pending.len() {
            if self.entries.pending[i].building == building {
                let unit = self.entries.pending[i].unit;
                self.release_entry(i);
                if let Some(ui) = self.index_of(unit) {
                    self.agents[ui].order = Order::Idle;
                    self.agents[ui].retaliate = false;
                    self.agents[ui].path_outside = false;
                    self.clear_maneuver(ui);
                }
            } else {
                i = i.saturating_add(1);
            }
        }
        self.entries.hospital.retain(|j| j.building != building);
    }

    /// Advance pending facility approaches and hospital heal timers.
    pub(super) fn tick_entries(&mut self) {
        self.prune_entry_state();
        self.tick_departures();
        self.tick_absorber_exits();
        self.tick_pending_enters();
        self.tick_hospital_jobs();
    }

    /// Reserve an appropriate building for a single squad member. The roster
    /// supplies candidates, while ownership and free slots are checked live.
    pub fn ai_team_enter(
        &mut self,
        side: u8,
        id: u32,
        kind: BuildingUse,
        buildings: impl Iterator<Item = u32>,
    ) -> bool {
        if !self.ai_team_active(side)
            || !matches!(
                kind,
                BuildingUse::TankBunker
                    | BuildingUse::BioReactor
                    | BuildingUse::BattleBunker
                    | BuildingUse::Grinder
            )
        {
            return false;
        }
        self.seek_team_facility(side, id, kind, buildings)
    }

    pub fn seek_control_facility(&mut self, id: u32, kind: BuildingUse) -> bool {
        if !matches!(kind, BuildingUse::BioReactor | BuildingUse::Grinder) {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if !self.computer_controlled(i) {
            return false;
        }
        let side = self.units[i].side;
        let house = self.controlling_house(i);
        let mut ids = core::mem::take(&mut self.order_ids);
        ids.clear();
        ids.extend(self.units.iter().enumerate().filter_map(|(j, u)| {
            (u.hp > 0
                && u.kind == KIND_BASE
                && u.side == side
                && house.is_none_or(|h| self.controlling_house(j) == Some(h)))
            .then_some(u.id)
        }));
        let accepted = self.seek_team_facility(side, id, kind, ids.iter().copied());
        ids.clear();
        self.order_ids = ids;
        accepted
    }

    fn seek_team_facility(
        &mut self,
        side: u8,
        id: u32,
        kind: BuildingUse,
        buildings: impl Iterator<Item = u32>,
    ) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].side != side || self.units[ui].hp <= 0 {
            return false;
        }
        let from = self.object_center_256(ui);
        let mut best = None;
        for target in buildings {
            let Some(ti) = self.index_of(target) else {
                continue;
            };
            if self.units[ti].side != side || !self.facility_structure_ok(ti, kind) {
                continue;
            }
            if kind == BuildingUse::Grinder
                && !self.agents[ti]
                    .quarters
                    .as_ref()
                    .is_some_and(|q| q.grinding)
            {
                continue;
            }
            let to = self.object_center_256(ti);
            let square = (0..3).fold(0u64, |sum, axis| {
                sum.saturating_add(u64::from(from[axis].abs_diff(to[axis])).pow(2))
            });
            // Equal distances prefer the more recently activated facility.
            let key = (
                super::range_square(square).isqrt(),
                core::cmp::Reverse(self.sight_visit_order(ti)),
                core::cmp::Reverse(target),
            );
            if best.is_some_and(|prior| key >= prior) {
                continue;
            }
            if kind == BuildingUse::BattleBunker {
                if !self.script_garrison_ok(id, target) {
                    continue;
                }
            } else if !self.can_request_entry(ui, ti, kind, true)
                || self
                    .facility_room(ti, kind)
                    .is_some_and(|room| room < u32::from(self.entry_cost(ui, kind)))
                || (kind == BuildingUse::TankBunker && !self.bunker_lane_open(ui, ti))
            {
                continue;
            }
            best = Some(key);
        }
        let Some((_, _, core::cmp::Reverse(target))) = best else {
            return false;
        };
        if kind == BuildingUse::BattleBunker {
            self.commit_garrison_batch(&[id], target, false)
        } else {
            self.commit_enter_batch(&[id], target, kind, side, true)
        }
    }

    fn enter_admission(
        &self,
        ids: &[u32],
        target: u32,
        kind: BuildingUse,
        side: u8,
        player: bool,
    ) -> Option<Vec<u32>> {
        if self.winner.is_some() || ids.is_empty() {
            return None;
        }
        let ti = self.index_of(target)?;
        if !self.facility_structure_ok(ti, kind) {
            return None;
        }
        if self.units[ti].side != side
            && kind != BuildingUse::Garrison
            && !(kind == BuildingUse::Service && self.service_owner(ti, side))
        {
            return None;
        }
        if kind == BuildingUse::Garrison || kind == BuildingUse::BattleBunker {
            // BattleBunker already required non-map quarters above; garrison uses shelter gates.
            if player {
                return self.garrison_admission(ids, target);
            }
            if ids.len() != 1 {
                return None;
            }
            let id = ids[0];
            self.script_garrison_admission(id, target)
                .map(|u| alloc::vec![u])
        } else {
            let mut batch = ids.to_vec();
            batch.sort_unstable();
            batch.dedup();
            if batch.is_empty() {
                return None;
            }
            let mut need = 0u32;
            for &id in &batch {
                let ui = self.index_of(id)?;
                if self.units[ui].side != side {
                    return None;
                }
                // New orders reject units already queued (own or other facility).
                if !self.can_request_entry(ui, ti, kind, player) {
                    return None;
                }
                need = need.saturating_add(u32::from(self.entry_cost(ui, kind)));
            }
            if self
                .facility_room(ti, kind)
                .is_some_and(|slots| need > slots)
            {
                return None;
            }
            Some(batch)
        }
    }

    fn can_request_entry(&self, ui: usize, ti: usize, kind: BuildingUse, playable: bool) -> bool {
        self.facility_unit_ok(ui, ti, kind, true)
            && (!playable
                || kind != BuildingUse::Grinder
                || (self.agents[ui]
                    .quarters
                    .as_ref()
                    .is_some_and(|q| q.refund > 0)
                    && self.locomotor_of(self.units[ui].id) != super::LocomotorKind::Chrono))
    }

    fn facility_structure_ok(&self, ti: usize, kind: BuildingUse) -> bool {
        if ti >= self.units.len() {
            return false;
        }
        let b = self.units[ti];
        if b.hp <= 0 || b.kind != KIND_BASE {
            return false;
        }
        if kind != BuildingUse::Grinder && self.is_controlled(b.id) {
            return false;
        }
        if self.building_up(ti) {
            return false;
        }
        let q = self.agents[ti].quarters.as_ref();
        match kind {
            BuildingUse::Garrison => self.is_shelter_unit(ti) && !self.at_or_below_red(ti),
            BuildingUse::BattleBunker => {
                let Some(q) = q else {
                    return false;
                };
                q.capacity > 0 && !q.map_garrison && !self.at_or_below_red(ti)
            }
            BuildingUse::Service => {
                self.abilities.rows.get(ti).is_some_and(|r| r.dock.enabled)
                    && self.weapon_powered(ti)
            }
            BuildingUse::TankBunker => q.is_some_and(|q| q.bunker),
            BuildingUse::BioReactor => {
                q.is_some_and(|q| q.infantry_absorb || q.unit_absorb) && self.agents[ti].lift[0] > 0
            }
            BuildingUse::Hospital => q.is_some_and(|q| q.hospital),
            BuildingUse::Grinder => q.is_some_and(|q| self.recycler(q)),
        }
    }

    /// `reject_queued`: new admissions reject own pending / scenario queues.
    /// In-flight approach ticks pass `false` so a unit is not cancelled by its own seat.
    fn facility_unit_ok(
        &self,
        ui: usize,
        ti: usize,
        kind: BuildingUse,
        reject_queued: bool,
    ) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        if u.hp <= 0 || u.kind == KIND_BASE {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY || self.agents[ui].motion.bridge_fall != 0 {
            return false;
        }
        // A change of allegiance does not forbid industrial facilities.
        let industrial = matches!(kind, BuildingUse::Grinder | BuildingUse::BioReactor);
        if (!industrial && self.is_controlled(u.id)) || self.is_carried(u.id) {
            return false;
        }
        if self.control_links().any(|(c, _)| c == u.id) {
            return false;
        }
        if reject_queued && (self.entry_pending_unit(u.id) || self.scenario_pending(u.id)) {
            return false;
        }
        if self.agents[ui].engineer_target.is_some() || self.agents[ui].garrison_target.is_some() {
            return false;
        }
        let uq = self.agents[ui].quarters.as_ref();
        if uq.is_some_and(|q| q.berth_partner.is_some()) {
            return false;
        }
        let bq = self.agents[ti].quarters.as_ref();
        match kind {
            BuildingUse::Service => self.service_vehicle(ui, ti),
            BuildingUse::TankBunker => {
                u.kind == KIND_TANK
                    && uq.is_some_and(|q| q.bunkerable)
                    && !self.parasite_attached(u.id)
            }
            BuildingUse::BioReactor => {
                let absorb_inf = bq.is_some_and(|q| q.infantry_absorb);
                let absorb_unit = bq.is_some_and(|q| q.unit_absorb);
                let ok =
                    (u.kind == KIND_INFANTRY && absorb_inf) || (u.kind == KIND_TANK && absorb_unit);
                if !ok {
                    return false;
                }
                let limit = self.agents[ti].lift[1];
                let size = self.lift_size(ui);
                !(size > limit && limit > 0)
            }
            BuildingUse::Hospital => u.kind == KIND_INFANTRY && u.hp < self.unit_max_hp(ui),
            BuildingUse::Grinder => {
                let grinding = bq.is_some_and(|q| q.grinding);
                // Engineers never recycle; chrono / fly already gated.
                if self.agents[ui].special.engineer {
                    return false;
                }
                if u.kind == KIND_INFANTRY {
                    bq.is_some_and(|q| self.recycler(q))
                } else if u.kind == KIND_TANK {
                    grinding
                } else {
                    false
                }
            }
            BuildingUse::Garrison | BuildingUse::BattleBunker => false,
        }
    }

    fn lift_size(&self, ui: usize) -> u8 {
        self.agents[ui].lift[2].max(1)
    }

    pub fn entry_destination(&self, id: u32) -> Option<u32> {
        self.entries
            .pending
            .iter()
            .find(|p| p.player && p.unit == id)
            .map(|p| p.building)
    }

    pub(super) fn entry_pending_unit(&self, id: u32) -> bool {
        self.entries.pending.iter().any(|p| p.unit == id)
    }

    // A bunker has one vehicle berth and a hospital has one treatment bed.
    // Only the absorb building counts passengers by their transport size.
    fn entry_cost(&self, ui: usize, kind: BuildingUse) -> u8 {
        if kind == BuildingUse::BioReactor {
            self.lift_size(ui)
        } else {
            1
        }
    }

    fn facility_capacity(&self, ti: usize, kind: BuildingUse) -> u32 {
        if kind == BuildingUse::BioReactor {
            u32::from(self.agents[ti].lift[0])
        } else {
            1
        }
    }

    fn facility_room(&self, ti: usize, kind: BuildingUse) -> Option<u32> {
        if !matches!(kind, BuildingUse::TankBunker | BuildingUse::BioReactor) {
            return None;
        }
        let building = self.units[ti].id;
        if kind == BuildingUse::TankBunker
            && (self.agents[ti].quarters.as_ref()?.berth_partner.is_some()
                || self.bunker_lowering(building).is_some())
        {
            return Some(0);
        }
        let mut n = self.transport_occupied_size(building);
        for p in &self.entries.pending {
            if p.building != building {
                continue;
            }
            if let Some(ui) = self.index_of(p.unit) {
                n = n.saturating_add(u32::from(self.entry_cost(ui, p.kind)));
            }
        }
        Some(self.facility_capacity(ti, kind).saturating_sub(n))
    }

    fn bunker_lane_open(&self, ui: usize, ti: usize) -> bool {
        let (x, y) = self.bunker_goal(ui, ti);
        self.cell_index(x, y)
            .is_some_and(|cell| self.vehicle_lane(ti, cell, self.units[ui].id))
    }

    fn commit_enter_batch(
        &mut self,
        batch: &[u32],
        target: u32,
        kind: BuildingUse,
        side: u8,
        playable: bool,
    ) -> bool {
        let player = playable && side == SIDE_PLAYER;
        if matches!(kind, BuildingUse::Garrison | BuildingUse::BattleBunker) {
            return if player {
                self.garrison(batch, target)
            } else if batch.len() == 1 {
                self.script_garrison(batch[0], target)
            } else {
                false
            };
        }

        self.ensure_occupancy();
        for &id in batch {
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            let Some(ti) = self.index_of(target) else {
                return false;
            };
            let open = match kind {
                BuildingUse::TankBunker => self.bunker_lane_open(ui, ti),
                BuildingUse::Service => self.service_goal(ui, ti).is_some(),
                _ => {
                    self.adjacent_to_capture_target(ui, ti)
                        || self.capture_approach_cell(ui, ti).is_some()
                }
            };
            if !open {
                return false;
            }
        }

        self.cancel_boarding(batch);
        self.cancel_capture(batch);
        self.cancel_garrison(batch);
        self.cancel_entry(batch);

        for &id in batch {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            let Some(ti) = self.index_of(target) else {
                break;
            };
            self.leave_stance(ui);
            self.clear_maneuver(ui);
            self.agents[ui].retaliate = false;
            self.agents[ui].path_outside = !playable;
            self.agents[ui].outside_source = super::MoveSource::Automatic;
            self.agents[ui].engineer_target = None;
            self.agents[ui].garrison_target = None;

            if kind == BuildingUse::Service {
                if self.units[ui].hp >= self.unit_max_hp(ui) {
                    self.agents[ui].order = Order::Idle;
                    continue;
                }
                self.entries.pending.push(PendingEnter {
                    unit: id,
                    building: target,
                    kind,
                    side,
                    player,
                    next_service: None,
                    landed: None,
                });
                self.dispatch_service(ui, ti, self.entries.pending.len() - 1);
            } else if kind == BuildingUse::TankBunker {
                let (x, y) = self.bunker_goal(ui, ti);
                self.entries.pending.push(PendingEnter {
                    unit: id,
                    building: target,
                    kind,
                    side,
                    player,
                    next_service: None,
                    landed: None,
                });
                self.agents[ui].order = Order::Move { x, y };
            } else if kind == BuildingUse::Grinder && self.agents[ui].motion.scale != 0 {
                if !self.start_facility_ingress(ui, ti) {
                    continue;
                }
                self.entries.pending.push(PendingEnter {
                    unit: id,
                    building: target,
                    kind,
                    side,
                    player,
                    next_service: None,
                    landed: None,
                });
            } else if kind == BuildingUse::BioReactor && self.is_walking_infantry(ui) {
                self.dispatch_absorber(
                    ui,
                    ti,
                    PendingEnter {
                        unit: id,
                        building: target,
                        kind,
                        side,
                        player,
                        next_service: None,
                        landed: None,
                    },
                );
            } else if self.adjacent_to_capture_target(ui, ti) {
                self.agents[ui].order = Order::Idle;
                if kind == BuildingUse::Hospital
                    && self.hospital_waiting(target, self.entries.pending.len())
                {
                    self.entries.pending.push(PendingEnter {
                        unit: id,
                        building: target,
                        kind,
                        side,
                        player,
                        next_service: None,
                        landed: None,
                    });
                    continue;
                }
                // Resolve immediately when already at the door.
                if !self.apply_enter_arrival(ui, ti, kind) {
                    continue;
                }
            } else if let Some((x, y)) = self.capture_approach_cell(ui, ti) {
                self.agents[ui].order = Order::Move { x, y };
                self.entries.pending.push(PendingEnter {
                    unit: id,
                    building: target,
                    kind,
                    side,
                    player,
                    next_service: None,
                    landed: None,
                });
            }
        }
        true
    }

    fn start_facility_ingress(&mut self, ui: usize, ti: usize) -> bool {
        // The foundation is the destination throughout the mission. A separate
        // perimeter order would split the route and force an extra turn.
        let (x, y) = self.entry_goal(ti);
        self.clear_maneuver(ui);
        self.agents[ui].facility_ingress = Some(self.units[ti].id);
        self.begin_ingress(ui);
        self.agents[ui].order = Order::Move { x, y };
        true
    }

    fn valid_entry_contact(&self, pending: PendingEnter, ui: usize, ti: usize) -> bool {
        self.units[ui].hp > 0
            && self.units[ui].side == pending.side
            && self.facility_structure_ok(ti, pending.kind)
            && (self.units[ti].side == pending.side
                || (pending.kind == BuildingUse::Service && self.service_owner(ti, pending.side))
                || (pending.kind == BuildingUse::Garrison && self.units[ti].side == SIDE_NEUTRAL))
            && self.facility_unit_ok(ui, ti, pending.kind, false)
    }

    pub(super) fn missed_contact_visit(&self, id: u32) -> bool {
        !self.entries.displaced.is_empty() && self.entries.displaced.binary_search(&id).is_ok()
    }

    fn move_into_visited_slot(&mut self, id: u32) {
        let Some(peer) = self.index_of(id) else {
            return;
        };
        self.entries.displaced.push(id);
        let a = &mut self.agents[peer];
        if a.move_cooldown != 0 && a.motion.walk.is_some() {
            a.motion.walk_arrival = a.motion.walk_arrival.saturating_add(1);
        }
    }

    /// Finishing the last walking stride can remove its owner. The next
    /// object then occupies the slot just visited, so its clocks and motion
    /// resume on the following visit. Pending seats alone never stop a peer.
    pub(super) fn visit_contact_clocks(&mut self) -> bool {
        self.entries.displaced.clear();
        let arriving = self.finish_leading_contact();
        if self.order_bank.next_activation == 0
            || !self.entries.pending.iter().any(|p| {
                p.kind == BuildingUse::BioReactor
                    && self.index_of(p.unit).is_some_and(|ui| {
                        self.agents[ui].facility_ingress == Some(p.building)
                            && self.agents[ui].move_cooldown == 1
                            && self
                                .index_of(p.building)
                                .is_some_and(|ti| self.on_shelter_footprint(ui, ti))
                    })
            })
        {
            // A timer gives us its immediate successor directly. No visit
            // list or sort is needed when no ingress changes the roster.
            if let Some(id) = arriving {
                self.move_into_visited_slot(id);
            }
            return false;
        }
        let mut active = self.take_active_visits();
        let mut cursor = active.iter();
        while let Some(&(_, id)) = cursor.next() {
            if arriving == Some(id) {
                self.move_into_visited_slot(id);
                continue;
            }
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            self.tick_agent_clock(ui);
            let Some(target) = self.agents[ui].facility_ingress else {
                continue;
            };
            if self.agents[ui].move_cooldown != 0 || self.chrono_frozen(ui) {
                continue;
            }
            let Some(ti) = self.index_of(target) else {
                continue;
            };
            if !self.on_shelter_footprint(ui, ti) {
                continue;
            }
            let Some(i) = self
                .entries
                .pending
                .iter()
                .position(|p| p.unit == id && p.building == target)
            else {
                continue;
            };
            let pending = self.entries.pending[i];
            if pending.kind != BuildingUse::BioReactor
                || !self.valid_entry_contact(pending, ui, ti)
                || !self.visit_ingress(ui)
            {
                continue;
            }
            if self.finish_facility_ingress(i, ui, ti)
                && let Some(&(_, next)) = cursor.next()
            {
                self.move_into_visited_slot(next);
            }
        }
        active.clear();
        self.order_bank.visit_order = active;
        self.entries.displaced.sort_unstable();
        true
    }

    fn finish_facility_ingress(&mut self, i: usize, ui: usize, ti: usize) -> bool {
        self.agents[ui].order = Order::Idle;
        self.agents[ui].facility_ingress = None;
        self.agents[ui].ingress_visit = 0;
        let pending = self.release_entry(i);
        self.apply_enter_arrival(ui, ti, pending.kind)
    }

    fn tick_pending_enters(&mut self) {
        let mut i = 0;
        while i < self.entries.pending.len() {
            let pending = self.entries.pending[i];
            let Some(ui) = self.index_of(pending.unit) else {
                self.release_entry(i);
                continue;
            };
            let Some(ti) = self.index_of(pending.building) else {
                self.clear_pending_at(i);
                continue;
            };
            if !self.valid_entry_contact(pending, ui, ti) {
                self.clear_pending_at(i);
                continue;
            }
            if self.missed_contact_visit(pending.unit) {
                i += 1;
                continue;
            }
            if pending.kind == BuildingUse::Service {
                self.tick_service(ui, ti, i);
                i += 1;
                continue;
            }
            if pending.kind == BuildingUse::BioReactor
                && self.is_walking_infantry(ui)
                && self.agents[ui].facility_ingress.is_none()
            {
                // A seat reservation alone does not admit a walker onto the
                // foundation. Finish the reserved stride before changing orders.
                if self.agents[ui].move_cooldown == 0
                    && !self.entries.pending[..i]
                        .iter()
                        .any(|p| p.building == pending.building)
                    && !self.start_facility_ingress(ui, ti)
                {
                    self.clear_pending_at(i);
                } else {
                    i += 1;
                }
                continue;
            }
            if self.agents[ui].facility_ingress == Some(pending.building) {
                if !self.on_shelter_footprint(ui, ti) {
                    i += 1;
                    continue;
                }
                self.agents[ui].order = Order::Idle;
                if self.agents[ui].move_cooldown != 0 {
                    i += 1;
                    continue;
                }
                self.finish_facility_ingress(i, ui, ti);
                continue;
            }
            if pending.kind == BuildingUse::TankBunker {
                if !self.tick_berth(ui, ti, i) {
                    i += 1;
                    continue;
                }
            } else if !self.adjacent_to_capture_target(ui, ti) {
                self.ensure_occupancy();
                if self.capture_move_still_valid(ui, ti) {
                    i = i.saturating_add(1);
                    continue;
                }
                if let Some((x, y)) = self.capture_approach_cell(ui, ti) {
                    match self.agents[ui].order {
                        Order::Move { x: ox, y: oy } if ox == x && oy == y => {}
                        _ => {
                            self.agents[ui].order = Order::Move { x, y };
                            self.agents[ui].retaliate = false;
                        }
                    }
                    i = i.saturating_add(1);
                } else {
                    self.clear_pending_at(i);
                }
                continue;
            }
            if pending.kind == BuildingUse::Hospital && self.hospital_waiting(pending.building, i) {
                self.agents[ui].order = Order::Idle;
                i += 1;
                continue;
            }
            // Keep a parked vehicle's physical track until the walls have lowered.
            if pending.kind == BuildingUse::TankBunker {
                self.entries.pending[i].landed = None;
            }
            // Arrive: remove pending first so capacity math excludes this seat.
            self.release_entry(i);
            if !self.apply_enter_arrival(ui, ti, pending.kind)
                && pending.kind == BuildingUse::TankBunker
            {
                self.clear_berth_track(pending.unit);
            }
            // Roster may have shrunk (grind / embark); do not advance i.
        }
    }

    /// Both scripted and ordered arrivals settle once, before the actor is culled.
    pub(super) fn recycle_entrant(&mut self, ui: usize, ti: usize, grinding: bool) -> bool {
        let unit_id = self.units[ui].id;
        let building_id = self.units[ti].id;
        let side = self.units[ui].side;
        let mut refund = self.roster_recycling_value(ui);
        self.cancel_boarding(&[unit_id]);
        self.cancel_capture(&[unit_id]);
        self.cancel_garrison(&[unit_id]);
        let Some(ui) = self.index_of(unit_id) else {
            return false;
        };
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.agents[ui].maneuver = Maneuver::None;
        self.agents[ui].path_outside = false;
        self.detach_scenario_control(&[unit_id]);
        self.record_campaign_event(super::CampaignEvent::Enter {
            target: building_id,
            actor: unit_id,
        });
        if self.units[ui].kind == KIND_TANK {
            refund = refund
                .saturating_add(self.recycle_cargo(unit_id))
                .saturating_add(self.release_recycled_host(unit_id));
        }
        self.occ_clear_unit_cells(ui);
        self.units[ui].hp = 0;
        if side == SIDE_PLAYER && refund > 0 {
            self.grant(refund);
        }
        self.record_campaign_event(super::CampaignEvent::Consumed { id: unit_id });
        if grinding && let Some(quarters) = self.agents[ti].quarters.as_mut() {
            quarters.facility_start = Some(self.tick);
        }
        self.facility_cues.push(super::FacilityCue::Recycled {
            tick: self.tick,
            building: building_id,
            actor: unit_id,
            source: self.agents[ui].catalog_index,
            side,
            x: self.units[ui].x,
            y: self.units[ui].y,
            grinding,
        });
        self.push_building_pulse(BuildingPulse::Recycled {
            actor: unit_id,
            side,
            refund,
            grinding,
        });
        true
    }

    /// Apply door arrival. `ui`/`ti` must be live indices. Returns false when rejected.
    fn hospital_waiting(&self, building: u32, prior: usize) -> bool {
        self.cargo_count(building) != 0
            || self.entries.pending[..prior]
                .iter()
                .any(|p| p.building == building)
    }

    fn apply_enter_arrival(&mut self, ui: usize, ti: usize, kind: BuildingUse) -> bool {
        let unit_id = self.units[ui].id;
        let building_id = self.units[ti].id;
        match kind {
            BuildingUse::Grinder => {
                let grinding = self.agents[ti]
                    .quarters
                    .as_ref()
                    .is_some_and(|q| q.grinding);
                self.recycle_entrant(ui, ti, grinding)
            }
            BuildingUse::TankBunker | BuildingUse::BioReactor | BuildingUse::Hospital => {
                let size = self.entry_cost(ui, kind);
                let capacity = self.facility_capacity(ti, kind);
                let occupied = self.transport_occupied_size(building_id);
                if occupied.saturating_add(u32::from(size)) > capacity {
                    return false;
                }
                let hospital = kind == BuildingUse::Hospital;
                self.cancel_capture(&[unit_id]);
                self.cancel_garrison(&[unit_id]);
                let Some(ui) = self.index_of(unit_id) else {
                    return false;
                };
                self.agents[ui].path_outside = false;
                if kind == BuildingUse::TankBunker {
                    self.agents[ui].order = Order::Idle;
                    self.agents[ui].retaliate = false;
                    for (i, peer) in [(ui, building_id), (ti, unit_id)] {
                        if let Some(q) = self.agents[i].quarters.as_mut() {
                            q.raising_with = None;
                            q.berth_partner = Some(peer);
                        }
                    }
                    self.record_campaign_event(super::CampaignEvent::Enter {
                        target: building_id,
                        actor: unit_id,
                    });
                    self.emit_visual(
                        ti,
                        super::CombatVisualKind::BunkerWalls {
                            raised: true,
                            vehicle: unit_id,
                        },
                    );
                    return true;
                }
                self.embark_at(ui, size, building_id, true);
                if hospital {
                    let ready_at = self.tick.saturating_add(HOSPITAL_HEAL_TICKS);
                    self.entries.hospital.push(HospitalJob {
                        building: building_id,
                        patient: unit_id,
                        ready_at,
                        healed: false,
                    });
                }
                true
            }
            BuildingUse::Garrison | BuildingUse::BattleBunker | BuildingUse::Service => false,
        }
    }

    fn tick_hospital_jobs(&mut self) {
        let mut i = 0;
        while i < self.entries.hospital.len() {
            let mut job = self.entries.hospital[i];
            if self.tick < job.ready_at {
                i = i.saturating_add(1);
                continue;
            }
            // Patient must still be limbo cargo of this hospital.
            if !self.carrier_holds(job.building, job.patient) {
                self.entries.hospital.remove(i);
                continue;
            }
            let Some(ti) = self.index_of(job.building) else {
                self.entries.hospital.remove(i);
                continue;
            };
            if self.units[ti].hp <= 0
                || !self.agents[ti]
                    .quarters
                    .as_ref()
                    .is_some_and(|q| q.hospital)
            {
                self.entries.hospital.remove(i);
                continue;
            }
            // Restore HP once when the timer elapses — even if the exit is blocked.
            // Patient is limbo cargo; heal the cargo entry (roster index_of is empty).
            if !job.healed {
                let _ = self.heal_carried_full(job.patient);
                job.healed = true;
                self.entries.hospital[i] = job;
                self.push_building_pulse(BuildingPulse::Healed {
                    building: job.building,
                    actor: job.patient,
                });
            }
            self.ensure_occupancy();
            let (bx, by, w, h) = match self.footprint(job.building) {
                Some(fp) => (self.units[ti].x, self.units[ti].y, fp.w.max(1), fp.h.max(1)),
                None => (self.units[ti].x, self.units[ti].y, 1, 1),
            };
            let Some((x, y)) = self.first_entry_perimeter_free(bx, by, w, h, MOBILITY_LAND) else {
                // Exit blocked — keep the healed patient queued (do not destroy).
                i = i.saturating_add(1);
                continue;
            };
            if !self.exit_passenger(job.building, x, y) {
                i = i.saturating_add(1);
                continue;
            }
            self.entries.hospital.remove(i);
        }
    }

    fn exit_building_cargo(&mut self, carrier: u32) -> bool {
        if let Some(ti) = self.index_of(carrier)
            && let Some(unit) = self.agents[ti]
                .quarters
                .as_ref()
                .filter(|q| q.bunker)
                .and_then(|q| q.berth_partner)
        {
            self.ensure_occupancy();
            return self.request_departure(ti, unit);
        }
        if let Some(ti) = self.index_of(carrier)
            && self.agents[ti]
                .quarters
                .as_ref()
                .is_some_and(|q| q.infantry_absorb)
        {
            return self.begin_absorber_exit(ti);
        }
        if self.is_shelter(carrier) {
            return self.release_sold_garrison(carrier);
        }
        if self.passengers().any(|(c, _)| c == carrier) {
            self.ensure_occupancy();
            while self.passengers().any(|(c, _)| c == carrier) {
                let Some(ti) = self.index_of(carrier) else {
                    break;
                };
                let (bx, by, w, h) = match self.footprint(carrier) {
                    Some(fp) => (self.units[ti].x, self.units[ti].y, fp.w.max(1), fp.h.max(1)),
                    None => (self.units[ti].x, self.units[ti].y, 1, 1),
                };
                let Some((x, y)) = self.first_entry_perimeter_free(bx, by, w, h, MOBILITY_LAND)
                else {
                    break;
                };
                if !self.exit_passenger(carrier, x, y) {
                    break;
                }
            }
            self.entries.hospital.retain(|j| j.building != carrier);
            return true;
        }
        false
    }

    fn first_entry_perimeter_free(
        &self,
        bx: i32,
        by: i32,
        w: i32,
        h: i32,
        mode: u8,
    ) -> Option<(i32, i32)> {
        let x0 = bx.saturating_sub(1);
        let y0 = by.saturating_sub(1);
        let x1 = bx.saturating_add(w);
        let y1 = by.saturating_add(h);
        let mut y = y0;
        while y <= y1 {
            let mut x = x0;
            while x <= x1 {
                if entry_dist_to_rect(x, y, bx, by, w, h) == 1
                    && self.terrain_passable(x, y, mode)
                    && self
                        .cell_index(x, y)
                        .is_some_and(|i| self.layer_mark(i, mode) == 0)
                {
                    // Same-layer only so ground exits may land under an air occupant.
                    return Some((x, y));
                }
                x = x.saturating_add(1);
            }
            y = y.saturating_add(1);
        }
        None
    }

    fn clear_pending_at(&mut self, index: usize) {
        let pending = self.release_entry(index);
        if let Some(ui) = self.index_of(pending.unit) {
            self.agents[ui].order = Order::Idle;
            self.agents[ui].retaliate = false;
            self.agents[ui].path_outside = false;
            self.clear_maneuver(ui);
        }
    }

    fn prune_entry_state(&mut self) {
        // Drop hospital jobs whose building or patient vanished.
        let mut w = 0usize;
        let n = self.entries.hospital.len();
        for i in 0..n {
            let j = self.entries.hospital[i];
            let building_ok = self
                .index_of(j.building)
                .is_some_and(|ti| self.units[ti].hp > 0);
            let patient_ok = self.carrier_holds(j.building, j.patient);
            if building_ok && patient_ok {
                self.entries.hospital[w] = j;
                w = w.saturating_add(1);
            }
        }
        self.entries.hospital.truncate(w);
    }
}

fn entry_dist_to_rect(px: i32, py: i32, bx: i32, by: i32, w: i32, h: i32) -> i32 {
    let x2 = bx.saturating_add(w).saturating_sub(1);
    let y2 = by.saturating_add(h).saturating_sub(1);
    let cx = if px < bx {
        bx
    } else if px > x2 {
        x2
    } else {
        px
    };
    let cy = if py < by {
        by
    } else if py > y2 {
        y2
    } else {
        py
    };
    let dx = (px - cx).abs();
    let dy = (py - cy).abs();
    dx.max(dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{FacilityCue, Quarters, Unit, default_hp};
    use alloc::vec;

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

    fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn service_fixture() -> Battle {
        let mut b = Battle::new(
            14,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 3, 2),
                u(2, SIDE_PLAYER, KIND_TANK, 8, 3),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 8, 5),
                u(4, SIDE_ENEMY, KIND_BASE, 11, 5),
            ],
            open(14, 9),
        );
        assert!(b.reserve_structure(1, 3, 3));
        b.enable_production(false);
        b.set_economy(0);
        b.abilities.rows[0].dock.bind(true, false, 14, 8, 150, true);
        b.abilities.rows[1].veteran.cost = 700;
        b.configure_driveway(1, Some(1), None, 0);
        b.units[1].hp -= 13;
        b.ensure_occupancy();
        b
    }

    #[test]
    fn service_rows_allow_only_vehicles_and_restore_the_building_mark() {
        let mut b = service_fixture();
        assert!(b.can_enter(&[2], 1, BuildingUse::Service));
        assert!(!b.can_enter(&[3], 1, BuildingUse::Service));
        assert_eq!(b.facility_entrants(&[3, 2], 1), Some(vec![2]));
        assert!(!b.passable_for(3, 3, 2));
        assert!(b.passable_for(4, 3, 2));
        assert!(!b.passable_for(4, 3, 3));
        b.configure_driveway(1, Some(2), None, 0);
        assert!(!b.passable_for(4, 3, 2));
        assert!(b.passable_for(5, 3, 2));
        b.configure_driveway(1, Some(1), None, 0);
        assert!(b.enter(&[2], 1, BuildingUse::Service));
        let mut announced = 0;
        for _ in 0..80 {
            b.tick();
        }
        let tank = b.units[b.index_of(2).unwrap()];
        assert_eq!((tank.x, tank.y), (4, 3));
        assert_eq!(tank.hp, default_hp(KIND_TANK) - 13);
        assert_eq!(b.cargo_count(1), 0);
        assert_eq!(b.entry_destination(2), Some(1));
        assert!(
            b.facility_cues().is_empty(),
            "an unpaid visit is not announced"
        );
        b.set_economy(100);
        for _ in 0..90 {
            let before = b.units[1].hp;
            b.tick();
            if b.facility_cues().is_empty() {
                continue;
            }
            let [
                FacilityCue::Serviced {
                    tick,
                    building: 1,
                    side: SIDE_PLAYER,
                    finished,
                    ..
                },
            ] = *b.facility_cues()
            else {
                panic!("{:?}", b.facility_cues())
            };
            // Both fall on a step that added health, the first and the last.
            assert_eq!(tick, b.tick_count());
            assert_eq!(finished, before != default_hp(KIND_TANK) - 13);
            assert!(before < b.units[1].hp);
            assert_eq!(b.units[1].hp == default_hp(KIND_TANK), finished);
            announced += 1;
            b.clear_facility_cues();
        }
        assert_eq!(announced, 2);
        let tank = b.units[b.index_of(2).unwrap()];
        assert_eq!(tank.hp, default_hp(KIND_TANK));
        assert!(b.credits() < 100);
        assert_eq!(b.entry_destination(2), None);
        assert!(!b.on_shelter_footprint(1, 0));
        b.ensure_occupancy();
        assert_eq!(b.layer_mark(b.cell_index(4, 3).unwrap(), MOBILITY_LAND), 1);
    }

    #[test]
    fn service_stops_billing_on_retarget_and_releases_the_pad() {
        let mut b = service_fixture();
        assert!(b.enter(&[2], 1, BuildingUse::Service));
        for _ in 0..80 {
            b.tick();
        }
        b.move_to(&[2], 10, 3);
        b.set_economy(100);
        for _ in 0..80 {
            b.tick();
        }
        assert_eq!(b.entry_destination(2), None);
        assert_eq!(b.credits(), 100);
        let unit = b.units[b.index_of(2).unwrap()];
        assert_eq!((unit.x, unit.y), (10, 3));
        assert_eq!(unit.hp, default_hp(KIND_TANK) - 13);
    }

    fn tank_starting_lift() -> Battle {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 3, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
            ],
            open(8, 4),
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                bunker: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_quarters(
            2,
            Quarters {
                bunkerable: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_lift(1, 1, 1, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        b.configure_driveway(1, Some(0), None, 0);
        assert!(b.can_enter(&[2], 1, BuildingUse::TankBunker));
        assert!(b.enter(&[2], 1, BuildingUse::TankBunker));
        assert!(!b.is_carried(2));
        for _ in 0..100 {
            b.tick();
            if b.vehicle_between_walls(2) {
                break;
            }
        }
        assert_eq!(b.bunker_wall_pose(1).unwrap().vehicle, 2);
        assert_eq!(b.bunker_vehicle(1), None);
        assert_eq!(b.bunker_host(2), None);
        assert!(b.unit_mobile(b.index_of(2).unwrap()));
        assert!(!b.can_exit_facility(1));
        assert_eq!(b.quarters(1).unwrap().facility_start, Some(b.tick_count()));
        b
    }

    #[test]
    fn move_during_lift_cancels_both_sides_of_the_pending_berth() {
        let mut b = tank_starting_lift();
        b.move_to(&[2], 7, 1);
        assert!(!b.vehicle_between_walls(2));
        assert_eq!(b.bunker_wall_pose(1), None);
        assert_eq!(b.quarters(1).unwrap().facility_start, None);
        for _ in 0..=TICKS_PER_SECOND {
            b.tick();
        }
        assert_eq!(b.bunker_host(2), None);
    }

    #[test]
    fn tank_bunker_parks_a_live_vehicle_and_releases_it_after_lowering() {
        let mut b = tank_starting_lift();
        let lift = b.tick_count();
        for _ in 1..TICKS_PER_SECOND {
            b.tick();
            assert_eq!(b.bunker_host(2), None);
            assert!(b.vehicle_between_walls(2));
        }
        b.tick();
        assert_eq!(b.bunker_host(2), Some(1));
        assert!(!b.is_carried(2));
        assert!(!b.can_exit_facility(1));
        assert!(!b.unit_mobile(b.index_of(2).unwrap()));
        b.move_to(&[2], 7, 1);
        assert!(matches!(
            b.agents[b.index_of(2).unwrap()].order,
            Order::Idle
        ));
        assert!(b.tick_count() >= 4 * TICKS_PER_SECOND);
        assert_eq!(b.quarters(1).unwrap().facility_start, Some(lift));
        assert_eq!(b.bunker_vehicle(1).unwrap().vehicle, 2);
        assert!(b.exit_building(1));
        assert!(!b.exit_building(1));
        b.tick();
        assert_eq!(b.bunker_lowering(1), Some(0));
        assert_eq!(b.bunker_host(2), None);
        assert!(b.vehicle_between_walls(2));
        assert_eq!(b.departing_vehicle(1).unwrap().vehicle, 2);
        for _ in 0..TICKS_PER_SECOND {
            b.tick();
        }
        assert!(!b.vehicle_between_walls(2));
        assert!(b.departing_vehicle(1).is_none());
        assert!(b.bunker_vehicle(1).is_none());
        assert!(!b.is_carried(2));
    }

    #[test]
    fn grinder_consumes_and_refunds_player() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
            ],
            open(6, 3),
        );
        b.set_economy(1000);
        assert!(b.configure_quarters(
            1,
            Quarters {
                grinding: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_quarters(
            2,
            Quarters {
                refund: 50,
                ..Quarters::default()
            },
        ));
        assert!(b.enter(&[2], 1, BuildingUse::Grinder));
        b.tick_entries();
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp <= 0));
        assert_eq!(b.credits(), 1050);
        assert_eq!(b.quarters(1).unwrap().facility_start, Some(b.tick_count()));
        assert_eq!(
            b.building_pulses(),
            &[BuildingPulse::Recycled {
                actor: 2,
                side: SIDE_PLAYER,
                refund: 50,
                grinding: true,
            }]
        );
    }

    #[test]
    fn recycling_consumes_only_aboard_passengers_and_emits_one_arrival() {
        let mut b = Battle::new(
            8,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
                u(4, SIDE_PLAYER, KIND_BASE, 2, 2),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(6, SIDE_PLAYER, KIND_TANK, 4, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 4),
            ],
            open(8, 5),
        );
        b.set_campaign(true);
        b.set_economy(1000);
        for (id, refund) in [(1, 100), (2, 75), (3, 500), (5, 40)] {
            assert!(b.configure_quarters(
                id,
                Quarters {
                    refund,
                    ..Default::default()
                }
            ));
        }
        assert!(b.configure_quarters(
            4,
            Quarters {
                grinding: true,
                ..Default::default()
            }
        ));
        assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
        assert!(b.board(&[(5, 1)], 6, 5, 1));
        assert!(b.enter(&[3], 4, BuildingUse::Grinder));
        assert_eq!(b.credits(), 1675);
        assert!(!b.enter(&[3], 4, BuildingUse::Grinder));
        assert_eq!(b.cargo_count(3), 0);
        assert_eq!(b.cargo_count(6), 1);
        assert!(matches!(
            b.facility_cues(),
            [crate::battle::FacilityCue::Recycled {
                tick: 0,
                building: 4,
                actor: 3,
                grinding: true,
                x: 1,
                y: 2,
                ..
            }]
        ));
        b.tick();
        assert_eq!(b.facility_cues().len(), 1);
        b.tick();
        assert!(b.facility_cues().is_empty());
        assert!(!b.units().iter().any(|u| u.id <= 3));
        assert!(b.is_carried(5));
    }

    #[test]
    fn walking_recycle_waits_for_contact_and_cancellation_restores_occupancy() {
        use crate::battle::{LocomotorKind, UnitSpec};
        for cancel in [false, true] {
            let mut b = Battle::new(
                9,
                7,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                    u(2, SIDE_PLAYER, KIND_BASE, 4, 3),
                    u(3, SIDE_ENEMY, KIND_BASE, 8, 6),
                ],
                open(9, 7),
            );
            b.set_campaign(true);
            b.set_economy(100);
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 100,
                    targets: 0,
                    range_256: 0,
                    damage: 0,
                    rof: 0,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_locomotor(1, LocomotorKind::Foot));
            assert!(b.configure_motion(1, 100));
            assert!(b.reserve_structure(2, 2, 2));
            assert!(b.configure_quarters(
                1,
                Quarters {
                    refund: 25,
                    ..Default::default()
                }
            ));
            assert!(b.configure_quarters(
                2,
                Quarters {
                    cloning: true,
                    ..Default::default()
                }
            ));
            assert!(b.facility_kind(2).is_none());
            assert!(!b.enter(&[1], 2, BuildingUse::Grinder));
            b.set_clone_recycling(true);
            assert_eq!(b.facility_kind(2), Some(BuildingUse::Grinder));
            assert!(b.enter(&[1], 2, BuildingUse::Grinder));
            b.tick();
            assert!(b.facility_cues().is_empty());
            assert_eq!(b.credits(), 100);
            if cancel {
                b.move_to(&[1], 2, 1);
            }
            for _ in 0..80 {
                b.tick();
                if !b.facility_cues().is_empty() {
                    break;
                }
            }
            assert_eq!(b.credits(), if cancel { 100 } else { 125 });
            assert_eq!(b.index_of(1).is_some(), cancel);
            assert!(b.quarters(2).unwrap().facility_start.is_none());
            if !cancel {
                assert!(matches!(
                    b.facility_cues(),
                    [crate::battle::FacilityCue::Recycled {
                        actor: 1,
                        grinding: false,
                        x: 4,
                        ..
                    }]
                ));
            }
            assert_eq!(b.entry_destination(1), None);
            assert!(!b.spawn_cell_open(4, 3, MOBILITY_LAND));
        }
    }

    #[test]
    fn hospital_heals_after_delay_then_exits() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 3, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
            ],
            open(8, 4),
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                hospital: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_lift(1, 1, 1, 1));
        let ui = b.index_of(2).unwrap();
        let max = b.unit_max_hp(ui);
        b.units[ui].hp = max / 2;
        assert!(b.enter(&[2], 1, BuildingUse::Hospital));
        b.tick_entries();
        assert!(b.is_carried(2));
        for _ in 0..HOSPITAL_HEAL_TICKS {
            b.tick = b.tick.saturating_add(1);
            b.tick_entries();
        }
        assert!(!b.is_carried(2));
        let ui = b.index_of(2).unwrap();
        assert_eq!(b.units[ui].hp, max);
    }

    #[test]
    fn building_death_clears_pending_approach() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 6, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 9, 3),
            ],
            open(10, 4),
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                grinding: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_quarters(
            2,
            Quarters {
                refund: 10,
                ..Quarters::default()
            },
        ));
        assert!(b.enter(&[2], 1, BuildingUse::Grinder));
        assert!(!b.entries.pending.is_empty());
        let bi = b.index_of(1).unwrap();
        b.units[bi].hp = 0;
        b.clear_entries_for_building(1);
        b.cull_dead();
        assert!(b.entries.pending.is_empty());
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
    }

    /// Distant approach must survive tick validation (own pending seat is not a cancel).
    #[test]
    fn remote_enter_keeps_pending_through_ticks() {
        let mut b = Battle::new(
            12,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 9, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 11, 3),
            ],
            open(12, 4),
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                grinding: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_quarters(
            2,
            Quarters {
                refund: 25,
                ..Quarters::default()
            },
        ));
        assert!(b.enter(&[2], 1, BuildingUse::Grinder));
        assert_eq!(b.entries.pending.len(), 1, "far unit reserves approach");
        for _ in 0..3 {
            b.tick_entries();
            assert_eq!(
                b.entries.pending.len(),
                1,
                "own queue must not cancel remote approach"
            );
            assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        }
    }

    /// Timer heal applies even when every perimeter cell is occupied; patient stays cargo.
    #[test]
    fn hospital_keeps_heal_when_exit_blocked() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
            ],
            open(5, 3),
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                hospital: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_lift(1, 1, 1, 1));
        let ui = b.index_of(2).unwrap();
        let max = b.unit_max_hp(ui);
        b.units[ui].hp = max / 2;
        assert!(b.enter(&[2], 1, BuildingUse::Hospital));
        b.tick_entries();
        assert!(b.is_carried(2));
        // Fill every perimeter cell so evacuate cannot place the patient.
        let blockers = [
            (1, 0),
            (2, 0),
            (3, 0),
            (1, 1),
            (3, 1),
            (1, 2),
            (2, 2),
            (3, 2),
        ];
        let mut next_id = 10u32;
        for &(x, y) in &blockers {
            assert!(b.reinforce(u(next_id, SIDE_PLAYER, KIND_INFANTRY, x, y)));
            next_id = next_id.saturating_add(1);
        }
        for _ in 0..HOSPITAL_HEAL_TICKS {
            b.tick = b.tick.saturating_add(1);
            b.tick_entries();
        }
        assert!(b.is_carried(2), "blocked exit keeps patient inside");
        let cargo_hp = b
            .passengers()
            .find(|(_, u)| u.id == 2)
            .map(|(_, u)| u.hp)
            .expect("patient still limbo");
        assert_eq!(cargo_hp, max, "heal retained while exit blocked");
        assert!(
            b.building_pulses()
                .iter()
                .any(|p| matches!(p, BuildingPulse::Healed { actor: 2, .. })),
            "heal pulse fires once even without exit"
        );
        assert_eq!(b.entries.hospital.len(), 1, "job waits for a free cell");
    }

    #[test]
    fn absorber_preserves_the_indoor_destination_until_the_first_foundation_landing() {
        use crate::battle::{LocomotorKind, UnitSpec};
        let mut b = Battle::new(
            64,
            80,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 51, 67),
                u(2, SIDE_PLAYER, KIND_BASE, 53, 71),
                u(3, SIDE_ENEMY, KIND_BASE, 63, 79),
            ],
            open(64, 80),
        );
        b.set_campaign(true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_locomotor(1, LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        b.seed_infantry_spots(&[(1, 2)]);
        assert!(b.reserve_structure(2, 2, 2));
        assert!(b.configure_quarters(
            2,
            Quarters {
                infantry_absorb: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_lift(2, 2, 1, 1));
        assert!(b.enter(&[1], 2, BuildingUse::BioReactor));
        let mut path = Vec::new();
        for _ in 0..220 {
            b.tick();
            if b.is_carried(1) {
                break;
            }
            let walker = b.units[b.index_of(1).unwrap()];
            let at = (walker.x, walker.y);
            if path.last() != Some(&at) {
                path.push(at);
            }
            assert!(!b.combat_visuals().iter().any(|v| matches!(
                v.kind,
                crate::battle::CombatVisualKind::ReactorTransfer { .. }
            )));
        }
        assert_eq!(path, [(51, 68), (51, 69), (52, 70), (53, 71)]);
        assert!(b.is_carried(1));
        assert!(!b.spawn_cell_open(53, 71, MOBILITY_LAND));
        assert_eq!(
            b.combat_visuals()
                .iter()
                .filter(|v| matches!(
                    v.kind,
                    crate::battle::CombatVisualKind::ReactorTransfer { entering: true, .. }
                ))
                .count(),
            1
        );
    }

    fn busy_reactor() -> Battle {
        reactor_visits(&[])
    }

    fn reactor_visits(placements: &[(u32, u8)]) -> Battle {
        use crate::battle::{LocomotorKind, UnitSpec};
        let mut b = Battle::new(
            12,
            12,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 6),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 4),
                u(3, SIDE_PLAYER, KIND_BASE, 6, 6),
                u(4, SIDE_ENEMY, KIND_BASE, 11, 11),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            ],
            open(12, 12),
        );
        b.set_campaign(true);
        b.set_ground_move_ticks(14);
        b.set_ingress_ticks(14, 14);
        for id in [1, 2, 5] {
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 100,
                    targets: 0,
                    range_256: 0,
                    damage: 0,
                    rof: 0,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
            assert!(b.configure_locomotor(id, LocomotorKind::Foot));
            assert!(b.configure_motion(id, 100));
        }
        b.seed_infantry_spots(&[(1, 0), (2, 0), (5, 0)]);
        assert!(b.reserve_structure(3, 2, 2));
        assert!(b.configure_quarters(
            3,
            Quarters {
                infantry_absorb: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_lift(3, 2, 1, 1));
        if !placements.is_empty() {
            b.start_object_visits(placements);
        }
        b.tick = 32;
        assert!(b.enter(&[1], 3, BuildingUse::BioReactor));
        for _ in 0..30 {
            b.tick();
        }
        let before = b.scenario_rng.clone();
        assert!(b.enter(&[2], 3, BuildingUse::BioReactor));
        assert_eq!(b.scenario_rng, before);
        b
    }

    #[test]
    fn transfer_advances_past_the_shifted_slot_only_when_the_walker_leaves_play() {
        for (order, cancelled, displaced) in [
            ([1, 2, 5], false, Some(2)),
            ([2, 1, 5], false, Some(5)),
            ([1, 2, 5], true, None),
        ] {
            let mut b = reactor_visits(&order.map(|id| (id, 0)));
            for _ in 0..250 {
                let ui = b.index_of(1).unwrap();
                if b.agents[ui].move_cooldown == 1
                    && b.on_shelter_footprint(ui, b.index_of(3).unwrap())
                {
                    break;
                }
                b.tick();
            }
            let ui = b.index_of(1).unwrap();
            assert_eq!(b.agents[ui].move_cooldown, 1);
            if cancelled {
                b.cancel_entry(&[1]);
            }
            let before = [2, 5].map(|id| b.agents[b.index_of(id).unwrap()].move_cooldown);
            b.tick();
            assert_eq!(b.is_carried(1), !cancelled);
            for (id, remaining) in [2, 5].into_iter().zip(before) {
                assert_eq!(b.missed_contact_visit(id), Some(id) == displaced);
                if remaining > 1 {
                    let a = &b.agents[b.index_of(id).unwrap()];
                    assert_eq!(
                        a.move_cooldown,
                        remaining - u16::from(Some(id) != displaced)
                    );
                }
            }
            b.tick();
            assert!(b.entries.displaced.is_empty());
        }
    }

    #[test]
    fn busy_reactor_parks_the_next_walker_until_the_contact_is_free() {
        let mut b = busy_reactor();
        let i = b.index_of(2).unwrap();
        assert_eq!(b.agents[i].order, Order::Move { x: 8, y: 6 });
        assert_eq!(b.agents[i].maneuver, Maneuver::WalkMove);
        assert_eq!(b.agents[i].facility_ingress, None);
        assert_eq!(b.entry_destination(2), Some(3));
        assert_eq!(
            b.facility_room(b.index_of(3).unwrap(), BuildingUse::BioReactor),
            Some(0)
        );
        let mut transferred = 0;
        for _ in 0..300 {
            b.tick();
            transferred += b
                .combat_visuals()
                .iter()
                .filter(|v| {
                    matches!(
                        v.kind,
                        crate::battle::CombatVisualKind::ReactorTransfer { entering: true, .. }
                    )
                })
                .count();
            if b.is_carried(2) {
                break;
            }
            let i = b.index_of(2).unwrap();
            if !b.is_carried(1) {
                assert_eq!(b.agents[i].facility_ingress, None);
                assert!(!b.on_shelter_footprint(i, b.index_of(3).unwrap()));
            }
        }
        assert_eq!(b.cargo_count(3), 2);
        assert_eq!(transferred, 2);
        assert!(b.entries.pending.is_empty());
    }

    #[test]
    fn only_waiting_walkers_compete_in_roster_order_for_the_next_contact() {
        let mut b = busy_reactor();
        b.cancel_entry(&[1, 2]);
        assert!(b.configure_lift(3, 3, 1, 1));
        for id in [2, 5, 1] {
            assert!(b.enter(&[id], 3, BuildingUse::BioReactor));
        }
        assert_eq!(b.agents[b.index_of(2).unwrap()].facility_ingress, Some(3));
        assert!(b.entries.pending.iter().map(|p| p.unit).eq([2, 1, 5]));
    }

    #[test]
    fn cancelled_reactor_contact_hands_off_without_interrupting_a_stride() {
        let mut b = busy_reactor();
        b.tick();
        let i = b.index_of(2).unwrap();
        assert!(b.agents[i].move_cooldown > 0);
        let arrival = b.agents[i].motion.walk_arrival;
        b.cancel_entry(&[1]);
        b.tick_entries();
        assert_eq!(b.agents[i].facility_ingress, None);
        assert_eq!(b.agents[i].motion.walk_arrival, arrival);
        for _ in b.tick..arrival {
            b.tick();
        }
        assert_eq!(b.agents[i].facility_ingress, Some(3));
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
        assert_eq!(b.cargo_count(3), 0);
    }

    #[test]
    fn reactor_release_reserves_the_walk_on_exit_and_visits_guard_after_landing() {
        let mut b = busy_reactor();
        b.set_unload_ticks(14);
        for _ in 0..300 {
            if b.cargo_count(3) == 2 {
                break;
            }
            b.tick();
        }
        assert_eq!(b.cargo_count(3), 2);
        assert!(b.exit_building(3));
        let mut release_at = b.tick + 1;
        let mut landings = Vec::new();
        for id in [2, 1] {
            while b.tick < release_at {
                assert!(b.is_carried(id));
                b.tick();
            }
            let i = b.index_of(id).unwrap();
            let u = b.units[i];
            assert_eq!((u.x, u.y), (4, 8));
            assert_eq!(b.agents[i].maneuver, Maneuver::WalkMove);
            assert_eq!(b.agents[i].order, Order::Move { x: u.x, y: u.y });
            let ([x, y, _], _) = b.surface_position(id).unwrap();
            assert_eq!(((x + 128) / 256, (y + 128) / 256), (5, 7));
            let spot = b.unit_sub_cell(id).unwrap();
            assert_eq!(b.occ_subs.sub_slots(u.x, u.y).unwrap().get(spot), Some(id));
            let duration = b.stride_ticks(id);
            assert!(duration > 1);
            assert_eq!(b.stride_age(id), 0);
            let arrival = release_at + u32::from(duration);
            assert_eq!(b.agents[i].motion.walk_arrival, arrival);
            landings.push((arrival, id, spot));
            b.scenario_ground_guard(id, 26);
            if id == 2 {
                release_at = b.entries.unloading[0].next;
                assert!(release_at < arrival);
            }
            let next = b.walk_samples(i)[1];
            b.tick();
            assert_eq!(b.stride_age(id), 1);
            assert_eq!(b.walk_samples(b.index_of(id).unwrap())[0], next);
        }
        assert_ne!(landings[0].2, landings[1].2);
        landings.sort_unstable();
        for (arrival, id, spot) in landings {
            while b.tick < arrival {
                b.tick();
            }
            let i = b.index_of(id).unwrap();
            assert_eq!(b.unit_sub_cell(id), Some(spot));
            assert_eq!(b.agents[i].order, Order::Idle);
            assert_eq!(b.agents[i].scan.visit, arrival + 1);
            b.tick();
            assert!((26..=28).contains(&(b.agents[i].scan.visit - b.tick)));
        }
    }

    #[test]
    fn reactor_unloads_only_the_head_then_walks_outward_and_sounds_once_per_transfer() {
        use crate::battle::CombatVisualKind;
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 4, 3),
                u(3, SIDE_PLAYER, KIND_BASE, 4, 4),
                u(4, SIDE_ENEMY, KIND_BASE, 9, 9),
            ],
            open(10, 10),
        );
        assert!(b.reserve_structure(3, 2, 2));
        assert!(b.configure_quarters(
            3,
            Quarters {
                infantry_absorb: true,
                ..Default::default()
            }
        ));
        assert!(b.configure_lift(3, 5, 1, 1));
        b.set_unload_ticks(10);
        assert!(b.enter(&[1, 2], 3, BuildingUse::BioReactor));
        assert_eq!(b.cargo_count(3), 2);
        assert!(b.exit_building(3));
        assert!(b.exit_building(3));
        b.tick_entries();
        assert_eq!(b.cargo_count(3), 1);
        assert!(b.is_carried(1));
        let i = b.index_of(2).unwrap();
        assert_eq!((b.units[i].x, b.units[i].y), (3, 5));
        assert!(matches!(b.agents[i].order, Order::Move { x: 2, y: 6 }));
        let next = b.entries.unloading[0].next;
        assert!((10..=12).contains(&next));
        b.tick = next - 1;
        b.tick_entries();
        assert_eq!(b.cargo_count(3), 1);
        b.tick = next;
        b.tick_entries();
        assert_eq!(b.cargo_count(3), 0);
        let transfers = b
            .combat_visuals()
            .iter()
            .filter_map(|event| match event.kind {
                CombatVisualKind::ReactorTransfer { entering, .. } => Some(entering),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(transfers, [true, true, false, false]);
        assert!(b.entries.unloading.is_empty());
    }

    /// Bio-reactor exit unloads cargo and drops leftover hospital rows for that carrier.
    #[test]
    fn bio_reactor_exit_clears_cargo() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 3, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
            ],
            open(8, 4),
        );
        assert!(b.configure_quarters(
            1,
            Quarters {
                infantry_absorb: true,
                ..Quarters::default()
            },
        ));
        assert!(b.configure_lift(1, 2, 1, 1));
        assert!(b.enter(&[2], 1, BuildingUse::BioReactor));
        b.tick_entries();
        assert!(b.is_carried(2));
        assert!(b.exit_building(1));
        assert!(b.is_carried(2), "the command queues an unload mission");
        b.tick_entries();
        assert!(!b.is_carried(2), "exit clears bio cargo");
        assert!(b.entries.hospital.is_empty());
    }
}
