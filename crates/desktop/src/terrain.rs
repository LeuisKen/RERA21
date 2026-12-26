//! Isometric terrain from theater INI, palette, and TMP tiles.
//!
//! Tile numbering, variants, isometric cell projection, pick, and surface
//! classification. Unique TMP art is cached; draw culls by cell buckets.
//! Missing TMP sub-slots are counted, never invented.

mod bounds;
pub(crate) mod occlusion;
pub(crate) mod radar;

use crate::canvas::{Canvas, Image};
use crate::library::Library;
use radar::Radar;
use rera21_assets::ini::{Ini, TileSet};
use rera21_assets::map::{Map, MapTile};
use rera21_assets::pal::Palette;
use rera21_assets::tmp::{Tile as TmpTile, Tmp};
use rera21_match::battle::MapView;
use std::collections::HashMap;

const HALF_W: i32 = 30;
pub(crate) const HALF_H: i32 = 15;
const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const VIEW_PAD: i32 = 160;
const CELL_BUCKET: i32 = 16;
const PICK_RADIUS: i32 = 3;

const TERRAIN_TUNNEL: u8 = 5;
const TERRAIN_ROCK1: u8 = 7;
const TERRAIN_ROCK2: u8 = 8;
const TERRAIN_WATER: u8 = 9;
const TERRAIN_CLIFF: u8 = 15;

/// No cell / unmapped.
pub const SURFACE_VOID: u8 = 0;
/// Walkable land (clear, road, shore, rough, …).
pub const SURFACE_LAND: u8 = 1;
/// Water.
pub const SURFACE_WATER: u8 = 2;
/// Rock / cliff / tunnel (impassable solid).
pub const SURFACE_BLOCKED: u8 = 3;

struct TheaterSpec {
    ini: &'static str,
    pal: &'static str,
    ext: &'static str,
    /// Brightness of the ground on the small map.
    radar_gain: f32,
}

struct Art {
    image: Image,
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

/// Reuse only immutable terrain pixels. Decorations, lights, shroud and units
/// are drawn afterwards, so changes to them never invalidate this cache.
#[derive(Default)]
pub(crate) struct GroundFrame {
    lighting: (Option<rera21_match::battle::SceneLight>, u64, u64),
    frame: Option<((i32, i32), Vec<u8>)>,
    /// Byte offset of the viewport origin in the circular RGBA buffer.
    start: usize,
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
        let key = light.key();
        let relight = self.lighting != key;
        self.lighting = key;
        let Some((origin, pixels)) = &mut self.frame else {
            c.clear([0, 0, 0, 255]);
            let surface = std::sync::Arc::make_mut(&mut self.surface);
            surface.reset();
            land.draw(c, cam, None, light, Some(surface));
            self.frame = Some((cam, c.pixels.clone()));
            return;
        };
        if *origin == cam {
            if relight {
                // Only the colours changed. Depth is a property of the terrain.
                c.clear([0, 0, 0, 255]);
                land.draw(c, cam, None, light, None);
                pixels.copy_from_slice(&c.pixels);
                self.start = 0;
            } else {
                let (end, begin) = pixels.split_at(self.start);
                let (head, tail) = c.pixels.split_at_mut(begin.len());
                head.copy_from_slice(begin);
                tail.copy_from_slice(end);
            }
            return;
        }
        let surface = std::sync::Arc::make_mut(&mut self.surface);
        let dx = cam.0.saturating_sub(origin.0);
        let dy = cam.1.saturating_sub(origin.1);
        let w = VIEW_W.min(c.w as i32);
        let h = VIEW_H.min(c.h as i32);
        if !relight && dx.unsigned_abs() < w as u32 && dy.unsigned_abs() < h as u32 {
            let left = (-dx).max(0);
            let top = (-dy).max(0);
            let right = w - dx.max(0);
            let bottom = h - dy.max(0);
            // Only the exposed edges and the sidebar need a fresh background.
            // Pixels in the retained rectangle get overwritten after the draw.
            c.labels.clear();
            let black = [0, 0, 0, 255];
            c.rect(0, 0, c.w as i32, top, black);
            c.rect(0, bottom, c.w as i32, c.h as i32 - bottom, black);
            c.rect(0, top, left, bottom - top, black);
            c.rect(right, top, c.w as i32 - right, bottom - top, black);
            // Render only tiles intersecting an exposed edge, then overwrite
            // the retained rectangle to avoid double blending clipped edges.
            surface.scroll(dx, dy);
            land.draw(
                c,
                cam,
                Some((left, top, right, bottom)),
                light,
                Some(surface),
            );

            // Scroll the origin, leaving retained texels in place. Split once
            // at the wrap point, then update only the newly exposed margins.
            let stride = c.w * 4;
            let delta = dy as isize * stride as isize + dx as isize * 4;
            self.start = (self.start as isize + delta).rem_euclid(pixels.len() as isize) as usize;
            let (end, begin) = pixels.split_at_mut(self.start);
            let (head, tail) = c.pixels.split_at_mut(begin.len());
            let mut offset = 0;
            for (dst, src) in [(head, begin), (tail, end)] {
                let mut at = 0;
                while at < dst.len() {
                    let row = offset / stride;
                    let x = offset % stride;
                    let n = (stride - x).min(dst.len() - at);
                    let target = &mut dst[at..at + n];
                    let cache = &mut src[at..at + n];
                    if (top as usize..bottom as usize).contains(&row) {
                        let l = (left as usize * 4).saturating_sub(x).min(n);
                        let r = (right as usize * 4).saturating_sub(x).min(n);
                        cache[..l].copy_from_slice(&target[..l]);
                        target[l..r].copy_from_slice(&cache[l..r]);
                        cache[r..].copy_from_slice(&target[r..]);
                    } else {
                        cache.copy_from_slice(target);
                    }
                    at += n;
                    offset += n;
                }
            }
        } else {
            c.clear([0, 0, 0, 255]);
            surface.reset();
            land.draw(c, cam, None, light, Some(surface));
            pixels.copy_from_slice(&c.pixels);
            self.start = 0;
        }
        *origin = cam;
    }
}

/// Ground or deck tile beneath the pointer or occupied by a displayed unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SurfaceCell {
    pub xy: (i32, i32),
    pub lift: u8,
}

/// Loaded isometric terrain for one map.
pub struct Terrain {
    pub map: Map,
    pub(crate) scenario_title: Option<String>,
    pub(crate) ground_palette: Palette,
    /// Empty TMP sub-slots and similar soft misses (never fabricated).
    pub missing: u32,
    cells: Vec<Cell>,
    by_cell: HashMap<(i32, i32), usize>,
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
        let profile = normalize_profile(profile);
        let theater = resolve_theater(&map.theater, profile)?;
        let ini_bytes = lib.read(theater.ini)?;
        let ini = Ini::parse(&ini_bytes).map_err(|e| format!("{}: {e}", theater.ini))?;
        let sets = ini.tile_sets();
        let bridge_set = ini
            .get("General", "BridgeSet")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i))
            .or_else(|| sets.iter().find(|s| s.name.eq_ignore_ascii_case("Bridges")));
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
        let mut by_cell: HashMap<(i32, i32), usize> = HashMap::new();
        let mut missing: u32 = 0;
        let mut max_z: u8 = 0;

        let clear_tile = ini
            .get("General", "ClearTile")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i))
            .map_or(0, |set| set.first);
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
                    set.name.eq_ignore_ascii_case("Bridges"),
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
            let terrain = arts[art_id].terrain;
            let ramp = arts[art_id].ramp;
            let order = (tile.rx.saturating_add(tile.ry))
                .saturating_mul(1024)
                .saturating_add(i32::from(tile.z));
            let cell = Cell {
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
            let idx = cells.len();
            by_cell.insert((tile.rx, tile.ry), idx);
            cells.push(cell);
        }

        cells.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then(a.rx.cmp(&b.rx))
                .then(a.ry.cmp(&b.ry))
        });
        // Rebuild by_cell after sort.
        by_cell.clear();
        for (i, cell) in cells.iter().enumerate() {
            by_cell.insert((cell.rx, cell.ry), i);
        }

        let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, cell) in cells.iter().enumerate() {
            let key = bucket_key(cell.rx, cell.ry);
            buckets.entry(key).or_default().push(i);
        }

        let view = MapView::new((map.width as i32, map.height as i32), map.local);
        let radar = Radar::new(view, radar_cells(&map, &by_cell, &cells, &arts));

        let out = Self {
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
            .map_or(0, |&i| self.cells[i].terrain)
    }

    pub(crate) fn faces_bridge_column(&self, x: i32, y: i32) -> bool {
        [(x + 1, y), (x, y + 1), (x + 1, y + 1)].iter().any(|p| {
            self.by_cell
                .get(p)
                .is_some_and(|&i| self.cells[i].bridge_column)
        })
    }

    pub(crate) fn ramp_at(&self, x: i32, y: i32) -> u8 {
        self.by_cell.get(&(x, y)).map_or(0, |&i| self.cells[i].ramp)
    }

    pub(crate) fn ramps(&self) -> Vec<(i32, i32, u8)> {
        self.cells
            .iter()
            .filter(|c| c.ramp != 0)
            .map(|c| (c.rx, c.ry, c.ramp))
            .collect()
    }

    pub(crate) fn rise(&self, x: i32, y: i32, dx: i32, dy: i32) -> i32 {
        self.by_cell.get(&(x, y)).map_or(0, |&i| {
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
        self.column_contact(wx, wy, |x, y| session.bridge_height(x, y))
    }

    /// Walk the projected column from front to back, skipping straight to
    /// each successive diamond. A ramp raises the model anchor continuously,
    /// but the first occupied tile is determined by its integer base level.
    /// Test the live bridge only at the deck plane, leaving the space below
    /// it open. Keep the same half-open pixel convention at shared edges.
    fn column_contact(
        &self,
        wx: i32,
        wy: i32,
        bridge: impl Fn(i32, i32) -> Option<u8>,
    ) -> Option<SurfaceCell> {
        const DECK: i32 = 4;
        let baseline = wy;
        let mut row = baseline + (i32::from(self.max_z) + DECK) * HALF_H;
        while row >= baseline {
            let x = (2 * row + wx + HALF_W).div_euclid(2 * HALF_W);
            let y = (2 * row - wx + HALF_W).div_euclid(2 * HALF_W);
            let dx = (wx - (x - y) * HALF_W).abs();
            let first = (x + y - 1) * HALF_H + (dx + 1) / 2;
            if let Some(&index) = self.by_cell.get(&(x, y)) {
                let level = baseline + i32::from(self.cells[index].z) * HALF_H;
                let deck = level + DECK * HALF_H;
                if (first..=row).contains(&deck) && bridge(x, y) == Some(DECK as u8) {
                    return Some(SurfaceCell {
                        xy: (x, y),
                        lift: DECK as u8,
                    });
                }
                if first <= level {
                    return Some(SurfaceCell {
                        xy: (x, y),
                        lift: 0,
                    });
                }
            }
            row = first - 1;
        }
        None
    }

    /// Cell → world pixel: `((x-y)*30, (x+y-z)*15)`.
    pub fn world(&self, x: i32, y: i32) -> (i32, i32) {
        self.world_lifted(x, y, 0)
    }

    /// A bridge and the ground below it share a map cell.
    pub(crate) fn world_lifted(&self, x: i32, y: i32, lift: u8) -> (i32, i32) {
        let (wx, wy) = world_point(x, y, i32::from(self.z_at(x, y)) + i32::from(lift));
        (wx, wy - (self.rise(x, y, 0, 0) * HALF_H + 52) / 104)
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
                let Some(&idx) = self.by_cell.get(&(rx, ry)) else {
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
        let Some(&idx) = self.by_cell.get(&(x, y)) else {
            return SURFACE_VOID;
        };
        surface_of(self.cells[idx].terrain)
    }

    /// Static eligibility only. Moving units and building occupation are
    /// resolved by the simulation when it attempts to spread.
    pub(crate) fn mineral_surface(
        &self,
        width: i32,
        height: i32,
        rules: &rera21_assets::ini::Ini,
        playable: &[bool],
    ) -> Vec<rera21_match::battle::MineralSurface> {
        use rera21_match::battle::MineralSurface::{Blocked, Source, Spread};
        let buildable = rera21_match::rules::buildable_terrain(|section| {
            rules.get(section, "Buildable").is_some_and(|v| {
                let v = v.trim();
                v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
            })
        });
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
            } else if playable[i]
                && !cell.bridge_column
                && cell.allow_tiberium
                && buildable[usize::from(cell.terrain)]
            {
                Spread
            } else {
                Source
            };
        }
        for overlay in &self.map.overlays {
            if rera21_match::battle::mineral_base_for_id(overlay.id).is_none()
                && let Some(i) = index(overlay.rx, overlay.ry)
                && matches!(surface[i], Spread)
            {
                surface[i] = Source;
            }
        }
        surface
    }

    pub(crate) fn accepts_impact_mark(&self, x: i32, y: i32) -> bool {
        self.by_cell.get(&(x, y)).is_some_and(|&i| {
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
        self.by_cell.get(&(x, y)).is_some_and(|&i| {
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
            .map(|&i| (self.cells[i].dx, self.cells[i].dy))
    }

    /// Draw visible tiles onto `c`. `cam` is battlefield-center world pixels;
    /// screen = world − cam + (556, 480).
    fn draw(
        &self,
        c: &mut Canvas,
        cam: (i32, i32),
        retained: Option<(i32, i32, i32, i32)>,
        light: crate::lighting::FrameLight<'_>,
        mut surface: Option<&mut occlusion::Surface>,
    ) {
        let range = cell_range_for_view(cam, self.max_z);
        let left = -VIEW_PAD;
        let right = VIEW_W + VIEW_PAD;
        let top = -VIEW_PAD;
        let bottom = VIEW_H + VIEW_PAD;
        let bx0 = floor_div(range.0, CELL_BUCKET);
        let bx1 = floor_div(range.1, CELL_BUCKET);
        let by0 = floor_div(range.2, CELL_BUCKET);
        let by1 = floor_div(range.3, CELL_BUCKET);

        let mut visible = Vec::new();
        for by in by0..=by1 {
            for bx in bx0..=bx1 {
                let Some(bucket) = self.buckets.get(&(bx, by)) else {
                    continue;
                };
                for &idx in bucket {
                    let cell = &self.cells[idx];
                    if cell.rx < range.0
                        || cell.rx > range.1
                        || cell.ry < range.2
                        || cell.ry > range.3
                    {
                        continue;
                    }
                    let (wx, wy) = world_point(cell.rx, cell.ry, i32::from(cell.z));
                    let sx = wx - cam.0 + ORIGIN_X;
                    let sy = wy - cam.1 + ORIGIN_Y;
                    if sx < left || sx > right || sy < top || sy > bottom {
                        continue;
                    }
                    // Reject retained tiles before sorting. The original
                    // cell indices are already in painter order at load time.
                    let art = &self.arts[cell.art];
                    let dx = sx - (art.ox + art.bw / 2);
                    let dy = sy - (art.oy + art.bh / 2);
                    let (iw, ih) = (art.image.w as i32, art.image.h as i32);
                    if dx + iw <= 0 || dy + ih <= 0 || dx > VIEW_W || dy > VIEW_H {
                        continue;
                    }
                    if retained.is_some_and(|(l, t, r, b)| {
                        dx >= l && dy >= t && dx + iw <= r && dy + ih <= b
                    }) {
                        continue;
                    }
                    visible.push((idx, dx, dy));
                }
            }
        }
        visible.sort_unstable_by_key(|&(idx, _, _)| idx);
        for (idx, dx, dy) in visible {
            let cell = &self.cells[idx];
            let art = &self.arts[cell.art];
            let gain = light.at(cell.rx, cell.ry, cell.z, crate::lighting::Mode::Full, 0);
            c.blit_gain(&art.image, dx, dy, gain);
            if let Some(depth) = surface.as_deref_mut() {
                depth.tile(art, dx, dy, cell.z);
            }
        }
        if let Some(depth) = surface {
            depth.finish();
        }
    }

    pub(crate) fn z_at(&self, x: i32, y: i32) -> u8 {
        self.by_cell
            .get(&(x, y))
            .map(|&i| self.cells[i].z)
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
    by_cell: &'a HashMap<(i32, i32), usize>,
    cells: &'a [Cell],
    arts: &'a [Art],
) -> impl Iterator<Item = (i32, i32, u8, u8, Option<[u8; 3]>)> + 'a {
    map.tiles.iter().map(|tile| {
        let cell = by_cell.get(&(tile.rx, tile.ry)).map(|&i| &cells[i]);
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

fn cell_range_for_view(cam: (i32, i32), max_z: u8) -> (i32, i32, i32, i32) {
    let corners = [(0, 0), (VIEW_W, 0), (0, VIEW_H), (VIEW_W, VIEW_H)];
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
    let mut by_cell: HashMap<(i32, i32), usize> = HashMap::new();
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
        by_cell.insert((rx, ry), idx);
        by_dxdy.insert((dx, dy), (rx, ry));
        buckets.entry(bucket_key(rx, ry)).or_default().push(idx);
        max_z = max_z.max(z);
    }
    if arts.is_empty() {
        arts.push(Art {
            depth: Box::default(),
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
    let radar = Radar::new(view, radar_cells(&map, &by_cell, &out_cells, &arts));
    Terrain {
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
mod tests {
    use super::*;
    use crate::canvas::as_pixels;

    fn terrain_with_cells(cells: Vec<(i32, i32, u8, u8)>) -> Terrain {
        terrain_with_map(50, 50, [2, 4, 40, 40], cells)
    }

    fn terrain_with_map(
        width: i32,
        height: i32,
        local: [i32; 4],
        cells: Vec<(i32, i32, u8, u8)>,
    ) -> Terrain {
        test_terrain_with_map(width, height, local, cells)
    }

    #[test]
    fn ore_spread_static_surface_respects_land_tileset_and_overlays() {
        use rera21_match::battle::MineralSurface::{Blocked, Source, Spread};
        let mut land = terrain_with_cells((41..50).map(|x| (x, 50, 0, 1)).collect());
        for cell in &mut land.cells {
            cell.allow_tiberium = cell.rx != 42;
            if cell.rx == 43 {
                cell.ramp = 1;
            }
            if cell.rx == 44 {
                cell.terrain = 9;
            }
            if cell.rx == 45 {
                cell.bridge_column = true;
            }
        }
        land.map.overlays.push(rera21_assets::map::Overlay {
            rx: 46,
            ry: 50,
            id: 1,
            data: 0,
        });
        land.map.overlays.push(rera21_assets::map::Overlay {
            rx: 49,
            ry: 50,
            id: 27,
            data: 3,
        });
        let mut mask = vec![true; 100 * 100];
        mask[5047] = false;
        let rules = rera21_assets::ini::Ini::parse(b"[Clear]\nBuildable=yes\n").unwrap();
        let cells = land.mineral_surface(100, 100, &rules, &mask);
        assert_eq!(
            cells[5040..5050],
            [
                Blocked, Spread, Source, Blocked, Source, Source, Source, Source, Spread, Spread,
            ]
        );
    }

    #[test]
    fn impact_marks_follow_flat_morphable_tiles_inside_the_map_diamond() {
        let mut land = terrain_with_cells(vec![
            (1, 50, 0, 13),
            (50, 1, 0, 13),
            (75, 75, 0, 13),
            (50, 50, 0, 13),
            (50, 51, 0, TERRAIN_WATER),
            (51, 50, 0, TERRAIN_ROCK1),
            (51, 1, 0, 13),
            (76, 75, 0, 13),
        ]);
        assert!(!land.in_playable(1, 50));
        for (x, y) in [(1, 50), (50, 1), (75, 75), (50, 50), (51, 50)] {
            assert!(land.accepts_impact_mark(x, y));
        }
        for (x, y) in [(51, 1), (76, 75), (50, 49)] {
            assert!(!land.accepts_impact_mark(x, y));
        }
        for (x, y) in [(50, 50), (50, 51)] {
            let i = land.by_cell[&(x, y)];
            land.cells[i].morphable = false;
            assert!(!land.accepts_impact_mark(x, y));
            land.cells[i].morphable = true;
            land.cells[i].ramp = 1;
            assert!(!land.accepts_impact_mark(x, y));
        }
    }

    #[test]
    fn scrolling_ground_matches_clean_redraw_over_edges_and_jumps() {
        let mut land = terrain_with_cells(
            (6..=44)
                .flat_map(|x| (7..=43).map(move |y| (x, y, 0, (x % 3) as u8)))
                .collect(),
        );
        for (i, art) in land.arts.iter_mut().enumerate() {
            art.image = Image::new(49, 26, [86, 140, 172, 155 + 50 * i as u8].repeat(49 * 26));
            art.depth = vec![(i + 1) as u8; 49 * 26].into();
            art.bw = 49;
            art.bh = 26;
        }
        let mut cache = GroundFrame::default();
        let mut actual = Canvas::new();
        let mut expected = Canvas::new();
        let mut prev = None;
        let mut prior_pixels = Vec::new();
        let mut prior_gain = None;
        for (x, y, ambient) in [
            (0, 750, 0),
            (1, 750, 0),
            (1, 750, 0),
            (0, 750, 0),
            (7, 750, 0),
            (7, 738, 0),
            (-14, 752, 0),
            (-44, 722, 0),
            (-44, 722, 650),
            (-44, 722, 1000),
            (-44, 722, 0),
            (0, 750, 0),
            (555, 1200, 0),
            (0, 750, 0),
            (1210, 610, 0),
            (0, 750, 0),
            (44, 722, 650),
            (44, 721, 650),
            (44, 721, 650),
            (44, 722, 1000),
        ] {
            let cam = (x, y);
            let light = if ambient == 0 {
                crate::lighting::FrameLight::default()
            } else {
                crate::lighting::FrameLight::test_ambient(ambient)
            };
            let retained = (prev == Some(cam)).then(|| cache.surface.clone());
            // The fixture is flat. Default lighting and full ambient both have unit gain.
            let gain = light.at(0, 0, 0, crate::lighting::Mode::Full, 0);
            actual.clear([255, 0, 0, 255]);
            cache.paint(&mut actual, &land, cam, light);
            if let Some(before) = retained {
                assert!(std::sync::Arc::ptr_eq(&before, &cache.surface));
                assert_eq!(actual.pixels != prior_pixels, prior_gain != Some(gain));
            }
            prior_pixels.clone_from(&actual.pixels);
            prev = Some(cam);
            prior_gain = Some(gain);
            expected.clear([0, 0, 0, 255]);
            let mut surface = occlusion::Surface::default();
            surface.reset();
            land.draw(&mut expected, cam, None, light, Some(&mut surface));
            assert!(
                *cache.surface == surface,
                "cached terrain depth drifted at {cam:?}"
            );
            assert!(as_pixels(&expected.pixels).iter().any(|p| p[0] != 0));
            assert!(
                expected.pixels == actual.pixels,
                "ground diverged at {cam:?}"
            );
        }
    }

    #[test]
    fn airborne_body_and_shadow_follow_the_subcell_on_a_slope() {
        let mut land = test_terrain_with_map(12, 12, [0, 0, 12, 12], vec![(5, 5, 2, 0)]);
        let i = land.by_cell[&(5, 5)];
        land.cells[i].ramp = 17;
        let ((x, y), drop) = crate::motion::infantry_projection(&land, (5, 5), 0., (0., 0.), 500);
        assert_eq!((x, y), (0, 150 - 110));
        assert_eq!((x, y + drop), (0, 150 - 37));
        land.cells[i].ramp = 1;
        for dx in [-95, 0, 100] {
            let offset = (f64::from(dx), 0.);
            let ((x, y), drop) = crate::motion::infantry_projection(&land, (5, 5), 0., offset, 500);
            let floor = 208 + land.rise(5, 5, dx, 0);
            let contact = crate::motion::project_leptons(1280. + offset.0, 1280., f64::from(floor));
            assert_eq!((x, y + drop), contact);
        }
    }

    #[test]
    fn cell_corners_follow_the_ramp_direction_and_height() {
        let mut land = test_terrain_with_map(12, 12, [0, 0, 12, 12], vec![(5, 5, 2, 0)]);
        let i = land.by_cell[&(5, 5)];
        let base = (0, (10 - 2) * HALF_H);
        for (ramp, lifts) in [
            (0, [0, 0, 0, 0]),
            (1, [0, 15, 15, 0]),
            (2, [0, 0, 15, 15]),
            (3, [15, 0, 0, 15]),
            (4, [15, 15, 0, 0]),
            (5, [0, 0, 15, 0]),
            (15, [30, 15, 0, 15]),
        ] {
            land.cells[i].ramp = ramp;
            assert_eq!(land.surface_corners(5, 5), (base, lifts), "ramp {ramp}");
        }
    }

    #[test]
    fn pointer_column_resolves_the_front_edge_on_a_descending_slope() {
        let mut land = terrain_with_cells(
            (37..=43)
                .flat_map(|x| (37..=43).map(move |y| (x, y, (43 - x) as u8, 0)))
                .collect(),
        );
        for cell in &mut land.cells {
            cell.ramp = 3;
        }
        let (x, y) = world_point(40, 40, 3);
        assert_eq!(land.world(40, 40), (x, y - 8));
        let center = Some(SurfaceCell {
            xy: (40, 40),
            lift: 0,
        });
        let pick = |dx, dy| land.column_contact(x + dx, y + dy, |_, _| None);
        // Both sides touch the raised model. Only the side above lower
        // terrain continues to own the strip in front of the base tile.
        for dx in [-20, 20] {
            assert_ne!(pick(dx, -7), center);
            assert_eq!(pick(dx, -3), center);
            assert_eq!(pick(dx, 1), center);
        }
        assert_ne!(pick(-20, 5), center);
        assert_eq!(pick(20, 11), center);
        assert_eq!(pick(-15, 6), center);
        assert_ne!(pick(-15, 11), center);
    }

    #[test]
    fn pointer_column_distinguishes_water_from_a_live_deck_and_a_removed_deck() {
        let land = terrain_with_cells(
            (35..=45)
                .flat_map(|x| (35..=45).map(move |y| (x, y, 0, TERRAIN_WATER)))
                .collect(),
        );
        let bridge = |x, y| ((x, y) == (40, 40)).then_some(4);
        let (x, y) = land.world(40, 40);
        assert_eq!(
            land.column_contact(x, y - 60, bridge),
            Some(SurfaceCell {
                xy: (40, 40),
                lift: 4
            })
        );
        assert_eq!(
            land.column_contact(x, y, bridge),
            Some(SurfaceCell {
                xy: (40, 40),
                lift: 0
            })
        );
        assert_eq!(
            land.column_contact(x, y - 60, |_, _| None),
            Some(SurfaceCell {
                xy: (38, 38),
                lift: 0
            })
        );
    }

    #[test]
    fn slope_centres_pick_and_deck_projection_filters_the_front_bank() {
        let mut land = test_terrain_with_map(
            12,
            12,
            [0, 0, 12, 12],
            vec![(5, 5, 2, 0), (7, 7, 6, 0), (9, 6, 2, 0)],
        );
        let (wx, wy) = land.world(5, 5);
        assert_eq!(land.pick(wx, wy), Some((7, 7)));
        assert_eq!(
            land.pick_where(wx, wy, |x, y| (x, y) == (5, 5)),
            Some((5, 5))
        );
        let i = land.by_cell[&(9, 6)];
        land.cells[i].ramp = 3;
        assert_eq!(land.rise(9, 6, 0, 0), 52);
        let (sx, sy) = land.world(9, 6);
        assert_eq!(land.pick(sx, sy), Some((9, 6)));
    }

    #[test]
    fn cliff_back_probes_only_change_supported_terrain_at_a_four_level_drop() {
        let mut land = test_terrain_with_map(
            12,
            12,
            [0, 0, 12, 12],
            vec![(5, 5, 2, 0), (5, 4, 6, 0), (7, 7, 3, 0), (7, 6, 6, 0)],
        );
        land.apply_cliff_back(0);
        assert_eq!(land.terrain_byte(5, 5), 0);
        land.apply_cliff_back(2);
        assert_eq!(land.terrain_byte(5, 5), TERRAIN_ROCK1);
        assert_eq!(land.terrain_byte(7, 7), 0);
    }

    #[test]
    fn world_matches_iso_formula_with_height() {
        let land = terrain_with_cells(vec![(3, 1, 2, 13)]);
        assert_eq!(land.world(3, 1), ((3 - 1) * 30, (3 + 1 - 2) * 15));
        assert_eq!(land.world(0, 0), (0, 0));
    }

    #[test]
    fn max_z_exposes_load_time_height_cap() {
        let land = terrain_with_cells(vec![(0, 0, 0, 13), (1, 0, 3, 13), (2, 0, 1, 13)]);
        assert_eq!(land.max_z(), 3);
        let empty = terrain_with_cells(Vec::new());
        assert_eq!(empty.max_z(), 0);
    }

    #[test]
    fn surface_classifies_void_land_water_blocked() {
        let land = terrain_with_cells(vec![
            (1, 1, 0, 13),             // Clear → land
            (2, 1, 0, TERRAIN_WATER),  // water
            (3, 1, 0, TERRAIN_ROCK1),  // blocked
            (4, 1, 0, TERRAIN_CLIFF),  // blocked
            (5, 1, 0, TERRAIN_TUNNEL), // blocked
        ]);
        assert_eq!(land.surface(0, 0), SURFACE_VOID);
        assert_eq!(land.surface(1, 1), SURFACE_LAND);
        assert_eq!(land.surface(2, 1), SURFACE_WATER);
        assert_eq!(land.surface(3, 1), SURFACE_BLOCKED);
        assert_eq!(land.surface(4, 1), SURFACE_BLOCKED);
        assert_eq!(land.surface(5, 1), SURFACE_BLOCKED);
    }

    #[test]
    fn pick_hits_cell_at_its_world_point() {
        let land = terrain_with_cells(vec![(4, 2, 0, 13), (5, 2, 1, 13)]);
        let (wx, wy) = land.world(4, 2);
        assert_eq!(land.pick(wx, wy), Some((4, 2)));
        let (wx2, wy2) = land.world(5, 2);
        assert_eq!(land.pick(wx2, wy2), Some((5, 2)));
        assert_eq!(land.pick(10_000, 10_000), None);
    }

    #[test]
    fn pad2_and_stable_index_match_land_rules() {
        assert_eq!(pad2(1), "01");
        assert_eq!(pad2(10), "10");
        assert_eq!(pad2(100), "100");
        assert_eq!(stable_index(0, 0, 1), 0);
        assert_eq!(stable_index(1, 2, 3), {
            let mut n = imul(1, 374_761_393) ^ imul(2, 668_265_263);
            n ^= n >> 13;
            (n as u32 as usize) % 3
        });
    }

    #[test]
    fn tile_looks_repeat_every_four_cells() {
        let row = |y, count| {
            (0..5)
                .map(|x| variant_index((x, y), 0, (1, 1), count))
                .collect::<Vec<_>>()
        };
        assert_eq!(row(0, 4), [0, 1, 2, 3, 0]);
        assert_eq!(row(1, 4), [3, 2, 1, 0, 3]);
        assert_eq!(row(6, 2), [0, 1, 0, 1, 0]);
        // The last cells of a two by two tile at (6, 4) count as place (3, 2).
        let tile = |sub, dx, dy| variant_index((6 + dx, 4 + dy), sub, (2, 2), 4);
        assert_eq!([tile(1, 1, 0), tile(2, 0, 1), tile(3, 1, 1)], [1; 3]);
        assert_eq!(tile(0, 0, 0), 2);
    }

    #[test]
    fn find_set_covers_index_ranges() {
        let sets = vec![
            TileSet {
                morphable: false,
                allow_tiberium: false,
                first: 0,
                count: 4,
                file: "clear".into(),
                name: "Clear".into(),
            },
            TileSet {
                morphable: false,
                allow_tiberium: false,
                first: 4,
                count: 2,
                file: "water".into(),
                name: "Water".into(),
            },
        ];
        assert_eq!(find_set(&sets, 0).unwrap().file, "clear");
        assert_eq!(find_set(&sets, 3).unwrap().file, "clear");
        assert_eq!(find_set(&sets, 4).unwrap().file, "water");
        assert!(find_set(&sets, 6).is_none());
    }

    /// One 4x2 block per slot. `None` leaves the slot empty.
    fn tmp_file(slots: &[Option<(u8, u8)>]) -> Vec<u8> {
        let mut file = Vec::new();
        for v in [1, slots.len() as i32, 4, 2] {
            file.extend(v.to_le_bytes());
        }
        let mut blocks = Vec::new();
        for slot in slots {
            let at = 16 + 4 * slots.len() + blocks.len();
            file.extend((if slot.is_some() { at as u32 } else { 0 }).to_le_bytes());
            let Some((terrain, ramp)) = slot else {
                continue;
            };
            blocks.extend([0; 40]);
            blocks.extend([0, *terrain, *ramp, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            blocks.extend([1; 4]);
        }
        file.extend(blocks);
        file
    }

    /// Loads one row of cells, given as (tile index, sub-tile, height).
    fn load_row(general: &str, cells: &[(usize, usize, u8)]) -> Terrain {
        use rera21_assets::mix::hash_filename;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let mix = |names: &[&str], body: &[u8]| {
            let mut out = (names.len() as u16).to_le_bytes().to_vec();
            out.extend(((names.len() * body.len()) as u32).to_le_bytes());
            for (i, name) in names.iter().enumerate() {
                out.extend(hash_filename(name).to_le_bytes());
                out.extend(((i * body.len()) as u32).to_le_bytes());
                out.extend((body.len() as u32).to_le_bytes());
            }
            out.extend(body.repeat(names.len()));
            out
        };
        let nested = mix(&["c.ini"], b"1");
        let ini = format!(
            "[General]\n{general}\n\
             [TileSet0000]\nSetName=Clear\nFileName=clear\nTilesInSet=1\nMorphable=true\nAllowTiberium=true\n\
             [TileSet0001]\nSetName=Road\nFileName=road\nTilesInSet=2\nMarbleMadness=2\n\
             [TileSet0002]\nSetName=Grid Road\nFileName=grid\nTilesInSet=2\nNonMarbleMadness=1\n\
             [TileSet0003]\nSetName=Sand\nFileName=sand\nTilesInSet=1\n"
        );
        let files: [(&str, Vec<u8>); 10] = [
            ("language.mix", mix(&["cache.mix"], &nested)),
            (
                "ra2.mix",
                mix(
                    &[
                        "cache.mix",
                        "load.mix",
                        "local.mix",
                        "neutral.mix",
                        "conquer.mix",
                        "generic.mix",
                        "isogen.mix",
                        "cameo.mix",
                    ],
                    &nested,
                ),
            ),
            ("multi.mix", mix(&["m.ini"], b"1")),
            ("isotem.pal", vec![8; 768]),
            ("temperat.ini", ini.into_bytes()),
            ("clear01.tem", tmp_file(&[Some((13, 0))])),
            ("road01.tem", tmp_file(&[Some((11, 3)), None])),
            ("road02.tem", tmp_file(&[Some((11, 0))])),
            ("grid02.tem", tmp_file(&[Some((12, 0))])),
            ("sand01.tem", tmp_file(&[Some((14, 0))])),
        ];
        let root = std::env::temp_dir().join(format!(
            "rera21-terrain-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        for (name, bytes) in files {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let tiles = cells
            .iter()
            .zip(1..)
            .map(|(&(index, sub, z), i)| MapTile {
                rx: i,
                ry: 9 - i,
                dx: 2 * i - 2,
                dy: 0,
                index,
                sub,
                z,
            })
            .collect();
        let map = Map {
            width: 8,
            height: 8,
            theater: "TEMPERATE".into(),
            local: [0, 0, 8, 8],
            tiles,
            waypoints: Default::default(),
            overlays: Vec::new(),
        };
        let land = Terrain::load(&lib, "ra2", map);
        let _ = std::fs::remove_dir_all(&root);
        land.expect("land")
    }

    /// Terrain byte, ramp, height, craters, ore spread.
    fn ground(land: &Terrain, x: i32) -> (u8, u8, u8, bool, bool) {
        let cell = &land.cells[land.by_cell[&(x, 9 - x)]];
        (
            cell.terrain,
            cell.ramp,
            cell.z,
            cell.morphable,
            cell.allow_tiberium,
        )
    }

    #[test]
    fn a_tile_without_a_picture_is_clear_ground_at_its_own_height() {
        let land = load_row(
            "ClearTile=0",
            &[
                (1, 0, 2),  // has a picture
                (3, 0, 2),  // no file, although the set names a set that has one
                (99, 0, 3), // beyond the last set
                (1, 1, 4),  // empty slot
                (1, 7, 5),  // beyond the last slot
                (4, 0, 0),  // a grid tile that has a file
            ],
        );
        let clear = |z| (13, 0, z, true, true);
        assert_eq!(
            (1..=6).map(|x| ground(&land, x)).collect::<Vec<_>>(),
            [
                (11, 3, 2, false, false),
                clear(2),
                clear(3),
                clear(4),
                clear(5),
                (12, 0, 0, false, false),
            ]
        );
        assert_eq!(land.missing, 0);
    }

    #[test]
    fn the_theater_names_the_clear_ground() {
        assert_eq!(
            ground(&load_row("ClearTile=3", &[(3, 0, 1)]), 1),
            (14, 0, 1, false, false)
        );
        for general in ["", "ClearTile=9"] {
            assert_eq!(
                ground(&load_row(general, &[(3, 0, 1)]), 1),
                (13, 0, 1, true, true),
                "{general}"
            );
        }
    }

    #[test]
    fn theater_resolve_rejects_unknown_and_ra2_only_gaps() {
        assert!(resolve_theater("TEMPERATE", "yuri").is_ok());
        assert!(resolve_theater("desert", "yuri").is_ok());
        assert!(resolve_theater("desert", "ra2").is_err());
        assert!(resolve_theater("bogus", "yuri").is_err());
    }

    #[test]
    fn compose_art_applies_palette_and_extra_offset() {
        let mut colors = [[0u8; 3]; 256];
        colors[1] = [10, 20, 30];
        colors[2] = [40, 50, 60];
        let pal = Palette { colors };
        let tile = TmpTile {
            x: 2,
            y: 2,
            extra_x: 0,
            extra_y: 0,
            extra_width: 2,
            extra_height: 1,
            height: 0,
            terrain: 13,
            ramp: 0,
            breakable: false,
            radar_left: [100, 120, 80],
            radar_right: [90, 110, 70],
            pixels: vec![1, 0, 0, 1],
            extra: vec![2, 2],
            z: vec![3, 4, 5, 6],
            extra_z: vec![7, 8],
        };
        let art = compose_art(2, 2, &tile, &pal, 1.0).expect("compose");
        assert_eq!(art.terrain, 13);
        assert_eq!(art.ox, 2);
        assert_eq!(art.oy, 2);
        assert!(art.image.w >= 2);
        assert!(art.image.h >= 2);
        // Main pixel (0,0) lands at (ox,oy) with palette index 1.
        let o = ((art.oy as usize) * art.image.w + art.ox as usize) * 4;
        assert_eq!(&art.image.pixels[o..o + 4], &[10, 20, 30, 255]);
        assert_eq!(&art.depth[..2], &[7, 8]);
        assert_eq!(art.depth[o / 4], 3);
        assert_eq!(art.depth[o / 4 + 1], u8::MAX);
        let mut overlap = tile;
        overlap.extra_x = overlap.x;
        overlap.extra_y = overlap.y;
        overlap.extra = vec![0, 2];
        let shared = compose_art(2, 2, &overlap, &pal, 0.8).unwrap();
        assert_eq!(&*shared.depth, &[3, 8, u8::MAX, 6]);
        // The small map halves the header colour, after the theater's gain.
        assert_eq!(art.radar, [50, 60, 40]);
        assert_eq!(shared.radar, [40, 48, 32]);
    }

    #[test]
    fn floor_div_handles_negatives_for_buckets() {
        assert_eq!(floor_div(15, 16), 0);
        assert_eq!(floor_div(16, 16), 1);
        assert_eq!(floor_div(-1, 16), -1);
        assert_eq!(floor_div(-16, 16), -1);
        assert_eq!(floor_div(-17, 16), -2);
    }

    #[test]
    fn in_playable_edge_cells_inclusive_and_void_outside() {
        // Invert dx=rx-ry+W-1, dy=rx+ry-W-1 → rx=(dx+dy)/2+1, ry=dy+W+1-rx.
        // Diamond cells need even dx+dy; use min corner and max-x on same dy.
        let width = 50_i32;
        let view = MapView::new((width, 50), [2, 4, 40, 40]);
        struct Edges {
            x: i32,
            y: i32,
            w: i32,
            h: i32,
        }
        let b = Edges {
            x: 2 * view.x,
            y: 2 * view.y,
            w: 2 * view.w - 2,
            h: 2 * view.h + 1,
        };
        let to_rx_ry = |dx: i32, dy: i32| {
            let rx = (dx + dy) / 2 + 1;
            let ry = dy + width + 1 - rx;
            (rx, ry)
        };
        let dy_edge = b.y; // same parity as b.x for a real cell
        let (rx_min, ry_min) = to_rx_ry(b.x, dy_edge);
        let (rx_max, ry_max) = to_rx_ry(b.x + b.w, dy_edge);
        let (rx_out, ry_out) = to_rx_ry(b.x - 2, dy_edge);
        let mid_dx = b.x + (b.w / 2) / 2 * 2; // keep even offset from b.x
        let mid_dy = b.y + (b.h / 2) / 2 * 2;
        let (rx_mid, ry_mid) = to_rx_ry(mid_dx, mid_dy);
        let land = terrain_with_map(
            width,
            50,
            [2, 4, 40, 40],
            vec![
                (rx_min, ry_min, 0, 13),
                (rx_max, ry_max, 0, 13),
                (rx_out, ry_out, 0, 13),
                (rx_mid, ry_mid, 0, 13),
            ],
        );
        assert!(land.in_playable(rx_min, ry_min), "min x inclusive");
        assert!(land.in_playable(rx_max, ry_max), "max x inclusive");
        assert!(!land.in_playable(rx_out, ry_out), "outside B");
        assert!(land.in_playable(rx_mid, ry_mid));
        assert!(!land.in_playable(0, 0), "missing cell");
        assert!(!land.in_playable(99, 99));
        // z lifts dy-z below B.y (use dy=b.y+2 so parity matches b.x).
        let (rx_z, ry_z) = to_rx_ry(b.x, b.y + 2);
        let land_z = terrain_with_map(width, 50, [2, 4, 40, 40], vec![(rx_z, ry_z, 3, 13)]);
        // dy-z = (b.y+2)-3 = b.y-1 → outside below min y.
        assert!(!land_z.in_playable(rx_z, ry_z));
    }

    #[test]
    fn reopening_moves_orders_camera_and_small_map_together() {
        let cells = (0..120)
            .flat_map(|y| (0..120).map(move |x| (x, y, 0, 13)))
            .filter(|&(x, y, ..)| {
                (0..99).contains(&(x - y + 49)) && (0..140).contains(&(x + y - 51))
            });
        let mut land = terrain_with_map(50, 70, [4, 10, 40, 20], cells.collect());
        let (north, south) = ((36, 36), (60, 60));
        let seen = |land: &Terrain| {
            [north, south].map(|(x, y)| {
                assert_eq!(land.in_playable(x, y), land.radar().contains(x, y));
                land.in_playable(x, y)
            })
        };
        assert_eq!(seen(&land), [true, false]);
        let before = land.camera_limits((1112, 928));
        land.reopen(MapView::new((50, 70), [4, 32, 40, 30]));
        assert_eq!(seen(&land), [false, true]);
        assert_ne!(land.camera_limits((1112, 928)), before);
    }

    #[test]
    fn mark_site_records_anchor_size_without_touching_surface() {
        let mut land = terrain_with_cells(vec![(8, 8, 0, 13), (9, 8, 0, TERRAIN_WATER)]);
        assert_eq!(land.site_size(8, 8), None);
        land.mark_site(8, 8, 2, 3);
        assert_eq!(land.site_size(8, 8), Some((2, 3)));
        assert_eq!(land.site_size(9, 8), None);
        // Non-positive footprints are ignored.
        land.mark_site(9, 8, 0, 4);
        land.mark_site(9, 8, 4, -1);
        assert_eq!(land.site_size(9, 8), None);
        // Surface unchanged (sites are not path blockers).
        assert_eq!(land.surface(8, 8), SURFACE_LAND);
        assert_eq!(land.surface(9, 8), SURFACE_WATER);
        // Overwrite same anchor.
        land.mark_site(8, 8, 4, 4);
        assert_eq!(land.site_size(8, 8), Some((4, 4)));
        // Extreme but positive sizes store without overflow panic.
        land.mark_site(1, 1, i32::MAX, i32::MAX);
        assert_eq!(land.site_size(1, 1), Some((i32::MAX, i32::MAX)));
    }
}
