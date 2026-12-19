//! Instant and multi-tick strike effects: Nuke, Iron Curtain, Force Shield,
//! Genetic Mutator, Psychic Dominator, Psychic Reveal, Spy Plane.

use std::collections::HashMap;

use rera21_sim::battle::{Battle, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, Unit};

use super::super::{MAX_UNITS, UnitMeta, advance_next_id, configure_techno};
use super::powers::{
    PowerGlobals, Powers, ShieldKind, CAPTURE_BAND_COUNTS, CELL_3X3, NATIVE_SPREAD,
};
use crate::rules::Rules;

const MUTATE_EXPLOSION_DAMAGE: i32 = 10_000;
const DEFAULT_IRON_FRAMES: u32 = 750;
const DEFAULT_FORCE_FRAMES: u32 = 400;
const DEFAULT_FORCE_RADIUS: i32 = 10;
const DEFAULT_FORCE_BLACKOUT: u32 = 800;
const DEFAULT_DOMINATOR_RANGE: i32 = 2;
const DEFAULT_DOMINATOR_DAMAGE: i32 = 50;
const DEFAULT_DOMINATOR_FIRE_PCT: u32 = 75;
const DEFAULT_REVEAL_RADIUS: i32 = 10;
const DEFAULT_CAMERA_RANGE: i32 = 9;
const SPY_PLANE_TYPE: &str = "SPYP";
const SPY_APPROACH_GATE: i32 = 3;

#[derive(Clone, Debug, Default)]
pub(super) struct StrikeGlobals {
    pub iron_frames: u32,
    pub force_frames: u32,
    pub force_radius: i32,
    pub force_blackout: u32,
    pub dominator_range: i32,
    pub dominator_damage: i32,
    pub dominator_warhead: String,
    pub dominator_fire_pct: u32,
    /// Rising phase length when animation tables are absent (ticks).
    pub dominator_rise_ticks: u32,
    pub dominator_second_ticks: u32,
    /// AudioVisual AmbientChangeStep milliscale (sky ambient ramp).
    pub ambient_step_1000: i32,
    /// Map DominatorAmbientChangeRate → ticks between ambient steps.
    pub dominator_interval: u32,
    /// DominatorAmbient milliscale target for the sky ramp.
    pub dominator_ambient_1000: i32,
    pub psychic_reveal_radius: i32,
    pub mutate_explosion: bool,
    pub mutate_warhead: String,
    pub mutate_explosion_warhead: String,
    /// AnimToInfantry[0] / BRUTE — infantry type spawned by genetic mutator.
    pub mutate_infantry: String,
    pub camera_range: i32,
    /// Pending blackout duration after Force Shield (session must apply).
    pub last_blackout: u32,
}

impl StrikeGlobals {
    pub(super) fn apply_defaults(&mut self) {
        if self.iron_frames == 0 {
            self.iron_frames = DEFAULT_IRON_FRAMES;
        }
        if self.force_frames == 0 {
            self.force_frames = DEFAULT_FORCE_FRAMES;
        }
        if self.force_radius <= 0 {
            self.force_radius = DEFAULT_FORCE_RADIUS;
        }
        if self.force_blackout == 0 {
            self.force_blackout = DEFAULT_FORCE_BLACKOUT;
        }
        if self.dominator_range < 0 {
            self.dominator_range = DEFAULT_DOMINATOR_RANGE;
        }
        if self.dominator_damage == 0 {
            self.dominator_damage = DEFAULT_DOMINATOR_DAMAGE;
        }
        if self.dominator_fire_pct == 0 {
            self.dominator_fire_pct = DEFAULT_DOMINATOR_FIRE_PCT;
        }
        if self.dominator_rise_ticks == 0 {
            self.dominator_rise_ticks = 45;
        }
        if self.dominator_second_ticks == 0 {
            self.dominator_second_ticks = 30;
        }
        if self.ambient_step_1000 <= 0 {
            self.ambient_step_1000 = 200;
        }
        if self.dominator_interval == 0 {
            self.dominator_interval = 1;
        }
        if self.dominator_ambient_1000 == 0 {
            self.dominator_ambient_1000 = 1500;
        }
        if self.psychic_reveal_radius <= 0 {
            self.psychic_reveal_radius = DEFAULT_REVEAL_RADIUS;
        }
        if self.camera_range <= 0 {
            self.camera_range = DEFAULT_CAMERA_RANGE;
        }
        if self.mutate_infantry.is_empty() {
            self.mutate_infantry = "BRUTE".into();
        }
    }
}

// ——— Nuke ————————————————————————————————————————————————————————————————

pub(super) struct NukeEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    pub weapon: String,
    /// Rules weapon Damage (0 → warhead fallback defaults).
    damage: i32,
    /// Linked warhead id for spread / edge.
    warhead: String,
    fired: bool,
}

impl NukeEffect {
    pub(super) fn new(
        side: u8,
        x: i32,
        y: i32,
        weapon: String,
        damage: i32,
        warhead: String,
    ) -> Self {
        Self {
            side,
            x,
            y,
            weapon,
            damage,
            warhead,
            fired: false,
        }
    }

    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        nuke_silos: &HashMap<String, bool>,
        powers: &mut Powers,
    ) -> bool {
        if self.fired {
            return true;
        }
        self.fired = true;
        let _ = globals;
        let (damage, spread_256, edge_1000, verses) =
            resolve_weapon_blast(rules, &self.weapon, self.damage, &self.warhead);
        // Prefer a living nuke silo on the firing side as attribution.
        let firer = find_silo(battle, meta, nuke_silos, self.side).unwrap_or(0);
        let radius = ((u32::from(spread_256) + 255) / 256) as i32;
        let mut scratch = Vec::new();
        battle.power_units_ring(self.x, self.y, radius.max(1), &mut scratch);
        for &id in &scratch {
            if !powers.allows_damage(battle, id) {
                continue;
            }
            let dist = battle
                .units()
                .iter()
                .find(|u| u.id == id)
                .map(|u| (u.x - self.x).abs().max((u.y - self.y).abs()))
                .unwrap_or(0);
            let dmg = if dist == 0 || radius <= 0 {
                damage
            } else {
                let edge = i32::from(edge_1000).min(1000);
                let t = (radius - dist).saturating_mul(1000) / radius.max(1);
                let scale = edge + (1000 - edge).saturating_mul(t) / 1000;
                damage.saturating_mul(scale) / 1000
            };
            let _ = battle.power_damage_versed(id, dmg.max(1), firer, self.side, &verses);
        }
        true
    }
}

fn resolve_weapon_blast(
    rules: &Rules,
    weapon: &str,
    weapon_damage: i32,
    warhead_name: &str,
) -> (i32, u16, u16, Vec<i32>) {
    let mut damage = weapon_damage;
    let mut spread = 512u16;
    let mut edge = 500u16;
    let mut verses = Vec::new();
    let wh_name = if warhead_name.is_empty() {
        weapon
    } else {
        warhead_name
    };
    if let Some(wh) = rules.warhead(wh_name) {
        spread = wh.spread_256.max(256);
        edge = wh.edge_1000;
        verses = wh.verses.clone();
    } else {
        for name in ["Nuke", "NukeWarhead", "CSSA"] {
            if let Some(wh) = rules.warhead(name) {
                spread = wh.spread_256.max(512);
                edge = wh.edge_1000;
                verses = wh.verses.clone();
                break;
            }
        }
    }
    if damage <= 0 {
        damage = 1000;
    }
    (damage, spread, edge, verses)
}

fn find_silo(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    nuke_silos: &HashMap<String, bool>,
    side: u8,
) -> Option<u32> {
    let mut best = None;
    for u in battle.units() {
        if u.hp <= 0 || u.kind != KIND_BASE || u.side != side {
            continue;
        }
        let Some(tid) = meta.get(&u.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if nuke_silos
            .get(&tid.to_ascii_lowercase())
            .copied()
            .unwrap_or(false)
        {
            best = Some(match best {
                Some(id) if id < u.id => id,
                _ => u.id,
            });
        }
    }
    best
}

// ——— Iron Curtain ————————————————————————————————————————————————————————

pub(super) struct IronCurtainEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
}

impl IronCurtainEffect {
    pub(super) fn new(side: u8, x: i32, y: i32) -> Self {
        Self { side, x, y }
    }

    pub(super) fn run(
        &self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        missile_spawn: &HashMap<String, bool>,
        powers: &mut Powers,
    ) {
        let tick = battle.tick_count();
        let duration = globals.strike.iron_frames;
        let mut victims = Vec::new();
        let mut cell_ids = Vec::new();
        for &(dx, dy) in &CELL_3X3 {
            let cx = self.x.saturating_add(dx);
            let cy = self.y.saturating_add(dy);
            battle.power_units_at(cx, cy, &mut cell_ids);
            for id in cell_ids.drain(..) {
                if !victims.contains(&id) {
                    victims.push(id);
                }
            }
        }
        victims.sort_unstable();
        for id in victims {
            let Some(u) = battle.units().iter().find(|u| u.id == id && u.hp > 0) else {
                continue;
            };
            // Only origin-cell units (not footprint bleed) for mobile; buildings OK.
            if u.kind != KIND_BASE {
                let on = CELL_3X3.iter().any(|&(dx, dy)| {
                    u.x == self.x.saturating_add(dx) && u.y == self.y.saturating_add(dy)
                });
                if !on {
                    continue;
                }
            }
            let type_id = meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .unwrap_or("");
            if missile_spawn
                .get(&type_id.to_ascii_lowercase())
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            let organic = battle.power_organic(id)
                || rules
                    .get(type_id)
                    .is_some_and(|t| t.kind == KIND_INFANTRY)
                || rules
                    .get(type_id)
                    .and_then(|t| rules.abilities(t.index))
                    .is_some_and(|a| a.organic);
            if organic {
                let _ = battle.power_destroy(id, 0);
            } else {
                powers.set_shield(id, duration, tick, ShieldKind::IronCurtain);
                // Arm sim invuln so ordinary projectiles / power_damage skip this unit.
                let until = tick.saturating_add(duration);
                let _ = battle.power_arm_invulnerable(id, until);
            }
        }
    }
}

// ——— Force Shield ————————————————————————————————————————————————————————

pub(super) struct ForceShieldEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
}

impl ForceShieldEffect {
    pub(super) fn new(side: u8, x: i32, y: i32) -> Self {
        Self { side, x, y }
    }

    pub(super) fn run(
        &self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) {
        let _ = (rules, meta);
        let tick = battle.tick_count();
        let duration = globals.strike.force_frames;
        let radius = globals.strike.force_radius;
        // Sentinel: origin (0,0) — baseline Launch skips when rx|ry|z == 0.
        if radius <= 0 || (self.x == 0 && self.y == 0) {
            return;
        }
        // Blackout hits the firing house's power grid (not player-only).
        powers.queue_blackout(self.side, globals.strike.force_blackout);
        // Euclidean cell distance (no float): compare dx²+dy² against r².
        // Baseline uses leptons × tile; flat-map cell Euclidean matches the radius knob.
        let r2 = radius.saturating_mul(radius);

        // Snapshot ids first — clear_charge / shield mutate through powers.
        let mut candidates = Vec::new();
        for u in battle.units() {
            if u.hp <= 0 || u.kind != KIND_BASE {
                continue;
            }
            if u.side != self.side && !battle.allied(self.side, u.side) {
                continue;
            }
            let dx = u.x - self.x;
            let dy = u.y - self.y;
            if dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) >= r2 {
                continue;
            }
            candidates.push(u.id);
        }
        let until = tick.saturating_add(duration);
        for id in candidates {
            let _ = battle.clear_charge(id);
            powers.set_shield(id, duration, tick, ShieldKind::ForceShield);
            let _ = battle.power_arm_invulnerable(id, until);
        }
    }
}

// ——— Genetic Mutator ————————————————————————————————————————————————————

pub(super) struct GeneticEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
}

impl GeneticEffect {
    pub(super) fn new(side: u8, x: i32, y: i32) -> Self {
        Self { side, x, y }
    }

    pub(super) fn run(
        &self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) {
        let g = &globals.strike;
        // Mutant type is bound via `set_mutation_animation` (AnimToInfantry); the
        // delayed job drains once through abilities — never spawn immediately here.
        let _ = (meta, next_id, g.mutate_infantry.as_str());
        if g.mutate_explosion {
            let verses = rules
                .warhead(&g.mutate_explosion_warhead)
                .map(|wh| wh.verses.clone())
                .unwrap_or_default();
            let mut ring = Vec::new();
            battle.power_units_ring(self.x, self.y, 1, &mut ring);
            let victims: Vec<u32> = ring
                .iter()
                .copied()
                .filter(|&id| powers.allows_damage(battle, id))
                .filter(|&id| {
                    battle
                        .units()
                        .iter()
                        .any(|u| u.id == id && u.hp > 0 && u.kind == KIND_INFANTRY)
                })
                .collect();
            for id in victims {
                let before = battle
                    .units()
                    .iter()
                    .find(|u| u.id == id)
                    .map(|u| u.hp)
                    .unwrap_or(0);
                let dealt = battle.power_damage_versed(
                    id,
                    MUTATE_EXPLOSION_DAMAGE,
                    0,
                    self.side,
                    &verses,
                );
                if dealt > 0 && before > 0 {
                    let dead = battle
                        .units()
                        .iter()
                        .find(|u| u.id == id)
                        .is_some_and(|u| u.hp <= 0);
                    if dead {
                        // Queue delayed birth only (baseline InfantryMutationSystem).
                        let _ = battle.power_mutate_death(id, true, 0, false);
                    }
                }
            }
            return;
        }
        // Non-explosion: ReceiveDamage IgnoreDefenses with full Strength on infantry,
        // then queue AnimToInfantry birth (no immediate twin spawn).
        let mut cell_ids = Vec::new();
        for &(dx, dy) in &CELL_3X3 {
            let cx = self.x.saturating_add(dx);
            let cy = self.y.saturating_add(dy);
            battle.power_units_at(cx, cy, &mut cell_ids);
            let ids: Vec<u32> = cell_ids.drain(..).collect();
            for id in ids {
                if !powers.allows_damage(battle, id) {
                    continue;
                }
                let Some(u) = battle.units().iter().find(|u| u.id == id && u.hp > 0) else {
                    continue;
                };
                if u.kind != KIND_INFANTRY || u.x != cx || u.y != cy {
                    continue;
                }
                let hp = u.hp;
                let _ = battle.power_damage(id, hp, 0, self.side, true);
                let dead = battle
                    .units()
                    .iter()
                    .find(|u| u.id == id)
                    .is_some_and(|u| u.hp <= 0);
                if dead {
                    let _ = battle.power_mutate_death(id, true, 0, false);
                }
            }
        }
    }
}

// ——— Psychic Dominator ——————————————————————————————————————————————————

enum DomState {
    Rising,
    Struck,
    Ending,
    Fading,
}

pub(super) struct PsychicDominatorEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    state: DomState,
    age: u32,
    strike_age: u32,
    /// Field ambient captured on first tick (presentation base; not written back).
    light_base: Option<i32>,
    /// Ticks since launch used for the ambient ramp.
    light_age: u32,
    /// Current stepped ambient (milliscale).
    light_ambient: i32,
    /// Ambient at fade start; `None` until Ending → Fading.
    fade_from: Option<i32>,
    /// Elapsed Fading ticks after each advance (0 until the first Fading tick).
    fade_age: u32,
}

impl PsychicDominatorEffect {
    pub(super) fn new(side: u8, x: i32, y: i32) -> Self {
        Self {
            side,
            x,
            y,
            state: DomState::Rising,
            age: 0,
            strike_age: 0,
            light_base: None,
            light_age: 0,
            light_ambient: 1000,
            fade_from: None,
            fade_age: 0,
        }
    }

    /// Live sky ambient and whether tint has returned to the base profile.
    pub(super) fn sky_light(&self) -> (i32, bool) {
        (
            self.light_ambient,
            matches!(self.state, DomState::Fading),
        )
    }

    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) -> bool {
        let g = &globals.strike;
        let interval = g.dominator_interval.max(1);
        let step = g.ambient_step_1000;
        let profile = g.dominator_ambient_1000;
        if self.light_base.is_none() {
            let base = battle.field_lighting().ambient;
            self.light_base = Some(base);
            self.light_ambient = base;
        }
        let base = self.light_base.unwrap_or(1000);

        match self.state {
            DomState::Rising => {
                self.age = self.age.saturating_add(1);
                self.light_age = self.light_age.saturating_add(1);
                self.light_ambient =
                    super::super::environment::advance_ambient(base, profile, self.light_age, interval, step);
                let fire_at = g
                    .dominator_rise_ticks
                    .saturating_mul(g.dominator_fire_pct)
                    / 100;
                if self.age >= fire_at.max(1) {
                    self.strike(battle, rules, meta, globals, powers);
                    self.state = DomState::Struck;
                    self.strike_age = 0;
                }
            }
            DomState::Struck => {
                self.strike_age = self.strike_age.saturating_add(1);
                self.light_age = self.light_age.saturating_add(1);
                self.light_ambient =
                    super::super::environment::advance_ambient(base, profile, self.light_age, interval, step);
                if self.strike_age + 10 >= g.dominator_second_ticks {
                    self.state = DomState::Ending;
                }
            }
            DomState::Ending => {
                self.strike_age = self.strike_age.saturating_add(1);
                self.light_age = self.light_age.saturating_add(1);
                self.light_ambient =
                    super::super::environment::advance_ambient(base, profile, self.light_age, interval, step);
                if self.strike_age + 1 >= g.dominator_second_ticks {
                    self.state = DomState::Fading;
                    self.fade_from = Some(self.light_ambient);
                    self.fade_age = 0;
                }
            }
            DomState::Fading => {
                // Match rising: age ticks first, then step. Using age-0 before the
                // increment left a redundant hold frame at the fade peak.
                let from = self.fade_from.unwrap_or(self.light_ambient);
                self.fade_age = self.fade_age.saturating_add(1);
                self.light_age = self.light_age.saturating_add(1);
                self.light_ambient = super::super::environment::advance_ambient(
                    from, base, self.fade_age, interval, step,
                );
                if self.light_ambient == base {
                    powers.set_dominator_busy(false);
                    return true;
                }
            }
        }
        false
    }

    fn strike(
        &self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) {
        let g = &globals.strike;
        // Baseline PsychicDominatorEffect.strike:
        // - Splash warhead house = active Lightning Storm owner only.
        // - No storm → firer_id 0 + firer_side 0 (source-free; not "player 0 unit").
        // - Permanent capture always uses dominator `self.side` (never storm seat).
        let firer_side = powers.storm_owner().unwrap_or(0);
        let verses = rules
            .warhead(&g.dominator_warhead)
            .map(|wh| wh.verses.clone())
            .unwrap_or_default();
        let mut ring = Vec::new();
        battle.power_units_ring(self.x, self.y, 1, &mut ring);
        for &id in &ring {
            if !powers.allows_damage(battle, id) {
                continue;
            }
            // firer_id 0: seat-only attribution (storm or source-free). One settle.
            let _ = battle.power_damage_versed(
                id,
                g.dominator_damage.max(0),
                0,
                firer_side,
                &verses,
            );
        }

        let band = g.dominator_range.clamp(0, 10) as usize;
        let count = CAPTURE_BAND_COUNTS[band];
        let mut captured = Vec::new();
        let mut cell_ids = Vec::new();
        for i in 0..count {
            let (dx, dy) = NATIVE_SPREAD[i];
            let cx = self.x.saturating_add(dx);
            let cy = self.y.saturating_add(dy);
            battle.power_units_at(cx, cy, &mut cell_ids);
            let ids: Vec<u32> = cell_ids.drain(..).collect();
            for id in ids {
                let Some(u) = battle.units().iter().find(|u| u.id == id && u.hp > 0) else {
                    continue;
                };
                if u.kind == KIND_BASE || u.x != cx || u.y != cy {
                    continue;
                }
                if !powers.allows_damage(battle, id) {
                    continue;
                }
                let type_id = meta
                    .get(&id)
                    .and_then(|m| m.type_id.as_deref())
                    .unwrap_or("");
                let Some(techno) = rules.get(type_id) else {
                    continue;
                };
                let ab = rules.abilities(techno.index);
                if ab.is_some_and(|a| a.immune || a.balloon_hover) {
                    continue;
                }
                if techno.special.immune {
                    continue;
                }
                if techno.mobility == MOBILITY_FLY {
                    continue;
                }
                // Permanent takeover: dominator owner seat, not storm splash seat.
                if battle.power_capture(id, self.side) {
                    captured.push(id);
                }
            }
        }
        for id in captured {
            let _ = battle.power_set_hunt(id, true);
        }
    }
}

// ——— Psychic Reveal —————————————————————————————————————————————————————

pub(super) struct PsychicRevealEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
}

impl PsychicRevealEffect {
    pub(super) fn new(side: u8, x: i32, y: i32) -> Self {
        Self { side, x, y }
    }

    pub(super) fn run(&self, globals: &PowerGlobals, powers: &mut Powers) {
        let radius = globals.strike.psychic_reveal_radius;
        powers.push_reveal(self.x, self.y, radius);
        let _ = self.side;
    }
}

// ——— Spy Plane ——————————————————————————————————————————————————————————

enum SpyState {
    Spawning,
    EnRoute,
    Passing,
}

pub(super) struct SpyPlaneEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    state: SpyState,
    plane: Option<u32>,
    next_cam: u32,
    to_x: i32,
    to_y: i32,
}

impl SpyPlaneEffect {
    pub(super) fn new(side: u8, x: i32, y: i32) -> Self {
        Self {
            side,
            x,
            y,
            state: SpyState::Spawning,
            plane: None,
            next_cam: 0,
            to_x: x,
            to_y: y,
        }
    }

    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) -> bool {
        let tick = battle.tick_count();
        match self.state {
            SpyState::Spawning => {
                if !self.spawn(battle, rules, meta, next_id, globals, powers) {
                    return true;
                }
                self.state = SpyState::EnRoute;
                return false;
            }
            SpyState::EnRoute | SpyState::Passing => {}
        }
        let Some(plane) = self.plane else {
            return true;
        };
        let alive = battle.units().iter().any(|u| u.id == plane && u.hp > 0);
        if !alive {
            meta.remove(&plane);
            return true;
        }
        let Some(u) = battle.units().iter().find(|u| u.id == plane) else {
            return true;
        };
        let (px, py) = (u.x, u.y);
        // Finished path: near exit or no move progress.
        let at_exit = (px - self.to_x).abs().max((py - self.to_y).abs()) <= 1;
        if at_exit && matches!(self.state, SpyState::Passing) {
            let _ = battle.power_destroy(plane, 0);
            meta.remove(&plane);
            self.plane = None;
            return true;
        }
        if tick < self.next_cam {
            return false;
        }
        let cam_range = globals.strike.camera_range;
        let approaching = matches!(self.state, SpyState::EnRoute);
        let dist = (px - self.x).abs().max((py - self.y).abs());
        if dist <= cam_range {
            // Camera damage/radius: use weapon damage as reveal radius when present.
            let radius = rules
                .get(SPY_PLANE_TYPE)
                .and_then(|t| t.primary.as_ref())
                .map(|w| w.damage.max(1))
                .unwrap_or(cam_range);
            powers.push_reveal(px, py, radius);
        }
        if approaching && dist <= SPY_APPROACH_GATE {
            self.state = SpyState::Passing;
        }
        self.next_cam = tick.saturating_add(if approaching { 4 } else { 3 });
        false
    }

    fn spawn(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        globals: &PowerGlobals,
        powers: &mut Powers,
    ) -> bool {
        let Some(techno) = rules.get(SPY_PLANE_TYPE) else {
            return false;
        };
        if techno.mobility != MOBILITY_FLY {
            return false;
        }
        let occupied = battle.units().len().saturating_add(battle.carried_count());
        if occupied >= MAX_UNITS {
            return false;
        }
        // Approach: three deterministic map-edge seeds (baseline SpyPlane).
        let pick = powers.next_rand(2);
        let (ax, ay) = match pick {
            0 => (0, 0),
            1 => (self.x.max(0) / 2, 0),
            _ => (0, self.y.max(0) / 2),
        };
        let overshoot = (globals.strike.camera_range * 2).max(8);
        let mut dx = self.x - ax;
        let mut dy = self.y - ay;
        if dx == 0 && dy == 0 {
            dx = 1;
        }
        let len = (dx.abs().max(dy.abs())).max(1);
        let ex = ax + dx * (len + overshoot) / len;
        let ey = ay + dy * (len + overshoot) / len;
        self.to_x = ex;
        self.to_y = ey;

        // First in-bounds cell along approach→exit (hard-bounds entry).
        let from = first_in_bounds_on_line(battle, ax, ay, ex, ey)
            .unwrap_or((self.x.saturating_sub(1).max(0), self.y));

        // Advance next_id above field max.
        let mut max_id = 0u32;
        for u in battle.units() {
            max_id = max_id.max(u.id);
        }
        if *next_id <= max_id {
            *next_id = max_id.saturating_add(1);
        }
        if !advance_next_id(battle, meta, next_id) {
            return false;
        }
        let id = *next_id;
        let hp = techno.strength.max(1);
        let unit = Unit {
            id,
            side: self.side,
            x: from.0,
            y: from.1,
            hp,
            kind: techno.kind.min(2),
        };
        if !battle.reinforce_as(unit, MOBILITY_FLY) {
            return false;
        }
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(techno.id.clone()),
                max_hp: Some(hp),
                sight: Some(techno.sight),
            },
        );
        let _ = configure_techno(battle, id, techno);
        battle.move_to(&[id], self.to_x, self.to_y);
        *next_id = next_id.saturating_add(1);
        self.plane = Some(id);
        true
    }
}

/// Walk a coarse line from `(x0,y0)` toward `(x1,y1)` and return the first in-bounds cell.
fn first_in_bounds_on_line(
    battle: &Battle,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
) -> Option<(i32, i32)> {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let x = x0 + (x1 - x0) * i / steps;
        let y = y0 + (y1 - y0) * i / steps;
        if battle.power_in_bounds(x, y) {
            return Some((x, y));
        }
    }
    None
}

#[cfg(test)]
mod sky_tests {
    use super::*;
    use super::super::powers::{PowerGlobals, Powers};
    use rera21_sim::battle::LightingState;
    use std::collections::BTreeMap;

    fn empty_battle() -> Battle {
        let blocked = vec![false; 16];
        let mut b = Battle::new(4, 4, vec![], blocked);
        b.field_set_lighting(LightingState {
            ambient: 1000,
            red: 1000,
            green: 1000,
            blue: 1000,
        });
        b
    }

    fn globals(interval: u32, step: i32, ambient: i32) -> PowerGlobals {
        let mut g = PowerGlobals::default();
        g.strike.dominator_interval = interval;
        g.strike.ambient_step_1000 = step;
        g.strike.dominator_ambient_1000 = ambient;
        g.strike.dominator_rise_ticks = 5;
        g.strike.dominator_fire_pct = 100;
        g.strike.dominator_second_ticks = 12;
        g.strike.apply_defaults();
        g.strike.dominator_interval = interval;
        g.strike.ambient_step_1000 = step;
        g.strike.dominator_ambient_1000 = ambient;
        g
    }

    #[test]
    fn dominator_ambient_ramps_then_restores_without_field_write() {
        let mut battle = empty_battle();
        let before = battle.field_lighting();
        let rules = Rules::new(&BTreeMap::new());
        let meta = HashMap::new();
        let mut powers = Powers::default();
        let g = globals(1, 200, 1500);
        let mut fx = PsychicDominatorEffect::new(0, 1, 1);
        // Rise to fire (5 ticks at 100%).
        for _ in 0..5 {
            assert!(!fx.tick(&mut battle, &rules, &meta, &g, &mut powers));
        }
        let (amb, fading) = fx.sky_light();
        assert!(!fading);
        assert!(amb > 1000 && amb <= 1500, "ambient steps toward profile, got {amb}");
        assert_eq!(battle.field_lighting(), before, "must not mutate field lighting");
        // Drive through Struck/Ending into Fading and back to base.
        let mut guard = 0;
        while guard < 200 {
            guard += 1;
            if fx.tick(&mut battle, &rules, &meta, &g, &mut powers) {
                break;
            }
        }
        assert!(guard < 200, "fade must complete by ambient restore");
        assert_eq!(fx.sky_light().0, 1000);
        assert_eq!(battle.field_lighting(), before);
    }

    /// Drive until Fading, return peak ambient captured at the transition.
    fn enter_fading(
        fx: &mut PsychicDominatorEffect,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        g: &PowerGlobals,
        powers: &mut Powers,
    ) -> i32 {
        let mut guard = 0;
        while guard < 200 {
            guard += 1;
            assert!(!fx.tick(battle, rules, meta, g, powers));
            if matches!(fx.state, DomState::Fading) {
                return fx.fade_from.unwrap_or(fx.light_ambient);
            }
        }
        panic!("never reached fading");
    }

    #[test]
    fn dominator_fade_steps_on_elapsed_ticks_for_intervals() {
        let rules = Rules::new(&BTreeMap::new());
        let meta = HashMap::new();
        // Real elapsed Fading ticks must match advance_ambient(from, base, age, interval, step).
        for interval in [1u32, 3, 9] {
            let mut battle = empty_battle();
            let mut powers = Powers::default();
            let g = globals(interval, 200, 1500);
            let mut fx = PsychicDominatorEffect::new(0, 1, 1);
            let from = enter_fading(&mut fx, &mut battle, &rules, &meta, &g, &mut powers);
            assert!(from > 1000, "interval {interval}: expected raised ambient, got {from}");
            assert_eq!(fx.fade_age, 0, "transition tick holds age 0 before first fade advance");
            assert_eq!(fx.sky_light().0, from);

            let mut elapsed = 0u32;
            let mut first_step_at = None;
            let mut done_at = None;
            for _ in 0..500 {
                let finished = fx.tick(&mut battle, &rules, &meta, &g, &mut powers);
                elapsed += 1;
                let expected = (from - 200 * (elapsed / interval) as i32).max(1000);
                assert_eq!(
                    fx.sky_light().0, expected,
                    "interval {interval}: after {elapsed} fade ticks"
                );
                if first_step_at.is_none() && fx.sky_light().0 != from {
                    first_step_at = Some(elapsed);
                }
                if finished {
                    done_at = Some(elapsed);
                    break;
                }
            }
            assert_eq!(
                first_step_at,
                Some(interval),
                "interval {interval}: first ambient change must land on the interval boundary, not a prior zero-hold"
            );
            let done = done_at.expect("fade must finish");
            assert_eq!(fx.sky_light().0, 1000);
            // Reach distance needs ceil(|from-base|/step) steps × interval elapsed ticks.
            let steps = ((from - 1000) as u32 + 199) / 200;
            assert_eq!(done, steps.saturating_mul(interval).max(1));
        }
    }
}
