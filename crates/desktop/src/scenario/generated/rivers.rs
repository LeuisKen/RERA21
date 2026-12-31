//! River valleys are planned in the projected map rows. Bridges are built
//! in tile coordinates, with the banks and all three lanes at ground level.
use super::landscape::{Ground, Plan, shore};
use super::{Cell, Layout, Overlay, Random, Sections};
use crate::scenario::{find_section_key, section_field, sites::flag_yes};

const BANK_SPACE: i32 = 12;
const BEND: i32 = 5;

/// Split between two complete rows of starting plots. For two players the
/// only row is split by moving its opposite ends to opposite banks.
pub(super) fn separate_banks(layout: &mut Layout, players: usize) {
    let [_, top, _, rows] = layout.local();
    let split = valley_row(top, rows, players);
    let w = layout.width as i32;
    for (x, y) in layout.starts.values_mut() {
        let v = (*x + *y - w - 1) / 2;
        let shift = if players == 2 {
            if *x < *y { -rows / 4 } else { rows / 4 }
        } else {
            0
        };
        let delta = shift
            + if v + shift >= split {
                2 * BANK_SPACE
            } else {
                0
            };
        *x += delta;
        *y += delta;
    }
    layout.height += 2 * BANK_SPACE as usize;
}

fn valley_row(top: i32, rows: i32, players: usize) -> i32 {
    let columns = (players - 1).isqrt() + 1;
    let bands = players.div_ceil(columns).max(2) as i32;
    top + (bands / 2) * rows / bands
}

/// A bridge is centred on one bend where the local river direction is
/// parallel to one of the two cell axes.
#[derive(Clone, Copy)]
struct Crossing {
    column: i32,
    along_x: bool,
}

impl Crossing {
    fn lane_at(self, width: i32, row: i32, distance: i32, lane: i32) -> Cell {
        let (dx, dy) = if self.along_x {
            (distance, lane)
        } else {
            (lane, distance)
        };
        (self.column + row + 1 + dx, width + row - self.column + dy)
    }
}

/// Shape a continuous pair of banks. A one-row bound on adjacent samples
/// prevents diagonally disconnected shore masks on the 2×2 tile lattice.
fn river_offsets(width: usize, crossings: &[Crossing], rng: &mut Random) -> Vec<i32> {
    let mut line = Vec::with_capacity(width);
    let mut level = rng.range_i32(-BEND, BEND);
    for site in crossings {
        let direction = if site.along_x { -1 } else { 1 };
        let before = site.column - BEND;
        let target = -direction * BEND;
        while (line.len() as i32) < before {
            line.push(level);
            let remaining = before - line.len() as i32;
            level = (level + rng.range_i32(-1, 1))
                .clamp(-BEND, BEND)
                .clamp(target - remaining, target + remaining);
        }
        line.extend((-BEND..=BEND).map(|d| direction * d));
        level = -target;
    }
    while line.len() < width {
        line.push(level);
        level = (level + rng.range_i32(-1, 1)).clamp(-BEND, BEND);
    }
    line
}

impl Plan {
    pub(super) fn weave_river(&mut self, density: u8) {
        let view = self.view;
        let mid = valley_row(view.y, view.h - 2 * BANK_SPACE, self.recipe.players) + BANK_SPACE;
        let radius = 2 + i32::from(density.min(2));
        let mut route = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"bend"));
        let count = (view.w / 28).max(2);
        let first_x = route.range_inclusive(0, 1) != 0;
        let crossings: Vec<_> = (0..count)
            .map(|i| Crossing {
                column: view.x + (2 * i + 1) * view.w / (2 * count) + route.range_i32(-2, 2),
                along_x: first_x ^ (i % 2 != 0),
            })
            .collect();
        let line = river_offsets(self.layout.width, &crossings, &mut route);
        let mut art = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"bank"));
        let wet = |u: i32, v: i32| (v - mid - line[u as usize]).abs() <= radius;
        // Carry the channel past both ends of the viewport. The extra rows
        // also leave dry, obstruction-free paths along both banks.
        for u in view.x - 4..view.x + view.w + 4 {
            let centre = mid + line[u as usize];
            for v in centre - radius - 4..=centre + radius + 4 {
                if (u + v) % 2 != 0 {
                    continue;
                }
                let (x, y) = (u + v + 1, view.map.0 + v - u);
                let mask = u8::from(wet(u, v))
                    | u8::from(wet(u + 1, v + 1)) << 1
                    | u8::from(wet(u - 1, v + 1)) << 2
                    | u8::from(wet(u, v + 2)) << 3;
                self.river_block(x, y, mask, &mut art);
            }
        }
        for site in crossings {
            self.cross_valley(site, mid, &mut art);
        }
    }

    fn river_block(&mut self, x: i32, y: i32, mask: u8, art: &mut Random) {
        let water = mask == 15;
        let image = if water {
            art.range_inclusive(0, 5) as u8
        } else if mask != 0 {
            if !self.recipe.snow {
                for iy in y - 1..=y + 2 {
                    for ix in x - 1..=x + 2 {
                        let i = self.packed_cell(ix, iy);
                        if self.cells[i].ground == Ground::Clear && self.cells[i].stages == 0 {
                            self.cells[i].ground = Ground::Fringe;
                        }
                    }
                }
            }
            shore(mask, art)
        } else {
            0
        };
        for sub in 0..4u8 {
            let i = self.packed_cell(x + i32::from(sub % 2), y + i32::from(sub / 2));
            let plot = &mut self.cells[i];
            plot.protected = true;
            if mask != 0 {
                debug_assert_eq!(plot.stages, 0);
                plot.ground = if water {
                    Ground::Water(image, sub)
                } else {
                    Ground::Shore(image, sub)
                };
            }
        }
    }

    fn cross_valley(&mut self, site: Crossing, mid: i32, art: &mut Random) {
        let width = self.view.map.0;
        let cell = |i, lane| site.lane_at(width, mid, i, lane);
        let dry = |offset| {
            (-1..=1).all(|lane| {
                let (x, y) = cell(offset, lane);
                !matches!(
                    self.cells[self.packed_cell(x, y)].ground,
                    Ground::Shore(..) | Ground::Water(..)
                )
            })
        };
        let bank = |sign| {
            (1..=2 * BANK_SPACE)
                .map(|n| n * sign)
                .find(|&i| dry(i))
                .expect("a crossing has level ground beyond the banks")
        };
        let (start, end) = (bank(-1), bank(1));
        // File slots for intact wooden spans. The two end pieces point
        // inwards, and the central lane carries the simulation anchor.
        let (near, deck, far) = if site.along_x {
            (94, 74, 92)
        } else {
            (96, 83, 98)
        };
        // The plank pattern spans four consecutive sections.
        let mut texture = art.range_inclusive(0, 3) as u8;
        for distance in start..=end {
            let id = if distance == start {
                near
            } else if distance == end {
                far
            } else {
                let piece = deck + texture;
                texture = (texture + 1) & 3;
                piece
            };
            for data in 0..3u8 {
                let (rx, ry) = cell(distance, i32::from(data) - 1);
                self.spans.push(Overlay { rx, ry, id, data });
            }
        }
        for (edge, dir) in [(start, -1), (end, 1)] {
            self.reserve(cell(edge + dir, 0), 2);
            self.huts
                .push((cell(edge + 2 * dir, 2 * dir), String::new()));
        }
    }
}

/// Delay type resolution until the chosen profile's building registry is loaded.
pub(super) fn bind_huts(huts: &mut [(Cell, String)], rules: &Sections) -> Result<(), String> {
    if huts.is_empty() {
        return Ok(());
    }
    let kind = find_section_key(rules, "BuildingTypes")
        .and_then(|key| rules.get(key))
        .and_then(|types| {
            types.iter().map(|(_, name)| name.trim()).find(|name| {
                section_field(Some(rules), name, "BridgeRepairHut").is_some_and(flag_yes)
            })
        })
        .ok_or("no bridge repair hut in the building registry")?;
    for (_, name) in huts {
        kind.clone_into(name);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
