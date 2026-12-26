//! Structure footprint reservation and sell/remove for kind-2 anchors.
//! Occupancy is painted into `Battle::occ` so BFS, reinforce, and placement share one grid.
//! Player mobile-base deploy/undeploy uses [`Battle::morph_unit`]; skirmish AI expand uses
//! [`Battle::deploy_ai_base`] / [`Battle::can_deploy_ai_at`]; campaign TeamType Deploy uses
//! [`Battle::script_deploy_vehicle`] (shared occupancy commit).

use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SiteUse {
    MapObject,
    Movement,
    Construction,
}

use super::{
    Battle, KIND_BASE, KIND_TANK, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER, Order, SIDE_PLAYER,
    Unit,
};

/// Membership at the last update of a house's centre. An incoming building
/// joins the roster after the calculation; a transfer out has already left it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BaseRefresh {
    pub incoming: Option<u32>,
    /// A live sale or pack is counted before the object leaves the map.
    /// Preserve its centre and type across removal and id reuse.
    pub departing: Option<([i32; 3], Option<u16>)>,
    pub tick: u32,
}

impl Battle {
    /// Take the final membership change of a house in the current world
    /// transaction.
    pub fn take_base_refresh(&mut self, side: u8) -> Option<BaseRefresh> {
        let at = self.base_refreshes.iter().position(|r| r.0 == side)?;
        Some(self.base_refreshes.swap_remove(at).1)
    }

    pub(super) fn note_base_refresh(&mut self, side: u8, incoming: Option<u32>) {
        let refresh = BaseRefresh {
            incoming,
            departing: None,
            tick: self.tick,
        };
        self.set_base_refresh(side, refresh);
    }

    /// Keep one pending change per house. A later one replaces it.
    fn set_base_refresh(&mut self, side: u8, refresh: BaseRefresh) {
        match self.base_refreshes.iter_mut().find(|r| r.0 == side) {
            Some(pending) => pending.1 = refresh,
            None => self.base_refreshes.push((side, refresh)),
        }
    }

    fn before_departure(&self, ui: usize) -> BaseRefresh {
        BaseRefresh {
            incoming: None,
            departing: Some((self.object_center_256(ui), self.agents[ui].catalog_index)),
            tick: self.tick,
        }
    }

    /// Commit ownership after the caller has resolved orders and cargo.
    pub(super) fn assign_side(&mut self, ui: usize, side: u8) {
        let u = self.units[ui];
        if u.kind == KIND_BASE && side != u.side {
            self.agents[ui].commissioned = self.is_combatant(side);
            self.note_base_refresh(side, Some(u.id));
            self.note_base_refresh(u.side, None);
        }
        if side != u.side && self.agents[ui].wing_slots != 0 {
            self.wing_missions.remove(&u.id);
        }
        self.units[ui].side = side;
    }
}

/// What a house finds on the ground it picked for a finished building.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SiteAnswer {
    Open,
    /// Only allied mobile units stand there, and they are on their way out.
    Busy,
    Shut,
}

/// Reserved multi-cell footprint for a living kind-2 unit (anchor = unit.x/y).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct StructureFootprint {
    pub id: u32,
    pub w: i32,
    pub h: i32,
    dock: DockAccess,
    pub roof_levels: u8,
}

/// The unloading slot is always the center of the edge. A bib changes
/// through traffic independently of that slot and of the placement mask.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DockAccess {
    None,
    Berth,
    Apron,
}

/// Interleaved north/south then west/east cells, omitting duplicate corners.
fn launch_ring(x: i32, y: i32, r: i32) -> impl Iterator<Item = (i32, i32)> + Clone {
    let rows = (-r..=r).flat_map(move |d| [(x + d, y - r), (x + d, y + r)]);
    let sides = (1 - r..r).flat_map(move |d| [(x - r, y + d), (x + r, y + d)]);
    rows.chain(sides)
}

impl Battle {
    /// Whether a `w×h` footprint with inclusive origin `(x,y)` is free.
    /// Checks map bounds, land terrain (blocked / void / water), playable mask, units, and structures.
    pub fn can_place(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        self.can_place_ignoring(x, y, w, h, None)
    }

    /// Check live construction rules for every cell of a new land foundation.
    pub fn can_build(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        self.can_build_ignoring(x, y, w, h, None)
    }

    fn can_build_ignoring(&self, x: i32, y: i32, w: i32, h: i32, ignore: Option<u32>) -> bool {
        self.can_place_rect((x, y, w, h), ignore, false, SiteUse::Construction)
    }

    /// Look at a foundation again right before a building goes up on it. Allied
    /// mobile units are told to leave, and the house can ask again later.
    pub fn ask_for_site(&mut self, side: u8, x: i32, y: i32, w: i32, h: i32) -> SiteAnswer {
        if self.can_build(x, y, w, h) {
            return SiteAnswer::Open;
        }
        if !self.rect_extent_ok(x, y, w, h) {
            return SiteAnswer::Shut;
        }
        let stays = |u: &Unit| u.kind == KIND_BASE || !self.allied(side, u.side);
        let free = |(cx, cy)| {
            self.foundation_cell(cx, cy, false, SiteUse::Construction)
                && !self.cell_held_where(cx, cy, stays)
        };
        if !(y..y + h).all(|cy| (x..x + w).all(|cx| free((cx, cy)))) {
            return SiteAnswer::Shut;
        }
        let parked: Vec<(u32, u8)> = self
            .units
            .iter()
            .zip(&self.agents)
            .filter(|(u, a)| {
                u.hp > 0
                    && a.mobility != MOBILITY_FLY
                    && (x..x + w).contains(&u.x)
                    && (y..y + h).contains(&u.y)
                    && !matches!(a.order, Order::Move { x, y } if (x, y) != (u.x, u.y))
            })
            .map(|(u, _)| (u.id, u.side))
            .collect();
        for (id, owner) in parked {
            self.clear_site_member(owner, id);
        }
        SiteAnswer::Busy
    }

    /// Whether a `w×h` water footprint with inclusive origin `(x,y)` is free.
    /// Requires explicit surfaces: every cell water and non-void, plus clear ground occupancy.
    /// Honours the playable mask when bound.
    pub fn can_place_water(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        self.can_place_water_ignoring(x, y, w, h, None)
    }

    /// Script gathering needs a clear 3x3 area for the leader's locomotor.
    /// Search in rings without changing the simulation random stream.
    pub fn team_assembly_cell(&self, leader: u32, x: i32, y: i32) -> Option<(i32, i32)> {
        if !self.in_bounds(x, y) || self.width < 3 || self.height < 3 {
            return None;
        }
        let mode = self.agents[self.index_of(leader)?].mobility;
        let open = |&(cx, cy): &(i32, i32)| {
            (cy - 1..=cy + 1).all(|ty| {
                (cx - 1..=cx + 1).all(|tx| {
                    self.cell_index(tx, ty).is_some_and(|cell| {
                        self.cell_playable(tx, ty)
                            && self.terrain_passable_at(cell, mode)
                            && self.layer_mark(cell, mode) == 0
                    })
                })
            })
        };
        if open(&(x, y)) {
            return Some((x, y));
        }
        for r in 1..self.width.max(self.height) {
            let mut options = launch_ring(x, y, r).filter(open);
            let count = options.clone().count();
            if count != 0 {
                return options.nth(self.tick.saturating_sub(1) as usize % count);
            }
        }
        None
    }

    /// Open water for a dock of a computer house, one clear cell wider than the
    /// foundation on two sides. The search goes ring by ring from `(x, y)`, and
    /// the frame selects among the first cells of the nearest ring.
    pub fn dock_site(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32)> {
        const RINGS: i32 = 32;
        const CHOICES: usize = 24;
        (0..RINGS).find_map(|radius| {
            let mut open = launch_ring(x, y, radius)
                .filter(|&(tx, ty)| self.can_place_water(tx, ty, w + 2, h + 2))
                .take(CHOICES);
            let count = open.clone().count();
            (count != 0).then(|| open.nth(self.tick.saturating_sub(1) as usize % count))?
        })
    }

    /// Initial naval rendezvous is the centre of a clear five-cell-wide
    /// launch area. A preplaced yard opens before painting its own footprint.
    pub fn shipyard_rendezvous(&self, producer: u32, x: i32, y: i32) -> Option<(i32, i32)> {
        if !self.in_bounds(x, y) {
            return None;
        }
        let unpainted = (self.tick == 0).then_some(producer);
        for radius in 1..=self.width.max(self.height) {
            let mut water = launch_ring(x, y, radius)
                .filter(|&(tx, ty)| self.can_place_water_ignoring(tx, ty, 5, 5, unpainted));
            let count = water.clone().count();
            if count > 0 {
                let (tx, ty) = water.nth(self.tick.saturating_sub(1) as usize % count)?;
                return Some((tx + 2, ty + 2));
            }
        }
        None
    }

    /// A rendezvous chosen during opening can be obstructed by the time a
    /// vessel launches. Resolve it from the ship's side of the obstacle.
    pub fn shipyard_departure(&self, berth: (i32, i32), target: (i32, i32)) -> Option<(i32, i32)> {
        let (x, y) = target;
        if !self.in_bounds(x, y) || berth == target {
            return None;
        }
        let available = |&(tx, ty): &(i32, i32)| {
            self.cell_playable(tx, ty)
                && self.structure_water_terrain_ok(tx, ty)
                && !self.cell_held_by_other(tx, ty, None)
        };
        if available(&target) {
            return Some(target);
        }
        for r in 1..=self.width.max(self.height) {
            if let Some(dest) = launch_ring(x, y, r)
                .filter(available)
                .min_by_key(|&(tx, ty)| {
                    i64::from(tx - berth.0).pow(2) + i64::from(ty - berth.1).pow(2)
                })
            {
                return Some(dest);
            }
        }
        None
    }

    /// Launch toward an assigned rally from the centre of the water foundation.
    /// Without an open directed exit, select in frame order among the free
    /// water of the nearest ring. Moored ships push the launch further out.
    pub fn shipyard_exit(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        rally: Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        /// The nearby-cell search gives up beyond this ring.
        const REACH: i32 = 32;
        /// It also compares no more than this many cells of one ring.
        const CHOICES: usize = 24;
        if !self.rect_extent_ok(x, y, w, h) {
            return None;
        }
        let (cx, cy) = (x + w / 2, y + h / 2);
        let free = |&(tx, ty): &(i32, i32)| {
            chebyshev_to_rect(tx, ty, x, y, w, h) != 0
                && self.cell_playable(tx, ty)
                && self.structure_water_terrain_ok(tx, ty)
                && !self.cell_held_by_other(tx, ty, None)
        };
        if let Some((rx, ry)) = rally.filter(|&p| p != (x, y)) {
            let yaw = super::turret::yaw32_from_delta(rx.saturating_sub(x), ry.saturating_sub(y));
            let (dx, dy) = crate::movement::Facing((yaw + 16) / 32).to_cell_dir();
            let (mut tx, mut ty) = (cx, cy);
            while (x..x + w).contains(&tx) && (y..y + h).contains(&ty) {
                tx += i32::from(dx.signum());
                ty += i32::from(dy.signum());
            }
            if free(&(tx, ty)) {
                return Some((tx, ty));
            }
        }
        for r in (w.min(h) + 1) / 2..REACH {
            let mut berths = launch_ring(cx, cy, r).filter(free).take(CHOICES);
            let count = berths.clone().count();
            if count != 0 {
                return berths.nth(self.tick.saturating_sub(1) as usize % count);
            }
        }
        None
    }

    /// First free water cell on the Chebyshev-1 ring outside a dock footprint.
    /// Row-major order; never spirals outward. `None` when extents are invalid or the ring is sealed.
    pub fn water_exit(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32)> {
        if !self.rect_extent_ok(x, y, w, h) {
            return None;
        }
        // Outer box of the Chebyshev-1 ring; walk only the perimeter (O(w+h)).
        let x0 = x.saturating_sub(1);
        let y0 = y.saturating_sub(1);
        let x1 = x.saturating_add(w);
        let y1 = y.saturating_add(h);
        let free = |b: &Self, cx: i32, cy: i32| -> bool {
            // Saturating clamp can pull edges onto the footprint; keep dist==1 filter.
            chebyshev_to_rect(cx, cy, x, y, w, h) == 1
                && b.structure_water_terrain_ok(cx, cy)
                && !b.cell_held_by_other(cx, cy, None)
        };
        // Top edge.
        let mut cx = x0;
        loop {
            if free(self, cx, y0) {
                return Some((cx, y0));
            }
            if cx >= x1 {
                break;
            }
            let next = cx.saturating_add(1);
            if next == cx {
                break;
            }
            cx = next;
        }
        // Middle rows: left then right (row-major).
        let mut cy = y0.saturating_add(1);
        while cy < y1 {
            if free(self, x0, cy) {
                return Some((x0, cy));
            }
            if x1 != x0 && free(self, x1, cy) {
                return Some((x1, cy));
            }
            let next = cy.saturating_add(1);
            if next == cy {
                break;
            }
            cy = next;
        }
        // Bottom edge (skip when collapsed into the top by saturating arithmetic).
        if y1 != y0 {
            cx = x0;
            loop {
                if free(self, cx, y1) {
                    return Some((cx, y1));
                }
                if cx >= x1 {
                    break;
                }
                let next = cx.saturating_add(1);
                if next == cx {
                    break;
                }
                cx = next;
            }
        }
        None
    }

    /// Reserve `w×h` around an existing living kind-2 unit's anchor.
    /// Cells already held by the same id are allowed (self-occupancy).
    /// Water-bound buildings (`agent.mobility == MOBILITY_WATER`) use water placement rules.
    pub fn reserve_structure(&mut self, id: u32, w: i32, h: i32) -> bool {
        self.reserve_footprint(id, w, h, false)
    }

    /// A scenario can start with a mobile on an existing producer's bib.
    /// New placements still need the entire foundation to be vacant.
    pub fn reserve_starting_factory(&mut self, id: u32, w: i32, h: i32) -> bool {
        self.tick == 0 && w > 1 && self.reserve_footprint(id, w, h, true)
    }

    fn reserve_footprint(&mut self, id: u32, w: i32, h: i32, bib: bool) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.hp <= 0 || unit.kind != KIND_BASE {
            return false;
        }
        let water = self
            .agents
            .get(ui)
            .map(|a| a.mobility == MOBILITY_WATER)
            .unwrap_or(false);
        // Initial / scripted footprints use the full map (no playable gate).
        let place_ok = if bib {
            !water
                && self.rect_extent_ok(unit.x, unit.y, w, h)
                && self.can_place_map_ignoring(unit.x, unit.y, w - 1, h, Some(id))
                && (unit.y..unit.y + h).all(|y| {
                    let x = unit.x + w - 1;
                    self.foundation_cell(x, y, false, SiteUse::MapObject)
                        && !self.cell_held_where(x, y, |u| u.id != id && u.kind == KIND_BASE)
                })
        } else if water {
            self.can_place_water_map_ignoring(unit.x, unit.y, w, h, Some(id))
        } else {
            self.can_place_map_ignoring(unit.x, unit.y, w, h, Some(id))
        };
        if !place_ok {
            return false;
        }
        match self.structures.iter().position(|s| s.id == id) {
            Some(si) => {
                self.structures[si].w = w;
                self.structures[si].h = h;
            }
            None => {
                let pos = self.structures.partition_point(|s| s.id < id);
                self.structures.insert(
                    pos,
                    StructureFootprint {
                        id,
                        w,
                        h,
                        dock: DockAccess::None,
                        roof_levels: 0,
                    },
                );
            }
        }
        if bib && !self.has_factory_apron(id) {
            return self.set_factory_apron(id);
        }
        // Rebuild occupancy only (not terrain) so shrinks drop stale cells.
        // Water buildings still paint the ground layer so ships cannot pass through.
        self.rebuild_occupancy();
        self.flow.invalidate();
        true
    }

    /// A refinery with no apron still has its individual unloading berth.
    pub fn set_refinery_dock(&mut self, id: u32) -> bool {
        self.set_refinery_access(id, false)
    }

    /// Flight needs the actual structure height, not the garrison's firing height.
    pub fn set_structure_roof(&mut self, id: u32, levels: u8) {
        if let Ok(i) = self.structures.binary_search_by_key(&id, |fp| fp.id) {
            self.structures[i].roof_levels = levels;
        }
    }

    pub fn set_refinery_access(&mut self, id: u32, apron: bool) -> bool {
        let Ok(i) = self.structures.binary_search_by_key(&id, |fp| fp.id) else {
            return false;
        };
        if self.structures[i].w < 2 {
            return false;
        }
        let old = self.structures[i].dock;
        let new = if apron {
            DockAccess::Apron
        } else {
            DockAccess::Berth
        };
        self.structures[i].dock = new;
        let registered = self.has_factory_apron(id);
        if !self.set_factory_apron(id) {
            self.structures[i].dock = old;
            return false;
        }
        if registered && old != new {
            self.rebuild_occupancy();
            self.flow.invalidate();
        }
        true
    }

    pub fn has_refinery_dock(&self, id: u32) -> bool {
        self.footprint(id)
            .is_some_and(|fp| fp.dock != DockAccess::None)
    }

    /// Sell / remove a living player kind-2 building. Releases footprint; does not edit terrain.
    ///
    /// Footprint stays recorded until [`Battle::cull_dead`] clears occupancy cells, then
    /// [`Battle::prune_dead_structures`] drops the record — clearing early would leave
    /// non-anchor footprint cells marked and block walk-in after sale.
    pub fn remove_structure(&mut self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BASE {
            return false;
        }
        self.clear_entries_for_building(id);
        let refresh = self.before_departure(ui);
        self.units[ui].hp = 0;
        self.cull_dead();
        self.set_base_refresh(unit.side, refresh);
        true
    }

    /// Scripted sell of living buildings by id. Campaign only; no-op when ended.
    ///
    /// Scenario actions can target any owner, including more than one house.
    pub fn scenario_sell(&mut self, ids: &[u32]) -> Vec<u32> {
        if !self.campaign {
            return Vec::new();
        }
        self.sell_batch(ids, None)
    }

    /// AI liquidation rechecks ownership without switching the match to campaign mode.
    pub fn sell_owned_structures(&mut self, side: u8, ids: &[u32]) -> Vec<u32> {
        self.sell_batch(ids, Some(side))
    }

    fn sell_batch(&mut self, ids: &[u32], owner: Option<u8>) -> Vec<u32> {
        if self.winner.is_some() || ids.is_empty() {
            return Vec::new();
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 || u.kind != KIND_BASE {
                continue;
            }
            if owner.is_some_and(|side| u.side != side) || self.temporary_garrison_at(i) {
                continue;
            }
            self.order_ids.push(id);
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        let sold = core::mem::take(&mut self.order_ids);
        if sold.is_empty() {
            return Vec::new();
        }
        let mut departures: Vec<(u8, BaseRefresh)> = Vec::new();
        for &id in &sold {
            // Exiting infantry rejoin the sorted roster and can shift this building's index.
            self.release_sold_garrison(id);
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.units[i].hp <= 0 {
                continue;
            }
            self.clear_entries_for_building(id);
            departures.push((self.units[i].side, self.before_departure(i)));
            self.units[i].hp = 0;
        }
        // Single cull prunes footprints and remaps occupancy for the whole batch.
        self.cull_dead();
        for (side, refresh) in departures {
            self.set_base_refresh(side, refresh);
        }
        sold
    }

    /// Atomically relocate and retarget a living player unit between tank and base kinds.
    ///
    /// On success: writes `(x,y,kind,hp)`, updates or clears the kind-2 footprint `(w,h)`,
    /// releases the old occupancy, paints the new one (self cells ignored during the check),
    /// and clears orders / spec / mobility. Does not refresh winners. Caller rebinds
    /// [`Battle::configure`] and [`Battle::set_mobility`] afterward.
    ///
    /// Legal kind pairs only: tank→base and base→tank. Failures leave state unchanged.
    /// Skirmish AI expand uses [`Battle::deploy_ai_base`] instead (player-only gate stays).
    #[allow(clippy::too_many_arguments)] // single occupancy transaction for deploy/undeploy
    pub fn morph_unit(
        &mut self,
        id: u32,
        x: i32,
        y: i32,
        kind: u8,
        hp: i32,
        w: i32,
        h: i32,
    ) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if hp <= 0 || w <= 0 || h <= 0 {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.side != SIDE_PLAYER || unit.hp <= 0 {
            return false;
        }
        if !morph_kind_allowed(unit.kind, kind) {
            return false;
        }
        // Mobile form is a single ground cell; multi-cell footprints are base-only.
        if kind != KIND_BASE && (w != 1 || h != 1) {
            return false;
        }
        let usage = if kind == KIND_BASE {
            SiteUse::Construction
        } else {
            SiteUse::Movement
        };
        if !self.can_place_rect((x, y, w, h), Some(id), false, usage) {
            return false;
        }
        self.commit_morph(ui, id, x, y, kind, hp, w, h);
        true
    }

    /// Vehicle position relative to the deployed foundation's upper-left cell.
    /// Compact axes keep the origin. Wider axes use the next cell inwards.
    pub const fn deployment_pivot(w: i32, h: i32) -> (i32, i32) {
        ((w > 2) as i32, (h > 2) as i32)
    }

    /// Pack a completed mobile facility at its own anchor. Its session
    /// validated the deployment pair, this layer validates the live seat.
    pub fn pack_ai_base(&mut self, side: u8, id: u32, hp: i32) -> bool {
        if self.winner.is_some()
            || hp <= 0
            || !self.ai_deploy_seat_ok(side)
            || self.is_controlled(id)
            || self.buildup(id).is_some()
        {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[i];
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_BASE {
            return false;
        }
        let Some((w, h)) = self.structure_size(id) else {
            return false;
        };
        let (dx, dy) = Self::deployment_pivot(w, h);
        let (x, y) = (unit.x.saturating_add(dx), unit.y.saturating_add(dy));
        if !self.can_place_ignoring(x, y, 1, 1, Some(id)) {
            return false;
        }
        self.commit_morph(i, id, x, y, KIND_TANK, hp, 1, 1);
        true
    }

    /// Expand a living skirmish-AI vehicle into a kind-2 base at its deployment pivot.
    ///
    /// Only registered non-player combat seats after [`Battle::set_skirmish_teams`]. Requires an
    /// idle, on-map (not limbo cargo) own tank. Does not forge owners or teleport: placement is
    /// always derived from the unit's current coordinates. Failures leave state unchanged.
    pub fn deploy_ai_base(&mut self, side: u8, id: u32, hp: i32, w: i32, h: i32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if hp <= 0 || w <= 0 || h <= 0 {
            return false;
        }
        if !self.ai_deploy_seat_ok(side) {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        // Roster presence already excludes limbo passengers (`is_carried`).
        let unit = self.units[ui];
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_TANK {
            return false;
        }
        if !matches!(self.agents[ui].order, Order::Idle) {
            return false;
        }
        let (dx, dy) = Self::deployment_pivot(w, h);
        let Some(x) = unit.x.checked_sub(dx) else {
            return false;
        };
        let Some(y) = unit.y.checked_sub(dy) else {
            return false;
        };
        if !self.can_build_ignoring(x, y, w, h, Some(id)) {
            return false;
        }
        self.commit_morph(ui, id, x, y, KIND_BASE, hp, w, h);
        true
    }

    /// Whether a `w×h` AI yard would fit if vehicle `id` stood at `(vehicle_x, vehicle_y)`.
    ///
    /// The origin depends on the deployment pivot. Only this vehicle is
    /// ignored for occupancy; peers, terrain, and map edges are strict. Seat / owner gates
    /// match [`Battle::deploy_ai_base`] (idle not required — used to probe other candidates).
    pub fn can_deploy_ai_at(
        &self,
        side: u8,
        id: u32,
        vehicle_x: i32,
        vehicle_y: i32,
        w: i32,
        h: i32,
    ) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.ai_deploy_seat_ok(side) {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_TANK {
            return false;
        }
        let (dx, dy) = Self::deployment_pivot(w, h);
        let Some(x) = vehicle_x.checked_sub(dx) else {
            return false;
        };
        let Some(y) = vehicle_y.checked_sub(dy) else {
            return false;
        };
        self.can_build_ignoring(x, y, w, h, Some(id))
    }

    /// Registered non-player combat seat after skirmish configuration.
    fn ai_deploy_seat_ok(&self, side: u8) -> bool {
        self.skirmish_configured() && side != SIDE_PLAYER && self.is_combatant(side)
    }

    /// Live footprint check for both the deploy cursor and the vehicle order.
    /// Only the deploying vehicle's reservation may overlap the new foundation.
    pub fn can_unfold(&self, side: u8, id: u32, w: i32, h: i32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let u = self.units[i];
        let (dx, dy) = Self::deployment_pivot(w, h);
        self.winner.is_none()
            && u.side == side
            && u.hp > 0
            && u.kind == KIND_TANK
            && !self.is_controlled(id)
            && !self.factory_delivering(i)
            && self.agents[i].motion.bridge_fall == 0
            && u.x >= dx
            && u.y >= dy
            && w > 0
            && h > 0
            && self.can_build_ignoring(u.x - dx, u.y - dy, w, h, Some(id))
    }

    /// A live player command only installs the mission. The synchronous
    /// request API has no native visit loop and performs its first visit here.
    pub fn request_unfold(
        &mut self,
        side: u8,
        id: u32,
        w: i32,
        h: i32,
        facing: u8,
    ) -> Option<bool> {
        self.arm_unfold(
            side,
            id,
            (w, h),
            facing,
            false,
            self.order_bank.next_activation == 0,
        )
    }

    /// None rejects an occupied site before changing orders. False waits for
    /// the committed stride and hull pivot. True allows the caller to morph.
    pub fn prepare_unfold(
        &mut self,
        side: u8,
        id: u32,
        w: i32,
        h: i32,
        facing: u8,
        scripted: bool,
    ) -> Option<bool> {
        self.arm_unfold(side, id, (w, h), facing, scripted, true)
    }

    fn arm_unfold(
        &mut self,
        side: u8,
        id: u32,
        (w, h): (i32, i32),
        facing: u8,
        scripted: bool,
        visit_now: bool,
    ) -> Option<bool> {
        if !self.can_unfold(side, id, w, h) {
            return None;
        }
        let i = self.index_of(id)?;
        let order = Order::Unfold {
            side,
            facing,
            scripted,
        };
        if self.agents[i].order == order {
            return Some(false);
        }
        self.clear_maneuver(i);
        if visit_now
            && self.agents[i].move_cooldown == 0
            && !self.agents[i].motion.track.bending()
            && self.face_for_unfold(i, facing)
        {
            return Some(true);
        }
        self.agents[i].order = order;
        self.agents[i].retaliate = false;
        Some(false)
    }

    /// Handle first and final mission visits in active object order. The
    /// locomotor advances independently between them. A successful conversion
    /// removes the vehicle from the active list and appends the new building.
    /// Advancing the list cursor then passes over the object shifted into the
    /// vacated slot, even when that object was outside the selection.
    pub fn visit_unfolds(&mut self, mut commit: impl FnMut(&mut Self, u8, u32)) {
        if self.order_bank.unfold_ready.is_empty() {
            return;
        }
        let mut ready = core::mem::take(&mut self.order_bank.unfold_ready);
        if ready.len() == 1 || self.order_bank.next_activation == 0 {
            for &id in &ready {
                self.visit_unfold(id, &mut commit);
            }
        } else {
            // Build the complete visit order only on concurrent mission
            // boundaries. No extra roster walk on ordinary movement ticks.
            let mut active = self.take_active_visits();
            ready.sort_unstable();
            let mut cursor = active.iter();
            while let Some(&(_, id)) = cursor.next() {
                if ready.binary_search(&id).is_ok() && self.visit_unfold(id, &mut commit) {
                    cursor.next();
                }
            }
            active.clear();
            self.order_bank.visit_order = active;
        }
        ready.clear();
        self.order_bank.unfold_ready = ready;
    }

    fn visit_unfold(&mut self, id: u32, commit: &mut impl FnMut(&mut Self, u8, u32)) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let Order::Unfold {
            side,
            facing,
            scripted: false,
        } = self.agents[i].order
        else {
            return false;
        };
        if self.units[i].hp <= 0 || self.units[i].side != side || self.is_controlled(id) {
            self.agents[i].order = Order::Idle;
            return false;
        }
        if !self.face_for_unfold(i, facing) {
            return false;
        }
        self.agents[i].order = Order::Idle;
        let serial = self.agents[i].activation;
        commit(self, side, id);
        self.index_of(id)
            .is_none_or(|i| self.agents[i].activation != serial)
    }

    /// Campaign / team-script vehicle→building expand for the real owning `side`.
    ///
    /// Origin is calculated from the live cell and deployment pivot — no teleport and no
    /// temporary side rewrite. Exact side match only (allies are not owners). Rejects ended
    /// battles, mind-controlled units, missing / dead / non-tank ids, and illegal footprints
    /// without partial mutation. Roster presence already excludes limbo passengers. Does not
    /// invent a default yard when the caller lacks a deploy rule — that gate stays upstream.
    pub fn script_deploy_vehicle(&mut self, side: u8, id: u32, hp: i32, w: i32, h: i32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if hp <= 0 || w <= 0 || h <= 0 {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        if unit.side != side || unit.hp <= 0 || unit.kind != KIND_TANK {
            return false;
        }
        if self.is_controlled(unit.id) {
            return false;
        }
        let (dx, dy) = Self::deployment_pivot(w, h);
        let Some(x) = unit.x.checked_sub(dx) else {
            return false;
        };
        let Some(y) = unit.y.checked_sub(dy) else {
            return false;
        };
        if !self.can_build_ignoring(x, y, w, h, Some(id)) {
            return false;
        }
        self.commit_morph(ui, id, x, y, KIND_BASE, hp, w, h);
        true
    }

    /// Shared tank/base occupancy handoff: footprint bookkeeping, idle/clear, paint.
    ///
    /// Verified single-cell ground expand-in-place clears the old cell then
    /// [`paint_structure_occ`] without wiping the whole map. Stacking, remote
    /// relocate, undeploy, or unproven occupancy keep the full rebuild.
    #[allow(clippy::too_many_arguments)] // mirrors morph / AI deploy occupancy transaction
    fn commit_morph(
        &mut self,
        ui: usize,
        id: u32,
        x: i32,
        y: i32,
        kind: u8,
        hp: i32,
        w: i32,
        h: i32,
    ) {
        self.activate_object(ui);
        let old_x = self.units[ui].x;
        let old_y = self.units[ui].y;
        let local = self.morph_occ_local_ok(ui, (old_x, old_y), (x, y), kind, (w, h));
        if kind != self.units[ui].kind {
            let side = self.units[ui].side;
            if kind == KIND_BASE {
                self.note_base_refresh(side, Some(id));
            } else {
                self.set_base_refresh(side, self.before_departure(ui));
            }
            self.record_deployment(
                ui,
                if kind == KIND_BASE {
                    super::DeploymentChange::Unfold
                } else {
                    super::DeploymentChange::Pack
                },
            );
            self.agents[ui].catalog_index = None;
        }

        self.units[ui].x = x;
        self.units[ui].y = y;
        self.units[ui].kind = kind;
        self.units[ui].hp = hp;

        if kind == KIND_BASE {
            match self.structures.iter().position(|s| s.id == id) {
                Some(si) => {
                    self.structures[si].w = w;
                    self.structures[si].h = h;
                }
                None => {
                    let pos = self.structures.partition_point(|s| s.id < id);
                    self.structures.insert(
                        pos,
                        StructureFootprint {
                            id,
                            w,
                            h,
                            dock: DockAccess::None,
                            roof_levels: 0,
                        },
                    );
                }
            }
        } else {
            self.clear_structure_record(id);
        }

        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.agents[ui].spec = None;
        self.agents[ui].mobility = MOBILITY_LAND;
        // Deploy / undeploy / replace must not keep a prior buildup window.
        self.clear_buildup_at(ui);
        self.clear_maneuver(ui);

        if local {
            // Index unchanged: only vacate the proven old ground cell, then paint the yard.
            let mark = (ui as u32).saturating_add(1);
            if let Some(c) = self.cell_index(old_x, old_y) {
                if self.layer_mark(c, MOBILITY_LAND) == mark {
                    self.set_layer_mark(c, MOBILITY_LAND, 0);
                }
            }
            self.paint_structure_occ(ui, x, y, w, h);
        } else {
            // Full paint keeps peer occupancy and id→index mapping coherent.
            self.rebuild_occupancy();
        }
        self.flow.invalidate();
    }

    /// Whether tank→base may update occupancy locally (no full-layer wipe).
    fn morph_occ_local_ok(
        &self,
        ui: usize,
        old: (i32, i32),
        at: (i32, i32),
        kind: u8,
        size: (i32, i32),
    ) -> bool {
        let (old_x, old_y) = old;
        let (x, y) = at;
        let (w, h) = size;
        // Expand only; undeploy / kind changes always rebuild.
        if kind != KIND_BASE || self.units[ui].kind != KIND_TANK {
            return false;
        }
        // Single-cell vehicle: any prior footprint needs a full release.
        if self.footprint(self.units[ui].id).is_some() {
            return false;
        }
        let mode = self
            .agents
            .get(ui)
            .map(|a| a.mobility)
            .unwrap_or(MOBILITY_LAND);
        if mode == MOBILITY_FLY {
            return false;
        }
        // In-place: old cell must lie inside the new foundation.
        let x1 = x.saturating_add(w);
        let y1 = y.saturating_add(h);
        if old_x < x || old_y < y || old_x >= x1 || old_y >= y1 {
            return false;
        }
        if self.occ_dirty {
            return false;
        }
        let Some(c) = self.cell_index(old_x, old_y) else {
            return false;
        };
        let mark = (ui as u32).saturating_add(1);
        // Exclusive ground ownership; stacked cover cannot be proven safe.
        if self.layer_mark(c, mode) != mark {
            return false;
        }
        if self.occ_covered.contains_key(&c) {
            return false;
        }
        true
    }

    /// Drop footprint bookkeeping for `id` without touching terrain.
    pub(super) fn clear_structure_record(&mut self, id: u32) {
        if let Some(si) = self.structures.iter().position(|s| s.id == id) {
            self.structures.remove(si);
            self.flow.invalidate();
        }
    }

    /// Remove footprint records for units that are dead or missing (called before compact).
    pub(super) fn prune_dead_structures(&mut self) {
        if self.structures.is_empty() {
            self.prune_dead_factory_aprons();
            return;
        }
        let before = self.structures.len();
        let units = &self.units;
        self.structures.retain(|s| {
            units
                .binary_search_by_key(&s.id, |u| u.id)
                .ok()
                .map(|i| units[i].hp > 0 && units[i].kind == KIND_BASE)
                .unwrap_or(false)
        });
        if self.structures.len() != before {
            self.flow.invalidate();
        }
        self.prune_dead_factory_aprons();
    }

    pub(super) fn footprint(&self, id: u32) -> Option<StructureFootprint> {
        self.structures
            .binary_search_by_key(&id, |s| s.id)
            .ok()
            .map(|i| self.structures[i])
    }

    /// Completed buildings of the current owner, in stable id order. Only
    /// walk reserved structures, keeping distinct mission houses separate.
    pub fn completed_structures_of(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let owner = self.index_of(id);
        self.structures.iter().filter_map(move |structure| {
            let i = self.index_of(structure.id)?;
            let unit = &self.units[i];
            (unit.hp > 0
                && unit.kind == KIND_BASE
                && self.same_owner(owner?, i)
                && !self.building_up(i))
            .then_some(unit.id)
        })
    }

    /// Successfully retained footprint size `(w, h)` for living kind-2 `id`, if any.
    /// Read-only; does not invent fallbacks for unreserved anchors.
    pub fn structure_size(&self, id: u32) -> Option<(i32, i32)> {
        self.footprint(id).map(|fp| (fp.w, fp.h))
    }

    /// Paint every living unit into ground `occ` / air `air_occ` by mobility.
    /// Kind-2 footprints always land on the ground layer (bases cannot fly).
    /// Same-cell ground stacks: last paint wins; prior marks go into `occ_covered`.
    pub(super) fn rebuild_occupancy_with_structures(&mut self) {
        self.occ.fill(0);
        self.air_occ.clear();
        self.air_transit.clear();
        self.apron_cells.clear();
        self.deck_traffic.clear();
        self.occ_covered.clear();
        let n = self.units.len();
        for i in 0..n {
            let u = self.units[i];
            if u.hp <= 0 || self.agents[i].motion.bridge_fall != 0 {
                continue;
            }
            let mark = (i as u32).saturating_add(1);
            if let Some(fp) = self.footprint(u.id) {
                self.paint_structure_occ(i, u.x, u.y, fp.w, fp.h);
            } else if let Some(c) = self.cell_index(u.x, u.y) {
                let mode = self
                    .agents
                    .get(i)
                    .map(|a| a.mobility)
                    .unwrap_or(MOBILITY_LAND);
                if mode != MOBILITY_FLY
                    && self.agents[i].motion.flags & super::FLAG_ON_BRIDGE != 0
                    && self.high_deck_at(c)
                {
                    // Keep an in-flight vehicle above the occupied cell
                    // independently of the two objects' creation order.
                    let prior = self.deck_traffic.get(&c).map_or(0, |deck| deck.id);
                    let reserved = prior != 0
                        && self
                            .index_of(prior)
                            .is_some_and(|j| self.agents[j].motion.crush_layer == Some(true));
                    let deck = self.deck_traffic.entry(c).or_default();
                    if reserved {
                        deck.covered = u.id;
                    } else {
                        if self.agents[i].motion.crush_layer == Some(true) {
                            deck.covered = prior;
                        }
                        deck.id = u.id;
                    }
                    if u.kind == super::KIND_INFANTRY {
                        let _ = self.infantry_claim_at(u.id, u.x, u.y, self.unit_sub_cell(u.id));
                    }
                    continue;
                }
                if mode != MOBILITY_FLY {
                    let cur = self.occ.get(c).copied().unwrap_or(0);
                    if cur != 0 && cur != mark {
                        if self.agents[(cur - 1) as usize].motion.crush_layer == Some(false) {
                            self.occ_covered.insert(c, mark);
                            continue;
                        }
                        self.occ_covered.insert(c, cur);
                    }
                }
                self.set_layer_mark(c, mode, mark);
            }
        }
        self.occ_dirty = false;
    }

    fn paint_structure_occ(&mut self, ui: usize, x: i32, y: i32, w: i32, h: i32) {
        let mark = (ui as u32).saturating_add(1);
        let id = self.units.get(ui).map(|u| u.id).unwrap_or(0);
        // Apron only clears the east column when a wider footprint still paints the rest.
        let skip_east = self.has_factory_apron(id) && w > 1;
        let berth = skip_east
            && self
                .footprint(id)
                .is_some_and(|fp| fp.dock == DockAccess::Berth);
        let mut dy = 0;
        while dy < h {
            let mut dx = 0;
            while dx < w {
                let cx = x.saturating_add(dx);
                let cy = y.saturating_add(dy);
                if let Some(c) = self.cell_index(cx, cy) {
                    if skip_east && dx == w - 1 && (!berth || dy == h / 2) {
                        self.apron_cells.insert(c, id);
                        dx += 1;
                        continue;
                    }
                    // Bases stay on the ground layer even if mobility were wrong.
                    let cur = self.occ.get(c).copied().unwrap_or(0);
                    if cur != 0 && cur != mark {
                        self.occ_covered.insert(c, cur);
                    }
                    self.set_layer_mark(c, MOBILITY_LAND, mark);
                }
                dx = dx.saturating_add(1);
            }
            dy = dy.saturating_add(1);
        }
    }

    /// Preview shares the same terrain and occupancy walk as a real placement.
    /// The caller supplies its visibility gate so hidden units are not disclosed.
    pub fn placement_cell_clear(
        &self,
        x: i32,
        y: i32,
        water: bool,
        visible: impl Fn(&Unit) -> bool,
    ) -> bool {
        self.foundation_cell(x, y, water, SiteUse::Construction)
            && !self.cell_held_where(x, y, visible)
    }

    fn foundation_cell(&self, x: i32, y: i32, water: bool, usage: SiteUse) -> bool {
        let surface = if water {
            self.structure_water_terrain_ok(x, y)
        } else {
            self.structure_terrain_ok(x, y)
        };
        surface
            && (usage == SiteUse::MapObject || self.cell_playable(x, y))
            && (water || usage != SiteUse::Construction || self.buildable_land_at(x, y))
            && self.terrain_object_mask(x, y).is_none()
    }

    /// Player / expand placement: terrain plus playable mask.
    fn can_place_ignoring(&self, x: i32, y: i32, w: i32, h: i32, ignore_id: Option<u32>) -> bool {
        self.can_place_rect((x, y, w, h), ignore_id, false, SiteUse::Movement)
    }

    fn can_place_water_ignoring(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        ignore_id: Option<u32>,
    ) -> bool {
        self.can_place_rect((x, y, w, h), ignore_id, true, SiteUse::Movement)
    }

    /// Full-map placement for initial / reserved footprints (no playable gate).
    fn can_place_map_ignoring(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        ignore_id: Option<u32>,
    ) -> bool {
        self.can_place_rect((x, y, w, h), ignore_id, false, SiteUse::MapObject)
    }

    fn can_place_water_map_ignoring(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        ignore_id: Option<u32>,
    ) -> bool {
        self.can_place_rect((x, y, w, h), ignore_id, true, SiteUse::MapObject)
    }

    fn can_place_rect(
        &self,
        (x, y, w, h): (i32, i32, i32, i32),
        ignore_id: Option<u32>,
        water: bool,
        usage: SiteUse,
    ) -> bool {
        if !self.rect_extent_ok(x, y, w, h) {
            return false;
        }
        for cy in y..y + h {
            for cx in x..x + w {
                if !self.foundation_cell(cx, cy, water, usage)
                    || self.cell_held_by_other(cx, cy, ignore_id)
                {
                    return false;
                }
            }
        }
        true
    }

    /// Reject non-positive extents, overflow origins, and rectangles that leave the map.
    fn rect_extent_ok(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        // Reject origins that break extent arithmetic.
        if x == i32::MIN || y == i32::MIN {
            return false;
        }
        let Some(x1) = x.checked_add(w) else {
            return false;
        };
        let Some(y1) = y.checked_add(h) else {
            return false;
        };
        x >= 0 && y >= 0 && x1 <= self.width && y1 <= self.height
    }

    /// Land building rules: in-bounds, not blocked, not void, not water.
    fn structure_terrain_ok(&self, x: i32, y: i32) -> bool {
        if !self.in_bounds(x, y) {
            return false;
        }
        let i = self.cell_index(x, y).unwrap();
        if self.blocked[i] {
            return false;
        }
        if self.surfaces && (self.voids[i] || self.water[i]) {
            return false;
        }
        !self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .is_some_and(|cell| cell.wall)
    }

    /// Water building rules: explicit surfaces, water cell, non-void, non-blocked.
    fn structure_water_terrain_ok(&self, x: i32, y: i32) -> bool {
        if !self.surfaces || !self.in_bounds(x, y) {
            return false;
        }
        let i = self.cell_index(x, y).unwrap();
        // Blocked cliffs/reefs reject docks even when the cell is marked water.
        self.water[i] && !self.voids[i] && !self.blocked[i]
    }

    /// Whether the footprint of a living building covers the cell.
    pub fn structure_on_cell(&self, x: i32, y: i32) -> bool {
        self.cell_held_where(x, y, |u| u.kind == KIND_BASE)
    }

    /// True when a living ground unit or reserved footprint other than `ignore_id` covers the cell.
    /// Air (`MOBILITY_FLY`) units share the cell with buildings and never block placement/morph.
    fn cell_held_by_other(&self, x: i32, y: i32, ignore_id: Option<u32>) -> bool {
        self.cell_held_where(x, y, |unit| Some(unit.id) != ignore_id)
    }

    fn cell_held_where(&self, x: i32, y: i32, include: impl Fn(&Unit) -> bool) -> bool {
        // Fast path when occ is synced: O(1) for unstacked cells. Only the cells that
        // actually appear in `occ_covered` pay the roster walk — a stack elsewhere must
        // not force every placement probe into a full-table scan.
        if !self.occ_dirty {
            if let Some(c) = self.cell_index(x, y) {
                if self.occ_covered.contains_key(&c) {
                    return self.cell_held_scan(x, y, include);
                }
                let mark = self.occ.get(c).copied().unwrap_or(0);
                if mark == 0 {
                    // Apron east columns are absent from occ but still block placement.
                    return self.apron_held_where(x, y, include);
                }
                let ui = (mark as usize).saturating_sub(1);
                if let Some(u) = self.units.get(ui) {
                    if u.hp <= 0 {
                        return self.apron_held_where(x, y, include);
                    }
                    return include(u) || self.apron_held_where(x, y, include);
                }
                // Stale mark index: fall through to the scan.
            } else {
                return false;
            }
        }
        self.cell_held_scan(x, y, include)
    }

    /// Slow path: walk living units and footprints (dirty occ or this cell is stacked).
    fn cell_held_scan(&self, x: i32, y: i32, include: impl Fn(&Unit) -> bool) -> bool {
        for (i, u) in self.units.iter().enumerate() {
            if u.hp <= 0 {
                continue;
            }
            if let Some(fp) = self.footprint(u.id) {
                if cell_in_footprint(u, fp, x, y) && include(u) {
                    return true;
                }
            } else if u.x == x && u.y == y {
                let mode = self
                    .agents
                    .get(i)
                    .map(|a| a.mobility)
                    .unwrap_or(MOBILITY_LAND);
                if mode != MOBILITY_FLY && include(u) {
                    return true;
                }
            }
        }
        false
    }
}

fn cell_in_footprint(u: &Unit, fp: StructureFootprint, x: i32, y: i32) -> bool {
    x >= u.x && y >= u.y && x < u.x.saturating_add(fp.w) && y < u.y.saturating_add(fp.h)
}

/// Chebyshev distance from a point to an axis-aligned `w×h` footprint at `(bx,by)`.
fn chebyshev_to_rect(px: i32, py: i32, bx: i32, by: i32, w: i32, h: i32) -> i32 {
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

fn morph_kind_allowed(from: u8, to: u8) -> bool {
    matches!((from, to), (KIND_TANK, KIND_BASE) | (KIND_BASE, KIND_TANK))
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;
    use crate::battle::{
        KIND_INFANTRY, MOBILITY_FLY, MOBILITY_WATER, SIDE_ALLY, SIDE_ENEMY, Special,
        TARGETS_GROUND, UnitSpec, default_hp,
    };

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

    fn base_duel() -> Battle {
        Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 7, 7),
            ],
            open_map(10, 10),
        )
    }

    #[test]
    fn a_dock_goes_to_the_nearest_open_water_of_its_size() {
        let mut water = open_map(20, 20);
        for (x, y, w, h) in [(6, 2, 3, 3), (10, 6, 6, 6)] {
            for i in 0..w * h {
                water[((y + i / w) * 20 + x + i % w) as usize] = true;
            }
        }
        let mut b = Battle::new(20, 20, Vec::new(), open_map(20, 20));
        assert_eq!(b.dock_site(2, 2, 2, 2), None, "no water at all");
        b.set_surfaces(water, open_map(20, 20));
        // The near pond has no room for the foundation and its clear border.
        assert_eq!(b.dock_site(2, 2, 2, 2), Some((10, 6)));
        assert_eq!(b.dock_site(2, 2, 1, 1), Some((6, 2)));
    }

    #[test]
    fn a_reserved_site_is_open_busy_or_shut() {
        let mut b = base_duel();
        assert_eq!(b.ask_for_site(SIDE_ENEMY, 4, 4, 2, 2), SiteAnswer::Open);
        assert_eq!(b.ask_for_site(SIDE_ENEMY, 6, 6, 2, 2), SiteAnswer::Shut);
        assert_eq!(b.ask_for_site(SIDE_ENEMY, 9, 4, 2, 2), SiteAnswer::Shut);
        assert!(b.reinforce(u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 5)));
        assert!(b.order_idle(3));
        assert_eq!(b.ask_for_site(SIDE_ENEMY, 4, 4, 2, 2), SiteAnswer::Busy);
        // The unit was told to step aside, and is not told twice.
        let order = b.agents[2].order;
        assert!(matches!(order, Order::Move { .. }), "{order:?}");
        assert_eq!(b.ask_for_site(SIDE_ENEMY, 4, 4, 2, 2), SiteAnswer::Busy);
        assert_eq!(b.agents[2].order, order);
        assert_eq!(
            b.ask_for_site(SIDE_PLAYER, 4, 4, 2, 2),
            SiteAnswer::Shut,
            "hostile unit"
        );
        b.set_mineral_present(4, 4, true);
        assert_eq!(b.ask_for_site(SIDE_ENEMY, 4, 4, 2, 2), SiteAnswer::Shut);
    }

    #[test]
    fn placement_preview_checks_even_partial_terrain_occupation_and_hides_unseen_units() {
        let mut b = Battle::new(
            5,
            5,
            vec![u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 2)],
            open_map(5, 5),
        );
        let mut grid = crate::map::terrain::Grid::default();
        grid.resize(5, 5);
        assert!(grid.set_occupy_bits(3, 2, 1));
        assert!(grid.set_occupy_bits(3, 3, 0));
        assert!(b.bind_terrain(grid));
        for _ in 0..2 {
            for y in 1..=3 {
                for x in 1..=3 {
                    assert_eq!(
                        b.placement_cell_clear(x, y, false, |_| true),
                        b.can_place(x, y, 1, 1)
                    );
                }
            }
            assert!(b.placement_cell_clear(1, 2, false, |_| false));
            assert!(!b.can_place(1, 2, 1, 1));
            assert!(b.placement_cell_clear(2, 2, false, |_| true));
            assert!(!b.placement_cell_clear(3, 2, false, |_| true));
            assert!(!b.placement_cell_clear(3, 3, false, |_| true));
            assert!(!b.can_place(2, 2, 2, 2));
            b.rebuild_occupancy();
        }
    }

    #[test]
    fn can_place_rejects_bounds_terrain_and_units() {
        let mut blocked = open_map(6, 6);
        blocked[2 * 6 + 2] = true;
        let b = Battle::new(
            6,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
            ],
            blocked,
        );
        assert!(b.can_place(1, 0, 1, 1));
        assert!(!b.can_place(0, 0, 1, 1), "anchor cell occupied");
        assert!(!b.can_place(2, 2, 1, 1), "blocked terrain");
        assert!(!b.can_place(4, 4, 1, 1), "other unit");
        assert!(!b.can_place(5, 5, 2, 1), "out of bounds");
        assert!(!b.can_place(0, 0, 0, 1), "non-positive extent");
        assert!(!b.can_place(-1, 0, 1, 1));
    }

    #[test]
    fn refinery_dock_is_a_single_passable_cell_but_never_a_build_site() {
        let mut b = base_duel();
        assert!(b.reserve_structure(1, 4, 3));
        assert!(b.set_refinery_dock(1));
        assert!(b.has_refinery_dock(1));
        assert!(!b.can_place(4, 2, 1, 1));
        for y in 1..=3 {
            let cell = b.cell_index(4, y).unwrap();
            assert_eq!(b.occ[cell] == 0, y == 2);
        }
    }

    #[test]
    fn refinery_bib_allows_through_traffic_but_holds_every_build_cell() {
        let mut b = base_duel();
        assert!(b.reserve_structure(1, 4, 3));
        for apron in [true, false, true] {
            assert!(b.set_refinery_access(1, apron));
            assert!(b.has_refinery_dock(1));
            for y in 1..=3 {
                assert!(!b.can_place(4, y, 1, 1));
                assert_eq!(b.occ[b.cell_index(4, y).unwrap()] == 0, apron || y == 2);
                assert_ne!(b.occ[b.cell_index(3, y).unwrap()], 0);
            }
        }
    }

    #[test]
    fn reserve_structure_paints_footprint_and_allows_self() {
        let mut b = base_duel();
        assert!(b.reserve_structure(1, 3, 3));
        let fp = b.footprint(1).unwrap();
        assert_eq!((fp.w, fp.h), (3, 3));
        // Self re-reserve with same or larger area that only overlaps self.
        assert!(b.reserve_structure(1, 3, 3));
        assert!(b.reserve_structure(1, 2, 2));
        // Enemy infantry cannot sit on reserved cell for placement checks.
        assert!(!b.can_place(2, 2, 1, 1));
        // Open cell outside footprint.
        assert!(b.can_place(4, 1, 1, 1));
        // Non-base / missing id.
        assert!(!b.reserve_structure(99, 2, 2));
        assert!(!b.reserve_structure(3, 2, 2));
    }

    #[test]
    fn reserve_blocks_bfs_and_reinforce_without_terrain_edit() {
        let mut b = Battle::new(
            5,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 4, 3),
            ],
            open_map(5, 4),
        );
        let blocked_before = b.blocked.clone();
        assert!(b.reserve_structure(1, 3, 1)); // cells (1,1)(2,1)(3,1)
        assert_eq!(b.blocked, blocked_before);

        // Reinforce onto a footprint cell must spiral away.
        // Existing max id is 9; reinforce requires a strictly greater id.
        assert!(b.reinforce(u(10, SIDE_PLAYER, KIND_INFANTRY, 2, 1)));
        let placed = b.units().iter().find(|x| x.id == 10).unwrap();
        assert!(
            !(placed.y == 1 && placed.x >= 1 && placed.x <= 3),
            "reinforce must avoid footprint, got ({}, {})",
            placed.x,
            placed.y
        );

        // Path across the reserved strip must detour; never stand on footprint cells.
        b.move_to(&[2], 4, 1);
        for _ in 0..80 {
            b.tick();
            let inf = b.units().iter().find(|x| x.id == 2).unwrap();
            let on_fp = inf.y == 1 && inf.x >= 1 && inf.x <= 3;
            assert!(
                !on_fp,
                "BFS stepped onto structure at ({}, {})",
                inf.x, inf.y
            );
        }
        let inf = b.units().iter().find(|x| x.id == 2).unwrap();
        assert_eq!(
            (inf.x, inf.y),
            (4, 1),
            "detour around footprint should reach goal"
        );
    }

    #[test]
    fn structure_size_tracks_reserve_move_fail_shrink_and_release() {
        let mut b = Battle::new(
            8,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 7, 5),
            ],
            open_map(8, 6),
        );
        assert!(b.structure_size(1).is_none());
        assert!(b.reserve_structure(1, 3, 2));
        assert_eq!(b.structure_size(1), Some((3, 2)));
        // 3×2 blocks placement through reserved cells and reads width/height.
        assert!(!b.can_place(2, 1, 1, 1));
        assert!(!b.can_place(3, 2, 1, 1));
        assert!(b.can_place(4, 1, 1, 1));
        b.move_to(&[2], 4, 1);
        for _ in 0..64 {
            b.tick();
            let inf = b.units().iter().find(|x| x.id == 2).unwrap();
            let on_fp = inf.x >= 1 && inf.x <= 3 && inf.y >= 1 && inf.y <= 2;
            assert!(!on_fp, "must not cross 3×2 at ({}, {})", inf.x, inf.y);
        }
        assert_eq!(b.structure_size(1), Some((3, 2)));

        // Failed reserve leaves the prior size intact.
        assert!(!b.reserve_structure(1, 6, 4), "oob must fail");
        assert_eq!(b.structure_size(1), Some((3, 2)));
        assert!(!b.can_place(2, 2, 1, 1));

        // Shrink frees the dropped cells while keeping the new size readable.
        assert!(b.reserve_structure(1, 2, 1));
        assert_eq!(b.structure_size(1), Some((2, 1)));
        assert!(b.can_place(3, 1, 1, 1));
        assert!(b.can_place(1, 2, 1, 1));
        assert!(!b.can_place(2, 1, 1, 1));

        // Sell / destroy clear size and release empty ground.
        assert!(b.remove_structure(1));
        assert!(b.structure_size(1).is_none());
        assert!(b.can_place(1, 1, 3, 2));

        let mut doomed = Battle::new(
            4,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 0,
                    y: 0,
                    hp: 1,
                    kind: KIND_BASE,
                },
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        assert!(doomed.reserve_structure(1, 3, 2));
        assert_eq!(doomed.structure_size(1), Some((3, 2)));
        if let Some(i) = doomed.index_of(1) {
            doomed.units[i].hp = 0;
        }
        doomed.cull_dead();
        assert!(doomed.structure_size(1).is_none());
        assert!(doomed.can_place(0, 0, 3, 2));
        assert!(doomed.structure_size(99).is_none());
    }

    #[test]
    fn remove_structure_sells_player_base_and_frees_cells() {
        let mut b = base_duel();
        assert!(b.reserve_structure(1, 2, 2));
        assert!(!b.can_place(1, 1, 1, 1));
        assert!(b.remove_structure(1));
        assert!(b.units().iter().all(|u| u.id != 1));
        assert!(b.footprint(1).is_none());
        assert!(b.can_place(1, 1, 2, 2));
        // Enemy / dead / non-base.
        assert!(!b.remove_structure(2));
        assert!(!b.remove_structure(1));
        assert!(b.reserve_structure(2, 2, 2));
        assert!(!b.remove_structure(2), "enemy base not sellable");
    }

    #[test]
    fn remove_structure_walk_in_after_sale_keeps_air_overlay() {
        // Land sale: non-anchor footprint cells must free so a new unit can sit there.
        let mut land = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 7, 7),
                // Flyer shares a non-anchor footprint cell on the air layer.
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            ],
            open_map(10, 10),
        );
        assert!(land.set_mobility(3, MOBILITY_FLY));
        assert!(land.reserve_structure(1, 2, 2));
        assert!(land.remove_structure(1));
        let flyer = land.units().iter().find(|x| x.id == 3).unwrap();
        assert_eq!(
            (flyer.x, flyer.y),
            (2, 1),
            "air overlay unit must survive sale"
        );
        assert!(
            land.can_place(2, 1, 1, 1),
            "air co-occupancy must not block freed ground"
        );
        assert!(land.reinforce(u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 2)));
        let walker = land.units().iter().find(|x| x.id == 4).unwrap();
        assert_eq!(
            (walker.x, walker.y),
            (2, 2),
            "new ground unit must walk into sold non-anchor cell"
        );

        // Water sale: same occupancy release for naval walk-in.
        let mut wet = wet_duel(3, 3);
        assert!(wet.reserve_structure(1, 2, 2));
        assert!(wet.remove_structure(1));
        assert!(wet.reinforce_as(u(5, SIDE_PLAYER, KIND_TANK, 4, 4), MOBILITY_WATER));
        let ship = wet.units().iter().find(|x| x.id == 5).unwrap();
        assert_eq!(
            (ship.x, ship.y),
            (4, 4),
            "naval unit must enter sold water footprint cell"
        );
    }

    #[test]
    fn combat_death_releases_footprint_without_changing_terrain() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 0,
                    y: 0,
                    hp: 1,
                    kind: KIND_BASE,
                },
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        let blocked_before = b.blocked.clone();
        assert!(b.reserve_structure(1, 2, 2));
        assert!(!b.can_place(1, 1, 1, 1));
        // Force kill via direct HP then cull (combat path shares prune + rebuild).
        if let Some(i) = b.index_of(1) {
            b.units[i].hp = 0;
        }
        b.cull_dead();
        assert!(b.footprint(1).is_none());
        assert!(b.can_place(0, 0, 2, 2));
        assert_eq!(b.blocked, blocked_before);
    }

    #[test]
    fn surfaces_reject_water_and_void_for_placement() {
        let w = 4;
        let h = 2;
        let mut water = open_map(w, h);
        water[1] = true;
        let mut voids = open_map(w, h);
        voids[2] = true;
        let mut b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_BASE, 0, 0)],
            open_map(w, h),
        );
        b.set_surfaces(water, voids);
        assert!(!b.can_place(1, 0, 1, 1));
        assert!(!b.can_place(2, 0, 1, 1));
        assert!(b.can_place(3, 0, 1, 1));
        assert!(!b.reserve_structure(1, 2, 1), "extends onto water");
        assert!(b.reserve_structure(1, 1, 1));
    }

    fn mcv_at(id: u32, x: i32, y: i32, hp: i32) -> Unit {
        Unit {
            id,
            side: SIDE_PLAYER,
            x,
            y,
            hp,
            kind: KIND_TANK,
        }
    }

    #[test]
    fn can_place_and_morph_ignore_air_occupancy() {
        // Flyer shares the cell with ground placement; ground peer still blocks.
        let mut b = Battle::new(
            8,
            8,
            vec![
                mcv_at(1, 3, 3, 240),
                u(2, SIDE_ENEMY, KIND_BASE, 7, 7),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
            ],
            open_map(8, 8),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(
            b.can_place(4, 4, 1, 1),
            "air unit must not block ground placement"
        );
        assert!(!b.can_place(5, 5, 1, 1), "ground peer still blocks");
        // Deploy covering the flyer cell is legal; covering the ground peer is not.
        assert!(b.morph_unit(1, 4, 4, KIND_BASE, 800, 1, 1));
        assert!(b.footprint(1).is_some());
        assert!(!b.morph_unit(1, 5, 5, KIND_TANK, 240, 1, 1), "ground peer");
    }

    #[test]
    fn morph_unit_round_trip_releases_old_and_keeps_peers() {
        // MCV at (5,5) deploys to 4×4 origin (4,4); undeploy returns to (5,5).
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 5, 5, 120),
                u(2, SIDE_ENEMY, KIND_BASE, 10, 10),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            ],
            open_map(12, 12),
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 240,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                targets: 3,
                secondary: None,
            },
        ));
        b.move_to(&[1], 8, 8);
        let peer_before = *b.units().iter().find(|u| u.id == 3).unwrap();

        // Deploy: tank → base, hp ratio 120/240 → 400/800.
        assert!(b.morph_unit(1, 4, 4, KIND_BASE, 400, 4, 4));
        let yard = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.hp, yard.side),
            (4, 4, KIND_BASE, 400, SIDE_PLAYER)
        );
        let fp = b.footprint(1).unwrap();
        assert_eq!((fp.w, fp.h), (4, 4));
        assert!(!b.can_place(4, 4, 1, 1), "new footprint occupied");
        let ui = b.index_of(1).unwrap();
        assert_eq!(b.agents[ui].order, Order::Idle);
        assert!(b.agents[ui].spec.is_none());
        assert_eq!(b.agents[ui].mobility, MOBILITY_LAND);

        // Peer occupancy / id index untouched; morph alone does not decide winner.
        assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap(), &peer_before);
        assert!(!b.can_place(0, 0, 1, 1), "peer still holds cell");
        assert!(b.winner().is_none());

        // Undeploy: base → tank at center +1,+1; outer corner must free.
        assert!(b.morph_unit(1, 5, 5, KIND_TANK, 120, 1, 1));
        let mcv = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((mcv.x, mcv.y, mcv.kind, mcv.hp), (5, 5, KIND_TANK, 120));
        assert!(b.footprint(1).is_none());
        assert!(b.can_place(4, 4, 1, 1), "old corner released");
        assert!(b.can_place(7, 7, 1, 1), "far footprint cell released");
        assert!(!b.can_place(5, 5, 1, 1), "mcv cell held");
        assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap(), &peer_before);
        assert!(b.winner().is_none());
    }

    #[test]
    fn morph_unit_failures_are_atomic() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                mcv_at(1, 3, 3, 240),
                u(2, SIDE_ENEMY, KIND_BASE, 9, 9),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_ENEMY, KIND_TANK, 1, 1),
            ],
            open_map(10, 10),
        );
        let snapshot = b.units().to_vec();
        let structures_before = b.structures.clone();

        // Illegal kind switches.
        assert!(!b.morph_unit(1, 2, 2, KIND_INFANTRY, 100, 1, 1));
        assert!(!b.morph_unit(1, 2, 2, KIND_TANK, 240, 1, 1));
        assert!(!b.morph_unit(3, 5, 5, KIND_BASE, 800, 2, 2));

        // Non-player / missing / non-positive hp or extent.
        assert!(!b.morph_unit(4, 0, 0, KIND_BASE, 800, 2, 2));
        assert!(!b.morph_unit(99, 2, 2, KIND_BASE, 800, 2, 2));
        assert!(!b.morph_unit(1, 2, 2, KIND_BASE, 0, 2, 2));
        assert!(!b.morph_unit(1, 2, 2, KIND_BASE, 800, 0, 2));

        // Occupied by other / out of bounds.
        assert!(!b.morph_unit(1, 4, 4, KIND_BASE, 800, 1, 1), "peer cell");
        assert!(!b.morph_unit(1, 9, 9, KIND_BASE, 800, 2, 2), "oob");

        // All of the above failures must leave units and footprints untouched.
        assert_eq!(b.units(), snapshot.as_slice());
        assert_eq!(b.structures, structures_before);

        // Mobile form must stay 1×1 (checked after a legal deploy).
        assert!(b.morph_unit(1, 5, 5, KIND_BASE, 800, 4, 4));
        assert!(!b.morph_unit(1, 6, 6, KIND_TANK, 240, 2, 2));
        let yard = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((yard.x, yard.y, yard.kind, yard.hp), (5, 5, KIND_BASE, 800));
        assert!(b.footprint(1).is_some());

        // Blocked terrain.
        let mut blocked = open_map(10, 10);
        blocked[5 * 10 + 5] = true;
        let mut rocky = Battle::new(
            10,
            10,
            vec![mcv_at(1, 3, 3, 240), u(2, SIDE_ENEMY, KIND_BASE, 9, 9)],
            blocked,
        );
        assert!(!rocky.morph_unit(1, 5, 5, KIND_BASE, 800, 1, 1));
        assert_eq!(
            rocky.units().iter().find(|u| u.id == 1).unwrap().kind,
            KIND_TANK
        );

        // Ended battle rejects; state unchanged.
        let mut ended = Battle::new(
            6,
            6,
            vec![mcv_at(1, 2, 2, 240), u(2, SIDE_ENEMY, KIND_BASE, 5, 5)],
            open_map(6, 6),
        );
        if let Some(i) = ended.index_of(2) {
            ended.units[i].hp = 0;
        }
        ended.cull_dead();
        ended.refresh_winner();
        assert_eq!(ended.winner(), Some(SIDE_PLAYER));
        let after_win = ended.units().to_vec();
        assert!(!ended.morph_unit(1, 1, 1, KIND_BASE, 800, 2, 2));
        assert_eq!(ended.units(), after_win.as_slice());
    }

    #[test]
    fn morph_unit_ignores_self_and_rejects_water() {
        let mut b = Battle::new(
            8,
            8,
            vec![mcv_at(1, 3, 3, 240), u(2, SIDE_ENEMY, KIND_BASE, 7, 7)],
            open_map(8, 8),
        );
        // New 4×4 covers the MCV's own cell — self occupancy must not block.
        assert!(b.morph_unit(1, 2, 2, KIND_BASE, 800, 4, 4));
        assert_eq!(b.footprint(1).unwrap().w, 4);

        let mut water = open_map(8, 8);
        water[2 * 8 + 2] = true;
        let mut wet = Battle::new(
            8,
            8,
            vec![mcv_at(1, 3, 3, 240), u(2, SIDE_ENEMY, KIND_BASE, 7, 7)],
            open_map(8, 8),
        );
        wet.set_surfaces(water, open_map(8, 8));
        assert!(
            !wet.morph_unit(1, 2, 2, KIND_BASE, 800, 4, 4),
            "ground-only: water cell in footprint"
        );
        let mcv = wet.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((mcv.x, mcv.y, mcv.kind), (3, 3, KIND_TANK));
    }

    #[test]
    fn scenario_sell_batch_any_side_skips_shelter_and_gates() {
        use crate::battle::{Quarters, SIDE_NEUTRAL};

        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 0),
                u(3, SIDE_NEUTRAL, KIND_BASE, 6, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 9, 0),
                u(5, SIDE_PLAYER, KIND_BASE, 8, 2),
                u(6, SIDE_ENEMY, KIND_INFANTRY, 9, 3),
            ],
            open_map(10, 4),
        );
        assert!(b.reserve_structure(1, 2, 2));
        assert!(b.reserve_structure(2, 2, 1));
        assert!(b.reserve_structure(5, 1, 1));
        assert!(b.configure_quarters(
            5,
            Quarters {
                capacity: 3,
                map_garrison: true,
                ..Quarters::default()
            },
        ));

        // Non-campaign is a no-op; player sell still rejects foreign bases.
        assert!(b.scenario_sell(&[1, 2, 3, 5, 1, 99, 4]).is_empty());
        assert!(!b.remove_structure(2), "player sell stays side-gated");
        assert!(b.units().iter().any(|x| x.id == 1));

        b.set_campaign(true);
        let sold = b.scenario_sell(&[5, 2, 1, 3, 1, 99, 4, 5]);
        assert_eq!(
            sold,
            vec![1, 2, 3],
            "sorted dedup; shelter + non-base skipped"
        );
        assert!(!b.units().iter().any(|x| x.id == 1));
        assert!(!b.units().iter().any(|x| x.id == 2));
        assert!(!b.units().iter().any(|x| x.id == 3));
        assert!(b.units().iter().any(|x| x.id == 5), "shelter unsold");
        assert!(b.units().iter().any(|x| x.id == 4));
        assert!(b.footprint(1).is_none());
        assert!(b.footprint(2).is_none());
        assert!(b.can_place(0, 0, 2, 2));
        assert!(b.can_place(3, 0, 2, 1));

        // Ended campaign rejects further sells; ordinary player sell unchanged.
        b.end_campaign(SIDE_PLAYER);
        let n = b.units().len();
        assert!(b.scenario_sell(&[5]).is_empty());
        assert_eq!(b.units().len(), n);
        assert!(b.is_shelter(5));
    }

    /// Paint a solid water rectangle; remaining cells stay land.
    fn water_rect(w: i32, h: i32, x0: i32, y0: i32, ww: i32, wh: i32) -> Vec<bool> {
        let mut water = open_map(w, h);
        let mut dy = 0;
        while dy < wh {
            let mut dx = 0;
            while dx < ww {
                let x = x0 + dx;
                let y = y0 + dy;
                if x >= 0 && y >= 0 && x < w && y < h {
                    water[(y * w + x) as usize] = true;
                }
                dx += 1;
            }
            dy += 1;
        }
        water
    }

    fn wet_duel(wx: i32, wy: i32) -> Battle {
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, wx, wy),
                u(2, SIDE_ENEMY, KIND_BASE, 9, 9),
            ],
            open_map(10, 10),
        );
        // 4×4 water pocket covering the yard anchor and room for a perimeter ring.
        b.set_surfaces(water_rect(10, 10, 2, 2, 5, 5), open_map(10, 10));
        assert!(b.set_mobility(1, MOBILITY_WATER));
        b
    }

    #[test]
    fn assembly_uses_leader_surface_and_rejects_landlocked_ships() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, crate::battle::KIND_TANK, 2, 2),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 9, 9),
            ],
            open_map(10, 10),
        );
        b.set_surfaces(water_rect(10, 10, 2, 2, 4, 4), open_map(10, 10));
        assert!(b.set_mobility(1, MOBILITY_WATER));
        assert_eq!(b.team_assembly_cell(1, 7, 7), Some((4, 4)));
        assert_eq!(b.team_assembly_cell(2, 7, 7), Some((7, 7)));
        b.set_surfaces(open_map(10, 10), open_map(10, 10));
        assert_eq!(b.team_assembly_cell(1, 7, 7), None);
        assert_eq!(b.team_assembly_cell(99, 7, 7), None);
    }

    #[test]
    fn can_place_water_requires_surfaces_water_and_clear_cells() {
        let mut b = Battle::new(
            8,
            6,
            vec![
                // Keep the yard off the water probe cells (2,2) so clear-water asserts hold.
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 7, 5),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 2),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 2),
            ],
            open_map(8, 6),
        );
        // Without surfaces every water check fails.
        assert!(!b.can_place_water(2, 2, 2, 2));
        assert!(b.water_exit(2, 2, 2, 2).is_none());
        // Surfaces on but no water bits still reject.
        b.set_surfaces(open_map(8, 6), open_map(8, 6));
        assert!(!b.can_place_water(2, 2, 1, 1), "no water cells");

        let mut voids = open_map(8, 6);
        voids[3 * 8 + 3] = true;
        b.set_surfaces(water_rect(8, 6, 2, 2, 4, 3), voids);
        assert!(b.set_mobility(3, MOBILITY_WATER));
        assert!(b.set_mobility(4, MOBILITY_FLY));
        assert!(b.can_place_water(2, 2, 2, 1));
        assert!(!b.can_place_water(3, 3, 1, 1), "void cell");
        assert!(!b.can_place_water(0, 0, 1, 1), "dry land");
        // Half-shore: one land cell inside the footprint.
        assert!(!b.can_place_water(1, 2, 2, 2), "shore straddles land");
        // Occupancy: naval/ground on water blocks; flyer does not.
        assert!(!b.can_place_water(4, 2, 1, 1), "ship/ground blocks");
        assert!(
            b.can_place_water(5, 2, 1, 1),
            "air unit must not block water placement"
        );
    }

    #[test]
    fn can_place_water_rejects_invalid_extents_and_overflow() {
        let mut b = Battle::new(
            6,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 5, 5),
            ],
            open_map(6, 6),
        );
        b.set_surfaces(water_rect(6, 6, 0, 0, 6, 6), open_map(6, 6));
        assert!(!b.can_place_water(0, 0, 0, 1));
        assert!(!b.can_place_water(0, 0, 1, 0));
        assert!(!b.can_place_water(-1, 0, 1, 1));
        assert!(!b.can_place_water(5, 5, 2, 1), "oob");
        assert!(!b.can_place_water(i32::MIN, 0, 1, 1));
        assert!(!b.can_place_water(0, i32::MIN, 1, 1));
        assert!(!b.can_place_water(i32::MAX - 1, 0, 3, 1), "add overflow");
        assert!(b.water_exit(0, 0, 0, 1).is_none());
        assert!(b.water_exit(i32::MIN, 0, 1, 1).is_none());
        assert!(b.water_exit(5, 5, 2, 1).is_none());
    }

    #[test]
    fn reserve_structure_water_bound_uses_water_rules_and_sale_releases() {
        let mut b = wet_duel(3, 3);
        // Land can_place still rejects water cells; empty water away from self is free.
        // can_place_water cannot ignore the yard's own cell — only reserve_structure can.
        assert!(!b.can_place(3, 3, 2, 2));
        assert!(b.can_place_water(5, 5, 1, 1), "empty water away from self");
        assert!(b.reserve_structure(1, 2, 2));
        assert_eq!(b.structure_size(1), Some((2, 2)));
        assert!(!b.can_place_water(3, 3, 1, 1), "self footprint occupies");
        // Re-reserve overlapping self succeeds.
        assert!(b.reserve_structure(1, 2, 2));
        // wet_duel water is 2..=6; 3×3 from (3,3) stays inside, so only 5×5 exits onto land.
        assert!(!b.reserve_structure(1, 5, 5), "5×5 extends onto land");
        assert_eq!(b.structure_size(1), Some((2, 2)));

        // Sell frees ground occupancy so water placement works again.
        assert!(b.remove_structure(1));
        assert!(b.structure_size(1).is_none());
        assert!(b.can_place_water(3, 3, 2, 2));
    }

    #[test]
    fn reserve_structure_land_building_still_rejects_water() {
        // Default mobility stays land: water under the footprint blocks reserve.
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 5, 3),
            ],
            open_map(6, 4),
        );
        let mut water = open_map(6, 4);
        // Cell (2,1): y*width + x.
        water[6 + 2] = true;
        b.set_surfaces(water, open_map(6, 4));
        assert!(!b.reserve_structure(1, 2, 1), "land reserve onto water");
        assert!(b.reserve_structure(1, 1, 1));
    }

    #[test]
    fn shipyard_opening_point_is_rechecked_from_the_actual_launch_side() {
        let mut b = wet_duel(3, 3);
        b.set_surfaces(water_rect(10, 10, 1, 1, 8, 8), open_map(10, 10));
        assert!(b.reserve_structure(1, 4, 4));
        let rally = b.shipyard_rendezvous(1, 3, 3).unwrap();
        assert_eq!(rally, (4, 4));
        assert_eq!(b.shipyard_departure((6, 7), rally), Some((2, 6)));
        assert_eq!(b.shipyard_departure((7, 4), rally), Some((6, 2)));
        assert_eq!(b.shipyard_departure((6, 7), (8, 6)), Some((8, 6)));
    }

    #[test]
    fn shipyard_uses_centre_rings_and_a_user_rally_ray() {
        let mut b = wet_duel(3, 3);
        assert!(b.reserve_structure(1, 2, 2));
        assert_eq!(b.shipyard_exit(3, 3, 2, 2, None), Some((3, 5)));
        assert_eq!(b.shipyard_exit(3, 3, 2, 2, Some((0, 3))), Some((2, 4)));
        assert_eq!(b.shipyard_exit(3, 3, 2, 2, Some((3, 0))), Some((4, 2)));
        assert!(b.reinforce_exact(u(8, SIDE_PLAYER, KIND_TANK, 4, 2), MOBILITY_WATER));
        assert_eq!(b.shipyard_exit(3, 3, 2, 2, Some((3, 0))), Some((3, 5)));
    }

    #[test]
    fn water_exit_row_major_ring_and_sealed_none() {
        let mut b = wet_duel(3, 3);
        assert!(b.reserve_structure(1, 2, 2)); // covers (3,3)(4,3)(3,4)(4,4)
        // Ring starts at top-left of outer box; first free water cell is (2,2).
        assert_eq!(b.water_exit(3, 3, 2, 2), Some((2, 2)));

        // Seal every Chebyshev-1 water cell with ground units; exit must stay None
        // (no teleport / spiral beyond the ring).
        let ring = [
            (2, 2),
            (3, 2),
            (4, 2),
            (5, 2),
            (2, 3),
            (5, 3),
            (2, 4),
            (5, 4),
            (2, 5),
            (3, 5),
            (4, 5),
            (5, 5),
        ];
        for (nid, &(x, y)) in (10u32..).zip(&ring) {
            assert!(
                b.reinforce_as(u(nid, SIDE_PLAYER, KIND_INFANTRY, x, y), MOBILITY_WATER),
                "seal ({x},{y})"
            );
        }
        assert!(b.water_exit(3, 3, 2, 2).is_none(), "sealed ring");
        // A launch passes the moored ships. The next ring holds the last water.
        assert_eq!(b.shipyard_exit(3, 3, 2, 2, Some((5, 5))), Some((2, 6)));
        for (nid, y) in (30u32..).zip(2..7) {
            assert!(b.reinforce_exact(u(nid, SIDE_PLAYER, KIND_TANK, 6, y), MOBILITY_WATER));
        }
        for (nid, x) in (40u32..).zip(2..6) {
            assert!(b.reinforce_exact(u(nid, SIDE_PLAYER, KIND_TANK, x, 6), MOBILITY_WATER));
        }
        assert!(b.shipyard_exit(3, 3, 2, 2, Some((5, 5))).is_none());
    }

    #[test]
    fn can_place_water_contrasts_void_blocked_ground_air() {
        // Same water pocket; void / blocked / ground / air cells must diverge.
        let mut blocked = open_map(8, 6);
        blocked[2 * 8 + 3] = true; // (3,2) reef on water
        let mut b = Battle::new(
            8,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 7, 5),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 2),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 2),
            ],
            blocked,
        );
        let mut voids = open_map(8, 6);
        voids[3 * 8 + 3] = true; // (3,3)
        b.set_surfaces(water_rect(8, 6, 2, 2, 4, 3), voids);
        assert!(b.set_mobility(3, MOBILITY_WATER));
        assert!(b.set_mobility(4, MOBILITY_FLY));

        assert!(b.can_place_water(2, 2, 1, 1), "clear water");
        assert!(!b.can_place_water(3, 3, 1, 1), "void");
        assert!(
            !b.can_place_water(3, 2, 1, 1),
            "blocked==true rejects even when water=true"
        );
        assert!(!b.can_place_water(4, 2, 1, 1), "ground/naval occupancy");
        assert!(
            b.can_place_water(5, 2, 1, 1),
            "air co-occupancy does not block"
        );
    }

    #[test]
    fn water_exit_skips_ground_keeps_air_covered() {
        // Pre-seat a naval unit on the first ring cell so exit advances in row-major order.
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 3, 3),
                u(2, SIDE_ENEMY, KIND_BASE, 9, 9),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            ],
            open_map(10, 10),
        );
        b.set_surfaces(water_rect(10, 10, 2, 2, 5, 5), open_map(10, 10));
        assert!(b.set_mobility(1, MOBILITY_WATER));
        assert!(b.set_mobility(8, MOBILITY_WATER));
        assert!(b.reserve_structure(1, 2, 2));
        assert_eq!(b.water_exit(3, 3, 2, 2), Some((3, 2)));

        // Flyer covering the preferred cell must not push the exit away.
        let mut air = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 3, 3),
                u(2, SIDE_ENEMY, KIND_BASE, 9, 9),
                u(7, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            ],
            open_map(10, 10),
        );
        air.set_surfaces(water_rect(10, 10, 2, 2, 5, 5), open_map(10, 10));
        assert!(air.set_mobility(1, MOBILITY_WATER));
        assert!(air.set_mobility(7, MOBILITY_FLY));
        assert!(air.reserve_structure(1, 2, 2));
        assert_eq!(air.water_exit(3, 3, 2, 2), Some((2, 2)));
    }

    #[test]
    fn water_structure_blocks_ships_not_planes() {
        let mut b = wet_duel(3, 3);
        assert!(b.reserve_structure(1, 2, 2));
        // Ship cannot occupy a footprint cell via reinforce spiral onto it.
        assert!(b.reinforce_as(u(5, SIDE_PLAYER, KIND_TANK, 3, 3), MOBILITY_WATER));
        let ship = b.units().iter().find(|u| u.id == 5).unwrap();
        let on_fp = ship.x >= 3 && ship.x <= 4 && ship.y >= 3 && ship.y <= 4;
        assert!(
            !on_fp,
            "ship must not sit on water yard, got ({},{})",
            ship.x, ship.y
        );
        // Flyer may share a footprint cell for placement checks.
        assert!(b.reinforce(u(6, SIDE_PLAYER, KIND_INFANTRY, 0, 0)));
        assert!(b.set_mobility(6, MOBILITY_FLY));
        // Move flyer onto footprint via direct coordinate is not exposed; can_place_water
        // already proves air does not block — morph stays land-only on water.
        assert!(
            !b.morph_unit(5, 3, 3, KIND_BASE, 800, 1, 1),
            "morph remains land-only"
        );
    }

    #[test]
    fn morph_stays_land_only_when_yard_is_water_bound() {
        let mut b = Battle::new(
            8,
            8,
            vec![mcv_at(1, 3, 3, 240), u(2, SIDE_ENEMY, KIND_BASE, 7, 7)],
            open_map(8, 8),
        );
        b.set_surfaces(water_rect(8, 8, 2, 2, 4, 4), open_map(8, 8));
        assert!(
            !b.morph_unit(1, 2, 2, KIND_BASE, 800, 2, 2),
            "morph rejects water cells even if can_place_water would accept"
        );
        // Positive water probe must not overlap the MCV cell at (3,3).
        assert!(b.can_place_water(4, 4, 2, 2));
        let mcv = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((mcv.x, mcv.y, mcv.kind), (3, 3, KIND_TANK));
    }

    fn ai_mcv(id: u32, side: u8, x: i32, y: i32, hp: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp,
            kind: KIND_TANK,
        }
    }

    /// Player + side-4 MCV duel with skirmish seats registered.
    fn skirmish_side4_mcv() -> Battle {
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, 4, 5, 5, 240),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        b
    }

    #[test]
    fn deployment_pivot_roundtrips_compact_and_large_foundations() {
        for (w, h, x, y) in [
            (2, 2, 5, 5),
            (2, 3, 5, 4),
            (3, 2, 4, 5),
            (3, 3, 4, 4),
            (4, 4, 4, 4),
        ] {
            let mut b = Battle::new(
                12,
                12,
                vec![mcv_at(1, 1, 1, 240), ai_mcv(2, 4, 5, 5, 240)],
                open_map(12, 12),
            );
            assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
            assert!(b.can_unfold(4, 2, w, h));
            assert!(b.can_deploy_ai_at(4, 2, 5, 5, w, h));
            assert!(b.deploy_ai_base(4, 2, 800, w, h));
            assert_eq!((b.units()[1].x, b.units()[1].y), (x, y));
            assert!(b.pack_ai_base(4, 2, 240));
            assert_eq!((b.units()[1].x, b.units()[1].y), (5, 5));
            assert!(b.script_deploy_vehicle(4, 2, 800, w, h));
            assert_eq!((b.units()[1].x, b.units()[1].y), (x, y));
        }
    }

    #[test]
    fn deploy_ai_base_side4_expands_at_minus_one() {
        let mut b = skirmish_side4_mcv();
        assert!(b.can_deploy_ai_at(4, 2, 5, 5, 4, 4));
        assert!(b.deploy_ai_base(4, 2, 800, 4, 4));
        let yard = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.hp, yard.side),
            (4, 4, KIND_BASE, 800, 4)
        );
        assert_eq!(b.structure_size(2), Some((4, 4)));
        assert!(!b.can_place(4, 4, 1, 1));
        let ui = b.index_of(2).unwrap();
        assert_eq!(b.agents[ui].order, Order::Idle);
        assert_eq!(b.agents[ui].mobility, MOBILITY_LAND);
        // Player MCV untouched; morph_unit remains the player path.
        let player = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((player.x, player.y, player.kind), (1, 1, KIND_TANK));
    }

    #[test]
    fn deploy_ai_base_rejects_player_and_foreign_owners() {
        let mut b = skirmish_side4_mcv();
        let snap = b.units().to_vec();
        let structures_before = b.structures.clone();

        // Player seat / player-owned id are never AI-deployable.
        assert!(!b.deploy_ai_base(SIDE_PLAYER, 1, 800, 4, 4));
        assert!(!b.can_deploy_ai_at(SIDE_PLAYER, 1, 1, 1, 4, 4));
        // Forged owner: side-4 API on a player vehicle.
        assert!(!b.deploy_ai_base(4, 1, 800, 4, 4));
        assert!(!b.can_deploy_ai_at(4, 1, 1, 1, 4, 4));
        // Unconfigured seat 1 is not a registered combatant here.
        assert!(!b.deploy_ai_base(SIDE_ENEMY, 2, 800, 4, 4));
        assert!(!b.can_deploy_ai_at(SIDE_ENEMY, 2, 5, 5, 4, 4));

        assert_eq!(b.units(), snap.as_slice());
        assert_eq!(b.structures, structures_before);
        assert!(b.structure_size(2).is_none());
    }

    #[test]
    fn deploy_ai_base_occupied_is_atomic_and_probe_ignores_self() {
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, 4, 5, 5, 240),
                // Blocks yard cell (4,4) inside a 4×4 from vehicle (5,5).
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        let snap = b.units().to_vec();
        let structures_before = b.structures.clone();

        assert!(!b.can_deploy_ai_at(4, 2, 5, 5, 4, 4), "peer blocks yard");
        assert!(!b.deploy_ai_base(4, 2, 800, 4, 4));
        assert_eq!(b.units(), snap.as_slice());
        assert_eq!(b.structures, structures_before);

        // Other candidate: only id 2 is ignored; open parking away from the peer.
        assert!(b.can_deploy_ai_at(4, 2, 8, 8, 4, 4));
        // Peer still blocks if the candidate footprint covers them.
        assert!(!b.can_deploy_ai_at(4, 2, 4, 4, 2, 2));
        assert!(b.can_deploy_ai_at(4, 2, 5, 4, 2, 2));
        // Underflow / map-edge rejection without mutation.
        assert!(!b.can_deploy_ai_at(4, 2, 0, 0, 4, 4));
        assert!(!b.can_deploy_ai_at(4, 2, i32::MIN, 5, 4, 4));
        assert_eq!(b.units(), snap.as_slice());

        // Busy order blocks expand; state unchanged (player move_to cannot drive side 4).
        b.ai_move_for(4, &[2], 8, 8);
        assert!(!b.order_idle(2));
        assert!(!b.deploy_ai_base(4, 2, 800, 4, 4));
        let mcv = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!((mcv.x, mcv.y, mcv.kind), (5, 5, KIND_TANK));
        assert!(b.structure_size(2).is_none());
    }

    #[test]
    fn can_deploy_ai_at_ignores_self_footprint_cells() {
        // 4×4 from (4,4) covers the MCV at (5,5); self occupancy must not block the probe.
        let b = skirmish_side4_mcv();
        assert!(b.can_deploy_ai_at(4, 2, 5, 5, 4, 4));
        assert!(!b.can_deploy_ai_at(4, 2, 5, 5, 0, 4), "non-positive");
        assert!(!b.can_deploy_ai_at(4, 2, 11, 11, 4, 4), "oob extent");
    }

    #[test]
    fn deploy_ai_base_local_occ_matches_rebuild_keeps_flyer() {
        // In-place expand: local paint must match a full rebuild; co-cell air stays put.
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, 4, 5, 5, 240),
                // Shares a future yard cell with the foundation; air must not move.
                u(3, SIDE_PLAYER, KIND_INFANTRY, 6, 6),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        assert!(b.set_mobility(3, MOBILITY_FLY));
        let flyer_cell = b.cell_index(6, 6).unwrap();
        let air_before = b.layer_mark(flyer_cell, MOBILITY_FLY);
        assert_ne!(air_before, 0);
        let ui_before = b.index_of(2).unwrap();

        assert!(b.deploy_ai_base(4, 2, 800, 4, 4));
        assert_eq!(b.index_of(2), Some(ui_before), "roster index stable");
        assert_eq!(
            b.layer_mark(flyer_cell, MOBILITY_FLY),
            air_before,
            "same-cell flyer unchanged"
        );
        assert_eq!(b.structure_size(2), Some((4, 4)));
        assert!(!b.can_place(4, 4, 1, 1));
        assert!(!b.can_place(5, 5, 1, 1));
        assert!(!b.can_place(7, 7, 1, 1));

        let occ_local = b.occ.clone();
        let air_local = b.air_occ.clone();
        let covered_local = b.occ_covered.clone();
        b.rebuild_occupancy();
        assert_eq!(b.occ.as_slice(), occ_local.as_slice());
        assert_eq!(b.air_occ, air_local);
        assert_eq!(b.occ_covered, covered_local);
    }

    #[test]
    fn deploy_ai_base_multi_seat_sequential_matches_rebuild() {
        let mut b = Battle::new(
            16,
            16,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, 4, 5, 5, 240),
                ai_mcv(3, 5, 10, 10, 240),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 15, 15),
            ],
            open_map(16, 16),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0), (5, 0)]));
        assert!(b.deploy_ai_base(4, 2, 800, 4, 4));
        assert!(b.deploy_ai_base(5, 3, 800, 4, 4));
        assert_eq!(b.structure_size(2), Some((4, 4)));
        assert_eq!(b.structure_size(3), Some((4, 4)));
        assert!(!b.can_place(4, 4, 1, 1));
        assert!(!b.can_place(9, 9, 1, 1));

        let occ_local = b.occ.clone();
        let air_local = b.air_occ.clone();
        let covered_local = b.occ_covered.clone();
        b.rebuild_occupancy();
        assert_eq!(b.occ.as_slice(), occ_local.as_slice());
        assert_eq!(b.air_occ, air_local);
        assert_eq!(b.occ_covered, covered_local);
    }

    /// Enemy-owned MCV expands at x−1,y−1 with scaled hp and a retained footprint.
    #[test]
    fn script_deploy_vehicle_enemy_own_keeps_hp_and_footprint() {
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, SIDE_ENEMY, 5, 5, 120),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        assert!(b.script_deploy_vehicle(SIDE_ENEMY, 2, 400, 4, 4));
        let yard = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.hp, yard.side),
            (4, 4, KIND_BASE, 400, SIDE_ENEMY)
        );
        assert_eq!(b.structure_size(2), Some((4, 4)));
        assert!(!b.can_place(4, 4, 1, 1));
        assert!(!b.can_place(7, 7, 1, 1));
        let ui = b.index_of(2).unwrap();
        assert_eq!(b.agents[ui].order, Order::Idle);
        assert_eq!(b.agents[ui].mobility, MOBILITY_LAND);
        // Player MCV and morph_unit path stay untouched.
        let player = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((player.x, player.y, player.kind), (1, 1, KIND_TANK));
    }

    /// Wrong owner / ally-as-owned / missing / dead / non-tank never mutate.
    #[test]
    fn script_deploy_vehicle_rejects_wrong_owner_ally_and_gates() {
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, SIDE_ENEMY, 5, 5, 240),
                ai_mcv(3, SIDE_ALLY, 8, 8, 240),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        let snap = b.units().to_vec();
        let structures_before = b.structures.clone();

        // Forged owner: player API on an enemy vehicle.
        assert!(!b.script_deploy_vehicle(SIDE_PLAYER, 2, 800, 4, 4));
        // Ally is not owned by player or enemy.
        assert!(!b.script_deploy_vehicle(SIDE_PLAYER, 3, 800, 4, 4));
        assert!(!b.script_deploy_vehicle(SIDE_ENEMY, 3, 800, 4, 4));
        assert_eq!(b.units(), snap.as_slice());
        assert_eq!(b.structures, structures_before);
        assert!(b.structure_size(2).is_none());
        assert!(b.structure_size(3).is_none());

        // Real ally owner still expands — exact-side gate, not "hostile only".
        assert!(b.script_deploy_vehicle(SIDE_ALLY, 3, 800, 4, 4));
        assert_eq!(b.structure_size(3), Some((4, 4)));
        let ally = b.units().iter().find(|u| u.id == 3).unwrap();
        assert_eq!(
            (ally.x, ally.y, ally.kind, ally.side),
            (7, 7, KIND_BASE, SIDE_ALLY)
        );

        // Dead / missing / non-tank rejects stay atomic for the enemy MCV.
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, SIDE_ENEMY, 5, 5, 240),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        let dead = b.index_of(2).unwrap();
        b.units[dead].hp = 0;
        let snap = b.units().to_vec();
        let structures_before = b.structures.clone();
        assert!(!b.script_deploy_vehicle(SIDE_ENEMY, 2, 800, 4, 4));
        assert!(!b.script_deploy_vehicle(SIDE_ENEMY, 99, 800, 4, 4));
        assert!(!b.script_deploy_vehicle(SIDE_PLAYER, 4, 800, 4, 4));
        assert_eq!(b.units(), snap.as_slice());
        assert_eq!(b.structures, structures_before);
        assert!(b.structure_size(2).is_none());
    }

    /// Occupied foundation refuses atomically; clearing the peer then succeeds.
    #[test]
    fn script_deploy_vehicle_occupied_atomic_then_retry_succeeds() {
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, SIDE_ENEMY, 5, 5, 240),
                // Blocks yard cell (4,4) inside a 4×4 from vehicle (5,5).
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        let snap = b.units().to_vec();
        let structures_before = b.structures.clone();
        assert!(!b.script_deploy_vehicle(SIDE_ENEMY, 2, 800, 4, 4));
        assert_eq!(b.units(), snap.as_slice());
        assert_eq!(b.structures, structures_before);
        assert!(b.structure_size(2).is_none());

        // Move the blocker off the foundation, then retry.
        let bi = b.index_of(3).unwrap();
        b.units[bi].x = 10;
        b.units[bi].y = 10;
        b.rebuild_occupancy();
        assert!(b.script_deploy_vehicle(SIDE_ENEMY, 2, 800, 4, 4));
        let yard = b.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!((yard.x, yard.y, yard.kind, yard.hp), (4, 4, KIND_BASE, 800));
        assert_eq!(b.structure_size(2), Some((4, 4)));
    }

    /// Mind-controlled victims are rejected for both old and new sides.
    #[test]
    fn script_deploy_vehicle_rejects_mind_controlled() {
        let mut b = Battle::new(
            12,
            12,
            vec![
                mcv_at(1, 1, 1, 240),
                ai_mcv(2, SIDE_ENEMY, 5, 5, 240),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 11, 11),
            ],
            open_map(12, 12),
        );
        assert!(b.configure(
            3,
            UnitSpec {
                max_hp: 100,
                targets: TARGETS_GROUND,
                range_256: 5 * 256,
                damage: 1,
                rof: 12,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure_special(
            3,
            Special {
                capacity: 1,
                ..Special::default()
            },
        ));
        let ai = b.index_of(3).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(b.control_fire(ai, ti));
        assert!(b.is_controlled(2));
        assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
        let snap = b.units().to_vec();
        assert!(!b.script_deploy_vehicle(SIDE_ENEMY, 2, 800, 4, 4));
        assert!(!b.script_deploy_vehicle(SIDE_PLAYER, 2, 800, 4, 4));
        assert_eq!(b.units(), snap.as_slice());
        assert!(b.structure_size(2).is_none());
    }

    /// Player seat uses the same script expand path (exact side, fixed origin).
    #[test]
    fn script_deploy_vehicle_player_own_expands() {
        let mut b = Battle::new(
            10,
            10,
            vec![mcv_at(1, 3, 3, 240), u(2, SIDE_ENEMY, KIND_INFANTRY, 9, 9)],
            open_map(10, 10),
        );
        assert!(b.script_deploy_vehicle(SIDE_PLAYER, 1, 800, 4, 4));
        let yard = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!(
            (yard.x, yard.y, yard.kind, yard.hp, yard.side),
            (2, 2, KIND_BASE, 800, SIDE_PLAYER)
        );
        assert_eq!(b.structure_size(1), Some((4, 4)));
    }

    /// Stacks elsewhere must not force every cell into a roster walk; stacked and
    /// clear cells keep the same occupancy answers as a full rebuild baseline.
    #[test]
    fn stacked_cover_keeps_unstacked_place_checks() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 9, 9),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            ],
            open_map(10, 10),
        );
        // Soft-stack two infantry onto one cell so occ_covered is non-empty.
        let ui = b.index_of(4).unwrap();
        b.units[ui].x = 4;
        b.units[ui].y = 4;
        b.rebuild_occupancy();
        assert!(
            !b.occ_covered.is_empty(),
            "fixture must exercise stacked cover"
        );
        assert!(!b.can_place(4, 4, 1, 1), "stacked cell stays blocked");
        assert!(b.can_place(6, 6, 1, 1), "clear cell stays free");
        assert!(!b.can_place(0, 0, 1, 1), "unstacked base still blocks");
        assert!(b.can_place(7, 1, 2, 2), "open yard away from the stack");

        // Answers must match a dirty full-scan path (ignore fast-path gating).
        b.occ_dirty = true;
        assert!(!b.can_place(4, 4, 1, 1));
        assert!(b.can_place(6, 6, 1, 1));
        assert!(!b.can_place(0, 0, 1, 1));
        assert!(b.can_place(7, 1, 2, 2));
    }
}
