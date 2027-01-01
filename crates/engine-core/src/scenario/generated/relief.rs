//! Seeded uplands. Every edit owns a complete footprint, including the
//! approach to a cut in a cliff. Rejected sites leave the field untouched.
use super::coasts::ISLAND_RADIUS;
use super::landscape::{Ground, Plan, tiles};
use super::{Cell, Geography, Ini, Random};
use rera21_assets::ini::TileSet;

#[cfg(test)]
mod tests;

// Small slopes have one cell. For larger pieces the low nibble identifies a
// subtile, the remainder selects a file relative to a theater's tile set.
const WALL: u16 = 0x100;
const CUT: u16 = 0x400;
const LEDGE: u8 = 4;

pub(super) fn resolve_grade(
    ini: &Ini,
    sets: &[TileSet],
    code: u16,
) -> Result<(usize, usize), String> {
    let (key, number, sub) = match code {
        1..=12 => ("RampBase", usize::from(code), 0),
        WALL..CUT => (
            "CliffSet",
            usize::from((code - WALL) >> 4),
            usize::from(code & 15),
        ),
        CUT.. => (
            "CliffRamps",
            usize::from((code - CUT) >> 4),
            usize::from(code & 15),
        ),
        _ => return Err("unknown incline".into()),
    };
    if number == 0 {
        return Err("empty incline piece".into());
    }
    Ok((tiles(ini, sets, key, number)? + number - 1, sub))
}

impl Plan {
    // Make room on the far end of an island's mining axis before laying
    // down any shoreline. Keep the short embarkation coast unobstructed.
    pub(super) fn island_summit(&mut self, (x, y): Cell, along_y: bool) {
        let strength = self.recipe.hills;
        if strength == 0 {
            return;
        }
        // Odd-width contours leave a flat top and an equal number of
        // ramp cells on all four sides. A radius r uses 2r+1 cells
        // along the ore axis and reaches r more across it.
        for r in (2..=i32::from(strength.min(2)) + 1).rev() {
            let side = 2 * r + 1;
            for sign in [1, -1] {
                for edge in 0..=ISLAND_RADIUS - 3 * r {
                    let offset = (edge + r) * sign;
                    let (u, v) = if along_y {
                        (x - r, y + offset - r)
                    } else {
                        (x + offset - r, y - r)
                    };
                    if !self.upland_site((u, v), side, side, r as u8) {
                        continue;
                    }
                    let corner = |a: i32, b: i32| a.min(side - a).min(b).min(side - b) as u8;
                    for j in 0..side {
                        for i in 0..side {
                            let (height, grade) = slope_piece(
                                corner(i, j),
                                corner(i + 1, j),
                                corner(i + 1, j + 1),
                                corner(i, j + 1),
                            );
                            self.set_grade((u + i, v + j), height, grade);
                        }
                    }
                    return;
                }
            }
        }
    }

    pub(super) fn raise_cliffs(&mut self, strength: u8) {
        if strength < 2 || self.recipe.geography == Geography::Islands {
            return;
        }
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"crag"));
        // A smaller bench can fit between protected valleys where the
        // larger outcrops fail. A six-cell cut and its two corners are
        // the minimum span for a complete approach to a flat summit.
        let mut count = 0;
        for (target, max_side, attempts) in [
            (self.area().div_ceil(3200), 14, 40),
            (self.area().div_ceil(10000), 8, 200),
        ] {
            if count >= target {
                break;
            }
            for _ in 0..(target - count) * attempts {
                let (x, y) = self.sample(&mut rng);
                let w = rng.range_i32(8, max_side);
                let h = rng.range_i32(8, max_side);
                let origin = (x - w / 2, y - h / 2);
                // Leave a lane at the foot of the cliffs, also allowing
                // for the inaccessible cells behind a four-level drop.
                if self.upland_site((origin.0 - 2, origin.1 - 2), w + 7, h + 7, LEDGE) {
                    self.ledge_with_access(origin, w, h, &mut rng);
                    count += 1;
                    if count == target {
                        break;
                    }
                }
            }
        }
    }

    pub(super) fn sculpt(&mut self, strength: u8) {
        if strength == 0 {
            return;
        }
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"hill"));
        let mut left = self.area().div_ceil(if strength >= 2 { 850 } else { 1650 });
        for _ in 0..left * 48 {
            let (x, y) = self.sample(&mut rng);
            // A narrow strip between the shore and a protected field can
            // still support a small summit. Fit complete rings around it.
            if !self.upland_site((x - 2, y - 2), 4, 4, 2) {
                continue;
            }
            let mut lens = Knoll::draw_axes(&mut rng, strength);
            loop {
                let (a, b) = (lens.east, lens.south);
                if (a, b) == (2, 2) || self.upland_site((x - a, y - b), 2 * a, 2 * b, lens.peak) {
                    break;
                }
                lens.trim_outer_ring();
            }
            self.grade_knoll((x, y), &lens);
            left -= 1;
            if left == 0 {
                break;
            }
        }
    }

    fn grade_knoll(&mut self, (x, y): Cell, lens: &Knoll) {
        for dy in -lens.south..lens.south {
            for dx in -lens.east..lens.east {
                let (height, slope) = lens.facet(dx, dy);
                if height != 0 || slope != 0 {
                    self.set_grade((x + dx, y + dy), height, slope);
                }
            }
        }
    }

    fn upland_site(&self, (x, y): Cell, w: i32, h: i32, ceiling: u8) -> bool {
        // The playable crop is convex in world coordinates, including at
        // the maximum projected lift. Check its corners once per candidate.
        for u in [x, x + w - 1] {
            for v in [y, y + h - 1] {
                if !self.visible(u, v) || !self.view.contains(u, v, ceiling, 0) {
                    return false;
                }
            }
        }
        (y..y + h).all(|v| {
            (x..x + w).all(|u| {
                let cell = self.cells[self.packed_cell(u, v)];
                !cell.protected && !cell.tree && cell.stages == 0 && cell.ground == Ground::Clear
            })
        })
    }

    fn set_grade(&mut self, at: Cell, height: u8, slope: u16) {
        let i = self.packed_cell(at.0, at.1);
        let p = &mut self.cells[i];
        p.protected = true;
        p.rise = height;
        p.incline = slope;
    }

    fn ledge_with_access(&mut self, (x, y): Cell, w: i32, h: i32, rng: &mut Random) {
        for row in -2..h + 5 {
            for col in -2..w + 5 {
                let high = (0..w).contains(&col) && (0..h).contains(&row);
                self.set_grade((x + col, y + row), if high { LEDGE } else { 0 }, 0);
            }
        }

        // Top and left lips use only high subtiles. The two faces visible
        // to the camera include their matching bases in the same TMP.
        let mut rock = |u: i32, v: i32, piece: u16, sub: u16| {
            let height = if u < w && v < h { LEDGE } else { 0 };
            self.set_grade((x + u, y + v), height, WALL + piece * 16 + sub);
        };
        rock(0, 0, rng.range_inclusive(29, 30) as u16, 0);
        rock(w - 1, 0, 22, 0);
        rock(w, 0, 22, 1);
        rock(0, h - 1, 2, 0);
        rock(0, h, 2, 1);
        let point = rng.range_inclusive(9, 11) as u16;
        rock(w - 1, h - 1, point, 0);
        rock(w, h - 1, point, 1);
        rock(w - 1, h, point, 2);

        let east_exit = rng.range_inclusive(0, 1) != 0;
        let mut exit = (0, 0);
        for east in [false, true] {
            let length = if east { h } else { w };
            let lip = if east { 35 } else { 23 };
            for k in (1..length - 1).step_by(2) {
                let pair = k + 1 < length - 1;
                let piece = lip
                    + if pair {
                        rng.range_inclusive(0, 2) as u16
                    } else {
                        3
                    };
                for d in 0..=i32::from(pair) {
                    let (u, v) = if east { (0, k + d) } else { (k + d, 0) };
                    rock(u, v, piece, d as u16);
                }
            }
            let gap = if east == east_exit {
                rng.range_i32(6, 8).min(length - 2)
            } else {
                0
            };
            let start = rng.range_i32(1, length - 1 - gap);
            let face = if east { 15 } else { 5 };
            for (lo, hi) in [(1, start), (start + gap, length - 1)] {
                for k in (lo..hi).step_by(2) {
                    let pair = k + 1 < hi;
                    let piece = face
                        + if pair {
                            rng.range_inclusive(0, 2) as u16
                        } else {
                            3
                        };
                    for d in 0..=i32::from(pair) {
                        for foot in 0..2 {
                            let (u, v, slot) = if east {
                                (w - 1 + foot, k + d, d * 2 + foot)
                            } else {
                                (k + d, h - 1 + foot, d + foot * (1 + i32::from(pair)))
                            };
                            rock(u, v, piece, slot as u16);
                        }
                    }
                }
            }
            if gap > 0 {
                // The other edge must be finished before cutting this one.
                // Save the cut until the perimeter writer releases the plan.
                exit = (start, gap);
            }
        }
        let (start, gap) = exit;
        self.ledge_cut((x, y), if east_exit { w } else { h }, east_exit, start, gap);
    }

    fn ledge_cut(&mut self, (x, y): Cell, depth: i32, east: bool, start: i32, width: i32) {
        for stripe in 0..width {
            let flank = stripe.min(width - stripe - 1);
            let far = stripe >= width / 2;
            for front in 0..i32::from(LEDGE) {
                let along = start + stripe;
                let across = depth - 2 + front;
                let at = if east {
                    (x + across, y + along)
                } else {
                    (x + along, y + across)
                };
                if flank >= 3 {
                    self.set_grade(at, LEDGE - 1 - front as u8, if east { 3 } else { 4 });
                    continue;
                }
                // Shoulder pieces wrap around a regular four-level ramp.
                // Each outside corner has two empty slots.
                let height = match flank {
                    0 if front == 0 || front == 3 => continue,
                    0 => {
                        if front == 1 {
                            LEDGE
                        } else {
                            0
                        }
                    }
                    1 => {
                        if front <= 1 {
                            LEDGE - 1
                        } else {
                            0
                        }
                    }
                    _ => LEDGE - 1 - front as u8,
                };
                let local = if far { 2 - flank } else { flank };
                let (piece, slot) = if east {
                    (if far { 3 } else { 4 }, local * 4 + front)
                } else {
                    (if far { 2 } else { 1 }, front * 3 + local)
                };
                self.set_grade(at, height, CUT + 16 * piece + slot as u16);
            }
        }
    }
}

// Integer contours with independent axis lengths and clipped corners. The
// four corners of a cell move by at most one level across either diagonal.
// Their extrema are at opposite corners, so a saddle cannot be requested.
struct Knoll {
    east: i32,
    south: i32,
    reach: i32,
    peak: u8,
}

impl Knoll {
    fn draw_axes(rng: &mut Random, strength: u8) -> Self {
        let east = rng.range_i32(3, 8);
        let south = rng.range_i32(3, 8);
        let reach = rng.range_i32(east.max(south), east + south - 1);
        let peak = rng.range_inclusive(1, if strength >= 2 { 4 } else { 2 }) as u8;
        Self {
            east,
            south,
            reach,
            peak,
        }
    }

    fn trim_outer_ring(&mut self) {
        if self.east > self.south {
            self.east -= 1;
        } else {
            self.south -= 1;
        }
        self.peak = self.peak.min(self.east.min(self.south) as u8);
        self.reach = self.reach.min(self.east + self.south - 1);
    }

    fn vertex(&self, x: i32, y: i32) -> u8 {
        let (x, y) = (x.abs(), y.abs());
        (self.east - x)
            .min(self.south - y)
            .min((self.reach - x - y + 1) / 2)
            .clamp(0, i32::from(self.peak)) as u8
    }

    fn facet(&self, x: i32, y: i32) -> (u8, u16) {
        let nw = self.vertex(x, y);
        let ne = self.vertex(x + 1, y);
        let se = self.vertex(x + 1, y + 1);
        let sw = self.vertex(x, y + 1);
        slope_piece(nw, ne, se, sw)
    }
}

fn slope_piece(nw: u8, ne: u8, se: u8, sw: u8) -> (u8, u16) {
    let base = nw.min(ne).min(se).min(sw);
    let high = (nw - base) | ((ne - base) << 1) | ((se - base) << 2) | ((sw - base) << 3);
    let angle = match high {
        0 => 0,
        6 => 1,
        12 => 2,
        9 => 3,
        3 => 4,
        4 => 5,
        8 => 6,
        1 => 7,
        2 => 8,
        14 => 9,
        13 => 10,
        11 => 11,
        7 => 12,
        _ => unreachable!("unsupported knoll contour"),
    };
    (base, angle)
}
