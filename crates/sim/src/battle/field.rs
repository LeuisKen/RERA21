//! Global map field simulation: radiation, crates, bridges, overlays, lighting,
//! smudges, debris, and gas clouds.
//!
//! Baseline call chains (read-only):
//! - `MapRadiationTrait` / warhead `createRadSite`
//! - `CrateGeneratorTrait` / `CreateCrateExecutor`
//! - `Bridges` / `BridgeTrait` / `CabHutTrait`
//! - `MapLightingTrait` / ambient change executors
//! - `Overlay` / `Smudge` / `AnimTerrainEffect`
//! - `Debris` / `GasCloudSystem`
//!
//! # Integrator wiring (outside this card's write set)
//!
//! In `crates/sim/src/battle.rs`:
//! - `mod field;`
//! - `pub use field::{
//!       BridgeHead, BridgeKind, BridgePiece, BridgeSpec, CrateBonuses, CrateGrant,
//!       CrateRules, FieldCrate, FieldOverlay, FieldSmudge, GasParticleView,
//!       LightingState, PowerupKind, PowerupWeight, RadiationRules,
//!   };`
//! - field `field: field::Field`
//! - `field: field::Field::default()` in `Battle::new`
//! - each tick (after projectiles / status): `self.tick_field();`
//! - on unit cull: `self.field_forget(id);`
//! - warhead radiation: `self.create_rad_site(x, y, level, radius);`
//!
//! In `crates/match/src/battle.rs`:
//! - `mod field;`
//! - own `field: field::FieldHost`
//! - open: `field.bind_rules(...)` + seed map overlays / smudges / bridges
//! - each step tick: `field.tick(battle, ...)`
//! - mission `CreateCrate` / `ClearSmudges`: `field.spawn_crate` / `field.clear_smudges`
//! - cab hut repair order: `battle.field_repair_bridge(x, y, hp)`
//!
//! # Main-loop bind points
//!
//! | Phase | Call |
//! |---|---|
//! | Open / rules | [`Battle::set_radiation_rules`], [`Battle::field_configure_crates`], [`Battle::field_set_invuln_ticks`], [`Battle::field_set_powerups`], [`Battle::field_set_lighting`], [`Battle::field_add_overlay`], [`Battle::field_add_smudge`], [`Battle::field_add_bridge`] |
//! | Warhead impact | [`Battle::create_rad_site`] |
//! | Anim / warhead FX | [`Battle::field_spawn_smudge`], [`Battle::field_spawn_debris`], [`Battle::field_spawn_gas`] |
//! | Mission crate | [`Battle::field_spawn_crate`] / [`Battle::field_spawn_random_crate`] |
//! | Cab hut | [`Battle::field_repair_bridge`] |
//! | Per tick | [`Battle::tick_field`] |
//! | After tick | [`Battle::field_drain_crate_grants`], [`Battle::field_drain_gas_events`] |
//! | Cull | [`Battle::field_forget`] |

mod bridges;
mod crates;
mod radiation;
mod walls;

pub use walls::WallMaterial;

use alloc::{collections::BTreeMap, vec::Vec};

use super::{Battle, MOBILITY_FLY, MOBILITY_LAND, TICKS_PER_SECOND};

pub use bridges::{BridgeHead, BridgeKind, BridgePiece, BridgeSpec, overlay_ids};
pub use crates::{
    CrateBonuses, CrateGrant, CrateRules, FieldCrate, PowerupKind, PowerupWeight,
};
pub use radiation::{RadDeployBind, RadSite, RadiationRules};

/// Leptons per tile (baseline `Coords.LEPTONS_PER_TILE`).
const LEPTONS: i32 = 256;
/// Milliscale lighting channel (1000 = 1.0).
pub type LightMilli = i32;

/// Map ambient lighting (integer milliscale; baseline float MapLighting).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LightingState {
    pub ambient: LightMilli,
    pub red: LightMilli,
    pub green: LightMilli,
    pub blue: LightMilli,
}

impl Default for LightingState {
    fn default() -> Self {
        Self {
            ambient: 1000,
            red: 1000,
            green: 1000,
            blue: 1000,
        }
    }
}

/// Non-bridge overlay cell (wall / misc). Ore stays in match harvest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldOverlay {
    pub x: i16,
    pub y: i16,
    pub overlay_id: u16,
    pub value: u8,
    /// Wall hit points; `0` = non-wall / indestructible marker.
    pub wall_hp: u16,
}

/// Ground smudge (crater / burn).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldSmudge {
    pub x: i16,
    pub y: i16,
    /// Rules row index / name hash (match maps to art).
    pub kind: u16,
    pub width: u8,
    pub height: u8,
    pub crater: bool,
    pub burn: bool,
}

/// Flying debris shard (integer leptons / tick).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Debris {
    x_lep: i32,
    y_lep: i32,
    z_lep: i32,
    vx: i16,
    vy: i16,
    vz: i16,
    age: u16,
    duration: u16,
    damage: i16,
    damage_radius: u8,
    elasticity_1000: u16,
}

/// Gas particle (BehavesLike=gas).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GasParticle {
    id: u32,
    x_lep: i32,
    y_lep: i32,
    z_lep: i32,
    drift_x: i8,
    drift_z: i8,
    remaining: u16,
    damage_left: u16,
    damage_period: u16,
    damage: u16,
    state: u8,
    end_state: u8,
    state_advance: u8,
    delete_on_limit: bool,
    next_kind: u16,
}

/// Presentation pulse for gas (match / HUD).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GasParticleView {
    pub id: u32,
    pub x_lep: i32,
    pub y_lep: i32,
    pub z_lep: i32,
    pub frame: u8,
    pub expired: bool,
}

#[derive(Clone, Copy)]
struct GasPending {
    tick: u32,
    count: u8,
    kind: u16,
    x_lep: i32,
    y_lep: i32,
    z_lep: i32,
    damage: u16,
    period: u16,
    lifetime: u16,
}

/// Shared field globals placeholder (cross-card hooks).
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldGlobals {
    pub ambient_change_rate_1000: u16,
    pub ambient_change_step_1000: u16,
}

/// Continuous field tables. Empty vecs allocate nothing on ordinary maps.
#[derive(Default)]
pub(super) struct Field {
    pub(super) radiation: radiation::Radiation,
    pub(super) crates: crates::Crates,
    pub(super) bridges: bridges::Bridges,
    // Keep insertion order for presentation, with sparse indices for map loading.
    overlays: Vec<FieldOverlay>,
    overlay_at: BTreeMap<(i16, i16), usize>,
    /// Only placed walls have an owner. Key by row first for viewport queries.
    wall_owners: BTreeMap<(i16, i16), u8>,
    wall_types: Vec<WallMaterial>,
    live_walls: usize,
    smudge_at: BTreeMap<(i16, i16), usize>,
    smudges: Vec<FieldSmudge>,
    debris: Vec<Debris>,
    gas: Vec<GasParticle>,
    gas_pending: Vec<GasPending>,
    gas_events: Vec<GasParticleView>,
    next_gas_id: u32,
    lighting: LightingState,
    target_ambient: Option<LightMilli>,
    target_red: Option<LightMilli>,
    target_green: Option<LightMilli>,
    target_blue: Option<LightMilli>,
    ambient_wait: Option<u16>,
    globals: FieldGlobals,
    gas_rng: u32,
    /// Reused ground-occupant ids for one cell (radiation / gas / crates / debris).
    cell_scratch: Vec<u32>,
    /// Reused accumulator when walking a small cell radius.
    radius_scratch: Vec<u32>,
}

impl Field {
    pub(super) fn overlay_blocks_crate(&self, x: i32, y: i32) -> bool {
        let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) else {
            return false;
        };
        self.overlay_at.contains_key(&(x, y))
            || self.bridges.piece_at(i32::from(x), i32::from(y)).is_some()
    }
}

impl Battle {
    /// Advance all field subsystems one tick. Empty tables are O(1).
    pub fn tick_field(&mut self) {
        self.tick_radiation();
        self.tick_crates();
        self.tick_bridges();
        self.tick_lighting();
        self.tick_debris();
        self.tick_gas();
    }

    /// Living ground-layer occupants at `(x, y)`, including the covered under-stack
    /// and every infantry sub-cell holder. Writes stable sorted unique ids into `out`
    /// (cleared first). No full-army walk.
    pub(crate) fn collect_ground_at_cell(&self, x: i32, y: i32, out: &mut Vec<u32>) {
        out.clear();
        let Some(ci) = self.cell_index(x, y) else {
            return;
        };
        push_occ_mark(self, self.layer_mark(ci, MOBILITY_LAND), out);
        if let Some(&prev) = self.occ_covered.get(&ci) {
            push_occ_mark(self, prev, out);
        }
        // Multi-infantry: layer mark holds only one id; sub-slots hold the rest.
        if let Some(slots) = self.occ_subs.sub_slots(x, y) {
            for &id in slots.slots() {
                if id == 0 || out.contains(&id) {
                    continue;
                }
                if self.index_of(id).is_some_and(|ui| self.units[ui].hp > 0) {
                    out.push(id);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// Collect once per occupied unit even when a footprint spans many cells.
    fn collect_ground_square(&mut self, x: i32, y: i32, radius: u8, ids: &mut Vec<u32>) {
        let r = i32::from(radius);
        let mut cell_buf = core::mem::take(&mut self.field.cell_scratch);
        ids.clear();
        let left = x.saturating_sub(r).max(0);
        let right = x.saturating_add(r).min(self.width.saturating_sub(1));
        let top = y.saturating_sub(r).max(0);
        let bottom = y.saturating_add(r).min(self.height.saturating_sub(1));
        for cy in top..=bottom {
            for cx in left..=right {
                self.collect_ground_at_cell(cx, cy, &mut cell_buf);
                ids.extend_from_slice(&cell_buf);
            }
        }
        self.field.cell_scratch = cell_buf;
        ids.sort_unstable();
        ids.dedup();
    }

    /// Ground + covered + air occupants at `(x, y)` (detection / multi-layer targets).
    pub(crate) fn collect_layers_at_cell(&self, x: i32, y: i32, out: &mut Vec<u32>) {
        self.collect_ground_at_cell(x, y, out);
        let Some(ci) = self.cell_index(x, y) else {
            return;
        };
        let before = out.len();
        push_occ_mark(self, self.layer_mark(ci, MOBILITY_FLY), out);
        if out.len() != before {
            out.sort_unstable();
            out.dedup();
        }
    }

    /// Drop per-unit field rows when a unit leaves the battle.
    pub fn field_forget(&mut self, id: u32) {
        self.field.radiation.forget_unit(id);
        self.field.crates.forget_unit(id);
        self.forget_burst_tail(id);
        self.airfield.forget(id);
    }

    /// Replace ambient-change globals (rate/step in milliscale).
    pub fn field_set_globals(&mut self, globals: FieldGlobals) {
        self.field.globals = globals;
    }

    pub fn field_globals(&self) -> FieldGlobals {
        self.field.globals
    }

    // --- Lighting -----------------------------------------------------------

    /// Snap current channels like MapLightingTrait.setLighting.
    /// Pending ambient / RGB targets and the shared wait counter stay intact so a
    /// scripted fade can continue after an ion-storm profile snap.
    pub fn field_set_lighting(&mut self, lighting: LightingState) {
        self.field.lighting = lighting;
    }

    pub fn field_lighting(&self) -> LightingState {
        self.field.lighting
    }

    /// True while any ambient / RGB channel still has a pending target.
    pub fn field_lighting_pending(&self) -> bool {
        self.field.target_ambient.is_some()
            || self.field.target_red.is_some()
            || self.field.target_green.is_some()
            || self.field.target_blue.is_some()
    }

    /// Begin a stepped ambient transition (mission SetAmbient*).
    pub fn field_set_target_ambient(&mut self, ambient: LightMilli) {
        self.field.target_ambient = Some(ambient);
    }

    pub fn field_set_target_red(&mut self, red: LightMilli) {
        self.field.target_red = Some(red);
    }

    pub fn field_set_target_green(&mut self, green: LightMilli) {
        self.field.target_green = Some(green);
    }

    pub fn field_set_target_blue(&mut self, blue: LightMilli) {
        self.field.target_blue = Some(blue);
    }

    fn tick_lighting(&mut self) {
        if self.field.target_ambient.is_none()
            && self.field.target_red.is_none()
            && self.field.target_green.is_none()
            && self.field.target_blue.is_none()
        {
            return;
        }
        let rate = self.field.globals.ambient_change_rate_1000;
        let step = self.field.globals.ambient_change_step_1000.max(1);
        if self.field.ambient_wait.is_none() {
            // 60 * BASE_TICKS * rate_1000 / 1000
            let wait = (60u32 * u32::from(TICKS_PER_SECOND) * u32::from(rate)) / 1000;
            self.field.ambient_wait = Some(wait.min(u32::from(u16::MAX)) as u16);
        }
        if let Some(w) = self.field.ambient_wait {
            if w > 0 {
                self.field.ambient_wait = Some(w - 1);
                return;
            }
        }
        self.field.ambient_wait = None;
        step_channel(
            &mut self.field.lighting.ambient,
            &mut self.field.target_ambient,
            step,
        );
        step_channel(
            &mut self.field.lighting.red,
            &mut self.field.target_red,
            step,
        );
        step_channel(
            &mut self.field.lighting.green,
            &mut self.field.target_green,
            step,
        );
        step_channel(
            &mut self.field.lighting.blue,
            &mut self.field.target_blue,
            step,
        );
    }

    // --- Overlays -----------------------------------------------------------

    /// Upsert a non-bridge overlay cell.
    pub fn field_add_overlay(&mut self, overlay: FieldOverlay) -> bool {
        self.field_add_overlay_with_crushability(overlay, false)
    }

    /// Apply the authored wall material in the same edit as its health.
    pub fn field_add_overlay_with_crushability(&mut self, overlay: FieldOverlay, crushable: bool) -> bool {
        if !self.in_bounds(i32::from(overlay.x), i32::from(overlay.y)) {
            return false;
        }
        let key = (overlay.x, overlay.y);
        let previous_hp = if let Some(&i) = self.field.overlay_at.get(&key) {
            let old = core::mem::replace(&mut self.field.overlays[i], overlay);
            if old.wall_hp > 0 {
                self.field.detach_wall(old);
            }
            old.wall_hp
        } else {
            self.field.overlay_at.insert(key, self.field.overlays.len());
            self.field.overlays.push(overlay);
            0
        };
        if overlay.wall_hp > 0 || previous_hp > 0 {
            self.field.live_walls += usize::from(overlay.wall_hp > 0);
            self.field.live_walls -= usize::from(previous_hp > 0);
            let _ = self.set_terrain_wall_with_crushability(
                i32::from(overlay.x),
                i32::from(overlay.y),
                overlay.wall_hp,
                crushable,
            );
        }
        true
    }

    pub fn field_overlays(&self) -> &[FieldOverlay] {
        &self.field.overlays
    }

    /// Remove overlay at cell (also clears wall when present).
    pub fn field_clear_overlay(&mut self, x: i32, y: i32) -> bool {
        let (Ok(sx), Ok(sy)) = (i16::try_from(x), i16::try_from(y)) else {
            return false;
        };
        let Some(wall) = self.remove_overlay_record(sx, sy, false) else { return false };
        if wall {
            let _ = self.set_terrain_wall(x, y, 0);
        }
        true
    }

    /// The terrain was already removed. Do not bump its generation twice
    /// or discard another overlay at the same map coordinate.
    pub(super) fn remove_destroyed_wall(&mut self, x: i32, y: i32) {
        if let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) {
            self.remove_overlay_record(x, y, true);
        }
    }

    fn remove_overlay_record(&mut self, x: i16, y: i16, wall_only: bool) -> Option<bool> {
        let entry = self.field.overlay_at.entry((x, y));
        let alloc::collections::btree_map::Entry::Occupied(entry) = entry else { return None };
        let wall = self.field.overlays[*entry.get()].wall_hp > 0;
        if wall_only && !wall {
            return None;
        }
        let i = entry.remove();
        let old = self.field.overlays.swap_remove(i);
        // The moved tail can be one of the neighbors about to be retiled.
        // Publish its new index before any lookup, even for mixed overlays.
        if let Some(moved) = self.field.overlays.get(i) {
            self.field.overlay_at.insert((moved.x, moved.y), i);
        }
        if wall {
            self.field.live_walls -= 1;
            self.field.detach_wall(old);
        }
        Some(wall)
    }

    // --- Smudges ------------------------------------------------------------

    /// Resolve a mixed scorch/crater animation once, before looking at the
    /// ground or at the number of usable art variants.
    pub fn field_mark_is_burn(&mut self, scorch: bool, crater: bool) -> bool {
        const HIGHEST: u32 = i32::MAX as u32 - 1;
        scorch && (!crater || self.scenario_rng.range(0..=HIGHEST) <= HIGHEST / 2)
    }

    /// Only the filtered, placeable list participates in the scenario draw.
    /// Empty and single-entry lists leave the next combat roll untouched.
    pub fn field_choose_mark(&mut self, candidates: &[FieldSmudge]) -> Option<FieldSmudge> {
        let last = u32::try_from(candidates.len().checked_sub(1)?).ok()?;
        Some(candidates[self.scenario_rng.range(0..=last) as usize])
    }

    pub fn field_add_smudge(&mut self, smudge: FieldSmudge) -> bool {
        let cells = |m: FieldSmudge| {
            (0..i16::from(m.height)).flat_map(move |dy| {
                (0..i16::from(m.width)).map(move |dx| (m.x.saturating_add(dx), m.y.saturating_add(dy)))
            })
        };
        if smudge.width == 0 || smudge.height == 0 ||
            !self.in_bounds(i32::from(smudge.x), i32::from(smudge.y)) ||
            !self.in_bounds(i32::from(smudge.x) + i32::from(smudge.width) - 1,
                i32::from(smudge.y) + i32::from(smudge.height) - 1) {
            return false;
        }
        let key = (smudge.x, smudge.y);
        let existing = self.field.smudge_at.get(&key).copied();
        if cells(smudge).any(|cell| self.field.smudge_at.get(&cell).is_some_and(|&i| Some(i) != existing)) {
            return false;
        }
        let i = if let Some(i) = existing {
            let old = self.field.smudges[i];
            if (old.x, old.y) != key { return false; }
            for cell in cells(old) {
                self.field.smudge_at.remove(&cell);
            }
            self.field.smudges[i] = smudge;
            i
        } else {
            self.field.smudges.push(smudge);
            self.field.smudges.len() - 1
        };
        for cell in cells(smudge) {
            self.field.smudge_at.insert(cell, i);
        }
        true
    }

    /// A contact may add a mark only to bare ground. An existing mark and
    /// any multi-cell extension have equal priority over a later explosion.
    pub fn field_can_place_mark(&mut self, mark: FieldSmudge) -> bool {
        if !(mark.crater || mark.burn) || mark.width == 0 || mark.height == 0 {
            return false;
        }
        self.ensure_occupancy();
        for dy in 0..mark.height {
            for dx in 0..mark.width {
                let x = i32::from(mark.x) + i32::from(dx);
                let y = i32::from(mark.y) + i32::from(dy);
                if !self.in_bounds(x, y)
                    || self.field.overlay_blocks_crate(x, y)
                    || self.field.smudge_at.contains_key(&(x as i16, y as i16))
                {
                    return false;
                }
                let mut ids = core::mem::take(&mut self.field.cell_scratch);
                self.collect_ground_at_cell(x, y, &mut ids);
                let blocked = ids.iter().any(|&id| self.index_of(id).is_some_and(|i|
                    self.units[i].kind == super::KIND_BASE && self.units[i].hp > 0));
                self.field.cell_scratch = ids;
                if blocked { return false; }
            }
        }
        true
    }

    pub fn field_place_mark(&mut self, mark: FieldSmudge) -> bool {
        self.field_can_place_mark(mark) && self.field_add_smudge(mark)
    }

    /// Spawn a crater/burn smudge from an animation effect.
    pub fn field_spawn_smudge(
        &mut self,
        x: i32,
        y: i32,
        kind: u16,
        crater: bool,
        burn: bool,
        big: bool,
    ) -> bool {
        if !self.in_bounds(x, y) || (!crater && !burn) {
            return false;
        }
        // Clear flat cell without non-unit blockers.
        if self.field.overlay_blocks_crate(x, y) {
            return false;
        }
        let size = if big { 2 } else { 1 };
        self.field_add_smudge(FieldSmudge {
            x: x as i16,
            y: y as i16,
            kind,
            width: size,
            height: size,
            crater,
            burn,
        })
    }

    pub fn field_smudges(&self) -> &[FieldSmudge] {
        &self.field.smudges
    }

    /// Mission ClearAllSmudges.
    pub fn field_clear_smudges(&mut self) {
        self.field.smudges.clear();
        self.field.smudge_at.clear();
    }

    // --- Debris -------------------------------------------------------------

    /// Spawn a debris shard at cell center (leptons).
    pub fn field_spawn_debris(
        &mut self,
        x: i32,
        y: i32,
        max_xy_vel: i16,
        min_z_vel: i16,
        max_z_vel: i16,
        duration: u16,
        damage: i16,
        damage_radius: u8,
        elasticity_1000: u16,
        seed: u32,
    ) -> bool {
        if !self.in_bounds(x, y) {
            return false;
        }
        let mut rng = seed | 1;
        let xy = (i32::from(max_xy_vel) * (xorshift(&mut rng) as i32 % 1000) / 1000) as i16;
        let z_span = i32::from(max_z_vel.saturating_sub(min_z_vel)).max(0);
        let vz = min_z_vel.saturating_add((z_span * (xorshift(&mut rng) as i32 % 1000) / 1000) as i16);
        let dir = (xorshift(&mut rng) % 4) as i16;
        let (vx, vy) = match dir {
            0 => (xy, 0),
            1 => (-xy, 0),
            2 => (0, xy),
            _ => (0, -xy),
        };
        self.field.debris.push(Debris {
            x_lep: x.saturating_mul(LEPTONS) + LEPTONS / 2,
            y_lep: y.saturating_mul(LEPTONS) + LEPTONS / 2,
            z_lep: 64,
            vx,
            vy,
            vz,
            age: 0,
            duration: duration.max(1),
            damage,
            damage_radius,
            elasticity_1000: elasticity_1000.min(1000),
        });
        true
    }

    fn tick_debris(&mut self) {
        let mut i = 0;
        while i < self.field.debris.len() {
            self.field.debris[i].age = self.field.debris[i].age.saturating_add(1);
            self.field.debris[i].vz = self.field.debris[i].vz.saturating_sub(1);
            self.field.debris[i].x_lep = self.field.debris[i]
                .x_lep
                .saturating_add(i32::from(self.field.debris[i].vx));
            self.field.debris[i].y_lep = self.field.debris[i]
                .y_lep
                .saturating_add(i32::from(self.field.debris[i].vy));
            self.field.debris[i].z_lep = self.field.debris[i]
                .z_lep
                .saturating_add(i32::from(self.field.debris[i].vz));
            let expired = self.field.debris[i].age >= self.field.debris[i].duration;
            let grounded = self.field.debris[i].z_lep <= 0;
            if !expired && grounded && self.field.debris[i].elasticity_1000 > 0
                && self.field.debris[i].vz.unsigned_abs() >= 1
            {
                // Bounce once.
                let e = i32::from(self.field.debris[i].elasticity_1000);
                self.field.debris[i].vz =
                    (-i32::from(self.field.debris[i].vz) * e / 1000) as i16;
                self.field.debris[i].z_lep = 1;
                i += 1;
                continue;
            }
            if expired || grounded {
                let d = self.field.debris.swap_remove(i);
                self.detonate_debris(&d);
            } else {
                i += 1;
            }
        }
    }

    fn detonate_debris(&mut self, d: &Debris) {
        if d.damage <= 0 {
            return;
        }
        let cx = d.x_lep.div_euclid(LEPTONS);
        let cy = d.y_lep.div_euclid(LEPTONS);
        let mut ids = core::mem::take(&mut self.field.radius_scratch);
        self.collect_ground_square(cx, cy, d.damage_radius, &mut ids);
        let dmg = i32::from(d.damage);
        for &id in &ids {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            let before = self.units[ui].hp;
            let after = before.saturating_sub(dmg);
            if after == before {
                continue;
            }
            self.units[ui].hp = after;
            self.push_campaign_health_change(id, ui, before, after, true);
            if before > 0 && after == 0 {
                self.record_campaign_event(super::CampaignEvent::Destroyed {
                    id,
                    attacker: 0,
                });
            }
        }
        self.field.radius_scratch = ids;
        // Crater smudge on ground impact.
        let _ = self.field_spawn_smudge(cx, cy, 1, true, false, false);
    }

    // --- Gas clouds ---------------------------------------------------------

    /// Schedule a gas emission (animation spawn or immediate).
    pub fn field_spawn_gas(
        &mut self,
        x: i32,
        y: i32,
        kind: u16,
        count: u8,
        delay: u16,
        damage: u16,
        damage_period: u16,
        lifetime: u16,
    ) -> bool {
        if !self.in_bounds(x, y) || count == 0 {
            return false;
        }
        let tick = self.tick.saturating_add(u32::from(delay));
        self.field.gas_pending.push(GasPending {
            tick,
            count,
            damage,
            period: damage_period.max(1),
            lifetime: lifetime.max(1),
            kind,
            x_lep: x.saturating_mul(LEPTONS) + LEPTONS / 2,
            y_lep: y.saturating_mul(LEPTONS) + LEPTONS / 2,
            z_lep: 8,
        });
        self.field.gas_rng ^= u32::from(kind);
        true
    }

    fn tick_gas(&mut self) {
        let tick = self.tick;
        // Materialize pending.
        let mut i = 0;
        while i < self.field.gas_pending.len() {
            if self.field.gas_pending[i].tick > tick {
                i += 1;
                continue;
            }
            let pending = self.field.gas_pending.swap_remove(i);
            self.field.gas.reserve(usize::from(pending.count));
            for _ in 0..pending.count {
                self.spawn_gas_particle(
                    pending.kind,
                    pending.x_lep,
                    pending.y_lep,
                    pending.z_lep,
                    pending.damage,
                    pending.period,
                    pending.lifetime,
                    None,
                );
            }
        }
        // Advance live particles.
        let mut i = 0;
        while i < self.field.gas.len() {
            // Damage pulse.
            if self.field.gas[i].damage_period > 0 && self.field.gas[i].damage > 0 {
                if self.field.gas[i].damage_left > 0 {
                    self.field.gas[i].damage_left -= 1;
                }
                if self.field.gas[i].damage_left == 0 {
                    self.field.gas[i].damage_left = self.field.gas[i].damage_period;
                    let cx = self.field.gas[i].x_lep.div_euclid(LEPTONS);
                    let cy = self.field.gas[i].y_lep.div_euclid(LEPTONS);
                    let dmg = i32::from(self.field.gas[i].damage);
                    self.gas_damage_cell(cx, cy, dmg);
                }
            }
            // State advance: (id + age) % interval == 0.
            let advance = u32::from(self.field.gas[i].state_advance)
                + u32::from(self.field.gas[i].id & 1);
            if advance > 0 {
                let lived = self.field.gas[i]
                    .id
                    .wrapping_add(u32::from(self.field.gas[i].remaining));
                if lived % advance == 0 {
                    self.field.gas[i].state = self.field.gas[i].state.saturating_add(1);
                }
            }
            let state_limit = self.field.gas[i].end_state > 0
                && self.field.gas[i].state >= self.field.gas[i].end_state;
            if self.field.gas[i].remaining > 0 {
                self.field.gas[i].remaining -= 1;
            }
            let expired = self.field.gas[i].remaining == 0
                || (state_limit && self.field.gas[i].delete_on_limit);
            if expired {
                let p = self.field.gas.swap_remove(i);
                self.push_gas_event(&p, true);
                continue;
            }
            if state_limit {
                self.field.gas[i].state = 0;
            }
            // Drift every other tick.
            if tick % 2 == 0 {
                let mut rng = self.field.gas_rng;
                if xorshift(&mut rng) % 8 == 0 {
                    let axis = xorshift(&mut rng) % 2;
                    let delta = (xorshift(&mut rng) % 3) as i8 - 1;
                    if axis == 0 {
                        self.field.gas[i].drift_x =
                            (self.field.gas[i].drift_x + delta).clamp(-2, 2);
                    } else {
                        self.field.gas[i].drift_z =
                            (self.field.gas[i].drift_z + delta).clamp(-2, 2);
                    }
                }
                self.field.gas_rng = rng;
            } else {
                self.field.gas[i].x_lep = self.field.gas[i]
                    .x_lep
                    .saturating_add(i32::from(self.field.gas[i].drift_x));
                self.field.gas[i].y_lep = self.field.gas[i]
                    .y_lep
                    .saturating_add(i32::from(self.field.gas[i].drift_z));
                self.field.gas[i].z_lep = self.field.gas[i].z_lep.saturating_sub(2).max(1);
            }
            let p = self.field.gas[i];
            self.push_gas_event(&p, false);
            i += 1;
        }
    }

    fn spawn_gas_particle(
        &mut self,
        kind: u16,
        x: i32,
        y: i32,
        z: i32,
        damage: u16,
        period: u16,
        life: u16,
        prev: Option<&GasParticle>,
    ) {
        self.field.next_gas_id = self.field.next_gas_id.wrapping_add(1).max(1);
        let id = self.field.next_gas_id;
        self.field.gas.push(GasParticle {
            id,
            x_lep: x,
            y_lep: y,
            z_lep: z,
            drift_x: prev.map(|p| p.drift_x).unwrap_or(0),
            drift_z: prev.map(|p| p.drift_z).unwrap_or(0),
            remaining: life,
            damage_left: period.max(1),
            damage_period: period.max(1),
            damage,
            state: 0,
            end_state: 0,
            state_advance: 1,
            delete_on_limit: true,
            next_kind: kind,
        });
    }

    fn gas_damage_cell(&mut self, x: i32, y: i32, damage: i32) {
        if damage <= 0 || !self.in_bounds(x, y) {
            return;
        }
        // Baseline GasCloudSystem: getGroundObjectsOnTile — occupancy only.
        let mut ids = core::mem::take(&mut self.field.cell_scratch);
        self.collect_ground_at_cell(x, y, &mut ids);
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
                self.record_campaign_event(super::CampaignEvent::Destroyed {
                    id,
                    attacker: 0,
                });
            }
        }
        self.field.cell_scratch = ids;
    }

    fn push_gas_event(&mut self, p: &GasParticle, expired: bool) {
        self.field.gas_events.push(GasParticleView {
            id: p.id,
            x_lep: p.x_lep,
            y_lep: p.y_lep,
            z_lep: p.z_lep,
            frame: p.state,
            expired,
        });
    }

    /// Drain gas presentation pulses since last drain.
    pub fn field_drain_gas_events(&mut self, out: &mut Vec<GasParticleView>) {
        out.append(&mut self.field.gas_events);
    }
}

fn push_occ_mark(battle: &Battle, mark: u32, out: &mut Vec<u32>) {
    if mark == 0 {
        return;
    }
    let ui = mark.saturating_sub(1) as usize;
    if ui < battle.units.len() && battle.units[ui].hp > 0 {
        let id = battle.units[ui].id;
        if !out.contains(&id) {
            out.push(id);
        }
    }
}

fn step_channel(cur: &mut LightMilli, target: &mut Option<LightMilli>, step: u16) {
    let Some(t) = *target else {
        return;
    };
    let diff = t - *cur;
    if diff == 0 {
        *target = None;
        return;
    }
    let step = i32::from(step);
    let delta = if diff > 0 {
        diff.min(step)
    } else {
        diff.max(-step)
    };
    *cur += delta;
    if *cur == t {
        *target = None;
    }
}

fn xorshift(state: &mut u32) -> u32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_INFANTRY, SIDE_PLAYER, Unit, default_hp};
    use alloc::vec;

    #[test]
    fn marks_share_the_scenario_stream_and_only_draw_for_real_choices() {
        let mut battle = Battle::new(4, 1, vec![], vec![false; 4]);
        let mut expected = battle.scenario_rng.clone();
        let mark = FieldSmudge {
            x: 0, y: 0, kind: 1, width: 1, height: 1, crater: true, burn: false,
        };
        assert!(!battle.field_mark_is_burn(false, true));
        assert!(battle.field_mark_is_burn(true, false));
        assert_eq!(battle.field_choose_mark(&[]), None);
        assert_eq!(battle.field_choose_mark(&[mark]), Some(mark));
        assert_eq!(battle.scenario_rng, expected);
        let candidates = [mark, FieldSmudge { kind: 2, ..mark }, FieldSmudge { kind: 3, ..mark }];
        for _ in 0..12 {
            let roll = expected.range(0..=2_147_483_646);
            assert_eq!(battle.field_mark_is_burn(true, true), roll < 1_073_741_824);
            let index = expected.range(0..=2);
            assert_eq!(battle.field_choose_mark(&candidates), Some(candidates[index as usize]));
            assert_eq!(battle.scenario_rng, expected);
        }
    }

    #[test]
    fn large_surface_keeps_all_cells_and_reindexes_after_swap_and_clear() {
        let mut b = Battle::new(128, 64, vec![], vec![false; 8192]);
        for n in 0..5000 {
            let x = (n % 128) as i16;
            let y = (n / 128) as i16;
            assert!(b.field_add_overlay(FieldOverlay {
                x, y, overlay_id: 1, value: 0, wall_hp: 0,
            }));
            assert!(b.field_add_smudge(FieldSmudge {
                x, y, kind: 1, width: 1, height: 1, crater: true, burn: false,
            }));
        }
        assert_eq!(b.field_overlays().len(), 5000);
        assert_eq!(b.field_smudges().len(), 5000);
        let mut last = *b.field_overlays().last().unwrap();
        assert!(b.field_clear_overlay(0, 0));
        last.value = 42;
        assert!(b.field_add_overlay(last));
        assert_eq!(b.field_overlays().len(), 4999);
        assert_eq!(b.field_overlays()[0], last);
        assert!(b.field_clear_overlay(i32::from(last.x), i32::from(last.y)));
        assert!(!b.field_clear_overlay(i32::from(last.x), i32::from(last.y)));
        let smudge = *b.field_smudges().last().unwrap();
        b.field_clear_smudges();
        assert!(b.field_add_smudge(smudge));
        assert_eq!(b.field_smudges(), &[smudge]);
        let wide = FieldSmudge { x: 15, y: 50, width: 2, height: 2, ..smudge };
        assert!(b.field_place_mark(wide));
        let inside = FieldSmudge { x: 16, y: 51, ..smudge };
        assert!(!b.field_place_mark(inside));
        b.field_clear_smudges();
        assert!(b.field_place_mark(inside));
    }

    #[test]
    fn debris_expires_even_when_it_would_bounce_on_the_last_tick() {
        let mut b = Battle::new(2, 1, vec![], vec![false; 2]);
        for seed in 0..300 {
            assert!(b.field_spawn_debris(0, 0, 0, -100, -100, 1, 0, 0, 1000, seed));
        }
        assert_eq!(b.field.debris.len(), 300);
        b.tick_debris();
        assert!(b.field.debris.is_empty());
    }

    #[test]
    fn overlapping_gas_batches_keep_their_lifetimes_and_all_expiry_events() {
        let mut b = Battle::new(2, 1, vec![], vec![false; 2]);
        for kind in 0..65 {
            assert!(b.field_spawn_gas(0, 0, kind, 8, 0, 0, 1, 2));
        }
        assert!(b.field_spawn_gas(0, 0, 0, 100, 0, 0, 1, 1));
        b.tick_gas();
        assert_eq!(b.field.gas.len(), 520);
        b.tick += 1;
        b.tick_gas();
        assert!(b.field.gas.is_empty());
        let mut events = Vec::new();
        b.field_drain_gas_events(&mut events);
        assert_eq!(events.len(), 1140);
        let expired: alloc::collections::BTreeSet<_> =
            events.iter().filter(|e| e.expired).map(|e| e.id).collect();
        assert_eq!(expired.len(), 620);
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

    #[test]
    fn collect_ground_returns_all_sub_cell_infantry() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            vec![false; 8],
        );
        // Force three infantry onto one cell with distinct sub-cells.
        for u in &mut b.units {
            u.x = 1;
            u.y = 0;
        }
        b.reseed_infantry_subs();
        let mut ids = Vec::new();
        b.collect_ground_at_cell(1, 0, &mut ids);
        assert_eq!(ids, [1, 2, 3], "spatial query must list every sub-cell holder");
        // Gas damage path uses the same collector — all three must be reachable.
        b.gas_damage_cell(1, 0, 1);
        assert!(b.units.iter().all(|u| u.hp == default_hp(KIND_INFANTRY) - 1));
    }

    #[test]
    fn release_does_not_leave_stayer_blocked() {
        let mut b = Battle::new(
            3,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            ],
            vec![false; 3],
        );
        for u in &mut b.units {
            u.x = 0;
            u.y = 0;
        }
        b.reseed_infantry_subs();
        b.infantry_release_at(1, 0, 0);
        let slots = b.occ_subs.sub_slots(0, 0).unwrap();
        assert!(
            slots.slots().iter().any(|&id| id == 2),
            "stayer must keep its sub-cell"
        );
        assert!(
            !slots.slots().iter().any(|&id| id == 1),
            "leaver must not leave a ghost claim"
        );
    }

    #[test]
    fn ambient_rate_wait_then_step_reaches_target() {
        let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
        // rate 0.2 → wait = 60*15*200/1000 = 180; step 0.5 → 500 milli.
        b.field_set_globals(FieldGlobals {
            ambient_change_rate_1000: 200,
            ambient_change_step_1000: 500,
        });
        b.field_set_lighting(LightingState {
            ambient: 1000,
            red: 1000,
            green: 1000,
            blue: 1000,
        });
        b.field_set_target_ambient(500);
        assert!(b.field_lighting_pending());
        // First tick arms the wait and consumes one.
        b.tick_field();
        assert_eq!(b.field_lighting().ambient, 1000);
        for _ in 0..179 {
            b.tick_field();
            assert_eq!(b.field_lighting().ambient, 1000);
        }
        // Wait elapsed → one step of 500.
        b.tick_field();
        assert_eq!(b.field_lighting().ambient, 500);
        assert!(!b.field_lighting_pending());
    }

    #[test]
    fn set_lighting_keeps_pending_rgb_targets() {
        let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
        b.field_set_globals(FieldGlobals {
            ambient_change_rate_1000: 0,
            ambient_change_step_1000: 1000,
        });
        b.field_set_target_red(300);
        b.field_set_lighting(LightingState {
            ambient: 870,
            red: 300,
            green: 400,
            blue: 750,
        });
        assert!(b.field_lighting_pending(), "ion snap must not drop retint targets");
        assert_eq!(b.field_lighting().red, 300);
        // rate 0 → wait 0 → step immediately toward target (already there → clear).
        b.tick_field();
        assert!(!b.field_lighting_pending());
    }

    #[test]
    fn rgb_channels_step_together_under_shared_wait() {
        let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
        b.field_set_globals(FieldGlobals {
            ambient_change_rate_1000: 0,
            ambient_change_step_1000: 250,
        });
        b.field_set_lighting(LightingState::default());
        b.field_set_target_red(500);
        b.field_set_target_green(500);
        b.field_set_target_blue(500);
        b.tick_field(); // arm + wait 0 + step
        let lit = b.field_lighting();
        assert_eq!((lit.red, lit.green, lit.blue), (750, 750, 750));
        b.tick_field();
        let lit = b.field_lighting();
        assert_eq!((lit.red, lit.green, lit.blue), (500, 500, 500));
        assert!(!b.field_lighting_pending());
    }
}
