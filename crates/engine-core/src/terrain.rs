//! Isometric terrain from theater INI, palette, and TMP tiles.
//!
//! Tile numbering, variants, isometric cell projection, pick, and surface
//! classification. Unique TMP art is cached; draw culls by cell buckets.
//! Missing TMP sub-slots are counted, never invented.

mod banks;
mod bounds;
mod index;
pub(crate) mod occlusion;
pub(crate) mod radar;
mod raster;

use crate::canvas::{Canvas, Image};
use crate::library::Library;
use index::CellIndex;
use radar::Radar;
use rera21_assets::ini::{Ini, TileSet};
use rera21_assets::map::{Map, MapTile};
use rera21_assets::pal::Palette;
use rera21_assets::tmp::{Tile as TmpTile, Tmp};
use rera21_match::battle::{HighBridge, MapView};
use std::collections::HashMap;

const HALF_W: i32 = 30;
pub(crate) const HALF_H: i32 = 15;
#[cfg(test)]
const VIEW_W: i32 = 1112;
#[cfg(test)]
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const VIEW_PAD: i32 = 160;
const CELL_BUCKET: i32 = 16;
const PICK_RADIUS: i32 = 3;

const TERRAIN_TUNNEL: u8 = 5;
const TERRAIN_ROCK1: u8 = 7;
const TERRAIN_ROCK2: u8 = 8;
pub(crate) const TERRAIN_WATER: u8 = 9;
const TERRAIN_CLIFF: u8 = 15;

/// No cell / unmapped.
pub const SURFACE_VOID: u8 = 0;
/// Walkable land (clear, road, shore, rough, …).
pub const SURFACE_LAND: u8 = 1;
/// Water.
pub const SURFACE_WATER: u8 = 2;
/// Rock / cliff / tunnel (impassable solid).
pub const SURFACE_BLOCKED: u8 = 3;

/// Left, top, right and bottom in canvas pixels, the last two exclusive.
type Rect = (i32, i32, i32, i32);
/// Diffuse multiplier per channel in Q12.
type Gain = [u32; 3];
type LightKey = (Option<rera21_match::battle::SceneLight>, u64, u64);

struct TheaterSpec {
    ini: &'static str,
    pal: &'static str,
    ext: &'static str,
    /// Brightness of the ground on the small map.
    radar_gain: f32,
}

struct Art {
    image: Image,
    runs: raster::Runs,
    /// Per-pixel TMP depth, in the same coordinates as the composed image.
    depth: Box<[u8]>,
    ox: i32,
    oy: i32,
    bw: i32,
    bh: i32,
    terrain: u8,
    ramp: u8,
    /// Colour of the ground on the small map.
    radar: [u8; 3],
}

struct Cell {
    bridge_column: bool,
    open_water: bool,
    morphable: bool,
    allow_tiberium: bool,
    rx: i32,
    ry: i32,
    dx: i32,
    dy: i32,
    z: u8,
    terrain: u8,
    ramp: u8,
    art: usize,
    order: i32,
}

/// One cell of the ground raster, placed and lit for the current frame.
struct Tile {
    cell: usize,
    area: Rect,
    gain: Gain,
}

/// Reuse only immutable terrain pixels. Decorations, lights, shroud and units
/// are drawn afterwards, so changes to them never invalidate this cache.
#[derive(Default)]
pub(crate) struct GroundFrame {
    size: (usize, usize),
    lighting: LightKey,
    frame: Option<((i32, i32), Vec<u8>)>,
    /// Byte offset of the viewport origin in the circular RGBA buffer.
    start: usize,
    /// Light of every cell when it was last drawn. Valid for all tiles with
    /// pixels in `frame`.
    gains: Vec<Gain>,
    tiles: Vec<Tile>,
    pub(crate) surface: std::sync::Arc<occlusion::Surface>,
}

impl GroundFrame {
    pub(crate) fn paint(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        light: crate::lighting::FrameLight<'_>,
    ) {
        self.paint_lit(c, land, cam, light.key(), |cell| {
            light.at(cell.rx, cell.ry, cell.z, crate::lighting::Mode::Full, 0)
        });
    }

    /// `gain` may only give a cell another light when `key` changes.
    fn paint_lit(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        key: LightKey,
        gain: impl Fn(&Cell) -> Gain,
    ) {
        if self.size != (c.w, c.h) || self.gains.len() != land.cells.len() {
            self.size = (c.w, c.h);
            self.frame = None;
            self.start = 0;
            self.gains.clear();
            self.gains.resize(land.cells.len(), [0; 3]);
        }
        let relight = self.lighting != key;
        self.lighting = key;
        let Some((origin, pixels)) = &mut self.frame else {
            c.clear([0, 0, 0, 255]);
            let surface = std::sync::Arc::make_mut(&mut self.surface);
            surface.reset_for(c.field_width() as usize, c.h);
            land.draw(c, cam, None, &gain, surface, &mut self.tiles);
            record(&mut self.gains, &self.tiles);
            self.frame = Some((cam, c.pixels.clone()));
            return;
        };
        let stride = c.w * 4;
        if *origin == cam {
            if relight {
                c.labels.clear();
                // Only the colours changed. Depth is a property of the terrain.
                // A local light, or one out of view, leaves most tiles alone.
                let tiles = &mut self.tiles;
                tiles.clear();
                tiles.extend(land.tiles(c.field_size(), cam, None, &gain));
                let dirty = relit_area(tiles, &self.gains, (c.w as i32, c.h as i32));
                record(&mut self.gains, tiles);
                if let Some(dirty) = dirty {
                    // Everything that shows in the area, in the usual order.
                    // Pixels beyond it come back from the cache afterwards.
                    tiles.retain(|tile| raster::meet(tile.area, dirty).is_some());
                    tiles.sort_unstable_by_key(|tile| tile.cell);
                    raster::blank(c, dirty);
                    land.raster(c, tiles, None);
                    raster::settle(&mut c.pixels, pixels, self.start, stride, dirty, true);
                    return;
                }
            }
            let (end, begin) = pixels.split_at(self.start);
            let (head, tail) = c.pixels.split_at_mut(begin.len());
            head.copy_from_slice(begin);
            tail.copy_from_slice(end);
            return;
        }
        let surface = std::sync::Arc::make_mut(&mut self.surface);
        let dx = cam.0.saturating_sub(origin.0);
        let dy = cam.1.saturating_sub(origin.1);
        let w = c.field_width();
        let h = c.h as i32;
        let left = dx.saturating_neg().max(0);
        let top = dy.saturating_neg().max(0);
        let right = w - dx.max(0);
        let bottom = h - dy.max(0);
        let retained = (left, top, right, bottom);
        // The retained pixels stay valid while their own tiles keep their light.
        let scrolls = dx.unsigned_abs() < w as u32
            && dy.unsigned_abs() < h as u32
            && !(relight
                && land.tiles((w, h), cam, None, &gain).any(|tile| {
                    self.gains[tile.cell] != tile.gain
                        && raster::meet(tile.area, retained).is_some()
                }));
        if scrolls {
            // Only the exposed edges and the sidebar need a fresh background.
            // Pixels in the retained rectangle get overwritten after the draw.
            c.labels.clear();
            let full = c.w as i32;
            raster::blank(c, (0, 0, full, top));
            raster::blank(c, (0, bottom, full, h));
            raster::blank(c, (0, top, left, bottom));
            raster::blank(c, (right, top, full, bottom));
            // Render only tiles intersecting an exposed edge, then overwrite
            // the retained rectangle to avoid double blending clipped edges.
            surface.scroll(dx, dy);
            land.draw(c, cam, Some(retained), &gain, surface, &mut self.tiles);
            record(&mut self.gains, &self.tiles);

            // Scroll the origin, leaving retained texels in place. Then
            // update only the newly exposed margins.
            let delta = dy as isize * stride as isize + dx as isize * 4;
            self.start = (self.start as isize + delta).rem_euclid(pixels.len() as isize) as usize;
            raster::settle(&mut c.pixels, pixels, self.start, stride, retained, false);
        } else {
            c.clear([0, 0, 0, 255]);
            surface.reset_for(c.field_width() as usize, c.h);
            land.draw(c, cam, None, &gain, surface, &mut self.tiles);
            record(&mut self.gains, &self.tiles);
            pixels.copy_from_slice(&c.pixels);
            self.start = 0;
        }
        *origin = cam;
    }
}

fn record(gains: &mut [Gain], tiles: &[Tile]) {
    for tile in tiles {
        gains[tile.cell] = tile.gain;
    }
}

/// Bounds on the canvas of the tiles that no longer have their recorded light.
fn relit_area(tiles: &[Tile], gains: &[Gain], (width, height): (i32, i32)) -> Option<Rect> {
    tiles
        .iter()
        .filter(|tile| gains[tile.cell] != tile.gain)
        .filter_map(|tile| raster::meet(tile.area, (0, 0, width, height)))
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
}

/// Ground or deck tile beneath the pointer or occupied by a displayed unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceCell {
    pub xy: (i32, i32),
    pub lift: u8,
}

/// Whether the pointer column meets the raised part of a bridge cell. Only the
/// front half of the strip at the back is raised. `point` is relative to the
/// top corner of the cell on the ground.
fn deck_in_column(
    (x, y): (i32, i32),
    point: (i32, i32),
    span: HighBridge,
    bridge: &impl Fn(i32, i32) -> Option<HighBridge>,
) -> bool {
    match span.along_x {
        Some(true) if bridge(x, y - 1).is_none() => point.1 - point.0 / 2 > HALF_H,
        Some(false) if bridge(x - 1, y).is_none() => point.1 + point.0 / 2 > HALF_H,
        _ => true,
    }
}

/// Loaded isometric terrain for one map.
pub struct Terrain {
    banks: banks::Banks,
    pub map: Map,
    pub(crate) scenario_title: Option<String>,
    pub(crate) ground_palette: Palette,
    /// Empty TMP sub-slots and similar soft misses (never fabricated).
    pub missing: u32,
    cells: Vec<Cell>,
    by_cell: CellIndex,
    buckets: HashMap<(i32, i32), Vec<usize>>,
    arts: Vec<Art>,
    max_z: u8,
    /// Initial neutral building footprints by anchor cell (not path blockers).
    sites: HashMap<(i32, i32), (i32, i32)>,
    /// Open part of the map. A mission can change it.
    view: MapView,
    radar: Radar,
}

impl Terrain {
    /// Load theater config, palette, and every TMP referenced by `map`.
    pub fn load(lib: &Library, profile: &str, map: Map) -> Result<Self, String> {
        Self::load_ground(lib, profile, map, false)
    }

    /// A generated inland map requests clear ground in the active theater.
    pub(crate) fn load_inland(lib: &Library, profile: &str, map: Map) -> Result<Self, String> {
        Self::load_ground(lib, profile, map, true)
    }

    fn load_ground(
        lib: &Library,
        profile: &str,
        mut map: Map,
        inland: bool,
    ) -> Result<Self, String> {
        let profile = normalize_profile(profile);
        let theater = resolve_theater(&map.theater, profile)?;
        let ini_bytes = lib.read(theater.ini)?;
        let ini = Ini::parse(&ini_bytes).map_err(|e| format!("{}: {e}", theater.ini))?;
        let sets = ini.tile_sets();
        let water_base = ini
            .get("General", "WaterSet")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i))
            .map(|s| s.first);
        let bridge_set = ini
            .get("General", "BridgeSet")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i))
            .or_else(|| sets.iter().find(|s| s.name.eq_ignore_ascii_case("Bridges")));
        let wood_set = ini
            .get("General", "WoodBridgeSet")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i));
        let mut banks = banks::Builder::new(&ini, bridge_set, wood_set);
        if sets.is_empty() {
            return Err(format!("{}: no tile sets", theater.ini));
        }
        let pal_bytes = lib.read(theater.pal)?;
        let palette = Palette::parse(&pal_bytes).map_err(|e| format!("{}: {e}", theater.pal))?;

        let mut variant_cache: HashMap<String, Vec<String>> = HashMap::new();
        let mut tmp_cache: HashMap<String, Tmp> = HashMap::new();
        let mut art_index: HashMap<String, usize> = HashMap::new();
        let mut arts: Vec<Art> = Vec::new();
        let mut cells: Vec<Cell> = Vec::with_capacity(map.tiles.len());
        let mut missing: u32 = 0;
        let mut max_z: u8 = 0;

        let clear_tile = ini
            .get("General", "ClearTile")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i))
            .map_or(0, |set| set.first);
        if inland {
            for tile in &mut map.tiles {
                tile.index = clear_tile;
            }
        }
        let mut pictured: HashMap<(usize, usize), bool> = HashMap::new();

        for tile in &map.tiles {
            let has_picture = match pictured.get(&(tile.index, tile.sub)) {
                Some(&known) => known,
                None => {
                    let found = has_picture(lib, &sets, theater.ext, tile, &mut tmp_cache)?;
                    pictured.insert((tile.index, tile.sub), found);
                    found
                }
            };
            // A cell whose tile has no picture is plain clear ground at its own
            // height, for movement and building as well as on screen.
            let clear = MapTile {
                index: clear_tile,
                sub: 0,
                ..*tile
            };
            let tile = if has_picture { tile } else { &clear };
            let set = find_set(&sets, tile.index).ok_or_else(|| {
                format!(
                    "missing tile set for index {} at {},{}",
                    tile.index, tile.rx, tile.ry
                )
            })?;
            let tile_number = tile
                .index
                .checked_sub(set.first)
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| format!("tile index {} underflows set", tile.index))?;
            if tile_number < 1 || tile_number > set.count {
                return Err(format!(
                    "tile index {} out of set {}",
                    tile.index,
                    if set.name.is_empty() {
                        set.file.as_str()
                    } else {
                        set.name.as_str()
                    }
                ));
            }
            let base = format!("{}{}", set.file.to_ascii_lowercase(), pad2(tile_number));
            let variant_key = format!("{base}\0{}\0{}", theater.ext, set.name);
            if !variant_cache.contains_key(&variant_key) {
                let variants = collect_variants(
                    lib,
                    &base,
                    theater.ext,
                    set.name.eq_ignore_ascii_case("Bridges") || banks.contains(tile.index),
                )?;
                if variants.is_empty() {
                    return Err(format!("missing file: {base}{}", theater.ext));
                }
                variant_cache.insert(variant_key.clone(), variants);
            }
            let variants = variant_cache.get(&variant_key).expect("just inserted");
            let mut choice = 0;
            if variants.len() > 1 {
                let root = cached_tmp(lib, &mut tmp_cache, &variants[0])?;
                let breakable = root
                    .tiles
                    .get(tile.sub)
                    .and_then(Option::as_ref)
                    .is_some_and(|t| t.breakable);
                if !breakable {
                    let blocks = (root.width, root.height);
                    choice = variant_index((tile.rx, tile.ry), tile.sub, blocks, variants.len());
                }
            }
            let pick = &variants[choice];
            let art_key = format!("{pick}\0{}", tile.sub);
            let art_id = if let Some(&id) = art_index.get(&art_key) {
                id
            } else {
                let tmp = cached_tmp(lib, &mut tmp_cache, pick)?;
                match load_art(tmp, tile.sub, &palette, theater.radar_gain) {
                    Ok(Some(art)) => {
                        let id = arts.len();
                        arts.push(art);
                        art_index.insert(art_key, id);
                        id
                    }
                    Ok(None) => {
                        missing = missing.saturating_add(1);
                        continue;
                    }
                    Err(e) => return Err(format!("{pick}: {e}")),
                }
            };
            if (bridge_set.is_some_and(|b| b.first == set.first)
                || wood_set.is_some_and(|b| b.first == set.first))
                && banks.contains(tile.index)
            {
                let tmp = cached_tmp(lib, &mut tmp_cache, pick)?;
                let size = (tmp.width, tmp.height);
                let rubble = format!("{base}a{}", theater.ext);
                let mut broken = None;
                if lib.has(&rubble) {
                    let key = format!("{rubble}\0{}", tile.sub);
                    if let Some(&id) = art_index.get(&key) {
                        broken = Some(id);
                    } else if let Some(art) = load_art(
                        cached_tmp(lib, &mut tmp_cache, &rubble)?,
                        tile.sub,
                        &palette,
                        theater.radar_gain,
                    )? {
                        broken = Some(arts.len());
                        art_index.insert(key, arts.len());
                        arts.push(art);
                    }
                }
                banks.record(tile, size, art_id, broken);
            }
            let terrain = arts[art_id].terrain;
            let ramp = arts[art_id].ramp;
            let order = (tile.rx.saturating_add(tile.ry))
                .saturating_mul(1024)
                .saturating_add(i32::from(tile.z));
            let cell = Cell {
                // The open-water family has fourteen tile variants. Shore
                // subtiles can allow ships without belonging to this family.
                open_water: water_base.is_some_and(|i| tile.index.wrapping_sub(i) < 14),
                bridge_column: bridge_set.is_some_and(|b| b.first == set.first)
                    && (7..=16).contains(&tile_number),
                morphable: set.morphable,
                allow_tiberium: set.allow_tiberium,
                rx: tile.rx,
                ry: tile.ry,
                dx: tile.dx,
                dy: tile.dy,
                z: tile.z,
                terrain,
                ramp,
                art: art_id,
                order,
            };
            if tile.z > max_z {
                max_z = tile.z;
            }
            cells.push(cell);
        }

        if inland
            && (missing != 0
                || cells
                    .iter()
                    .any(|c| surface_of(c.terrain) != SURFACE_LAND || c.ramp != 0))
        {
            return Err("inland maps require flat, traversable ClearTile terrain".into());
        }

        cells.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then(a.rx.cmp(&b.rx))
                .then(a.ry.cmp(&b.ry))
        });
        let by_cell = CellIndex::build(&cells);

        let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, cell) in cells.iter().enumerate() {
            let key = bucket_key(cell.rx, cell.ry);
            buckets.entry(key).or_default().push(i);
        }

        let view = MapView::new((map.width as i32, map.height as i32), map.local);
        let radar = Radar::new(view, radar_cells(&map, &by_cell, &cells, &arts));

        let out = Self {
            banks: banks.finish(),
            map,
            scenario_title: None,
            ground_palette: palette,
            missing,
            cells,
            by_cell,
            buckets,
            arts,
            max_z,
            sites: HashMap::new(),
            view,
            radar,
        };
        // Soft miss count is for load reporting only — never invent tiles.
        if out.missing > 0 {
            eprintln!(
                "terrain: {} missing tmp sub-slot(s) (counted, not fabricated)",
                out.missing
            );
        }
        Ok(out)
    }

    /// Apply the configured cliff-back rule to the surface used by both
    /// placement and path finding. The original tile art remains intact.
    pub(crate) fn apply_cliff_back(&mut self, mode: u8) {
        if mode != 2 {
            return;
        }
        const PROBES: [(i32, i32); 6] = [(0, -1), (-1, 0), (2, 2), (1, 1), (-1, 1), (1, -1)];
        for i in 0..self.cells.len() {
            let cell = &self.cells[i];
            if matches!(cell.terrain, 0..=4 | 9 | 10 | 13)
                && PROBES.iter().any(|&(dx, dy)| {
                    self.z_at(cell.rx + dx, cell.ry + dy).saturating_sub(cell.z) >= 4
                })
            {
                self.cells[i].terrain = TERRAIN_ROCK1;
            }
        }
    }

    pub(crate) fn terrain_byte(&self, x: i32, y: i32) -> u8 {
        self.by_cell
            .get(&(x, y))
            .map_or(0, |i| self.cells[i].terrain)
    }

    pub(crate) fn faces_bridge_column(&self, x: i32, y: i32) -> bool {
        [(x + 1, y), (x, y + 1), (x + 1, y + 1)].iter().any(|p| {
            self.by_cell
                .get(p)
                .is_some_and(|i| self.cells[i].bridge_column)
        })
    }

    pub(crate) fn ramp_at(&self, x: i32, y: i32) -> u8 {
        self.by_cell.get(&(x, y)).map_or(0, |i| self.cells[i].ramp)
    }

    pub(crate) fn ramps(&self) -> Vec<(i32, i32, u8)> {
        self.cells
            .iter()
            .filter(|c| c.ramp != 0)
            .map(|c| (c.rx, c.ry, c.ramp))
            .collect()
    }

    pub(crate) fn rise(&self, x: i32, y: i32, dx: i32, dy: i32) -> i32 {
        self.by_cell.get(&(x, y)).map_or(0, |i| {
            rera21_match::battle::ramp_rise(self.cells[i].ramp, dx, dy)
        })
    }

    /// Centre of the cell at its base level, and the pixel lift of its top,
    /// right, bottom and left corners above that level.
    pub(crate) fn surface_corners(&self, x: i32, y: i32) -> ((i32, i32), [i32; 4]) {
        let corners = [(-128, -128), (127, -128), (127, 127), (-128, 127)];
        (
            world_point(x, y, i32::from(self.z_at(x, y))),
            corners.map(|(dx, dy)| (self.rise(x, y, dx, dy) * HALF_H + 52) / 104),
        )
    }

    pub(crate) fn pick_surface(
        &self,
        wx: i32,
        wy: i32,
        session: &rera21_match::battle::BattleSession,
    ) -> Option<(i32, i32)> {
        self.pointer_cell(wx, wy, session).map(|c| c.xy)
    }

    pub(crate) fn pointer_cell(
        &self,
        wx: i32,
        wy: i32,
        session: &rera21_match::battle::BattleSession,
    ) -> Option<SurfaceCell> {
        self.column_contact(wx, wy, |x, y| session.high_bridge(x, y))
    }

    /// Walk the projected column from front to back, skipping straight to
    /// each successive diamond. A ramp raises the model anchor continuously,
    /// but the first occupied tile is determined by its integer base level.
    /// A cell of a high bridge always means its road. An order carries no
    /// level, so the ground below the front edge belongs to the open cell
    /// before the bridge. Keep the same half-open pixel convention at shared
    /// edges.
    fn column_contact(
        &self,
        wx: i32,
        wy: i32,
        bridge: impl Fn(i32, i32) -> Option<HighBridge>,
    ) -> Option<SurfaceCell> {
        const DECK: i32 = 4;
        let mut row = wy + (i32::from(self.max_z) + DECK) * HALF_H;
        while row >= wy {
            let x = (2 * row + wx + HALF_W).div_euclid(2 * HALF_W);
            let y = (2 * row - wx + HALF_W).div_euclid(2 * HALF_W);
            let dx = (wx - (x - y) * HALF_W).abs();
            let first = (x + y - 1) * HALF_H + (dx + 1) / 2;
            if let Some(index) = self.by_cell.get(&(x, y)) {
                let z = i32::from(self.cells[index].z);
                let below = (wx - (x - y) * HALF_W, wy - (x + y - z - 1) * HALF_H);
                let span = bridge(x, y);
                if let Some(span) = span
                    && below.1 >= 0
                    && let Some(xy) = self.before_bridge((x, y), span, &bridge)
                {
                    return Some(SurfaceCell { xy, lift: 0 });
                }
                let deck = span.filter(|&span| deck_in_column((x, y), below, span, &bridge));
                let lift = if deck.is_some() { DECK } else { 0 };
                if first <= wy + (z + lift) * HALF_H {
                    return Some(SurfaceCell {
                        xy: (x, y),
                        lift: if deck.is_some_and(|span| span.road) {
                            DECK as u8
                        } else {
                            0
                        },
                    });
                }
            }
            row = first - 1;
        }
        None
    }

    /// The open cell before a front edge of the bridge. A span also ends in
    /// front when no bank rises to its road there.
    fn before_bridge(
        &self,
        (x, y): (i32, i32),
        span: HighBridge,
        bridge: &impl Fn(i32, i32) -> Option<HighBridge>,
    ) -> Option<(i32, i32)> {
        let along_x = span.along_x?;
        let level = |(nx, ny)| self.z_at(x, y).abs_diff(self.z_at(nx, ny)) <= 1;
        [((x, y + 1), along_x), ((x + 1, y), !along_x)]
            .into_iter()
            .find(|&(next, side)| bridge(next.0, next.1).is_none() && (side || level(next)))
            .map(|(next, _)| next)
    }

    /// Cell → world pixel: `((x-y)*30, (x+y-z)*15)`.
    pub fn world(&self, x: i32, y: i32) -> (i32, i32) {
        self.world_lifted(x, y, 0)
    }

    /// A bridge and the ground below it share a map cell.
    pub(crate) fn world_lifted(&self, x: i32, y: i32, lift: u8) -> (i32, i32) {
        let Some(index) = self.by_cell.get(&(x, y)) else {
            return world_point(x, y, i32::from(lift));
        };
        let cell = &self.cells[index];
        let (wx, wy) = world_point(x, y, i32::from(cell.z) + i32::from(lift));
        let rise = rera21_match::battle::ramp_rise(cell.ramp, 0, 0);
        (wx, wy - (rise * HALF_H + 52) / 104)
    }

    /// Inverse pick in world pixels → cell, or `None`.
    pub fn pick(&self, wx: i32, wy: i32) -> Option<(i32, i32)> {
        self.pick_where(wx, wy, |_, _| true)
    }

    fn pick_where(
        &self,
        wx: i32,
        wy: i32,
        accept: impl Fn(i32, i32) -> bool,
    ) -> Option<(i32, i32)> {
        let lift = i32::from(self.max_z);
        let radius = PICK_RADIUS + (lift + 1) / 2 + 1;
        let flat = world_to_cell(wx, wy, 0);
        let raised = world_to_cell(wx, wy, lift);
        let rx0 = ((flat.0 + raised.0) * 0.5).round() as i32;
        let ry0 = ((flat.1 + raised.1) * 0.5).round() as i32;
        let mut best: Option<(i32, i32)> = None;
        let mut best_dist = i64::MAX;
        let mut best_depth = i64::MAX;
        for ry in ry0.saturating_sub(radius)..=ry0.saturating_add(radius) {
            for rx in rx0.saturating_sub(radius)..=rx0.saturating_add(radius) {
                let Some(idx) = self.by_cell.get(&(rx, ry)) else {
                    continue;
                };
                let cell = &self.cells[idx];
                let (cx, cy) = world_point(rx, ry, i32::from(cell.z));
                let lx = wx - cx;
                let ly = wy - cy;
                if lx.abs() > HALF_W {
                    continue;
                }
                let extent = HALF_H * (HALF_W - lx.abs()) / HALF_W;
                let center_y = if cell.ramp == 0 {
                    if ly.abs() > extent {
                        continue;
                    }
                    ly
                } else {
                    // Project both ends of this vertical slice through the
                    // tile. The slope can compress or expand the diamond.
                    let edge = |v| {
                        let dx = (2 * v + lx) * 128 / HALF_W;
                        let dy = (2 * v - lx) * 128 / HALF_W;
                        let rise = rera21_match::battle::ramp_rise(cell.ramp, dx, dy);
                        v - (rise * HALF_H + 52) / 104
                    };
                    let (top, bottom) = (edge(-extent), edge(extent));
                    if ly < top.min(bottom) || ly > top.max(bottom) {
                        continue;
                    }
                    ly + (rera21_match::battle::ramp_rise(cell.ramp, 0, 0) * HALF_H + 52) / 104
                };
                if !accept(rx, ry) {
                    continue;
                }
                // Center distance first so world→pick round-trips; depth only
                // breaks ties (keeps edge determinism without stealing centers).
                let depth = -(((rx + ry) as i64) * 256 + i64::from(cell.z));
                let dist = i64::from(lx.abs()) + i64::from(center_y.abs()) * 2;
                if dist < best_dist || (dist == best_dist && depth < best_depth) {
                    best_dist = dist;
                    best_depth = depth;
                    best = Some((rx, ry));
                }
            }
        }
        best
    }

    /// Surface class: 0 void, 1 land, 2 water, 3 blocked.
    ///
    /// Full-map surface is retained for campaign scripts; playability is separate.
    pub fn surface(&self, x: i32, y: i32) -> u8 {
        self.surface_tile(x, y).0
    }

    pub(crate) fn surface_tile(&self, x: i32, y: i32) -> (u8, bool) {
        let Some(idx) = self.by_cell.get(&(x, y)) else {
            return (SURFACE_VOID, false);
        };
        let cell = &self.cells[idx];
        (surface_of(cell.terrain), cell.open_water)
    }

    /// Only immutable tile constraints belong here. Current land and overlays
    /// are evaluated in the simulation when a spread or terrain cycle ends.
    pub(crate) fn mineral_surface(
        &self,
        width: i32,
        height: i32,
        playable: &[bool],
    ) -> Vec<rera21_match::battle::MineralSurface> {
        use rera21_match::battle::MineralSurface::{Blocked, Source, Spread};
        let index = |x: i32, y: i32| {
            ((0..width).contains(&x) && (0..height).contains(&y))
                .then(|| y as usize * width as usize + x as usize)
        };
        let mut surface = vec![Blocked; playable.len()];
        for cell in &self.cells {
            let Some(i) = index(cell.rx, cell.ry) else {
                continue;
            };
            surface[i] = if cell.ramp != 0 {
                Blocked
            } else if playable[i] && !cell.bridge_column && cell.allow_tiberium {
                Spread
            } else {
                Source
            };
        }
        surface
    }

    pub(crate) fn accepts_impact_mark(&self, x: i32, y: i32) -> bool {
        self.by_cell.get(&(x, y)).is_some_and(|i| {
            let cell = &self.cells[i];
            // Ground damage uses the full map diamond. The camera crop,
            // elevation projection and vehicle passability do not define it.
            cell.morphable
                && cell.ramp == 0
                && (cell.dx as usize) < self.map.width.saturating_mul(2).saturating_sub(1)
                && (cell.dy as usize) < self.map.height.saturating_mul(2)
        })
    }

    /// Whether the cell lies in the open part of the map (O(1)).
    pub fn in_playable(&self, x: i32, y: i32) -> bool {
        self.by_cell.get(&(x, y)).is_some_and(|i| {
            let cell = &self.cells[i];
            self.view.contains(x, y, cell.z, cell.ramp)
        })
    }

    pub(crate) fn view(&self) -> MapView {
        self.view
    }

    /// Open another part of the map. The ground itself does not change.
    pub(crate) fn reopen(&mut self, view: MapView) {
        self.view = view;
        self.radar.open(view);
    }

    /// Camera centre limits for a field of `field` pixels.
    ///
    /// Small maps lock each undersized axis to its midpoint.
    pub fn camera_limits(&self, field: (i32, i32)) -> ((i32, i32), (i32, i32)) {
        bounds::camera_limits(self.view, field)
    }

    /// Record a successfully materialized initial neutral building footprint.
    ///
    /// Stores width/height by anchor only — does not alter surface or pathing.
    pub fn mark_site(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.sites.insert((x, y), (w, h));
    }

    /// Footprint recorded by [`Self::mark_site`], if any.
    pub fn site_size(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        self.sites.get(&(x, y)).copied()
    }

    /// Match-local height cap from load (`tiles` max `z`; 0 when empty).
    pub fn max_z(&self) -> u8 {
        self.max_z
    }

    pub(crate) fn radar(&self) -> &Radar {
        &self.radar
    }

    pub(crate) fn radar_mut(&mut self) -> &mut Radar {
        &mut self.radar
    }

    /// `(dx, dy)` for map cell `(rx, ry)`, if the cell was loaded.
    pub fn cell_dx_dy(&self, rx: i32, ry: i32) -> Option<(i32, i32)> {
        self.by_cell
            .get(&(rx, ry))
            .map(|i| (self.cells[i].dx, self.cells[i].dy))
    }

    /// Visible tiles in no particular order, without those that lie entirely
    /// in the `retained` rectangle. `cam` is battlefield-center world pixels;
    /// screen = world − cam + (556, 480).
    fn tiles<G: Fn(&Cell) -> Gain>(
        &self,
        (width, height): (i32, i32),
        cam: (i32, i32),
        retained: Option<Rect>,
        gain: &G,
    ) -> impl Iterator<Item = Tile> {
        let range = cell_range_for_view(cam, self.max_z, (width, height));
        let left = -VIEW_PAD;
        let right = width + VIEW_PAD;
        let top = -VIEW_PAD;
        let bottom = height + VIEW_PAD;
        let bx0 = floor_div(range.0, CELL_BUCKET);
        let bx1 = floor_div(range.1, CELL_BUCKET);
        let by0 = floor_div(range.2, CELL_BUCKET);
        let by1 = floor_div(range.3, CELL_BUCKET);

        (by0..=by1)
            .flat_map(move |by| (bx0..=bx1).filter_map(move |bx| self.buckets.get(&(bx, by))))
            .flatten()
            .filter_map(move |&idx| {
                let cell = &self.cells[idx];
                if cell.rx < range.0 || cell.rx > range.1 || cell.ry < range.2 || cell.ry > range.3
                {
                    return None;
                }
                let (wx, wy) = world_point(cell.rx, cell.ry, i32::from(cell.z));
                let sx = wx - cam.0 + ORIGIN_X;
                let sy = wy - cam.1 + ORIGIN_Y;
                if sx < left || sx > right || sy < top || sy > bottom {
                    return None;
                }
                let art = &self.arts[cell.art];
                let dx = sx - (art.ox + art.bw / 2);
                let dy = sy - (art.oy + art.bh / 2);
                let (iw, ih) = (art.image.w as i32, art.image.h as i32);
                if dx + iw <= 0 || dy + ih <= 0 || dx > width || dy > height {
                    return None;
                }
                // Reject retained tiles before lighting and sorting.
                if retained
                    .is_some_and(|(l, t, r, b)| dx >= l && dy >= t && dx + iw <= r && dy + ih <= b)
                {
                    return None;
                }
                Some(Tile {
                    cell: idx,
                    area: (dx, dy, dx + iw, dy + ih),
                    gain: gain(cell),
                })
            })
    }

    /// Keep the sorted tiles in the scratch buffer for light tracking.
    fn draw(
        &self,
        c: &mut Canvas,
        cam: (i32, i32),
        retained: Option<Rect>,
        gain: &impl Fn(&Cell) -> Gain,
        surface: &mut occlusion::Surface,
        tiles: &mut Vec<Tile>,
    ) {
        tiles.clear();
        tiles.extend(self.tiles(c.field_size(), cam, retained, gain));
        // The original cell indices are already in painter order at load time.
        tiles.sort_unstable_by_key(|tile| tile.cell);
        self.raster(c, tiles, Some(surface));
    }

    fn raster(&self, c: &mut Canvas, tiles: &[Tile], mut surface: Option<&mut occlusion::Surface>) {
        for tile in tiles {
            let cell = &self.cells[tile.cell];
            let art = &self.arts[cell.art];
            let (x, y, ..) = tile.area;
            art.runs.blit(c, &art.image, (x, y), tile.gain);
            if let Some(depth) = surface.as_deref_mut() {
                depth.tile(art, x, y, cell.z);
            }
        }
        if let Some(depth) = surface {
            depth.finish();
        }
    }

    pub(crate) fn z_at(&self, x: i32, y: i32) -> u8 {
        self.by_cell
            .get(&(x, y))
            .map(|i| self.cells[i].z)
            .unwrap_or(0)
    }
}

fn normalize_profile(profile: &str) -> &'static str {
    if profile.eq_ignore_ascii_case("ra2") {
        "ra2"
    } else {
        "yuri"
    }
}

pub(crate) fn theater_ini_name(theater: &str, profile: &str) -> Result<&'static str, String> {
    Ok(resolve_theater(theater, profile)?.ini)
}

fn resolve_theater(theater: &str, profile: &str) -> Result<TheaterSpec, String> {
    let key = theater.trim().to_ascii_lowercase();
    let spec = match key.as_str() {
        "temperate" => TheaterSpec {
            ini: if profile == "ra2" {
                "temperat.ini"
            } else {
                "temperatmd.ini"
            },
            pal: "isotem.pal",
            ext: ".tem",
            radar_gain: 1.0,
        },
        "snow" => TheaterSpec {
            ini: if profile == "ra2" {
                "snow.ini"
            } else {
                "snowmd.ini"
            },
            pal: "isosno.pal",
            ext: ".sno",
            radar_gain: 0.8,
        },
        "urban" => TheaterSpec {
            ini: if profile == "ra2" {
                "urban.ini"
            } else {
                "urbanmd.ini"
            },
            pal: "isourb.pal",
            ext: ".urb",
            radar_gain: 1.0,
        },
        "newurban" if profile == "yuri" => TheaterSpec {
            ini: "urbannmd.ini",
            pal: "isoubn.pal",
            ext: ".ubn",
            radar_gain: 1.0,
        },
        "desert" if profile == "yuri" => TheaterSpec {
            ini: "desertmd.ini",
            pal: "isodes.pal",
            ext: ".des",
            radar_gain: 1.0,
        },
        "lunar" if profile == "yuri" => TheaterSpec {
            ini: "lunarmd.ini",
            pal: "isolun.pal",
            ext: ".lun",
            radar_gain: 1.0,
        },
        _ => {
            return Err(format!(
                "unsupported theater \"{theater}\" for profile {profile}"
            ));
        }
    };
    Ok(spec)
}

fn find_set(sets: &[TileSet], index: usize) -> Option<&TileSet> {
    sets.iter()
        .find(|s| index >= s.first && index < s.first.saturating_add(s.count))
}

/// Whether the theater has a picture for the cell. The sets that only the map
/// editor shows, for example, have no files in the game.
fn has_picture(
    lib: &Library,
    sets: &[TileSet],
    ext: &str,
    tile: &MapTile,
    cache: &mut HashMap<String, Tmp>,
) -> Result<bool, String> {
    let Some(set) = find_set(sets, tile.index) else {
        return Ok(false);
    };
    let number = pad2(tile.index - set.first + 1);
    let name = format!("{}{number}{ext}", set.file.to_ascii_lowercase());
    if !cache.contains_key(&name) {
        if !lib.has(&name) {
            return Ok(false);
        }
        let tmp = Tmp::parse(&lib.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
        cache.insert(name.clone(), tmp);
    }
    Ok(cache[&name]
        .tiles
        .get(tile.sub)
        .is_some_and(Option::is_some))
}

fn pad2(n: usize) -> String {
    if n < 10 {
        format!("0{n}")
    } else {
        n.to_string()
    }
}

fn collect_variants(
    lib: &Library,
    base: &str,
    ext: &str,
    bridges_only_base: bool,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let root = format!("{base}{ext}");
    if !lib.has(&root) {
        return Ok(out);
    }
    out.push(root);
    if bridges_only_base {
        return Ok(out);
    }
    for code in b'a'..=b'z' {
        let name = format!("{base}{}{ext}", code as char);
        if !lib.has(&name) {
            break;
        }
        out.push(name);
    }
    Ok(out)
}

fn cached_tmp<'a>(
    lib: &Library,
    cache: &'a mut HashMap<String, Tmp>,
    name: &str,
) -> Result<&'a Tmp, String> {
    if !cache.contains_key(name) {
        let parsed = Tmp::parse(&lib.read(name)?).map_err(|e| format!("{name}: {e}"))?;
        cache.insert(name.to_owned(), parsed);
    }
    Ok(&cache[name])
}

/// Which look of a tile a cell shows. Up to four looks follow a fixed pattern
/// of four by four places. The cells of a larger tile share one place, except
/// its first cell, which counts on its own.
fn variant_index((x, y): (i32, i32), sub: usize, blocks: (usize, usize), count: usize) -> usize {
    const PATTERN: [[usize; 4]; 4] = [[0, 1, 2, 3], [3, 2, 1, 0], [2, 3, 0, 1], [1, 0, 3, 2]];
    if count > 4 {
        return stable_index(x, y, count);
    }
    let (mut x, mut y) = (x, y);
    if sub != 0 && blocks.0 > 0 && blocks.1 > 0 {
        x = (x - (sub % blocks.0) as i32) / blocks.0 as i32;
        y = (y - (sub / blocks.0) as i32) / blocks.1 as i32;
    }
    PATTERN[(y & 3) as usize][(x & 3) as usize] % count
}

fn stable_index(rx: i32, ry: i32, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let mut n = imul(rx, 374_761_393) ^ imul(ry, 668_265_263);
    n ^= n >> 13;
    (n as u32 as usize) % count
}

fn imul(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b)
}

fn load_art(tmp: &Tmp, sub: usize, palette: &Palette, gain: f32) -> Result<Option<Art>, String> {
    let Some(slot) = tmp.tiles.get(sub) else {
        return Ok(None);
    };
    let Some(tile) = slot.as_ref() else {
        return Ok(None);
    };
    Ok(Some(compose_art(
        tmp.block_width,
        tmp.block_height,
        tile,
        palette,
        gain,
    )?))
}

fn compose_art(
    bw: usize,
    bh: usize,
    tile: &TmpTile,
    palette: &Palette,
    gain: f32,
) -> Result<Art, String> {
    if bw == 0 || bh == 0 {
        return Err("invalid tmp size".into());
    }
    let main_len = bw
        .checked_mul(bh)
        .ok_or_else(|| "tmp size overflow".to_string())?;
    if tile.pixels.len() < main_len {
        return Err("tmp pixels truncated".into());
    }
    let x = tile.x;
    let y = tile.y;
    let extra_x = tile.extra_x;
    let extra_y = tile.extra_y;
    let ew = tile.extra_width;
    let eh = tile.extra_height;
    let has_extra = ew > 0 && eh > 0 && tile.extra.len() >= ew.saturating_mul(eh);
    let ox = if has_extra { (x - extra_x).max(0) } else { 0 };
    let oy = if has_extra { (y - extra_y).max(0) } else { 0 };
    let ex = if has_extra { ox + extra_x - x } else { 0 };
    let ey = if has_extra { oy + extra_y - y } else { 0 };
    let cw = if has_extra {
        (ox + bw as i32).max(ex + ew as i32)
    } else {
        ox + bw as i32
    };
    let ch = if has_extra {
        (oy + bh as i32).max(ey + eh as i32)
    } else {
        oy + bh as i32
    };
    if cw <= 0 || ch <= 0 {
        return Err("tmp composed size invalid".into());
    }
    let (cw, ch) = (cw as usize, ch as usize);
    let mut pixels = vec![0u8; cw.saturating_mul(ch).saturating_mul(4)];
    let mut depth = if tile.z.is_empty() && tile.extra_z.is_empty() {
        Vec::new()
    } else {
        vec![u8::MAX; cw * ch]
    };
    blit_indexed(
        &mut pixels,
        &mut depth,
        &tile.z,
        cw,
        ch,
        ox,
        oy,
        &tile.pixels[..main_len],
        bw,
        bh,
        palette,
    );
    if has_extra {
        blit_indexed(
            &mut pixels,
            &mut depth,
            &tile.extra_z,
            cw,
            ch,
            ex,
            ey,
            &tile.extra[..ew * eh],
            ew,
            eh,
            palette,
        );
    }
    let mut image = Image::new(cw, ch, pixels);
    image.index_coverage();
    Ok(Art {
        runs: raster::Runs::index(&image),
        image,
        depth: depth.into_boxed_slice(),
        ox,
        oy,
        bw: bw as i32,
        bh: bh as i32,
        terrain: tile.terrain,
        ramp: tile.ramp,
        radar: radar_ink(tile, gain),
    })
}

/// Half the brightness of the colour in the tile header, after the theater's
/// own dimming.
fn radar_ink(tile: &TmpTile, gain: f32) -> [u8; 3] {
    tile.radar_left
        .map(|v| (f32::from(v) * gain).min(255.0) as u8 / 2)
}

/// Ground colours for the small map, in map order.
fn radar_cells<'a>(
    map: &'a Map,
    by_cell: &'a CellIndex,
    cells: &'a [Cell],
    arts: &'a [Art],
) -> impl Iterator<Item = (i32, i32, u8, u8, Option<[u8; 3]>)> + 'a {
    map.tiles.iter().map(|tile| {
        let cell = by_cell.get(&(tile.rx, tile.ry)).map(|i| &cells[i]);
        let (ramp, ink) = cell.map_or((0, None), |c| (c.ramp, Some(arts[c.art].radar)));
        (tile.rx, tile.ry, tile.z, ramp, ink)
    })
}

#[allow(clippy::too_many_arguments)]
fn blit_indexed(
    dst: &mut [u8],
    depth: &mut [u8],
    source_z: &[u8],
    dw: usize,
    dh: usize,
    dx: i32,
    dy: i32,
    indices: &[u8],
    iw: usize,
    ih: usize,
    palette: &Palette,
) {
    for row in 0..ih {
        for col in 0..iw {
            let px = dx + col as i32;
            let py = dy + row as i32;
            if px < 0 || py < 0 || (px as usize) >= dw || (py as usize) >= dh {
                continue;
            }
            let idx = indices[row * iw + col];
            let rgba = palette.rgba(idx, None);
            if rgba[3] == 0 {
                continue;
            }
            let o = ((py as usize) * dw + (px as usize)) * 4;
            dst[o..o + 4].copy_from_slice(&rgba);
            if !depth.is_empty() {
                depth[o / 4] = source_z.get(row * iw + col).copied().unwrap_or(u8::MAX);
            }
        }
    }
}

fn world_point(rx: i32, ry: i32, z: i32) -> (i32, i32) {
    ((rx - ry) * HALF_W, (rx + ry - z) * HALF_H)
}

fn world_to_cell(wx: i32, wy: i32, z_assume: i32) -> (f64, f64) {
    let a = f64::from(wx) / f64::from(HALF_W);
    let b = f64::from(wy) / f64::from(HALF_H) + f64::from(z_assume);
    ((a + b) * 0.5, (b - a) * 0.5)
}

/// Cell of a world position on level ground, for places outside the map file.
pub(crate) fn flat_cell(wx: i32, wy: i32) -> (i32, i32) {
    let (x, y) = world_to_cell(wx, wy, 0);
    (x.floor() as i32, y.floor() as i32)
}

fn surface_of(terrain: u8) -> u8 {
    match terrain {
        TERRAIN_WATER => SURFACE_WATER,
        TERRAIN_ROCK1 | TERRAIN_ROCK2 | TERRAIN_CLIFF | TERRAIN_TUNNEL => SURFACE_BLOCKED,
        _ => SURFACE_LAND,
    }
}

fn bucket_key(rx: i32, ry: i32) -> (i32, i32) {
    (floor_div(rx, CELL_BUCKET), floor_div(ry, CELL_BUCKET))
}

fn floor_div(v: i32, d: i32) -> i32 {
    // Floor division toward −∞ for negative cell coords.
    if v >= 0 { v / d } else { -(((-v) + d - 1) / d) }
}

pub(crate) fn cell_range_for_view(
    cam: (i32, i32),
    max_z: u8,
    (width, height): (i32, i32),
) -> (i32, i32, i32, i32) {
    let corners = [(0, 0), (width, 0), (0, height), (width, height)];
    let mut min_rx = f64::INFINITY;
    let mut max_rx = f64::NEG_INFINITY;
    let mut min_ry = f64::INFINITY;
    let mut max_ry = f64::NEG_INFINITY;
    for z_assume in [0_i32, i32::from(max_z)] {
        for &(px, py) in &corners {
            let wx = px + cam.0 - ORIGIN_X;
            let wy = py + cam.1 - ORIGIN_Y;
            let (rx, ry) = world_to_cell(wx, wy, z_assume);
            if rx < min_rx {
                min_rx = rx;
            }
            if rx > max_rx {
                max_rx = rx;
            }
            if ry < min_ry {
                min_ry = ry;
            }
            if ry > max_ry {
                max_ry = ry;
            }
        }
    }
    let margin = 2 + (VIEW_PAD + HALF_H - 1) / HALF_H;
    (
        (min_rx.floor() as i32).saturating_sub(margin),
        (max_rx.ceil() as i32).saturating_add(margin),
        (min_ry.floor() as i32).saturating_sub(margin),
        (max_ry.ceil() as i32).saturating_add(margin),
    )
}

/// Test-only terrain with real parcels, surface classes, and `by_cell` index.
///
/// `cells` entries are `(rx, ry, z, terrain)`. Does not construct private
/// `CamRect` / `PlayRect` from other modules — those stay inside this helper.
#[cfg(test)]
pub(crate) fn test_terrain_with_map(
    width: i32,
    height: i32,
    local: [i32; 4],
    cells: Vec<(i32, i32, u8, u8)>,
) -> Terrain {
    use rera21_assets::map::MapTile;
    use std::collections::BTreeMap;

    // (rx, ry, z, terrain); dx/dy from packing: dx=rx-ry+W-1, dy=rx+ry-W-1
    let mut map = Map {
        width: width.max(0) as usize,
        height: height.max(0) as usize,
        theater: "TEMPERATE".into(),
        local,
        tiles: Vec::new(),
        waypoints: BTreeMap::new(),
        overlays: Vec::new(),
    };
    let mut out_cells = Vec::new();
    let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    let mut by_dxdy: HashMap<(i32, i32), (i32, i32)> = HashMap::new();
    let mut max_z = 0u8;
    // One art slot per distinct terrain class so radar colours stay distinguishable.
    let mut art_for_terrain: HashMap<u8, usize> = HashMap::new();
    let mut arts: Vec<Art> = Vec::new();
    for (rx, ry, z, terrain) in cells {
        let dx = rx - ry + width - 1;
        let dy = rx + ry - width - 1;
        map.tiles.push(MapTile {
            rx,
            ry,
            dx,
            dy,
            index: 0,
            sub: 0,
            z,
        });
        let art = *art_for_terrain.entry(terrain).or_insert_with(|| {
            let id = arts.len();
            let color = synthetic_radar_color(terrain);
            arts.push(Art {
                depth: Box::default(),
                runs: Default::default(),
                image: Image::new(1, 1, vec![color[0], color[1], color[2], 255]),
                ox: 0,
                oy: 0,
                bw: 1,
                bh: 1,
                terrain,
                ramp: 0,
                radar: color,
            });
            id
        });
        let order = (rx + ry) * 1024 + i32::from(z);
        let idx = out_cells.len();
        out_cells.push(Cell {
            bridge_column: false,
            open_water: false,
            morphable: true,
            allow_tiberium: false,
            rx,
            ry,
            dx,
            dy,
            z,
            terrain,
            ramp: 0,
            art,
            order,
        });
        by_dxdy.insert((dx, dy), (rx, ry));
        buckets.entry(bucket_key(rx, ry)).or_default().push(idx);
        max_z = max_z.max(z);
    }
    if arts.is_empty() {
        arts.push(Art {
            depth: Box::default(),
            runs: Default::default(),
            image: Image::new(1, 1, vec![0, 0, 0, 0]),
            ox: 0,
            oy: 0,
            bw: 1,
            bh: 1,
            terrain: 0,
            ramp: 0,
            radar: [0, 0, 0],
        });
    }
    let view = MapView::new((width, height), local);
    let by_cell = CellIndex::build(&out_cells);
    let radar = Radar::new(view, radar_cells(&map, &by_cell, &out_cells, &arts));
    Terrain {
        banks: Default::default(),
        map,
        scenario_title: None,
        ground_palette: Palette {
            colors: [[0; 3]; 256],
        },
        missing: 0,
        cells: out_cells,
        by_cell,
        buckets,
        arts,
        max_z,
        sites: HashMap::new(),
        view,
        radar,
    }
}

#[cfg(test)]
impl Terrain {
    pub(crate) fn set_test_ramp(&mut self, x: i32, y: i32, ramp: u8) {
        let index = self.by_cell.get(&(x, y)).unwrap();
        self.cells[index].ramp = ramp;
    }
}

#[cfg(test)]
fn synthetic_radar_color(terrain: u8) -> [u8; 3] {
    match terrain {
        TERRAIN_WATER => [40, 90, 200],
        TERRAIN_ROCK1 | TERRAIN_ROCK2 | TERRAIN_CLIFF | TERRAIN_TUNNEL => [90, 80, 70],
        0 => [48, 140, 48],
        t => [
            t.wrapping_mul(37).saturating_add(40),
            t.wrapping_mul(17).saturating_add(60),
            t.wrapping_mul(11).saturating_add(50),
        ],
    }
}

#[cfg(test)]
mod tests;
