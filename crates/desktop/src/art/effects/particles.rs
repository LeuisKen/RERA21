//! Damage emitters and projectile trails use simulation time. Once released,
//! particles stay at their world positions independently of the source unit.
use super::{Art, Canvas, Clip, Ini, Library, Terrain, flag_yes, paint};
use crate::art::{KIND_BUILDING, KIND_VEHICLE, beam_world3_to_iso, parse_fire_flh};
use rera21_match::battle::{BattleSession, UnitDto};
use std::{collections::HashMap, f64::consts::FRAC_1_SQRT_2, rc::Rc, str::FromStr};

#[derive(Default)]
pub(super) struct Clouds {
    plans: HashMap<String, Option<DamagePlan>>,
    refinery: Vec<SmokeSheet>,
    sources: HashMap<String, Option<Rc<Source>>>,
    emitters: HashMap<u32, Emitter>,
    puffs: Vec<Puff>,
    surface_puffs: Vec<Puff>,
    sparks: Vec<Spark>,
    levels: Option<(f64, f64)>,
    tick: Option<u32>,
}

// A map generally has one or two distinct refinery smoke sheets. Cache
// misses too. The same file may have a different blend as a damage effect.
struct SmokeSheet {
    name: String,
    opacity: u8,
    clip: Option<Rc<Clip>>,
}

fn with_opacity(clip: Rc<Clip>, opacity: u8) -> Rc<Clip> {
    if clip.opacity == Some(opacity) {
        return clip;
    }
    Rc::new(Clip {
        running_frames: 0,
        full_light: clip.full_light,
        above_fog: clip.above_fog,
        name: clip.name.clone(),
        bounds: clip.bounds.clone(),
        bytes: clip.bytes.clone(),
        palette: clip.palette.clone(),
        first: clip.first,
        rate: clip.rate,
        normalized: clip.normalized,
        opacity: Some(opacity),
        frames: (0..clip.frames.len()).map(|_| Default::default()).collect(),
    })
}

fn smoke_cell((x, y): (i32, i32), [dx, dy, _]: [i32; 3]) -> (i32, i32) {
    (x + dx.saturating_add(128).div_euclid(256), y + dy.saturating_add(128).div_euclid(256))
}

struct DamagePlan {
    strength: i32,
    offset: (i32, i32),
    smoke: Vec<Rc<Source>>,
    sparks: Vec<Rc<SparkStyle>>,
}

struct Emitter {
    hp: i32,
    seen: u32,
    started: u32,
    band: Option<usize>,
}

struct Source {
    surface: bool,
    clip: Rc<Clip>,
    // Direct projectile trailers use the animation clock. A particle's state
    // clock replaces the animation rate and must not multiply it a second time.
    state: Option<Smoke>,
}

struct Smoke {
    damaging: bool,
    life: u32,
    interval: u32,
    cap: u32,
    radius: f64,
    advance: u32,
    states: u32,
    velocity: f64,
    deceleration: f64,
}

#[derive(Clone, Copy)]
enum Anchor {
    Projected(i32, i32),
    Cell(i32, i32),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Plume {
    Trail,
    Damaged,
    Critical,
}

struct Puff {
    anchor: Anchor,
    offset: (i32, i32),
    source: Rc<Source>,
    owner: u32,
    born: u32,
    plume: Plume,
}

struct SparkStyle {
    damaging: bool,
    colors: Vec<[u8; 3]>,
    speed: f64,
    life: u32,
    count: u16,
    duration: u16,
    chance: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    range: f64,
    gravity: f64,
}

struct Spark {
    anchor: Anchor,
    offset: (i32, i32),
    style: Rc<SparkStyle>,
    velocity: (f64, f64, f64),
    born: u32,
}

impl Spark {
    fn height(&self, age: u32) -> f64 {
        let t = f64::from(age);
        t * (self.velocity.2 - 0.5 * self.style.gravity * t)
    }
}

fn number<T: FromStr>(rules: &Ini, section: &str, key: &str, fallback: T) -> T {
    rules
        .get(section, key)
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(fallback)
}

fn ratio(value: Option<&str>, fallback: f64) -> f64 {
    let Some(value) = value.map(str::trim) else {
        return fallback;
    };
    let (value, scale) = value.strip_suffix('%').map_or((value, 1.), |n| (n, 100.));
    value
        .trim()
        .parse::<f64>()
        .ok()
        .map(|n| n / scale)
        .filter(|n| (0.0..=1.0).contains(n))
        .unwrap_or(fallback)
}

fn project(x: f64, y: f64, z: f64) -> (i32, i32) {
    beam_world3_to_iso(x, z * FRAC_1_SQRT_2, y)
}

impl Anchor {
    fn damage(unit: &UnitDto, session: Option<&BattleSession>) -> Self {
        if unit.kind == KIND_VEHICLE
            && let Some(([x, y, z], _)) = session.and_then(|s| s.surface_position(unit.id))
        {
            let (wx, wy) = crate::motion::project_leptons(
                f64::from(x),
                f64::from(y),
                f64::from(z) + f64::from(unit.air_height),
            );
            return Self::Projected(wx, wy);
        }
        Self::Cell(unit.x, unit.y)
    }

    fn screen(self, land: &Terrain, cam: (i32, i32), offset: (i32, i32)) -> (i32, i32) {
        let (wx, wy) = match self {
            Self::Projected(x, y) => (x, y),
            Self::Cell(x, y) => land.world(x, y),
        };
        (wx - cam.0 + 556 + offset.0, wy - cam.1 + 480 + offset.1)
    }
}

fn variation(id: u32, tick: u32, slot: u32) -> f64 {
    f64::from(super::visual_word(id, tick, slot)) / (f64::from(u32::MAX) + 1.)
}

impl Smoke {
    fn read(rules: &Ini, system: &str, kind: &str, frames: usize) -> Option<Self> {
        let states = number(rules, kind, "EndStateAI", frames as u32).min(frames as u32);
        let advance = number(rules, kind, "StateAIAdvance", 1u32).max(1);
        let end = states.saturating_mul(advance);
        let mut life = number(rules, kind, "MaxEC", end);
        if flag_yes(rules.get(kind, "DeleteOnStateLimit")) {
            life = life.min(end);
        }
        if life == 0 || states == 0 {
            return None;
        }
        Some(Self {
            damaging: number(rules, kind, "Damage", 0i32) != 0,
            life,
            advance,
            states,
            interval: number(rules, system, "SpawnFrames", 1u32).max(1),
            cap: number(rules, system, "ParticleCap", u32::MAX),
            radius: number(rules, system, "SpawnRadius", 0.),
            velocity: number(rules, kind, "Velocity", 0.),
            deceleration: number(rules, kind, "Deacc", 0.),
        })
    }

    fn frame(&self, age: u32) -> Option<usize> {
        (age < self.life).then(|| (age / self.advance).min(self.states - 1) as usize)
    }

    fn rise(&self, age: u32) -> i32 {
        let mut t = f64::from(age);
        if self.deceleration > 0. {
            t = t.min(self.velocity.max(0.) / self.deceleration);
        }
        project(0., 0., t * (self.velocity - 0.5 * self.deceleration * t)).1
    }

    // The same breeze carries the column sideways, with a little variation
    // between puffs. Fade out over the last third, even in reduced detail.
    fn drift_and_opacity(&self, age: u32, full: bool, gust: f64) -> Option<(i32, u8)> {
        let life = if full {
            self.life
        } else {
            (self.life / 2).max(self.interval).min(self.life)
        };
        if age >= life {
            return None;
        }
        let drift = f64::from(age) / f64::from(self.life) * (6. + 10. * gust);
        let opacity = (f64::from(life - age) * 3. / f64::from(life)).min(1.);
        Some((drift.round() as i32, (255. * opacity).round() as u8))
    }

    // For a fixed cadence, each slot becomes available again at the first
    // emission boundary at or after its previous particle's expiry.
    fn births(&self, start: u32, first: u32, now: u32) -> impl Iterator<Item = u32> + '_ {
        let first = first.max(now.saturating_sub(self.life - 1));
        let from = first.saturating_sub(start).div_ceil(self.interval);
        let through = (now - start) / self.interval;
        let reuse = self.life.div_ceil(self.interval);
        (from..=through)
            .filter(move |n| n % reuse < self.cap)
            .map(move |n| start + n * self.interval)
    }
}

impl SparkStyle {
    fn read(rules: &Ini, system: &str, kind: &str) -> Option<Self> {
        let colors: Vec<[u8; 3]> = rules
            .get(kind, "ColorList")?
            .split('(')
            .skip(1)
            .filter_map(|s| {
                let mut components = s
                    .split_once(')')?
                    .0
                    .split(',')
                    .map(|v| v.trim().parse().ok());
                Some([
                    components.next()??,
                    components.next()??,
                    components.next()??,
                ])
            })
            .collect();
        let count = number(rules, system, "ParticleCap", 0u16);
        let life = number(rules, kind, "MaxEC", 0u32);
        if colors.len() < 2 || count == 0 || life == 0 {
            return None;
        }
        Some(Self {
            damaging: number(rules, kind, "Damage", 0i32) != 0,
            colors,
            count,
            life,
            speed: number(rules, kind, "ColorSpeed", 0.),
            duration: number(rules, system, "SparkSpawnFrames", 1u16).max(1),
            chance: ratio(rules.get(system, "SpawnSparkPercentage"), 1.),
            vx: number(rules, kind, "XVelocity", 0.),
            vy: number(rules, kind, "YVelocity", 0.),
            vz: number(rules, kind, "MinZVelocity", 0.),
            range: number(rules, kind, "ZVelocityRange", 0.),
            gravity: number(rules, "AudioVisual", "Gravity", 0.),
        })
    }

    fn color(&self, age: u32) -> Option<[u8; 4]> {
        let step = f64::from(age) * self.speed;
        if age >= self.life || !(0.0..(self.colors.len() - 1) as f64).contains(&step) {
            return None;
        }
        let a = self.colors[step as usize];
        let b = self.colors[step as usize + 1];
        let mix = |i: usize| {
            (f64::from(a[i]) * (1. - step.fract()) + f64::from(b[i]) * step.fract()).round() as u8
        };
        Some([mix(0), mix(1), mix(2), 255])
    }

    fn burst(
        self: &Rc<Self>,
        into: &mut Vec<Spark>,
        id: u32,
        anchor: Anchor,
        offset: (i32, i32),
        now: u32,
    ) {
        for index in 0..self.count {
            let draw = |slot: u32| variation(id, now, u32::from(index) * 4 + slot);
            if draw(0) >= self.chance {
                continue;
            }
            into.push(Spark {
                anchor,
                offset,
                style: self.clone(),
                velocity: (
                    (draw(1) * 2. - 1.) * self.vx,
                    (draw(2) * 2. - 1.) * self.vy,
                    self.vz + draw(3) * self.range,
                ),
                born: now.saturating_add(u32::from(index % self.duration)),
            });
        }
    }
}

impl Puff {
    fn new(
        source: &Rc<Source>,
        owner: u32,
        born: u32,
        anchor: Anchor,
        mut offset: (i32, i32),
        plume: Plume,
    ) -> Self {
        if let Some(smoke) = &source.state {
            let shift = |slot| (variation(owner, born, slot) * 2. - 1.) * smoke.radius;
            let (dx, dy) = project(shift(0), shift(1), 0.);
            offset.0 += dx;
            offset.1 += dy;
        }
        Self {
            anchor,
            offset,
            owner,
            born,
            source: source.clone(),
            plume,
        }
    }

    fn sample(&self, age: u32) -> Option<(usize, i32)> {
        match &self.source.state {
            Some(smoke) => Some((smoke.frame(age)?, smoke.rise(age))),
            None => Some((self.source.clip.index(age, false)?, 0)),
        }
    }
}

impl Clouds {
    pub(super) fn critical(&self, unit: &UnitDto) -> bool {
        let red = self.levels.map_or(0.25, |(_, red)| red);
        unit.max_hp
            .is_some_and(|max| max > 0 && f64::from(unit.hp) <= red * f64::from(max))
    }

    // Keep the queues bounded by the authored lifetimes even when a replay
    // advances many steps with drawing disabled.
    fn begin_step(&mut self, now: u32) -> bool {
        if self.tick == Some(now) {
            return false;
        }
        if self.tick.is_some_and(|last| now < last) {
            self.emitters.clear();
            self.sparks.clear();
            self.puffs.clear();
            self.surface_puffs.clear();
        }
        self.tick = Some(now);
        let alive = |p: &Puff| {
            let age = now.saturating_sub(p.born);
            match &p.source.state {
                Some(smoke) => age < smoke.life,
                None => p.source.clip.index(age, false).is_some(),
            }
        };
        self.puffs.retain(alive);
        self.surface_puffs.retain(alive);
        self.sparks.retain(|s| {
            let age = now.saturating_sub(s.born);
            age < s.style.life
                && s.height(age) >= 0.0
                && f64::from(age) * s.style.speed < (s.style.colors.len() - 1) as f64
        });
        true
    }

    fn observe(&mut self, unit: &UnitDto, tid: &str, now: u32, session: Option<&BattleSession>) {
        let Some(Some(plan)) = self.plans.get(tid) else {
            return;
        };
        let maximum = unit.max_hp.filter(|v| *v > 0).unwrap_or(plan.strength);
        let Some((yellow, red)) = self.levels else {
            return;
        };
        let fraction = f64::from(unit.hp) / f64::from(maximum);
        // Local mapping for multiple damage smoke entries: the lighter type
        // starts at yellow, the last authored type is reserved for red.
        let band = (maximum > 0 && fraction <= yellow && !plan.smoke.is_empty()).then(|| {
            if fraction <= red {
                plan.smoke.len() - 1
            } else {
                0
            }
        });
        let state = self.emitters.entry(unit.id).or_insert(Emitter {
            hp: unit.hp,
            seen: now,
            started: now,
            band: None,
        });
        // Smoke describes current health, including after a load or fog reveal.
        // Sparks describe a new impact and must not replay on first sight.
        let mut offset = plan.offset;
        if unit.kind == KIND_BUILDING {
            offset.1 -= 15;
        }
        if unit.hp < state.hp {
            let anchor = Anchor::damage(unit, session);
            for style in &plan.sparks {
                style.burst(&mut self.sparks, unit.id, anchor, offset, now);
            }
        }
        // Never overlay a second column on the simulation's damage emitter.
        // On handoff discard our own smoke, keeping unrelated trailers.
        if band.is_some()
            && unit.kind == KIND_VEHICLE
            && session.is_some_and(|s| !s.needs_vehicle_smoke(unit.id))
        {
            if state.band.take().is_some() {
                self.puffs
                    .retain(|p| p.owner != unit.id || p.plume == Plume::Trail);
            }
            state.hp = unit.hp;
            state.seen = now;
            return;
        }
        let first = if state.band == band {
            state.seen.saturating_add(1)
        } else {
            state.started = now;
            state.band = band;
            now
        };
        state.hp = unit.hp;
        state.seen = now;
        let Some(index) = band else { return };
        let source = &plan.smoke[index];
        let Some(smoke) = &source.state else { return };
        let plume = if fraction <= red {
            Plume::Critical
        } else {
            Plume::Damaged
        };
        for born in smoke.births(state.started, first, now) {
            self.puffs.push(Puff::new(
                source,
                unit.id,
                born,
                Anchor::damage(unit, session),
                offset,
                plume,
            ));
        }
    }
}

impl Art {
    fn load_source(&mut self, lib: &Library, name: &str) -> Option<Rc<Source>> {
        let holds = self.rules.get(name, "HoldsWhat");
        let particle = holds.unwrap_or(name).trim();
        let behavior = self
            .rules
            .get(particle, "BehavesLike")
            .or_else(|| self.rules.get(name, "BehavesLike"));
        if behavior.is_some_and(|b| !b.trim().eq_ignore_ascii_case("Smoke"))
            || (holds.is_some() && behavior.is_none())
        {
            return None;
        }
        let Some(_) = behavior else {
            return Some(Rc::new(Source {
                surface: self.art_ini.get(name, "Layer").is_some_and(|s| s.trim().eq_ignore_ascii_case("surface")),
                clip: self.clip(lib, name)?,
                state: None,
            }));
        };
        let particle = particle.to_owned();
        let image = self.rules.get(&particle, "Image")?.trim().to_owned();
        let mut clip = self.clip(lib, &image)?;
        let state = Smoke::read(&self.rules, name, &particle, clip.frames.len())?;
        // Some sheets have no animation entry. Give the particle its own
        // cached translucent frames without changing other uses of the sheet.
        let blend = self.rules.get(&particle, "Translucency");
        if blend.is_some() {
            clip = with_opacity(clip, super::fixed_alpha(blend));
        }
        Some(Rc::new(Source {
            surface: false,
            clip,
            state: Some(state),
        }))
    }

    fn particle_source(&mut self, lib: &Library, name: &str) -> Option<Rc<Source>> {
        if let Some(cached) = self.effects.particles.sources.get(name) {
            return cached.clone();
        }
        let source = self.load_source(lib, name);
        self.effects
            .particles
            .sources
            .insert(name.to_owned(), source.clone());
        source
    }

    fn damage_plan(&mut self, lib: &Library, tid: &str, unit_kind: u8) -> Option<DamagePlan> {
        let offset = parse_fire_flh(self.rules.get(tid, "DamageSmokeOffset"));
        let systems = self.rules.get(tid, "DamageParticleSystems");
        // Several stock buildings specify an outlet without listing systems.
        // Leave walls and scenery with no damage settings alone.
        if systems.is_none() && offset.is_none() {
            return None;
        }
        let small = self
            .rules
            .get("CombatDamage", "DefaultSmallGreySmokeSystem")
            .unwrap_or("");
        let systems = systems.unwrap_or(small).to_owned();
        let use_large = systems
            .split(',')
            .any(|s| !small.is_empty() && s.trim().eq_ignore_ascii_case(small));
        let offset = offset
            .map(|(x, y, z)| project(f64::from(x), f64::from(y), f64::from(z)))
            .unwrap_or(if unit_kind == KIND_VEHICLE {
                (0, -10)
            } else {
                (0, 0)
            });
        let mut plan = DamagePlan {
            strength: number(&self.rules, tid, "Strength", 0),
            offset,
            smoke: Vec::new(),
            sparks: Vec::new(),
        };
        for system in systems.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let Some(kind) = self.rules.get(system, "HoldsWhat").map(str::trim) else {
                continue;
            };
            let behavior = self.rules.get(system, "BehavesLike").unwrap_or("").trim();
            if behavior.eq_ignore_ascii_case("Spark") {
                if let Some(style) = SparkStyle::read(&self.rules, system, kind) {
                    plan.sparks.push(Rc::new(style));
                }
            } else if behavior.eq_ignore_ascii_case("Smoke")
                && flag_yes(self.rules.get(system, "Spawns"))
            {
                if let Some(source) = self.particle_source(lib, system) {
                    plan.smoke.push(source);
                }
            }
        }
        // Most ground vehicles list only the light system. Prefer a type's
        // own second system when one was supplied.
        if use_large
            && plan.smoke.len() == 1
            && let Some(name) = self
                .rules
                .get("CombatDamage", "DefaultLargeGreySmokeSystem")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            && let Some(large) = self.particle_source(lib, &name)
            && large.state.is_some()
        {
            plan.smoke.push(large);
        }
        (!plan.smoke.is_empty() || !plan.sparks.is_empty()).then_some(plan)
    }

    pub(crate) fn update_damage_particles(
        &mut self,
        lib: &Library,
        units: &[UnitDto],
        now: u32,
        session: Option<&BattleSession>,
    ) {
        let clouds = &mut self.effects.particles;
        if !clouds.begin_step(now) {
            return;
        }
        clouds.levels.get_or_insert_with(|| {
            (
                ratio(self.rules.get("AudioVisual", "ConditionYellow"), 0.5),
                ratio(self.rules.get("AudioVisual", "ConditionRed"), 0.25),
            )
        });
        for unit in units {
            if unit.hp <= 0 || !matches!(unit.kind, KIND_VEHICLE | KIND_BUILDING) {
                continue;
            }
            let Some(tid) = unit.type_id.as_deref() else {
                continue;
            };
            if !self.effects.particles.plans.contains_key(tid) {
                let plan = self.damage_plan(lib, tid, unit.kind);
                self.effects.particles.plans.insert(tid.to_owned(), plan);
            }
            self.effects.particles.observe(unit, tid, now, session);
        }
        self.effects
            .particles
            .emitters
            .retain(|_, state| state.seen == now);
    }

    pub(crate) fn trail_particle(
        &mut self,
        lib: &Library,
        kind: &str,
        at: (i32, i32),
        tick: u32,
        id: u32,
    ) {
        let kind = kind.trim();
        if kind.is_empty() {
            return;
        }
        if let Some(source) = self.particle_source(lib, kind) {
            let fx = &mut self.effects.particles;
            let queue = if source.surface { &mut fx.surface_puffs } else { &mut fx.puffs };
            queue.push(Puff::new(
                &source,
                id,
                tick,
                Anchor::Projected(at.0, at.1),
                (0, 0),
                Plume::Trail,
            ));
        }
    }

    /// Unloading emits particles in the simulation. The image cache has no
    /// lifetime clock of its own, and selling the source does not erase smoke.
    pub(crate) fn paint_gas(
        &mut self, c: &mut Canvas, lib: &Library, cam: (i32, i32),
        session: &rera21_match::battle::BattleSession,
    ) {
        for sample in session.visible_gas() {
            let Ok(name) = std::str::from_utf8(&sample.image) else { continue };
            let name = name.trim_end_matches(char::from(0));
            if name.is_empty() { continue; }
            let Some(clip) = self.clip(lib, name) else { continue };
            let [x, y, z] = sample.position;
            let (wx, wy) = crate::motion::project_leptons(f64::from(x), f64::from(y), f64::from(z));
            paint(c, &mut self.effects.drawn, &clip, 0, sample.frame,
                556 + wx - cam.0, 480 + wy - cam.1);
        }
    }

    pub(crate) fn paint_refinery_smoke(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        land: &Terrain,
        cam: (i32, i32),
        session: &rera21_match::battle::BattleSession,
    ) {
        let refinery = session.refinery_smoke().filter_map(|particle| {
            let (cx, cy) = smoke_cell(particle.cell, particle.offset);
            if !session.explored_cell(cx, cy) {
                return None;
            }
            let (x, y) = particle.cell;
            let [dx, dy, dz] = particle.offset;
            let floor = i32::from(land.z_at(x, y)) * 104 + land.rise(x, y, 0, 0);
            let position = [(x * 256).saturating_add(dx), (y * 256).saturating_add(dy), floor.saturating_add(dz)];
            Some((particle.owner, particle.image, particle.damaging, position, particle.frame, particle.translucency))
        });
        let vehicles = session.vehicle_smoke().map(|p| {
            (p.owner, p.image, p.damaging, p.position, p.frame, p.translucency)
        });
        for (owner, name, damaging, [x, y, z], frame, translucency) in refinery.chain(vehicles) {
            if !self.effects.detail.admits(damaging) {
                continue;
            }
            let (wx, wy) = crate::motion::project_leptons(f64::from(x), f64::from(y), f64::from(z));
            let opacity = super::opacity_for_percent(translucency);
            let index = self.effects.particles.refinery.iter()
                .position(|s| s.opacity == opacity && s.name == name)
                .unwrap_or_else(|| {
                    let clip = self.clip(lib, name).map(|clip| with_opacity(clip, opacity));
                    let cache = &mut self.effects.particles.refinery;
                    cache.push(SmokeSheet { name: name.to_owned(), opacity, clip });
                    cache.len() - 1
                });
            let fx = &mut self.effects;
            if let Some(clip) = &fx.particles.refinery[index].clip {
                paint(c, &mut fx.drawn, clip, owner, usize::from(frame),
                    556 + wx - cam.0, 480 + wy - cam.1);
            }
        }
    }

    pub(crate) fn paint_puffs(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
        surface: bool,
    ) {
        let fx = &mut self.effects;
        let queue = if surface { &fx.particles.surface_puffs } else { &fx.particles.puffs };
        for p in queue {
            let Some(age) = now.checked_sub(p.born) else {
                continue;
            };
            let Some((frame, rise)) = p.sample(age) else {
                continue;
            };
            let (x, y) = p.anchor.screen(land, cam, p.offset);
            let full = p
                .source
                .state
                .as_ref()
                .is_none_or(|s| fx.detail.admits(s.damaging));
            if p.plume == Plume::Trail {
                if full {
                    paint(
                        c,
                        &mut fx.drawn,
                        &p.source.clip,
                        p.owner,
                        frame,
                        x,
                        y + rise,
                    );
                }
                continue;
            }
            // At slow game speeds the detail controller may suppress optional
            // effects. Shorten smoke columns while keeping the damage visible.
            let Some(smoke) = &p.source.state else {
                continue;
            };
            let Some((dx, alpha)) =
                smoke.drift_and_opacity(age, full, variation(p.owner, p.born, 2))
            else {
                continue;
            };
            let gain = if p.plume == Plume::Critical {
                2400
            } else {
                4096
            };
            super::paint_frame(
                &mut fx.drawn,
                &p.source.clip,
                p.owner,
                frame,
                (x + dx, y + rise),
                |image, left, top| c.blit_faded(image, left, top, [gain; 3], alpha),
            );
        }
    }

    pub(crate) fn paint_surface_trails(&mut self, c: &mut Canvas, land: &Terrain, cam: (i32, i32), now: u32) {
        self.paint_puffs(c, land, cam, now, true);
    }

    pub(crate) fn paint_particles(&mut self, c: &mut Canvas, land: &Terrain, cam: (i32, i32), now: u32) {
        self.paint_puffs(c, land, cam, now, false);
        let fx = &mut self.effects;
        for s in &fx.particles.sparks {
            if !fx.detail.admits(s.style.damaging) {
                continue;
            }
            let Some(age) = now.checked_sub(s.born) else {
                continue;
            };
            let Some(color) = s.style.color(age) else {
                continue;
            };
            let t = f64::from(age);
            let height = s.height(age);
            if height < 0. {
                continue;
            }
            let (dx, dy) = project(s.velocity.0 * t, s.velocity.1 * t, height);
            let (x, y) = s.anchor.screen(land, cam, s.offset);
            c.rect(x + dx, y + dy, 1, 1, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drifting_smoke_uses_its_own_visibility_cell() {
        assert_eq!(smoke_cell((49, 63), [-92, -208, 322]), (49, 62));
        assert_eq!(smoke_cell((49, 63), [-92, 208, 322]), (49, 64));
        assert_eq!(smoke_cell((8, 8), [-128, 127, 0]), (8, 8));
        assert_eq!(smoke_cell((8, 8), [-129, 128, 0]), (7, 9));
    }

    fn damage_smoke() -> Smoke {
        let rules = Ini::parse(b"[Emitter]\nSpawnFrames=10\nParticleCap=7\n[Smoke]\nMaxEC=80\nStateAIAdvance=4\nEndStateAI=20\nVelocity=9\nDeacc=.05\nDeleteOnStateLimit=yes\n").unwrap();
        Smoke::read(&rules, "Emitter", "Smoke", 20).unwrap()
    }

    fn power_plant() -> UnitDto {
        UnitDto {
            id: 7,
            side: 0,
            kind: KIND_BUILDING,
            x: 8,
            y: 8,
            type_id: Some("NAPOWR".into()),
            hp: 750,
            max_hp: Some(750),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn smoke_uses_state_cadence_and_expires_at_end() {
        let smoke = damage_smoke();
        assert!(!smoke.damaging);
        assert_eq!(smoke.frame(3), Some(0));
        assert_eq!(smoke.frame(4), Some(1));
        assert_eq!(smoke.frame(79), Some(19));
        assert_eq!(smoke.frame(80), None);
        assert!(smoke.rise(40) < smoke.rise(20));
        assert_eq!(smoke.rise(0), 0);
    }

    #[test]
    fn reduced_detail_shortens_damage_smoke_without_erasing_the_source() {
        let smoke = damage_smoke();
        for (full, end) in [(true, 80), (false, 40)] {
            let sample = |age| smoke.drift_and_opacity(age, full, 0.5);
            assert_eq!(sample(0), Some((0, 255)));
            assert_eq!(sample(end / 2).unwrap().1, 255);
            let (dx, alpha) = sample(end - 1).unwrap();
            assert!(dx > 0 && alpha < 32);
            assert_eq!(sample(end), None);
        }
    }

    #[test]
    fn emitter_cap_and_skipped_steps_are_local_to_each_source() {
        let smoke = damage_smoke();
        let between = |start, first, last| smoke.births(start, first, last).collect::<Vec<_>>();
        assert_eq!(between(0, 0, 70), [0, 10, 20, 30, 40, 50, 60]);
        assert_eq!(between(0, 71, 80), [80]);
        assert_eq!(between(70, 70, 80), [70, 80]);
        assert_eq!(between(0, 0, 1000), [930, 940, 960, 970, 980, 990, 1000]);
        assert!(between(20, 21, 20).is_empty());
    }

    #[test]
    fn damage_sparks_require_a_health_drop_and_age_without_paint() {
        let rules = Ini::parse(b"[AudioVisual]\nGravity=6\n[System]\nParticleCap=6\nSpawnSparkPercentage=1\n[Spark]\nColorList=(200,50,0),(0,0,0)\nMaxEC=500\nMinZVelocity=40\nColorSpeed=.25\n").unwrap();
        let style = SparkStyle::read(&rules, "System", "Spark").unwrap();
        assert_eq!(style.color(2), Some([100, 25, 0, 255]));
        assert_eq!(style.color(4), None);
        let mut clouds = Clouds {
            levels: Some((ratio(Some("50%"), 1.), ratio(Some(".25"), 1.))),
            ..Clouds::default()
        };
        assert_eq!(clouds.levels, Some((0.5, 0.25)));
        clouds.plans.insert(
            "NAPOWR".into(),
            Some(DamagePlan {
                strength: 750,
                offset: (0, 0),
                smoke: Vec::new(),
                sparks: vec![Rc::new(style)],
            }),
        );
        let mut unit = power_plant();
        assert!(clouds.begin_step(3));
        clouds.observe(&unit, "NAPOWR", 3, None);
        assert!(clouds.sparks.is_empty());
        unit.hp = 300;
        assert!(clouds.begin_step(4));
        clouds.observe(&unit, "NAPOWR", 4, None);
        assert_eq!(clouds.sparks.len(), 6);
        assert!(!clouds.begin_step(4));
        unit.hp = 600;
        assert!(clouds.begin_step(8));
        clouds.observe(&unit, "NAPOWR", 8, None);
        assert!(clouds.sparks.is_empty());
        assert!(clouds.begin_step(0));
        assert!(clouds.emitters.is_empty());
    }

    #[test]
    #[ignore = "requires mounted RA2 resources in RERA21_ASSETS"]
    fn mounted_ra2_wounded_units_smoke_on_first_sight_and_clear_after_repair() {
        use std::time::{Duration, Instant};
        let root = std::env::var_os("RERA21_ASSETS").unwrap();
        let lib = Library::open(&[root.into()], "ra2").unwrap();
        let rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
        let mut art = Art::new(&lib, "ra2", "temperate", rules);
        art.enable_effect_report();
        art.configure_particle_detail(&Ini::default());
        let now = Instant::now();
        art.observe_logic_rate(0, now);
        art.observe_logic_rate(8, now + Duration::from_secs(1));
        assert!(!art.effects.detail.admits(false));
        let land =
            crate::terrain::test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        let mut units = [power_plant(), power_plant()];
        units[0].type_id = Some("GAPOWR".into()); // Offset only, no particle list.
        units[0].max_hp = Some(750);
        units[0].hp = 375;
        units[1].id = 8;
        units[1].type_id = Some("MTNK".into()); // One small smoke system.
        units[1].kind = KIND_VEHICLE;
        units[1].max_hp = Some(300);
        units[1].hp = 75;
        for _ in 0..2 {
            art.update_damage_particles(&lib, &units, 40, None);
            assert_eq!(art.effects.particles.puffs.len(), 2);
            assert!(art.effects.particles.sparks.is_empty());
            art.reset_effect_report();
            art.paint_particles(&mut canvas, &land, (0, 0), 48);
            assert!(art.drew_effect("SGRYSMK1", 1));
            assert!(art.drew_effect("LGRYSMK1", 1));
        }
        for (hp, count) in [(375, 1), (180, 2), (250, 1)] {
            units[0].hp = hp;
            art.reset_effect_report();
            art.paint_damage_fires(
                &mut canvas,
                &lib,
                &units[0],
                &BattleSession::new(),
                48,
                (550, 420),
            );
            assert_eq!(
                art.effect_report()
                    .iter()
                    .filter(|e| e.1.starts_with("FIRE"))
                    .count(),
                count
            );
        }
        units[0].hp = 376;
        units[1].hp = 151;
        art.update_damage_particles(&lib, &units, 49, None);
        assert!(!art.effects.particles.puffs.is_empty());
        art.update_damage_particles(&lib, &units, 160, None);
        assert!(art.effects.particles.puffs.is_empty());
        art.update_damage_particles(&lib, &[], 161, None);
        units[1].hp = 100;
        art.update_damage_particles(&lib, &units, 162, None);
        assert_eq!(art.effects.particles.puffs.len(), 1);
        assert!(art.effects.particles.sparks.is_empty());
    }

    #[test]
    #[ignore = "requires RERA21_GAME_ROOT with the player's mounted game data"]
    fn mounted_damage_and_trails_use_real_sheets_and_survive_redraw() {
        let root = std::env::var_os("RERA21_GAME_ROOT").expect("set RERA21_GAME_ROOT");
        let lib = Library::open(&[root.into()], "yuri").unwrap();
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        art.rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
        art.art_ini = crate::art::load_ini_chain(&lib, lib.art_ini_names());
        let land =
            crate::terrain::test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
        let mut canvas = Canvas::new();
        let mut unit = power_plant();
        unit.hp = 350;
        art.update_damage_particles(&lib, std::slice::from_ref(&unit), 0, None);
        assert_eq!(art.effects.particles.puffs.len(), 1);
        assert!(art.effects.particles.sparks.is_empty());
        unit.hp = 300;
        for _ in 0..2 {
            art.update_damage_particles(&lib, std::slice::from_ref(&unit), 1, None);
        }
        assert_eq!(art.effects.particles.puffs.len(), 1);
        for x in [0, 120] {
            art.trail_particle(&lib, "SMOKEY2", (x, 0), 1, unit.id);
        }
        assert_eq!(art.effects.particles.puffs.len(), 3);
        for _ in 0..2 {
            art.reset_effect_report();
            art.paint_particles(&mut canvas, &land, (0, 0), 9);
            assert!(art.drew_effect("SGRYSMK1", 2));
            assert_eq!(
                art.effect_report()
                    .iter()
                    .filter(|e| e.1 == "SMOKEY2")
                    .count(),
                2
            );
        }
        unit.hp = 100;
        art.update_damage_particles(&lib, std::slice::from_ref(&unit), 10, None);
        art.reset_effect_report();
        art.paint_particles(&mut canvas, &land, (0, 0), 18);
        assert!(art.drew_effect("LGRYSMK1", 2));
        unit.hp = 750;
        art.update_damage_particles(&lib, std::slice::from_ref(&unit), 19, None);
        art.update_damage_particles(&lib, std::slice::from_ref(&unit), 120, None);
        assert!(art.effects.particles.puffs.is_empty());
    }
}
