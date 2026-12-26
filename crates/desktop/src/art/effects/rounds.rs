//! Fire-time effects. The impact animation has its own event and lifetime.
use super::{
    Art, Canvas, Clip, Library, Terrain, flag_yes, paint, resolve_art_section, resolve_rules_image,
};
use crate::canvas::{as_pixels, as_pixels_mut};
use crate::motion::{height_pixels, project_leptons};
use rera21_assets::{ini::Ini, pal::Palette};
use rera21_match::battle::{MissileSample, RoundBatch, RoundHold, ShotDto, UnitDto};
use std::{cell::OnceCell, collections::HashMap, rc::Rc};

mod discharge;
use discharge::Discharge;

type Point = (i32, i32);
type World = (f64, f64, f64);

#[derive(Default)]
pub(super) struct Rounds {
    plans: HashMap<String, Vec<Option<CachedPlan>>>,
    palette: OnceCell<Option<Palette>>,
    flashes: Vec<Flash>,
    bolts: Vec<Discharge>,
    flying: Vec<Round>,
    lines: Vec<Segment>,
    contacts: Vec<(u32, u32, u8)>,
    hulls: HashMap<String, Option<Rc<str>>>,
}

enum CachedPlan {
    Common(Rc<Plan>),
    House(Vec<Option<Rc<Plan>>>),
}

#[derive(Default)]
struct Plan {
    flashes: Vec<Option<Rc<Clip>>>,
    offset: Point,
    body: Option<Rc<Clip>>,
    voxel: Option<FlightModel>,
    bolt: Option<bool>,
    rotates: bool,
    shadows: Vec<std::cell::OnceCell<crate::canvas::Image>>,
    smoke: Option<(String, u32)>,
    line: Option<Line>,
    sparks: Option<Rc<super::particles::SparkStyle>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlightKind {
    Surface,
    Air,
    Rocket { rising: bool },
}

struct FlightModel {
    model: String,
    kind: FlightKind,
    shadow: bool,
}

impl FlightModel {
    fn projectile(art: &Ini, image: &str, shadow: bool) -> Option<Self> {
        if !flag_yes(art.get(image, "Voxel")) {
            return None;
        }
        let kind = if flag_yes(art.get(image, "Flat")) {
            FlightKind::Surface
        } else {
            FlightKind::Air
        };
        Some(Self {
            model: image.to_owned(),
            kind,
            shadow,
        })
    }

    fn rocket(rules: &Ini, tid: &str, weapon: &str) -> Option<Self> {
        let model = rules.get(tid, "Spawns").and_then(stem)?;
        if !flag_yes(rules.get(weapon, "Spawner")) || !flag_yes(rules.get(model, "MissileSpawn")) {
            return None;
        }
        let family = ["V3Rocket", "DMisl", "CMisl"].into_iter().find(|family| {
            rules
                .get("General", &format!("{family}Type"))
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(model))
        })?;
        let read = |key| {
            rules
                .get("General", &format!("{family}{key}"))
                .and_then(|v| v.trim().parse::<u16>().ok())
                .map(u32::from)
                .unwrap_or(0)
        };
        (read("Altitude") != 0).then(|| Self {
            model: model.to_owned(),
            shadow: !flag_yes(rules.get(model, "NoShadow")),
            kind: FlightKind::Rocket {
                rising: family == "CMisl",
            },
        })
    }
}

struct Flash {
    id: u32,
    tick: u32,
    clock: u64,
    age: u32,
    at: Point,
    clip: Rc<Clip>,
}

impl Rounds {
    pub(super) fn sync_flashes(&mut self, mut age: impl FnMut(u64) -> Option<u32>) {
        self.flashes.retain_mut(|flash| {
            if flash.clock == 0 {
                return true;
            }
            let Some(current) = age(flash.clock) else {
                return false;
            };
            flash.age = current;
            true
        });
    }
}

struct Round {
    side: u8,
    slot: u8,
    sampled: bool,
    pending_launch: bool,
    direction: Option<World>,
    id: u32,
    tracking: Option<(u32, u8)>,
    arc: Option<[i32; 4]>,
    tick: u32,
    duration: u32,
    elapsed: u32,
    held: u32,
    last_hold: u32,
    at: World,
    aim: World,
    plan: Rc<Plan>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Line {
    color: [u8; 3],
    decrement: u8,
}

struct Segment {
    a: Point,
    b: Point,
    depth_steps: i32,
    tick: u32,
    line: Line,
}

fn project(at: World) -> Point {
    project_leptons(at.0, at.2, at.1)
}

/// Analytic rounds share the physical height datum of sampled rounds.
fn flight_origin(land: &Terrain, x: i32, y: i32, deck: u8, altitude: u32) -> World {
    let levels = i32::from(land.z_at(x, y)) + i32::from(deck);
    (
        f64::from(x) * 256.0,
        f64::from(levels * 104 + land.rise(x, y, 0, 0)) + f64::from(altitude),
        f64::from(y) * 256.0,
    )
}

/// Shadow displacement is relative to the surface under the shot. A
/// descending shell may pass below that surface before it expires.
fn shadow_lift(land: &Terrain, (x, z, y): World) -> Option<i32> {
    let (x, y) = (x as i32, y as i32);
    let cx = (x + 128).div_euclid(256);
    let cy = (y + 128).div_euclid(256);
    let floor = i32::from(land.z_at(cx, cy)) * 104 + land.rise(cx, cy, x - cx * 256, y - cy * 256);
    let height = z - f64::from(floor);
    (height > 0.0).then(|| height_pixels(height))
}

fn unit(units: &[UnitDto], id: u32) -> Option<&UnitDto> {
    let index = units.binary_search_by_key(&id, |u| u.id).ok()?;
    units.get(index)
}

fn stem(raw: &str) -> Option<&str> {
    let name = raw.trim();
    (!name.is_empty()
        && !name.eq_ignore_ascii_case("none")
        && !name.eq_ignore_ascii_case("null")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(name)
}

#[derive(Clone, Copy)]
struct LaunchWeapon {
    occupied: bool,
    secondary: bool,
    elite: bool,
    numbered: Option<u16>,
}

impl LaunchWeapon {
    fn new(secondary: bool, rotary: Option<(u8, bool)>, gunner: Option<u8>, elite: bool) -> Self {
        let numbered = rotary
            .map(|(stage, _)| 2 * u16::from(stage) + u16::from(secondary))
            .or_else(|| gunner.map(u16::from));
        Self {
            occupied: false,
            secondary,
            elite: rotary.map_or(elite, |(_, promoted)| promoted),
            numbered,
        }
    }

    fn slot(self, rider: bool) -> usize {
        let index = self
            .numbered
            .map_or(usize::from(self.secondary), |i| 2 + usize::from(i));
        6 * index + 3 * usize::from(self.elite) + if self.occupied { 2 } else { usize::from(rider) }
    }

    fn name<'a>(self, rules: &'a Ini, tid: &str) -> Option<&'a str> {
        if self.occupied {
            let key = if self.elite {
                "EliteOccupyWeapon"
            } else {
                "OccupyWeapon"
            };
            if let Some(name) = rules.get(tid, key).and_then(stem) {
                return Some(name);
            }
        }
        if let Some(index) = self.numbered {
            let n = index + 1;
            if self.elite
                && let Some(name) = rules.get(tid, &format!("EliteWeapon{n}")).and_then(stem)
            {
                return Some(name);
            }
            return rules.get(tid, &format!("Weapon{n}")).and_then(stem);
        }
        let (base, indexed, elite, alternate) = if self.secondary {
            ("Secondary", "Weapon2", "EliteSecondary", "EliteWeapon2")
        } else {
            ("Primary", "Weapon1", "ElitePrimary", "EliteWeapon1")
        };
        if self.elite
            && let Some(name) = rules
                .get(tid, elite)
                .or_else(|| rules.get(tid, alternate))
                .and_then(stem)
        {
            return Some(name);
        }
        rules
            .get(tid, base)
            .or_else(|| rules.get(tid, indexed))
            .and_then(stem)
    }
}

fn weapon_parts<'a>(
    rules: &'a Ini,
    selected: Option<&str>,
    rider: bool,
) -> (&'a str, Option<&'a str>, bool) {
    let Some(weapon) = selected else {
        return ("", None, false);
    };
    let flashes = if flag_yes(rules.get(weapon, "LimboLaunch")) {
        ""
    } else {
        if rider {
            rules
                .get(weapon, "OpenToppedAnim")
                .or_else(|| rules.get(weapon, "Anim"))
                .unwrap_or("")
        } else {
            rules.get(weapon, "Anim").unwrap_or("")
        }
    };
    let Some(proj) = rules.get(weapon, "Projectile").and_then(stem) else {
        return (flashes, None, false);
    };
    if flag_yes(rules.get(proj, "Inviso")) {
        return (flashes, None, false);
    }
    (
        flashes,
        rules.get(proj, "Image").and_then(stem),
        !super::super::flag_no(rules.get(proj, "Shadow")),
    )
}

fn uses_firer_palette(rules: &Ini, art: &Ini, projectile: &str) -> bool {
    if !flag_yes(rules.get(projectile, "FirersPalette")) {
        return false;
    }
    let image = rules
        .get(projectile, "Image")
        .and_then(stem)
        .unwrap_or(projectile);
    !flag_yes(art.get(image, "AnimPalette"))
}

// Muzzle lists run clockwise from screen north. Map north projects northeast.
fn flash_index(yaw32: u16, count: usize) -> usize {
    rera21_match::battle::Ballistics::muzzle_index(yaw32, count)
}

// Projectile SHP faces run counterclockwise. A moving missile can turn after launch.
fn shell_index(at: World, aim: World) -> usize {
    let angle = (at.0 - aim.0).atan2(at.2 - aim.2);
    ((angle * 32.0 / std::f64::consts::TAU).round() as i32 - 4).rem_euclid(32) as usize
}

fn line_spec(art: &Ini, image: &str) -> Option<Line> {
    if !flag_yes(art.get(image, "UseLineTrail")) {
        return None;
    }
    let mut values = art
        .get(image, "LineTrailColor")?
        .split(',')
        .map(|n| n.trim().parse::<u8>().ok());
    let color = [values.next()??, values.next()??, values.next()??];
    let decrement = art
        .get(image, "LineTrailColorDecrement")
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(16u8)
        .max(1);
    Some(Line { color, decrement })
}

fn smoke_spec(art: &Ini, image: &str) -> Option<(String, u32)> {
    let name = art.get(image, "Trailer").and_then(stem)?;
    let delay = art
        .get(image, "SpawnDelay")
        .or_else(|| art.get(image, "TrailerSeperation"))
        .or_else(|| art.get(image, "TrailerSeparation"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(3u32)
        .max(1);
    Some((name.to_owned(), delay))
}

fn pixel_offset(art: &Ini, section: &str, secondary: bool) -> Option<Point> {
    let key = if secondary {
        "SecondaryFirePixelOffset"
    } else {
        "PrimaryFirePixelOffset"
    };
    let (x, y) = art.get(section, key)?.split_once(',')?;
    Some((
        i32::from(x.trim().parse::<i16>().ok()?),
        -i32::from(y.trim().parse::<i16>().ok()?) / 2,
    ))
}

impl Art {
    fn house_round_body(&mut self, lib: &Library, name: &str, paint: usize) -> Option<Rc<Clip>> {
        if flag_yes(self.art_ini.get(name, "Voxel")) {
            return None;
        }
        let key = format!("round:{name}:{paint}");
        if let Some(clip) = self.effects.clips.get(&key) {
            return clip.clone();
        }
        let palette = self.house_palettes.get(paint)?.clone();
        let clip = Clip::load(lib, &self.art_ini, name, palette, None).map(Rc::new);
        self.effects.clips.insert(key, clip.clone());
        clip
    }

    fn round_body(&mut self, lib: &Library, name: &str) -> Option<Rc<Clip>> {
        if flag_yes(self.art_ini.get(name, "Voxel")) {
            return None;
        }
        if flag_yes(self.art_ini.get(name, "AnimPalette"))
            || flag_yes(self.art_ini.get(name, "AltPalette"))
        {
            return self.clip(lib, name);
        }
        // The same SHP can also be used as an animation with a different palette.
        let key = format!("round:{name}");
        if let Some(clip) = self.effects.clips.get(&key) {
            return clip.clone();
        }
        let palette = self
            .effects
            .rounds
            .palette
            .get_or_init(|| Palette::parse(&lib.read("palette.pal").ok()?).ok());
        let clip = palette
            .as_ref()
            .and_then(|pal| Clip::load(lib, &self.art_ini, name, pal.clone(), None))
            .map(Rc::new);
        self.effects.clips.insert(key, clip.clone());
        clip
    }

    fn round_plan(
        &mut self,
        lib: &Library,
        tid: &str,
        rider: bool,
        weapon: LaunchWeapon,
        side: u8,
        house: impl FnOnce() -> Option<u32>,
    ) -> Rc<Plan> {
        let mut paint = None;
        let slot = weapon.slot(rider);
        let secondary = weapon.secondary;
        if let Some(plan) = self
            .effects
            .rounds
            .plans
            .get(tid)
            .and_then(|p| p.get(slot)?.as_ref())
        {
            match plan {
                CachedPlan::Common(plan) => return Rc::clone(plan),
                CachedPlan::House(colors) => {
                    let team = self.owner_for_slot(side, house()).paint(self).0;
                    if let Some(Some(plan)) = colors.get(team) {
                        return Rc::clone(plan);
                    }
                    paint = Some(team);
                }
            }
        } else if let Some(projectile) = weapon
            .name(&self.rules, tid)
            .and_then(|gun| self.rules.get(gun, "Projectile"))
            .and_then(stem)
            && uses_firer_palette(&self.rules, &self.art_ini, projectile)
        {
            paint = Some(self.owner_for_slot(side, house()).paint(self).0);
        }
        let name = weapon.name(&self.rules, tid);
        let (anim, image, casts_shadow) = weapon_parts(&self.rules, name, rider);
        let image = image.map(str::to_owned);
        let names = if weapon.occupied {
            name.and_then(|w| self.rules.get(w, "OccupantAnim"))
                .and_then(rera21_match::rules::occupant_anim)
                .unwrap_or("")
        } else {
            anim
        }
        .to_owned();
        let mut plan = Plan {
            voxel: name.and_then(|w| FlightModel::rocket(&self.rules, tid, w)),
            bolt: name
                .filter(|w| flag_yes(self.rules.get(w, "IsElectricBolt")))
                .map(|w| flag_yes(self.rules.get(w, "IsAlternateColor"))),
            sparks: name.and_then(|w| super::particles::SparkStyle::attached(&self.rules, w)),
            ..Plan::default()
        };
        if !names.is_empty() {
            plan.flashes = names
                .split(',')
                .map(|name| stem(name).and_then(|n| self.clip(lib, n)))
                .collect();
            if !weapon.occupied {
                let art =
                    resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, tid), tid);
                plan.offset = pixel_offset(&self.art_ini, &art, secondary).unwrap_or_default();
            }
        }
        if let Some(name) = image {
            if plan.voxel.is_none() {
                plan.voxel = FlightModel::projectile(&self.art_ini, &name, casts_shadow);
            }
            if plan.voxel.is_none() {
                plan.body = match paint {
                    Some(team) => self.house_round_body(lib, &name, team),
                    None => self.round_body(lib, &name),
                };
            }
            plan.rotates = flag_yes(self.art_ini.get(&name, "Rotates"));
            plan.smoke = smoke_spec(&self.art_ini, &name);
            plan.line = line_spec(&self.art_ini, &name);
            if casts_shadow && let Some(clip) = &plan.body {
                plan.shadows
                    .resize_with(clip.frames.len(), Default::default);
            }
        }
        let plan = Rc::new(plan);
        let slots = self.effects.rounds.plans.entry(tid.to_owned()).or_default();
        if slots.len() <= slot {
            slots.resize_with(slot + 1, || None);
        }
        if let Some(team) = paint {
            let cached = slots[slot].get_or_insert_with(|| CachedPlan::House(Vec::new()));
            if let CachedPlan::House(colors) = cached {
                if colors.len() <= team {
                    colors.resize_with(team + 1, || None);
                }
                colors[team] = Some(Rc::clone(&plan));
            }
        } else {
            slots[slot] = Some(CachedPlan::Common(Rc::clone(&plan)));
        }
        plan
    }

    pub(crate) fn note_round(
        &mut self,
        lib: &Library,
        land: &Terrain,
        units: &[UnitDto],
        shot: &ShotDto,
        delta: (i32, i32, i32),
        batch: &RoundBatch<'_>,
    ) {
        if shot.beam.is_some() || shot.from == 0 {
            return;
        }
        let firer = unit(units, shot.from);
        let side = firer.map_or(0, |u| u.side);
        // The rider that fired from a port of its carrier.
        let port = batch.port_shooter(shot);
        let (tid, rider, weapon) = match port {
            Some((tid, Some(elite))) => (
                tid,
                false,
                LaunchWeapon {
                    secondary: false,
                    occupied: true,
                    numbered: None,
                    elite,
                },
            ),
            _ => {
                let Some(tid) = port
                    .map(|p| p.0)
                    .or_else(|| firer.and_then(|u| u.type_id.as_deref()))
                else {
                    return;
                };
                (
                    tid,
                    port.is_some(),
                    LaunchWeapon::new(
                        shot.slot != 0,
                        shot.rotary_pair,
                        shot.gunner_mode,
                        shot.elite,
                    ),
                )
            }
        };
        let house = || batch.source_house(shot.from);
        let plan = self.round_plan(lib, tid.trim(), rider, weapon, side, house);
        let at = if let Some([x, y, z]) = shot.projectile_position {
            (f64::from(x), f64::from(z), f64::from(y))
        } else {
            let (x, z, y) = flight_origin(
                land,
                shot.x,
                shot.y,
                shot.source_lift,
                shot.source_air_height,
            );
            (
                x + f64::from(delta.0),
                z + f64::from(delta.1),
                y + f64::from(delta.2),
            )
        };
        let index = flash_index(shot.yaw32, plan.flashes.len());
        if let Some(Some(clip)) = plan.flashes.get(index) {
            let (x, y) = project(at);
            self.effects.rounds.flashes.push(Flash {
                id: shot.from,
                tick: shot.tick,
                clock: shot.animation_id,
                age: 0,
                clip: Rc::clone(clip),
                at: (x + plan.offset.0, y + plan.offset.1),
            });
        }
        if let Some(style) = &plan.sparks {
            let floor = flight_origin(land, shot.x, shot.y, shot.source_lift, 0).1;
            let origin = [at.0, at.2, at.1].map(|v| v as i32);
            self.throw_sparks(style, shot.from, shot.tick, origin, floor as i32);
        }
        if let Some(alternate) = plan.bolt {
            let target = flight_origin(
                land,
                shot.tx,
                shot.ty,
                shot.target_lift,
                shot.target_air_height,
            );
            self.effects
                .rounds
                .bolts
                .push(Discharge::new(shot.tick, shot.from, at, target, alternate));
        }
        if shot.flight == 0
            || (plan.voxel.is_none()
                && plan.body.is_none()
                && plan.smoke.is_none()
                && plan.line.is_none())
        {
            return;
        }
        let aim = flight_origin(
            land,
            shot.tx,
            shot.ty,
            shot.target_lift,
            shot.target_air_height,
        );
        let launched = plan
            .voxel
            .as_ref()
            .is_some_and(|v| matches!(v.kind, FlightKind::Rocket { .. }));
        let guided = (shot.style == 2 || launched) && shot.projectile_position.is_some();
        self.effects.rounds.flying.push(Round {
            side,
            slot: shot.slot,
            sampled: guided,
            pending_launch: !guided,
            direction: None,
            id: shot.from,
            arc: shot.arc,
            tracking: (shot.style == 2 && shot.to != 0).then_some((shot.to, shot.target_lift)),
            tick: shot.tick,
            duration: u32::from(shot.flight),
            elapsed: 0,
            held: 0,
            last_hold: 0,
            at,
            aim,
            plan,
        });
    }

    /// Consume elapsed simulation ticks exactly once, including those between draws.
    pub(crate) fn advance_rounds(
        &mut self,
        lib: &Library,
        land: &Terrain,
        units: &[UnitDto],
        now: u32,
        batch: RoundBatch<'_>,
        impacts: &[ShotDto],
    ) {
        let rounds = &mut self.effects.rounds;
        rounds.flashes.retain(|f| {
            f.clock != 0
                || now
                    .checked_sub(f.tick)
                    .and_then(|age| f.clip.index(age, false))
                    .is_some()
        });
        rounds.lines.retain(|s| s.alpha(now) >= 8);
        rounds.bolts.retain(|s| s.live(now));
        // A deck can intercept a shell early. Process all such contacts
        // during the existing flight pass, including simultaneous volleys.
        let mut contacts = std::mem::take(&mut rounds.contacts);
        contacts.clear();
        let intercepted = impacts
            .iter()
            .filter(|hit| hit.style == 1 && hit.projectile_position.is_some());
        contacts.extend(intercepted.map(|hit| {
            let launched = hit.tick.saturating_sub(u32::from(hit.flight));
            (launched, hit.from, hit.slot)
        }));
        contacts.sort_unstable();
        // Reuse capacity while allowing the particle system to access Art.
        let mut flying = std::mem::take(&mut rounds.flying);
        flying.retain_mut(|round| {
            let key = (round.tick, round.id, round.slot);
            let hidden = batch.obscured(key);
            if let Some(alive) =
                round.progress_samples(now, batch.visible, hidden, |sample| match sample {
                    Trail::Line(segment) => self.effects.rounds.lines.push(segment),
                    Trail::Smoke(kind, at, tick, id) => {
                        self.trail_particle(lib, kind, at, tick, id)
                    }
                })
            {
                return alive && contacts.binary_search(&key).is_err();
            }
            if contacts.binary_search(&key).is_ok() {
                return false;
            }
            if let Some((id, lift)) = round.tracking
                && let Some(u) = unit(units, id).filter(|u| u.hp > 0)
            {
                round.aim = flight_origin(land, u.x, u.y, lift, u.air_height);
            }
            round.progress_with_holds(now, batch.holds, |sample| match sample {
                Trail::Line(segment) => self.effects.rounds.lines.push(segment),
                Trail::Smoke(kind, at, tick, id) => self.trail_particle(lib, kind, at, tick, id),
            })
        });
        self.effects.rounds.flying = flying;
        self.effects.rounds.contacts = contacts;
    }

    pub(crate) fn empty_hull(&mut self, lib: &Library, tid: &str) -> Option<Rc<str>> {
        let hulls = &mut self.effects.rounds.hulls;
        if let Some(cached) = hulls.get(tid) {
            return cached.clone();
        }
        let base = resolve_rules_image(&self.rules, tid);
        let name = format!("{base}WO");
        let model = lib
            .has(&format!("{}.vxl", name.to_ascii_lowercase()))
            .then(|| Rc::<str>::from(name));
        hulls.insert(tid.to_owned(), model.clone());
        model
    }

    pub(crate) fn paint_voxel_rounds(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        land: &Terrain,
        cam: Point,
        now: u32,
        surface: bool,
    ) {
        let flying = std::mem::take(&mut self.effects.rounds.flying);
        for round in &flying {
            let Some(model) = round.plan.voxel.as_ref() else {
                continue;
            };
            if surface != (model.kind == FlightKind::Surface)
                || now < round.tick
                || (round.sampled && !round.has_position_at(now))
            {
                continue;
            }
            let next = round.direction.unwrap_or(round.aim);
            let (x, y) = project(round.at);
            let dx = next.0 - round.at.0;
            let dy = next.2 - round.at.2;
            let dz = next.1 - round.at.1;
            let yaw = (-dx.atan2(-dy).to_degrees() * 32.0).round() as i32;
            let pitch = (-dz.atan2(dx.hypot(dy)) * 1000.0).round() as i16;
            let pose = super::super::SpritePose {
                kind: super::super::KIND_VEHICLE,
                owner: round.side.into(),
                facing: 0,
                frame: 0,
                turret_yaw32: None,
                turret_model: 0,
                chassis_yaw32: Some(yaw.rem_euclid(360 * 32) as u16),
                incline: super::super::Incline::default().with_pitch(pitch),
                panicked: false,
                stance: None,
                idle: None,
            };
            for shadow in [true, false] {
                if shadow && !model.shadow {
                    continue;
                }
                let lift = if shadow {
                    let Some(lift) = shadow_lift(land, round.at) else {
                        continue;
                    };
                    lift
                } else {
                    0
                };
                let clock = crate::art::Playback::of(now, round.id);
                if let Some((img, ox, oy)) =
                    self.flight_sprite(lib, &model.model, clock, pose, None, shadow)
                {
                    c.blit(img, x + 556 - cam.0 + ox, y + 480 - cam.1 + oy + lift);
                }
            }
        }
        self.effects.rounds.flying = flying;
    }

    pub(crate) fn paint_trails(&self, c: &mut Canvas, cam: Point, now: u32) {
        let offset = (556 - cam.0, 480 - cam.1);
        for bolt in self.effects.rounds.bolts.iter().rev() {
            bolt.paint(c, offset, now);
        }
        for segment in self.effects.rounds.lines.iter().rev() {
            segment.paint(c, offset, now);
        }
    }

    pub(crate) fn paint_rounds(&mut self, c: &mut Canvas, land: &Terrain, cam: Point, now: u32) {
        let fx = &mut self.effects;
        let offset = (556 - cam.0, 480 - cam.1);
        for flash in &fx.rounds.flashes {
            let age = if flash.clock != 0 {
                flash.age
            } else {
                now.saturating_sub(flash.tick)
            };
            let Some(frame) = flash.clip.index(age, false) else {
                continue;
            };
            paint(
                c,
                &mut fx.drawn,
                &flash.clip,
                flash.id,
                frame,
                flash.at.0 + offset.0,
                flash.at.1 + offset.1,
            );
        }
        for round in &fx.rounds.flying {
            if now < round.tick || (round.sampled && !round.has_position_at(now)) {
                continue;
            }
            let Some(clip) = &round.plan.body else {
                continue;
            };
            let frame = if round.plan.rotates && clip.frames.len() >= 32 {
                shell_index(round.at, round.direction.unwrap_or(round.aim))
            } else {
                0
            };
            let (x, y) = project(round.at);
            if let Some(shadow) = round.plan.shadows.get(frame)
                && let Some(lift) = shadow_lift(land, round.at)
                && let Some(cel) = clip.frames[frame].get_or_init(|| clip.decode(frame))
            {
                let mask = shadow.get_or_init(|| {
                    let mut pixels = vec![0; cel.image.pixels.len()];
                    for (dest, src) in as_pixels_mut(&mut pixels)
                        .iter_mut()
                        .zip(as_pixels(&cel.image.pixels))
                    {
                        dest[3] = src[3] / 2;
                    }
                    crate::canvas::Image::new(cel.image.w, cel.image.h, pixels)
                });
                c.blit(mask, x + offset.0 + cel.dx, y + lift + offset.1 + cel.dy);
            }
            paint(
                c,
                &mut fx.drawn,
                clip,
                round.id,
                frame,
                x + offset.0,
                y + offset.1,
            );
        }
    }
}

enum Trail<'a> {
    Line(Segment),
    Smoke(&'a str, Point, u32, u32),
}

impl Round {
    fn has_position_at(&self, now: u32) -> bool {
        self.direction.is_some() && self.tick.saturating_add(self.elapsed) == now
    }

    /// Guided missiles and shells aimed at moving vehicles share the
    /// simulation's physical samples. Once a round adopts that clock it
    /// must never also spend the analytic arc's launch or hold steps.
    fn progress_samples(
        &mut self,
        now: u32,
        samples: &[MissileSample],
        hidden: bool,
        mut emit: impl FnMut(Trail<'_>),
    ) -> Option<bool> {
        if hidden {
            self.sampled = true;
            self.pending_launch = false;
        }
        if !self.sampled && (self.arc.is_none() || samples.is_empty()) {
            return None;
        }
        let key = (self.tick, self.id, self.slot);
        let i = samples.partition_point(|s| s.key() < key);
        for s in samples[i..]
            .iter()
            .take_while(|s| s.key() == key && s.tick <= now)
        {
            let age = s.tick.saturating_sub(self.tick);
            if self.sampled && self.direction.is_some() && age <= self.elapsed {
                continue;
            }
            self.sampled = true;
            self.pending_launch = false;
            let continuous = self.direction.is_some() && age == self.elapsed.saturating_add(1);
            self.elapsed = age;
            let previous = self.at;
            let [x, y, z] = s.position.map(f64::from);
            self.at = (x, z, y);
            let [dx, dy, dz] = s.velocity.map(|v| f64::from(v) / 4096.0);
            self.direction = Some((x + dx, z + dz, y + dy));
            if continuous && let Some(line) = self.plan.line {
                line.connect(previous, self.at, s.tick, now, &mut emit);
            }
            if let Some(FlightKind::Rocket { rising }) = self.plan.voxel.as_ref().map(|v| v.kind) {
                // The pause and the lift share one exhaust cadence. Moving
                // trailers and takeoff audio follow the same motor sample.
                if (rising && s.motor_age.is_none() && age.is_multiple_of(24))
                    || (!rising && s.motor_age == Some(0))
                {
                    emit(Trail::Smoke("V3TAKOFF", project(self.at), s.tick, self.id));
                }
                if s.motor_age.is_some_and(|t| t.is_multiple_of(3)) {
                    emit(Trail::Smoke("V3TRAIL", project(self.at), s.tick, self.id));
                }
            }
            if let Some((kind, delay)) = &self.plan.smoke
                && age % *delay == 0
            {
                emit(Trail::Smoke(kind, project(self.at), s.tick, self.id));
            }
        }
        self.sampled.then_some(hidden || self.has_position_at(now))
    }

    fn progress_with_holds(
        &mut self,
        now: u32,
        holds: &[RoundHold],
        mut emit: impl FnMut(Trail<'_>),
    ) -> bool {
        if !holds.is_empty() {
            let key = (self.tick, self.id, self.slot);
            let i = holds.partition_point(|h| h.key() < key);
            for h in holds[i..].iter().take_while(|h| h.key() == key) {
                // Consecutive holds can begin on the launch visit, before
                // there is any elapsed movement to disambiguate a repaint.
                if h.tick > now || (self.held != 0 && h.tick <= self.last_hold) {
                    continue;
                }
                if h.tick > self.tick && !self.progress(h.tick - 1, &mut emit) {
                    return false;
                }
                self.held = self.held.saturating_add(1);
                self.last_hold = h.tick;
            }
        }
        self.progress(now, emit)
    }

    fn progress(&mut self, now: u32, mut emit: impl FnMut(Trail<'_>)) -> bool {
        let Some(age) = now.checked_sub(self.tick.saturating_add(self.held)) else {
            return now >= self.tick;
        };
        // A projectile exists at its socket as soon as it is fired. Only
        // the first actual visit advances it and emits the initial trail.
        if self.pending_launch {
            self.pending_launch = false;
            if let Some([vx, vy, vz, g]) = self.arc {
                self.at.0 += f64::from(vx);
                self.at.2 += f64::from(vy);
                self.at.1 += f64::from(vz - g);
            }
            if let Some((kind, _)) = &self.plan.smoke {
                emit(Trail::Smoke(
                    kind,
                    project(self.at),
                    self.tick + self.held,
                    self.id,
                ));
            }
        }
        let end = age.min(self.duration);
        if end <= self.elapsed {
            return end < self.duration;
        }
        if self.plan.line.is_none() && self.plan.smoke.is_none() {
            self.advance_to(end);
        } else {
            while self.elapsed < end {
                let previous = self.at;
                self.advance_to(self.elapsed + 1);
                let tick = self.tick + self.held + self.elapsed;
                if let Some(line) = self.plan.line {
                    line.connect(previous, self.at, tick, now, &mut emit);
                }
                if let Some((kind, delay)) = &self.plan.smoke
                    && self.elapsed < self.duration
                    && self.elapsed.is_multiple_of(*delay)
                {
                    emit(Trail::Smoke(kind, project(self.at), tick, self.id));
                }
            }
        }
        end < self.duration
    }

    /// Solve the remaining arc in leptons using the time supplied by the simulation.
    /// With zero gravity this steers toward the latest visible target without
    /// retroactively moving the missile when the target changes course.
    fn advance_to(&mut self, end: u32) {
        let dt = f64::from(end - self.elapsed);
        if let Some([vx, vy, vz, g]) = self.arc {
            let sum = dt * (f64::from(self.elapsed) + f64::from(end) + 3.0) * 0.5;
            self.at.0 += f64::from(vx) * dt;
            self.at.2 += f64::from(vy) * dt;
            self.at.1 += f64::from(vz) * dt - f64::from(g) * sum;
            self.elapsed = end;
            return;
        }
        let left = f64::from(self.duration - self.elapsed);
        let t = dt / left;
        self.at.0 += (self.aim.0 - self.at.0) * t;
        self.at.1 += (self.aim.1 - self.at.1) * t;
        self.at.2 += (self.aim.2 - self.at.2) * t;
        self.elapsed = end;
    }
}

impl Line {
    fn connect<'a>(
        self,
        previous: World,
        current: World,
        tick: u32,
        now: u32,
        emit: &mut impl FnMut(Trail<'a>),
    ) {
        if previous == current {
            return;
        }
        // The leading endpoint belongs to this segment. Vertical segments
        // keep their new endpoint first, even while the missile descends.
        let (mut a, mut b) = (project(current), project(previous));
        if a.0 > b.0 {
            std::mem::swap(&mut a, &mut b);
        }
        let depth_steps = (height_pixels(current.1) - height_pixels(previous.1)).abs();
        let segment = Segment {
            a,
            b,
            depth_steps,
            tick,
            line: self,
        };
        if segment.alpha(now) >= 8 {
            emit(Trail::Line(segment));
        }
    }
}

impl Segment {
    fn alpha(&self, now: u32) -> u8 {
        // The first decrement occurs on the update that records the point.
        let age = now.wrapping_sub(self.tick).saturating_add(1);
        255u32.saturating_sub(age.saturating_mul(u32::from(self.line.decrement))) as u8
    }

    fn paint(&self, c: &mut Canvas, offset: Point, now: u32) {
        let strength = u32::from(self.alpha(now));
        if strength < 8 {
            return;
        }
        let (x, y) = (self.a.0 + offset.0, self.a.1 + offset.1);
        let (tx, ty) = (self.b.0 + offset.0, self.b.1 + offset.1);
        if x.max(tx) < 0 || x.min(tx) >= 1112 || y.max(ty) < 0 || y.min(ty) >= 960 {
            return;
        }
        // Step in three dimensions. During a steep climb several consecutive
        // depth samples can cover the same pixel, each contributing light.
        let (dx, dy) = (i64::from(tx - x), i64::from(ty - y));
        let count = dx.abs().max(dy.abs()).max(i64::from(self.depth_steps));
        let add = self.line.color.map(|v| (u32::from(v) * strength) >> 8);
        let (mut px, mut py) = (x, y);
        let (mut ex, mut ey) = (-count, -count);
        for _ in 0..count {
            if (0..1112).contains(&px) && (0..960).contains(&py) {
                let pos = (py as usize * c.w + px as usize) * 4;
                for ((v, src), mask) in c.pixels[pos..pos + 3]
                    .iter_mut()
                    .zip(add)
                    .zip([248, 252, 248])
                {
                    let base = (u32::from(*v & mask) * (256 - strength)) >> 8;
                    *v = (((base + src) * 127) >> 7) as u8 & mask;
                }
            }
            ex += dx.abs() * 2;
            ey += dy.abs() * 2;
            if ex > 0 {
                px += dx.signum() as i32;
                ex -= count * 2;
            }
            if ey > 0 {
                py += dy.signum() as i32;
                ey -= count * 2;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::{beam_cell_world3, beam_muzzle_world3};

    #[test]
    fn rounds_separate_ground_projection_height_and_shadow_displacement() {
        assert_eq!(project((13028., 327., 17249.)), (-494, 1727));
        assert_eq!(project((13038., 374., 17251.)), (-493, 1720));
        assert_eq!(height_pixels(727.), 104);
        assert_eq!(height_pixels(728.), 105);
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(4, 4, 2, 13)]);
        let high = flight_origin(&land, 4, 4, 4, 104);
        assert_eq!(high, (1024., 728., 1024.));
        assert_eq!(project(high), (0, 15));
        let shadow = |z| shadow_lift(&land, (1024., z, 1024.));
        assert_eq!(shadow(164.), None);
        assert_eq!(shadow(208.), None);
        assert_eq!(shadow(327.), Some(17));
    }

    #[test]
    #[ignore = "requires a local game data directory in RERA21_ASSETS"]
    fn mounted_rounds_do_not_share_the_animation_palette_cache() {
        let root = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        let lib = Library::open(&[root], "yuri").unwrap();
        let rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
        let mut art = Art::new(&lib, "yuri", "urban", rules);
        let palette = Palette::parse(&lib.read("palette.pal").unwrap()).unwrap();
        let animation = Palette::parse(&lib.read("anim.pal").unwrap()).unwrap();
        for name in ["120MM", "DRAGON"] {
            let clip = art.clip(&lib, name).unwrap();
            let body = art.round_body(&lib, name).unwrap();
            assert_eq!(body.palette, palette);
            assert_eq!(clip.palette, animation);
            assert!(Rc::ptr_eq(&body, &art.round_body(&lib, name).unwrap()));
            assert!(Rc::ptr_eq(&clip, &art.clip(&lib, name).unwrap()));
        }
    }

    #[test]
    fn vertical_trail_blends_each_depth_sample_from_the_new_end() {
        let line = Line {
            color: [216, 216, 255],
            decrement: 16,
        };
        let mut c = Canvas::new();
        c.clear([64, 64, 64, 255]);
        let segment = Segment {
            a: (5, 10),
            b: (5, 13),
            depth_steps: 4,
            tick: 30,
            line,
        };
        segment.paint(&mut c, (0, 0), 30);
        let pixel = |y: usize| &c.pixels[(y * c.w + 5) * 4..][..4];
        assert_eq!(pixel(10), [200, 200, 240, 255]);
        assert_eq!(pixel(11), [208, 212, 248, 255]);
        assert_eq!(pixel(12), pixel(10));
        assert_eq!(pixel(13), [64, 64, 64, 255]);
    }

    #[test]
    fn first_guided_sample_does_not_connect_to_the_launcher() {
        let mut missile = flight(0.);
        missile.sampled = true;
        Rc::get_mut(&mut missile.plan).unwrap().line = Some(Line {
            color: [255; 3],
            decrement: 16,
        });
        let first = MissileSample {
            motor_age: None,
            from: missile.id,
            slot: 0,
            launched: missile.tick,
            tick: missile.tick,
            position: [13028, 17249, 327],
            velocity: [0, 0, 0],
        };
        let samples = [
            first,
            MissileSample {
                tick: first.tick + 1,
                ..first
            },
            MissileSample {
                tick: first.tick + 2,
                position: [13032, 17250, 349],
                ..first
            },
        ];
        let mut segments = Vec::new();
        for _ in 0..2 {
            missile.progress_samples(first.tick + 2, &samples, false, |e| {
                if let Trail::Line(seg) = e {
                    segments.push(seg)
                }
            });
        }
        assert_eq!(segments.len(), 1);
        assert_eq!((segments[0].a, segments[0].b), ((-494, 1724), (-494, 1727)));
    }

    #[test]
    fn shroud_gap_preserves_flight_without_connecting_across_hidden_ticks() {
        let check = |batched: bool| {
            let mut missile = flight(0.);
            missile.sampled = true;
            Rc::get_mut(&mut missile.plan).unwrap().line = Some(Line {
                color: [255; 3],
                decrement: 16,
            });
            let start = MissileSample {
                motor_age: None,
                from: missile.id,
                slot: missile.slot,
                launched: missile.tick,
                tick: missile.tick,
                position: [13028, 17249, 327],
                velocity: [0; 3],
            };
            let next = MissileSample {
                tick: start.tick + 2,
                position: [13100, 17250, 349],
                ..start
            };
            let end = MissileSample {
                tick: start.tick + 3,
                position: [13140, 17250, 355],
                ..start
            };
            let mut lines = Vec::new();
            let mut emit = |e: Trail<'_>| {
                if let Trail::Line(seg) = e {
                    lines.push((seg.a, seg.b));
                }
            };
            if batched {
                assert_eq!(
                    missile.progress_samples(end.tick, &[start, next, end], false, &mut emit),
                    Some(true)
                );
            } else {
                assert_eq!(
                    missile.progress_samples(start.tick, &[start], false, &mut emit),
                    Some(true)
                );
                assert_eq!(
                    missile.progress_samples(start.tick + 1, &[], true, &mut emit),
                    Some(true)
                );
                assert!(!missile.has_position_at(start.tick + 1));
                assert_eq!(
                    missile.progress_samples(next.tick, &[next], false, &mut emit),
                    Some(true)
                );
                assert_eq!(
                    missile.progress_samples(end.tick, &[end], false, &mut emit),
                    Some(true)
                );
            }
            assert!(missile.has_position_at(end.tick));
            assert_eq!(
                missile.progress_samples(end.tick + 1, &[], false, &mut emit),
                Some(false)
            );
            assert_eq!(lines.len(), 1);
            lines
        };
        assert_eq!(check(false), check(true));
    }

    #[test]
    fn projectile_can_borrow_house_colors_unless_art_uses_animation_colors() {
        let rules = Ini::parse(
            b"[A]\nImage=Body\nFirersPalette=yes\n[B]\nImage=Trail\nFirersPalette=true\n[C]\nImage=Body",
        ).unwrap();
        let art = Ini::parse(b"[Body]\nRotates=yes\n[Trail]\nAnimPalette=yes").unwrap();
        assert!(uses_firer_palette(&rules, &art, "A"));
        assert!(!uses_firer_palette(&rules, &art, "B"));
        assert!(!uses_firer_palette(&rules, &art, "C"));
    }

    #[test]
    fn direct_voxels_use_the_image_layer_and_the_projectile_shadow_flag() {
        let rules =
            Ini::parse(b"[Launcher]\nProjectile=Round\n[Round]\nImage=Hull\nShadow=no").unwrap();
        let art = Ini::parse(b"[Hull]\nVoxel=yes\nFlat=yes\n[Pod]\nVoxel=yes\n[Sheet]\nFlat=yes")
            .unwrap();
        let (_, image, shadow) = weapon_parts(&rules, Some("Launcher"), false);
        let hull = FlightModel::projectile(&art, image.unwrap(), shadow).unwrap();
        assert_eq!(hull.kind, FlightKind::Surface);
        assert!(!hull.shadow);
        let pod = FlightModel::projectile(&art, "Pod", true).unwrap();
        assert_eq!(pod.kind, FlightKind::Air);
        assert!(pod.shadow);
        assert!(FlightModel::projectile(&art, "Sheet", true).is_none());
    }

    #[test]
    fn weapon_slot_separates_muzzle_flight_and_impact() {
        let rules = Ini::parse(
            b"[Unit]\nPrimary=Gun\nSecondary=MG\n\
            [Gun]\nProjectile=Shell\nWarhead=Hit\nAnim=Flash\n[Shell]\nImage=Body\nArcing=yes\n\
            [Hit]\nAnimList=Blast\n[MG]\nProjectile=Ray\nAnim=N,NE,E,SE,S,SW,W,NW\n\
            [Ray]\nImage=Hidden\nInviso=yes",
        )
        .unwrap();
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(false, None, None, false).name(&rules, "Unit"),
                false
            ),
            ("Flash", Some("Body"), true)
        );
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(true, None, None, false).name(&rules, "Unit"),
                false
            ),
            ("N,NE,E,SE,S,SW,W,NW", None, false)
        );
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(false, None, None, false).name(&rules, "Missing"),
                false
            ),
            ("", None, false)
        );
    }

    #[test]
    fn launch_rank_controls_ordinary_weapons_independently_per_slot() {
        let rules = Ini::parse(
            b"[Unit]\nPrimary=A\nSecondary=B\nElitePrimary=C\n[A]\nAnim=One\n[B]\nAnim=Two\n[C]\nAnim=Three",
        ).unwrap();
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(false, None, None, false).name(&rules, "Unit"),
                false
            )
            .0,
            "One"
        );
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(false, None, None, true).name(&rules, "Unit"),
                false
            )
            .0,
            "Three"
        );
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(true, None, None, true).name(&rules, "Unit"),
                false
            )
            .0,
            "Two"
        );
    }

    #[test]
    fn infantry_muzzle_cache_separates_rank_and_firing_platform() {
        let rules = Ini::parse(
            b"[Crew]
Primary=Open
ElitePrimary=Rapid
OccupyWeapon=Guard
EliteOccupyWeapon=Sharp",
        )
        .unwrap();
        let mut keys = std::collections::HashSet::new();
        for (elite, direct, sheltered) in [(false, "Open", "Guard"), (true, "Rapid", "Sharp")] {
            let gun = LaunchWeapon::new(false, None, None, elite);
            let post = LaunchWeapon {
                occupied: true,
                ..gun
            };
            assert_eq!(gun.name(&rules, "Crew"), Some(direct));
            assert_eq!(post.name(&rules, "Crew"), Some(sheltered));
            assert!(keys.insert(gun.slot(false)));
            assert!(keys.insert(gun.slot(true)));
            assert!(keys.insert(post.slot(false)));
        }
    }

    #[test]
    fn numbered_loadouts_do_not_reuse_the_default_muzzle() {
        let rules = Ini::parse(b"[Car]\nPrimary=A\nWeapon1=B\nWeapon7=C\nEliteWeapon7=D").unwrap();
        let names = [
            (None, false, "A"),
            (Some(0), true, "B"),
            (Some(6), false, "C"),
            (Some(6), true, "D"),
        ];
        let mut keys = std::collections::HashSet::new();
        for (mode, elite, expected) in names {
            let weapon = LaunchWeapon::new(false, None, mode, elite);
            assert_eq!(weapon.name(&rules, "Car"), Some(expected));
            assert!(keys.insert(weapon.slot(false)));
            assert!(keys.insert(weapon.slot(true)));
        }
    }

    #[test]
    fn rotary_flash_uses_the_launch_pair_and_rank() {
        let rules = Ini::parse(
            b"[Unit]\nPrimary=A\nWeapon3=B\nWeapon4=C\nEliteWeapon4=D\n[A]\nAnim=Spin1\n[B]\nAnim=Spin2\n[C]\nAnim=Air2\n[D]\nAnim=EliteAir2",
        ).unwrap();
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(false, Some((1, false)), None, false).name(&rules, "Unit"),
                false
            )
            .0,
            "Spin2"
        );
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(true, Some((1, false)), None, false).name(&rules, "Unit"),
                false
            )
            .0,
            "Air2"
        );
        assert_eq!(
            weapon_parts(
                &rules,
                LaunchWeapon::new(true, Some((1, true)), None, false).name(&rules, "Unit"),
                false
            )
            .0,
            "EliteAir2"
        );
    }

    #[test]
    fn map_bearings_pick_clockwise_flash_and_counterclockwise_missile() {
        assert_eq!(flash_index(45 * 32, 8), 0);
        assert_eq!(flash_index(0, 8), 1);
        assert_eq!(flash_index(270 * 32, 8), 3);
        assert_eq!(flash_index(270 * 32, 1), 0);
        let at = (0.0, 0.0, 0.0);
        assert_eq!(shell_index(at, (-1.0, 0.0, -1.0)), 0);
        assert_eq!(shell_index(at, (0.0, 0.0, -1.0)), 28);
        assert_eq!(shell_index(at, (1.0, 0.0, 0.0)), 20);
    }

    fn flight(gravity: f64) -> Round {
        Round {
            side: 0,
            slot: 0,
            sampled: false,
            pending_launch: false,
            direction: None,
            id: 7,
            tracking: None,
            arc: (gravity > 0.0).then_some([74, 0, 26, gravity as i32]),
            tick: 90_000,
            duration: 8,
            elapsed: 0,
            held: 0,
            last_hold: 0,
            at: beam_muzzle_world3(2, 2, 4, 0, 100, -150),
            aim: beam_cell_world3(6, 2, 2),
            plan: Rc::new(Plan { ..Plan::default() }),
        }
    }

    #[test]
    fn physical_shell_visits_replace_analytic_ticks_and_outlive_the_estimate() {
        let mut shell = flight(6.0);
        shell.pending_launch = true;
        shell.duration = 1;
        shell.plan = Rc::new(Plan {
            smoke: Some(("trail".into(), 1)),
            ..Plan::default()
        });
        let launch = MissileSample {
            motor_age: None,
            from: shell.id,
            slot: shell.slot,
            launched: shell.tick,
            tick: shell.tick,
            position: [1000, 2000, 300],
            velocity: [61, -41, 36].map(|v| v * 4096),
        };
        let samples = [
            launch,
            MissileSample {
                tick: 90_001,
                ..launch
            },
            MissileSample {
                tick: 90_002,
                position: [1061, 1959, 330],
                ..launch
            },
        ];
        let mut particles = Vec::new();
        for _ in 0..2 {
            assert_eq!(
                shell.progress_samples(90_002, &samples, false, |event| {
                    if let Trail::Smoke(_, _, tick, _) = event {
                        particles.push(tick);
                    }
                }),
                Some(true)
            );
            assert_eq!(shell.at, (1061., 330., 1959.));
            assert_eq!(shell.direction, Some((1122., 366., 1918.)));
            assert!(!shell.pending_launch);
        }
        assert_eq!(particles, [90_000, 90_001, 90_002]);
        assert_eq!(
            shell.progress_samples(90_003, &[], false, |_| {}),
            Some(false)
        );
    }

    #[test]
    fn physical_samples_are_scoped_to_one_launch_and_slot() {
        let mut shell = flight(6.0);
        let other = MissileSample {
            motor_age: None,
            from: shell.id,
            slot: 1,
            launched: shell.tick,
            tick: shell.tick,
            position: [1, 2, 3],
            velocity: [4096, 0, 0],
        };
        let at = shell.at;
        assert_eq!(
            shell.progress_samples(90_000, &[other], false, |_| {}),
            None
        );
        assert_eq!(shell.at, at);
        assert!(shell.progress_with_holds(90_001, &[], |_| {}));
        assert_eq!(shell.at.0, at.0 + 74.);
        let mut missile = flight(0.);
        missile.sampled = true;
        missile.slot = 1;
        assert_eq!(
            missile.progress_samples(90_000, &[other], false, |_| {}),
            Some(true)
        );
        assert_eq!(missile.at, (1., 3., 2.));
        assert_eq!(
            missile.progress_samples(90_001, &[], false, |_| {}),
            Some(false)
        );
    }

    #[test]
    fn consecutive_holds_can_delay_the_first_visible_sample() {
        let mut shell = flight(6.0);
        shell.pending_launch = true;
        let at = shell.at;
        let first = RoundHold {
            launched: shell.tick,
            from: shell.id,
            slot: 0,
            tick: shell.tick,
        };
        let holds = [
            first,
            RoundHold {
                tick: first.tick + 1,
                ..first
            },
        ];
        for now in [90_000, 90_001, 90_001] {
            assert!(shell.progress_with_holds(now, &holds, |_| {}));
            assert_eq!(shell.elapsed, 0);
            assert_eq!(shell.at, at);
        }
        assert_eq!(shell.held, 2);
        for _ in 0..2 {
            assert!(shell.progress_with_holds(90_002, &holds, |_| {}));
            assert_eq!(shell.at, (at.0 + 74., at.1 + 20., at.2));
        }
        assert!(shell.progress_with_holds(90_003, &holds, |_| {}));
        assert_eq!(shell.elapsed, 1);
    }

    #[test]
    fn repeated_batch_holds_only_the_matching_round_and_never_advances_on_repaint() {
        let mut shell = flight(6.0);
        let mut expected = flight(6.0);
        let hold = RoundHold {
            launched: 90_000,
            from: 7,
            slot: 0,
            tick: 90_003,
        };
        let holds = [
            RoundHold { from: 6, ..hold },
            hold,
            RoundHold { slot: 1, ..hold },
        ];
        expected.advance_to(2);
        for _ in 0..2 {
            assert!(shell.progress_with_holds(90_003, &holds, |_| {}));
            assert_eq!(shell.at, expected.at);
            assert_eq!(shell.held, 1);
        }
        expected.advance_to(7);
        assert!(shell.progress_with_holds(90_008, &holds, |_| {}));
        assert_eq!(shell.at, expected.at);
        assert!(!shell.progress_with_holds(90_009, &holds, |_| {}));
    }

    #[test]
    fn multi_tick_arc_matches_single_steps_and_preserves_the_launch_velocity() {
        let mut batch = flight(6.0);
        let mut single = flight(6.0);
        let start = batch.at;
        batch.advance_to(4);
        for tick in 1..=4 {
            single.advance_to(tick);
        }
        assert_eq!(project(batch.at), project(single.at));
        assert_eq!(batch.at.1 - start.1, 20.0);
        assert_eq!(batch.at.0 - start.0, 296.0);
        batch.advance_to(8);
        assert_eq!(batch.at.1 - start.1, -56.0);
    }

    #[test]
    fn guidance_uses_remaining_time_and_never_restarts_from_the_muzzle() {
        let mut round = flight(0.0);
        round.advance_to(4);
        let at = round.at;
        round.aim = beam_cell_world3(3, 4, 0);
        round.advance_to(6);
        assert_eq!(round.at.0, (at.0 + round.aim.0) / 2.0);
        round.advance_to(8);
        assert_eq!(project(round.at), project(round.aim));
    }

    #[test]
    fn batched_trail_ticks_are_emitted_once_and_stop_before_impact() {
        let mut round = flight(0.0);
        Rc::get_mut(&mut round.plan).unwrap().smoke = Some(("Smoke".into(), 2));
        let mut ticks = Vec::new();
        let mut capture = |sample: Trail<'_>| {
            if let Trail::Smoke(name, _, tick, id) = sample {
                assert_eq!((name, id), ("Smoke", 7));
                ticks.push(tick);
            }
        };
        assert!(round.progress(90_005, &mut capture));
        assert!(round.progress(90_005, &mut capture));
        assert!(!round.progress(90_011, &mut capture));
        assert_eq!(ticks, [90_002, 90_004, 90_006]);
    }

    #[test]
    fn repaint_moves_with_the_camera_without_restarting_a_flash_or_advancing_a_shell() {
        use super::super::{Cel, Image, OnceCell, Palette};
        let clip = |name: &str| {
            let frame = Cel {
                dx: 0,
                dy: 0,
                image: Image::new(1, 1, vec![80, 160, 240, 255]),
            };
            Rc::new(Clip {
                running_frames: 0,
                full_light: true,
                above_fog: false,
                name: name.to_owned(),
                bounds: Vec::new(),
                bytes: Vec::new(),
                palette: Palette::parse(&[0; 768]).unwrap(),
                first: 0,
                rate: 900,
                normalized: false,
                opacity: Some(255),
                frames: vec![OnceCell::from(Some(frame))],
            })
        };
        let mut art = Art::bare_beams_host();
        art.enable_effect_report();
        let mut shell = flight(6.0);
        Rc::get_mut(&mut shell.plan).unwrap().body = Some(clip("Body"));
        let origin = project(shell.at);
        art.effects.rounds.flashes.push(Flash {
            at: origin,
            id: shell.id,
            tick: shell.tick,
            clock: 0,
            age: 0,
            clip: clip("Flash"),
        });
        art.effects.rounds.flying.push(shell);
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(2, 2, 0, 13)]);
        let mut canvas = Canvas::new();
        art.paint_rounds(&mut canvas, &land, origin, 90_000);
        assert_eq!(
            art.effect_report(),
            [(7, "Flash", 0, 556, 480), (7, "Body", 0, 556, 480)]
        );
        art.reset_effect_report();
        art.paint_rounds(&mut canvas, &land, (origin.0 + 10, origin.1), 90_000);
        assert_eq!(
            art.effect_report(),
            [(7, "Flash", 0, 546, 480), (7, "Body", 0, 546, 480)]
        );
        let shell = &mut art.effects.rounds.flying[0];
        assert!(shell.progress(90_004, |_| unreachable!()));
        let now = project(shell.at);
        assert_ne!(now, origin);
        art.reset_effect_report();
        art.paint_rounds(&mut canvas, &land, now, 90_004);
        assert_eq!(art.effect_report(), [(7, "Body", 0, 556, 480)]);
    }

    #[test]
    fn trailers_require_authored_art_and_expire_on_sim_ticks() {
        let art = Ini::parse(
            b"[Rocket]\nUseLineTrail=yes\nLineTrailColor=216,216,255\n\
            LineTrailColorDecrement=16\n[Other]\nTrailer=Smoke\nSpawnDelay=2\n",
        )
        .unwrap();
        assert_eq!(smoke_spec(&art, "Rocket"), None);
        assert_eq!(smoke_spec(&art, "Other"), Some(("Smoke".into(), 2)));
        assert_eq!(line_spec(&art, "Other"), None);
        let line = line_spec(&art, "Rocket").unwrap();
        assert_eq!(line.color, [216, 216, 255]);
        let seg = Segment {
            a: (0, 0),
            b: (2, 3),
            depth_steps: 4,
            tick: 90_000,
            line,
        };
        assert_eq!(seg.alpha(90_000), 239);
        assert_eq!(seg.alpha(90_014), 15);
        assert_eq!(seg.alpha(90_015), 0);
    }
}
