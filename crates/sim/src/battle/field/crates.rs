//! Powerup crates: spawn, regen expiry, pickup, and grant hooks.
//!
//! Baseline: `CrateGeneratorTrait` + `CreateCrateExecutor` + `PowerupType`.
//! Grant side-effects that need rules / economy / shroud are reported as
//! [`CrateGrant`] events for the match binder; sim applies HP / local bonuses.

use alloc::{collections::BTreeMap, vec::Vec};

use super::super::{
    Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, MOBILITY_LAND,
};
use crate::map::terrain::{LandKind, SpeedClass};

/// Default invulnerability window when CombatDamage.IronCurtainDuration is absent.
const DEFAULT_INVULN_TICKS: u32 = 750;
/// Money crate credit jitter: milliscale factor in `[550, 1450]`.
const MONEY_FACTOR_MIN: u32 = 550;
const MONEY_FACTOR_SPAN: u32 = 901;
/// Baseline `chooseRandomTile` retry cap before empty-tile fallback.
const PLACE_ATTEMPTS: u32 = 100;
/// Mission `CreateCrateExecutor` radial search (`spawnCrateAt` / `spawnRandomCrateAt` radius).
const SCRIPT_CRATE_RADIUS: i32 = 3;

/// Powerup kinds (aligned with baseline `PowerupType` discriminant order).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PowerupKind {
    Armor = 0,
    Firepower = 1,
    HealBase = 2,
    Money = 3,
    Reveal = 4,
    Speed = 5,
    Veteran = 6,
    Unit = 7,
    Invulnerability = 8,
    IonStorm = 9,
    Gas = 10,
    Tiberium = 11,
    Pod = 12,
    Cloak = 13,
    Darkness = 14,
    Explosion = 15,
    Icbm = 16,
    Napalm = 17,
    Squad = 18,
}

impl PowerupKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Armor),
            1 => Some(Self::Firepower),
            2 => Some(Self::HealBase),
            3 => Some(Self::Money),
            4 => Some(Self::Reveal),
            5 => Some(Self::Speed),
            6 => Some(Self::Veteran),
            7 => Some(Self::Unit),
            8 => Some(Self::Invulnerability),
            9 => Some(Self::IonStorm),
            10 => Some(Self::Gas),
            11 => Some(Self::Tiberium),
            12 => Some(Self::Pod),
            13 => Some(Self::Cloak),
            14 => Some(Self::Darkness),
            15 => Some(Self::Explosion),
            16 => Some(Self::Icbm),
            17 => Some(Self::Napalm),
            18 => Some(Self::Squad),
            _ => None,
        }
    }

    /// Types the baseline generator refuses to spawn randomly.
    pub fn unsupported(self) -> bool {
        matches!(
            self,
            Self::IonStorm | Self::Gas | Self::Pod | Self::Squad
        )
    }
}

/// One weighted powerup row from `[Powerups]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PowerupWeight {
    pub kind: PowerupKind,
    pub shares: u16,
    pub water_ok: bool,
    /// Integer data payload (credits / levels / damage / multipliers ×1000).
    pub data: i32,
}

/// Crate rules from `[CrateRules]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrateRules {
    pub minimum: u8,
    pub maximum: u8,
    pub radius: u8,
    /// Regen minutes; ticks = `900 * regen * factor_1000 / 1000`.
    pub regen: u8,
    pub free_mcv: bool,
}

impl Default for CrateRules {
    fn default() -> Self {
        Self {
            minimum: 1,
            maximum: 255,
            radius: 3,
            regen: 3,
            free_mcv: true,
        }
    }
}

/// One live crate on the map.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldCrate {
    pub fixed_credits: Option<i32>,
    pub x: i16,
    pub y: i16,
    pub kind: PowerupKind,
    pub data: i32,
    pub water: bool,
    /// `u32::MAX` = permanent (mission-spawned).
    pub ticks_left: u32,
}

/// Grant outcome drained by match for economy / shroud / superweapons.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrateGrant {
    pub picker: u32,
    pub side: u8,
    pub kind: PowerupKind,
    pub data: i32,
    pub x: i16,
    pub y: i16,
}

/// Per-unit crate bonus multipliers (×1000; 1000 = 1.0).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrateBonuses {
    pub id: u32,
    pub armor_1000: u16,
    pub firepower_1000: u16,
    pub speed_1000: u16,
}

impl Default for CrateBonuses {
    fn default() -> Self {
        Self {
            id: 0,
            armor_1000: 1000,
            firepower_1000: 1000,
            speed_1000: 1000,
        }
    }
}

/// Crate subsystem owned by [`super::Field`].
pub(super) struct Crates {
    pub rules: CrateRules,
    weights: Vec<PowerupWeight>,
    crates: Vec<FieldCrate>,
    by_cell: BTreeMap<(i16, i16), usize>,
    grants: Vec<CrateGrant>,
    /// Human player count used for `minCrates`.
    humans: u8,
    random_spawn: bool,
    /// Deterministic LCG state for spawn / grant jitter.
    rng: u32,
    /// Invulnerability window (IronCurtainDuration ticks).
    invuln_ticks: u32,
    /// Scratch unit ids in crate radius.
    scratch: Vec<u32>,
}

impl Default for Crates {
    fn default() -> Self {
        Self {
            rules: CrateRules::default(),
            weights: Vec::new(),
            crates: Vec::new(),
            by_cell: BTreeMap::new(),
            grants: Vec::new(),
            humans: 1,
            random_spawn: false,
            rng: 0xC7A7E_u32,
            invuln_ticks: DEFAULT_INVULN_TICKS,
            scratch: Vec::new(),
        }
    }
}

impl Crates {
    pub(super) fn clear(&mut self) {
        self.crates.clear();
        self.by_cell.clear();
        self.grants.clear();
        self.scratch.clear();
    }

    pub(super) fn set_rules(&mut self, rules: CrateRules) {
        self.rules = rules;
    }

    pub(super) fn set_weights(&mut self, weights: &[PowerupWeight]) {
        self.weights.clear();
        for w in weights {
            if w.shares > 0 && !w.kind.unsupported() {
                self.weights.push(*w);
            }
        }
    }

    pub(super) fn configure(&mut self, humans: u8, random_spawn: bool, seed: u32) {
        self.humans = humans.max(1);
        self.random_spawn = random_spawn;
        self.rng = seed | 1;
    }

    pub(super) fn set_invuln_ticks(&mut self, ticks: u32) {
        self.invuln_ticks = ticks.max(1);
    }

    pub(super) fn crates(&self) -> &[FieldCrate] {
        &self.crates
    }

    pub(super) fn min_crates(&self) -> usize {
        // Normally one per human, within the authored global bounds.
        usize::from(self.humans.max(self.rules.minimum).min(self.rules.maximum))
    }

    fn next_rand(&mut self, max: u32) -> u32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        if max == 0 {
            0
        } else {
            x % max
        }
    }

    fn choose_powerup(&mut self, water: bool) -> Option<PowerupWeight> {
        let total: u64 = self
            .weights
            .iter()
            .filter(|w| !water || w.water_ok)
            .map(|w| u64::from(w.shares))
            .sum();
        if total == 0 {
            return None;
        }
        let mut roll = if let Ok(bound) = u32::try_from(total) {
            u64::from(self.next_rand(bound))
        } else {
            let high = u64::from(self.next_rand(u32::MAX));
            ((high << 32) | u64::from(self.next_rand(u32::MAX))) % total
        };
        for w in &self.weights {
            if water && !w.water_ok {
                continue;
            }
            if roll < u64::from(w.shares) {
                return Some(*w);
            }
            roll -= u64::from(w.shares);
        }
        self.weights.first().copied()
    }

    pub(super) fn spawn_at(
        &mut self,
        x: i32,
        y: i32,
        kind: PowerupKind,
        data: i32,
        water: bool,
        regen: bool,
    ) -> bool {
        if self.crates.len() >= usize::from(self.rules.maximum) {
            return false;
        }
        let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) else {
            return false;
        };
        if self.by_cell.contains_key(&(x, y)) {
            return false;
        }
        let ticks_left = if regen {
            let factor_1000 = 500 + self.next_rand(1500);
            let regen = u32::from(self.rules.regen).max(1);
            // 60 * regen * BASE_TICKS * factor = 900 * regen * factor_1000 / 1000
            (900u32.saturating_mul(regen).saturating_mul(factor_1000)) / 1000
        } else {
            u32::MAX
        };
        self.by_cell.insert((x, y), self.crates.len());
        self.crates.push(FieldCrate {
            fixed_credits: None,
            x,
            y,
            kind,
            data,
            water,
            ticks_left,
        });
        true
    }

    pub(super) fn spawn_random_at(&mut self, x: i32, y: i32, water: bool, regen: bool) -> bool {
        let Some(w) = self.choose_powerup(water) else {
            return false;
        };
        self.spawn_at(x, y, w.kind, w.data, water, regen)
    }

    fn index_at(&self, x: i32, y: i32) -> Option<usize> {
        let cell = (i16::try_from(x).ok()?, i16::try_from(y).ok()?);
        self.by_cell.get(&cell).copied()
    }

    pub(super) fn peek(&self, x: i32, y: i32) -> Option<PowerupKind> {
        Some(self.crates[self.index_at(x, y)?].kind)
    }

    fn remove(&mut self, index: usize) -> FieldCrate {
        let row = self.crates.swap_remove(index);
        self.by_cell.remove(&(row.x, row.y));
        if let Some(last) = self.crates.get(index) {
            self.by_cell.insert((last.x, last.y), index);
        }
        row
    }

    pub(super) fn take_at(&mut self, x: i32, y: i32) -> Option<FieldCrate> {
        let index = self.index_at(x, y)?;
        Some(self.remove(index))
    }

    pub(super) fn drain_grants(&mut self, out: &mut Vec<CrateGrant>) {
        out.append(&mut self.grants);
    }

}

impl Battle {
    /// A map overlay retains its exact cell even when another object starts there.
    pub fn field_seed_crate(
        &mut self,
        x: i32,
        y: i32,
        kind: Option<PowerupKind>,
        water: bool,
        fixed_credits: Option<i32>,
    ) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let state = &mut self.field.crates;
        let Some(kind) = kind else {
            return state.spawn_random_at(x, y, water, false);
        };
        let data = state.weights.iter().find(|w| w.kind == kind).map_or(0, |w| w.data);
        if !state.spawn_at(x, y, kind, data, water, false) {
            return false;
        }
        if let Some(row) = state.crates.last_mut() {
            row.fixed_credits = fixed_credits;
        }
        true
    }

    /// Bind crate rules / human count / random regen seed.
    pub fn field_configure_crates(
        &mut self,
        rules: CrateRules,
        humans: u8,
        random_spawn: bool,
        seed: u32,
    ) {
        self.field.crates.set_rules(rules);
        self.field.crates.configure(humans, random_spawn, seed);
    }

    /// Invulnerability crate window (CombatDamage.IronCurtainDuration ticks).
    pub fn field_set_invuln_ticks(&mut self, ticks: u32) {
        self.field.crates.set_invuln_ticks(ticks);
    }

    /// Replace powerup weight table (shares ≤ 0 or unsupported kinds dropped).
    pub fn field_set_powerups(&mut self, weights: &[PowerupWeight]) {
        self.field.crates.set_weights(weights);
    }

    /// Mission / trigger spawn at a cell. `regen` arms expiry when random crates on.
    ///
    /// Keeps the scripted fixed-point entry: tries `(x,y)` first, then a radius-3
    /// ring search matching baseline `CreateCrateExecutor` → `spawnCrateAt`.
    pub fn field_spawn_crate(
        &mut self,
        x: i32,
        y: i32,
        kind: PowerupKind,
        data: i32,
        water: bool,
        regen: bool,
    ) -> bool {
        let Some((sx, sy)) = self.resolve_crate_tile(x, y, SCRIPT_CRATE_RADIUS) else {
            return false;
        };
        let water = if sx == x && sy == y {
            water
        } else {
            self.terrain_cell_is_water(sx, sy)
        };
        self.field
            .crates
            .spawn_at(sx, sy, kind, data, water, regen)
    }

    /// Spawn a weighted random crate (optional). Same placement gate + radius-3
    /// fallback as [`Battle::field_spawn_crate`].
    pub fn field_spawn_random_crate(&mut self, x: i32, y: i32, water: bool, regen: bool) -> bool {
        let Some((sx, sy)) = self.resolve_crate_tile(x, y, SCRIPT_CRATE_RADIUS) else {
            return false;
        };
        let water = if sx == x && sy == y {
            water
        } else {
            self.terrain_cell_is_water(sx, sy)
        };
        self.field.crates.spawn_random_at(sx, sy, water, regen)
    }

    /// Living crates (for HUD / pickup probes).
    pub fn field_crates(&self) -> &[FieldCrate] {
        self.field.crates.crates()
    }

    /// Peek powerup kind without picking up.
    pub fn field_peek_crate(&self, x: i32, y: i32) -> Option<PowerupKind> {
        self.field.crates.peek(x, y)
    }

    /// Crate armor/firepower/speed multipliers for a unit (×1000).
    pub fn field_crate_bonuses(&self, id: u32) -> CrateBonuses {
        let bonus = self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .map(|row| row.crate_bonus)
            .unwrap_or_default();
        CrateBonuses { id, ..bonus }
    }

    /// Drain grant events since last drain (match economy / shroud / SW).
    pub fn field_drain_crate_grants(&mut self, out: &mut Vec<CrateGrant>) {
        self.field.crates.drain_grants(out);
    }

    /// Pickup by living unit standing on the crate cell.
    pub fn field_pickup_crate(&mut self, picker: u32) -> Option<PowerupKind> {
        let Some(ui) = self.index_of(picker) else {
            return None;
        };
        if self.units[ui].hp <= 0 {
            return None;
        }
        self.pickup_at(ui, self.units[ui].x, self.units[ui].y)
    }

    /// A vehicle reward claims the destination before the collector leaves its
    /// current cell. Other movers wait for the same placement decision.
    pub(in crate::battle) fn reserve_vehicle_reward(&mut self, ui: usize, x: i32, y: i32) -> bool {
        let state = &self.field.crates;
        if state.grants.iter().any(|g| {
            g.kind == PowerupKind::Unit && (i32::from(g.x), i32::from(g.y)) == (x, y)
        }) {
            return true;
        }
        !state.crates.is_empty() && state.peek(x, y) == Some(PowerupKind::Unit)
            && self.pickup_at(ui, x, y).is_some()
    }

    fn pickup_at(&mut self, ui: usize, x: i32, y: i32) -> Option<PowerupKind> {
        let crate_row = self.field.crates.take_at(x, y)?;
        let mut collector = self.units[ui];
        collector.x = x;
        collector.y = y;
        let granted = self.grant_powerup(collector.id, collector.side, &crate_row);
        if let Some(kind) = granted && kind != PowerupKind::Unit {
            self.emit_visual_at(collector, false, super::super::CombatVisualKind::CratePickup(kind));
        }
        // Respawn random crate when the generator is live.
        if self.field.crates.random_spawn {
            let _ = self.try_spawn_random_fill();
        }
        granted
    }

    /// Expire / refill crates. Call once per tick from [`Battle::tick_field`].
    pub(super) fn tick_crates(&mut self) {
        let mut i = 0;
        while i < self.field.crates.crates.len() {
            if self.field.crates.crates[i].ticks_left == u32::MAX {
                i += 1;
                continue;
            }
            if self.field.crates.crates[i].ticks_left > 0 {
                self.field.crates.crates[i].ticks_left -= 1;
            }
            if self.field.crates.crates[i].ticks_left == 0 {
                self.field.crates.remove(i);
            } else {
                i += 1;
            }
        }
        if self.field.crates.random_spawn {
            let _ = self.try_spawn_random_fill();
        }
        // Auto-pickup: per crate cell occupancy (no crates×army secondary scan).
        // Stable order: crates in table order; picker = lowest living non-base id on cell.
        let mut pickers = core::mem::take(&mut self.field.crates.scratch);
        pickers.clear();
        let mut cell_buf = core::mem::take(&mut self.field.cell_scratch);
        let crate_n = self.field.crates.crates.len();
        for ci in 0..crate_n {
            let (cx, cy) = (
                i32::from(self.field.crates.crates[ci].x),
                i32::from(self.field.crates.crates[ci].y),
            );
            self.collect_ground_at_cell(cx, cy, &mut cell_buf);
            let mut best: Option<u32> = None;
            for &id in &cell_buf {
                let Some(ui) = self.index_of(id) else {
                    continue;
                };
                if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some(b) => id < b,
                };
                if better {
                    best = Some(id);
                }
            }
            if let Some(id) = best {
                if !pickers.contains(&id) {
                    pickers.push(id);
                }
            }
        }
        self.field.cell_scratch = cell_buf;
        for &id in &pickers {
            let _ = self.field_pickup_crate(id);
        }
        pickers.clear();
        self.field.crates.scratch = pickers;
    }

    fn try_spawn_random_fill(&mut self) -> u32 {
        let need = self
            .field
            .crates
            .min_crates()
            .saturating_sub(self.field.crates.crates.len());
        if need == 0 || self.field.crates.weights.is_empty() {
            return 0;
        }
        let mut spawned = 0u32;
        for _ in 0..need {
            let Some((x, y, water)) = self.pick_crate_tile() else {
                // The exhaustive placement fallback found no usable tile.
                break;
            };
            if self.field.crates.spawn_random_at(x, y, water, true) {
                spawned = spawned.saturating_add(1);
            }
        }
        spawned
    }

    fn pick_crate_tile(&mut self) -> Option<(i32, i32, bool)> {
        // Baseline chooseRandomTile: up to 100 random tries, then empty-tile pool.
        let w = self.width.max(0) as u32;
        let h = self.height.max(0) as u32;
        if w == 0 || h == 0 {
            return None;
        }
        for _ in 0..PLACE_ATTEMPTS {
            let x = self.field.crates.next_rand(w) as i32;
            let y = self.field.crates.next_rand(h) as i32;
            if !self.crate_cell_ok(x, y) {
                continue;
            }
            let water = self.terrain_cell_is_water(x, y);
            return Some((x, y, water));
        }
        // Fallback: every placeable cell (getEmptyTiles), then one RNG pick.
        let mut packed = core::mem::take(&mut self.field.crates.scratch);
        packed.clear();
        let mut y = 0i32;
        while y < self.height {
            let mut x = 0i32;
            while x < self.width {
                if self.crate_cell_ok(x, y) {
                    let key = ((y as u32) << 16) | ((x as u32) & 0xffff);
                    packed.push(key);
                }
                x = x.saturating_add(1);
            }
            y = y.saturating_add(1);
        }
        let chosen = if packed.is_empty() {
            None
        } else {
            let i = self.field.crates.next_rand(packed.len() as u32) as usize;
            let key = packed[i.min(packed.len().saturating_sub(1))];
            let x = (key & 0xffff) as i32;
            let y = ((key >> 16) & 0xffff) as i32;
            Some((x, y, self.terrain_cell_is_water(x, y)))
        };
        packed.clear();
        self.field.crates.scratch = packed;
        chosen
    }

    /// Scripted / random placement: prefer `(x,y)`, else Chebyshev rings to `max_r`.
    fn resolve_crate_tile(&self, x: i32, y: i32, max_r: i32) -> Option<(i32, i32)> {
        if self.crate_cell_ok(x, y) {
            return Some((x, y));
        }
        if max_r <= 0 {
            return None;
        }
        let mut dist = 1i32;
        while dist <= max_r {
            let mut dy = -dist;
            while dy <= dist {
                let mut dx = -dist;
                while dx <= dist {
                    if dx.abs().max(dy.abs()) == dist {
                        let nx = x.saturating_add(dx);
                        let ny = y.saturating_add(dy);
                        if self.crate_cell_ok(nx, ny) {
                            return Some((nx, ny));
                        }
                    }
                    dx = dx.saturating_add(1);
                }
                dy = dy.saturating_add(1);
            }
            dist = dist.saturating_add(1);
        }
        None
    }

    /// Baseline `CrateGeneratorTrait.canPlaceCrateOnTile`:
    /// map bounds, no non-smudge ground objects, Amphibious speed > 0,
    /// not Shore/Beach, flat (ramp absent → treated as 0).
    fn crate_cell_ok(&self, x: i32, y: i32) -> bool {
        if !self.in_bounds(x, y) {
            return false;
        }
        // Battlefield / local map bounds (baseline `mapBounds.isWithinBounds`).
        if !self.cell_playable(x, y) {
            return false;
        }
        if self
            .field
            .crates
            .crates()
            .iter()
            .any(|c| i32::from(c.x) == x && i32::from(c.y) == y)
        {
            return false;
        }
        // Overlays / bridge pieces — smudges intentionally ignored.
        if self.field.overlay_blocks_crate(x, y) {
            return false;
        }
        // Living ground occupants: occupancy layer, covered under-stack, infantry
        // sub-cells, and multi-cell building footprints painted into `occ`.
        if self.crate_ground_occupied(x, y) {
            return false;
        }
        if let Some(grid) = self.terrain_grid() {
            let Some(cell) = grid.get(x, y) else {
                return false;
            };
            // TerrainType.Shore → LandKind::Beach.
            if cell.land == LandKind::Beach {
                return false;
            }
            // rampType: terrain grid has no ramp plane yet; missing → 0 (flat).
            if grid.passable_speed(x, y, SpeedClass::Amphibious, false, false, false) == 0 {
                return false;
            }
            return true;
        }
        // No detailed grid: amphibious-passable (land or water) via battle surfaces.
        self.terrain_passable(x, y, MOBILITY_AMPHIBIOUS)
    }

    /// True when any living ground-layer object claims `(x,y)`.
    /// Air / fly layer is ignored (baseline `getGroundObjectsOnTile` only).
    fn crate_ground_occupied(&self, x: i32, y: i32) -> bool {
        let Some(ci) = self.cell_index(x, y) else {
            return true;
        };
        let mark = self.layer_mark(ci, MOBILITY_LAND);
        if mark != 0 {
            let ui = mark.saturating_sub(1) as usize;
            if ui < self.units.len() && self.units[ui].hp > 0 {
                return true;
            }
        }
        if let Some(&prev) = self.occ_covered.get(&ci) {
            let ui = prev.saturating_sub(1) as usize;
            if ui < self.units.len() && self.units[ui].hp > 0 {
                return true;
            }
        }
        if let Some(slots) = self.occ_subs.sub_slots(x, y) {
            for &id in slots.slots() {
                if id == 0 {
                    continue;
                }
                if self
                    .index_of(id)
                    .is_some_and(|ui| self.units[ui].hp > 0)
                {
                    return true;
                }
            }
        }
        false
    }

    fn terrain_cell_is_water(&self, x: i32, y: i32) -> bool {
        match self.terrain_grid().and_then(|g| g.get(x, y)) {
            Some(c) => c.land == LandKind::Water,
            None => false,
        }
    }

    fn grant_powerup(&mut self, picker: u32, side: u8, row: &FieldCrate) -> Option<PowerupKind> {
        let kind = row.kind;
        let data = row.data;
        let cx = i32::from(row.x);
        let cy = i32::from(row.y);
        let mut ok = false;
        let mut grant_data = data;
        // Keep ability rows aligned for veteran / cloak grants.
        self.abilities.ensure_len(self.units.len());
        match kind {
            PowerupKind::Money => {
                grant_data = row.fixed_credits.unwrap_or_else(|| {
                    let factor = MONEY_FACTOR_MIN + self.field.crates.next_rand(MONEY_FACTOR_SPAN);
                    ((i64::from(data.max(0)) * i64::from(factor)) / 1000) as i32
                });
                ok = grant_data > 0 || data == 0;
            }
            PowerupKind::HealBase => {
                // Side-wide heal still walks living rows once (no per-crate rescan).
                let mut ids = core::mem::take(&mut self.field.crates.scratch);
                ids.clear();
                for u in &self.units {
                    if u.hp > 0 && u.side == side {
                        ids.push(u.id);
                    }
                }
                for &id in &ids {
                    let Some(ui) = self.index_of(id) else {
                        continue;
                    };
                    let max = self.unit_max_hp(ui);
                    if self.units[ui].hp < max {
                        let before = self.units[ui].hp;
                        self.units[ui].hp = max;
                        self.push_campaign_health_change(id, ui, before, max, false);
                    }
                }
                self.field.crates.scratch = ids;
                ok = true;
            }
            PowerupKind::Armor | PowerupKind::Firepower | PowerupKind::Speed if data > 0 => {
                let mult = u16::try_from(data).unwrap_or(u16::MAX);
                self.collect_crate_radius(cx, cy, side);
                let ids = core::mem::take(&mut self.field.crates.scratch);
                for id in ids {
                    let Some(ui) = self.index_of(id) else { continue };
                    let b = &mut self.abilities.rows[ui].crate_bonus;
                    match kind {
                        PowerupKind::Armor if b.armor_1000 == 1000 => {
                            b.armor_1000 = mult;
                            ok = true;
                        }
                        PowerupKind::Firepower if b.firepower_1000 == 1000 => {
                            b.firepower_1000 = mult;
                            ok = true;
                        }
                        PowerupKind::Speed if b.speed_1000 == 1000 => {
                            b.speed_1000 = mult;
                            ok = true;
                        }
                        _ => {}
                    }
                }
            }
            PowerupKind::Armor | PowerupKind::Firepower | PowerupKind::Speed => {}
            PowerupKind::Veteran => {
                let steps = if data > 0 {
                    data.min(i32::from(u8::MAX)) as u8
                } else {
                    1
                };
                // Baseline: picker must be able to gain; then promote radius technos.
                if self.unit_can_gain_veterancy(picker) {
                    self.collect_crate_radius(cx, cy, side);
                    let ids = core::mem::take(&mut self.field.crates.scratch);
                    for id in ids {
                        if self.abilities_promote(id, steps) {
                            ok = true;
                        }
                    }
                    if !ok {
                        // Radius empty / already max — still count picker promote.
                        ok = self.abilities_promote(picker, steps);
                    }
                }
            }
            PowerupKind::Cloak => {
                // Baseline: only when picker lacks cloakable; then grant to radius units.
                if !self.unit_cloak_enabled(picker) {
                    self.collect_crate_radius(cx, cy, side);
                    let ids = core::mem::take(&mut self.field.crates.scratch);
                    for id in ids {
                        if self.field_grant_cloak(id) {
                            ok = true;
                        }
                    }
                    if !ok {
                        ok = self.field_grant_cloak(picker);
                    }
                }
            }
            PowerupKind::Invulnerability => {
                let until = self
                    .tick
                    .saturating_add(self.field.crates.invuln_ticks.max(1));
                self.collect_crate_radius(cx, cy, side);
                let ids = core::mem::take(&mut self.field.crates.scratch);
                for id in ids {
                    if self.status_set_invulnerable(id, until) {
                        ok = true;
                    }
                }
                if !ok {
                    ok = self.status_set_invulnerable(picker, until);
                }
            }
            PowerupKind::Unit => {
                // The match owns type selection, unit IDs and placement.
                ok = true;
            }
            PowerupKind::Explosion | PowerupKind::Napalm => {
                let dmg = data.max(1);
                let _ = self.field_detonate_at(cx, cy, dmg);
                ok = true;
            }
            PowerupKind::Gas => {
                ok = self.field_spawn_gas(cx, cy, 1, 4, 0, 50, 15, 90);
            }
            PowerupKind::Reveal | PowerupKind::Darkness | PowerupKind::Tiberium | PowerupKind::Icbm => {
                // Match binder: shroud / ore / MultiMissile gift.
                ok = true;
            }
            PowerupKind::IonStorm | PowerupKind::Pod | PowerupKind::Squad => {
                return None;
            }
        }
        if !ok {
            // Fallback: money grant with data or default 2000 (baseline money powerup).
            let money = if data > 0 { data } else { 2000 };
            let factor =
                MONEY_FACTOR_MIN + self.field.crates.next_rand(MONEY_FACTOR_SPAN);
            let credits = ((i64::from(money) * i64::from(factor)) / 1000) as i32;
            self.field.crates.grants.push(CrateGrant {
                picker,
                side,
                kind: PowerupKind::Money,
                data: credits,
                x: row.x,
                y: row.y,
            });
            return Some(PowerupKind::Money);
        }
        self.field.crates.grants.push(CrateGrant {
            picker,
            side,
            kind,
            data: grant_data,
            x: row.x,
            y: row.y,
        });
        Some(kind)
    }

    fn unit_can_gain_veterancy(&self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() || self.units[ui].hp <= 0 {
            return false;
        }
        self.abilities.rows[ui]
            .veteran
            .can_gain(&self.abilities.globals.veteran)
    }

    fn unit_cloak_enabled(&self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        ui < self.abilities.rows.len() && self.abilities.rows[ui].cloak.enabled
    }

    fn field_grant_cloak(&mut self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() || self.units[ui].hp <= 0 {
            return false;
        }
        if self.abilities.rows[ui].cloak.enabled {
            return false;
        }
        let delay = self.abilities.globals.cloak_delay_ticks;
        let sub = self.abilities.rows[ui].cloak.needs_submerge;
        self.abilities.rows[ui].cloak.bind(true, delay, sub);
        true
    }

    /// Emit the resolved reward only once the match has bound the vehicle.
    pub fn field_finish_unit_reward(&mut self, grant: CrateGrant, placed: bool) -> i32 {
        let kind = if placed { PowerupKind::Unit } else { PowerupKind::Money };
        if let Some(i) = self.index_of(grant.picker) {
            let mut collector = self.units[i];
            collector.x = i32::from(grant.x);
            collector.y = i32::from(grant.y);
            collector.side = grant.side;
            if placed && matches!(self.agents[i].order, super::super::Order::Move { x, y }
                if (x, y) == (collector.x, collector.y))
            {
                self.agents[i].order = super::super::Order::Idle;
                self.agents[i].path_outside = false;
            }
            self.emit_visual_at(collector, false, super::super::CombatVisualKind::CratePickup(kind));
        }
        if placed {
            return 0;
        }
        let factor = MONEY_FACTOR_MIN + self.field.crates.next_rand(MONEY_FACTOR_SPAN);
        ((i64::from(grant.data.max(0)) * i64::from(factor)) / 1000) as i32
    }

    fn collect_crate_radius(&mut self, x: i32, y: i32, side: u8) {
        let mut scratch = core::mem::take(&mut self.field.crates.scratch);
        self.collect_ground_square(x, y, self.field.crates.rules.radius, &mut scratch);
        scratch.retain(|&id| {
            self.index_of(id).is_some_and(|ui| {
                let u = self.units[ui];
                u.hp > 0 && u.side == side && matches!(u.kind, KIND_INFANTRY | KIND_TANK)
            })
        });
        self.field.crates.scratch = scratch;
    }

    fn field_detonate_at(&mut self, x: i32, y: i32, damage: i32) -> i32 {
        let mut total = 0i32;
        let mut ids = core::mem::take(&mut self.field.radius_scratch);
        self.collect_ground_square(x, y, 1, &mut ids);
        for &id in &ids {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            let before = self.units[ui].hp;
            let after = before.saturating_sub(damage);
            if after == before {
                continue;
            }
            self.units[ui].hp = after;
            self.push_campaign_health_change(id, ui, before, after, true);
            if before > 0 && after == 0 {
                self.record_campaign_event(super::super::CampaignEvent::Destroyed {
                    id,
                    attacker: 0,
                });
            }
            total = total.saturating_add(before.saturating_sub(after));
        }
        self.field.radius_scratch = ids;
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER, Unit,
        default_hp,
    };
    use crate::map::terrain::Grid as TerrainGrid;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn vehicle_reward_occupies_the_prize_cell_before_the_collecting_stride() {
        let units = vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
        ];
        let mut battle = Battle::new(8, 1, units, vec![false; 8]);
        assert!(battle.field_seed_crate(1, 0, Some(PowerupKind::Unit), false, None));
        assert!(battle.field_seed_crate(2, 0, Some(PowerupKind::Money), false, Some(120)));
        battle.move_to(&[1], 1, 0);
        battle.tick();
        assert_eq!(battle.units()[0].x, 0);
        assert_eq!(battle.field_peek_crate(1, 0), None);
        assert_eq!(battle.field_peek_crate(2, 0), Some(PowerupKind::Money));
        let mut grants = Vec::new();
        battle.field_drain_crate_grants(&mut grants);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].kind, PowerupKind::Unit);
        assert!(battle.reinforce(u(3, SIDE_PLAYER, KIND_TANK, 1, 0)));
        battle.field_finish_unit_reward(grants[0], true);
        battle.tick();
        assert_eq!(battle.units()[0].x, 0);
        assert_eq!(battle.units()[2].x, 1);
    }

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

    fn money_weight() -> PowerupWeight {
        PowerupWeight {
            kind: PowerupKind::Money,
            shares: 1,
            water_ok: true,
            data: 1000,
        }
    }

    fn explosion_weight() -> PowerupWeight {
        PowerupWeight {
            kind: PowerupKind::Explosion,
            shares: 1,
            water_ok: true,
            data: 500,
        }
    }

    #[test]
    fn global_bounds_apply_to_player_count_and_every_supported_weight() {
        let mut crates = Crates::default();
        crates.set_rules(CrateRules {
            minimum: 3,
            maximum: 180,
            ..CrateRules::default()
        });
        for (humans, expected) in [(160, 160), (255, 180), (1, 3)] {
            crates.configure(humans, true, 11);
            assert_eq!(crates.min_crates(), expected);
        }
        let mut weights = vec![money_weight(); 40];
        weights.push(explosion_weight());
        crates.set_weights(&weights);
        assert_eq!(crates.weights, weights);
        for x in 0..180 {
            assert!(crates.spawn_random_at(x, 0, false, false));
        }
        assert!(!crates.spawn_random_at(180, 0, false, false));
        crates.clear();
        crates.set_rules(CrateRules { maximum: 0, ..CrateRules::default() });
        assert_eq!(crates.min_crates(), 0);
        assert!(!crates.spawn_random_at(0, 0, false, false));
    }

    /// Occupied tank cell must not receive a random crate (turret (1,1) underfoot fix).
    #[test]
    fn random_spawn_skips_occupied_ground_cell() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 3),
            ],
            vec![false; 16],
        );
        b.field_configure_crates(CrateRules::default(), 1, true, 0xC7A7E);
        b.field_set_powerups(&[explosion_weight()]);
        let hp_before = b.units[0].hp;
        b.tick_field();
        assert!(
            b.field_peek_crate(1, 1).is_none(),
            "crate must not land under the tank at (1,1)"
        );
        assert_eq!(
            b.units[0].hp, hp_before,
            "explosion crate underfoot must not kill the tank"
        );
        assert!(
            !b.field_crates().is_empty(),
            "generator should still place a crate on a free cell"
        );
    }

    /// Building footprint cells painted into occupancy block placement.
    #[test]
    fn building_footprint_blocks_crate_placement() {
        let mut b = Battle::new(
            6,
            6,
            vec![u(1, SIDE_PLAYER, KIND_BASE, 2, 2)],
            vec![false; 36],
        );
        assert!(b.reserve_structure(1, 2, 2));
        b.ensure_occupancy();
        let mut occupants = Vec::new();
        b.collect_ground_square(0, 0, u8::MAX, &mut occupants);
        assert_eq!(occupants, [1], "a multi-cell building contributes only once");
        assert!(
            !b.crate_cell_ok(2, 2) && !b.crate_cell_ok(3, 2) && !b.crate_cell_ok(2, 3),
            "footprint cells must reject crates"
        );
        assert!(
            b.crate_cell_ok(0, 0),
            "clear cell outside footprint stays placeable"
        );
        // Scripted fixed-point API: origin blocked → radius-3 lands off the pad.
        assert!(
            b.field_spawn_crate(2, 2, PowerupKind::Money, 500, false, false),
            "scripted API keeps working via radial fallback"
        );
        assert!(
            b.field_peek_crate(2, 2).is_none(),
            "footprint origin must stay empty"
        );
        let placed = b.field_crates()[0];
        let on_pad = (i32::from(placed.x) >= 2 && i32::from(placed.x) <= 3)
            && (i32::from(placed.y) >= 2 && i32::from(placed.y) <= 3);
        assert!(!on_pad, "relocated crate must sit outside the footprint");
    }

    /// Infantry sub-cell holders occupy the tile for crate placement.
    #[test]
    fn infantry_sub_cells_block_crate() {
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            ],
            vec![false; 9],
        );
        for unit in &mut b.units {
            unit.x = 1;
            unit.y = 1;
        }
        b.occ_dirty = true;
        b.ensure_occupancy();
        assert!(
            !b.crate_cell_ok(1, 1),
            "shared infantry cell must block crates"
        );
        assert!(
            b.crate_cell_ok(0, 0),
            "vacated cell must accept crates after occupancy rebuild"
        );
    }

    /// No placeable cell → random fill spawns nothing (empty-tile fallback fails).
    #[test]
    fn no_empty_tile_yields_no_random_crate() {
        let mut b = Battle::new(
            2,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
                u(3, SIDE_ENEMY, KIND_TANK, 0, 1),
                u(4, SIDE_ENEMY, KIND_TANK, 1, 1),
            ],
            vec![false; 4],
        );
        b.field_configure_crates(CrateRules::default(), 1, true, 0xC7A7E);
        b.field_set_powerups(&[money_weight()]);
        b.tick_field();
        assert!(
            b.field_crates().is_empty(),
            "full occupancy must leave the map without crates"
        );
        assert!(b.resolve_crate_tile(0, 0, SCRIPT_CRATE_RADIUS).is_none());
    }

    /// Air-layer units do not count as ground objects for canPlace.
    #[test]
    fn air_unit_does_not_block_crate() {
        let mut b = Battle::new(
            3,
            3,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 1, 1)],
            vec![false; 9],
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(
            b.crate_cell_ok(1, 1),
            "flying unit must not block ground crate placement"
        );
        assert!(b.field_spawn_crate(1, 1, PowerupKind::Money, 200, false, false));
        assert_eq!(b.field_peek_crate(1, 1), Some(PowerupKind::Money));
    }

    /// Unplayable mask cells are outside battlefield bounds for crates.
    #[test]
    fn playable_mask_enforces_battlefield_bounds() {
        let mut b = Battle::new(3, 3, Vec::new(), vec![false; 9]);
        let mut mask = vec![true; 9];
        mask[4] = false; // (1,1)
        assert!(b.set_playable(mask));
        assert!(!b.crate_cell_ok(1, 1));
        assert!(b.crate_cell_ok(0, 0));
    }

    /// Shore / Beach terrain rejects crates even when amphibious-passable.
    #[test]
    fn beach_terrain_rejects_crate() {
        let mut b = Battle::new(2, 2, Vec::new(), vec![false; 4]);
        let mut g = TerrainGrid::default();
        g.resize(2, 2);
        g.cells_mut()[0].land = LandKind::Clear;
        g.cells_mut()[1].land = LandKind::Beach;
        assert!(b.bind_terrain(g));
        assert!(b.crate_cell_ok(0, 0));
        assert!(!b.crate_cell_ok(1, 0));
    }

    /// Scripted fixed-point entry still places on a free cell without relocating.
    #[test]
    fn scripted_spawn_keeps_exact_free_cell() {
        let mut b = Battle::new(4, 4, Vec::new(), vec![false; 16]);
        assert!(b.field_spawn_crate(2, 1, PowerupKind::Reveal, 0, false, false));
        assert_eq!(b.field_peek_crate(2, 1), Some(PowerupKind::Reveal));
        assert_eq!(b.field_crates().len(), 1);
    }
}
