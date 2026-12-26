//! Engineer capture / repair and spy infiltrate of buildings.
//! Neutral capture sites require `special.capturable` and no garrison capacity (not shelters).
//! Repair uses friendly (or neutral shelter) `Quarters::repairable` buildings below max HP.
//! Engineers of a computer house repair those buildings without the `repairable` test.
//! Infiltrate uses `Quarters::spyable` buildings of anyone who is not an ally of the
//! spy's house, map owners included, and spy `Quarters::infiltrate`.
//! Approach picks one footprint-edge cell; ticks keep a valid edge Move (no map-wide search).
//! Parent owns `Agent::engineer_target` / `special` / `quarters`, tick wiring, and defaults.

use super::{
    Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL,
    SIDE_PLAYER, chebyshev, entry::BuildingPulse, maneuvers::Maneuver, neighbors4,
};

/// Chebyshev distance to the footprint beyond which Attack-style approach (C4)
/// chases the building anchor via ordinary `next_step` instead of edge BFS.
/// Matches the monotone cutoff in `next_step` so far legs stay cheap on large maps.
const ATTACK_EDGE_BFS_RANGE: i32 = 8;

/// Why an engineer walks to a building.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Errand {
    /// An order from the player, a script or a hunt.
    Ordered,
    /// Guard walks up to a building without an order to claim it.
    Guard,
    /// The building changed hands on the way. The engineer walks on until its
    /// next mission visit.
    Lapsed,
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

        if !self.adjacent_to_capture_target(ui, ti) {
            self.ensure_occupancy();
            if self.ingress_approach_cell(ui, ti).is_none() {
                return false;
            }
        }
        self.commit_engineer_approach(id, target, ui, ti)
    }

    /// Order a living player engineer to repair a damaged repairable building.
    /// Friendly combatant buildings, or neutral shelters with `repairable`, are admitted.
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
        self.commit_engineer_approach(id, target, ui, ti)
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
        self.can_spy_on(ui, ti)
            && self.commit_engineer_approach(self.units[ui].id, self.units[ti].id, ui, ti)
    }

    /// Order a living player spy to infiltrate a spyable building.
    /// Consumes the spy on a later [`Self::tick_engineers`] once adjacent.
    pub fn infiltrate(&mut self, id: u32, target: u32) -> bool {
        let Some((ui, ti)) = self.infiltration_pair(id, target) else {
            return false;
        };
        self.commit_engineer_approach(id, target, ui, ti)
    }

    fn pending_engineer_action(&self, ui: usize, target: u32) -> Option<(usize, EngineerMode)> {
        let ti = self.index_of(target)?;
        if self.infiltrate_spy_ok(ui) && self.infiltrate_building_ok(ui, ti) {
            return Some((ti, EngineerMode::Infiltrate));
        }
        if self.computer_controlled(ui) {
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
        if !self.engineer_side_ok(ui, self.units[ui].side) {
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
            // A bridge hut is serviced from its matching road level.
            if !self.is_bridge_hut(ti) && self.building_uses_ingress(ui) {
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

    /// Follow the bearing toward the building's center to the first edge cell.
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

    pub(super) fn entry_goal(&self, ti: usize) -> (i32, i32) {
        let (x, y, w, h) = self.capture_footprint(ti);
        (x + w / 2, y + h / 2)
    }

    fn commit_engineer_approach(&mut self, id: u32, target: u32, ui: usize, ti: usize) -> bool {
        let adjacent = self.adjacent_to_capture_target(ui, ti);
        let approach = if adjacent {
            (self.agents[ui].motion.scale > 0 && !self.is_bridge_hut(ti))
                .then(|| self.entry_goal(ti))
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
        self.agents[ui].scan.errand = Errand::Ordered;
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
        let (id, target) = (self.units[ui].id, self.units[ti].id);
        if !self.engineer_side_ok(ui, self.units[ui].side)
            || !self.commit_engineer_approach(id, target, ui, ti)
        {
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
            if let Some(ui) = self.index_of(id) {
                if self.agents[ui].engineer_target.is_some() {
                    self.clear_capture_at(ui);
                }
            }
        }
    }

    fn capture_engineer_ok(&self, ui: usize) -> bool {
        self.engineer_side_ok(ui, SIDE_PLAYER)
    }

    /// Living engineer infantry of `side` (player path hard-codes [`SIDE_PLAYER`]).
    fn engineer_side_ok(&self, ui: usize, side: u8) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        if u.side != side || u.hp <= 0 || u.kind != KIND_INFANTRY {
            return false;
        }
        if !self.agents[ui].special.engineer {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY || self.agents[ui].motion.bridge_fall != 0 {
            return false;
        }
        if self.is_controlled(u.id) {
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
        if self.is_controlled(u.id) {
            return false;
        }
        true
    }

    /// Friendly structures, neutral shelters and bridge huts use the service
    /// cursor even when nothing needs repair.
    pub fn engineer_service_site(&self, target: u32) -> bool {
        self.index_of(target).is_some_and(|ti| {
            let u = self.units[ti];
            u.kind == KIND_BASE
                && u.hp > 0
                && (self.agents[ti].common_ally && u.side == SIDE_NEUTRAL
                    || self.considers_friendly(
                        SIDE_PLAYER,
                        self.viewer_house(SIDE_PLAYER),
                        u.side,
                        self.controlling_house(ti),
                    )
                    || (u.side == SIDE_NEUTRAL
                        && (self.is_shelter_unit(ti) || self.is_bridge_hut(ti))))
        })
    }

    /// A damaged friendly building or a neutral shelter the engineer may service.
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
        if self.building_up(ti) {
            return false;
        }
        let side = self.units[ui].side;
        if quarters.bridge_repair_hut {
            // An intact, immune hut is a control point for its span.
            return (b.side == SIDE_NEUTRAL || self.allied(side, b.side))
                && self.field_bridge_repairable(b.x, b.y);
        }
        if !quarters.repairable || b.hp >= self.unit_max_hp(ti) {
            return false;
        }
        if b.side == SIDE_NEUTRAL {
            return self.is_shelter_unit(ti);
        }
        self.allied(side, b.side)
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
            if !restored && !self.computer_controlled(eng_ui) {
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
            if self.agents[i].engineer_target == Some(building_id) && self.capture_engineer_ok(i) {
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
            side => self.hostile(self.units[ui].side, side) && !self.declared_ally(ui, ti),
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
    /// 4-neighbour BFS distance from the engineer (FIFO + stable N,E,S,W ties).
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
        let start = self.cell_index(eng.x, eng.y)?;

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
            for (nx, ny) in neighbors4(cx, cy) {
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
        {
            if self.on_shelter_footprint(ui, ti) {
                self.eject_ingress_to_door(ui, ti);
            }
        }
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.clear_maneuver(ui);
    }

    fn apply_capture(&mut self, eng_ui: usize, building_ui: usize) {
        let building_id = self.units[building_ui].id;
        let eng_id = self.units[eng_ui].id;
        let prior_side = self.units[building_ui].side;
        let new_side = self.units[eng_ui].side;
        let house = self.mission_house(eng_id);
        // Flip ownership; keep hp / id / footprint.
        self.detach_scenario_control(&[building_id]);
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
        self.assign_side(building_ui, new_side);
        self.agents[building_ui].house = house.map(|slot| (slot, new_side));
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
        if prior_side != new_side {
            self.record_campaign_event(super::CampaignEvent::OwnerChanged { id: building_id });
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
                && self.computer_controlled(i)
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
mod tests {
    use super::super::{CampaignEvent, KIND_TANK, MOBILITY_FLY, SIDE_ALLY, Unit, default_hp};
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

    fn mark_engineer(b: &mut Battle, id: u32) {
        let i = b.index_of(id).unwrap();
        b.agents[i].special.engineer = true;
    }

    fn mark_capturable(b: &mut Battle, id: u32) {
        let i = b.index_of(id).unwrap();
        b.agents[i].special.capturable = true;
    }

    fn guarded_engineer(x: i32) -> Battle {
        use crate::battle::{LocomotorKind, UnitSpec, WeaponSpec};
        let mut b = Battle::new(
            18,
            18,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, x, 8),
                u(2, SIDE_PLAYER, KIND_BASE, 6, 6),
                u(3, SIDE_ENEMY, KIND_BASE, 15, 15),
            ],
            open_map(18, 18),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(10), []);
        b.assign_mission_house(1, 20);
        b.assign_mission_house(2, 10);
        b.set_passive_search(27, None);
        b.set_ingress_ticks(14, 14);
        b.set_ground_move_ticks(14);
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.reserve_structure(2, 2, 2));
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 75,
                targets: 1,
                range_256: 384,
                damage: 1,
                rof: 20,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: Some(WeaponSpec {
                    targets: 1,
                    range_256: 5 * 256,
                    damage: 1,
                    rof: 0,
                    verses: [1000; 11],
                }),
            }
        ));
        for id in [2, 3] {
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 750,
                    targets: 0,
                    range_256: 0,
                    damage: 0,
                    rof: 0,
                    speed: 0,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                }
            ));
        }
        assert!(b.configure_locomotor(1, LocomotorKind::Foot));
        assert!(b.configure_motion(1, 100));
        b.seed_infantry_spots(&[(1, 2)]);
        b.scenario_ground_guard(1, 26);
        b
    }

    #[test]
    fn engineer_guard_scans_on_first_passive_deadline_and_leaves_without_claiming() {
        let mut b = guarded_engineer(7);
        let hp = b.units[1].hp;
        for _ in 0..45 {
            b.tick();
        }
        assert_eq!(b.agents[0].engineer_target, None);
        let start = b.surface_position(1).unwrap().0;
        b.tick();
        assert_eq!(b.agents[0].engineer_target, Some(2));
        assert_eq!(b.agents[0].scan.errand, Errand::Guard);
        assert_eq!(b.agents[0].ingress_visit, 0);
        assert_eq!(b.surface_position(1).unwrap().0, start);
        let arrival = b.agents[0].motion.walk_arrival;
        b.tick();
        assert_ne!(b.surface_position(1).unwrap().0, start);
        for _ in b.tick..arrival {
            b.tick();
        }
        assert_eq!(b.agents[0].engineer_target, None);
        assert_eq!(b.agents[0].scan.errand, Errand::Ordered);
        assert!(!b.on_shelter_footprint(0, 1));
        assert_eq!(b.mission_house(2), Some(10));
        assert_eq!(b.units[1].hp, hp);
    }

    #[test]
    fn engineer_scanner_respects_range_alliances_and_player_control() {
        for (x, allied, human, expected) in [
            (11, false, false, Some(2)),
            (14, false, false, None),
            (11, true, false, None),
            (11, false, true, None),
        ] {
            let mut b = guarded_engineer(x);
            if allied {
                b.set_house_alliance(20, 10, true);
            }
            if human {
                b.units[0].side = SIDE_PLAYER;
                b.units[1].side = SIDE_ENEMY;
                b.assign_mission_house(1, 10);
                b.assign_mission_house(2, 20);
            }
            for _ in 0..46 {
                b.tick();
            }
            assert_eq!(b.agents[0].engineer_target, expected);
        }
    }

    #[test]
    fn engineer_hunt_promotes_a_guard_stride_and_transfers_the_actual_house() {
        let mut b = guarded_engineer(7);
        for _ in 0..46 {
            b.tick();
        }
        let arrival = b.agents[0].motion.walk_arrival;
        b.agents[0].hunting = true;
        b.agents[0].scan.visit = b.tick + 1;
        b.tick();
        assert_eq!(b.agents[0].motion.walk_arrival, arrival);
        assert!((14..=16).contains(&(b.agents[0].ingress_visit - b.tick)));
        assert_eq!(b.agents[0].scan.errand, Errand::Ordered);
        assert_eq!(b.agents[0].engineer_target, Some(2));
        assert_eq!(b.mission_house(2), Some(10));
        for _ in b.tick..arrival {
            b.tick();
        }
        assert_eq!(b.mission_house(2), Some(20));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
        assert!(b.index_of(1).is_none());
        assert!(
            b.campaign_events()
                .contains(&CampaignEvent::OwnerChanged { id: 2 })
        );
    }

    #[test]
    fn engineer_hunt_seeks_a_capturable_foundation_beyond_passive_scanner_reach() {
        let mut b = guarded_engineer(14);
        b.agents[0].hunting = true;
        b.tick();
        let due = b.agents[0].ingress_visit;
        assert!((14..=16).contains(&(due - b.tick)));
        b.tick();
        assert_eq!(b.agents[0].ingress_visit, due);
        assert_eq!(b.agents[0].engineer_target, Some(2));
        assert_eq!(b.agents[0].scan.errand, Errand::Ordered);
        assert!(!b.agents[0].hunting);
    }

    /// What is left of a scripted engineer and of the building it was sent to.
    fn scripted_visit(prepare: impl Fn(&mut Battle)) -> (bool, i32, Option<u32>) {
        let mut b = guarded_engineer(9);
        b.units[1].hp = 300;
        prepare(&mut b);
        for _ in 0..400 {
            b.script_engage_structure(SIDE_ENEMY, &[1], 2);
            b.tick();
        }
        let building = b.units[b.index_of(2).unwrap()];
        (b.index_of(1).is_some(), building.hp, b.mission_house(2))
    }

    #[test]
    fn scripted_engineers_repair_friendly_and_civilian_buildings() {
        let full = 750;
        let own = |b: &mut Battle| {
            b.units[1].side = SIDE_ENEMY;
            b.assign_mission_house(2, 20);
        };
        let civilian = |b: &mut Battle| {
            b.units[1].side = SIDE_NEUTRAL;
            b.assign_mission_house(2, 30);
            assert!(b.configure_quarters(
                2,
                crate::battle::Quarters {
                    capacity: 5,
                    ..Default::default()
                }
            ));
        };
        // No building here is marked as repairable.
        assert_eq!(scripted_visit(own), (false, full, Some(20)));
        assert_eq!(
            scripted_visit(|b| b.set_house_alliance(20, 10, true)),
            (false, full, Some(10))
        );
        assert_eq!(scripted_visit(civilian), (false, full, Some(30)));
        // A civilian building without room for infantry is claimed.
        assert_eq!(
            scripted_visit(|b| {
                civilian(b);
                b.configure_quarters(2, Default::default());
            }),
            (false, 300, Some(20))
        );
        // The engineer leaves again if nothing is damaged.
        assert_eq!(
            scripted_visit(|b| {
                own(b);
                b.units[1].hp = full;
            }),
            (true, full, Some(20))
        );
        // It stays away from a hostile building that nobody can claim.
        assert_eq!(
            scripted_visit(|b| b.agents[1].special.capturable = false),
            (true, 300, Some(10))
        );
    }

    #[test]
    fn an_engineer_waits_beside_an_intact_building_until_it_is_damaged() {
        let mut b = guarded_engineer(9);
        b.units[1].side = SIDE_ENEMY;
        b.assign_mission_house(2, 20);
        let mut visits = 0;
        let mut inside = false;
        assert!(b.script_engage_structure(SIDE_ENEMY, &[1], 2));
        assert!(b.recruit_mission(1, false) == Some(crate::battle::RecruitMission::Capture));
        for _ in 0..600 {
            assert!(b.script_engage_structure(SIDE_ENEMY, &[1], 2));
            b.tick();
            let now = b.on_shelter_footprint(0, 1);
            visits += u32::from(now && !inside);
            inside = now;
        }
        assert!(visits > 1 && b.index_of(1).is_some());
        b.units[1].hp = 749;
        for _ in 0..200 {
            b.script_engage_structure(SIDE_ENEMY, &[1], 2);
            b.tick();
        }
        assert_eq!((b.index_of(1), b.units[0].hp), (None, 750));
    }

    #[test]
    fn a_second_engineer_walks_on_until_its_next_visit_after_a_capture() {
        for (due, repaired) in [(100, true), (2, false)] {
            let mut b = guarded_engineer(8);
            b.units[1].hp = 300;
            assert!(b.script_engage_structure(SIDE_ENEMY, &[1], 2));
            b.agents[0].ingress_visit = b.tick + due;
            // Another engineer of the same house claims the building.
            let mut rival = b.units[0];
            rival.id = 9;
            assert!(b.reinforce(rival));
            mark_engineer(&mut b, 9);
            b.assign_mission_house(9, 20);
            let (first, second) = (b.index_of(1).unwrap(), b.index_of(9).unwrap());
            let site = b.index_of(2).unwrap();
            b.apply_capture(second, site);
            assert_eq!(b.mission_house(2), Some(20));
            assert_eq!(b.agents[first].scan.errand, Errand::Lapsed);
            for _ in 0..99 {
                b.tick();
            }
            let hp = b.units[b.index_of(2).unwrap()].hp;
            assert_eq!((b.index_of(1).is_none(), hp == 750), (repaired, repaired));
            if let Some(i) = b.index_of(1) {
                assert_eq!(b.agents[i].engineer_target, None);
            }
        }
    }

    #[test]
    fn sabotage_obeys_house_links_and_the_hut_can_restore_the_entire_span() {
        let mut b = Battle::new(
            10,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 3),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 3),
            ],
            open_map(10, 7),
        );
        b.set_campaign(true);
        b.configure_c4(1, Some(3), false);
        b.configure_c4(2, None, true);
        b.configure_quarters(
            2,
            crate::battle::Quarters {
                bridge_repair_hut: true,
                ..Default::default()
            },
        );
        let mut grid = crate::map::terrain::Grid::default();
        grid.resize(10, 7);
        for y in 0..7 {
            for x in 0..=3 {
                grid.get_mut(x, y).unwrap().z = 4;
            }
        }
        assert!(b.bind_terrain(grid));
        b.field_seed_bridges(&[(4, 3, 24, 0), (5, 3, 24, 0), (6, 3, 24, 0)], 1573);
        b.configure_bridge_damage(false, 1573);
        assert!(!b.can_demolish(1, 2));
        b.configure_bridge_damage(true, 1573);
        b.configure_mission_houses(Some(1), [(1, 2)]);
        b.assign_mission_house(1, 1);
        b.assign_mission_house(2, 2);
        assert!(!b.can_demolish(1, 2));
        b.set_house_alliance(1, 2, false);
        assert!(b.demolish(1, 2));
        let mut blasts = 0;
        for _ in 0..36 {
            b.tick();
            blasts += b
                .combat_visuals()
                .iter()
                .filter(|v| matches!(v.kind, crate::battle::CombatVisualKind::BridgeBlast))
                .count();
        }
        assert_eq!(blasts, 9);
        assert_eq!(b.units[b.index_of(2).unwrap()].hp, default_hp(KIND_BASE));
        assert!(!b.can_demolish(1, 2));
        assert!(b.field_bridge_repairable(2, 3));
        for x in 4..=6 {
            assert!(
                b.terrain_grid()
                    .unwrap()
                    .get(x, 3)
                    .unwrap()
                    .bridge_land
                    .is_none()
            );
        }
        assert_eq!(b.field_repair_bridge(2, 3, 1573), 3);
        assert!(b.can_demolish(1, 2));
    }

    #[test]
    fn engineer_walks_to_full_health_hut_and_repairs_only_its_broken_span() {
        use crate::map::terrain::Grid;
        let mut b = Battle::new(
            10,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 3),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 3),
            ],
            open_map(10, 7),
        );
        b.set_campaign(true);
        mark_engineer(&mut b, 1);
        assert!(b.configure_quarters(
            2,
            crate::battle::Quarters {
                bridge_repair_hut: true,
                ..Default::default()
            }
        ));
        let mut grid = Grid::default();
        grid.resize(10, 7);
        for y in 0..7 {
            for x in 0..=3 {
                grid.get_mut(x, y).unwrap().z = 4;
            }
        }
        assert!(b.bind_terrain(grid));
        b.field_seed_bridges(&[(4, 3, 24, 0), (5, 3, 24, 0), (6, 3, 24, 0)], 1573);
        assert_eq!(b.engineer_target(1, 2), None);
        assert!(b.field_destroy_bridge_at(5, 2));
        assert_eq!(b.engineer_target(1, 2), Some(false));
        assert!(b.repair_building(1, 2));
        assert!(matches!(b.agents[0].order, Order::Move { .. }));
        assert!(!b.field_bridge_overlay(5, 3).unwrap().2);
        for _ in 0..32 {
            b.tick();
            if b.index_of(1).is_none() {
                break;
            }
        }
        assert!(b.index_of(1).is_none());
        let hut = b.units[b.index_of(2).unwrap()];
        assert_eq!((hut.side, hut.hp), (SIDE_NEUTRAL, default_hp(KIND_BASE)));
        assert!(!b.field_bridge_repairable(2, 3));
        assert!(b.field_bridge_pieces().iter().all(|p| p.hp == 1573));
        for y in 2..=4 {
            assert!(
                b.terrain_grid()
                    .unwrap()
                    .get(5, y)
                    .unwrap()
                    .bridge_land
                    .is_some()
            );
        }
    }

    #[test]
    fn a_scripted_engineer_is_used_up_at_the_hut_of_an_intact_bridge() {
        use crate::map::terrain::Grid;
        for broken in [true, false] {
            let mut b = Battle::new(
                9,
                7,
                vec![
                    u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 3),
                    u(2, SIDE_NEUTRAL, KIND_BASE, 2, 3),
                    u(3, SIDE_ENEMY, KIND_BASE, 8, 6),
                ],
                open_map(9, 7),
            );
            b.set_campaign(true);
            b.configure_mission_houses(Some(10), []);
            b.assign_mission_house(1, 20);
            mark_engineer(&mut b, 1);
            b.configure_quarters(
                2,
                crate::battle::Quarters {
                    bridge_repair_hut: true,
                    ..Default::default()
                },
            );
            let mut grid = Grid::default();
            grid.resize(9, 7);
            assert!(b.bind_terrain(grid));
            b.field_seed_bridges(&[(4, 3, 94, 1), (5, 3, 74, 1), (6, 3, 92, 1)], 1337);
            if broken {
                assert!(b.field_destroy_bridge_at(5, 3));
            }
            assert!(b.script_engage_structure(SIDE_ENEMY, &[1], 2));
            for _ in 0..60 {
                b.tick();
            }
            assert_eq!(b.index_of(1), None);
            assert!(!b.field_bridge_repairable(2, 3));
            assert_eq!(b.drain_radar_pulses().len(), usize::from(broken));
        }
    }

    #[test]
    fn closed_gap_cancels_a_second_engineer_without_consuming_it() {
        use crate::map::terrain::Grid;
        let mut b = Battle::new(
            9,
            7,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 3),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 3),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 1, 4),
            ],
            open_map(9, 7),
        );
        b.set_campaign(true);
        mark_engineer(&mut b, 1);
        mark_engineer(&mut b, 3);
        b.configure_quarters(
            2,
            crate::battle::Quarters {
                bridge_repair_hut: true,
                ..Default::default()
            },
        );
        let mut grid = Grid::default();
        grid.resize(9, 7);
        assert!(b.bind_terrain(grid));
        b.field_seed_bridges(&[(4, 3, 94, 1), (5, 3, 74, 1), (6, 3, 92, 1)], 1337);
        assert!(b.field_destroy_bridge_at(5, 3));
        assert!(b.repair_building(1, 2));
        assert!(b.repair_building(3, 2));
        assert!(b.drain_radar_pulses().is_empty());
        b.tick_engineers();
        assert_eq!(b.units[0].hp, 0);
        assert!(b.units[2].hp > 0);
        assert_eq!(b.agents[2].engineer_target, None);
        assert_eq!(b.engineer_target(3, 2), None);
        assert!(b.field_bridge_overlay(5, 3).unwrap().2);
        assert_eq!(
            b.drain_radar_pulses(),
            [crate::battle::RadarPulse {
                kind: crate::battle::RadarEventKind::BridgeRepaired,
                side: SIDE_PLAYER,
                x: 1,
                y: 3,
                source: (2, 3),
                tick: b.tick_count(),
            }]
        );
        b.tick_engineers();
        assert!(b.drain_radar_pulses().is_empty());
    }

    #[test]
    fn scaled_capture_keeps_the_reservation_until_landing_and_releases_on_stop() {
        for interrupt in [false, true] {
            let mut b = Battle::new(
                10,
                10,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 6, 4),
                    u(2, SIDE_NEUTRAL, KIND_BASE, 4, 4),
                    u(3, SIDE_ENEMY, KIND_INFANTRY, 9, 9),
                ],
                open_map(10, 10),
            );
            mark_engineer(&mut b, 1);
            mark_capturable(&mut b, 2);
            assert!(b.reserve_structure(2, 2, 2));
            assert!(b.configure(
                1,
                super::super::UnitSpec {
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
            assert!(b.configure_motion(1, 100));
            assert!(b.capture(1, 2));
            b.tick();
            assert_eq!(b.player_interaction_target(1), Some(2));
            assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_NEUTRAL);
            assert!(b.on_shelter_footprint(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
            if interrupt {
                b.stop(&[1]);
                assert_eq!(b.player_interaction_target(1), None);
                assert!(!b.on_shelter_footprint(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
            }
            for _ in 0..128 {
                b.tick();
            }
            assert_eq!(b.index_of(1).is_some(), interrupt);
            assert_eq!(
                b.units[b.index_of(2).unwrap()].side,
                if interrupt { SIDE_NEUTRAL } else { SIDE_PLAYER }
            );
        }
    }

    #[test]
    fn adjacent_capture_consumes_engineer_and_flips_building() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        let building_hp = b.units().iter().find(|x| x.id == 2).unwrap().hp;

        assert!(b.capture(1, 2));
        assert_eq!(b.agents[b.index_of(1).unwrap()].engineer_target, Some(2));
        // Not consumed inside capture — only on the engineer tick.
        assert!(b.units().iter().any(|x| x.id == 1 && x.hp > 0));
        assert_eq!(
            b.units().iter().find(|x| x.id == 2).unwrap().side,
            SIDE_ENEMY
        );

        b.tick_engineers();
        assert!(
            b.units().iter().any(|x| x.id == 1 && x.hp <= 0),
            "engineer hp cleared for cull"
        );
        let building = b.units().iter().find(|x| x.id == 2).unwrap();
        assert_eq!(building.side, SIDE_PLAYER);
        assert_eq!(building.hp, building_hp);
        assert_eq!(building.kind, KIND_BASE);
        assert!(b.agents[b.index_of(1).unwrap()].engineer_target.is_none());
    }

    #[test]
    fn distant_capture_sets_edge_move_without_remote_consume() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 6, 1),
            ],
            open_map(10, 4),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.capture(1, 2));
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Move { .. }));
        b.tick_engineers();
        assert!(
            b.units().iter().any(|x| x.id == 1 && x.hp > 0),
            "must not consume while not adjacent"
        );
        assert_eq!(
            b.units().iter().find(|x| x.id == 2).unwrap().side,
            SIDE_ENEMY
        );
    }

    #[test]
    fn capture_rejects_invalid_pairs() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(4, SIDE_ENEMY, KIND_BASE, 4, 1),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                u(6, SIDE_PLAYER, KIND_TANK, 6, 1),
                u(7, SIDE_ALLY, KIND_BASE, 7, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            ],
            open_map(8, 4),
        );
        mark_engineer(&mut b, 1);
        mark_engineer(&mut b, 8);
        mark_capturable(&mut b, 3);
        mark_capturable(&mut b, 7);
        let fly = b.index_of(8).unwrap();
        b.agents[fly].mobility = MOBILITY_FLY;

        assert!(!b.capture(2, 3), "non-engineer infantry");
        assert!(!b.capture(1, 4), "building not capturable");
        assert!(!b.capture(1, 5), "infantry is not a building");
        assert!(!b.capture(6, 3), "tank cannot capture");
        assert!(!b.capture(1, 7), "ally building");
        assert!(!b.capture(8, 3), "flying engineer");
        assert!(!b.capture(1, 99), "missing target");
        assert!(!b.capture(99, 3), "missing engineer");

        // Dead engineer / building.
        let ei = b.index_of(1).unwrap();
        b.units[ei].hp = 0;
        assert!(!b.capture(1, 3));
        b.units[ei].hp = default_hp(KIND_INFANTRY);
        let bi = b.index_of(3).unwrap();
        b.units[bi].hp = 0;
        assert!(!b.capture(1, 3));
    }

    #[test]
    fn cancel_capture_clears_only_listed_ids() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
                u(3, SIDE_ENEMY, KIND_BASE, 5, 1),
                u(4, SIDE_ENEMY, KIND_BASE, 5, 2),
            ],
            open_map(8, 4),
        );
        mark_engineer(&mut b, 1);
        mark_engineer(&mut b, 2);
        mark_capturable(&mut b, 3);
        mark_capturable(&mut b, 4);
        assert!(b.capture(1, 3));
        assert!(b.capture(2, 4));
        b.cancel_capture(&[1]);
        assert!(b.agents[b.index_of(1).unwrap()].engineer_target.is_none());
        assert_eq!(b.agents[b.index_of(2).unwrap()].engineer_target, Some(4));
        assert!(b.units().iter().all(|x| x.hp > 0));
    }

    #[test]
    fn second_engineer_does_not_double_consume() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(3, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        mark_engineer(&mut b, 1);
        mark_engineer(&mut b, 2);
        mark_capturable(&mut b, 3);
        assert!(b.capture(1, 3));
        assert!(b.capture(2, 3));
        b.tick_engineers();
        let dead = b
            .units()
            .iter()
            .filter(|x| x.kind == KIND_INFANTRY && x.hp <= 0)
            .count();
        assert_eq!(dead, 1, "exactly one engineer consumed");
        assert_eq!(
            b.units().iter().find(|x| x.id == 3).unwrap().side,
            SIDE_PLAYER
        );
        // Surviving engineer must have dropped the now-invalid target.
        let alive = b
            .units()
            .iter()
            .find(|x| x.kind == KIND_INFANTRY && x.hp > 0)
            .unwrap();
        assert!(
            b.agents[b.index_of(alive.id).unwrap()]
                .engineer_target
                .is_none()
        );
    }

    #[test]
    fn engineer_approach_follows_center_bearing_until_the_edge() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 7, 2),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 2),
            ],
            open_map(10, 10),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.reserve_structure(2, 2, 2));
        assert!(b.capture(1, 2));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { x: 4, y: 3 }
        ));
    }

    #[test]
    fn footprint_edge_approach_for_large_building() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            open_map(10, 10),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.reserve_structure(2, 4, 4));
        assert!(b.capture(1, 2));
        let Order::Move { x, y } = b.agents[b.index_of(1).unwrap()].order else {
            panic!("expected approach move");
        };
        // Destination must sit on the Chebyshev-1 ring of the 4×4 footprint.
        let on_ring = (3..=8).contains(&x)
            && (3..=8).contains(&y)
            && !((4..=7).contains(&x) && (4..=7).contains(&y));
        assert!(on_ring, "approach ({x},{y}) must be footprint edge");
        // Still remote: no consume.
        b.tick_engineers();
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp > 0));
        assert_eq!(
            b.units().iter().find(|u| u.id == 2).unwrap().side,
            SIDE_ENEMY
        );
    }

    #[test]
    fn tick_engineers_empty_is_noop() {
        let mut b = Battle::new(
            4,
            4,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 4),
        );
        b.tick_engineers();
        assert_eq!(b.units().len(), 1);
    }

    #[test]
    fn invalid_target_mid_approach_clears_order() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 5, 1),
            ],
            open_map(8, 4),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.capture(1, 2));
        let bi = b.index_of(2).unwrap();
        b.units[bi].hp = 0;
        b.tick_engineers();
        assert!(b.agents[b.index_of(1).unwrap()].engineer_target.is_none());
        assert!(b.units().iter().any(|x| x.id == 1 && x.hp > 0));
    }

    #[test]
    fn wall_nearest_edge_unreachable_picks_reachable_alternative() {
        // Pocket (3,0) is the Chebyshev-nearest edge but sealed by walls;
        // (5,0) remains reachable via the open bottom row.
        // Row0: E . # . B .
        // Row1: . . # # # .
        // Row2: . . . . . .
        let w = 7;
        let h = 3;
        let mut blocked = open_map(w, h);
        for &(x, y) in &[(2, 0), (2, 1), (3, 1), (4, 1), (5, 1)] {
            blocked[(y * w + x) as usize] = true;
        }
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 0),
            ],
            blocked,
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.capture(1, 2), "reachable far edge must allow order");
        let Order::Move { x, y } = b.agents[b.index_of(1).unwrap()].order else {
            panic!("expected approach move");
        };
        assert_ne!((x, y), (3, 0), "must not target sealed nearest edge");
        assert_eq!((x, y), (5, 0), "expected reachable alternative edge");
        b.tick_engineers();
        assert!(
            b.units().iter().any(|u| u.id == 1 && u.hp > 0),
            "no remote consume"
        );
        assert_eq!(
            b.units().iter().find(|u| u.id == 2).unwrap().side,
            SIDE_ENEMY
        );
    }

    #[test]
    fn wall_two_entrances_picks_shorter_bfs_not_chebyshev() {
        // U-pocket around the building: top edge (4,1) and bottom (4,3) share
        // Chebyshev distance 4 from E, but bottom is 5 BFS steps vs top's 9.
        // Old Chebyshev+(y,x) tie-break would pick (4,1); BFS must pick (4,3).
        // Row0: . . . . . .
        // Row1: . # # # . .
        // Row2: . # . # B .
        // Row3: . # . # . .
        // Row4: E . . . . .
        let w = 6;
        let h = 5;
        let mut blocked = open_map(w, h);
        for &(x, y) in &[(1, 1), (2, 1), (3, 1), (1, 2), (3, 2), (1, 3), (3, 3)] {
            blocked[(y * w + x) as usize] = true;
        }
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 4),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 2),
            ],
            blocked,
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.capture(1, 2), "shorter entrance must allow order");
        let Order::Move { x, y } = b.agents[b.index_of(1).unwrap()].order else {
            panic!("expected approach move");
        };
        assert_ne!(
            (x, y),
            (4, 1),
            "must not prefer equal-Chebyshev long top path"
        );
        assert_eq!((x, y), (4, 3), "expected shorter BFS bottom entrance");
    }

    #[test]
    fn tick_keeps_existing_valid_edge_move() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 6, 1),
            ],
            open_map(10, 4),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.capture(1, 2));
        let ei = b.index_of(1).unwrap();
        // Far-side edge is valid but not nearest; tick must not re-pick (5,1).
        b.agents[ei].order = Order::Move { x: 7, y: 1 };
        b.tick_engineers();
        assert!(
            matches!(b.agents[ei].order, Order::Move { x: 7, y: 1 }),
            "valid edge Move must be kept"
        );
        assert_eq!(b.agents[ei].engineer_target, Some(2));
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp > 0));
    }

    #[test]
    fn large_footprint_adjacent_via_corner_clamp() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 4),
            ],
            open_map(10, 10),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        assert!(b.reserve_structure(2, 4, 4));
        // (3,3) is Chebyshev-1 to footprint corner (4,4).
        assert!(b.capture(1, 2));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Idle
        ));
        b.tick_engineers();
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp <= 0));
        assert_eq!(
            b.units().iter().find(|u| u.id == 2).unwrap().side,
            SIDE_PLAYER
        );
    }

    #[test]
    fn neutral_capturable_site_consumes_engineer_keeps_id() {
        // Campaign so a lone neutral site does not auto-settle skirmish win/loss.
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        let building_hp = b.units().iter().find(|x| x.id == 2).unwrap().hp;

        assert!(b.capture(1, 2));
        b.tick_engineers();
        assert!(
            b.units().iter().any(|x| x.id == 1 && x.hp <= 0),
            "engineer consumed"
        );
        let building = b.units().iter().find(|x| x.id == 2).expect("id kept");
        assert_eq!(building.id, 2, "occupancy id unchanged");
        assert_eq!(building.side, SIDE_PLAYER);
        assert_eq!(building.hp, building_hp);
        assert_eq!(building.kind, KIND_BASE);
    }

    #[test]
    fn neutral_shelter_and_illegal_targets_reject_capture() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
                u(3, SIDE_NEUTRAL, KIND_BASE, 4, 1),
                u(4, SIDE_NEUTRAL, KIND_INFANTRY, 5, 1),
                u(5, SIDE_ALLY, KIND_BASE, 6, 1),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        mark_capturable(&mut b, 3);
        mark_capturable(&mut b, 5);
        // Shelter: capacity > 0 blocks capture even when Capturable is set.
        assert!(b.configure_quarters(
            2,
            crate::battle::Quarters {
                capacity: 5,
                ..Default::default()
            }
        ));

        assert!(!b.capture(1, 2), "garrison shelter is not a capture site");
        assert!(b.capture(1, 3), "capacity-0 capturable neutral ok");
        b.cancel_capture(&[1]);
        assert!(!b.capture(1, 4), "neutral infantry is not a building");
        assert!(!b.capture(1, 5), "ally building");
        // Non-capturable neutral base.
        let ni = b.index_of(3).unwrap();
        b.agents[ni].special.capturable = false;
        assert!(!b.capture(1, 3), "ordinary house rejected");
    }

    #[test]
    fn uncaptured_neutral_does_not_count_as_enemy() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 0),
            ],
            open_map(4, 2),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        // Skirmish: only player + neutral ⇒ player win; neutral is not an enemy.
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
        assert!(!b.capture(1, 2), "ended battle rejects capture");
    }

    #[test]
    fn skirmish_capture_accepts_side_four_rejects_teammate() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 5, 1),
                u(3, 4, KIND_BASE, 2, 1),
            ],
            open_map(10, 4),
        );
        // Player allies with seat 1; seat 4 is hostile.
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        mark_capturable(&mut b, 3);
        assert!(!b.capture(1, 2), "same-team building blocked");
        assert!(b.capture(1, 3), "hostile side 4 capturable");
        b.tick_engineers();
        assert_eq!(
            b.units().iter().find(|u| u.id == 3).unwrap().side,
            SIDE_PLAYER
        );
    }

    #[test]
    fn campaign_capture_records_enter_consumed_owner_once() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        b.set_campaign(true);
        assert!(b.capture(1, 2));
        assert!(
            b.campaign_events().is_empty(),
            "order alone must not emit lifecycle events"
        );
        b.tick_engineers();
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Enter {
                    target: 2,
                    actor: 1
                },
                CampaignEvent::Consumed { id: 1 },
                CampaignEvent::OwnerChanged { id: 2 },
            ]
        );
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Destroyed { .. })),
            "engineer consume is Consumed, not Destroyed"
        );
        b.clear_campaign_events();
        assert!(b.campaign_events().is_empty());
        // Second tick: building already player-owned; no further events.
        b.tick_engineers();
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn capture_failure_and_non_campaign_leave_no_partial_events() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        mark_engineer(&mut b, 1);
        mark_capturable(&mut b, 2);
        // Non-campaign success still consumes, but records nothing.
        assert!(b.capture(1, 2));
        b.tick_engineers();
        assert!(b.campaign_events().is_empty());
        assert!(!b.units().iter().any(|u| u.id == 1 && u.hp > 0));

        // Failed order (not capturable): no partial Enter/Consumed.
        let mut fail = Battle::new(
            6,
            4,
            vec![
                u(10, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(11, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        mark_engineer(&mut fail, 10);
        fail.set_campaign(true);
        assert!(!fail.capture(10, 11));
        assert!(fail.campaign_events().is_empty());
        fail.tick_engineers();
        assert!(fail.campaign_events().is_empty());
        assert_eq!(
            fail.units().iter().find(|u| u.id == 11).unwrap().side,
            SIDE_ENEMY
        );
    }

    #[test]
    fn repair_consumes_engineer_and_fills_building() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        mark_engineer(&mut b, 1);
        assert!(b.configure_quarters(
            2,
            crate::battle::Quarters {
                repairable: true,
                ..Default::default()
            },
        ));
        let bi = b.index_of(2).unwrap();
        let max = b.unit_max_hp(bi);
        b.units[bi].hp = max / 2;
        assert!(b.repair_building(1, 2));
        b.tick_engineers();
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp <= 0));
        assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, max);
        assert!(b.building_pulses().iter().any(|p| matches!(
            p,
            BuildingPulse::Repaired {
                building: 2,
                actor: 1
            }
        )));
        assert!(matches!(
            b.facility_cues(),
            [crate::battle::FacilityCue::Repaired {
                building: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 1
            }]
        ));
    }

    #[test]
    fn a_team_sends_its_spy_in_and_its_engineer_to_claim() {
        let quarters = |infiltrate, spyable| crate::battle::Quarters {
            infiltrate,
            spyable,
            ..Default::default()
        };
        let mut b = Battle::new(
            12,
            6,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
                u(4, SIDE_NEUTRAL, KIND_BASE, 8, 3),
            ],
            open_map(12, 6),
        );
        b.set_campaign(true);
        assert!(b.configure_quarters(1, quarters(true, false)));
        assert!(b.configure_quarters(2, quarters(false, true)));
        mark_engineer(&mut b, 3);
        mark_capturable(&mut b, 4);
        assert!(!b.can_infiltrate(1, 2), "only its own house commands it");
        assert!(b.script_engage_structure(SIDE_ENEMY, &[1], 2));
        assert!(b.script_engage_structure(SIDE_ENEMY, &[3], 4));
        b.tick_engineers();
        assert!(b.building_pulses().iter().any(|p| matches!(
            p,
            BuildingPulse::Infiltrated {
                building: 2,
                actor: 1,
                side: SIDE_ENEMY
            }
        )));
        assert_eq!(
            b.units().iter().find(|u| u.id == 4).unwrap().side,
            SIDE_ENEMY
        );
        let mut sent = b.units().iter().filter(|u| u.id % 2 == 1);
        assert!(sent.all(|u| u.hp <= 0));
    }

    #[test]
    fn infiltrate_consumes_spy_on_hostile_spyable() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        assert!(b.configure_quarters(
            1,
            crate::battle::Quarters {
                infiltrate: true,
                ..Default::default()
            },
        ));
        assert!(b.configure_quarters(
            2,
            crate::battle::Quarters {
                spyable: true,
                ..Default::default()
            },
        ));
        assert!(b.infiltrate(1, 2));
        b.tick_engineers();
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp <= 0));
        assert_eq!(
            b.units().iter().find(|u| u.id == 2).unwrap().side,
            SIDE_ENEMY,
            "infiltrate does not flip ownership"
        );
        assert!(b.building_pulses().iter().any(|p| matches!(
            p,
            BuildingPulse::Infiltrated {
                building: 2,
                actor: 1,
                side: SIDE_PLAYER
            }
        )));
    }

    #[test]
    fn a_spy_enters_a_map_building_unless_its_owner_is_an_ally() {
        let quarters = |infiltrate, spyable| crate::battle::Quarters {
            infiltrate,
            spyable,
            ..Default::default()
        };
        for (campaign, ally) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut b = Battle::new(
                6,
                4,
                vec![
                    u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                    u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
                    u(3, SIDE_ENEMY, KIND_BASE, 5, 3),
                ],
                open_map(6, 4),
            );
            assert!(b.configure_quarters(1, quarters(true, false)));
            assert!(b.configure_quarters(2, quarters(false, true)));
            if campaign {
                b.set_campaign(true);
                b.configure_mission_houses(Some(1), ally.then_some((1, 2)));
                b.assign_mission_house(2, 2);
            } else {
                assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
                if ally {
                    b.set_common_ally(2);
                }
            }
            assert_eq!(b.infiltrate(1, 2), !ally, "{campaign}");
            b.tick_engineers();
            assert_eq!(
                b.building_pulses().iter().any(|p| matches!(
                    p,
                    BuildingPulse::Infiltrated {
                        building: 2,
                        actor: 1,
                        side: SIDE_PLAYER
                    }
                )),
                !ally
            );
            assert_eq!(b.units()[0].hp > 0, ally);
            assert_eq!(b.units()[1].side, SIDE_NEUTRAL);
        }
    }

    #[test]
    fn repair_rejects_full_hp_and_infiltrate_rejects_friendly() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(4, SIDE_PLAYER, KIND_BASE, 4, 1),
                u(5, SIDE_ENEMY, KIND_INFANTRY, 7, 3),
            ],
            open_map(8, 4),
        );
        mark_engineer(&mut b, 1);
        assert!(b.configure_quarters(
            2,
            crate::battle::Quarters {
                repairable: true,
                ..Default::default()
            },
        ));
        assert!(b.configure_quarters(
            3,
            crate::battle::Quarters {
                infiltrate: true,
                ..Default::default()
            },
        ));
        assert!(b.configure_quarters(
            4,
            crate::battle::Quarters {
                spyable: true,
                ..Default::default()
            },
        ));
        assert!(!b.repair_building(1, 2), "full HP rejected");
        assert!(!b.infiltrate(3, 4), "friendly spyable rejected");
    }
}
