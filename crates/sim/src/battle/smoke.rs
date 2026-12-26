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
        if frame % 2 != 0 && rng.next_u32() & 3 == 0 {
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
    owner: u32,
    kind: u16,
    source: Arc<DamageSource>,
    emitter: SmokeEmitter,
}

#[derive(Default)]
pub(super) struct DamageSmoke {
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

    /// A hit may cross both thresholds, but each owner has one smoke slot.
    /// Spark bursts have their own independent trigger.
    pub(super) fn observe_damage_smoke(&mut self, ui: usize, before: i32, after: i32) {
        if after <= 0 || after >= before || self.damage_smoke.vents.is_empty() {
            return;
        }
        let unit = self.units[ui];
        if !matches!(unit.kind, KIND_TANK | KIND_BASE)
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
        let crosses = |level: u16| {
            let limit = i64::from(level) * max;
            i64::from(before) * 1000 > limit && i64::from(after) * 1000 <= limit
        };
        if !(crosses(vent.yellow) || crosses(vent.red)) || self.is_submerged(unit.id) {
            return;
        }
        let index = self.scenario_rng.range(0..=(vent.sources.len() - 1) as u32);
        let source = Arc::clone(&vent.sources[index as usize]);
        let emitter = SmokeEmitter::new(self.smoke_origin(ui, vent.offset), &source.profile);
        let slot = self.admit_animation(u32::MAX);
        self.damage_smoke.attached.insert(unit.id);
        self.damage_smoke.active.push(Outlet {
            slot,
            owner: unit.id,
            kind,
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
        if was_emitting {
            let vent = &self.damage_smoke.vents[&outlet.kind];
            let owner = self.index_of(outlet.owner).filter(|&ui| {
                let unit = self.units[ui];
                unit.hp > 0
                    && matches!(unit.kind, KIND_TANK | KIND_BASE)
                    && i64::from(unit.hp) * 1000
                        <= i64::from(vent.yellow) * i64::from(self.unit_max_hp(ui))
                    && self
                        .abilities
                        .rows
                        .get(ui)
                        .is_some_and(|r| r.type_key == outlet.kind)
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
        if was_emitting && outlet.emitter.remaining == 0 {
            smoke.attached.remove(&outlet.owner);
        }
        !alive
    }

    pub fn damage_smoke(&self) -> impl Iterator<Item = DamageSample<'_>> {
        self.damage_smoke.active.iter().flat_map(|o| {
            o.emitter.particles().iter().map(move |p| DamageSample {
                owner: o.owner,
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
mod tests {
    use super::*;
    use crate::battle::{SIDE_ENEMY, SIDE_PLAYER, Unit, UnitAbilityBind, default_hp};
    use alloc::vec;

    fn profile(lifetime: u32) -> SmokeProfile {
        SmokeProfile {
            lifetime,
            interval: 10,
            radius: 5,
            slowdown: 2500,
            cutoff: 13 * ONE,
            fade: 12 * ONE + ONE / 2,
            max_ec: 80,
            translucency: 50,
            velocity: 9 * ONE,
            deceleration: ONE / 20,
            wind: [0; 2],
            start: 0,
            end: 20,
            advance: 4,
            delete_at_end: true,
        }
    }

    fn vehicle() -> Battle {
        let unit = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
            x: 1,
            y: 2,
            hp: default_hp(KIND_TANK),
        };
        let opponent = Unit {
            id: 2,
            side: SIDE_ENEMY,
            x: 3,
            ..unit
        };
        let mut battle = Battle::new(4, 4, vec![unit, opponent], vec![false; 16]);
        assert!(battle.winner.is_none());
        battle.seed_scenario(3);
        assert!(battle.configure_abilities(
            1,
            UnitAbilityBind {
                type_key: 1,
                ..Default::default()
            }
        ));
        battle.bind_damage_smoke(
            1,
            DamageVent {
                offset: [0, 0, 20],
                sources: vec![Arc::new(DamageSource {
                    image: "Cloud".into(),
                    damaging: false,
                    profile: profile(u32::MAX),
                })],
                yellow: 500,
                red: 250,
            },
        );
        battle
    }

    #[test]
    fn initial_health_does_not_emit_until_a_hit_crosses_a_band() {
        for kind in [KIND_BASE, KIND_TANK] {
            let mut b = vehicle();
            b.units[0].kind = kind;
            let max = b.unit_max_hp(0);
            b.units[0].hp = max / 2;
            let rng = b.scenario_rng.clone();
            b.tick = 1;
            b.visit_projectiles(0);
            assert_eq!(b.scenario_rng, rng);
            assert!(b.damage_smoke.active.is_empty());
            assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
            assert!(b.damage_smoke.active.is_empty());
            let hit = b.units[0].hp - max / 4;
            assert_eq!(b.power_damage(1, hit, 0, SIDE_ENEMY, true), hit);
            assert_eq!(b.damage_smoke.active.len(), 1);
            b.tick = 11;
            b.visit_projectiles(0);
            assert_eq!(b.damage_smoke().next().unwrap().owner, 1);
        }
    }

    #[test]
    fn repair_then_another_hit_restarts_smoke_while_previous_puffs_drift() {
        let mut b = vehicle();
        let half = b.unit_max_hp(0) / 2;
        assert_eq!(b.power_damage(1, half, 0, SIDE_ENEMY, true), half);
        b.tick = 1;
        b.visit_projectiles(0);
        assert_eq!(b.damage_smoke().count(), 1);
        assert!(b.heal_mobile(1, 1));
        b.tick = 2;
        b.visit_projectiles(0);
        assert!(b.damage_smoke.attached.is_empty());
        assert_eq!(b.damage_smoke().count(), 1);
        b.tick = 3;
        assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
        assert_eq!(b.damage_smoke.active.len(), 2);
        for tick in 3..=11 {
            b.tick = tick;
            b.visit_projectiles(0);
        }
        assert_eq!(b.damage_smoke().count(), 2);
        for tick in 12..=220 {
            b.tick = tick;
            b.visit_projectiles(0);
        }
        assert_eq!(b.damage_smoke.active.len(), 1);
        assert!(b.damage_smoke.attached.contains(&1));
        assert!(b.damage_smoke().next().is_some());
        b.power_damage(1, half / 2, 0, SIDE_ENEMY, true);
        assert_eq!(b.damage_smoke.active.len(), 1);
    }

    #[test]
    fn power_hit_starts_one_system_on_the_scenario_grid_and_smoke_outlives_owner() {
        let mut b = vehicle();
        let mut rng = b.scenario_rng.clone();
        b.tick = 359;
        let max = default_hp(KIND_TANK);
        assert_eq!(
            b.power_damage(1, max / 2 - 1, 0, SIDE_ENEMY, true),
            max / 2 - 1
        );
        assert!(b.damage_smoke.active.is_empty());
        assert_eq!(b.power_damage(1, 1, 0, SIDE_ENEMY, true), 1);
        assert_eq!(b.damage_smoke.active.len(), 1);
        for tick in 359..=360 {
            b.tick = tick;
            b.visit_projectiles(0);
            assert!(b.damage_smoke().next().is_none());
            assert_eq!(b.scenario_rng, rng);
        }
        b.tick = 361;
        b.visit_projectiles(0);
        for _ in 0..4 {
            rng.next_u32();
        }
        assert_eq!(b.scenario_rng, rng);
        let sample = b.damage_smoke().next().unwrap();
        assert_eq!(sample.position, [253, 512, 30]);
        assert_eq!(
            (sample.image, sample.frame, sample.translucency),
            ("Cloud", 0, 50)
        );
        b.tick = 362;
        assert_eq!(b.power_damage(1, max / 4, 0, SIDE_ENEMY, true), max / 4);
        b.visit_projectiles(0);
        assert_eq!(b.damage_smoke.active.len(), 1);
        if rng.next_u32() & 3 == 0 {
            rng.next_u32();
            rng.next_u32();
        }
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(b.damage_smoke().next().unwrap().position[2], 37);
        assert_eq!(b.power_damage(1, max, 0, SIDE_ENEMY, true), max / 4);
        for tick in 363..=371 {
            b.tick = tick;
            b.visit_projectiles(0);
            assert_eq!(b.damage_smoke().count(), 1);
        }
        for tick in 372..=522 {
            b.tick = tick;
            b.visit_projectiles(0);
        }
        assert!(b.damage_smoke.active.is_empty());
        assert!(b.damage_smoke.attached.is_empty());
    }

    #[test]
    fn adjacent_expirations_defer_smoke_age_and_drift_together() {
        let mut b = vehicle();
        b.tick = 359;
        // The newest animation ends first. Each expiration advances the
        // next older animation to the slot immediately before the emitter.
        for ticks in [59, 48, 28, 22] {
            b.admit_animation(ticks);
        }
        let max = default_hp(KIND_TANK);
        assert_eq!(b.power_damage(1, max / 2, 0, SIDE_ENEMY, true), max / 2);
        let mut held = Vec::new();
        for tick in 359..=442 {
            b.tick = tick;
            if tick == 364 {
                assert_eq!(b.power_damage(1, max, 0, SIDE_ENEMY, true), max / 2);
            }
            let rng = b.scenario_rng.clone();
            let before = b.damage_smoke().next().map(|p| p.position);
            b.visit_projectiles(0);
            let after = b.damage_smoke().next().map(|p| p.position);
            assert_eq!(after.is_some(), (361..442).contains(&tick), "tick {tick}");
            if before.is_some() && before == after {
                assert_eq!(rng, b.scenario_rng);
                held.push(tick);
            }
        }
        assert_eq!(held, [381, 387, 407, 418]);
        assert!(b.damage_smoke.attached.is_empty());
    }

    #[test]
    fn earlier_animation_chooses_its_ground_effect_before_a_same_step_emission() {
        let mut b = vehicle();
        b.tick = 359;
        let earlier = b.admit_animation(6);
        let half = default_hp(KIND_TANK) / 2;
        assert_eq!(b.power_damage(1, half, 0, SIDE_ENEMY, true), half);
        b.visit_projectiles(0);
        let effect = crate::battle::GroundEffect {
            delay: 2,
            scorch: true,
            crater: true,
            ..Default::default()
        };
        b.schedule_ground_contact(earlier, 361, 1, 2, effect);
        let mut rng = b.scenario_rng.clone();
        b.tick = 360;
        b.visit_projectiles(0);
        assert_eq!(b.scenario_rng, rng);
        b.tick = 361;
        b.visit_projectiles(0);
        rng.range(0..=i32::MAX as u32 - 1);
        let expected = Puff::spawn(&mut rng, 0, [256, 512, 20], &profile(u32::MAX), 10 * ONE);
        assert_eq!(b.damage_smoke().next().unwrap().position, expected.offset);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn repaired_before_first_emission_stops_without_a_particle_or_draw() {
        let mut b = vehicle();
        let rng = b.scenario_rng.clone();
        b.tick = 9;
        let max = default_hp(KIND_TANK);
        assert_eq!(
            b.power_damage(1, max * 3 / 4, 0, SIDE_ENEMY, true),
            max * 3 / 4
        );
        b.visit_projectiles(0);
        assert_eq!(b.damage_smoke.active.len(), 1);
        b.units[0].hp = max;
        for tick in 10..=11 {
            b.tick = tick;
            b.visit_projectiles(0);
        }
        assert!(b.damage_smoke.active.is_empty());
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn two_vents_consume_position_velocity_lifetime_then_drift_in_order() {
        let mut b = Battle::new(8, 8, vec![], vec![false; 64]);
        b.seed_scenario(3);
        let p = profile(1);
        let mut serial = 0;
        let mut a = SmokeEmitter::new([-92, -208, 312], &p);
        let mut c = SmokeEmitter::new([-92, 208, 312], &p);
        b.tick = 1;
        assert!(a.step(&mut b, &p, &mut serial));
        assert!(c.step(&mut b, &p, &mut serial));
        assert_eq!(a.puffs[0].offset, [-95, -208, 322]);
        assert_eq!(c.puffs[0].offset, [-92, 210, 322]);
        assert_eq!(a.puffs[0].remaining, 124);
        assert_eq!(c.puffs[0].remaining, 83);
        b.tick = 2;
        assert!(a.step(&mut b, &p, &mut serial));
        assert!(c.step(&mut b, &p, &mut serial));
        assert_eq!(a.puffs[0].offset[2], 329);
        assert_eq!(c.puffs[0].offset[2], 331);
        assert_eq!(b.scenario_rng.range(0..=255), 79);
        for frame in 3..=161 {
            b.tick = frame;
            a.step(&mut b, &p, &mut serial);
            c.step(&mut b, &p, &mut serial);
        }
        assert_eq!(serial, 2);
        assert!(a.puffs.is_empty() && c.puffs.is_empty());
    }
}
