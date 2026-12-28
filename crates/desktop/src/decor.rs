//! Map overlays, terrain objects, and neutral structures.
//!
//! OverlayTypes plus rules(md)/art(md), theater SHP with overlay/iso/unit/anim
//! palettes, pre-cached frames (keyed by file + palette), and cell-bucket culling.
//! Neutral buildings also load Idle/Active looping layers from art (own NewTheater,
//! Rate timing, X/Y anchors, and palettes). Building/terrain `AlphaImage` sprites
//! are an independent destination-color layer (see `alpha`). Missing art is
//! skipped (never invented); load never panics.

mod alpha;
mod bridges;
mod terrain_animation;
pub(crate) use terrain_animation::terrain_animations;
mod ground_ink;
mod walls;
pub(crate) use bridges::Decks;
mod cell_lights;
mod lighting;
pub(crate) use cell_lights::CellLights;

use crate::canvas::{Canvas, Image, shade::Shade};
use crate::library::Library;
use crate::scene::View;
use crate::terrain::Terrain;
use alpha::{AlphaRecipe, AlphaSprite, Alphas, alpha_image_name, draw_alpha_items};
use lighting::{
    Lamp, LampRecipe, LightHints, ObjectKind, is_invisible_in_game, is_pure_lightpost,
    resolve_object_mode,
};
use rera21_assets::ini::Ini;
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;
use rera21_match::battle::{BattleResponse, BattleSession, UnitDto};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const VIEW_PAD: i32 = 160;
const CELL_BUCKET: i32 = 16;
/// Scenery and unit shadows darken the ground alike.
const SHADOW_COVER: u8 = crate::canvas::SHADOW_A;
/// Standard ore/gem body frames prewarmed per SHP+palette (0..=11).
const ORE_PREWARM_LAST: usize = 11;
/// Frames/minute default: rate 900 advances one frame per battle tick.
const DEFAULT_ANIM_RATE: u32 = 900;
/// Whole-tick delays of normalized layers follow the match speed.
const DEFAULT_ANIM_SPEED: u32 = 3;
/// Diamond-top lift for building body + Idle/Active layers (tile-center pose).
const BUILDING_TOP_DY: i32 = 15;
const NUM_BOUND: i32 = 1_000_000;
/// Ready-state looping overlays on neutral structures (body drawn separately).
const LOOP_LAYER_KEYS: &[&str] = &[
    "IdleAnim",
    "ActiveAnim",
    "ActiveAnimTwo",
    "ActiveAnimThree",
    "ActiveAnimFour",
];

const BRIDGE_LOW_WOOD: (i32, i32) = (74, 99);
const BRIDGE_LOW_CONCRETE: (i32, i32) = (205, 230);
const BRIDGE_HIGH_CONCRETE: (i32, i32) = (24, 25);
const BRIDGE_HIGH_WOOD: (i32, i32) = (237, 238);
const BRIDGE_PLACEHOLDERS: [i32; 4] = [100, 101, 231, 232];
/// High-bridge deck elev above cell z (matches terrain bridge_elev for High).
const HIGH_BRIDGE_DECK_ELEV: u8 = 4;

use rera21_match::battle::mineral_base_for_id;

#[derive(Clone, Copy)]
struct MineralArt {
    sheet: usize,
    light: crate::lighting::Mode,
}

#[derive(Default)]
struct Minerals {
    art: HashMap<u8, MineralArt>,
    patterned: HashSet<u8>,
}

impl Minerals {
    fn at(&self, id: u8, x: i32, y: i32, ramp: u8) -> Option<MineralArt> {
        let pattern = self
            .patterned
            .contains(&id)
            .then(|| mineral_pattern(id, x, y, ramp))
            .flatten();
        pattern
            .and_then(|key| self.art.get(&key))
            .or_else(|| self.art.get(&id))
            .copied()
    }
}

struct TheaterSpec {
    iso: &'static str,
    overlay: &'static str,
    unit: &'static str,
    lib: &'static str,
    ext: &'static str,
    new_theater: char,
}

#[derive(Clone, Copy)]
enum Kind {
    Overlay,
    Terrain,
    Building,
}

struct ObjectArt {
    image: String,
    theater: bool,
    terrain_palette: bool,
    should_use_cell_drawer: bool,
    anim_palette: bool,
    alt_palette: bool,
    custom_palette: Option<String>,
    has_shadow: bool,
    foundation: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    Center(i32),
    Overlay,
    Foundation,
}

impl Anchor {
    /// Standing overlays share a cell-relative origin for body and shadow.
    /// Only flat resource tiles use the canvas-relative overlay anchor.
    const CELL_OBJECT: Self = Self::Center(-12);

    fn terrain(spawns_ore: bool) -> Self {
        Self::Center(if spawns_ore { -16 } else { 0 })
    }

    fn top(self, y: i32, height: i32) -> i32 {
        match self {
            // Both the body and its shadow use the untrimmed canvas.
            Self::Center(offset) => y + offset - height / 2,
            Self::Overlay => y - (height * 3 + 2) / 4,
            Self::Foundation => y - BUILDING_TOP_DY - height / 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OverlayState {
    Cached,
    Terrain,
    AnimatedTerrain(u32),
    Bridge { authored: bool },
    Wall(u8),
    Obstacle(u8),
}

struct DrawItem {
    overlay: OverlayState,
    /// Fractional cell for projection (foundation centers).
    rx: f64,
    ry: f64,
    /// Integer cell for depleted checks and bucket keys.
    cell_rx: i32,
    cell_ry: i32,
    depth: f64,
    shadow_start: usize,
    anchor: Anchor,
    ore: bool,
    /// Cleared by `apply_mineral_update(..., None)`; ignored when not ore.
    ore_gone: bool,
    /// Index into `Decor::ore_sheets` for ore/gem body sequences; `usize::MAX` = none.
    ore_sheet: usize,
    /// Index into `frames` for the body sprite; `usize::MAX` = missing.
    body: usize,
    /// Optional shadow mask index in `frames`.
    shadow: usize,
    /// Indices into `Decor::anim_layers` (Idle/Active…); empty = static body only.
    anims: Vec<usize>,
    /// Theater lighting sample mode for body + looping layers (unless layer opts out).
    light: crate::lighting::Mode,
    /// Added to `land.z_at` when sampling FrameLight (high-bridge deck only).
    deck_elev: u8,
}

/// One Idle/Active looping overlay: prewarmed playable frames + battle-tick timing.
struct AnimLayer {
    /// Body frame ids for relative indices `0..count` (absolute SHP start baked in).
    bodies: Vec<usize>,
    /// Parallel soft-shadow ids (`usize::MAX` = none).
    shadows: Vec<usize>,
    /// Whole battle ticks per frame before normalization. Zero keeps the first frame.
    delay: u32,
    normalized: bool,
    reverse: bool,
    loop_count: i32,
    x: i32,
    y: i32,
    /// Art `UseNormalLight` → sample Mode::None instead of the parent building mode.
    normal_light: bool,
}

impl AnimLayer {
    fn interval(&self, speed: u32) -> u32 {
        match self.delay {
            0 => 0,
            delay if self.normalized => crate::art::normalized_delay(delay, speed),
            delay => delay,
        }
    }
}

/// Both light layers share the same building lifetime and projection.
#[derive(Default)]
struct LiveLamps {
    key: Option<u64>,
    items: Vec<Lamp>,
    alphas: Vec<AlphaSprite>,
}

struct TerrainSprite {
    body: usize,
    shadow: Option<usize>,
    light: crate::lighting::Mode,
}

/// Body and shadow share this origin. Only the body accepts clicks.
fn crate_origin(image: &Image, (x, y): (i32, i32)) -> (i32, i32) {
    (
        x - image.w as i32 / 2,
        Anchor::CELL_OBJECT.top(y, image.h as i32),
    )
}

fn crate_hit(image: &Image, center: (i32, i32), (x, y): (i32, i32)) -> bool {
    let (left, top) = crate_origin(image, center);
    let (dx, dy) = ((x - left) as usize, (y - top) as usize);
    dx < image.w && dy < image.h && image.pixels[4 * (dy * image.w + dx) + 3] != 0
}

/// Pre-loaded map decor sprites (ore/gems, trees/rocks, neutral buildings).
#[derive(Default)]
pub struct Decor {
    pub(crate) cover: crate::art::Cover,
    items: Vec<DrawItem>,
    disguises: HashMap<String, TerrainSprite>,
    crates: [Option<TerrainSprite>; 2],
    buckets: HashMap<(i32, i32), Vec<usize>>,
    frames: Vec<Image>,
    bridges: bridges::Sheets,
    terrain_frames: Vec<Vec<Option<bridges::Frame>>>,
    walls: walls::Sheets,
    /// Shared ore/gem body frame ids; cells store an index into this table.
    ore_sheets: Vec<Vec<usize>>,
    minerals: Minerals,
    ink: ground_ink::GroundInk,
    /// Looping Idle/Active layers referenced by `DrawItem::anims`.
    anim_layers: Vec<AnimLayer>,
    pub(crate) animation_speed: u32,
    max_z: u8,
    /// Light sources that do not depend on a living building.
    lamps: Vec<Lamp>,
    /// Type id (lower) → the light of its buildings.
    lamp_recipes: HashMap<String, LampRecipe>,
    /// Living KIND_BASE lamps synced from battle state (create / destroy / sell).
    live_lamps: LiveLamps,
    /// Shadows on the ground of the current frame.
    shade: RefCell<Shade>,
    next_lamps: Vec<Lamp>,
    static_emitters: HashMap<(i32, i32), String>,
    cell_lights: CellLights,
    /// Independent AlphaImage sprites (terrain + static structures).
    alphas: Alphas,
    /// Type id (lower) → pre-baked AlphaImage recipe; sheets live in `alphas`.
    alpha_recipes: HashMap<String, AlphaRecipe>,
}

/// World row at the top of the canvas for this camera.
fn viewport_top(cam: (i32, i32)) -> i32 {
    cam.1 - ORIGIN_Y
}

impl Decor {
    /// The top row of the opening view is row zero of the depth plane.
    pub(crate) fn set_depth_origin(&mut self, cam: (i32, i32)) {
        self.bridges.depth_origin = viewport_top(cam);
    }

    /// Resolve OverlayTypes / Terrain / neutral Structures into cached frames.
    /// Soft-fails on missing theater, palette, or SHP — never panics or invents art.
    #[cfg(test)]
    pub fn load(lib: &Library, profile: &str, land: &Terrain, ini: &Ini) -> Self {
        Self::load_with_session(lib, profile, land, ini, None)
    }

    /// Index the complete repairable spans at startup. Missing sections share
    /// the usual depth order, buckets and shadow masks but need a live deck.
    pub(crate) fn load_with_session(
        lib: &Library,
        profile: &str,
        land: &Terrain,
        ini: &Ini,
        session: Option<&BattleSession>,
    ) -> Self {
        let profile = normalize_profile(profile);
        let theater_key = land.map.theater.trim().to_ascii_lowercase();
        let Some(theater) = resolve_theater(&theater_key, profile) else {
            return Self::default();
        };
        let theater = &theater;

        let rules = load_ini_chain(
            lib,
            if profile == "ra2" {
                &["rules.ini", "rulesmd.ini"]
            } else {
                &["rulesmd.ini", "rules.ini"]
            },
        );
        let art_ini = load_ini_chain(
            lib,
            if profile == "ra2" {
                &["art.ini", "artmd.ini"]
            } else {
                &["artmd.ini", "art.ini"]
            },
        );

        // Load real palette files on demand; never invent substitute colors.
        let unit_pal_name = resolve_unit_palette_name(lib, theater);
        let mut palettes: HashMap<String, Palette> = HashMap::new();

        let overlay_names = build_overlay_names(&rules, ini);
        let mut items: Vec<DrawItem> = Vec::new();
        let mut frame_index: HashMap<String, usize> = HashMap::new();
        let mut frames: Vec<Image> = Vec::new();
        let mut shp_cache: HashMap<String, Vec<u8>> = HashMap::new();
        let mut ore_sheets: Vec<Vec<usize>> = Vec::new();
        let mut ore_sheet_keys: HashMap<String, usize> = HashMap::new();

        let gaps: Vec<_> = session
            .into_iter()
            .flat_map(BattleSession::bridge_gaps)
            .filter_map(|(rx, ry, id, data)| {
                Some(rera21_assets::map::Overlay {
                    rx,
                    ry,
                    id: u8::try_from(id).ok()?,
                    data,
                })
            })
            .collect();
        let bridges = bridges::Sheets::load(
            lib,
            land,
            &gaps,
            &overlay_names,
            &rules,
            &art_ini,
            theater,
            &mut palettes,
            &mut shp_cache,
            &mut frame_index,
            &mut frames,
        );
        // Load all variants of each present species once. A flat cell can
        // acquire its first deposit mid-match without touching the archive.
        let mut minerals = Minerals::default();
        let mut needed = [false; 256];
        if let Some(base) = session.and_then(BattleSession::terrain_mineral_image) {
            needed[usize::from(base)] = true;
        }
        let mut overlay_ids = [false; 256];
        for id in session
            .into_iter()
            .flat_map(BattleSession::construction_wall_ids)
        {
            overlay_ids[usize::from(id)] = true;
        }
        for overlay in &land.map.overlays {
            overlay_ids[usize::from(overlay.id)] = true;
            if let Some(base) = mineral_base_for_id(overlay.id) {
                needed[usize::from(base)] = true;
            }
        }
        let walls = walls::Sheets::load(
            lib,
            &overlay_ids,
            &overlay_names,
            &rules,
            ini,
            &art_ini,
            theater,
            &unit_pal_name,
            &mut palettes,
            &mut frames,
        );
        for id in u8::MIN..=u8::MAX {
            let Some(base) = mineral_base_for_id(id) else {
                continue;
            };
            if !needed[usize::from(base)] {
                continue;
            }
            let Some(name) = overlay_names.get(&i32::from(id)) else {
                continue;
            };
            let fields = section_map(&rules, name);
            if flag_yes(lighting::rules_get(&fields, "Tiberium")) {
                minerals.patterned.insert(id);
            }
            let art = resolve_object_art(&art_ini, name, Kind::Overlay, &fields);
            let Some(shp) = resolve_shp(lib, &art, theater) else {
                continue;
            };
            let pal_name =
                resolve_palette_name(theater, &unit_pal_name, &art, &fields, Kind::Overlay);
            let Some(pal) = cached_palette(lib, &pal_name, &mut palettes) else {
                continue;
            };
            let (body, sheet) = warm_ore_sheet(
                lib,
                &shp,
                0,
                &pal_name,
                pal,
                &mut shp_cache,
                &mut frame_index,
                &mut frames,
                &mut ore_sheets,
                &mut ore_sheet_keys,
            );
            if body != usize::MAX {
                minerals.art.insert(
                    id,
                    MineralArt {
                        sheet,
                        light: light_mode_for(&art, &fields, Kind::Overlay),
                    },
                );
            }
        }
        let crate_rules = rules_for_placed_type(&rules, ini, "CrateRules");
        let crates = ["CrateImg", "WaterCrateImg"].map(|key| {
            let name = lighting::rules_get(&crate_rules, key)?.trim();
            let fields = rules_for_placed_type(&rules, ini, name);
            let art = resolve_object_art(&art_ini, name, Kind::Overlay, &fields);
            let shp = resolve_shp(lib, &art, theater)?;
            let palette =
                resolve_palette_name(theater, &unit_pal_name, &art, &fields, Kind::Overlay);
            let pal = cached_palette(lib, &palette, &mut palettes)?;
            let (body, shadow, start) = warm_item(
                lib,
                &shp,
                0,
                if art.has_shadow { -1 } else { 0 },
                art.has_shadow,
                &palette,
                pal,
                &mut shp_cache,
                &mut frame_index,
                &mut frames,
            );
            (body != usize::MAX).then_some(TerrainSprite {
                body,
                shadow: (start > 0 && shadow < frames.len()).then_some(shadow),
                light: light_mode_for(&art, &fields, Kind::Overlay),
            })
        });
        let tints = |fields: &HashMap<String, String>, name: &str| {
            let art = resolve_object_art(&art_ini, name, Kind::Overlay, fields);
            let bytes = lib.read(&resolve_shp(lib, &art, theater)?).ok()?;
            let shp = Shp::parse(&bytes).ok()?;
            Some(
                (0..shp.frame_count())
                    .filter_map(|i| shp.frame_tint(i))
                    .collect::<Box<[_]>>(),
            )
        };
        let crate_inks = ["CrateImg", "WaterCrateImg"].map(|key| {
            let name = lighting::rules_get(&crate_rules, key)?.trim();
            tints(&rules_for_placed_type(&rules, ini, name), name)?
                .first()
                .copied()
        });
        let ink = ground_ink::GroundInk::new(
            profile == "yuri",
            land,
            &gaps,
            ini,
            &overlay_names,
            &overlay_ids,
            crate_inks,
            |name| tints(&rules_for_placed_type(&rules, ini, name), name),
        );
        let authored = land.map.overlays.iter().map(|overlay| (overlay, true));
        for (overlay, authored) in authored.chain(gaps.iter().map(|overlay| (overlay, false))) {
            let rx = overlay.rx;
            let ry = overlay.ry;
            let id = i32::from(overlay.id);

            if is_bridge_placeholder(id) {
                continue;
            }

            if is_low_bridge(id) || is_high_bridge(id) {
                let Some(frame) = bridges.lookup(rx, ry, u16::from(overlay.id), overlay.data, true)
                else {
                    continue;
                };
                let high = is_high_bridge(id);
                items.push(DrawItem {
                    overlay: OverlayState::Bridge { authored },
                    rx: f64::from(rx),
                    ry: f64::from(ry),
                    cell_rx: rx,
                    cell_ry: ry,
                    depth: f64::from(rx + ry) + if high { 0.5 } else { 0.25 },
                    shadow_start: frame.shadow_start,
                    anchor: Anchor::Center(bridges::origin_y(id)),
                    ore: false,
                    ore_gone: false,
                    ore_sheet: usize::MAX,
                    body: frame.body,
                    shadow: frame.shadow,
                    anims: Vec::new(),
                    light: crate::lighting::Mode::Full,
                    deck_elev: if high { HIGH_BRIDGE_DECK_ELEV } else { 0 },
                });
                continue;
            }

            if is_ore_overlay(id) {
                if let Some(art) = minerals.at(overlay.id, rx, ry, land.ramp_at(rx, ry)) {
                    items.push(mineral_item(
                        rx,
                        ry,
                        overlay.id,
                        overlay.data,
                        art,
                        &ore_sheets,
                    ));
                }
                continue;
            }
            if let Some(item) = walls.item(rx, ry, overlay.id, overlay.data, true) {
                items.push(item);
            }
        }

        // A chosen terrain id need not also occur in the map's static terrain.
        // Use the theater art resolver and caches shared with authored objects.
        let mut disguises = HashMap::new();
        let general = rules_for_placed_type(&rules, ini, "General");
        if let Some(list) = lighting::rules_get(&general, "DefaultMirageDisguises") {
            for name in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if disguises.contains_key(name) {
                    continue;
                }
                let fields = rules_for_placed_type(&rules, ini, name);
                let art = resolve_object_art(&art_ini, name, Kind::Terrain, &fields);
                let Some(shp) = resolve_shp(lib, &art, theater) else {
                    continue;
                };
                let palette =
                    resolve_palette_name(theater, &unit_pal_name, &art, &fields, Kind::Terrain);
                let Some(pal) = cached_palette(lib, &palette, &mut palettes) else {
                    continue;
                };
                let (body, shadow, start) = warm_item(
                    lib,
                    &shp,
                    0,
                    if art.has_shadow { -1 } else { 0 },
                    art.has_shadow,
                    &palette,
                    pal,
                    &mut shp_cache,
                    &mut frame_index,
                    &mut frames,
                );
                if body < frames.len() {
                    disguises.insert(
                        name.to_owned(),
                        TerrainSprite {
                            body,
                            shadow: (start > 0 && shadow < frames.len()).then_some(shadow),
                            light: light_mode_for(&art, &fields, Kind::Terrain),
                        },
                    );
                }
            }
        }

        let mut alphas = Alphas::default();
        let mut alpha_recipes: HashMap<String, AlphaRecipe> = HashMap::new();

        let terrain_slots: HashMap<_, _> = session
            .into_iter()
            .flat_map(BattleSession::terrain_animations)
            .enumerate()
            .map(|(slot, (x, y, count))| ((x, y), (slot, count)))
            .collect();
        let mut terrain_frames = vec![Vec::new(); terrain_slots.len()];
        if let Some(entries) = ini.section("Terrain") {
            let faces = crate::terrain::occlusion::Faces::new(land);
            for (key, value) in entries {
                let Ok(cell) = key.trim().parse::<i32>() else {
                    continue;
                };
                let rx = ((cell % 1000) + 1000) % 1000;
                let ry = cell.div_euclid(1000);
                let type_name = value.trim();
                if type_name.is_empty() {
                    continue;
                }
                let rules_fields = rules_for_placed_type(&rules, ini, type_name);
                let spawns_ore = flag_yes(lighting::rules_get(&rules_fields, "SpawnsTiberium"));
                // AlphaImage is independent of body art — warm even when SHP body is missing.
                if let Some(frame) =
                    warm_alpha_image(lib, theater, &rules_fields, &mut alphas, &mut shp_cache)
                {
                    alphas.push_frame(frame, f64::from(rx), f64::from(ry), spawns_ore);
                }
                let art = resolve_object_art(&art_ini, type_name, Kind::Terrain, &rules_fields);
                let Some(shp) = resolve_shp(lib, &art, theater) else {
                    continue;
                };
                let pal_name = resolve_palette_name(
                    theater,
                    &unit_pal_name,
                    &art,
                    &rules_fields,
                    Kind::Terrain,
                );
                let Some(pal) = cached_palette(lib, &pal_name, &mut palettes) else {
                    continue;
                };
                let shadow_hint: i32 = if art.has_shadow { -1 } else { 0 };
                let anchor = Anchor::terrain(spawns_ore);
                let (wx, wy) = land.world(rx, ry);
                let mut prepare = |number: usize| {
                    let (body, shadow, shadow_start) = warm_item(
                        lib,
                        &shp,
                        number,
                        shadow_hint,
                        art.has_shadow,
                        &pal_name,
                        pal,
                        &mut shp_cache,
                        &mut frame_index,
                        &mut frames,
                    );
                    let image = frames.get(body)?;
                    let origin = (wx - image.w as i32 / 2, anchor.top(wy, image.h as i32));
                    let body = faces.place(&mut frames, body, rx + ry, origin, wy);
                    // The cliff cut and its cached canopy are placement specific.
                    frames[body].cache_upright();
                    Some(bridges::Frame {
                        body,
                        shadow,
                        shadow_start,
                    })
                };
                let Some(first) = prepare(0) else {
                    continue;
                };
                let overlay = if let Some(&(slot, count)) = terrain_slots.get(&(rx, ry)) {
                    let sequence = &mut terrain_frames[slot];
                    if !sequence.is_empty() {
                        continue;
                    }
                    sequence.reserve(usize::from(count));
                    sequence.push(Some(first));
                    for i in 1..count {
                        sequence.push(prepare(usize::from(i)));
                    }
                    OverlayState::AnimatedTerrain(slot as u32)
                } else {
                    OverlayState::Terrain
                };
                let bridges::Frame {
                    body,
                    shadow,
                    shadow_start,
                } = first;
                items.push(DrawItem {
                    overlay,
                    rx: f64::from(rx),
                    ry: f64::from(ry),
                    cell_rx: rx,
                    cell_ry: ry,
                    depth: f64::from(rx + ry) + 0.3,
                    shadow_start,
                    anchor,
                    ore: false,
                    ore_gone: false,
                    ore_sheet: usize::MAX,
                    body,
                    shadow,
                    anims: Vec::new(),
                    light: light_mode_for(&art, &rules_fields, Kind::Terrain),
                    deck_elev: 0,
                });
            }
        }

        let mut lamps = Vec::new();
        let mut static_emitters = HashMap::new();
        let mut lamp_recipes: HashMap<String, LampRecipe> = HashMap::new();
        // Read every BuildingTypes light / AlphaImage (with map overlays) so
        // mid-game construction can light without rescanning rules.
        if let Some(entries) = rules.section("BuildingTypes") {
            for (_, name) in entries {
                let type_name = name.trim();
                if type_name.is_empty() {
                    continue;
                }
                let rules_fields = rules_for_placed_type(&rules, ini, type_name);
                let art = resolve_object_art(&art_ini, type_name, Kind::Building, &rules_fields);
                let foundation = parse_foundation(&art.foundation);
                // Intensity 0 / missing after map merge → no recipe (disabled).
                if let Some(recipe) = LampRecipe::from_rules(&rules_fields, foundation) {
                    lamp_recipes.insert(type_name.to_ascii_lowercase(), recipe);
                }
                if let Some(frame) =
                    warm_alpha_image(lib, theater, &rules_fields, &mut alphas, &mut shp_cache)
                {
                    alpha_recipes.insert(
                        type_name.to_ascii_lowercase(),
                        Alphas::recipe(frame, foundation),
                    );
                }
            }
        }
        let mut cover = crate::art::Cover::default();
        let sheet = std::cell::LazyCell::new(|| crate::art::load_relief(lib));
        let mut anim_layers: Vec<AnimLayer> = Vec::new();
        if let Some(entries) = ini.section("Structures") {
            for (_, value) in entries {
                let fields: Vec<&str> = value.split(',').map(|s| s.trim()).collect();
                if fields.len() < 5 {
                    continue;
                }
                // A destroyed map building has no model or static emitters, even
                // when a mobile already occupies the gap at scenario start.
                if fields[2].parse::<i32>().is_ok_and(|hp| hp <= 0) {
                    continue;
                }
                let owner = fields[0];
                let type_name = fields[1];
                if type_name.is_empty() {
                    continue;
                }
                let rx = parse_i32(fields[3]);
                let ry = parse_i32(fields[4]);
                // Lights first for every Structures row (merge map overrides), then model.
                let rules_fields = rules_for_placed_type(&rules, ini, type_name);
                let art = resolve_object_art(&art_ini, type_name, Kind::Building, &rules_fields);
                let foundation = parse_foundation(&art.foundation);
                let frx = f64::from(rx) + f64::from(foundation.0 - 1) * 0.5;
                let fry = f64::from(ry) + f64::from(foundation.1 - 1) * 0.5;
                let independent = is_invisible_in_game(&rules_fields)
                    || is_pure_lightpost(&rules_fields, type_name);
                let entityized = land.site_size(rx, ry).is_some();
                let live_owner = !is_neutral_owner(owner);
                let recipe_key = type_name.to_ascii_lowercase();
                match LampRecipe::from_rules(&rules_fields, foundation) {
                    Some(recipe) => {
                        // Map overrides win over the BuildingTypes bake.
                        lamp_recipes.insert(recipe_key.clone(), recipe);
                        // Independent posts stay map-static. Real buildings that are
                        // (or will be) battle units sync lamps from living state only
                        // — never leave an orphan glow after destroy / sell.
                        let keep_static = independent || (!entityized && !live_owner);
                        if keep_static {
                            static_emitters.insert((rx, ry), recipe_key.clone());
                            lamps.push(recipe.to_lamp(frx, fry));
                        }
                    }
                    None => {
                        // Zero / invalid intensity after map merge disables live
                        // builds of this type too (drop any BuildingTypes bake).
                        lamp_recipes.remove(&recipe_key);
                    }
                }
                // AlphaImage: map override wins; missing / blank clears the prebake.
                match warm_alpha_image(lib, theater, &rules_fields, &mut alphas, &mut shp_cache) {
                    Some(frame) => {
                        let recipe = Alphas::recipe(frame, foundation);
                        alpha_recipes.insert(recipe_key.clone(), recipe);
                        let keep_static = independent || (!entityized && !live_owner);
                        if keep_static {
                            static_emitters.insert((rx, ry), recipe_key.clone());
                            alphas.push_recipe(recipe, frx, fry);
                        }
                    }
                    None => {
                        alpha_recipes.remove(&recipe_key);
                    }
                }

                let hide_model = independent;
                if hide_model {
                    continue;
                }
                // Live side-3 entity already owns this anchor — skip static SHP ghost.
                if entityized {
                    continue;
                }
                if live_owner {
                    // Player / enemy campaign structures are battle units — skip duplicate art.
                    continue;
                }
                let Some(shp) = resolve_shp(lib, &art, theater) else {
                    continue;
                };
                let mut pal_name = resolve_palette_name(
                    theater,
                    &unit_pal_name,
                    &art,
                    &rules_fields,
                    Kind::Building,
                );
                // A missing theater group leaves the body on the unit palette.
                if art.custom_palette.is_some()
                    && !art.terrain_palette
                    && !art.anim_palette
                    && !art.should_use_cell_drawer
                    && cached_palette(lib, &pal_name, &mut palettes).is_none()
                {
                    pal_name.clone_from(&unit_pal_name);
                }
                let Some(pal) = cached_palette(lib, &pal_name, &mut palettes) else {
                    continue;
                };
                let shadow_hint: i32 = if art.has_shadow { -1 } else { 0 };
                let (body, shadow, shadow_start) = warm_item(
                    lib,
                    &shp,
                    0,
                    shadow_hint,
                    art.has_shadow,
                    &pal_name,
                    pal,
                    &mut shp_cache,
                    &mut frame_index,
                    &mut frames,
                );
                if body == usize::MAX {
                    continue;
                }
                let section = resolve_art_section_name(&art_ini, type_name, &rules_fields);
                cover.insert(&art_ini, &section, (rx, ry), foundation);
                let frame = &mut frames[body];
                if !frame.has_relief() {
                    let profile =
                        crate::art::StructureDepth::read(art_ini.section(&section), foundation);
                    let offset = crate::art::building_sprite_offset(frame.w, frame.h);
                    profile.bake_image(frame, offset, sheet.as_ref(), false);
                }
                let art_section = section_map(&art_ini, &section);
                let anims = load_structure_anim_layers(
                    lib,
                    theater,
                    &unit_pal_name,
                    &art_ini,
                    &art_section,
                    &mut palettes,
                    &mut shp_cache,
                    &mut frame_index,
                    &mut frames,
                    &mut anim_layers,
                );
                items.push(DrawItem {
                    overlay: OverlayState::Cached,
                    rx: f64::from(rx),
                    ry: f64::from(ry),
                    cell_rx: rx,
                    cell_ry: ry,
                    depth: f64::from(rx + ry + foundation.0 + foundation.1),
                    shadow_start,
                    anchor: Anchor::Foundation,
                    ore: false,
                    ore_gone: false,
                    ore_sheet: usize::MAX,
                    body,
                    shadow,
                    anims,
                    light: light_mode_for(&art, &rules_fields, Kind::Building),
                    deck_elev: 0,
                });
            }
        }

        items.sort_by(|a, b| {
            a.depth
                .partial_cmp(&b.depth)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.cell_rx.cmp(&b.cell_rx))
                .then(a.cell_ry.cmp(&b.cell_ry))
        });

        let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, item) in items.iter().enumerate() {
            buckets
                .entry(bucket_key(item.cell_rx, item.cell_ry))
                .or_default()
                .push(i);
        }

        for frame in &mut frames {
            frame.index_coverage();
        }
        let max_z = land_max_z(land);
        Self {
            cover,
            items,
            disguises,
            crates,
            buckets,
            frames,
            bridges,
            terrain_frames,
            walls,
            ore_sheets,
            minerals,
            ink,
            anim_layers,
            animation_speed: DEFAULT_ANIM_SPEED,
            max_z,
            lamps,
            lamp_recipes,
            live_lamps: LiveLamps::default(),
            shade: RefCell::default(),
            next_lamps: Vec::new(),
            static_emitters,
            cell_lights: CellLights::default(),
            alphas,
            alpha_recipes,
        }
    }

    /// Take back the plane that the structures of this frame have finished with.
    pub(crate) fn keep_shade(&self, shade: Shade) {
        self.shade.replace(shade);
    }

    pub(crate) fn crate_at(
        &self,
        land: &Terrain,
        session: &BattleSession,
        world: (i32, i32),
    ) -> Option<(i32, i32)> {
        // Read front to back, opposite the paint order, including water crates.
        session.live_crates().iter().rev().find_map(|row| {
            let sprite = self.crates[usize::from(row.water)].as_ref()?;
            let (x, y) = (i32::from(row.x), i32::from(row.y));
            let center = land.world_lifted(x, y, 0);
            (crate_hit(&self.frames[sprite.body], center, world)
                && land.in_playable(x, y)
                && session.explored_cell(x, y))
            .then_some((x, y))
        })
    }

    pub(crate) fn paint_crates(&self, c: &mut Canvas, view: &View<'_>) {
        for row in view
            .session
            .into_iter()
            .flat_map(BattleSession::live_crates)
        {
            let Some(sprite) = &self.crates[usize::from(row.water)] else {
                continue;
            };
            let (x, y) = (i32::from(row.x), i32::from(row.y));
            let center = view.on_canvas(view.land.world_lifted(x, y, 0));
            let image = &self.frames[sprite.body];
            let (left, top) = crate_origin(image, center);
            if let Some(shadow) = sprite.shadow {
                blit_shadow(c, &self.frames[shadow], left, top, None, None);
            }
            let gain = view.light.gain(view.land, x, y, sprite.light);
            c.blit_faded(image, left, top, gain, 255);
        }
    }

    /// Terrain forms are stationary units. Draw at the unit foot, with no
    /// house remap, and sample the same light as the local theater object.
    pub(crate) fn paint_disguise(
        &self,
        c: &mut Canvas,
        view: &View<'_>,
        form: rera21_match::battle::TerrainImage<'_>,
        (x, y): (i32, i32),
        opacity: u8,
    ) -> bool {
        let Some(sprite) = self.disguises.get(form.type_id) else {
            return false;
        };
        let image = &self.frames[sprite.body];
        let left = x - image.w as i32 / 2;
        let top = y - image.h as i32 / 2;
        if let Some(shadow) = sprite.shadow {
            blit_shadow(c, &self.frames[shadow], left, top, None, None);
        }
        let z = view.land.z_at(form.x, form.y).saturating_add(form.lift);
        let gain = view.light.at(form.x, form.y, z, sprite.light, 0);
        c.blit_faded(image, left, top, gain, opacity);
        true
    }

    /// A depleted slot stays in its bucket and is reused when ore returns.
    pub fn apply_mineral_update(&mut self, x: i32, y: i32, id: Option<u8>, frame: Option<u8>) {
        self.ink.ore_changed(x, y, frame.is_some());
        let key = bucket_key(x, y);
        let existing = self.buckets.get(&key).and_then(|indices| {
            indices.iter().copied().find(|&i| {
                let item = &self.items[i];
                item.ore && item.cell_rx == x && item.cell_ry == y
            })
        });
        let Some(data) = frame else {
            if let Some(i) = existing {
                self.items[i].ore_gone = true;
            }
            return;
        };
        if let Some(i) = existing {
            let item = &mut self.items[i];
            // Slopes can be harvested, but spread only admits flat destinations.
            if item.ore_gone
                && let Some(id) = id
            {
                let Some(art) = self.minerals.at(id, x, y, 0) else {
                    return;
                };
                *item = mineral_item(x, y, id, data, art, &self.ore_sheets);
            } else {
                let sheet = &self.ore_sheets[item.ore_sheet];
                item.body = sheet[usize::from(data).min(sheet.len() - 1)];
                item.ore_gone = false;
            }
        } else if let Some(id) = id
            && let Some(art) = self.minerals.at(id, x, y, 0)
        {
            self.buckets.entry(key).or_default().push(self.items.len());
            self.items
                .push(mineral_item(x, y, id, data, art, &self.ore_sheets));
        }
    }

    /// Repaint small-map cells where the overlays, trees or bridges changed.
    pub(crate) fn sync_radar(
        &mut self,
        session: &BattleSession,
        radar: &mut crate::terrain::radar::Radar,
    ) {
        self.ink.sync(session, radar);
    }

    /// Brighten the battle viewport with the AlphaImage sprites of the map and
    /// of living buildings.
    pub(crate) fn draw_alpha_layer(&self, c: &mut Canvas, view: &View<'_>) {
        draw_alpha_items(&self.alphas, &self.alphas.items, c, view);
        draw_alpha_items(&self.alphas, &self.live_lamps.alphas, c, view);
    }

    /// Resolve only culled-in items. A removed piece must skip the entire
    /// draw, including its shadow mask and any scenery depth registration.
    fn live_frame(
        &self,
        item: &DrawItem,
        session: Option<&BattleSession>,
    ) -> Option<bridges::Frame> {
        let (x, y) = (item.cell_rx, item.cell_ry);
        match (item.overlay, session) {
            (OverlayState::Terrain | OverlayState::AnimatedTerrain(_), Some(session))
                if !session.scenery_visible(x, y) =>
            {
                return None;
            }
            (OverlayState::AnimatedTerrain(slot), Some(session)) => {
                let index = session.terrain_animation_frame(slot as usize)?;
                return self
                    .terrain_frames
                    .get(slot as usize)?
                    .get(usize::from(index))
                    .copied()
                    .flatten();
            }
            (OverlayState::Bridge { authored }, session) => {
                if let Some((id, data, alive)) = session.and_then(|s| s.bridge_overlay(x, y)) {
                    return self.bridges.lookup(x, y, id, data, alive);
                }
                if !authored {
                    return None;
                }
            }
            (OverlayState::Obstacle(id), Some(session)) if !session.overlay_visible(x, y, id) => {
                return None;
            }
            (OverlayState::Wall(id), Some(session)) => match session.wall_overlay(x, y, id) {
                Some(false) => return None,
                Some(true) => return self.walls.frame(id, session.wall_frame(x, y, id)?),
                None => {}
            },
            _ => {}
        }
        Some(bridges::Frame {
            body: item.body,
            shadow: item.shadow,
            shadow_start: item.shadow_start,
        })
    }

    /// Paint the ground objects in view and return the bridge decks, which
    /// units can still pass under. Cells in `state.depleted` have no ore.
    /// `visible_rows` leaves out sprites that the shroud covers completely.
    pub(crate) fn paint_items(
        &self,
        c: &mut Canvas,
        view: &View<'_>,
        state: &BattleResponse,
        surface: Option<&std::sync::Arc<crate::terrain::occlusion::Surface>>,
        visible_rows: &[(u16, u16)],
    ) -> Decks<'_> {
        let View {
            land, session, cam, ..
        } = *view;
        let mut decks = Decks::default();
        decks.origin = viewport_top(cam);
        decks.scroll_y = decks.origin - self.bridges.depth_origin;
        decks.scenery.begin_scene(decks.scroll_y);
        decks.scenery.shade = self.shade.take();
        decks.scenery.shade.begin(c.w * c.h);
        decks.scenery.surface = surface.cloned();
        decks.left = cam.0 - ORIGIN_X;
        if self.items.is_empty() && session.is_none() {
            return decks;
        }
        // Only initialize the index if a visible ore sprite needs a lookup.
        let mut depleted = None;
        let range = cell_range_for_view(cam, self.max_z);
        let left = -VIEW_PAD;
        let right = VIEW_W + VIEW_PAD;
        let top = -VIEW_PAD;
        let bottom = VIEW_H + VIEW_PAD;
        let bx0 = floor_div(range.0, CELL_BUCKET);
        let bx1 = floor_div(range.1, CELL_BUCKET);
        let by0 = floor_div(range.2, CELL_BUCKET);
        let by1 = floor_div(range.3, CELL_BUCKET);

        // Keep the sort list compact. A constructed wall needs only a cell and
        // frame key until its turn in the same depth order as static scenery.
        #[derive(Clone, Copy)]
        enum Entry {
            Map(usize),
            Wall(i32, i32, u8, u8),
        }
        let mut visible = Vec::new();
        if let Some(session) = session {
            for (x, y, id, frame, _) in
                session.wall_segments((range.0, range.2), (range.1, range.3))
            {
                visible.push(Entry::Wall(x, y, id, frame));
            }
        }
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                let Some(bucket) = self.buckets.get(&(bx, by)) else {
                    continue;
                };
                for &idx in bucket {
                    let item = &self.items[idx];
                    if item.cell_rx < range.0
                        || item.cell_rx > range.1
                        || item.cell_ry < range.2
                        || item.cell_ry > range.3
                    {
                        continue;
                    }
                    if item.ore && item.ore_gone {
                        continue;
                    }
                    let (sx, sy) = view.on_canvas(project_point(land, item.rx, item.ry));
                    if sx < left || sx > right || sy < top || sy > bottom {
                        continue;
                    }
                    if item.ore
                        && depleted
                            .get_or_insert_with(|| DepletedCells::from_state(state))
                            .contains([item.cell_rx, item.cell_ry])
                    {
                        continue;
                    }
                    visible.push(Entry::Map(idx));
                }
            }
        }
        let key = |entry: Entry| match entry {
            Entry::Map(idx) => {
                let item = &self.items[idx];
                (item.depth, item.cell_rx, item.cell_ry)
            }
            Entry::Wall(x, y, ..) => (walls::depth(x, y), x, y),
        };
        visible.sort_by(|&a, &b| {
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        for entry in visible {
            let wall;
            let item = match entry {
                Entry::Map(idx) => &self.items[idx],
                Entry::Wall(x, y, id, frame) => {
                    let Some(piece) = self.walls.item(x, y, id, frame, false) else {
                        continue;
                    };
                    wall = piece;
                    &wall
                }
            };
            let Some(frame) = self.live_frame(item, session) else {
                continue;
            };
            let Some(body) = self.frames.get(frame.body) else {
                continue;
            };
            let (sx, sy) = view.on_canvas(project_point(land, item.rx, item.ry));
            let dw = body.w as i32;
            let dh = body.h as i32;
            let (dx, dy) = (sx - dw / 2, item.anchor.top(sy, dh));
            let gain = view.light.at(
                item.cell_rx,
                item.cell_ry,
                item_light_z(land, item),
                item.light,
                0,
            );
            if dx + dw <= 0
                || dy + dh <= 0
                || dx > VIEW_W
                || dy >= VIEW_H
                || (item.deck_elev == 0
                    && item.anchor != Anchor::Foundation
                    && !body.has_relief()
                    && shrouded(visible_rows, dx, dy, dw, dh))
            {
                // Decks and structures still register depth. Animated layers
                // have independent extents and may cross a visible edge.
            } else {
                let shadow = (frame.shadow_start > 0)
                    .then(|| self.frames.get(frame.shadow))
                    .flatten();
                if item.anchor != Anchor::Foundation
                    && let Some(shadow) = shadow
                {
                    let bank = if item.deck_elev != 0 {
                        self.bridges.bank(item.cell_rx, item.cell_ry)
                    } else {
                        None
                    };
                    let tree = matches!(
                        item.overlay,
                        OverlayState::Terrain | OverlayState::AnimatedTerrain(_)
                    )
                    .then(|| {
                        let lift = i32::from(land.z_at(item.cell_rx, item.cell_ry));
                        TreeShadow {
                            shade: &mut decks.scenery.shade,
                            lift: lift * crate::terrain::HALF_H,
                        }
                    });
                    blit_shadow(c, shadow, dx, dy, bank, tree);
                }
                if item.deck_elev != 0 {
                    decks.push(body, dx, dy, sy, item_light_z(land, item), gain);
                } else if item.anchor == Anchor::Foundation {
                    let lift =
                        i32::from(land.z_at(item.cell_rx, item.cell_ry)) * crate::terrain::HALF_H;
                    // The map stores the cast apart from the building.
                    // Test it against the same terrain and registered bodies.
                    if let Some(shadow) = shadow {
                        decks
                            .scenery
                            .blit_structure(c, shadow, (dx, dy), lift, gain, 255);
                    }
                    decks
                        .scenery
                        .blit_structure(c, body, (dx, dy), lift, gain, 255);
                    decks.scenery.register_scenery(body, (dx, dy), lift);
                } else {
                    if body.has_relief() {
                        let lift = i32::from(land.z_at(item.cell_rx, item.cell_ry))
                            * crate::terrain::HALF_H;
                        decks.scenery.register_scenery(body, (dx, dy), lift);
                    }
                    c.blit_gain(body, dx, dy, gain);
                }
            }
            for &layer_id in &item.anims {
                let Some(layer) = self.anim_layers.get(layer_id) else {
                    continue;
                };
                if layer.bodies.is_empty() {
                    continue;
                }
                let rel = anim_rel_frame(
                    layer.bodies.len(),
                    layer.interval(self.animation_speed),
                    layer.reverse,
                    layer.loop_count,
                    view.tick,
                );
                let Some(&body_id) = layer.bodies.get(rel) else {
                    continue;
                };
                if body_id >= self.frames.len() {
                    continue;
                }
                let frame = &self.frames[body_id];
                let fw = frame.w as i32;
                let fh = frame.h as i32;
                let ldx = sx + layer.x - fw / 2;
                let ldy = sy - BUILDING_TOP_DY + layer.y - fh / 2;
                if ldx + fw <= 0
                    || ldy + fh <= 0
                    || ldx > VIEW_W
                    || ldy >= VIEW_H
                    || shrouded(visible_rows, ldx, ldy, fw, fh)
                {
                    continue;
                }
                if let Some(&shadow_id) = layer.shadows.get(rel)
                    && shadow_id < self.frames.len()
                {
                    let lift =
                        i32::from(land.z_at(item.cell_rx, item.cell_ry)) * crate::terrain::HALF_H;
                    decks.scenery.blit_structure(
                        c,
                        &self.frames[shadow_id],
                        (ldx, ldy),
                        lift,
                        gain,
                        255,
                    );
                }
                if layer.normal_light {
                    c.blit(frame, ldx, ldy);
                } else {
                    c.blit_gain(frame, ldx, ldy, gain);
                }
            }
        }
        decks.sort();
        decks
    }
}

/// Only omit a sprite when the final mask covers its entire rectangle.
/// Feathered edges count as visible. Empty row data means fog is disabled.
pub(crate) fn shrouded(rows: &[(u16, u16)], x: i32, y: i32, w: i32, h: i32) -> bool {
    if rows.is_empty() || x + w > VIEW_W {
        return false;
    }
    let first = y.clamp(0, rows.len() as i32) as usize;
    let last = (y + h).clamp(0, rows.len() as i32) as usize;
    rows[first..last]
        .iter()
        .all(|&(a, b)| a == b || i32::from(b) <= x || i32::from(a) >= x + w)
}

/// Cell z plus high-bridge deck elev for FrameLight sampling.
fn item_light_z(land: &Terrain, item: &DrawItem) -> u8 {
    land.z_at(item.cell_rx, item.cell_ry)
        .saturating_add(item.deck_elev)
}

fn land_max_z(_land: &Terrain) -> u8 {
    // `Terrain` keeps max_z private; a modest pad covers typical overlays.
    8
}

/// Native snapshots preserve the ore field's (x, y) tree order. External
/// snapshots can supply cells in any order, including repeated coordinates.
enum DepletedCells<'a> {
    Sorted(&'a [[i32; 2]]),
    Unsorted(HashSet<[i32; 2]>),
}

impl<'a> DepletedCells<'a> {
    fn from_state(state: &'a BattleResponse) -> Self {
        let BattleResponse::State { depleted, .. } = state else {
            return Self::Sorted(&[]);
        };
        if depleted.is_sorted() {
            Self::Sorted(depleted.as_slice())
        } else {
            Self::Unsorted(depleted.iter().copied().collect())
        }
    }

    fn contains(&self, cell: [i32; 2]) -> bool {
        match self {
            Self::Sorted(cells) => cells.binary_search(&cell).is_ok(),
            Self::Unsorted(cells) => cells.contains(&cell),
        }
    }
}

/// Fingerprint of living bases — skip live-lamp rebuild when unchanged.
/// Case-folds type ids without allocating; recipe filtering happens on rebuild.
fn live_building_key(units: &[UnitDto]) -> u64 {
    let mut key = 0u64;
    let mut n = 0u64;
    for unit in units {
        if unit.kind != 2 || unit.hp <= 0 {
            continue;
        }
        let tid = unit
            .type_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        if tid.is_empty() {
            continue;
        }
        n = n.wrapping_add(1);
        key ^= u64::from(unit.id).wrapping_mul(0x9E37_79B9);
        key = key.wrapping_add((unit.x as u64).wrapping_shl(32) ^ (unit.y as u32 as u64));
        for b in tid.bytes() {
            key = key
                .wrapping_mul(131)
                .wrapping_add(u64::from(b.to_ascii_lowercase()));
        }
    }
    key ^ n.wrapping_mul(0xC2B2_AE3D)
}

/// Resolve rules `AlphaImage` to a cached grayscale sheet. Missing art → `None`.
fn warm_alpha_image(
    lib: &Library,
    theater: &TheaterSpec,
    rules: &HashMap<String, String>,
    alphas: &mut Alphas,
    shp_cache: &mut HashMap<String, Vec<u8>>,
) -> Option<usize> {
    let name = alpha_image_name(rules)?;
    let shp_name = resolve_alpha_shp(lib, name, theater)?;
    let bytes = cached_shp_bytes(lib, &shp_name, shp_cache)?;
    alphas.warm_shp(&shp_name, bytes)
}

/// AlphaImage lookup uses plain `.shp` (no theater extension), with NewTheater swap.
fn resolve_alpha_shp(lib: &Library, name: &str, theater: &TheaterSpec) -> Option<String> {
    let stem = name.trim();
    if stem.is_empty() {
        return None;
    }
    let stem_l = stem.to_ascii_lowercase();
    let plain = format!("{stem_l}.shp");
    let swapped = apply_new_theater_if_needed(lib, stem, &plain, theater);
    if lib.has(&swapped) {
        return Some(swapped);
    }
    if lib.has(&plain) {
        return Some(plain);
    }
    None
}

fn normalize_profile(profile: &str) -> &'static str {
    if profile.eq_ignore_ascii_case("ra2") {
        "ra2"
    } else {
        "yuri"
    }
}

fn resolve_theater(theater: &str, profile: &str) -> Option<TheaterSpec> {
    let spec = match theater {
        "temperate" => TheaterSpec {
            iso: "isotem.pal",
            overlay: "temperat.pal",
            unit: "unittem.pal",
            lib: "libtem.pal",
            ext: ".tem",
            new_theater: 't',
        },
        "snow" => TheaterSpec {
            iso: "isosno.pal",
            overlay: "snow.pal",
            unit: "unitsno.pal",
            lib: "libsno.pal",
            ext: ".sno",
            new_theater: 'a',
        },
        "urban" => TheaterSpec {
            iso: "isourb.pal",
            overlay: "urban.pal",
            unit: "uniturb.pal",
            lib: "liburb.pal",
            ext: ".urb",
            new_theater: 'u',
        },
        "newurban" if profile == "yuri" => TheaterSpec {
            iso: "isoubn.pal",
            overlay: "urbann.pal",
            unit: "unitubn.pal",
            lib: "libubn.pal",
            ext: ".ubn",
            new_theater: 'n',
        },
        "desert" if profile == "yuri" => TheaterSpec {
            iso: "isodes.pal",
            overlay: "desert.pal",
            unit: "unitdes.pal",
            lib: "libdes.pal",
            ext: ".des",
            new_theater: 'd',
        },
        "lunar" if profile == "yuri" => TheaterSpec {
            iso: "isolun.pal",
            overlay: "lunar.pal",
            unit: "unitlun.pal",
            lib: "liblun.pal",
            ext: ".lun",
            new_theater: 'l',
        },
        _ => return None,
    };
    Some(spec)
}

fn load_ini_chain(lib: &Library, names: &[&str]) -> Ini {
    for name in names {
        if !lib.has(name) {
            continue;
        }
        if let Ok(bytes) = lib.read(name)
            && let Ok(ini) = Ini::parse(&bytes)
        {
            return ini;
        }
    }
    Ini::default()
}

fn load_palette(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

/// Cache palettes by file name (not by cell). Missing files yield `None` —
/// callers must skip rather than invent substitute colors.
fn cached_palette<'a>(
    lib: &Library,
    name: &str,
    cache: &'a mut HashMap<String, Palette>,
) -> Option<&'a Palette> {
    let key = name.to_ascii_lowercase();
    if !cache.contains_key(&key) {
        // TODO(compat): when the real palette file is absent, skip the sprite;
        // do not synthesize a stand-in palette or silently reuse iso/unit.
        let pal = load_palette(lib, name)?;
        cache.insert(key.clone(), pal);
    }
    cache.get(&key)
}

fn resolve_unit_palette_name(lib: &Library, theater: &TheaterSpec) -> String {
    let preferred = theater.unit;
    if lib.has(preferred) {
        return preferred.to_string();
    }
    if preferred != "unittem.pal" && lib.has("unittem.pal") {
        return "unittem.pal".to_string();
    }
    preferred.to_string()
}

fn build_overlay_names(rules: &Ini, scenario: &Ini) -> HashMap<i32, String> {
    let mut map = HashMap::new();
    let mut seen = HashSet::new();
    let mut next = 0i32;
    // The scenario appends new types without moving existing map slots.
    let entries = rules.section("OverlayTypes").unwrap_or_default();
    let extra = scenario.section("OverlayTypes").unwrap_or_default();
    for (idx, (key, value)) in entries.iter().chain(extra).enumerate() {
        if idx < entries.len() && key.trim().parse::<i32>().is_err() {
            continue;
        }
        let name = value.trim();
        if name.is_empty() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !seen.insert(lower) {
            continue;
        }
        map.insert(next, name.to_string());
        next = next.saturating_add(1);
    }
    map
}

fn section_map(ini: &Ini, name: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(entries) = ini.section(name) {
        for (k, v) in entries {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn rules_for_placed_type(rules: &Ini, map: &Ini, type_name: &str) -> HashMap<String, String> {
    let mut base = section_map(rules, type_name);
    let local = section_map(map, type_name);
    if local.is_empty() {
        return base;
    }
    let mut index: HashMap<String, String> = HashMap::new();
    for key in base.keys() {
        index.insert(key.to_ascii_lowercase(), key.clone());
    }
    for (key, value) in local {
        let lower = key.to_ascii_lowercase();
        if let Some(existing) = index.get(&lower) {
            base.insert(existing.clone(), value);
        } else {
            index.insert(lower, key.clone());
            base.insert(key, value);
        }
    }
    base
}

fn resolve_art_section_name(
    art_ini: &Ini,
    type_name: &str,
    rules: &HashMap<String, String>,
) -> String {
    let mut queued = HashSet::new();
    let mut candidates = Vec::new();
    let mut push = |name: &str| {
        let n = name.trim();
        if n.is_empty() || eq_ignore(n, "none") || eq_ignore(n, "null") {
            return;
        }
        let lower = n.to_ascii_lowercase();
        if queued.insert(lower) {
            candidates.push(n.to_string());
        }
    };
    if let Some(img) = rules.get("Image").or_else(|| rules.get("image")) {
        push(img);
    }
    push(type_name);

    let mut chosen = type_name.trim().to_string();
    for name in &candidates {
        if art_ini.section(name).is_some() {
            chosen = name.clone();
            break;
        }
    }

    let mut seen = HashSet::new();
    seen.insert(chosen.to_ascii_lowercase());
    let mut current = chosen;
    loop {
        let next = art_ini
            .get(&current, "Image")
            .or_else(|| art_ini.get(&current, "image"))
            .unwrap_or("")
            .trim()
            .to_string();
        if next.is_empty() || eq_ignore(&next, "none") || eq_ignore(&next, "null") {
            break;
        }
        let lower = next.to_ascii_lowercase();
        if !seen.insert(lower) {
            break;
        }
        if art_ini.section(&next).is_none() {
            break;
        }
        current = next;
    }
    current
}

fn resolve_object_art(
    art_ini: &Ini,
    type_name: &str,
    _kind: Kind,
    rules: &HashMap<String, String>,
) -> ObjectArt {
    let art_name = resolve_art_section_name(art_ini, type_name, rules);
    let section = section_map(art_ini, &art_name);
    let image = section
        .get("Image")
        .or_else(|| section.get("image"))
        .or_else(|| rules.get("Image"))
        .or_else(|| rules.get("image"))
        .cloned()
        .unwrap_or_else(|| art_name.clone());
    let image = {
        let t = image.trim();
        if t.is_empty() {
            type_name.to_string()
        } else {
            t.to_string()
        }
    };
    // Theater extension only when Theater=yes; undeclared prefers .shp.
    let theater = flag_yes(section.get("Theater")) || flag_yes(section.get("theater"));
    let terrain_palette =
        flag_yes(section.get("TerrainPalette")) || flag_yes(section.get("terrainPalette"));
    let should_use_cell_drawer = flag_yes(section.get("ShouldUseCellDrawer"))
        || flag_yes(section.get("shouldUseCellDrawer"));
    let anim_palette = flag_yes(section.get("AnimPalette")) || flag_yes(section.get("animPalette"));
    let alt_palette = flag_yes(section.get("AltPalette")) || flag_yes(section.get("altPalette"));
    let custom_palette = section
        .get("Palette")
        .or_else(|| section.get("palette"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !eq_ignore(s, "none") && !eq_ignore(s, "null"));
    let has_shadow = !flag_no(section.get("Shadow"))
        && !flag_no(section.get("HasShadow"))
        && !flag_no(section.get("shadow"));
    let foundation = section
        .get("Foundation")
        .or_else(|| section.get("foundation"))
        .cloned()
        .unwrap_or_else(|| "1x1".into());
    ObjectArt {
        image,
        theater,
        terrain_palette,
        should_use_cell_drawer,
        anim_palette,
        alt_palette,
        custom_palette,
        has_shadow,
        foundation,
    }
}

/// Collect Idle/Active… layers from a building art section; each layer resolves
/// NewTheater / Rate / X·Y / palette from its own anim subsection.
#[allow(clippy::too_many_arguments)]
fn load_structure_anim_layers(
    lib: &Library,
    theater: &TheaterSpec,
    unit_pal: &str,
    art_ini: &Ini,
    building_section: &HashMap<String, String>,
    palettes: &mut HashMap<String, Palette>,
    shp_cache: &mut HashMap<String, Vec<u8>>,
    frame_index: &mut HashMap<String, usize>,
    frames: &mut Vec<Image>,
    anim_layers: &mut Vec<AnimLayer>,
) -> Vec<usize> {
    let mut out = Vec::new();
    for key in LOOP_LAYER_KEYS {
        let Some(name) = clean_anim_name(section_ci(building_section, key)) else {
            continue;
        };
        let x = bounded_i32(section_ci(building_section, &format!("{key}X")), 0);
        let y = bounded_i32(section_ci(building_section, &format!("{key}Y")), 0);
        let Some(layer) = load_one_anim_layer(
            lib,
            theater,
            unit_pal,
            art_ini,
            &name,
            x,
            y,
            palettes,
            shp_cache,
            frame_index,
            frames,
        ) else {
            continue;
        };
        let id = anim_layers.len();
        anim_layers.push(layer);
        out.push(id);
    }
    out
}

fn section_ci<'a>(section: &'a HashMap<String, String>, key: &str) -> Option<&'a String> {
    section
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

#[allow(clippy::too_many_arguments)]
fn load_one_anim_layer(
    lib: &Library,
    theater: &TheaterSpec,
    unit_pal: &str,
    art_ini: &Ini,
    active_name: &str,
    x: i32,
    y: i32,
    palettes: &mut HashMap<String, Palette>,
    shp_cache: &mut HashMap<String, Vec<u8>>,
    frame_index: &mut HashMap<String, usize>,
    frames: &mut Vec<Image>,
) -> Option<AnimLayer> {
    let cfg = resolve_anim_art_config(art_ini, active_name);
    let shp_name = resolve_anim_shp(lib, &cfg, theater)?;
    let pal_name = resolve_anim_palette_name(theater, unit_pal, &cfg);
    let (shadow_start, start, count) = {
        let bytes = cached_shp_bytes(lib, &shp_name, shp_cache)?;
        let parsed = Shp::parse(bytes).ok()?;
        let frame_count = parsed.frame_count();
        if frame_count == 0 {
            return None;
        }
        let shadow_start = if cfg.has_shadow && frame_count >= 2 && frame_count % 2 == 0 {
            frame_count / 2
        } else {
            0
        };
        let body_count = if shadow_start > 0 {
            shadow_start
        } else {
            frame_count
        };
        let (start, count) = resolve_anim_frame_range(&cfg, body_count.max(1));
        (shadow_start, start, count)
    };
    let pal = cached_palette(lib, &pal_name, palettes)?;
    let mut bodies = Vec::with_capacity(count);
    let mut shadows = Vec::with_capacity(count);
    let hint = if shadow_start > 0 {
        shadow_start as i32
    } else {
        0
    };
    for rel in 0..count {
        let abs = start + rel;
        let (body, shadow, _) = warm_item(
            lib,
            &shp_name,
            abs,
            hint,
            cfg.has_shadow,
            &pal_name,
            pal,
            shp_cache,
            frame_index,
            frames,
        );
        if body == usize::MAX {
            return None;
        }
        bodies.push(body);
        shadows.push(shadow);
    }
    Some(AnimLayer {
        bodies,
        shadows,
        delay: DEFAULT_ANIM_RATE.checked_div(cfg.rate).unwrap_or(0),
        normalized: flag_yes(section_ci(
            &section_map(art_ini, active_name.trim()),
            "Normalized",
        )),
        reverse: cfg.reverse,
        loop_count: cfg.loop_count,
        x,
        y,
        normal_light: cfg.use_normal_light,
    })
}

struct AnimArtConfig {
    image_stem: String,
    /// Theater=yes → theater file extension.
    use_theater: bool,
    /// NewTheater=yes → second-letter theater swap (independent of body).
    new_theater: bool,
    /// Explicit NewTheater=no disables the letter swap even when the stem matches.
    new_theater_off: bool,
    has_shadow: bool,
    start: Option<i32>,
    end: Option<i32>,
    loop_start: Option<i32>,
    loop_end: Option<i32>,
    rate: u32,
    reverse: bool,
    loop_count: i32,
    anim_palette: bool,
    alt_palette: bool,
    terrain_palette: bool,
    custom_palette: Option<String>,
    /// UseNormalLight=yes → layer ignores parent building ambient gain.
    use_normal_light: bool,
}

fn resolve_anim_art_config(art_ini: &Ini, active_name: &str) -> AnimArtConfig {
    let original = active_name.trim();
    let mut visited = HashSet::new();
    let mut name = original.to_string();
    let mut image_stem = original.to_string();
    let mut use_theater = false;
    let mut new_theater = false;
    let mut new_theater_off = false;
    let mut has_shadow = false;
    let mut start = None;
    let mut end = None;
    let mut loop_start = None;
    let mut loop_end = None;
    let mut rate = DEFAULT_ANIM_RATE;
    let mut reverse = false;
    let mut loop_count: i32 = -1;
    let mut anim_palette = false;
    let mut alt_palette = false;
    let mut terrain_palette = false;
    let mut custom_palette = None;
    let use_normal_light = crate::art::flag_yes(art_ini.get(original, "UseNormalLight"));
    let mut saw_section = false;

    while !name.is_empty() {
        let key = name.to_ascii_lowercase();
        if !visited.insert(key) {
            break;
        }
        let section = section_map(art_ini, &name);
        if section.is_empty() {
            break;
        }
        saw_section = true;

        if flag_yes(section_ci(&section, "Theater")) {
            use_theater = true;
        } else if flag_no(section_ci(&section, "Theater")) {
            use_theater = false;
        }

        if flag_yes(section_ci(&section, "NewTheater")) {
            new_theater = true;
            new_theater_off = false;
        } else if flag_no(section_ci(&section, "NewTheater")) {
            new_theater = false;
            new_theater_off = true;
        }

        if flag_yes(section_ci(&section, "Shadow")) || flag_yes(section_ci(&section, "HasShadow")) {
            has_shadow = true;
        } else if flag_no(section_ci(&section, "Shadow"))
            || flag_no(section_ci(&section, "HasShadow"))
        {
            has_shadow = false;
        }

        if flag_yes(section_ci(&section, "Reverse")) {
            reverse = true;
        } else if flag_no(section_ci(&section, "Reverse")) {
            reverse = false;
        }

        if let Some(v) = parse_optional_i32(section_ci(&section, "Start")) {
            start = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_ci(&section, "End")) {
            end = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_ci(&section, "LoopStart")) {
            loop_start = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_ci(&section, "LoopEnd")) {
            loop_end = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_ci(&section, "LoopCount")) {
            loop_count = v;
        }
        if let Some(r) = parse_optional_i32(section_ci(&section, "Rate")) {
            rate = r.max(0) as u32;
        }

        if flag_yes(section_ci(&section, "AnimPalette")) {
            anim_palette = true;
        }
        if flag_yes(section_ci(&section, "AltPalette")) {
            alt_palette = true;
        }
        if flag_yes(section_ci(&section, "TerrainPalette")) {
            terrain_palette = true;
        }
        if let Some(p) = section_ci(&section, "Palette")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !eq_ignore(s, "none") && !eq_ignore(s, "null"))
        {
            custom_palette = Some(p);
        }

        let image = section_ci(&section, "Image")
            .map(|s| s.trim())
            .unwrap_or("");
        if image.is_empty() || eq_ignore(image, "none") || eq_ignore(image, "null") {
            break;
        }
        image_stem = image
            .trim_end_matches(".shp")
            .trim_end_matches(".SHP")
            .to_string();
        if image_stem.eq_ignore_ascii_case(&name) {
            break;
        }
        if art_ini.section(&image_stem).is_none() {
            break;
        }
        name = image_stem.clone();
    }

    if !saw_section {
        image_stem = original.to_string();
    }

    AnimArtConfig {
        image_stem,
        use_theater,
        new_theater,
        new_theater_off,
        has_shadow,
        start,
        end,
        loop_start,
        loop_end,
        rate,
        reverse,
        loop_count,
        anim_palette,
        alt_palette,
        terrain_palette,
        custom_palette,
        use_normal_light,
    }
}

fn resolve_anim_frame_range(cfg: &AnimArtConfig, body_count: usize) -> (usize, usize) {
    let limit = body_count.max(1);
    let mut start = 0usize;
    let mut last = limit - 1;

    if cfg.loop_start.is_some() || cfg.loop_end.is_some() {
        start = cfg.loop_start.or(cfg.start).unwrap_or(0).max(0) as usize;
        if let Some(le) = cfg.loop_end {
            last = (le - 1).max(0) as usize;
        } else if let Some(e) = cfg.end {
            last = e.max(0) as usize;
        }
    } else if cfg.start.is_some() || cfg.end.is_some() {
        start = cfg.start.unwrap_or(0).max(0) as usize;
        if let Some(e) = cfg.end {
            last = e.max(0) as usize;
        }
    }

    start = start.min(limit - 1);
    last = last.clamp(start, limit - 1);
    (start, (last - start + 1).max(1))
}

fn resolve_anim_palette_name(theater: &TheaterSpec, unit_pal: &str, cfg: &AnimArtConfig) -> String {
    if cfg.terrain_palette {
        return theater.iso.to_string();
    }
    if cfg.anim_palette {
        return "anim.pal".to_string();
    }
    if let Some(ref name) = cfg.custom_palette {
        if eq_ignore(name, "lib") {
            return theater.lib.to_string();
        }
        return format!("{}.pal", name.trim().to_ascii_lowercase());
    }
    if cfg.alt_palette {
        return unit_pal.to_string();
    }
    unit_pal.to_string()
}

/// Anim SHP: own Theater extension + NewTheater letter swap (not the building body).
fn resolve_anim_shp(lib: &Library, cfg: &AnimArtConfig, theater: &TheaterSpec) -> Option<String> {
    let stem = cfg.image_stem.trim();
    if stem.is_empty() {
        return None;
    }
    let stem_l = stem.to_ascii_lowercase();
    let swap = |file: &str| -> String {
        if cfg.new_theater_off {
            return file.to_string();
        }
        if cfg.new_theater {
            return apply_new_theater(lib, file, theater);
        }
        apply_new_theater_if_needed(lib, stem, file, theater)
    };

    if cfg.use_theater {
        let mut file = format!("{}{}", stem_l, theater.ext);
        file = swap(&file);
        if lib.has(&file) {
            return Some(file);
        }
        let plain = format!("{stem_l}.shp");
        let swapped = swap(&plain);
        if lib.has(&swapped) {
            return Some(swapped);
        }
        if lib.has(&plain) {
            return Some(plain);
        }
        return None;
    }

    let plain = format!("{stem_l}.shp");
    let swapped = swap(&plain);
    if lib.has(&swapped) {
        return Some(swapped);
    }
    if lib.has(&plain) {
        return Some(plain);
    }
    let mut file = format!("{}{}", stem_l, theater.ext);
    file = swap(&file);
    if lib.has(&file) {
        return Some(file);
    }
    None
}

/// Relative frame inside a prewarmed Idle/Active sheet from battle `tick`.
/// Map structures are complete before the first step.
fn anim_rel_frame(count: usize, interval: u32, reverse: bool, loop_count: i32, tick: u32) -> usize {
    let count = count.max(1);
    let steps = tick.saturating_sub(1).checked_div(interval).unwrap_or(0);
    let rel = if loop_count < 0 {
        (steps as usize) % count
    } else if loop_count == 0 {
        0
    } else {
        let total = (loop_count as u32).saturating_mul(count as u32);
        if total == 0 {
            0
        } else if steps >= total {
            count - 1
        } else {
            (steps as usize) % count
        }
    };
    if reverse { count - 1 - rel } else { rel }
}

fn clean_anim_name(value: Option<&String>) -> Option<String> {
    let s = value?.trim();
    if s.is_empty() || eq_ignore(s, "none") || eq_ignore(s, "null") || eq_ignore(s, "<none>") {
        return None;
    }
    Some(s.to_string())
}

fn bounded_i32(value: Option<&String>, fallback: i32) -> i32 {
    let Some(raw) = value else {
        return fallback;
    };
    let Ok(n) = raw.trim().parse::<i32>() else {
        return fallback;
    };
    n.clamp(-NUM_BOUND, NUM_BOUND)
}

fn parse_optional_i32(value: Option<&String>) -> Option<i32> {
    value?.trim().parse::<i32>().ok()
}

/// Patterns use the map cell, independent of camera, theater origin
/// or the random overlay chosen and stored by mineral spread.
fn mineral_pattern(id: u8, x: i32, y: i32, ramp: u8) -> Option<u8> {
    let base = mineral_base_for_id(id)?;
    let product = i64::from(x) * i64::from(y);
    match ramp {
        0 => Some(base + product.rem_euclid(12) as u8),
        1..=4 if base != 27 => Some(base + 12 + (ramp - 1) * 2 + product.rem_euclid(2) as u8),
        _ => None,
    }
}

fn mineral_item(
    x: i32,
    y: i32,
    id: u8,
    data: u8,
    art: MineralArt,
    sheets: &[Vec<usize>],
) -> DrawItem {
    let sheet = &sheets[art.sheet];
    DrawItem {
        overlay: OverlayState::Cached,
        rx: f64::from(x),
        ry: f64::from(y),
        cell_rx: x,
        cell_ry: y,
        depth: f64::from(x + y)
            + if is_gem_overlay(i32::from(id)) {
                0.08
            } else {
                0.05
            },
        shadow_start: 0,
        anchor: Anchor::Overlay,
        ore: true,
        ore_gone: false,
        ore_sheet: art.sheet,
        body: sheet[usize::from(data).min(sheet.len() - 1)],
        shadow: usize::MAX,
        anims: Vec::new(),
        light: art.light,
        deck_elev: 0,
    }
}

/// Palette file for an object, matching art/rules priority then type defaults.
/// Overlay default is the theater overlay pal (not iso); walls / ore trees → unit.
/// Theater lighting mode for a decor sprite (mirrors engine ObjectArt rules).
fn light_mode_for(
    art: &ObjectArt,
    rules: &HashMap<String, String>,
    kind: Kind,
) -> crate::lighting::Mode {
    let land = rules
        .get("Land")
        .or_else(|| rules.get("land"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let hints = LightHints {
        anim_palette: art.anim_palette,
        no_use_tile_land: flag_yes(lighting::rules_get(rules, "NoUseTileLandType"))
            || flag_yes(lighting::rules_get(rules, "IsARock")),
        wall: flag_yes(rules.get("Wall")) || flag_yes(rules.get("wall")),
        spawns_tiberium: flag_yes(rules.get("SpawnsTiberium"))
            || flag_yes(rules.get("spawnsTiberium")),
        veins: flag_yes(rules.get("IsVeins"))
            || flag_yes(rules.get("isVeins"))
            || flag_yes(rules.get("Veins"))
            || flag_yes(rules.get("veins")),
        veinhole: flag_yes(rules.get("IsVeinholeMonster"))
            || flag_yes(rules.get("isVeinholeMonster"))
            || flag_yes(rules.get("Veinhole"))
            || flag_yes(rules.get("veinhole")),
        tiberium: flag_yes(rules.get("Tiberium")) || flag_yes(rules.get("tiberium")),
        railroad: land == "railroad",
        crate_flag: flag_yes(rules.get("Crate")) || flag_yes(rules.get("crate")),
    };
    let object_kind = match kind {
        Kind::Overlay => ObjectKind::Overlay,
        Kind::Terrain => ObjectKind::Terrain,
        Kind::Building => ObjectKind::Building,
    };
    resolve_object_mode(object_kind, &hints)
}

fn resolve_palette_name(
    theater: &TheaterSpec,
    unit_pal: &str,
    art: &ObjectArt,
    rules: &HashMap<String, String>,
    kind: Kind,
) -> String {
    #[derive(Clone)]
    enum Choice {
        Iso,
        Overlay,
        Unit,
        Anim,
        Custom(String),
    }

    let mut choice: Option<Choice> = None;

    if matches!(kind, Kind::Overlay)
        && (flag_yes(lighting::rules_get(rules, "NoUseTileLandType"))
            || flag_yes(lighting::rules_get(rules, "IsARock")))
    {
        choice = Some(Choice::Iso);
    }

    if art.terrain_palette || art.should_use_cell_drawer {
        choice = Some(Choice::Iso);
    } else if art.anim_palette {
        choice = Some(Choice::Anim);
    } else if let Some(ref name) = art.custom_palette {
        choice = Some(Choice::Custom(name.clone()));
    }

    if art.alt_palette {
        choice = Some(Choice::Unit);
    }

    let wall = flag_yes(rules.get("Wall")) || flag_yes(rules.get("wall"));
    let gate = flag_yes(rules.get("Gate")) || flag_yes(rules.get("gate"));
    let spawns = flag_yes(rules.get("SpawnsTiberium")) || flag_yes(rules.get("spawnsTiberium"));
    let veins = flag_yes(rules.get("IsVeins"))
        || flag_yes(rules.get("isVeins"))
        || flag_yes(rules.get("Veins"))
        || flag_yes(rules.get("veins"));
    let veinhole = flag_yes(rules.get("IsVeinholeMonster"))
        || flag_yes(rules.get("isVeinholeMonster"))
        || flag_yes(rules.get("Veinhole"))
        || flag_yes(rules.get("veinhole"));
    let crate_flag = flag_yes(rules.get("Crate")) || flag_yes(rules.get("crate"));
    let land = rules
        .get("Land")
        .or_else(|| rules.get("land"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    // Wall applies to overlays and techno/buildings.
    if wall && matches!(kind, Kind::Overlay | Kind::Building) {
        choice = Some(Choice::Unit);
    }
    // Gate applies to terrain and techno/buildings.
    if gate && matches!(kind, Kind::Terrain | Kind::Building) {
        choice = Some(Choice::Unit);
    }
    // Ore trees: terrain SpawnsTiberium → unit.
    if spawns && matches!(kind, Kind::Terrain) {
        choice = Some(Choice::Unit);
    }

    if matches!(kind, Kind::Overlay) {
        if veins || veinhole {
            choice = Some(Choice::Unit);
        }
        // Tiberium clears lighting to None in `light_mode_for`; palette stays
        // on the type default (overlay) unless other rules override.
        if land == "railroad" || crate_flag {
            choice = Some(Choice::Iso);
        }
    }

    let resolved = choice.unwrap_or(match kind {
        Kind::Overlay => Choice::Overlay,
        Kind::Terrain => Choice::Iso,
        Kind::Building => Choice::Unit,
    });

    match resolved {
        Choice::Iso => theater.iso.to_string(),
        Choice::Overlay => theater.overlay.to_string(),
        Choice::Unit => unit_pal.to_string(),
        Choice::Anim => "anim.pal".to_string(),
        Choice::Custom(name) if matches!(kind, Kind::Building) => {
            crate::art::building_palette_file(&name, theater.ext)
        }
        Choice::Custom(name) => {
            if eq_ignore(&name, "lib") {
                theater.lib.to_string()
            } else {
                format!("{}.pal", name.trim().to_ascii_lowercase())
            }
        }
    }
}

fn resolve_shp(lib: &Library, art: &ObjectArt, theater: &TheaterSpec) -> Option<String> {
    let stem = art.image.trim();
    if stem.is_empty() {
        return None;
    }
    let stem_l = stem.to_ascii_lowercase();
    if art.theater {
        // Theater=yes: theater extension first, then .shp.
        let mut file = format!("{}{}", stem_l, theater.ext);
        file = apply_new_theater_if_needed(lib, stem, &file, theater);
        if lib.has(&file) {
            return Some(file);
        }
        let plain = format!("{stem_l}.shp");
        let swapped = apply_new_theater_if_needed(lib, stem, &plain, theater);
        if lib.has(&swapped) {
            return Some(swapped);
        }
        if lib.has(&plain) {
            return Some(plain);
        }
        return None;
    }
    // Undeclared Theater: prefer .shp.
    let plain = format!("{stem_l}.shp");
    let swapped = apply_new_theater_if_needed(lib, stem, &plain, theater);
    if lib.has(&swapped) {
        return Some(swapped);
    }
    if lib.has(&plain) {
        return Some(plain);
    }
    // Compat: when only a theater-extension file exists, keep that fallback.
    let mut file = format!("{}{}", stem_l, theater.ext);
    file = apply_new_theater_if_needed(lib, stem, &file, theater);
    if lib.has(&file) {
        return Some(file);
    }
    None
}

fn apply_new_theater_if_needed(
    lib: &Library,
    image_name: &str,
    filename: &str,
    theater: &TheaterSpec,
) -> String {
    let raw = image_name.as_bytes();
    if raw.len() < 2 {
        return filename.to_string();
    }
    let c0 = (raw[0] as char).to_ascii_uppercase();
    let c1 = (raw[1] as char).to_ascii_uppercase();
    if !"GNCY".contains(c0) || !"ATUDLN".contains(c1) {
        return filename.to_string();
    }
    apply_new_theater(lib, filename, theater)
}

fn apply_new_theater(lib: &Library, filename: &str, theater: &TheaterSpec) -> String {
    let lower = filename.to_ascii_lowercase();
    if lower.len() < 2 {
        return lower;
    }
    let head = &lower[..1];
    let rest = &lower[2..];
    let preferred = format!("{}{}{}", head, theater.new_theater, rest);
    if lib.has(&preferred) {
        return preferred;
    }
    let generic = format!("{head}g{rest}");
    if lib.has(&generic) {
        return generic;
    }
    lower
}

fn cached_shp_bytes<'a>(
    lib: &Library,
    shp_name: &str,
    shp_cache: &'a mut HashMap<String, Vec<u8>>,
) -> Option<&'a [u8]> {
    if !shp_cache.contains_key(shp_name) {
        let bytes = lib.read(shp_name).ok()?;
        shp_cache.insert(shp_name.to_string(), bytes);
    }
    shp_cache.get(shp_name).map(|b| b.as_slice())
}

fn ore_sheet_key(shp: &str, pal: &str) -> String {
    format!("{}\0{}", shp.to_ascii_lowercase(), pal.to_ascii_lowercase())
}

/// Prewarm shared ore/gem body frames for one SHP+palette (0..=11, plus `want`
/// when a longer custom sheet is in use). Reuses cached SHP bytes; no per-cell pixels.
#[allow(clippy::too_many_arguments)]
fn warm_ore_sheet(
    lib: &Library,
    shp_name: &str,
    want_frame: usize,
    pal_name: &str,
    pal: &Palette,
    shp_cache: &mut HashMap<String, Vec<u8>>,
    frame_index: &mut HashMap<String, usize>,
    frames: &mut Vec<Image>,
    ore_sheets: &mut Vec<Vec<usize>>,
    ore_sheet_keys: &mut HashMap<String, usize>,
) -> (usize, usize) {
    let key = ore_sheet_key(shp_name, pal_name);
    if let Some(&sheet_id) = ore_sheet_keys.get(&key) {
        let sheet = &ore_sheets[sheet_id];
        if !sheet.is_empty() && want_frame < sheet.len() {
            return (sheet[want_frame], sheet_id);
        }
    }

    let Some(bytes) = cached_shp_bytes(lib, shp_name, shp_cache) else {
        return (usize::MAX, usize::MAX);
    };
    let Ok(shp) = Shp::parse(bytes) else {
        return (usize::MAX, usize::MAX);
    };
    let count = shp.frame_count();
    if count == 0 {
        return (usize::MAX, usize::MAX);
    }
    // Ore path keeps shadow_hint=0 — entire sheet is body frames.
    let body_count = count;
    let last_std = ORE_PREWARM_LAST.min(body_count.saturating_sub(1));
    let last_want = want_frame.min(body_count.saturating_sub(1));
    let last_need = last_std.max(last_want);

    let sheet_id = if let Some(&id) = ore_sheet_keys.get(&key) {
        id
    } else {
        let id = ore_sheets.len();
        ore_sheets.push(Vec::new());
        ore_sheet_keys.insert(key, id);
        id
    };
    let sheet = &mut ore_sheets[sheet_id];
    while sheet.len() <= last_need {
        let frame = sheet.len();
        let body_key = frame_key(shp_name, frame, "body", pal_name);
        let id = if let Some(&id) = frame_index.get(&body_key) {
            id
        } else {
            let Ok(fr) = shp.frame(frame) else {
                return (usize::MAX, usize::MAX);
            };
            let img = raster_frame(&shp, &fr, pal, false);
            let id = frames.len();
            frames.push(img);
            frame_index.insert(body_key, id);
            id
        };
        sheet.push(id);
    }

    let body = sheet[last_want];
    (body, sheet_id)
}

#[allow(clippy::too_many_arguments)]
fn warm_item(
    lib: &Library,
    shp_name: &str,
    want_frame: usize,
    shadow_hint: i32,
    has_shadow: bool,
    pal_name: &str,
    pal: &Palette,
    shp_cache: &mut HashMap<String, Vec<u8>>,
    frame_index: &mut HashMap<String, usize>,
    frames: &mut Vec<Image>,
) -> (usize, usize, usize) {
    let Some(bytes) = cached_shp_bytes(lib, shp_name, shp_cache) else {
        return (usize::MAX, usize::MAX, 0);
    };
    let Ok(shp) = Shp::parse(bytes) else {
        return (usize::MAX, usize::MAX, 0);
    };
    let count = shp.frame_count();
    if count == 0 {
        return (usize::MAX, usize::MAX, 0);
    }

    let mut shadow_start = if shadow_hint < 0 {
        if has_shadow && count >= 2 && count % 2 == 0 {
            count / 2
        } else {
            0
        }
    } else {
        shadow_hint.max(0) as usize
    };

    let body_count = if shadow_start > 0 {
        shadow_start
    } else {
        count
    };
    let frame = want_frame.min(body_count.saturating_sub(1));

    let body_key = frame_key(shp_name, frame, "body", pal_name);
    let body = if let Some(&id) = frame_index.get(&body_key) {
        id
    } else {
        let Ok(fr) = shp.frame(frame) else {
            return (usize::MAX, usize::MAX, 0);
        };
        let img = raster_frame(&shp, &fr, pal, false);
        let id = frames.len();
        frames.push(img);
        frame_index.insert(body_key, id);
        id
    };

    let mut shadow = usize::MAX;
    if shadow_start > 0 {
        let shadow_idx = shadow_start + frame;
        if shadow_idx < count {
            let shadow_key = frame_key(shp_name, shadow_idx, "shadow", pal_name);
            shadow = if let Some(&id) = frame_index.get(&shadow_key) {
                id
            } else {
                match shp.frame(shadow_idx) {
                    Ok(fr) => {
                        let img = raster_frame(&shp, &fr, pal, true);
                        let id = frames.len();
                        frames.push(img);
                        frame_index.insert(shadow_key, id);
                        id
                    }
                    Err(_) => {
                        shadow_start = 0;
                        usize::MAX
                    }
                }
            };
        } else {
            shadow_start = 0;
        }
    }

    (body, shadow, shadow_start)
}

fn frame_key(shp: &str, index: usize, kind: &str, pal: &str) -> String {
    format!(
        "{}\0{index}\0{kind}\0{}",
        shp.to_ascii_lowercase(),
        pal.to_ascii_lowercase()
    )
}

fn raster_frame(
    shp: &Shp<'_>,
    fr: &rera21_assets::shp::Frame,
    pal: &Palette,
    as_shadow: bool,
) -> Image {
    let sheet_w = shp.width.max(1);
    let sheet_h = shp.height.max(1);
    let mut pixels = vec![0u8; sheet_w.saturating_mul(sheet_h).saturating_mul(4)];
    for row in 0..fr.height {
        let dy = fr.y + row as i32;
        if dy < 0 || dy as usize >= sheet_h {
            continue;
        }
        for col in 0..fr.width {
            let dx = fr.x + col as i32;
            if dx < 0 || dx as usize >= sheet_w {
                continue;
            }
            let idx = fr.pixels[row * fr.width + col];
            if idx == 0 {
                continue;
            }
            let di = (dy as usize * sheet_w + dx as usize) * 4;
            if as_shadow {
                pixels[di] = 0;
                pixels[di + 1] = 0;
                pixels[di + 2] = 0;
                pixels[di + 3] = SHADOW_COVER;
            } else {
                let rgba = pal.rgba(idx, None);
                if rgba[3] == 0 {
                    continue;
                }
                pixels[di..di + 4].copy_from_slice(&rgba);
            }
        }
    }
    let mut image = Image::new(sheet_w, sheet_h, pixels);
    if !as_shadow {
        image.shp_bottom = Some(fr.y + fr.height as i32);
    }
    image
}

/// A map object whose shadow does not add to others on the same ground.
struct TreeShadow<'a> {
    shade: &'a mut Shade,
    lift: i32,
}

fn blit_shadow(
    c: &mut Canvas,
    img: &Image,
    x: i32,
    y: i32,
    bank: Option<&bridges::BankMask>,
    mut tree: Option<TreeShadow<'_>>,
) {
    if img.w == 0 || img.h == 0 {
        return;
    }
    let iw = img.w as i32;
    let ih = img.h as i32;
    let cw = c.w as i32;
    let ch = c.h as i32;
    let dst_x0 = x.max(0);
    let dst_y0 = y.max(0);
    let dst_x1 = x.saturating_add(iw).min(cw);
    let dst_y1 = y.saturating_add(ih).min(ch);
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }
    let src_x0 = dst_x0 - x;
    let src_y0 = dst_y0 - y;
    for row in 0..(dst_y1 - dst_y0) {
        let sy = (src_y0 + row) as usize;
        let dy = (dst_y0 + row) as usize;
        let (left, right) = img.covered_span(sy, src_x0 as usize, (dst_x1 - x) as usize);
        for sx in left..right {
            let dx = dst_x0 as usize + (sx - src_x0 as usize);
            let si = (sy * img.w + sx) * 4;
            let cover = img.pixels[si + 3];
            if cover == 0 || bank.is_some_and(|mask| mask.blocks(si / 4)) {
                continue;
            }
            let pixel = dy * c.w + dx;
            if tree.as_mut().is_some_and(|t| !t.shade.tree(pixel, t.lift)) {
                continue;
            }
            let di = pixel * 4;
            let a = u32::from(cover);
            let inv = 255 - a;
            let dst = &mut c.pixels[di..di + 4];
            dst[0] = ((dst[0] as u32 * inv) / 255) as u8;
            dst[1] = ((dst[1] as u32 * inv) / 255) as u8;
            dst[2] = ((dst[2] as u32 * inv) / 255) as u8;
            dst[3] = 255;
        }
    }
}

fn project_point(land: &Terrain, rx: f64, ry: f64) -> (i32, i32) {
    let x0 = rx.floor() as i32;
    let y0 = ry.floor() as i32;
    let fx = (rx - f64::from(x0)).clamp(0.0, 1.0);
    let fy = (ry - f64::from(y0)).clamp(0.0, 1.0);
    if fx == 0.0 && fy == 0.0 {
        return land.world(x0, y0);
    }
    let p00 = land.world(x0, y0);
    let p10 = land.world(x0 + 1, y0);
    let p01 = land.world(x0, y0 + 1);
    let p11 = land.world(x0 + 1, y0 + 1);
    let x = lerp(
        lerp(f64::from(p00.0), f64::from(p10.0), fx),
        lerp(f64::from(p01.0), f64::from(p11.0), fx),
        fy,
    );
    let y = lerp(
        lerp(f64::from(p00.1), f64::from(p10.1), fx),
        lerp(f64::from(p01.1), f64::from(p11.1), fx),
        fy,
    );
    (x.round() as i32, y.round() as i32)
}

fn cell_range_for_view(cam: (i32, i32), max_z: u8) -> (i32, i32, i32, i32) {
    const HALF_W: f64 = 30.0;
    const HALF_H: f64 = 15.0;
    let corners = [(0, 0), (VIEW_W, 0), (0, VIEW_H), (VIEW_W, VIEW_H)];
    let mut min_rx = f64::INFINITY;
    let mut max_rx = f64::NEG_INFINITY;
    let mut min_ry = f64::INFINITY;
    let mut max_ry = f64::NEG_INFINITY;
    for z_assume in [0_i32, i32::from(max_z)] {
        for &(px, py) in &corners {
            let wx = f64::from(px + cam.0 - ORIGIN_X);
            let wy = f64::from(py + cam.1 - ORIGIN_Y);
            let a = wx / HALF_W;
            let b = wy / HALF_H + f64::from(z_assume);
            let rx = (a + b) * 0.5;
            let ry = (b - a) * 0.5;
            min_rx = min_rx.min(rx);
            max_rx = max_rx.max(rx);
            min_ry = min_ry.min(ry);
            max_ry = max_ry.max(ry);
        }
    }
    let pad = 4 + i32::from(max_z);
    (
        min_rx.floor() as i32 - pad,
        max_rx.ceil() as i32 + pad,
        min_ry.floor() as i32 - pad,
        max_ry.ceil() as i32 + pad,
    )
}

fn bucket_key(rx: i32, ry: i32) -> (i32, i32) {
    (floor_div(rx, CELL_BUCKET), floor_div(ry, CELL_BUCKET))
}

fn floor_div(v: i32, d: i32) -> i32 {
    if v >= 0 { v / d } else { -(((-v) + d - 1) / d) }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn parse_foundation(text: &str) -> (i32, i32) {
    rera21_match::rules::parse_foundation_size(text).unwrap_or((1, 1))
}

fn should_draw_bridge_piece(id: i32, data: i32) -> bool {
    if !is_low_bridge(id) {
        return true;
    }
    data == 1
}

fn is_low_bridge(id: i32) -> bool {
    in_range(id, BRIDGE_LOW_WOOD) || in_range(id, BRIDGE_LOW_CONCRETE)
}

fn is_high_bridge(id: i32) -> bool {
    in_range(id, BRIDGE_HIGH_CONCRETE) || in_range(id, BRIDGE_HIGH_WOOD)
}

fn is_bridge_placeholder(id: i32) -> bool {
    BRIDGE_PLACEHOLDERS.contains(&id)
}

fn is_x_bridge(id: i32) -> bool {
    if id == BRIDGE_HIGH_WOOD.0 || id == BRIDGE_HIGH_CONCRETE.0 {
        return true;
    }
    for (lo, _) in [BRIDGE_LOW_WOOD, BRIDGE_LOW_CONCRETE] {
        if in_range(id, (lo, lo + 8)) || in_range(id, (lo + 18, lo + 21)) {
            return true;
        }
    }
    false
}

fn is_gem_overlay(id: i32) -> bool {
    u8::try_from(id).ok().and_then(mineral_base_for_id) == Some(27)
}

fn is_ore_overlay(id: i32) -> bool {
    u8::try_from(id)
        .ok()
        .and_then(mineral_base_for_id)
        .is_some()
}

fn in_range(id: i32, range: (i32, i32)) -> bool {
    id >= range.0 && id <= range.1
}

fn is_neutral_owner(owner: &str) -> bool {
    matches!(
        owner.trim().to_ascii_lowercase().as_str(),
        "neutral" | "special" | "civilian"
    )
}

fn flag_yes(value: Option<&String>) -> bool {
    match value {
        Some(v) => {
            let s = v.trim().to_ascii_lowercase();
            s == "yes" || s == "true" || s == "1" || s == "on"
        }
        None => false,
    }
}

fn flag_no(value: Option<&String>) -> bool {
    match value {
        Some(v) => {
            let s = v.trim().to_ascii_lowercase();
            s == "no" || s == "false" || s == "0" || s == "off"
        }
        None => false,
    }
}

fn eq_ignore(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn parse_i32(raw: &str) -> i32 {
    raw.trim().parse::<i32>().unwrap_or(0)
}

fn parse_positive_i32(value: Option<&String>) -> Option<i32> {
    let v = value?.trim().parse::<i32>().ok()?;
    if v > 0 { Some(v) } else { None }
}

#[cfg(test)]
mod tests;
