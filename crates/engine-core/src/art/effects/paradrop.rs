//! Display the passenger and its attached canopy at their simulated height.
//! The transport is a separate aircraft and can already have left the battle.
use super::debris::Cycle;
use super::*;
use crate::art::{KIND_INFANTRY, Playback, SpritePose};
use rera21_match::battle::support::DescentView;

const CANOPY_HEIGHT: u32 = 75;

#[derive(Default)]
pub(super) struct Airborne {
    canopy_name: Option<String>,
    folding: Vec<Folding>,
    shadows: HashMap<String, bool>,
    canopies: HashMap<usize, Option<(Rc<Clip>, Cycle)>>,
    passengers: HashMap<usize, HashMap<String, Option<Rc<Clip>>>>,
}

/// Ground contact releases the animation loop. Continue at its current
/// frame and timer phase while still attached to the passenger.
struct Folding {
    clip: Rc<Clip>,
    start: u32,
    contact: u32,
    frame: usize,
    passenger: u32,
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
    pub(in crate::art) fn bind_parachute(&mut self, section: &str) {
        let fx = &mut self.effects.airborne;
        fx.canopy_name = self
            .rules
            .get(section, "Parachute")
            .map(str::trim)
            .filter(|name| {
                !name.is_empty()
                    && !name.eq_ignore_ascii_case("<none>")
                    && !name.eq_ignore_ascii_case("none")
            })
            .map(str::to_owned);
        fx.canopies.clear();
    }

    fn parachute(&mut self, lib: &Library, team: usize) -> Option<(Rc<Clip>, Cycle)> {
        let name = self.effects.airborne.canopy_name.clone()?;
        let clip = if flag_yes(self.art_ini.get(&name, "AltPalette")) {
            Rc::new(Clip::load(
                lib,
                &self.art_ini,
                &self.theater,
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
            let team = self.owner_for_slot(d.side, d.house).paint(self).0;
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
                passenger: d.id,
            };
            if canopy.current(now).is_some() {
                fx.folding.push(canopy);
            }
        }
    }

    pub(crate) fn paint_grounded_canopies(
        &mut self,
        c: &mut Canvas,
        poses: &[crate::motion::Pose],
        now: u32,
    ) {
        let fx = &mut self.effects;
        for p in &fx.airborne.folding {
            // Sample the same visible, interpolated foot as the walking sprite.
            if let Some(frame) = p.current(now)
                && let Ok(index) = poses.binary_search_by_key(&p.passenger, |pose| pose.id)
            {
                let pose = &poses[index];
                paint(
                    c,
                    &mut fx.drawn,
                    &p.clip,
                    p.start,
                    frame,
                    pose.x,
                    pose.y - crate::motion::air_lift(CANOPY_HEIGHT),
                );
            }
        }
    }

    fn passenger(&self, lib: &Library, team: usize, tid: &str) -> Option<Rc<Clip>> {
        let name = resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, tid), tid);
        let sequence = self.art_ini.get(&name, "Sequence")?;
        let seq = parse_seq(self.art_ini.get(sequence, "Paradrop")?);
        let stem = resolve_image_stem(&self.art_ini, &self.rules, &name, tid, &self.theater);
        let file = resolve_shp(lib, &stem, false, &self.theater)?;
        Clip::load(
            lib,
            &self.art_ini,
            &self.theater,
            &format!("{tid}:Paradrop"),
            self.house_palettes.get(team)?.clone(),
            Some((&file, seq.start, seq.frames)),
        )
        .map(Rc::new)
    }

    /// Enemy vehicles already have a targetable body in the flight pass.
    /// Draw the local hull once. Picking still uses the shared passenger pose.
    fn paint_dropped_vehicle(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        d: &DescentView,
        now: u32,
        (x, y): (i32, i32),
        shadow: bool,
    ) {
        if !d.local_passenger() {
            return;
        }
        let pose = SpritePose {
            kind: d.kind,
            owner: self.owner_for_slot(d.side, d.house),
            facing: d
                .chassis_yaw32
                .map(crate::motion::map_facing_from_yaw32)
                .unwrap_or_default(),
            frame: 0,
            chassis_yaw32: d.chassis_yaw32,
            turret_yaw32: d.turret_yaw32,
            turret_model: 0,
            incline: Default::default(),
            panicked: false,
            stance: None,
            idle: None,
        };
        if let Some((image, ox, oy)) =
            self.flight_sprite(lib, &d.type_id, Playback::of(now, d.id), pose, None, shadow)
        {
            c.blit(image, x + ox, y + oy);
        }
    }

    pub(crate) fn paint_descent_shadows(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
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
            if d.kind != KIND_INFANTRY {
                let ((x, y), _) =
                    crate::motion::infantry_projection(land, (d.x, d.y), 0., offset(d.spot), 0);
                self.paint_dropped_vehicle(
                    c,
                    lib,
                    d,
                    now,
                    (556 + x - cam.0, 480 + y - cam.1),
                    true,
                );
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
            let team = self.owner_for_slot(d.side, d.house).paint(self).0;
            self.warm_canopy(lib, team);
            let infantry = d.kind == KIND_INFANTRY;
            if infantry
                && !self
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
            let at = position(height);
            if infantry {
                let fx = &mut self.effects;
                if let Some(Some(body)) = fx.airborne.passengers[&team].get(d.type_id.as_str())
                    && let Some(frame) = body.index(age, true)
                {
                    paint(c, &mut fx.drawn, body, d.start, frame, at.0, at.1);
                }
            } else {
                self.paint_dropped_vehicle(c, lib, d, now, at, false);
            }
            let fx = &mut self.effects;
            if let Some(Some((clip, cycle))) = fx.airborne.canopies.get(&team) {
                // The canopy follows a point above the passenger's feet.
                let (x, y) = position(height.saturating_add(CANOPY_HEIGHT));
                let frame = cycle.frame(u64::from(age / steps_per_frame(clip.rate)));
                paint(c, &mut fx.drawn, clip, d.start, frame, x, y);
            }
            if let Some(rank) = d.local_rank {
                self.pips.draw_rank(c, at, infantry, rank);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::as_pixels;

    #[test]
    fn canopy_binding_respects_profile_and_map_overlay() {
        use rera21_profiles::classic::{RA2, YURI};
        let mut art = Art::bare_beams_host();
        art.rules = Ini::parse(b"[AudioVisual]\nParachute=A\n[General]\nParachute=B\n").unwrap();
        art.bind_parachute(RA2.module.parachute_section);
        assert_eq!(art.effects.airborne.canopy_name.as_deref(), Some("A"));
        art.bind_parachute(YURI.module.parachute_section);
        assert_eq!(art.effects.airborne.canopy_name.as_deref(), Some("B"));
        art.rules.merge(
            &Ini::parse(b"[AudioVisual]\nparachute=Map\n[General]\nParachute=<none>\n").unwrap(),
        );
        art.bind_parachute(RA2.module.parachute_section);
        assert_eq!(art.effects.airborne.canopy_name.as_deref(), Some("Map"));
        art.bind_parachute(YURI.module.parachute_section);
        assert!(art.effects.airborne.canopy_name.is_none());
        art.rules = Ini::parse(b"[General]\nParachute=B\n").unwrap();
        art.bind_parachute(RA2.module.parachute_section);
        assert!(art.effects.airborne.canopy_name.is_none());
    }

    #[test]
    #[ignore = "requires both local game profiles in RERA21_ASSETS"]
    fn mounted_canopy_frames_use_the_passenger_palette() {
        use rera21_profiles::classic::{RA2, YURI};
        let path = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        for profile in [RA2, YURI] {
            let lib = Library::open(std::slice::from_ref(&path), profile.id).unwrap();
            let rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
            let mut art = Art::new(&lib, profile.id, "temperate", rules);
            let (first, cycle) = art.parachute(&lib, 0).unwrap();
            let (other, _) = art.parachute(&lib, 1).unwrap();
            assert_eq!(first.name, other.name);
            let index = cycle.frame(100);
            let a = first.decode(index).unwrap();
            let b = other.decode(index).unwrap();
            assert!(as_pixels(&a.image.pixels).iter().any(|p| p[3] != 0));
            assert!(a.image.pixels != b.image.pixels);
        }
    }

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
