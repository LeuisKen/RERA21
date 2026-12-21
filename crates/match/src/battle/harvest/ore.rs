//! Map ore stockpile, gem tagging, growth pulses, and multi-resource pricing.
//!
//! JSON start cells store legacy credit/unit amounts. Map overlays store gather
//! *actions* as `overlay_data + 1` with per-cell prices. Native maps bind
//! species and surfaces. Unbound scenarios retain their simple growth pulse.

use std::collections::{BTreeMap, BTreeSet};

use super::super::Battle;

/// Classic growth pulse (TiberiumGrowthTrait / 15 tps × 20 s).
pub(super) const GROWTH_INTERVAL: u32 = 300;
/// Overlay bail cap (TiberiumTrait.maxBails); actions = data + 1 ≤ this.
pub(super) const MAX_ACTIONS: i32 = 12;

/// Resource class for portion accounting (Riparius/Ore vs Cruentus/Gems).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum ResourceKind {
    Ore = 0,
    Gem = 1,
}

/// Cardinal neighbors for growth (N, E, S, W).
const NEIGHBORS: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

/// Ore / gem field owned by [`super::Harvest`].
#[derive(Clone, Debug, Default)]
pub(super) struct OreField {
    /// Cell reserves. JSON keeps credit amounts; map cells store actions.
    pub ore: BTreeMap<(i32, i32), i32>,
    /// Gem cells that still had stock when tagged.
    pub gems: BTreeSet<(i32, i32)>,
    /// Cells whose stock reached zero.
    pub depleted: BTreeSet<(i32, i32)>,
    /// Per-portion credit price for map-bound overlays only.
    pub map_prices: BTreeMap<(i32, i32), u32>,
    /// Dirty map-ore draw updates `(x, y, variant, Some(data)|None)`.
    pub dirty: Vec<(i32, i32, Option<u8>, Option<u8>)>,
    /// Campaign / map growth gates (actions 85/86 rewrite these).
    pub minerals: Option<Box<super::minerals::Field>>,
    pub tiberium_growth: bool,
    pub vein_growth: bool,
    /// Last tick a growth pulse ran (dedupe same-tick double calls).
    last_growth_tick: u32,
}

impl OreField {
    /// Build from start payload `ore: [[x, y, amount], ...]`.
    pub(super) fn from_start(rows: &[[i32; 3]]) -> Self {
        let mut field = Self::default();
        // Skirmish maps grow by default; campaign scripts may clear the flags.
        field.tiberium_growth = true;
        field.vein_growth = false;
        for row in rows {
            let x = row[0];
            let y = row[1];
            let amount = row[2];
            if amount <= 0 {
                continue;
            }
            let entry = field.ore.entry((x, y)).or_insert(0);
            *entry = entry.saturating_add(amount);
        }
        field
    }

    /// Tag gem cells that currently hold stock; others are ignored.
    pub(super) fn with_gems(mut self, cells: &[[i32; 2]]) -> Self {
        self.mark_gems(cells);
        self
    }

    pub(super) fn mark_gems(&mut self, cells: &[[i32; 2]]) {
        for cell in cells {
            let key = (cell[0], cell[1]);
            if self.ore.get(&key).copied().unwrap_or(0) > 0 {
                self.gems.insert(key);
            }
        }
    }

    pub(super) fn set_growth_flags(&mut self, tiberium: bool, vein: bool) {
        self.tiberium_growth = tiberium;
        self.vein_growth = vein;
    }

    /// Replace the entire map-bound overlay set. Clears prior map cells first.
    /// Prefer [`Self::refresh_map_ore`] for single-cell / incremental main-loop updates.
    pub(super) fn set_map_ore(&mut self, cells: &[[i32; 4]]) {
        let old_keys: Vec<(i32, i32)> = self.map_prices.keys().copied().collect();
        for key in old_keys {
            self.ore.remove(&key);
            self.gems.remove(&key);
            self.depleted.remove(&key);
        }
        self.map_prices.clear();
        for row in cells {
            self.upsert_map_cell(row[0], row[1], row[2], row[3], false);
        }
    }

    /// Incremental map-ore upsert for the session main loop.
    /// Updates only the listed cells; never clears unrelated map stock / prices / gems.
    /// Each row is `[rx, ry, data, price_per_portion]` (`data` = overlay frame = actions − 1).
    pub(super) fn refresh_map_ore(&mut self, cells: &[[i32; 4]]) {
        for row in cells {
            self.upsert_map_cell(row[0], row[1], row[2], row[3], true);
        }
    }

    /// Clear one map-bound cell without touching neighbors. Emits a dirty hide.
    pub(super) fn clear_map_ore_at(&mut self, x: i32, y: i32) {
        let key = (x, y);
        if !self.map_prices.contains_key(&key) && !self.ore.contains_key(&key) {
            return;
        }
        self.ore.remove(&key);
        self.map_prices.remove(&key);
        self.gems.remove(&key);
        self.depleted.insert(key);
        self.dirty.push((x, y, self.variant((x, y)), None));
    }

    fn upsert_map_cell(&mut self, x: i32, y: i32, data: i32, price: i32, emit_dirty: bool) {
        let key = (x, y);
        let actions = data.saturating_add(1);
        if actions <= 0 {
            self.ore.remove(&key);
            self.map_prices.remove(&key);
            self.gems.remove(&key);
            self.depleted.insert(key);
            if emit_dirty {
                self.dirty.push((x, y, self.variant((x, y)), None));
            }
            return;
        }
        self.ore.insert(key, actions);
        self.map_prices.insert(key, price.max(0) as u32);
        self.depleted.remove(&key);
        if emit_dirty {
            let frame = u8::try_from(data.max(0) as u32).unwrap_or(u8::MAX);
            self.dirty.push((x, y, self.variant((x, y)), Some(frame)));
        }
    }

    pub(super) fn drain_updates(&mut self, mut apply: impl FnMut(i32, i32, Option<u8>)) {
        for (x, y, _, frame) in self.dirty.drain(..) {
            apply(x, y, frame);
        }
    }

    pub(super) fn depleted_list(&self) -> Vec<[i32; 2]> {
        self.depleted.iter().map(|&(x, y)| [x, y]).collect()
    }

    pub(super) fn kind_at(&self, pos: (i32, i32)) -> ResourceKind {
        if self.gems.contains(&pos) {
            ResourceKind::Gem
        } else {
            ResourceKind::Ore
        }
    }

    pub(super) fn cell_price(&self, ore_value: u32, gem_value: u32, pos: (i32, i32)) -> u32 {
        if let Some(p) = self.map_prices.get(&pos).copied() {
            return p;
        }
        match self.kind_at(pos) {
            ResourceKind::Gem => gem_value,
            ResourceKind::Ore => ore_value,
        }
    }

    pub(super) fn stock(&self, pos: (i32, i32)) -> i32 {
        self.ore.get(&pos).copied().unwrap_or(0)
    }

    /// Search populated columns from the center out. A closer eligible ring
    /// narrows both axes, so a sparse patch never requires a whole-field scan.
    pub(super) fn scan(
        &self,
        (x, y): (i32, i32),
        radius: u16,
        exclude: Option<(i32, i32)>,
        mut accessible: impl FnMut(i32, i32) -> bool,
    ) -> Option<(i32, i32)> {
        use std::cmp::Reverse;

        if exclude != Some((x, y)) && self.stock((x, y)) > 0 {
            return Some((x, y));
        }
        let mut limit = i32::from(radius) - 1;
        if limit < 1 || self.ore.is_empty() {
            return None;
        }
        let mut best = None;
        for offset in 0..=limit {
            if offset > limit {
                break;
            }
            for dx in [-offset, offset] {
                let Some(col) = x.checked_add(dx) else { continue };
                let bottom = (col, y.saturating_sub(limit));
                let top = (col, y.saturating_add(limit));
                for (&pos, &amount) in self.ore.range(bottom..=top) {
                    let dy = pos.1 - y;
                    let ring = offset.max(dy.abs());
                    if ring > limit || amount <= 0 || Some(pos) == exclude {
                        continue;
                    }

                    // Each ring visits top, bottom, left, right at each offset.
                    // A corner belongs to two edges: take its first visit.
                    let horizontal = (dx, if dy < 0 { 0 } else { 1 });
                    let vertical = (dy, if dx < 0 { 2 } else { 3 });
                    let order = if offset < ring {
                        horizontal
                    } else if dy.abs() < ring {
                        vertical
                    } else {
                        horizontal.min(vertical)
                    };
                    // Overlay stock counts actions. Unpriced stock is already
                    // denominated in credits.
                    let price = self.map_prices.get(&pos).copied().unwrap_or(1);
                    let value = u64::from(price) * amount as u64;
                    let rank = (ring, Reverse(value), order);
                    if best.is_none_or(|(previous, _)| rank < previous) && accessible(col, pos.1) {
                        best = Some((rank, pos));
                        limit = ring;
                    }
                }
                if offset == 0 {
                    break;
                }
            }
        }
        best.map(|(_, pos)| pos)
    }

    /// Consume one map-bound gather action. Returns `(loaded_portion, left_actions)`.
    /// `loaded` is false on the final clear tick (actions was 1).
    pub(super) fn take_map_action(&mut self, battle: &mut Battle, pos: (i32, i32)) -> Option<(bool, i32)> {
        let actions = self.stock(pos);
        if actions <= 0 {
            return None;
        }
        let load = actions > 1;
        let left = actions - 1;
        if left <= 0 {
            self.ore.remove(&pos);
            self.depleted.insert(pos);
            self.map_prices.remove(&pos);
            self.gems.remove(&pos);
            self.dirty.push((pos.0, pos.1, self.variant(pos), None));
        } else {
            self.ore.insert(pos, left);
            let frame = u8::try_from(left - 1).unwrap_or(u8::MAX);
            self.dirty.push((pos.0, pos.1, self.variant(pos), Some(frame)));
        }
        if left == 0 {
            self.reseed_neighbors(battle, pos);
        }
        Some((load, left))
    }

    /// Legacy / profiled non-map take of `amount` stock units (credits or portions).
    pub(super) fn take_stock(&mut self, pos: (i32, i32), amount: i32) -> i32 {
        let stock = self.stock(pos);
        if stock <= 0 || amount <= 0 {
            return 0;
        }
        let take = amount.min(stock);
        let left = stock - take;
        if left <= 0 {
            self.ore.remove(&pos);
            self.depleted.insert(pos);
            self.gems.remove(&pos);
        } else {
            self.ore.insert(pos, left);
        }
        take
    }

    /// Growth pulse: one successful neighbor stack or sprout per stocked source.
    /// `interval` is [`Rules::mineral_growth_interval`] (Riparius.Growth / GrowthRate / 300).
    pub(super) fn tick_growth(&mut self, b: &Battle, tick: u32, interval: u32) {
        let pulse = interval.max(1);
        if tick == self.last_growth_tick || tick % pulse != 0 {
            return;
        }
        self.last_growth_tick = tick;
        if !self.tiberium_growth && !self.vein_growth {
            return;
        }
        // Snapshot sources so inserts this pulse do not re-enter the loop.
        // filter receives `&Item` so the value binding is `&&i32`; compare via body deref.
        let sources: Vec<(i32, i32, bool)> = self
            .ore
            .iter()
            .filter(|(_, amount)| **amount > 0)
            .map(|(&pos, _)| (pos.0, pos.1, self.gems.contains(&pos)))
            .collect();
        if self.tiberium_growth {
            for (x, y, is_gem) in sources.iter().copied() {
                let _ = self.grow_from(b, x, y, is_gem);
            }
        }
        // Vein growth shares the same overlay store in this port; when enabled,
        // non-gem cells may also sprout onto empty neighbors (no separate vein map).
        if self.vein_growth {
            for (x, y, is_gem) in sources {
                if is_gem {
                    continue;
                }
                let _ = self.grow_from(b, x, y, false);
            }
        }
    }

    /// Try one growth step from `(x,y)`. Prefers stacking an under-cap neighbor,
    /// else sprouts a fresh cell with 1 action (frame 0).
    fn grow_from(&mut self, b: &Battle, x: i32, y: i32, is_gem: bool) -> bool {
        for (dx, dy) in NEIGHBORS {
            let nx = x.saturating_add(dx);
            let ny = y.saturating_add(dy);
            if !b.power_in_bounds(nx, ny) {
                continue;
            }
            let key = (nx, ny);
            if let Some(&actions) = self.ore.get(&key) {
                if actions > 0 && actions < MAX_ACTIONS {
                    let next = actions + 1;
                    self.ore.insert(key, next);
                    self.depleted.remove(&key);
                    if self.map_prices.contains_key(&key) {
                        let frame = u8::try_from(next - 1).unwrap_or(u8::MAX);
                        self.dirty.push((nx, ny, None, Some(frame)));
                    }
                    return true;
                }
                continue;
            }
            // Empty cell: must be placeable ground (no structure footprint).
            if !b.can_place(nx, ny, 1, 1) {
                continue;
            }
            // Sprout: one action (data 0). Inherit gem tag / map price from source.
            self.ore.insert(key, 1);
            self.depleted.remove(&key);
            if is_gem {
                self.gems.insert(key);
            }
            if let Some(price) = self.map_prices.get(&(x, y)).copied() {
                self.map_prices.insert(key, price);
                self.dirty.push((nx, ny, None, Some(0)));
            }
            return true;
        }
        false
    }
}
