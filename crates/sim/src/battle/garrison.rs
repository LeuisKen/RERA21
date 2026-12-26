//! Building garrison: approach edge, walk into footprint, embark into cargo,
//! evacuate, occupy-fire rotation.
//! Parent owns `Agent::{quarters,garrison_target}`, tick / fire wiring, and SIDE_NEUTRAL.
//! Approach Move targets the near perimeter; scaled movers then step onto
//! the target footprint (ignoring only that shelter) before embark. Unbound
//! (`motion.scale == 0`) keeps the legacy adjacent-embark contract.
//! [`Battle::garrison_display_cell`] exposes the shelter interior for UI order lines.
//! Reuses engineer footprint BFS and transport cargo; no transport-internal access.
//!
//! Normal unload reserves walkable infantry slots around a shared threshold.
//! All available occupants start a stride together. Urgent exits use the perimeter.

mod door;

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{
    Ballistics, Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_ALLY,
    SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, UnitSpec, WeaponSpec, chebyshev, maneuvers::Maneuver,
};

/// First arrival or last departure. Preserve the owning house before a
/// civilian building reverts and the position before an infantryman embarks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GarrisonCue {
    pub tick: u32,
    pub building: u32,
    pub side: u8,
    pub entering: bool,
    pub x: i32,
    pub y: i32,
}

/// Snapshot the entrant's position before consumption removes its unit row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FacilityCue {
    Garrison(GarrisonCue),
    Recycled {
        tick: u32,
        building: u32,
        actor: u32,
        source: Option<u16>,
        side: u8,
        x: i32,
        y: i32,
        grinding: bool,
    },
    /// An engineer brought a building back to full strength.
    Repaired {
        building: u32,
        side: u8,
        x: i32,
        y: i32,
    },
    /// A service pad started on a vehicle, or applied its last step.
    Serviced {
        tick: u32,
        building: u32,
        side: u8,
        x: i32,
        y: i32,
        finished: bool,
    },
}

impl Battle {
    pub fn facility_cues(&self) -> &[FacilityCue] {
        &self.facility_cues
    }

    pub fn clear_facility_cues(&mut self) {
        self.settled_facilities = 0;
        self.facility_cues.clear();
    }

    pub fn drain_garrison_cues(&mut self) -> impl Iterator<Item = GarrisonCue> + '_ {
        self.settled_facilities = 0;
        self.facility_cues.drain(..).filter_map(|cue| match cue {
            FacilityCue::Garrison(garrison) => Some(garrison),
            FacilityCue::Recycled { .. }
            | FacilityCue::Repaired { .. }
            | FacilityCue::Serviced { .. } => None,
        })
    }
}

/// Sentinel: shelter has not recorded a claim-side yet.
const CLAIM_UNSET: u8 = 0xFF;

/// Per-techno garrison / facility / occupier profile bound via [`Battle::configure_quarters`].
///
/// Capacity>0 marks a shelter. Zero-capacity rows still carry facility admission
/// flags (hospital, grinding, bunker, absorb, repairable, spyable) and unit-side
/// marks (occupier, infiltrate, bunkerable, refund).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Quarters {
    pub capacity: u8,
    pub can_fire: bool,
    /// Use the building's own weapon slot for occupied fire reports.
    pub building_reports: bool,
    /// Current physical seat and the count used by the shared reload clock.
    pub firing_port: u8,
    pub firing_count: u8,
    pub occupy_rof_1000: u32,
    /// Length of a building's animated pre-fire sequence, in simulation steps.
    pub delayed_fire: u16,
    pub red_percent: u8,
    pub occupier: bool,
    pub weapon: Option<WeaponSpec>,
    pub ballistics: Ballistics,
    /// `TechLevel=-1` map shelter: auto-evac at ConditionRed; empty → civilian.
    pub map_garrison: bool,
    /// Side recorded when an empty shelter was first claimed (`CLAIM_UNSET` if none).
    pub claim_side: u8,
    /// Mission house bound to the building at that moment, with its side.
    pub claim_house: Option<(u32, u8)>,
    /// Earliest tick for a pending evacuation, including blocked-door retries.
    pub evac_at: Option<u32>,
    /// A pending sale closes the door independently of construction policy.
    pub sale_pending: bool,
    /// Building can be repaired by an engineer or the paid repair tool.
    pub repairable: bool,
    /// ClickRepairable further restricts only the paid repair tool.
    pub click_repairable: bool,
    /// Building has an UndeploysInto link to a vehicle type.
    pub undeploys_to_vehicle: bool,
    /// Engineers restore a nearby broken span instead of healing this building.
    pub bridge_repair_hut: bool,
    /// An idle vehicle must leave the footprint of a newly restored high span.
    pub too_big_to_fit_under_bridge: bool,
    /// Building accepts spy infiltrate (`Spyable=yes`).
    pub spyable: bool,
    /// Infantry hospital enter / heal (`Hospital=yes`).
    pub hospital: bool,
    /// Grinder / recycle plant (`Grinding=yes`).
    pub grinding: bool,
    /// Start tick of the recycling, wall lift or wall retraction animation.
    pub facility_start: Option<u32>,
    /// When the building can observe the last unload for its active layer.
    pub empty_layer_at: Option<u32>,
    /// Cloning vat recycle of infantry (`Cloning=yes`).
    pub cloning: bool,
    /// Tank bunker building (`Bunker=yes`).
    pub bunker: bool,
    /// The installed vehicle and its building stay on the active roster.
    pub berth_partner: Option<u32>,
    /// Presentation partner during the wall lift. No combat or order privileges yet.
    pub raising_with: Option<u32>,
    /// Bio reactor / absorb building accepts infantry (`InfantryAbsorb=yes`).
    pub infantry_absorb: bool,
    /// Absorb building accepts vehicles (`UnitAbsorb=yes`).
    pub unit_absorb: bool,
    /// Spy infantry (`Infiltrate=yes`).
    pub infiltrate: bool,
    /// Vehicle may enter a tank bunker (`Bunkerable=yes`).
    pub bunkerable: bool,
    /// Recycle refund credits for this unit (caller-bound sell value).
    pub refund: u32,
}

impl Default for Quarters {
    fn default() -> Self {
        Self {
            capacity: 0,
            can_fire: false,
            building_reports: false,
            firing_port: 0,
            firing_count: 0,
            occupy_rof_1000: 1000,
            delayed_fire: 0,
            red_percent: 0,
            occupier: false,
            weapon: None,
            ballistics: Ballistics::default(),
            map_garrison: false,
            claim_side: CLAIM_UNSET,
            claim_house: None,
            evac_at: None,
            sale_pending: false,
            repairable: false,
            click_repairable: true,
            undeploys_to_vehicle: false,
            bridge_repair_hut: false,
            too_big_to_fit_under_bridge: false,
            spyable: false,
            hospital: false,
            grinding: false,
            facility_start: None,
            empty_layer_at: None,
            cloning: false,
            bunker: false,
            berth_partner: None,
            raising_with: None,
            infantry_absorb: false,
            unit_absorb: false,
            infiltrate: false,
            bunkerable: false,
            refund: 0,
        }
    }
}

impl Battle {
    /// Bind quarters on a living unit. Always succeeds for a living id (defaults ok).
    /// Preserves in-progress [`Quarters::claim_side`] / [`Quarters::evac_at`] across rebinds.
    pub fn configure_quarters(&mut self, id: u32, mut quarters: Quarters) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if let Some(old) = self.agents[i].quarters.as_ref() {
            if old.infantry_absorb == quarters.infantry_absorb {
                quarters.empty_layer_at = old.empty_layer_at;
            }
            if old.grinding == quarters.grinding
                && old.bunker == quarters.bunker
                && old.infantry_absorb == quarters.infantry_absorb
            {
                quarters.facility_start = old.facility_start;
                quarters.berth_partner = old.berth_partner;
                quarters.raising_with = old.raising_with;
            }
            if old.capacity == quarters.capacity && old.can_fire == quarters.can_fire {
                quarters.firing_port = old.firing_port;
                quarters.firing_count = old.firing_count;
            }
            if old.claim_side != CLAIM_UNSET {
                quarters.claim_side = old.claim_side;
                quarters.claim_house = old.claim_house;
            }
            quarters.sale_pending = old.sale_pending;
            if old.evac_at.is_some() {
                quarters.evac_at = old.evac_at;
            }
        }
        if self.units[i].kind == KIND_BASE
            && self.agents[i].quarters.as_ref().is_some_and(|q| q.cloning) != quarters.cloning
        {
            if quarters.cloning {
                self.entries.cloning_sites.push(id);
            } else {
                self.entries.cloning_sites.retain(|&site| site != id);
            }
        }
        if let Some(slot) = self.agents[i].quarters.as_mut() {
            **slot = quarters;
        } else {
            self.agents[i].quarters = Some(Box::new(quarters));
        }
        true
    }

    /// Production visits only registered sites. An exit can append infantry
    /// without invalidating the site cursor or borrowing the roster.
    pub fn next_cloning_site(&self, side: u8, cursor: &mut usize) -> Option<super::Unit> {
        while let Some(&id) = self.entries.cloning_sites.get(*cursor) {
            *cursor += 1;
            let Some(i) = self.index_of(id) else { continue };
            let u = self.units[i];
            if u.hp > 0
                && u.side == side
                && u.kind == KIND_BASE
                && self.agents[i].quarters.as_ref().is_some_and(|q| q.cloning)
            {
                return Some(u);
            }
        }
        None
    }

    /// Read-only quarters snapshot for a living unit (facility / shelter marks).
    pub fn quarters(&self, id: u32) -> Option<Quarters> {
        let i = self.index_of(id)?;
        if self.units[i].hp <= 0 {
            return None;
        }
        self.agents
            .get(i)
            .and_then(|a| a.quarters.as_ref().map(|q| **q))
    }

    /// Read-only admission: shelter / capacity / first-occupant / control (no pathing).
    ///
    /// Path reachability still gates [`Self::garrison`] via engineer BFS scratch.
    pub fn can_garrison(&self, ids: &[u32], target: u32) -> bool {
        self.garrison_admission(ids, target).is_some()
    }

    /// Order living player occupier infantry into a neutral / player shelter.
    /// Whole-batch validation (capacity includes cargo + reservations); no partial mutate.
    pub fn garrison(&mut self, ids: &[u32], target: u32) -> bool {
        let Some(batch) = self.garrison_admission(ids, target) else {
            return false;
        };
        self.commit_garrison_batch(&batch, target, false)
    }

    /// Read-only structural admission for campaign script enter (action 64).
    ///
    /// Allows any combatant side. Does **not** relax [`Self::can_garrison`] /
    /// [`Self::garrison`] player authorization. House / passive ownership is
    /// checked by the script layer via `owner_by_unit` before issuing.
    pub fn script_garrison_ok(&self, id: u32, target: u32) -> bool {
        self.script_garrison_admission(id, target).is_some()
    }

    /// Campaign script: order one living occupier into a shelter (walk-in, no teleport).
    ///
    /// Non-player sides may enter when structural admission passes. Player
    /// [`Self::garrison`] / [`Self::can_garrison`] stay player-gated.
    pub fn script_garrison(&mut self, id: u32, target: u32) -> bool {
        if !self.campaign || self.winner.is_some() {
            return false;
        }
        let Some(uid) = self.script_garrison_admission(id, target) else {
            return false;
        };
        self.commit_garrison_batch(&[uid], target, true)
    }

    /// Pending garrison approach target for `id`, if any.
    pub fn garrison_target_of(&self, id: u32) -> Option<u32> {
        self.index_of(id)
            .and_then(|i| self.agents.get(i))
            .and_then(|a| a.garrison_target)
    }

    /// Display aim for a pending player garrison approach: shelter interior center.
    ///
    /// Actual [`Order::Move`] may still point at a perimeter cell
    /// during approach, or at the interior during scaled Move-Inside. Embark
    /// waits until the unit stands on the target footprint (scaled) or, when
    /// motion is unbound, still fires from any adjacent edge. UI overlays should
    /// use this cell so multi-unit lines converge on the visible building
    /// interior instead of edge scatter. Returns `None` when ended, non-player,
    /// dead, no pending approach, or the shelter is missing / dead.
    pub fn garrison_display_cell(&self, id: u32) -> Option<(i32, i32)> {
        if self.winner.is_some() {
            return None;
        }
        let ui = self.index_of(id)?;
        let u = self.units[ui];
        if u.side != SIDE_PLAYER || u.hp <= 0 {
            return None;
        }
        let target = self.agents.get(ui)?.garrison_target?;
        let ti = self.index_of(target)?;
        if self.units[ti].hp <= 0 || !self.is_shelter_unit(ti) {
            return None;
        }
        Some(self.shelter_center_cell(ti))
    }

    pub fn drain_shelter_exits(&mut self) -> impl Iterator<Item = (u32, i32, i32)> + '_ {
        self.transport.exits.drain(..)
    }

    /// A player command can release the entire garrison on the command tick.
    pub fn begin_shelter_exit(&mut self, id: u32) -> bool {
        if !self.evacuate(id) {
            return false;
        }
        if let Some(i) = self.index_of(id)
            && self.agents[i].quarters.as_ref().and_then(|q| q.evac_at) == Some(self.tick)
        {
            self.release_garrison(id, false);
        }
        true
    }

    /// Schedule an evacuation. Only occupants without a legal exit must wait.
    pub fn evacuate(&mut self, id: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ti) = self.index_of(id) else {
            return false;
        };
        if !self.is_shelter_unit(ti) || self.units[ti].side != SIDE_PLAYER {
            return false;
        }
        if self.shelter_cargo_count(id) == 0 {
            return false;
        }
        self.arm_door_evacuate(ti);
        true
    }

    /// Scripted arm of normal door evacuate by id. Campaign only; no-op when ended.
    ///
    /// Same evacuation path as player evacuate. Only living shelters with cargo are
    /// armed; vehicle transports are ignored. Ids are sorted and deduped.
    pub fn scenario_evict(&mut self, ids: &[u32]) -> Vec<u32> {
        if !self.campaign || self.winner.is_some() || ids.is_empty() {
            return Vec::new();
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp <= 0 || !self.is_shelter_unit(i) {
                continue;
            }
            if self.shelter_cargo_count(id) == 0 {
                continue;
            }
            self.order_ids.push(id);
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        let batch = core::mem::take(&mut self.order_ids);
        let mut out = Vec::with_capacity(batch.len());
        for &id in &batch {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp <= 0 || !self.is_shelter_unit(i) {
                continue;
            }
            if self.shelter_cargo_count(id) == 0 {
                continue;
            }
            self.arm_door_evacuate(i);
            out.push(id);
        }
        out
    }

    /// Occupation of a civilian site transfers control but never makes it an asset.
    /// A faction fortification remains the owner's property even while occupied.
    pub fn is_temporary_garrison(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|i| self.temporary_garrison_at(i))
    }

    pub(super) fn temporary_garrison_at(&self, i: usize) -> bool {
        self.agents[i]
            .quarters
            .as_deref()
            .is_some_and(|q| q.capacity > 0 && (q.map_garrison || q.claim_side == SIDE_NEUTRAL))
    }

    pub fn set_garrison_sale_pending(&mut self, id: u32, pending: bool) {
        if let Some(i) = self.index_of(id)
            && let Some(q) = self.agents[i].quarters.as_deref_mut()
        {
            q.sale_pending = pending;
        }
    }

    fn garrison_sale_pending(&self, i: usize) -> bool {
        self.agents[i]
            .quarters
            .as_deref()
            .is_some_and(|q| q.sale_pending)
    }

    /// Sale releases everyone from a common door, including a lone occupant.
    /// Keep the exit armed if no legal step is available on the first visit.
    pub(super) fn release_sold_garrison(&mut self, carrier: u32) -> bool {
        let Some(i) = self.index_of(carrier) else {
            return false;
        };
        if !self.is_shelter_unit(i) || self.shelter_cargo_count(carrier) == 0 {
            return false;
        }
        self.arm_door_evacuate(i);
        self.release_garrison(carrier, true);
        true
    }

    /// Whether `id` is a living capacity>0 base with quarters (neutral or occupied).
    pub fn is_shelter(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) => self.is_shelter_unit(i),
            None => false,
        }
    }

    /// Script-issued approaches can belong to a non-player house. Infantry of
    /// the computer walks up to a full building and turns away at the door.
    /// TODO(compat): exact house identity is checked only at script issue.
    pub(super) fn pending_shelter(&self, ui: usize, target: u32) -> Option<usize> {
        let ti = self.index_of(target)?;
        let side = self.units[ui].side;
        let capacity = u32::from(self.agents[ti].quarters.as_ref()?.capacity);
        (self.script_occupant_ok(ui)
            && self.shelter_structure_ok(ti)
            && self.shelter_side_permits(ti, side)
            && self.shelter_accepts_side(target, side)
            && (self.computer_controlled(ui) || self.shelter_cargo_count(target) < capacity))
            .then_some(ti)
    }

    /// Walking destinations are claimed at stride start; passengers only
    /// transfer into cargo on landing. Count these claims from the building's
    /// local spots so interruption, death and retargeting release them without
    /// a separate reservation table. Distant approaches have no priority.
    pub(super) fn wait_for_shelter_seat(&self, ui: usize, target: u32) -> bool {
        let Some(ti) = self.index_of(target) else {
            return true;
        };
        if !self.adjacent_to_capture_target(ui, ti) || self.on_shelter_footprint(ui, ti) {
            return false;
        }
        if self.pending_shelter(ui, target).is_none() {
            return true;
        }
        !self.shelter_seat_free(ui, ti)
    }

    fn shelter_full(&self, ti: usize) -> bool {
        self.agents[ti]
            .quarters
            .as_ref()
            .is_none_or(|q| self.shelter_cargo_count(self.units[ti].id) >= u32::from(q.capacity))
    }

    fn shelter_seat_free(&self, ui: usize, ti: usize) -> bool {
        let Some(quarters) = self.agents[ti].quarters.as_ref() else {
            return false;
        };
        let shelter = self.units[ti];
        let capacity = u32::from(quarters.capacity);
        let mut taken = self.shelter_cargo_count(shelter.id);
        if taken >= capacity {
            return false;
        }
        let (x, y, w, h) = self.shelter_footprint(ti);
        for cy in y..y + h {
            for cx in x..x + w {
                let Some(spots) = self.occ_subs.sub_slots(cx, cy) else {
                    continue;
                };
                for &id in spots.slots() {
                    if id == 0 {
                        continue;
                    }
                    let Some(other) = self.index_of(id) else {
                        continue;
                    };
                    let entrant = self.units[other];
                    if other == ui
                        || entrant.hp <= 0
                        || (entrant.x, entrant.y) != (cx, cy)
                        || self.agents[other].garrison_target != Some(shelter.id)
                    {
                        continue;
                    }
                    taken += 1;
                    if taken >= capacity || entrant.side != self.units[ui].side {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Approach / embark pending garrison orders; auto-evacuate TechLevel=-1 at/below red.
    pub(super) fn tick_garrisons(&mut self) {
        let mut ui = 0;
        while ui < self.units.len() {
            let Some(target) = self.agents[ui].garrison_target else {
                ui += 1;
                continue;
            };
            let Some(ti) = self.pending_shelter(ui, target) else {
                self.clear_garrison_at(ui);
                ui += 1;
                continue;
            };
            let occ_side = self.units[ui].side;
            let inside = self.on_shelter_footprint(ui, ti);
            if !inside && !self.adjacent_to_capture_target(ui, ti) {
                self.ensure_occupancy();
                if self.capture_move_still_valid(ui, ti) {
                    ui += 1;
                    continue;
                }
                if let Some((x, y)) = self.ingress_approach_cell(ui, ti) {
                    match self.agents[ui].order {
                        Order::Move { x: ox, y: oy } if ox == x && oy == y => {}
                        _ => {
                            self.agents[ui].order = Order::Move { x, y };
                            self.agents[ui].retaliate = false;
                        }
                    }
                } else {
                    self.clear_garrison_at(ui);
                }
                ui += 1;
                continue;
            }
            if self.shelter_full(ti) {
                self.step_off_building(ui, ti);
                ui += 1;
                continue;
            }
            if !inside && self.building_uses_ingress(ui) {
                // Adjacent with bound motion: finish edge stride, then walk inside.
                let (cx, cy) = self.entry_goal(ti);
                match self.agents[ui].order {
                    Order::Move { x: ox, y: oy } if ox == cx && oy == cy => {}
                    _ => {
                        self.agents[ui].order = Order::Move { x: cx, y: cy };
                        self.agents[ui].retaliate = false;
                    }
                }
                ui += 1;
                continue;
            }
            // Scaled ingress: stay visible through the landing stride before embark.
            if inside && self.building_uses_ingress(ui) && self.agents[ui].move_cooldown > 0 {
                self.agents[ui].order = Order::Idle;
                ui += 1;
                continue;
            }
            // An unscaled arrival must not take a seat already claimed
            // by a walker on its final stride.
            if !inside && !self.shelter_seat_free(ui, ti) {
                ui += 1;
                continue;
            }
            // Inside footprint (stride done), or unbound adjacent embark (scale==0).
            let was_empty = self.shelter_cargo_count(target) == 0;
            let prior_side = self.units[ti].side;
            // Houses can place units and buildings on different sides. Moving
            // into a building of one's own house transfers nothing.
            let transfers = prior_side != occ_side && !self.same_owner(ui, ti);
            // Real garrison embark (not Full preload) — Enter once per occupant.
            let arriving = self.units[ui];
            let guest_house = self.controlling_house(ui);
            self.embark_at(ui, 1, target, true);
            // Roster shrank at `ui`; re-resolve building by id.
            if let Some(bi) = self.index_of(target) {
                if was_empty {
                    let prior_house = self.agents[bi].house;
                    if let Some(q) = self.agents[bi].quarters.as_mut()
                        && q.claim_side == CLAIM_UNSET
                    {
                        q.claim_side = prior_side;
                        q.claim_house = prior_house;
                    }
                    if transfers {
                        self.assign_side(bi, occ_side);
                        self.agents[bi].house = guest_house.map(|slot| (slot, occ_side));
                        self.lapse_errands(target);
                    }
                    self.facility_cues.push(FacilityCue::Garrison(GarrisonCue {
                        tick: self.tick,
                        building: target,
                        side: occ_side,
                        entering: true,
                        x: arriving.x,
                        y: arriving.y,
                    }));
                    // Permanent house flip only — same-owner first claim is silent.
                    if transfers {
                        self.set_auto_repair(target, false);
                        self.record_campaign_event(super::CampaignEvent::OwnerChanged {
                            id: target,
                        });
                    }
                }
                self.apply_occupy_fire(bi);
            }
            // Do not advance `ui`: next unit slid into this slot.
        }

        // TechLevel=-1 only: urgent auto-evac at/below ConditionRed.
        self.order_ids.clear();
        for i in 0..self.units.len() {
            if !self.is_shelter_unit(i) {
                continue;
            }
            if !self.agents[i]
                .quarters
                .as_ref()
                .is_some_and(|q| q.map_garrison)
            {
                continue;
            }
            if self.units[i].hp <= 0 || !self.at_or_below_red(i) {
                continue;
            }
            let id = self.units[i].id;
            if self.shelter_cargo_count(id) > 0 {
                self.order_ids.push(id);
            }
        }
        for n in 0..self.order_ids.len() {
            let id = self.order_ids[n];
            self.evacuate_shelter_burst(id);
        }

        // Normal door exits (player / script arm).
        self.tick_door_evacuations();
    }

    /// Clear `garrison_target` for the listed unit ids.
    pub(super) fn cancel_garrison(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        for &id in ids {
            if let Some(ui) = self.index_of(id)
                && self.agents[ui].garrison_target.is_some()
            {
                self.clear_garrison_at(ui);
            }
        }
    }

    /// Advance only a successful release. Keeping the physical cargo stable
    /// preserves seat identity, exit order and firing positions across volleys.
    pub(super) fn rotate_garrison(&mut self, ui: usize) {
        if ui >= self.units.len() {
            return;
        }
        if !self.is_shelter_unit(ui) {
            return;
        }
        if !self.agents[ui]
            .quarters
            .as_ref()
            .is_some_and(|q| q.can_fire)
        {
            return;
        }
        let Some(q) = self.agents[ui].quarters.as_mut() else {
            return;
        };
        if q.firing_count == 0 {
            return;
        }
        q.firing_port = (q.firing_port + 1) % q.firing_count;
        let seat = q.firing_port;
        self.bind_firing_port(ui, seat);
    }

    fn clear_garrison_at(&mut self, ui: usize) {
        if ui >= self.agents.len() {
            return;
        }
        let target = self.agents[ui].garrison_target.take();
        self.agents[ui].ingress_visit = 0;
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.clear_maneuver(ui);
        // Interrupt mid Move-Inside: eject off the footprint so building / ring
        // occupancy is not left polluted by a cancelled entrant.
        if let Some(tid) = target
            && let Some(ti) = self.index_of(tid)
            && self.on_shelter_footprint(ui, ti)
        {
            self.eject_ingress_to_door(ui, ti);
        }
    }

    /// Bound motion (`scale > 0`) uses Move-Inside before embark.
    #[inline]
    pub(super) fn building_uses_ingress(&self, ui: usize) -> bool {
        self.ingress_target(ui).is_some()
    }

    fn ingress_target(&self, ui: usize) -> Option<u32> {
        let a = self.agents.get(ui)?;
        if a.motion.scale == 0 {
            return None;
        }
        a.garrison_target
            .or(a.engineer_target)
            .or(a.facility_ingress)
            .or_else(|| {
                let Order::Attack { target } = a.order else {
                    return None;
                };
                (self.demolition_delay(ui).is_some()
                    && self.is_walking_infantry(ui)
                    && self.index_of(target).is_some_and(|ti| self.c4_pair(ui, ti)))
                .then_some(target)
            })
    }

    /// True when unit cell lies on the shelter's reserved footprint (or 1×1 anchor).
    #[inline]
    pub(super) fn on_shelter_footprint(&self, ui: usize, ti: usize) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let (bx, by, w, h) = self.shelter_footprint(ti);
        let u = self.units[ui];
        u.x >= bx && u.y >= by && u.x < bx.saturating_add(w) && u.y < by.saturating_add(h)
    }

    #[inline]
    pub(super) fn cell_on_shelter(&self, ti: usize, x: i32, y: i32) -> bool {
        if ti >= self.units.len() {
            return false;
        }
        let (bx, by, w, h) = self.shelter_footprint(ti);
        x >= bx && y >= by && x < bx.saturating_add(w) && y < by.saturating_add(h)
    }

    /// Soft-stack preserve: mark belongs to this unit's garrison target building.
    #[inline]
    pub(super) fn building_ingress_covers_mark(&self, ui: usize, mark: u32) -> bool {
        if mark == 0 {
            return false;
        }
        let Some(target) = self.ingress_target(ui) else {
            return false;
        };
        let oi = (mark as usize).saturating_sub(1);
        self.units
            .get(oi)
            .is_some_and(|u| u.id == target && u.kind == KIND_BASE)
    }

    /// One ingress step toward the interior, ignoring only the target shelter.
    /// Other buildings and units still block. Used from [`Battle::resolve_movement`].
    pub(super) fn building_ingress_step(&self, ui: usize) -> Option<(i32, i32)> {
        let target = self.ingress_target(ui)?;
        let ti = self.index_of(target)?;
        let goal = match self.agents[ui].order {
            Order::Move { x, y } if !self.on_shelter_footprint(ui, ti) => (x, y),
            Order::Attack { target: id } if id == target => self.entry_goal(ti),
            _ => return None,
        };
        self.step_toward_interior(ui, ti, goal)
    }

    /// Allow a stride onto or across only the destination's foundation.
    pub(super) fn step_toward_interior(
        &self,
        ui: usize,
        ti: usize,
        (gx, gy): (i32, i32),
    ) -> Option<(i32, i32)> {
        if !self.cell_on_shelter(ti, gx, gy) || !self.adjacent_to_capture_target(ui, ti) {
            return None;
        }
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        if ux == gx && uy == gy {
            return None;
        }
        let uid = self.units[ui].id;
        let mode = self.agents[ui].mobility;
        let cur = (
            chebyshev(ux, uy, gx, gy),
            (gx - ux).abs().saturating_add((gy - uy).abs()),
        );
        let mut best: Option<((i32, i32), (i32, i32))> = None;
        // 8-neighbour: matches scaled foot routing once at the door.
        const DIRS: [(i32, i32); 8] = [
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (1, 1),
            (1, -1),
            (-1, 1),
            (-1, -1),
        ];
        for (dx, dy) in DIRS {
            let nx = ux.saturating_add(dx);
            let ny = uy.saturating_add(dy);
            if !self.terrain_passable(nx, ny, mode) {
                continue;
            }
            if !self.building_ingress_cell_ok(ti, nx, ny, uid, mode) {
                continue;
            }
            let key = (
                chebyshev(nx, ny, gx, gy),
                (gx - nx).abs().saturating_add((gy - ny).abs()),
            );
            if key >= cur {
                continue;
            }
            let better = match best {
                None => true,
                Some((bk, (bx, by))) => key < bk || (key == bk && (ny, nx) < (by, bx)),
            };
            if better {
                best = Some((key, (nx, ny)));
            }
        }
        best.map(|(_, p)| p)
    }

    fn building_ingress_cell_ok(&self, ti: usize, x: i32, y: i32, uid: u32, mode: u8) -> bool {
        let Some(c) = self.cell_index(x, y) else {
            return false;
        };
        let shelter_id = self.units[ti].id;
        if self.cell_on_shelter(ti, x, y) {
            let occ = self.layer_mark(c, mode);
            if occ == 0 {
                return true;
            }
            let oi = (occ as usize).saturating_sub(1);
            if oi >= self.units.len() {
                return false;
            }
            let id = self.units[oi].id;
            // Only self or the target shelter — never other buildings / peers.
            return id == uid || id == shelter_id;
        }
        // Off-footprint: ordinary passability (other buildings stay sealed).
        let occ = self.layer_mark(c, mode);
        if occ == 0 {
            return true;
        }
        let oi = (occ as usize).saturating_sub(1);
        oi < self.units.len() && self.units[oi].id == uid
    }

    /// Snap a cancelled / cleared entrant from the footprint onto the shared door.
    pub(super) fn eject_ingress_to_door(&mut self, ui: usize, ti: usize) {
        let (bx, by, w, h) = self.shelter_footprint(ti);
        let Some((dx, dy)) = door::shelter_door(self, bx, by, w, h) else {
            return;
        };
        if self.units[ui].x == dx && self.units[ui].y == dy {
            return;
        }
        let uid = self.units[ui].id;
        let mode = self.agents[ui].mobility;
        let mark = (ui as u32).saturating_add(1);
        let ox = self.units[ui].x;
        let oy = self.units[ui].y;
        let infantry = self.units[ui].kind == KIND_INFANTRY;
        if infantry {
            self.infantry_release_at(uid, ox, oy);
        }
        if let Some(f) = self.cell_index(ox, oy) {
            self.occ_vacate_ground(f, mode, mark);
        }
        // Prefer the shared door; if occupied by a non-infantry peer, stay put
        // after vacating (building mark restored via occ_covered).
        let door_ok = self.cell_index(dx, dy).is_some_and(|c| {
            let occ = self.layer_mark(c, mode);
            occ == 0 || occ == mark || self.mark_is_living_infantry(occ)
        });
        if !door_ok {
            // Restore onto a free ring cell if the door is sealed.
            if let Some((rx, ry)) = self.capture_approach_cell(ui, ti) {
                self.units[ui].x = rx;
                self.units[ui].y = ry;
            } else {
                self.units[ui].x = dx;
                self.units[ui].y = dy;
            }
        } else {
            self.units[ui].x = dx;
            self.units[ui].y = dy;
        }
        let nx = self.units[ui].x;
        let ny = self.units[ui].y;
        if let Some(t) = self.cell_index(nx, ny) {
            let cur = self.layer_mark(t, mode);
            if cur != 0 && cur != mark && self.mark_is_living_infantry(cur) {
                self.occ_covered.entry(t).or_insert(cur);
            }
            self.set_layer_mark(t, mode, mark);
        }
        if infantry {
            let _ = self.infantry_claim_at(uid, nx, ny, None);
        }
    }

    /// Check actual seats once per selection. A directed group may send
    /// more occupants than there are seats. The first arrivals take them.
    pub(super) fn shelter_open(&self, ti: usize) -> bool {
        let target = self.units[ti].id;
        self.shelter_structure_ok(ti)
            && self.shelter_side_permits(ti, SIDE_PLAYER)
            && self.shelter_accepts_side(target, SIDE_PLAYER)
            && self.agents[ti]
                .quarters
                .as_ref()
                .is_some_and(|q| self.shelter_cargo_count(target) < u32::from(q.capacity))
    }

    pub(super) fn approach_shelter(&mut self, id: u32, target: u32) -> bool {
        self.commit_garrison_batch(&[id], target, false)
    }

    /// Shared static admission for [`Self::can_garrison`] / [`Self::garrison`].
    /// Returns sorted unique applicant ids when the whole batch is legal.
    pub(super) fn garrison_admission(&self, ids: &[u32], target: u32) -> Option<Vec<u32>> {
        if self.winner.is_some() || ids.is_empty() {
            return None;
        }
        let ti = self.index_of(target)?;
        if !self.shelter_structure_ok(ti) {
            return None;
        }
        // Player path: only neutral / player shelters (same as prior side gate).
        if !self.shelter_side_permits(ti, SIDE_PLAYER) {
            return None;
        }
        let capacity = match self.agents[ti].quarters.as_ref() {
            Some(q) if q.capacity > 0 => u32::from(q.capacity),
            _ => return None,
        };

        let mut batch = Vec::with_capacity(ids.len());
        for &id in ids {
            batch.push(id);
        }
        batch.sort_unstable();
        batch.dedup();
        if batch.is_empty() {
            return None;
        }

        let cargo = self.shelter_cargo_count(target);
        let reserved = self.shelter_reserved_excluding(target, &batch);
        let need = batch.len() as u32;
        if cargo.saturating_add(reserved).saturating_add(need) > capacity {
            return None;
        }

        for &id in &batch {
            let ui = self.index_of(id)?;
            // Player authorization — not relaxed for script paths.
            if !self.garrison_occupant_ok(ui) {
                return None;
            }
            let occ_side = self.units[ui].side;
            if !self.shelter_accepts_side(target, occ_side) {
                return None;
            }
        }
        Some(batch)
    }

    /// Single-unit script admission (any combatant side). No House map here.
    pub(super) fn script_garrison_admission(&self, id: u32, target: u32) -> Option<u32> {
        let free = self.script_seats_free(id, target)?;
        (self.shelter_reserved_excluding(target, &[id]) < free).then_some(id)
    }

    /// Whether a team may send this infantryman inside: into a civilian building
    /// or one of its own house, while a seat is free. Who comes too late finds
    /// out at the door.
    pub fn script_shelter_open(&self, id: u32, target: u32) -> bool {
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        (self.same_owner(ui, ti) || self.passive_owner(ti))
            && self.script_seats_free(id, target).is_some()
    }

    /// Send a member of a team inside. One that is already on its way walks on.
    pub fn script_enter_shelter(&mut self, id: u32, target: u32) -> bool {
        self.garrison_target_of(id) == Some(target)
            || (self.script_shelter_open(id, target)
                && self.commit_garrison_batch(&[id], target, true))
    }

    /// Seats without an occupant, for an infantryman that may take one. Those
    /// on their way do not count.
    fn script_seats_free(&self, id: u32, target: u32) -> Option<u32> {
        if self.winner.is_some() {
            return None;
        }
        let ti = self.index_of(target)?;
        if !self.shelter_structure_ok(ti) {
            return None;
        }
        let capacity = match self.agents[ti].quarters.as_ref() {
            Some(q) if q.capacity > 0 => u32::from(q.capacity),
            _ => return None,
        };
        let ui = self.index_of(id)?;
        if !self.script_occupant_ok(ui) {
            return None;
        }
        let occ_side = self.units[ui].side;
        if !self.shelter_side_permits(ti, occ_side) {
            return None;
        }
        if !self.shelter_accepts_side(target, occ_side) {
            return None;
        }
        capacity
            .checked_sub(self.shelter_cargo_count(target))
            .filter(|&free| free > 0)
    }

    /// Commit approach / adjacent idle for a pre-validated batch (stable id order).
    pub(super) fn commit_garrison_batch(
        &mut self,
        batch: &[u32],
        target: u32,
        path_outside: bool,
    ) -> bool {
        self.ensure_occupancy();
        for &id in batch {
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            let Some(ti) = self.index_of(target) else {
                return false;
            };
            if !self.adjacent_to_capture_target(ui, ti)
                && self.ingress_approach_cell(ui, ti).is_none()
            {
                return false;
            }
        }

        self.cancel_boarding(batch);
        self.cancel_capture(batch);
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
            self.agents[ui].garrison_target = Some(target);
            self.begin_ingress(ui);
            self.agents[ui].retaliate = false;
            // Script approaches may leave the playable mask; player garrison does not.
            self.agents[ui].path_outside = path_outside;
            self.agents[ui].outside_source = super::MoveSource::Automatic;
            if self.on_shelter_footprint(ui, ti) {
                // Already inside: idle until tick embarks (same tick if called mid-frame).
                self.agents[ui].order = Order::Idle;
            } else if self.adjacent_to_capture_target(ui, ti) {
                if self.building_uses_ingress(ui) {
                    let (cx, cy) = self.entry_goal(ti);
                    self.agents[ui].order = Order::Move { x: cx, y: cy };
                } else {
                    // Unbound: idle; tick embarks on the adjacent edge.
                    self.agents[ui].order = Order::Idle;
                }
            } else if let Some((x, y)) = self.ingress_approach_cell(ui, ti) {
                self.agents[ui].order = Order::Move { x, y };
            } else {
                self.clear_garrison_at(ui);
            }
        }
        true
    }

    pub(super) fn is_shelter_unit(&self, ui: usize) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        if u.hp <= 0 || u.kind != KIND_BASE {
            return false;
        }
        self.agents[ui]
            .quarters
            .as_ref()
            .is_some_and(|q| q.capacity > 0)
    }

    /// Shelter structure gates shared by player, script, and arrival recheck.
    ///
    /// Sales close the door in every profile. Strict admission also requires
    /// completed construction and a playable footprint centre.
    fn shelter_structure_ok(&self, ti: usize) -> bool {
        if !self.is_shelter_unit(ti) {
            return false;
        }
        if self.at_or_below_red(ti) {
            return false;
        }
        if self.is_controlled(self.units[ti].id) || self.garrison_sale_pending(ti) {
            return false;
        }
        if self.strict_garrison {
            if self.building_up(ti) {
                return false;
            }
            let (cx, cy) = self.shelter_center_cell(ti);
            if !self.cell_playable(cx, cy) {
                return false;
            }
        }
        true
    }

    /// Footprint center cell: `anchor + floor(size/2 - 0.5)` = `(w-1)/2`, `(h-1)/2`.
    /// No reserved footprint → building anchor.
    fn shelter_center_cell(&self, ti: usize) -> (i32, i32) {
        let b = self.units[ti];
        match self.footprint(b.id) {
            Some(fp) => {
                let ox = fp.w.saturating_sub(1) / 2;
                let oy = fp.h.saturating_sub(1) / 2;
                (b.x.saturating_add(ox), b.y.saturating_add(oy))
            }
            None => (b.x, b.y),
        }
    }

    /// Neutral / multiplay-passive or same side as the occupant (House refined by scripts).
    fn shelter_side_permits(&self, ti: usize, occ_side: u8) -> bool {
        let side = self.units[ti].side;
        side == SIDE_NEUTRAL || side == occ_side
    }

    /// First living passenger side for `carrier`, if any.
    fn shelter_first_side(&self, carrier: u32) -> Option<u8> {
        self.passengers()
            .find(|(c, u)| *c == carrier && u.hp > 0)
            .map(|(_, u)| u.side)
    }

    /// Empty shelter accepts any legal owner; occupied requires matching first occupant.
    fn shelter_accepts_side(&self, carrier: u32, side: u8) -> bool {
        match self.shelter_first_side(carrier) {
            Some(first) => first == side,
            None => true,
        }
    }

    /// Player-only occupant gate for [`Self::can_garrison`] / [`Self::garrison`].
    pub(super) fn garrison_occupant_ok(&self, ui: usize) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        if self.units[ui].side != SIDE_PLAYER {
            return false;
        }
        self.script_occupant_ok(ui)
    }

    /// Occupier infantry of any combatant side (shared by script issue + tick).
    fn script_occupant_ok(&self, ui: usize) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        if !matches!(u.side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) && !self.ai_team_active(u.side) {
            return false;
        }
        if u.hp <= 0 || u.kind != KIND_INFANTRY {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY || self.agents[ui].motion.bridge_fall != 0 {
            return false;
        }
        if !self.agents[ui]
            .quarters
            .as_ref()
            .is_some_and(|q| q.occupier)
        {
            return false;
        }
        if self.is_controlled(u.id) {
            return false;
        }
        if self.control_links().any(|(c, _)| c == u.id) {
            return false;
        }
        if self.is_carried(u.id) {
            return false;
        }
        true
    }

    pub(super) fn at_or_below_red(&self, ui: usize) -> bool {
        let red = match self.agents[ui].quarters.as_ref() {
            Some(q) => q.red_percent,
            None => return false,
        };
        let hp = self.units[ui].hp;
        let max = self.unit_max_hp(ui);
        if max <= 0 {
            return hp <= 0;
        }
        i64::from(hp).saturating_mul(100) <= i64::from(max).saturating_mul(i64::from(red))
    }

    pub(super) fn shelter_cargo_count(&self, carrier: u32) -> u32 {
        let mut n = 0u32;
        for (c, _) in self.passengers() {
            if c == carrier {
                n = n.saturating_add(1);
            }
        }
        n
    }

    fn shelter_reserved_excluding(&self, target: u32, skip: &[u32]) -> u32 {
        let mut n = 0u32;
        for i in 0..self.agents.len() {
            if self.agents[i].garrison_target != Some(target) {
                continue;
            }
            let id = self.units[i].id;
            if skip.binary_search(&id).is_ok() {
                continue;
            }
            n = n.saturating_add(1);
        }
        n
    }

    fn shelter_footprint(&self, ti: usize) -> (i32, i32, i32, i32) {
        let b = self.units[ti];
        match self.footprint(b.id) {
            Some(fp) => (b.x, b.y, fp.w.max(1), fp.h.max(1)),
            None => (b.x, b.y, 1, 1),
        }
    }

    fn arm_door_evacuate(&mut self, ti: usize) {
        if let Some(q) = self.agents[ti].quarters.as_mut()
            && q.evac_at.is_none()
        {
            q.evac_at = Some(self.tick);
        }
    }

    /// A blocked exit remains armed until ground space becomes available.
    fn tick_door_evacuations(&mut self) {
        self.order_ids.clear();
        for i in 0..self.units.len() {
            if !self.is_shelter_unit(i) {
                continue;
            }
            let Some(ready) = self.agents[i].quarters.as_ref().and_then(|q| q.evac_at) else {
                continue;
            };
            let id = self.units[i].id;
            if self.shelter_cargo_count(id) == 0 {
                // Armed but empty (raced with burst) — clear latch + restore owner.
                self.order_ids.push(id);
                continue;
            }
            if self.tick < ready {
                continue;
            }
            self.order_ids.push(id);
        }
        let batch = core::mem::take(&mut self.order_ids);
        for &id in &batch {
            let Some(ti) = self.index_of(id) else {
                continue;
            };
            if self.shelter_cargo_count(id) == 0 {
                self.finish_empty_shelter(ti);
                continue;
            }
            self.release_garrison(id, self.garrison_sale_pending(ti));
        }
        self.order_ids = batch;
        self.order_ids.clear();
    }

    fn release_garrison(&mut self, carrier: u32, selling: bool) {
        let Some(ti) = self.index_of(carrier) else {
            return;
        };
        let (bx, by, w, h) = self.shelter_footprint(ti);
        self.ensure_occupancy();
        let exit = if selling {
            door::first_free_ring(self, bx, by, w, h, MOBILITY_LAND)
        } else {
            door::shelter_door(self, bx, by, w, h)
                .filter(|&(x, y)| door::door_clear(self, x, y, MOBILITY_LAND))
        };
        let Some((dx, dy)) = exit else { return };
        let side = self.units[ti].side;
        let cargo = self.shelter_cargo_count(carrier);
        // Even one walking soldier starts at the threshold and clears it.
        // Unbound single-passenger scripts use the door as their final cell.
        let stride = selling
            || cargo > 1
            || self
                .transport
                .firing_occupant(carrier, 0)
                .is_some_and(|slot| self.transport.rider_combat(slot).1.motion.scale > 0);
        let Some(from) = self.cell_index(dx, dy) else {
            return;
        };
        for _ in 0..cargo {
            let Some(pid) = self.peek_passenger_id(carrier) else {
                break;
            };
            // The door is an origin, not a one-unit queue. Each stride claims
            // its destination immediately, just like ordinary infantry movement.
            let mut landing = None;
            if stride {
                let start = self.scenario_rng.range(0..=7) as usize;
                for step in 0..8 {
                    let (ox, oy) = super::infantry_scatter::scatter_delta(start, step);
                    let (x, y) = (dx + ox, dy + oy);
                    let Some(to) = self.cell_index(x, y) else {
                        continue;
                    };
                    if door::dist_to_rect(x, y, bx, by, w, h) == 0
                        || !self.cell_playable(x, y)
                        || !self.terrain_passable(x, y, MOBILITY_LAND)
                        || !self.ground_edge_ok(from, to, MOBILITY_LAND, pid)
                        || self.rad_level_at(x, y) > self.rad_level_at(dx, dy)
                    {
                        continue;
                    }
                    let mark = self.layer_mark(to, MOBILITY_LAND);
                    if mark != 0
                        && (!self.mark_is_living_infantry(mark)
                            || !self.orders_allied(self.units[mark as usize - 1].side, side))
                    {
                        continue;
                    }
                    if self.infantry_sub_free_at(x, y) {
                        landing = Some((x, y));
                        break;
                    }
                }
            }
            let (x, y) = landing.unwrap_or((dx, dy));
            if landing.is_none() && !self.infantry_sub_free_at(x, y) {
                break;
            }
            if !self.exit_passenger(carrier, x, y) {
                break;
            }
            let origin = if landing.is_some() {
                (dx, dy)
            } else {
                (dx.clamp(bx, bx + w - 1), dy.clamp(by, by + h - 1))
            };
            self.face_exiting_infantry(pid, x - origin.0, y - origin.1);
            self.transport.exits.push((pid, origin.0, origin.1));
            if let Some(ui) = self.index_of(pid) {
                self.agents[ui].move_cooldown = if self.is_walking_infantry(ui) {
                    self.walk_from_door(ui, origin)
                } else if self.agents[ui].motion.scale > 0 {
                    self.start_stride_clock(ui, x != origin.0 && y != origin.1)
                } else {
                    0
                };
            }
        }
        // Restoring a passenger inserts it in id order, invalidating ti.
        if let Some(ti) = self.index_of(carrier) {
            if self.shelter_cargo_count(carrier) == 0 {
                self.finish_empty_shelter(ti);
            } else if let Some(q) = self.agents[ti].quarters.as_mut() {
                q.evac_at = Some(self.tick.saturating_add(1));
            }
        }
    }

    /// Urgent: dump every free ring cell then scatter. Clears any paced latch.
    fn evacuate_shelter_burst(&mut self, carrier: u32) {
        if let Some(ti) = self.index_of(carrier)
            && let Some(q) = self.agents[ti].quarters.as_mut()
        {
            q.evac_at = None;
        }
        self.ensure_occupancy();
        let mut exited = Vec::new();
        while self.shelter_cargo_count(carrier) > 0 {
            let Some(ti) = self.index_of(carrier) else {
                break;
            };
            let (bx, by, w, h) = self.shelter_footprint(ti);
            let center = (
                bx.saturating_add(w.saturating_sub(1) / 2),
                by.saturating_add(h.saturating_sub(1) / 2),
            );
            let Some((x, y)) = door::first_free_ring(self, bx, by, w, h, MOBILITY_LAND) else {
                break;
            };
            let Some(pid) = self.peek_passenger_id(carrier) else {
                break;
            };
            if !self.exit_passenger(carrier, x, y) {
                break;
            }
            // The occupant looks away from the middle of the shelter.
            self.face_exiting_infantry(pid, x.saturating_sub(center.0), y.saturating_sub(center.1));
            exited.push(pid);
        }
        if !exited.is_empty() {
            // Urgent only: disperse stacked exits (player-gated; no-op for other sides).
            self.scatter(&exited);
        }
        if self.shelter_cargo_count(carrier) == 0
            && let Some(ti) = self.index_of(carrier)
        {
            self.finish_empty_shelter(ti);
        }
    }

    /// Last living passenger id for `carrier` (matches [`Self::exit_passenger`] pop order).
    fn peek_passenger_id(&self, carrier: u32) -> Option<u32> {
        let mut last = None;
        for (c, u) in self.passengers() {
            if c == carrier && u.hp > 0 {
                last = Some(u.id);
            }
        }
        last
    }

    fn finish_empty_shelter(&mut self, ti: usize) {
        let (map_garrison, claim, house) = match self.agents[ti].quarters.as_ref() {
            Some(q) => (q.map_garrison, q.claim_side, q.claim_house),
            None => (false, CLAIM_UNSET, None),
        };
        // TechLevel=-1 / civilian claim / unset (legacy missing-info) → neutral.
        // Faction bunkers restore the recorded owner and keep it.
        let revert = map_garrison || claim == SIDE_NEUTRAL || claim == CLAIM_UNSET;
        let new_side = if revert { SIDE_NEUTRAL } else { claim };
        let id = self.units[ti].id;
        let prior_side = self.units[ti].side;
        if prior_side != SIDE_NEUTRAL && claim != CLAIM_UNSET {
            self.facility_cues.push(FacilityCue::Garrison(GarrisonCue {
                tick: self.tick,
                building: id,
                side: prior_side,
                entering: false,
                x: self.units[ti].x,
                y: self.units[ti].y,
            }));
        }
        self.assign_side(ti, new_side);
        if claim != CLAIM_UNSET {
            self.agents[ti].house = house;
        }
        // Last occupant left and house restored — permanent OwnerChanged only.
        if prior_side != new_side {
            self.set_auto_repair(id, false);
            self.record_campaign_event(super::CampaignEvent::OwnerChanged { id });
        }
        if let Some(q) = self.agents[ti].quarters.as_mut() {
            q.claim_side = CLAIM_UNSET;
            q.claim_house = None;
            q.evac_at = None;
        }
        self.agents[ti].order = Order::Idle;
        self.agents[ti].retaliate = false;
        self.agents[ti].maneuver = Maneuver::None;
        self.clear_occupy_fire(ti);
        // Drop pending approaches to this emptied building.
        let n = self.agents.len();
        let mut i = 0;
        while i < n {
            if self.agents[i].garrison_target == Some(id) {
                self.clear_garrison_at(i);
            }
            i = i.saturating_add(1);
        }
    }

    fn apply_occupy_fire(&mut self, ti: usize) {
        if !self.agents[ti]
            .quarters
            .as_ref()
            .is_some_and(|q| q.can_fire)
        {
            self.clear_occupy_fire(ti);
            return;
        }
        let count = self.shelter_cargo_count(self.units[ti].id) as u8;
        let Some(q) = self.agents[ti].quarters.as_mut() else {
            return;
        };
        q.firing_count = count;
        if q.firing_port >= count {
            q.firing_port = 0;
        }
        let seat = q.firing_port;
        self.bind_firing_port(ti, seat);
    }

    /// Exits pop the last seat. A blocked door can leave the rest of the
    /// team inside, so release their share of the reload clock immediately.
    pub(super) fn remove_firing_seat(&mut self, ti: usize) {
        let Some(q) = self.agents[ti].quarters.as_deref_mut() else {
            return;
        };
        if q.firing_count == 0 {
            return;
        }
        q.firing_count -= 1;
        if q.firing_count == 0 {
            self.clear_occupy_fire(ti);
        } else if q.firing_port >= q.firing_count {
            q.firing_port = 0;
            self.bind_firing_port(ti, 0);
        }
    }

    pub(super) fn bind_firing_port(&mut self, ti: usize, port: u8) {
        let Some((mut weapon, ballistics)) = self.occupant_weapon(ti, port) else {
            self.clear_occupy_fire(ti);
            return;
        };
        let (_, _, fw, fh) = self.shelter_footprint(ti);
        let bonus = fw.min(fh) / 2;
        weapon.range_256 = weapon.range_256.saturating_add(bonus.saturating_mul(256));
        let max_hp = self.unit_max_hp(ti);
        let (armor, speed) = match self.agents[ti].spec {
            Some(s) => (s.armor, s.speed),
            None => (0, 0),
        };
        // Keep building hp pool / armor; replace primary with occupant occupy weapon.
        self.agents[ti].spec = Some(UnitSpec {
            max_hp,
            targets: weapon.targets,
            range_256: weapon.range_256,
            damage: weapon.damage,
            rof: weapon.rof,
            speed,
            armor,
            verses: weapon.verses,
            secondary: None,
        });
        self.agents[ti].ballistics[0] = ballistics;
    }

    fn clear_occupy_fire(&mut self, ti: usize) {
        if let Some(q) = self.agents[ti].quarters.as_mut() {
            q.firing_port = 0;
            q.firing_count = 0;
        }
        if let Some(spec) = self.agents[ti].spec.as_mut() {
            spec.targets = 0;
            spec.range_256 = 0;
            spec.damage = 0;
            spec.rof = 0;
            spec.secondary = None;
        }
        self.agents[ti].ballistics[0] = Ballistics::default();
        self.agents[ti].scan.ordered();
        self.agents[ti].order = Order::Idle;
        self.agents[ti].retaliate = false;
    }
}

#[cfg(test)]
mod tests {
    use super::door::dist_to_rect;
    use super::*;
    use crate::battle::{KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, Unit, default_hp};
    use alloc::{vec, vec::Vec};

    /// Drain paced door evacuate until empty or `budget` ticks.
    fn drain_door_evac(b: &mut Battle, shelter: u32, budget: u32) {
        for _ in 0..budget {
            if b.shelter_cargo_count(shelter) == 0 {
                return;
            }
            b.tick = b.tick.saturating_add(1);
            b.tick_garrisons();
        }
    }

    fn quarters_building(cap: u8, fire: bool, red: u8) -> Quarters {
        Quarters {
            capacity: cap,
            can_fire: fire,
            red_percent: red,
            ..Quarters::default()
        }
    }

    fn quarters_map(cap: u8, fire: bool, red: u8) -> Quarters {
        Quarters {
            capacity: cap,
            can_fire: fire,
            red_percent: red,
            map_garrison: true,
            ..Quarters::default()
        }
    }

    fn quarters_occupier(range_cells: i32, damage: i32) -> Quarters {
        Quarters {
            occupier: true,
            weapon: Some(WeaponSpec {
                targets: 1,
                range_256: range_cells.saturating_mul(256),
                damage,
                rof: 8,
                verses: [1000; 11],
            }),
            ..Quarters::default()
        }
    }

    /// Next unused unit id (legal positive id that does not collide).
    fn next_free_id(units: &[Unit]) -> u32 {
        let mut id = units
            .iter()
            .map(|u| u.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        if id == 0 {
            id = 1;
        }
        while units.iter().any(|u| u.id == id) {
            id = id.saturating_add(1);
            if id == 0 {
                id = 1;
            }
        }
        id
    }

    /// Far corner cell free of existing footprints (8×8 skirmish map).
    fn far_free_cell(units: &[Unit]) -> (i32, i32) {
        const CANDIDATES: [(i32, i32); 4] = [(7, 7), (0, 7), (7, 0), (0, 0)];
        for &(x, y) in &CANDIDATES {
            if !units.iter().any(|u| u.x == x && u.y == y) {
                return (x, y);
            }
        }
        for y in (0..8).rev() {
            for x in (0..8).rev() {
                if !units.iter().any(|u| u.x == x && u.y == y) {
                    return (x, y);
                }
            }
        }
        (7, 7)
    }

    /// Living player + enemy so `Battle::new` does not set an immediate winner.
    fn ensure_skirmish_sides(units: &mut Vec<Unit>) {
        let mut has_player = false;
        let mut has_enemy = false;
        for u in units.iter() {
            if u.hp <= 0 {
                continue;
            }
            match u.side {
                SIDE_PLAYER => has_player = true,
                SIDE_ENEMY => has_enemy = true,
                _ => {}
            }
        }
        if !has_enemy {
            let (x, y) = far_free_cell(units);
            let id = next_free_id(units);
            units.push(Unit {
                id,
                side: SIDE_ENEMY,
                x,
                y,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            });
        }
        if !has_player {
            let (x, y) = far_free_cell(units);
            let id = next_free_id(units);
            units.push(Unit {
                id,
                side: SIDE_PLAYER,
                x,
                y,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            });
        }
    }

    fn open_battle(mut units: Vec<Unit>) -> Battle {
        ensure_skirmish_sides(&mut units);
        let w = 8;
        let h = 8;
        let b = Battle::new(w, h, units, vec![false; (w * h) as usize]);
        assert!(
            b.winner().is_none(),
            "open_battle must keep both skirmish sides alive"
        );
        b
    }

    #[test]
    fn configure_and_is_shelter() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 3,
                y: 3,
                hp: default_hp(KIND_BASE),
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 3,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(5, true, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 12)));
        assert!(b.is_shelter(1));
        assert!(!b.is_shelter(2));
    }

    #[test]
    fn garrison_rejects_capacity_overflow_without_mutation() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(1, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(!b.garrison(&[2, 3], 1));
        assert!(b.agents[b.index_of(2).unwrap()].garrison_target.is_none());
        assert!(b.agents[b.index_of(3).unwrap()].garrison_target.is_none());
    }

    #[test]
    fn adjacent_garrison_embarks_and_claims_neutral() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 15)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.units[bi].side, SIDE_PLAYER);
        assert!(b.is_carried(2));
        assert_eq!(b.shelter_cargo_count(1), 1);
    }

    #[test]
    fn several_occupants_generate_one_claim_and_one_departure() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 4,
                y: 3,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        for id in [2, 3] {
            assert!(b.configure_quarters(id, quarters_occupier(5, 15)));
            assert!(b.garrison(&[id], 1));
            b.tick_garrisons();
        }
        assert_eq!(b.shelter_cargo_count(1), 2);
        assert!(b.evacuate(1));
        drain_door_evac(&mut b, 1, 8);
        let changes = b
            .drain_garrison_cues()
            .map(|c| (c.side, c.entering))
            .collect::<Vec<_>>();
        assert_eq!(changes, [(SIDE_PLAYER, true), (SIDE_PLAYER, false)]);
        assert!(b.drain_garrison_cues().next().is_none());
    }

    #[test]
    fn evacuate_restores_neutral_when_space() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        b.set_campaign(true);
        b.configure_mission_houses(Some(4), []);
        b.assign_mission_house(1, 7);
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert_eq!(
            b.mission_house(1),
            Some(4),
            "the building belongs to its guests"
        );
        let first = b.drain_garrison_cues().collect::<Vec<_>>();
        assert_eq!(
            first,
            [GarrisonCue {
                tick: 0,
                building: 1,
                side: SIDE_PLAYER,
                entering: true,
                x: 3,
                y: 4
            }]
        );
        assert!(b.evacuate(1));
        assert!(b.drain_garrison_cues().next().is_none());
        assert!(b.is_carried(2), "normal evacuate arms; exit on tick");
        drain_door_evac(&mut b, 1, 8);
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.units[bi].side, SIDE_NEUTRAL);
        assert_eq!(b.mission_house(1), Some(7));
        assert!(!b.is_carried(2));
        let exit = b.drain_garrison_cues().collect::<Vec<_>>();
        assert_eq!(
            exit,
            [GarrisonCue {
                tick: b.tick_count(),
                building: 1,
                side: SIDE_PLAYER,
                entering: false,
                x: 4,
                y: 4
            }]
        );
        assert!(b.drain_garrison_cues().next().is_none());
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn evacuate_prefers_south_ring_not_behind_building() {
        // 1×1 shelter at (4,4). South-first door is (5,5).
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_body_turn(2, 0));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.is_carried(2));
        assert!(b.evacuate(1));
        drain_door_evac(&mut b, 1, 8);
        let ui = b.index_of(2).unwrap();
        let (x, y) = (b.units[ui].x, b.units[ui].y);
        // Door cell (5,5) or one outward clear step — never the north ring.
        assert!(
            y >= 4,
            "evacuee must not prefer the north/behind ring, got {x},{y}"
        );
        assert!(
            dist_to_rect(x, y, 4, 4, 1, 1) >= 1,
            "must leave the footprint, got {x},{y}"
        );
        if let Some(body) = b.agents[ui].body {
            assert_ne!(body.yaw32, 0, "evacuee faces outward from shelter");
        }
    }

    #[test]
    fn rejects_vehicle_and_enemy_house() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(5, false, 25)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(!b.garrison(&[2], 1));
        assert!(!b.garrison(&[3], 1));
    }

    #[test]
    fn scenario_evict_unloads_shelter_spares_vehicle_and_gates() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 200,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 0,
                y: 1,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.is_carried(2));
        assert!(b.board(&[(4, 1)], 3, 4, 1));
        assert!(
            b.is_carried(4),
            "adjacent vehicle cargo embarks immediately"
        );

        // Non-campaign leaves both cargos alone.
        assert!(b.scenario_evict(&[1, 3, 1, 99]).is_empty());
        assert!(b.is_carried(2));
        assert!(b.is_carried(4));

        b.set_campaign(true);
        let hit = b.scenario_evict(&[3, 1, 1, 99, 3]);
        assert_eq!(hit, vec![1], "only shelter ids; sorted dedup");
        assert!(b.is_carried(2), "script evict arms paced door exit");
        drain_door_evac(&mut b, 1, 8);
        assert!(!b.is_carried(2));
        // Door unload lands on the shared perimeter cell → re-garrison stays adjacent.
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.units[bi].side, SIDE_NEUTRAL);
        assert!(b.is_carried(4), "vehicle transport untouched");

        // Ordinary evacuate still requires a player-owned loaded shelter.
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.is_carried(2));
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.units[bi].side, SIDE_PLAYER);
        b.units[bi].side = SIDE_NEUTRAL;
        assert!(!b.evacuate(1), "player evacuate stays side-gated");
        assert!(b.is_carried(2));

        // scenario_evict does not gate on shelter side; ended campaign rejects even with cargo.
        b.end_campaign(SIDE_PLAYER);
        assert!(b.scenario_evict(&[1]).is_empty());
        assert!(b.is_carried(2), "ended campaign rejects evict");
        assert!(b.is_carried(4), "vehicle cargo still spared");
    }

    #[test]
    fn can_garrison_matches_static_admission_and_cancel_clears_approach() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.can_garrison(&[2], 1));
        assert!(b.garrison(&[2], 1));
        let ui = b.index_of(2).unwrap();
        assert_eq!(b.agents[ui].garrison_target, Some(1));
        b.cancel_garrison(&[2]);
        let ui = b.index_of(2).unwrap();
        assert!(b.agents[ui].garrison_target.is_none());
        assert!(!b.is_carried(2));
    }

    #[test]
    fn sold_fort_releases_existing_ids_from_one_exit_for_either_sale_path() {
        for campaign in [false, true] {
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 3,
                    hp: 80,
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 4,
                    hp: 92,
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    x: 3,
                    y: 3,
                    hp: 800,
                    kind: KIND_BASE,
                },
                Unit {
                    id: 4,
                    side: SIDE_ENEMY,
                    x: 7,
                    y: 7,
                    hp: 800,
                    kind: KIND_BASE,
                },
            ]);
            b.set_campaign(campaign);
            assert!(b.reserve_structure(3, 2, 2));
            assert!(b.configure_quarters(
                3,
                Quarters {
                    map_garrison: false,
                    ..quarters_building(2, true, 25)
                }
            ));
            for id in [1, 2] {
                assert!(b.configure_quarters(id, quarters_occupier(5, 10)));
            }
            assert!(b.garrison(&[1, 2], 3));
            b.tick_garrisons();
            assert_eq!(b.shelter_cargo_count(3), 2);
            assert!(!b.is_temporary_garrison(3));
            if campaign {
                assert_eq!(b.scenario_sell(&[3, 3]), [3]);
            } else {
                assert!(b.scenario_sell(&[3]).is_empty());
                assert_eq!(b.sell_owned_structures(SIDE_PLAYER, &[3, 3, 4]), [3]);
                assert!(b.scenario_sell(&[4]).is_empty());
            }
            let exits: Vec<_> = b.drain_shelter_exits().collect();
            assert_eq!(exits.len(), 2);
            assert!(exits.iter().all(|&(_, x, y)| (x, y) == (5, 5)));
            for (id, hp) in [(1, 80), (2, 92)] {
                assert!(!b.is_carried(id));
                assert_eq!(b.units[b.index_of(id).unwrap()].hp, hp);
            }
            assert!(b.index_of(3).is_none());
            assert!(b.index_of(4).is_some());
        }
    }

    #[test]
    fn map_garrison_red_auto_evac_faction_bunker_keeps_owner() {
        // TechLevel=-1 map shelter: red HP auto-evac → neutral.
        let mut map = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(map.configure_quarters(1, quarters_map(3, false, 25)));
        assert!(map.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(map.garrison(&[2], 1));
        map.tick_garrisons();
        assert!(map.is_carried(2));
        let bi = map.index_of(1).unwrap();
        map.units[bi].hp = 200; // 200/800 = 25% → at red
        map.tick_garrisons();
        assert!(!map.is_carried(2));
        let bi = map.index_of(1).unwrap();
        assert_eq!(map.units[bi].side, SIDE_NEUTRAL);

        // Faction bunker (not map_garrison): empty keeps player owner; red does not auto-evac.
        let mut bunker = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(bunker.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(bunker.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(bunker.garrison(&[2], 1));
        bunker.tick_garrisons();
        assert!(bunker.is_carried(2));
        let bi = bunker.index_of(1).unwrap();
        bunker.units[bi].hp = 200;
        bunker.tick_garrisons();
        assert!(bunker.is_carried(2), "faction bunker skips red auto-evac");
        assert!(bunker.evacuate(1));
        drain_door_evac(&mut bunker, 1, 8);
        let bi = bunker.index_of(1).unwrap();
        assert_eq!(
            bunker.units[bi].side, SIDE_PLAYER,
            "faction bunker keeps owner"
        );
    }

    #[test]
    fn first_occupant_side_gates_admission_and_embark() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.is_carried(2));
        // Campaign cargo side rewrite: first occupant becomes enemy → reject joiners.
        b.set_campaign(true);
        assert_eq!(b.scenario_cargo(&[2], Some(SIDE_ENEMY)), vec![2]);
        assert!(!b.can_garrison(&[3], 1));
        assert!(!b.garrison(&[3], 1));
        assert!(!b.is_carried(3));
    }

    #[test]
    fn shelter_death_clears_cargo_and_pending_approach() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.is_carried(2));
        assert!(b.garrison(&[3], 1));
        let ui = b.index_of(3).unwrap();
        assert_eq!(b.agents[ui].garrison_target, Some(1));
        // Destroy shelter: cargo culled with the building.
        let bi = b.index_of(1).unwrap();
        b.units[bi].hp = 0;
        b.cull_dead();
        b.cull_passengers();
        assert!(!b.is_carried(2));
        assert!(b.index_of(1).is_none());
        // Pending approach target vanished → tick clears reservation.
        b.tick_garrisons();
        if let Some(ui) = b.index_of(3) {
            assert!(b.agents[ui].garrison_target.is_none());
        }
    }

    #[test]
    fn script_garrison_non_player_embarks_and_claims_neutral() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 15)));
        // Player path still rejects enemy occupants.
        assert!(!b.can_garrison(&[2], 1));
        assert!(!b.garrison(&[2], 1));
        assert!(b.script_garrison_ok(2, 1));
        assert!(b.script_garrison(2, 1));
        assert_eq!(b.garrison_target_of(2), Some(1));
        b.tick_garrisons();
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.units[bi].side, SIDE_ENEMY);
        assert!(b.is_carried(2));
        assert_eq!(b.shelter_cargo_count(1), 1);
    }

    #[test]
    fn script_garrison_rejects_enemy_house_building_for_player_side_mismatch() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(5, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        // Player APIs reject enemy shelters; script admits same-side enemy only.
        assert!(!b.can_garrison(&[2], 1));
        assert!(!b.script_garrison_ok(2, 1));
        assert!(b.script_garrison_ok(3, 1));
        assert!(b.script_garrison(3, 1));
        b.tick_garrisons();
        assert!(b.is_carried(3));
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_ENEMY);
    }

    #[test]
    fn script_garrison_capacity_counts_reservations() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(1, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.script_garrison(2, 1));
        assert!(!b.script_garrison_ok(3, 1), "reservation fills capacity");
        assert!(!b.script_garrison(3, 1));
        assert!(b.garrison_target_of(3).is_none());
    }

    #[test]
    fn strict_default_off_matches_ra2_loose_admission() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.begin_buildup(1, 8));
        assert!(b.buildup(1).is_some());
        b.set_garrison_sale_pending(1, true);
        assert!(!b.can_garrison(&[2], 1));
        b.set_garrison_sale_pending(1, false);
        // Default (RA2): buildup does not block garrison.
        assert!(b.can_garrison(&[2], 1));
        assert!(b.garrison(&[2], 1));
        assert_eq!(b.garrison_target_of(2), Some(1));
    }

    #[test]
    fn strict_blocks_buildup_until_ready_player_and_script() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        b.set_strict_garrison(true);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.begin_buildup(1, 3));
        assert!(!b.can_garrison(&[2], 1));
        assert!(!b.garrison(&[2], 1));
        assert!(!b.script_garrison_ok(3, 1));
        assert!(!b.script_garrison(3, 1));
        // Advance past buildup window (start+total inclusive still building).
        for _ in 0..4 {
            b.tick = b.tick.saturating_add(1);
        }
        assert!(b.buildup(1).is_none());
        assert!(b.can_garrison(&[2], 1));
        assert!(b.script_garrison_ok(3, 1));
        assert!(b.garrison(&[2], 1));
        assert_eq!(b.garrison_target_of(2), Some(1));
    }

    #[test]
    fn strict_center_playable_vs_anchor_fallback() {
        // 4×4 footprint at (2,2) → center (3,3). Anchor (2,2) stays playable alone.
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 2,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        b.set_strict_garrison(true);
        assert!(b.configure_quarters(1, quarters_building(5, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));

        let mut mask = vec![false; 64];
        mask[2 * 8 + 2] = true; // anchor only
        assert!(b.set_playable(mask));

        // No footprint → center falls back to anchor → admit.
        assert!(b.can_garrison(&[2], 1));
        assert!(b.script_garrison_ok(3, 1));

        assert!(b.reserve_structure(1, 4, 4));
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.shelter_center_cell(bi), (3, 3));
        // Center (3,3) outside playable → reject; anchor alone is not enough.
        assert!(!b.can_garrison(&[2], 1));
        assert!(!b.script_garrison_ok(3, 1));

        // Restore center playable → both paths agree again.
        let mut ok = vec![false; 64];
        ok[2 * 8 + 2] = true;
        ok[3 * 8 + 3] = true;
        // set_playable only at tick 0 — already tick 0.
        assert!(b.set_playable(ok));
        assert!(b.can_garrison(&[2], 1));
        assert!(b.script_garrison_ok(3, 1));
    }

    #[test]
    fn strict_arrival_cancels_when_buildup_starts() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_strict_garrison(true);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        assert_eq!(b.garrison_target_of(2), Some(1));
        // Approach in flight: shelter enters buildup → arrival recheck clears.
        assert!(b.begin_buildup(1, 8));
        b.tick_garrisons();
        assert!(b.garrison_target_of(2).is_none());
        assert!(!b.is_carried(2));
    }

    #[test]
    fn loose_mode_ignores_unplayable_center() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 2,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.reserve_structure(1, 4, 4));
        let mut mask = vec![false; 64];
        mask[2 * 8 + 2] = true; // anchor only; center (3,3) unplayable
        assert!(b.set_playable(mask));
        // Strict off (RA2): playable gate not applied.
        assert!(b.can_garrison(&[2], 1));
        assert!(b.garrison(&[2], 1));
    }

    #[test]
    fn campaign_garrison_enter_then_owner_on_claim_and_restore() {
        use crate::battle::CampaignEvent;
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));

        // Order only — no embark yet.
        assert!(b.garrison(&[2], 1));
        assert!(b.campaign_events().is_empty());
        b.tick_garrisons();
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Enter {
                    target: 1,
                    actor: 2
                },
                CampaignEvent::OwnerChanged { id: 1 },
            ]
        );
        b.clear_campaign_events();

        // Second occupant: Enter only (house already player).
        assert!(b.garrison(&[3], 1));
        b.tick_garrisons();
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Enter {
                target: 1,
                actor: 3
            }]
        );
        b.clear_campaign_events();

        assert!(b.evacuate(1));
        assert!(b.campaign_events().is_empty(), "arm only — no restore yet");
        drain_door_evac(&mut b, 1, 16);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }],
            "last exit restores neutral"
        );
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
    }

    #[test]
    fn campaign_garrison_same_owner_first_claim_skips_owner_changed() {
        use crate::battle::CampaignEvent;
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Enter {
                target: 1,
                actor: 2
            }],
            "same-house bunker claim must not OwnerChanged"
        );
        b.clear_campaign_events();
        assert!(b.evacuate(1));
        drain_door_evac(&mut b, 1, 8);
        assert!(
            b.campaign_events().is_empty(),
            "faction bunker keeps owner — no restore event"
        );
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_PLAYER);
    }

    #[test]
    fn campaign_garrison_reject_and_cancel_emit_nothing() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(1, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(!b.garrison(&[2, 3], 1), "capacity reject");
        assert!(b.campaign_events().is_empty());
        assert!(b.garrison(&[2], 1));
        assert!(b.campaign_events().is_empty(), "approach only");
        b.cancel_garrison(&[2]);
        assert!(b.campaign_events().is_empty());
        assert!(!b.is_carried(2));
    }

    #[test]
    fn non_campaign_garrison_emits_no_lifecycle_events() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.is_carried(2));
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_PLAYER);
        assert!(b.campaign_events().is_empty());
        assert!(b.evacuate(1));
        drain_door_evac(&mut b, 1, 8);
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn normal_evacuate_releases_group_at_one_door() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 2);
        assert!(b.evacuate(1));
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
        let exits: Vec<_> = b.drain_shelter_exits().collect();
        assert_eq!(exits.len(), 2);
        for (id, x, y) in exits {
            assert_eq!((x, y), (5, 5));
            let u = b.units[b.index_of(id).unwrap()];
            assert_eq!(chebyshev(u.x, u.y, x, y), 1);
            assert_ne!((u.x, u.y), (4, 4));
        }
    }

    #[test]
    fn urgent_red_evac_still_dumps_and_scatters() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_map(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.configure_body_turn(2, 0) && b.configure_body_turn(3, 0));
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 2);
        let bi = b.index_of(1).unwrap();
        b.units[bi].hp = 200;
        b.tick_garrisons();
        assert_eq!(
            b.shelter_cargo_count(1),
            0,
            "urgent red dumps all free exits"
        );
        assert!(!b.is_carried(2));
        assert!(!b.is_carried(3));
        for id in [2, 3] {
            let i = b.index_of(id).unwrap();
            let outward = (b.units[i].x - 4, b.units[i].y - 4);
            assert_ne!(outward, (0, 0));
            assert_eq!(
                b.agents[i].body.unwrap().yaw32,
                super::super::turret::yaw32_from_delta(outward.0, outward.1),
                "unit {id} looks away from the shelter"
            );
        }
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
    }

    #[test]
    fn approach_follows_center_bearing_instead_of_the_exit() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 7,
                y: 2,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.reserve_structure(1, 2, 2));
        assert!(b.garrison(&[2], 1));
        let ui = b.index_of(2).unwrap();
        let Order::Move { x, y } = b.agents[ui].order else {
            panic!("expected Move to the near edge");
        };
        assert_eq!((x, y), (4, 3), "keep the bearing of the center row");
        assert_eq!(
            b.garrison_display_cell(2),
            Some((2, 2)),
            "display aims at shelter interior, not the door path cell"
        );
        assert_ne!((x, y), (2, 2), "path and display stay separate");
    }

    #[test]
    fn display_cell_shared_across_batch_cancel_block_and_death() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 0,
                y: 1,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 7,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(5, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(4, quarters_occupier(5, 10)));
        assert!(b.reserve_structure(1, 4, 4));
        let center = b.shelter_center_cell(b.index_of(1).unwrap());
        assert_eq!(center, (3, 3));

        assert!(b.garrison(&[2, 3], 1));
        assert_eq!(b.garrison_display_cell(2), Some(center));
        assert_eq!(b.garrison_display_cell(3), Some(center));
        // Approaches can reach different edges while sharing a display target.
        let p2 = match b.agents[b.index_of(2).unwrap()].order {
            Order::Move { x, y } => (x, y),
            _ => panic!("expected approach Move"),
        };
        let p3 = match b.agents[b.index_of(3).unwrap()].order {
            Order::Move { x, y } => (x, y),
            _ => panic!("expected approach Move"),
        };
        assert_ne!(p2, center, "path stays on the perimeter / door");
        assert_ne!(p3, center, "path stays on the perimeter / door");

        // Cancel one applicant — the other keeps the interior aim.
        b.cancel_garrison(&[2]);
        assert!(b.garrison_display_cell(2).is_none());
        assert_eq!(b.garrison_display_cell(3), Some(center));

        // Blocked approach still holds the display aim while Move is pending.
        assert!(b.garrison(&[4], 1));
        assert_eq!(b.garrison_display_cell(4), Some(center));
        let ui = b.index_of(4).unwrap();
        assert!(matches!(b.agents[ui].order, Order::Move { .. }));

        // Shelter death drops display without waiting for embark.
        let bi = b.index_of(1).unwrap();
        b.units[bi].hp = 0;
        assert!(b.garrison_display_cell(3).is_none());
        assert!(b.garrison_display_cell(4).is_none());
        b.cull_dead();
        b.tick_garrisons();
        assert!(b.garrison_target_of(3).is_none());
        assert!(b.garrison_target_of(4).is_none());
    }

    #[test]
    fn adjacent_idle_still_exposes_display_cell() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        let ui = b.index_of(2).unwrap();
        assert!(matches!(b.agents[ui].order, Order::Idle));
        assert_eq!(
            b.garrison_display_cell(2),
            Some((4, 4)),
            "adjacent wait still aims the overlay at the interior"
        );
        assert_eq!(
            b.player_order_target(2),
            None,
            "sim Move overlay stays edge-free"
        );
    }

    #[test]
    fn group_exit_restores_neutral_once() {
        use crate::battle::CampaignEvent;
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 2);
        b.clear_campaign_events();
        assert!(b.evacuate(1));
        assert_eq!(
            b.shelter_cargo_count(1),
            2,
            "arm only — first exit on next door tick"
        );
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }],
            "last exit restores neutral after occupants left"
        );
        b.tick_garrisons();
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }]
        );
    }

    #[test]
    fn blocked_door_retries_the_group_when_cleared() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        let blocker = b.units.iter().position(|u| u.id != 1).unwrap();
        let saved = b.units[blocker];
        b.units[blocker].x = 5;
        b.units[blocker].y = 5;
        b.occ_dirty = true;
        assert!(b.begin_shelter_exit(1));
        assert_eq!(b.shelter_cargo_count(1), 2);
        b.units[blocker] = saved;
        b.occ_dirty = true;
        b.tick += 1;
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
    }

    #[test]
    fn urgent_burst_unchanged_when_paced_latch_armed() {
        // Arming paced evacuate must not replace ConditionRed urgent dump+scatter.
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_map(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        assert!(b.evacuate(1), "pace latch armed");
        assert_eq!(b.shelter_cargo_count(1), 2);
        let bi = b.index_of(1).unwrap();
        b.units[bi].hp = 200;
        b.tick_garrisons();
        assert_eq!(
            b.shelter_cargo_count(1),
            0,
            "urgent red still dumps every free ring cell"
        );
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
    }

    #[test]
    fn scaled_adjacent_walks_inside_before_embark() {
        // Bound motion: adjacent does not vanish; real strides enter the footprint
        // first, soft-stacking the shelter mark, then embark.
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.reserve_structure(1, 1, 1));
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 5 * 256,
                damage: 10,
                rof: 8,
                speed: 12,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_motion(2, 100));
        assert!(b.garrison(&[2], 1));
        let ui = b.index_of(2).unwrap();
        assert_eq!(
            b.agents[ui].order,
            Order::Move { x: 4, y: 4 },
            "scaled adjacent starts Move-Inside to center"
        );
        assert!(!b.is_carried(2), "must not embark on the order tick");
        b.tick_garrisons();
        assert!(!b.is_carried(2), "still outside after idle garrison tick");
        assert_eq!(b.garrison_display_cell(2), Some((4, 4)));

        let bi = b.index_of(1).unwrap();
        let shelter_mark = (bi as u32).saturating_add(1);
        let mut embarked = false;
        let mut saw_stride = false;
        let mut saw_soft = false;
        for _ in 0..64 {
            b.tick();
            if b.stride_ticks(2) > 0 {
                saw_stride = true;
            }
            if let Some(ui) = b.index_of(2)
                && b.on_shelter_footprint(ui, bi)
                && let Some(c) = b.cell_index(b.units[ui].x, b.units[ui].y)
                && b.occ_covered.get(&c).copied() == Some(shelter_mark)
            {
                saw_soft = true;
            }
            if b.is_carried(2) {
                embarked = true;
                break;
            }
        }
        assert!(saw_stride, "ingress must commit a real move stride");
        assert!(
            saw_soft,
            "shelter occupancy must soft-stack under the entrant"
        );
        assert!(embarked, "embark only after the landing stride finishes");
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_PLAYER);
        // Building mark restored after embark (no permanent pollution).
        let c = b.cell_index(4, 4).unwrap();
        let bi = b.index_of(1).unwrap();
        assert_eq!(
            b.layer_mark(c, MOBILITY_LAND),
            (bi as u32).saturating_add(1)
        );
        assert!(!b.occ_covered.contains_key(&c));
    }

    #[test]
    fn a_group_contesting_the_last_seat_waits_outside_on_the_near_side() {
        for capacity in [1, 2] {
            let mut b = open_battle(vec![
                Unit {
                    id: 1,
                    side: SIDE_NEUTRAL,
                    kind: KIND_BASE,
                    x: 3,
                    y: 3,
                    hp: 800,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x: 2,
                    y: 3,
                    hp: 100,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x: 2,
                    y: 4,
                    hp: 100,
                },
                Unit {
                    id: 4,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x: 2,
                    y: 5,
                    hp: 100,
                },
            ]);
            assert!(b.reserve_structure(1, 3, 3));
            assert!(b.configure_quarters(1, quarters_building(capacity, false, 25)));
            for id in 2..=4 {
                assert!(b.configure_quarters(id, quarters_occupier(5, 10)));
                assert!(b.configure(
                    id,
                    UnitSpec {
                        max_hp: 100,
                        targets: 0,
                        range_256: 0,
                        damage: 0,
                        rof: 0,
                        speed: if id == 2 { 4 } else { 8 },
                        armor: 0,
                        verses: [1000; 11],
                        secondary: None,
                    }
                ));
                assert!(b.configure_locomotor(id, crate::battle::LocomotorKind::Foot));
                assert!(b.configure_motion(id, 100));
            }
            assert_eq!(b.order_group_target(vec![4, 3, 2], 1).len(), 3);
            for _ in 0..96 {
                b.tick();
                for id in u32::from(capacity) + 2..=4 {
                    let u = b.units[b.index_of(id).expect("overflow must remain on the map")];
                    assert_eq!(
                        (u.x, u.y),
                        (2, id as i32 + 1),
                        "waiting walker crossed a wall"
                    );
                }
                if b.shelter_cargo_count(1) == u32::from(capacity) {
                    break;
                }
            }
            assert_eq!(b.shelter_cargo_count(1), u32::from(capacity));
            b.tick();
            assert_eq!(b.garrison_target_of(4), None);
            assert!(b.is_carried(2));
        }
    }

    #[test]
    fn scaled_ingress_cancel_ejects_and_destroys_clear() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.reserve_structure(1, 1, 1));
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 1280,
                damage: 10,
                rof: 8,
                speed: 12,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_motion(2, 100));
        assert!(b.configure_motion(3, 100));
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        // Drive unit 2 onto the footprint without the embark tick.
        for _ in 0..64 {
            if let Some(ui) = b.index_of(2) {
                b.agents[ui].move_cooldown = 0;
            }
            b.ensure_occupancy();
            b.resolve_movement();
            if b.index_of(2)
                .is_some_and(|ui| b.on_shelter_footprint(ui, b.index_of(1).unwrap()))
            {
                break;
            }
        }
        let ui = b.index_of(2).unwrap();
        assert!(
            b.on_shelter_footprint(ui, b.index_of(1).unwrap()),
            "setup: unit must stand on the shelter"
        );
        assert!(!b.is_carried(2));
        b.cancel_garrison(&[2]);
        assert!(b.garrison_target_of(2).is_none());
        let ui = b.index_of(2).unwrap();
        assert!(
            !b.on_shelter_footprint(ui, b.index_of(1).unwrap()),
            "cancel ejects off the footprint"
        );
        let c = b.cell_index(4, 4).unwrap();
        let bi = b.index_of(1).unwrap();
        assert_eq!(
            b.layer_mark(c, MOBILITY_LAND),
            (bi as u32).saturating_add(1),
            "shelter mark restored after eject"
        );

        // Peer still ingressing; shelter death clears its reservation.
        assert_eq!(b.garrison_target_of(3), Some(1));
        b.units[bi].hp = 0;
        b.cull_dead();
        b.tick_garrisons();
        assert!(b.garrison_target_of(3).is_none());
    }

    #[test]
    fn occupied_firing_port_revisits_readiness_without_a_rotating_turret() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 7,
                y: 7,
                hp: 300,
                kind: KIND_TANK,
            },
        ]);
        b.guard_aa_ticks = Some(1);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        let i = b.index_of(1).unwrap();
        assert!(b.agents[i].turret.is_none());
        assert!(b.visit_mount(i, 3));
        b.note_turret_fire(i);
        b.tick += 1;
        assert!(b.visit_mount(i, 3));
        b.tick += 1;
        assert!(!b.visit_mount(i, 3));
        b.tick += 1;
        assert!(b.visit_mount(i, 3));
        b.clear_occupy_fire(i);
        assert_eq!(b.agents[i].scan.firing_at_id, 0);
    }

    #[test]
    fn garrison_launch_captures_each_occupant_before_rotation() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 4,
                y: 3,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 7,
                y: 7,
                hp: 300,
                kind: KIND_TANK,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        for id in [2, 3] {
            assert!(b.configure_abilities(
                id,
                crate::battle::UnitAbilityBind {
                    type_key: id as u16,
                    ..Default::default()
                }
            ));
            let i = b.index_of(id).unwrap();
            b.agents[i].report_variant = 50 + id as u16;
            if id == 3 {
                b.abilities.rows[i].veteran.level = crate::battle::VeteranLevel::Elite;
            }
            assert!(b.configure_quarters(id, quarters_occupier(5, 10)));
            assert!(b.garrison(&[id], 1));
            b.tick_garrisons();
        }
        let shelter = b.index_of(1).unwrap();
        for key in [2, 3, 2] {
            b.agents[shelter].cooldown = 0;
            b.shot_buf.clear();
            b.collect_shot(shelter, 4, 7, 7);
            b.fire_collected_shots(0);
            let shot = b.shots()[0];
            assert_eq!(shot.from, 1);
            assert_eq!(shot.effect.report, Some((key, 50 + key)));
            assert_eq!(shot.effect.occupant_elite, Some(key == 3));
        }
        b.agents[shelter]
            .quarters
            .as_mut()
            .unwrap()
            .building_reports = true;
        b.agents[shelter].cooldown = 0;
        b.shot_buf.clear();
        b.collect_shot(shelter, 4, 7, 7);
        b.fire_collected_shots(0);
        let shot = b.shots()[0];
        assert_eq!(shot.effect.occupant_elite, None);
        assert_eq!(
            shot.effect.report,
            Some((
                b.abilities.rows[shelter].type_key,
                b.agents[shelter].report_variant
            ))
        );
    }

    #[test]
    fn firing_ports_preserve_boarding_order_use_live_rank_and_share_one_reload() {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 4,
                y: 3,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 7,
                y: 7,
                hp: 300,
                kind: KIND_TANK,
            },
        ]);
        let mut quarters = quarters_building(4, true, 25);
        quarters.occupy_rof_1000 = 1500;
        assert!(b.configure_quarters(1, quarters));
        b.configure_passenger_ports(1, &[[-30, 0, 0], [30, 0, 0], [0, 100, 0]]);
        let mut elite = quarters_occupier(5, 37).weapon.unwrap();
        elite.rof = 18;
        b.configure_elite_occupant(3, elite, Ballistics::default());
        for id in [2, 3] {
            assert!(b.configure_abilities(
                id,
                crate::battle::UnitAbilityBind {
                    type_key: id as u16,
                    ..Default::default()
                }
            ));
            let i = b.index_of(id).unwrap();
            if id == 3 {
                b.abilities.rows[i].veteran.level = crate::battle::VeteranLevel::Elite;
            }
            assert!(b.configure_quarters(id, quarters_occupier(5, 10)));
            assert!(b.garrison(&[id], 1));
            b.tick_garrisons();
        }
        let shelter = b.index_of(1).unwrap();
        for (offset, damage, delay) in [(-128, 10, 2), (128, 37, 6), (-128, 10, 2)] {
            b.agents[shelter].cooldown = 0;
            b.shot_buf.clear();
            b.collect_shot(shelter, 4, 7, 7);
            b.fire_collected_shots(0);
            let shot = b.shots()[0];
            assert_eq!(shot.effect.damage, damage);
            assert_eq!(b.agents[shelter].cooldown, delay);
            assert_eq!(
                shot.effect.projectile_position,
                Some([896 + offset, 896 - offset, 0])
            );
            assert_eq!(
                b.passengers().map(|(_, u)| u.id).collect::<Vec<_>>(),
                [2, 3]
            );
        }
        // The next seat exits first. The remaining occupant now has the
        // first muzzle, their own weapon, and an unshared reload.
        assert!(b.exit_passenger(1, 4, 3));
        let shelter = b.index_of(1).unwrap();
        let q = b.agents[shelter].quarters.as_ref().unwrap();
        assert_eq!((q.firing_port, q.firing_count), (0, 1));
        b.agents[shelter].cooldown = 0;
        b.shot_buf.clear();
        b.collect_shot(shelter, 4, 7, 7);
        b.fire_collected_shots(0);
        assert_eq!(b.shots()[0].effect.damage, 10);
        assert_eq!(b.agents[shelter].cooldown, 5);
    }

    #[test]
    fn garrison_award_uses_the_current_fire_slot_and_announces_on_exit() {
        use crate::battle::{AbilityPulse, UnitAbilityBind, VeteranLevel};
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 4,
                y: 3,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 7,
                y: 7,
                hp: 100,
                kind: KIND_TANK,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        for (id, cost) in [(1, 500), (2, 100), (3, 100), (4, 300)] {
            assert!(b.configure_abilities(
                id,
                UnitAbilityBind {
                    cost,
                    trainable: false,
                    ..Default::default()
                }
            ));
        }
        for id in [2, 3] {
            assert!(b.configure_quarters(id, quarters_occupier(5, 10)));
            assert!(b.garrison(&[id], 1));
            b.tick_garrisons();
            assert!(b.is_carried(id));
        }
        let shelter = b.index_of(1).unwrap();
        b.rotate_garrison(shelter);
        assert!(b.abilities_award_kill(1, 4));
        assert_eq!(b.veteran_level(1), Some(VeteranLevel::None));
        b.tick_abilities();
        assert!(
            !b.ability_pulses()
                .iter()
                .any(|p| matches!(p, AbilityPulse::Promoted { .. }))
        );
        assert!(b.evacuate(1));
        drain_door_evac(&mut b, 1, 8);
        assert_eq!(b.veteran_level(2), Some(VeteranLevel::None));
        assert_eq!(b.veteran_level(3), Some(VeteranLevel::Veteran));
        b.tick_abilities();
        assert!(b.ability_pulses().contains(&AbilityPulse::Promoted {
            id: 3,
            level: VeteranLevel::Veteran
        }));
    }

    #[test]
    fn unbound_adjacent_still_embarks_immediately() {
        // scale==0 keeps the prior adjacent-embark contract for scripts / tests.
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.configure_quarters(1, quarters_building(3, true, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 15)));
        assert!(b.garrison(&[2], 1));
        assert!(matches!(
            b.agents[b.index_of(2).unwrap()].order,
            Order::Idle
        ));
        b.tick_garrisons();
        assert!(b.is_carried(2));
    }

    #[test]
    fn bound_multi_evacuate_walks_door_stride() {
        assert_door_stride(&[2, 3]);
    }

    #[test]
    fn lone_infantry_also_steps_out_from_the_threshold() {
        assert_door_stride(&[2]);
    }

    fn assert_door_stride(ids: &[u32]) {
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 5,
                y: 4,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        assert!(b.reserve_structure(1, 1, 1));
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.configure_quarters(3, quarters_occupier(5, 10)));
        let spec = UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: 5 * 256,
            damage: 10,
            rof: 8,
            speed: 12,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        assert!(b.configure(2, spec));
        assert!(b.configure(3, spec));
        assert!(b.configure_motion(2, 100));
        assert!(b.configure_motion(3, 100));
        assert!(b.garrison(ids, 1));
        for _ in 0..128 {
            if b.shelter_cargo_count(1) as usize == ids.len() {
                break;
            }
            for id in [2u32, 3] {
                if let Some(ui) = b.index_of(id) {
                    b.agents[ui].move_cooldown = 0;
                }
            }
            b.ensure_occupancy();
            b.resolve_movement();
            b.tick_garrisons();
        }
        assert_eq!(b.shelter_cargo_count(1) as usize, ids.len());
        assert!(b.begin_shelter_exit(1));
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
        let exits: Vec<_> = b.drain_shelter_exits().collect();
        assert_eq!(exits.len(), ids.len());
        for (id, dx, dy) in exits {
            assert_eq!((dx, dy), (5, 5));
            let ui = b.index_of(id).unwrap();
            assert!(
                b.stride_ticks(id) > 1,
                "each soldier walks from the same threshold"
            );
            assert_eq!(b.agents[ui].order, Order::Idle);
            assert_eq!(chebyshev(b.units[ui].x, b.units[ui].y, dx, dy), 1);
        }
    }
}
