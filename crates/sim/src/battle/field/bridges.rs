//! Bridge pieces, overlay frames, cell damage, collapse, and cab-hut repair.
//!
//! Baseline: `Bridges` / `BridgeTrait` / `CabHutTrait` / `BridgeOverlayTypes`.
//! Terrain decks sync through [`Battle::set_terrain_bridge`] /
//! [`Battle::destroy_terrain_bridge`].

use alloc::{collections::BTreeMap, vec::Vec};

use super::super::{Battle, FLAG_ON_BRIDGE, KIND_BASE, MOBILITY_LAND};
use crate::map::terrain::{BridgeDeck, LandKind};


/// Overlay id ranges (classic RA2/YR Theater).
pub mod overlay_ids {
    pub const LOW_WOOD_MIN: u16 = 74;
    pub const LOW_WOOD_MAX: u16 = 99;
    pub const LOW_CONCRETE_MIN: u16 = 205;
    pub const LOW_CONCRETE_MAX: u16 = 230;
    pub const HIGH_CONCRETE_MIN: u16 = 24;
    pub const HIGH_CONCRETE_MAX: u16 = 25;
    pub const HIGH_WOOD_MIN: u16 = 237;
    pub const HIGH_WOOD_MAX: u16 = 238;
    pub const PLACEHOLDER: [u16; 4] = [100, 101, 231, 232];
}

/// Bridge material.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum BridgeKind {
    Concrete = 1,
    Wood = 2,
}

/// Head role along a linked span.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum BridgeHead {
    #[default]
    None = 0,
    Start = 1,
    End = 2,
}

/// One live bridge overlay piece (linked list via indices).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BridgePiece {
    pub x: i16,
    pub y: i16,
    pub overlay_id: u16,
    /// OverlayDataPack frame / damage pose (0..=25).
    pub value: u8,
    pub hp: u16,
    pub max_hp: u16,
    pub kind: BridgeKind,
    pub high: bool,
    /// Axis: true = X span, false = Y span.
    pub x_axis: bool,
    pub head: BridgeHead,
    /// Linked neighbours (`u16::MAX` = none).
    pub prev: u16,
    pub next: u16,
}

impl BridgePiece {
    #[inline]
    pub fn alive(&self) -> bool {
        self.hp > 0
    }

    #[inline]
    pub fn damaged(&self) -> bool {
        self.max_hp > 0 && self.hp.saturating_mul(2) <= self.max_hp
    }
}

/// Span bounds for repair / demolish (cab hut).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BridgeSpec {
    pub start_x: i16,
    pub start_y: i16,
    pub end_x: i16,
    pub end_y: i16,
    pub kind: BridgeKind,
    pub high: bool,
    pub x_axis: bool,
}

/// Bridge subsystem owned by [`super::Field`].
#[derive(Default)]
pub(super) struct Bridges {
    pieces: Vec<BridgePiece>,
    /// Keep the slot across damage and repair so links stay representable.
    slots: BTreeMap<(i16, i16), u16>,
    /// Scratch tile list for repair / damage walks.
    scratch: Vec<(i16, i16)>,
    /// Pending image refresh indices (sorted unique).
    dirty: Vec<u16>,
}

impl Bridges {
    pub(super) fn clear(&mut self) {
        self.pieces.clear();
        self.slots.clear();
        self.scratch.clear();
        self.dirty.clear();
    }

    pub(super) fn pieces(&self) -> &[BridgePiece] {
        &self.pieces
    }

    pub(super) fn piece_at(&self, x: i32, y: i32) -> Option<usize> {
        let key = (i16::try_from(x).ok()?, i16::try_from(y).ok()?);
        let i = usize::from(*self.slots.get(&key)?);
        self.pieces[i].alive().then_some(i)
    }

    /// Insert / replace a piece at `(x,y)`. Relinks axis neighbours.
    pub(super) fn upsert(
        &mut self,
        x: i32,
        y: i32,
        overlay_id: u16,
        max_hp: u16,
        high: bool,
    ) -> Option<usize> {
        if max_hp == 0 {
            return None;
        }
        if x < i32::from(i16::MIN) || x > i32::from(i16::MAX) {
            return None;
        }
        if y < i32::from(i16::MIN) || y > i32::from(i16::MAX) {
            return None;
        }
        let kind = bridge_kind(overlay_id)?;
        let x_axis = is_x_bridge(overlay_id);
        let sx = x as i16;
        let sy = y as i16;
        if let Some(i) = self.piece_at(x, y) {
            self.pieces[i].overlay_id = overlay_id;
            self.pieces[i].kind = kind;
            self.pieces[i].high = high;
            self.pieces[i].x_axis = x_axis;
            self.pieces[i].max_hp = max_hp;
            self.pieces[i].hp = max_hp;
            self.mark_dirty(i as u16);
            return Some(i);
        }
        let idx = self.slots.get(&(sx, sy)).map_or(self.pieces.len(), |&i| usize::from(i));
        // The public neighbour links use u16::MAX as the missing-piece sentinel.
        if idx >= usize::from(u16::MAX) {
            return None;
        }
        let piece = BridgePiece {
            x: sx,
            y: sy,
            overlay_id,
            value: 0,
            hp: max_hp,
            max_hp,
            kind,
            high,
            x_axis,
            head: BridgeHead::None,
            prev: u16::MAX,
            next: u16::MAX,
        };
        if idx == self.pieces.len() {
            self.pieces.push(piece);
            self.slots.insert((sx, sy), idx as u16);
        } else {
            self.pieces[idx] = piece;
        }
        self.relink(idx);
        self.mark_dirty(idx as u16);
        Some(idx)
    }

    fn mark_dirty(&mut self, idx: u16) {
        match self.dirty.binary_search(&idx) {
            Ok(_) => {}
            Err(i) => self.dirty.insert(i, idx),
        }
    }

    fn relink(&mut self, idx: usize) {
        let piece = self.pieces[idx];
        let (dx, dy) = if piece.x_axis { (1, 0) } else { (0, 1) };
        let px = i32::from(piece.x) - dx;
        let py = i32::from(piece.y) - dy;
        let nx = i32::from(piece.x) + dx;
        let ny = i32::from(piece.y) + dy;
        let prev = self.piece_at(px, py).map(|i| i as u16).unwrap_or(u16::MAX);
        let next = self.piece_at(nx, ny).map(|i| i as u16).unwrap_or(u16::MAX);
        self.pieces[idx].prev = prev;
        self.pieces[idx].next = next;
        if prev != u16::MAX {
            self.pieces[prev as usize].next = idx as u16;
            self.mark_dirty(prev);
        }
        if next != u16::MAX {
            self.pieces[next as usize].prev = idx as u16;
            self.mark_dirty(next);
        }
        self.pieces[idx].head = compute_head(&self.pieces[idx], prev != u16::MAX, next != u16::MAX);
        self.refresh_overlay(idx);
        if prev != u16::MAX {
            self.refresh_overlay(prev as usize);
        }
        if next != u16::MAX {
            self.refresh_overlay(next as usize);
        }
    }

    /// Half-HP damage then collapse (baseline `applyDamageToCell`).
    /// Returns `true` when the piece was destroyed.
    pub(super) fn apply_cell_damage(&mut self, x: i32, y: i32) -> bool {
        let Some(i) = self.piece_at(x, y) else {
            return false;
        };
        let piece = self.pieces[i];
        if is_low_bridge_head(piece.overlay_id) {
            // Heads do not collapse from cell damage.
            let half = piece.max_hp / 2;
            if piece.hp > half {
                self.pieces[i].hp = half;
                self.mark_dirty(i as u16);
                self.refresh_overlay(i);
                return false;
            }
            return false;
        }
        let half = piece.max_hp / 2;
        if piece.hp > half {
            self.pieces[i].hp = half;
            self.mark_dirty(i as u16);
            self.refresh_overlay(i);
            if self.pieces[i].prev != u16::MAX {
                self.refresh_overlay(self.pieces[i].prev as usize);
            }
            if self.pieces[i].next != u16::MAX {
                self.refresh_overlay(self.pieces[i].next as usize);
            }
            return false;
        }
        self.destroy_piece(i)
    }

    /// Destroy piece `i` and domino-collapse toward the open end.
    pub(super) fn destroy_piece(&mut self, i: usize) -> bool {
        if i >= self.pieces.len() || self.pieces[i].hp == 0 {
            return false;
        }
        let domino = self.domino_indices(i);
        self.pieces[i].hp = 0;
        self.unlink(i);
        for &j in &domino {
            if j < self.pieces.len() && self.pieces[j].hp > 0 {
                self.pieces[j].hp = 0;
                self.unlink(j);
            }
        }
        true
    }

    fn unlink(&mut self, i: usize) {
        let prev = self.pieces[i].prev;
        let next = self.pieces[i].next;
        if prev != u16::MAX && (prev as usize) < self.pieces.len() {
            self.pieces[prev as usize].next = u16::MAX;
            self.refresh_overlay(prev as usize);
        }
        if next != u16::MAX && (next as usize) < self.pieces.len() {
            self.pieces[next as usize].prev = u16::MAX;
            self.refresh_overlay(next as usize);
        }
        self.pieces[i].prev = u16::MAX;
        self.pieces[i].next = u16::MAX;
    }

    fn domino_indices(&self, i: usize) -> Vec<usize> {
        let piece = self.pieces[i];
        let mut out = Vec::new();
        let mut found_head = false;
        let mut cur = piece.next;
        if piece.head == BridgeHead::None || cur != u16::MAX {
            while cur != u16::MAX && (cur as usize) < self.pieces.len() {
                let j = cur as usize;
                out.push(j);
                if self.pieces[j].head != BridgeHead::None {
                    found_head = true;
                    break;
                }
                cur = self.pieces[j].next;
            }
        } else {
            found_head = true;
        }
        if found_head {
            found_head = false;
            out.clear();
            cur = piece.prev;
            if piece.head == BridgeHead::None || cur != u16::MAX {
                while cur != u16::MAX && (cur as usize) < self.pieces.len() {
                    let j = cur as usize;
                    out.push(j);
                    if self.pieces[j].head != BridgeHead::None {
                        found_head = true;
                        break;
                    }
                    cur = self.pieces[j].prev;
                }
            } else {
                found_head = true;
            }
            if found_head {
                out.clear();
            }
        }
        out
    }

    /// Refresh overlay frame/value from connectivity + damage (low bridges).
    pub(super) fn refresh_overlay(&mut self, i: usize) {
        if i >= self.pieces.len() || self.pieces[i].hp == 0 {
            return;
        }
        let piece = self.pieces[i];
        if piece.high {
            // High bridges keep authored overlay ids; only value tracks pose.
            let value = self.compute_value(i);
            self.pieces[i].value = value;
            return;
        }
        let value = self.compute_value(i);
        let base = match piece.kind {
            BridgeKind::Wood => overlay_ids::LOW_WOOD_MIN,
            BridgeKind::Concrete => overlay_ids::LOW_CONCRETE_MIN,
        };
        self.pieces[i].value = value;
        self.pieces[i].overlay_id = base.saturating_add(u16::from(value));
    }

    fn compute_value(&self, i: usize) -> u8 {
        let piece = self.pieces[i];
        let damaged = piece.damaged();
        if is_low_bridge_head(piece.overlay_id) || piece.head != BridgeHead::None {
            return self.compute_head_value(i, damaged);
        }
        let mut prev_ok = piece.prev != u16::MAX;
        let mut next_ok = piece.next != u16::MAX;
        let mut prev_dmg = if piece.prev != u16::MAX {
            self.pieces
                .get(piece.prev as usize)
                .map(|p| p.damaged())
                .unwrap_or(false)
        } else {
            false
        };
        let mut next_dmg = if piece.next != u16::MAX {
            self.pieces
                .get(piece.next as usize)
                .map(|p| p.damaged())
                .unwrap_or(false)
        } else {
            false
        };
        if !piece.x_axis {
            core::mem::swap(&mut prev_ok, &mut next_ok);
            core::mem::swap(&mut prev_dmg, &mut next_dmg);
        }
        let mut value = if prev_ok && next_ok {
            if damaged || (prev_dmg && next_dmg) {
                6
            } else if prev_dmg {
                4
            } else if next_dmg {
                5
            } else {
                0
            }
        } else if prev_ok {
            8
        } else if next_ok {
            7
        } else {
            0
        };
        if !piece.x_axis {
            value += 9;
        }
        value
    }

    fn compute_head_value(&self, i: usize, damaged: bool) -> u8 {
        let piece = self.pieces[i];
        let is_start = piece.head == BridgeHead::Start || is_low_bridge_head_start(piece.overlay_id);
        if is_low_bridge_head(piece.overlay_id) {
            let mut value = if is_start {
                if piece.x_axis { 20 } else { 22 }
            } else if piece.x_axis {
                18
            } else {
                24
            };
            let connected = if is_start {
                piece.next != u16::MAX
            } else {
                piece.prev != u16::MAX
            };
            if !connected || damaged {
                value += 1;
            }
            return value;
        }
        // High / mid head pose.
        let next_ok = piece.next != u16::MAX;
        let prev_ok = piece.prev != u16::MAX;
        let next_dmg = next_ok
            && self
                .pieces
                .get(piece.next as usize)
                .map(|p| p.damaged())
                .unwrap_or(false);
        let prev_dmg = prev_ok
            && self
                .pieces
                .get(piece.prev as usize)
                .map(|p| p.damaged())
                .unwrap_or(false);
        let mut value = if piece.head == BridgeHead::Start {
            if next_ok {
                if damaged {
                    6
                } else if next_dmg {
                    5
                } else {
                    0
                }
            } else if piece.x_axis {
                8
            } else {
                7
            }
        } else if prev_ok {
            if damaged {
                6
            } else if prev_dmg {
                4
            } else {
                0
            }
        } else if piece.x_axis {
            7
        } else {
            8
        };
        if !piece.x_axis {
            value += 9;
        }
        value
    }

    /// Flush dirty image updates (bridge trait tick).
    pub(super) fn flush_dirty(&mut self) {
        let dirty = core::mem::take(&mut self.dirty);
        for idx in dirty {
            self.refresh_overlay(idx as usize);
        }
    }

    /// Collect destroyed-gap tiles along a span for repair.
    pub(super) fn destroyed_tiles(&self, spec: &BridgeSpec, out: &mut Vec<(i16, i16)>) {
        out.clear();
        let (dx, dy) = if spec.x_axis { (1i16, 0i16) } else { (0, 1) };
        let len = if spec.x_axis {
            (i32::from(spec.end_x) - i32::from(spec.start_x)).abs()
        } else {
            (i32::from(spec.end_y) - i32::from(spec.start_y)).abs()
        };
        if len <= 1 {
            return;
        }
        let dir_x = if spec.end_x >= spec.start_x { dx } else { -dx };
        let dir_y = if spec.end_y >= spec.start_y { dy } else { -dy };
        let mut x = spec.start_x;
        let mut y = spec.start_y;
        for _ in 1..len {
            x = x.saturating_add(dir_x);
            y = y.saturating_add(dir_y);
            if self.piece_at(i32::from(x), i32::from(y)).is_none() {
                out.push((x, y));
            }
        }
    }

    /// Whether any gap remains on the span (repairable).
    pub(super) fn can_repair(&self, spec: &BridgeSpec) -> bool {
        let mut tmp = Vec::new();
        self.destroyed_tiles(spec, &mut tmp);
        !tmp.is_empty()
    }

    /// Repair all destroyed tiles on the span. Returns restored tile count.
    pub(super) fn repair_span(&mut self, spec: &BridgeSpec, max_hp: u16) -> u32 {
        let mut tiles = core::mem::take(&mut self.scratch);
        self.destroyed_tiles(spec, &mut tiles);
        if tiles.is_empty() {
            self.scratch = tiles;
            return 0;
        }
        let overlay = if spec.high {
            high_bridge_overlay(spec.kind, spec.x_axis)
        } else {
            low_bridge_overlay(spec.kind, spec.x_axis)
        };
        let mut restored = 0u32;
        for &(x, y) in &tiles {
            if self
                .upsert(i32::from(x), i32::from(y), overlay, max_hp, spec.high)
                .is_some()
            {
                restored = restored.saturating_add(1);
            }
        }
        tiles.clear();
        self.scratch = tiles;
        // Heal existing damaged pieces on the span.
        for p in &mut self.pieces {
            if p.hp == 0 || p.hp >= p.max_hp {
                continue;
            }
            if on_span(spec, p.x, p.y) {
                p.hp = p.max_hp;
            }
        }
        for i in 0..self.pieces.len() {
            if self.pieces[i].hp > 0 && on_span(spec, self.pieces[i].x, self.pieces[i].y) {
                self.refresh_overlay(i);
            }
        }
        restored
    }

    /// Nearest span bounds for a hut at `(x,y)` (Chebyshev ≤ 3).
    pub(super) fn closest_spec(&self, x: i32, y: i32) -> Option<BridgeSpec> {
        let mut best: Option<(i32, usize)> = None;
        for (i, p) in self.pieces.iter().enumerate() {
            if p.hp == 0 || p.head == BridgeHead::None {
                continue;
            }
            let d = (i32::from(p.x) - x).abs().max((i32::from(p.y) - y).abs());
            if d > 3 {
                continue;
            }
            match best {
                Some((bd, _)) if d >= bd => {}
                _ => best = Some((d, i)),
            }
        }
        let (_, head_i) = best?;
        self.spec_from_head(head_i)
    }

    fn spec_from_head(&self, head_i: usize) -> Option<BridgeSpec> {
        let head = self.pieces.get(head_i)?;
        if head.hp == 0 {
            return None;
        }
        let mut cur = head_i;
        let mut end = head_i;
        if head.head == BridgeHead::Start {
            let mut n = head.next;
            while n != u16::MAX && (n as usize) < self.pieces.len() {
                end = n as usize;
                if self.pieces[end].head == BridgeHead::End {
                    break;
                }
                n = self.pieces[end].next;
            }
        } else {
            let mut n = head.prev;
            while n != u16::MAX && (n as usize) < self.pieces.len() {
                end = n as usize;
                if self.pieces[end].head == BridgeHead::Start {
                    break;
                }
                n = self.pieces[end].prev;
            }
            // Normalize start → end.
            core::mem::swap(&mut cur, &mut end);
        }
        let a = &self.pieces[cur];
        let b = &self.pieces[end];
        Some(BridgeSpec {
            start_x: a.x,
            start_y: a.y,
            end_x: b.x,
            end_y: b.y,
            kind: a.kind,
            high: a.high,
            x_axis: a.x_axis,
        })
    }
}

impl Battle {
    /// Register a bridge overlay piece and sync the terrain deck.
    ///
    /// Ensures a detailed terrain grid exists so deck elev / passability stay
    /// aligned with the piece list (callers may add bridges before bind).
    pub fn field_add_bridge(
        &mut self,
        x: i32,
        y: i32,
        overlay_id: u16,
        max_hp: u16,
    ) -> bool {
        if !self.in_bounds(x, y) || max_hp == 0 {
            return false;
        }
        if self.terrain_grid().is_none() {
            let mut g = crate::map::terrain::Grid::default();
            g.resize(self.width.max(0) as u16, self.height.max(0) as u16);
            if !self.bind_terrain(g) {
                return false;
            }
        }
        let high = is_high_bridge(overlay_id);
        let Some(_) = self.field.bridges.upsert(x, y, overlay_id, max_hp, high) else {
            return false;
        };
        let deck = if high {
            BridgeDeck::High
        } else {
            BridgeDeck::Low
        };
        let elev = if high { 4 } else { 0 };
        let _ = self.set_terrain_bridge(x, y, deck, elev, Some(LandKind::Road));
        true
    }

    /// Cell damage against a bridge piece (half then collapse).
    ///
    /// On collapse, every dominoed tile loses its terrain deck and drops units
    /// to the lower layer (or destroys them when the ground is impassable).
    pub fn field_damage_bridge_cell(&mut self, x: i32, y: i32) -> bool {
        let Some(i) = self.field.bridges.piece_at(x, y) else {
            return false;
        };
        // Snapshot the span before HP changes so domino tiles stay known.
        let tiles = self.bridge_collapse_tiles(i);
        let collapsed = self.field.bridges.apply_cell_damage(x, y);
        if collapsed {
            self.bridge_sync_collapsed_tiles(&tiles);
        }
        collapsed
    }

    /// Explicit demolish of the piece at `(x,y)` including domino.
    pub fn field_destroy_bridge_at(&mut self, x: i32, y: i32) -> bool {
        let Some(i) = self.field.bridges.piece_at(x, y) else {
            return false;
        };
        let tiles = self.bridge_collapse_tiles(i);
        let ok = self.field.bridges.destroy_piece(i);
        if ok {
            self.bridge_sync_collapsed_tiles(&tiles);
        }
        ok
    }

    fn bridge_collapse_tiles(&self, i: usize) -> Vec<(i16, i16)> {
        let mut t = Vec::new();
        if i >= self.field.bridges.pieces().len() {
            return t;
        }
        let p = &self.field.bridges.pieces()[i];
        t.push((p.x, p.y));
        for j in self.field.bridges.domino_indices(i) {
            if j < self.field.bridges.pieces().len() {
                let q = &self.field.bridges.pieces()[j];
                t.push((q.x, q.y));
            }
        }
        t
    }

    fn bridge_sync_collapsed_tiles(&mut self, tiles: &[(i16, i16)]) {
        for &(tx, ty) in tiles {
            let _ = self.destroy_terrain_bridge(i32::from(tx), i32::from(ty));
            self.field_drop_units_on_bridge(i32::from(tx), i32::from(ty));
        }
        self.invalidate_path_caches();
    }

    /// Cab-hut repair for the closest span to `(hut_x, hut_y)`.
    pub fn field_repair_bridge(&mut self, hut_x: i32, hut_y: i32, max_hp: u16) -> u32 {
        let Some(spec) = self.field.bridges.closest_spec(hut_x, hut_y) else {
            return 0;
        };
        if !self.field.bridges.can_repair(&spec) {
            return 0;
        }
        let restored = self.field.bridges.repair_span(&spec, max_hp.max(1));
        // Snapshot span tiles, then sync terrain (avoids pieces() + &mut self overlap).
        let mut sync: Vec<(i16, i16, bool)> = Vec::new();
        for p in self.field.bridges.pieces() {
            if p.hp == 0 || !on_span(&spec, p.x, p.y) {
                continue;
            }
            sync.push((p.x, p.y, p.high));
        }
        for &(px, py, high) in &sync {
            let deck = if high {
                BridgeDeck::High
            } else {
                BridgeDeck::Low
            };
            let elev = if high { 4 } else { 0 };
            let _ = self.set_terrain_bridge(
                i32::from(px),
                i32::from(py),
                deck,
                elev,
                Some(LandKind::Road),
            );
        }
        restored
    }

    /// Whether the hut at `(x,y)` can repair its closest span.
    pub fn field_bridge_repairable(&self, hut_x: i32, hut_y: i32) -> bool {
        match self.field.bridges.closest_spec(hut_x, hut_y) {
            Some(s) => self.field.bridges.can_repair(&s),
            None => false,
        }
    }

    /// Living bridge piece snapshot.
    pub fn field_bridge_pieces(&self) -> &[BridgePiece] {
        self.field.bridges.pieces()
    }

    pub(super) fn tick_bridges(&mut self) {
        self.field.bridges.flush_dirty();
    }

    /// Units standing on a collapsed deck: clear bridge flag or kill if blocked.
    ///
    /// High-bridge collapse returns survivors to the lower layer when the ground
    /// cell is still passable; water / rock under a low span destroys them.
    fn field_drop_units_on_bridge(&mut self, x: i32, y: i32) {
        let mut doomed = Vec::new();
        let mut drop_ids = Vec::new();
        for (ui, u) in self.units.iter().enumerate() {
            if u.hp <= 0 || u.kind == KIND_BASE {
                continue;
            }
            if u.x != x || u.y != y {
                continue;
            }
            // Fly overflies the span; naval-only stays in water zone handling.
            let mob = self.agents[ui].mobility;
            if mob == super::super::MOBILITY_FLY || mob == super::super::MOBILITY_WATER {
                continue;
            }
            // Only units that were on the deck fall with the span.
            let on_deck = self.unit_on_bridge(u.id)
                || (self.agents[ui].motion.flags & FLAG_ON_BRIDGE != 0);
            if !on_deck {
                continue;
            }
            // Low bridge over passable ground → drop to ground; else destroy.
            let passable = self.terrain_passable(x, y, MOBILITY_LAND);
            if passable {
                drop_ids.push(u.id);
            } else {
                doomed.push(u.id);
            }
        }
        for id in drop_ids {
            let _ = self.set_unit_on_bridge(id, false);
            if let Some(ui) = self.index_of(id) {
                self.agents[ui].motion.flags &= !FLAG_ON_BRIDGE;
            }
        }
        for id in doomed {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            let before = self.units[ui].hp;
            if before <= 0 {
                continue;
            }
            let _ = self.set_unit_on_bridge(id, false);
            self.agents[ui].motion.flags &= !FLAG_ON_BRIDGE;
            self.units[ui].hp = 0;
            self.push_campaign_health_change(id, ui, before, 0, true);
            self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                id,
                attacker: 0,
            });
        }
    }
}

fn on_span(spec: &BridgeSpec, x: i16, y: i16) -> bool {
    if spec.x_axis {
        y == spec.start_y
            && x >= spec.start_x.min(spec.end_x)
            && x <= spec.start_x.max(spec.end_x)
    } else {
        x == spec.start_x
            && y >= spec.start_y.min(spec.end_y)
            && y <= spec.start_y.max(spec.end_y)
    }
}

fn compute_head(piece: &BridgePiece, has_prev: bool, has_next: bool) -> BridgeHead {
    if piece.high {
        // Without tile z we treat missing neighbour as head.
        if !has_prev {
            return BridgeHead::Start;
        }
        if !has_next {
            return BridgeHead::End;
        }
        return BridgeHead::None;
    }
    if is_low_bridge_head(piece.overlay_id) {
        if is_low_bridge_head_start(piece.overlay_id) {
            BridgeHead::Start
        } else {
            BridgeHead::End
        }
    } else {
        BridgeHead::None
    }
}

fn bridge_kind(id: u16) -> Option<BridgeKind> {
    if (overlay_ids::HIGH_CONCRETE_MIN..=overlay_ids::HIGH_CONCRETE_MAX).contains(&id)
        || (overlay_ids::LOW_CONCRETE_MIN..=overlay_ids::LOW_CONCRETE_MAX).contains(&id)
    {
        Some(BridgeKind::Concrete)
    } else if (overlay_ids::HIGH_WOOD_MIN..=overlay_ids::HIGH_WOOD_MAX).contains(&id)
        || (overlay_ids::LOW_WOOD_MIN..=overlay_ids::LOW_WOOD_MAX).contains(&id)
    {
        Some(BridgeKind::Wood)
    } else {
        None
    }
}

fn is_high_bridge(id: u16) -> bool {
    (overlay_ids::HIGH_CONCRETE_MIN..=overlay_ids::HIGH_CONCRETE_MAX).contains(&id)
        || (overlay_ids::HIGH_WOOD_MIN..=overlay_ids::HIGH_WOOD_MAX).contains(&id)
}

fn is_x_bridge(id: u16) -> bool {
    id == overlay_ids::HIGH_WOOD_MIN
        || id == overlay_ids::HIGH_CONCRETE_MIN
        || (overlay_ids::LOW_WOOD_MIN..overlay_ids::LOW_WOOD_MIN + 9).contains(&id)
        || (overlay_ids::LOW_WOOD_MIN + 18..=overlay_ids::LOW_WOOD_MIN + 21).contains(&id)
        || (overlay_ids::LOW_CONCRETE_MIN..overlay_ids::LOW_CONCRETE_MIN + 9).contains(&id)
        || (overlay_ids::LOW_CONCRETE_MIN + 18..=overlay_ids::LOW_CONCRETE_MIN + 21).contains(&id)
}

fn is_low_bridge_head(id: u16) -> bool {
    (overlay_ids::LOW_WOOD_MIN + 18..=overlay_ids::LOW_WOOD_MIN + 25).contains(&id)
        || (overlay_ids::LOW_CONCRETE_MIN + 18..=overlay_ids::LOW_CONCRETE_MIN + 25).contains(&id)
}

fn is_low_bridge_head_start(id: u16) -> bool {
    (overlay_ids::LOW_WOOD_MIN + 20..=overlay_ids::LOW_WOOD_MIN + 23).contains(&id)
        || (overlay_ids::LOW_CONCRETE_MIN + 20..=overlay_ids::LOW_CONCRETE_MIN + 23).contains(&id)
}

fn low_bridge_overlay(kind: BridgeKind, x_axis: bool) -> u16 {
    let base = match kind {
        BridgeKind::Concrete => overlay_ids::LOW_CONCRETE_MIN,
        BridgeKind::Wood => overlay_ids::LOW_WOOD_MIN,
    };
    base + if x_axis { 0 } else { 9 }
}

fn high_bridge_overlay(kind: BridgeKind, x_axis: bool) -> u16 {
    let base = match kind {
        BridgeKind::Concrete => overlay_ids::HIGH_CONCRETE_MIN,
        BridgeKind::Wood => overlay_ids::HIGH_WOOD_MIN,
    };
    base + if x_axis { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_bridge_sets_reuse_slots_after_damage_and_reset() {
        let mut bridges = Bridges::default();
        let wood = overlay_ids::LOW_WOOD_MIN;
        for i in 0..1152 {
            assert_eq!(bridges.upsert(i * 3, 0, wood, 50, false), Some(i as usize));
        }
        for _ in 0..4 {
            assert!(bridges.destroy_piece(1030));
            assert_eq!(bridges.piece_at(3090, 0), None);
            assert_eq!(bridges.upsert(3090, 0, wood, 50, false), Some(1030));
            assert_eq!(bridges.pieces().len(), 1152);
        }
        bridges.clear();
        assert_eq!(bridges.piece_at(3090, 0), None);
        assert_eq!(bridges.upsert(3090, 0, wood, 50, false), Some(0));
    }
}
