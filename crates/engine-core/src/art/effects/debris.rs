//! Vehicle and building destruction is a combat event, independent of the last hit.
//! Keep the explosion and any thrown parts on the simulation timeline.
use super::{Art, Canvas, Clip, CombatVisual, Image, Ini, Library, Terrain, flag_yes, paint};
use crate::art::{KIND_VEHICLE, SpritePose, in_type_list};
use crate::canvas::{as_pixels, as_pixels_mut};
use rera21_match::battle::debris::{Blast, Effect, Launch, Loss, Material, Profile, SCALE};
use rera21_match::battle::{FragmentEffect, FragmentSample};
use std::{cell::OnceCell, collections::HashMap, rc::Rc};

#[derive(Default)]
pub(super) struct Debris {
    bindings: LossArt,
    plans: HashMap<String, Rc<Plan>>,
    metallic: Option<Rc<Plan>>,
    parts: HashMap<String, Option<Rc<Part>>>,
    flying: Vec<Fragment>,
}

// Preserve the simulation's slot order, including missing assets. Decode
// only the chosen slots through the shared clip and fragment caches.
struct Plan {
    explosions: Vec<Option<String>>,
    pieces: Vec<String>,
}

enum Body {
    Frames(Rc<Clip>, Cycle, Vec<OnceCell<Image>>),
    Voxel(String),
}

/// A sheet may include extra images beyond the end of the tumbling cycle.
pub(super) struct Cycle {
    start: u64,
    end: u64,
    count: i32,
}

impl Cycle {
    fn image_at(&self, age: u32, delay: u32) -> usize {
        // The first motion update leaves the image at its initial stage.
        self.frame(u64::from(age.saturating_sub(1) / delay.max(1)))
    }

    pub(super) fn read(ini: &Ini, name: &str, first: usize, len: usize) -> Self {
        let offset = |key, fallback| {
            (number(ini, name, key, fallback as f64) as usize).saturating_sub(first)
        };
        let end = offset("LoopEnd", first + len).clamp(1, len);
        Self {
            start: offset("LoopStart", first).min(end - 1) as u64,
            end: end as u64,
            count: number(ini, name, "LoopCount", 1.) as i32,
        }
    }

    pub(super) fn frame(&self, step: u64) -> usize {
        if step < self.end {
            return step as usize;
        }
        let length = self.end - self.start;
        let offset = step - self.start;
        if self.count != -1 && offset / length >= self.count.max(1) as u64 {
            (self.end - 1) as usize
        } else {
            (self.start + offset % length) as usize
        }
    }
}

struct Part {
    body: Body,
}

struct Fragment {
    part: Rc<Part>,
    event: CombatVisual,
    id: u64,
    sample: Option<FragmentSample>,
}

fn lift(z: i32) -> i32 {
    crate::motion::height_pixels(f64::from(z))
}

fn project([x, y, z]: [i32; 3]) -> (i32, i32) {
    crate::motion::project_leptons(f64::from(x), f64::from(y), f64::from(z))
}

fn timed(name: Option<&str>, ticks: &mut impl FnMut(&str) -> u32) -> Effect {
    let Some(name) = names(name).next() else {
        return Effect::default();
    };
    let mut effect = Effect {
        ticks: ticks(name),
        ..Effect::default()
    };
    for (dst, src) in effect.name.iter_mut().zip(name.bytes()) {
        *dst = src.to_ascii_uppercase();
    }
    effect
}

fn valid(raw: &str) -> bool {
    !raw.is_empty() && !raw.eq_ignore_ascii_case("none") && !raw.eq_ignore_ascii_case("<none>")
}

fn names(raw: Option<&str>) -> impl Iterator<Item = &str> {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| valid(s))
}

fn list(rules: &Ini, id: &str, key: &str) -> Vec<String> {
    names(rules.get(id, key)).map(str::to_owned).collect()
}

// The global catalog uses the same bounded field and slot order for
// destruction, surface impacts and the matching visual plans.
fn metallic_debris(rules: &Ini) -> Vec<String> {
    let raw = rules
        .get("General", "MetallicDebris")
        .or_else(|| rules.get("AudioVisual", "MetallicDebris"))
        .unwrap_or_default();
    rera21_match::rules::general_animations("MetallicDebris", raw)
        .filter(|name| valid(name))
        .map(str::to_owned)
        .collect()
}

fn number(ini: &Ini, name: &str, key: &str, default: f64) -> f64 {
    ini.get(name, key)
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn quantity(ini: &Ini, name: &str, key: &str, fallback: f64) -> i32 {
    (number(ini, name, key, fallback) * f64::from(SCALE)).round() as i32
}

fn launch(ini: &Ini, name: &str, voxel: bool) -> Launch {
    let horizontal = quantity(ini, name, "MaxXYVel", 15.).max(0);
    let min_z = quantity(ini, name, "MinZVel", 3.5);
    if voxel {
        return Launch {
            horizontal,
            vertical: (min_z, quantity(ini, name, "MaxZVel", 5.)),
            spin: (
                quantity(ini, name, "MinAngularVelocity", 0.),
                quantity(ini, name, "MaxAngularVelocity", 10.),
            ),
            voxel,
            delay: (1, 1),
        };
    }
    let rate = number(ini, name, "Rate", 900.) as u32;
    let random = ini.get(name, "RandomRate").and_then(|s| {
        let (lo, hi) = s.split_once(',')?;
        Some((lo.trim().parse().ok()?, hi.trim().parse().ok()?))
    });
    Launch::shp(horizontal, min_z, rate, random)
}

fn debris_names(rules: &Ini, tid: &str) -> Vec<String> {
    let types = list(rules, tid, "DebrisTypes");
    if !types.is_empty() {
        return types;
    }
    // Both spellings occur in building definitions. A local empty list
    // disables the default; it must not pick up global combat materials.
    let anims = rules
        .get(tid, "DebrisAnims")
        .or_else(|| rules.get(tid, "DebrisAnim"));
    if anims.is_some() || rules.get(tid, "DebrisTypes").is_some() {
        return names(anims).map(str::to_owned).collect();
    }
    metallic_debris(rules)
}

/// A named explosion retains its random slot even if its image was never
/// bound. The expansion reads the animation registry before the unit types,
/// so late names cannot open an arbitrary SHP with the same file stem.
#[derive(Default)]
pub(crate) struct LossArt(Option<std::collections::HashSet<String>>);

impl LossArt {
    pub(crate) fn new(profile: &str, rules: &Ini, art: &Ini) -> Self {
        if !profile.eq_ignore_ascii_case("yuri") {
            return Self::default();
        }
        let names = rules
            .section("Animations")
            .unwrap_or_default()
            .iter()
            .map(|(_, s)| s.trim())
            .filter(|s| valid(s) && art.section(s).is_some())
            .map(str::to_ascii_uppercase)
            .collect();
        Self(Some(names))
    }

    pub(crate) fn bound(&self, name: &str) -> bool {
        self.0
            .as_ref()
            .is_none_or(|names| names.contains(&name.to_ascii_uppercase()))
    }
}

impl Art {
    pub(in crate::art) fn bind_loss_art(&mut self, profile: &str) {
        self.effects.debris.bindings = LossArt::new(profile, &self.rules, &self.art_ini);
    }

    /// Build the simulation table without loading or filtering any artwork.
    pub(crate) fn combat_loss_profile(
        rules: &Ini,
        art_ini: &Ini,
        tid: &str,
        combat: Option<&rera21_match::rules::Rules>,
        bindings: &LossArt,
        mut ticks: impl FnMut(&str) -> u32,
    ) -> Profile {
        let min = number(rules, tid, "MinDebris", 0.) as u32;
        let max = (number(rules, tid, "MaxDebris", 0.) as u32).max(min);
        let mut profile = Profile {
            min,
            max,
            explosions: names(rules.get(tid, "Explosion")).count(),
            explosions_ticks: names(rules.get(tid, "Explosion"))
                .map(|name| if bindings.bound(name) { ticks(name) } else { 0 })
                .collect(),
            force_last: flag_yes(rules.get(tid, "Explodes"))
                && number(rules, tid, "Ammo", -1.) != 0.,
            ..Profile::default()
        };
        if max == 0 {
            return profile;
        }
        let voxel = names(rules.get(tid, "DebrisTypes")).next().is_some();
        Self::bind_materials(
            rules,
            art_ini,
            combat,
            debris_names(rules, tid),
            voxel,
            &mut profile,
            ticks,
        );
        if voxel {
            let mut limits = rules
                .get(tid, "DebrisMaximums")
                .unwrap_or_default()
                .split(',');
            profile.voxel_maximums = (0..profile.pieces.len())
                .map(|_| {
                    limits
                        .next()
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0)
                })
                .collect();
        }
        profile
    }

    pub(crate) fn metallic_profile(
        rules: &Ini,
        art_ini: &Ini,
        combat: &rera21_match::rules::Rules,
        ticks: impl FnMut(&str) -> u32,
    ) -> Profile {
        let mut profile = Profile::default();
        Self::bind_materials(
            rules,
            art_ini,
            Some(combat),
            metallic_debris(rules),
            false,
            &mut profile,
            ticks,
        );
        profile
    }

    fn bind_materials(
        rules: &Ini,
        art_ini: &Ini,
        combat: Option<&rera21_match::rules::Rules>,
        materials: Vec<String>,
        voxel: bool,
        profile: &mut Profile,
        mut ticks: impl FnMut(&str) -> u32,
    ) {
        let table = if voxel { rules } else { art_ini };
        let splash = timed(rules.get("CombatDamage", "SplashList"), &mut ticks);
        for name in materials {
            profile.pieces.push(launch(table, &name, voxel));
            let damage = number(table, &name, "Damage", 0.) as i32;
            let blast = combat.and_then(|rules| {
                let wh = rules.warhead(table.get(&name, "Warhead")?.trim())?;
                let mut verses = [1000; 11];
                for (v, &value) in verses.iter_mut().zip(&wh.verses) {
                    *v = value;
                }
                (damage > 0).then_some(Blast {
                    damage,
                    verses,
                    spread_256: wh.spread_256,
                    edge_1000: wh.edge_1000,
                    affects_allies: wh.affects_allies,
                    infantry_death: wh.infantry_death,
                    wall: wh.wall,
                    wall_absolute: wh.wall_absolute_destroyer,
                    wood: wh.wood,
                })
            });
            let stationary = !voxel && !flag_yes(table.get(&name, "Bouncer"));
            profile.materials.push(Material {
                stationary,
                blast,
                elasticity: quantity(table, &name, "Elasticity", 0.8).clamp(0, SCALE),
                duration: if stationary {
                    ticks(&name).max(1)
                } else {
                    number(table, &name, "Duration", 0.) as u32
                },
                interval: (number(table, &name, "TrailerSeperation", 1.) as u32).max(1),
                trailer: timed(table.get(&name, "TrailerAnim"), &mut ticks),
                expire: timed(table.get(&name, "ExpireAnim"), &mut ticks),
                splash,
            });
        }
    }

    pub(super) fn note_metallic(&mut self, lib: &Library, event: CombatVisual, loss: &Loss) {
        if self.effects.debris.metallic.is_none() {
            let pieces = metallic_debris(&self.rules);
            self.effects.debris.metallic = Some(Rc::new(Plan {
                explosions: Vec::new(),
                pieces,
            }));
        }
        if let Some(plan) = self.effects.debris.metallic.clone() {
            self.queue_combat_loss(lib, &plan, event, loss);
        }
    }

    fn fragment_art(&mut self, lib: &Library, name: &str) -> Option<Rc<Part>> {
        if let Some(cached) = self.effects.debris.parts.get(name) {
            return cached.clone();
        }
        let part = self.load_fragment(lib, name).map(Rc::new);
        self.effects
            .debris
            .parts
            .insert(name.to_owned(), part.clone());
        part
    }

    fn load_fragment(&mut self, lib: &Library, name: &str) -> Option<Part> {
        let voxel = in_type_list(&self.rules, "VoxelAnims", name);
        let body = if voxel {
            let mut stem = self
                .rules
                .get(name, "ShareSource")
                .unwrap_or(name)
                .trim()
                .to_owned();
            if flag_yes(self.rules.get(name, "ShareTurretData")) {
                stem.push_str("tur");
            } else if flag_yes(self.rules.get(name, "ShareBarrelData")) {
                stem.push_str("barl");
            }
            Body::Voxel(stem)
        } else {
            let clip = self.clip(lib, name)?;
            let cycle = Cycle::read(&self.art_ini, name, clip.first, clip.frames.len());
            let shadows = (0..cycle.end).map(|_| OnceCell::new()).collect();
            Body::Frames(clip, cycle, shadows)
        };
        Some(Part { body })
    }

    fn loss_plan(&mut self, tid: &str) -> Rc<Plan> {
        if let Some(plan) = self.effects.debris.plans.get(tid) {
            return Rc::clone(plan);
        }
        let explosions = names(self.rules.get(tid, "Explosion"))
            .map(|name| {
                self.effects
                    .debris
                    .bindings
                    .bound(name)
                    .then(|| name.to_owned())
            })
            .collect();
        let pieces = if number(&self.rules, tid, "MaxDebris", 0.) == 0.
            && number(&self.rules, tid, "MinDebris", 0.) == 0.
        {
            Vec::new()
        } else {
            debris_names(&self.rules, tid)
        };
        let plan = Rc::new(Plan { explosions, pieces });
        self.effects
            .debris
            .plans
            .insert(tid.to_owned(), Rc::clone(&plan));
        plan
    }

    pub(super) fn combat_loss_prepared(
        &mut self,
        lib: &Library,
        event: CombatVisual,
        tid: &str,
        loss: &Loss,
    ) -> Option<Rc<Clip>> {
        let plan = self.loss_plan(tid);
        self.queue_combat_loss(lib, &plan, event, loss)
    }

    fn queue_combat_loss(
        &mut self,
        lib: &Library,
        plan: &Plan,
        event: CombatVisual,
        loss: &Loss,
    ) -> Option<Rc<Clip>> {
        // Missing artwork must never change which simulated object is drawn.
        for (slot, &(index, _)) in loss.pieces.iter().enumerate() {
            let Some(part) = plan
                .pieces
                .get(index)
                .and_then(|name| self.fragment_art(lib, name))
            else {
                continue;
            };
            self.effects.debris.flying.push(Fragment {
                part,
                event,
                id: loss.first_piece_id + slot as u64,
                sample: None,
            });
        }
        if !loss.bursts.is_empty() {
            for burst in &loss.bursts {
                let Some(clip) = self.loss_explosion(lib, plan, burst.index) else {
                    continue;
                };
                self.effects.victims.push(super::Playing {
                    event,
                    origin: Some(burst.position),
                    animation_id: burst.animation_id,
                    animation_age: 0,
                    interval: clip.playback_interval(self.animation_speed),
                    delay: burst.delay,
                    clip,
                });
            }
            return None;
        }
        self.loss_explosion(lib, plan, loss.explosion?)
    }

    fn loss_explosion(&mut self, lib: &Library, plan: &Plan, index: usize) -> Option<Rc<Clip>> {
        self.clip(lib, plan.explosions.get(index)?.as_deref()?)
    }

    pub(crate) fn sync_fragments(&mut self, mut sample: impl FnMut(u64) -> Option<FragmentSample>) {
        self.effects.debris.flying.retain_mut(|piece| {
            piece.sample = sample(piece.id);
            piece.sample.is_some()
        });
    }

    pub(crate) fn note_fragment_effect(
        &mut self,
        lib: &Library,
        land: &Terrain,
        event: FragmentEffect,
    ) {
        let Ok(name) = std::str::from_utf8(&event.name) else {
            return;
        };
        let Some(clip) = self.clip(lib, name.trim_end_matches(char::from(0))) else {
            return;
        };
        let [x, y, _] = event.position;
        let (x, y) = ((x + 128).div_euclid(256), (y + 128).div_euclid(256));
        self.note_debris_animation(
            event.target,
            project(event.position),
            (x, y, land.z_at(x, y)),
            event.tick,
            event.animation_id,
            &clip,
        );
    }

    /// The pieces of a unit lost in the air (`airborne`) come before its blast,
    /// which is already behind the wreck. All others come before the blasts on the ground.
    pub(crate) fn paint_debris(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        cam: (i32, i32),
        airborne: bool,
    ) {
        let flying = std::mem::take(&mut self.effects.debris.flying);
        for piece in &flying {
            let e = piece.event;
            if matches!(e.kind, super::CombatVisualKind::AirLoss { .. }) != airborne {
                continue;
            }
            let Some(sample) = piece.sample else { continue };
            let mut position = sample.position;
            // The initial SHP image is ten leptons below the bounce origin.
            if !sample.stationary && sample.age == 0 && matches!(piece.part.body, Body::Frames(..))
            {
                position[2] -= 10;
            }
            let pos = project(position);
            let (x, y) = (556 + pos.0 - cam.0, 480 + pos.1 - cam.1);
            match &piece.part.body {
                Body::Frames(clip, cycle, shadows) => {
                    let i = cycle.image_at(sample.age, sample.delay);
                    let shadow_y = y + lift(position[2] - sample.floor);
                    let [l, t, r, b] = clip.bounds[i];
                    if x + l >= c.field_width()
                        || x + r <= 0
                        || y.min(shadow_y) + t >= c.h as i32
                        || y.max(shadow_y) + b <= 0
                    {
                        continue;
                    }
                    if !sample.stationary
                        && let Some(cel) = clip.frames[i].get_or_init(|| clip.decode(i))
                    {
                        let shadow = shadows[i].get_or_init(|| {
                            let mut pixels = vec![0; cel.image.pixels.len()];
                            for (dst, src) in as_pixels_mut(&mut pixels)
                                .iter_mut()
                                .zip(as_pixels(&cel.image.pixels))
                            {
                                dst[3] = src[3] / 2;
                            }
                            Image::new(cel.image.w, cel.image.h, pixels)
                        });
                        c.blit(shadow, x + cel.dx, shadow_y + cel.dy);
                    }
                    paint(c, &mut self.effects.drawn, clip, e.target, i, x, y);
                }
                Body::Voxel(name) => {
                    let pose = SpritePose {
                        kind: KIND_VEHICLE,
                        owner: e.side.into(),
                        facing: 0,
                        frame: 0,
                        turret_model: 0,
                        turret_yaw32: None,
                        chassis_yaw32: Some((sample.angle * 32 / SCALE) as u16),
                        incline: Default::default(),
                        panicked: false,
                        stance: None,
                        idle: None,
                    };
                    if let Some((image, dx, dy)) = self.sprite_pose(lib, name, pose) {
                        c.blit(image, x + dx, y + dy);
                    }
                }
            }
        }
        self.effects.debris.flying = flying;
    }
}

#[cfg(test)]
mod tests;
