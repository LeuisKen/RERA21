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
mod ground_ink;
mod walls;
pub(crate) use bridges::Decks;
mod cell_lights;
mod lighting;
pub(crate) use cell_lights::CellLights;

use crate::canvas::{Canvas, Image, shade::Shade};
use crate::library::Library;
use crate::terrain::Terrain;
use alpha::{AlphaRecipe, AlphaSprite, Alphas, alpha_image_name, draw_alpha_items};
use lighting::{
    Lamp, LampRecipe, Lamps, LightHints, ObjectKind, draw_lamp_items, is_invisible_in_game,
    is_pure_lightpost, resolve_object_mode,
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
    Bridge { authored: bool },
    Wall(u8),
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
    walls: walls::Sheets,
    /// Shared ore/gem body frame ids; cells store an index into this table.
    ore_sheets: Vec<Vec<usize>>,
    minerals: Minerals,
    ink: ground_ink::GroundInk,
    /// Looping Idle/Active layers referenced by `DrawItem::anims`.
    anim_layers: Vec<AnimLayer>,
    pub(crate) animation_speed: u32,
    max_z: u8,
    /// Independent / decor-only ground lamps (not tied to a living building).
    lamps: Lamps,
    /// Type id (lower) → pre-baked lamp recipe; sheets live in `lamps`.
    lamp_recipes: HashMap<String, LampRecipe>,
    /// Living KIND_BASE lamps synced from battle state (create / destroy / sell).
    live_lamps: RefCell<LiveLamps>,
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

        let overlay_names = build_overlay_names(&rules);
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
        let mut wall_ids = [false; 256];
        for id in session
            .into_iter()
            .flat_map(BattleSession::construction_wall_ids)
        {
            wall_ids[usize::from(id)] = true;
        }
        for overlay in &land.map.overlays {
            wall_ids[usize::from(overlay.id)] = true;
            if let Some(base) = mineral_base_for_id(overlay.id) {
                needed[usize::from(base)] = true;
            }
        }
        let walls = walls::Sheets::load(
            lib,
            &wall_ids,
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
            &wall_ids,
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
                let anchor = Anchor::terrain(spawns_ore);
                let (wx, wy) = land.world(rx, ry);
                let image = &frames[body];
                let origin = (wx - image.w as i32 / 2, anchor.top(wy, image.h as i32));
                let body = faces.place(&mut frames, body, rx + ry, origin, wy);
                // Cache only the visible canopy. Cliff-cut variants have
                // different masks, even if they share the same source frame.
                frames[body].cache_upright();
                items.push(DrawItem {
                    overlay: OverlayState::Terrain,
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

        let mut lamps = Lamps::default();
        let mut static_emitters = HashMap::new();
        let mut lamp_recipes: HashMap<String, LampRecipe> = HashMap::new();
        // Pre-bake every BuildingTypes light / AlphaImage (with map overlays) so
        // mid-game construction can light without rescanning rules or rebuilding sheets.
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
                if let Some(recipe) = lamps.recipe_from_rules(&rules_fields, foundation) {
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
                match lamps.recipe_from_rules(&rules_fields, foundation) {
                    Some(recipe) => {
                        // Map overrides win over the BuildingTypes bake.
                        lamp_recipes.insert(recipe_key.clone(), recipe);
                        // Independent posts stay map-static. Real buildings that are
                        // (or will be) battle units sync lamps from living state only
                        // — never leave an orphan glow after destroy / sell.
                        let keep_static = independent || (!entityized && !live_owner);
                        if keep_static {
                            static_emitters.insert((rx, ry), recipe_key.clone());
                            lamps.push_recipe(recipe, frx, fry);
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
            walls,
            ore_sheets,
            minerals,
            ink,
            anim_layers,
            animation_speed: DEFAULT_ANIM_SPEED,
            max_z,
            lamps,
            lamp_recipes,
            live_lamps: RefCell::new(LiveLamps::default()),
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

    pub(crate) fn paint_crates(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        session: &BattleSession,
        light: crate::lighting::FrameLight<'_>,
    ) {
        for row in session.live_crates() {
            let Some(sprite) = &self.crates[usize::from(row.water)] else {
                continue;
            };
            let (x, y) = (i32::from(row.x), i32::from(row.y));
            let (wx, wy) = land.world_lifted(x, y, 0);
            let image = &self.frames[sprite.body];
            let (left, top) = crate_origin(image, (ORIGIN_X + wx - cam.0, ORIGIN_Y + wy - cam.1));
            if let Some(shadow) = sprite.shadow {
                blit_shadow(c, &self.frames[shadow], left, top, None, None);
            }
            let gain = light.at(x, y, land.z_at(x, y), sprite.light, 0);
            c.blit_faded(image, left, top, gain, 255);
        }
    }

    /// Terrain forms are stationary units. Draw at the unit foot, with no
    /// house remap, and sample the same light as the local theater object.
    pub(crate) fn paint_disguise(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        light: crate::lighting::FrameLight<'_>,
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
        let z = land.z_at(form.x, form.y).saturating_add(form.lift);
        let gain = light.at(form.x, form.y, z, sprite.light, 0);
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

    /// Blit visible decor. Ore/gem cells listed in `state.depleted` are skipped.
    /// Ground lamps still run when `items` is empty.
    pub fn draw(&self, c: &mut Canvas, land: &Terrain, cam: (i32, i32), state: &BattleResponse) {
        self.paint_items(c, land, cam, state, None, None, None, &[])
            .paint_before(c, i32::MAX, None);
        self.draw_lights(c, land, cam, Some(state));
    }

    /// Lit decor bodies via shared [`crate::lighting::FrameLight`].
    ///
    /// Shadows stay unmodulated. Building layers with `UseNormalLight` sample
    /// [`crate::lighting::Mode::None`]. The battle already includes
    /// building lights in the cell samples supplied here.
    pub fn draw_lit(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        state: &BattleResponse,
        light: crate::lighting::FrameLight<'_>,
    ) {
        self.paint_items(c, land, cam, state, Some(light), None, None, &[])
            .paint_before(c, i32::MAX, None);
    }

    pub(crate) fn draw_alpha_layer(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        session: Option<&BattleSession>,
    ) {
        draw_alpha_items(&self.alphas, &self.alphas.items, c, land, cam, session);
        draw_alpha_items(
            &self.alphas,
            &self.live_lamps.borrow().alphas,
            c,
            land,
            cam,
            session,
        );
    }

    /// Draw a view with no shroud, including previews outside a battle.
    pub fn draw_lights(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        state: Option<&BattleResponse>,
    ) {
        self.draw_visible_lights(c, land, cam, state, &[], None);
    }

    /// Paint cached ground lamps and AlphaImage sprites into the battle
    /// viewport (not the HUD strip).
    ///
    /// Independent map posts always draw. When `state` is `Some`, living
    /// buildings with a pre-baked recipe add/remove lamps and AlphaImage
    /// sprites with create, destroy, and sell — sheets are never rebuilt from
    /// rules on the hot path.
    pub fn draw_visible_lights(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        state: Option<&BattleResponse>,
        visible_rows: &[(u16, u16)],
        session: Option<&BattleSession>,
    ) {
        draw_lamp_items(&self.lamps, &self.lamps.items, c, land, cam, visible_rows);
        draw_alpha_items(&self.alphas, &self.alphas.items, c, land, cam, session);
        let Some(state) = state else {
            return;
        };
        if self.lamp_recipes.is_empty() && self.alpha_recipes.is_empty() {
            return;
        }
        let units = match state {
            BattleResponse::State { units, .. } => units.as_slice(),
            BattleResponse::Error { .. } => &[],
        };
        let key = live_building_key(units);
        let mut live = self.live_lamps.borrow_mut();
        if live.key != Some(key) {
            live.items.clear();
            live.alphas.clear();
            for unit in units {
                if unit.kind != 2 || unit.hp <= 0 {
                    continue;
                }
                let Some(id) = unit
                    .type_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let id = id.to_ascii_lowercase();
                if let Some(recipe) = self.lamp_recipes.get(&id) {
                    let (x, y) = recipe.center(unit.x, unit.y);
                    live.items.push(recipe.to_lamp(x, y));
                }
                if let Some(recipe) = self.alpha_recipes.get(&id) {
                    let (x, y) = recipe.center(unit.x, unit.y);
                    live.alphas.push(recipe.to_sprite(x, y));
                }
            }
            live.key = Some(key);
        }
        draw_lamp_items(&self.lamps, &live.items, c, land, cam, visible_rows);
        draw_alpha_items(&self.alphas, &live.alphas, c, land, cam, None);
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
            (OverlayState::Terrain, Some(session)) if !session.scenery_visible(x, y) => {
                return None;
            }
            (OverlayState::Bridge { authored }, session) => {
                if let Some((id, data, alive)) = session.and_then(|s| s.bridge_overlay(x, y)) {
                    return self.bridges.lookup(x, y, id, data, alive);
                }
                if !authored {
                    return None;
                }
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_items(
        &self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        state: &BattleResponse,
        light: Option<crate::lighting::FrameLight<'_>>,
        session: Option<&BattleSession>,
        surface: Option<&std::sync::Arc<crate::terrain::occlusion::Surface>>,
        visible_rows: &[(u16, u16)],
    ) -> Decks<'_> {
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
        let tick = battle_tick(state);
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
                    let (wx, wy) = project_point(land, item.rx, item.ry);
                    let sx = wx - cam.0 + ORIGIN_X;
                    let sy = wy - cam.1 + ORIGIN_Y;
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
            let (wx, wy) = project_point(land, item.rx, item.ry);
            let sx = wx - cam.0 + ORIGIN_X;
            let sy = wy - cam.1 + ORIGIN_Y;
            let dw = body.w as i32;
            let dh = body.h as i32;
            let (dx, dy) = (sx - dw / 2, item.anchor.top(sy, dh));
            let body_gain = light.map(|l| {
                if item.deck_elev == 0 {
                    l.gain(land, item.cell_rx, item.cell_ry, item.light)
                } else {
                    l.at(
                        item.cell_rx,
                        item.cell_ry,
                        item_light_z(land, item),
                        item.light,
                        0,
                    )
                }
            });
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
                if frame.shadow_start > 0 && frame.shadow < self.frames.len() {
                    let bank = if item.deck_elev != 0 {
                        self.bridges.bank(item.cell_rx, item.cell_ry)
                    } else {
                        None
                    };
                    let tree = (item.overlay == OverlayState::Terrain).then(|| {
                        let lift = i32::from(land.z_at(item.cell_rx, item.cell_ry));
                        TreeShadow {
                            shade: &mut decks.scenery.shade,
                            lift: lift * crate::terrain::HALF_H,
                        }
                    });
                    blit_shadow(c, &self.frames[frame.shadow], dx, dy, bank, tree);
                }
                if item.deck_elev != 0 {
                    decks.push(body, dx, dy, sy, item_light_z(land, item), body_gain);
                } else if item.anchor == Anchor::Foundation {
                    let lift =
                        i32::from(land.z_at(item.cell_rx, item.cell_ry)) * crate::terrain::HALF_H;
                    decks.scenery.blit_structure(
                        c,
                        body,
                        (dx, dy),
                        lift,
                        body_gain.unwrap_or([4096; 3]),
                        255,
                    );
                    decks.scenery.register_scenery(body, (dx, dy), lift);
                } else {
                    if body.has_relief() {
                        let lift = i32::from(land.z_at(item.cell_rx, item.cell_ry))
                            * crate::terrain::HALF_H;
                        decks.scenery.register_scenery(body, (dx, dy), lift);
                    }
                    match body_gain {
                        Some(gain) => c.blit_gain(body, dx, dy, gain),
                        None => c.blit(body, dx, dy),
                    }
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
                    tick,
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
                if let Some(&shadow_id) = layer.shadows.get(rel) {
                    if shadow_id < self.frames.len() {
                        blit_shadow(c, &self.frames[shadow_id], ldx, ldy, None, None);
                    }
                }
                match body_gain {
                    Some(gain) if !layer.normal_light => c.blit_gain(frame, ldx, ldy, gain),
                    _ => c.blit(frame, ldx, ldy),
                }
            }
        }
        decks.sort();
        decks
    }
}

/// Only omit a sprite when the final mask covers its entire rectangle.
/// Feathered edges count as visible. Empty row data means fog is disabled.
fn shrouded(rows: &[(u16, u16)], x: i32, y: i32, w: i32, h: i32) -> bool {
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

fn battle_tick(state: &BattleResponse) -> u32 {
    match state {
        BattleResponse::State { tick, .. } => *tick,
        BattleResponse::Error { .. } => 0,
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
        if let Ok(bytes) = lib.read(name) {
            if let Ok(ini) = Ini::parse(&bytes) {
                return ini;
            }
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

fn build_overlay_names(rules: &Ini) -> HashMap<i32, String> {
    let mut map = HashMap::new();
    let mut seen = HashSet::new();
    let mut next = 0i32;
    let Some(entries) = rules.section("OverlayTypes") else {
        return map;
    };
    for (key, value) in entries {
        if key.trim().parse::<i32>().is_err() {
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
        no_use_tile_land: flag_yes(rules.get("NoUseTileLandType"))
            || flag_yes(rules.get("noUseTileLandType")),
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
        && (flag_yes(rules.get("NoUseTileLandType")) || flag_yes(rules.get("noUseTileLandType")))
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
mod tests {
    use super::*;
    use rera21_assets::map::{Map, Overlay};
    use rera21_assets::mix;
    use rera21_match::battle::Power;
    use std::collections::BTreeMap;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, files.len() as u16);
        let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
        push_u32(&mut bytes, data_size);
        let mut rel = 0u32;
        for (name, payload) in files {
            push_u32(&mut bytes, mix::hash_filename(name));
            push_u32(&mut bytes, rel);
            push_u32(&mut bytes, payload.len() as u32);
            rel = rel.saturating_add(payload.len() as u32);
        }
        for (_, payload) in files {
            bytes.extend_from_slice(payload);
        }
        bytes
    }

    fn write_bytes(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
    }

    fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
        let header_end = 8 + frames.len() * 24;
        let mut payloads = Vec::new();
        for pixels in frames {
            let offset = (header_end + payloads.len()) as i32;
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&w.to_le_bytes());
            bytes.extend_from_slice(&h.to_le_bytes());
            bytes.push(1);
            bytes.extend_from_slice(&[0, 0, 0]);
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            payloads.extend_from_slice(pixels);
        }
        bytes.extend_from_slice(&payloads);
        bytes
    }

    fn solid_pal() -> [u8; 768] {
        // Index 1 → warm brown (legacy fixtures).
        rgb_pal(63, 56, 20)
    }

    /// 6-bit RGB for palette index 1 (scaled ×4 when parsed).
    fn rgb_pal(r: u8, g: u8, b: u8) -> [u8; 768] {
        let mut pal = [0u8; 768];
        pal[3] = r;
        pal[4] = g;
        pal[5] = b;
        pal
    }

    fn rgba8(r6: u8, g6: u8, b6: u8) -> [u8; 4] {
        [
            r6.saturating_mul(4),
            g6.saturating_mul(4),
            b6.saturating_mul(4),
            255,
        ]
    }

    fn temp_root(label: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "rera21-decor-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_ra2_mixes(root: &Path) {
        let nested = td_mix(&[("c.ini", b"1")]);
        write_bytes(
            &root.join("language.mix"),
            &td_mix(&[("cache.mix", nested.as_slice())]),
        );
        write_bytes(
            &root.join("ra2.mix"),
            &td_mix(&[
                ("cache.mix", nested.as_slice()),
                ("load.mix", nested.as_slice()),
                ("local.mix", nested.as_slice()),
                ("neutral.mix", nested.as_slice()),
                ("conquer.mix", nested.as_slice()),
                ("generic.mix", nested.as_slice()),
                ("isogen.mix", nested.as_slice()),
                ("cameo.mix", nested.as_slice()),
            ]),
        );
        write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
    }

    pub(super) fn bare_land(theater: &str, overlays: Vec<(i32, i32, u8, u8)>) -> Terrain {
        let map = Map {
            width: 8,
            height: 8,
            theater: theater.into(),
            local: [0, 0, 8, 8],
            tiles: Vec::new(),
            waypoints: BTreeMap::new(),
            overlays: overlays
                .into_iter()
                .map(|(rx, ry, id, data)| Overlay { rx, ry, id, data })
                .collect(),
        };
        let root = temp_root("land");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &solid_pal());
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = Terrain::load(&lib, "ra2", map).expect("empty terrain");
        let _ = fs::remove_dir_all(&root);
        land
    }

    fn state_depleted(cells: Vec<[i32; 2]>) -> BattleResponse {
        state_at_tick(0, cells)
    }

    fn state_with_units(units: Vec<UnitDto>) -> BattleResponse {
        let mut state = state_at_tick(0, vec![]);
        if let BattleResponse::State { units: slot, .. } = &mut state {
            *slot = Box::new(units);
        }
        state
    }

    fn base_unit(id: u32, x: i32, y: i32, hp: i32, type_id: &str) -> UnitDto {
        UnitDto {
            id,
            side: 0,
            kind: 2,
            x,
            y,
            hp,
            type_id: Some(type_id.to_string()),
            max_hp: Some(800),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    fn state_at_tick(tick: u32, cells: Vec<[i32; 2]>) -> BattleResponse {
        BattleResponse::State {
            tick,
            winner: None,
            units: Box::new(Vec::new()),
            credits: 0,
            queue: Box::new(Vec::new()),
            remaining: 0,
            stock: false,
            shots: Box::new(Vec::new()),
            impacts: None,
            catalog: Box::new(Vec::new()),
            current: None,
            queues: None,
            power: Power::default(),
            depleted: Box::new(cells),
            vision: None,
            mission: None,
            cargo: None,
            controls: None,
            deployed: None,
            support: None,
            descents: None,
        }
    }

    fn fixture_lib() -> (PathBuf, Library) {
        fixture_lib_with_art(None)
    }

    /// Distinct index-1 colors: iso red, overlay green, unit blue, anim yellow, custom magenta.
    fn fixture_lib_with_art(extra_art: Option<&str>) -> (PathBuf, Library) {
        let root = temp_root("decor");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(&root.join("anim.pal"), &rgb_pal(63, 63, 0));
        write_bytes(&root.join("custom.pal"), &rgb_pal(63, 0, 63));
        write_bytes(&root.join("libtem.pal"), &rgb_pal(0, 63, 63));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );

        // OverlayTypes: id 27 = CRUENTUS (gem), id 10 = GAWALL.
        let mut rules = String::from("[OverlayTypes]\n");
        for i in 0..40 {
            if i == 27 {
                rules.push_str(&format!("{i}=CRUENTUS\n"));
            } else if i == 10 {
                rules.push_str(&format!("{i}=GAWALL\n"));
            } else {
                rules.push_str(&format!("{i}=OV{i}\n"));
            }
        }
        rules.push_str("[CRUENTUS]\nImage=CRUENTUS\nTiberium=yes\n");
        rules.push_str("[GAWALL]\nImage=GAWALL\nWall=yes\nDamageLevels=1\n");
        rules.push_str("[TREE01]\nImage=TREE01\n");
        rules.push_str("[ORETREE]\nImage=ORETREE\nSpawnsTiberium=yes\n");
        rules.push_str("[CABHUT]\nImage=CABHUT\n");
        rules.push_str("[GACNST]\nImage=GACNST\n");
        rules.push_str("[RAIL1]\nImage=RAIL1\nLand=Railroad\n");
        rules.push_str("[CRATE1]\nImage=CRATE1\nCrate=yes\n");
        write_bytes(&root.join("rules.ini"), rules.as_bytes());

        let mut art = String::from(
            "[CRUENTUS]\nImage=CRUENTUS\nTheater=yes\n\
[GAWALL]\nImage=GAWALL\nTheater=yes\n\
[TREE01]\nImage=TREE01\nTheater=yes\nShadow=yes\n\
[ORETREE]\nImage=ORETREE\nTheater=yes\nShadow=yes\n\
[CABHUT]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[GACNST]\nImage=GACNST\nFoundation=4x4\n\
[RAIL1]\nImage=RAIL1\nTheater=yes\n\
[CRATE1]\nImage=CRATE1\nTheater=yes\n\
[OVISO]\nImage=OVISO\nTheater=yes\nTerrainPalette=yes\n\
[OVANIM]\nImage=OVANIM\nTheater=yes\nAnimPalette=yes\n\
[OVCUST]\nImage=OVCUST\nTheater=yes\nPalette=custom\n\
[OVALT]\nImage=OVALT\nTheater=yes\nAltPalette=yes\n\
",
        );
        if let Some(extra) = extra_art {
            art.push_str(extra);
        }
        write_bytes(&root.join("art.ini"), art.as_bytes());

        let px = [1u8; 16];
        // Body + shadow halves (2 frames).
        let shp2 = raw_shp(4, 4, &[&px, &px]);
        for name in [
            "cruentus.tem",
            "gawall.tem",
            "tree01.tem",
            "oretree.tem",
            "cabhut.shp",
            "gacnst.shp",
            "rail1.tem",
            "crate1.tem",
            "oviso.tem",
            "ovanim.tem",
            "ovcust.tem",
            "ovalt.tem",
        ] {
            write_bytes(&root.join(name), &shp2);
        }

        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    fn first_non_bg_pixel(c: &Canvas, bg: [u8; 4]) -> Option<[u8; 4]> {
        c.pixels.chunks_exact(4).find_map(|p| {
            let pix = [p[0], p[1], p[2], p[3]];
            if pix != bg { Some(pix) } else { None }
        })
    }

    fn bare_art() -> ObjectArt {
        ObjectArt {
            image: "X".into(),
            theater: true,
            terrain_palette: false,
            should_use_cell_drawer: false,
            anim_palette: false,
            alt_palette: false,
            custom_palette: None,
            has_shadow: false,
            foundation: "1x1".into(),
        }
    }

    fn ensure_ra2_theater_assets(root: &Path, theater: &str) {
        let key = theater.trim().to_ascii_lowercase();
        let spec = resolve_theater(&key, "ra2").expect("theater");
        write_bytes(&root.join(spec.overlay), &rgb_pal(0, 63, 0));
        write_bytes(&root.join(spec.iso), &rgb_pal(63, 0, 0));
        write_bytes(&root.join(spec.unit), &rgb_pal(0, 0, 63));
        let ini = match key.as_str() {
            "temperate" => "temperat.ini",
            "snow" => "snow.ini",
            "urban" => "urban.ini",
            _ => panic!("ra2 theater {theater}"),
        };
        write_bytes(
            &root.join(ini),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        let shp = raw_shp(4, 4, &[&[1u8; 16], &[1u8; 16]]);
        write_bytes(&root.join(format!("cruentus{}", spec.ext)), &shp);
        write_bytes(&root.join(format!("gawall{}", spec.ext)), &shp);
    }

    #[test]
    fn default_is_empty_and_draw_is_noop() {
        let decor = Decor::default();
        assert!(decor.items.is_empty());
        let land = bare_land("TEMPERATE", vec![]);
        let mut c = Canvas::new();
        c.clear([10, 20, 30, 255]);
        let before = c.pixels.clone();
        decor.draw(&mut c, &land, (0, 0), &state_depleted(vec![]));
        assert_eq!(c.pixels, before);
    }

    #[test]
    fn load_ore_terrain_and_neutral_skips_campaign_house() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 2,
                    ry: 3,
                    id: 27,
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let map_ini = Ini::parse(
            b"[Terrain]\n5005=TREE01\n\
[Structures]\n0=Neutral,CABHUT,256,4,5,0\n1=Americans,GACNST,256,6,6,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        // Gem overlay + tree + neutral hut; Americans yard skipped (campaign unit).
        assert_eq!(decor.items.len(), 3);
        assert!(
            decor
                .items
                .iter()
                .any(|i| i.ore && i.cell_rx == 2 && i.cell_ry == 3)
        );
        assert!(
            decor
                .items
                .iter()
                .any(|i| !i.ore && i.cell_rx == 5 && i.cell_ry == 5)
        );
        assert!(decor.items.iter().any(|i| i.cell_rx == 4 && i.cell_ry == 5));
        assert!(!decor.items.iter().any(|i| i.cell_rx == 6 && i.cell_ry == 6));
        assert!(!decor.frames.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn depleted_cells_borrow_ordered_snapshots_and_accept_unsorted_duplicates() {
        let sorted = state_depleted(vec![[-1, 7], [2, 3], [2, 3], [2, 9], [8, 1]]);
        let unordered = state_depleted(vec![[2, 9], [8, 1], [-1, 7], [2, 3], [2, 3]]);
        let ordered_index = DepletedCells::from_state(&sorted);
        let external_index = DepletedCells::from_state(&unordered);
        let BattleResponse::State { depleted, .. } = &sorted else {
            unreachable!();
        };
        assert!(matches!(
            &ordered_index,
            DepletedCells::Sorted(cells) if cells.as_ptr() == depleted.as_ptr()
        ));
        for cell in [[-1, 7], [2, 3], [2, 9], [8, 1], [3, 2], [2, 8], [8, 0]] {
            let expected = depleted.contains(&cell);
            assert_eq!(ordered_index.contains(cell), expected);
            assert_eq!(external_index.contains(cell), expected);
        }
        assert!(!DepletedCells::from_state(&state_depleted(Vec::new())).contains([2, 3]));
    }

    #[test]
    fn depleted_ore_skips_blit_tree_remains() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 0,
                    ry: 0,
                    id: 27,
                    data: 1,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        // Tree on a different cell so we can tell them apart.
        let map_ini = Ini::parse(b"[Terrain]\n1000=TREE01\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 2);

        let mut c = Canvas::new();
        c.clear([40, 40, 40, 255]);
        // Cam centered so (0,0) world projects near origin.
        let cam = land.world(0, 0);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
        let with_ore = c.pixels.iter().filter(|&&b| b != 40).count();

        c.clear([40, 40, 40, 255]);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![[0, 0]]));
        let without_ore = c.pixels.iter().filter(|&&b| b != 40).count();
        assert!(
            with_ore > without_ore,
            "ore should add pixels ({with_ore} vs {without_ore})"
        );
        assert!(without_ore > 0, "tree should still draw");
        let expected = c.pixels.clone();
        c.clear([40, 40, 40, 255]);
        decor.draw(
            &mut c,
            &land,
            cam,
            &state_depleted(vec![[6, 3], [0, 0], [0, 0]]),
        );
        assert!(
            c.pixels == expected,
            "unordered depletion must draw the same world"
        );
        c.clear([40, 40, 40, 255]);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![[6, 3]]));
        assert_eq!(c.pixels.iter().filter(|&&b| b != 40).count(), with_ore);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_shp_does_not_panic_or_invent() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 4,
                height: 4,
                theater: "TEMPERATE".into(),
                local: [0, 0, 4, 4],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 1,
                    ry: 1,
                    id: 5, // OV5 — no SHP on disk
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        // OV5 is not wall/gem/ore → skipped. Missing tree SHP also skipped.
        let map_ini = Ini::parse(b"[Terrain]\n2001=MISSINGTREE\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(decor.items.is_empty());
        let mut c = Canvas::new();
        decor.draw(&mut c, &land, (0, 0), &state_depleted(vec![]));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn theater_and_overlay_helpers() {
        assert!(resolve_theater("temperate", "ra2").is_some());
        assert!(resolve_theater("desert", "ra2").is_none());
        assert!(resolve_theater("desert", "yuri").is_some());
        assert!(is_gem_overlay(27));
        assert!(is_ore_overlay(110));
        assert!(!is_ore_overlay(10));
        assert!(is_neutral_owner("Neutral"));
        assert!(!is_neutral_owner("Americans"));
        assert_eq!(parse_foundation("2x3"), (2, 3));
        assert_eq!(floor_div(-17, 16), -2);
    }

    #[test]
    fn six_theater_overlay_palette_defaults() {
        let cases = [
            ("temperate", "ra2", "temperat.pal"),
            ("snow", "ra2", "snow.pal"),
            ("urban", "ra2", "urban.pal"),
            ("newurban", "yuri", "urbann.pal"),
            ("desert", "yuri", "desert.pal"),
            ("lunar", "yuri", "lunar.pal"),
        ];
        for (theater, profile, overlay_pal) in cases {
            let spec = resolve_theater(theater, profile).expect(theater);
            assert_eq!(spec.overlay, overlay_pal);
            let name = resolve_palette_name(
                &spec,
                spec.unit,
                &bare_art(),
                &HashMap::new(),
                Kind::Overlay,
            );
            assert_eq!(name, overlay_pal, "{theater} overlay default");
            let terrain = resolve_palette_name(
                &spec,
                spec.unit,
                &bare_art(),
                &HashMap::new(),
                Kind::Terrain,
            );
            assert_eq!(terrain, spec.iso, "{theater} terrain default iso");
            let building = resolve_palette_name(
                &spec,
                spec.unit,
                &bare_art(),
                &HashMap::new(),
                Kind::Building,
            );
            assert_eq!(building, spec.unit, "{theater} building default unit");
        }
    }

    #[test]
    fn palette_priority_overrides() {
        let spec = resolve_theater("temperate", "ra2").unwrap();
        let unit = spec.unit;

        let mut art = bare_art();
        art.terrain_palette = true;
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
            "isotem.pal"
        );

        art = bare_art();
        art.should_use_cell_drawer = true;
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
            "isotem.pal"
        );

        art = bare_art();
        art.anim_palette = true;
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
            "anim.pal"
        );

        art = bare_art();
        art.custom_palette = Some("custom".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
            "custom.pal"
        );
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Building),
            "customtem.pal"
        );

        art = bare_art();
        art.custom_palette = Some("lib".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
            "libtem.pal"
        );

        art = bare_art();
        art.alt_palette = true;
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &HashMap::new(), Kind::Overlay),
            unit
        );

        // Wall wins over TerrainPalette.
        art = bare_art();
        art.terrain_palette = true;
        let mut rules = HashMap::new();
        rules.insert("Wall".into(), "yes".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &art, &rules, Kind::Overlay),
            unit
        );

        // Ore tree.
        rules = HashMap::new();
        rules.insert("SpawnsTiberium".into(), "yes".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Terrain),
            unit
        );

        // Railroad / crate → iso.
        rules = HashMap::new();
        rules.insert("Land".into(), "Railroad".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Overlay),
            "isotem.pal"
        );
        rules = HashMap::new();
        rules.insert("Crate".into(), "yes".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Overlay),
            "isotem.pal"
        );

        // Tiberium does not change palette (overlay default).
        rules = HashMap::new();
        rules.insert("Tiberium".into(), "yes".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Overlay),
            "temperat.pal"
        );

        // Gate → unit on terrain.
        rules = HashMap::new();
        rules.insert("Gate".into(), "yes".into());
        assert_eq!(
            resolve_palette_name(&spec, unit, &bare_art(), &rules, Kind::Terrain),
            unit
        );
    }

    #[test]
    fn bucket_cull_skips_far_cells() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 64,
                height: 64,
                theater: "TEMPERATE".into(),
                local: [0, 0, 64, 64],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 50,
                    ry: 50,
                    id: 27,
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let map_ini = Ini::default();
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 1);
        let mut c = Canvas::new();
        c.clear([7, 7, 7, 255]);
        // Camera at (0,0) world — cell 50,50 is far outside the 1112×960 view.
        decor.draw(&mut c, &land, (0, 0), &state_depleted(vec![]));
        assert!(
            c.pixels.chunks_exact(4).all(|p| p == [7, 7, 7, 255]),
            "far overlay must be culled"
        );

        // Same object with camera on its cell must appear (positive cull check).
        c.clear([7, 7, 7, 255]);
        let cam = land.world(50, 50);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
        assert!(
            c.pixels.chunks_exact(4).any(|p| p != [7, 7, 7, 255]),
            "overlay in viewport must draw"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pixel_ore_wall_tree_and_ore_tree_use_distinct_palettes() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![
                    Overlay {
                        rx: 0,
                        ry: 0,
                        id: 27,
                        data: 0,
                    },
                    Overlay {
                        rx: 1,
                        ry: 0,
                        id: 10,
                        data: 0,
                    },
                ],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let map_ini = Ini::parse(b"[Terrain]\n2000=TREE01\n3000=ORETREE\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 4);

        let bg = [1, 2, 3, 255];
        let sample = |rx: i32, ry: i32| {
            let mut c = Canvas::new();
            c.clear(bg);
            // Draw only the matching cell by culling others via camera on that cell
            // and checking the body frame color baked at load time.
            let item = decor
                .items
                .iter()
                .find(|i| i.cell_rx == rx && i.cell_ry == ry)
                .expect("item");
            let body = &decor.frames[item.body];
            body.pixels.chunks_exact(4).find_map(|p| {
                if p[3] > 0 {
                    Some([p[0], p[1], p[2], p[3]])
                } else {
                    None
                }
            })
        };

        assert_eq!(sample(0, 0), Some(rgba8(0, 63, 0)), "ore → overlay pal");
        assert_eq!(sample(1, 0), Some(rgba8(0, 0, 63)), "wall → unit pal");
        let wall = decor.items.iter().find(|item| item.cell_rx == 1).unwrap();
        assert_eq!(wall.overlay, OverlayState::Wall(10));
        for height in [60, 64, 66, 70, 74, 100] {
            assert_eq!(wall.anchor.top(100, height) + height / 2, 88);
        }
        assert!(decor.frames[wall.body].has_relief());
        for session in [None, Some(&BattleSession::new())] {
            let frame = decor
                .live_frame(wall, session)
                .expect("preview retains map wall");
            assert_eq!((frame.body, frame.shadow), (wall.body, wall.shadow));
        }
        assert_eq!(sample(0, 2), Some(rgba8(63, 0, 0)), "tree → iso pal");
        assert_eq!(sample(0, 3), Some(rgba8(0, 0, 63)), "ore tree → unit pal");

        // Live blit of a gem-only map paints overlay green (not iso red).
        let gem_land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 0,
                    ry: 0,
                    id: 27,
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("gem land")
        };
        let gem_decor = Decor::load(&lib, "ra2", &gem_land, &Ini::default());
        let mut c = Canvas::new();
        c.clear(bg);
        let cam = gem_land.world(0, 0);
        gem_decor.draw(&mut c, &gem_land, cam, &state_depleted(vec![]));
        let pix = first_non_bg_pixel(&c, bg).expect("drawn");
        assert_eq!(pix, rgba8(0, 63, 0), "blit uses overlay palette");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pixel_explicit_art_palette_overrides() {
        let (root, lib) = fixture_lib();
        // Remap gem art entries via type alias sections already in art.ini;
        // place overlays that use OV* art by temporarily pointing CRUENTUS Image.
        // Direct frame bake through resolve + warm path: load four decor items
        // using Terrain types that carry explicit palette flags.
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: Vec::new(),
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        // Register override types as Terrain so they load without wall/ore filter.
        let map_ini = Ini::parse(
            b"[Terrain]\n\
1000=OVISO\n\
2000=OVANIM\n\
3000=OVCUST\n\
4000=OVALT\n",
        )
        .expect("ini");
        // Terrain rules need Image + art; OVISO etc. are in art.ini. Add rules stubs.
        // rules.ini already lacks these — rules_for_placed_type still finds art via type name.
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 4);
        let color = |rx: i32, ry: i32| {
            let item = decor
                .items
                .iter()
                .find(|i| i.cell_rx == rx && i.cell_ry == ry)
                .expect("item");
            decor.frames[item.body]
                .pixels
                .chunks_exact(4)
                .find_map(|p| {
                    if p[3] > 0 {
                        Some([p[0], p[1], p[2], p[3]])
                    } else {
                        None
                    }
                })
        };
        assert_eq!(color(0, 1), Some(rgba8(63, 0, 0)), "TerrainPalette → iso");
        assert_eq!(color(0, 2), Some(rgba8(63, 63, 0)), "AnimPalette → anim");
        assert_eq!(color(0, 3), Some(rgba8(63, 0, 63)), "Palette=custom");
        assert_eq!(color(0, 4), Some(rgba8(0, 0, 63)), "AltPalette → unit");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pixel_snow_and_urban_ore_use_theater_overlay_pal() {
        for theater in ["SNOW", "URBAN"] {
            let root = temp_root("theater");
            write_ra2_mixes(&root);
            // Reuse temperate rules/art/shp from fixture pattern.
            let (base, _) = fixture_lib();
            for name in [
                "rules.ini",
                "art.ini",
                "cruentus.tem",
                "gawall.tem",
                "tree01.tem",
                "oretree.tem",
                "cabhut.shp",
                "gacnst.shp",
                "anim.pal",
                "custom.pal",
                "libtem.pal",
            ] {
                if base.join(name).exists() {
                    fs::copy(base.join(name), root.join(name)).unwrap();
                }
            }
            ensure_ra2_theater_assets(&root, theater);
            let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
            let land = {
                let map = Map {
                    width: 8,
                    height: 8,
                    theater: theater.into(),
                    local: [0, 0, 8, 8],
                    tiles: Vec::new(),
                    waypoints: BTreeMap::new(),
                    overlays: vec![Overlay {
                        rx: 0,
                        ry: 0,
                        id: 27,
                        data: 0,
                    }],
                };
                Terrain::load(&lib, "ra2", map).expect("land")
            };
            let decor = Decor::load(&lib, "ra2", &land, &Ini::default());
            assert_eq!(decor.items.len(), 1, "{theater}");
            let body = &decor.frames[decor.items[0].body];
            let pix = body.pixels.chunks_exact(4).find_map(|p| {
                if p[3] > 0 {
                    Some([p[0], p[1], p[2], p[3]])
                } else {
                    None
                }
            });
            assert_eq!(pix, Some(rgba8(0, 63, 0)), "{theater} ore overlay pal");
            let _ = fs::remove_dir_all(&root);
            let _ = fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn shroud_culling_keeps_partial_edges_and_clipped_sprites() {
        let rows = [(0, 0), (6, 13), (3, 18), (0, 0)];
        assert!(!shrouded(&[], 0, 0, 30, 4));
        assert!(shrouded(&rows, 0, -1, 6, 3));
        assert!(!shrouded(&rows, 0, -1, 7, 3));
        assert!(!shrouded(&rows, 17, 2, 5, 3));
        assert!(shrouded(&rows, 18, 2, 5, 3));
        assert!(shrouded(&rows, -5, 3, 14, 7));
        assert!(!shrouded(&rows, -5, 2, 14, 7));
    }

    #[test]
    fn frame_cache_key_separates_palette() {
        assert_ne!(
            frame_key("a.tem", 0, "body", "temperat.pal"),
            frame_key("a.tem", 0, "body", "isotem.pal")
        );
        assert_eq!(
            frame_key("A.TEM", 1, "body", "UnitTem.PAL"),
            frame_key("a.tem", 1, "body", "unittem.pal")
        );
    }

    #[test]
    fn flat_and_sloped_patterns_use_map_coordinates_and_species() {
        assert_eq!(mineral_pattern(27, 53, 68, 0), Some(31));
        assert_eq!(mineral_pattern(31, 54, 68, 0), Some(27));
        assert_eq!(mineral_pattern(27, 54, 67, 0), Some(33));
        assert_eq!(mineral_pattern(102, 51, 69, 0), Some(105));
        assert_eq!(mineral_pattern(104, 51, 70, 0), Some(108));
        assert_eq!(mineral_pattern(113, 52, 70, 0), Some(106));
        assert_eq!(mineral_pattern(102, 51, 69, 1), Some(115));
        assert_eq!(mineral_pattern(102, 51, 69, 4), Some(121));
        assert_eq!(mineral_pattern(127, 51, 69, 4), Some(146));
        assert_eq!(mineral_pattern(147, 51, 69, 4), Some(166));
        assert_eq!(mineral_pattern(27, 51, 69, 4), None);
        assert_eq!(mineral_pattern(122, 51, 69, 0), None);
    }

    #[test]
    fn theater_yes_prefers_theater_ext_undeclared_prefers_shp() {
        let root = temp_root("shp-prio");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &solid_pal());
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        let px = [1u8; 16];
        let shp = raw_shp(4, 4, &[&px, &px]);
        // Both extensions present for THEATORE / PLAINORE.
        write_bytes(&root.join("theatore.tem"), &shp);
        write_bytes(&root.join("theatore.shp"), &shp);
        write_bytes(&root.join("plainore.tem"), &shp);
        write_bytes(&root.join("plainore.shp"), &shp);
        // Only theater file for FALLBACKORE.
        write_bytes(&root.join("fallbackore.tem"), &shp);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let theater = resolve_theater("temperate", "ra2").unwrap();

        let mut yes = bare_art();
        yes.image = "THEATORE".into();
        yes.theater = true;
        assert_eq!(
            resolve_shp(&lib, &yes, &theater).as_deref(),
            Some("theatore.tem")
        );

        let mut no = bare_art();
        no.image = "PLAINORE".into();
        no.theater = false;
        assert_eq!(
            resolve_shp(&lib, &no, &theater).as_deref(),
            Some("plainore.shp")
        );

        let mut only_tem = bare_art();
        only_tem.image = "FALLBACKORE".into();
        only_tem.theater = false;
        assert_eq!(
            resolve_shp(&lib, &only_tem, &theater).as_deref(),
            Some("fallbackore.tem"),
            "undeclared keeps theater-ext compat fallback"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tiberium_pattern_remaps_by_cell_keeps_data_frame() {
        let root = temp_root("ore-pattern");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );

        let mut rules = String::from("[OverlayTypes]\n");
        for i in 0..40 {
            if (27..=38).contains(&i) {
                rules.push_str(&format!("{i}=GEM{i}\n"));
            } else {
                rules.push_str(&format!("{i}=OV{i}\n"));
            }
        }
        for i in 27..=38 {
            rules.push_str(&format!("[GEM{i}]\nImage=GEM{i}\nTiberium=yes\n"));
        }
        write_bytes(&root.join("rules.ini"), rules.as_bytes());

        // Shadow=no keeps both SHP frames as body (ore path already uses
        // shadow_hint=0; avoid accidental half-sheet shadow split).
        let mut art = String::new();
        for i in 27..=38 {
            art.push_str(&format!("[GEM{i}]\nImage=GEM{i}\nTheater=yes\nShadow=no\n"));
        }
        write_bytes(&root.join("art.ini"), art.as_bytes());

        // Two recognizable body frames per pattern: index 0 is transparent;
        // frame0 marks variant slot, frame1 marks variant+8 (mod 16).
        // Expected: gem33 → slots 6 / 14; gem27 → slots 0 / 8.
        for i in 27..=38 {
            let mark = (i as usize - 27).min(15);
            let mut frame0 = [0u8; 16];
            let mut frame1 = [0u8; 16];
            frame0[mark] = 1;
            frame1[(mark + 8) % 16] = 1;
            let file = raw_shp(4, 4, &[&frame0, &frame1]);
            write_bytes(&root.join(format!("gem{i}.tem")), &file);
        }

        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![
                    // Same original id 27; pattern ids differ by cell (36 vs 31).
                    Overlay {
                        rx: 0,
                        ry: 0,
                        id: 27,
                        data: 1,
                    },
                    Overlay {
                        rx: 2,
                        ry: 3,
                        id: 27,
                        data: 1,
                    },
                    // Same cell (2,3), id 30 → same Cruentus pattern 33; data=1
                    // reuses the same cached body frame as id 27 above.
                    Overlay {
                        rx: 2,
                        ry: 3,
                        id: 30,
                        data: 1,
                    },
                    // Same variant 31, data=0 → different body frame index.
                    Overlay {
                        rx: 2,
                        ry: 3,
                        id: 30,
                        data: 0,
                    },
                ],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let mut decor = Decor::load(&lib, "ra2", &land, &Ini::default());
        assert_eq!(decor.items.len(), 4);

        let bodies_at = |rx: i32, ry: i32| -> Vec<usize> {
            decor
                .items
                .iter()
                .filter(|i| i.cell_rx == rx && i.cell_ry == ry && i.ore)
                .map(|i| i.body)
                .collect()
        };
        let a = bodies_at(0, 0);
        let b = bodies_at(2, 3);
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 3);
        // body is a per-frame cache index, not a file id.
        // (0,0)→27 data=1 and (2,3)→33 data=1 use different pattern frames.
        assert_ne!(a[0], b[0]);
        // Same cell, ids 27/30 both remap to pattern 33 with data=1 → same frame.
        assert_eq!(b[0], b[1]);
        // data=0 keeps the same variant SHP but a distinct frame index.
        assert_ne!(b[0], b[2]);

        let overlay_green = rgba8(0, 63, 0);
        let opaque_slots = |body: usize| -> Vec<(usize, [u8; 4])> {
            decor.frames[body]
                .pixels
                .chunks_exact(4)
                .enumerate()
                .filter_map(|(i, p)| {
                    if p[3] == 0 {
                        None
                    } else {
                        Some((i, [p[0], p[1], p[2], p[3]]))
                    }
                })
                .collect()
        };
        // Pattern 27 / data=1 → opaque only at slot 8 (not shadow cover).
        let pix27 = opaque_slots(a[0]);
        assert_eq!(pix27, vec![(8, overlay_green)]);
        // Pattern 33 / data=1 → opaque only at slot 14.
        let pix33_d1 = opaque_slots(b[0]);
        assert_eq!(pix33_d1, vec![(14, overlay_green)]);
        assert_eq!(opaque_slots(b[1]), pix33_d1);
        // Pattern 33 / data=0 → opaque only at slot 6.
        let pix33_d0 = opaque_slots(b[2]);
        assert_eq!(pix33_d0, vec![(6, overlay_green)]);
        assert_ne!(pix27, pix33_d1);
        assert_ne!(pix33_d0, pix33_d1);
        decor.apply_mineral_update(3, 2, Some(38), Some(1));
        assert_eq!(decor.items.len(), 5);
        assert_eq!(decor.items[4].body, b[0]);
        assert!(decor.buckets[&bucket_key(3, 2)].contains(&4));
        decor.apply_mineral_update(3, 2, None, None);
        assert!(decor.items[4].ore_gone);
        decor.apply_mineral_update(3, 2, Some(27), Some(0));
        assert_eq!(decor.items.len(), 5);
        assert!(!decor.items[4].ore_gone);
        assert_eq!(decor.items[4].body, b[2]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_pattern_art_falls_back_to_original() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 3,
                    ry: 3,
                    id: 27,
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        // Pattern id 36 has no SHP in fixture_lib → must keep CRUENTUS.
        let decor = Decor::load(&lib, "ra2", &land, &Ini::default());
        assert_eq!(decor.items.len(), 1);
        assert!(decor.items[0].ore);
        assert!(!decor.frames.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_ore_update_swaps_pixels_none_hides_keeps_neighbors() {
        let root = temp_root("ore-update");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );

        let mut rules = String::from("[OverlayTypes]\n");
        for i in 0..40 {
            if i == 27 {
                rules.push_str("27=CRUENTUS\n");
            } else {
                rules.push_str(&format!("{i}=OV{i}\n"));
            }
        }
        rules.push_str("[CRUENTUS]\nImage=CRUENTUS\nTiberium=yes\n");
        rules.push_str("[TREE01]\nImage=TREE01\n");
        write_bytes(&root.join("rules.ini"), rules.as_bytes());
        write_bytes(
            &root.join("art.ini"),
            b"[CRUENTUS]\nImage=CRUENTUS\nTheater=yes\nShadow=no\n\
[TREE01]\nImage=TREE01\nTheater=yes\nShadow=no\n",
        );

        // 12 body frames; frame n paints only slot n (unique pixel fingerprint).
        let mut frames: Vec<[u8; 16]> = Vec::new();
        let mut frame_refs: Vec<&[u8]> = Vec::new();
        for i in 0..12 {
            let mut px = [0u8; 16];
            px[i] = 1;
            frames.push(px);
        }
        for px in &frames {
            frame_refs.push(px.as_slice());
        }
        let ore_shp = raw_shp(4, 4, &frame_refs);
        write_bytes(&root.join("cruentus.tem"), &ore_shp);
        // Distinct tree mark at slot 15 so same-cell tree stays visible after ore None.
        let mut tree_px = [0u8; 16];
        tree_px[15] = 1;
        write_bytes(
            &root.join("tree01.tem"),
            &raw_shp(4, 4, &[&tree_px, &tree_px]),
        );

        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![
                    Overlay {
                        rx: 0,
                        ry: 0,
                        id: 27,
                        data: 5,
                    },
                    Overlay {
                        rx: 1,
                        ry: 0,
                        id: 27,
                        data: 7,
                    },
                ],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        // Tree shares (0,0) with ore — update must not clear it.
        let map_ini = Ini::parse(b"[Terrain]\n0=TREE01\n").expect("ini");
        let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.iter().filter(|i| i.ore).count(), 2);
        assert!(
            decor
                .items
                .iter()
                .any(|i| !i.ore && i.cell_rx == 0 && i.cell_ry == 0)
        );
        // Shared sheet prewarms 0..=11 once for both cells.
        assert_eq!(decor.ore_sheets.len(), 1);
        assert_eq!(decor.ore_sheets[0].len(), 12);

        let overlay_green = rgba8(0, 63, 0);
        let opaque_slots = |decor: &Decor, body: usize| -> Vec<(usize, [u8; 4])> {
            decor.frames[body]
                .pixels
                .chunks_exact(4)
                .enumerate()
                .filter_map(|(i, p)| {
                    if p[3] == 0 {
                        None
                    } else {
                        Some((i, [p[0], p[1], p[2], p[3]]))
                    }
                })
                .collect()
        };
        fn ore_at(decor: &Decor, rx: i32, ry: i32) -> &DrawItem {
            decor
                .items
                .iter()
                .find(|i| i.ore && i.cell_rx == rx && i.cell_ry == ry)
                .expect("ore")
        }

        assert_eq!(
            opaque_slots(&decor, ore_at(&decor, 0, 0).body),
            vec![(5, overlay_green)]
        );
        assert_eq!(
            opaque_slots(&decor, ore_at(&decor, 1, 0).body),
            vec![(7, overlay_green)]
        );

        let neighbor_body_before = ore_at(&decor, 1, 0).body;
        let tree_body_before = decor
            .items
            .iter()
            .find(|i| !i.ore && i.cell_rx == 0 && i.cell_ry == 0)
            .expect("tree")
            .body;

        decor.apply_mineral_update(0, 0, None, Some(3));
        assert!(!ore_at(&decor, 0, 0).ore_gone);
        assert_eq!(
            opaque_slots(&decor, ore_at(&decor, 0, 0).body),
            vec![(3, overlay_green)]
        );
        assert_eq!(ore_at(&decor, 1, 0).body, neighbor_body_before);
        assert_eq!(
            decor
                .items
                .iter()
                .find(|i| !i.ore && i.cell_rx == 0 && i.cell_ry == 0)
                .expect("tree")
                .body,
            tree_body_before
        );

        // Some(0) must remain drawable.
        decor.apply_mineral_update(0, 0, None, Some(0));
        assert!(!ore_at(&decor, 0, 0).ore_gone);
        assert_eq!(
            opaque_slots(&decor, ore_at(&decor, 0, 0).body),
            vec![(0, overlay_green)]
        );

        let bg = [9, 9, 9, 255];
        let mut c = Canvas::new();
        c.clear(bg);
        let cam = land.world(0, 0);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
        assert!(
            c.pixels.chunks_exact(4).any(|p| p == overlay_green),
            "Some(0) must still blit ore"
        );

        decor.apply_mineral_update(0, 0, None, None);
        assert!(ore_at(&decor, 0, 0).ore_gone);
        assert!(!ore_at(&decor, 1, 0).ore_gone);

        c.clear(bg);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
        // Tree (iso red) remains on the cleared ore cell; neighbor ore untouched.
        let tree_red = rgba8(63, 0, 0);
        assert!(
            c.pixels.chunks_exact(4).any(|p| p == tree_red),
            "same-cell tree must remain after ore None"
        );
        assert_eq!(
            opaque_slots(&decor, ore_at(&decor, 1, 0).body),
            vec![(7, overlay_green)]
        );

        // Neighbor still draws when camera is on its cell.
        c.clear(bg);
        let cam1 = land.world(1, 0);
        decor.draw(&mut c, &land, cam1, &state_depleted(vec![]));
        assert!(
            c.pixels.chunks_exact(4).any(|p| p == overlay_green),
            "neighbor ore must keep drawing"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_ore_update_clamps_past_sheet_and_ignores_non_ore_cells() {
        let (root, lib) = fixture_lib();
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![Overlay {
                    rx: 2,
                    ry: 2,
                    id: 27,
                    data: 0,
                }],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let map_ini = Ini::parse(b"[Terrain]\n3003=TREE01\n").expect("ini");
        let mut decor = Decor::load(&lib, "ra2", &land, &map_ini);
        let tree_body = decor
            .items
            .iter()
            .find(|i| !i.ore && i.cell_rx == 3 && i.cell_ry == 3)
            .expect("tree")
            .body;
        let ore_body = decor.items.iter().find(|i| i.ore).expect("ore").body;
        // Fixture SHP has 2 body frames → sheet length 2; out-of-range clamps.
        decor.apply_mineral_update(2, 2, None, Some(200));
        let ore = decor.items.iter().find(|i| i.ore).expect("ore");
        assert!(!ore.ore_gone);
        assert_ne!(ore.body, ore_body);
        assert_eq!(decor.ore_sheets.first().map(|s| s.len()), Some(2));
        // Non-ore cell update is a no-op.
        decor.apply_mineral_update(3, 3, None, None);
        assert_eq!(
            decor
                .items
                .iter()
                .find(|i| !i.ore && i.cell_rx == 3 && i.cell_ry == 3)
                .expect("tree")
                .body,
            tree_body
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn fixture_lib_with_lights() -> (PathBuf, Library) {
        let (root, _) = fixture_lib();
        // Rebuild library after appending light rules / art / SHP.
        let mut rules = fs::read_to_string(root.join("rules.ini")).unwrap();
        rules.push_str(
            "[BuildingTypes]\n0=GALITE\n1=POSLAMP\n2=NEGLAMP\n3=INVISLIT\n4=MAPLIT\n\
[GALITE]\nImage=GALITE\nInvisibleInGame=yes\nLightVisibility=5000\n\
LightIntensity=0.05\nLightRedTint=1\nLightGreenTint=1\nLightBlueTint=1\n\
[POSLAMP]\nImage=CABHUT\nLightVisibility=512\nLightIntensity=0.2\n\
LightRedTint=1\nLightGreenTint=0.5\nLightBlueTint=0.25\n\
[NEGLAMP]\nImage=CABHUT\nLightVisibility=512\nLightIntensity=-0.2\n\
LightRedTint=1\nLightGreenTint=1\nLightBlueTint=1\n\
[INVISLIT]\nImage=CABHUT\nInvisibleInGame=yes\nLightVisibility=512\n\
LightIntensity=0.15\n\
[MAPLIT]\nImage=GALITE\nInvisibleInGame=yes\nLightVisibility=256\n\
LightIntensity=0.01\nLightRedTint=1\nLightGreenTint=1\nLightBlueTint=1\n",
        );
        write_bytes(&root.join("rules.ini"), rules.as_bytes());
        let mut art = fs::read_to_string(root.join("art.ini")).unwrap();
        art.push_str(
            "[GALITE]\nImage=GALITE\nFoundation=1x1\n\
[POSLAMP]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[NEGLAMP]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[INVISLIT]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[MAPLIT]\nImage=GALITE\nFoundation=1x1\n",
        );
        write_bytes(&root.join("art.ini"), art.as_bytes());
        let shp = raw_shp(4, 4, &[&[1u8; 16], &[1u8; 16]]);
        write_bytes(&root.join("galite.shp"), &shp);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    fn pixel_at(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * c.w + x as usize) * 4;
        [
            c.pixels[i],
            c.pixels[i + 1],
            c.pixels[i + 2],
            c.pixels[i + 3],
        ]
    }

    #[test]
    fn map_override_changes_light_intensity_and_tint() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let base = Ini::parse(b"[Structures]\n0=Neutral,MAPLIT,256,2,2,0\n").expect("ini");
        let over = Ini::parse(
            b"[MAPLIT]\nLightIntensity=0.4\nLightRedTint=2\nLightGreenTint=0\nLightBlueTint=0\n\
[Structures]\n0=Neutral,MAPLIT,256,2,2,0\n",
        )
        .expect("ini");
        let decor_base = Decor::load(&lib, "ra2", &land, &base);
        let decor_over = Decor::load(&lib, "ra2", &land, &over);
        assert_eq!(decor_base.lamps.items.len(), 1);
        assert_eq!(decor_over.lamps.items.len(), 1);
        let tb = decor_base.lamps.items[0].tex;
        let to = decor_over.lamps.items[0].tex;
        // Override intensity/tint must bake a different cached sheet (BuildingTypes
        // may have pre-warmed the base colour — compare the placed lamp's sheet).
        assert_ne!(
            decor_base.lamps.textures[tb].pixels,
            decor_over.lamps.textures[to].pixels
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn positive_and_negative_lamps_brighten_or_darken() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let pos = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,256,1,1,0\n").expect("ini");
        let neg = Ini::parse(b"[Structures]\n0=Neutral,NEGLAMP,256,1,1,0\n").expect("ini");
        let decor_pos = Decor::load(&lib, "ra2", &land, &pos);
        let decor_neg = Decor::load(&lib, "ra2", &land, &neg);
        assert_eq!(decor_pos.lamps.items.len(), 1);
        assert!(decor_pos.lamps.items[0].positive);
        assert_eq!(decor_neg.lamps.items.len(), 1);
        assert!(!decor_neg.lamps.items[0].positive);

        let cam = land.world(1, 1);
        let bg = [80u8, 80, 80, 255];
        let mut c = Canvas::new();
        c.clear(bg);
        decor_pos.draw_lights(&mut c, &land, cam, None);
        let (wx, wy) = {
            let (a, b) = land.world(1, 1);
            (a - cam.0 + ORIGIN_X, b - cam.1 + ORIGIN_Y)
        };
        let lit = pixel_at(&c, wx, wy);
        assert!(lit[0] > bg[0] || lit[1] > bg[1] || lit[2] > bg[2]);

        c.clear(bg);
        decor_neg.draw_lights(&mut c, &land, cam, None);
        let dim = pixel_at(&c, wx, wy);
        assert!(dim[0] < bg[0] || dim[1] < bg[1] || dim[2] < bg[2]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn light_radius_reaches_near_cell_not_far() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        // Visibility 512 leptons = 2 cells half-extent.
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.lamps.items[0].visibility, 512.0);
        let cam = land.world(2, 2);
        let bg = [60u8, 60, 60, 255];
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(&mut c, &land, cam, None);
        let near = {
            let (wx, wy) = land.world(2, 2);
            pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y)
        };
        assert!(near != bg, "center must receive light");
        // Three cells east is outside a ±2-cell (512 lepton) square, still on-screen.
        let far = {
            let (wx, wy) = land.world(5, 2);
            pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y)
        };
        assert_eq!(far, bg, "cell outside lamp radius must stay unlit");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lights_outside_viewport_do_not_paint() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        let mut c = Canvas::new();
        let bg = [55u8, 55, 55, 255];
        c.clear(bg);
        let before = c.pixels.clone();
        // Camera centered far away — lamp AABB misses the 1112×960 view.
        let cam = land.world(80, 80);
        decor.draw_lights(&mut c, &land, cam, None);
        assert_eq!(
            c.pixels, before,
            "off-screen lamp must leave canvas unchanged"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn galite_and_invisible_lights_have_no_model_pixels() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(
            b"[Structures]\n0=Neutral,GALITE,256,3,3,0\n1=Neutral,INVISLIT,256,4,4,0\n\
2=Americans,GALITE,256,5,5,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        // Three lamps (all Structures), zero body items (pure / invisible).
        assert_eq!(decor.lamps.items.len(), 3);
        assert!(decor.items.is_empty());
        assert!(decor.frames.is_empty());

        let mut c = Canvas::new();
        let bg = [40u8, 40, 40, 255];
        c.clear(bg);
        let cam = land.world(3, 3);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
        // Fixture body color is unit-palette blue (0,0,252) — must not appear.
        let body_blue = rgba8(0, 0, 63);
        assert!(
            c.pixels.chunks_exact(4).all(|p| {
                let pix = [p[0], p[1], p[2], p[3]];
                pix != body_blue
            }),
            "pure/invisible lamps must not blit structure SHP pixels"
        );
        // Light still modulates the clear color near the post.
        let (wx, wy) = land.world(3, 3);
        let lit = pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y);
        assert_ne!(lit, bg);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draw_lights_runs_when_items_empty() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,GALITE,256,1,1,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(decor.items.is_empty());
        assert_eq!(decor.lamps.items.len(), 1);
        let mut c = Canvas::new();
        let bg = [70u8, 70, 70, 255];
        c.clear(bg);
        let cam = land.world(1, 1);
        decor.draw(&mut c, &land, cam, &state_depleted(vec![]));
        assert!(c.pixels.chunks_exact(4).any(|p| p != [70, 70, 70, 255]));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn site_size_skips_static_model_keeps_other_decor_and_lamps() {
        let (root, lib) = fixture_lib_with_lights();
        let mut land = bare_land("TEMPERATE", vec![]);
        // Synthetic map: entityized hut at (4,5), plain hut at (7,7), tree, glowing hut.
        land.mark_site(4, 5, 1, 1);
        let map_ini = Ini::parse(
            b"[Terrain]\n5005=TREE01\n\
[Structures]\n0=Neutral,CABHUT,256,4,5,0\n1=Neutral,CABHUT,256,7,7,0\n\
2=Neutral,POSLAMP,256,2,2,0\n3=Neutral,GALITE,256,3,3,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            !decor.items.iter().any(|i| i.cell_rx == 4 && i.cell_ry == 5),
            "site_size anchor must not keep a static building ghost"
        );
        assert!(
            decor
                .items
                .iter()
                .any(|i| !i.ore && i.cell_rx == 7 && i.cell_ry == 7),
            "unmarked neutral hut must still draw"
        );
        assert!(
            decor
                .items
                .iter()
                .any(|i| !i.ore && i.cell_rx == 5 && i.cell_ry == 5),
            "terrain tree must not be dropped"
        );
        // Visible glowing building keeps its SHP body; pure GALITE does not.
        assert!(
            decor.items.iter().any(|i| i.cell_rx == 2 && i.cell_ry == 2),
            "visible lit building must keep its entity art"
        );
        assert!(
            !decor.items.iter().any(|i| i.cell_rx == 3 && i.cell_ry == 3),
            "pure light post must stay model-less"
        );
        assert_eq!(decor.lamps.items.len(), 2, "POSLAMP + GALITE lamps");
        // mark_site must not be treated as path / surface mutation by decor.
        assert_eq!(land.site_size(4, 5), Some((1, 1)));
        assert_eq!(land.site_size(7, 7), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn site_size_lit_building_lamp_follows_live_unit() {
        let (root, lib) = fixture_lib_with_lights();
        let mut land = bare_land("TEMPERATE", vec![]);
        land.mark_site(2, 2, 1, 1);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            decor.lamps.items.is_empty(),
            "entityized lit building must not keep a static orphan lamp"
        );
        assert!(
            decor.items.is_empty(),
            "entityized lit building must not leave a static SHP double"
        );
        assert!(
            decor.lamp_recipes.contains_key("poslamp"),
            "recipe must stay for live sync"
        );

        let cam = land.world(2, 2);
        let bg = [90u8, 90, 90, 255];
        let alive = state_with_units(vec![base_unit(1, 2, 2, 800, "POSLAMP")]);
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(&mut c, &land, cam, Some(&alive));
        let (wx, wy) = land.world(2, 2);
        let lit = pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y);
        assert_ne!(lit, bg, "living building must light its foundation center");

        // Destroy / sell: unit gone → glow must disappear (no static leftover).
        c.clear(bg);
        decor.draw_lights(&mut c, &land, cam, Some(&state_depleted(vec![])));
        let gone = pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y);
        assert_eq!(gone, bg, "destroyed / sold building must drop its lamp");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn live_build_adds_lamp_without_touching_independent_posts() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        // Independent GALITE stays static; POSLAMP only appears when a unit lives.
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,GALITE,256,1,1,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(
            decor.lamps.items.len(),
            1,
            "independent post stays map-static"
        );
        assert!(decor.lamp_recipes.contains_key("poslamp"));

        let cam = land.world(4, 4);
        let bg = [70u8, 70, 70, 255];
        // Measure the independent post first. Its light also reaches (4,4).
        let mut before = Canvas::new();
        before.clear(bg);
        decor.draw_lights(&mut before, &land, cam, None);
        let post = pixel_at(&before, ORIGIN_X, ORIGIN_Y);
        assert_ne!(post, bg);
        // Mid-game place at (4,4): recipe from BuildingTypes, no rules rescan / new sheet.
        let sheets = decor.lamps.textures.len();
        let built = state_with_units(vec![base_unit(9, 4, 4, 800, "POSLAMP")]);
        let mut after = Canvas::new();
        after.clear(bg);
        decor.draw_lights(&mut after, &land, cam, Some(&built));
        assert_eq!(
            decor.lamps.textures.len(),
            sheets,
            "live sync must not rebuild lamp sheets"
        );
        let (wx, wy) = land.world(4, 4);
        let lit = pixel_at(&after, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y);
        assert_ne!(lit, post, "newly built building must add light");
        // Same fingerprint must not grow the live list twice.
        decor.draw_lights(&mut after, &land, cam, Some(&built));
        assert_eq!(decor.live_lamps.borrow().items.len(), 1);

        // hp<=0 (wreck) drops the live lamp; independent GALITE still paints elsewhere.
        let wrecked = state_with_units(vec![base_unit(9, 4, 4, 0, "POSLAMP")]);
        let mut dead = Canvas::new();
        dead.clear(bg);
        decor.draw_lights(&mut dead, &land, cam, Some(&wrecked));
        let cold = pixel_at(&dead, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y);
        assert_eq!(cold, post, "zero-hp building must not keep its lamp");
        assert_eq!(before.pixels, dead.pixels);
        assert_eq!(
            decor.live_lamps.borrow().items.len(),
            0,
            "wreck must clear the live list"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn player_map_structure_skips_static_lamp_uses_live() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        // Non-neutral lit building is a battle unit — no static orphan.
        let map_ini = Ini::parse(b"[Structures]\n0=Americans,POSLAMP,256,3,3,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            decor.lamps.items.is_empty(),
            "player structure lamp must not be baked as permanent decor"
        );
        let cam = land.world(3, 3);
        let bg = [65u8, 65, 65, 255];
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(
            &mut c,
            &land,
            cam,
            Some(&state_with_units(vec![base_unit(2, 3, 3, 500, "POSLAMP")])),
        );
        let (wx, wy) = land.world(3, 3);
        assert_ne!(
            pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y),
            bg
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn huge_visibility_clips_to_view_and_spares_hud_strip() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        // Oversized LightVisibility via map override — must not overflow or paint HUD.
        let map_ini = Ini::parse(
            b"[POSLAMP]\nLightVisibility=2147483647\n\
[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.lamps.items.len(), 1);
        assert_eq!(decor.lamps.items[0].visibility, 2_147_483_647.0);

        let mut c = Canvas::new();
        let bg = [45u8, 45, 45, 255];
        let hud = [9u8, 8, 7, 255];
        c.clear(bg);
        // HUD strip is x >= VIEW_W (1112) on the 1280-wide canvas.
        for y in 0..960 {
            for x in 1112..1280 {
                let i = (y * c.w + x) * 4;
                c.pixels[i..i + 4].copy_from_slice(&hud);
            }
        }
        let cam = land.world(2, 2);
        decor.draw_lights(&mut c, &land, cam, None);
        for y in 0i32..960 {
            for x in 1112i32..1280 {
                assert_eq!(pixel_at(&c, x, y), hud, "HUD strip must stay untouched");
            }
        }
        let (wx, wy) = land.world(2, 2);
        let lit = pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y);
        assert_ne!(lit, bg, "center inside view still receives light");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn distant_small_lamp_does_not_scan_paint() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        let mut c = Canvas::new();
        let bg = [33u8, 33, 33, 255];
        c.clear(bg);
        let before = c.pixels.clone();
        // Camera far from the lamp; finite 512-lepton AABB must miss the view.
        let cam = land.world(90, 90);
        decor.draw_lights(&mut c, &land, cam, None);
        assert_eq!(c.pixels, before);
        let _ = fs::remove_dir_all(&root);
    }

    /// Neutral flagpole-style art: static body + ActiveAnim sheet with independent
    /// NewTheater swap, Rate timing, X/Y anchor, and AnimPalette.
    fn fixture_lib_with_loop_anims() -> (PathBuf, Library) {
        let root = temp_root("decor-anims");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(&root.join("anim.pal"), &rgb_pal(63, 63, 0));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        write_bytes(
            &root.join("rules.ini"),
            b"[CAPOLE]\nImage=CAPOLE\n\
[CAWAVE]\nImage=CAWAVE\n\
[CAGLOW]\nImage=CAGLOW\n\
[CAMISS]\nImage=CAMISS\n\
[GAPOLE]\nImage=GAPOLE\n\
",
        );
        // CAPOLE body: NewTheater=no — only cabody.shp (no ct* swap file).
        // CAWAVE: NewTheater=yes — only ctwave.shp (temperate letter swap).
        // CAGLOW: AnimPalette + Rate=450 + ActiveAnimX/Y; plain caglow_a.shp.
        // CAMISS: ActiveAnim points at missing sheet — body must still load.
        // GAPOLE: second flagpole family with own ActiveAnim (no name special-case).
        write_bytes(
            &root.join("art.ini"),
            b"[CAPOLE]\nImage=CAPOLE\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=CAWAVE\nActiveAnimX=0\nActiveAnimY=0\n\
[CAWAVE]\nImage=CAWAVE\nNewTheater=yes\nLoopEnd=4\nLoopCount=-1\nRate=900\nShadow=no\n\
[CAGLOW]\nImage=CAGLOW\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=CAGLOW_A\nActiveAnimX=3\nActiveAnimY=-5\n\
[CAGLOW_A]\nImage=CAGLOW_A\nNewTheater=no\nLoopEnd=2\nLoopCount=-1\nRate=450\n\
AnimPalette=yes\nUseNormalLight=yes\nShadow=no\n\
[CAMISS]\nImage=CAMISS\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=CAMISS_A\n\
[CAMISS_A]\nImage=CAMISS_A\nNewTheater=yes\nLoopEnd=2\nRate=900\nShadow=no\n\
[GAPOLE]\nImage=GAPOLE\nFoundation=1x1\nNewTheater=no\nShadow=no\n\
ActiveAnim=GAPOLE_A\n\
[GAPOLE_A]\nImage=GAPOLE_A\nNewTheater=no\nLoopEnd=3\nLoopCount=-1\nRate=900\nShadow=no\n\
",
        );

        // Distinct body colours so tick swaps are observable: frame i lights slot i.
        // A transparent body edge leaves the waving pixels distinguishable.
        let mut rod = [0u8; 16];
        rod[14] = 1;
        let pole = raw_shp(4, 4, &[&rod]);
        write_bytes(&root.join("capole.shp"), &pole);
        write_bytes(&root.join("caglow.shp"), &pole);
        write_bytes(&root.join("camiss.shp"), &pole);
        write_bytes(&root.join("gapole.shp"), &pole);

        let mut wave_frames: Vec<[u8; 16]> = Vec::new();
        let mut wave_refs: Vec<&[u8]> = Vec::new();
        for i in 0..4 {
            let mut px = [0u8; 16];
            px[i] = 1;
            wave_frames.push(px);
        }
        for px in &wave_frames {
            wave_refs.push(px.as_slice());
        }
        // Temperate NewTheater swap of CAWAVE → ctwave.shp only (no cawave.shp).
        write_bytes(&root.join("ctwave.shp"), &raw_shp(4, 4, &wave_refs));

        let mut glow_frames: Vec<[u8; 16]> = Vec::new();
        let mut glow_refs: Vec<&[u8]> = Vec::new();
        for i in 0..2 {
            let mut px = [0u8; 16];
            px[i + 8] = 1;
            glow_frames.push(px);
        }
        for px in &glow_frames {
            glow_refs.push(px.as_slice());
        }
        write_bytes(&root.join("caglow_a.shp"), &raw_shp(4, 4, &glow_refs));

        let mut ga_frames: Vec<[u8; 16]> = Vec::new();
        let mut ga_refs: Vec<&[u8]> = Vec::new();
        for i in 0..3 {
            let mut px = [0u8; 16];
            px[i + 4] = 1;
            ga_frames.push(px);
        }
        for px in &ga_frames {
            ga_refs.push(px.as_slice());
        }
        write_bytes(&root.join("gapole_a.shp"), &raw_shp(4, 4, &ga_refs));

        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    #[test]
    fn mirage_map_list_loads_terrain_without_a_static_instance() {
        let (root, lib) = fixture_lib();
        let land = bare_land("TEMPERATE", vec![]);
        let map =
            Ini::parse(b"[General]\nDefaultMirageDisguises=TREE01, TREE01,MISSING\n").unwrap();
        let decor = Decor::load(&lib, "ra2", &land, &map);
        assert!(decor.items.is_empty());
        assert_eq!(decor.disguises.len(), 1);
        let sprite = &decor.disguises["TREE01"];
        assert!(sprite.body < decor.frames.len());
        let mut canvas = Canvas::new();
        let form = rera21_match::battle::TerrainImage {
            x: 2,
            y: 2,
            lift: 0,
            type_id: "TREE01",
        };
        assert!(decor.paint_disguise(&mut canvas, &land, Default::default(), form, (60, 50), 255));
        assert!(
            canvas
                .pixels
                .chunks_exact(4)
                .any(|pixel| pixel[..3] != [0; 3])
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn crate_lid_picks_the_body_without_its_padding_or_shadow() {
        let mut pixels = vec![0; 4 * 5 * 12];
        pixels[4 * 2 + 3] = 255;
        let image = Image::new(5, 12, pixels);
        let center = (100, 90);
        // The top row is already outside the 15-pixel ground diamond.
        assert!(crate_hit(&image, center, (100, 72)));
        assert!(!crate_hit(&image, center, (99, 72)));
        assert!(!crate_hit(&image, center, (97, 72)));
        assert!(!crate_hit(&image, center, (100, 84)));
        assert!(!crate_hit(&image, center, (100, 90)));
    }

    #[test]
    fn terrain_uses_integer_canvas_center_and_ore_spawner_lift() {
        assert_eq!(Anchor::terrain(false).top(100, 101), 50);
        assert_eq!(Anchor::terrain(false).top(100, 133), 34);
        assert_eq!(Anchor::terrain(true).top(100, 56), 56);
        assert_eq!(Anchor::Overlay.top(100, 60), 55);
        for height in [48, 60, 71] {
            assert_eq!(Anchor::CELL_OBJECT.top(100, height) + height / 2, 88);
        }
    }

    #[test]
    fn neutral_active_anim_loads_new_theater_sheet_not_body_flag() {
        let (root, lib) = fixture_lib_with_loop_anims();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAPOLE,256,3,3,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 1);
        let item = &decor.items[0];
        assert_eq!(item.anchor, Anchor::Foundation);
        assert_eq!(item.anims.len(), 1);
        assert_eq!(
            item.light,
            crate::lighting::Mode::Ambient,
            "neutral building samples Ambient"
        );
        let layer = &decor.anim_layers[item.anims[0]];
        assert_eq!(
            layer.bodies.len(),
            4,
            "LoopEnd=4 yields four playable frames"
        );
        assert_eq!(layer.interval(3), 1);
        assert!(!layer.normal_light);
        // Body NewTheater=no must still draw; anim NewTheater=yes resolved ctwave.
        assert!(item.body < decor.frames.len());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn active_anim_advances_by_battle_tick_rate() {
        let (root, lib) = fixture_lib_with_loop_anims();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAPOLE,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        let layer = &decor.anim_layers[decor.items[0].anims[0]];
        // The first step shows the first frame.
        for (tick, frame) in [(0, 0), (1, 0), (2, 1), (4, 3), (5, 0)] {
            assert_eq!(
                anim_rel_frame(layer.bodies.len(), layer.interval(3), false, -1, tick),
                frame
            );
        }
        // Two ticks per frame, and a zero delay that never advances.
        for (tick, frame) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 0)] {
            assert_eq!(anim_rel_frame(2, 2, false, -1, tick), frame);
        }
        assert_eq!(anim_rel_frame(2, 0, false, -1, 99), 0);

        let cam = land.world(2, 2);
        let mut c0 = Canvas::new();
        c0.clear([0, 0, 0, 255]);
        decor.draw(&mut c0, &land, cam, &state_at_tick(0, vec![]));
        let mut c1 = Canvas::new();
        c1.clear([0, 0, 0, 255]);
        decor.draw(&mut c1, &land, cam, &state_at_tick(2, vec![]));
        assert!(
            c0.pixels != c1.pixels,
            "tick must pick a different ActiveAnim frame"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn active_anim_anchor_and_anim_palette_are_independent() {
        let (root, lib) = fixture_lib_with_loop_anims();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAGLOW,256,4,4,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 1);
        let layer = &decor.anim_layers[decor.items[0].anims[0]];
        assert_eq!(layer.x, 3);
        assert_eq!(layer.y, -5);
        assert_eq!(layer.interval(3), 2);
        assert!(
            layer.normal_light,
            "UseNormalLight=yes must opt the layer out of building ambient"
        );
        // AnimPalette → yellow; body stays unit blue. Sample a non-zero anim pixel.
        let frame0 = &decor.frames[layer.bodies[0]];
        let yellow = frame0
            .pixels
            .chunks_exact(4)
            .find(|p| p[3] > 0)
            .map(|p| [p[0], p[1], p[2], p[3]]);
        assert_eq!(yellow, Some(rgba8(63, 63, 0)));
        let body = &decor.frames[decor.items[0].body];
        let blue = body
            .pixels
            .chunks_exact(4)
            .find(|p| p[3] > 0)
            .map(|p| [p[0], p[1], p[2], p[3]]);
        assert_eq!(blue, Some(rgba8(0, 0, 63)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_active_anim_keeps_body_other_poles_still_loop() {
        let (root, lib) = fixture_lib_with_loop_anims();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(
            b"[Structures]\n0=Neutral,CAMISS,256,1,1,0\n1=Neutral,GAPOLE,256,5,5,0\n\
2=Americans,CAPOLE,256,6,6,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        // Missing anim sheet: body only. Second pole: body + ActiveAnim.
        // Americans row skipped (live entity — no decor double).
        assert_eq!(decor.items.len(), 2);
        let miss = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 1 && i.cell_ry == 1)
            .expect("miss body");
        assert!(miss.anims.is_empty());
        // A missing loop must not shift the body from its foundation to an
        // unrelated overlay origin or discard its occluding pixels.
        assert_eq!(miss.anchor, Anchor::Foundation);
        assert!(decor.frames[miss.body].has_relief());
        let other = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 5 && i.cell_ry == 5)
            .expect("other pole");
        assert_eq!(other.anims.len(), 1);
        assert_eq!(other.anchor, miss.anchor);
        assert_eq!(decor.anim_layers[other.anims[0]].bodies.len(), 3);
        assert!(!decor.items.iter().any(|i| i.cell_rx == 6 && i.cell_ry == 6));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn site_bound_structure_skips_body_and_active_anim() {
        let (root, lib) = fixture_lib_with_loop_anims();
        let mut land = bare_land("TEMPERATE", vec![]);
        land.mark_site(3, 3, 1, 1);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CAPOLE,256,3,3,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            decor.items.is_empty() && decor.anim_layers.is_empty(),
            "entityized site must not keep a static pole or ActiveAnim ghost"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lone_active_anim_three_without_active_anim_still_loads() {
        let root = temp_root("decor-crane");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        write_bytes(&root.join("rules.ini"), b"[CRANE]\nImage=CRANE\n");
        write_bytes(
            &root.join("art.ini"),
            b"[CRANE]\nImage=CRANE\nFoundation=1x1\nShadow=no\n\
ActiveAnimThree=CRANE_C\nActiveAnimThreeX=2\nActiveAnimThreeY=-4\n\
[CRANE_C]\nImage=CRANE_C\nLoopEnd=2\nLoopCount=-1\nRate=900\nShadow=no\n",
        );
        let px = [1u8; 16];
        let px2 = {
            let mut p = [1u8; 16];
            p[0] = 0;
            p[1] = 1;
            p
        };
        write_bytes(&root.join("crane.shp"), &raw_shp(4, 4, &[&px]));
        write_bytes(&root.join("crane_c.shp"), &raw_shp(4, 4, &[&px, &px2]));
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,CRANE,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 1);
        assert_eq!(decor.items[0].anims.len(), 1);
        let layer = &decor.anim_layers[decor.items[0].anims[0]];
        assert_eq!(layer.x, 2);
        assert_eq!(layer.y, -4);
        assert_eq!(layer.bodies.len(), 2);
        assert!(!layer.normal_light, "unset UseNormalLight stays false");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_normal_light_property_overrides_inherited_lighting() {
        let root = temp_root("decor-normallight-no");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        write_bytes(
            &root.join("rules.ini"),
            b"[LAMPP]\nImage=LAMPP\n[GLOWP]\nImage=GLOWP\n",
        );
        write_bytes(
            &root.join("art.ini"),
            b"[LAMPP]\nImage=LAMPP\nFoundation=1x1\nShadow=no\n\
ActiveAnim=LAMPP_A\n\
[LAMPP_A]\nImage=LAMPP_A\nLoopEnd=1\nLoopCount=-1\nRate=900\n\
UseNormalLight=no\nShadow=no\n\
[GLOWP]\nImage=GLOWP\nFoundation=1x1\nShadow=no\n\
ActiveAnim=GLOWP_A\n\
[GLOWP_A]\nImage=GLOWP_A\nLoopEnd=1\nLoopCount=-1\nRate=900\n\
UseNormalLight=yes\nShadow=no\n",
        );
        let px = [1u8; 16];
        write_bytes(&root.join("lampp.shp"), &raw_shp(4, 4, &[&px]));
        write_bytes(&root.join("lampp_a.shp"), &raw_shp(4, 4, &[&px]));
        write_bytes(&root.join("glowp.shp"), &raw_shp(4, 4, &[&px]));
        write_bytes(&root.join("glowp_a.shp"), &raw_shp(4, 4, &[&px]));
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini =
            Ini::parse(b"[Structures]\n0=Neutral,LAMPP,256,2,2,0\n1=Neutral,GLOWP,256,4,4,0\n")
                .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.items.len(), 2);
        let lamp = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 2 && i.cell_ry == 2)
            .expect("lamp");
        let glow = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 4 && i.cell_ry == 4)
            .expect("glow");
        assert!(
            !decor.anim_layers[lamp.anims[0]].normal_light,
            "explicit UseNormalLight=no keeps building ambient"
        );
        assert!(
            decor.anim_layers[glow.anims[0]].normal_light,
            "UseNormalLight=yes still opts out"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn decor_light_modes_match_object_art_rules() {
        use crate::lighting::Mode;

        let (root, lib) = fixture_lib();
        // Gem (Tiberium), wall, tree, ore-tree, neutral hut.
        let land = bare_land("TEMPERATE", vec![(2, 2, 27, 0), (3, 3, 10, 0)]);
        let map_ini = Ini::parse(
            b"[Terrain]\n4004=TREE01\n5005=ORETREE\n\
[Structures]\n0=Neutral,CABHUT,256,6,6,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);

        let mode_at = |rx: i32, ry: i32| {
            decor
                .items
                .iter()
                .find(|i| i.cell_rx == rx && i.cell_ry == ry)
                .map(|i| i.light)
        };
        assert_eq!(mode_at(2, 2), Some(Mode::None), "Tiberium gem → None");
        assert_eq!(mode_at(3, 3), Some(Mode::Ambient), "wall → Ambient");
        assert_eq!(mode_at(4, 4), Some(Mode::Full), "terrain tree → Full");
        assert_eq!(
            mode_at(5, 5),
            Some(Mode::None),
            "SpawnsTiberium tree → None"
        );
        assert_eq!(mode_at(6, 6), Some(Mode::Ambient), "building → Ambient");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draw_keeps_lamps_while_draw_lit_is_sprite_only() {
        // draw still paints the independent lamp layer; draw_lit must not
        // (FrameLight must not double-tint additive glow).
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,GALITE,256,3,3,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(decor.items.is_empty(), "pure lamp has no SHP body");
        assert_eq!(decor.lamps.items.len(), 1);

        let cam = land.world(3, 3);
        let bg = [50u8, 50, 50, 255];
        let state = state_depleted(vec![]);

        let mut lit_only = Canvas::new();
        lit_only.clear(bg);
        decor.draw_lit(
            &mut lit_only,
            &land,
            cam,
            &state,
            crate::lighting::FrameLight::new(None),
        );
        assert!(
            lit_only
                .pixels
                .chunks_exact(4)
                .all(|p| p == [50, 50, 50, 255]),
            "draw_lit must leave the lamp layer for draw_lights"
        );

        let mut via_draw = Canvas::new();
        via_draw.clear(bg);
        decor.draw(&mut via_draw, &land, cam, &state);
        assert!(
            via_draw
                .pixels
                .chunks_exact(4)
                .any(|p| p != [50, 50, 50, 255]),
            "draw must still paint ground lamps when items are empty"
        );

        let mut lamps_only = Canvas::new();
        lamps_only.clear(bg);
        decor.draw_lights(&mut lamps_only, &land, cam, None);
        assert_eq!(
            via_draw.pixels, lamps_only.pixels,
            "empty-item draw must equal the independent lamp pass"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn map_zero_intensity_disables_prebake_without_structure() {
        // Map overlay LightIntensity=0 clears BuildingTypes bake even when no
        // Structure of that type is pre-placed (mid-game builds stay dark).
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(
            b"[POSLAMP]\nLightIntensity=0\n\
[Structures]\n0=Neutral,GALITE,256,1,1,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            !decor.lamp_recipes.contains_key("poslamp"),
            "map intensity 0 must drop the prebake recipe"
        );
        assert!(decor.lamp_recipes.contains_key("galite"));
        let cam = land.world(4, 4);
        let bg = [60u8, 60, 60, 255];
        let built = state_with_units(vec![base_unit(3, 4, 4, 800, "POSLAMP")]);
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(&mut c, &land, cam, Some(&built));
        // GALITE at (1,1) still reaches (4,4); compare against static-only pass.
        let mut static_only = Canvas::new();
        static_only.clear(bg);
        decor.draw_lights(&mut static_only, &land, cam, None);
        assert_eq!(
            c.pixels, static_only.pixels,
            "disabled recipe must not add a live lamp"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn map_structure_zero_intensity_clears_recipe_and_static_lamp() {
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(
            b"[POSLAMP]\nLightIntensity=0\n\
[Structures]\n0=Neutral,POSLAMP,256,2,2,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            !decor.lamp_recipes.contains_key("poslamp"),
            "placed structure with intensity 0 must remove the recipe"
        );
        assert!(
            decor.lamps.items.is_empty(),
            "disabled light must not place a static lamp"
        );
        let cam = land.world(2, 2);
        let bg = [55u8, 55, 55, 255];
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(
            &mut c,
            &land,
            cam,
            Some(&state_with_units(vec![base_unit(1, 2, 2, 800, "POSLAMP")])),
        );
        let (wx, wy) = land.world(2, 2);
        assert_eq!(
            pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y),
            bg,
            "live unit of a disabled type must stay dark"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mid_build_without_preplaced_peer_uses_map_merged_prebake() {
        // No Structure of POSLAMP on the map; BuildingTypes + map tint still bake.
        let (root, lib) = fixture_lib_with_lights();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(
            b"[POSLAMP]\nLightRedTint=2\nLightGreenTint=0\nLightBlueTint=0\n\
[Structures]\n0=Neutral,GALITE,256,1,1,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            decor.lamp_recipes.contains_key("poslamp"),
            "absent Structure must still keep BuildingTypes+map recipe"
        );
        let base = Ini::parse(b"[Structures]\n0=Neutral,GALITE,256,1,1,0\n").expect("ini");
        let decor_base = Decor::load(&lib, "ra2", &land, &base);
        let over_tex = decor.lamp_recipes["poslamp"].tex;
        let base_tex = decor_base.lamp_recipes["poslamp"].tex;
        assert_ne!(
            decor.lamps.textures[over_tex].pixels, decor_base.lamps.textures[base_tex].pixels,
            "map tint must merge into the prebake sheet"
        );
        let cam = land.world(5, 5);
        let bg = [70u8, 70, 70, 255];
        let built = state_with_units(vec![base_unit(8, 5, 5, 800, "POSLAMP")]);
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(&mut c, &land, cam, Some(&built));
        let (wx, wy) = land.world(5, 5);
        assert_ne!(
            pixel_at(&c, wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y),
            bg,
            "mid-game build without a pre-placed peer must still light"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn engineer_repair_makes_a_missing_bridge_section_visible_and_occluding() {
        use rera21_match::battle::{NativeOpening, Request};
        let root = temp_root("decor-bridge-repair");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        let mut rules = String::from("[OverlayTypes]\n");
        for i in 0..24 {
            rules.push_str(&format!("{i}=OV{i}\n"));
        }
        rules.push_str("24=HIBRDG\n[HIBRDG]\nImage=HIBRDG\n");
        write_bytes(&root.join("rules.ini"), rules.as_bytes());
        write_bytes(
            &root.join("art.ini"),
            b"[HIBRDG]\nImage=HIBRDG\nTheater=yes\nShadow=no\n",
        );
        let px = [1u8; 16];
        write_bytes(&root.join("hibrdg.tem"), &raw_shp(4, 4, &[&px[..]; 9]));
        let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
        let land = bare_land(
            "TEMPERATE",
            vec![(3, 3, 24, 0), (4, 3, 24, 8), (6, 3, 24, 7), (7, 3, 24, 0)],
        );
        let req = serde_json::from_value(serde_json::json!({
            "profileId": "ra2", "width": 8, "height": 8, "blocked": [],
            "rules": {
                "InfantryTypes": [["0", "ENG"]], "VehicleTypes": [["0", "HTK"]],
                "BuildingTypes": [["0", "CABHUT"]],
                "ENG": [["Strength","100"],["Engineer","yes"],["Speed","4"],["Sight","5"]],
                "HTK": [["Strength","300"],["Speed","6"]],
                "CABHUT": [["Strength","800"],["BridgeRepairHut","yes"],["Repairable","yes"]]
            },
            "types": {"1":"ENG", "2":"HTK", "3":"CABHUT"},
            "owners": {"3":"Neutral"}, "foundations": {"3":[1,1]},
            "units": [
                {"id":1, "side":0, "kind":0, "x":0, "y":3, "hp":100},
                {"id":2, "side":1, "kind":1, "x":7, "y":7, "hp":300},
                {"id":3, "side":3, "kind":2, "x":1, "y":3, "hp":800}
            ]
        }))
        .unwrap();
        let mut session = BattleSession::new();
        let state = session.start_native(
            req,
            NativeOpening {
                playable: vec![true; 64],
                ground_levels: vec![0; 64],
                facings: &HashMap::new(),
                terrain: vec![],
                ramps: vec![],
                terrain_objects: vec![],
                smudges: vec![],
                bridges: vec![],
                overlays: land
                    .map
                    .overlays
                    .iter()
                    .map(|o| (o.rx, o.ry, o.id.into(), o.data))
                    .collect(),
            },
        );
        assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
        assert!(session.bridge_gaps().eq([(5, 3, 24, 0)]));
        let decor = Decor::load_with_session(&lib, "ra2", &land, &Ini::default(), Some(&session));
        let mut canvas = Canvas::new();
        let mut visible = |session: Option<&BattleSession>, state: &BattleResponse| {
            let cam = project_point(&land, 5.0, 3.0);
            let point = (ORIGIN_X, ORIGIN_Y + bridges::origin_y(24));
            let bg = [7, 7, 7, 255];
            canvas.clear(bg);
            let mut decks =
                decor.paint_items(&mut canvas, &land, cam, state, None, session, None, &[]);
            let covered = decks.paint_before(&mut canvas, i32::MAX, Some(point));
            assert_eq!(pixel_at(&canvas, point.0, point.1) != bg, covered);
            covered
        };
        assert!(!visible(None, &state));
        assert!(!visible(Some(&session), &state));
        let order = session
            .contextual_order(&[1], 3)
            .expect("engineer can repair the span");
        assert!(matches!(
            session.dispatch(order),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.drain_bridge_repairs().count(), 0);
        let state = session.dispatch(Request::Step {
            ticks: 1,
            selected: vec![],
        });
        assert_eq!(session.bridge_overlay(5, 3), Some((24, 0, true)));
        assert!(visible(Some(&session), &state));
        assert!(!visible(None, &state));
        let mut repairs = session.drain_bridge_repairs();
        let cue = repairs.next().expect("the repaired span emits one cue");
        assert_eq!(cue.hut, (1, 3));
        assert_eq!(cue.local_alert, Some((0, 3)));
        assert!(repairs.next().is_none());
        let mut hud = crate::hud::Hud::default();
        assert!(hud.bridge_repair_alert(cue));
        assert!(!hud.bridge_repair_alert(cue));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn high_bridge_samples_deck_elev_low_and_ground_do_not() {
        let root = temp_root("decor-bridge-light");
        write_ra2_mixes(&root);
        write_bytes(&root.join("isotem.pal"), &rgb_pal(63, 0, 0));
        write_bytes(&root.join("temperat.pal"), &rgb_pal(0, 63, 0));
        write_bytes(&root.join("unittem.pal"), &rgb_pal(0, 0, 63));
        write_bytes(
            &root.join("temperat.ini"),
            b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
        );
        // id 24 = high concrete, id 74 = low wood (extend OverlayTypes past fixture).
        let mut rules = String::from("[OverlayTypes]\n");
        for i in 0..80 {
            if i == 24 {
                rules.push_str("24=HIBRDG\n");
            } else if i == 74 {
                rules.push_str("74=LOBRDG\n");
            } else if i == 27 {
                rules.push_str("27=CRUENTUS\n");
            } else if i == 10 {
                rules.push_str("10=GAWALL\n");
            } else {
                rules.push_str(&format!("{i}=OV{i}\n"));
            }
        }
        rules.push_str("[HIBRDG]\nImage=HIBRDG\n[LOBRDG]\nImage=LOBRDG\n");
        rules.push_str("[CRUENTUS]\nImage=CRUENTUS\nTiberium=yes\n");
        rules.push_str("[GAWALL]\nImage=GAWALL\nWall=yes\n");
        write_bytes(&root.join("rules.ini"), rules.as_bytes());
        write_bytes(
            &root.join("art.ini"),
            b"[HIBRDG]\nImage=HIBRDG\nTheater=yes\nShadow=no\n\
[LOBRDG]\nImage=LOBRDG\nTheater=yes\nShadow=no\n\
[CRUENTUS]\nImage=CRUENTUS\nTheater=yes\n\
[GAWALL]\nImage=GAWALL\nTheater=yes\n",
        );
        let px = [1u8; 16];
        // Low bridge draws frame 1; high uses data (0) → need ≥2 frames on low sheet.
        let shp1 = raw_shp(4, 4, &[&px]);
        let shp2 = raw_shp(4, 4, &[&px, &px]);
        write_bytes(&root.join("hibrdg.tem"), &shp1);
        write_bytes(&root.join("lobrdg.tem"), &shp2);
        write_bytes(&root.join("cruentus.tem"), &shp1);
        write_bytes(&root.join("gawall.tem"), &shp1);
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let land = {
            let map = Map {
                width: 8,
                height: 8,
                theater: "TEMPERATE".into(),
                local: [0, 0, 8, 8],
                tiles: Vec::new(),
                waypoints: BTreeMap::new(),
                overlays: vec![
                    Overlay {
                        rx: 2,
                        ry: 2,
                        id: 24,
                        data: 0,
                    },
                    Overlay {
                        rx: 4,
                        ry: 4,
                        id: 74,
                        data: 1, // low-bridge pieces only draw when data == 1
                    },
                    Overlay {
                        rx: 3,
                        ry: 3,
                        id: 10,
                        data: 0,
                    },
                ],
            };
            Terrain::load(&lib, "ra2", map).expect("land")
        };
        let mut decor = Decor::load(&lib, "ra2", &land, &Ini::parse(b"").expect("ini"));
        let high = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 2 && i.cell_ry == 2)
            .expect("high bridge");
        let low = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 4 && i.cell_ry == 4)
            .expect("low bridge");
        let wall = decor
            .items
            .iter()
            .find(|i| i.cell_rx == 3 && i.cell_ry == 3)
            .expect("wall");
        assert_eq!(high.deck_elev, HIGH_BRIDGE_DECK_ELEV);
        assert_eq!(low.deck_elev, 0, "ordinary bridge stays at ground z");
        assert_eq!(wall.deck_elev, 0, "ground overlay stays at ground z");
        assert_eq!(
            item_light_z(&land, high),
            land.z_at(2, 2).saturating_add(HIGH_BRIDGE_DECK_ELEV)
        );
        assert_eq!(item_light_z(&land, low), land.z_at(4, 4));
        assert_eq!(item_light_z(&land, wall), land.z_at(3, 3));
        assert_eq!(high.light, crate::lighting::Mode::Full);
        assert_eq!(low.light, crate::lighting::Mode::Full);

        // ISO art is red, the ordinary overlay palette is green. Only the
        // high body waits for units travelling below it to be painted.
        let mut c = Canvas::new();
        let ground = [0, 0, 80, 255];
        c.clear(ground);
        let cam = land.world(2, 2);
        let mut decks = decor.paint_items(
            &mut c,
            &land,
            cam,
            &state_depleted(vec![]),
            None,
            None,
            None,
            &[],
        );
        let (sx, sy) = (ORIGIN_X, ORIGIN_Y - 16);
        let (lx, ly) = land.world(4, 4);
        assert_eq!(
            pixel_at(&c, ORIGIN_X + lx - cam.0, ORIGIN_Y + ly - cam.1),
            rgba8(63, 0, 0)
        );
        assert_eq!(pixel_at(&c, sx, sy), ground);
        assert!(!decks.paint_before(&mut c, ORIGIN_Y, Some((sx, sy))));
        let vehicle = Image::new(1, 1, vec![30, 60, 90, 255]);
        c.blit(&vehicle, sx, sy);
        assert!(decks.paint_before(&mut c, i32::MAX, Some((sx, sy))));
        assert_eq!(pixel_at(&c, sx, sy), rgba8(63, 0, 0));
        c.blit(&vehicle, sx, sy);
        assert!(!decks.paint_before(&mut c, i32::MAX, Some((sx, sy))));
        assert_eq!(pixel_at(&c, sx, sy), [30, 60, 90, 255]);

        // The depth plane counts its rows from the top of the opening view.
        decor.set_depth_origin(cam);
        for scroll in [0, 7, -13] {
            let cam = (cam.0, cam.1 + scroll);
            let state = state_depleted(vec![]);
            let decks = decor.paint_items(&mut c, &land, cam, &state, None, None, None, &[]);
            assert_eq!(decks.scroll_y, scroll);
        }
        let _ = fs::remove_dir_all(&root);
    }

    fn fixture_lib_with_alphas() -> (PathBuf, Library) {
        let (root, _) = fixture_lib();
        let mut rules = fs::read_to_string(root.join("rules.ini")).unwrap();
        rules.push_str(
            "[BuildingTypes]\n0=ALPHUT\n1=NOALPHA\n2=MISSALPHA\n\
[ALPHUT]\nImage=CABHUT\nAlphaImage=AGLOW\n\
[NOALPHA]\nImage=CABHUT\n\
[MISSALPHA]\nImage=CABHUT\nAlphaImage=NOSUCH\n\
[TREE01]\nImage=TREE01\nAlphaImage=AGLOW\n",
        );
        write_bytes(&root.join("rules.ini"), rules.as_bytes());
        let mut art = fs::read_to_string(root.join("art.ini")).unwrap();
        art.push_str(
            "[ALPHUT]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[NOALPHA]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n\
[MISSALPHA]\nImage=CABHUT\nFoundation=1x1\nShadow=yes\n",
        );
        write_bytes(&root.join("art.ini"), art.as_bytes());
        // Full-sheet bright alpha (index 200) so screen-center samples hit.
        let frame = vec![200u8; 16];
        write_bytes(&root.join("aglow.shp"), &raw_shp(4, 4, &[&frame]));
        // Second distinct sheet for map-override tests (full white).
        let other = vec![255u8; 16];
        write_bytes(&root.join("aglow2.shp"), &raw_shp(4, 4, &[&other]));
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        (root, lib)
    }

    #[test]
    fn terrain_and_building_share_cached_alpha_sheet() {
        let (root, lib) = fixture_lib_with_alphas();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(
            b"[Terrain]\n1001=TREE01\n\
[Structures]\n0=Neutral,ALPHUT,256,3,3,0\n",
        )
        .expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(
            decor.alphas.frames.len(),
            1,
            "terrain + building must share one AGLOW sheet"
        );
        assert_eq!(decor.alphas.items.len(), 2);
        assert!(decor.alpha_recipes.contains_key("alphut"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_alpha_art_is_skipped_without_recipe() {
        let (root, lib) = fixture_lib_with_alphas();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,MISSALPHA,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            !decor.alpha_recipes.contains_key("missalpha"),
            "missing AlphaImage SHP must not bake a recipe"
        );
        assert!(
            decor.alphas.items.is_empty(),
            "missing AlphaImage must place no sprite"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn map_override_swaps_alpha_image_and_blank_clears() {
        let (root, lib) = fixture_lib_with_alphas();
        let land = bare_land("TEMPERATE", vec![]);
        let over = Ini::parse(
            b"[ALPHUT]\nAlphaImage=AGLOW2\n\
[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n",
        )
        .expect("ini");
        let decor_over = Decor::load(&lib, "ra2", &land, &over);
        assert_eq!(decor_over.alphas.items.len(), 1);
        let base = Ini::parse(b"[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n").expect("ini");
        let decor_base = Decor::load(&lib, "ra2", &land, &base);
        let fo = decor_over.alphas.items[0].frame;
        let fb = decor_base.alphas.items[0].frame;
        assert_ne!(
            decor_over.alphas.frames[fo].pixels, decor_base.alphas.frames[fb].pixels,
            "map AlphaImage override must bake a different sheet"
        );

        let cleared = Ini::parse(
            b"[ALPHUT]\nAlphaImage=\n\
[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n",
        )
        .expect("ini");
        let decor_cleared = Decor::load(&lib, "ra2", &land, &cleared);
        assert!(
            !decor_cleared.alpha_recipes.contains_key("alphut"),
            "blank AlphaImage must clear the prebake"
        );
        assert!(decor_cleared.alphas.items.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn alpha_brightens_destination_and_skips_hud() {
        let (root, lib) = fixture_lib_with_alphas();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert_eq!(decor.alphas.items.len(), 1);

        let cam = land.world(2, 2);
        let bg = [80u8, 80, 80, 255];
        let mut c = Canvas::new();
        c.clear(bg);
        decor.draw_lights(&mut c, &land, cam, None);
        let (wx, wy) = land.world(2, 2);
        // Sprite center after diamond-top lift.
        let sx = wx - cam.0 + ORIGIN_X;
        let sy = wy - cam.1 + ORIGIN_Y - alpha::ALPHA_LIFT;
        let lit = pixel_at(&c, sx, sy);
        assert!(
            lit[0] > bg[0] || lit[1] > bg[1] || lit[2] > bg[2],
            "AlphaImage must brighten destination color"
        );
        // HUD strip (x >= VIEW_W) must stay the clear color.
        let hud = pixel_at(&c, VIEW_W, sy.clamp(0, VIEW_H - 1));
        assert_eq!(hud, bg, "AlphaImage must not paint the HUD strip");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn live_building_alpha_follows_create_and_destroy() {
        let (root, lib) = fixture_lib_with_alphas();
        let land = bare_land("TEMPERATE", vec![]);
        // No pre-placed ALPHUT structure — only BuildingTypes prebake.
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,NOALPHA,256,1,1,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        assert!(
            decor.alpha_recipes.contains_key("alphut"),
            "BuildingTypes must prebake AlphaImage for mid-game builds"
        );
        assert!(
            decor.alphas.items.is_empty(),
            "NOALPHA structure must not place an AlphaImage sprite"
        );

        let cam = land.world(4, 4);
        let bg = [70u8, 70, 70, 255];
        let mut before = Canvas::new();
        before.clear(bg);
        decor.draw_lights(&mut before, &land, cam, None);

        let built = state_with_units(vec![base_unit(9, 4, 4, 800, "ALPHUT")]);
        let mut after = Canvas::new();
        after.clear(bg);
        decor.draw_lights(&mut after, &land, cam, Some(&built));
        assert_ne!(
            after.pixels, before.pixels,
            "newly built building must add AlphaImage light"
        );

        // Idempotent — same fingerprint must not stack another pass differently.
        let mut again = Canvas::new();
        again.clear(bg);
        decor.draw_lights(&mut again, &land, cam, Some(&built));
        assert_eq!(
            again.pixels, after.pixels,
            "must not double-stack AlphaImage"
        );

        let wrecked = state_with_units(vec![base_unit(9, 4, 4, 0, "ALPHUT")]);
        let mut dead = Canvas::new();
        dead.clear(bg);
        decor.draw_lights(&mut dead, &land, cam, Some(&wrecked));
        assert_eq!(
            dead.pixels, before.pixels,
            "destroyed building must remove AlphaImage light"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn draw_lit_leaves_alpha_for_draw_lights() {
        let (root, lib) = fixture_lib_with_alphas();
        let land = bare_land("TEMPERATE", vec![]);
        let map_ini = Ini::parse(b"[Structures]\n0=Neutral,ALPHUT,256,2,2,0\n").expect("ini");
        let decor = Decor::load(&lib, "ra2", &land, &map_ini);
        let cam = land.world(2, 2);
        let bg = [60u8, 60, 60, 255];
        let state = state_depleted(vec![]);

        let mut lit_only = Canvas::new();
        lit_only.clear(bg);
        decor.draw_lit(
            &mut lit_only,
            &land,
            cam,
            &state,
            crate::lighting::FrameLight::new(None),
        );
        let mut lamps_and_alpha = Canvas::new();
        lamps_and_alpha.clear(bg);
        decor.draw_lights(&mut lamps_and_alpha, &land, cam, None);
        assert_ne!(
            lit_only.pixels, lamps_and_alpha.pixels,
            "draw_lit must leave AlphaImage for draw_lights"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
