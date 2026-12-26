//! Isometric terrain from theater INI, palette, and TMP tiles.
//!
//! Tile numbering, variants, isometric cell projection, pick, and surface
//! classification. Unique TMP art is cached; draw culls by cell buckets.
//! Missing TMP sub-slots are counted, never invented.

mod bounds;
pub(crate) mod occlusion;

use crate::canvas::{Canvas, Image};
use crate::library::Library;
use bounds::{CamRect, PlayRect};
use rera21_assets::ini::{Ini, TileSet};
use rera21_assets::map::{Map, MapTile};
use rera21_assets::pal::Palette;
use rera21_assets::tmp::{Tile as TmpTile, Tmp};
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
/// Cap for the isometric dx/dy radar raster (matches sidebar plate sizing).
const RADAR_CAP: i32 = 256;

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
    /// Minimap left-face RGB (halved TMP header, or palette fallback).
    color_left: [u8; 3],
    /// Minimap right-face RGB (halved TMP header, or palette fallback).
    color_right: [u8; 3],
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
    pub(crate) fn paint(&mut self, c: &mut Canvas, land: &Terrain, cam: (i32, i32), light: crate::lighting::FrameLight<'_>) {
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
            land.draw(c, cam, Some((left, top, right, bottom)), light, Some(surface));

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
                    let target = &mut dst[at..at+n];
                    let cache = &mut src[at..at+n];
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
    /// Precomputed camera tile rect `L` (load-time; not recomputed per frame).
    cam_l: CamRect,
    /// Precomputed playable display rect `B` for `in_playable`.
    play_b: PlayRect,
    /// Initial neutral building footprints by anchor cell (not path blockers).
    sites: HashMap<(i32, i32), (i32, i32)>,
    /// Cached dx/dy radar raster (terrain colours only; shroud applied by HUD).
    radar: Image,
    /// Floor scale used when painting / picking the radar plate.
    radar_scale: f64,
    radar_max_dx: i32,
    radar_max_dy: i32,
    /// `(dx, dy) → (rx, ry)` for click reverse without a full-map walk.
    by_dxdy: HashMap<(i32, i32), (i32, i32)>,
}

impl Terrain {
    /// Load theater config, palette, and every TMP referenced by `map`.
    pub fn load(lib: &Library, profile: &str, map: Map) -> Result<Self, String> {
        let profile = normalize_profile(profile);
        let theater = resolve_theater(&map.theater, profile)?;
        let ini_bytes = lib.read(theater.ini)?;
        let ini = Ini::parse(&ini_bytes).map_err(|e| format!("{}: {e}", theater.ini))?;
        let sets = ini.tile_sets();
        let bridge_set = ini.get("General","BridgeSet").and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i|sets.get(i)).or_else(|| sets.iter().find(|s|s.name.eq_ignore_ascii_case("Bridges")));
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

        let clear_tile = ini.get("General", "ClearTile").and_then(|v| v.trim().parse::<usize>().ok())
            .and_then(|i| sets.get(i)).map_or(0, |set| set.first);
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
            let clear = MapTile { index: clear_tile, sub: 0, ..*tile };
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
            let pick = &variants[stable_index(tile.rx, tile.ry, variants.len())];
            let art_key = format!("{pick}\0{}", tile.sub);
            let art_id = if let Some(&id) = art_index.get(&art_key) {
                id
            } else {
                if !tmp_cache.contains_key(pick) {
                    let bytes = lib.read(pick)?;
                    let parsed = Tmp::parse(&bytes).map_err(|e| format!("{pick}: {e}"))?;
                    tmp_cache.insert(pick.clone(), parsed);
                }
                let tmp = tmp_cache
                    .get(pick)
                    .ok_or_else(|| format!("{pick}: tmp cache miss"))?;
                match load_art(tmp, tile.sub, &palette) {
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
                bridge_column: bridge_set.is_some_and(|b| b.first == set.first) && (7..=16).contains(&tile_number),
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

        let map_w = i32::try_from(map.width).unwrap_or(i32::MAX);
        let map_h = i32::try_from(map.height).unwrap_or(i32::MAX);
        let cut = bounds::cutoff_from_tiles(map_w, map.tiles.iter().map(|t| (t.dx, t.dy, t.z)));
        let raw = bounds::clamp_raw_local(map_w, map.local);
        let cam_l = bounds::cam_rect(raw, map_h, cut);
        let play_b = bounds::play_rect(cam_l);

        let mut by_dxdy: HashMap<(i32, i32), (i32, i32)> = HashMap::with_capacity(cells.len());
        for cell in &cells {
            by_dxdy.insert((cell.dx, cell.dy), (cell.rx, cell.ry));
        }
        let (radar, radar_scale, radar_max_dx, radar_max_dy) =
            build_radar_image(&cells, &arts, map.width, map.height);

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
            cam_l,
            play_b,
            sites: HashMap::new(),
            radar,
            radar_scale,
            radar_max_dx,
            radar_max_dy,
            by_dxdy,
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
        if mode != 2 { return; }
        const PROBES: [(i32, i32); 6] = [(0,-1),(-1,0),(2,2),(1,1),(-1,1),(1,-1)];
        for i in 0..self.cells.len() {
            let cell = &self.cells[i];
            if matches!(cell.terrain, 0..=4 | 9 | 10 | 13) && PROBES.iter().any(|&(dx,dy)| {
                self.z_at(cell.rx + dx,cell.ry + dy).saturating_sub(cell.z) >= 4
            }) {
                self.cells[i].terrain = TERRAIN_ROCK1;
            }
        }
    }

    pub(crate) fn terrain_byte(&self, x:i32, y:i32) -> u8 {
        self.by_cell.get(&(x,y)).map_or(0, |&i| self.cells[i].terrain)
    }

    pub(crate) fn faces_bridge_column(&self, x: i32, y: i32) -> bool {
        [(x+1,y),(x,y+1),(x+1,y+1)].iter().any(|p| self.by_cell.get(p).is_some_and(|&i| self.cells[i].bridge_column))
    }

    pub(crate) fn ramp_at(&self, x: i32, y: i32) -> u8 {
        self.by_cell.get(&(x, y)).map_or(0, |&i| self.cells[i].ramp)
    }

    pub(crate) fn ramps(&self) -> Vec<(i32,i32,u8)> {
        self.cells.iter().filter(|c| c.ramp != 0).map(|c| (c.rx,c.ry,c.ramp)).collect()
    }

    pub(crate) fn rise(&self, x:i32, y:i32, dx:i32, dy:i32) -> i32 {
        self.by_cell.get(&(x,y)).map_or(0,|&i|
            rera21_match::battle::ramp_rise(self.cells[i].ramp,dx,dy))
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
                    return Some(SurfaceCell { xy: (x, y), lift: DECK as u8 });
                }
                if first <= level {
                    return Some(SurfaceCell { xy: (x, y), lift: 0 });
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
        let (wx,wy) = world_point(x, y, i32::from(self.z_at(x, y)) + i32::from(lift));
        (wx,wy - (self.rise(x,y,0,0)*HALF_H+52)/104)
    }

    /// Inverse pick in world pixels → cell, or `None`.
    pub fn pick(&self, wx: i32, wy: i32) -> Option<(i32, i32)> {
        self.pick_where(wx, wy, |_, _| true)
    }

    fn pick_where(&self, wx: i32, wy: i32, accept: impl Fn(i32, i32) -> bool) -> Option<(i32, i32)> {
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
                if lx.abs() > HALF_W { continue; }
                let extent = HALF_H * (HALF_W - lx.abs()) / HALF_W;
                let center_y = if cell.ramp == 0 {
                    if ly.abs() > extent { continue; }
                    ly
                } else {
                    // Project both ends of this vertical slice through the
                    // tile. The slope can compress or expand the diamond.
                    let edge = |v| {
                        let dx = (2*v + lx) * 128 / HALF_W;
                        let dy = (2*v - lx) * 128 / HALF_W;
                        let rise = rera21_match::battle::ramp_rise(cell.ramp,dx,dy);
                        v - (rise * HALF_H + 52)/104
                    };
                    let (top, bottom) = (edge(-extent),edge(extent));
                    if ly < top.min(bottom) || ly > top.max(bottom) {continue;}
                    ly + (rera21_match::battle::ramp_rise(cell.ramp,0,0)*HALF_H+52)/104
                };
                if !accept(rx, ry) { continue; }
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
            let Some(i) = index(cell.rx, cell.ry) else { continue };
            surface[i] = if cell.ramp != 0 {
                Blocked
            } else if playable[i] && !cell.bridge_column && cell.allow_tiberium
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

    /// Whether map cell `(x,y)` lies in the playable buildable rect (O(1)).
    ///
    /// Queries the actual cell's `(dx, dy-z)` against precomputed `B`, inclusive.
    pub fn in_playable(&self, x: i32, y: i32) -> bool {
        let Some(&idx) = self.by_cell.get(&(x, y)) else {
            return false;
        };
        let cell = &self.cells[idx];
        let qy = cell.dy.saturating_sub(i32::from(cell.z));
        self.play_b.contains(cell.dx, qy)
    }

    /// Camera center min/max for viewport size `(view_w, view_h)`.
    ///
    /// Small maps lock each undersized axis to its midpoint.
    pub fn camera_limits(&self, view_w: i32, view_h: i32) -> ((i32, i32), (i32, i32)) {
        let map_w = i32::try_from(self.map.width).unwrap_or(i32::MAX);
        bounds::camera_center_limits(self.cam_l, map_w, view_w, view_h)
    }

    /// Campaign limits in field coordinates, before accounting for HUD placement.
    pub(crate) fn campaign_camera_limits(&self, view_w: i32, view_h: i32) -> ((i32, i32), (i32, i32)) {
        let map_w = i32::try_from(self.map.width).unwrap_or(i32::MAX);
        bounds::campaign_center_limits(self.cam_l, map_w, view_w, view_h)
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

    /// Cached radar terrain plate (black where unexplored / empty). Built once at load.
    pub fn radar_image(&self) -> &Image {
        &self.radar
    }

    /// Floor scale used by [`Self::radar_image`] and click reverse.
    pub fn radar_scale(&self) -> f64 {
        self.radar_scale
    }

    /// Radar raster size `(width, height)` in plate pixels.
    pub fn radar_size(&self) -> (i32, i32) {
        (self.radar.w as i32, self.radar.h as i32)
    }

    /// Packed isometric extent `(max_dx, max_dy)` for the radar plate.
    pub fn radar_extent(&self) -> (i32, i32) {
        (self.radar_max_dx, self.radar_max_dy)
    }

    /// Aspect-fit the plate into a minimap inset: `(ox, oy, dw, dh)` in inset space.
    ///
    /// Preserves plate proportions (letterbox) so click / unit / camera stay aligned.
    pub fn radar_fit_rect(&self, mini_w: i32, mini_h: i32) -> (i32, i32, i32, i32) {
        let (rw, rh) = self.radar_size();
        aspect_fit_rect(rw, rh, mini_w, mini_h)
    }

    /// `(dx, dy)` for map cell `(rx, ry)`, if the cell was loaded.
    pub fn cell_dx_dy(&self, rx: i32, ry: i32) -> Option<(i32, i32)> {
        self.by_cell
            .get(&(rx, ry))
            .map(|&i| (self.cells[i].dx, self.cells[i].dy))
    }

    /// Reverse a radar-local pixel to a legal `(rx, ry)` without scanning the map.
    pub fn pick_radar_cell(
        &self,
        local_x: i32,
        local_y: i32,
        mini_w: i32,
        mini_h: i32,
    ) -> Option<(i32, i32)> {
        let (rw, rh) = self.radar_size();
        if mini_w <= 0 || mini_h <= 0 || rw <= 0 || rh <= 0 {
            return None;
        }
        let (ox, oy, dw, dh) = aspect_fit_rect(rw, rh, mini_w, mini_h);
        if dw <= 0 || dh <= 0 {
            return None;
        }
        let fx = local_x - ox;
        let fy = local_y - oy;
        if fx < 0 || fy < 0 || fx >= dw || fy >= dh {
            return None;
        }
        let mut rx_pix = ((fx as f64 / dw as f64) * rw as f64) as i32;
        let mut ry_pix = ((fy as f64 / dh as f64) * rh as f64) as i32;
        rx_pix = rx_pix.clamp(0, rw - 1);
        ry_pix = ry_pix.clamp(0, rh - 1);
        let scale = self.radar_scale;
        if !(scale > 0.0) {
            return self.by_dxdy.get(&(rx_pix, ry_pix)).copied();
        }
        if (scale - 1.0).abs() < f64::EPSILON {
            if let Some(cell) = self.by_dxdy.get(&(rx_pix, ry_pix)) {
                return Some(*cell);
            }
            return self.by_dxdy.get(&(rx_pix - 1, ry_pix)).copied();
        }
        let approx_dx = ((rx_pix as f64) / scale).round() as i32;
        let approx_dy = ((ry_pix as f64) / scale).round() as i32;
        let radius = ((1.0 / scale).ceil() as i32 + 1).max(1);
        let max_dx = self.radar_max_dx;
        let max_dy = self.radar_max_dy;
        let mut best = None;
        let mut best_dist = f64::INFINITY;
        for dy in (approx_dy - radius).max(0)..=(approx_dy + radius).min(max_dy) {
            if ((dy as f64) * scale) as i32 != ry_pix {
                continue;
            }
            for dx in (approx_dx - radius).max(0)..=(approx_dx + radius).min(max_dx) {
                if ((dx as f64) * scale) as i32 != rx_pix {
                    continue;
                }
                let Some(&(rx, ry)) = self.by_dxdy.get(&(dx, dy)) else {
                    continue;
                };
                let ddx = dx as f64 - rx_pix as f64 / scale;
                let ddy = dy as f64 - ry_pix as f64 / scale;
                let dist = ddx * ddx + ddy * ddy;
                if dist < best_dist {
                    best_dist = dist;
                    best = Some((rx, ry));
                }
            }
        }
        best
    }

    /// Draw visible tiles onto `c`. `cam` is battlefield-center world pixels;
    /// screen = world − cam + (556, 480).
    fn draw(&self, c: &mut Canvas, cam: (i32, i32), retained: Option<(i32,i32,i32,i32)>, light: crate::lighting::FrameLight<'_>, mut surface: Option<&mut occlusion::Surface>) {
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
            if let Some(depth) = surface.as_deref_mut() { depth.tile(art, dx, dy, cell.z); }
        }
        if let Some(depth) = surface { depth.finish(); }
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
        },
        "snow" => TheaterSpec {
            ini: if profile == "ra2" {
                "snow.ini"
            } else {
                "snowmd.ini"
            },
            pal: "isosno.pal",
            ext: ".sno",
        },
        "urban" => TheaterSpec {
            ini: if profile == "ra2" {
                "urban.ini"
            } else {
                "urbanmd.ini"
            },
            pal: "isourb.pal",
            ext: ".urb",
        },
        "newurban" if profile == "yuri" => TheaterSpec {
            ini: "urbannmd.ini",
            pal: "isoubn.pal",
            ext: ".ubn",
        },
        "desert" if profile == "yuri" => TheaterSpec {
            ini: "desertmd.ini",
            pal: "isodes.pal",
            ext: ".des",
        },
        "lunar" if profile == "yuri" => TheaterSpec {
            ini: "lunarmd.ini",
            pal: "isolun.pal",
            ext: ".lun",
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
    Ok(cache[&name].tiles.get(tile.sub).is_some_and(Option::is_some))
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

fn load_art(tmp: &Tmp, sub: usize, palette: &Palette) -> Result<Option<Art>, String> {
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
    )?))
}

fn compose_art(bw: usize, bh: usize, tile: &TmpTile, palette: &Palette) -> Result<Art, String> {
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
    let (color_left, color_right) = resolve_radar_colors(tile, &tile.pixels[..main_len], palette);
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
        color_left,
        color_right,
    })
}

/// Prefer halved TMP header colours; fall back to palette average when both faces are empty.
fn resolve_radar_colors(tile: &TmpTile, indices: &[u8], palette: &Palette) -> ([u8; 3], [u8; 3]) {
    let left_raw = tile.radar_left;
    let right_raw = tile.radar_right;
    if radar_rgb_invalid(left_raw) && radar_rgb_invalid(right_raw) {
        let sample = sample_radar_color(indices, palette);
        return (sample, sample);
    }
    let left = if radar_rgb_invalid(left_raw) {
        half_rgb(right_raw)
    } else {
        half_rgb(left_raw)
    };
    let right = if radar_rgb_invalid(right_raw) {
        left
    } else {
        half_rgb(right_raw)
    };
    (left, right)
}

#[inline]
fn radar_rgb_invalid(rgb: [u8; 3]) -> bool {
    rgb == [0, 0, 0]
}

#[inline]
fn half_rgb(rgb: [u8; 3]) -> [u8; 3] {
    [rgb[0] >> 1, rgb[1] >> 1, rgb[2] >> 1]
}

/// Average opaque palette samples from indexed TMP main data (radar plate colour).
fn sample_radar_color(indices: &[u8], palette: &Palette) -> [u8; 3] {
    let n = indices.len();
    if n == 0 {
        return [0, 0, 0];
    }
    let step = (n / 64).max(1);
    let mut r = 0u32;
    let mut g = 0u32;
    let mut b = 0u32;
    let mut c = 0u32;
    let mut i = 0usize;
    while i < n {
        let idx = indices[i];
        if idx != 0 {
            let rgba = palette.rgba(idx, None);
            if rgba[3] != 0 {
                r = r.saturating_add(u32::from(rgba[0]));
                g = g.saturating_add(u32::from(rgba[1]));
                b = b.saturating_add(u32::from(rgba[2]));
                c = c.saturating_add(1);
            }
        }
        i = i.saturating_add(step);
    }
    if c == 0 {
        [0, 0, 0]
    } else {
        [(r / c) as u8, (g / c) as u8, (b / c) as u8]
    }
}

/// Letterbox `src` into `dst` while preserving aspect. Returns `(ox, oy, dw, dh)`.
fn aspect_fit_rect(sw: i32, sh: i32, dw: i32, dh: i32) -> (i32, i32, i32, i32) {
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return (0, 0, dw.max(0), dh.max(0));
    }
    let aspect = sh as f64 / sw as f64;
    if (dh as f64) / (dw as f64) <= aspect {
        let fit_w = ((dh as f64) / aspect).floor() as i32;
        let fit_w = fit_w.clamp(1, dw);
        ((dw - fit_w) / 2, 0, fit_w, dh)
    } else {
        let fit_h = ((dw as f64) * aspect).floor() as i32;
        let fit_h = fit_h.clamp(1, dh);
        (0, (dh - fit_h) / 2, dw, fit_h)
    }
}

/// Build the dx/dy radar raster once.
///
/// Each cell paints left at `floor(dx*scale)` and right through `floor((dx+1)*scale)`
/// so a scale below 1 still covers the strip between neighbouring cells.
fn build_radar_image(
    cells: &[Cell],
    arts: &[Art],
    map_width: usize,
    map_height: usize,
) -> (Image, f64, i32, i32) {
    let mut max_dx = 0i32;
    let mut max_dy = 0i32;
    for cell in cells {
        max_dx = max_dx.max(cell.dx);
        max_dy = max_dy.max(cell.dy);
    }
    let grid_w = (max_dx + 1)
        .max((map_width as i32).saturating_mul(2))
        .max(1);
    let grid_h = (max_dy + 1)
        .max((map_height as i32).saturating_mul(2))
        .max(1);
    let scale = (RADAR_CAP as f64 / grid_w.max(grid_h) as f64).min(1.0);
    let rw = ((grid_w as f64) * scale).ceil().max(1.0) as i32;
    let rh = ((grid_h as f64) * scale).ceil().max(1.0) as i32;
    let mut pixels = vec![0u8; (rw as usize).saturating_mul(rh as usize).saturating_mul(4)];
    for cell in cells {
        let (left, right) = arts
            .get(cell.art)
            .map(|a| (a.color_left, a.color_right))
            .unwrap_or(([0, 0, 0], [0, 0, 0]));
        let y = ((cell.dy as f64 * scale) as i32).clamp(0, rh - 1);
        let x0 = ((cell.dx as f64 * scale) as i32).clamp(0, rw - 1);
        let x1 = (((cell.dx as f64 + 1.0) * scale) as i32).clamp(0, rw - 1);
        if x1 <= x0 {
            put_radar_pixel(&mut pixels, rw, x0, y, left);
        } else {
            let mid = x0 + (x1 - x0 + 1) / 2;
            for x in x0..mid {
                put_radar_pixel(&mut pixels, rw, x, y, left);
            }
            for x in mid..=x1.min(rw - 1) {
                put_radar_pixel(&mut pixels, rw, x, y, right);
            }
        }
    }
    (
        Image::new(rw as usize, rh as usize, pixels),
        scale,
        max_dx,
        max_dy,
    )
}

fn put_radar_pixel(pixels: &mut [u8], rw: i32, x: i32, y: i32, rgb: [u8; 3]) {
    if x < 0 || y < 0 || rw <= 0 {
        return;
    }
    let i = ((y as usize).saturating_mul(rw as usize).saturating_add(x as usize)).saturating_mul(4);
    if i + 3 >= pixels.len() {
        return;
    }
    pixels[i] = rgb[0];
    pixels[i + 1] = rgb[1];
    pixels[i + 2] = rgb[2];
    pixels[i + 3] = 255;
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
                color_left: color,
                color_right: color,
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
            color_left: [0, 0, 0],
            color_right: [0, 0, 0],
        });
    }
    let cut = bounds::cutoff_from_tiles(width, map.tiles.iter().map(|t| (t.dx, t.dy, t.z)));
    let raw = bounds::clamp_raw_local(width, local);
    let cam_l = bounds::cam_rect(raw, height, cut);
    let play_b = bounds::play_rect(cam_l);
    let (radar, radar_scale, radar_max_dx, radar_max_dy) =
        build_radar_image(&out_cells, &arts, map.width, map.height);
    Terrain {
        map,
        scenario_title: None,
        ground_palette: Palette { colors: [[0; 3]; 256] },
        missing: 0,
        cells: out_cells,
        by_cell,
        buckets,
        arts,
        max_z,
        cam_l,
        play_b,
        sites: HashMap::new(),
        radar,
        radar_scale,
        radar_max_dx,
        radar_max_dy,
        by_dxdy,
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
            if cell.rx == 43 { cell.ramp = 1; }
            if cell.rx == 44 { cell.terrain = 9; }
            if cell.rx == 45 { cell.bridge_column = true; }
        }
        land.map.overlays.push(rera21_assets::map::Overlay { rx: 46, ry: 50, id: 1, data: 0 });
        land.map.overlays.push(rera21_assets::map::Overlay { rx: 49, ry: 50, id: 27, data: 3 });
        let mut mask = vec![true; 100 * 100];
        mask[5047] = false;
        let rules = rera21_assets::ini::Ini::parse(b"[Clear]\nBuildable=yes\n").unwrap();
        let cells = land.mineral_surface(100, 100, &rules, &mask);
        assert_eq!(cells[5040..5050], [
            Blocked, Spread, Source, Blocked, Source, Source, Source, Source, Spread, Spread,
        ]);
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
            (6..=44).flat_map(|x| (7..=43).map(move |y| (x, y, 0, (x % 3) as u8))).collect()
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
            (0,750,0), (1,750,0), (1,750,0), (0,750,0), (7,750,0), (7,738,0),
            (-14,752,0), (-44,722,0), (-44,722,650), (-44,722,1000), (-44,722,0),
            (0,750,0), (555,1200,0), (0,750,0), (1210,610,0), (0,750,0),
            (44,722,650), (44,721,650), (44,721,650), (44,722,1000),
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
            assert!(*cache.surface == surface, "cached terrain depth drifted at {cam:?}");
            assert!(expected.pixels.chunks_exact(4).any(|p| p[0] != 0));
            assert!(expected.pixels == actual.pixels, "ground diverged at {cam:?}");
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
        let center = Some(SurfaceCell { xy: (40, 40), lift: 0 });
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
        assert_eq!(land.column_contact(x, y - 60, bridge),
                   Some(SurfaceCell { xy: (40, 40), lift: 4 }));
        assert_eq!(land.column_contact(x, y, bridge),
                   Some(SurfaceCell { xy: (40, 40), lift: 0 }));
        assert_eq!(land.column_contact(x, y - 60, |_, _| None),
                   Some(SurfaceCell { xy: (38, 38), lift: 0 }));
    }

    #[test]
    fn slope_centres_pick_and_deck_projection_filters_the_front_bank() {
        let mut land = test_terrain_with_map(12, 12, [0,0,12,12], vec![
            (5, 5, 2, 0), (7, 7, 6, 0), (9, 6, 2, 0),
        ]);
        let (wx, wy) = land.world(5, 5);
        assert_eq!(land.pick(wx, wy), Some((7, 7)));
        assert_eq!(land.pick_where(wx, wy, |x,y| (x,y) == (5,5)), Some((5,5)));
        let i = land.by_cell[&(9, 6)];
        land.cells[i].ramp = 3;
        assert_eq!(land.rise(9,6,0,0), 52);
        let (sx, sy) = land.world(9,6);
        assert_eq!(land.pick(sx,sy), Some((9,6)));
    }

    #[test]
    fn cliff_back_probes_only_change_supported_terrain_at_a_four_level_drop() {
        let mut land = test_terrain_with_map(12, 12, [0,0,12,12], vec![
            (5, 5, 2, 0), (5, 4, 6, 0), (7, 7, 3, 0), (7, 6, 6, 0),
        ]);
        land.apply_cliff_back(0);
        assert_eq!(land.terrain_byte(5,5), 0);
        land.apply_cliff_back(2);
        assert_eq!(land.terrain_byte(5,5), TERRAIN_ROCK1);
        assert_eq!(land.terrain_byte(7,7), 0);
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
            let Some((terrain, ramp)) = slot else { continue };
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
            ("ra2.mix", mix(&["cache.mix", "load.mix", "local.mix", "neutral.mix", "conquer.mix",
                "generic.mix", "isogen.mix", "cameo.mix"], &nested)),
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
            "rera21-terrain-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        for (name, bytes) in files {
            std::fs::write(root.join(name), bytes).unwrap();
        }
        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
        let tiles = cells.iter().zip(1..).map(|(&(index, sub, z), i)| {
            MapTile { rx: i, ry: 9 - i, dx: 2 * i - 2, dy: 0, index, sub, z }
        }).collect();
        let map = Map {
            width: 8, height: 8, theater: "TEMPERATE".into(), local: [0, 0, 8, 8],
            tiles, waypoints: Default::default(), overlays: Vec::new(),
        };
        let land = Terrain::load(&lib, "ra2", map);
        let _ = std::fs::remove_dir_all(&root);
        land.expect("land")
    }

    /// Terrain byte, ramp, height, craters, ore spread.
    fn ground(land: &Terrain, x: i32) -> (u8, u8, u8, bool, bool) {
        let cell = &land.cells[land.by_cell[&(x, 9 - x)]];
        (cell.terrain, cell.ramp, cell.z, cell.morphable, cell.allow_tiberium)
    }

    #[test]
    fn a_tile_without_a_picture_is_clear_ground_at_its_own_height() {
        let land = load_row("ClearTile=0", &[
            (1, 0, 2),   // has a picture
            (3, 0, 2),   // no file, although the set names a set that has one
            (99, 0, 3),  // beyond the last set
            (1, 1, 4),   // empty slot
            (1, 7, 5),   // beyond the last slot
            (4, 0, 0),   // a grid tile that has a file
        ]);
        let clear = |z| (13, 0, z, true, true);
        assert_eq!((1..=6).map(|x| ground(&land, x)).collect::<Vec<_>>(), [
            (11, 3, 2, false, false), clear(2), clear(3), clear(4), clear(5), (12, 0, 0, false, false),
        ]);
        assert_eq!(land.missing, 0);
    }

    #[test]
    fn the_theater_names_the_clear_ground() {
        assert_eq!(ground(&load_row("ClearTile=3", &[(3, 0, 1)]), 1), (14, 0, 1, false, false));
        for general in ["", "ClearTile=9"] {
            assert_eq!(ground(&load_row(general, &[(3, 0, 1)]), 1), (13, 0, 1, true, true), "{general}");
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
            radar_left: [100, 120, 80],
            radar_right: [90, 110, 70],
            pixels: vec![1, 0, 0, 1],
            extra: vec![2, 2],
            z: vec![3, 4, 5, 6],
            extra_z: vec![7, 8],
        };
        let art = compose_art(2, 2, &tile, &pal).expect("compose");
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
        let shared = compose_art(2, 2, &overlap, &pal).unwrap();
        assert_eq!(&*shared.depth, &[3, 8, u8::MAX, 6]);
        // Header RGB is halved for the radar plate.
        assert_eq!(art.color_left, [50, 60, 40]);
        assert_eq!(art.color_right, [45, 55, 35]);
    }

    #[test]
    fn resolve_radar_colors_falls_back_when_header_is_black() {
        let mut colors = [[0u8; 3]; 256];
        colors[1] = [80, 100, 120];
        let pal = Palette { colors };
        let tile = TmpTile {
            x: 0,
            y: 0,
            extra_x: 0,
            extra_y: 0,
            extra_width: 0,
            extra_height: 0,
            height: 0,
            terrain: 0,
            ramp: 0,
            radar_left: [0, 0, 0],
            radar_right: [0, 0, 0],
            pixels: vec![1, 1, 1, 1],
            extra: Vec::new(),
            z: Vec::new(),
            extra_z: Vec::new(),
        };
        let (left, right) = resolve_radar_colors(&tile, &tile.pixels, &pal);
        assert_eq!(left, [80, 100, 120]);
        assert_eq!(right, left);
    }

    #[test]
    fn radar_dual_face_paints_left_then_right_at_scale_one() {
        let arts = vec![Art {
            depth: Box::default(),
            image: Image::new(1, 1, vec![0, 0, 0, 0]),
            ox: 0,
            oy: 0,
            bw: 1,
            bh: 1,
            terrain: 0,
            ramp: 0,
            color_left: [10, 20, 30],
            color_right: [40, 50, 60],
        }];
        let cells = vec![Cell {
            bridge_column: false,
            morphable: false,
            allow_tiberium: false,
            rx: 6,
            ry: 6,
            dx: 7,
            dy: 3,
            z: 0,
            terrain: 0,
            ramp: 0,
            art: 0,
            order: 0,
        }];
        let (img, scale, _, _) = build_radar_image(&cells, &arts, 8, 8);
        assert!((scale - 1.0).abs() < f64::EPSILON);
        let x = 7;
        let y = 3;
        let i = ((y as usize) * img.w + x) * 4;
        assert_eq!(&img.pixels[i..i + 3], &[10, 20, 30]);
        let i2 = ((y as usize) * img.w + x + 1) * 4;
        assert_eq!(&img.pixels[i2..i2 + 3], &[40, 50, 60]);
    }

    #[test]
    fn aspect_fit_letterboxes_wide_inset() {
        let (ox, oy, dw, dh) = aspect_fit_rect(100, 50, 200, 50);
        assert_eq!((ox, oy, dw, dh), (50, 0, 100, 50));
        let (ox2, oy2, dw2, dh2) = aspect_fit_rect(50, 100, 50, 200);
        assert_eq!((ox2, oy2, dw2, dh2), (0, 50, 50, 100));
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
    fn camera_limits_apply_engine_y_offset_not_baseline_screen() {
        // L from local [2,4,40,40] on 50×50 with cut≥9 → check world origin y uses −15.
        let land = terrain_with_map(50, 50, [2, 4, 40, 40], vec![(10, 10, 0, 13)]);
        let raw = bounds::clamp_raw_local(50, [2, 4, 40, 40]);
        let cut = bounds::cutoff_from_tiles(50, land.map.tiles.iter().map(|t| (t.dx, t.dy, t.z)));
        let l = bounds::cam_rect(raw, 50, cut);
        let (x0, y0, bw, bh) = bounds::cam_world(l, 50);
        assert_eq!(y0, 15 * (l.y + 50) - 15);
        assert_ne!(y0, 15 * (l.y + 50)); // engine is 15px below baseline screen origin
        let ((min_x, min_y), (max_x, max_y)) = land.camera_limits(1112, 960);
        let expect = bounds::camera_center_limits(l, 50, 1112, 960);
        assert_eq!(((min_x, min_y), (max_x, max_y)), expect);
        assert!(bw > 0 && bh > 0);
        assert_eq!(x0, 30 * (l.x - 50));
    }

    #[test]
    fn cutoff_ignores_global_peak_above_bottom_row() {
        // Mid-row peak z=20 (dy≈9); bottom in-band row dy=90 only z=4 → cut=max(9,4)=9.
        // rx/ry chosen so dx stays in 1..(2W-1)-3.
        let cells = vec![
            (40, 20, 20u8, 13u8), // dx=69, dy=9
            (70, 71, 4u8, 13u8),  // dx=48, dy=90
            (72, 69, 3u8, 13u8),  // dx=52, dy=90
        ];
        let land = terrain_with_map(50, 50, [2, 4, 40, 40], cells);
        let cut = bounds::cutoff_from_tiles(50, land.map.tiles.iter().map(|t| (t.dx, t.dy, t.z)));
        assert_eq!(cut, 9);
        // Raise bottom row above 9 → cut follows that row, not the mid-map peak.
        let cells2 = vec![
            (40, 20, 20u8, 13u8),
            (70, 71, 12u8, 13u8),
            (72, 69, 11u8, 13u8),
        ];
        let land2 = terrain_with_map(50, 50, [2, 4, 40, 40], cells2);
        let cut2 = bounds::cutoff_from_tiles(50, land2.map.tiles.iter().map(|t| (t.dx, t.dy, t.z)));
        assert_eq!(cut2, 12);
    }

    #[test]
    fn in_playable_edge_cells_inclusive_and_void_outside() {
        // Invert dx=rx-ry+W-1, dy=rx+ry-W-1 → rx=(dx+dy)/2+1, ry=dy+W+1-rx.
        // Diamond cells need even dx+dy; use min corner and max-x on same dy.
        let width = 50_i32;
        let land0 = terrain_with_map(width, 50, [2, 4, 40, 40], Vec::new());
        let b = land0.play_b;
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
    fn camera_limits_narrow_map_centers_each_axis() {
        let land = terrain_with_map(4, 4, [2, 2, 1, 1], vec![(2, 2, 0, 13)]);
        let lim = land.camera_limits(1112, 960);
        assert_eq!(lim.0, lim.1, "both axes smaller than view → locked center");
        // Extreme viewport sizes must not panic or invert without centering.
        let lim0 = land.camera_limits(0, 0);
        assert_eq!(lim0.0, lim0.1);
        let lim_huge = land.camera_limits(i32::MAX / 8, i32::MAX / 8);
        assert_eq!(lim_huge.0, lim_huge.1);
    }

    #[test]
    fn radar_plate_paints_terrain_color_and_scale1_covers_x_plus_one() {
        // W=8 → dx=rx-ry+7; (0,0) packs dx=7 dy=-1 (skipped). Use (6,6)→dx=7,dy=3.
        let land = terrain_with_map(
            8,
            8,
            [0, 0, 8, 8],
            vec![(6, 6, 0, 0), (6, 7, 0, TERRAIN_WATER)],
        );
        let (rw, rh) = land.radar_size();
        assert!(rw > 0 && rh > 0);
        assert!((land.radar_scale() - 1.0).abs() < f64::EPSILON || land.radar_scale() <= 1.0);
        let img = land.radar_image();
        let (dx, dy) = land.cell_dx_dy(6, 6).expect("cell");
        let x = ((dx as f64 * land.radar_scale()) as i32).clamp(0, rw - 1);
        let y = ((dy as f64 * land.radar_scale()) as i32).clamp(0, rh - 1);
        let i = ((y as usize) * img.w + x as usize) * 4;
        assert_eq!(&img.pixels[i..i + 3], &synthetic_radar_color(0));
        if (land.radar_scale() - 1.0).abs() < f64::EPSILON && x + 1 < rw {
            let i2 = ((y as usize) * img.w + (x as usize + 1)) * 4;
            assert_eq!(&img.pixels[i2..i2 + 3], &synthetic_radar_color(0));
        }
        // Pick round-trips the painted pixel.
        let (mw, mh) = (rw.max(1), rh.max(1));
        let lx = x * mw / rw;
        let ly = y * mh / rh;
        assert_eq!(land.pick_radar_cell(lx, ly, mw, mh), Some((6, 6)));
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
