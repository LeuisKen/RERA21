//! Lay out the dry side of a shoreline on shared two-cell corners. A dry
//! corner belongs to every block that touches it, even across a map row.
use super::landscape::{Ground, Plan, shore};
use super::{Cell, Geography, Random};

pub(super) const ISLAND_RADIUS: i32 = 25;

struct Coast {
    side: usize,
    dry: Vec<bool>,
}

impl Coast {
    fn corner(&self, x: i32, y: i32) -> usize {
        (y as usize / 2) * self.side + x as usize / 2
    }

    fn fill_pad(&mut self, x: i32, y: i32) {
        let i = self.corner(x, y);
        for j in [i, i + 1, i + self.side, i + self.side + 1] {
            self.dry[j] = true;
        }
    }

    fn bits(&self, i: usize) -> u8 {
        let b = self.side;
        u8::from(!self.dry[i])
            | (u8::from(!self.dry[i + 1]) << 1)
            | (u8::from(!self.dry[i + b]) << 2)
            | (u8::from(!self.dry[i + b + 1]) << 3)
    }

    // No artwork exists for two opposite wet corners. Closing a diagonal
    // notch can propagate to the next box, but never removes dry land.
    fn close_notches(&mut self) {
        loop {
            let mut changed = false;
            for row in 0..self.side - 1 {
                for x in 0..self.side - 1 {
                    let i = row * self.side + x;
                    match self.bits(i) {
                        6 => self.dry[i + 1] = true,
                        9 => self.dry[i] = true,
                        _ => continue,
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }
}

impl Plan {
    pub(super) fn shape_coasts(&mut self, starts: &[Cell]) {
        let side = (self.layout.width + self.layout.height).div_ceil(2) + 3;
        let mut corners = Coast {
            side,
            dry: vec![false; side * side],
        };
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"port"));
        let amount = i32::from(self.recipe.water);
        if self.recipe.geography == Geography::Islands {
            for &(x, y) in starts {
                // Keep a long mining axis and a short, straight embarkation
                // coast. The asymmetric back of the island leaves room to grow.
                let along_y = (-15..=-7).any(|d| self.cells[self.packed_cell(x, y + d)].stages > 0);
                self.island_blocks((x, y), along_y);
                self.island_summit((x, y), along_y);
                let long = rng.range_i32(18, 21) - amount;
                let back = rng.range_i32(16, 19) - amount;
                let front = 12 - amount;
                let skew = rng.range_i32(-3, 3);
                for j in -back..=front {
                    let radius = if j < 0 { back } else { front };
                    let shift = j * skew / back;
                    for i in -long..=long {
                        if i * i * radius * radius + j * j * long * long
                            > radius * radius * long * long
                            || (i + shift).abs() + j.abs() > ISLAND_RADIUS
                        {
                            continue;
                        }
                        let (u, v) = if along_y {
                            (j, i + shift)
                        } else {
                            (i + shift, j)
                        };
                        let at = corners.corner(x + u, y + v);
                        corners.dry[at] = true;
                    }
                }
            }
        } else {
            // Independent, low-frequency shore offsets on the four sides.
            let edges: [Vec<i32>; 4] = std::array::from_fn(|_| {
                (0..side / 4 + 2)
                    .map(|_| rng.range_i32(6, 16) + amount * 4)
                    .collect()
            });
            let margin = |edge: usize, pos: i32| {
                let pos = pos.max(0) as usize;
                let a = pos / 16;
                (edges[edge][a] * (16 - (pos % 16) as i32) + edges[edge][a + 1] * (pos % 16) as i32)
                    / 16
            };
            for y in 0..side as i32 {
                for x in 0..side as i32 {
                    let (u, v) = self.view.stagger(2 * x, 2 * y);
                    let (u, v) = (u - 2 * self.view.x, v - 2 * self.view.y);
                    let (w, h) = (2 * self.view.w, 2 * self.view.h);
                    if u >= 0
                        && v >= 0
                        && u < w
                        && v < h
                        && u >= margin(0, v)
                        && w - u >= margin(1, v)
                        && v >= margin(2, u)
                        && h - v >= margin(3, u)
                    {
                        corners.dry[y as usize * side + x as usize] = true;
                    }
                }
            }
        }
        let stride = self.layout.width * 2 - 1;
        for (i, p) in self.cells.iter().enumerate() {
            if p.protected {
                let (x, y) = self.cell_coords(i, stride);
                corners.fill_pad(x, y);
            }
        }
        corners.close_notches();
        let mut fringe = Vec::new();
        for i in 0..self.cells.len() {
            let (x, y) = self.cell_coords(i, stride);
            if x % 2 != 0 || y % 2 != 0 {
                continue;
            }
            let wet = corners.bits(corners.corner(x, y));
            if wet == 0 {
                continue;
            }
            let id = if wet == 15 {
                rng.range_inclusive(0, 5) as u8
            } else {
                shore(wet, &mut rng)
            };
            if wet != 15 && !self.recipe.snow {
                fringe.push((x, y));
            }
            for sub in 0..4u8 {
                let (a, b) = (x + i32::from(sub % 2), y + i32::from(sub / 2));
                let (u, v) = self.view.stagger(a, b);
                if !(0..stride as i32).contains(&u)
                    || !(0..self.layout.height as i32 * 2).contains(&v)
                {
                    continue;
                }
                let k = self.packed_cell(a, b);
                let cell = &mut self.cells[k];
                debug_assert!(!cell.protected);
                cell.ground = if wet == 15 {
                    Ground::Water(id, sub)
                } else {
                    Ground::Shore(id, sub)
                };
                cell.protected = true;
            }
        }
        for (x, y) in fringe {
            for b in y - 1..=y + 2 {
                for a in x - 1..=x + 2 {
                    if !self.visible(a, b) {
                        continue;
                    }
                    let k = self.packed_cell(a, b);
                    if self.cells[k].ground == Ground::Clear && !self.cells[k].protected {
                        self.cells[k].ground = Ground::Fringe;
                    }
                }
            }
        }
    }

    fn cell_coords(&self, i: usize, stride: usize) -> Cell {
        let col = (i % stride) as i32;
        let row = (i / stride) as i32;
        (1 + row + (col + 1) / 2, self.view.map.0 + row - col / 2)
    }
}
