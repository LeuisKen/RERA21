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

struct Plan {
    explosions: Vec<Option<Rc<Clip>>>,
    pieces: Vec<Option<Rc<Part>>>,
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
            let pieces = metallic_debris(&self.rules)
                .iter()
                .map(|name| self.fragment_art(lib, name))
                .collect();
            self.effects.debris.metallic = Some(Rc::new(Plan {
                explosions: Vec::new(),
                pieces,
            }));
        }
        if let Some(plan) = self.effects.debris.metallic.clone() {
            self.queue_combat_loss(&plan, event, loss);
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

    fn loss_plan(&mut self, lib: &Library, tid: &str) -> Rc<Plan> {
        if let Some(plan) = self.effects.debris.plans.get(tid) {
            return Rc::clone(plan);
        }
        let explosions = list(&self.rules, tid, "Explosion")
            .iter()
            .map(|name| {
                if self.effects.debris.bindings.bound(name) {
                    self.clip(lib, name)
                } else {
                    None
                }
            })
            .collect();
        let pieces = if number(&self.rules, tid, "MaxDebris", 0.) == 0.
            && number(&self.rules, tid, "MinDebris", 0.) == 0.
        {
            Vec::new()
        } else {
            debris_names(&self.rules, tid)
                .iter()
                .map(|name| self.fragment_art(lib, name))
                .collect()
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
        let plan = self.loss_plan(lib, tid);
        self.queue_combat_loss(&plan, event, loss)
    }

    fn queue_combat_loss(
        &mut self,
        plan: &Plan,
        event: CombatVisual,
        loss: &Loss,
    ) -> Option<Rc<Clip>> {
        let debris = &mut self.effects.debris;
        // Missing artwork must never change which simulated object is drawn.
        for (slot, &(index, _)) in loss.pieces.iter().enumerate() {
            let Some(Some(part)) = plan.pieces.get(index) else {
                continue;
            };
            debris.flying.push(Fragment {
                part: Rc::clone(part),
                event,
                id: loss.first_piece_id + slot as u64,
                sample: None,
            });
        }
        if !loss.bursts.is_empty() {
            for burst in &loss.bursts {
                let Some(Some(clip)) = plan.explosions.get(burst.index) else {
                    continue;
                };
                self.effects.victims.push(super::Playing {
                    event,
                    clip: Rc::clone(clip),
                    origin: Some(burst.position),
                    animation_id: burst.animation_id,
                    animation_age: 0,
                    interval: clip.playback_interval(self.animation_speed),
                    delay: burst.delay,
                });
            }
            return None;
        }
        loss.explosion.and_then(|i| plan.explosions.get(i)?.clone())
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
                    if x + l >= 1112
                        || x + r <= 0
                        || y.min(shadow_y) + t >= 960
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
mod tests {
    use super::*;
    use crate::art::effects::{Cel, View};
    use crate::terrain::test_terrain_with_map;
    use rera21_assets::pal::Palette;
    use rera21_match::battle::debris::{Flight, Motion};
    use rera21_match::battle::{CombatVisualKind, Random};

    fn event() -> CombatVisual {
        CombatVisual {
            tick: 80_000,
            target: 41,
            x: 8,
            y: 8,
            deck: 0,
            side: 1,
            footprint: (1, 1),
            kind: CombatVisualKind::VehicleDeath,
        }
    }

    fn marker(name: &str) -> Rc<Clip> {
        colored_marker(name, [255; 4])
    }

    fn colored_marker(name: &str, color: [u8; 4]) -> Rc<Clip> {
        Rc::new(Clip {
            running_frames: 0,
            full_light: true,
            above_fog: false,
            name: name.to_owned(),
            bytes: Vec::new(),
            palette: Palette::parse(&[0; 768]).unwrap(),
            first: 0,
            rate: 900,
            normalized: false,
            opacity: Some(255),
            bounds: vec![[0, 0, 1, 1]],
            frames: vec![OnceCell::from(Some(Cel {
                dx: 0,
                dy: 0,
                image: Image::new(1, 1, color.to_vec()),
            }))],
        })
    }

    #[test]
    fn debris_loop_end_excludes_trailing_images_and_honors_repeat_count() {
        let ini = Ini::parse(
            b"[Shard]\nLoopEnd=15\nLoopCount=-1\n[Wheel]\nLoopStart=1\nLoopEnd=4\nLoopCount=2\n",
        )
        .unwrap();
        let shard = Cycle::read(&ini, "Shard", 0, 30);
        assert_eq!([14, 15, 29, 30].map(|i| shard.frame(i)), [14, 0, 14, 0]);
        assert_eq!(
            [0, 1, 11, 15, 20, 21, 26, 30].map(|age| shard.image_at(age, 1)),
            [0, 0, 10, 14, 4, 5, 10, 14]
        );
        let wheel = Cycle::read(&ini, "Wheel", 0, 5);
        assert_eq!([0, 3, 4, 6, 7].map(|i| wheel.frame(i)), [0, 3, 1, 3, 3]);
    }

    #[test]
    fn explicit_part_lists_and_fallbacks_resolve_before_art_is_loaded() {
        let rules = Ini::parse(
            b"[General]\nMetallicDebris=Small,Large\n[Hull]\nExplosion=A,B\nExplodes=yes\nMaxDebris=3\n\
              [Carrier]\nDebrisTypes=Wheel,Tire\nDebrisMaximums=2,4\nMaxDebris=5\nDebrisAnims=Plate\n\
              [Scout]\nDebrisAnims=Unknown,Plate\nExplosion=Missing,Visible\nMaxDebris=2\n",
        )
        .unwrap();
        let art = Ini::parse(b"[Plate]\nMinZVel=25\nMaxXYVel=25\nRandomRate=220,600\n").unwrap();
        let profile =
            |id| Art::combat_loss_profile(&rules, &art, id, None, &LossArt::default(), |_| 0);
        let hull = profile("Hull");
        assert_eq!(hull.explosions, 2);
        assert!(hull.force_last);
        assert_eq!(debris_names(&rules, "Hull"), ["Small", "Large"]);
        let carrier = profile("Carrier");
        assert_eq!(carrier.voxel_maximums, [2, 4]);
        assert!(carrier.pieces.iter().all(|p| p.voxel));
        let scout = profile("Scout");
        assert_eq!(scout.explosions, 2);
        assert_eq!(scout.pieces.len(), 2);
        assert_eq!(scout.pieces[1].vertical, (25_000, 3_500));
        assert_eq!(scout.pieces[1].delay, (1, 1));
        assert_eq!(profile("Missing").pieces.len(), 0);
    }

    #[test]
    fn visual_defaults_bind_real_materials_without_forcing_a_fragment() {
        let rules = Ini::parse(
            b"[AudioVisual]\nMetallicDebris=Hull,Panel\n[Tank]\nMaxDebris=2\n\
              [Building]\nDebrisAnim=Sheet\n[Local]\nDebrisAnims=Plate\nDebrisAnim=Sheet\n\
              [Empty]\nDebrisAnims=\n[Disabled]\nDebrisTypes=<none>\n",
        )
        .unwrap();
        let art = Ini::parse(b"[Hull]\nBouncer=yes\n[Panel]\nBouncer=yes\n").unwrap();
        let profile =
            Art::combat_loss_profile(&rules, &art, "Tank", None, &LossArt::default(), |_| 1);
        assert_eq!(debris_names(&rules, "Tank"), ["Hull", "Panel"]);
        assert_eq!(debris_names(&rules, "Building"), ["Sheet"]);
        assert_eq!(debris_names(&rules, "Local"), ["Plate"]);
        assert!(debris_names(&rules, "Empty").is_empty());
        assert!(debris_names(&rules, "Disabled").is_empty());
        assert_eq!(profile.materials.len(), 2);
        assert!(
            profile
                .materials
                .iter()
                .all(|material| !material.stationary)
        );
        assert!(profile.roll(&mut || 0).pieces.is_empty());
        let mut draws = [1, 1].into_iter();
        let loss = profile.roll(&mut || draws.next().unwrap_or(0));
        assert_eq!(loss.pieces.len(), 1);
        assert_eq!(loss.pieces[0].0, 1);
    }

    #[test]
    fn metallic_override_keeps_the_original_slot_boundaries() {
        let raw = "Part,".repeat(30);
        let ini = format!("[AudioVisual]\nMetallicDebris={raw}\n");
        let defaults = Ini::parse(ini.as_bytes()).unwrap();
        let slots = metallic_debris(&defaults);
        assert_eq!(slots.len(), 26);
        assert_eq!(slots.last().unwrap(), "Pa");
        let local = format!("{ini}[General]\nMetallicDebris=Custom\n");
        assert_eq!(
            metallic_debris(&Ini::parse(local.as_bytes()).unwrap()),
            ["Custom"]
        );
        let empty = format!("{ini}[General]\nMetallicDebris=\n");
        assert!(metallic_debris(&Ini::parse(empty.as_bytes()).unwrap()).is_empty());
    }

    #[test]
    fn loss_registry_and_art_bind_before_rolls_without_renumbering() {
        let rules =
            Ini::parse(b"[Animations]\n1=Spark\n2=Smoke\n[Plant]\nExplosion=Late,SPARK,Smoke\n")
                .unwrap();
        let art = Ini::parse(b"[Late]\nRate=60\n[Spark]\nRate=60\n").unwrap();
        let ticks = |profile| {
            let bindings = LossArt::new(profile, &rules, &art);
            let loss = Art::combat_loss_profile(&rules, &art, "Plant", None, &bindings, |_| 8);
            assert_eq!(loss.explosions, 3);
            loss.explosions_ticks
        };
        assert_eq!(ticks("yuri"), [0, 8, 0]);
        assert_eq!(ticks("ra2"), [8, 8, 8]);
    }

    #[test]
    fn structure_bursts_keep_delays_positions_and_simulation_clocks() {
        use rera21_match::battle::debris::BuildingBurst;
        let mut art = Art::bare_beams_host();
        let plan = Plan {
            explosions: vec![None, Some(marker("Blast"))],
            pieces: vec![],
        };
        let burst = BuildingBurst {
            index: 1,
            position: [91, 22, 0],
            animation_id: 12,
            delay: 3,
        };
        let loss = Loss {
            explosion: Some(1),
            bursts: vec![
                BuildingBurst {
                    index: 0,
                    animation_id: 11,
                    ..burst
                },
                burst,
            ],
            ..Loss::default()
        };
        let e = event();
        assert!(art.queue_combat_loss(&plan, e, &loss).is_none());
        assert_eq!(art.effects.victims.len(), 1);
        for (age, visible) in [(0, None), (2, None), (3, Some(0)), (3, Some(0))] {
            art.sync_impact_clocks(|id| (id == 12).then_some(age));
            art.expire_combat_effects(e.tick + 12);
            let shown = &art.effects.victims[0];
            assert_eq!(shown.origin, Some(burst.position));
            assert_eq!(shown.age(e.tick + 12), visible);
        }
        art.sync_impact_clocks(|_| None);
        assert!(art.effects.victims.is_empty());
    }

    #[test]
    fn missing_art_does_not_renumber_flights_and_redraw_never_advances_them() {
        let plan = Plan {
            explosions: vec![None, Some(marker("Blast"))],
            pieces: vec![
                None,
                Some(Rc::new(Part {
                    body: Body::Voxel("Wheel".to_owned()),
                })),
            ],
        };
        let mut art = Art::bare_beams_host();
        let e = event();
        let loss = Loss {
            pieces: vec![(0, Motion::default()), (1, Motion::default())],
            explosion: Some(1),
            first_piece_id: 31,
            ..Loss::default()
        };
        let blast = art.queue_combat_loss(&plan, e, &loss).unwrap();
        assert_eq!(blast.name, "Blast");
        assert_eq!(art.effects.debris.flying.len(), 1);
        for age in [0, 1, 1, 5] {
            let sample = FragmentSample {
                stationary: false,
                age,
                position: [2048, 2048, 30],
                floor: 0,
                delay: 1,
                angle: 0,
            };
            art.sync_fragments(|id| {
                assert_eq!(id, 32);
                Some(sample)
            });
            let piece = &art.effects.debris.flying[0];
            assert_eq!(piece.event.tick, e.tick);
            assert_eq!(piece.sample, Some(sample));
        }
        art.sync_fragments(|_| None);
        assert!(art.effects.debris.flying.is_empty());
    }

    #[test]
    fn a_building_blast_uses_the_simulated_center_once_and_expires_on_its_clock() {
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let e = CombatVisual {
            footprint: (3, 2),
            kind: CombatVisualKind::BuildingDeath,
            ..event()
        };
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        art.effects.victims.push(super::super::Playing {
            event: e,
            clip: marker("Blast"),
            origin: Some([9 * 256, 8 * 256 + 128, 0]),
            animation_id: 8,
            animation_age: 0,
            interval: 1,
            delay: 0,
        });
        for _ in 0..2 {
            art.reset_effect_report();
            art.sync_impact_clocks(|id| (id == 8).then_some(0));
            art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), e.tick));
            assert_eq!(art.effect_report(), [(41, "Blast", 0, 571, 742)]);
        }
        art.sync_impact_clocks(|_| None);
        art.reset_effect_report();
        art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), e.tick + 1));
        assert!(art.effect_report().is_empty());
    }

    #[test]
    fn death_blast_under_hull_but_incoming_contact_over_both() {
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let e = event();
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let green = [0, 255, 0, 255];
        art.effects.victims.push(super::super::Playing {
            event: e,
            clip: colored_marker("Hull", blue),
            origin: Some([0; 3]),
            animation_id: 8,
            animation_age: 0,
            interval: 1,
            delay: 0,
        });
        // The incoming impact record opens before its damage triggers the other two.
        for (clock, name, color) in [(9, "Incoming", red), (7, "Payload", green)] {
            art.note_debris_animation(
                e.target,
                (0, 0),
                (e.x, e.y, 0),
                e.tick,
                clock,
                &colored_marker(name, color),
            );
        }
        for (last, top) in [(9, red), (8, blue), (8, blue), (7, green)] {
            art.sync_impact_clocks(|id| (id <= last).then_some(0));
            art.reset_effect_report();
            art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), e.tick));
            let pixel = (480 * canvas.w + 556) * 4;
            assert_eq!(canvas.pixels[pixel..pixel + 4], top);
            let drawn = art.effect_report();
            let names: Vec<_> = drawn.iter().map(|row| row.1).collect();
            assert_eq!(names, ["Payload", "Hull", "Incoming"][..last as usize - 6]);
        }
    }

    #[test]
    fn hull_and_contact_share_the_subcell_and_follow_their_own_clocks() {
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let e = CombatVisual {
            x: 52,
            y: 68,
            ..event()
        };
        let land = test_terrain_with_map(80, 80, [0, 0, 80, 80], vec![(52, 68, 2, 13)]);
        let mut canvas = Canvas::new();
        art.effects.victims.push(super::super::Playing {
            event: e,
            clip: marker("Hull"),
            origin: Some([13418, 17408, 208]),
            animation_id: 8,
            animation_age: 0,
            interval: 1,
            delay: 0,
        });
        art.note_debris_animation(
            e.target,
            (-467, 1776),
            (e.x, e.y, 2),
            e.tick,
            9,
            &marker("Contact"),
        );
        for (age, expected) in [(0, 2), (0, 2), (1, 1), (2, 0)] {
            let tick = e.tick + age;
            art.sync_impact_clocks(|id| (age == 0 || (age == 1 && id == 8)).then_some(0));
            art.expire_combat_effects(tick);
            art.reset_effect_report();
            art.paint_combat(&mut canvas, &View::unlit(&land, (-420, 1980), tick));
            let report = art.effect_report();
            assert_eq!(report.len(), expected);
            if expected > 0 {
                assert_eq!(report[0].1, "Hull");
                assert_eq!((report[0].3, report[0].4), (509, 276));
            }
            if expected == 2 {
                assert_eq!(report[1].1, "Contact");
                assert_eq!(report[0].3, report[1].3);
                assert_eq!(report[0].4, report[1].4);
            }
        }
    }

    #[test]
    fn airborne_sprite_and_shadow_use_independent_vertical_rounding() {
        let origin = (-390, 1815);
        // Two fragments first moved after the loss, the last one during it.
        for (vx, vy, vz, age, dx, dy, shadow) in [
            (-2, -10, 30, 23, 22, -65, -17),
            (-18, 9, 27, 23, -72, -51, -13),
            (-3, -18, 39, 24, 43, -109, -31),
        ] {
            let m = Motion {
                z: 30 * SCALE,
                vx: vx * SCALE,
                vy: vy * SCALE,
                vz: vz * SCALE,
                ..Motion::default()
            };
            let mut flight = Flight::new(m, 55 * 256, 68 * 256, 208);
            for _ in 0..age {
                flight.step();
            }
            let (wx, wy, z) = flight.position();
            let (x, y) = project([wx, wy, z]);
            assert_eq!((x - origin.0, y - origin.1), (dx, dy));
            assert_eq!(y + lift(z - 208) - origin.1, shadow);
        }
    }

    #[test]
    fn a_batched_trail_and_landing_are_visible_only_while_their_clocks_live() {
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let e = event();
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![]);
        let mut canvas = Canvas::new();
        for (offset, id, name) in [(2, 1, "Trail"), (4, 2, "Trail"), (6, 3, "Landing")] {
            art.note_debris_animation(
                e.target,
                (0, 210),
                (8, 8, 2),
                e.tick + offset,
                id,
                &marker(name),
            );
        }
        art.sync_impact_clocks(|id| (id == 3).then_some(0));
        for _ in 0..2 {
            art.reset_effect_report();
            art.paint_ground_contacts(&mut canvas, &View::unlit(&land, (0, 0), e.tick + 6));
            assert_eq!(art.effect_report(), vec![(41, "Landing", 0, 556, 690)]);
        }
        art.sync_impact_clocks(|_| None);
        art.reset_effect_report();
        art.paint_ground_contacts(&mut canvas, &View::unlit(&land, (0, 0), e.tick + 7));
        assert!(art.effect_report().is_empty());
    }

    #[test]
    #[ignore = "requires RERA21_GAME_ROOT with the player's mounted game data"]
    fn mounted_tank_loss_uses_an_explosion_and_real_debris_frames() {
        check_tank_debris("yuri");
    }

    #[test]
    #[ignore = "requires RERA21_GAME_ROOT with the player's mounted RA2 data"]
    fn mounted_ra2_tank_debris() {
        check_tank_debris("ra2");
    }

    fn check_tank_debris(profile: &str) {
        let root = std::env::var_os("RERA21_GAME_ROOT").expect("set RERA21_GAME_ROOT");
        let lib = Library::open(&[root.into()], profile).unwrap();
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        art.rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
        art.art_ini = crate::art::load_ini_chain(&lib, lib.art_ini_names());
        let plan = art.loss_plan(&lib, "MTNK");
        let profile = Art::combat_loss_profile(
            &art.rules,
            &art.art_ini,
            "MTNK",
            None,
            &LossArt::default(),
            |_| 1,
        );
        assert_eq!(profile.max, 2);
        // The stock list fills the General field. Its final partial name keeps a
        // simulation slot, even though there is no corresponding image.
        let slots = [
            "DBRIS1LG", "DBRIS2LG", "DBRIS3LG", "DBRIS4LG", "DBRIS5LG", "DBRIS6LG", "DBRIS7LG",
            "DBRIS8LG", "DBRIS9LG", "DBRS10LG", "DBRIS1SM", "DBRIS2SM", "DBRIS3SM", "DBRIS4SM",
            "D",
        ];
        assert_eq!(debris_names(&art.rules, "MTNK"), slots);
        assert_eq!(profile.materials.len(), slots.len());
        for (material, piece) in profile.materials.iter().zip(&plan.pieces) {
            assert_eq!(material.stationary, piece.is_none());
        }
        assert_eq!(profile.explosions_ticks.len(), 5);
        assert_eq!(plan.explosions.len(), 5);
        assert_eq!(plan.pieces.len(), slots.len());
        for (piece, name) in plan.pieces.iter().zip(slots) {
            if name == "D" {
                assert!(piece.is_none());
            } else {
                let Body::Frames(clip, ..) = &piece.as_ref().unwrap().body else {
                    panic!("expected sheet for {name}");
                };
                assert!(clip.name.eq_ignore_ascii_case(name));
            }
        }
        assert!(matches!(
            art.fragment_art(&lib, "TIRE").unwrap().body,
            Body::Voxel(_)
        ));
        let e = event();
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        let now = e.tick + 2;
        let mut expected = Vec::new();
        let mut samples = HashMap::new();
        let mut visible = 0;
        for target in 1..=16 {
            let mut rng = Random::from_seed(target);
            let mut loss = profile.roll(&mut || rng.next_u32());
            loss.first_piece_id = u64::from(target) * 2;
            loss.origin = [2048, 2048, 0];
            art.note_combat_effect(
                &lib,
                CombatVisual { target, ..e },
                Some("MTNK"),
                Some(&loss),
                Some(&land),
            );
            for (slot, &(index, motion)) in loss.pieces.iter().enumerate() {
                let mut f = Flight::new(motion, 2048, 2048, 0);
                f.step();
                let (x, y, z) = f.position();
                let position = [x, y, z];
                samples.insert(
                    loss.first_piece_id + slot as u64,
                    FragmentSample {
                        stationary: false,
                        age: 1,
                        delay: f.delay,
                        angle: f.angle,
                        position,
                        floor: 0,
                    },
                );
                visible += usize::from(slots[index] != "D");
                let m = profile.materials[index];
                if m.trailer.name[0] != 0 && now.is_multiple_of(m.interval) {
                    art.note_fragment_effect(
                        &lib,
                        &land,
                        FragmentEffect {
                            target,
                            tick: now,
                            position,
                            animation_id: 0,
                            name: m.trailer.name,
                            on_ground: false,
                        },
                    );
                    expected.push((target, m.trailer.name));
                }
            }
        }
        art.sync_fragments(|id| samples.get(&id).copied());
        let n = art.effects.debris.flying.len();
        assert!((1..=16).contains(&n));
        assert_eq!(visible, n);
        art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), now));
        let report = art.effect_report();
        let (blasts, trails) = report.split_at(16);
        for (target, &(id, name, ..)) in (1..=16).zip(blasts) {
            assert_eq!(id, target);
            assert!(
                plan.explosions
                    .iter()
                    .flatten()
                    .any(|clip| clip.name == name)
            );
        }
        assert!(!expected.is_empty());
        assert_eq!(expected.len(), trails.len());
        for (&(id, name, ..), (target, raw)) in trails.iter().zip(expected) {
            assert_eq!(id, target);
            assert!(
                name.eq_ignore_ascii_case(
                    std::str::from_utf8(&raw)
                        .unwrap()
                        .trim_end_matches(char::from(0))
                )
            );
        }
        art.reset_effect_report();
        // The pass of units lost in the air leaves these pieces to the later one.
        art.paint_debris(&mut canvas, &lib, (0, 0), true);
        assert!(art.effect_report().is_empty());
        art.paint_debris(&mut canvas, &lib, (0, 0), false);
        let report = art.effect_report();
        assert_eq!(report.len(), n);
        for (piece, &(id, name, ..)) in art.effects.debris.flying.iter().zip(&report) {
            let Body::Frames(clip, ..) = &piece.part.body else {
                panic!("expected an animated sheet fragment");
            };
            assert_eq!((id, name), (piece.event.target, clip.name.as_str()));
        }
    }
}
