//! Shared physical smoke rules for refinery vents and damage particles.
//! A smoke tick does not depend on the camera or on a renderer being present.
use super::super::{BattleSession, MissionSections, RefinerySmoke, section_entry};
use super::{Battle, Harvest};
use rera21_sim::battle::smoke::{
    DamageSample, DamageSource, DamageVent, ONE, SmokeEmitter, SmokeProfile,
};
use std::sync::Arc;

// Read the scalar at single precision before applying the percentage scale.
// Rounding to thousandths here changes strict comparisons at exact HP values.
fn parse_condition(raw: &str) -> Option<f64> {
    let value = raw.trim();
    let number = value.strip_suffix('%').unwrap_or(value);
    let scalar = f64::from(number.trim().parse::<f32>().ok()?);
    let ratio = if value.ends_with('%') {
        scalar * 0.01
    } else {
        scalar
    };
    ratio.is_finite().then_some(ratio.clamp(0.0, 1.0))
}

#[derive(Debug)]
struct Vent {
    building: String,
    offsets: Vec<[i32; 3]>,
    image: String,
    damaging: bool,
    profile: SmokeProfile,
}
#[derive(Debug)]
struct Outlet {
    owner: u32,
    cell: (i32, i32),
    vent: usize,
    emitter: SmokeEmitter,
}
#[derive(Default, Debug)]
pub(super) struct Smoke {
    vents: Vec<Vent>,
    active: Vec<Outlet>,
    next_serial: u32,
}

impl Smoke {
    pub(super) fn open(&mut self, owner: u32, cell: (i32, i32), name: &str) {
        let Some(index) = self
            .vents
            .iter()
            .position(|v| v.building.eq_ignore_ascii_case(name))
        else {
            return;
        };
        let vent = &self.vents[index];
        for &offset in &vent.offsets {
            self.active.push(Outlet {
                owner,
                cell,
                vent: index,
                emitter: SmokeEmitter::new(offset, &vent.profile),
            });
        }
    }

    pub(super) fn step(&mut self, b: &mut Battle) {
        self.active.retain_mut(|o| {
            o.emitter
                .step(b, &self.vents[o.vent].profile, &mut self.next_serial)
        });
    }
    #[cfg(test)]
    pub(super) fn outlets(&self) -> usize {
        self.active.len()
    }

    fn particles(&self) -> impl Iterator<Item = RefinerySmoke<'_>> {
        self.active.iter().flat_map(|outlet| {
            let vent = &self.vents[outlet.vent];
            outlet
                .emitter
                .particles()
                .iter()
                .map(move |p| RefinerySmoke {
                    owner: outlet.owner,
                    cell: outlet.cell,
                    offset: p.offset,
                    image: &vent.image,
                    damaging: vent.damaging,
                    frame: p.frame,
                    translucency: p.translucency,
                })
        })
    }
}

impl BattleSession {
    /// Includes particles from previous unloads until their own lifetime ends.
    pub fn refinery_smoke(&self) -> impl Iterator<Item = RefinerySmoke<'_>> {
        self.harvest.smoke.particles()
    }

    pub fn damage_smoke(&self) -> impl Iterator<Item = DamageSample<'_>> {
        self.battle
            .iter()
            .flat_map(Battle::damage_smoke)
            .filter(|sample| {
                let [x, y, _] = sample.position;
                self.explored_cell(
                    x.saturating_add(128).div_euclid(256),
                    y.saturating_add(128).div_euclid(256),
                )
            })
    }
}

fn offset(value: &str) -> Option<[i32; 3]> {
    let mut parts = value.split(',').map(|n| n.trim().parse::<i32>().ok());
    Some([parts.next()??, parts.next()??, parts.next()??])
}

impl Harvest {
    pub(in crate::battle) fn stop_cell_smoke(&mut self, x: i32, y: i32) {
        for outlet in &mut self.smoke.active {
            outlet.emitter.stop_in_cell(outlet.cell, (x, y));
        }
    }

    pub(crate) fn read_smoke<'a>(
        &mut self,
        map: Option<&MissionSections>,
        rules: Option<&MissionSections>,
        types: impl Iterator<Item = (&'a str, i32)>,
        campaign: Option<&mut Battle>,
    ) -> Vec<(&'a str, DamageVent)> {
        let get = |section: &str, key: &str| {
            map.and_then(|m| section_entry(m, section, key))
                .or_else(|| rules.and_then(|r| section_entry(r, section, key)))
                .map(str::trim)
        };
        let number = |section: &str, key: &str, default: i32| {
            get(section, key)
                .and_then(|n| n.parse::<i32>().ok())
                .unwrap_or(default)
        };
        let fixed = |section: &str, key: &str, default: i64| {
            get(section, key)
                .and_then(|n| n.parse::<f64>().ok())
                .filter(|n| n.is_finite())
                .map(|n| (n.clamp(-1_000_000., 1_000_000.) * ONE as f64).round() as i64)
                .unwrap_or(default)
        };
        let compass = [
            (0, -2),
            (2, -2),
            (2, 0),
            (2, 2),
            (0, 2),
            (-2, 2),
            (-2, 0),
            (-2, -2),
        ];
        let (wx, wy) = compass
            .get(number("General", "WindDirection", -1) as usize)
            .copied()
            .unwrap_or((0_i32, 0_i32));
        let smoke =
            |id: &str| get(id, "BehavesLike").is_some_and(|s| s.eq_ignore_ascii_case("Smoke"));
        // A scenario can also be supplied separately from the merged rules.
        // Re-reading a system replaces its identifiers even when omitted.
        let smoke_particle = |system: &str| {
            let data = map
                .filter(|m| m.keys().any(|id| id.eq_ignore_ascii_case(system)))
                .or(rules)?;
            let behavior = section_entry(data, system, "BehavesLike")?.trim();
            let particle = section_entry(data, system, "HoldsWhat")?.trim();
            (behavior.eq_ignore_ascii_case("Smoke") && smoke(particle)).then_some(particle)
        };
        let profile = |system: &str, particle: &str, lifetime: u32| {
            let wind = number(particle, "WindEffect", 0);
            let interval = number(system, "SpawnFrames", 0);
            let max_ec = number(particle, "MaxEC", 0);
            if interval <= 0 || max_ec <= 0 || lifetime == 0 {
                return None;
            }
            let scalar = |key: &str| number(particle, key, 0).clamp(0, i32::from(u16::MAX)) as u16;
            Some(SmokeProfile {
                lifetime,
                interval: interval as u32,
                radius: number(system, "SpawnRadius", 0).clamp(0, i32::from(u16::MAX)) as u16,
                slowdown: fixed(system, "Slowdown", 0),
                cutoff: fixed(system, "SpawnCutoff", i64::MAX),
                fade: fixed(system, "SpawnTranslucencyCutoff", i64::MAX),
                max_ec: scalar("MaxEC"),
                translucency: scalar("Translucency").min(100) as u8,
                velocity: fixed(particle, "Velocity", 0),
                deceleration: fixed(particle, "Deacc", 0),
                wind: [wx.saturating_mul(wind), wy.saturating_mul(wind)],
                start: scalar("StartStateAI"),
                end: scalar("EndStateAI"),
                advance: scalar("StateAIAdvance"),
                delete_at_end: get(particle, "DeleteOnStateLimit")
                    .is_some_and(|s| crate::rules::parse_bool(s, false)),
            })
        };
        for (name, entries) in map
            .into_iter()
            .chain(rules)
            .flat_map(|sections| sections.iter())
        {
            if !entries
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case("RefinerySmokeParticleSystem"))
                || self
                    .smoke
                    .vents
                    .iter()
                    .any(|v| v.building.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let Some(system) = get(name, "RefinerySmokeParticleSystem") else {
                continue;
            };
            let Some(particle) = smoke_particle(system) else {
                continue;
            };
            let offsets: Vec<_> = [
                "RefinerySmokeOffsetOne",
                "RefinerySmokeOffsetTwo",
                "RefinerySmokeOffsetThree",
                "RefinerySmokeOffsetFour",
            ]
            .into_iter()
            .filter_map(|key| offset(get(name, key)?))
            .filter(|xyz| !matches!(*xyz, [0, 0, 0] | [128, 128, 0]))
            .collect();
            if offsets.is_empty() {
                continue;
            }
            let lifetime = number(name, "RefinerySmokeFrames", 25).max(0) as u32;
            let Some(profile) = profile(system, particle, lifetime) else {
                continue;
            };
            self.smoke.vents.push(Vent {
                building: name.clone(),
                offsets,
                image: get(particle, "Image").unwrap_or(particle).to_owned(),
                damaging: number(particle, "Damage", 0) != 0,
                profile,
            });
        }

        let condition = |name: &str| {
            map.into_iter()
                .chain(rules)
                .find_map(|layer| parse_condition(section_entry(layer, "AudioVisual", name)?))
                .unwrap_or(0.5)
        };
        let yellow = condition("ConditionYellow");
        let red = condition("ConditionRed");
        let source = |system: &str| {
            let particle = smoke_particle(system)?;
            if !get(system, "Spawns").is_some_and(|s| crate::rules::parse_bool(s, false)) {
                return None;
            }
            let lifetime = u32::try_from(number(system, "Lifetime", -1)).unwrap_or(u32::MAX);
            Some(Arc::new(DamageSource {
                image: get(particle, "Image").unwrap_or(particle).into(),
                damaging: number(particle, "Damage", 0) != 0,
                profile: profile(system, particle, lifetime)?,
            }))
        };
        let mut cache = std::collections::BTreeMap::new();
        if let Some(battle) = campaign {
            // A separate scenario layer can append a type. Keep the positions
            // of the earlier entries, even those with another behaviour.
            let systems = rules
                .into_iter()
                .chain(map)
                .filter_map(|layer| {
                    layer
                        .iter()
                        .find(|(section, _)| section.eq_ignore_ascii_case("ParticleSystems"))
                        .map(|(_, rows)| rows)
                })
                .flatten();
            let sources = crate::rules::effect_rows(systems)
                .map(|(_, id)| cache.entry(id).or_insert_with(|| source(id)).clone())
                .collect();
            battle.bind_scenario_smoke(sources);
        }
        let mut vents = Vec::new();
        for (name, strength) in types {
            let Some(systems) = get(name, "DamageParticleSystems") else {
                continue;
            };
            // Candidates are collected from the end of the authored list.
            // Preserve duplicates as weights and never include spark systems.
            let sources: Vec<_> = systems
                .split(',')
                .rev()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .filter_map(|id| cache.entry(id).or_insert_with(|| source(id)).clone())
                .collect();
            if !sources.is_empty() {
                let offset = get(name, "DamageSmokeOffset")
                    .and_then(offset)
                    .unwrap_or_default();
                // Health is compared as a fraction for yellow, but as absolute
                // HP for red. Resolve once per type, outside the simulation.
                let max = f64::from(strength);
                let candidate = (max * yellow).ceil();
                let yellow_max = if candidate / max <= yellow {
                    candidate
                } else {
                    candidate - 1.0
                };
                let critical = max * red;
                vents.push((
                    name,
                    DamageVent {
                        offset,
                        sources,
                        yellow_max: yellow_max as i32,
                        red_floor: critical.floor() as i32,
                        red_ceil: critical.ceil() as i32,
                    },
                ));
            }
        }
        vents
    }
}

#[cfg(test)]
mod tests;
