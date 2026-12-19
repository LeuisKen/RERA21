//! Isometric terrain from theater INI, palette, and TMP tiles.
//!
//! Tile numbering, variants, isometric cell projection, pick, and surface
//! classification. Unique TMP art is cached; draw culls by cell buckets.
//! Missing TMP sub-slots are counted, never invented.

mod bounds;

use crate::canvas::{Canvas, Image};
use crate::library::Library;
use bounds::{CamRect, PlayRect};
use rera21_assets::ini::{Ini, TileSet};
use rera21_assets::map::Map;
use rera21_assets::pal::Palette;
use rera21_assets::tmp::{Tile as TmpTile, Tmp};
use std::collections::HashMap;

const HALF_W: i32 = 30;
const HALF_H: i32 = 15;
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
}

struct Art {
    image: Image,
    ox: i32,
    oy: i32,
    bw: i32,
    bh: i32,
    terrain: u8,
    ramp: u8,
}

struct Cell {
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

/// Loaded isometric terrain for one map.
pub struct Terrain {
    pub map: Map,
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
}

impl Terrain {
    /// Load theater config, palette, and every TMP referenced by `map`.
    pub fn load(lib: &Library, profile: &str, map: Map) -> Result<Self, String> {
        let profile = normalize_profile(profile);
        let theater = resolve_theater(&map.theater, profile)?;
        let ini_bytes = lib.read(theater.ini)?;
        let ini = Ini::parse(&ini_bytes).map_err(|e| format!("{}: {e}", theater.ini))?;
        let sets = ini.tile_sets();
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

        for tile in &map.tiles {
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

        let out = Self {
            map,
            missing,
            cells,
            by_cell,
            buckets,
            arts,
            max_z,
            cam_l,
            play_b,
            sites: HashMap::new(),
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

    /// Cell → world pixel: `((x-y)*30, (x+y-z)*15)`.
    pub fn world(&self, x: i32, y: i32) -> (i32, i32) {
        let z = i32::from(self.z_at(x, y));
        world_point(x, y, z)
    }

    /// Inverse pick in world pixels → cell, or `None`.
    pub fn pick(&self, wx: i32, wy: i32) -> Option<(i32, i32)> {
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
                let ramp_lift = if cell.ramp != 0 { 0.35_f64 } else { 0.0 };
                let half_h = f64::from(HALF_H) * (1.0 + ramp_lift);
                if f64::from(lx.abs()) / f64::from(HALF_W) + f64::from(ly.abs()) / half_h > 1.0 {
                    continue;
                }
                // Center distance first so world→pick round-trips; depth only
                // breaks ties (keeps edge determinism without stealing centers).
                let depth = -(((rx + ry) as i64) * 256 + i64::from(cell.z));
                let dist = i64::from(lx.abs()) + i64::from(ly.abs()) * 2;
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

    /// Draw visible tiles onto `c`. `cam` is battlefield-center world pixels;
    /// screen = world − cam + (556, 480).
    pub fn draw(&self, c: &mut Canvas, cam: (i32, i32)) {
        let range = cell_range_for_view(cam, self.max_z);
        let left = -VIEW_PAD;
        let right = VIEW_W + VIEW_PAD;
        let top = -VIEW_PAD;
        let bottom = VIEW_H + VIEW_PAD;
        let bx0 = floor_div(range.0, CELL_BUCKET);
        let bx1 = floor_div(range.1, CELL_BUCKET);
        let by0 = floor_div(range.2, CELL_BUCKET);
        let by1 = floor_div(range.3, CELL_BUCKET);

        let mut visible: Vec<usize> = Vec::new();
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
                    visible.push(idx);
                }
            }
        }
        visible.sort_by(|&a, &b| {
            let ca = &self.cells[a];
            let cb = &self.cells[b];
            ca.order
                .cmp(&cb.order)
                .then(ca.rx.cmp(&cb.rx))
                .then(ca.ry.cmp(&cb.ry))
        });

        for idx in visible {
            let cell = &self.cells[idx];
            let art = &self.arts[cell.art];
            let (wx, wy) = world_point(cell.rx, cell.ry, i32::from(cell.z));
            let sx = wx - cam.0 + ORIGIN_X;
            let sy = wy - cam.1 + ORIGIN_Y;
            let dx = sx - (art.ox + art.bw / 2);
            let dy = sy - (art.oy + art.bh / 2);
            let iw = art.image.w as i32;
            let ih = art.image.h as i32;
            if dx + iw < 0 || dy + ih < 0 || dx > VIEW_W || dy > VIEW_H {
                continue;
            }
            c.blit(&art.image, dx, dy);
        }
    }

    fn z_at(&self, x: i32, y: i32) -> u8 {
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
    blit_indexed(
        &mut pixels,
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
    Ok(Art {
        image: Image::new(cw, ch, pixels),
        ox,
        oy,
        bw: bw as i32,
        bh: bh as i32,
        terrain: tile.terrain,
        ramp: tile.ramp,
    })
}

#[allow(clippy::too_many_arguments)]
fn blit_indexed(
    dst: &mut [u8],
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
    let mut max_z = 0u8;
    let arts = vec![Art {
        image: Image::new(1, 1, vec![0, 0, 0, 0]),
        ox: 0,
        oy: 0,
        bw: 1,
        bh: 1,
        terrain: 0,
        ramp: 0,
    }];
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
        let order = (rx + ry) * 1024 + i32::from(z);
        let idx = out_cells.len();
        out_cells.push(Cell {
            rx,
            ry,
            dx,
            dy,
            z,
            terrain,
            ramp: 0,
            art: 0,
            order,
        });
        by_cell.insert((rx, ry), idx);
        buckets.entry(bucket_key(rx, ry)).or_default().push(idx);
        max_z = max_z.max(z);
    }
    let cut = bounds::cutoff_from_tiles(width, map.tiles.iter().map(|t| (t.dx, t.dy, t.z)));
    let raw = bounds::clamp_raw_local(width, local);
    let cam_l = bounds::cam_rect(raw, height, cut);
    let play_b = bounds::play_rect(cam_l);
    Terrain {
        map,
        missing: 0,
        cells: out_cells,
        by_cell,
        buckets,
        arts,
        max_z,
        cam_l,
        play_b,
        sites: HashMap::new(),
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
                first: 0,
                count: 4,
                file: "clear".into(),
                name: "Clear".into(),
            },
            TileSet {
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
            pixels: vec![1, 0, 0, 1],
            extra: vec![2, 2],
            z: Vec::new(),
            extra_z: Vec::new(),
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
