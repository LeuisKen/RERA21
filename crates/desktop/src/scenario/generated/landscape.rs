//! Version 2. A single plan in map coordinates drives the preview, battlefield
//! and export. Each phase has a separate stream, never the match RNG.
use super::{
    Cell, Generated, Ini, Layout, Library, MapView, Overlay, Preview, Random, RandomMap, Sections,
    THEATER, mineral_image, mineral_image_range, theater_ini,
};
use crate::scenario::{find_section_key, section_field};
use rera21_assets::ini::TileSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Budget {
    min_ore: usize,
    max_ore: usize,
    trees: usize,
}

impl Budget {
    #[cfg(test)]
    pub(crate) const STOCK: Self = Self {
        min_ore: 900,
        max_ore: 1050,
        trees: 600,
    };

    pub(crate) fn read(lib: &Library, profile: &str) -> Self {
        let name = if profile == "ra2" {
            "rmg.ini"
        } else {
            "rmgmd.ini"
        };
        let ini = lib.read(name).and_then(|data| Ini::parse(&data)).ok();
        Self::from_ini(ini.as_ref())
    }

    fn from_ini(ini: Option<&Ini>) -> Self {
        let value = |key, default| {
            ini.and_then(|ini| ini.get("General", key))
                .and_then(|v| v.trim().parse::<u16>().ok())
                .map_or(default, usize::from)
        };
        let min_ore = value("RMGMinimumTiberium", 2500);
        let max_ore = value("RMGMaximumTiberium", 5500).max(min_ore);
        Self {
            min_ore,
            max_ore,
            trees: value("MaxTrees", 500),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Ground {
    #[default]
    Clear,
    Rough,
    Sand,
    Fringe,
    Shore(u8, u8),
    Water(u8, u8),
}

#[derive(Clone, Copy, Default)]
struct Plot {
    ground: Ground,
    protected: bool,
    tree: bool,
    stages: u8,
}

pub(super) struct Plan {
    recipe: RandomMap,
    layout: Layout,
    view: MapView,
    cells: Vec<Plot>,
}

impl Plan {
    pub(super) fn new(recipe: RandomMap, budget: Budget) -> Self {
        let layout = Layout::plots(recipe.players, recipe.seed, false);
        let view = MapView::new((layout.width as i32, layout.height as i32), layout.local());
        let cells = vec![Plot::default(); (layout.width * 2 - 1) * layout.height];
        let mut plan = Self {
            recipe,
            layout,
            view,
            cells,
        };
        let starts: Vec<_> = plan.layout.starts.values().copied().collect();
        plan.protect(&starts);
        plan.deposits(&starts, budget);
        plan.lakes();
        plan.soil();
        plan.forest(budget);
        plan
    }

    fn theater(&self) -> &'static str {
        if self.recipe.snow { "SNOW" } else { THEATER }
    }

    fn area(&self) -> usize {
        (self.view.w * self.view.h * 2) as usize
    }

    fn visible(&self, x: i32, y: i32) -> bool {
        // The open map includes an extra bottom row for elevated terrain.
        // Keep generated features strictly inside the preview crop.
        self.view.contains(x, y, 0, 0)
            && self.view.stagger(x, y).1 < 2 * (self.view.y + self.view.h)
    }

    fn sample(&self, stream: &mut Random) -> Cell {
        let u = self.view.x + stream.range_i32(0, self.view.w - 1);
        let v = self.view.y + stream.range_i32(0, self.view.h - 1);
        (u + v + 1, self.view.map.0 + v - u)
    }

    // Dense row-major order matches the map's staggered rows, including
    // the unused border where LAT adjacency can safely look one cell out.
    fn index(&self, x: i32, y: i32) -> usize {
        let (dx, dy) = self.view.stagger(x, y);
        debug_assert!(
            (0..self.view.map.0 * 2 - 1).contains(&dx) && (0..self.view.map.1 * 2).contains(&dy)
        );
        (dy as usize / 2) * (self.layout.width * 2 - 1) + dx as usize
    }

    fn reserve(&mut self, (x, y): Cell, radius: i32) {
        for iy in y - radius..=y + radius {
            for ix in x - radius..=x + radius {
                let i = self.index(ix, iy);
                self.cells[i].protected = true;
            }
        }
    }

    // Connect each pad to the closest earlier pad. A wide strip around the
    // rasterized edge permits cardinal moves even along a diagonal edge.
    fn protect(&mut self, starts: &[Cell]) {
        for (n, &(x, y)) in starts.iter().enumerate() {
            self.reserve((x, y), 6);
            let Some(&(a, b)) = starts[..n]
                .iter()
                .min_by_key(|&&(a, b)| (a - x).pow(2) + (b - y).pow(2))
            else {
                continue;
            };
            let len = (a - x).abs().max((b - y).abs());
            for i in 1..len {
                self.reserve((x + (a - x) * i / len, y + (b - y) * i / len), 1);
            }
        }
    }

    fn deposits(&mut self, starts: &[Cell], budget: Budget) {
        let quota =
            budget.min_ore + (budget.max_ore - budget.min_ore) * usize::from(self.recipe.ore) / 2;
        if quota == 0 {
            return;
        }
        // Keep the shape identical under rotation so even a profile that
        // computes yield by neighboring ore count gives equal starting value.
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"ore2"));
        let mut shape = Vec::new();
        for x in -17i32..=17 {
            for y in -17i32..=17 {
                if x.abs() + y.abs() > 17 || x.abs().max(y.abs()) <= 6 {
                    continue;
                }
                let distance = (x.abs() - 11).pow(2) + y * y;
                shape.push((distance * 3 + rng.range_i32(0, 13), x, y));
            }
        }
        shape.sort_unstable();
        shape.truncate(quota.div_ceil(12));
        for &(x, y) in starts {
            let rotate = rng.range_inclusive(0, 1) != 0;
            for sign in [-1, 1] {
                let (a, b) = if rotate {
                    (x, y + 9 * sign)
                } else {
                    (x + 9 * sign, y)
                };
                self.reserve((a, b), 3);
            }
            for (n, &(_, a, b)) in shape.iter().enumerate() {
                let (dx, dy) = if rotate { (-b, a) } else { (a, b) };
                let i = self.index(x + dx, y + dy);
                debug_assert!(self.visible(x + dx, y + dy) && self.cells[i].stages == 0);
                self.cells[i].stages = (quota - 12 * n).min(12) as u8;
                self.reserve((x + dx, y + dy), 1);
            }
        }
    }

    fn lakes(&mut self) {
        if self.recipe.water == 0 {
            return;
        }
        let large = self.recipe.water == 2;
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"pool"));
        let target = self.area() / if large { 850 } else { 1600 };
        let mut count = 0;
        for _ in 0..target * 40 {
            if count >= target {
                break;
            }
            let (x, y) = self.sample(&mut rng);
            let radius = if large { 4 } else { 2 };
            let (a, b) = (rng.range_i32(1, radius), rng.range_i32(1, radius));
            let (left, top) = (x - 2 * a - 2, y - 2 * b - 2);
            let (right, bottom) = (x + 2 * a + 1, y + 2 * b + 1);
            if !(top - 1..=bottom + 1).all(|iy| {
                (left - 1..=right + 1)
                    .all(|ix| self.visible(ix, iy) && !self.cells[self.index(ix, iy)].protected)
            }) {
                continue;
            }

            // Sample an ellipse on the vertices of a 2x2 TMP grid. Shared
            // vertices force both neighboring shoreline pieces to agree.
            let inside = |u: i32, v: i32| {
                (u * (b + 1)).pow(2) + (v * (a + 1)).pow(2) < ((a + 1) * (b + 1)).pow(2)
            };
            for v in -b - 1..=b {
                for u in -a - 1..=a {
                    let mask = u8::from(inside(u, v))
                        | u8::from(inside(u + 1, v)) << 1
                        | u8::from(inside(u, v + 1)) << 2
                        | u8::from(inside(u + 1, v + 1)) << 3;
                    if mask == 0 {
                        continue;
                    }
                    let ground = if mask == 15 {
                        let variant = rng.range_inclusive(0, 5) as u8;
                        Ground::Water(variant, 0)
                    } else {
                        // The temperate shore artwork ends in sand. Its outer
                        // edge blends with grass on the adjacent ground, not
                        // inside the 2x2 shoreline block itself.
                        if !self.recipe.snow {
                            for iy in y + 2 * v - 1..=y + 2 * v + 2 {
                                for ix in x + 2 * u - 1..=x + 2 * u + 2 {
                                    let at = self.index(ix, iy);
                                    if self.cells[at].ground == Ground::Clear {
                                        self.cells[at].ground = Ground::Fringe;
                                    }
                                }
                            }
                        }
                        Ground::Shore(shore(mask, &mut rng), 0)
                    };
                    for sub in 0..4u8 {
                        let i = self.index(
                            x + 2 * u + i32::from(sub % 2),
                            y + 2 * v + i32::from(sub / 2),
                        );
                        let cell = &mut self.cells[i];
                        cell.protected = true;
                        cell.ground = match ground {
                            Ground::Shore(id, _) => Ground::Shore(id, sub),
                            Ground::Water(id, _) => Ground::Water(id, sub),
                            _ => unreachable!(),
                        };
                    }
                }
            }
            count += 1;
        }
    }

    fn soil(&mut self) {
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"soil"));
        for _ in 0..self.area() / 240 {
            let (x, y) = self.sample(&mut rng);
            let a = rng.range_i32(3, 10);
            let b = rng.range_i32(3, 10);
            let kind = if rng.range_inclusive(0, 2) == 0 {
                Ground::Sand
            } else {
                Ground::Rough
            };
            for dy in -b..=b {
                for dx in -a..=a {
                    if !self.visible(x + dx, y + dy)
                        || (b * dx).pow(2) + (a * dy).pow(2)
                            > (a * b).pow(2) * rng.range_i32(7, 12) / 10
                    {
                        continue;
                    }
                    let i = self.index(x + dx, y + dy);
                    let cell = &mut self.cells[i];
                    if cell.stages == 0
                        && matches!(cell.ground, Ground::Clear | Ground::Rough | Ground::Sand)
                    {
                        cell.ground = kind;
                    }
                }
            }
        }
    }

    fn forest(&mut self, budget: Budget) {
        if self.recipe.woods == 0 {
            return;
        }
        let dense = self.recipe.woods == 2;
        let cover = if dense { 65 } else { 20 };
        let max = self.area() / if dense { 6 } else { 18 };
        let target = ((self.view.w as usize + 7) * cover * budget.trees / 1000).min(max);
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"wood"));
        let mut count = 0;
        for _ in 0..target {
            let (x, y) = self.sample(&mut rng);
            for _ in 0..if dense { 50 } else { 18 } {
                if count == target {
                    return;
                }
                let ix = x + rng.range_i32(-4, 4) + rng.range_i32(-2, 2);
                let iy = y + rng.range_i32(-4, 4) + rng.range_i32(-2, 2);
                if !self.visible(ix, iy) {
                    continue;
                }
                let i = self.index(ix, iy);
                let cell = &mut self.cells[i];
                if !cell.protected && !cell.tree {
                    cell.tree = true;
                    count += 1;
                }
            }
        }
    }

    pub(super) fn preview(&self) -> Preview {
        let width = self.layout.width * 2;
        let height = self.layout.height;
        let mut rgb = vec![0; width * height * 3];
        for (row, (cells, pixels)) in self
            .cells
            .chunks_exact(width - 1)
            .zip(rgb.chunks_exact_mut(width * 3))
            .enumerate()
        {
            if !(self.view.y..self.view.y + self.view.h).contains(&(row as i32)) {
                continue;
            }
            for (col, pixel) in pixels
                .chunks_exact_mut(3)
                .enumerate()
                .skip(2 * self.view.x as usize)
                .take(2 * self.view.w as usize)
            {
                let cell = cells[col];
                let color = if cell.tree {
                    [31, 67, 36]
                } else if cell.stages > 0 {
                    [247, 179, 43]
                } else {
                    match (self.recipe.snow, cell.ground) {
                        (_, Ground::Water(..)) => [37, 82, 122],
                        (_, Ground::Fringe) => [197, 177, 102],
                        (true, Ground::Shore(..)) => [142, 180, 202],
                        (false, Ground::Shore(..)) => [180, 164, 111],
                        (true, Ground::Sand) => [184, 202, 212],
                        (false, Ground::Sand) => [159, 147, 83],
                        (true, Ground::Rough) => [169, 186, 181],
                        (false, Ground::Rough) => [99, 121, 49],
                        (true, Ground::Clear) => [216, 228, 236],
                        (false, Ground::Clear) => [130, 143, 75],
                    }
                };
                pixel.copy_from_slice(&color);
            }
        }
        Preview {
            width,
            height,
            rgb,
            local: self.layout.local(),
            map_width: self.layout.width,
            map_height: self.layout.height,
            game_mode: None,
            theater: self.theater().into(),
            waypoints: self.layout.starts.clone(),
        }
    }

    pub(super) fn finish(
        self,
        lib: &Library,
        profile: &str,
        rules: &Sections,
    ) -> Result<Generated, String> {
        let preview = self.preview();
        let ini = theater_ini(lib, profile, self.theater())?;
        let sets = ini.tile_sets();
        let first = |key, count| tiles(&ini, &sets, key, count);
        let clear = first("ClearTile", 1)?;
        let rough = (first("RoughTile", 1)?, first("ClearToRoughLat", 16)?);
        // The same keys select snowy rock in the snow theater.
        let sand = (first("SandTile", 1)?, first("ClearToSandLat", 16)?);
        // The temperate theater names beach sand "Green" in its LAT table.
        let fringe = if !self.recipe.snow && self.recipe.water != 0 {
            Some((first("GreenTile", 1)?, first("ClearToGreenLat", 16)?))
        } else {
            None
        };
        let (water, shore) = if self.recipe.water != 0 {
            (first("WaterSet", 6)?, first("ShorePieces", 40)?)
        } else {
            (0, 0)
        };
        let trees = tree_types(rules);
        let mut variety = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"leaf"));
        let mut minerals = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"gold"));
        let (ore, _) =
            mineral_image_range(mineral_image(Some(rules), 0).1).ok_or("missing mineral image")?;
        let mut terrain = Vec::new();
        let mut map = self.layout.map(self.recipe.seed, rules)?;
        map.theater.clone_from(&preview.theater);
        let stride = map.width * 2 - 1;
        for (i, (tile, cell)) in map.tiles.iter_mut().zip(&self.cells).enumerate() {
            let (x, y) = (tile.rx, tile.ry);
            (tile.index, tile.sub) = match cell.ground {
                Ground::Clear => (clear, 0),
                Ground::Shore(id, sub) => (shore + usize::from(id), usize::from(sub)),
                Ground::Water(id, sub) => (water + usize::from(id), usize::from(sub)),
                Ground::Rough | Ground::Sand | Ground::Fringe => {
                    let (base, edge) = match cell.ground {
                        Ground::Rough => rough,
                        Ground::Sand => sand,
                        _ => fringe.ok_or("no beach transition in this theater")?,
                    };
                    let mut mask = 0;
                    for (bit, (dx, dy)) in
                        [(0, -1), (1, 0), (0, 1), (-1, 0)].into_iter().enumerate()
                    {
                        let (u, v) = self.view.stagger(x + dx, y + dy);
                        let at = v as usize / 2 * stride + u as usize;
                        let neighbor = self.cells[at].ground;
                        let coast =
                            cell.ground == Ground::Fringe && matches!(neighbor, Ground::Shore(..));
                        if neighbor != cell.ground && !coast {
                            mask |= 1 << bit;
                        }
                    }
                    (if mask == 0 { base } else { edge + mask }, 0)
                }
            };
            if cell.stages > 0 {
                map.overlays.push(Overlay {
                    rx: x,
                    ry: y,
                    id: ore + minerals.range_inclusive(0, 11) as u8,
                    data: cell.stages - 1,
                });
            }
            if cell.tree {
                if trees.is_empty() {
                    return Err("no registered tree types for generated terrain".into());
                }
                let kind = trees[variety.range_inclusive(0, trees.len() as u32 - 1) as usize];
                terrain.push(((x, y), kind.to_owned()));
            }
            debug_assert_eq!(i, tile.dy as usize / 2 * stride + tile.dx as usize);
        }
        // Serialized overlays traverse each staggered row from right to left.
        // Use that order in memory too so round trips preserve object indices.
        map.overlays
            .sort_unstable_by_key(|o| ((o.rx + o.ry - map.width as i32 - 1) / 2, o.ry - o.rx));
        terrain.sort_unstable_by_key(|&((x, y), _)| (y, x));
        Ok(Generated {
            map,
            terrain,
            preview,
        })
    }
}

// The shore set stores three variations per straight and two per corner.
// Masks use the wet vertices in sub-tile order (NW, NE, SW, SE).
fn shore(mask: u8, rng: &mut Random) -> u8 {
    let first = match mask {
        12 => 0,
        10 => 8,
        3 => 16,
        5 => 24,
        14 => 6,
        11 => 14,
        7 => 22,
        13 => 30,
        8 => 32,
        2 => 34,
        1 => 36,
        4 => 38,
        _ => unreachable!("a convex ellipse cannot make a diagonal saddle"),
    };
    first + rng.range_inclusive(0, if mask.count_ones() == 2 { 2 } else { 1 }) as u8
}

pub(super) fn tiles(ini: &Ini, sets: &[TileSet], key: &str, count: usize) -> Result<usize, String> {
    ini.get("General", key)
        .and_then(|value| value.trim().parse::<usize>().ok())
        .and_then(|n| sets.get(n))
        .filter(|set| {
            set.count >= count
                && set
                    .first
                    .checked_add(count)
                    .is_some_and(|end| end <= u16::MAX as usize)
        })
        .map(|set| set.first)
        .ok_or_else(|| format!("theater does not supply {count} tiles for {key}"))
}

fn tree_types(rules: &Sections) -> Vec<&str> {
    let Some(types) = find_section_key(rules, "TerrainTypes").and_then(|key| rules.get(key)) else {
        return Vec::new();
    };
    types
        .iter()
        .filter_map(|(_, name)| {
            let name = name.trim();
            let (family, suffix) = name.split_at_checked(4)?;
            if !family.eq_ignore_ascii_case("TREE")
                || suffix.len() != 2
                || !(1..=25).contains(&suffix.parse::<u8>().ok()?)
            {
                return None;
            }
            if let Some(size) = section_field(Some(rules), name, "Foundation")
                && !size.trim().eq_ignore_ascii_case("1x1")
            {
                return None;
            }
            Some(name)
        })
        .collect()
}

#[cfg(test)]
mod tests;
