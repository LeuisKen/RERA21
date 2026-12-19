//! World animations from the mounted SHP files. Only a visible frame is
//! decoded, and identical effects share the same cropped RGBA images.
mod impacts;
mod particles;
mod rounds;

use super::{
    Art, flag_yes, parse_seq, resolve_art_section, resolve_image_stem, resolve_rules_image,
    resolve_shp, team_rgb,
};
use crate::canvas::{Canvas, Image};
use crate::library::Library;
use crate::terrain::Terrain;
use rera21_assets::{ini::Ini, pal::Palette, shp::Shp};
use rera21_match::battle::{CombatVisual, CombatVisualKind};
use std::{cell::OnceCell, collections::HashMap, rc::Rc};

struct Cel {
    dx: i32,
    dy: i32,
    image: Image,
}

struct Clip {
    name: String,
    bytes: Vec<u8>,
    palette: Palette,
    team: Option<[u8; 3]>,
    first: usize,
    rate: u32,
    translucent: bool,
    bounds: Vec<[i32; 4]>,
    frames: Vec<OnceCell<Option<Cel>>>,
}

impl Clip {
    fn index(&self, age: u32, looping: bool) -> Option<usize> {
        let step = u64::from(age) * u64::from(self.rate) / 900;
        let n = self.frames.len() as u64;
        if looping {
            Some((step % n) as usize)
        } else {
            (step < n).then_some(step as usize)
        }
    }

    fn decode(&self, frame: usize) -> Option<Cel> {
        let shp = Shp::parse(&self.bytes).ok()?;
        let f = shp.frame(self.first + frame).ok()?;
        let mut rgba = Vec::with_capacity(f.pixels.len() * 4);
        for index in f.pixels {
            let mut color = self.palette.rgba(index, self.team);
            if index == 0 {
                color[3] = 0;
            } else if self.translucent {
                color[3] = 128;
            }
            rgba.extend_from_slice(&color);
        }
        Some(Cel {
            dx: f.x - shp.width as i32 / 2,
            dy: f.y - shp.height as i32 / 2,
            image: Image::new(f.width, f.height, rgba),
        })
    }

    fn load(
        lib: &Library,
        ini: &Ini,
        name: &str,
        pal: Palette,
        sequence: Option<(&str, usize, usize, [u8; 3])>,
    ) -> Option<Self> {
        let (file, first, length, team, rate) = if let Some((file, start, count, team)) = sequence {
            (file.to_owned(), start, Some(count), Some(team), 900)
        } else {
            let stem = ini.get(name, "Image").unwrap_or(name).trim();
            let file = format!("{}.shp", stem.to_ascii_lowercase());
            let rate = ini
                .get(name, "Rate")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(900);
            let first = ini
                .get(name, "Start")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let length = ini
                .get(name, "End")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .and_then(|end| end.checked_sub(first))
                .filter(|n| *n > 0);
            (file, first, length, None, rate)
        };
        let bytes = lib.read(&file).ok()?;
        let shp = Shp::parse(&bytes).ok()?;
        let n = shp.frame_count().checked_sub(first)?;
        let count = n.min(length.unwrap_or(n));
        if count == 0 {
            return None;
        }
        let bounds = (first..first + count)
            .map(|i| {
                let (x, y, w, h) = shp.frame_bounds(i)?;
                let left = x - (shp.width / 2) as i32;
                let top = y - (shp.height / 2) as i32;
                Some([left, top, left + w as i32, top + h as i32])
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            bounds,
            name: name.to_owned(),
            bytes,
            palette: pal,
            team,
            first,
            rate,
            translucent: flag_yes(ini.get(name, "Translucent")),
            frames: (0..count).map(|_| OnceCell::new()).collect(),
        })
    }
}

struct Playing {
    event: CombatVisual,
    clip: Rc<Clip>,
}

struct Drawn {
    id: u32,
    clip: Rc<Clip>,
    frame: usize,
    x: i32,
    y: i32,
}

fn paint(
    canvas: &mut Canvas,
    drawn: &mut Option<Vec<Drawn>>,
    clip: &Rc<Clip>,
    id: u32,
    frame: usize,
    x: i32,
    y: i32,
) {
    let Some(slot) = clip.frames.get(frame) else {
        return;
    };
    // Skip cold offscreen frames before allocating palettes or decoding pixels.
    if slot.get().is_none() {
        if let Some(&[l, t, r, b]) = clip.bounds.get(frame) {
            if x + l >= 1112 || y + t >= 960 || x + r <= 0 || y + b <= 0 {
                return;
            }
        }
    }
    let Some(cel) = slot.get_or_init(|| clip.decode(frame)) else {
        return;
    };
    let left = x + cel.dx;
    let top = y + cel.dy;
    if left >= 1112 || top >= 960 || left + cel.image.w as i32 <= 0 || top + cel.image.h as i32 <= 0
    {
        return;
    }
    canvas.blit(&cel.image, left, top);
    let Some(drawn) = drawn else { return };
    drawn.push(Drawn {
        id,
        clip: Rc::clone(clip),
        frame: clip.first + frame,
        x,
        y,
    });
}

#[derive(Default)]
pub(super) struct Effects {
    bursts: impacts::Bursts,
    particles: particles::Clouds,
    rounds: rounds::Rounds,
    clips: HashMap<String, Option<Rc<Clip>>>,
    active: Vec<Playing>,
    drawn: Option<Vec<Drawn>>,
    fire_points: HashMap<String, Vec<(i32, i32)>>,
    fires: Option<Vec<Rc<Clip>>>,
    bomb: Option<Option<Rc<Clip>>>,
    flicker: u32,
}

fn charge_frame(tick: u32, duration: u32, left: u32, rate: u32) -> usize {
    let stage = duration.saturating_sub(left) / (duration / 6).max(1);
    let phase = (tick / rate.max(1)) & 1;
    (stage.min(5) * 2 + phase) as usize
}

fn death_name(rules: &Ini, code: u8) -> Option<&str> {
    let key = match code {
        3 => "InfantryExplode",
        4 => "FlamingInfantry",
        5 => {
            return rules
                .section("Animations")?
                .get(1)
                .map(|row| row.1.as_str());
        }
        6 => "InfantryHeadPop",
        7 => "InfantryNuked",
        8 => "InfantryVirus",
        9 => "InfantryMutate",
        10 => "InfantryBrute",
        _ => return None,
    };
    rules.get("General", key)
}

fn fire_offsets(ini: &Ini, name: &str) -> Vec<(i32, i32)> {
    let mut points = Vec::new();
    for n in 0..8 {
        let Some(raw) = ini.get(name, &format!("DamageFireOffset{n}")) else {
            break;
        };
        let mut fields = raw
            .split([',', '.'])
            .filter_map(|v| v.trim().parse::<i16>().ok());
        let (Some(x), Some(y)) = (fields.next(), fields.next()) else {
            break;
        };
        if (x, y) == (0, 0) {
            break;
        }
        points.push((i32::from(x), i32::from(y)));
    }
    points
}

fn center(w: i32, h: i32) -> (i32, i32) {
    ((w - h) * 15, (w + h - 2) * 15 / 2)
}

impl Art {
    pub(crate) fn enable_effect_report(&mut self) {
        self.effects.drawn.get_or_insert_with(Vec::new);
    }

    pub(crate) fn reset_effect_report(&mut self) {
        if let Some(drawn) = &mut self.effects.drawn {
            drawn.clear();
        }
    }

    pub(crate) fn expire_combat_effects(&mut self, now: u32) {
        self.effects.active.retain(|playing| {
            now.checked_sub(playing.event.tick)
                .is_some_and(|age| playing.clip.index(age, false).is_some())
        });
        self.expire_strikes(now);
    }

    pub(crate) fn drew_effect(&self, name: &str, first: usize) -> bool {
        self.effects
            .drawn
            .iter().flatten()
            .any(|d| d.frame >= first && d.clip.name.eq_ignore_ascii_case(name))
    }

    pub(crate) fn effect_report(&self) -> Vec<(u32, &str, usize, i32, i32)> {
        self.effects
            .drawn
            .iter().flatten()
            .map(|d| (d.id, d.clip.name.as_str(), d.frame, d.x, d.y))
            .collect()
    }

    fn clip(&mut self, lib: &Library, name: &str) -> Option<Rc<Clip>> {
        let key = name.trim();
        if let Some(cached) = self.effects.clips.get(key) {
            return cached.clone();
        }
        let palette = if key.eq_ignore_ascii_case("BOMBCURS") {
            "mousepal.pal"
        } else {
            "anim.pal"
        };
        let clip = lib
            .read(palette)
            .ok()
            .and_then(|p| Palette::parse(&p).ok())
            .and_then(|p| Clip::load(lib, &self.art_ini, key, p, None))
            .map(Rc::new);
        self.effects.clips.insert(key.to_owned(), clip.clone());
        clip
    }

    fn infantry_end(&mut self, lib: &Library, tid: &str, side: u8, code: u8) -> Option<Rc<Clip>> {
        let key = format!("{tid}:Die{code}:{side}");
        if let Some(cached) = self.effects.clips.get(&key) {
            return cached.clone();
        }
        let art_name =
            resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, tid), tid);
        let seq_section = self.art_ini.get(&art_name, "Sequence")?;
        let seq = parse_seq(
            self.art_ini
                .get(seq_section, if code == 1 { "Die1" } else { "Die2" })?,
        );
        let stem = resolve_image_stem(&self.art_ini, &self.rules, &art_name, tid);
        let file = resolve_shp(lib, &stem, false, &self.theater)?;
        let team = team_rgb(side, self.player_color, &self.seat_colors, self.neutral_rgb);
        let clip = Clip::load(
            lib,
            &self.art_ini,
            &key,
            self.palette.clone()?,
            Some((&file, seq.start, seq.frames, team)),
        )
        .map(Rc::new);
        self.effects.clips.insert(key, clip.clone());
        clip
    }

    pub(crate) fn note_combat(&mut self, lib: &Library, event: CombatVisual, tid: Option<&str>) {
        let clip = match event.kind {
            CombatVisualKind::ChargeBlast => tid.and_then(|name| self.clip(lib, name)),
            CombatVisualKind::InfantryDeath(code @ (1 | 2)) => {
                tid.and_then(|id| self.infantry_end(lib, id, event.side, code))
            }
            CombatVisualKind::InfantryDeath(code) => {
                let Some(name) = death_name(&self.rules, code).map(str::to_owned) else {
                    return;
                };
                self.clip(lib, &name)
            }
        };
        if let Some(clip) = clip {
            self.effects.active.push(Playing { event, clip });
        }
    }

    pub(crate) fn paint_combat(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
    ) {
        let fx = &mut self.effects;
        fx.active.retain(|playing| {
            let e = playing.event;
            let Some(age) = now.checked_sub(e.tick) else {
                return false;
            };
            let Some(frame) = playing.clip.index(age, false) else {
                return false;
            };
            let (wx, wy) = land.world_lifted(e.x, e.y, e.deck);
            let (dx, dy) = center(e.footprint.0, e.footprint.1);
            paint(
                c,
                &mut fx.drawn,
                &playing.clip,
                e.target,
                frame,
                556 + wx - cam.0 + dx,
                480 + wy - cam.1 + dy,
            );
            true
        });
    }

    pub(crate) fn paint_charge(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        id: u32,
        tick: u32,
        duration: u32,
        left: u32,
        pos: (i32, i32),
        size: Option<(i32, i32)>,
    ) {
        if self.effects.bomb.is_none() {
            self.effects.flicker = self
                .rules
                .get("CombatDamage", "IvanIconFlickerRate")
                .and_then(|v| v.parse().ok())
                .unwrap_or(8);
            self.effects.bomb = Some(self.clip(lib, "BOMBCURS"));
        }
        let fx = &mut self.effects;
        if let Some(Some(clip)) = &fx.bomb {
            let frame = charge_frame(tick, duration, left, fx.flicker).min(clip.frames.len() - 1);
            let (dx, dy) = size.map_or((0, 0), |(w, h)| {
                let (x, y) = center(w, h);
                (x, y - 15)
            });
            paint(c, &mut fx.drawn, clip, id, frame, pos.0 + dx, pos.1 + dy);
        }
    }

    pub(crate) fn paint_damage_fires(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        tid: &str,
        id: u32,
        tick: u32,
        pos: (i32, i32),
    ) {
        if self.effects.fires.is_none() {
            let names = self
                .rules
                .get("General", "DamageFireTypes")
                .unwrap_or("")
                .to_owned();
            let sprites = names
                .split(',')
                .filter_map(|name| self.clip(lib, name))
                .collect();
            self.effects.fires = Some(sprites);
        }
        let fx = &mut self.effects;
        let Some(fires) = fx.fires.as_ref().filter(|v| !v.is_empty()) else {
            return;
        };
        if !fx.fire_points.contains_key(tid) {
            let image = resolve_rules_image(&self.rules, tid);
            let name = resolve_art_section(&self.art_ini, &image, tid);
            fx.fire_points
                .insert(tid.to_owned(), fire_offsets(&self.art_ini, &name));
        }
        for (i, &(dx, dy)) in fx.fire_points[tid].iter().enumerate() {
            // A stable visual choice does not consume simulation randomness.
            let clip = &fires[(id as usize + i) % fires.len()];
            if let Some(frame) = clip.index(tick, true) {
                paint(
                    c,
                    &mut fx.drawn,
                    clip,
                    id,
                    frame,
                    pos.0 + dx,
                    pos.1 - 15 + dy,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_uses_six_pairs_and_global_flicker() {
        assert_eq!(charge_frame(0, 450, 450, 8), 0);
        assert_eq!(charge_frame(8, 450, 376, 8), 1);
        assert_eq!(charge_frame(16, 450, 375, 8), 2);
        assert_eq!(charge_frame(440, 450, 1, 8), 11);
        assert_eq!(charge_frame(0, 1, 1, 0), 0);
    }

    #[test]
    fn radiation_resolves_through_rules_and_does_not_fall_back_to_gunfire() {
        let ini=Ini::parse(b"[General]\nInfantryNuked=Custom\nInfantryHeadPop=Head\n[Plant]\nDamageFireOffset0=-12,30\nDamageFireOffset1=0,0\nDamageFireOffset2=4,9").unwrap();
        assert_eq!(death_name(&ini, 7), Some("Custom"));
        assert_eq!(death_name(&ini, 6), Some("Head"));
        assert_eq!(death_name(&ini, 0), None);
        assert_eq!(fire_offsets(&ini, "Plant"), [(-12, 30)]);
        assert_eq!(center(3, 2), (15, 22));
    }
}
