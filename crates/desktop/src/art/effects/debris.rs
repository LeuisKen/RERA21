//! Vehicle destruction is a combat event, independent of the last hit.
//! Keep the explosion and any thrown parts on the simulation timeline.
use super::{Art, Canvas, Clip, CombatVisual, Image, Ini, Library, Terrain, flag_yes, paint};
use crate::art::{KIND_VEHICLE, SpritePose, in_type_list};
use crate::terrain::{SURFACE_VOID, SURFACE_WATER};
use rera21_match::battle::Random;
use rera21_match::battle::debris::{Launch, Loss, Motion, Profile, SCALE};
use std::{cell::OnceCell, collections::HashMap, rc::Rc};

#[derive(Default)]
pub(super) struct Debris {
    plans: HashMap<String, Rc<Plan>>,
    parts: HashMap<String, Option<Rc<Part>>>,
    flying: Vec<Fragment>,
    advanced: Option<u32>,
}

struct Plan {
    profile: Profile,
    explosions: Vec<Option<Rc<Clip>>>,
    pieces: Vec<Option<Rc<Part>>>,
}

enum Body {
    Frames(Rc<Clip>, Cycle, Vec<OnceCell<Image>>),
    Voxel(String),
}

/// A sheet may include extra images beyond the end of the tumbling cycle.
struct Cycle {
    start: u64,
    end: u64,
    count: i32,
}

impl Cycle {
    fn image_at(&self, age: u32, delay: u32) -> usize {
        // The first motion update leaves the image at its initial stage.
        self.frame(u64::from(age.saturating_sub(1) / delay.max(1)))
    }

    fn read(ini: &Ini, name: &str, first: usize, len: usize) -> Self {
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

    fn frame(&self, step: u64) -> usize {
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
    elasticity: i32,
    duration: u32,
    trailer: Option<Rc<Clip>>,
    interval: u32,
    expire: Option<Rc<Clip>>,
    splash: Option<Rc<Clip>>,
}

struct Fragment {
    part: Rc<Part>,
    event: CombatVisual,
    first_visit: bool,
    age: u32,
    ground: i32,
    motion: Motion,
}

fn launch_plane(land: &Terrain, e: CombatVisual) -> i32 {
    (i32::from(land.z_at(e.x, e.y)) + i32::from(e.deck)) * 104 + land.rise(e.x, e.y, 0, 0)
}

// An animation's vertical transform rounds independently of the map plane.
// The high-altitude correction starts at the seventh terrain level.
fn lift(z: i32) -> i32 {
    (f64::from(z) * 0.143_503_600_826_600_85 + 0.5) as i32 + i32::from(z >= 7 * 104)
}

fn project(origin: (i32, i32), m: &Motion, base: i32, z: i32) -> (i32, i32) {
    let x = m.x.div_euclid(SCALE);
    let y = m.y.div_euclid(SCALE);
    // Truncate the complete signed X coordinate. Y is a positive map row,
    // so a negative fractional displacement must round down, not toward zero.
    (
        (origin.0 * 256 + (x - y) * 30) / 256,
        origin.1 + ((x + y) * 15).div_euclid(256) + (base * 15 + 52) / 104
            - lift(base + z.div_euclid(SCALE)),
    )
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
    for (section, key) in [
        (tid, "DebrisTypes"),
        (tid, "DebrisAnims"),
        ("General", "MetallicDebris"),
    ] {
        let entries = list(rules, section, key);
        if !entries.is_empty() {
            return entries;
        }
    }
    Vec::new()
}

impl Art {
    /// Build the simulation table without loading or filtering any artwork.
    pub(crate) fn vehicle_loss_profile(rules: &Ini, art_ini: &Ini, tid: &str) -> Profile {
        let min = number(rules, tid, "MinDebris", 0.) as u32;
        let max = (number(rules, tid, "MaxDebris", 0.) as u32).max(min);
        let mut profile = Profile {
            min,
            max,
            explosions: names(rules.get(tid, "Explosion")).count(),
            force_last: flag_yes(rules.get(tid, "Explodes"))
                && number(rules, tid, "Ammo", -1.) != 0.,
            ..Profile::default()
        };
        if max == 0 {
            return profile;
        }
        let voxel = names(rules.get(tid, "DebrisTypes")).next().is_some();
        let table = if voxel { rules } else { art_ini };
        profile.pieces = debris_names(rules, tid)
            .iter()
            .map(|name| launch(table, name, voxel))
            .collect();
        if voxel {
            let mut limits = rules
                .get(tid, "DebrisMaximums")
                .unwrap_or_default()
                .split(',');
            profile.voxel_maximums = (0..profile.pieces.len())
                .map(|_| {
                    limits
                        .next()
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(0)
                })
                .collect();
        }
        profile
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
        let ini = if voxel { &self.rules } else { &self.art_ini };
        let interval = number(ini, name, "TrailerSeperation", 1.) as u32;
        let trailer = names(ini.get(name, "TrailerAnim"))
            .next()
            .map(str::to_owned);
        let expire = names(ini.get(name, "ExpireAnim")).next().map(str::to_owned);
        let splash = names(self.rules.get("CombatDamage", "SplashList"))
            .next()
            .map(str::to_owned);
        Some(Part {
            body,
            elasticity: quantity(ini, name, "Elasticity", 0.8).clamp(0, SCALE),
            duration: number(ini, name, "Duration", 0.) as u32,
            trailer: trailer.and_then(|s| self.clip(lib, &s)),
            interval: interval.max(1),
            expire: expire.and_then(|s| self.clip(lib, &s)),
            splash: splash.and_then(|s| self.clip(lib, &s)),
        })
    }

    fn vehicle_plan(&mut self, lib: &Library, tid: &str) -> Rc<Plan> {
        if let Some(plan) = self.effects.debris.plans.get(tid) {
            return Rc::clone(plan);
        }
        let profile = Self::vehicle_loss_profile(&self.rules, &self.art_ini, tid);
        let explosions = list(&self.rules, tid, "Explosion")
            .iter()
            .map(|name| self.clip(lib, name))
            .collect();
        let pieces = if profile.pieces.is_empty() {
            Vec::new()
        } else {
            debris_names(&self.rules, tid)
                .iter()
                .map(|name| self.fragment_art(lib, name))
                .collect()
        };
        let plan = Rc::new(Plan {
            profile,
            explosions,
            pieces,
        });
        self.effects
            .debris
            .plans
            .insert(tid.to_owned(), Rc::clone(&plan));
        plan
    }

    pub(super) fn vehicle_loss(
        &mut self,
        lib: &Library,
        event: CombatVisual,
        tid: &str,
    ) -> Option<Rc<Clip>> {
        let plan = self.vehicle_plan(lib, tid);
        // Callers with a recorded loss use vehicle_loss_prepared directly.
        let mut rng = Random::from_seed(rera21_match::battle::loss_seed(event.target, event.tick));
        let loss = plan.profile.roll(&mut || rng.next_u32());
        self.queue_vehicle_loss(&plan, event, &loss)
    }

    pub(super) fn vehicle_loss_prepared(
        &mut self,
        lib: &Library,
        event: CombatVisual,
        tid: &str,
        loss: &Loss,
    ) -> Option<Rc<Clip>> {
        let plan = self.vehicle_plan(lib, tid);
        self.queue_vehicle_loss(&plan, event, loss)
    }

    fn queue_vehicle_loss(
        &mut self,
        plan: &Plan,
        event: CombatVisual,
        loss: &Loss,
    ) -> Option<Rc<Clip>> {
        let debris = &mut self.effects.debris;
        // Present the entire loss together on the next frame. Use the actual
        // queue position even if a preceding fragment's artwork is missing.
        let event = CombatVisual {
            tick: event.tick.saturating_add(1),
            ..event
        };
        for (slot, &(index, motion)) in loss.pieces.iter().enumerate() {
            let Some(Some(part)) = plan.pieces.get(index) else {
                continue;
            };
            debris.flying.push(Fragment {
                part: Rc::clone(part),
                event,
                first_visit: slot >= loss.deferred_pieces,
                age: 0,
                ground: 0,
                motion,
            });
            debris.advanced = None;
        }
        loss.explosion.and_then(|i| plan.explosions.get(i)?.clone())
    }

    pub(crate) fn advance_debris(&mut self, land: &Terrain, now: u32) {
        let debris = &mut self.effects.debris;
        if debris.flying.is_empty() || debris.advanced == Some(now) {
            return;
        }
        debris.advanced = Some(now);
        let mut flying = std::mem::take(&mut debris.flying);
        flying.retain_mut(|piece| piece.advance(self, land, now));
        self.effects.debris.flying = flying;
    }

    pub(crate) fn paint_debris(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        land: &Terrain,
        cam: (i32, i32),
    ) {
        let flying = std::mem::take(&mut self.effects.debris.flying);
        let now = self.effects.debris.advanced;
        for piece in &flying {
            let e = piece.event;
            if now.is_none_or(|tick| tick < e.tick) {
                continue;
            }
            let origin = land.world_lifted(e.x, e.y, e.deck);
            // Sprite fragments are created at the source, ten leptons below
            // the bounce origin. Their first movement replaces this coordinate.
            let z = if piece.age == 0 && matches!(piece.part.body, Body::Frames(..)) {
                piece.motion.z - 10 * SCALE
            } else {
                piece.motion.z
            };
            let pos = project(origin, &piece.motion, launch_plane(land, e), z);
            let (x, y) = (556 + pos.0 - cam.0, 480 + pos.1 - cam.1);
            match &piece.part.body {
                Body::Frames(clip, cycle, shadows) => {
                    let i = cycle.image_at(piece.age, piece.motion.delay);
                    let shadow_y = y + lift(z.div_euclid(SCALE) - piece.ground / SCALE);
                    let [l, t, r, b] = clip.bounds[i];
                    if x + l >= 1112
                        || x + r <= 0
                        || y.min(shadow_y) + t >= 960
                        || y.max(shadow_y) + b <= 0
                    {
                        continue;
                    }
                    if let Some(cel) = clip.frames[i].get_or_init(|| clip.decode(i)) {
                        let shadow = shadows[i].get_or_init(|| {
                            let mut pixels = vec![0; cel.image.pixels.len()];
                            for (dst, src) in pixels
                                .chunks_exact_mut(4)
                                .zip(cel.image.pixels.chunks_exact(4))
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
                        side: e.side,
                        facing: 0,
                        frame: 0,
                        turret_yaw32: None,
                        chassis_yaw32: Some((piece.motion.angle * 32 / SCALE) as u16),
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

impl Fragment {
    fn advance(&mut self, art: &mut Art, land: &Terrain, now: u32) -> bool {
        let e = self.event;
        let origin = land.world_lifted(e.x, e.y, e.deck);
        let launch_height = launch_plane(land, e);
        let config = &self.part;
        let Some(elapsed) = now.checked_sub(e.tick) else {
            return true;
        };
        let initial = u32::from(self.first_visit);
        while self.age < elapsed.saturating_add(initial) {
            self.age += 1;
            let tick = e.tick + (self.age - initial);
            let expired = config.duration != 0 && self.age > config.duration;
            let m = &mut self.motion;
            if !expired {
                m.step();
            }
            let offset = |v: i32| {
                let l = v.div_euclid(SCALE) + 128;
                (l.div_euclid(256), l.rem_euclid(256) - 128)
            };
            let (dx, sub_x) = offset(m.x);
            let (dy, sub_y) = offset(m.y);
            let x = e.x.saturating_add(dx);
            let y = e.y.saturating_add(dy);
            let surface = land.surface(x, y);
            if surface == SURFACE_VOID {
                return false;
            }
            let deck = if (x, y) == (e.x, e.y) { e.deck } else { 0 };
            let terrain = land.z_at(x, y);
            let level = i32::from(terrain) + i32::from(deck);
            let ground = (level * 104 + land.rise(x, y, sub_x, sub_y) - launch_height) * SCALE;
            self.ground = ground;
            let wet = surface == SURFACE_WATER && deck == 0;
            if expired || m.z < ground {
                if !expired {
                    m.z = ground;
                }
                if !expired
                    && !wet
                    && config.elasticity > 0
                    && (config.duration != 0 || config.elasticity < SCALE)
                {
                    let attenuate = |v: i32| {
                        (i64::from(v) * i64::from(config.elasticity) / i64::from(SCALE)) as i32
                    };
                    m.vx = attenuate(m.vx);
                    m.vy = attenuate(m.vy);
                    m.vz = attenuate(m.vz).saturating_neg();
                    m.spin = -m.spin;
                    let v = [m.vx, m.vy, m.vz].map(|v| i64::from(v / SCALE));
                    // The speed's integer part must be at least three for a rebound.
                    if v.iter().map(|v| v * v).sum::<i64>() >= 9 {
                        continue;
                    }
                }
                let clip = if wet {
                    &self.part.splash
                } else {
                    &self.part.expire
                };
                if let Some(clip) = clip {
                    art.note_debris_animation(
                        e.target,
                        project(origin, m, launch_height, m.z),
                        (x, y, terrain),
                        tick,
                        clip,
                    );
                }
                return false;
            }
            if tick % self.part.interval == 0 {
                if let Some(clip) = &self.part.trailer {
                    art.note_debris_animation(
                        e.target,
                        project(origin, m, launch_height, m.z),
                        (x, y, terrain),
                        tick,
                        clip,
                    );
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::effects::Cel;
    use crate::terrain::test_terrain_with_map;
    use rera21_assets::pal::Palette;
    use rera21_match::battle::CombatVisualKind;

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
        Rc::new(Clip {
            full_light: true,
            name: name.to_owned(),
            bytes: Vec::new(),
            palette: Palette::parse(&[0; 768]).unwrap(),
            team: None,
            first: 0,
            rate: 900,
            opacity: Some(255),
            bounds: vec![[0, 0, 1, 1]],
            frames: vec![OnceCell::from(Some(Cel {
                dx: 0,
                dy: 0,
                image: Image::new(1, 1, vec![255; 4]),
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
        let profile = |id| Art::vehicle_loss_profile(&rules, &art, id);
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
    fn prepared_indices_keep_missing_art_slots_and_wait_for_the_first_update() {
        let plan = Plan {
            profile: Profile::default(),
            explosions: vec![None, Some(marker("Blast"))],
            pieces: vec![
                None,
                Some(Rc::new(Part {
                    body: Body::Voxel("Wheel".to_owned()),
                    elasticity: 0,
                    duration: 0,
                    trailer: None,
                    interval: 1,
                    expire: None,
                    splash: None,
                })),
            ],
        };
        let mut art = Art::bare_beams_host();
        let e = event();
        let launch = Motion {
            z: 30 * SCALE,
            vx: -2 * SCALE,
            vy: -10 * SCALE,
            vz: 30 * SCALE,
            delay: 1,
            ..Motion::default()
        };
        let loss = Loss {
            pieces: vec![(0, Motion::default()), (1, launch)],
            explosion: Some(1),
            deferred_pieces: 2,
            deferred_explosion: false,
        };
        let blast = art.queue_vehicle_loss(&plan, e, &loss).unwrap();
        assert_eq!(blast.name, "Blast");
        assert_eq!(art.effects.debris.flying.len(), 1);
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        for tick in [e.tick, e.tick + 1] {
            art.advance_debris(&land, tick);
            let f = &art.effects.debris.flying[0];
            assert_eq!(f.event.tick, e.tick + 1);
            assert_eq!(f.age, 0);
            assert_eq!(f.motion, launch);
        }
        for _ in 0..2 {
            art.advance_debris(&land, e.tick + 2);
            let f = &art.effects.debris.flying[0];
            assert_eq!(f.age, 1);
            assert_eq!(
                (f.motion.x, f.motion.y, f.motion.z),
                (-2_000, -10_000, 58_600)
            );
        }
        assert_eq!(loss.pieces[1].1, launch);

        // The missing piece still occupies the deferred slot. Both the
        // initial step and a subsequent catch-up must happen exactly once.
        let mut art = Art::bare_beams_host();
        let loss = Loss {
            deferred_pieces: 1,
            ..loss
        };
        art.queue_vehicle_loss(&plan, e, &loss).unwrap();
        art.advance_debris(&land, e.tick);
        assert_eq!(art.effects.debris.flying[0].age, 0);
        for _ in 0..2 {
            art.advance_debris(&land, e.tick + 1);
            assert_eq!(art.effects.debris.flying[0].age, 1);
        }
        art.advance_debris(&land, e.tick + 5);
        let f = &art.effects.debris.flying[0];
        assert_eq!((f.age, f.motion.x, f.motion.y), (5, -10_000, -50_000));
    }

    #[test]
    fn vehicle_blast_is_below_contact_and_a_deferred_first_frame_survives_expiry() {
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let e = event();
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        art.effects.vehicle_blasts.push(super::super::Playing {
            event: e,
            clip: marker("Hull"),
            hold_first: true,
        });
        art.note_debris_animation(
            e.target,
            land.world(e.x, e.y),
            (e.x, e.y, 0),
            e.tick,
            &marker("Contact"),
        );
        for (age, expected) in [(0, 2), (0, 2), (1, 1), (2, 0)] {
            let tick = e.tick + age;
            art.expire_combat_effects(tick);
            art.reset_effect_report();
            art.paint_combat(&mut canvas, &land, (0, 0), tick, Default::default());
            let report = art.effect_report();
            assert_eq!(report.len(), expected);
            if expected > 0 {
                assert_eq!(report[0].1, "Hull");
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
            let mut m = Motion {
                z: 30 * SCALE,
                vx: vx * SCALE,
                vy: vy * SCALE,
                vz: vz * SCALE,
                ..Motion::default()
            };
            for _ in 0..age {
                m.step();
            }
            let (x, y) = project(origin, &m, 208, m.z);
            assert_eq!((x - origin.0, y - origin.1), (dx, dy));
            assert_eq!(y + lift(m.z / SCALE) - origin.1, shadow);
        }
    }

    #[test]
    fn batched_flight_emits_each_trail_once_and_expires_at_ground_contact() {
        let ini = Ini::parse(b"[Shard]\nMinZVel=3\nMaxZVel=3\nElasticity=0\n").unwrap();
        let config = launch(&ini, "Shard", true);
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 2, 13)]);
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let e = event();
        let make = || Fragment {
            part: Rc::new(Part {
                body: Body::Voxel("Wheel".to_owned()),
                elasticity: 0,
                duration: 0,
                trailer: Some(marker("Trail")),
                interval: 2,
                expire: Some(marker("Landing")),
                splash: None,
            }),
            event: e,
            motion: config.start(&mut || 15),
            first_visit: false,
            age: 0,
            ground: 0,
        };
        let mut single = make();
        let mut other = Art::bare_beams_host();
        for age in 1..=4 {
            assert!(single.advance(&mut other, &land, e.tick + age));
        }
        art.effects.debris.flying.push(make());
        let mut canvas = Canvas::new();
        for _ in 0..2 {
            art.advance_debris(&land, e.tick + 4);
            assert_eq!(art.effects.debris.flying[0].motion, single.motion);
            art.reset_effect_report();
            art.paint_impacts(&mut canvas, (0, 0), e.tick + 4, Default::default());
            assert_eq!(art.effect_report().len(), 1);
            assert!(art.drew_effect("Trail", 0));
        }
        art.advance_debris(&land, e.tick + 6);
        assert!(art.effects.debris.flying.is_empty());
        art.reset_effect_report();
        art.paint_impacts(&mut canvas, (0, 0), e.tick + 6, Default::default());
        assert_eq!(art.effect_report(), vec![(41, "Landing", 0, 556, 690)]);
        art.reset_effect_report();
        art.paint_impacts(&mut canvas, (0, 0), e.tick + 7, Default::default());
        assert!(art.effect_report().is_empty());
    }

    #[test]
    #[ignore = "requires RERA21_GAME_ROOT with the player's mounted game data"]
    fn mounted_tank_loss_uses_an_explosion_and_real_debris_frames() {
        let root = std::env::var_os("RERA21_GAME_ROOT").expect("set RERA21_GAME_ROOT");
        let lib = Library::open(&[root.into()], "yuri").unwrap();
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        art.rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
        art.art_ini = crate::art::load_ini_chain(&lib, lib.art_ini_names());
        let plan = art.vehicle_plan(&lib, "MTNK");
        assert_eq!(plan.profile.max, 2);
        assert_eq!(plan.explosions.len(), 5);
        assert_eq!(plan.pieces.len(), 20);
        assert!(matches!(
            art.fragment_art(&lib, "TIRE").unwrap().body,
            Body::Voxel(_)
        ));
        let e = event();
        let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        for target in 1..=16 {
            art.note_combat(&lib, CombatVisual { target, ..e }, Some("MTNK"));
        }
        let n = art.effects.debris.flying.len();
        assert!((1..=16).contains(&n));
        let now = e.tick + 2;
        art.advance_debris(&land, now);
        art.paint_combat(&mut canvas, &land, (0, 0), now, Default::default());
        // Hull explosions precede trails emitted during the same advance.
        // Account for both by target and clip, not just total draw count.
        let report = art.effect_report();
        let (blasts, trails) = report.split_at(16);
        for (target, &(id, name, ..)) in (1..=16).zip(blasts) {
            assert_eq!(id, target);
            assert!(plan.explosions.iter().flatten().any(|clip| clip.name == name));
        }
        let flying = &art.effects.debris.flying;
        assert_eq!(flying.len(), n);
        let mut expected = Vec::new();
        for piece in flying {
            // Standalone losses have no in-progress projectile pass. Their
            // first visit is the step after insertion.
            assert_eq!(piece.age, 1);
            if let Some(trailer) = &piece.part.trailer {
                if now % piece.part.interval == 0 {
                    expected.push((piece.event.target, trailer.name.as_str()));
                }
            }
        }
        assert!(!expected.is_empty());
        assert_eq!(trails.iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(), expected);
        art.reset_effect_report();
        art.paint_debris(&mut canvas, &lib, &land, (0, 0));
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
