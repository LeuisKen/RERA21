//! Drifting smoke. The emitter runs on the scenario frame grid and its
//! particles continue moving after the source has stopped producing smoke.
use super::{Battle, KIND_BASE, KIND_TANK};
use crate::time::scenario::ScenarioRng;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Fixed-point scale for rates and velocities.
pub const ONE: i64 = 1_000_000;

#[derive(Debug, Clone, Copy)]
pub struct SmokeProfile {
    pub lifetime: u32,
    pub interval: u32,
    pub radius: u16,
    pub slowdown: i64,
    pub cutoff: i64,
    pub fade: i64,
    pub max_ec: u16,
    pub translucency: u8,
    pub velocity: i64,
    pub deceleration: i64,
    pub wind: [i32; 2],
    pub start: u16,
    pub end: u16,
    pub advance: u16,
    pub delete_at_end: bool,
}

#[derive(Debug)]
pub struct Puff {
    pub offset: [i32; 3],
    pub frame: u16,
    pub translucency: u8,
    remaining: u32,
    velocity: i64,
    drift: [i32; 2],
    serial: u32,
}

impl Puff {
    fn spawn(
        rng: &mut ScenarioRng,
        serial: u32,
        origin: [i32; 3],
        profile: &SmokeProfile,
        timer: i64,
    ) -> Self {
        let radius = i32::from(profile.radius) + 1;
        let mut offset = origin;
        for coord in &mut offset[..2] {
            *coord = coord.saturating_add((rng.next_u32() as i32) % radius);
        }
        offset[2] = offset[2].saturating_add(10);
        let delta = i64::from((rng.next_u32() as i32) % 2);
        let extra = (rng.next_u32() as i32).unsigned_abs() % u32::from(profile.max_ec.max(1));
        let slowdown = (timer - i64::from(profile.interval) * ONE).saturating_mul(35) / 100;
        Self {
            offset,
            frame: profile.start,
            translucency: if timer > profile.fade {
                profile.translucency.saturating_add(25).min(100)
            } else {
                profile.translucency
            },
            remaining: u32::from(profile.max_ec) + extra,
            drift: [0; 2],
            serial,
            velocity: (profile.velocity + delta * ONE - slowdown).max(2 * ONE),
        }
    }

    fn update(&mut self, frame: u32, rng: &mut ScenarioRng, p: &SmokeProfile) -> bool {
        if !frame.is_multiple_of(2) && rng.next_u32() & 3 == 0 {
            let axis = (rng.next_u32() & 1) as usize;
            let adjustment = (rng.next_u32() as i32).unsigned_abs() % 3;
            self.drift[axis] = (self.drift[axis] + adjustment as i32 - 1).clamp(-5, 5);
        }
        let phase = self
            .serial
            .wrapping_add(u32::from(p.max_ec))
            .wrapping_sub(self.remaining) as i32;
        let stride = i32::from(p.advance) + (self.serial & 1) as i32;
        if self.frame < p.end && phase.checked_rem(stride) == Some(0) {
            self.frame += 1;
            if self.frame == p.end && p.delete_at_end {
                return false;
            }
        }
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining == 0 {
            return false;
        }
        if self.velocity > 3 * ONE {
            self.velocity = self.velocity.saturating_sub(p.deceleration);
        }
        for axis in 0..2 {
            self.offset[axis] = self.offset[axis]
                .saturating_add(p.wind[axis])
                .saturating_add(self.drift[axis]);
        }
        self.offset[2] = self.offset[2].saturating_add((self.velocity / ONE) as i32);
        true
    }
}

#[derive(Debug)]
pub struct SmokeEmitter {
    origin: [i32; 3],
    timer: i64,
    remaining: u32,
    puffs: Vec<Puff>,
}

impl SmokeEmitter {
    pub fn new(origin: [i32; 3], p: &SmokeProfile) -> Self {
        Self {
            origin,
            timer: i64::from(p.interval) * ONE,
            remaining: p.lifetime,
            puffs: Vec::new(),
        }
    }
    pub fn particles(&self) -> &[Puff] {
        &self.puffs
    }

    /// Stop at the actual outlet, not the footprint anchor or a drifting puff.
    /// Mobile and free-standing emitters already use absolute coordinates.
    pub fn stop_in_cell(&mut self, anchor: (i32, i32), cell: (i32, i32)) -> bool {
        let [ox, oy, _] = self.origin;
        if self.remaining == 0
            || anchor.0 + ox.saturating_add(128).div_euclid(256) != cell.0
            || anchor.1 + oy.saturating_add(128).div_euclid(256) != cell.1
        {
            return false;
        }
        self.remaining = 0;
        true
    }
    /// Called once per simulation frame, after object missions, before
    /// house decisions. A birth does not visit its own motion until next frame.
    pub fn step(&mut self, b: &mut Battle, p: &SmokeProfile, serial: &mut u32) -> bool {
        let frame = b.tick_count().saturating_sub(1);
        self.advance(frame, &mut b.scenario_rng, p, serial)
    }

    fn advance(
        &mut self,
        frame: u32,
        rng: &mut ScenarioRng,
        p: &SmokeProfile,
        serial: &mut u32,
    ) -> bool {
        self.puffs.retain_mut(|puff| puff.update(frame, rng, p));
        if self.remaining > 0 {
            let interval = (self.timer / ONE).max(1) as u32;
            if frame.is_multiple_of(interval) {
                let id = *serial;
                *serial = serial.wrapping_add(1);
                self.puffs
                    .push(Puff::spawn(rng, id, self.origin, p, self.timer));
            }
            self.timer = self.timer.saturating_add(p.slowdown);
            self.remaining -= 1;
            if self.timer > p.cutoff {
                self.remaining = 0;
            }
        }
        self.remaining != 0 || !self.puffs.is_empty()
    }
}

/// Shared by types using the same particle system.
pub struct DamageSource {
    pub image: Box<str>,
    pub damaging: bool,
    pub profile: SmokeProfile,
}

pub struct DamageVent {
    pub offset: [i32; 3],
    pub sources: Vec<Arc<DamageSource>>,
    /// Damage transitions, in thousandths of maximum health.
    pub yellow: u16,
    pub red: u16,
}

pub struct DamageSample<'a> {
    pub owner: u32,
    pub image: &'a str,
    pub damaging: bool,
    pub position: [i32; 3],
    pub frame: u16,
    pub translucency: u8,
}

struct Outlet {
    slot: u64,
    attachment: Option<(u32, u16)>,
    source: Arc<DamageSource>,
    emitter: SmokeEmitter,
}

#[derive(Default)]
pub(super) struct DamageSmoke {
    // Includes empty entries for types such as sparks. A particle system
    // index always addresses the complete list, never just its smoke subset.
    scenario: Vec<Option<Arc<DamageSource>>>,
    vents: BTreeMap<u16, DamageVent>,
    active: Vec<Outlet>,
    attached: BTreeSet<u32>,
    serial: u32,
}

/// Sparse subset of animation slots, kept in creation order. Both vectors
/// can grow during projectile resolution, so keep indices across visits.
#[derive(Default)]
pub(super) struct SmokePass {
    read: usize,
    write: usize,
}

impl SmokePass {
    pub(super) fn owns(&self, smoke: &DamageSmoke, slot: u64) -> bool {
        smoke.active.get(self.read).is_some_and(|o| o.slot == slot)
    }

    pub(super) fn visit(&mut self, battle: &mut Battle, held: bool) -> bool {
        let done = !held && battle.visit_damage_smoke(self.read);
        if !done {
            if self.read != self.write {
                battle.damage_smoke.active.swap(self.read, self.write);
            }
            self.write += 1;
        }
        self.read += 1;
        done
    }

    pub(super) fn finish(self, smoke: &mut DamageSmoke) {
        debug_assert_eq!(self.read, smoke.active.len());
        smoke.active.truncate(self.write);
    }
}

impl Battle {
    pub fn bind_damage_smoke(&mut self, key: u16, vent: DamageVent) {
        if key != 0 && !vent.sources.is_empty() {
            self.damage_smoke.vents.insert(key, vent);
        }
    }

    /// Bind map emitters once, before opening triggers can fire.
    pub fn bind_scenario_smoke(&mut self, sources: Vec<Option<Arc<DamageSource>>>) {
        self.damage_smoke.scenario = sources;
    }

    /// A stationary system shares the particle clock and random stream with
    /// mobile sources. Its lifetime does not depend on a unit or a viewport.
    pub fn start_scenario_smoke(&mut self, system: u32, x: i32, y: i32) {
        let Some(Some(source)) = self.damage_smoke.scenario.get(system as usize) else {
            return;
        };
        let Some(cell) = self.cell_index(x, y) else {
            return;
        };
        let z = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map(|tile| tile.surface_z(false, 0, 0))
            .unwrap_or_else(|| {
                i32::from(self.ground_levels.get(cell).copied().unwrap_or_default())
                    * super::LEVEL_HEIGHT as i32
            });
        let source = Arc::clone(source);
        let origin = [x * 256, y * 256, z];
        let emitter = SmokeEmitter::new(origin, &source.profile);
        let slot = self.admit_animation(u32::MAX);
        self.damage_smoke.active.push(Outlet {
            slot,
            attachment: None,
            source,
            emitter,
        });
    }

    /// End emission at the system origin. Puffs already in flight survive
    /// even if they have drifted into a different cell.
    pub fn stop_cell_smoke(&mut self, x: i32, y: i32) {
        let smoke = &mut self.damage_smoke;
        for outlet in &mut smoke.active {
            if outlet.emitter.stop_in_cell((0, 0), (x, y))
                && let Some((id, _)) = outlet.attachment
            {
                smoke.attached.remove(&id);
            }
        }
    }

    /// A hit may cross both thresholds, but each owner has one smoke slot.
    /// Spark bursts have their own independent trigger.
    pub(super) fn observe_damage_smoke(&mut self, ui: usize, before: i32, after: i32) {
        if after <= 0 || after >= before || self.damage_smoke.vents.is_empty() {
            return;
        }
        let unit = self.units[ui];
        if !unit.has_combat_position()
            || !matches!(unit.kind, KIND_TANK | KIND_BASE)
            || self.damage_smoke.attached.contains(&unit.id)
        {
            return;
        }
        let Some(kind) = self.abilities.rows.get(ui).map(|r| r.type_key) else {
            return;
        };
        let Some(vent) = self.damage_smoke.vents.get(&kind) else {
            return;
        };
        let max = i64::from(self.unit_max_hp(ui));
        let before = i64::from(before) * 1000;
        let after = i64::from(after) * 1000;
        let crosses = |level: u16| {
            let limit = i64::from(level) * max;
            before > limit && after <= limit
        };
        // A vehicle hit ending exactly at the yellow threshold does not
        // start smoke. Keep the building and red thresholds unchanged.
        let crosses_yellow = if unit.kind == KIND_TANK {
            let limit = i64::from(vent.yellow) * max;
            before >= limit && after < limit
        } else {
            crosses(vent.yellow)
        };
        if !(crosses_yellow || crosses(vent.red)) || self.is_submerged(unit.id) {
            return;
        }
        let index = self.scenario_rng.range(0..=(vent.sources.len() - 1) as u32);
        let source = Arc::clone(&vent.sources[index as usize]);
        let emitter = SmokeEmitter::new(self.smoke_origin(ui, vent.offset), &source.profile);
        let slot = self.admit_animation(u32::MAX);
        self.damage_smoke.attached.insert(unit.id);
        self.damage_smoke.active.push(Outlet {
            slot,
            attachment: Some((unit.id, kind)),
            source,
            emitter,
        });
    }

    fn smoke_origin(&self, ui: usize, offset: [i32; 3]) -> [i32; 3] {
        let (mut pos, _) = self.surface_position_at(ui);
        pos[2] = pos[2].saturating_add_unsigned(self.agents[ui].motion.air_height);
        core::array::from_fn(|i| pos[i].saturating_add(offset[i]))
    }

    /// An emitter occupies a real visit slot. A preceding object's removal
    /// can postpone the visit, including drift, lifetime and emission.
    fn visit_damage_smoke(&mut self, index: usize) -> bool {
        let frame = self.tick_count().saturating_sub(1);
        let outlet = &self.damage_smoke.active[index];
        let was_emitting = outlet.emitter.remaining != 0;
        if was_emitting && let Some((id, kind)) = outlet.attachment {
            let vent = &self.damage_smoke.vents[&kind];
            let owner = self.index_of(id).filter(|&ui| {
                let unit = self.units[ui];
                unit.has_combat_position()
                    && matches!(unit.kind, KIND_TANK | KIND_BASE)
                    && i64::from(unit.hp) * 1000
                        <= i64::from(vent.yellow) * i64::from(self.unit_max_hp(ui))
                    && self
                        .abilities
                        .rows
                        .get(ui)
                        .is_some_and(|r| r.type_key == kind)
                    && !self.is_submerged(unit.id)
            });
            if let Some(ui) = owner {
                let origin = self.smoke_origin(ui, vent.offset);
                self.damage_smoke.active[index].emitter.origin = origin;
            } else {
                self.damage_smoke.active[index].emitter.remaining = 0;
            }
        }
        let smoke = &mut self.damage_smoke;
        let outlet = &mut smoke.active[index];
        let alive = outlet.emitter.advance(
            frame,
            &mut self.scenario_rng,
            &outlet.source.profile,
            &mut smoke.serial,
        );
        // Release the owner when emission stops. Older puffs may still drift
        // after a new hit starts another emitter for the same owner.
        if was_emitting
            && outlet.emitter.remaining == 0
            && let Some((id, _)) = outlet.attachment
        {
            smoke.attached.remove(&id);
        }
        !alive
    }

    pub fn damage_smoke(&self) -> impl Iterator<Item = DamageSample<'_>> {
        self.damage_smoke.active.iter().flat_map(|o| {
            o.emitter.particles().iter().map(move |p| DamageSample {
                owner: o.attachment.map_or(0, |(id, _)| id),
                image: &o.source.image,
                damaging: o.source.damaging,
                position: p.offset,
                frame: p.frame,
                translucency: p.translucency,
            })
        })
    }
}

#[cfg(test)]
mod tests;
