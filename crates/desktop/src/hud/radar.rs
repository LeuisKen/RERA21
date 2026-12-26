//! The small map in the sidebar: ground, shroud, units, alerts and the frames
//! around the open area and the camera view.

use rera21_assets::ini::Ini;
use rera21_match::battle::{BattleSession, Power, UnitDto};
use std::collections::HashMap;

use super::radar_events::RadarEventState;
use crate::art::Art;
use crate::canvas::{Canvas, Image, as_pixels_mut};
use crate::terrain::Terrain;
use crate::terrain::radar::Radar;

/// Borrowed vision plane for shroud (avoids depending on a private DTO path).
#[derive(Clone, Copy)]
pub struct VisionSnap<'a> {
    pub width: i32,
    pub height: i32,
    pub revision: u32,
    pub bits: &'a [u8],
}

impl VisionSnap<'_> {
    fn explored(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let i = y as usize * self.width as usize + x as usize;
        self.bits
            .get(i / 8)
            .is_some_and(|b| b & (1 << (i % 8)) != 0)
    }
}

/// Battlefield above the command bar, in canvas pixels.
const FIELD: (i32, i32) = (1112, 928);
/// Canvas row of the camera position, which is the middle of the whole canvas.
const CAMERA_ROW: i32 = 480;

const COLOR_OWN: [u8; 4] = [57, 252, 57, 255];
const COLOR_ENEMY: [u8; 4] = [252, 57, 57, 255];
pub(super) const COLOR_NEUTRAL: [u8; 4] = [200, 200, 200, 255];

const RADAR_TYPE_IDS: &[&str] = &["GAAIRC", "AMRADR", "GARADR", "NARADR", "NAPSIS", "YARADR"];

/// Fallback for snapshots without a session signal. Resolve each building type
/// once per ruleset, including explicit overrides for built-in types.
#[derive(Default)]
pub(super) struct RadarSources(HashMap<String, bool>);

impl RadarSources {
    pub fn online(&mut self, units: &[UnitDto], power: &Power, rules: &Ini) -> bool {
        power.output >= power.drain
            && units.iter().any(|unit| {
                if unit.side != 0 || unit.hp <= 0 || unit.kind != 2 {
                    return false;
                }
                let Some(id) = unit.type_id.as_deref().map(str::trim) else {
                    return false;
                };
                if let Some(&enabled) = self.0.get(id) {
                    return enabled;
                }
                let enabled = rules.get(id, "Radar").map_or_else(
                    || RADAR_TYPE_IDS.iter().any(|r| r.eq_ignore_ascii_case(id)),
                    |raw| {
                        let s = raw.trim();
                        s == "1" || s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("true")
                    },
                );
                self.0.insert(id.to_owned(), enabled);
                enabled
            })
    }
}

/// Minimap blip: neutral gray, then skirmish seat RGB, else campaign own/enemy.
#[cfg(test)]
pub fn radar_unit_rgba(side: u8, seat_colors: &[Option<u8>; 10]) -> [u8; 4] {
    seat_rgba(side, seat_colors, &crate::art::SeatPalette::default(), None)
}

pub(super) fn seat_rgba(
    side: u8,
    seat_colors: &[Option<u8>; 10],
    palette: &crate::art::SeatPalette,
    local: Option<[u8; 4]>,
) -> [u8; 4] {
    if side == 3 {
        return COLOR_NEUTRAL;
    }
    if let Some(idx) = seat_colors.get(usize::from(side)).copied().flatten() {
        return palette.0[usize::from(idx) % palette.0.len()];
    }
    if side == 0 {
        local.unwrap_or(COLOR_OWN)
    } else {
        COLOR_ENEMY
    }
}

/// Dot of a vehicle disguised as a tree.
const TREE_DOT: [u8; 4] = [0, 0, 132, 255];

/// What a type's rules say about the small map.
#[derive(Clone, Copy)]
struct Mark {
    /// `Invisible` or `InvisibleInGame`: never on the small map, whoever
    /// owns it.
    absent: bool,
    /// `RadarInvisible`: shown to the owner and allies only.
    secret: bool,
    /// `Insignificant` without `RadarVisible`: hidden while no player owns it.
    /// Only Yuri's Revenge has this rule. Red Alert 2 marks such buildings
    /// with `RadarInvisible`.
    minor: bool,
    plan: (i32, i32),
}

impl Mark {
    fn read(rules: &Ini, id: &str, yuri: bool) -> Self {
        let flag = |key| {
            rules.get(id, key).is_some_and(|v| {
                let v = v.trim();
                v == "1" || v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true")
            })
        };
        Self {
            absent: flag("Invisible") || flag("InvisibleInGame"),
            secret: flag("RadarInvisible"),
            minor: yuri && flag("Insignificant") && !flag("RadarVisible"),
            plan: rules
                .get(id, "Foundation")
                .and_then(rera21_match::rules::parse_foundation_size)
                .unwrap_or((1, 1)),
        }
    }
}

/// Everything one picture of the small map depends on.
pub(super) struct Scene<'a> {
    /// Top left of the window on the canvas.
    pub window: (i32, i32),
    pub land: &'a Terrain,
    pub units: &'a [UnitDto],
    pub owners: Option<(&'a BattleSession, &'a Art)>,
    pub vision: Option<VisionSnap<'a>>,
    pub tick: u32,
    pub cam: (i32, i32),
    pub rules: &'a Ini,
    /// Colour of the two frames.
    pub trim: [u8; 4],
}

/// Shroud of one plate pixel: a cell of the vision plane, and whether the
/// ground there also reaches the cell behind it.
type Probe = (i32, i32, bool);

/// What a click on the small map points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    /// The unit's own cell if there is one.
    pub cell: (i32, i32),
    pub unit: Option<u32>,
}

/// Camera position with the centre of the cell in the middle of the battlefield.
pub(crate) fn camera_over(land: &Terrain, (x, y): (i32, i32)) -> (i32, i32) {
    let (wx, wy) = land.world(x, y);
    (wx, wy + CAMERA_ROW - FIELD.1 / 2)
}

/// Retained layers of the small map. Each is rebuilt only when its input has
/// changed, and a frame without changes copies the finished picture.
#[derive(Default)]
pub(super) struct RadarScreen {
    /// Rules of Yuri's Revenge instead of Red Alert 2.
    yuri: bool,
    probes: Vec<Probe>,
    probe_key: Option<(u32, bool)>,
    /// Ground under the shroud.
    ground: Option<Image>,
    ground_key: Option<(u32, Option<u32>)>,
    /// Plate pixels without shroud.
    lit: Vec<bool>,
    /// Topmost visible unit of each plate pixel, or zero.
    occupants: Vec<u32>,
    /// Cells of the units on the small map.
    homes: HashMap<u32, (i32, i32)>,
    /// Ground, units and alerts.
    picture: Option<Image>,
    picture_key: Option<(u32, usize, u32)>,
    /// Counts new ground pictures and flashes.
    changes: u32,
    marks: HashMap<String, Mark>,
    /// Units that blink, with the step at which it started.
    flashes: HashMap<u32, u32>,
    camera: Option<((i32, i32), u32, [i32; 4])>,
}

impl RadarScreen {
    pub fn new(yuri: bool) -> Self {
        Self {
            yuri,
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.yuri);
    }

    /// Blink one of the player's units, after a hit or a group selection.
    pub fn flash(&mut self, id: u32, tick: u32) {
        self.flashes.insert(id, tick);
        self.changes = self.changes.wrapping_add(1);
    }

    /// Resolve a point relative to the window. The margins beside the ground
    /// picture lead nowhere.
    pub fn spot(&self, land: &Terrain, (x, y): (i32, i32)) -> Option<Spot> {
        let radar = land.radar();
        let (x, y) = (x - radar.origin().0, y - radar.origin().1);
        let (w, h) = (radar.plate().w as i32, radar.plate().h as i32);
        if !(0..w).contains(&x) || !(0..h).contains(&y) {
            return None;
        }
        let unit = self
            .occupants
            .get((y * w + x) as usize)
            .copied()
            .filter(|&id| id != 0);
        let cell = unit
            .and_then(|id| self.homes.get(&id).copied())
            .unwrap_or_else(|| radar.cell_at(x, y));
        Some(Spot { cell, unit })
    }

    pub fn draw(
        &mut self,
        c: &mut Canvas,
        scene: &Scene<'_>,
        events: &RadarEventState,
        ink: impl Fn(u8) -> [u8; 4],
    ) {
        let radar = scene.land.radar();
        let plate = radar.plate();
        if plate.w == 0 || plate.h == 0 {
            return;
        }
        self.shroud(scene, radar);
        let key = (scene.tick, scene.units.len(), self.changes);
        if self.picture_key != Some(key) {
            let ground = self.ground.as_ref().expect("ground was just prepared");
            let mut picture = self
                .picture
                .take()
                .filter(|old| (old.w, old.h) == (ground.w, ground.h))
                .unwrap_or_else(|| ground.clone());
            picture.pixels.copy_from_slice(&ground.pixels);
            self.units(&mut picture, scene, radar, ink);
            events.draw(&mut picture, radar, scene.tick);
            self.picture = Some(picture);
            self.picture_key = Some(key);
        }
        let origin = radar.origin();
        let (x, y) = (scene.window.0 + origin.0, scene.window.1 + origin.1);
        c.blit(
            self.picture.as_ref().expect("picture was just prepared"),
            x,
            y,
        );
        let [fx, fy, fw, fh] = self.camera_frame(scene, radar);
        c.outline(scene.window.0 + fx, scene.window.1 + fy, fw, fh, scene.trim);
        c.outline(
            x - 1,
            y - 1,
            plate.w as i32 + 2,
            plate.h as i32 + 2,
            scene.trim,
        );
    }

    fn shroud(&mut self, scene: &Scene<'_>, radar: &Radar) {
        let plate = radar.plate();
        // The battlefield shroud lies on the picture, not on the ground below
        // it. Raised ground is therefore covered by cells further up the map.
        let drawn = scene.vision.and_then(|v| {
            let (revision, bits) = scene.owners?.0.projected_shroud()?;
            Some(VisionSnap {
                revision,
                bits,
                ..v
            })
        });
        let vision = drawn.or(scene.vision);
        let key = (radar.revision(), vision.map(|v| v.revision));
        if self.ground_key == Some(key) && self.ground.is_some() {
            return;
        }
        let probe_key = (radar.area(), drawn.is_some());
        if self.probe_key != Some(probe_key) {
            self.probe_key = Some(probe_key);
            self.probes.clear();
            for py in 0..plate.h as i32 {
                self.probes.extend((0..plate.w as i32).map(|px| {
                    let (x, y) = radar.cell_at(px, py);
                    let level = if drawn.is_some() {
                        i32::from(radar.level(x, y))
                    } else {
                        0
                    };
                    (x - level / 2, y - level / 2, level % 2 != 0)
                }));
            }
        }
        let mut ground = self
            .ground
            .take()
            .filter(|old| (old.w, old.h) == (plate.w, plate.h))
            .unwrap_or_else(|| plate.clone());
        ground.pixels.copy_from_slice(&plate.pixels);
        self.lit.clear();
        self.lit.extend(self.probes.iter().map(|&(x, y, half)| {
            vision.is_none_or(|v| v.explored(x, y) || (half && v.explored(x - 1, y - 1)))
        }));
        for (pixel, _) in as_pixels_mut(&mut ground.pixels)
            .iter_mut()
            .zip(&self.lit)
            .filter(|(_, lit)| !**lit)
        {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
        self.ground = Some(ground);
        self.ground_key = Some(key);
        self.changes = self.changes.wrapping_add(1);
    }

    /// Several units can share a pixel. The player's own come first, the latest
    /// arrival on top. Among the others the first one keeps the pixel.
    fn units(
        &mut self,
        picture: &mut Image,
        scene: &Scene<'_>,
        radar: &Radar,
        ink: impl Fn(u8) -> [u8; 4],
    ) {
        let rule = |key, default| {
            scene
                .rules
                .get("General", key)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(default)
        };
        let (step, length) = (
            rule("FlashFrameTime", 7).max(1),
            rule("RadarCombatFlashTime", 21),
        );
        let tick = scene.tick;
        self.flashes
            .retain(|_, start| tick.wrapping_sub(*start) < length);
        for unit in scene.units {
            if let Some(id) = unit.type_id.as_deref().map(str::trim)
                && !self.marks.contains_key(id)
            {
                self.marks
                    .insert(id.to_owned(), Mark::read(scene.rules, id, self.yuri));
            }
        }
        self.occupants.clear();
        self.occupants.resize(picture.w * picture.h, 0);
        self.homes.clear();
        // A vehicle that passes for a tree gives away no owner. Whoever owns
        // it, its dot has the same dark blue.
        for tree in scene
            .owners
            .iter()
            .flat_map(|(session, _)| session.terrain_images())
        {
            if radar.contains(tree.x, tree.y) {
                let (x, y) = radar.clamp(radar.point(tree.x * 256 + 128, tree.y * 256 + 128));
                let i = y as usize * picture.w + x as usize;
                if self.lit[i] {
                    picture.pixels[4 * i..4 * i + 4].copy_from_slice(&TREE_DOT);
                }
            }
        }
        let building = |unit: &&UnitDto| unit.kind == 2;
        let own = |unit: &&UnitDto| unit.side == 0;
        let mut dot = |unit: &UnitDto| self.dot(picture, scene, radar, unit, &ink, step, length);
        let others = || scene.units.iter().rev().filter(|u| !own(u));
        others().filter(|u| !building(u)).for_each(&mut dot);
        others().filter(building).for_each(&mut dot);
        let mine = || scene.units.iter().filter(own);
        mine().filter(building).for_each(&mut dot);
        mine().filter(|u| !building(u)).for_each(&mut dot);
    }

    #[allow(clippy::too_many_arguments)]
    fn dot(
        &mut self,
        picture: &mut Image,
        scene: &Scene<'_>,
        radar: &Radar,
        unit: &UnitDto,
        ink: &impl Fn(u8) -> [u8; 4],
        step: u32,
        length: u32,
    ) {
        if unit.hp <= 0 {
            return;
        }
        let own = unit.side == 0;
        let mark = unit
            .type_id
            .as_deref()
            .and_then(|id| self.marks.get(id.trim()))
            .copied();
        let session = scene.owners.map(|(session, _)| session);
        if let Some(mark) = mark {
            let allied = || session.map_or(unit.side == 2, |s| s.can_view_capacity(unit.side));
            let passive =
                || session.map_or(unit.side == 3, |s| s.passive_owner(unit.id, unit.side));
            if mark.absent || !own && (mark.secret && !allied() || mark.minor && passive()) {
                return;
            }
        }
        let corner = (unit.x * 256 + 128, unit.y * 256 + 128);
        let (at, plan) = if unit.kind == 2 {
            let plan = session
                .and_then(|s| s.structure_size(unit.id))
                .or(mark.map(|m| m.plan))
                .unwrap_or((1, 1));
            (corner, Some(plan))
        } else {
            // Live positions count from the middle of cell zero.
            let live = session.and_then(|s| s.surface_position(unit.id));
            (
                live.map_or(corner, |([x, y, _], _)| (x + 128, y + 128)),
                None,
            )
        };
        let (w, h) = plan.unwrap_or((1, 1));
        let home = ((at.0 + (w - 1) * 128) >> 8, (at.1 + (h - 1) * 128) >> 8);
        let inside = radar.contains(home.0, home.1);
        let point = radar.point(at.0, at.1);
        let (x, y) = radar.clamp(point);
        // Outside the open area, own units keep their dot as far as the picture
        // reaches. Red Alert 2 does this for everyone, and it moves the
        // buildings of the other players to the border.
        if !inside {
            let reached = (x, y) == point && (own || !self.yuri);
            if !reached && (self.yuri || own || plan.is_none()) {
                return;
            }
        }
        let mut color = self.color(scene, unit, ink);
        if own && let Some(start) = self.flashes.get(&unit.id) {
            let left = length - scene.tick.wrapping_sub(*start);
            if (left - 1) / step % 2 == 1 {
                color = [!color[0], !color[1], !color[2], 255];
            }
        }
        self.homes.insert(unit.id, home);
        let (lit, occupants) = (&self.lit, &mut self.occupants);
        let mut paint = |x: i32, y: i32| {
            if x < 0 || y < 0 || x >= picture.w as i32 || y >= picture.h as i32 {
                return;
            }
            let i = y as usize * picture.w + x as usize;
            if own || lit[i] {
                occupants[i] = unit.id;
                picture.pixels[4 * i..4 * i + 4].copy_from_slice(&color);
            }
        };
        match plan {
            Some(plan) => radar.plan(plan, |dx, dy| paint(x + dx, y + dy)),
            None => paint(x, y),
        }
    }

    /// A disguise shows the house it imitates, except to allies.
    fn color(&self, scene: &Scene<'_>, unit: &UnitDto, ink: &impl Fn(u8) -> [u8; 4]) -> [u8; 4] {
        let Some((session, art)) = scene.owners else {
            return ink(unit.side);
        };
        if unit.kind == 0
            && unit.side != 0
            && !session.can_view_capacity(unit.side)
            && let Some(mask) = session.infantry_uniform(unit.id, unit.side)
        {
            return art
                .house_dot(mask.side, mask.house)
                .unwrap_or_else(|| ink(mask.side));
        }
        art.campaign_dot(session, unit)
            .unwrap_or_else(|| ink(unit.side))
    }

    /// The frame follows the ground in the middle of the battlefield.
    fn camera_frame(&mut self, scene: &Scene<'_>, radar: &Radar) -> [i32; 4] {
        if let Some((cam, area, frame)) = self.camera
            && cam == scene.cam
            && area == radar.area()
        {
            return frame;
        }
        let middle = (scene.cam.0, scene.cam.1 + FIELD.1 / 2 - CAMERA_ROW);
        let cell = scene
            .land
            .pick(middle.0, middle.1)
            .unwrap_or_else(|| crate::terrain::flat_cell(middle.0, middle.1));
        let frame = radar.camera_frame(cell, FIELD);
        self.camera = Some((scene.cam, radar.area(), frame));
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_radar_uses_the_resolved_rule_and_preserves_named_mission_paint() {
        let rules = Ini::parse(b"[Colors]\nDarkGreen=81,200,210\nDarkSky=131,200,230\n").unwrap();
        let palette = crate::art::SeatPalette::resolve(&rules);
        let mut seats = [None; 10];
        let local = [53, 191, 115, 255];
        assert_eq!(seat_rgba(0, &seats, &palette, Some(local)), local);
        seats[0] = Some(2);
        seats[4] = Some(6);
        assert_eq!(seat_rgba(0, &seats, &palette, None), palette.0[2]);
        assert_ne!(seat_rgba(0, &seats, &palette, None), local);
        assert_eq!(seat_rgba(4, &seats, &palette, None), palette.0[6]);
        assert_eq!(seat_rgba(3, &seats, &palette, None), COLOR_NEUTRAL);
    }

    #[test]
    fn radar_unit_rgba_neutral_seat_and_campaign() {
        let mut seats = [None; 10];
        assert_eq!(radar_unit_rgba(1, &seats), COLOR_ENEMY);
        assert_eq!(radar_unit_rgba(3, &seats), COLOR_NEUTRAL);
        assert_eq!(radar_unit_rgba(0, &seats), COLOR_OWN);
        seats[4] = Some(2);
        let rgb = crate::art::PLAYER_COLORS[2];
        assert_eq!(radar_unit_rgba(4, &seats), [rgb[0], rgb[1], rgb[2], 255]);
        let campaign = [None; 10];
        assert_eq!(radar_unit_rgba(0, &campaign), COLOR_OWN);
        assert_eq!(radar_unit_rgba(1, &campaign), COLOR_ENEMY);
        assert_eq!(radar_unit_rgba(3, &campaign), COLOR_NEUTRAL);
    }

    #[test]
    fn radar_offline_gate_requires_power_and_building() {
        let rules = Ini::default();
        let unit = UnitDto {
            id: 1,
            side: 0,
            kind: 2,
            x: 0,
            y: 0,
            hp: 800,
            type_id: Some("GAAIRC".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        };
        assert!(!RadarSources::default().online(
            std::slice::from_ref(&unit),
            &Power {
                output: 10,
                drain: 50
            },
            &rules
        ));
        assert!(RadarSources::default().online(
            std::slice::from_ref(&unit),
            &Power {
                output: 200,
                drain: 50
            },
            &rules
        ));
        let rules = Ini::parse(b"[GAAIRC]\nRadar=no\n[Custom]\nRadar=Yes\n").unwrap();
        let mut sources = RadarSources::default();
        let mut unit = unit;
        let power = Power {
            output: 50,
            drain: 50,
        };
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.type_id = Some("Custom".into());
        assert!(sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.kind = 1;
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.kind = 2;
        unit.side = 1;
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        unit.side = 0;
        unit.hp = 0;
        assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
        assert!(!RadarSources::default().online(
            &[],
            &Power {
                output: 200,
                drain: 50
            },
            &rules
        ));
    }

    fn land() -> Terrain {
        let cells = (0..80)
            .flat_map(|y| (0..80).map(move |x| (x, y, 0u8, 0u8)))
            .filter(|&(x, y, ..)| {
                (0..79).contains(&(x - y + 39)) && (0..80).contains(&(x + y - 41))
            });
        crate::terrain::test_terrain_with_map(40, 40, [2, 2, 36, 32], cells.collect())
    }

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32, type_id: &str) -> UnitDto {
        UnitDto {
            id,
            side,
            kind,
            x,
            y,
            hp: 100,
            type_id: Some(type_id.into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    struct Setup {
        land: Terrain,
        units: Vec<UnitDto>,
        rules: Ini,
        vision: Option<(u32, Vec<u8>)>,
        tick: u32,
    }

    impl Setup {
        fn new(units: Vec<UnitDto>, rules: &str) -> Self {
            let rules = Ini::parse(rules.as_bytes()).unwrap();
            Self {
                land: land(),
                units,
                rules,
                vision: None,
                tick: 0,
            }
        }

        fn draw(&self, screen: &mut RadarScreen) -> Canvas {
            let mut c = Canvas::new();
            let scene = Scene {
                window: (0, 0),
                land: &self.land,
                units: &self.units,
                owners: None,
                vision: self.vision.as_ref().map(|(revision, bits)| VisionSnap {
                    width: 80,
                    height: 80,
                    revision: *revision,
                    bits,
                }),
                tick: self.tick,
                cam: self.land.world(26, 26),
                rules: &self.rules,
                trim: [1, 2, 3, 255],
            };
            let seats = [None; 10];
            screen.draw(&mut c, &scene, &RadarEventState::default(), |side| {
                radar_unit_rgba(side, &seats)
            });
            c
        }

        /// Colour at the middle of a cell.
        fn cell(&self, c: &Canvas, x: i32, y: i32) -> [u8; 3] {
            let radar = self.land.radar();
            let (px, py) = radar.point(x * 256 + 128, y * 256 + 128);
            let i = 4 * ((py + radar.origin().1) as usize * c.w + (px + radar.origin().0) as usize);
            c.pixels[i..i + 3].try_into().unwrap()
        }
    }

    const GROUND: [u8; 3] = [48, 140, 48];
    const OWN: [u8; 3] = [57, 252, 57];
    const ENEMY: [u8; 3] = [252, 57, 57];

    fn explored(cells: &[(i32, i32)]) -> Vec<u8> {
        let mut bits = vec![0; 80 * 80 / 8];
        for &(x, y) in cells {
            let i = (y * 80 + x) as usize;
            bits[i / 8] |= 1 << (i % 8);
        }
        bits
    }

    #[test]
    fn shroud_hides_ground_and_others_but_not_own_units() {
        let mut setup = Setup::new(
            vec![
                unit(1, 0, 1, 30, 30, "A"),
                unit(2, 1, 1, 34, 34, "A"),
                unit(3, 1, 1, 36, 36, "A"),
            ],
            "",
        );
        let mut screen = RadarScreen::default();
        assert_eq!(setup.cell(&setup.draw(&mut screen), 34, 34), ENEMY);
        setup.vision = Some((1, explored(&[(36, 36), (38, 38)])));
        let c = setup.draw(&mut screen);
        assert_eq!(setup.cell(&c, 30, 30), OWN);
        assert_eq!(setup.cell(&c, 34, 34), [0; 3]);
        assert_eq!(setup.cell(&c, 36, 36), ENEMY);
        assert_eq!(setup.cell(&c, 38, 38), GROUND);
        // More explored ground reaches the retained picture.
        setup.vision = Some((2, explored(&[(34, 34)])));
        let c = setup.draw(&mut screen);
        assert_eq!(setup.cell(&c, 34, 34), ENEMY);
        assert_eq!(setup.cell(&c, 38, 38), [0; 3]);
    }

    #[test]
    fn rules_decide_which_objects_have_a_dot() {
        let rules = "[Hidden]\nInvisible=yes\n[Post]\nInvisibleInGame=yes\n[Secret]\nRadarInvisible=yes\n\
            [Minor]\nInsignificant=yes\n[Shown]\nInsignificant=yes\nRadarVisible=yes\n";
        let kinds = ["Hidden", "Post", "Secret", "Minor", "Shown"];
        for (yuri, side, expect) in [
            (true, 0, [false, false, true, true, true]),
            (true, 1, [false, false, false, true, true]),
            (true, 3, [false, false, false, false, true]),
            (false, 3, [false, false, false, true, true]),
        ] {
            let units = kinds
                .iter()
                .enumerate()
                .map(|(i, id)| unit(i as u32 + 1, side, 1, 28 + 3 * i as i32, 30, id))
                .collect();
            let setup = Setup::new(units, rules);
            let c = setup.draw(&mut RadarScreen::new(yuri));
            for (i, shown) in expect.into_iter().enumerate() {
                let found = setup.cell(&c, 28 + 3 * i as i32, 30) != GROUND;
                assert_eq!(found, shown, "yuri {yuri} side {side} {}", kinds[i]);
            }
        }
    }

    #[test]
    fn own_units_stay_on_top_and_one_pixel_leads_to_one_unit() {
        let setup = Setup::new(
            vec![unit(1, 0, 1, 30, 30, "A"), unit(2, 1, 1, 30, 30, "A")],
            "",
        );
        let mut screen = RadarScreen::default();
        let c = setup.draw(&mut screen);
        assert_eq!(setup.cell(&c, 30, 30), OWN);
        let radar = setup.land.radar();
        let (px, py) = radar.point(30 * 256 + 128, 30 * 256 + 128);
        let at = |x, y| screen.spot(&setup.land, (x + radar.origin().0, y + radar.origin().1));
        assert_eq!(
            at(px, py),
            Some(Spot {
                cell: (30, 30),
                unit: Some(1)
            })
        );
        assert_eq!(at(px + 9, py).unwrap().unit, None);
        assert_eq!(at(-1, py), None);
    }

    #[test]
    fn hits_make_own_units_blink() {
        let rules = "[General]\nFlashFrameTime=7\nRadarCombatFlashTime=49\n";
        let mut setup = Setup::new(vec![unit(1, 0, 1, 30, 30, "A")], rules);
        let mut screen = RadarScreen::default();
        screen.flash(1, 100);
        let mut phases = Vec::new();
        for tick in 100..160 {
            setup.tick = tick;
            let c = setup.draw(&mut screen);
            let inverted = setup.cell(&c, 30, 30) == OWN.map(|v| !v);
            if phases.last().is_none_or(|&(_, last)| last != inverted) {
                phases.push((tick, inverted));
            }
        }
        assert_eq!(
            phases,
            [
                (100, false),
                (107, true),
                (114, false),
                (121, true),
                (128, false),
                (135, true),
                (142, false)
            ]
        );
    }
}
