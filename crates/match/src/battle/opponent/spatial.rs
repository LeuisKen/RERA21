//! House spatial threat grid and airborne target tracker.
//! Integer stand-in for NativeHouseSpatialThreat + NativeAirTracker.
//! Fixed / reusable buffers only — no hot-path heap growth beyond warm capacity.
//!
//! `publish` / `withdraw` / `move_to` mutate live posed-threat cells; garrison
//! occupants × ThreatPerOccupant fold in at publish. Seat refresh rebuilds from
//! the battle snapshot only on the strategy clock (no per-tick
//! full-unit remap). Shared base / hit / roster indices live in
//! `threat::StrategyShare`. publish + air buffers cover a full
//! `MAX_UNITS` field so multi-seat refreshes do not truncate threat stats.
//! Published id lookups use a reusable index (no linear 查重 on rebuild).
//! Grid slot keys and air membership ids keep HashMap indices so large inserts
//! stay near-amortized O(1) instead of scanning the sparse table each time.

use std::collections::HashMap;

use super::threat::{SIDE_MAX, SIDE_SLOTS};
use super::Battle;

/// Map cell (rx, ry).
pub(super) type HouseCell = (i32, i32);

/// Threat bucket is 4×4 cells.
const BUCKET_SHIFT: i32 = 2;
/// Occupied threat slots per owner grid (sparse).
/// Sized for a full line of publishes with ±1 falloff (≫64 entries).
const SLOT_CAP: usize = 1024;
/// Air tracker: 20×20 buckets over the map extent.
const AIR_SIDE: i32 = 20;
/// Air bucket count (fixed 20×20).
const AIR_BUCKETS: usize = (AIR_SIDE * AIR_SIDE) as usize;
/// Default General.ThreatPerOccupant.
pub(super) const DEFAULT_THREAT_PER_OCCUPANT: i32 = 10;

#[inline]
fn threat_bucket(cell: HouseCell) -> HouseCell {
    (cell.0 >> BUCKET_SHIFT, cell.1 >> BUCKET_SHIFT)
}

#[inline]
fn slot_key(cell: HouseCell) -> u32 {
    ((cell.1 as u32 & 0xffff) << 16) | (cell.0 as u32 & 0xffff)
}

#[derive(Clone, Copy, Debug, Default)]
struct Published {
    id: u32,
    source: u8,
    bucket: HouseCell,
    value: i32,
    building: bool,
}

/// Shared-field contribution before per-viewer distribute (StrategyShare → seat).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FieldContribution {
    pub id: u32,
    pub source: u8,
    pub cell: HouseCell,
    pub value: i32,
    pub building: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    key: u32,
    value: i32,
}

#[derive(Clone, Debug)]
struct HouseGrid {
    owner: u8,
    slots: [Slot; SLOT_CAP],
    len: u16,
    revision: u32,
    /// slot key → index into `slots[..len]` (avoids O(len) insert 查重).
    keys: HashMap<u32, u16>,
}

impl Default for HouseGrid {
    fn default() -> Self {
        Self {
            owner: 0,
            slots: [Slot::default(); SLOT_CAP],
            len: 0,
            revision: 0,
            keys: HashMap::new(),
        }
    }
}

/// Per-seat spatial threat (hostile technos projected onto 4×4 buckets ±1 falloff).
/// Published entries and viewer grids reuse Vec capacity across refreshes.
#[derive(Clone, Debug)]
pub(super) struct SpatialThreat {
    published: Vec<Published>,
    /// id → published index (avoids linear scans on publish / withdraw / rebuild).
    id_index: HashMap<u32, u16>,
    /// Sparse owner grids (one per viewer seat that received a contribution).
    grids: Vec<HouseGrid>,
    /// Reusable descending-id order for [`Self::rebuild`].
    order_buf: Vec<usize>,
    threat_per_occupant: i32,
    revision: u32,
}

impl Default for SpatialThreat {
    fn default() -> Self {
        Self {
            published: Vec::new(),
            id_index: HashMap::new(),
            grids: Vec::new(),
            order_buf: Vec::new(),
            threat_per_occupant: DEFAULT_THREAT_PER_OCCUPANT,
            revision: 0,
        }
    }
}

impl SpatialThreat {
    pub(super) fn with_threat_per_occupant(mut self, v: i32) -> Self {
        self.threat_per_occupant = v.max(0);
        self
    }

    pub(super) fn set_threat_per_occupant(&mut self, v: i32) {
        self.threat_per_occupant = v.max(0);
    }

    pub(super) fn revision(&self, owner: u8) -> u32 {
        self.grids
            .iter()
            .find(|g| g.owner == owner)
            .map(|g| g.revision)
            .unwrap_or(0)
    }

    /// Threat at a tile for `owner` (bucket centre ± falloff already baked in).
    pub(super) fn at(&self, owner: u8, tile: HouseCell) -> i32 {
        let key = slot_key(threat_bucket(tile));
        self.grids
            .iter()
            .find(|g| g.owner == owner)
            .and_then(|g| {
                g.keys
                    .get(&key)
                    .map(|&i| g.slots[i as usize].value)
            })
            .unwrap_or(0)
    }

    /// Publish / refresh one living techno. `occupants` > 0 → garrison threat.
    pub(super) fn publish(
        &mut self,
        id: u32,
        source: u8,
        cell: HouseCell,
        posed: i32,
        building: bool,
        occupants: u32,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        let value = if building && occupants > 0 {
            (occupants as i32).saturating_mul(self.threat_per_occupant)
        } else {
            posed.max(0)
        };
        self.withdraw(id, viewers, allied);
        if value <= 0 {
            return;
        }
        self.push_published(id, source, cell, value, building, viewers, allied);
    }

    /// Register after [`Self::clear`] without an id lookup (bulk roster refresh).
    pub(super) fn publish_fresh(
        &mut self,
        id: u32,
        source: u8,
        cell: HouseCell,
        posed: i32,
        building: bool,
        occupants: u32,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        let value = if building && occupants > 0 {
            (occupants as i32).saturating_mul(self.threat_per_occupant)
        } else {
            posed.max(0)
        };
        if value <= 0 {
            return;
        }
        self.push_published(id, source, cell, value, building, viewers, allied);
    }

    fn push_published(
        &mut self,
        id: u32,
        source: u8,
        cell: HouseCell,
        value: i32,
        building: bool,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        let bucket = threat_bucket(cell);
        let idx = self.published.len();
        debug_assert!(idx < u16::MAX as usize, "published entries exceed u16 index");
        self.published.push(Published {
            id,
            source,
            bucket,
            value,
            building,
        });
        self.id_index.insert(id, idx as u16);
        self.distribute(source, bucket, value, viewers, allied);
    }

    pub(super) fn withdraw(
        &mut self,
        id: u32,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        let Some(i) = self.id_index.remove(&id).map(usize::from) else {
            return;
        };
        let last = self.published.len().saturating_sub(1);
        let entry = self.published.swap_remove(i);
        if i < last {
            // Fix index for the entry swapped into `i`.
            let moved_id = self.published[i].id;
            self.id_index.insert(moved_id, i as u16);
        }
        self.distribute(entry.source, entry.bucket, -entry.value, viewers, allied);
    }

    /// Move a non-building techno to a new cell (no-op when bucket unchanged).
    pub(super) fn move_to(
        &mut self,
        id: u32,
        cell: HouseCell,
        posed: i32,
        source: u8,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        let Some(&idx) = self.id_index.get(&id) else {
            return;
        };
        let prev = self.published[idx as usize];
        if prev.building {
            return;
        }
        let next = threat_bucket(cell);
        if next == prev.bucket {
            return;
        }
        self.publish(id, source, cell, posed, false, 0, viewers, allied);
    }

    /// Rebuild one owner's grid from published entries (alliance / ownership change).
    pub(super) fn rebuild(
        &mut self,
        owner: u8,
        viewers_ok: bool,
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        if !viewers_ok {
            return;
        }
        debug_assert!(
            owner <= SIDE_MAX,
            "spatial rebuild owner out of skirmish range: {owner}"
        );
        let gi = self.ensure_grid(owner);
        self.grids[gi].slots = [Slot::default(); SLOT_CAP];
        self.grids[gi].len = 0;
        self.grids[gi].keys.clear();
        self.revision = self.revision.wrapping_add(1);
        self.grids[gi].revision = self.revision;
        // Higher id first (stable reverse registration order); reuse order_buf.
        // Index walk (not `for &oi in &self.order_buf`) so `adjust` can mutably
        // borrow `self` without holding the order slice (E0502).
        self.order_buf.clear();
        self.order_buf.extend(0..self.published.len());
        self.order_buf.sort_by(|&a, &b| {
            self.published[b]
                .id
                .cmp(&self.published[a].id)
        });
        let order_len = self.order_buf.len();
        for i in 0..order_len {
            let oi = self.order_buf[i];
            let e = self.published[oi];
            if !e.building && e.source == owner {
                continue;
            }
            if e.source == owner || allied(owner, e.source) {
                continue;
            }
            if e.value > 0 {
                self.adjust(gi, e.bucket, e.value);
            }
        }
    }

    /// Install published contributions without distributing, then rebuild `owner`.
    /// Used when a shared field already registered entries for this tick.
    pub(super) fn adopt_published(
        &mut self,
        entries: &[FieldContribution],
        owner: u8,
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        let per = self.threat_per_occupant;
        self.clear();
        self.threat_per_occupant = per;
        for e in entries {
            if e.value <= 0 {
                continue;
            }
            let bucket = threat_bucket(e.cell);
            let idx = self.published.len();
            self.published.push(Published {
                id: e.id,
                source: e.source,
                bucket,
                value: e.value,
                building: e.building,
            });
            self.id_index.insert(e.id, idx as u16);
        }
        self.rebuild(owner, true, allied);
    }

    /// Full remap for every viewer seat (after anger / alliance changes).
    pub(super) fn rebuild_all(
        &mut self,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        for &owner in viewers {
            self.rebuild(owner, true, allied);
        }
    }

    fn distribute(
        &mut self,
        source: u8,
        bucket: HouseCell,
        value: i32,
        viewers: &[u8],
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        if value == 0 {
            return;
        }
        for &owner in viewers {
            if owner == source || allied(owner, source) {
                continue;
            }
            let gi = self.ensure_grid(owner);
            self.adjust(gi, bucket, value);
        }
    }

    fn ensure_grid(&mut self, owner: u8) -> usize {
        if let Some(i) = self.grids.iter().position(|g| g.owner == owner) {
            return i;
        }
        debug_assert!(
            self.grids.len() < SIDE_SLOTS,
            "spatial grid count exceeds side table"
        );
        let i = self.grids.len();
        self.grids.push(HouseGrid {
            owner,
            ..HouseGrid::default()
        });
        i
    }

    fn adjust(&mut self, gi: usize, bucket: HouseCell, value: i32) {
        let magnitude = value.unsigned_abs() as i32;
        let mut changed = false;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let key = slot_key((bucket.0 + dx, bucket.1 + dy));
                let part = magnitude >> (dx.unsigned_abs() + dy.unsigned_abs()) as i32;
                if part == 0 {
                    continue;
                }
                let delta = if value < 0 { -part } else { part };
                let len = self.grids[gi].len as usize;
                if let Some(&si) = self.grids[gi].keys.get(&key) {
                    let slot = &mut self.grids[gi].slots[si as usize];
                    let next = (slot.value + delta).max(0);
                    if next != slot.value {
                        changed = true;
                        slot.value = next;
                    }
                } else if delta > 0 && len < SLOT_CAP {
                    self.grids[gi].slots[len] = Slot { key, value: delta };
                    self.grids[gi].keys.insert(key, len as u16);
                    self.grids[gi].len = (len as u16).saturating_add(1);
                    changed = true;
                }
            }
        }
        // Compact zero slots when changed; keep `keys` aligned with slots.
        if changed {
            let len = self.grids[gi].len as usize;
            let mut w = 0usize;
            for r in 0..len {
                let slot = self.grids[gi].slots[r];
                if slot.value > 0 {
                    if w != r {
                        self.grids[gi].slots[w] = slot;
                    }
                    self.grids[gi].keys.insert(slot.key, w as u16);
                    w += 1;
                } else {
                    self.grids[gi].keys.remove(&slot.key);
                }
            }
            for z in w..len {
                self.grids[gi].slots[z] = Slot::default();
            }
            self.grids[gi].len = w as u16;
            self.revision = self.revision.wrapping_add(1);
            self.grids[gi].revision = self.revision;
        }
    }

    pub(super) fn clear(&mut self) {
        let per = self.threat_per_occupant;
        self.published.clear();
        self.id_index.clear();
        self.grids.clear();
        self.order_buf.clear();
        self.revision = 0;
        self.threat_per_occupant = per;
    }

    /// Number of published techno contributions (tests / diagnostics).
    #[cfg(test)]
    pub(super) fn published_len(&self) -> usize {
        self.published.len()
    }
}

/// Aircraft bucket tracker (FetchTargetsAt order).
#[derive(Clone, Debug)]
pub(super) struct AirTracker {
    extent_w: i32,
    extent_h: i32,
    span_w: i32,
    span_h: i32,
    /// (id, bucket_key) — reusable member buffer.
    members: Vec<(u32, i16)>,
    /// id → members index (incremental track / remove without O(n) 查重).
    id_index: HashMap<u32, u16>,
}

impl Default for AirTracker {
    fn default() -> Self {
        Self {
            extent_w: 1,
            extent_h: 1,
            span_w: 1,
            span_h: 1,
            members: Vec::new(),
            id_index: HashMap::new(),
        }
    }
}

impl AirTracker {
    pub(super) fn with_extent(width: i32, height: i32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        Self {
            extent_w: w,
            extent_h: h,
            span_w: (w / AIR_SIDE).max(1),
            span_h: (h / AIR_SIDE).max(1),
            members: Vec::new(),
            id_index: HashMap::new(),
        }
    }

    pub(super) fn resize(&mut self, width: i32, height: i32) {
        let next = Self::with_extent(width, height);
        // Cell unknown after resize — drop; caller refreshes from live units.
        *self = next;
    }

    fn bucket_for(&self, cell: HouseCell) -> i16 {
        let x = (cell.0 / self.span_w).clamp(0, AIR_SIDE - 1);
        let y = (cell.1 / self.span_h).clamp(0, AIR_SIDE - 1);
        (x + y * AIR_SIDE) as i16
    }

    pub(super) fn track(&mut self, id: u32, cell: HouseCell) {
        let next = self.bucket_for(cell);
        if let Some(&i) = self.id_index.get(&id) {
            self.members[i as usize].1 = next;
            return;
        }
        let idx = self.members.len();
        debug_assert!(idx < u16::MAX as usize, "air members exceed u16 index");
        self.members.push((id, next));
        self.id_index.insert(id, idx as u16);
    }

    /// Append after [`Self::clear`] / fresh tracker (no id scan).
    pub(super) fn track_fresh(&mut self, id: u32, cell: HouseCell) {
        let next = self.bucket_for(cell);
        let idx = self.members.len();
        debug_assert!(idx < u16::MAX as usize, "air members exceed u16 index");
        self.members.push((id, next));
        self.id_index.insert(id, idx as u16);
    }

    pub(super) fn remove(&mut self, id: u32) {
        let Some(i) = self.id_index.remove(&id).map(usize::from) else {
            return;
        };
        let last = self.members.len().saturating_sub(1);
        self.members.swap_remove(i);
        if i < last {
            let moved_id = self.members[i].0;
            self.id_index.insert(moved_id, i as u16);
        }
    }

    pub(super) fn clear(&mut self) {
        self.members.clear();
        self.id_index.clear();
    }

    /// Yield airborne member ids near `cell` within Chebyshev `radius` (bucket order).
    /// Skips duplicate bucket keys from the order walk (no O(written) id 查重).
    pub(super) fn query_into(
        &self,
        cell: HouseCell,
        radius: i32,
        out: &mut [u32],
    ) -> usize {
        let mut written = 0usize;
        let mut seen = [false; AIR_BUCKETS];
        for key in AirBucketIter::new(cell, radius, self.span_w, self.span_h) {
            let ki = key as usize;
            if ki >= AIR_BUCKETS || seen[ki] {
                continue;
            }
            seen[ki] = true;
            for &(id, b) in &self.members {
                if b != key {
                    continue;
                }
                if written < out.len() {
                    out[written] = id;
                    written += 1;
                }
            }
        }
        written
    }

    pub(super) fn len(&self) -> u8 {
        u8::try_from(self.members.len().min(u8::MAX as usize)).unwrap_or(u8::MAX)
    }
}

struct AirBucketIter {
    keys: [i16; 64],
    len: u8,
    at: u8,
}

impl AirBucketIter {
    fn new(cell: HouseCell, radius: i32, span_w: i32, span_h: i32) -> Self {
        let bound = radius.max(1);
        let bucket = |c: HouseCell| -> i16 {
            let x = (c.0 / span_w).clamp(0, AIR_SIDE - 1);
            let y = (c.1 / span_h).clamp(0, AIR_SIDE - 1);
            (x + y * AIR_SIDE) as i16
        };
        let center = bucket(cell);
        let cardinal = |dx: i32, dy: i32| {
            bucket((cell.0 + bound * dx, cell.1 + bound * dy))
        };
        let east = (cardinal(1, 0) - center) as i32;
        let north = ((center - cardinal(0, -1)) / AIR_SIDE as i16) as i32;
        let south = ((cardinal(0, 1) - center) / AIR_SIDE as i16) as i32;
        let west = (center - cardinal(-1, 0)) as i32;
        let mut keys = [0i16; 64];
        let mut len = 0u8;
        let push = |keys: &mut [i16; 64], len: &mut u8, v: i16| {
            if (*len as usize) < keys.len() {
                keys[*len as usize] = v;
                *len = len.saturating_add(1);
            }
        };
        push(&mut keys, &mut len, center);
        for (count, step) in [
            (east, 1i16),
            (north, -(AIR_SIDE as i16)),
            (south, AIR_SIDE as i16),
            (west, -1i16),
        ] {
            let mut offset = count;
            while offset > 0 {
                push(&mut keys, &mut len, center + (offset as i16) * step);
                offset -= 1;
            }
        }
        for (nx, ny, dx, dy) in [
            (west, north, -1i16, -(AIR_SIDE as i16)),
            (west, south, -1, AIR_SIDE as i16),
            (east, north, 1, -(AIR_SIDE as i16)),
            (east, south, 1, AIR_SIDE as i16),
        ] {
            let limit = nx.min(ny).max(0);
            for step in 1..=limit {
                push(
                    &mut keys,
                    &mut len,
                    center + (step as i16) * (dx + dy),
                );
            }
            if nx > 1 && ny > 1 {
                push(&mut keys, &mut len, center + 2 * dx + dy);
                push(&mut keys, &mut len, center + dx + 2 * dy);
            }
        }
        Self { keys, len, at: 0 }
    }
}

impl Iterator for AirBucketIter {
    type Item = i16;
    fn next(&mut self) -> Option<Self::Item> {
        if self.at >= self.len {
            return None;
        }
        let v = self.keys[self.at as usize];
        self.at = self.at.saturating_add(1);
        Some(v)
    }
}

/// Refresh spatial + air from the live battle snapshot for one AI seat's viewers.
/// Prefer feeding a shared [`super::threat::SideRoster`] when the frame already
/// built one so production / strategy avoid a second full-army walk.
pub(super) fn refresh_field(
    spatial: &mut SpatialThreat,
    air: &mut AirTracker,
    b: &Battle,
    viewers: &[u8],
    posed_of: &dyn Fn(u32) -> i32,
    occupants_of: &dyn Fn(u32) -> u32,
    is_airborne: &dyn Fn(u32, u8, i32, i32) -> bool,
    allied: &dyn Fn(u8, u8) -> bool,
) {
    refresh_field_from_units(
        spatial,
        air,
        b.units().iter().map(|u| (u.id, u.side, u.hp, u.kind, u.x, u.y)),
        b.map_width(),
        b.map_height(),
        viewers,
        posed_of,
        occupants_of,
        is_airborne,
        allied,
    );
}

/// Same as [`refresh_field`] over an explicit unit iterator (roster-backed path).
pub(super) fn refresh_field_from_units<I>(
    spatial: &mut SpatialThreat,
    air: &mut AirTracker,
    units: I,
    map_w: i32,
    map_h: i32,
    viewers: &[u8],
    posed_of: &dyn Fn(u32) -> i32,
    occupants_of: &dyn Fn(u32) -> u32,
    is_airborne: &dyn Fn(u32, u8, i32, i32) -> bool,
    allied: &dyn Fn(u8, u8) -> bool,
) where
    I: IntoIterator<Item = (u32, u8, i32, u8, i32, i32)>,
{
    let per = spatial.threat_per_occupant;
    spatial.clear();
    spatial.set_threat_per_occupant(per);
    *air = AirTracker::with_extent(map_w, map_h);
    for (id, side, hp, kind, x, y) in units {
        if hp <= 0 {
            continue;
        }
        let posed = posed_of(id);
        let building = kind == 2;
        let occupants = if building { occupants_of(id) } else { 0 };
        // Fresh after clear: skip withdraw id lookup (no 逐个查重).
        spatial.publish_fresh(
            id,
            side,
            (x, y),
            posed,
            building,
            occupants,
            viewers,
            allied,
        );
        if is_airborne(id, kind, x, y) {
            air.track_fresh(id, (x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_falloff_neighbours_and_withdraw() {
        let mut s = SpatialThreat::default();
        let viewers = [1u8];
        let allied = |_a: u8, _b: u8| false;
        s.publish(10, 0, (8, 8), 16, false, 0, &viewers, &allied);
        assert!(s.at(1, (8, 8)) >= 16);
        assert!(s.at(1, (4, 8)) > 0, "adjacent bucket gets falloff");
        s.withdraw(10, &viewers, &allied);
        assert_eq!(s.at(1, (8, 8)), 0);
    }

    #[test]
    fn air_tracker_query_returns_tracked() {
        let mut air = AirTracker::with_extent(40, 40);
        air.track(7, (10, 10));
        air.track(8, (30, 30));
        let mut out = [0u32; 8];
        let n = air.query_into((10, 10), 8, &mut out);
        assert!(n >= 1);
        assert!(out[..n].contains(&7));
    }

    #[test]
    fn garrison_uses_threat_per_occupant() {
        let mut s = SpatialThreat::default().with_threat_per_occupant(10);
        let viewers = [1u8];
        let allied = |_a: u8, _b: u8| false;
        s.publish(3, 0, (0, 0), 99, true, 2, &viewers, &allied);
        assert_eq!(s.at(1, (0, 0)), 20);
    }

    #[test]
    fn publish_keeps_more_than_sixty_four_entries() {
        let mut s = SpatialThreat::default();
        let viewers = [1u8];
        let allied = |_a: u8, _b: u8| false;
        for i in 0..96u32 {
            s.publish(i + 1, 0, ((i as i32) * 4, 0), 4, false, 0, &viewers, &allied);
        }
        assert_eq!(s.published_len(), 96);
        assert!(s.at(1, (0, 0)) > 0);
        assert!(s.at(1, (380, 0)) > 0);
    }

    #[test]
    fn publish_fresh_and_adopt_skip_duplicate_scans() {
        let mut s = SpatialThreat::default();
        let viewers = [1u8];
        let allied = |_a: u8, _b: u8| false;
        s.publish_fresh(10, 0, (8, 8), 16, false, 0, &viewers, &allied);
        s.publish_fresh(11, 0, (20, 8), 8, false, 0, &viewers, &allied);
        assert_eq!(s.published_len(), 2);
        assert!(s.at(1, (8, 8)) >= 16);
        s.withdraw(10, &viewers, &allied);
        assert_eq!(s.published_len(), 1);
        assert_eq!(s.at(1, (8, 8)), 0);

        let entries = [
            FieldContribution {
                id: 20,
                source: 0,
                cell: (4, 4),
                value: 12,
                building: false,
            },
            FieldContribution {
                id: 21,
                source: 2,
                cell: (40, 4),
                value: 9,
                building: true,
            },
        ];
        let mut seat = SpatialThreat::default();
        seat.adopt_published(&entries, 1, &allied);
        assert!(seat.at(1, (4, 4)) >= 12);
        assert!(seat.at(1, (40, 4)) >= 9);
    }

    #[test]
    fn grids_support_many_viewer_seats() {
        let mut s = SpatialThreat::default();
        let mut viewers = [0u8; 24];
        for i in 0..24u8 {
            viewers[i as usize] = i + 1;
        }
        let allied = |_a: u8, _b: u8| false;
        s.publish(1, 0, (8, 8), 16, false, 0, &viewers, &allied);
        for &owner in &viewers {
            assert!(s.at(owner, (8, 8)) >= 16, "viewer {owner} must receive threat");
        }
    }

    #[test]
    fn rebuild_order_buf_and_slot_keys_stay_consistent() {
        let mut s = SpatialThreat::default();
        let viewers = [1u8];
        let allied = |_a: u8, _b: u8| false;
        // Many publishes into a few buckets: slot-key index must merge, not fan out.
        for i in 0..48u32 {
            s.publish(100 - i, 0, (8 + (i as i32 % 3), 8), 4, false, 0, &viewers, &allied);
        }
        let before = s.at(1, (8, 8));
        assert!(before > 0);
        s.rebuild(1, true, &allied);
        assert_eq!(s.at(1, (8, 8)), before, "rebuild must match live distribute");
        s.withdraw(100, &viewers, &allied);
        let after = s.at(1, (8, 8));
        assert!(after < before);
        s.rebuild(1, true, &allied);
        assert_eq!(s.at(1, (8, 8)), after);
    }

    #[test]
    fn air_id_index_survives_swap_remove() {
        let mut air = AirTracker::with_extent(40, 40);
        air.track(1, (10, 10));
        air.track(2, (12, 12));
        air.track(3, (14, 14));
        air.remove(2);
        air.track(2, (30, 30));
        let mut out = [0u32; 8];
        let n = air.query_into((30, 30), 8, &mut out);
        assert!(out[..n].contains(&2));
        assert_eq!(air.len(), 3);
    }
}
