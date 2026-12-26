//! Explored-cell shroud for one battle session (FogOfWar=no: explored stays lit).
//! Encodes base64 only when a DTO is requested after a revision change.
//!
//! Multi-faction fog: [`VisionBank`] owns one [`VisionState`] per combatant side.
//! Explored cells use a contiguous LSB-first bit plane; gap darken uses 32×32
//! chunks allocated on demand (no per-seat dense `u16` grid). Disk reveal paints
//! per-row bit spans (already-lit spans are mask checks only). Shared-vision
//! merge runs only on alliance form — never a per-frame full copy.
//!
//! Detection / gap / radar helpers live in [`detection`].
//!
//! # Upstream registration
//!
//! - Keep `mod vision;` in `battle.rs` (already present).
//! - Snapshot / attack gates should prefer [`detection::sim_unit_visible_to_player`]
//!   once sim `Battle.detection` is owned and ticked.
//! - After tick: sync [`detection::RadarHud`] via `drain_radar_pulses` /
//!   [`detection::ingest_sim_radar`]; apply [`detection::apply_gap_pulses`].
//! - On alliance form: [`VisionBank::sync_shared`] or [`VisionState::merge_explored_from`].
//! - On AllyReveal (diplomacy / birth / capture): [`VisionState::reveal_building`] /
//!   [`VisionBank::reveal_building_for`] gated by [`ally_reveal_applies`].

mod detection;
pub(super) use detection::visible_at;

pub use detection::{
    BridgeRepairCue, GapPulseRow, RadarHud, RadarHudDto, RadarPulseDto, ally_reveal_applies,
    apply_friendly_gap_darken, apply_gap_pulses, apply_hostile_gaps, drain_and_apply_gaps,
    ingest_sim_radar, live_gap_disks, live_gap_disks_into, sim_unit_visible_in_bank,
    sim_unit_visible_to_player, sync_detection_after_tick, sync_friendly_gap_darken,
    sync_radar_hud, unit_combat_visible,
};

use base64::Engine;
use serde::Serialize;
use std::sync::{Arc, OnceLock};

use crate::mission::SightEffect;

const SIDE_PLAYER: u8 = 0;
const SIDE_ALLY: u8 = 2;
const DEFAULT_SIGHT: u16 = 1;
/// Gap darken chunk edge in cells. Missing chunk ⇒ all counts zero.
const DARKEN_CHUNK: usize = 32;

/// Wire DTO attached to every shroud-enabled battle response.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VisionDto {
    pub width: i32,
    pub height: i32,
    pub revision: u32,
    pub bits: VisionBits,
}

/// Immutable plate shared by all local consumers of one revision. The wire
/// representation is materialized only for a text or serialization request.
#[derive(Debug, Clone)]
pub struct VisionBits(Arc<PlaneSnapshot>);

#[derive(Debug)]
struct PlaneSnapshot {
    bytes: Box<[u8]>,
    encoded: OnceLock<String>,
}

impl VisionBits {
    pub fn packed(&self) -> &[u8] {
        &self.0.bytes
    }

    pub fn as_str(&self) -> &str {
        self.0
            .encoded
            .get_or_init(|| encode_explored_bytes(self.packed()))
    }
}

impl std::ops::Deref for VisionBits {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for VisionBits {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.packed() == other.packed()
    }
}

impl Eq for VisionBits {}

impl Serialize for VisionBits {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// One living friendly (player / vision-sharing ally) that can uncover cells.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SightSource {
    pub x: i32,
    pub y: i32,
    pub radius: i32,
    pub footprint_w: i32,
    pub footprint_h: i32,
}

impl SightSource {
    /// A building's foundation affects occupancy, not the number of observers.
    pub(super) fn observer(x: i32, y: i32, radius: i32) -> Self {
        Self {
            x,
            y,
            radius,
            footprint_w: 1,
            footprint_h: 1,
        }
    }
}

/// Contiguous explored bit plane (row-major, LSB-first within each byte).
/// Layout matches the wire encoding so DTO encode is a straight base64.
#[derive(Clone, Debug)]
struct ExploredPlane {
    width: i32,
    height: i32,
    bytes: Vec<u8>,
    /// Once a disk reveals the whole map, further reveals are free until a clear.
    known_full: bool,
}

impl ExploredPlane {
    fn new(width: i32, height: i32) -> Self {
        let cells = cells_len(width, height);
        Self {
            width,
            height,
            bytes: vec![0u8; cells.div_ceil(8)],
            known_full: false,
        }
    }

    fn cells(&self) -> usize {
        cells_len(self.width, self.height)
    }

    fn get(&self, index: usize) -> bool {
        let Some(byte) = self.bytes.get(index / 8) else {
            return false;
        };
        (byte >> (index % 8)) & 1 != 0
    }

    /// Returns whether the stored bit changed.
    fn set(&mut self, index: usize, value: bool) -> bool {
        let Some(byte) = self.bytes.get_mut(index / 8) else {
            return false;
        };
        let mask = 1u8 << (index % 8);
        let was = (*byte & mask) != 0;
        if value {
            *byte |= mask;
        } else {
            *byte &= !mask;
            self.known_full = false;
        }
        was != value
    }

    fn clear_padding(&mut self) {
        let cells = self.cells();
        let rem = cells % 8;
        if rem == 0 {
            return;
        }
        if let Some(last) = self.bytes.last_mut() {
            let keep = (1u8 << rem) - 1;
            *last &= keep;
        }
    }

    fn fill_all(&mut self, value: bool) -> bool {
        if self.bytes.is_empty() {
            return false;
        }
        if value {
            if self.known_full {
                return false;
            }
            self.known_full = true;
            if self.all_eq(true) {
                return false;
            }
            self.bytes.fill(0xFF);
            self.clear_padding();
            true
        } else if self.bytes.iter().any(|&b| b != 0) {
            self.bytes.fill(0);
            self.known_full = false;
            true
        } else {
            false
        }
    }

    fn or_from(&mut self, other: &ExploredPlane) -> bool {
        if self.width != other.width || self.height != other.height {
            return false;
        }
        let mut changed = false;
        for (dst, &src) in self.bytes.iter_mut().zip(other.bytes.iter()) {
            let next = *dst | src;
            if next != *dst {
                *dst = next;
                changed = true;
            }
        }
        changed
    }

    fn copy_from(&mut self, other: &ExploredPlane) -> bool {
        if self.width != other.width || self.height != other.height {
            return false;
        }
        if self.bytes == other.bytes {
            return false;
        }
        self.bytes.copy_from_slice(&other.bytes);
        self.known_full = other.known_full;
        true
    }

    fn all_eq(&self, value: bool) -> bool {
        let cells = self.cells();
        for i in 0..cells {
            if self.get(i) != value {
                return false;
            }
        }
        true
    }

    /// OR bits in inclusive index range `[start, end]`. Already-set spans are a
    /// cheap mask check (no write) — the stationary-sight hot path.
    fn or_span(&mut self, start: usize, end: usize) -> bool {
        self.apply_span(start, end, true)
    }

    /// Clear bits in inclusive index range `[start, end]`.
    fn clear_span(&mut self, start: usize, end: usize) -> bool {
        self.apply_span(start, end, false)
    }

    fn apply_span(&mut self, start: usize, end: usize, value: bool) -> bool {
        let cells = self.cells();
        if self.bytes.is_empty() || start >= cells {
            return false;
        }
        let end = end.min(cells - 1);
        if end < start {
            return false;
        }
        if !value {
            self.known_full = false;
        }
        let mut changed = false;
        let mut i = start;
        while i <= end {
            let byte_i = i / 8;
            let bit = i % 8;
            let Some(byte) = self.bytes.get_mut(byte_i) else {
                break;
            };
            let n = (8 - bit).min(end - i + 1);
            let mask = if n == 8 {
                0xFFu8
            } else {
                ((1u8 << n) - 1) << bit
            };
            if value {
                if (*byte & mask) != mask {
                    *byte |= mask;
                    changed = true;
                }
            } else if (*byte & mask) != 0 {
                *byte &= !mask;
                changed = true;
            }
            i += n;
        }
        changed
    }
}

/// On-demand 32×32 darken reference counts. Absent chunk ⇒ zero.
#[derive(Clone, Debug, Default)]
struct DarkenPlane {
    width: i32,
    height: i32,
    chunks_x: u32,
    chunks_y: u32,
    /// Sorted by chunk id.
    chunks: Vec<DarkenChunk>,
}

#[derive(Clone, Debug)]
struct DarkenChunk {
    id: u32,
    /// Row-major counts for this chunk's live cells (cw × ch).
    counts: Vec<u16>,
}

impl DarkenPlane {
    fn new(width: i32, height: i32) -> Self {
        let w = width.max(0) as u32;
        let h = height.max(0) as u32;
        let chunk = DARKEN_CHUNK as u32;
        Self {
            width,
            height,
            chunks_x: w.div_ceil(chunk).max(1),
            chunks_y: h.div_ceil(chunk).max(1),
            chunks: Vec::new(),
        }
    }

    fn is_darkened(&self, x: i32, y: i32) -> bool {
        self.count_at(x, y) > 0
    }

    fn count_at(&self, x: i32, y: i32) -> u16 {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        let (cid, local) = self.chunk_coords(x as u32, y as u32);
        match self.chunks.binary_search_by_key(&cid, |c| c.id) {
            Ok(i) => self.chunks[i].counts.get(local).copied().unwrap_or(0),
            Err(_) => 0,
        }
    }

    fn add_at(&mut self, x: i32, y: i32, delta: i32) {
        if delta == 0 || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let (cid, local) = self.chunk_coords(x as u32, y as u32);
        let idx = match self.chunks.binary_search_by_key(&cid, |c| c.id) {
            Ok(i) => i,
            Err(i) => {
                if delta < 0 {
                    return;
                }
                let (cw, ch) = self.chunk_dims(cid);
                self.chunks.insert(
                    i,
                    DarkenChunk {
                        id: cid,
                        counts: vec![0u16; cw * ch],
                    },
                );
                i
            }
        };
        let count = &mut self.chunks[idx].counts[local];
        if delta > 0 {
            *count = count.saturating_add(delta as u16);
        } else {
            *count = count.saturating_sub((-delta) as u16);
        }
        if self.chunks[idx].counts.iter().all(|&c| c == 0) {
            self.chunks.remove(idx);
        }
    }

    fn chunk_coords(&self, x: u32, y: u32) -> (u32, usize) {
        let chunk = DARKEN_CHUNK as u32;
        let cx = x / chunk;
        let cy = y / chunk;
        let cid = cy * self.chunks_x + cx;
        let lx = (x % chunk) as usize;
        let ly = (y % chunk) as usize;
        let (cw, _) = self.chunk_dims(cid);
        (cid, ly * cw + lx)
    }

    fn chunk_dims(&self, cid: u32) -> (usize, usize) {
        let chunk = DARKEN_CHUNK as u32;
        let cx = cid % self.chunks_x;
        let cy = cid / self.chunks_x;
        let x0 = cx * chunk;
        let y0 = cy * chunk;
        let w = self.width.max(0) as u32;
        let h = self.height.max(0) as u32;
        let cw = chunk.min(w.saturating_sub(x0)) as usize;
        let ch = chunk.min(h.saturating_sub(y0)) as usize;
        (cw.max(1), ch.max(1))
    }
}

/// Session-local explored map. Does not touch sim state.
#[derive(Clone)]
pub struct VisionState {
    width: i32,
    height: i32,
    explored: ExploredPlane,
    /// Sparse contacts since the last map sweep. Permanent discovery and
    /// shared exploration must never inherit these short-lived bits.
    exposed: std::collections::BTreeSet<usize>,
    darken: DarkenPlane,
    revision: u32,
    painted: Vec<SightSource>,
    snapshot: OnceLock<VisionBits>,
}

mod satellite;
pub(super) use satellite::SatelliteSight;
mod screen;
pub(super) use screen::ScreenSight;

/// Per-combatant fog layers (MapShroudTrait.shroudByPlayer).
/// Sorted by side; refresh mutates one layer in place — no per-frame clone.
#[derive(Clone)]
pub struct VisionBank {
    width: i32,
    height: i32,
    /// `(side, state)` sorted by side ascending.
    layers: Vec<(u8, VisionState)>,
    /// Reused byte buffer for shared-vision OR / copy.
    merge_scratch: Vec<u8>,
    /// Reused side-id list for gap / detection sweeps.
    sides_scratch: Vec<u8>,
}

impl VisionBank {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            layers: Vec::new(),
            merge_scratch: Vec::new(),
            sides_scratch: Vec::new(),
        }
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// Ensure a fog layer exists for `side` (combatant init).
    pub fn ensure(&mut self, side: u8) -> &mut VisionState {
        match self.layers.binary_search_by_key(&side, |e| e.0) {
            Ok(i) => &mut self.layers[i].1,
            Err(i) => {
                self.layers
                    .insert(i, (side, VisionState::new(self.width, self.height)));
                &mut self.layers[i].1
            }
        }
    }

    pub fn get(&self, side: u8) -> Option<&VisionState> {
        self.layers
            .binary_search_by_key(&side, |e| e.0)
            .ok()
            .map(|i| &self.layers[i].1)
    }

    pub fn get_mut(&mut self, side: u8) -> Option<&mut VisionState> {
        match self.layers.binary_search_by_key(&side, |e| e.0) {
            Ok(i) => Some(&mut self.layers[i].1),
            Err(_) => None,
        }
    }

    pub fn sides(&self) -> impl Iterator<Item = u8> + '_ {
        self.layers.iter().map(|e| e.0)
    }

    /// Collect side ids into `out` (cleared first); reuses caller buffer.
    pub fn sides_into(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend(self.layers.iter().map(|e| e.0));
    }

    /// Side id at layer index (stable while layers are not resized).
    pub fn side_at(&self, index: usize) -> Option<u8> {
        self.layers.get(index).map(|e| e.0)
    }

    /// Take the reusable sides scratch (caller returns it via [`Self::put_sides_scratch`]).
    pub fn take_sides_scratch(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.sides_scratch)
    }

    pub fn put_sides_scratch(&mut self, buf: Vec<u8>) {
        self.sides_scratch = buf;
    }

    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Drop defeated non-observer fog ownership.
    pub fn remove(&mut self, side: u8) -> bool {
        if let Ok(i) = self.layers.binary_search_by_key(&side, |e| e.0) {
            self.layers.remove(i);
            true
        } else {
            false
        }
    }

    /// Refresh one side from live sight sources (in place).
    pub fn refresh_side(&mut self, side: u8, sources: &[SightSource]) {
        if let Some(v) = self.get_mut(side) {
            v.refresh_from(sources);
        }
    }

    /// Shared-vision merge for `viewer` with peers that currently share sight.
    /// Unions peer explored into viewer, then copies the union back to peers
    /// (MapShroudTrait.syncSharedVisionShrouds). Only call on alliance change.
    pub fn sync_shared(&mut self, viewer: u8, peers: &[u8]) -> bool {
        self.ensure(viewer);
        for &p in peers {
            if p != viewer {
                self.ensure(p);
            }
        }
        let viewer_i = match self.layers.binary_search_by_key(&viewer, |e| e.0) {
            Ok(i) => i,
            Err(_) => return false,
        };
        // Scratch holds the union bit plane — no full VisionState clone.
        self.merge_scratch.clear();
        self.merge_scratch
            .extend_from_slice(&self.layers[viewer_i].1.explored.bytes);
        for &p in peers {
            if p == viewer {
                continue;
            }
            let Ok(pi) = self.layers.binary_search_by_key(&p, |e| e.0) else {
                continue;
            };
            let src = &self.layers[pi].1.explored.bytes;
            if src.len() != self.merge_scratch.len() {
                continue;
            }
            for (d, &s) in self.merge_scratch.iter_mut().zip(src.iter()) {
                *d |= s;
            }
        }
        let mut changed = false;
        // Disjoint-field writes: layers vs merge_scratch.
        if self.layers[viewer_i].1.explored.bytes != self.merge_scratch {
            self.layers[viewer_i]
                .1
                .explored
                .bytes
                .copy_from_slice(&self.merge_scratch);
            self.layers[viewer_i].1.bump();
            changed = true;
        }
        // Copy the same union bit plane to every peer.
        for &p in peers {
            if p == viewer {
                continue;
            }
            let Ok(pi) = self.layers.binary_search_by_key(&p, |e| e.0) else {
                continue;
            };
            if self.layers[pi].1.explored.bytes.len() != self.merge_scratch.len() {
                continue;
            }
            if self.layers[pi].1.explored.bytes != self.merge_scratch {
                self.layers[pi]
                    .1
                    .explored
                    .bytes
                    .copy_from_slice(&self.merge_scratch);
                self.layers[pi].1.bump();
                changed = true;
            }
        }
        changed
    }

    /// Local-player DTO convenience (side 0 when present).
    pub fn player_dto(&self) -> Option<VisionDto> {
        self.get(0).map(|v| v.dto())
    }

    /// AllyReveal / birth / occupation: paint one building onto `viewer`'s layer.
    pub fn reveal_building_for(
        &mut self,
        viewer: u8,
        x: i32,
        y: i32,
        footprint_w: i32,
        footprint_h: i32,
        radius: i32,
    ) -> bool {
        let layer = self.ensure(viewer);
        let before = layer.revision();
        layer.reveal_building(x, y, footprint_w, footprint_h, radius);
        layer.revision() != before
    }
}

impl VisionState {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            explored: ExploredPlane::new(width, height),
            exposed: Default::default(),
            darken: DarkenPlane::new(width, height),
            painted: Vec::new(),
            snapshot: OnceLock::new(),
            revision: 0,
        }
    }

    pub(super) fn explored_bytes(&self) -> &[u8] {
        if self.exposed.is_empty() {
            &self.explored.bytes
        } else {
            self.published().packed()
        }
    }

    fn published(&self) -> &VisionBits {
        self.snapshot.get_or_init(|| {
            let mut bytes: Box<[u8]> = self.explored.bytes.as_slice().into();
            for &cell in &self.exposed {
                bytes[cell / 8] |= 1 << (cell % 8);
            }
            VisionBits(Arc::new(PlaneSnapshot {
                bytes,
                encoded: OnceLock::new(),
            }))
        })
    }

    fn expose(&mut self, cell: usize) -> bool {
        !self.explored.get(cell) && self.exposed.insert(cell)
    }

    fn expire_fire(&mut self) {
        if !self.exposed.is_empty() {
            let changed = self.exposed.iter().any(|&i| !self.explored.get(i));
            self.exposed.clear();
            if changed {
                self.invalidate_snapshot();
            }
        }
    }

    fn invalidate_snapshot(&mut self) {
        self.snapshot.take();
        self.revision = self.revision.saturating_add(1);
    }

    pub fn revision(&self) -> u32 {
        self.revision
    }

    pub fn is_explored(&self, x: i32, y: i32) -> bool {
        match self.index(x, y) {
            Some(i) => self.explored.get(i) || self.exposed.contains(&i),
            None => false,
        }
    }

    /// Friendly gap darken flag (visual). Explored bit is unchanged.
    pub fn is_darkened(&self, x: i32, y: i32) -> bool {
        self.darken.is_darkened(x, y)
    }

    /// Publish one immutable plane per changed revision, only on demand.
    pub fn dto(&self) -> VisionDto {
        VisionDto {
            width: self.width,
            height: self.height,
            revision: self.revision,
            bits: self.published().clone(),
        }
    }

    /// Merge a campaign / script sight effect. Bumps revision only on change.
    pub fn apply_effect(&mut self, effect: SightEffect) {
        let changed = match effect {
            SightEffect::Waypoint { x, y, radius } => {
                radius > 0 && self.paint_observer(SightSource::observer(x, y, radius), None)
            }
            SightEffect::RevealAll => self.set_all(true),
            SightEffect::Reset => self.set_all(false),
            SightEffect::Reveal { x, y, radius } => self.paint_disk(x, y, radius, true),
            SightEffect::Hide { x, y, radius } => self.paint_disk(x, y, radius, false),
        };
        if changed {
            self.bump();
        }
    }

    /// Hostile gap unreveal disk. Returns whether any explored cell cleared.
    pub fn hide_disk(&mut self, cx: i32, cy: i32, radius: i32) -> bool {
        let changed = self.paint_disk(cx, cy, radius, false);
        if changed {
            self.bump();
        }
        changed
    }

    /// Friendly gap darken reference counts. `enabled` adds; otherwise removes.
    pub fn set_darken_disk(&mut self, cx: i32, cy: i32, radius: i32, enabled: bool) {
        let radius = radius.max(0);
        let min_x = cx.saturating_sub(radius).max(0);
        let max_x = cx.saturating_add(radius).min(self.width.saturating_sub(1));
        let min_y = cy.saturating_sub(radius).max(0);
        let max_y = cy.saturating_add(radius).min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return;
        }
        let r = u64::from(u32::try_from(radius).unwrap_or(0));
        let limit = r.saturating_mul(r).saturating_add(1);
        let delta = if enabled { 1 } else { -1 };
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = u64::from(x.abs_diff(cx));
                let dy = u64::from(y.abs_diff(cy));
                let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
                if dist_sq > limit {
                    continue;
                }
                self.darken.add_at(x, y, delta);
            }
        }
    }

    /// Shared-vision merge: union another ally's explored bits into this map.
    /// Bumps revision only when new cells light up (MapShroudTrait.merge).
    pub fn merge_explored_from(&mut self, other: &VisionState) -> bool {
        let changed = self.explored.or_from(&other.explored);
        if changed {
            self.bump();
        }
        changed
    }

    /// Copy explored bits from `other` (alliance sync after merge).
    pub fn copy_explored_from(&mut self, other: &VisionState) -> bool {
        let changed = self.explored.copy_from(&other.explored);
        if changed {
            self.bump();
        }
        changed
    }

    /// Refresh live sight from side-0 and vision-sharing allies (footprint + radius).
    pub fn refresh_from(&mut self, sources: &[SightSource]) {
        // The explored plane is cumulative. A source with the same geometry
        // in the same slot cannot add anything until a hide/reset/copy.
        // Slot changes are harmless misses, including death and reinsertion.
        let mut changed = false;
        let mut different = self.painted.len() != sources.len();
        for (i, source) in sources.iter().enumerate() {
            if self.painted.get(i) != Some(source) {
                different = true;
                changed |= self.paint_source(source);
            }
        }
        if changed {
            self.bump();
        }
        if different {
            self.painted.clear();
            self.painted.extend_from_slice(sources);
        }
    }

    /// AllyReveal / spawn / capture: uncover one building footprint + sight disk.
    /// Bumps revision only when new cells light up.
    pub fn reveal_building(
        &mut self,
        x: i32,
        y: i32,
        footprint_w: i32,
        footprint_h: i32,
        radius: i32,
    ) {
        let source = SightSource {
            x,
            y,
            radius: radius.max(0),
            footprint_w: footprint_w.max(1),
            footprint_h: footprint_h.max(1),
        };
        if self.paint_source(&source) {
            self.bump();
        }
    }

    fn paint_source(&mut self, source: &SightSource) -> bool {
        if source.footprint_w == 1 && source.footprint_h == 1 {
            return self.paint_observer(*source, None);
        }
        self.paint_footprint(*source, true)
    }

    /// A live observer projects a single sight pattern from its location.
    /// Explicit area effects and foundation reveals keep their own geometry.
    fn paint_observer(
        &mut self,
        source: SightSource,
        mut overlap: Option<&mut ExploredPlane>,
    ) -> bool {
        if self.explored.known_full && overlap.is_none() {
            return false;
        }
        let radius = source.radius.max(0);
        let mut changed = false;
        let first = source.y.saturating_sub(radius).max(0);
        let last = source.y.saturating_add(radius).min(self.height - 1);
        for y in first..=last {
            let extent = screen::row_extent(radius, (y - source.y).abs());
            let left = source.x.saturating_sub(extent).max(0);
            let right = source.x.saturating_add(extent).min(self.width - 1);
            if left > right {
                continue;
            }
            let base = y as usize * self.width as usize;
            let start = base + left as usize;
            let end = base + right as usize;
            changed |= if let Some(shared) = overlap.as_deref_mut() {
                self.reveal_counted(start, end, shared)
            } else {
                self.explored.or_span(start, end)
            };
        }
        changed
    }

    fn bump(&mut self) {
        // External changes may have cleared a previously covered cell.
        self.painted.clear();
        self.invalidate_snapshot();
    }

    fn set_all(&mut self, value: bool) -> bool {
        let had_fire = !self.exposed.is_empty();
        self.exposed.clear();
        self.explored.fill_all(value) || had_fire
    }

    fn paint_disk(&mut self, cx: i32, cy: i32, radius: i32, value: bool) -> bool {
        self.paint_footprint(
            SightSource {
                x: cx,
                y: cy,
                radius,
                footprint_w: 1,
                footprint_h: 1,
            },
            value,
        )
    }

    /// The union of equal disks on a rectangular footprint is one span per row.
    /// Use the closest footprint row and expand its endpoints, clipped to the map.
    fn paint_footprint(&mut self, source: SightSource, value: bool) -> bool {
        if value && self.explored.known_full {
            return false;
        }
        let SightSource {
            x: cx,
            y: cy,
            radius,
            footprint_w,
            footprint_h,
        } = source;
        let right = cx.saturating_add(footprint_w.max(1) - 1);
        let bottom = cy.saturating_add(footprint_h.max(1) - 1);
        let radius = radius.max(0);
        let min_x = cx.saturating_sub(radius).max(0);
        let max_x = right
            .saturating_add(radius)
            .min(self.width.saturating_sub(1));
        let min_y = cy.saturating_sub(radius).max(0);
        let max_y = bottom
            .saturating_add(radius)
            .min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return false;
        }
        // dx²+dy² <= r²+1 (r=1 keeps the 8-neighbourhood). u64 avoids overflow on huge r.
        let r = u64::from(u32::try_from(radius).unwrap_or(0));
        let limit = r.saturating_mul(r).saturating_add(1);
        if min_x == 0 && min_y == 0 && max_x == self.width - 1 && max_y == self.height - 1 {
            // The farthest map corner is at the larger uncovered gap on each axis.
            let dx = cx.max(max_x.saturating_sub(right)).max(0) as u64;
            let dy = cy.max(max_y.saturating_sub(bottom)).max(0) as u64;
            if dx * dx + dy * dy <= limit {
                return self.set_all(value);
            }
        }
        let width = self.width as usize;
        let mut changed = false;
        for y in min_y..=max_y {
            let dy = u64::from(y.abs_diff(y.clamp(cy, bottom)));
            let dy2 = dy.saturating_mul(dy);
            if dy2 > limit {
                continue;
            }
            let remain = limit - dy2;
            let dx_max = match i32::try_from(remain.isqrt()) {
                Ok(v) => v,
                Err(_) => i32::MAX,
            };
            let lo = cx.saturating_sub(dx_max).max(min_x);
            let hi = right.saturating_add(dx_max).min(max_x);
            if lo > hi {
                continue;
            }
            let row = (y as usize).saturating_mul(width);
            let start = row.saturating_add(lo as usize);
            let end = row.saturating_add(hi as usize);
            changed |= if value {
                self.explored.or_span(start, end)
            } else {
                if !self.exposed.is_empty() {
                    while let Some(&cell) = self.exposed.range(start..=end).next() {
                        self.exposed.remove(&cell);
                        changed = true;
                    }
                }
                self.explored.clear_span(start, end)
            };
        }
        changed
    }

    /// Reference per-cell disk paint (tests only). Same geometry as [`Self::paint_disk`].
    #[cfg(test)]
    fn paint_disk_cellwise(&mut self, cx: i32, cy: i32, radius: i32, value: bool) -> bool {
        let radius = radius.max(0);
        let mut changed = false;
        let min_x = cx.saturating_sub(radius).max(0);
        let max_x = cx.saturating_add(radius).min(self.width.saturating_sub(1));
        let min_y = cy.saturating_sub(radius).max(0);
        let max_y = cy.saturating_add(radius).min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return false;
        }
        let r = u64::from(u32::try_from(radius).unwrap_or(0));
        let limit = r.saturating_mul(r).saturating_add(1);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = u64::from(x.abs_diff(cx));
                let dy = u64::from(y.abs_diff(cy));
                let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
                if dist_sq > limit {
                    continue;
                }
                if let Some(i) = self.index(x, y) {
                    if self.explored.set(i, value) {
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let width = self.width as usize;
        let x = x as usize;
        let y = y as usize;
        y.checked_mul(width).and_then(|row| row.checked_add(x))
    }
}

/// Whether this living unit contributes live sight under FogOfWar=no sharing rules.
pub fn shares_live_sight(side: u8) -> bool {
    side == SIDE_PLAYER || side == SIDE_ALLY
}

/// Direct sight selects a ring after applying experience. This affects neither
/// the authored unit statistic nor script reveals, detectors or gap fields.
#[derive(Clone, Copy, Default)]
pub(super) struct ObserverRings {
    last_ring: Option<u16>,
    height_step: u32,
}

impl ObserverRings {
    pub(super) fn for_profile(id: &str, height_step: u32) -> Self {
        use rera21_profiles::classic::{RA2, YURI};

        // Both built-in observation tables end at ring 10 (309 cells).
        Self {
            height_step,
            last_ring: (id == RA2.id || id == YURI.id).then_some(10),
        }
    }

    pub(super) fn elevated(self, base: u16, z: i32) -> u16 {
        if self.height_step == 0 || z <= 0 || (z as u32) < self.height_step {
            return base;
        }
        let levels = z as u32 / self.height_step;
        let cells = u64::from(base) * (10 + u64::from(levels)) / 10;
        cells.min(u64::from(u16::MAX)) as u16
    }

    pub(super) fn radius(self, battle: &super::Battle, id: u32, sight: Option<u16>, z: i32) -> i32 {
        let cells =
            battle.effective_sight_cells(id, self.elevated(sight.unwrap_or(DEFAULT_SIGHT), z));
        self.ring(cells)
    }

    pub(super) fn ring(self, cells: u16) -> i32 {
        i32::from(self.last_ring.map_or(cells, |last| cells.min(last)))
    }
}

/// STANDARD base64 of an already-packed LSB-first explored plane.
fn encode_explored_bytes(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn cells_len(width: i32, height: i32) -> usize {
    let w = usize::try_from(width.max(0)).unwrap_or(0);
    let h = usize::try_from(height.max(0)).unwrap_or(0);
    w.saturating_mul(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{BattleResponse, BattleSession};
    use crate::mission::SightEffect;
    use serde_json::json;

    fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
        session.handle(&serde_json::to_vec(value).unwrap())
    }

    fn shroud_start(player: (i32, i32), enemy: (i32, i32), sight: u16) -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "shroud": true,
            "width": 12,
            "height": 10,
            "blocked": [],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": player.0, "y": player.1, "hp": 100, "sight": sight},
                {"id": 2, "side": 1, "kind": 0, "x": enemy.0, "y": enemy.1, "hp": 100}
            ]
        })
    }

    fn decode_bits(bits: &str, cells: usize) -> Vec<bool> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(bits.as_bytes())
            .expect("valid base64");
        assert_eq!(raw.len(), cells.div_ceil(8));
        let mut out = vec![false; cells];
        for (i, cell) in out.iter_mut().enumerate() {
            *cell = (raw[i / 8] >> (i % 8)) & 1 != 0;
        }
        out
    }

    fn all_explored(vision: &VisionState, value: bool) -> bool {
        vision.explored.all_eq(value)
    }

    #[test]
    fn airport_uses_the_profile_ring_after_reading_the_configured_sight() {
        for profile in ["ra2", "yuri"] {
            for (sight, lit) in [(0u16, 0), (6, 121), (10, 309), (11, 309), (13, 309)] {
                let mut session = BattleSession::new();
                let start = json!({
                    "op": "start", "profileId": profile, "shroud": true,
                    "width": 40, "height": 40, "blocked": [],
                    "rules": {
                        "BuildingTypes": [["0", "CAAIRP"]],
                        "CAAIRP": [["Strength", "800"], ["NeedsEngineer", "yes"],
                                   ["Sight", sight.to_string()]]
                    },
                    "types": {"1": "CAAIRP"},
                    "units": [
                        {"id": 1, "side": 0, "kind": 2, "x": 15, "y": 15, "hp": 800},
                        {"id": 2, "side": 1, "kind": 1, "x": 35, "y": 35, "hp": 240}
                    ]
                });
                let state = handle(&mut session, &start);
                assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
                assert_eq!(session.unit_meta[&1].sight, Some(sight));
                for layer in [
                    session.vision.as_ref().unwrap(),
                    &session.screen_sight.as_ref().unwrap().plane,
                ] {
                    let count: u32 = layer.explored_bytes().iter().map(|b| b.count_ones()).sum();
                    assert_eq!(count, lit, "{profile} sight {sight}");
                    assert_eq!(layer.is_explored(19, 20), sight > 6);
                    assert_eq!(layer.is_explored(25, 15), sight >= 10);
                    assert!(!layer.is_explored(26, 15));
                }
            }
        }
    }

    #[test]
    fn height_steps_are_applied_before_selecting_the_observation_ring() {
        let rings = ObserverRings::for_profile("yuri", 2000);
        assert_eq!(rings.elevated(5, 1999), 5);
        assert_eq!(rings.elevated(5, 2000), 5);
        assert_eq!(rings.elevated(5, 4000), 6);
        assert_eq!(rings.elevated(0, 4000), 0);
        assert_eq!(rings.ring(rings.elevated(10, 4000)), 10);
        assert_eq!(ObserverRings::default().elevated(9, 6000), 9);
    }

    #[test]
    fn script_reveals_and_other_profiles_can_exceed_the_classic_observation_table() {
        let battle = super::super::Battle::new(40, 40, vec![], vec![false; 1600]);
        let rings = ObserverRings::for_profile("custom", 0);
        assert_eq!(rings.radius(&battle, 1, Some(13), 0), 13);
        let mut vision = VisionState::new(40, 40);
        vision.apply_effect(SightEffect::Reveal {
            x: 15,
            y: 15,
            radius: 13,
        });
        assert!(vision.is_explored(28, 15));
        assert!(!vision.is_explored(29, 15));
    }

    #[test]
    fn temporary_weapon_disclosure_expires_without_erasing_later_exploration() {
        let mut plane = VisionState::new(10, 10);
        let first = plane.dto();
        assert!(plane.expose(44));
        assert!(plane.expose(45));
        assert!(!plane.expose(45));
        plane.invalidate_snapshot();
        let exposed = plane.dto();
        assert_ne!(first.bits, exposed.bits);
        assert!(plane.is_explored(4, 4) && plane.is_explored(5, 4));
        assert_eq!(plane.explored_bytes(), exposed.bits.packed());
        let mut ally = VisionState::new(10, 10);
        assert!(!ally.merge_explored_from(&plane));
        assert!(!ally.is_explored(4, 4));
        plane.refresh_from(&[SightSource::observer(4, 4, 0)]);
        plane.expire_fire();
        assert!(plane.is_explored(4, 4));
        assert!(!plane.is_explored(5, 4));
        assert_ne!(plane.dto().bits, exposed.bits);
        assert_eq!(exposed.bits.packed()[5] & 48, 48);
        assert!(plane.expose(72));
        plane.invalidate_snapshot();
        assert!(plane.hide_disk(2, 7, 1));
        assert!(!plane.is_explored(2, 7));
        assert!(plane.expose(72));
        plane.apply_effect(SightEffect::Reset);
        assert_eq!(plane.dto().bits, first.bits);
    }

    #[test]
    fn weapon_disclosure_tracks_visible_target_without_disclosing_a_hidden_controller() {
        for reveal in [false, true] {
            let mut body = shroud_start((2, 4), (8, 4), 2);
            body["rules"] = json!({
                "InfantryTypes":[["0","SOLDIER"],["1","CAPTOR"]],
                "SOLDIER":[["Strength","100"],["Sight","2"]],
                "CAPTOR":[["Strength","100"],["Primary","Link"],["Sight","9"]],
                "Link":[["Damage","1"],["Range","9"],["ROF","150"],["Warhead","Wave"],
                        ["RevealOnFire", if reveal {"yes"} else {"no"}]],
                "Wave":[["MindControl","yes"],["Verses","100%"]]
            });
            body["types"] = json!({"1":"SOLDIER","2":"CAPTOR","3":"SOLDIER"});
            body["units"].as_array_mut().unwrap().push(json!(
                {"id":3, "side":0,"kind":0,"x":1,"y":4,"hp":100,"sight":2}
            ));
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            assert!(session.visible_body(2).is_none());
            let battle = session.battle.as_mut().unwrap();
            battle.set_campaign(true);
            assert_eq!(battle.control_load(2).unwrap().capacity, 1);
            battle.script_attack(1, &[2], 1);
            for _ in 0..100 {
                battle.tick();
                if battle.is_controlled(1) {
                    break;
                }
            }
            assert!(battle.is_controlled(1));
            session.refresh_session_vision();
            assert_eq!(
                session.visible_control_markers().next(),
                Some((reveal.then_some(2), 1, 0))
            );
            assert_eq!(session.visible_control_links().count(), usize::from(reveal));
            assert_eq!(
                session
                    .screen_sight
                    .as_ref()
                    .unwrap()
                    .plane
                    .is_explored(8, 4),
                reveal
            );
            let battle = session.battle.as_mut().unwrap();
            while battle.tick_count() < 122 {
                battle.tick();
            }
            session.refresh_session_vision();
            assert!(session.visible_body(2).is_none());
            assert_eq!(session.visible_control_markers().next().unwrap().0, None);
            assert!(
                !session
                    .screen_sight
                    .as_ref()
                    .unwrap()
                    .plane
                    .is_explored(8, 4)
            );
        }
    }

    #[test]
    fn shroud_hides_enemy_and_rejects_attack_until_revealed() {
        let mut session = BattleSession::new();
        // Sight 1 around (1,1) cannot reach enemy at (10,8).
        let started = handle(&mut session, &shroud_start((1, 1), (10, 8), 1));
        let BattleResponse::State { units, vision, .. } = &started else {
            panic!("expected state, got {started:?}");
        };
        assert!(vision.is_some());
        assert!(units.iter().any(|u| u.id == 1));
        assert!(units.iter().all(|u| u.id != 2));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 2})
            ),
            BattleResponse::error("invalid_request")
        );

        // Walk into range: sight 2 from (8,7) covers (10,8) (dx²+dy²=5 <= 2²+1).
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": 8, "y": 7})
            ),
            BattleResponse::State { .. }
        ));
        // Movement is async in sim; place a fresh session with player already adjacent.
        let mut near = BattleSession::new();
        let visible = handle(&mut near, &shroud_start((8, 7), (10, 8), 2));
        let BattleResponse::State { units, .. } = &visible else {
            panic!("expected state, got {visible:?}");
        };
        assert!(units.iter().any(|u| u.id == 2));
        assert!(matches!(
            handle(&mut near, &json!({"op": "attack", "ids": [1], "target": 2})),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn paint_disk_radius_zero_is_centre_only() {
        let mut vision = VisionState::new(5, 5);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 0,
        });
        assert!(vision.is_explored(2, 2));
        for (x, y) in [
            (1, 2),
            (3, 2),
            (2, 1),
            (2, 3),
            (1, 1),
            (3, 3),
            (1, 3),
            (3, 1),
        ] {
            assert!(!vision.is_explored(x, y), "r=0 must not cover ({x},{y})");
        }
    }

    #[test]
    fn paint_disk_radius_one_keeps_eight_neighbours() {
        let mut vision = VisionState::new(5, 5);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 1,
        });
        for (x, y) in [
            (2, 2),
            (1, 2),
            (3, 2),
            (2, 1),
            (2, 3),
            (1, 1),
            (3, 1),
            (1, 3),
            (3, 3),
        ] {
            assert!(vision.is_explored(x, y), "r=1 must cover ({x},{y})");
        }
        assert!(!vision.is_explored(0, 2));
        assert!(!vision.is_explored(4, 2));
        assert!(!vision.is_explored(2, 0));
        assert!(!vision.is_explored(2, 4));
    }

    #[test]
    fn paint_disk_radius_four_is_round_not_square() {
        let mut vision = VisionState::new(11, 11);
        let cx = 5;
        let cy = 5;
        vision.apply_effect(SightEffect::Reveal {
            x: cx,
            y: cy,
            radius: 4,
        });
        // Orthogonal extent and soft corner stay in (r²+1=17).
        assert!(vision.is_explored(cx + 4, cy));
        assert!(vision.is_explored(cx + 4, cy + 1));
        assert!(vision.is_explored(cx + 3, cy + 2));
        // Bounding-box corner and (4,2) fall outside the Euclidean disk.
        assert!(!vision.is_explored(cx + 4, cy + 4));
        assert!(!vision.is_explored(cx + 4, cy + 2));
        assert!(!vision.is_explored(cx + 3, cy + 3));
    }

    #[test]
    fn paint_disk_clips_at_map_edge() {
        let mut vision = VisionState::new(4, 3);
        vision.apply_effect(SightEffect::Reveal {
            x: 0,
            y: 0,
            radius: 2,
        });
        assert!(vision.is_explored(0, 0));
        assert!(vision.is_explored(2, 0));
        assert!(vision.is_explored(0, 2));
        // (2,2): 4+4=8 > 2²+1=5 → outside disk even before clip.
        assert!(!vision.is_explored(2, 2));
        // Negative / beyond-map cells stay false via is_explored.
        assert!(!vision.is_explored(-1, 0));
        assert!(!vision.is_explored(0, -1));
        assert!(!vision.is_explored(4, 0));
        assert!(!vision.is_explored(0, 3));
    }

    #[test]
    fn paint_disk_off_map_negative_centre_still_covers_intersection() {
        let mut vision = VisionState::new(4, 4);
        vision.apply_effect(SightEffect::Reveal {
            x: -1,
            y: -1,
            radius: 1,
        });
        // Only (0,0) is on-map and inside r=1 (dx=dy=1 → 2 <= 2).
        assert!(vision.is_explored(0, 0));
        assert!(!vision.is_explored(1, 0));
        assert!(!vision.is_explored(0, 1));
        assert!(!vision.is_explored(1, 1));
    }

    #[test]
    fn paint_disk_multicell_building_uses_each_footprint_cell() {
        let mut vision = VisionState::new(12, 12);
        vision.refresh_from(&[SightSource {
            x: 3,
            y: 3,
            radius: 1,
            footprint_w: 2,
            footprint_h: 2,
        }]);
        // Footprint cells and their 8-neighbourhoods.
        assert!(vision.is_explored(3, 3));
        assert!(vision.is_explored(4, 4));
        assert!(vision.is_explored(5, 4));
        assert!(vision.is_explored(4, 5));
        // Outside the union of the four r=1 disks.
        assert!(!vision.is_explored(1, 3));
        assert!(!vision.is_explored(6, 3));
        assert!(!vision.is_explored(3, 6));
    }

    #[test]
    fn paint_disk_oversized_radius_does_not_panic_and_fills_map() {
        let mut vision = VisionState::new(3, 2);
        vision.apply_effect(SightEffect::Reveal {
            x: 1,
            y: 0,
            radius: i32::MAX,
        });
        assert!(all_explored(&vision, true));
        // Negative oversized radius clamps to 0 → centre only after reset.
        vision.apply_effect(SightEffect::Reset);
        assert!(all_explored(&vision, false));
        vision.apply_effect(SightEffect::Reveal {
            x: 1,
            y: 1,
            radius: i32::MIN,
        });
        assert!(vision.is_explored(1, 1));
        assert!(!vision.is_explored(0, 1));
        assert!(!vision.is_explored(2, 1));
    }

    #[test]
    fn reveal_all_and_reset_still_toggle_whole_map() {
        let mut vision = VisionState::new(4, 3);
        vision.apply_effect(SightEffect::RevealAll);
        assert!(all_explored(&vision, true));
        let rev = vision.revision();
        vision.apply_effect(SightEffect::Reset);
        assert!(all_explored(&vision, false));
        assert!(vision.revision() > rev);
    }

    #[test]
    fn explored_cells_persist_after_unit_leaves() {
        let mut vision = VisionState::new(8, 6);
        vision.refresh_from(&[SightSource {
            x: 2,
            y: 2,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 2));
        let rev = vision.revision();
        // "Leave": refresh from a far cell only — prior cells stay explored.
        vision.refresh_from(&[SightSource {
            x: 7,
            y: 5,
            radius: 0,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 2));
        assert!(vision.is_explored(7, 5));
        assert!(vision.revision() > rev);
    }

    #[test]
    fn story_reveal_and_hide_adjust_explored_and_revision() {
        let mut vision = VisionState::new(5, 5);
        assert_eq!(vision.revision(), 0);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 1,
        });
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 2));
        assert!(!vision.is_explored(0, 0));
        let after_reveal = vision.revision();
        assert!(after_reveal > 0);

        vision.apply_effect(SightEffect::Hide {
            x: 2,
            y: 2,
            radius: 1,
        });
        assert!(!vision.is_explored(2, 2));
        assert!(vision.revision() > after_reveal);

        vision.apply_effect(SightEffect::RevealAll);
        assert!(all_explored(&vision, true));
        vision.apply_effect(SightEffect::Reset);
        assert!(all_explored(&vision, false));
    }

    #[test]
    fn bits_are_row_major_lsb_first_standard_base64() {
        let mut vision = VisionState::new(3, 2);
        // Explore only (0,0) and (2,1) → indices 0 and 5.
        vision.apply_effect(SightEffect::Reveal {
            x: 0,
            y: 0,
            radius: 0,
        });
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 1,
            radius: 0,
        });
        let dto = vision.dto();
        let cells = decode_bits(&dto.bits, 6);
        assert!(cells[0]);
        assert!(!cells[1]);
        assert!(cells[5]);
        // 3×2 → 6 bits → 1 byte; rem=6 so high bits 6..7 must stay 0.
        let raw = base64::engine::general_purpose::STANDARD
            .decode(dto.bits.as_bytes())
            .unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0] & 0b1100_0000, 0);
    }

    #[test]
    fn building_footprint_extends_reveal() {
        let mut vision = VisionState::new(10, 10);
        vision.refresh_from(&[SightSource {
            x: 1,
            y: 1,
            radius: 0,
            footprint_w: 3,
            footprint_h: 2,
        }]);
        assert!(vision.is_explored(1, 1));
        assert!(vision.is_explored(3, 2));
        assert!(!vision.is_explored(4, 1));
    }

    #[test]
    fn ally_side_shares_live_sight_enemy_does_not() {
        assert!(shares_live_sight(0));
        assert!(shares_live_sight(2));
        assert!(!shares_live_sight(1));
    }

    #[test]
    fn default_off_omits_vision_field() {
        let mut session = BattleSession::new();
        let started = handle(
            &mut session,
            &json!({
                "op": "start",
                "profileId": "ra2",
                "width": 8,
                "height": 6,
                "blocked": [],
                "units": [
                    {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                    {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100}
                ]
            }),
        );
        let BattleResponse::State { vision, units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(vision.is_none());
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn revision_stable_when_refresh_adds_nothing() {
        let mut vision = VisionState::new(4, 4);
        vision.refresh_from(&[SightSource {
            x: 1,
            y: 1,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        let rev = vision.revision();
        let bits = vision.dto().bits;
        vision.refresh_from(&[SightSource {
            x: 1,
            y: 1,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        assert_eq!(vision.revision(), rev);
        assert_eq!(vision.dto().bits, bits);
        assert_eq!(vision.dto().revision, rev);
    }

    #[test]
    fn shared_vision_merge_unions_explored() {
        let mut a = VisionState::new(4, 4);
        let mut b = VisionState::new(4, 4);
        a.apply_effect(SightEffect::Reveal {
            x: 0,
            y: 0,
            radius: 0,
        });
        b.apply_effect(SightEffect::Reveal {
            x: 3,
            y: 3,
            radius: 0,
        });
        assert!(a.merge_explored_from(&b));
        assert!(a.is_explored(0, 0));
        assert!(a.is_explored(3, 3));
        let rev = a.revision();
        assert!(!a.merge_explored_from(&b));
        assert_eq!(a.revision(), rev);
    }

    #[test]
    fn hide_disk_clears_and_darken_is_independent() {
        let mut vision = VisionState::new(5, 5);
        vision.apply_effect(SightEffect::RevealAll);
        assert!(vision.hide_disk(2, 2, 0));
        assert!(!vision.is_explored(2, 2));
        vision.set_darken_disk(2, 2, 0, true);
        assert!(vision.is_darkened(2, 2));
        assert!(!vision.is_explored(2, 2));
    }

    #[test]
    fn vision_bank_per_side_no_cross_leak() {
        let mut bank = VisionBank::new(6, 6);
        bank.ensure(0).apply_effect(SightEffect::Reveal {
            x: 1,
            y: 1,
            radius: 0,
        });
        bank.ensure(1).apply_effect(SightEffect::Reveal {
            x: 4,
            y: 4,
            radius: 0,
        });
        assert!(bank.get(0).unwrap().is_explored(1, 1));
        assert!(!bank.get(0).unwrap().is_explored(4, 4));
        assert!(bank.get(1).unwrap().is_explored(4, 4));
        assert!(!bank.get(1).unwrap().is_explored(1, 1));
    }

    #[test]
    fn reveal_building_paints_footprint_and_sight() {
        let mut vision = VisionState::new(10, 10);
        vision.reveal_building(2, 2, 2, 2, 0);
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 3));
        assert!(!vision.is_explored(5, 5));
        let mut bank = VisionBank::new(10, 10);
        assert!(bank.reveal_building_for(0, 4, 4, 1, 1, 1));
        assert!(bank.get(0).unwrap().is_explored(4, 4));
        assert!(bank.get(0).unwrap().is_explored(5, 4));
    }

    #[test]
    fn vision_bank_sync_shared_unions_both_ways() {
        let mut bank = VisionBank::new(5, 5);
        bank.ensure(0).apply_effect(SightEffect::Reveal {
            x: 0,
            y: 0,
            radius: 0,
        });
        bank.ensure(2).apply_effect(SightEffect::Reveal {
            x: 4,
            y: 4,
            radius: 0,
        });
        assert!(bank.sync_shared(0, &[0, 2]));
        assert!(bank.get(0).unwrap().is_explored(0, 0));
        assert!(bank.get(0).unwrap().is_explored(4, 4));
        assert!(bank.get(2).unwrap().is_explored(0, 0));
        assert!(bank.get(2).unwrap().is_explored(4, 4));
        // Idempotent — no revision churn when already synced.
        let rev = bank.get(0).unwrap().revision();
        assert!(!bank.sync_shared(0, &[0, 2]));
        assert_eq!(bank.get(0).unwrap().revision(), rev);
    }

    #[test]
    fn darken_chunks_stay_sparse_until_used() {
        let mut vision = VisionState::new(128, 128);
        assert!(vision.darken.chunks.is_empty());
        // Explored plane is bit-packed; darken allocates no counts yet.
        assert_eq!(vision.explored.bytes.len(), (128usize * 128).div_ceil(8));
        vision.set_darken_disk(40, 40, 1, true);
        assert_eq!(vision.darken.chunks.len(), 1);
        assert!(vision.is_darkened(40, 40));
        vision.set_darken_disk(40, 40, 1, false);
        assert!(vision.darken.chunks.is_empty());
    }

    #[test]
    fn bump_does_not_allocate_base64() {
        let mut vision = VisionState::new(8, 8);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 1,
        });
        // Paint bumped revision; dto is the first encode site.
        assert!(vision.revision() > 0);
        let bits = vision.dto().bits;
        assert!(!bits.is_empty());
        assert_eq!(vision.dto().bits, bits);
    }

    #[test]
    fn span_paint_matches_cellwise_across_radii_and_edges() {
        let cases = [
            (5, 5, 2, 2, 0, true),
            (5, 5, 2, 2, 1, true),
            (11, 11, 5, 5, 4, true),
            (4, 3, 0, 0, 2, true),
            (4, 4, -1, -1, 1, true),
            (6, 6, 1, 1, 3, true),
            (8, 5, 7, 4, 2, true),
            (3, 2, 1, 0, i32::MAX, true),
            (7, 7, 3, 3, 2, false),
            (9, 4, 0, 2, 5, false),
        ];
        for (w, h, cx, cy, radius, value) in cases {
            let mut fast = VisionState::new(w, h);
            let mut slow = VisionState::new(w, h);
            if !value {
                // Seed explored so clear has something to flip.
                fast.set_all(true);
                slow.set_all(true);
            }
            let a = fast.paint_disk(cx, cy, radius, value);
            let b = slow.paint_disk_cellwise(cx, cy, radius, value);
            assert_eq!(a, b, "changed flag w={w} h={h} c=({cx},{cy}) r={radius}");
            assert_eq!(
                fast.explored.bytes, slow.explored.bytes,
                "bits w={w} h={h} c=({cx},{cy}) r={radius} value={value}"
            );
        }
    }

    #[test]
    fn published_sight_is_shared_until_a_change_and_text_is_lazy() {
        let mut state = VisionState::new(128, 91);
        let sources = [SightSource {
            x: 44,
            y: 18,
            radius: 5,
            footprint_w: 2,
            footprint_h: 3,
        }];
        state.refresh_from(&sources);
        let first = state.dto();
        state.refresh_from(&sources);
        assert!(Arc::ptr_eq(&first.bits.0, &state.dto().bits.0));
        assert!(first.bits.0.encoded.get().is_none());
        let held = first.bits.packed().to_vec();
        assert!(state.hide_disk(44, 18, 2));
        assert_ne!(state.dto().bits.packed(), held);
        state.refresh_from(&sources);
        assert_eq!(state.dto().bits.packed(), held);
        assert!(!Arc::ptr_eq(&first.bits.0, &state.dto().bits.0));
        assert_eq!(first.bits.packed(), held);
        assert_eq!(
            serde_json::to_value(&first).unwrap()["bits"],
            encode_explored_bytes(&held)
        );
    }

    #[test]
    fn changed_source_shape_reordered_and_recovered_after_replacement() {
        let mut state = VisionState::new(40, 40);
        let a = SightSource {
            x: 6,
            y: 4,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        };
        let b = SightSource { x: 22, ..a };
        state.refresh_from(&[a, b]);
        let wider = SightSource {
            footprint_w: 6,
            ..a
        };
        state.refresh_from(&[b, wider]);
        assert!(state.is_explored(12, 4));
        assert!(state.copy_explored_from(&VisionState::new(40, 40)));
        state.refresh_from(&[b, wider]);
        assert!(state.is_explored(12, 4));
        assert!(state.is_explored(23, 4));
    }

    #[test]
    fn stationary_refresh_skips_revision_after_full_disk() {
        let source = SightSource {
            x: 4,
            y: 4,
            radius: 3,
            footprint_w: 1,
            footprint_h: 1,
        };
        let mut vision = VisionState::new(12, 12);
        vision.refresh_from(&[source]);
        let rev = vision.revision();
        let bits = vision.explored.bytes.clone();
        // Unmoved source: span OR sees all bits set → no revision churn.
        for _ in 0..8 {
            vision.refresh_from(&[source]);
        }
        assert_eq!(vision.revision(), rev);
        assert_eq!(vision.explored.bytes, bits);
    }

    #[test]
    fn reshroud_then_stationary_source_re_reveals() {
        let source = SightSource {
            x: 5,
            y: 5,
            radius: 2,
            footprint_w: 1,
            footprint_h: 1,
        };
        let mut vision = VisionState::new(12, 12);
        vision.refresh_from(&[source]);
        assert!(vision.is_explored(5, 5));
        assert!(vision.is_explored(7, 5));
        // Gap-style clear must not freeze fog as permanently lit.
        assert!(vision.hide_disk(5, 5, 2));
        assert!(!vision.is_explored(5, 5));
        assert!(!vision.is_explored(7, 5));
        let rev = vision.revision();
        vision.refresh_from(&[source]);
        assert!(vision.is_explored(5, 5));
        assert!(vision.is_explored(7, 5));
        assert!(vision.revision() > rev);
    }

    #[test]
    fn whole_map_footprints_survive_hide_copy_and_reset() {
        let mut vision = VisionState::new(37, 29);
        let giant = SightSource {
            x: -1,
            y: -1,
            radius: 0,
            footprint_w: i32::MAX,
            footprint_h: i32::MAX,
        };
        vision.refresh_from(&[giant]);
        assert!(vision.explored.known_full);
        assert!(vision.explored.all_eq(true));
        let revision = vision.revision();
        let moving = SightSource {
            x: 20,
            y: 15,
            radius: i32::from(u16::MAX),
            footprint_w: 1,
            footprint_h: 1,
        };
        vision.refresh_from(&[moving]);
        assert_eq!(vision.revision(), revision);
        assert!(vision.hide_disk(8, 9, 1));
        assert!(!vision.is_explored(8, 9));
        vision.refresh_from(&[moving]);
        assert!(vision.explored.all_eq(true));
        assert!(vision.copy_explored_from(&VisionState::new(37, 29)));
        assert!(!vision.is_explored(8, 9));
        vision.refresh_from(&[moving]);
        assert!(vision.explored.all_eq(true));
        vision.apply_effect(SightEffect::Reset);
        vision.refresh_from(&[moving]);
        assert!(vision.explored.all_eq(true));
    }

    #[test]
    fn large_and_clipped_footprints_match_the_union_of_their_cells() {
        for (x, y, radius) in [
            (-4, -3, 1),
            (7, 9, 0),
            (-3, 3, 12),
            (24, 21, 20),
            (6, 4, 75),
        ] {
            let mut fast = VisionState::new(23, 19);
            let mut slow = VisionState::new(23, 19);
            fast.reveal_building(x, y, 7, 4, radius);
            for oy in 0..4 {
                for ox in 0..7 {
                    slow.paint_disk_cellwise(x + ox, y + oy, radius, true);
                }
            }
            assert_eq!(fast.explored.bytes, slow.explored.bytes);
        }
    }

    #[test]
    fn footprint_span_paint_matches_cellwise() {
        let mut fast = VisionState::new(14, 14);
        let mut slow = VisionState::new(14, 14);
        let source = SightSource {
            x: 3,
            y: 4,
            radius: 2,
            footprint_w: 3,
            footprint_h: 2,
        };
        assert_eq!(fast.paint_source(&source), {
            let mut changed = false;
            let radius = source.radius.max(0);
            let fw = source.footprint_w.max(1);
            let fh = source.footprint_h.max(1);
            for oy in 0..fh {
                for ox in 0..fw {
                    let cx = source.x.saturating_add(ox);
                    let cy = source.y.saturating_add(oy);
                    if slow.paint_disk_cellwise(cx, cy, radius, true) {
                        changed = true;
                    }
                }
            }
            changed
        });
        assert_eq!(fast.explored.bytes, slow.explored.bytes);
    }

    #[test]
    fn shared_merge_and_hide_still_match_cellwise_seed() {
        let mut fast = VisionState::new(8, 8);
        let mut slow = VisionState::new(8, 8);
        for (cx, cy, r) in [(1, 1, 2), (6, 2, 1), (4, 5, 3)] {
            fast.paint_disk(cx, cy, r, true);
            slow.paint_disk_cellwise(cx, cy, r, true);
        }
        assert_eq!(fast.explored.bytes, slow.explored.bytes);
        fast.paint_disk(4, 5, 2, false);
        slow.paint_disk_cellwise(4, 5, 2, false);
        assert_eq!(fast.explored.bytes, slow.explored.bytes);
        let mut peer = VisionState::new(8, 8);
        peer.paint_disk_cellwise(0, 7, 1, true);
        assert_eq!(
            fast.merge_explored_from(&peer),
            slow.merge_explored_from(&peer)
        );
        assert_eq!(fast.explored.bytes, slow.explored.bytes);
    }
}
