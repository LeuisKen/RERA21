//! Gas released by an animation. Each puff has an independent damage clock.
//! Particles hit the occupants of their current cell, without an extra splash.
use super::{Battle, GasParticle, GasPending, LEPTONS};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GasProfile {
    pub image: [u8; 16],
    pub start_frame: u16,
    pub start_state: u8,
    pub end_state: u8,
    pub advance: u8,
    pub delete_on_limit: bool,
    pub lifetime: u16,
    pub damage: u16,
    pub period: u16,
    pub verses: [i32; 11],
    pub poison: bool,
    pub infantry_death: u8,
    pub next: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GasEmitter {
    pub infantry_death: u8,
    pub profile: u16,
    pub count: u16,
    pub delay: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GasSample {
    pub image: [u8; 16],
    pub position: [i32; 3],
    pub frame: usize,
}

impl Battle {
    pub fn set_death_gas(&mut self, profiles: Vec<GasProfile>, emitters: Vec<GasEmitter>) {
        self.field.gas_profiles = profiles;
        self.field.gas_emitters = emitters;
    }

    pub(in crate::battle) fn emit_death_gas(&mut self, ui: usize, code: u8) {
        let Some(&source) = self
            .field
            .gas_emitters
            .iter()
            .find(|e| e.infantry_death == code)
        else {
            return;
        };
        let Some(profile) = self.field.gas_profiles.get(usize::from(source.profile)) else {
            return;
        };
        let ([x, y, z], _) = self.surface_position_at(ui);
        // The animation does not visit a new particle on its creation step.
        self.field.gas_pending.push(GasPending {
            tick: self.tick.saturating_add(source.delay).saturating_add(1),
            count: source.count,
            profile: Some(source.profile),
            damage: profile.damage,
            period: profile.period.max(1),
            lifetime: profile.lifetime.max(1),
            x_lep: x + LEPTONS / 2,
            y_lep: y + LEPTONS / 2,
            z_lep: z,
        });
    }

    /// Presentation reads current positions, even after a batch of steps.
    /// No simulation events accumulate while a viewer is absent.
    pub fn active_gas(&self) -> impl Iterator<Item = GasSample> + '_ {
        self.field.gas.iter().filter_map(|p| {
            let profile = self.field.gas_profiles.get(usize::from(p.profile?))?;
            Some(GasSample {
                image: profile.image,
                position: [p.x_lep - LEPTONS / 2, p.y_lep - LEPTONS / 2, p.z_lep],
                frame: usize::from(profile.start_frame) + usize::from(p.state),
            })
        })
    }

    pub(super) fn tick_gas(&mut self) {
        if self.field.gas_pending.is_empty() && self.field.gas.is_empty() {
            return;
        }
        let mut pending = 0;
        for i in 0..self.field.gas_pending.len() {
            let e = self.field.gas_pending[i];
            if e.tick > self.tick {
                self.field.gas_pending[pending] = e;
                pending += 1;
                continue;
            }
            let state = e
                .profile
                .and_then(|n| self.field.gas_profiles.get(usize::from(n)))
                .map_or(0, |p| p.start_state);
            self.field.gas.reserve(usize::from(e.count));
            for _ in 0..e.count {
                self.field.next_gas_id = self.field.next_gas_id.wrapping_add(1).max(1);
                self.field.gas.push(GasParticle {
                    id: self.field.next_gas_id,
                    profile: e.profile,
                    state,
                    x_lep: e.x_lep,
                    y_lep: e.y_lep,
                    z_lep: e.z_lep,
                    drift_x: 0,
                    drift_z: 0,
                    lifetime: e.lifetime,
                    remaining: e.lifetime,
                    damage: e.damage,
                    damage_period: e.period,
                    damage_left: e.period,
                });
            }
        }
        self.field.gas_pending.truncate(pending);
        // Stable compaction preserves the order of drift rolls and lethal hits.
        let mut write = 0;
        for i in 0..self.field.gas.len() {
            let mut p = self.field.gas[i];
            let profile = p
                .profile
                .and_then(|n| self.field.gas_profiles.get(usize::from(n)))
                .copied();
            if self.tick.is_multiple_of(2) {
                let mut draw = || (self.scenario_rng.next_u32() as i32).unsigned_abs();
                if draw() & 7 == 0 {
                    let axis = if draw() & 1 == 0 {
                        &mut p.drift_x
                    } else {
                        &mut p.drift_z
                    };
                    *axis = (*axis + (draw() % 3) as i8 - 1).clamp(-2, 2);
                }
                p.x_lep = p.x_lep.saturating_add(i32::from(p.drift_x));
                p.y_lep = p.y_lep.saturating_add(i32::from(p.drift_z));
            }
            p.damage_left -= 1;
            if p.damage_left == 0 {
                p.damage_left = p.damage_period;
                if p.damage != 0 {
                    self.gas_damage_cell(p, profile.as_ref());
                }
            }
            let advance = u32::from(profile.map_or(1, |v| v.advance).max(1)) + (p.id & 1);
            if p.id
                .wrapping_add(u32::from(p.lifetime - p.remaining))
                .is_multiple_of(advance)
            {
                p.state = p.state.wrapping_add(1);
            }
            p.remaining -= 1;
            if let Some(config) = profile {
                if config.end_state != 0 && p.state >= config.end_state {
                    if config.delete_on_limit {
                        p.remaining = 0;
                    } else {
                        p.state = 0;
                    }
                }
                if p.remaining == 0
                    && let Some(next) = config.next
                    && let Some(stage) = self.field.gas_profiles.get(usize::from(next))
                {
                    p.profile = Some(next);
                    p.state = stage.start_state;
                    p.damage = stage.damage;
                    p.damage_period = stage.period.max(1);
                    p.damage_left = p.damage_period;
                    p.lifetime = stage.lifetime.max(1);
                    p.remaining = p.lifetime;
                }
            } else {
                self.push_gas_event(&p, p.remaining == 0);
            }
            if p.remaining != 0 {
                self.field.gas[write] = p;
                write += 1;
            }
        }
        self.field.gas.truncate(write);
    }

    fn gas_damage_cell(&mut self, p: GasParticle, config: Option<&GasProfile>) {
        let x = p.x_lep.div_euclid(LEPTONS);
        let y = p.y_lep.div_euclid(LEPTONS);
        let mut ids = core::mem::take(&mut self.field.cell_scratch);
        self.collect_ground_at_cell(x, y, &mut ids);
        for &id in &ids {
            let Some(ui) = self.index_of(id) else {
                continue;
            };
            let target = self.units[ui];
            if target.hp <= 0
                || target.x != x
                || target.y != y
                || self.agents[ui].mobility == crate::battle::MOBILITY_FLY
                || (config.is_some_and(|v| v.poison) && self.status_immune_poison(id))
            {
                continue;
            }
            let verses = config.map_or(&[][..], |v| &v.verses[..]);
            let dealt = self.power_damage_versed(id, i32::from(p.damage), 0, 0, verses);
            if dealt <= 0 {
                continue;
            }
            if self.units[ui].hp <= 0 {
                self.combat_fell(ui, config.map_or(0, |v| v.infantry_death));
            } else {
                // A particle has no live attacker to retaliate against. The
                // ordinary receiver decides whether the mission may scatter.
                self.scatter_on_wound(ui, 0, 0);
            }
        }
        self.field.cell_scratch = ids;
    }
}
