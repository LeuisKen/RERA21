//! Bridge pieces, overlay frames, cell damage, collapse, and cab-hut repair.
//!
//! Baseline: `Bridges` / `BridgeTrait` / `CabHutTrait` / `BridgeOverlayTypes`.
//! Terrain decks sync through [`Battle::set_terrain_bridge`] /
//! [`Battle::destroy_terrain_bridge`].

mod map;

use alloc::{collections::BTreeMap, vec::Vec};

use super::super::{
    Battle, FLAG_ON_BRIDGE, KIND_BASE, KIND_INFANTRY, LossCause, MOBILITY_AMPHIBIOUS, MOBILITY_FLY,
    MOBILITY_WATER, Order,
};
use crate::map::terrain::{BridgeDeck, Grid, LandKind, SpeedClass};

const HIGH_DECK_LEVELS: u8 = 4;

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
    /// A full map cross section rather than a manually placed single cell.
    authored: bool,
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

impl BridgeSpec {
    fn anchors(self) -> impl Iterator<Item = (i16, i16)> {
        let dx = i32::from(self.end_x) - i32::from(self.start_x);
        let dy = i32::from(self.end_y) - i32::from(self.start_y);
        (0..=dx.abs().max(dy.abs())).map(move |n| {
            let x = i32::from(self.start_x) + n * dx.signum();
            let y = i32::from(self.start_y) + n * dy.signum();
            (x as i16, y as i16)
        })
    }

    /// The intact centre overlay for a newly installed section.
    fn deck_overlay(self) -> (u16, u8) {
        if self.high {
            (
                high_bridge_overlay(self.kind, self.x_axis),
                if self.x_axis { 0 } else { 9 },
            )
        } else {
            (low_bridge_overlay(self.kind, self.x_axis), 1)
        }
    }
}

/// A removed deck releases its occupants before the descent finishes.
/// Keep stable unit ids across roster compaction and measure time in sim ticks.
#[derive(Clone, Copy)]
struct DeckFall {
    id: u32,
    started: u32,
    height: u16,
}

/// Bridge subsystem owned by [`super::Field`].
#[derive(Default)]
pub(super) struct Bridges {
    pieces: Vec<BridgePiece>,
    falls: Vec<DeckFall>,
    /// Keep the slot across damage and repair so links stay representable.
    slots: BTreeMap<(i16, i16), u16>,
    cover: BTreeMap<(i16, i16), u16>,
    spans: Vec<BridgeSpec>,
    /// Scratch tile list for repair / damage walks.
    scratch: Vec<(i16, i16)>,
    /// Pending image refresh indices (sorted unique).
    dirty: Vec<u16>,
}

impl Bridges {
    pub(super) fn clear(&mut self) {
        self.pieces.clear();
        self.falls.clear();
        self.slots.clear();
        self.cover.clear();
        self.spans.clear();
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

    fn struck_piece(&self, x: i32, y: i32) -> Option<usize> {
        let key = (i16::try_from(x).ok()?, i16::try_from(y).ok()?);
        let i = usize::from(*self.slots.get(&key).or_else(|| self.cover.get(&key))?);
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
        let idx = self
            .slots
            .get(&(sx, sy))
            .map_or(self.pieces.len(), |&i| usize::from(i));
        // The public neighbour links use u16::MAX as the missing-piece sentinel.
        if idx >= usize::from(u16::MAX) {
            return None;
        }
        let piece = BridgePiece {
            authored: false,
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
        let neighbour = |x, y| {
            self.piece_at(x, y)
                .filter(|&i| {
                    let p = self.pieces[i];
                    p.high == piece.high && p.kind == piece.kind && p.x_axis == piece.x_axis
                })
                .map_or(u16::MAX, |i| i as u16)
        };
        let prev = neighbour(px, py);
        let next = neighbour(nx, ny);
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
        let is_start =
            piece.head == BridgeHead::Start || is_low_bridge_head_start(piece.overlay_id);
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
        for pos in 0..self.dirty.len() {
            self.refresh_overlay(usize::from(self.dirty[pos]));
        }
        self.dirty.clear();
    }

    // A missing authored section can be a torn endpoint as well as an
    // interior gap. The original span survives even after both ends collapse.
    fn gaps(&self, spec: BridgeSpec) -> impl Iterator<Item = (i16, i16)> + '_ {
        spec.anchors()
            .filter(move |&(x, y)| self.piece_at(x.into(), y.into()).is_none())
    }

    /// A hut operates the closest abutment at its own elevation. At a
    /// high crossing the abutment is on the bank, outside the first lane.
    fn closest_spec(&self, x: i32, y: i32, grid: Option<&Grid>) -> Option<BridgeSpec> {
        let mut best = None;
        let height = grid.and_then(|g| g.get(x, y)).map(|c| c.z);
        for &spec in &self.spans {
            for (ax, ay, side) in [
                (spec.start_x, spec.start_y, -1),
                (spec.end_x, spec.end_y, 1),
            ] {
                let bank = if spec.high { side } else { 0 };
                for lateral in -1..=1 {
                    let (dx, dy) = if spec.x_axis {
                        (bank, lateral)
                    } else {
                        (lateral, bank)
                    };
                    let (cx, cy) = (i32::from(ax) + dx, i32::from(ay) + dy);
                    let d = cx.abs_diff(x).max(cy.abs_diff(y));
                    if d > 3 || grid.and_then(|g| g.get(cx, cy)).map(|c| c.z) != height {
                        continue;
                    }
                    if best.is_none_or(|(prior, _)| d < prior) {
                        best = Some((d, spec));
                    }
                }
            }
        }
        if let Some((_, spec)) = best {
            return Some(spec);
        }
        // Synthetic single-cell spans have no authored bank metadata.
        let (_, head_i) = self
            .pieces
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.authored && p.head != BridgeHead::None && p.alive())
            .map(|(i, p)| {
                (
                    i32::from(p.x).abs_diff(x).max(i32::from(p.y).abs_diff(y)),
                    i,
                )
            })
            .filter(|(d, _)| *d <= 3)
            .min()?;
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
    pub fn field_add_bridge(&mut self, x: i32, y: i32, overlay_id: u16, max_hp: u16) -> bool {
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
        let elev = if high { HIGH_DECK_LEVELS } else { 0 };
        let _ = self.set_terrain_bridge(x, y, deck, elev, Some(LandKind::Road));
        true
    }

    /// Cell damage against a bridge piece (half then collapse).
    ///
    /// On collapse, every dominoed tile loses its terrain deck and drops units
    /// to the lower layer (or destroys them when the ground is impassable).
    pub fn field_damage_bridge_cell(&mut self, x: i32, y: i32) -> bool {
        let Some(i) = self.field.bridges.struck_piece(x, y) else {
            return false;
        };
        // Snapshot the span before HP changes so domino tiles stay known.
        let tiles = self.bridge_collapse_tiles(i);
        let p = self.field.bridges.pieces[i];
        let collapsed = self
            .field
            .bridges
            .apply_cell_damage(i32::from(p.x), i32::from(p.y));
        if collapsed {
            self.bridge_sync_collapsed_tiles(&tiles);
        }
        collapsed
    }

    /// Explicit demolish of the piece at `(x,y)` including domino.
    pub fn field_destroy_bridge_at(&mut self, x: i32, y: i32) -> bool {
        let Some(i) = self.field.bridges.struck_piece(x, y) else {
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
        t.extend(p.cross_section().map(|(x, y, _)| (x as i16, y as i16)));
        for j in self.field.bridges.domino_indices(i) {
            if j < self.field.bridges.pieces().len() {
                let q = &self.field.bridges.pieces()[j];
                t.extend(q.cross_section().map(|(x, y, _)| (x as i16, y as i16)));
            }
        }
        t
    }

    fn bridge_sync_collapsed_tiles(&mut self, tiles: &[(i16, i16)]) {
        let mut removed = BTreeMap::new();
        for &(tx, ty) in tiles {
            let (x, y) = (i32::from(tx), i32::from(ty));
            let Some(cell) = self.terrain_grid().and_then(|grid| grid.get(x, y)) else {
                continue;
            };
            let high = cell.is_high_bridge();
            let lane = cell.bridge_land.is_some();
            let height = u16::from(cell.bridge_elev) * super::super::LEVEL_HEIGHT as u16;
            if self.destroy_terrain_bridge(x, y) && lane {
                removed.insert((x, y), (high, height));
            }
        }
        // The fourth structural strip does not carry traffic. A descending
        // body is not supported by the deck even when it has a cell slot.
        for ui in 0..self.units.len() {
            let unit = self.units[ui];
            let a = &self.agents[ui];
            if unit.hp <= 0
                || unit.kind == KIND_BASE
                || a.mobility == MOBILITY_FLY
                || a.motion.bridge_fall != 0
                || a.motion.descent.is_some()
            {
                continue;
            }
            let Some(&(high, height)) = removed.get(&(unit.x, unit.y)) else {
                continue;
            };
            let on_deck = a.motion.flags & FLAG_ON_BRIDGE != 0;
            if high && on_deck && height != 0 {
                self.start_bridge_fall(ui, height);
            } else if on_deck {
                if self.can_stand_after_bridge_change(ui, false) {
                    self.set_loco_bridge(unit.id, false);
                } else {
                    self.bridge_loss(ui, LossCause::Damage);
                }
            } else if high && a.mobility != MOBILITY_WATER {
                // Falling road material strikes the lanes below at collapse,
                // independently of the later touchdown of a deck occupant.
                self.bridge_loss(ui, LossCause::Damage);
            }
        }
        self.invalidate_path_caches();
    }

    fn start_bridge_fall(&mut self, ui: usize, height: u16) {
        let id = self.units[ui].id;
        self.occ_clear_unit_cells(ui);
        self.write_bridge_flag(ui, false);
        self.interrupt_move(id);
        self.cancel_unit_orders(&[id]);
        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        self.cancel_entry(&[id]);
        self.cancel_garrison(&[id]);
        self.forget_burst_tail(id);
        let a = &mut self.agents[ui];
        a.burst = Default::default();
        a.motion.track = Default::default();
        a.motion.track_clock = false;
        a.motion.from_bridge = false;
        a.motion.stride = 0;
        a.motion.bridge_fall = height;
        a.sleeping = true;
        a.hunting = false;
        self.field.bridges.falls.push(DeckFall {
            id,
            started: self.tick,
            height,
        });
    }

    /// One stationary step precedes the first unit of downward velocity.
    /// Integrate directly from age, so sampling or revisiting a tick cannot
    /// accelerate the descent. Landing occurs on the first crossing of zero.
    fn advance_bridge_falls(&mut self) {
        if self.field.bridges.falls.is_empty() {
            return;
        }
        let mut falls = core::mem::take(&mut self.field.bridges.falls);
        falls.retain(|fall| {
            let Some(ui) = self.index_of(fall.id) else {
                return false;
            };
            if self.units[ui].hp <= 0 || self.agents[ui].motion.bridge_fall == 0 {
                return false;
            }
            let n = u64::from(self.tick.saturating_sub(fall.started).saturating_sub(1));
            let distance = n * (n + 1) / 2;
            let height = u64::from(fall.height).saturating_sub(distance) as u16;
            self.agents[ui].motion.bridge_fall = height;
            if height == 0 {
                let unit = self.units[ui];
                let cause = if self.cell_is_water(unit.x, unit.y) {
                    LossCause::Drowned
                } else {
                    LossCause::Damage
                };
                self.bridge_loss(ui, cause);
                return false;
            }
            true
        });
        self.field.bridges.falls = falls;
    }

    // Only low bridges have permanent approach overlays. On a high
    // crossing the banks are terrain outside the authored span.
    fn sabotage_span(&self, x: i32, y: i32) -> Option<BridgeSpec> {
        if !self.bridge_damage_enabled() {
            return None;
        }
        let spans = &self.field.bridges;
        let spec = spans.closest_spec(x, y, self.terrain_grid())?;
        let intact = spans.gaps(spec).next().is_none();
        let extent = spec
            .end_x
            .abs_diff(spec.start_x)
            .max(spec.end_y.abs_diff(spec.start_y));
        (intact && (spec.high || extent > 1)).then_some(spec)
    }

    pub(in crate::battle) fn can_sabotage_span(&self, x: i32, y: i32) -> bool {
        self.sabotage_span(x, y).is_some()
    }

    pub(in crate::battle) fn sabotage_bridge(&mut self, x: i32, y: i32) {
        let Some(span) = self.sabotage_span(x, y) else {
            return;
        };
        let bridges = &mut self.field.bridges;
        let mut fallen = Vec::new();
        for (x, y) in span.anchors() {
            if !span.high
                && ((x, y) == (span.start_x, span.start_y) || (x, y) == (span.end_x, span.end_y))
            {
                continue;
            }
            let Some(i) = bridges.piece_at(x.into(), y.into()) else {
                continue;
            };
            let piece = bridges.pieces[i];
            // Same geometry drives the loss of support and the explosion
            // front. The retaining edge has no actual roadway above it.
            for (cx, cy, roadway) in piece.cross_section() {
                fallen.push((cx as i16, cy as i16));
                if roadway {
                    self.combat_visuals.push(crate::battle::CombatVisual {
                        tick: self.tick,
                        target: 0,
                        x: cx,
                        y: cy,
                        deck: if span.high { HIGH_DECK_LEVELS } else { 0 },
                        side: crate::battle::SIDE_NEUTRAL,
                        footprint: (1, 1),
                        kind: crate::battle::CombatVisualKind::BridgeBlast,
                    });
                }
            }
            bridges.pieces[i].hp = 0;
            bridges.unlink(i);
        }
        // All occupants see one topology change. Never re-scan the unit list
        // or flush navigation caches once per individual section.
        self.bridge_sync_collapsed_tiles(&fallen);
    }

    fn repairable_span(&self, x: i32, y: i32) -> Option<BridgeSpec> {
        let bridges = &self.field.bridges;
        let spec = bridges.closest_spec(x, y, self.terrain_grid())?;
        let mut missing = false;
        for (ax, ay) in bridges.gaps(spec) {
            missing = true;
            for lateral in -1..=1 {
                let (x, y) = if spec.x_axis {
                    (i32::from(ax), i32::from(ay) + lateral)
                } else {
                    (i32::from(ax) + lateral, i32::from(ay))
                };
                let Some(ci) = self.cell_index(x, y) else {
                    continue;
                };
                let mark = self.deck_mark(ci, false);
                if mark != 0
                    && self
                        .units
                        .get((mark - 1) as usize)
                        .is_some_and(|u| u.kind == KIND_BASE && u.hp > 0)
                {
                    return None;
                }
                if !spec.high && self.terrain_grid().is_some_and(|g| g.cells()[ci].wall) {
                    return None;
                }
            }
        }
        missing.then_some(spec)
    }

    pub(in crate::battle) fn engineer_restore_span(&mut self, x: i32, y: i32) -> bool {
        let Some(spec) = self.repairable_span(x, y) else {
            return false;
        };
        let Some(hp) = self
            .field
            .bridges
            .pieces
            .iter()
            .find(|p| {
                p.high == spec.high
                    && p.x_axis == spec.x_axis
                    && p.kind == spec.kind
                    && on_span(&spec, p.x, p.y)
            })
            .map(|p| p.max_hp)
        else {
            return false;
        };
        self.restore_span(spec, hp) != 0
    }

    /// Repair missing sections only. An existing damaged section retains its HP.
    pub fn field_repair_bridge(&mut self, hut_x: i32, hut_y: i32, max_hp: u16) -> u32 {
        let Some(spec) = self.repairable_span(hut_x, hut_y) else {
            return 0;
        };
        self.restore_span(spec, max_hp.max(1))
    }

    fn restore_span(&mut self, spec: BridgeSpec, hp: u16) -> u32 {
        let bridges = &mut self.field.bridges;
        let mut gaps = core::mem::take(&mut bridges.scratch);
        gaps.clear();
        gaps.extend(bridges.gaps(spec));
        let authored = bridges.spans.contains(&spec);
        let (overlay, _) = spec.deck_overlay();
        let mut restored = Vec::with_capacity(gaps.len());
        for &(x, y) in &gaps {
            let id = if !spec.high {
                bridges
                    .slots
                    .get(&(x, y))
                    .map(|&idx| bridges.pieces[usize::from(idx)].overlay_id)
                    .filter(|&id| is_low_bridge_head(id))
                    .unwrap_or(overlay)
            } else {
                overlay
            };
            if let Some(i) = bridges.upsert(i32::from(x), i32::from(y), id, hp, spec.high) {
                bridges.pieces[i].authored = authored;
                restored.push(i);
            }
        }
        bridges.scratch = gaps;
        // Relinking marks the new sections and both neighbours. Refresh only
        // those links so intact pavement keeps its authored texture variants.
        for pos in 0..bridges.dirty.len() {
            let i = usize::from(bridges.dirty[pos]);
            let p = &mut bridges.pieces[i];
            if p.alive()
                && p.high == spec.high
                && p.x_axis == spec.x_axis
                && p.kind == spec.kind
                && on_span(&spec, p.x, p.y)
            {
                p.head = compute_head(p, p.prev != u16::MAX, p.next != u16::MAX);
                bridges.refresh_overlay(i);
            }
        }
        let mut lanes = alloc::collections::BTreeSet::new();
        for &i in &restored {
            self.stamp_section(i);
            lanes.extend(
                self.field.bridges.pieces[i]
                    .cross_section()
                    .filter_map(|(x, y, lane)| lane.then_some((x, y))),
            );
        }
        for ui in 0..self.units.len() {
            let u = self.units[ui];
            let a = &self.agents[ui];
            if u.hp <= 0
                || u.kind == KIND_BASE
                || a.mobility == MOBILITY_FLY
                || a.motion.bridge_fall != 0
                || !lanes.contains(&(u.x, u.y))
            {
                continue;
            }
            if spec.high {
                if a.order == Order::Idle
                    && a.quarters
                        .as_ref()
                        .is_some_and(|q| q.too_big_to_fit_under_bridge)
                {
                    self.leave_repaired_span(ui);
                }
            } else if self.can_stand_after_bridge_change(ui, true) {
                self.set_loco_bridge(u.id, true);
            } else {
                self.bridge_loss(ui, LossCause::Damage);
            }
        }
        restored.len() as u32
    }

    /// Whether a hut can operate the closest span at its own elevation.
    pub fn field_bridge_repairable(&self, hut_x: i32, hut_y: i32) -> bool {
        self.repairable_span(hut_x, hut_y).is_some()
    }

    /// Living bridge piece snapshot.
    pub fn field_bridge_pieces(&self) -> &[BridgePiece] {
        self.field.bridges.pieces()
    }

    /// Live descent ids only. No roster scan or temporary allocation.
    pub fn bridge_falls(&self) -> impl Iterator<Item = u32> + '_ {
        self.field.bridges.falls.iter().map(|f| f.id)
    }

    pub(super) fn tick_bridges(&mut self) {
        self.advance_bridge_falls();
        self.field.bridges.flush_dirty();
    }

    fn can_stand_after_bridge_change(&self, ui: usize, deck: bool) -> bool {
        let u = self.units[ui];
        let mode = self.agents[ui].mobility;
        let speed = match mode {
            MOBILITY_WATER => SpeedClass::Float,
            MOBILITY_AMPHIBIOUS => SpeedClass::Amphibious,
            _ if u.kind == KIND_INFANTRY => SpeedClass::Foot,
            _ => SpeedClass::Wheel,
        };
        (deck || self.terrain_passable(u.x, u.y, mode))
            && self.terrain_grid().is_some_and(|grid| {
                grid.passable_speed(u.x, u.y, speed, u.kind == KIND_INFANTRY, deck, false) != 0
            })
    }

    /// Search only the connected underpass and stop at its first clear
    /// exit. An enclosed ship must not trigger a map-wide spiral of A* calls.
    fn leave_repaired_span(&mut self, ui: usize) {
        let u = self.units[ui];
        let mode = self.agents[ui].mobility;
        let speed = match mode {
            MOBILITY_WATER => SpeedClass::Float,
            MOBILITY_AMPHIBIOUS => SpeedClass::Amphibious,
            _ => SpeedClass::Wheel,
        };
        let Some(start) = self.cell_index(u.x, u.y) else {
            return;
        };
        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        self.bfs_queue.clear();
        self.bfs_seen[start] = self.bfs_stamp;
        self.bfs_queue.push_back(start as i32);
        while let Some(raw) = self.bfs_queue.pop_front() {
            let (cx, cy) = self.cell_xy(raw as usize);
            for (x, y) in super::super::neighbors4(cx, cy) {
                let Some(ci) = self.cell_index(x, y) else {
                    continue;
                };
                if self.bfs_seen[ci] == self.bfs_stamp
                    || !self.cell_playable(x, y)
                    || !self.terrain_passable(x, y, mode)
                    || self.deck_mark(ci, false) != 0
                {
                    continue;
                }
                let Some(grid) = self.terrain_grid() else {
                    return;
                };
                if grid.edge_ok((cx, cy), false, (x, y), false)
                    == crate::map::terrain::EdgeLink::Blocked
                    || grid.passable_speed(x, y, speed, false, false, false) == 0
                {
                    continue;
                }
                if !grid.cells()[ci].has_bridge() {
                    self.agents[ui].order = Order::Move { x, y };
                    self.agents[ui].path_outside = false;
                    return;
                }
                self.bfs_seen[ci] = self.bfs_stamp;
                self.bfs_queue.push_back(ci as i32);
            }
        }
    }

    fn bridge_loss(&mut self, ui: usize, cause: LossCause) {
        let u = self.units[ui];
        self.occ_clear_unit_cells(ui);
        self.units[ui].hp = 0;
        self.set_loco_bridge(u.id, false);
        self.record_fall(ui, 0, u.side, cause);
        self.push_campaign_health_change(u.id, ui, u.hp, 0, true);
        self.record_campaign_event(super::super::CampaignEvent::Destroyed {
            id: u.id,
            attacker: 0,
        });
    }
}

fn on_span(spec: &BridgeSpec, x: i16, y: i16) -> bool {
    if spec.x_axis {
        y == spec.start_y && x >= spec.start_x.min(spec.end_x) && x <= spec.start_x.max(spec.end_x)
    } else {
        x == spec.start_x && y >= spec.start_y.min(spec.end_y) && y <= spec.start_y.max(spec.end_y)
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

    fn crossing(high: bool) -> Battle {
        use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
        let mut b = Battle::new(
            9,
            7,
            (1..=3)
                .map(|id| Unit {
                    id,
                    x: 4,
                    y: id as i32 + 1,
                    hp: 100,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK,
                })
                .collect(),
            alloc::vec![false; 63],
        );
        b.set_campaign(true);
        let mut g = Grid::default();
        g.resize(9, 7);
        let mut water = alloc::vec![false; 63];
        for y in 0..7 {
            for x in 3..=5 {
                g.get_mut(x, y).unwrap().land = LandKind::Water;
                water[(9 * y + x) as usize] = true;
            }
        }
        b.set_surfaces(water, alloc::vec![false; 63]);
        assert!(b.bind_terrain(g));
        if high {
            b.field_seed_bridges(&[(3, 3, 24, 0), (4, 3, 24, 0), (5, 3, 24, 0)], 1500);
        } else {
            b.field_seed_bridges(&[(3, 3, 94, 1), (4, 3, 74, 1), (5, 3, 92, 1)], 1500);
        }
        b
    }

    #[test]
    fn low_span_sabotage_leaves_both_ramps_and_can_only_fire_once() {
        let mut b = crossing(false);
        b.configure_bridge_damage(true, 1500);
        assert!(b.can_sabotage_span(1, 3));
        b.sabotage_bridge(1, 3);
        assert!(!b.can_sabotage_span(1, 3));
        assert!(b.field_bridge_overlay(3, 3).unwrap().2);
        assert!(!b.field_bridge_overlay(4, 3).unwrap().2);
        assert!(b.field_bridge_overlay(5, 3).unwrap().2);
        assert_eq!(b.field_repair_bridge(1, 3, 1500), 1);
        assert!(b.can_sabotage_span(1, 3));
    }

    #[test]
    fn low_bridge_uses_own_mobility_on_collapse_and_restoration() {
        let mut b = crossing(false);
        assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
        assert!(b.set_loco_bridge(1, true));
        assert!(b.set_loco_bridge(2, true));
        assert!(b.set_mobility(3, MOBILITY_WATER));
        assert!(b.field_destroy_bridge_at(4, 3));
        assert_eq!(b.units[0].hp, 100);
        assert!(!b.unit_on_bridge(1));
        assert_eq!(b.units[1].hp, 0);
        assert_eq!(b.units[2].hp, 100);
        assert_eq!(b.field_repair_bridge(1, 3, 1500), 1);
        assert!(b.unit_on_bridge(1));
        assert_eq!(b.units[2].hp, 0);
        assert!(!b.field_bridge_repairable(1, 3));
    }

    #[test]
    fn high_bridge_repair_displaces_large_idle_ship_and_skips_aircraft() {
        let mut b = crossing(true);
        assert!(b.set_mobility(1, MOBILITY_WATER));
        assert!(b.configure_quarters(
            1,
            crate::battle::Quarters {
                too_big_to_fit_under_bridge: true,
                ..Default::default()
            }
        ));
        assert!(b.set_loco_bridge(2, true));
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.field_destroy_bridge_at(4, 3));
        assert_eq!(b.units[0].hp, 100);
        assert_eq!(b.units[1].hp, 100);
        assert_eq!(b.bridge_fall_height(2), Some(416));
        assert_eq!(b.units[2].hp, 100);
        assert_eq!(b.field_repair_bridge(1, 3, 1500), 1);
        assert!(matches!(b.agents[0].order, Order::Move { .. }));
        assert_eq!(b.units[2].hp, 100);
        assert_eq!(b.agents[2].order, Order::Idle);
    }

    #[test]
    fn high_bridge_live_descent_keeps_health_and_id_without_occupancy_until_touchdown() {
        use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
        let mut b = Battle::new(
            5,
            3,
            alloc::vec![
                Unit {
                    id: 1,
                    x: 2,
                    y: 1,
                    hp: 6000,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK
                },
                Unit {
                    id: 2,
                    x: 2,
                    y: 1,
                    hp: 5282,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK
                },
            ],
            alloc::vec![false; 15],
        );
        b.set_campaign(true);
        assert!(b.field_add_bridge(2, 1, 24, 1500));
        assert!(b.set_loco_bridge(2, true));
        b.move_to(&[2], 3, 1);
        assert!(b.field_destroy_bridge_at(2, 1));
        assert_eq!(b.units[0].hp, 0);
        assert_eq!(b.units[1].hp, 5282);
        assert_eq!(b.bridge_fall_height(2), Some(416));
        assert!(b.bridge_falls().eq([2]));
        b.rebuild_occupancy();
        assert_eq!((b.deck_mark(7, false), b.deck_mark(7, true)), (0, 0));
        for elapsed in 1u32..30 {
            b.move_to(&[2], 4, 1);
            b.tick();
            let u = b.units[b.index_of(2).unwrap()];
            assert_eq!((u.x, u.y, u.hp), (2, 1, 5282));
            assert_eq!(
                b.bridge_fall_height(2),
                Some(416 - elapsed * (elapsed - 1) / 2)
            );
            assert_eq!(b.air_height(2), 0);
            assert!(b.agents[0].order == Order::Idle);
            assert!(!b.set_mobility(2, MOBILITY_FLY));
            assert_eq!(b.deck_mark(7, false), 0);
        }
        b.tick();
        assert!(b.index_of(2).is_none());
        assert_eq!(b.bridge_fall_height(2), None);
        assert!(b.field.bridges.falls.is_empty());
    }

    #[test]
    fn high_bridge_material_hits_three_lanes_but_not_structure_or_neighbour_section() {
        use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
        let coords = [(4, 1), (4, 2), (4, 3), (4, 4), (4, 5), (5, 3)];
        let mut b = Battle::new(
            9,
            7,
            coords
                .into_iter()
                .enumerate()
                .map(|(n, (x, y))| Unit {
                    id: (n + 1) as u32,
                    x,
                    y,
                    hp: 6000,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK,
                })
                .collect(),
            alloc::vec![false; 63],
        );
        b.set_campaign(true);
        let mut g = Grid::default();
        g.resize(9, 7);
        assert!(b.bind_terrain(g));
        b.field_seed_bridges(&[(3, 3, 24, 0), (4, 3, 24, 0), (5, 3, 24, 0)], 1500);
        assert!(b.field_destroy_bridge_at(4, 3));
        assert_eq!(
            b.units.iter().map(|u| u.hp).collect::<Vec<_>>(),
            [6000, 0, 0, 0, 6000, 6000]
        );
        assert!(b.field.bridges.falls.is_empty());
    }

    #[test]
    fn early_loss_during_bridge_fall_does_not_repeat_touchdown_or_reserve_a_cell() {
        use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
        let mut b = Battle::new(
            3,
            1,
            alloc::vec![Unit {
                id: 5,
                x: 1,
                y: 0,
                hp: 100,
                side: SIDE_PLAYER,
                kind: KIND_TANK
            },],
            alloc::vec![false; 3],
        );
        b.set_campaign(true);
        assert!(b.field_add_bridge(1, 0, 24, 1500));
        assert!(b.set_loco_bridge(5, true));
        assert!(b.field_destroy_bridge_at(1, 0));
        assert_eq!(b.bridge_fall_height(5), Some(416));
        b.units[0].hp = 0;
        b.tick();
        assert_eq!(b.bridge_fall_height(5), None);
        assert!(b.field.bridges.falls.is_empty());
        assert_eq!(b.deck_mark(1, false), 0);
    }

    #[test]
    fn a_blocking_structure_prevents_restoring_a_missing_section() {
        use crate::battle::{SIDE_NEUTRAL, Unit};
        let mut b = crossing(true);
        assert!(b.field_destroy_bridge_at(4, 3));
        b.units[1] = Unit {
            id: 2,
            x: 4,
            y: 3,
            hp: 800,
            side: SIDE_NEUTRAL,
            kind: KIND_BASE,
        };
        b.rebuild_occupancy();
        assert!(!b.field_bridge_repairable(1, 3));
        assert_eq!(b.field_repair_bridge(1, 3, 1500), 0);
    }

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
