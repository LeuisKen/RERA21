//! Building garrison: approach edge, walk into footprint, embark into cargo,
//! evacuate, occupy-fire rotation.
//! Parent owns `Agent::{quarters,garrison_target}`, tick / fire wiring, and SIDE_NEUTRAL.
//! Approach Move stays on the shared door / perimeter; scaled movers then step onto
//! the target footprint (ignoring only that shelter) before embark. Unbound
//! (`motion.scale == 0`) keeps the legacy adjacent-embark contract.
//! [`Battle::garrison_display_cell`] exposes the shelter interior for UI order lines.
//! Reuses engineer footprint BFS and transport cargo; no transport-internal access.
//!
//! Normal unload walks a shared door ([`door`]) and paces exits on the logical clock;
//! non-last occupants clear the door for the next rider. Bound movers
//! (`motion.scale > 0`) land on the shared door and walk the outward cell on the
//! real move clock; unbound snap off in the same beat. The last stays on the
//! perimeter (restore owner / re-garrison adjacency). Blocked doors wait — no
//! alternate dump. Urgent dump (ConditionRed / destroy-style) keeps the instant
//! perimeter + scatter path.

mod door;

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{
    Ballistics, Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND, Order, SIDE_ALLY,
    SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, UnitSpec, WeaponSpec, chebyshev,
    maneuvers::Maneuver,
};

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
    pub red_percent: u8,
    pub occupier: bool,
    pub weapon: Option<WeaponSpec>,
    pub ballistics: Ballistics,
    /// `TechLevel=-1` map shelter: auto-evac at ConditionRed; empty → civilian.
    pub map_garrison: bool,
    /// Side recorded when an empty shelter was first claimed (`CLAIM_UNSET` if none).
    pub claim_side: u8,
    /// Normal door evacuate armed: next exit at/after this absolute tick (`None` = idle).
    pub evac_at: Option<u32>,
    /// Building accepts engineer repair (`Repairable=yes`).
    pub repairable: bool,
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
    /// Cloning vat recycle of infantry (`Cloning=yes`).
    pub cloning: bool,
    /// Tank bunker building (`Bunker=yes`).
    pub bunker: bool,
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
            red_percent: 0,
            occupier: false,
            weapon: None,
            ballistics: Ballistics::default(),
            map_garrison: false,
            claim_side: CLAIM_UNSET,
            evac_at: None,
            repairable: false,
            bridge_repair_hut: false,
            too_big_to_fit_under_bridge: false,
            spyable: false,
            hospital: false,
            grinding: false,
            cloning: false,
            bunker: false,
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
            if old.claim_side != CLAIM_UNSET {
                quarters.claim_side = old.claim_side;
            }
            if old.evac_at.is_some() {
                quarters.evac_at = old.evac_at;
            }
        }
        self.agents[i].quarters = Some(Box::new(quarters));
        true
    }

    /// Read-only quarters snapshot for a living unit (facility / shelter marks).
    pub fn quarters(&self, id: u32) -> Option<Quarters> {
        let i = self.index_of(id)?;
        if self.units[i].hp <= 0 {
            return None;
        }
        self.agents.get(i).and_then(|a| a.quarters.as_ref().map(|q| **q))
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
    /// Actual [`Order::Move`] may still point at a shared door / perimeter cell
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

    /// Start the first exit on the command tick. A repeated order cannot
    /// accelerate an evacuation or skip a blocked doorway.
    pub fn begin_shelter_exit(&mut self, id: u32) -> bool {
        if !self.evacuate(id) { return false; }
        if let Some(i) = self.index_of(id) {
            if self.agents[i].quarters.as_ref().and_then(|q| q.evac_at) == Some(self.tick) {
                self.try_door_exit_one(id);
            }
        }
        true
    }

    /// Arm normal door evacuate for a loaded player shelter (paced on the logical clock).
    ///
    /// Occupants leave one-by-one at the shared door during [`Self::tick_garrisons`];
    /// blocked doors wait. Returns false when not a loaded player shelter.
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
    /// Same paced door path as player evacuate. Only living shelters with cargo are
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

    /// Urgent full dump onto free perimeter cells + scatter (ConditionRed / sell-style).
    ///
    /// Does not arm paced door evacuate. Leftover passengers stay when the ring is sealed.
    /// Callers that must empty immediately (facility exit / sell) should use this path.
    pub(super) fn evacuate_urgent(&mut self, carrier: u32) {
        self.evacuate_shelter_burst(carrier);
    }

    /// Whether `id` is a living capacity>0 base with quarters (neutral or occupied).
    pub fn is_shelter(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) => self.is_shelter_unit(i),
            None => false,
        }
    }

    /// Approach / embark pending garrison orders; auto-evacuate TechLevel=-1 at/below red.
    pub(super) fn tick_garrisons(&mut self) {
        let mut ui = 0;
        while ui < self.units.len() {
            let Some(target) = self.agents[ui].garrison_target else {
                ui += 1;
                continue;
            };
            // Script-issued approaches may be non-player; re-validate before door.
            // TODO(compat): embark House identity still uses side (+ first cargo side);
            // Mission owner_by_unit equality is enforced at script issue time only.
            if !self.script_occupant_ok(ui) {
                self.clear_garrison_at(ui);
                ui += 1;
                continue;
            }
            let Some(ti) = self.index_of(target) else {
                self.clear_garrison_at(ui);
                ui += 1;
                continue;
            };
            let occ_side = self.units[ui].side;
            if !self.shelter_structure_ok(ti) || !self.shelter_side_permits(ti, occ_side) {
                self.clear_garrison_at(ui);
                ui += 1;
                continue;
            }
            if !self.shelter_accepts_side(target, occ_side) {
                self.clear_garrison_at(ui);
                ui += 1;
                continue;
            }
            let capacity = match self.agents[ti].quarters.as_ref() {
                Some(q) => u32::from(q.capacity),
                None => {
                    self.clear_garrison_at(ui);
                    ui += 1;
                    continue;
                }
            };
            if self.shelter_cargo_count(target) >= capacity {
                self.clear_garrison_at(ui);
                ui += 1;
                continue;
            }
            let inside = self.on_shelter_footprint(ui, ti);
            if !inside && !self.adjacent_to_capture_target(ui, ti) {
                self.ensure_occupancy();
                if self.shelter_approach_still_valid(ui, ti) {
                    ui += 1;
                    continue;
                }
                if let Some((x, y)) = self.shelter_approach_cell(ui, ti) {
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
            if !inside && self.garrison_uses_ingress(ui) {
                // Adjacent with bound motion: finish edge stride, then walk inside.
                let (cx, cy) = self.shelter_center_cell(ti);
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
            if inside && self.garrison_uses_ingress(ui) && self.agents[ui].move_cooldown > 0 {
                self.agents[ui].order = Order::Idle;
                ui += 1;
                continue;
            }
            // Inside footprint (stride done), or unbound adjacent embark (scale==0).
            let was_empty = self.shelter_cargo_count(target) == 0;
            let prior_side = self.units[ti].side;
            // Real garrison embark (not Full preload) — Enter once per occupant.
            self.embark_at(ui, 1, target, true);
            // Roster shrank at `ui`; re-resolve building by id.
            if let Some(bi) = self.index_of(target) {
                if was_empty {
                    if let Some(q) = self.agents[bi].quarters.as_mut() {
                        if q.claim_side == CLAIM_UNSET {
                            q.claim_side = prior_side;
                        }
                    }
                    self.units[bi].side = occ_side;
                    // Permanent house flip only — same-owner first claim is silent.
                    if prior_side != occ_side {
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

        // Paced normal door exits (player / script arm).
        self.tick_door_evacuations();
    }

    /// Clear `garrison_target` for the listed unit ids.
    pub(super) fn cancel_garrison(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        for &id in ids {
            if let Some(ui) = self.index_of(id) {
                if self.agents[ui].garrison_target.is_some() {
                    self.clear_garrison_at(ui);
                }
            }
        }
    }

    /// After a successful shelter shot: rotate first occupant to the tail and refresh weapon.
    /// Keeps the building fire cooldown / hp / armor.
    pub(super) fn rotate_garrison(&mut self, ui: usize) {
        if ui >= self.units.len() {
            return;
        }
        if !self.is_shelter_unit(ui) || self.units[ui].side != SIDE_PLAYER {
            return;
        }
        if !self.agents[ui]
            .quarters
            .as_ref()
            .is_some_and(|q| q.can_fire)
        {
            return;
        }
        let id = self.units[ui].id;
        if self.shelter_cargo_count(id) == 0 {
            return;
        }
        self.cycle_occupant(id);
        self.apply_occupy_fire(ui);
    }

    fn clear_garrison_at(&mut self, ui: usize) {
        if ui >= self.agents.len() {
            return;
        }
        let target = self.agents[ui].garrison_target.take();
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.clear_maneuver(ui);
        // Interrupt mid Move-Inside: eject off the footprint so building / ring
        // occupancy is not left polluted by a cancelled entrant.
        if let Some(tid) = target {
            if let Some(ti) = self.index_of(tid) {
                if self.on_shelter_footprint(ui, ti) {
                    self.eject_ingress_to_door(ui, ti);
                }
            }
        }
    }

    /// Bound motion (`scale > 0`) uses Move-Inside before embark.
    #[inline]
    pub(super) fn garrison_uses_ingress(&self, ui: usize) -> bool {
        self.agents
            .get(ui)
            .is_some_and(|a| a.garrison_target.is_some() && a.motion.scale > 0)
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
    pub(super) fn garrison_ingress_covers_mark(&self, ui: usize, mark: u32) -> bool {
        if mark == 0 || !self.garrison_uses_ingress(ui) {
            return false;
        }
        let Some(target) = self.agents[ui].garrison_target else {
            return false;
        };
        let oi = (mark as usize).saturating_sub(1);
        self.units
            .get(oi)
            .is_some_and(|u| u.id == target && u.kind == KIND_BASE)
    }

    /// One ingress step toward the interior, ignoring only the target shelter.
    /// Other buildings and units still block. Used from [`Battle::resolve_movement`].
    pub(super) fn garrison_ingress_step(&self, ui: usize) -> Option<(i32, i32)> {
        if !self.garrison_uses_ingress(ui) {
            return None;
        }
        let target = self.agents[ui].garrison_target?;
        let ti = self.index_of(target)?;
        let Order::Move { x: gx, y: gy } = self.agents[ui].order else {
            return None;
        };
        // Only while heading onto / across the target footprint.
        if !self.cell_on_shelter(ti, gx, gy)
            || !self.adjacent_to_capture_target(ui, ti)
            || self.on_shelter_footprint(ui, ti)
        {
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
            if !self.garrison_ingress_cell_ok(ui, ti, nx, ny, uid, mode) {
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

    fn garrison_ingress_cell_ok(
        &self,
        ui: usize,
        ti: usize,
        x: i32,
        y: i32,
        uid: u32,
        mode: u8,
    ) -> bool {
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
    fn eject_ingress_to_door(&mut self, ui: usize, ti: usize) {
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
        let batch = [id];
        let cargo = self.shelter_cargo_count(target);
        let reserved = self.shelter_reserved_excluding(target, &batch);
        if cargo.saturating_add(reserved).saturating_add(1) > capacity {
            return None;
        }
        Some(id)
    }

    /// Commit approach / adjacent idle for a pre-validated batch (stable id order).
    fn commit_garrison_batch(&mut self, batch: &[u32], target: u32, path_outside: bool) -> bool {
        self.ensure_occupancy();
        for &id in batch {
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            let Some(ti) = self.index_of(target) else {
                return false;
            };
            if !self.adjacent_to_capture_target(ui, ti)
                && self.shelter_approach_cell(ui, ti).is_none()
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
            self.agents[ui].retaliate = false;
            // Script approaches may leave the playable mask; player garrison does not.
            self.agents[ui].path_outside = path_outside;
            if self.on_shelter_footprint(ui, ti) {
                // Already inside: idle until tick embarks (same tick if called mid-frame).
                self.agents[ui].order = Order::Idle;
            } else if self.adjacent_to_capture_target(ui, ti) {
                if self.garrison_uses_ingress(ui) {
                    let (cx, cy) = self.shelter_center_cell(ti);
                    self.agents[ui].order = Order::Move { x: cx, y: cy };
                } else {
                    // Unbound: idle; tick embarks on the adjacent edge.
                    self.agents[ui].order = Order::Idle;
                }
            } else if let Some((x, y)) = self.shelter_approach_cell(ui, ti) {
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
    /// Strict mode (`Battle::set_strict_garrison`) adds buildup-ready and center
    /// playable checks. TODO(compat): sell / warped-out states are not modelled
    /// here yet; do not invent stand-ins until those traits exist.
    fn shelter_structure_ok(&self, ti: usize) -> bool {
        if !self.is_shelter_unit(ti) {
            return false;
        }
        if self.at_or_below_red(ti) {
            return false;
        }
        if self.is_controlled(self.units[ti].id) {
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
    fn garrison_occupant_ok(&self, ui: usize) -> bool {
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
        if !matches!(u.side, SIDE_PLAYER | SIDE_ENEMY | SIDE_ALLY) {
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

    /// Shared door goal for approach; falls back to engineer edge BFS when sealed.
    fn shelter_approach_cell(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        // Reachability still uses the engineer edge BFS; when any edge is open, steer
        // to the common door so enter / exit share one threshold cell.
        let fallback = self.capture_approach_cell(ui, ti)?;
        let (bx, by, w, h) = self.shelter_footprint(ti);
        door::shelter_door(self, bx, by, w, h).or(Some(fallback))
    }

    fn shelter_approach_still_valid(&self, ui: usize, ti: usize) -> bool {
        let Order::Move { x, y } = self.agents[ui].order else {
            return false;
        };
        let (bx, by, w, h) = self.shelter_footprint(ti);
        if let Some((dx, dy)) = door::shelter_door(self, bx, by, w, h) {
            if x == dx && y == dy {
                return true;
            }
        }
        self.capture_edge_cell_valid(ui, ti, x, y)
    }

    fn arm_door_evacuate(&mut self, ti: usize) {
        if let Some(q) = self.agents[ti].quarters.as_mut() {
            // Already armed — keep the existing pace clock.
            // Fresh arm: ready on the current logical tick so the first occupant
            // leaves on the next `tick_garrisons` (no extra EXIT_GAP delay).
            if q.evac_at.is_none() {
                q.evac_at = Some(self.tick);
            }
        }
    }

    /// One-per-tick normal exits at the shared door; wait when the door is blocked.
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
            self.try_door_exit_one(id);
        }
    }

    fn try_door_exit_one(&mut self, carrier: u32) {
        self.ensure_occupancy();
        let Some(ti) = self.index_of(carrier) else {
            return;
        };
        let (bx, by, w, h) = self.shelter_footprint(ti);
        let Some((dx, dy)) = door::shelter_door(self, bx, by, w, h) else {
            // No passable door — hold the latch; urgent path can still burst later.
            return;
        };
        if !door::door_clear(self, dx, dy, MOBILITY_LAND) {
            // 避堵: keep waiting; do not advance the pace clock.
            return;
        }
        let cargo = self.shelter_cargo_count(carrier);
        if cargo == 0 {
            return;
        }
        // Non-last exits need a free outward cell so the door can clear. Bound
        // movers walk that cell on the real move clock; unbound snap in-beat.
        // The last occupant stays on the shared perimeter (re-garrison stays
        // adjacent; no outward required when blocked).
        let step_off = if cargo > 1 {
            match door::outward_step(self, bx, by, w, h, dx, dy, MOBILITY_LAND) {
                Some(cell) => Some(cell),
                None => return, // door free but no clear cell — wait, do not arm scatter
            }
        } else {
            None
        };
        let Some(pid) = self.peek_passenger_id(carrier) else {
            return;
        };
        // Restore at the door. Every walking passenger crosses the threshold,
        // including the last one, who has no further movement order.
        if !self.exit_passenger(carrier, dx, dy) {
            return;
        }
        let (face_x, face_y) = step_off.unwrap_or((dx, dy));
        self.face_evacuee_outward(pid, bx, by, w, h, face_x, face_y);
        if let Some(ui) = self.index_of(pid) {
            self.agents[ui].retaliate = false;
            self.clear_maneuver(ui);
            let walking = self.agents[ui].motion.scale > 0;
            let origin = if walking || step_off.is_none() {
                (dx.clamp(bx, bx + w - 1), dy.clamp(by, by + h - 1))
            } else {
                (dx, dy)
            };
            self.transport.exits.push((pid, origin.0, origin.1));
            if walking {
                let diagonal = dx != origin.0 && dy != origin.1;
                self.agents[ui].move_cooldown = self.start_stride_clock(ui, diagonal);
            }
            if let Some((ox, oy)) = step_off {
                if walking {
                    // Real egress stride: stay on the door until movement commits.
                    self.agents[ui].order = Order::Move { x: ox, y: oy };
                } else {
                    // Legacy unbound: clear the door in the same beat.
                    self.snap_evacuee_cell(ui, ox, oy);
                    self.agents[ui].order = Order::Idle;
                }
            } else {
                self.agents[ui].order = Order::Idle;
            }
        }
        if self.shelter_cargo_count(carrier) == 0 {
            if let Some(ti) = self.index_of(carrier) {
                self.finish_empty_shelter(ti);
            }
        } else if let Some(ti) = self.index_of(carrier) {
            let next = self.tick.saturating_add(door::EXIT_GAP_TICKS);
            if let Some(q) = self.agents[ti].quarters.as_mut() {
                q.evac_at = Some(next);
            }
        }
    }

    /// Same-beat door clear for unbound normal exits (occupancy + infantry slot).
    fn snap_evacuee_cell(&mut self, ui: usize, x: i32, y: i32) {
        if ui >= self.units.len() {
            return;
        }
        let id = self.units[ui].id;
        let kind = self.units[ui].kind;
        let (ox, oy) = (self.units[ui].x, self.units[ui].y);
        if ox == x && oy == y {
            return;
        }
        if kind == KIND_INFANTRY {
            self.infantry_release_at(id, ox, oy);
        }
        self.units[ui].x = x;
        self.units[ui].y = y;
        self.occ_dirty = true;
        if kind == KIND_INFANTRY {
            let _ = self.infantry_claim_at(id, x, y, None);
        }
    }

    /// Urgent: dump every free ring cell then scatter. Clears any paced latch.
    fn evacuate_shelter_burst(&mut self, carrier: u32) {
        if let Some(ti) = self.index_of(carrier) {
            if let Some(q) = self.agents[ti].quarters.as_mut() {
                q.evac_at = None;
            }
        }
        self.ensure_occupancy();
        let mut exited = Vec::new();
        while self.shelter_cargo_count(carrier) > 0 {
            let Some(ti) = self.index_of(carrier) else {
                break;
            };
            let (bx, by, w, h) = self.shelter_footprint(ti);
            let Some((x, y)) = door::first_free_ring(self, bx, by, w, h, MOBILITY_LAND) else {
                break;
            };
            let Some(pid) = self.peek_passenger_id(carrier) else {
                break;
            };
            if !self.exit_passenger(carrier, x, y) {
                break;
            }
            self.face_evacuee_outward(pid, bx, by, w, h, x, y);
            exited.push(pid);
        }
        if !exited.is_empty() {
            // Urgent only: disperse stacked exits (player-gated; no-op for other sides).
            self.scatter(&exited);
        }
        if self.shelter_cargo_count(carrier) == 0 {
            if let Some(ti) = self.index_of(carrier) {
                self.finish_empty_shelter(ti);
            }
        }
    }

    /// Face an unloaded occupant away from the shelter footprint center.
    fn face_evacuee_outward(
        &mut self,
        id: u32,
        bx: i32,
        by: i32,
        w: i32,
        h: i32,
        x: i32,
        y: i32,
    ) {
        let cx = bx.saturating_add(w.saturating_sub(1) / 2);
        let cy = by.saturating_add(h.saturating_sub(1) / 2);
        let dx = x.saturating_sub(cx);
        let dy = y.saturating_sub(cy);
        self.face_exiting_infantry(id, dx, dy);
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
        let (map_garrison, claim) = match self.agents[ti].quarters.as_ref() {
            Some(q) => (q.map_garrison, q.claim_side),
            None => (false, CLAIM_UNSET),
        };
        // TechLevel=-1 / civilian claim / unset (legacy missing-info) → neutral.
        // Faction bunkers restore the recorded owner and keep it.
        let revert = map_garrison || claim == SIDE_NEUTRAL || claim == CLAIM_UNSET;
        let new_side = if revert { SIDE_NEUTRAL } else { claim };
        let id = self.units[ti].id;
        let prior_side = self.units[ti].side;
        self.units[ti].side = new_side;
        // Last occupant left and house restored — permanent OwnerChanged only.
        if prior_side != new_side {
            self.record_campaign_event(super::CampaignEvent::OwnerChanged { id });
        }
        if let Some(q) = self.agents[ti].quarters.as_mut() {
            q.claim_side = CLAIM_UNSET;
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
        let carrier = self.units[ti].id;
        let Some(occ) = self.occupant_weapon(carrier) else {
            self.clear_occupy_fire(ti);
            return;
        };
        let Some(mut weapon) = occ.weapon else {
            self.clear_occupy_fire(ti);
            return;
        };
        let (_, _, fw, fh) = self.shelter_footprint(ti);
        let bonus = fw.min(fh) / 2;
        weapon.range_256 = weapon.range_256.saturating_add(bonus.saturating_mul(256));
        let ballistics = occ.ballistics;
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
        if let Some(spec) = self.agents[ti].spec.as_mut() {
            spec.targets = 0;
            spec.range_256 = 0;
            spec.damage = 0;
            spec.rof = 0;
            spec.secondary = None;
        }
        self.agents[ti].ballistics[0] = Ballistics::default();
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
        assert!(b.garrison(&[2], 1));
        b.tick_garrisons();
        assert!(b.evacuate(1));
        assert!(b.is_carried(2), "normal evacuate arms; exit on tick");
        drain_door_evac(&mut b, 1, 8);
        let bi = b.index_of(1).unwrap();
        assert_eq!(b.units[bi].side, SIDE_NEUTRAL);
        assert!(!b.is_carried(2));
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
    fn normal_evacuate_paces_shared_door_without_scatter() {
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
        // First door tick: exactly one leaves through the shared door, then steps off.
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 1, "one exit per clock step");
        let out = if b.is_carried(2) { 3 } else { 2 };
        let ui = b.index_of(out).unwrap();
        // Door is (5,5); outward SE clear lands on (6,6).
        assert_eq!((b.units[ui].x, b.units[ui].y), (6, 6), "steps off the shared door");
        assert!(
            matches!(b.agents[ui].maneuver, Maneuver::None),
            "normal exit must not arm scatter"
        );
        // Park a blocker on the shared door — second occupant must wait.
        b.units[ui].x = 5;
        b.units[ui].y = 5;
        b.occ_dirty = true;
        b.ensure_occupancy();
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(
            b.shelter_cargo_count(1),
            1,
            "blocked door holds the second occupant"
        );
        // Clear the door and pace the next exit.
        b.units[ui].x = 6;
        b.units[ui].y = 6;
        b.occ_dirty = true;
        b.ensure_occupancy();
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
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
        assert!(b.garrison(&[2, 3], 1));
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 2);
        let bi = b.index_of(1).unwrap();
        b.units[bi].hp = 200;
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0, "urgent red dumps all free exits");
        assert!(!b.is_carried(2));
        assert!(!b.is_carried(3));
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
    }

    #[test]
    fn approach_targets_shared_door_cell() {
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
        assert!(b.configure_quarters(1, quarters_building(3, false, 25)));
        assert!(b.configure_quarters(2, quarters_occupier(5, 10)));
        assert!(b.garrison(&[2], 1));
        let ui = b.index_of(2).unwrap();
        let Order::Move { x, y } = b.agents[ui].order else {
            panic!("expected Move to the shared door");
        };
        assert_eq!((x, y), (5, 5), "approach aims at the shared south door");
        assert_eq!(
            b.garrison_display_cell(2),
            Some((4, 4)),
            "display aims at shelter interior, not the door path cell"
        );
        assert_ne!((x, y), (4, 4), "path and display stay separate");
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
        // Path cells may share the door; display must not follow edge scatter.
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
    fn last_occupant_stays_on_door_restores_neutral_and_owner_event() {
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
        assert_eq!(b.shelter_cargo_count(1), 2, "arm only — first exit on next door tick");
        // First ready tick: one leaves and steps off; latch stays armed.
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 1);
        assert!(b.campaign_events().is_empty(), "not empty yet — no OwnerChanged");
        // Second ready tick: last stays on the shared door and restores civilian.
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::OwnerChanged { id: 1 }],
            "last exit restores neutral after occupants left"
        );
        let last = if b.units[b.index_of(2).unwrap()].x == 5
            && b.units[b.index_of(2).unwrap()].y == 5
        {
            2
        } else {
            3
        };
        let ui = b.index_of(last).unwrap();
        assert_eq!(
            (b.units[ui].x, b.units[ui].y),
            (5, 5),
            "last occupant remains on the shared door"
        );
        assert!(
            matches!(b.agents[ui].maneuver, Maneuver::None),
            "paced exit must not arm scatter"
        );
    }

    #[test]
    fn door_block_holds_pace_then_last_exits_when_cleared() {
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
        assert!(b.evacuate(1));
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 1);
        let out = if b.is_carried(2) { 3 } else { 2 };
        let ui = b.index_of(out).unwrap();
        // Block the shared door — pace clock must not skip the waiting occupant.
        b.units[ui].x = 5;
        b.units[ui].y = 5;
        b.occ_dirty = true;
        b.ensure_occupancy();
        let blocked_at = b.tick.saturating_add(1);
        b.tick = blocked_at;
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 1, "blocked door waits");
        // Preferred outward (6,6) occupied: last exit still lands on the door.
        b.units[ui].x = 6;
        b.units[ui].y = 6;
        b.occ_dirty = true;
        b.ensure_occupancy();
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 0);
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
        let last = if out == 2 { 3 } else { 2 };
        let li = b.index_of(last).unwrap();
        assert_eq!((b.units[li].x, b.units[li].y), (5, 5));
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
            if let Some(ui) = b.index_of(2) {
                if b.on_shelter_footprint(ui, bi) {
                    if let Some(c) = b.cell_index(b.units[ui].x, b.units[ui].y) {
                        if b.occ_covered.get(&c).copied() == Some(shelter_mark) {
                            saw_soft = true;
                        }
                    }
                }
            }
            if b.is_carried(2) {
                embarked = true;
                break;
            }
        }
        assert!(saw_stride, "ingress must commit a real move stride");
        assert!(saw_soft, "shelter occupancy must soft-stack under the entrant");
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
        // Two bound infantry: first exit lands on the shared door with a real
        // Move stride to the outward cell (no same-tick teleport). Second waits
        // until the door clears, then the last stays on the perimeter.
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
        assert!(b.garrison(&[2, 3], 1));
        for _ in 0..128 {
            if b.shelter_cargo_count(1) == 2 {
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
        assert_eq!(b.shelter_cargo_count(1), 2, "both must embark before evacuate");
        assert!(b.evacuate(1));
        b.tick = b.tick.saturating_add(1);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(1), 1, "one exit per door tick");
        let out = if b.is_carried(2) { 3 } else { 2 };
        let ui = b.index_of(out).unwrap();
        assert_eq!(
            (b.units[ui].x, b.units[ui].y),
            (5, 5),
            "bound exit lands on the shared door, not the outward cell"
        );
        assert_eq!(
            b.agents[ui].order,
            Order::Move { x: 6, y: 6 },
            "bound exit arms a real Move off the door"
        );
        let first_stride = b.stride_ticks(out);
        assert!(first_stride > 1, "the threshold needs a real stride");
        assert_eq!(b.drain_shelter_exits().next(), Some((out, 4, 4)));
        for _ in 1..first_stride {
            b.tick();
            assert_eq!(b.shelter_cargo_count(1), 1, "the door is still occupied");
            let ui = b.index_of(out).unwrap();
            assert_eq!((b.units[ui].x, b.units[ui].y), (5, 5));
        }

        let mut saw_stride = false;
        let mut reached_outward = false;
        for _ in 0..64 {
            b.tick();
            if b.stride_ticks(out) > 0 {
                saw_stride = true;
            }
            if let Some(ui) = b.index_of(out) {
                let at = (b.units[ui].x, b.units[ui].y);
                if at == (6, 6) {
                    reached_outward = true;
                    break;
                }
                assert_eq!(at, (5, 5), "must stay on the door until the stride lands");
            }
        }
        assert!(saw_stride, "egress must commit a real move stride");
        assert!(reached_outward, "bound exit must walk to the outward cell");

        for _ in 0..32 {
            if b.shelter_cargo_count(1) == 0 {
                break;
            }
            b.tick();
        }
        assert_eq!(b.shelter_cargo_count(1), 0, "second occupant leaves after door clears");
        assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_NEUTRAL);
        let last = if out == 2 { 3 } else { 2 };
        let li = b.index_of(last).unwrap();
        assert_eq!(b.drain_shelter_exits().next(), Some((last, 4, 4)));
        assert_eq!(b.stride_ticks(last), first_stride, "last rider also walks out");
        assert_eq!(
            (b.units[li].x, b.units[li].y),
            (5, 5),
            "last occupant remains on the shared door"
        );
        assert!(
            matches!(b.agents[li].maneuver, Maneuver::None),
            "paced bound exit must not arm scatter"
        );
    }
}
