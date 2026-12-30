//! Tile occupancy: ordered multi-id ground stacks and infantry sub-cell slots.
//! Stack insert/remove preserve relative order (no swap-remove). Map stacks are sparse.

use alloc::vec;
use alloc::vec::Vec;

/// Infantry sub-cells used when spreading on a tile (baseline `Infantry.SUB_CELLS`).
pub const INFANTRY_SUB_CELLS: [u8; 3] = [2, 4, 3];

/// Theater occupation bit mask for terrain props on a tile.
pub struct OccupationBits;

impl OccupationBits {
    pub const ALL: u8 = 7;
    pub const RIGHT: u8 = 1;
    pub const LEFT: u8 = 2;
    pub const BOTTOM: u8 = 4;

    #[inline]
    pub fn normalize(bits: u8) -> u8 {
        // `(bits + 8 * abs(floor(bits/8))) % 8` → bits mod 8 in unsigned.
        bits % 8
    }

    /// Whether `sub_cell` is claimed by `bits` (baseline `testOccupationBit`).
    #[inline]
    pub fn test(sub_cell: u8, bits: u8) -> bool {
        match sub_cell {
            0 | 1 => true,
            2 => bits & Self::RIGHT != 0,
            3 => bits & Self::LEFT != 0,
            4 => bits & Self::BOTTOM != 0,
            _ => false,
        }
    }

    /// Sub-cells blocked by `bits` (All → 0..=4).
    pub fn occupied_sub_cells(bits: u8) -> SubCellList {
        let bits = Self::normalize(bits);
        if bits == Self::ALL {
            return SubCellList {
                buf: [0, 1, 2, 3, 4],
                len: 5,
            };
        }
        let mut buf = [0u8; 5];
        let mut len = 0u8;
        for sub in 0u8..=4 {
            if Self::test(sub, bits) {
                buf[len as usize] = sub;
                len = len.saturating_add(1);
            }
        }
        SubCellList { buf, len }
    }
}

/// Fixed stack of occupied sub-cell indices (no alloc).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubCellList {
    buf: [u8; 5],
    len: u8,
}

impl SubCellList {
    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..usize::from(self.len)]
    }

    #[inline]
    pub fn contains(&self, sub: u8) -> bool {
        self.as_slice().contains(&sub)
    }
}

/// Unique entity IDs in entry order for one occupied tile.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Occupants(Vec<u32>);

/// Shared empty stack for in-bounds sparse misses (never mutated).
static EMPTY_OCCUPANTS: Occupants = Occupants(Vec::new());

impl Occupants {
    /// Insert `id` if absent. Returns `true` only when membership changes.
    /// Duplicate insert leaves order unchanged.
    pub fn insert(&mut self, id: u32) -> bool {
        if self.0.contains(&id) {
            return false;
        }
        self.0.push(id);
        true
    }

    /// Remove `id` if present. Returns `true` only when membership changes.
    /// Remaining IDs keep their relative order (no `swap_remove`).
    pub fn remove(&mut self, id: u32) -> bool {
        let Some(index) = self.0.iter().position(|&existing| existing == id) else {
            return false;
        };
        self.0.remove(index);
        true
    }

    /// Borrow the current occupants in entry order.
    pub fn ids(&self) -> &[u32] {
        &self.0
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// Per-tile infantry sub-cell slots (`0` = empty, else unit id). Indices 0..=4.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SubCellSlots {
    slots: [u32; 5],
}

impl SubCellSlots {
    #[inline]
    pub fn get(&self, sub: u8) -> Option<u32> {
        let i = usize::from(sub);
        if i >= self.slots.len() {
            return None;
        }
        let id = self.slots[i];
        if id == 0 { None } else { Some(id) }
    }

    #[inline]
    pub fn is_free(&self, sub: u8) -> bool {
        let i = usize::from(sub);
        i < self.slots.len() && self.slots[i] == 0
    }

    /// Occupy `sub` with `id` (`id == 0` rejected). Returns false if taken by another.
    ///
    /// Same id may move between sub-cells on the tile: prior claims by `id` are
    /// released so a unit cannot seal two slots at once (stayers keep theirs).
    pub fn occupy(&mut self, sub: u8, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        let i = usize::from(sub);
        if i >= self.slots.len() {
            return false;
        }
        if self.slots[i] != 0 && self.slots[i] != id {
            return false;
        }
        for (j, slot) in self.slots.iter_mut().enumerate() {
            if j != i && *slot == id {
                *slot = 0;
            }
        }
        self.slots[i] = id;
        true
    }

    /// Clear `sub` if held by `id` (or any occupant when `id == 0`).
    pub fn release(&mut self, sub: u8, id: u32) -> bool {
        let i = usize::from(sub);
        if i >= self.slots.len() {
            return false;
        }
        if self.slots[i] == 0 {
            return false;
        }
        if id != 0 && self.slots[i] != id {
            return false;
        }
        self.slots[i] = 0;
        true
    }

    /// Release every slot held by `id`.
    pub fn release_id(&mut self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        let mut changed = false;
        for slot in &mut self.slots {
            if *slot == id {
                *slot = 0;
                changed = true;
            }
        }
        changed
    }

    /// True when another unit already holds `sub` (self id ignored).
    #[inline]
    pub fn blocks(&self, sub: u8, self_id: u32) -> bool {
        match self.get(sub) {
            None => false,
            Some(id) => id != self_id,
        }
    }

    #[inline]
    pub fn slots(&self) -> &[u32; 5] {
        &self.slots
    }

    /// Push every non-zero slot id into `out` (may contain duplicates if caller
    /// does not dedup; same id never occupies two slots under normal use).
    pub fn collect_into(&self, out: &mut Vec<u32>) {
        for &id in &self.slots {
            if id != 0 {
                out.push(id);
            }
        }
    }

    /// How many sub-cells are held (0..=5).
    #[inline]
    pub fn occupied_count(&self) -> u8 {
        let mut n = 0u8;
        for &id in &self.slots {
            if id != 0 {
                n = n.saturating_add(1);
            }
        }
        n
    }

    /// First free sub-cell: `preferred` if free, else baseline `INFANTRY_SUB_CELLS`,
    /// then center slots 0/1. Never returns a slot held by another id.
    pub fn pick_free(&self, preferred: u8) -> Option<u8> {
        if preferred <= 4 && self.is_free(preferred) {
            return Some(preferred);
        }
        INFANTRY_SUB_CELLS
            .into_iter()
            .chain([0, 1])
            .find(|&sub| self.is_free(sub))
    }

    /// A terrain object leaves only the unmasked infantry quadrants.
    pub fn pick_ground(&self, preferred: u8, object_mask: Option<u8>) -> Option<u8> {
        let Some(mask) = object_mask else {
            return self.pick_free(preferred);
        };
        core::iter::once(preferred)
            .chain(INFANTRY_SUB_CELLS)
            .find(|&s| (2..=4).contains(&s) && !OccupationBits::test(s, mask) && self.is_free(s))
    }
}

/// Ground / air layer selector for dynamic occupancy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Layer {
    Ground = 0,
    Air = 1,
}

/// Dense ground / air / bridge marks + per-cell infantry sub-slots.
/// Multi-id ground stacks are sparse and ordered by cell index.
///
/// High-bridge decks use [`TileMap::bridge`] so a unit on the span does not
/// seal the ground under the same cell (lower layer / 下层).
#[derive(Clone, Debug, Default)]
pub struct TileMap {
    width: u16,
    height: u16,
    /// Ground: unit id (0 = empty). Dynamic movers / structures share this layer.
    ground: Vec<u32>,
    /// Bridge deck: unit id (0 = empty). Only meaningful on high-bridge cells.
    bridge: Vec<u32>,
    /// Air: unit id (0 = empty).
    air: Vec<u32>,
    /// Infantry sub-cell slots per ground cell.
    sub: Vec<SubCellSlots>,
    /// Sparse multi-id ground stacks `(cell_index, occupants)`, ordered by cell.
    stacks: Vec<(usize, Occupants)>,
}

impl TileMap {
    pub fn resize(&mut self, width: u16, height: u16) {
        let n = usize::from(width).saturating_mul(usize::from(height));
        self.width = width;
        self.height = height;
        self.ground = vec![0; n];
        self.bridge = vec![0; n];
        self.air = vec![0; n];
        self.sub = vec![SubCellSlots::default(); n];
        self.stacks.clear();
    }

    #[inline]
    pub fn width(&self) -> u16 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u16 {
        self.height
    }

    #[inline]
    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= i32::from(self.width) || y >= i32::from(self.height) {
            return None;
        }
        Some((y as usize) * usize::from(self.width) + (x as usize))
    }

    #[inline]
    pub fn mark(&self, layer: Layer, x: i32, y: i32) -> u32 {
        let Some(i) = self.index(x, y) else {
            return 0;
        };
        match layer {
            Layer::Ground => self.ground[i],
            Layer::Air => self.air[i],
        }
    }

    /// Bridge-deck mark (0 = empty). Independent of ground so high-bridge
    /// traffic can coexist with the lower layer.
    #[inline]
    pub fn bridge_mark(&self, x: i32, y: i32) -> u32 {
        self.index(x, y).map(|i| self.bridge[i]).unwrap_or(0)
    }

    pub fn set_mark(&mut self, layer: Layer, x: i32, y: i32, id: u32) -> bool {
        let Some(i) = self.index(x, y) else {
            return false;
        };
        match layer {
            Layer::Ground => self.ground[i] = id,
            Layer::Air => self.air[i] = id,
        }
        true
    }

    pub fn set_bridge_mark(&mut self, x: i32, y: i32, id: u32) -> bool {
        let Some(i) = self.index(x, y) else {
            return false;
        };
        self.bridge[i] = id;
        true
    }

    /// Deck-aware block: bridge movers consult [`Self::bridge_mark`], others ground.
    #[inline]
    pub fn deck_blocked(&self, x: i32, y: i32, on_bridge: bool, self_id: u32) -> bool {
        let mark = if on_bridge {
            self.bridge_mark(x, y)
        } else {
            self.mark(Layer::Ground, x, y)
        };
        mark != 0 && mark != self_id
    }

    #[inline]
    pub fn sub_slots(&self, x: i32, y: i32) -> Option<&SubCellSlots> {
        self.index(x, y).map(|i| &self.sub[i])
    }

    #[inline]
    pub fn sub_slots_mut(&mut self, x: i32, y: i32) -> Option<&mut SubCellSlots> {
        let i = self.index(x, y)?;
        Some(&mut self.sub[i])
    }

    /// Same-layer block: empty or self id → free.
    #[inline]
    pub fn layer_blocked(&self, layer: Layer, x: i32, y: i32, self_id: u32) -> bool {
        let mark = self.mark(layer, x, y);
        mark != 0 && mark != self_id
    }

    /// Infantry: blocked only when the desired sub-cell is held by another unit.
    #[inline]
    pub fn infantry_blocked(&self, x: i32, y: i32, sub: u8, self_id: u32) -> bool {
        self.sub_slots(x, y).is_some_and(|s| s.blocks(sub, self_id))
    }

    /// Append every infantry id currently holding a sub-cell on `(x, y)`.
    pub fn collect_sub_ids(&self, x: i32, y: i32, out: &mut Vec<u32>) {
        if let Some(slots) = self.sub_slots(x, y) {
            slots.collect_into(out);
        }
    }

    pub fn stack(&self, x: i32, y: i32) -> Option<&Occupants> {
        let i = self.index(x, y)?;
        Some(
            match self.stacks.binary_search_by_key(&i, |(cell, _)| *cell) {
                Ok(pos) => &self.stacks[pos].1,
                Err(_) => &EMPTY_OCCUPANTS,
            },
        )
    }

    pub fn stack_mut(&mut self, x: i32, y: i32) -> Option<&mut Occupants> {
        let i = self.index(x, y)?;
        match self.stacks.binary_search_by_key(&i, |(cell, _)| *cell) {
            Ok(pos) => Some(&mut self.stacks[pos].1),
            Err(pos) => {
                self.stacks.insert(pos, (i, Occupants::default()));
                Some(&mut self.stacks[pos].1)
            }
        }
    }

    /// Clear all marks / slots / stacks (keeps capacity).
    pub fn clear_dynamic(&mut self) {
        self.ground.fill(0);
        self.bridge.fill(0);
        self.air.fill(0);
        self.sub.fill(SubCellSlots::default());
        self.stacks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn occupy_rejects_overwrite_of_stayer() {
        let mut slots = SubCellSlots::default();
        assert!(slots.occupy(2, 10));
        assert!(!slots.occupy(2, 11), "must not cover stayer");
        assert_eq!(slots.get(2), Some(10));
        assert!(slots.occupy(4, 11));
        assert_eq!(slots.occupied_count(), 2);
    }

    #[test]
    fn release_id_clears_only_that_unit() {
        let mut slots = SubCellSlots::default();
        assert!(slots.occupy(2, 10));
        assert!(slots.occupy(4, 11));
        assert!(slots.release_id(10));
        assert!(slots.is_free(2));
        assert_eq!(slots.get(4), Some(11), "stayer must remain");
        assert!(!slots.release_id(10), "no leftover claim");
    }

    #[test]
    fn pick_free_follows_baseline_order_without_stealing() {
        let mut slots = SubCellSlots::default();
        assert_eq!(slots.pick_free(4), Some(4));
        assert!(slots.occupy(4, 1));
        assert_eq!(slots.pick_free(4), Some(2));
        assert!(slots.occupy(2, 2));
        assert_eq!(slots.pick_free(4), Some(3));
        assert!(slots.occupy(3, 3));
        assert_eq!(slots.pick_free(4), Some(0));
    }

    #[test]
    fn tile_map_collect_sub_ids_returns_all() {
        let mut map = TileMap::default();
        map.resize(2, 1);
        let slots = map.sub_slots_mut(0, 0).unwrap();
        assert!(slots.occupy(2, 7));
        assert!(slots.occupy(4, 8));
        assert!(slots.occupy(3, 9));
        let mut out = Vec::new();
        map.collect_sub_ids(0, 0, &mut out);
        out.sort_unstable();
        assert_eq!(out, [7, 8, 9]);
    }

    #[test]
    fn sparse_stacks_bounds_empty_reads_and_order() {
        let mut map = TileMap::default();
        map.resize(4, 3);
        assert!(map.stack(-1, 0).is_none());
        assert!(map.stack(4, 0).is_none());
        assert!(map.stack_mut(0, 3).is_none());
        assert!(map.stack(1, 1).unwrap().is_empty());
        assert!(map.stacks.is_empty(), "empty reads must not allocate rows");

        assert!(map.stack_mut(3, 2).unwrap().insert(30));
        assert!(map.stack_mut(0, 0).unwrap().insert(1));
        assert!(map.stack_mut(2, 1).unwrap().insert(10));
        assert!(map.stack_mut(2, 1).unwrap().insert(20));
        assert!(!map.stack_mut(2, 1).unwrap().insert(10));
        assert_eq!(map.stack(2, 1).unwrap().ids(), &[10, 20]);
        assert!(map.stack_mut(2, 1).unwrap().remove(10));
        assert_eq!(map.stack(2, 1).unwrap().ids(), &[20]);

        let cells: Vec<_> = map.stacks.iter().map(|(c, _)| *c).collect();
        assert_eq!(cells, [0, 4 + 2, 2 * 4 + 3]);
        assert!(map.stack(1, 0).unwrap().is_empty());
    }

    #[test]
    fn sparse_stacks_clear_and_layers_untouched() {
        let mut map = TileMap::default();
        map.resize(2, 2);
        assert!(map.set_mark(Layer::Ground, 0, 0, 7));
        assert!(map.set_mark(Layer::Air, 1, 1, 9));
        assert!(map.set_bridge_mark(0, 1, 5));
        assert!(map.stack_mut(1, 0).unwrap().insert(3));
        map.clear_dynamic();
        assert!(map.stacks.is_empty());
        assert!(map.stack(1, 0).unwrap().is_empty());
        assert_eq!(map.mark(Layer::Ground, 0, 0), 0);
        assert_eq!(map.mark(Layer::Air, 1, 1), 0);
        assert_eq!(map.bridge_mark(0, 1), 0);
        assert!(map.set_mark(Layer::Ground, 0, 0, 1));
        assert!(map.set_mark(Layer::Air, 0, 0, 2));
        assert!(map.layer_blocked(Layer::Ground, 0, 0, 99));
        assert!(!map.layer_blocked(Layer::Air, 0, 0, 2));
    }
}
