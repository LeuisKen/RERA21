//! Reusable reverse-BFS distance field for long-range first steps on large maps.
//! Walls are terrain + fixed [`KIND_BASE`] ground occupancy; movers are resolved at step time.
//! Flight uses the air layer only (overflies bases / ground movers); same-layer rules match routes.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use super::{Battle, KIND_BASE, MOBILITY_FLY, neighbors4};

/// Same-mode goals within this field distance of the cached center may share it.
const REUSE_RADIUS: u16 = 48;

/// Cached reverse-BFS distances from one goal under one mobility mode.
#[derive(Default)]
pub(super) struct Field {
    /// Cell → distance from goal; `u16::MAX` = unknown / unreachable.
    dist: Vec<u16>,
    /// BFS frontier only (cell indices).
    queue: VecDeque<usize>,
    mode: u8,
    goal: (i32, i32),
    pub(super) ready: bool,
    /// Tick when `rebuilt` was last reset / last rebuild recorded.
    rebuild_tick: u32,
    /// At most one rebuild per simulation tick.
    rebuilt: bool,
    /// Whether this field was built with [`Battle::path_playable_gate`] on.
    /// Prevents reusing a script (ungated) field for ordinary playable pathing.
    pub(super) playable_gated: bool,
    /// Terrain grid generation observed when the field was last rebuilt.
    /// Mismatch → force invalidate (bridge collapse / wall / land edits).
    terrain_gen: u32,
    /// Fixed occupancy is shared with the naval connectivity cache.
    pub(super) wall_revision: u64,
}

impl Field {
    pub(super) fn invalidate(&mut self) {
        self.ready = false;
        self.wall_revision = self.wall_revision.wrapping_add(1);
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum OccKind {
    Free,
    Mover,
    Permanent,
}

impl Battle {
    /// First step via the reusable reverse-BFS field.
    ///
    /// - `None` — not applicable; caller keeps the ordinary BFS.
    /// - `Some(None)` — wait in place this tick (e.g. mover blocking the downhill).
    /// - `Some(Some(step))` — take that adjacent step.
    pub(super) fn field_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<Option<(i32, i32)>> {
        self.ensure_occupancy();
        let mode = self.mobility_of(id);
        if !self.flow_prepare(mode, goal) {
            return None;
        }
        let si = self.cell_index(start.0, start.1)?;
        if si >= self.flow.dist.len() {
            return None;
        }
        let d0 = self.flow.dist[si];
        if d0 == u16::MAX {
            return None;
        }
        if d0 == 0 {
            // At the field center: stay only when it is the requested goal.
            return if start == goal { Some(None) } else { None };
        }

        let width = self.width;
        let height = self.height;

        // Pass 1: strictly decreasing free neighbors, NESW tie order.
        let mut mover_on_decrease = false;
        for (nx, ny) in neighbors4(start.0, start.1) {
            if nx < 0 || ny < 0 || nx >= width || ny >= height {
                continue;
            }
            let ni = (ny as usize) * (width as usize) + (nx as usize);
            let dn = self.flow.dist[ni];
            if dn == u16::MAX || dn >= d0 {
                continue;
            }
            if !self.terrain_passable(nx, ny, mode) {
                continue;
            }
            match self.flow_occupy_kind(ni, id, mode) {
                OccKind::Free => return Some(Some((nx, ny))),
                OccKind::Mover => mover_on_decrease = true,
                OccKind::Permanent => {}
            }
        }

        // Prefer waiting when a mover blocks the downhill path.
        if mover_on_decrease {
            return Some(None);
        }

        // Permanent blockage / no downhill free cell: allow retreat / detour
        // onto finite-dist free neighbors (may be non-decreasing), min dist, NESW.
        let mut best: Option<(u16, i32, i32)> = None;
        let mut mover_side = false;
        for (nx, ny) in neighbors4(start.0, start.1) {
            if nx < 0 || ny < 0 || nx >= width || ny >= height {
                continue;
            }
            let ni = (ny as usize) * (width as usize) + (nx as usize);
            if !self.terrain_passable(nx, ny, mode) {
                continue;
            }
            match self.flow_occupy_kind(ni, id, mode) {
                OccKind::Free => {
                    let dn = self.flow.dist[ni];
                    if dn == u16::MAX {
                        continue;
                    }
                    let take = match best {
                        None => true,
                        Some((bd, _, _)) => dn < bd,
                    };
                    if take {
                        best = Some((dn, nx, ny));
                    }
                }
                OccKind::Mover => mover_side = true,
                OccKind::Permanent => {}
            }
        }
        if let Some((_, nx, ny)) = best {
            return Some(Some((nx, ny)));
        }
        if mover_side {
            return Some(None);
        }
        None
    }

    /// Ensure a usable field for `mode` / `goal`, or report that this request should BFS.
    fn flow_prepare(&mut self, mode: u8, goal: (i32, i32)) -> bool {
        if self.flow.rebuild_tick != self.tick {
            self.flow.rebuild_tick = self.tick;
            self.flow.rebuilt = false;
        }
        // Terrain edits that bypass helpers still bump generation — drop stale fields.
        let terrain_gen = self.terrain_grid().map(|g| g.generation()).unwrap_or(0);
        if self.flow.ready && self.flow.terrain_gen != terrain_gen {
            self.flow.invalidate();
        }
        if self.flow_can_reuse(mode, goal) {
            return true;
        }
        if self.flow.rebuilt {
            // One rebuild already this tick; mismatched requests keep the old BFS.
            return false;
        }
        self.flow_rebuild(mode, goal)
    }

    fn flow_can_reuse(&self, mode: u8, goal: (i32, i32)) -> bool {
        if !self.flow.ready || self.flow.mode != mode {
            return false;
        }
        let terrain_gen = self.terrain_grid().map(|g| g.generation()).unwrap_or(0);
        if self.flow.terrain_gen != terrain_gen {
            return false;
        }
        // Script ungated fields must not satisfy ordinary playable requests.
        if self.flow.playable_gated != self.path_playable_gate {
            return false;
        }
        if self.flow.goal == goal {
            return true;
        }
        let Some(gi) = self.cell_index(goal.0, goal.1) else {
            return false;
        };
        if gi >= self.flow.dist.len() {
            return false;
        }
        let d = self.flow.dist[gi];
        d != u16::MAX && d <= REUSE_RADIUS
    }

    fn flow_rebuild(&mut self, mode: u8, goal: (i32, i32)) -> bool {
        let Some(goal_i) = self.cell_index(goal.0, goal.1) else {
            self.flow.ready = false;
            return false;
        };
        if !self.terrain_passable(goal.0, goal.1, mode) || self.flow_is_base_wall(goal_i, mode) {
            self.flow.ready = false;
            return false;
        }
        let cells = self.cell_count();
        if cells == 0 {
            self.flow.ready = false;
            return false;
        }

        if self.flow.dist.len() != cells {
            self.flow.dist = vec![u16::MAX; cells];
        } else {
            self.flow.dist.fill(u16::MAX);
        }
        self.flow.queue.clear();
        self.flow.dist[goal_i] = 0;
        self.flow.queue.push_back(goal_i);

        let width = self.width;
        let height = self.height;
        let w = width as usize;

        while let Some(cur) = self.flow.queue.pop_front() {
            let d = self.flow.dist[cur];
            // Overflow-safe: cannot store d+1 without colliding with UNKNOWN.
            if d >= u16::MAX - 1 {
                continue;
            }
            let next_d = d + 1;
            let cx = (cur % w) as i32;
            let cy = (cur / w) as i32;
            for (nx, ny) in neighbors4(cx, cy) {
                if nx < 0 || ny < 0 || nx >= width || ny >= height {
                    continue;
                }
                let ni = (ny as usize) * w + (nx as usize);
                if self.flow.dist[ni] != u16::MAX {
                    continue;
                }
                if !self.terrain_passable(nx, ny, mode) {
                    continue;
                }
                if self.flow_is_base_wall(ni, mode) {
                    continue;
                }
                self.flow.dist[ni] = next_d;
                self.flow.queue.push_back(ni);
            }
        }

        self.flow.mode = mode;
        self.flow.goal = goal;
        self.flow.ready = true;
        self.flow.rebuilt = true;
        self.flow.rebuild_tick = self.tick;
        self.flow.playable_gated = self.path_playable_gate;
        self.flow.terrain_gen = self.terrain_grid().map(|g| g.generation()).unwrap_or(0);
        true
    }

    /// Ground-only permanent walls. Flight overflies bases (air layer ignores ground).
    /// Living walls on the bound terrain grid also seal the reverse-BFS field
    /// (until crushed / destroyed); movers stay soft at step time.
    #[inline]
    fn flow_is_base_wall(&self, cell: usize, mode: u8) -> bool {
        if mode == MOBILITY_FLY {
            return false;
        }
        if let Some(grid) = self.terrain_grid() {
            let (x, y) = self.cell_xy(cell);
            if grid.get(x, y).is_some_and(|c| c.wall && c.wall_hp > 0) {
                return true;
            }
        }
        let occ = self.layer_mark(cell, mode);
        if occ == 0 {
            return false;
        }
        let oi = (occ as usize).saturating_sub(1);
        oi < self.units.len() && self.units[oi].kind == KIND_BASE
    }

    /// Same-layer occupancy for step selection (shared rule with [`Battle::route_layer_blocked`]).
    #[inline]
    fn flow_occupy_kind(&self, cell: usize, self_id: u32, mode: u8) -> OccKind {
        let occ = self.layer_mark(cell, mode);
        if occ == 0 {
            return OccKind::Free;
        }
        let oi = (occ as usize).saturating_sub(1);
        if oi >= self.units.len() {
            return OccKind::Permanent;
        }
        let u = &self.units[oi];
        if u.id == self_id {
            return OccKind::Free;
        }
        // Flight: only other air marks exist on this layer → soft movers.
        // Ground: bases stay permanent walls; other ground units are movers.
        if mode == MOBILITY_FLY || u.kind != KIND_BASE {
            OccKind::Mover
        } else {
            OccKind::Permanent
        }
    }
}
