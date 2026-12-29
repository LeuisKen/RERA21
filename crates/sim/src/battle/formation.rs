//! Ordinary group moves assign navigation goals before any member starts a
//! new stride. A goal is not a reservation. Sub-cell ownership stays with
//! the locomotor, including the stride in progress when the command arrives.

use super::{Battle, MOBILITY_FLY, MOBILITY_LAND};
use crate::map::terrain::CellLevel;

type Cell = (i32, i32);

// The probe walks six unit-length intervals from the click along each ray.
// This bounds the footprint of a formation, never the number of recipients.
const REACH: i32 = 6;
const SPAN: usize = (REACH * 2 + 1) as usize;

#[derive(Clone, Copy)]
pub(super) struct Member {
    /// Index in the sorted admitted list, also the destination slot.
    order: usize,
    /// First occurrence in the player selection before filtering and sorting.
    rank: usize,
    ui: usize,
    position: [i32; 3],
    source: usize,
    distance: u64,
}

fn distance(a: [i32; 3], b: [i32; 3]) -> u64 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| u64::from(a.abs_diff(b)).pow(2))
        .sum::<u64>()
        .isqrt()
}

/// Nearest cell to a point on the ray from the center of the clicked cell.
/// Each axis is rounded after scaling, without accumulating diagonal drift.
fn offset(delta: Cell, step: i32) -> Cell {
    let square =
        u64::from(delta.0.unsigned_abs()).pow(2) + u64::from(delta.1.unsigned_abs()).pow(2);
    if square == 0 {
        return (0, 0);
    }
    let axis = |v: i32| {
        let twice = u64::from(v.unsigned_abs()) * (2 * step) as u64;
        let magnitude = (twice * twice / square).isqrt().div_ceil(2);
        v.signum() * magnitude as i32
    };
    (axis(delta.0), axis(delta.1))
}

fn mark((dx, dy): Cell) -> usize {
    (dy + REACH) as usize * SPAN + (dx + REACH) as usize
}

impl Battle {
    /// Return false for moves using other surface or movement models. They
    /// retain their own layer, terrain and lane allocation.
    pub(super) fn assign_formation(&mut self, x: i32, y: i32, selection: &[u32]) -> bool {
        if self.order_ids.len() < 2 || self.terrain_grid().and_then(|g| g.get(x, y)).is_none() {
            return false;
        }
        self.ensure_occupancy();
        self.formation.clear();
        let mut sum = [0i64; 3];
        let flight = self
            .index_of(self.order_ids[0])
            .is_some_and(|i| self.agents[i].motion.jet != 0);
        for (order, &id) in self.order_ids.iter().enumerate() {
            let Some(ui) = self.index_of(id) else {
                return false;
            };
            let a = &self.agents[ui];
            if flight {
                if a.motion.jet == 0 {
                    return false;
                }
                if order == 0 && !self.formation_air_cell(x, y) {
                    return false;
                }
            } else {
                if a.mobility != MOBILITY_LAND
                    || a.motion.jet != 0
                    || self.unit_on_bridge(id)
                    || !(self.is_walking_infantry(ui) || self.is_ground_drive(ui))
                {
                    return false;
                }
                let Some((goal, false)) = self.move_surface(x, y, MOBILITY_LAND, Some(id)) else {
                    return false;
                };
                if self.high_deck_at(goal)
                    || self.assign_cell_blocked(goal, MOBILITY_LAND, false, &[])
                {
                    return false;
                }
            }
            // Surface samples use cell centers as zero. Shift to the grid's
            // corner origin before taking the centroid and the occupied cell.
            let ([px, py, z], _) = self.surface_position_at(ui);
            let position = [px + 128, py + 128, z];
            let Some(source) =
                self.cell_index(position[0].div_euclid(256), position[1].div_euclid(256))
            else {
                return false;
            };
            for (s, v) in sum.iter_mut().zip(position) {
                *s += i64::from(v);
            }
            self.formation.push(Member {
                order,
                rank: order,
                ui,
                position,
                source,
                distance: 0,
            });
        }
        let centroid = sum.map(|v| (v / self.formation.len() as i64) as i32);
        // Occupancy and cancellation require sorted, unique IDs. Restore
        // the relative input order only for admitted formation members.
        // Iterating backwards makes the first occurrence of duplicates win.
        if selection != self.order_ids.as_slice() {
            for (rank, id) in selection.iter().enumerate().rev() {
                if let Ok(index) = self.order_ids.binary_search(id) {
                    self.formation[index].rank = rank;
                }
            }
        }
        // Later selections win center ties. The outward sweep visits equal
        // distances in their original selection order.
        let Some(&anchor) = self
            .formation
            .iter()
            .min_by_key(|m| (distance(m.position, centroid), core::cmp::Reverse(m.rank)))
        else {
            return false;
        };
        let origin = self.cell_xy(anchor.source);
        for m in &mut self.formation {
            m.distance = distance(m.position, anchor.position);
        }
        self.formation
            .sort_unstable_by_key(|m| (m.distance, m.rank));
        self.dests.resize(self.order_ids.len(), (x, y));
        // Reuse the path scratch as a source-cell -> first member index.
        // No path search runs here. Surface connectivity uses its own cache.
        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        let mut claimed = [false; SPAN * SPAN];
        claimed[mark((0, 0))] = true;
        for n in 0..self.formation.len() {
            let m = self.formation[n];
            if self.bfs_seen[m.source] == self.bfs_stamp {
                if flight {
                    return false;
                }
                self.dests[m.order] = self.dests[self.bfs_parent[m.source] as usize];
                continue;
            }
            self.bfs_seen[m.source] = self.bfs_stamp;
            self.bfs_parent[m.source] = m.order as i32;
            let u = self.units[m.ui];
            // Source grouping uses the physical cell. Direction instead
            // follows the current stride's reserved end, not the old order.
            let delta = (u.x - origin.0, u.y - origin.1);
            let slot = if n == 0 {
                (0, 0)
            } else {
                self.probe_formation_ray((x, y), delta, m.ui, &claimed)
            };
            if flight && n != 0 && claimed[mark(slot)] {
                return false;
            }
            claimed[mark(slot)] = true;
            self.dests[m.order] = (x + slot.0, y + slot.1);
        }
        true
    }

    fn formation_air_cell(&self, x: i32, y: i32) -> bool {
        self.cell_index(x, y).is_some_and(|cell| {
            self.terrain_passable_at(cell, MOBILITY_FLY)
                && !self.assign_cell_blocked(cell, MOBILITY_FLY, false, &[])
        })
    }

    fn probe_formation_ray(
        &mut self,
        center: Cell,
        delta: Cell,
        ui: usize,
        claimed: &[bool; SPAN * SPAN],
    ) -> Cell {
        let (x, y) = center;
        let id = self.units[ui].id;
        let flight = self.agents[ui].motion.jet != 0;
        let mover = self.ground_mover_at(id, MOBILITY_LAND, Some(ui));
        let Some(base) = self
            .terrain_grid()
            .and_then(|g| g.get(x, y))
            .map(|tile| tile.height(false))
        else {
            return (0, 0);
        };
        let mut previous = (0, 0);
        for step in 1..=REACH {
            let candidate = offset(delta, step);
            let (cx, cy) = (x + candidate.0, y + candidate.1);
            if !self.in_bounds(cx, cy) || !self.player_dest_playable(cx, cy) {
                break;
            }
            if flight {
                if !claimed[mark(candidate)] && self.formation_air_cell(cx, cy) {
                    return candidate;
                }
                continue;
            }
            let Some((cell, false)) =
                self.move_surface_at(cx, cy, MOBILITY_LAND, Some((ui, mover)))
            else {
                continue;
            };
            if !self.same_island(CellLevel::ground(x, y), CellLevel::ground(cx, cy), id) {
                continue;
            }
            if claimed[mark(candidate)] {
                previous = candidate;
                continue;
            }
            if self
                .terrain_grid()
                .is_some_and(|g| g.cells()[cell].height(false).abs_diff(base) > 2)
            {
                break;
            }
            if !self.assign_cell_blocked(cell, MOBILITY_LAND, false, &[]) {
                return candidate;
            }
        }
        previous
    }
}

#[cfg(test)]
mod tests;
