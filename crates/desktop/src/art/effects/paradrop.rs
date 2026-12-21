//! Display the passenger and its attached canopy at their simulated height.
//! The transport is a separate aircraft and can already have left the battle.
use super::debris::Cycle;
use super::*;
use rera21_match::battle::support::DescentView;

#[derive(Default)]
pub(super) struct Airborne {
    folding: Vec<Folding>,
    shadows: HashMap<String, bool>,
    canopies: HashMap<usize, Option<(Rc<Clip>, Cycle)>>,
    passengers: HashMap<usize, HashMap<String, Option<Rc<Clip>>>>,
}

/// Ground contact releases the animation loop. Continue at its current
/// frame and timer phase, independently of the now controllable infantry.
struct Folding {
    clip: Rc<Clip>,
    start: u32,
    contact: u32,
    frame: usize,
    cell: (i32, i32),
    spot: u8,
}

fn released_frame(start: u32, contact: u32, first: usize, delay: u32, now: u32) -> Option<usize> {
    let elapsed = now.checked_sub(start)? / delay;
    let release = contact.checked_sub(start)? / delay;
    first.checked_add(elapsed.checked_sub(release)? as usize)
}

impl Folding {
    fn current(&self, now: u32) -> Option<usize> {
        released_frame(
            self.start,
            self.contact,
            self.frame,
            steps_per_frame(self.clip.rate),
            now,
        )
        .filter(|frame| *frame < self.clip.frames.len())
    }
}

impl Airborne {
    pub(super) fn expire(&mut self, now: u32) {
        self.folding.retain(|p| p.current(now).is_some());
    }
}

fn offset(spot: u8) -> (f64, f64) {
    match spot {
        1 => (-64., -64.),
        2 => (64., -64.),
        3 => (-64., 64.),
        4 => (64., 64.),
        _ => (0., 0.),
    }
}

impl Art {
    fn parachute(&mut self, lib: &Library, team: usize) -> Option<(Rc<Clip>, Cycle)> {
        let name = self.rules.get("General", "Parachute")?.trim().to_owned();
        let clip = if flag_yes(self.art_ini.get(&name, "AltPalette")) {
            Rc::new(Clip::load(
                lib,
                &self.art_ini,
                &name,
                self.house_palettes.get(team)?.clone(),
                None,
            )?)
        } else {
            self.clip(lib, &name)?
        };
        let cycle = Cycle::read(&self.art_ini, &name, clip.first, clip.frames.len());
        Some((clip, cycle))
    }

    fn warm_canopy(&mut self, lib: &Library, team: usize) {
        if !self.effects.airborne.canopies.contains_key(&team) {
            let canopy = self.parachute(lib, team);
            self.effects.airborne.canopies.insert(team, canopy);
        }
    }

    pub(crate) fn note_landings(
        &mut self,
        lib: &Library,
        drops: &[DescentView],
        before: u32,
        now: u32,
    ) {
        for d in drops.iter().filter(|d| before < d.end && d.end <= now) {
            let team = self.paint(d.side).0;
            self.warm_canopy(lib, team);
            let fx = &mut self.effects.airborne;
            let Some(Some((clip, cycle))) = fx.canopies.get(&team) else {
                continue;
            };
            let step = d.end.saturating_sub(d.start) / steps_per_frame(clip.rate);
            let canopy = Folding {
                clip: Rc::clone(clip),
                start: d.start,
                contact: d.end,
                frame: cycle.frame(u64::from(step)),
                cell: (d.x, d.y),
                spot: d.spot,
            };
            if canopy.current(now).is_some() {
                fx.folding.push(canopy);
            }
        }
    }

    pub(crate) fn paint_grounded_canopies(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
    ) {
        let fx = &mut self.effects;
        for p in &fx.airborne.folding {
            if let Some(frame) = p.current(now) {
                let ((x, y), _) =
                    crate::motion::infantry_projection(land, p.cell, 0., offset(p.spot), 75);
                paint(
                    c,
                    &mut fx.drawn,
                    &p.clip,
                    p.start,
                    frame,
                    556 + x - cam.0,
                    480 + y - cam.1,
                );
            }
        }
    }

    fn passenger(&self, lib: &Library, team: usize, tid: &str) -> Option<Rc<Clip>> {
        let name = resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, tid), tid);
        let sequence = self.art_ini.get(&name, "Sequence")?;
        let seq = parse_seq(self.art_ini.get(sequence, "Paradrop")?);
        let stem = resolve_image_stem(&self.art_ini, &self.rules, &name, tid);
        let file = resolve_shp(lib, &stem, false, &self.theater)?;
        Clip::load(
            lib,
            &self.art_ini,
            &format!("{tid}:Paradrop"),
            self.house_palettes.get(team)?.clone(),
            Some((&file, seq.start, seq.frames)),
        )
        .map(Rc::new)
    }

    pub(crate) fn paint_descent_shadows(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
        drops: &[DescentView],
    ) {
        use crate::art::flight::{infantry_contact_shadow, shadow_index};
        for d in drops {
            if now < d.start || now >= d.end {
                continue;
            }
            let tid = d.type_id.as_str();
            let enabled = match self.effects.airborne.shadows.get(tid) {
                Some(value) => *value,
                None => {
                    let key = resolve_art_section(
                        &self.art_ini,
                        &resolve_rules_image(&self.rules, tid),
                        tid,
                    );
                    let enabled = shadow_index(&self.art_ini, &key).is_some();
                    self.effects
                        .airborne
                        .shadows
                        .insert(tid.to_owned(), enabled);
                    enabled
                }
            };
            if enabled {
                let ((x, y), _) =
                    crate::motion::infantry_projection(land, (d.x, d.y), 0., offset(d.spot), 0);
                let shadow = self
                    .effects
                    .fall_shadow
                    .get_or_init(infantry_contact_shadow);
                c.blit(
                    &shadow.image,
                    556 + x - cam.0 + shadow.ox,
                    480 + y - cam.1 + shadow.oy,
                );
            }
        }
    }

    pub(crate) fn paint_descents(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
        drops: &[DescentView],
    ) {
        for d in drops {
            if now < d.start || now >= d.end {
                continue;
            }
            let team = self.paint(d.side).0;
            self.warm_canopy(lib, team);
            if !self
                .effects
                .airborne
                .passengers
                .get(&team)
                .is_some_and(|p| p.contains_key(d.type_id.as_str()))
            {
                let body = self.passenger(lib, team, &d.type_id);
                self.effects
                    .airborne
                    .passengers
                    .entry(team)
                    .or_default()
                    .insert(d.type_id.clone(), body);
            }
            let age = now - d.start;
            let height = d.altitude(now);
            let position = |altitude| {
                let ((x, y), _) = crate::motion::infantry_projection(
                    land,
                    (d.x, d.y),
                    0.,
                    offset(d.spot),
                    altitude,
                );
                (556 + x - cam.0, 480 + y - cam.1)
            };
            let fx = &mut self.effects;
            if let Some(Some(body)) = fx.airborne.passengers[&team].get(d.type_id.as_str()) {
                let (x, y) = position(height);
                if let Some(frame) = body.index(age, true) {
                    paint(c, &mut fx.drawn, body, d.start, frame, x, y);
                }
            }
            if let Some(Some((clip, cycle))) = fx.airborne.canopies.get(&team) {
                // The canopy follows a point above the passenger's feet.
                let (x, y) = position(height.saturating_add(75));
                let frame = cycle.frame(u64::from(age / steps_per_frame(clip.rate)));
                paint(c, &mut fx.drawn, clip, d.start, frame, x, y);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landing_keeps_the_current_frame_and_exits_the_loop() {
        let ini = Ini::parse(b"[Canopy]\nLoopStart=20\nLoopEnd=39\nLoopCount=30\n").unwrap();
        let cycle = Cycle::read(&ini, "Canopy", 0, 64);
        let delay = steps_per_frame(400);
        let first = cycle.frame(250);
        assert_eq!(first, 22);
        let at = |age: u32| released_frame(10, 511, first, delay, age + 10);
        assert_eq!(at(501), Some(22));
        assert_eq!(at(502), Some(23));
        assert_eq!(at(534), Some(39));
        assert_eq!(at(536), Some(40));
    }

    #[test]
    fn opening_is_not_replayed_while_descending() {
        let ini = Ini::parse(b"[Canopy]\nLoopStart=20\nLoopEnd=39\nLoopCount=30\n").unwrap();
        let cycle = Cycle::read(&ini, "Canopy", 0, 40);
        let frame = |age: u32| cycle.frame(u64::from(age / steps_per_frame(400)));
        assert_eq!((frame(0), frame(39), frame(40)), (0, 19, 20));
        assert_eq!((frame(77), frame(78)), (38, 20));
        assert!((20..39).contains(&frame(500)));
    }
}
