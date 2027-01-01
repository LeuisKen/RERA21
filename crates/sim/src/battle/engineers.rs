//! Engineer capture / repair and spy infiltrate of buildings.
//! Neutral capture sites require `special.capturable` and no garrison capacity (not shelters).
//! Repair uses friendly (or neutral shelter) `Quarters::repairable` buildings below max HP.
//! Bridge huts allow service of broken spans regardless of the owning house.
//! Engineers of a computer house repair those buildings without the `repairable` test.
//! Infiltrate uses `Quarters::spyable` buildings of anyone who is not an ally of the
//! spy's house, map owners included, and spy `Quarters::infiltrate`.
//! Approach picks one footprint-edge cell; ticks keep a valid edge Move (no map-wide search).
//! Parent owns `Agent::engineer_target` / `special` / `quarters`, tick wiring, and defaults.

use super::{
    Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL,
    SIDE_PLAYER, chebyshev, entry::BuildingPulse, ground_path::NEIGH8, maneuvers::Maneuver,
};

/// Chebyshev distance to the footprint beyond which Attack-style approach (C4)
/// chases the building anchor via ordinary `next_step` instead of edge BFS.
/// Matches the monotone cutoff in `next_step` so far legs stay cheap on large maps.
const ATTACK_EDGE_BFS_RANGE: i32 = 8;

/// Why an engineer walks to a building.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Errand {
    /// A script or a hunt.
    Ordered,
    /// Guard walks up to a building without an order to claim it.
    Guard,
    /// The building changed hands on the way. The engineer walks on until its
    /// next mission visit.
    Lapsed,
    /// A player order keeps its intent even if control or alliances change.
    Capture,
    Repair,
}

#[derive(Clone, Copy)]
enum EngineerMode {
    /// Nothing to do here. The engineer steps off the building and survives.
    Decline,
    Capture,
    Repair,
    Infiltrate,
}

impl Battle {
    pub fn is_player_engineer(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|ui| self.capture_engineer_ok(ui))
    }

    /// Static target checks for pointer feedback. Reachability is evaluated on command.
    pub fn engineer_target(&self, id: u32, target: u32) -> Option<bool> {
        let ui = self.index_of(id)?;
        let ti = self.index_of(target)?;
        if self.winner.is_some() || !self.capture_engineer_ok(ui) {
            return None;
        }
        if self.engineer_can_claim(ui, ti) {
            Some(true)
        } else if self.repair_building_ok(ui, ti) {
            Some(false)
        } else {
            None
        }
    }

    /// Order a living player engineer to capture a living enemy capturable building
    /// or a neutral capturable site (`SIDE_NEUTRAL`, capturable, capacity 0).
    /// On success: cancels boarding, clears maneuver, stores `engineer_target`, and
    /// issues an approach move to a reachable empty footprint-edge cell when not adjacent.
    /// Consumption happens on a later [`Self::tick_engineers`] once Chebyshev-adjacent.
    pub fn capture(&mut self, id: u32, target: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if !self.capture_engineer_ok(ui) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if !self.engineer_can_claim(ui, ti) {
            return false;
        }

        self.commit_engineer_approach(ui, ti, Errand::Capture)
    }

    /// Order a living player engineer to repair a damaged repairable building.
    /// A bridge hut serves the span independently of the house that owns it.
    /// Consumes the engineer on a later [`Self::tick_engineers`] once adjacent.
    pub fn repair_building(&mut self, id: u32, target: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if !self.capture_engineer_ok(ui) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if !self.repair_building_ok(ui, ti) {
            return false;
        }
        self.commit_engineer_approach(ui, ti, Errand::Repair)
    }

    /// Admission for a spy hover. Reachability is checked when the order commits.
    pub fn can_infiltrate(&self, id: u32, target: u32) -> bool {
        self.infiltration_pair(id, target).is_some()
    }

    fn infiltration_pair(&self, id: u32, target: u32) -> Option<(usize, usize)> {
        let ui = self.index_of(id)?;
        let ti = self.index_of(target)?;
        (self.player_controls_at(ui) && self.can_spy_on(ui, ti)).then_some((ui, ti))
    }

    fn can_spy_on(&self, ui: usize, ti: usize) -> bool {
        self.winner.is_none() && self.infiltrate_spy_ok(ui) && self.infiltrate_building_ok(ui, ti)
    }

    /// A team's spy uses the same visit as one sent by the player.
    pub(super) fn begin_spy_visit(&mut self, ui: usize, ti: usize) -> bool {
        self.can_spy_on(ui, ti) && self.commit_engineer_approach(ui, ti, Errand::Ordered)
    }

    /// Order a living player spy to infiltrate a spyable building.
    /// Consumes the spy on a later [`Self::tick_engineers`] once adjacent.
    pub fn infiltrate(&mut self, id: u32, target: u32) -> bool {
        let Some((ui, ti)) = self.infiltration_pair(id, target) else {
            return false;
        };
        self.commit_engineer_approach(ui, ti, Errand::Ordered)
    }

    // Campaign allies do not run the enemy guard AI. Their scripted orders
    // still use computer capture and repair rules throughout the visit.
    pub(super) fn computer_engineer(&self, ui: usize) -> bool {
        self.computer_controlled(ui)
            || (self.campaign && self.units[ui].side == SIDE_ALLY && !self.player_controls_at(ui))
    }

    fn pending_engineer_action(&self, ui: usize, target: u32) -> Option<(usize, EngineerMode)> {
        let ti = self.index_of(target)?;
        match self.agents[ui].scan.errand {
            Errand::Capture => {
                return (self.capture_engineer_ok(ui) && self.engineer_can_claim(ui, ti))
                    .then_some((ti, EngineerMode::Capture));
            }
            Errand::Repair => {
                return (self.capture_engineer_ok(ui) && self.repair_building_ok(ui, ti))
                    .then_some((ti, EngineerMode::Repair));
            }
            _ => {}
        }
        if self.infiltrate_spy_ok(ui) && self.infiltrate_building_ok(ui, ti) {
            return Some((ti, EngineerMode::Infiltrate));
        }
        if self.computer_engineer(ui) {
            return self.computer_errand(ui, ti).map(|mode| (ti, mode));
        }
        if self.agents[ui].scan.errand == Errand::Guard || !self.capture_engineer_ok(ui) {
            return None;
        }
        if self.repair_building_ok(ui, ti) {
            Some((ti, EngineerMode::Repair))
        } else if self.engineer_can_claim(ui, ti) {
            Some((ti, EngineerMode::Capture))
        } else {
            None
        }
    }

    /// A computer engineer looks at its business again at every mission visit
    /// and when it arrives.
    fn computer_errand(&self, ui: usize, ti: usize) -> Option<EngineerMode> {
        if !self.engineer_ready(ui) {
            return None;
        }
        let a = &self.agents[ui];
        let claim = |mode| self.engineer_can_claim(ui, ti).then_some(mode);
        match a.scan.errand {
            Errand::Guard => claim(EngineerMode::Decline),
            Errand::Lapsed if self.tick >= a.ingress_visit => None,
            _ if self.engineer_serves(ui, ti) => {
                let damaged = self.units[ti].hp < self.unit_max_hp(ti);
                Some(if damaged || self.is_bridge_hut(ti) {
                    EngineerMode::Repair
                } else {
                    EngineerMode::Decline
                })
            }
            _ => claim(EngineerMode::Capture),
        }
    }

    /// Buildings that a computer engineer repairs instead of claiming: bridge
    /// huts, those of its own house and of declared allies, and civilian
    /// buildings that infantry can occupy.
    fn engineer_serves(&self, ui: usize, ti: usize) -> bool {
        let b = self.units[ti];
        b.hp > 0
            && b.kind == KIND_BASE
            && !self.is_controlled(b.id)
            && !self.building_up(ti)
            && (self.is_bridge_hut(ti)
                || self.declared_ally(ui, ti)
                || self.passive_owner(ti) && self.is_shelter_unit(ti))
    }

    /// A script sends its engineers to any building where they have business,
    /// even if nothing there needs repair yet.
    pub(super) fn begin_script_errand(&mut self, ui: usize, ti: usize) -> bool {
        (self.engineer_serves(ui, ti) || self.engineer_can_claim(ui, ti))
            && self.begin_engineer_contact(ui, ti, true)
    }

    pub(super) fn engineer_visit_valid(&self, ui: usize, target: u32) -> bool {
        self.pending_engineer_action(ui, target).is_some()
    }

    /// Advance pending capture / repair / infiltrate orders.
    pub(super) fn tick_engineers(&mut self) {
        let mut ui = 0;
        while ui < self.units.len() {
            let Some(target) = self.agents[ui].engineer_target else {
                ui += 1;
                continue;
            };
            let Some((ti, mode)) = self.pending_engineer_action(ui, target) else {
                self.clear_capture_at(ui);
                ui += 1;
                continue;
            };
            if !self.adjacent_to_capture_target(ui, ti) {
                self.ensure_occupancy();
                if self.capture_move_still_valid(ui, ti) {
                    ui += 1;
                    continue;
                }
                if let Some((x, y)) = self.ingress_approach_cell(ui, ti) {
                    self.ensure_capture_move(ui, x, y);
                } else {
                    self.clear_capture_at(ui);
                }
                ui += 1;
                continue;
            }
            // An edge is only a staging point. Finish the stride onto the
            // reserved footprint before changing the owner or consuming the actor.
            // Bridge access has already passed the road-level check above.
            if self.building_uses_ingress(ui) {
                if !self.on_shelter_footprint(ui, ti) {
                    let (x, y) = self.entry_goal(ti);
                    self.ensure_capture_move(ui, x, y);
                    ui += 1;
                    continue;
                }
                if self.agents[ui].move_cooldown > 0 {
                    self.agents[ui].order = Order::Idle;
                    ui += 1;
                    continue;
                }
            }
            match mode {
                EngineerMode::Decline => self.step_off_building(ui, ti),
                EngineerMode::Capture => self.apply_capture(ui, ti),
                EngineerMode::Repair => self.apply_repair(ui, ti),
                EngineerMode::Infiltrate => self.apply_infiltrate(ui, ti),
            }
            ui += 1;
        }
    }

    /// Follow the bearing toward the building entrance to the first edge cell.
    /// The final stride enters the footprint separately. A blocked direct route
    /// still uses the reachable perimeter search, and bridge huts keep their deck.
    pub(super) fn ingress_approach_cell(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.is_bridge_hut(ti) {
            let u = self.units[ui];
            let (bx, by, w, h) = self.capture_footprint(ti);
            let steps = (dist_to_rect(u.x, u.y, bx, by, w, h) - 1).max(0);
            let (gx, gy) = self.entry_goal(ti);
            let x = u.x + (gx - u.x).clamp(-steps, steps);
            let y = u.y + (gy - u.y).clamp(-steps, steps);
            if self.capture_edge_cell_valid(ui, ti, x, y)
                && self.monotone_step((u.x, u.y), (x, y), u.id).is_some()
            {
                return Some((x, y));
            }
        }
        self.capture_approach_cell(ui, ti)
    }

    /// Keep perimeter approach and interior strides aimed at the same cell.
    /// A repair facility's docking point is relative to its foundation centre.
    /// An exterior pad cannot be used as an interior landing.
    pub(super) fn entry_goal(&self, ti: usize) -> (i32, i32) {
        self.interior_dock(ti).unwrap_or_else(|| {
            let (x, y, w, h) = self.capture_footprint(ti);
            (x + w / 2, y + h / 2)
        })
    }

    pub(super) fn interior_dock(&self, ti: usize) -> Option<(i32, i32)> {
        let dock = &self.abilities.rows.get(ti)?.dock;
        if !dock.enabled || dock.offset.is_none() {
            return None;
        }
        let (x, y) = self.service_pad(ti);
        self.cell_on_shelter(ti, x, y).then_some((x, y))
    }

    fn commit_engineer_approach(&mut self, ui: usize, ti: usize, errand: Errand) -> bool {
        let (id, target) = (self.units[ui].id, self.units[ti].id);
        let adjacent = self.adjacent_to_capture_target(ui, ti);
        let approach = if adjacent {
            (self.agents[ui].motion.scale > 0).then(|| self.entry_goal(ti))
        } else {
            self.ensure_occupancy();
            let cell = self.ingress_approach_cell(ui, ti);
            if cell.is_none() {
                return false;
            }
            cell
        };

        self.cancel_boarding(&[id]);
        self.cancel_garrison(&[id]);
        self.cancel_entry(&[id]);
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        self.clear_maneuver(ui);
        self.agents[ui].engineer_target = Some(target);
        self.agents[ui].scan.errand = errand;
        self.begin_ingress(ui);
        self.agents[ui].retaliate = false;
        match approach {
            Some((x, y)) => {
                self.agents[ui].order = Order::Move { x, y };
            }
            None => {
                self.agents[ui].order = Order::Idle;
            }
        }
        true
    }

    /// A computer guard may navigate onto its target's foundation. Only
    /// an actual Capture mission can complete the transfer on arrival.
    pub(super) fn begin_engineer_contact(&mut self, ui: usize, ti: usize, hunt: bool) -> bool {
        if !self.engineer_ready(ui) || !self.commit_engineer_approach(ui, ti, Errand::Ordered) {
            return false;
        }
        let a = &mut self.agents[ui];
        a.hunting = false;
        if hunt {
            // An autonomous Hunt commits Capture during this object's
            // current mission visit. A player order waits for the next one.
            a.ingress_visit = self.tick;
            self.visit_ingress(ui);
        } else {
            a.scan.errand = Errand::Guard;
            a.ingress_visit = 0;
            a.maneuver = Maneuver::GuardMove;
        }
        true
    }

    /// Leave a building that offers nothing to this infantryman.
    pub(super) fn step_off_building(&mut self, ui: usize, ti: usize) {
        use super::infantry_scatter::Scatter;
        let Some(step) = self.undirected_scatter(ui, Some(ti)) else {
            return;
        };
        self.agents[ui].engineer_target = None;
        self.agents[ui].garrison_target = None;
        self.agents[ui].ingress_visit = 0;
        self.agents[ui].scan.errand = Errand::Ordered;
        match step {
            Scatter::Nearby(x, y) => {
                let a = &mut self.agents[ui];
                a.maneuver = Maneuver::GuardMove;
                a.order = Order::Move { x, y };
                // This arrival handler has consumed the last stride. Claim
                // the outward spot now, spending no second movement update.
                a.motion.walk_arrival = 0;
                self.resolve_movers(ui..ui + 1, false);
            }
            Scatter::Move(x, y) => {
                self.agents[ui].order = Order::Move { x, y };
                self.start_move_maneuver(ui, true);
            }
        }
    }

    /// Clear `engineer_target` (and idle) only for the given unit ids.
    pub(super) fn cancel_capture(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        for &id in ids {
            if let Some(ui) = self.index_of(id)
                && self.agents[ui].engineer_target.is_some()
            {
                self.clear_capture_at(ui);
            }
        }
    }

    fn capture_engineer_ok(&self, ui: usize) -> bool {
        self.player_controls_at(ui) && self.engineer_ready(ui)
    }

    /// Service orders belong to the current house, including during a
    /// temporary transfer. Changing control cancels the unfinished visit.
    fn engineer_ready(&self, ui: usize) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        if u.hp <= 0 || u.kind != KIND_INFANTRY {
            return false;
        }
        if !self.agents[ui].special.engineer {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY || self.agents[ui].motion.bridge_fall != 0 {
            return false;
        }
        true
    }

    pub(super) fn infiltrate_spy_ok(&self, ui: usize) -> bool {
        let u = self.units[ui];
        if u.hp <= 0 || u.kind != KIND_INFANTRY {
            return false;
        }
        if !self.agents[ui]
            .quarters
            .as_ref()
            .is_some_and(|q| q.infiltrate)
        {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY || self.agents[ui].motion.bridge_fall != 0 {
            return false;
        }
        true
    }

    /// Friendly structures, neutral shelters and bridge huts use the service
    /// cursor even when nothing needs repair.
    pub fn engineer_service_site(&self, ids: &[u32], target: u32) -> bool {
        let Some(id) = self.pointer_member(ids, target) else {
            return false;
        };
        match (self.index_of(id), self.index_of(target)) {
            (Some(ui), Some(ti)) => self.engineer_service_site_at(ui, ti),
            _ => false,
        }
    }

    pub(super) fn engineer_service_site_at(&self, ui: usize, ti: usize) -> bool {
        let u = self.units[ti];
        u.kind == KIND_BASE
            && u.hp > 0
            && (self.is_bridge_hut(ti)
                || self.declared_ally(ui, ti)
                || u.side == SIDE_NEUTRAL && self.is_shelter_unit(ti))
    }

    /// A repairable span, damaged friendly building or neutral shelter.
    fn repair_building_ok(&self, ui: usize, ti: usize) -> bool {
        if ti >= self.units.len() || ui >= self.units.len() {
            return false;
        }
        let b = self.units[ti];
        if b.hp <= 0 || b.kind != KIND_BASE {
            return false;
        }
        let Some(quarters) = self.agents[ti].quarters.as_ref() else {
            return false;
        };
        if self.is_controlled(b.id) {
            return false;
        }
        if self.building_up(ti) || !quarters.repairable {
            return false;
        }
        if quarters.bridge_repair_hut {
            // A hut can serve its span even at full HP or under a hostile owner.
            return self.field_bridge_repairable(b.x, b.y);
        }
        if b.hp >= self.unit_max_hp(ti) {
            return false;
        }
        if b.side == SIDE_NEUTRAL {
            return self.is_shelter_unit(ti);
        }
        self.declared_ally(ui, ti)
    }

    fn infiltrate_building_ok(&self, ui: usize, ti: usize) -> bool {
        if ti >= self.units.len() || ui >= self.units.len() {
            return false;
        }
        let b = self.units[ti];
        if b.hp <= 0 || b.kind != KIND_BASE {
            return false;
        }
        if !self.agents[ti].quarters.as_ref().is_some_and(|q| q.spyable) {
            return false;
        }
        if self.is_controlled(b.id) {
            return false;
        }
        if self.building_up(ti) {
            return false;
        }
        let side = self.units[ui].side;
        // The buildings of a map owner are open to every spy but those of its allies.
        if b.side == SIDE_NEUTRAL {
            return self.civilian_contact(ui, ti);
        }
        if self.campaign {
            return self.hostile_contact(ui, ti);
        }
        if b.side == side {
            return false;
        }
        if self.skirmish_configured() {
            return self.hostile(side, b.side);
        }
        // Default duel: only the opposing combatant seat.
        matches!(
            (side, b.side),
            (SIDE_PLAYER, SIDE_ENEMY)
                | (SIDE_ENEMY, SIDE_PLAYER)
                | (SIDE_ALLY, SIDE_ENEMY)
                | (SIDE_ENEMY, SIDE_ALLY)
        )
    }

    fn apply_repair(&mut self, eng_ui: usize, building_ui: usize) {
        let building_id = self.units[building_ui].id;
        let eng_id = self.units[eng_ui].id;
        if self.is_bridge_hut(building_ui) {
            let hut = self.units[building_ui];
            let restored = self.engineer_restore_span(hut.x, hut.y);
            // A computer engineer goes inside even if the span is intact.
            if !restored && !self.computer_engineer(eng_ui) {
                self.clear_capture_at(eng_ui);
                return;
            }
            // Capture both cells before consuming the engineer. The alert
            // belongs to the engineer's house, the effect to the repair hut.
            if restored {
                let engineer = self.units[eng_ui];
                self.push_radar_event(
                    super::RadarEventKind::BridgeRepaired,
                    engineer.side,
                    (engineer.x, engineer.y),
                    (hut.x, hut.y),
                );
            }
        } else {
            self.units[building_ui].hp = self.unit_max_hp(building_ui);
            self.set_auto_repair(building_id, false);
            self.agents[building_ui].order = Order::Idle;
            self.agents[building_ui].retaliate = false;
            let [x, y, _] = self.object_center_256(building_ui);
            self.facility_cues.push(super::FacilityCue::Repaired {
                building: building_id,
                side: self.units[building_ui].side,
                x: (x + 128).div_euclid(256),
                y: (y + 128).div_euclid(256),
            });
        }

        self.units[eng_ui].hp = 0;
        self.agents[eng_ui].engineer_target = None;
        self.agents[eng_ui].order = Order::Idle;
        self.agents[eng_ui].retaliate = false;
        self.clear_maneuver(eng_ui);

        self.record_campaign_event(super::CampaignEvent::Enter {
            target: building_id,
            actor: eng_id,
        });
        self.record_campaign_event(super::CampaignEvent::Consumed { id: eng_id });
        self.push_building_pulse(BuildingPulse::Repaired {
            building: building_id,
            actor: eng_id,
        });

        // Building is full — drop other engineers still targeting it for repair.
        let n = self.agents.len();
        let mut i = 0;
        while i < n {
            if self.agents[i].engineer_target == Some(building_id)
                && self.agents[i].scan.errand == Errand::Repair
            {
                self.clear_capture_at(i);
            }
            i = i.saturating_add(1);
        }
    }

    fn apply_infiltrate(&mut self, spy_ui: usize, building_ui: usize) {
        let building_id = self.units[building_ui].id;
        let spy_id = self.units[spy_ui].id;
        let spy_side = self.units[spy_ui].side;

        self.units[spy_ui].hp = 0;
        self.agents[spy_ui].engineer_target = None;
        self.agents[spy_ui].order = Order::Idle;
        self.agents[spy_ui].retaliate = false;
        self.clear_maneuver(spy_ui);

        self.record_campaign_event(super::CampaignEvent::Enter {
            target: building_id,
            actor: spy_id,
        });
        self.record_campaign_event(super::CampaignEvent::Consumed { id: spy_id });
        self.push_building_pulse(BuildingPulse::Infiltrated {
            building: building_id,
            actor: spy_id,
            side: spy_side,
            house: self.controlling_house(spy_ui),
        });
    }

    pub(super) fn engineer_can_claim(&self, ui: usize, ti: usize) -> bool {
        if ti >= self.units.len() {
            return false;
        }
        let u = self.units[ti];
        if u.hp <= 0 || u.kind != KIND_BASE {
            return false;
        }
        if self.is_bridge_hut(ti) || !self.agents[ti].special.capturable {
            return false;
        }
        if self.is_controlled(u.id) {
            return false;
        }
        match u.side {
            // Neutral / special map sites only: Capturable=yes and no garrison capacity.
            // Ordinary shelters (capacity > 0) stay on the garrison path.
            SIDE_NEUTRAL => {
                let capacity = self.agents[ti]
                    .quarters
                    .as_ref()
                    .map(|q| q.capacity)
                    .unwrap_or(0);
                capacity == 0
            }
            _ => self.hostile_contact(ui, ti) && !self.declared_ally(ui, ti),
        }
    }

    /// Chebyshev ≤ 1 to the building footprint via O(1) rectangle clamp.
    pub(super) fn adjacent_to_capture_target(&self, ui: usize, ti: usize) -> bool {
        let eng = self.units[ui];
        let (bx, by, w, h) = self.capture_footprint(ti);
        dist_to_rect(eng.x, eng.y, bx, by, w, h) <= 1
            && (!self.is_bridge_hut(ti)
                || self.hut_level_matches(ti, eng.x, eng.y, self.unit_on_bridge(eng.id)))
    }

    pub(super) fn is_bridge_hut(&self, ti: usize) -> bool {
        self.agents[ti]
            .quarters
            .as_ref()
            .is_some_and(|q| q.bridge_repair_hut)
    }

    fn hut_level_matches(&self, ti: usize, x: i32, y: i32, deck: bool) -> bool {
        let Some(grid) = self.terrain_grid() else {
            return true;
        };
        let hut = self.units[ti];
        grid.get(hut.x, hut.y)
            .zip(grid.get(x, y))
            .is_some_and(|(hut, edge)| hut.height(false) == edge.height(deck))
    }

    // Use the same two-layer route search as ordinary movement. A surface-only
    // flood can reject the bridge leading to the hut or accept a cell below it.
    fn hut_approach(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        let (x, y, w, h) = self.capture_footprint(ti);
        let eng = self.units[ui];
        let mut edges = alloc::vec::Vec::new();
        for cy in y - 1..=y + h {
            for cx in x - 1..=x + w {
                if self.capture_edge_cell_valid(ui, ti, cx, cy) {
                    edges.push((eng.x.abs_diff(cx) + eng.y.abs_diff(cy), cy, cx));
                }
            }
        }
        edges.sort_unstable();
        let start = (eng.x, eng.y);
        // This is an admission check. A partial move toward a sealed
        // destination cannot establish reachability.
        let saved = core::mem::replace(&mut self.agents[ui].order, Order::Idle);
        let result = self.with_path_playable_gate(true, |battle| {
            edges.into_iter().find_map(|(_, y, x)| {
                let to = (x, y);
                (start == to || battle.ground_step(start, to, eng.id).is_some()).then_some(to)
            })
        });
        self.agents[ui].order = saved;
        result
    }

    fn capture_footprint(&self, ti: usize) -> (i32, i32, i32, i32) {
        let b = self.units[ti];
        match self.footprint(b.id) {
            Some(fp) => (b.x, b.y, fp.w.max(1), fp.h.max(1)),
            None => (b.x, b.y, 1, 1),
        }
    }

    /// Goal for footprint approach while an Attack order is held (C4).
    ///
    /// - Sticky: reuse a still-valid edge pinned in [`Maneuver::Advance`] so a detour
    ///   that temporarily leaves the near band does not flip back to the anchor
    ///   (avoids oscillation when the near ring is partly sealed).
    /// - Far (`dist > ATTACK_EDGE_BFS_RANGE`): building anchor — ordinary `next_step`
    ///   (monotone / field) walks toward the structure without a per-step map flood.
    /// - Near: existing edge BFS; pin the result in `Advance` (no new Agent fields).
    ///
    /// Island / water edges stay correct because standability uses the unit's mobility
    /// (amphibious may stand on water cells of the outer ring).
    pub(super) fn capture_attack_approach_goal(
        &mut self,
        ui: usize,
        ti: usize,
    ) -> Option<(i32, i32)> {
        self.ensure_occupancy();
        if let Some(edge) = self.capture_pinned_edge(ui, ti) {
            return Some(edge);
        }
        let (bx, by, w, h) = self.capture_footprint(ti);
        let u = self.units[ui];
        let dist = dist_to_rect(u.x, u.y, bx, by, w, h);
        if dist > ATTACK_EDGE_BFS_RANGE {
            // Drop a stale Advance pin; Hold / None stay untouched.
            if matches!(self.agents[ui].maneuver, Maneuver::Advance { .. }) {
                self.agents[ui].maneuver = Maneuver::None;
            }
            return Some((bx, by));
        }
        let (x, y) = if self.is_walking_infantry(ui) {
            self.ingress_approach_cell(ui, ti)?
        } else {
            self.capture_approach_cell(ui, ti)?
        };
        self.agents[ui].maneuver = Maneuver::Advance { x, y };
        Some((x, y))
    }

    /// Still-valid edge coordinates stored in [`Maneuver::Advance`], if any.
    fn capture_pinned_edge(&self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        let Maneuver::Advance { x, y } = self.agents[ui].maneuver else {
            return None;
        };
        if self.capture_edge_cell_valid(ui, ti, x, y) {
            Some((x, y))
        } else {
            None
        }
    }

    /// First *reachable* empty terrain-passable cell on the footprint outer ring by
    /// stride count, using the same directions as the subsequent movement order.
    /// Stops at the first hit — no full-map flood, no building interior, no water/walls.
    /// Order / re-path only; not a per-tick hot path when the edge Move stays valid.
    pub(super) fn capture_approach_cell(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if self.is_bridge_hut(ti) && self.terrain_grid().is_some() {
            return self.hut_approach(ui, ti);
        }
        let eng = self.units[ui];
        let self_id = eng.id;
        let mode = self.agents[ui].mobility;
        let (bx, by, w, h) = self.capture_footprint(ti);
        if mode != MOBILITY_FLY && self.terrain_grid().is_some() {
            // Only a cell on the destination surface can end the approach.
            // A deck over water or traffic below a bridge can be transit.
            return self.ground_approach(
                ui,
                |x, y| cell_in_rect(x, y, bx, by, w, h),
                |b, x, y, upper| {
                    dist_to_rect(x, y, bx, by, w, h) == 1
                        && !upper
                        && b.capture_edge_standable(x, y, mode, self_id)
                },
            );
        }
        let start = self.cell_index(eng.x, eng.y)?;
        // At a fenced entrance the only legal crossing may be diagonal.
        // The coarse movement backend only visits the four cardinal neighbours.
        let directions = if self.uses_ground_edges(ui, eng.x, eng.y) {
            &NEIGH8[..]
        } else {
            &NEIGH8[..4]
        };

        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        self.bfs_queue.clear();
        self.bfs_seen[start] = self.bfs_stamp;
        self.bfs_queue.push_back(start as i32);

        while let Some(cur) = self.bfs_queue.pop_front() {
            let (cx, cy) = self.cell_xy(cur as usize);
            // Goal check on pop: first standable footprint-edge cell is shortest.
            if !cell_in_rect(cx, cy, bx, by, w, h)
                && dist_to_rect(cx, cy, bx, by, w, h) == 1
                && self.capture_edge_standable(cx, cy, mode, self_id)
            {
                return Some((cx, cy));
            }
            for &(dx, dy) in directions {
                let (nx, ny) = (cx + dx, cy + dy);
                if cell_in_rect(nx, ny, bx, by, w, h) {
                    continue;
                }
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                if self.bfs_seen[ni] == self.bfs_stamp {
                    continue;
                }
                // Match the movement layer. Other infantry can be standing
                // on the route without owning every spot in their cell.
                if !self.capture_edge_standable(nx, ny, mode, self_id)
                    || !self.ground_edge_ok(cur as usize, ni, mode, self_id)
                {
                    continue;
                }
                self.bfs_seen[ni] = self.bfs_stamp;
                self.bfs_queue.push_back(ni as i32);
            }
        }
        None
    }

    fn capture_edge_standable(&self, x: i32, y: i32, mode: u8, self_id: u32) -> bool {
        if !self.terrain_passable(x, y, mode) {
            return false;
        }
        let Some(i) = self.cell_index(x, y) else {
            return false;
        };
        self.layer_mark(i, mode) == 0 || self.passable_for(x, y, self_id)
    }

    /// True when the current Move still targets a standable footprint-edge cell.
    pub(super) fn capture_move_still_valid(&self, ui: usize, ti: usize) -> bool {
        let Order::Move { x, y } = self.agents[ui].order else {
            return false;
        };
        self.capture_edge_cell_valid(ui, ti, x, y)
    }

    /// Standable footprint outer-ring cell for `ui` against building `ti`.
    pub(super) fn capture_edge_cell_valid(&self, ui: usize, ti: usize, x: i32, y: i32) -> bool {
        let mode = self.agents[ui].mobility;
        let self_id = self.units[ui].id;
        let (bx, by, w, h) = self.capture_footprint(ti);
        if cell_in_rect(x, y, bx, by, w, h) {
            return false;
        }
        if dist_to_rect(x, y, bx, by, w, h) != 1 {
            return false;
        }
        if self.is_bridge_hut(ti) {
            let Some((cell, deck)) = self.move_surface(x, y, mode, Some(self_id)) else {
                return false;
            };
            let mark = self.deck_mark(cell, deck && self.high_deck_at(cell));
            return self.cell_playable(x, y)
                && self.hut_level_matches(ti, x, y, deck)
                && (mark == 0 || mark == ui as u32 + 1);
        }
        self.capture_edge_standable(x, y, mode, self_id)
    }

    fn ensure_capture_move(&mut self, ui: usize, x: i32, y: i32) {
        match self.agents[ui].order {
            Order::Move { x: ox, y: oy } if ox == x && oy == y => {}
            _ => {
                self.agents[ui].order = Order::Move { x, y };
                self.agents[ui].retaliate = false;
            }
        }
    }

    fn clear_capture_at(&mut self, ui: usize) {
        if ui >= self.agents.len() {
            return;
        }
        self.agents[ui].ingress_visit = 0;
        self.agents[ui].scan.errand = Errand::Ordered;
        if let Some(ti) = self.agents[ui]
            .engineer_target
            .take()
            .and_then(|id| self.index_of(id))
            && self.on_shelter_footprint(ui, ti)
        {
            self.eject_ingress_to_door(ui, ti);
        }
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.clear_maneuver(ui);
    }

    fn apply_capture(&mut self, eng_ui: usize, building_ui: usize) {
        let building_id = self.units[building_ui].id;
        let eng_id = self.units[eng_ui].id;
        let prior_side = self.units[building_ui].side;
        let prior_house = self.controlling_house(building_ui);
        let new_side = self.units[eng_ui].side;
        let house = self.mission_house(eng_id);
        // Flip ownership; keep hp / id / footprint.
        self.detach_scenario_control(&[building_id]);
        let parked: alloc::vec::Vec<_> = self.parked_aircraft(building_ui).collect();
        self.clear_entries_for_building(building_id);
        if let Some(i) = self
            .entries
            .cloning_sites
            .iter()
            .position(|&id| id == building_id)
        {
            self.entries.cloning_sites[i..].rotate_left(1);
        }
        self.clear_scenario_orders(building_ui);
        self.set_auto_repair(building_id, false);
        self.transfer_owner(building_ui, new_side, house.map(|slot| (slot, new_side)));
        self.agents[building_ui].scan.retarget(self.tick);
        if let Some(row) = self.abilities.rows.get_mut(building_ui) {
            row.captured = true;
        }
        self.clear_maneuver(building_ui);

        // Consume engineer this tick; cull_dead removes the corpse later.
        self.units[eng_ui].hp = 0;
        self.agents[eng_ui].engineer_target = None;
        self.agents[eng_ui].order = Order::Idle;
        self.agents[eng_ui].retaliate = false;
        self.clear_maneuver(eng_ui);

        // Campaign observe order: Enter → Consumed → OwnerChanged (if house flipped).
        // Consumed is not ordinary combat Destroyed.
        self.record_campaign_event(super::CampaignEvent::Enter {
            target: building_id,
            actor: eng_id,
        });
        self.record_campaign_event(super::CampaignEvent::Consumed { id: eng_id });
        if prior_side != new_side || prior_house != self.controlling_house(building_ui) {
            self.record_campaign_event(super::CampaignEvent::OwnerChanged { id: building_id });
            if !self.passive_owner(building_ui) {
                let building = &self.units[building_ui];
                self.facility_cues.push(super::FacilityCue::Captured {
                    tick: self.tick,
                    building: building_id,
                    source: self.agents[building_ui].catalog_index,
                    prior_side,
                    side: new_side,
                    x: building.x,
                    y: building.y,
                });
            }
            if !parked.is_empty() {
                self.detach_scenario_control(&parked);
                for id in parked {
                    if let Some(i) = self.index_of(id) {
                        self.clear_scenario_orders(i);
                        self.transfer_owner(i, new_side, house.map(|slot| (slot, new_side)));
                        self.record_campaign_event(super::CampaignEvent::OwnerChanged { id });
                    }
                }
            }
        }

        // Other engineers targeting this building lose the order (now friendly).
        self.lapse_errands(building_id);
        let n = self.agents.len();
        let mut i = 0;
        while i < n {
            if self.agents[i].engineer_target == Some(building_id)
                && self.agents[i].scan.errand != Errand::Lapsed
                && self.declared_ally(i, building_ui)
            {
                self.clear_capture_at(i);
            }
            i = i.saturating_add(1);
        }
    }

    /// The building passed to a friend of these engineers. Those of the
    /// computer notice at their next mission visit.
    pub(super) fn lapse_errands(&mut self, building: u32) {
        let Some(ti) = self.index_of(building) else {
            return;
        };
        for i in 0..self.agents.len() {
            if self.agents[i].engineer_target == Some(building)
                && self.agents[i].special.engineer
                && self.agents[i].scan.errand == Errand::Ordered
                && self.computer_engineer(i)
                && self.declared_ally(i, ti)
            {
                self.agents[i].scan.errand = Errand::Lapsed;
            }
        }
    }
}

/// Chebyshev distance from `(px,py)` to the axis-aligned footprint rectangle.
fn dist_to_rect(px: i32, py: i32, bx: i32, by: i32, w: i32, h: i32) -> i32 {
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
    chebyshev(px, py, cx, cy)
}

fn cell_in_rect(x: i32, y: i32, ox: i32, oy: i32, w: i32, h: i32) -> bool {
    x >= ox && y >= oy && x < ox.saturating_add(w) && y < oy.saturating_add(h)
}

#[cfg(test)]
mod tests;
