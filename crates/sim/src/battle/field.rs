//! Global map field simulation: radiation, crates, bridges, overlays, lighting,
//! smudges, debris, and gas clouds.
//!
//! Active gas particles take their turn between weapon dispatch and
//! projectile impact. The field pass then admits new particles. Standalone
//! callers can run both passes with [`Battle::tick_field`].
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
mod gas;
mod radiation;
pub use gas::{GasEmitter, GasProfile, GasSample};
mod walls;

pub use walls::WallMaterial;

use alloc::{collections::BTreeMap, vec::Vec};

use super::{Battle, MOBILITY_FLY, MOBILITY_LAND, TICKS_PER_SECOND};

pub use bridges::{BridgeHead, BridgeKind, BridgePiece, BridgeSpec, overlay_ids};
pub use crates::{CrateBonuses, CrateGrant, CrateRules, FieldCrate, PowerupKind, PowerupWeight};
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

/// Terrain effect resolved at the middle of an animation. Dimensions and
/// timing come from the animation's art, the available marks from the map.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GroundEffect {
    pub crater: bool,
    pub scorch: bool,
    pub big: bool,
    pub wide: bool,
    pub delay: u32,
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

#[derive(Default)]
struct MarkCatalog {
    width: usize,
    allowed: Vec<bool>,
    rows: Vec<FieldSmudge>,
    candidates: Vec<FieldSmudge>,
}

impl MarkCatalog {
    fn accepts(&self, x: usize, y: usize) -> bool {
        x < self.width
            && self
                .allowed
                .get(y.saturating_mul(self.width).saturating_add(x))
                == Some(&true)
    }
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
    drift_y: i8,
    drift_z: i8,
    remaining: u16,
    damage_left: u16,
    damage_period: u16,
    damage: u16,
    state: u8,
    lifetime: u16,
    profile: Option<u16>,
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

/// Timing for a finite death sequence. All offsets are in simulation ticks.
/// Only the interval between the authored loop boundaries is repeated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeathSequence {
    frames: u32,
    step: u32,
    start: u32,
    span: u32,
    extra: u32,
}

impl DeathSequence {
    pub fn new(frames: u32, step: u32, start: u32, end: u32, passes: u32) -> Self {
        let step = step.max(1);
        let start = start.min(frames);
        let span = end.min(frames).saturating_sub(start).saturating_mul(step);
        let extra = span.saturating_mul(passes.saturating_sub(1));
        Self {
            frames,
            step,
            start: start.saturating_mul(step),
            span,
            extra,
        }
    }

    pub fn duration(self) -> u32 {
        self.frames
            .saturating_mul(self.step)
            .saturating_add(self.extra)
    }

    pub fn image_age(self, elapsed: u32) -> u32 {
        if elapsed < self.start || self.extra == 0 {
            elapsed
        } else if elapsed - self.start < self.extra {
            self.start + (elapsed - self.start) % self.span
        } else {
            elapsed - self.extra
        }
    }
}

#[derive(Clone, Copy)]
struct GasPending {
    animation: u64,
    contact_age: u32,
    tick: u32,
    count: u16,
    profile: Option<u16>,
    mark: Option<GroundEffect>,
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
    mark_catalog: MarkCatalog,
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
    gas_profiles: Vec<GasProfile>,
    gas_emitters: Vec<Option<GasEmitter>>,
    death_marks: Vec<Option<GroundEffect>>,
    death_sequences: Vec<DeathSequence>,
    /// Reused ground-occupant ids for one cell (radiation / gas / crates / debris).
    pub(super) cell_scratch: Vec<u32>,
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
        self.tick_radiation(self.field.radiation.step.saturating_add(1));
        self.visit_live_gas();
        self.settle_field();
    }

    pub(super) fn settle_field(&mut self) {
        self.tick_rad_deployers();
        self.tick_crates();
        self.tick_bridges();
        self.tick_lighting();
        self.tick_debris();
        self.admit_field_gas();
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
        if let Some(stack) = self.air_transit.get(&ci) {
            for &mark in stack {
                push_occ_mark(self, mark, out);
            }
        }
        if out.len() != before {
            out.sort_unstable();
            out.dedup();
        }
    }

    /// Drop per-unit field rows when a unit leaves the battle.
    pub fn field_forget(&mut self, id: u32) {
        self.field.radiation.forget_unit(id);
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
    pub fn field_add_overlay_with_crushability(
        &mut self,
        overlay: FieldOverlay,
        crushable: bool,
    ) -> bool {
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
        let Some(wall) = self.remove_overlay_record(sx, sy, false) else {
            return false;
        };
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
        let alloc::collections::btree_map::Entry::Occupied(entry) = entry else {
            return None;
        };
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

    /// Install the scenario's terrain mask and ordered mark types without
    /// disturbing marks already placed by the map or restored from a save.
    pub fn field_configure_marks(
        &mut self,
        width: usize,
        allowed: Vec<bool>,
        rows: Vec<FieldSmudge>,
    ) {
        self.field.mark_catalog = MarkCatalog {
            width,
            allowed,
            candidates: Vec::with_capacity(rows.len()),
            rows,
        };
    }

    /// Resolve a mark when its source reaches the ground. A large mark can
    /// lie under a structure. A wide impact accepts all sizes. In either
    /// case, size is a preference among legal footprints of the same family.
    pub fn field_resolve_mark(
        &mut self,
        x: i32,
        y: i32,
        burn: bool,
        large: bool,
        wide: bool,
    ) -> bool {
        let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) else {
            return false;
        };
        if !self.field.mark_catalog.accepts(x as usize, y as usize) {
            return false;
        }
        let mut candidates = core::mem::take(&mut self.field.mark_catalog.candidates);
        candidates.clear();
        let mut preferred = false;
        let mut previous = None;
        for index in 0..self.field.mark_catalog.rows.len() {
            let row = self.field.mark_catalog.rows[index];
            if !(if burn { row.burn } else { row.crater }) {
                continue;
            }
            let fits = if large {
                row.width > 1 && row.height > 1
            } else {
                wide || (row.width == 1 && row.height == 1)
            };
            if preferred && !fits {
                continue;
            }
            let mark = FieldSmudge { x, y, ..row };
            // Adjacent variants normally share a footprint. Check it once
            // while preserving catalog order, including custom mixed sizes.
            let size = (row.width, row.height);
            let clear = match previous {
                Some((last, clear)) if last == size => clear,
                _ => self.mark_footprint_clear(mark, large),
            };
            previous = Some((size, clear));
            if !clear {
                continue;
            }
            if fits && !preferred {
                preferred = true;
                candidates.clear();
            }
            candidates.push(mark);
        }
        let pick = self.field_choose_mark(&candidates);
        self.field.mark_catalog.candidates = candidates;
        pick.is_some_and(|mark| self.field_add_smudge(mark))
    }

    /// Resolve a mixed scorch/crater animation once, before looking at the
    /// ground or at the number of usable art variants.
    pub fn field_mark_is_burn(&mut self, scorch: bool, crater: bool) -> bool {
        const HIGHEST: u32 = i32::MAX as u32 - 1;
        scorch && (!crater || self.scenario_rng.range(0..=HIGHEST) <= HIGHEST / 2)
    }

    pub fn field_apply_ground_effect(&mut self, x: i32, y: i32, effect: GroundEffect) -> bool {
        if !effect.scorch && !effect.crater {
            return false;
        }
        let burn = self.field_mark_is_burn(effect.scorch, effect.crater);
        self.field_resolve_mark(x, y, burn, !burn && effect.big, effect.wide)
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
                (0..i16::from(m.width))
                    .map(move |dx| (m.x.saturating_add(dx), m.y.saturating_add(dy)))
            })
        };
        if smudge.width == 0
            || smudge.height == 0
            || !self.in_bounds(i32::from(smudge.x), i32::from(smudge.y))
            || !self.in_bounds(
                i32::from(smudge.x) + i32::from(smudge.width) - 1,
                i32::from(smudge.y) + i32::from(smudge.height) - 1,
            )
        {
            return false;
        }
        let key = (smudge.x, smudge.y);
        let existing = self.field.smudge_at.get(&key).copied();
        if cells(smudge).any(|cell| {
            self.field
                .smudge_at
                .get(&cell)
                .is_some_and(|&i| Some(i) != existing)
        }) {
            return false;
        }
        let i = if let Some(i) = existing {
            let old = self.field.smudges[i];
            if (old.x, old.y) != key {
                return false;
            }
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
        self.mark_footprint_clear(mark, false)
    }

    fn mark_footprint_clear(&mut self, mark: FieldSmudge, under_structure: bool) -> bool {
        if !(mark.crater || mark.burn) || mark.width == 0 || mark.height == 0 {
            return false;
        }
        if !under_structure {
            self.ensure_occupancy();
        }
        for dy in 0..mark.height {
            for dx in 0..mark.width {
                let x = i32::from(mark.x) + i32::from(dx);
                let y = i32::from(mark.y) + i32::from(dy);
                if !self.in_bounds(x, y)
                    || (self.field.mark_catalog.width != 0
                        && !self.field.mark_catalog.accepts(x as usize, y as usize))
                    || self.field.overlay_blocks_crate(x, y)
                    || self.field.smudge_at.contains_key(&(x as i16, y as i16))
                {
                    return false;
                }
                if under_structure {
                    continue;
                }
                let mut ids = core::mem::take(&mut self.field.cell_scratch);
                self.collect_ground_at_cell(x, y, &mut ids);
                let blocked = ids.iter().any(|&id| {
                    self.index_of(id).is_some_and(|i| {
                        self.units[i].kind == super::KIND_BASE && self.units[i].hp > 0
                    })
                });
                self.field.cell_scratch = ids;
                if blocked {
                    return false;
                }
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
        let vz =
            min_z_vel.saturating_add((z_span * (xorshift(&mut rng) as i32 % 1000) / 1000) as i16);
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
            if !expired
                && grounded
                && self.field.debris[i].elasticity_1000 > 0
                && self.field.debris[i].vz.unsigned_abs() >= 1
            {
                // Bounce once.
                let e = i32::from(self.field.debris[i].elasticity_1000);
                self.field.debris[i].vz = (-i32::from(self.field.debris[i].vz) * e / 1000) as i16;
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
                self.record_campaign_event(super::CampaignEvent::Destroyed { id, attacker: 0 });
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
        _kind: u16,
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
            animation: 0,
            contact_age: 0,
            tick,
            count: u16::from(count),
            mark: None,
            damage,
            period: damage_period.max(1),
            lifetime: lifetime.max(1),
            profile: None,
            x_lep: x.saturating_mul(LEPTONS) + LEPTONS / 2,
            y_lep: y.saturating_mul(LEPTONS) + LEPTONS / 2,
            z_lep: 8,
        });
        true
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
    fn foundation_chooses_its_footprint_before_the_first_blast() {
        use crate::battle::{KIND_BASE, UnitAbilityBind};
        use crate::combat::debris::Profile;
        let base = Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 100,
            kind: KIND_BASE,
        };
        let mut battle = Battle::new(5, 5, vec![base], vec![false; 25]);
        assert!(battle.reserve_structure(1, 2, 2));
        assert!(battle.configure_abilities(
            1,
            UnitAbilityBind {
                type_key: 3,
                ..Default::default()
            }
        ));
        battle.set_loss_profiles(BTreeMap::from([(
            3,
            Profile {
                explosions: 4,
                ..Default::default()
            },
        )]));
        let mark = |kind, burn: bool| FieldSmudge {
            x: 0,
            y: 0,
            kind,
            width: 2,
            height: 2,
            crater: !burn,
            burn,
        };
        battle.field_configure_marks(
            5,
            vec![true; 25],
            vec![
                mark(1, true),
                mark(2, false),
                FieldSmudge {
                    width: 1,
                    height: 1,
                    ..mark(5, false)
                },
                mark(3, true),
                mark(4, false),
            ],
        );
        // Normal impacts cannot put a mark beneath a standing building.
        assert!(!battle.field_resolve_mark(1, 1, false, false, true));
        battle.seed_scenario(3);
        let mut expected = battle.scenario_rng.clone();
        let burn = expected.range(0..=99) < 50;
        let first = if burn { 1 } else { 2 };
        let kind = first + 2 * expected.range(0..=1) as u16;
        battle.admit_combat_loss(0);
        assert_eq!(
            battle.field_smudges(),
            &[FieldSmudge {
                x: 1,
                y: 1,
                ..mark(kind, burn)
            }]
        );
        let bursts = &battle.combat_loss(1).unwrap().bursts;
        assert_eq!(bursts.len(), 4);
        for burst in bursts {
            expected.next_u32(); // heading
            assert_eq!(burst.delay, expected.range(0..=3));
            assert_eq!(burst.index, expected.next_u32() as usize % 4);
        }
        // The mark is already present when the next cell effect is visited.
        assert!(!battle.field_resolve_mark(2, 2, burn, true, true));
        assert_eq!(battle.scenario_rng, expected);
    }

    #[test]
    fn catalog_install_respects_authored_cells_and_rejects_blocked_extensions() {
        let mut b = Battle::new(4, 4, vec![], vec![false; 16]);
        let small = FieldSmudge {
            x: 0,
            y: 0,
            kind: 1,
            width: 1,
            height: 1,
            crater: false,
            burn: true,
        };
        let existing = FieldSmudge {
            x: 2,
            y: 2,
            ..small
        };
        assert!(b.field_add_smudge(existing));
        let pair = FieldSmudge {
            width: 2,
            height: 2,
            kind: 2,
            ..small
        };
        let mut allowed = vec![true; 16];
        allowed[5] = false;
        b.field_configure_marks(
            4,
            allowed,
            vec![pair, small, FieldSmudge { kind: 3, ..pair }],
        );
        let expected = b.scenario_rng.clone();
        assert!(!b.field_resolve_mark(2, 2, true, true, true));
        assert!(!b.field_resolve_mark(1, 1, true, true, true));
        assert!(!b.field_resolve_mark(0, 0, false, true, true));
        assert!(b.field_resolve_mark(0, 0, true, true, true));
        assert_eq!(b.field_smudges(), &[existing, small]);
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn marks_share_the_scenario_stream_and_only_draw_for_real_choices() {
        let mut battle = Battle::new(4, 1, vec![], vec![false; 4]);
        let mut expected = battle.scenario_rng.clone();
        let mark = FieldSmudge {
            x: 0,
            y: 0,
            kind: 1,
            width: 1,
            height: 1,
            crater: true,
            burn: false,
        };
        assert!(!battle.field_mark_is_burn(false, true));
        assert!(battle.field_mark_is_burn(true, false));
        assert_eq!(battle.field_choose_mark(&[]), None);
        assert_eq!(battle.field_choose_mark(&[mark]), Some(mark));
        assert_eq!(battle.scenario_rng, expected);
        let candidates = [
            mark,
            FieldSmudge { kind: 2, ..mark },
            FieldSmudge { kind: 3, ..mark },
        ];
        for _ in 0..12 {
            let roll = expected.range(0..=2_147_483_646);
            assert_eq!(battle.field_mark_is_burn(true, true), roll < 1_073_741_824);
            let index = expected.range(0..=2);
            assert_eq!(
                battle.field_choose_mark(&candidates),
                Some(candidates[index as usize])
            );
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
                x,
                y,
                overlay_id: 1,
                value: 0,
                wall_hp: 0,
            }));
            assert!(b.field_add_smudge(FieldSmudge {
                x,
                y,
                kind: 1,
                width: 1,
                height: 1,
                crater: true,
                burn: false,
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
        let wide = FieldSmudge {
            x: 15,
            y: 50,
            width: 2,
            height: 2,
            ..smudge
        };
        assert!(b.field_place_mark(wide));
        let inside = FieldSmudge {
            x: 16,
            y: 51,
            ..smudge
        };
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
    fn particles_alive_during_fire_are_not_advanced_again_on_field_settlement() {
        let mut b = Battle::new(4, 4, vec![], vec![false; 16]);
        b.set_campaign(true);
        assert!(b.field_spawn_gas(0, 0, 0, 1, 0, 0, 2, 8));
        b.tick();
        let old = b.field.gas[0].remaining;
        assert!(b.field_spawn_gas(1, 1, 0, 1, 0, 0, 2, 8));
        b.tick();
        assert_eq!(b.field.gas.len(), 2);
        let mut events = Vec::new();
        b.field_drain_gas_events(&mut events);
        assert_eq!(events.len(), 3);
        assert_eq!(b.field.gas[0].remaining, old - 1);
        assert_eq!(b.field.gas[1].damage_left, 1);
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
    fn gas_scatter_honors_the_receivers_guard_and_human_settings() {
        use crate::battle::{CombatDamage, Order, SIDE_ENEMY};
        for (side, scatter, moves) in [
            (SIDE_ENEMY, true, true),
            (SIDE_ENEMY, false, false),
            (SIDE_PLAYER, true, false),
        ] {
            let mut b = Battle::new(9, 9, vec![u(1, side, KIND_INFANTRY, 4, 4)], vec![false; 81]);
            b.set_campaign(true);
            b.set_combat_damage(CombatDamage {
                guard_scatter: scatter,
                player_scatter: false,
                ..Default::default()
            });
            b.scenario_ground_guard(1, 26);
            assert!(b.field_spawn_gas(4, 4, 0, 3, 0, 5, 1, 1));
            b.tick_gas();
            assert_eq!(b.units[0].hp, 85);
            assert_eq!(matches!(b.agents[0].order, Order::Move { .. }), moves);
        }
    }

    #[test]
    fn each_death_releases_its_particles_before_choosing_its_ground_mark() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            ],
            vec![false; 8],
        );
        b.seed_scenario(3);
        b.field_configure_marks(
            4,
            vec![true; 8],
            (1..=6)
                .map(|kind| FieldSmudge {
                    x: 0,
                    y: 0,
                    kind,
                    width: 1,
                    height: 1,
                    crater: false,
                    burn: true,
                })
                .collect(),
        );
        b.set_death_gas(
            vec![GasProfile {
                lifetime: 1000,
                ..Default::default()
            }],
            vec![GasEmitter {
                infantry_death: 8,
                profile: 0,
                count: 3,
                delay: 2,
            }],
        );
        let mut marks = vec![None; 9];
        let effect = GroundEffect {
            delay: 2,
            scorch: true,
            ..Default::default()
        };
        marks[7] = Some(effect);
        marks[8] = Some(effect);
        b.set_death_marks(marks);
        let mut expected = b.scenario_rng.clone();
        for (i, code) in [8, 8, 7].into_iter().enumerate() {
            b.units[i].hp = 0;
            b.combat_fell(i, code);
        }
        b.tick = 2;
        b.tick_gas();
        assert!(b.field_smudges().is_empty() && b.field.gas.is_empty());
        assert_eq!(b.scenario_rng, expected);
        b.tick = 3;
        b.tick_gas();
        assert_eq!((b.field.gas.len(), b.field_smudges().len()), (6, 3));
        for i in 0..3 {
            if i < 2 {
                for p in &b.field.gas[i * 3..i * 3 + 3] {
                    let roll = (expected.next_u32() as i32).unsigned_abs();
                    assert_eq!(p.remaining, 1000 + (roll % 1000) as u16);
                }
            }
            let mark = b.field_smudges()[i];
            assert_eq!((mark.x, mark.y), (i as i16, 0));
            assert_eq!(mark.kind, expected.range(1..=6) as u16);
        }
        assert_eq!(b.scenario_rng, expected);
        assert!(b.field.gas_pending.is_empty());
    }

    #[test]
    fn elevated_death_retains_particles_without_a_ground_mark_draw() {
        let mut b = Battle::new(2, 2, vec![], vec![false; 4]);
        b.field_configure_marks(
            2,
            vec![true; 4],
            (1..=2)
                .map(|kind| FieldSmudge {
                    x: 0,
                    y: 0,
                    kind,
                    width: 1,
                    height: 1,
                    crater: true,
                    burn: false,
                })
                .collect(),
        );
        b.set_death_gas(
            vec![GasProfile {
                lifetime: 3,
                ..Default::default()
            }],
            vec![GasEmitter {
                infantry_death: 3,
                profile: 0,
                count: 1,
                delay: 0,
            }],
        );
        let mut marks = vec![None; 4];
        marks[3] = Some(GroundEffect {
            crater: true,
            ..Default::default()
        });
        b.set_death_marks(marks);
        let mut expected = b.scenario_rng.clone();
        expected.next_u32();
        b.emit_death_effect(3, [0, 0, 512], false);
        b.tick = 1;
        b.tick_gas();
        assert_eq!(b.field.gas.len(), 1);
        assert_eq!(b.field.gas[0].z_lep, 512);
        assert!(b.field_smudges().is_empty());
        assert_eq!(b.scenario_rng, expected);
    }

    #[test]
    fn death_gas_waits_for_animation_then_doses_every_occupant_and_chains_once() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            ],
            vec![false; 12],
        );
        for unit in &mut b.units {
            unit.x = if unit.id == 4 { 2 } else { 1 };
            unit.hp = 75;
        }
        b.reseed_infantry_subs();
        b.set_campaign(true);
        b.set_death_gas(
            vec![GasProfile {
                advance: 4,
                end_state: 20,
                lifetime: 1000,
                damage: 5,
                period: 30,
                verses: [1000; 11],
                poison: true,
                infantry_death: 8,
                next: None,
                ..Default::default()
            }],
            vec![GasEmitter {
                infantry_death: 8,
                profile: 0,
                count: 3,
                delay: 17,
            }],
        );
        b.tick = 34;
        b.units[0].hp = 0;
        b.combat_fell(0, 8);
        b.units[2].hp = 15;
        let mut expected = b.scenario_rng.clone();
        for tick in 35..=81 {
            b.tick = tick;
            b.tick_gas();
            assert_eq!(b.units[1].hp, 75);
            assert_eq!(b.active_gas().count(), if tick < 52 { 0 } else { 3 });
            if tick == 52 {
                for p in &b.field.gas {
                    let roll = (expected.next_u32() as i32).unsigned_abs();
                    assert_eq!(p.remaining, 1000 + (roll % 1000) as u16);
                    assert_eq!((p.state, p.damage_left), (0, 30));
                }
                assert_eq!(b.scenario_rng, expected);
            } else if tick == 53 {
                assert!(b.field.gas.iter().all(|p| p.damage_left == 29));
            }
        }
        b.tick = 82;
        b.tick_gas();
        assert_eq!((b.units[1].hp, b.units[2].hp, b.units[3].hp), (60, 0, 75));
        assert_eq!(b.field.gas_pending.len(), 1);
        for tick in 83..=100 {
            b.tick = tick;
            b.tick_gas();
            assert_eq!(b.active_gas().count(), if tick < 100 { 3 } else { 6 });
        }
        assert!(b.field.gas_pending.is_empty());
        assert_eq!(
            b.field.gas.iter().filter(|p| p.damage_left == 30).count(),
            3
        );
        assert!(b.field.gas_events.is_empty());
    }

    #[test]
    fn gas_moves_after_dosing_and_successor_starts_on_the_following_step() {
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            ],
            vec![false; 2],
        );
        b.set_campaign(true);
        b.set_death_gas(
            vec![
                GasProfile {
                    lifetime: 1,
                    damage: 5,
                    period: 1,
                    verses: [1000; 11],
                    next: Some(1),
                    ..Default::default()
                },
                GasProfile {
                    lifetime: 1,
                    period: 60,
                    start_frame: 23,
                    ..Default::default()
                },
            ],
            vec![],
        );
        b.field.gas_pending.push(GasPending {
            animation: 0,
            contact_age: 0,
            tick: 1,
            count: 1,
            profile: Some(0),
            mark: None,
            x_lep: LEPTONS - 1,
            y_lep: LEPTONS / 2,
            z_lep: 5,
            damage: 5,
            period: 1,
            lifetime: 1,
        });
        let hp = b.units[0].hp;
        b.tick = 1;
        b.tick_gas();
        let parent = b.field.gas[0].id;
        b.field.gas[0].drift_x = 2;
        assert_eq!(b.units[0].hp, hp);
        b.tick = 2;
        b.tick_gas();
        assert_eq!((b.units[0].hp, b.units[1].hp), (hp - 5, hp));
        assert_eq!(b.field.gas.len(), 1);
        let child = b.field.gas[0];
        assert_ne!(child.id, parent);
        assert_eq!((child.x_lep, child.drift_x), (LEPTONS + 1, 2));
        assert_eq!((child.remaining, child.damage_left), (1, 60));
        assert_eq!(b.active_gas().next().unwrap().frame, 23);
        b.tick = 3;
        b.tick_gas();
        assert!(b.field.gas.is_empty());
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
        b.set_campaign(true);
        // Force three infantry onto one cell with distinct sub-cells.
        for u in &mut b.units {
            u.x = 1;
            u.y = 0;
        }
        b.reseed_infantry_subs();
        let mut ids = Vec::new();
        b.collect_ground_at_cell(1, 0, &mut ids);
        assert_eq!(
            ids,
            [1, 2, 3],
            "spatial query must list every sub-cell holder"
        );
        // Gas damage path uses the same collector — all three must be reachable.
        assert!(b.field_spawn_gas(1, 0, 0, 1, 0, 1, 1, 1));
        b.tick_gas();
        assert!(
            b.units
                .iter()
                .all(|u| u.hp == default_hp(KIND_INFANTRY) - 1)
        );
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
        assert!(
            b.field_lighting_pending(),
            "ion snap must not drop retint targets"
        );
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
