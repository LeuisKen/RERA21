//! Fire-time effects. The impact animation has its own event and lifetime.
use super::{
    Art, Canvas, Clip, Library, Terrain, flag_yes, paint, resolve_art_section, resolve_rules_image,
};
use crate::art::{beam_cell_world3, beam_muzzle_world3, beam_world3_to_iso};
use rera21_assets::ini::Ini;
use rera21_match::battle::{ShotDto, UnitDto};
use std::{collections::HashMap, rc::Rc};

type Point = (i32, i32);
type World = (f64, f64, f64);

#[derive(Default)]
pub(super) struct Rounds {
    plans: HashMap<String, [Option<Rc<Plan>>; 2]>,
    flashes: Vec<Flash>,
    flying: Vec<Round>,
    lines: Vec<Segment>,
}

#[derive(Default)]
struct Plan {
    flashes: Vec<Option<Rc<Clip>>>,
    offset: Point,
    body: Option<Rc<Clip>>,
    rotates: bool,
    gravity: f64,
    smoke: Option<(String, u32)>,
    line: Option<Line>,
}

struct Flash {
    id: u32,
    tick: u32,
    at: Point,
    clip: Rc<Clip>,
}

struct Round {
    id: u32,
    tracking: Option<(u32, u8)>,
    tick: u32,
    duration: u32,
    elapsed: u32,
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
    tick: u32,
    line: Line,
}

fn project(at: World) -> Point {
    beam_world3_to_iso(at.0, at.1, at.2)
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

fn weapon_parts<'a>(
    rules: &'a Ini,
    tid: &str,
    secondary: bool,
) -> (&'a str, Option<&'a str>, bool) {
    let slot = if secondary { "Secondary" } else { "Primary" };
    let Some(weapon) = rules.get(tid, slot).and_then(stem) else {
        return ("", None, false);
    };
    let flashes = if flag_yes(rules.get(weapon, "LimboLaunch")) {
        ""
    } else {
        rules.get(weapon, "Anim").unwrap_or("")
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
        flag_yes(rules.get(proj, "Arcing")),
    )
}

// Muzzle lists run clockwise from screen north. Map north projects northeast.
fn flash_index(yaw32: u16, count: usize) -> usize {
    if count == 1 {
        return 0;
    }
    ((45 * 32 - i32::from(yaw32) + 45 * 16).rem_euclid(360 * 32) / (45 * 32)) as usize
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
    fn round_body(&mut self, lib: &Library, name: &str) -> Option<Rc<Clip>> {
        if flag_yes(self.art_ini.get(name, "Voxel")) {
            return None;
        }
        if flag_yes(self.art_ini.get(name, "AnimPalette")) {
            return self.clip(lib, name);
        }
        // Projectile images normally use the current theater's unit palette.
        let key = format!("round:{name}");
        if let Some(clip) = self.effects.clips.get(&key) {
            return clip.clone();
        }
        let clip = Clip::load(lib, &self.art_ini, name, self.palette.clone()?, None).map(Rc::new);
        self.effects.clips.insert(key, clip.clone());
        clip
    }

    fn round_plan(&mut self, lib: &Library, tid: &str, secondary: bool) -> Rc<Plan> {
        let slot = usize::from(secondary);
        if let Some(plan) = self
            .effects
            .rounds
            .plans
            .get(tid)
            .and_then(|p| p[slot].as_ref())
        {
            return Rc::clone(plan);
        }
        let (anim, image, arcing) = weapon_parts(&self.rules, tid, secondary);
        let image = image.map(str::to_owned);
        let names = anim.to_owned();
        let mut plan = Plan::default();
        if !names.is_empty() {
            plan.flashes = names
                .split(',')
                .map(|name| stem(name).and_then(|n| self.clip(lib, n)))
                .collect();
            let art =
                resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, tid), tid);
            plan.offset = pixel_offset(&self.art_ini, &art, secondary).unwrap_or_default();
        }
        if let Some(name) = image {
            plan.body = self.round_body(lib, &name);
            plan.rotates = flag_yes(self.art_ini.get(&name, "Rotates"));
            plan.smoke = smoke_spec(&self.art_ini, &name);
            plan.line = line_spec(&self.art_ini, &name);
            if arcing {
                plan.gravity = self
                    .rules
                    .get("AudioVisual", "Gravity")
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .filter(|g| g.is_finite() && *g >= 0.0)
                    .unwrap_or(6.0);
            }
        }
        let plan = Rc::new(plan);
        self.effects.rounds.plans.entry(tid.to_owned()).or_default()[slot] = Some(Rc::clone(&plan));
        plan
    }

    pub(crate) fn note_round(
        &mut self,
        lib: &Library,
        land: &Terrain,
        units: &[UnitDto],
        shot: &ShotDto,
        delta: (i32, i32, i32),
    ) {
        if shot.beam.is_some() || shot.from == 0 {
            return;
        }
        let Some(tid) = unit(units, shot.from).and_then(|u| u.type_id.as_deref()) else {
            return;
        };
        let plan = self.round_plan(lib, tid.trim(), shot.slot != 0);
        let source_z = land.z_at(shot.x, shot.y).saturating_add(shot.source_lift);
        let at = beam_muzzle_world3(shot.x, shot.y, source_z, delta.0, delta.1, delta.2);
        let index = flash_index(shot.yaw32, plan.flashes.len());
        if let Some(Some(clip)) = plan.flashes.get(index) {
            let (x, y) = project(at);
            self.effects.rounds.flashes.push(Flash {
                id: shot.from,
                tick: shot.tick,
                clip: Rc::clone(clip),
                at: (x + plan.offset.0, y + plan.offset.1),
            });
        }
        if shot.flight == 0 || (plan.body.is_none() && plan.smoke.is_none() && plan.line.is_none())
        {
            return;
        }
        let target_z = land.z_at(shot.tx, shot.ty).saturating_add(shot.target_lift);
        let aim = beam_cell_world3(shot.tx, shot.ty, target_z);
        if let Some((kind, _)) = &plan.smoke {
            self.trail_particle(lib, kind, project(at), shot.tick, shot.from);
        }
        self.effects.rounds.flying.push(Round {
            id: shot.from,
            tracking: (shot.style == 2 && shot.to != 0).then_some((shot.to, shot.target_lift)),
            tick: shot.tick,
            duration: u32::from(shot.flight),
            elapsed: 0,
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
    ) {
        let rounds = &mut self.effects.rounds;
        rounds.flashes.retain(|f| {
            now.checked_sub(f.tick)
                .and_then(|age| f.clip.index(age, false))
                .is_some()
        });
        rounds.lines.retain(|s| s.alpha(now) > 0);
        // Reuse capacity while allowing the particle system to access Art.
        let mut flying = std::mem::take(&mut rounds.flying);
        flying.retain_mut(|round| {
            if let Some((id, lift)) = round.tracking {
                if let Some(u) = unit(units, id).filter(|u| u.hp > 0) {
                    round.aim =
                        beam_cell_world3(u.x, u.y, land.z_at(u.x, u.y).saturating_add(lift));
                }
            }
            round.progress(now, |sample| match sample {
                Trail::Line(segment) => self.effects.rounds.lines.push(segment),
                Trail::Smoke(kind, at, tick, id) => self.trail_particle(lib, kind, at, tick, id),
            })
        });
        self.effects.rounds.flying = flying;
    }

    pub(crate) fn paint_rounds(&mut self, c: &mut Canvas, _land: &Terrain, cam: Point, now: u32) {
        let fx = &mut self.effects;
        let offset = (556 - cam.0, 480 - cam.1);
        for segment in &fx.rounds.lines {
            segment.paint(c, offset, now);
        }
        for flash in &fx.rounds.flashes {
            let Some(frame) = now
                .checked_sub(flash.tick)
                .and_then(|age| flash.clip.index(age, false))
            else {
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
            let Some(clip) = &round.plan.body else {
                continue;
            };
            let frame = if round.plan.rotates && clip.frames.len() >= 32 {
                shell_index(round.at, round.aim)
            } else {
                0
            };
            let (x, y) = project(round.at);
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
    fn progress(&mut self, now: u32, mut emit: impl FnMut(Trail<'_>)) -> bool {
        let Some(age) = now.checked_sub(self.tick) else {
            return false;
        };
        let end = age.min(self.duration);
        if end <= self.elapsed {
            return end < self.duration;
        }
        if self.plan.line.is_none() && self.plan.smoke.is_none() {
            self.advance_to(end);
        } else {
            let mut a = project(self.at);
            while self.elapsed < end {
                self.advance_to(self.elapsed + 1);
                let b = project(self.at);
                let tick = self.tick + self.elapsed;
                if let Some(line) = self.plan.line {
                    let seg = Segment { a, b, tick, line };
                    if a != b && seg.alpha(now) > 0 {
                        emit(Trail::Line(seg));
                    }
                }
                if let Some((kind, delay)) = &self.plan.smoke {
                    if self.elapsed < self.duration && self.elapsed % *delay == 0 {
                        emit(Trail::Smoke(kind, b, tick, self.id));
                    }
                }
                a = b;
            }
        }
        end < self.duration
    }

    /// Solve the remaining arc in leptons using the time supplied by the simulation.
    /// With zero gravity this steers toward the latest visible target without
    /// retroactively moving the missile when the target changes course.
    fn advance_to(&mut self, end: u32) {
        let dt = f64::from(end - self.elapsed);
        let left = f64::from(self.duration - self.elapsed);
        let t = dt / left;
        self.at.0 += (self.aim.0 - self.at.0) * t;
        self.at.1 += (self.aim.1 - self.at.1) * t + self.plan.gravity * 0.5 * dt * (left - dt);
        self.at.2 += (self.aim.2 - self.at.2) * t;
        self.elapsed = end;
    }
}

impl Segment {
    fn alpha(&self, now: u32) -> u8 {
        let age = now.wrapping_sub(self.tick);
        255u32.saturating_sub(age.saturating_mul(u32::from(self.line.decrement))) as u8
    }

    fn paint(&self, c: &mut Canvas, offset: Point, now: u32) {
        let (x, y) = (self.a.0 + offset.0, self.a.1 + offset.1);
        let (tx, ty) = (self.b.0 + offset.0, self.b.1 + offset.1);
        if x.max(tx) < 0 || x.min(tx) >= 1112 || y.max(ty) < 0 || y.min(ty) >= 960 {
            return;
        }
        let (dx, dy) = (i64::from(tx - x), i64::from(ty - y));
        let count = dx.abs().max(dy.abs());
        let [r, g, b] = self.line.color;
        let color = [r, g, b, self.alpha(now)];
        // Limit the stepping axis to the visible part even after a long retarget.
        let (start, length) = if dx.abs() >= dy.abs() {
            (
                if dx < 0 {
                    i64::from(x) - 1111
                } else {
                    -i64::from(x)
                },
                1112,
            )
        } else {
            (
                if dy < 0 {
                    i64::from(y) - 959
                } else {
                    -i64::from(y)
                },
                960,
            )
        };
        for i in start.max(0)..count.min(start + length) {
            c.rect(
                x + (dx * i / count) as i32,
                y + (dy * i / count) as i32,
                1,
                1,
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            weapon_parts(&rules, "Unit", false),
            ("Flash", Some("Body"), true)
        );
        assert_eq!(
            weapon_parts(&rules, "Unit", true),
            ("N,NE,E,SE,S,SW,W,NW", None, false)
        );
        assert_eq!(weapon_parts(&rules, "Missing", false), ("", None, false));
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
            id: 7,
            tracking: None,
            tick: 90_000,
            duration: 8,
            elapsed: 0,
            at: beam_muzzle_world3(2, 2, 4, 0, 100, -150),
            aim: beam_cell_world3(6, 2, 2),
            plan: Rc::new(Plan {
                gravity,
                ..Plan::default()
            }),
        }
    }

    #[test]
    fn multi_tick_arc_matches_single_steps_and_lands_on_the_deck() {
        let mut batch = flight(6.0);
        let mut single = flight(6.0);
        let start = batch.at;
        batch.advance_to(4);
        for tick in 1..=4 {
            single.advance_to(tick);
        }
        assert_eq!(project(batch.at), project(single.at));
        assert!((batch.at.1 - (start.1 + batch.aim.1) / 2.0 - 48.0).abs() < 1e-8);
        batch.advance_to(8);
        assert_eq!(project(batch.at), (120, 90));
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
                name: name.to_owned(),
                bounds: Vec::new(),
                bytes: Vec::new(),
                palette: Palette::parse(&[0; 768]).unwrap(),
                team: None,
                first: 0,
                rate: 900,
                translucent: false,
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
            tick: 90_000,
            line,
        };
        assert_eq!(seg.alpha(90_000), 255);
        assert_eq!(seg.alpha(90_015), 15);
        assert_eq!(seg.alpha(90_016), 0);
    }
}
