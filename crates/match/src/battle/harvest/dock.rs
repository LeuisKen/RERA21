//! Precise ore-dock reservation, queue ring, and ready-pad filters.
//!
//! One holder per refinery anchor gates congestion. Far / blocked returns wait
//! on the queue ring (ReturnOreTask radial fallback). Player `dock_at` pins a
//! forced pad until unload, interrupt, or pad loss.
//!
//! Hot path: one roster pass rebuilds ready pads + purifier counts; miners
//! query the cache instead of rescanning the full unit table each return.

use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{KIND_BASE, Unit};

use super::super::foundation::Foundation;
use super::super::{Battle, Rules, UnitMeta};

/// Chebyshev distance that counts as "near" a refinery for docking / unload.
/// Matches HEAD apron-adjacent band (`<= 1`): footprint edge, docking tile, or
/// the land cell immediately east of the dock (QueueingCell prefer for GAREFN).
pub(super) const REFINERY_NEAR: i32 = 1;

/// True when `(px,py)` is within [`REFINERY_NEAR`] of the pad footprint, the
/// classic docking tile, or the land cell `(dock_x+1, dock_y)`.
#[inline]
pub(super) fn near_refinery((px, py): (i32, i32), pad: Foundation) -> bool {
    if dist_to_rect(px, py, pad.x, pad.y, pad.w, pad.h) <= REFINERY_NEAR {
        return true;
    }
    let (dock_x, dock_y) = docking_tile(pad);
    if chebyshev(px, py, dock_x, dock_y) <= REFINERY_NEAR {
        return true;
    }
    chebyshev(px, py, dock_x.saturating_add(1), dock_y) <= REFINERY_NEAR
}

/// ReturnOre Docking facing: engine direction 270° = east (FacingUtil / yaw32).
/// Octant 2 is the ForceFacing equivalent used by [`Battle::script_force_facing`].
pub(super) const DOCK_FACING_DEG: u16 = 270;
pub(super) const DOCK_YAW32: u16 = DOCK_FACING_DEG * 32;
pub(super) const DOCK_FACING_OCTANT: i32 = 2;

/// One ready mining dock observed during [`DockBook::rebuild_index`].
#[derive(Clone, Copy, Debug)]
struct ReadyPad {
    id: u32,
    exact: bool,
    house: Option<u32>,
    side: u8,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    techno_index: u16,
}

/// Per-pad dock holds and forced player pads.
#[derive(Clone, Debug)]
pub(super) struct DockBook {
    /// Refinery anchor → miner id holding the single ore-dock slot.
    pub(super) holders: BTreeMap<(i32, i32), u32>,
    /// Miner id → player-forced refinery anchor (DockOrder / ReturnOre forceTarget).
    pub(super) forced: BTreeMap<u32, (i32, i32)>,
    /// Living ready docks from the last [`Self::rebuild_index`] (stable roster order).
    ready: Vec<ReadyPad>,
    /// Opening computer bonuses, kept apart from live buildings.
    pub(super) virtual_purifiers: [u32; 256],
    /// Combined OrePurifier counts by skirmish side.
    purifiers: [u32; 256],
    /// Only campaign miners carry house slots. Maintained in roster id order.
    owners: Vec<(u32, u32)>,
    /// One slot for each live purifier in a named house.
    house_purifiers: Vec<u32>,
    /// Reused forced-drop scratch.
    drop_scratch: Vec<u32>,
    /// Unload completions deferred until every miner in this economy pass has run,
    /// so a peer still sees the holder and joins the queue ring (congestion).
    deferred_releases: Vec<u32>,
}

impl Default for DockBook {
    fn default() -> Self {
        Self {
            holders: BTreeMap::new(),
            forced: BTreeMap::new(),
            ready: Vec::new(),
            virtual_purifiers: [0; 256],
            purifiers: [0; 256],
            owners: Vec::new(),
            house_purifiers: Vec::new(),
            drop_scratch: Vec::new(),
            deferred_releases: Vec::new(),
        }
    }
}

impl DockBook {
    pub(super) fn pad_id(&self, anchor: (i32, i32), side: u8) -> Option<u32> {
        self.ready
            .iter()
            .find(|pad| pad.side == side && (pad.x, pad.y) == anchor)
            .map(|pad| pad.id)
    }

    pub(super) fn exact_dock(&self, anchor: (i32, i32)) -> bool {
        self.ready.iter().any(|p| (p.x, p.y) == anchor && p.exact)
    }

    pub(super) fn release_for(&mut self, miner_id: u32) {
        self.deferred_releases.retain(|&id| id != miner_id);
        self.holders.retain(|_, holder| *holder != miner_id);
    }

    /// Keep the pad hold through the rest of this economy pass (peer congestion).
    pub(super) fn defer_release(&mut self, miner_id: u32) {
        if !self.deferred_releases.contains(&miner_id) {
            self.deferred_releases.push(miner_id);
        }
    }

    /// Apply deferred unload releases once the miner loop for this pass finishes.
    pub(super) fn flush_pass_releases(&mut self) {
        if self.deferred_releases.is_empty() {
            return;
        }
        for i in 0..self.deferred_releases.len() {
            let id = self.deferred_releases[i];
            self.holders.retain(|_, holder| *holder != id);
        }
        self.deferred_releases.clear();
    }

    pub(super) fn clear_force(&mut self, miner_id: u32) {
        self.forced.remove(&miner_id);
    }

    pub(super) fn release_all_for(&mut self, miner_id: u32) {
        self.release_for(miner_id);
        self.clear_force(miner_id);
    }

    /// Dynamic readiness and footprint are sampled after worker registration.
    /// Preserve unit order for equal-distance candidate pads.
    pub(super) fn rebuild_index(&mut self, b: &Battle, roster: &super::Roster) {
        self.ready.clear();
        self.purifiers = self.virtual_purifiers;
        self.owners.clear();
        self.house_purifiers.clear();
        for &(slot, role) in &roster.rows {
            let unit = &b.units()[slot];
            let house = b.mission_house(unit.id);
            if (role.miner || role.master)
                && let Some(owner) = house
            {
                self.owners.push((unit.id, owner));
            }
            let purifier = role.purifier && unit.kind == KIND_BASE;
            if (!purifier && role.dock.is_none()) || b.buildup(unit.id).is_some() {
                continue;
            }
            if purifier {
                if let Some(owner) = house {
                    self.house_purifiers.push(owner);
                } else {
                    let count = &mut self.purifiers[usize::from(unit.side)];
                    *count = count.saturating_add(1);
                }
            }
            let Some(fallback) = role.dock else { continue };
            if b.is_warped(unit.id) {
                continue;
            }
            let (w, h) = b.structure_size(unit.id).unwrap_or(fallback);
            self.ready.push(ReadyPad {
                id: unit.id,
                exact: b.has_refinery_dock(unit.id),
                house,
                side: unit.side,
                x: unit.x,
                y: unit.y,
                w,
                h,
                techno_index: role.index,
            });
        }
    }

    /// Pin a player-chosen ready pad. Returns false when the pad is not a ready
    /// mining dock for `side` / miner Dock allow-list.
    pub(super) fn force_pad(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        miner_id: u32,
        side: u8,
        anchor: (i32, i32),
    ) -> bool {
        // Prefer index; fall back to live roster when cache empty / stale.
        if !self.pad_still_valid(rules, meta, anchor.0, anchor.1, side, miner_id)
            && !refinery_still_valid(b, rules, meta, anchor.0, anchor.1, side, miner_id)
        {
            return false;
        }
        self.forced.insert(miner_id, anchor);
        true
    }

    pub(super) fn forced_pad(&self, miner_id: u32) -> Option<(i32, i32)> {
        self.forced.get(&miner_id).copied()
    }

    /// One ore-dock slot per refinery anchor; holder may renew its own reservation.
    pub(super) fn try_reserve(&mut self, anchor: (i32, i32), miner_id: u32) -> bool {
        match self.holders.get(&anchor).copied() {
            None => {
                self.holders.insert(anchor, miner_id);
                true
            }
            Some(id) if id == miner_id => true,
            Some(_) => false,
        }
    }

    pub(super) fn held_by_other(&self, anchor: (i32, i32), miner_id: u32) -> bool {
        match self.holders.get(&anchor).copied() {
            Some(id) => id != miner_id,
            None => false,
        }
    }

    /// Drop forced pads whose buildings died / finished rebuilding for another owner.
    pub(super) fn reap_forced(
        &mut self,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        miner_side: impl Fn(u32) -> Option<u8>,
    ) {
        self.drop_scratch.clear();
        for (&miner_id, &(ax, ay)) in self.forced.iter() {
            let Some(side) = miner_side(miner_id) else {
                self.drop_scratch.push(miner_id);
                continue;
            };
            if !self.pad_still_valid(rules, meta, ax, ay, side, miner_id) {
                self.drop_scratch.push(miner_id);
            }
        }
        for i in 0..self.drop_scratch.len() {
            let id = self.drop_scratch[i];
            self.forced.remove(&id);
        }
    }

    /// A placed Guard checks ownership, not the distance to a free berth.
    /// Campaign houses can share a tactical side without sharing refineries.
    pub(super) fn owns_mining_dock(
        &self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        id: u32,
        side: u8,
    ) -> bool {
        let allowed = miner_dock_allow(rules, meta, id);
        let owner = b.mission_house(id);
        self.ready.iter().any(|pad| {
            pad.side == side
                && allowed.is_none_or(|types| types.contains(&pad.techno_index))
                && b.mission_house(pad.id) == owner
                && super::super::unit_by_sorted_id(b.units(), pad.id)
                    .is_some_and(|unit| unit.side == side && unit.hp > 0)
        })
    }

    fn owner(&self, miner: u32) -> Option<u32> {
        self.owners
            .binary_search_by_key(&miner, |&(id, _)| id)
            .ok()
            .map(|i| self.owners[i].1)
    }

    /// Check the actual cell at the end of the mission. An old reservation
    /// is not evidence that the refinery still exists under this worker.
    pub(super) fn unloading_at(
        &self,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        cell: (i32, i32),
        side: u8,
        worker: u32,
    ) -> Option<u32> {
        let allowed = miner_dock_allow(rules, meta, worker);
        let owner = self.owner(worker);
        self.ready
            .iter()
            .find(|p| {
                p.exact
                    && p.side == side
                    && p.house == owner
                    && allowed.is_none_or(|types| types.contains(&p.techno_index))
                    && docking_tile(Foundation {
                        x: p.x,
                        y: p.y,
                        w: p.w,
                        h: p.h,
                    }) == cell
            })
            .map(|p| p.id)
    }

    pub(super) fn next_to_refinery(&self, b: &Battle, id: u32) -> bool {
        let Some(unit) = super::super::unit_by_sorted_id(b.units(), id) else {
            return false;
        };
        let owner = b.mission_house(id);
        self.ready.iter().any(|p| {
            p.side == unit.side
                && p.house == owner
                && dist_to_rect(unit.x, unit.y, p.x, p.y, p.w, p.h) <= 1
                && b.has_refinery_dock(p.id)
        })
    }

    /// Cached nearest ready pad.
    pub(super) fn find_pad(
        &self,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        (x, y): (i32, i32),
        side: u8,
        miner_id: u32,
        forced: Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        let allowed = miner_dock_allow(rules, meta, miner_id);
        let owner = self.owner(miner_id);
        if let Some((fx, fy)) = forced
            && self.pad_matches(fx, fy, side, owner, allowed)
        {
            return Some((fx, fy));
        }
        let mut best: Option<(i32, i32, i32)> = None;
        for pad in &self.ready {
            if pad.side != side || pad.house != owner {
                continue;
            }
            if let Some(allow) = allowed
                && !allow.contains(&pad.techno_index)
            {
                continue;
            }
            let dist = dist_to_rect(x, y, pad.x, pad.y, pad.w, pad.h);
            let key = (dist, pad.x, pad.y);
            match best {
                None => best = Some(key),
                Some(cur) if key < cur => best = Some(key),
                _ => {}
            }
        }
        best.map(|(_, rx, ry)| (rx, ry))
    }

    /// Cached continue-lock / approach validity.
    pub(super) fn pad_still_valid(
        &self,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        x: i32,
        y: i32,
        side: u8,
        miner_id: u32,
    ) -> bool {
        let allowed = miner_dock_allow(rules, meta, miner_id);
        self.pad_matches(x, y, side, self.owner(miner_id), allowed)
    }

    /// Footprint from the ready-pad cache; classic 4×3 fallback.
    pub(super) fn footprint_at(
        &self,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        (x, y): (i32, i32),
        side: u8,
        miner_id: u32,
    ) -> Foundation {
        let allowed = miner_dock_allow(rules, meta, miner_id);
        for pad in &self.ready {
            if pad.x != x || pad.y != y || pad.side != side {
                continue;
            }
            if let Some(allow) = allowed
                && !allow.contains(&pad.techno_index)
            {
                continue;
            }
            return Foundation {
                x,
                y,
                w: pad.w,
                h: pad.h,
            };
        }
        Foundation { x, y, w: 4, h: 3 }
    }

    /// Settle from the dock index without rescanning the roster.
    pub(super) fn settle_purifiers(
        &self,
        rules: &Rules,
        side: u8,
        miner: u32,
        base_credits: u32,
    ) -> u32 {
        if base_credits == 0 {
            return 0;
        }
        let purifiers = match self.owner(miner) {
            Some(owner) => self.house_purifiers.iter().filter(|&&s| s == owner).count() as u32,
            None => self.purifiers[usize::from(side)],
        };
        if purifiers == 0 {
            return base_credits;
        }
        let bonus_num = u64::from(rules.general.purifier_bonus_1000);
        let bonus =
            (u64::from(base_credits) * u64::from(purifiers)).saturating_mul(bonus_num) / 1000;
        base_credits.saturating_add(bonus.min(u64::from(u32::MAX)) as u32)
    }

    fn pad_matches(
        &self,
        x: i32,
        y: i32,
        side: u8,
        owner: Option<u32>,
        allowed: Option<&[u16]>,
    ) -> bool {
        for pad in &self.ready {
            if pad.x != x || pad.y != y || pad.side != side || pad.house != owner {
                continue;
            }
            if let Some(allow) = allowed
                && !allow.contains(&pad.techno_index)
            {
                continue;
            }
            return true;
        }
        false
    }
}

/// Classic docking cell on the footprint edge (not the anchor / not map 0,0).
pub(super) fn docking_tile(pad: Foundation) -> (i32, i32) {
    (
        pad.x.saturating_add(pad.w.saturating_sub(1)),
        pad.y.saturating_add(pad.h / 2),
    )
}

/// True when another living unit occupies the docking cell.
pub(super) fn docking_tile_blocked(b: &Battle, dock_x: i32, dock_y: i32, miner_id: u32) -> bool {
    docking_blocker(b, dock_x, dock_y, miner_id).is_some()
}

pub(super) fn docking_blocker(b: &Battle, x: i32, y: i32, miner: u32) -> Option<u32> {
    b.mineral_ground_unit(x, y)
        .filter(|u| u.id != miner && u.kind != KIND_BASE)
        .map(|u| u.id)
}

/// Queue ring around the pad (ReturnOreTask radial fallback without art.queueingCell).
pub(super) fn find_queue_cell(b: &Battle, pad: Foundation, from: (i32, i32)) -> Option<(i32, i32)> {
    let (dock_x, dock_y) = docking_tile(pad);
    let prefer = (dock_x.saturating_add(1), dock_y);
    if queue_cell_ok(b, pad, prefer, from) {
        return Some(prefer);
    }
    let mut best: Option<(i32, i32, i32)> = None;
    for radius in 1i32..=3 {
        for oy in -radius..=radius {
            for ox in -radius..=radius {
                if ox.abs() != radius && oy.abs() != radius {
                    continue;
                }
                let tx = dock_x.saturating_add(ox);
                let ty = dock_y.saturating_add(oy);
                if !queue_cell_ok(b, pad, (tx, ty), from) {
                    continue;
                }
                let dist = chebyshev(from.0, from.1, tx, ty);
                let key = (dist, tx, ty);
                match best {
                    None => best = Some(key),
                    Some(cur) if key < cur => best = Some(key),
                    _ => {}
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|(_, x, y)| (x, y))
}

fn queue_cell_ok(b: &Battle, pad: Foundation, cell: (i32, i32), from: (i32, i32)) -> bool {
    let (x, y) = cell;
    if !b.power_in_bounds(x, y) || pad.contains(cell) {
        return false;
    }
    // The miner itself may already wait on the cell.
    cell == from || b.can_place(x, y, 1, 1)
}

/// Miner `Dock=` as building techno indices; `None` = unrestricted.
pub(super) fn miner_dock_allow<'a>(
    rules: &'a Rules,
    meta: &HashMap<u32, UnitMeta>,
    miner_id: u32,
) -> Option<&'a [u16]> {
    meta.get(&miner_id)
        .and_then(|m| m.type_id.as_deref())
        .and_then(|type_id| rules.dock_allow_list(type_id))
}

/// Unified ready-dock gate for find / continue-lock / approach / settle.
pub(super) fn is_ready_mining_dock(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    unit: &Unit,
    owner_side: u8,
    allowed: Option<&[u16]>,
) -> bool {
    if unit.hp <= 0 || unit.side != owner_side {
        return false;
    }
    let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    if !is_refinery(type_id, rules) {
        return false;
    }
    if b.buildup(unit.id).is_some() {
        return false;
    }
    if let Some(allow) = allowed {
        let Some(building) = rules.get(type_id) else {
            return false;
        };
        if !allow.contains(&building.index) {
            return false;
        }
    }
    // miningDockRules: warpedOutTrait?.isActive() excludes the pad.
    !b.is_warped(unit.id)
}

/// True when the miner still needs ReturnOre Docking facing (engine 270° / east).
/// Units without a body-turn binding are treated as already oriented.
pub(super) fn needs_dock_facing(b: &Battle, miner_id: u32) -> bool {
    match b.body_yaw32(miner_id) {
        Some(yaw) => yaw != DOCK_YAW32,
        None => false,
    }
}

/// Turn an active worker towards the refinery chute in either match mode.
pub(super) fn request_dock_facing(b: &mut Battle, side: u8, miner_id: u32) {
    b.face_worker(side, miner_id, DOCK_FACING_OCTANT);
}

pub(super) fn refinery_still_valid(
    b: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    x: i32,
    y: i32,
    side: u8,
    miner_id: u32,
) -> bool {
    let allowed = miner_dock_allow(rules, meta, miner_id);
    b.units().iter().any(|unit| {
        unit.x == x
            && unit.y == y
            && b.mission_house(unit.id) == b.mission_house(miner_id)
            && is_ready_mining_dock(b, rules, meta, unit, side, allowed)
    })
}

pub(super) fn is_refinery(type_id: &str, rules: &Rules) -> bool {
    if let Some(techno) = rules.get(type_id)
        && techno.refinery
    {
        return true;
    }
    super::named_refinery(type_id)
}

pub(super) fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

pub(super) fn dist_to_rect(px: i32, py: i32, ax: i32, ay: i32, w: i32, h: i32) -> i32 {
    let x1 = ax;
    let y1 = ay;
    let x2 = ax.saturating_add(w.saturating_sub(1));
    let y2 = ay.saturating_add(h.saturating_sub(1));
    let dx = if px < x1 {
        x1 - px
    } else if px > x2 {
        px - x2
    } else {
        0
    };
    let dy = if py < y1 {
        y1 - py
    } else if py > y2 {
        py - y2
    } else {
        0
    };
    dx.max(dy)
}

#[cfg(test)]
mod near_tests {
    use super::{Foundation, docking_tile, near_refinery};

    /// A 4×3 refinery at the origin, and the same one two cells further on both axes.
    const ORIGIN: Foundation = Foundation {
        x: 0,
        y: 0,
        w: 4,
        h: 3,
    };
    const OFFSET: Foundation = Foundation {
        x: 2,
        y: 2,
        ..ORIGIN
    };

    #[test]
    fn near_band_is_footprint_dock_or_land_within_one() {
        // 4×3 @ (0,0): dock (3,1), land/queue prefer (4,1).
        assert_eq!(docking_tile(ORIGIN), (3, 1));
        assert!(near_refinery((4, 1), ORIGIN), "land cell is dock edge");
        assert!(near_refinery((3, 1), ORIGIN), "dock tile");
        assert!(near_refinery((4, 0), ORIGIN), "footprint-adjacent");
        // (5,3) is the dock tile for a pad at (2,2), not for (0,0) — dist 2.
        assert!(
            !near_refinery((5, 3), ORIGIN),
            "copy-paste dock coords from pad@(2,2) are outside NEAR=1 for pad@(0,0)"
        );
        // Dock coordinates are relative to the refinery origin.
        assert_eq!(docking_tile(OFFSET), (5, 3));
        assert!(
            near_refinery((5, 3), OFFSET),
            "same cell is near for pad@(2,2)"
        );
    }
}
