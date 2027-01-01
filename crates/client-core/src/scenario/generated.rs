//! Versioned regional skirmish layouts. Keep the recipe independent of lobby
//! ordering and the simulation's random stream. Projection, ore and starts
//! are shared by the preview and the native battlefield.
use super::{Ini, Library, Map, Overlay, SURFACE_LAND, Sections, Terrain, mineral_image};
use rera21_profiles::seats::RandomMap;
mod civic;
mod coasts;
mod landscape;
#[cfg(test)]
mod peer_tests;
#[cfg(test)]
mod ports_test;
#[cfg(test)]
mod regions_test;
mod relief;
mod rivers;
#[cfg(test)]
mod sea_ai;
mod towns;
pub(crate) use landscape::Budget;
use rera21_assets::map::{MapTile, Preview};
use rera21_match::battle::{MapView, Random, mineral_image_range};
use rera21_profiles::seats::Geography;
use rera21_profiles::seats::SOLO_MAX_SEATS;
use std::collections::BTreeMap;

pub(crate) use rera21_profiles::seats::inland_recipe as parse;
#[cfg(test)]
use rera21_profiles::seats::{INLAND_PREFIX as PREFIX, INLAND_SUFFIX as SUFFIX};
const THEATER: &str = "TEMPERATE";
// Each estate is measured in full isometric columns/rows. The map border
// stays outside the playing field, including the extra bottom TMP rows.
const PLOT: i32 = 24;
const BORDER: i32 = 8;
const JITTER: i32 = 2;
const MINE_RADIUS: i32 = 3;
const MINE_OFFSET: i32 = 10;
type Cell = (i32, i32);

#[cfg(test)]
pub(crate) fn name(players: usize, seed: u32) -> String {
    format!("{PREFIX}{players}-{seed}{SUFFIX}")
}

struct Layout {
    width: usize,
    height: usize,
    starts: BTreeMap<u32, Cell>,
    ore: Vec<Cell>,
}

impl Layout {
    fn new(players: usize, seed: u32) -> Self {
        Self::plots(players, seed, true)
    }

    fn plots(players: usize, seed: u32, classic: bool) -> Self {
        debug_assert!((2..=SOLO_MAX_SEATS).contains(&players));
        Self::districts(players, seed, classic, PLOT)
    }

    fn districts(players: usize, seed: u32, classic: bool, pitch: i32) -> Self {
        let cols = (players - 1).isqrt() + 1;
        let rows = players.div_ceil(cols);
        let (min_w, min_h) = if classic { (0, 0) } else { (72, 60) };
        let width = (cols as i32 * pitch).max(min_w) + 2 * BORDER;
        let height = (rows as i32 * pitch).max(min_h) + 2 * BORDER;
        let mut layout = Self {
            width: width as usize,
            height: height as usize,
            starts: BTreeMap::new(),
            ore: Vec::new(),
        };
        let mut positions = Random::from_seed(seed ^ u32::from_le_bytes(*b"land"));
        let mut veins = Random::from_seed(seed ^ u32::from_le_bytes(*b"vein"));
        let mut candidates = Vec::with_capacity(players);

        for row in 0..rows {
            // Spread missing plots across the map instead of leaving one short edge.
            let count = (row + 1) * players / rows - row * players / rows;
            let middle = |i: usize, n: usize, extent: i32| {
                BORDER + (2 * i + 1) as i32 * (extent - 2 * BORDER) / (2 * n) as i32
            };
            for col in 0..count {
                let u = middle(col, count, width) + positions.range_i32(-JITTER, JITTER);
                let v = middle(row, rows, height) + positions.range_i32(-JITTER, JITTER);
                let (x, y) = (1 + u + v, width + v - u);
                candidates.push(((x, y), i32::MAX));
                if !classic {
                    continue;
                }
                // Two equally valuable fields. Every cell of each field lies
                // inside its own plot and outside the central construction pad.
                let (dx, dy) = if veins.range_inclusive(0, 1) == 0 {
                    (MINE_OFFSET, 0)
                } else {
                    (0, MINE_OFFSET)
                };
                for sign in [-1, 1] {
                    for oy in -MINE_RADIUS..=MINE_RADIUS {
                        for ox in -MINE_RADIUS..=MINE_RADIUS {
                            if ox * ox + oy * oy <= MINE_RADIUS * MINE_RADIUS {
                                layout.ore.push((x + sign * dx + ox, y + sign * dy + oy));
                            }
                        }
                    }
                }
            }
        }

        // Farthest-first numbering keeps lightly populated matches spread out.
        // Cached nearest distance gives quadratic work in the number of starts.
        let mut next = positions.range_inclusive(0, players as u32 - 1) as usize;
        while !candidates.is_empty() {
            let (cell, _) = candidates.swap_remove(next);
            layout.starts.insert(layout.starts.len() as u32, cell);
            let mut best = -1;
            for (i, (point, nearest)) in candidates.iter_mut().enumerate() {
                *nearest = (*nearest).min((point.0 - cell.0).pow(2) + (point.1 - cell.1).pow(2));
                if *nearest > best {
                    best = *nearest;
                    next = i;
                }
            }
        }
        layout
    }

    fn local(&self) -> [i32; 4] {
        [
            BORDER,
            BORDER,
            self.width as i32 - 2 * BORDER,
            self.height as i32 - 2 * BORDER,
        ]
    }

    fn map(self, seed: u32, rules: &Sections) -> Result<Map, String> {
        let (base, _) = mineral_image_range(mineral_image(Some(rules), 0).1)
            .ok_or("no usable ore image for generated terrain")?;
        let mut minerals = Random::from_seed(seed ^ u32::from_le_bytes(*b"look"));
        let mut tiles = Vec::with_capacity((2 * self.width - 1) * self.height);
        for row in 0..self.height as i32 {
            for dx in 0..(2 * self.width as i32 - 1) {
                let dy = 2 * row + dx % 2;
                let rx = (dx + dy) / 2 + 1;
                tiles.push(MapTile {
                    rx,
                    ry: dy + self.width as i32 + 1 - rx,
                    dx,
                    dy,
                    // Resolved against the selected theater on materialization.
                    index: 0,
                    sub: 0,
                    z: 0,
                });
            }
        }
        Ok(Map {
            width: self.width,
            height: self.height,
            local: self.local(),
            theater: THEATER.into(),
            tiles,
            waypoints: self.starts,
            overlays: self
                .ore
                .into_iter()
                .map(|(rx, ry)| Overlay {
                    rx,
                    ry,
                    // Flat variants occupy the first twelve images in every group.
                    id: base + minerals.range_inclusive(0, 11) as u8,
                    data: 11,
                })
                .collect(),
        })
    }

    fn preview(self) -> Preview {
        let width = 2 * self.width;
        let height = self.height;
        let local = self.local();
        let view = MapView::new((self.width as i32, self.height as i32), local);
        let mut rgb = vec![0; width * height * 3];
        for row in rgb
            .chunks_exact_mut(width * 3)
            .skip(view.y as usize)
            .take(view.h as usize)
        {
            let (pixels, _) = row.as_chunks_mut::<3>();
            for pixel in pixels
                .iter_mut()
                .skip(2 * view.x as usize)
                .take(2 * view.w as usize)
            {
                *pixel = [91, 109, 62];
            }
        }
        for (x, y) in self.ore {
            let (dx, dy) = view.stagger(x, y);
            let i = ((dy as usize / 2) * width + dx as usize) * 3;
            rgb[i..i + 3].copy_from_slice(&[228, 186, 65]);
        }
        Preview {
            width,
            height,
            rgb,
            local,
            map_width: self.width,
            map_height: self.height,
            game_mode: None,
            theater: THEATER.into(),
            waypoints: self.starts,
        }
    }
}

pub(super) fn build(players: usize, seed: u32, rules: &Sections) -> Result<Map, String> {
    Layout::new(players, seed).map(seed, rules)
}

pub(crate) struct Generated {
    pub map: Map,
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub preview: Preview,
    pub terrain: Vec<(Cell, String)>,
    pub occupants: rera21_assets::map::NeutralRoster,
}

/// The same resolved map is used for a match and for writing a standalone map.
pub(crate) fn materialize(
    id: &str,
    lib: &Library,
    profile: &str,
    rules: &Sections,
) -> Result<Generated, String> {
    if let Some(recipe) = RandomMap::parse(id) {
        let plan = landscape::Plan::new(recipe, landscape::Budget::read(lib, profile));
        return plan.finish(lib, profile, rules);
    }
    let (players, seed) = parse(id).ok_or("invalid random map recipe")?;
    let mut map = build(players, seed, rules)?;
    let ini = theater_ini(lib, profile, THEATER)?;
    let clear = landscape::tiles(&ini, &ini.tile_sets(), "ClearTile", 1)?;
    for cell in &mut map.tiles {
        cell.index = clear;
    }
    Ok(Generated {
        map,
        #[cfg(any(test, not(target_arch = "wasm32")))]
        preview: Layout::new(players, seed).preview(),
        terrain: Vec::new(),
        occupants: Default::default(),
    })
}

fn theater_ini(lib: &Library, profile: &str, theater: &str) -> Result<Ini, String> {
    let name = crate::terrain::theater_ini_name(theater, profile)?;
    Ini::parse(&lib.read(name)?).map_err(|error| format!("{name}: {error}"))
}

pub(crate) fn configured_preview(id: &str, budget: Budget) -> Option<Preview> {
    if let Some(recipe) = RandomMap::parse(id) {
        return Some(landscape::Plan::new(recipe, budget).preview());
    }
    let (players, seed) = parse(id)?;
    Some(Layout::new(players, seed).preview())
}

#[cfg(test)]
pub(crate) fn preview(id: &str) -> Option<Preview> {
    configured_preview(id, Budget::STOCK)
}

/// Check the real TMP classification, before any fight, against the
/// protected deployment pads and mineral fields.
pub(super) fn validate_land(land: &Terrain) -> Result<(), String> {
    let open = |x, y| land.in_playable(x, y) && land.surface(x, y) == SURFACE_LAND;
    for (&id, &(x, y)) in &land.map.waypoints {
        let (left, top) = super::mcv_pad_top_left(x, y);
        for dy in 0..super::BASE_FOOTPRINT {
            for dx in 0..super::BASE_FOOTPRINT {
                if !open(left + dx, top + dy) {
                    return Err(format!("generated start {} cannot deploy", id + 1));
                }
            }
        }
    }
    if land.map.overlays.iter().any(|ore| {
        rera21_match::battle::mineral_base_for_id(ore.id).is_some() && !open(ore.rx, ore.ry)
    }) {
        return Err("generated mineral patch is outside the playable area".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod wells_test;
