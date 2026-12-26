//! Shared physical smoke rules for refinery vents and damage particles.
//! A smoke tick does not depend on the camera or on a renderer being present.
use super::super::{BattleSession, MissionSections, RefinerySmoke, section_entry};
use super::{Battle, Harvest};
use rera21_sim::battle::smoke::{
    DamageSample, DamageSource, DamageVent, ONE, SmokeEmitter, SmokeProfile,
};
use std::sync::Arc;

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
    pub(crate) fn read_smoke<'a>(
        &mut self,
        map: Option<&MissionSections>,
        rules: Option<&MissionSections>,
        types: impl Iterator<Item = &'a str>,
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

        let threshold = |name: &str, default| {
            get("AudioVisual", name)
                .and_then(crate::rules::parse_millipercent)
                .filter(|v| (0..=1000).contains(v))
                .map(|v| v as u16)
                .unwrap_or(default)
        };
        let yellow = threshold("ConditionYellow", 500);
        let red = threshold("ConditionRed", 250);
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
        let mut vents = Vec::new();
        for name in types {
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
                vents.push((
                    name,
                    DamageVent {
                        offset,
                        sources,
                        yellow,
                        red,
                    },
                ));
            }
        }
        vents
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{KIND_BASE, SIDE_PLAYER, Unit};

    #[test]
    fn vehicle_rules_filter_sparks_and_share_smoke_profiles_with_map_overrides() {
        let sections = |rows: &[(&str, &[(&str, &str)])]| -> MissionSections {
            rows.iter()
                .map(|(id, keys)| {
                    (
                        (*id).into(),
                        keys.iter()
                            .map(|(k, v)| ((*k).into(), (*v).into()))
                            .collect(),
                    )
                })
                .collect()
        };
        let rules = sections(&[
            (
                "AudioVisual",
                &[("ConditionYellow", "45%"), ("ConditionRed", ".2")],
            ),
            (
                "Tank",
                &[("DamageParticleSystems", "SparkSys,SmallGreySSys")],
            ),
            (
                "Scout",
                &[("DamageParticleSystems", "SmallGreySSys,Second")],
            ),
            ("Gun", &[("DamageParticleSystems", "SparkSys")]),
            ("SparkSys", &[("BehavesLike", "Spark"), ("Spawns", "yes")]),
            (
                "SmallGreySSys",
                &[
                    ("BehavesLike", "Smoke"),
                    ("Spawns", "yes"),
                    ("HoldsWhat", "SmallGreySmoke"),
                    ("SpawnFrames", "10"),
                    ("SpawnRadius", "5"),
                    ("Slowdown", ".0025"),
                    ("SpawnCutoff", "13"),
                    ("SpawnTranslucencyCutoff", "12.5"),
                ],
            ),
            (
                "Second",
                &[
                    ("BehavesLike", "Smoke"),
                    ("Spawns", "yes"),
                    ("HoldsWhat", "SmallGreySmoke"),
                    ("SpawnFrames", "1"),
                    ("Lifetime", "5"),
                ],
            ),
            (
                "SmallGreySmoke",
                &[
                    ("BehavesLike", "Smoke"),
                    ("Image", "SGRYSMK1"),
                    ("MaxEC", "80"),
                    ("Velocity", "9"),
                    ("Deacc", ".05"),
                    ("Translucency", "50"),
                    ("EndStateAI", "20"),
                    ("StateAIAdvance", "4"),
                    ("DeleteOnStateLimit", "yes"),
                ],
            ),
        ]);
        let map = sections(&[("Tank", &[("DamageSmokeOffset", "128,128,0")])]);
        let mut session = BattleSession::new();
        let vents = session.harvest.read_smoke(
            Some(&map),
            Some(&rules),
            ["Tank", "Scout", "Gun"].into_iter(),
        );
        assert_eq!(vents.len(), 2);
        let tank = &vents[0].1;
        assert_eq!(
            (tank.yellow, tank.red, tank.offset),
            (450, 200, [128, 128, 0])
        );
        assert_eq!(tank.sources.len(), 1);
        assert_eq!(&*tank.sources[0].image, "SGRYSMK1");
        let p = tank.sources[0].profile;
        assert_eq!((p.interval, p.radius, p.lifetime), (10, 5, u32::MAX));
        assert_eq!(
            (p.slowdown, p.cutoff, p.fade),
            (2500, 13 * ONE, 12 * ONE + ONE / 2)
        );
        assert_eq!(
            (p.max_ec, p.velocity, p.deceleration),
            (80, 9 * ONE, ONE / 20)
        );
        assert_eq!((p.end, p.advance, p.delete_at_end), (20, 4, true));
        let scout = &vents[1].1;
        assert_eq!(scout.sources[0].profile.lifetime, 5);
        assert!(Arc::ptr_eq(&scout.sources[1], &tank.sources[0]));

        let partial = sections(&[("smallgreyssys", &[("ParticleCap", "7")])]);
        let full = sections(&[(
            "SmallGreySSys",
            &[
                ("ParticleCap", "1"),
                ("BehavesLike", "Smoke"),
                ("HoldsWhat", "SmallGreySmoke"),
            ],
        )]);
        let mut reload = |map| {
            session
                .harvest
                .read_smoke(Some(map), Some(&rules), ["Tank"].into_iter())
        };
        assert!(reload(&partial).is_empty());
        assert_eq!(reload(&full)[0].1.sources[0].profile.interval, 10);
    }

    #[test]
    fn completed_empty_dump_opens_vents_once_and_smoke_survives_the_berth() {
        let mut rules = crate::rules::Rules::new(&MissionSections::from([
            (
                "General".into(),
                vec![("ChronoHarvTooFarDistance".into(), "12".into())],
            ),
            ("VehicleTypes".into(), vec![("0".into(), "CMIN".into())]),
            ("BuildingTypes".into(), vec![("0".into(), "GAREFN".into())]),
            (
                "CMIN".into(),
                vec![
                    ("Strength".into(), "1000".into()),
                    ("Teleporter".into(), "yes".into()),
                    ("Harvester".into(), "yes".into()),
                    ("Storage".into(), "20".into()),
                ],
            ),
            (
                "GAREFN".into(),
                vec![
                    ("Refinery".into(), "yes".into()),
                    ("Strength".into(), "1000".into()),
                ],
            ),
        ]));
        let art = MissionSections::from([
            (
                "GAREFN".into(),
                vec![
                    ("RefinerySmokeOffsetOne".into(), "-92,-208,312".into()),
                    ("RefinerySmokeOffsetTwo".into(), "-92,208,312".into()),
                    ("RefinerySmokeOffsetThree".into(), "128,128,0".into()),
                    ("RefinerySmokeOffsetFour".into(), "0,0,0".into()),
                    ("RefinerySmokeFrames".into(), "1".into()),
                    ("RefinerySmokeParticleSystem".into(), "Chimney".into()),
                ],
            ),
            (
                "Chimney".into(),
                vec![
                    ("BehavesLike".into(), "Smoke".into()),
                    ("HoldsWhat".into(), "Wisp".into()),
                    ("SpawnFrames".into(), "1".into()),
                ],
            ),
            (
                "Wisp".into(),
                vec![
                    ("BehavesLike".into(), "Smoke".into()),
                    ("Image".into(), "Cloud".into()),
                    ("Damage".into(), "1".into()),
                    ("Translucency".into(), "50".into()),
                    ("Velocity".into(), "9".into()),
                    ("MaxEC".into(), "80".into()),
                ],
            ),
        ]);
        rules.general.enter_ticks = 4;
        rules.general.unload_ticks = 7;
        rules.general.harvester_dump_ticks = 3;
        let mut s = BattleSession::new();
        assert!(
            s.harvest
                .read_smoke(None, Some(&art), std::iter::empty())
                .is_empty()
        );
        let mut b = Battle::new(
            16,
            16,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 8,
                    y: 3,
                    hp: 100,
                    kind: rera21_sim::battle::KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 2,
                    hp: 800,
                    kind: KIND_BASE,
                },
            ],
            vec![false; 256],
        );
        b.set_economy(1000);
        b.set_campaign(true);
        assert!(b.configure_body_turn(1, 225));
        assert!(b.seed_body_yaw(1, 64));
        assert!(b.reserve_structure(2, 4, 3));
        assert!(b.set_refinery_dock(2));
        for (id, name) in [(1, "CMIN"), (2, "GAREFN")] {
            s.unit_meta.insert(
                id,
                super::super::UnitMeta {
                    type_id: Some(name.into()),
                    max_hp: None,
                    sight: None,
                },
            );
        }
        s.harvest
            .bind_player_miners(&mut b, &rules, &s.unit_meta, &[]);
        s.harvest
            .dock_at(&mut b, &rules, &s.unit_meta, &[(1, 2)], 0);
        for _ in 0..35 {
            b.tick();
            s.harvest.visit_missions(&mut b, &rules, &s.unit_meta);
            s.harvest.tick(&mut b, &rules, &s.unit_meta);
            if s.refinery_smoke().next().is_some() {
                break;
            }
        }
        let seen = s.refinery_smoke().collect::<Vec<_>>();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|p| p.damaging));
        assert_eq!(
            (
                seen[0].owner,
                seen[0].cell,
                seen[0].image,
                seen[0].translucency
            ),
            (2, (2, 2), "Cloud", 50)
        );
        assert_eq!(seen[0].offset, [-92, -208, 322]);
        assert_eq!(seen[1].offset, [-92, 208, 322]);
        b.tick();
        s.harvest.visit_missions(&mut b, &rules, &s.unit_meta);
        assert_eq!(s.refinery_smoke().count(), 2);
        assert!(s.refinery_smoke().all(|p| p.offset[2] > 322));
    }
}
