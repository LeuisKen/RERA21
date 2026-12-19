//! Monotone (Manhattan-decreasing) first-step shortcut before path BFS.
//! Greedy NESW walk; failure falls back to the existing BFS.
//! Also: reverse sealed-goal probe before large-map BFS.
//! Near Move formation fallback: local empty-cell retarget (`nearby_slot`).
//! Path wrap-up: best-effort first step via reusable [`crate::movement::PathSearch`].
//! Octile clear-line (cardinal / pure-diagonal) mirrors NativePathFinishing
//! straighten for open corridors; terrain-bound searches use land-speed edge costs.
//! Same-layer occupancy via [`Battle::layer_mark`] (shared with [`super::flow`]).
//! Cell-step deltas feed drive facing (`prepare_drive_step`) before commit.

use super::{Battle, chebyshev, neighbors4};
use crate::map::terrain::SpeedClass;
use crate::movement::{
    expand8, neighbour_edge, octile_h, COST_DIAG, COST_ORTH, PathResult, PathSearch,
};

/// Delta from `from` to committed next cell — input to hull drive facing.
#[inline]
pub(super) fn cell_step_delta(from: (i32, i32), to: (i32, i32)) -> (i32, i32) {
    (to.0 - from.0, to.1 - from.1)
}

/// Outcome of [`Battle::path_wrap`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathWrapResult {
    /// Already on the goal cell.
    Arrived,
    /// Take this adjacent first step.
    Step((i32, i32)),
    /// Formation sealed the goal; retarget Move to this empty cell.
    Retarget((i32, i32)),
    /// Goal component is sealed — settle / stop retrying far path.
    Blocked,
    /// Not sealed; caller should continue with BFS / ground_step.
    Continue,
}

/// Best-effort / strict first step via a caller-owned [`PathSearch`] (wrap-up).
///
/// 8-neighbour expand + geometric octile edge (Terrain `distance`). `admit`
/// rejects impassable cells; `best_effort` returns the closest reached node when
/// the goal is sealed (baseline PathFinder bestEffort).
pub fn search_first_step(
    search: &mut PathSearch,
    cells: usize,
    width: u32,
    height: u32,
    start: u32,
    goal: u32,
    best_effort: bool,
    max_expanded: u32,
    admit: impl FnMut(u32) -> bool,
) -> Option<(i32, i32)> {
    search_first_step_edged(
        search,
        cells,
        width,
        height,
        start,
        goal,
        best_effort,
        max_expanded,
        admit,
        |a, b| neighbour_edge(a, b, width),
    )
}

/// Same as [`search_first_step`] with a caller-supplied edge cost (terrain multipliers).
pub fn search_first_step_edged(
    search: &mut PathSearch,
    cells: usize,
    width: u32,
    height: u32,
    start: u32,
    goal: u32,
    best_effort: bool,
    max_expanded: u32,
    mut admit: impl FnMut(u32) -> bool,
    mut edge: impl FnMut(u32, u32) -> u32,
) -> Option<(i32, i32)> {
    if width == 0 || height == 0 || cells == 0 {
        return None;
    }
    let result = search.find(
        cells,
        start,
        goal,
        best_effort,
        max_expanded,
        &mut admit,
        |c| octile_h(c, goal, width),
        &mut edge,
        |c, out| expand8(c, width, height, out),
    );
    let end = match result {
        PathResult::Found { end } | PathResult::BestEffort { end } => end,
        PathResult::None => return None,
    };
    let step = search.first_step(start, end)?;
    let x = (step % width) as i32;
    let y = (step / width) as i32;
    Some((x, y))
}

impl Battle {
    /// Same-layer occupancy block for path helpers (`sealed_goal` / monotone / nearby / flow).
    ///
    /// Only the mover's layer is consulted: fly ignores ground buildings and ground movers;
    /// ground ignores air. Self id is always allowed. Same layer stays mutually exclusive.
    #[inline]
    pub(super) fn route_layer_blocked(&self, cell: usize, mode: u8, id: u32) -> bool {
        let occ = self.layer_mark(cell, mode);
        if occ == 0 {
            return false;
        }
        let oi = (occ as usize).saturating_sub(1);
        oi >= self.units.len() || self.units[oi].id != id
    }

    /// Reverse walkability probe from `goal` toward `start`.
    ///
    /// Explores at most 64 walkable cells (no parent links). Returns `true` only
    /// when the goal's connected component is fully exhausted without reaching
    /// `start` — proven sealed. Budget hit or finding `start` returns `false`
    /// so the caller keeps the ordinary BFS.
    pub(super) fn sealed_goal(&mut self, start: usize, goal: usize, id: u32) -> bool {
        if start == goal {
            return false;
        }
        let mode = self.mobility_of(id);
        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        let stamp = self.bfs_stamp;
        self.bfs_queue.clear();
        self.bfs_seen[goal] = stamp;
        self.bfs_queue.push_back(goal as i32);
        let mut visited: u32 = 1;

        while let Some(cur) = self.bfs_queue.pop_front() {
            let cur_u = cur as usize;
            if cur_u == start {
                return false;
            }
            let (cx, cy) = self.cell_xy(cur_u);
            for (nx, ny) in neighbors4(cx, cy) {
                if !self.terrain_passable(nx, ny, mode) {
                    continue;
                }
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                if self.bfs_seen[ni] == stamp {
                    continue;
                }
                if self.route_layer_blocked(ni, mode, id) {
                    continue;
                }
                if visited >= 64 {
                    // Component still growing — cannot prove sealed.
                    return false;
                }
                self.bfs_seen[ni] = stamp;
                self.bfs_queue.push_back(ni as i32);
                visited += 1;
            }
        }
        // Exhausted goal's small component without meeting start.
        true
    }

    /// Clear cardinal or pure-diagonal corridor → first step.
    ///
    /// Matches NativePathFinishing straighten / Terrain open-run short-circuit:
    /// every cell must pass terrain + same-layer occupancy; when a detailed grid
    /// is bound, every step must also be full-speed (uneven land forces A*).
    pub(super) fn octile_clear_step(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<(i32, i32)> {
        if !self.in_bounds(goal.0, goal.1) {
            return None;
        }
        let dx = goal.0 - start.0;
        let dy = goal.1 - start.1;
        if dx == 0 && dy == 0 {
            return None;
        }
        if dx != 0 && dy != 0 && dx.abs() != dy.abs() {
            return None;
        }
        let sx = dx.signum();
        let sy = dy.signum();
        let mode = self.mobility_of(id);
        let base = if sx != 0 && sy != 0 {
            COST_DIAG
        } else {
            COST_ORTH
        };
        let mut x = start.0;
        let mut y = start.1;
        let mut first: Option<(i32, i32)> = None;
        loop {
            let nx = x + sx;
            let ny = y + sy;
            if !self.monotone_cell_ok(nx, ny, mode, id) {
                return None;
            }
            if let Some(grid) = self.terrain_grid() {
                let speed = self.route_speed_class(id);
                let infantry = self
                    .index_of(id)
                    .and_then(|i| self.units.get(i))
                    .is_some_and(|u| u.kind == super::KIND_INFANTRY);
                let crush = self.crush_walls();
                let cost = grid.weighted_step_cost(nx, ny, speed, infantry, false, crush, base);
                if cost == 0 || cost != base {
                    return None;
                }
            }
            if first.is_none() {
                first = Some((nx, ny));
            }
            x = nx;
            y = ny;
            if x == goal.0 && y == goal.1 {
                return first;
            }
        }
    }

    /// Octile neighbour edge cost for wrap-up / [`search_first_step_edged`].
    ///
    /// Without a terrain grid → geometric 1000/1414. With a grid → destination
    /// land-speed multiplier (Terrain weighted distance).
    pub fn route_terrain_edge_cost(&self, from: u32, to: u32, id: u32) -> u32 {
        let w = self.width.max(0) as u32;
        if w == 0 {
            return COST_ORTH;
        }
        let base = neighbour_edge(from, to, w);
        let Some(grid) = self.terrain_grid() else {
            return base;
        };
        let tx = (to % w) as i32;
        let ty = (to / w) as i32;
        let speed = self.route_speed_class(id);
        let infantry = self
            .index_of(id)
            .and_then(|i| self.units.get(i))
            .is_some_and(|u| u.kind == super::KIND_INFANTRY);
        let crush = self.crush_walls();
        let cost = grid.weighted_step_cost(tx, ty, speed, infantry, false, crush, base);
        if cost == 0 {
            // Impassable land: callers should also reject via admit; keep a large
            // finite cost so a missed admit cannot look cheaper than a detour.
            return u32::MAX / 4;
        }
        cost
    }

    /// Terrain-weighted 8-neighbour first step via a reusable [`PathSearch`].
    ///
    /// Real entry when wrap-up / field needs land-speed costs without going through
    /// dual-deck [`super::ground_path`] scratch.
    pub fn terrain_search_first_step(
        &self,
        search: &mut PathSearch,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
        best_effort: bool,
        max_expanded: u32,
    ) -> Option<(i32, i32)> {
        let si = self.cell_index(start.0, start.1)? as u32;
        let gi = self.cell_index(goal.0, goal.1)? as u32;
        let cells = self.cell_count();
        let width = self.width.max(0) as u32;
        let height = self.height.max(0) as u32;
        let mode = self.mobility_of(id);
        // Shared `&Battle` is `Copy` so admit + edge closures may both hold it.
        let battle = self;
        search_first_step_edged(
            search,
            cells,
            width,
            height,
            si,
            gi,
            best_effort,
            max_expanded,
            |c| {
                let x = (c % width) as i32;
                let y = (c / width) as i32;
                battle.monotone_cell_ok(x, y, mode, id)
            },
            |a, b| battle.route_terrain_edge_cost(a, b, id),
        )
    }

    #[inline]
    fn route_speed_class(&self, id: u32) -> SpeedClass {
        match self.mobility_of(id) {
            super::MOBILITY_WATER => SpeedClass::Float,
            super::MOBILITY_AMPHIBIOUS => SpeedClass::Amphibious,
            _ if self
                .index_of(id)
                .and_then(|i| self.units.get(i))
                .is_some_and(|u| u.kind == super::KIND_INFANTRY) =>
            {
                SpeedClass::Foot
            }
            _ if self.crush_walls() => SpeedClass::Track,
            _ => SpeedClass::Wheel,
        }
    }

    /// Greedy NESW monotone walk from `start` to `goal`.
    ///
    /// Each step must cut Manhattan distance by one and pass terrain + same-layer
    /// occupancy (self allowed, others blocked). On a full feasible walk, returns
    /// the first step; otherwise `None` so the caller can keep BFS.
    pub(super) fn monotone_step(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<(i32, i32)> {
        if !self.in_bounds(goal.0, goal.1) {
            return None;
        }
        if start.0 == goal.0 && start.1 == goal.1 {
            return None;
        }
        let mode = self.mobility_of(id);
        let (mut x, mut y) = start;
        let mut first: Option<(i32, i32)> = None;
        let limit = (goal.0 - start.0)
            .abs()
            .saturating_add((goal.1 - start.1).abs());
        for _ in 0..limit {
            if x == goal.0 && y == goal.1 {
                return first;
            }
            let before = (goal.0 - x).abs().saturating_add((goal.1 - y).abs());
            let mut chosen: Option<(i32, i32)> = None;
            // Stable neighbor order: N, E, S, W.
            for (nx, ny) in [(x, y - 1), (x + 1, y), (x, y + 1), (x - 1, y)] {
                let after = (goal.0 - nx).abs().saturating_add((goal.1 - ny).abs());
                if after.saturating_add(1) != before {
                    continue;
                }
                if !self.monotone_cell_ok(nx, ny, mode, id) {
                    continue;
                }
                chosen = Some((nx, ny));
                break;
            }
            let (nx, ny) = chosen?;
            if first.is_none() {
                first = Some((nx, ny));
            }
            x = nx;
            y = ny;
        }
        if x == goal.0 && y == goal.1 {
            first
        } else {
            None
        }
    }

    #[inline]
    fn monotone_cell_ok(&self, x: i32, y: i32, mode: u8, id: u32) -> bool {
        if !self.terrain_passable(x, y, mode) {
            return false;
        }
        let Some(i) = self.cell_index(x, y) else {
            return false;
        };
        !self.route_layer_blocked(i, mode, id)
    }

    /// Path wrap-up before giving up a sealed near Move.
    ///
    /// Order: octile clear-line (cardinal / pure-diagonal) → monotone shortcut →
    /// terrain-sealed pocket → formation `nearby_slot` → occupancy `sealed_goal`
    /// → Continue for ordinary BFS / ground_step.
    /// Terrain seals must beat nearby retargets: an empty cell closer to a
    /// wall-sealed goal is not a formation slot.
    pub(super) fn path_wrap(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> PathWrapResult {
        if start == goal {
            return PathWrapResult::Arrived;
        }
        // Crushers path with wall overlays passable for this probe.
        let _ = self.sync_crush_path(id);
        if let Some(step) = self.octile_clear_step(start, goal, id) {
            return PathWrapResult::Step(step);
        }
        if let Some(step) = self.monotone_step(start, goal, id) {
            return PathWrapResult::Step(step);
        }
        let Some(si) = self.cell_index(start.0, start.1) else {
            return PathWrapResult::Blocked;
        };
        let Some(gi) = self.cell_index(goal.0, goal.1) else {
            return PathWrapResult::Blocked;
        };
        let mode = self.mobility_of(id);
        if self.terrain_sealed_goal(si, gi, mode) {
            return PathWrapResult::Blocked;
        }
        let dist = chebyshev(start.0, start.1, goal.0, goal.1);
        if dist <= 7 {
            if let Some(slot) = self.nearby_slot(start, goal, id) {
                if slot != start {
                    return PathWrapResult::Retarget(slot);
                }
            }
        }
        if self.sealed_goal(si, gi, id) {
            return PathWrapResult::Blocked;
        }
        PathWrapResult::Continue
    }

    /// Reverse terrain-only probe (ignores occupancy). Proven sealed when the
    /// goal's walkable component is exhausted within 64 cells without meeting
    /// `start` — walls / water islands, not formation.
    fn terrain_sealed_goal(&mut self, start: usize, goal: usize, mode: u8) -> bool {
        if start == goal {
            return false;
        }
        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        let stamp = self.bfs_stamp;
        self.bfs_queue.clear();
        self.bfs_seen[goal] = stamp;
        self.bfs_queue.push_back(goal as i32);
        let mut visited: u32 = 1;
        while let Some(cur) = self.bfs_queue.pop_front() {
            let cur_u = cur as usize;
            if cur_u == start {
                return false;
            }
            let (cx, cy) = self.cell_xy(cur_u);
            for (nx, ny) in neighbors4(cx, cy) {
                if !self.terrain_passable(nx, ny, mode) {
                    continue;
                }
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                if self.bfs_seen[ni] == stamp {
                    continue;
                }
                if visited >= 64 {
                    return false;
                }
                self.bfs_seen[ni] = stamp;
                self.bfs_queue.push_back(ni as i32);
                visited += 1;
            }
        }
        true
    }

    /// Apply a [`PathWrapResult`] to a living unit's Move order.
    ///
    /// - [`PathWrapResult::Arrived`] / [`PathWrapResult::Blocked`]: idle + clear loco progress.
    /// - [`PathWrapResult::Retarget`]: rewrite Move destination (command continuation).
    /// - [`PathWrapResult::Step`] / [`Continue`]: no order change (caller takes the step).
    ///
    /// Real entry for path completion / interrupt hand-off without editing `battle.rs`.
    pub fn apply_path_wrap(&mut self, id: u32, wrap: PathWrapResult) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        match wrap {
            PathWrapResult::Arrived | PathWrapResult::Blocked => {
                self.agents[i].order = super::Order::Idle;
                self.agents[i].path_outside = false;
                self.agents[i].motion.carry = 0;
                self.agents[i].motion.pace = 0;
                self.agents[i].motion.wp = 0;
                self.agents[i].motion.flags &= !super::motion::loco::FLAG_STEP_PENDING;
                self.clear_maneuver(i);
                true
            }
            PathWrapResult::Retarget((x, y)) => {
                self.agents[i].order = super::Order::Move { x, y };
                self.agents[i].retaliate = false;
                true
            }
            PathWrapResult::Step(_) | PathWrapResult::Continue => true,
        }
    }

    /// Path-complete probe: wrap then apply. Returns the wrap outcome.
    pub fn finish_move_path(&mut self, id: u32, goal: (i32, i32)) -> Option<PathWrapResult> {
        let i = self.index_of(id)?;
        if self.units[i].hp <= 0 {
            return None;
        }
        let start = (self.units[i].x, self.units[i].y);
        let wrap = self.path_wrap(start, goal, id);
        let _ = self.apply_path_wrap(id, wrap);
        Some(wrap)
    }

    /// Local empty-cell retarget when a near Move is sealed by unit formation.
    ///
    /// Four-neighbour BFS from `start` within Chebyshev radius 7, reusing
    /// `bfs_queue` / `bfs_seen` + stamp. Only current terrain + same-layer walkability.
    /// Returns a reachable **empty** cell (not the first step) that strictly
    /// improves `(chebyshev, manhattan)` toward `goal` vs `start`; among ties,
    /// earliest BFS order wins. Walls / no improvement → `None`.
    ///
    /// Real entry: `resolve_movement` calls this for near sealed Moves (formation
    /// wrap-up). Combined with [`Self::monotone_step`] / [`Self::sealed_goal`] in
    /// `next_step_ungated` — see also [`Self::path_wrap`].
    pub(super) fn nearby_slot(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<(i32, i32)> {
        let si = self.cell_index(start.0, start.1)?;
        let mode = self.mobility_of(id);
        let start_key = (
            chebyshev(start.0, start.1, goal.0, goal.1),
            (goal.0 - start.0)
                .abs()
                .saturating_add((goal.1 - start.1).abs()),
        );

        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        let stamp = self.bfs_stamp;
        self.bfs_queue.clear();
        self.bfs_seen[si] = stamp;
        self.bfs_queue.push_back(si as i32);

        // Best improving empty cell; equal keys keep the earlier BFS visit.
        let mut best: Option<(i32, i32)> = None;
        let mut best_key = start_key;

        while let Some(cur) = self.bfs_queue.pop_front() {
            let (cx, cy) = self.cell_xy(cur as usize);
            if (cx, cy) != start {
                let ci = cur as usize;
                if self.layer_mark(ci, mode) == 0 {
                    let key = (
                        chebyshev(cx, cy, goal.0, goal.1),
                        (goal.0 - cx).abs().saturating_add((goal.1 - cy).abs()),
                    );
                    if key < start_key && (best.is_none() || key < best_key) {
                        best = Some((cx, cy));
                        best_key = key;
                    }
                }
            }
            for (nx, ny) in neighbors4(cx, cy) {
                if chebyshev(nx, ny, start.0, start.1) > 7 {
                    continue;
                }
                if !self.terrain_passable(nx, ny, mode) {
                    continue;
                }
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                if self.bfs_seen[ni] == stamp {
                    continue;
                }
                if self.route_layer_blocked(ni, mode, id) {
                    continue;
                }
                self.bfs_seen[ni] = stamp;
                self.bfs_queue.push_back(ni as i32);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER,
        SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp,
    };
    use super::*;
    use crate::movement::PathSearch;
    use alloc::collections::VecDeque;
    use alloc::vec;
    use alloc::vec::Vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w as usize).saturating_mul(h as usize)]
    }

    fn manhattan(a: (i32, i32), b: (i32, i32)) -> i32 {
        (a.0 - b.0).abs().saturating_add((a.1 - b.1).abs())
    }

    /// Independent short BFS first step (NESW), small maps only.
    fn independent_bfs_first(
        b: &Battle,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<(i32, i32)> {
        if start == goal || !b.in_bounds(goal.0, goal.1) {
            return None;
        }
        let mode = b.mobility_of(id);
        let w = b.width as usize;
        let cells = (b.width as usize).saturating_mul(b.height as usize);
        let mut seen = vec![false; cells];
        let mut parent = vec![-1_i32; cells];
        let mut q = VecDeque::new();
        let si = b.cell_index(start.0, start.1)?;
        let gi = b.cell_index(goal.0, goal.1)?;
        seen[si] = true;
        q.push_back(si as i32);
        let mut found = false;
        while let Some(cur) = q.pop_front() {
            let cu = cur as usize;
            if cu == gi {
                found = true;
                break;
            }
            let cx = (cu % w) as i32;
            let cy = (cu / w) as i32;
            for (nx, ny) in [(cx, cy - 1), (cx + 1, cy), (cx, cy + 1), (cx - 1, cy)] {
                if !b.terrain_passable(nx, ny, mode) {
                    continue;
                }
                let Some(ni) = b.cell_index(nx, ny) else {
                    continue;
                };
                if seen[ni] {
                    continue;
                }
                if b.route_layer_blocked(ni, mode, id) {
                    continue;
                }
                seen[ni] = true;
                parent[ni] = cur;
                q.push_back(ni as i32);
            }
        }
        if !found {
            return None;
        }
        let mut cur = gi as i32;
        let mut prev = parent[gi];
        while prev >= 0 && prev != si as i32 {
            cur = prev;
            prev = parent[cur as usize];
        }
        if prev != si as i32 {
            return None;
        }
        Some(((cur as usize % w) as i32, (cur as usize / w) as i32))
    }

    #[test]
    fn obstacle_blocks_greedy_monotone_returns_none() {
        // Prefer N into a monotone dead-end; E would still be monotone-feasible.
        // Greedy must fail closed and hand off to BFS.
        let w = 3;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[1] = true; // (1,0)
        let b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)], blocked);
        let start = (0, 1);
        let goal = (2, 0);
        assert_eq!(manhattan(start, goal), 3);
        assert!(b.monotone_step(start, goal, 1).is_none());
        // Independent BFS still finds a path (non-greedy / non-monotone ok).
        assert!(independent_bfs_first(&b, start, goal, 1).is_some());
    }

    /// First step from `field_step` must be a NESW neighbor that terrain+layer allow.
    fn assert_field_step_legal(b: &Battle, start: (i32, i32), step: (i32, i32), id: u32) {
        assert_eq!(manhattan(start, step), 1, "field step must be adjacent");
        let mode = b.mobility_of(id);
        assert!(
            b.terrain_passable(step.0, step.1, mode),
            "field step onto impassable terrain {step:?}"
        );
        let i = b.cell_index(step.0, step.1).expect("in bounds");
        assert!(
            !b.route_layer_blocked(i, mode, id),
            "field step overlaps foreign same-layer occupancy at {step:?}"
        );
    }

    #[test]
    fn field_step_detours_two_adjacent_goals_past_same_wall() {
        // Vertical wall at x=1; start west, two adjacent goals east of the wall.
        // Direct monotone fails; field must hand back a legal around-the-wall first step
        // for both goals (same corridor, neighboring targets).
        let w = 4;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[1] = true; // (1,0)
        blocked[(w + 1) as usize] = true; // (1,1); (1,2) left open for the detour
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)], blocked);
        let start = (0, 1);
        let goals = [(2, 1), (3, 1)];
        for goal in goals {
            let out = b.field_step(start, goal, 1);
            let step = match out {
                Some(Some(s)) => s,
                other => panic!("expected detour step for goal {goal:?}, got {other:?}"),
            };
            assert_field_step_legal(&b, start, step, 1);
            assert_ne!(step.0, 1, "must not step into the wall column");
        }
    }

    #[test]
    fn field_step_does_not_cross_fixed_base_occupancy() {
        // Base blocks the straight corridor; a mobile peer sits off-axis.
        // Field must detour without stepping onto the KIND_BASE cell (fixed wall),
        // and must not treat the mover as a fixed wall that seals the map.
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(w, h),
        );
        let start = (0, 1);
        let goal = (4, 1);
        let base = (2, 1);
        let step = match b.field_step(start, goal, 1) {
            Some(Some(s)) => s,
            other => panic!("expected detour around base, got {other:?}"),
        };
        assert_field_step_legal(&b, start, step, 1);
        assert_ne!(step, base, "must not step onto KIND_BASE occupancy");
    }

    #[test]
    fn field_step_after_set_surfaces_does_not_reuse_water_route() {
        // One rebuild per tick: warm, flood, same-tick falls back, next tick rebuilds.
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)],
            open_map(w, h),
        );
        b.set_mobility(1, MOBILITY_LAND);
        b.set_campaign(true);
        let start = (0, 1);
        let goal = (4, 1);
        let flooded = (1, 1);
        let _warm = b.field_step(start, goal, 1);

        let mut water = open_map(w, h);
        water[flooded.1 as usize * w as usize + flooded.0 as usize] = true;
        b.set_surfaces(water, open_map(w, h));

        // Same tick already spent its rebuild; invalidate must not reuse stale water route.
        assert_eq!(
            b.field_step(start, goal, 1),
            None,
            "same-tick after invalidate falls back (no second rebuild)"
        );

        b.tick();
        assert_eq!(b.tick_count(), 1);

        let step = match b.field_step(start, goal, 1) {
            Some(Some(s)) => s,
            other => panic!("expected land detour after next-tick rebuild, got {other:?}"),
        };
        assert_field_step_legal(&b, start, step, 1);
        assert_ne!(step, flooded, "rebuilt route must not step onto new water");
        assert!(b.terrain_passable(step.0, step.1, MOBILITY_LAND));
    }

    #[test]
    fn sealed_goal_closed_pocket_returns_true() {
        // Full vertical wall at x=2 seals the east pocket from the west start.
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        for y in 0..h {
            blocked[(y * w + 2) as usize] = true;
        }
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)], blocked);
        let start = b.cell_index(0, 1).expect("start");
        let goal = b.cell_index(4, 1).expect("goal");
        assert!(b.sealed_goal(start, goal, 1));
    }

    #[test]
    fn sealed_goal_narrow_door_returns_false() {
        // Same wall as the closed pocket, but (2,1) left open as a one-cell door.
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[2] = true; // (2,0)
        blocked[(2 * w + 2) as usize] = true; // (2,2); (2,1) open
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)], blocked);
        let start = b.cell_index(0, 1).expect("start");
        let goal = b.cell_index(4, 1).expect("goal");
        assert!(!b.sealed_goal(start, goal, 1));
    }

    #[test]
    fn sealed_goal_near_connected_returns_false() {
        let w = 3;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(w, h),
        );
        let start = b.cell_index(0, 0).expect("start");
        let goal = b.cell_index(2, 2).expect("goal");
        assert!(!b.sealed_goal(start, goal, 1));
    }

    #[test]
    fn sealed_goal_over_budget_returns_false() {
        // 9x9 open east of a sealing wall (>64 walkable cells); cannot prove sealed.
        let w = 10;
        let h = 9;
        let mut blocked = open_map(w, h);
        for y in 0..h {
            blocked[(y * w + 1) as usize] = true;
        }
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 4)], blocked);
        let start = b.cell_index(0, 4).expect("start");
        let goal = b.cell_index(5, 4).expect("goal");
        // East of wall: 8 * 9 = 72 > 64.
        assert!(!b.sealed_goal(start, goal, 1));
    }

    #[test]
    fn occupancy_on_only_monotone_cell_returns_none() {
        let w = 4;
        let h = 1;
        let b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(w, h),
        );
        assert!(b.monotone_step((0, 0), (3, 0), 1).is_none());
    }

    #[test]
    fn self_occupancy_on_start_allows_clear_axis_step() {
        let w = 5;
        let h = 1;
        let b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(w, h),
        );
        assert_eq!(b.monotone_step((0, 0), (4, 0), 1), Some((1, 0)));
    }

    #[test]
    fn mobility_fly_crosses_blocked_land_land_cannot() {
        let w = 5;
        let h = 1;
        let mut blocked = open_map(w, h);
        blocked[2] = true;
        let mut land = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            blocked.clone(),
        );
        land.set_mobility(1, MOBILITY_LAND);
        assert!(land.monotone_step((0, 0), (4, 0), 1).is_none());

        let mut fly = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)], blocked);
        fly.set_mobility(1, MOBILITY_FLY);
        assert_eq!(fly.monotone_step((0, 0), (4, 0), 1), Some((1, 0)));
    }

    #[test]
    fn mobility_water_rejects_dry_cells() {
        let w = 4;
        let h = 1;
        let mut b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(w, h),
        );
        let mut water = open_map(w, h);
        water[0] = true;
        water[3] = true;
        // Middle dry: water unit cannot walk the monotone corridor.
        b.set_surfaces(water, open_map(w, h));
        b.set_mobility(1, MOBILITY_WATER);
        assert!(b.monotone_step((0, 0), (3, 0), 1).is_none());
    }

    #[test]
    fn nesw_prefers_north_when_both_reduce() {
        let w = 3;
        let h = 3;
        let b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 2)],
            open_map(w, h),
        );
        // Goal NE: N and E both cut Manhattan; NESW picks N.
        assert_eq!(b.monotone_step((0, 2), (2, 0), 1), Some((0, 1)));
    }

    #[test]
    fn illegal_goal_returns_none() {
        let b = Battle::new(
            2,
            2,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(2, 2),
        );
        assert!(b.monotone_step((0, 0), (5, 5), 1).is_none());
        assert!(b.monotone_step((0, 0), (-1, 0), 1).is_none());
    }

    #[test]
    fn exhaust_small_open_maps_match_independent_bfs_first_step() {
        // Keep maps tiny: no large repeated scans.
        for &(w, h) in &[(2, 2), (3, 2), (3, 3), (4, 3)] {
            let b = Battle::new(
                w,
                h,
                vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
                open_map(w, h),
            );
            for gy in 0..h {
                for gx in 0..w {
                    let start = (0, 0);
                    let goal = (gx, gy);
                    if start == goal {
                        assert!(b.monotone_step(start, goal, 1).is_none());
                        continue;
                    }
                    let mono = b.monotone_step(start, goal, 1);
                    let bfs = independent_bfs_first(&b, start, goal, 1);
                    // Open rectangle: monotone greedy and short BFS share first step.
                    assert_eq!(mono, bfs, "open {w}x{h} -> {goal:?}");
                    if let Some(step) = mono {
                        assert_eq!(manhattan(start, step), 1);
                        assert_eq!(manhattan(step, goal), manhattan(start, goal) - 1);
                    }
                }
            }
        }
    }

    fn slot_key(cell: (i32, i32), goal: (i32, i32)) -> (i32, i32) {
        (
            (cell.0 - goal.0).abs().max((cell.1 - goal.1).abs()),
            manhattan(cell, goal),
        )
    }

    #[test]
    fn nearby_slot_side_steps_around_formation_to_better_empty() {
        // Goal empty but west/north/south ringed by units; east open via south detour.
        // Returns the improving empty cell itself (goal), not the first step.
        let w = 5;
        let h = 5;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
                u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
            ],
            open_map(w, h),
        );
        let start = (0, 2);
        let goal = (3, 2);
        let slot = b
            .nearby_slot(start, goal, 1)
            .expect("side path to a better empty cell");
        assert_eq!(slot, goal, "best empty is the goal cell itself");
        assert!(
            slot_key(slot, goal) < slot_key(start, goal),
            "must strictly improve toward goal"
        );
        assert_ne!(
            manhattan(start, slot),
            1,
            "returns the staging cell, not a first step"
        );
        let mode = b.mobility_of(1);
        assert_eq!(b.layer_mark(b.cell_index(slot.0, slot.1).unwrap(), mode), 0);
    }

    #[test]
    fn nearby_slot_none_when_no_improving_reachable() {
        // Full vertical wall seals the east; nothing reachable improves toward goal.
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        for y in 0..h {
            blocked[(y * w + 2) as usize] = true;
        }
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)], blocked);
        assert!(b.nearby_slot((1, 1), (4, 1), 1).is_none());
    }

    #[test]
    fn nearby_slot_does_not_cross_wall() {
        // Partial wall blocks the straight corridor; only a south detour reaches goal.
        // Must not report a cell that would require stepping onto blocked terrain.
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[2] = true; // (2,0)
        blocked[(w + 2) as usize] = true; // (2,1); (2,2) open for the detour
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)], blocked);
        let start = (0, 1);
        let goal = (4, 1);
        let slot = b
            .nearby_slot(start, goal, 1)
            .expect("detour around wall yields a better empty");
        assert!(slot_key(slot, goal) < slot_key(start, goal));
        assert_ne!(slot.0, 2, "must not sit on the wall column");
        // Independent walkability: slot reachable without terrain_passable false cells.
        let mode = b.mobility_of(1);
        assert!(b.terrain_passable(slot.0, slot.1, mode));
        assert_eq!(b.layer_mark(b.cell_index(slot.0, slot.1).unwrap(), mode), 0);
    }

    #[test]
    fn mobility_fly_overflies_ground_unit_base_and_blocked() {
        // Corridor: blocked terrain, ground infantry, and a base — fly must walk straight.
        let w = 6;
        let h = 1;
        let mut blocked = open_map(w, h);
        blocked[1] = true;
        let mut fly = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 0),
            ],
            blocked,
        );
        fly.set_mobility(1, MOBILITY_FLY);
        fly.rebuild_occupancy();
        assert_eq!(fly.monotone_step((0, 0), (5, 0), 1), Some((1, 0)));

        // Peer flyer on the only monotone cell still blocks.
        let mut air = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        air.set_mobility(1, MOBILITY_FLY);
        air.set_mobility(2, MOBILITY_FLY);
        air.rebuild_occupancy();
        assert!(air.monotone_step((0, 0), (3, 0), 1).is_none());
    }

    #[test]
    fn field_step_fly_overflies_base_ground_still_detours() {
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(w, h),
        );
        b.set_mobility(1, MOBILITY_FLY);
        b.rebuild_occupancy();
        let start = (0, 1);
        let goal = (4, 1);
        let step = match b.field_step(start, goal, 1) {
            Some(Some(s)) => s,
            other => panic!("fly expected straight first step over base, got {other:?}"),
        };
        assert_field_step_legal(&b, start, step, 1);
        // NESW prefers N when both cut; with a clear east corridor east is the decrease.
        assert_eq!(step, (1, 1), "fly should take the downhill toward goal");

        // Ground peer still cannot step onto the base cell.
        let mut land = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(w, h),
        );
        let land_step = match land.field_step(start, goal, 1) {
            Some(Some(s)) => s,
            other => panic!("land expected detour, got {other:?}"),
        };
        assert_ne!(land_step, (2, 1), "ground must not enter KIND_BASE");
    }

    #[test]
    fn nearby_slot_fly_treats_ground_cell_as_empty() {
        // Goal cell held by ground infantry; flyer still sees it as same-layer empty.
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            ],
            open_map(w, h),
        );
        b.set_mobility(1, MOBILITY_FLY);
        b.rebuild_occupancy();
        let slot = b
            .nearby_slot((0, 1), (3, 1), 1)
            .expect("air layer empty at ground-held goal");
        assert_eq!(slot, (3, 1));
        assert_eq!(b.layer_mark(b.cell_index(3, 1).unwrap(), MOBILITY_FLY), 0);
        assert_ne!(b.layer_mark(b.cell_index(3, 1).unwrap(), MOBILITY_LAND), 0);
    }

    #[test]
    fn cell_step_delta_matches_committed_neighbour() {
        assert_eq!(cell_step_delta((1, 1), (2, 1)), (1, 0));
        assert_eq!(cell_step_delta((1, 1), (1, 0)), (0, -1));
        assert_eq!(cell_step_delta((3, 3), (2, 4)), (-1, 1));
        assert_eq!(cell_step_delta((0, 0), (0, 0)), (0, 0));
    }

    #[test]
    fn path_wrap_open_returns_monotone_step() {
        let mut b = Battle::new(
            5,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(5, 1),
        );
        assert_eq!(
            b.path_wrap((0, 0), (4, 0), 1),
            PathWrapResult::Step((1, 0))
        );
        assert_eq!(b.path_wrap((4, 0), (4, 0), 1), PathWrapResult::Arrived);
    }

    #[test]
    fn path_wrap_open_diagonal_uses_octile_clear() {
        // Pure diagonal open run: NativePathFinishing-style clear line returns
        // the first diagonal neighbour (not NESW monotone N-then-E).
        let mut b = Battle::new(
            5,
            5,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(5, 5),
        );
        assert_eq!(
            b.path_wrap((0, 0), (4, 4), 1),
            PathWrapResult::Step((1, 1))
        );
        assert_eq!(b.octile_clear_step((0, 0), (3, 3), 1), Some((1, 1)));
        // Mixed heading is not a clear octile line.
        assert!(b.octile_clear_step((0, 0), (3, 1), 1).is_none());
    }

    #[test]
    fn terrain_weighted_search_avoids_rough_diagonal() {
        use crate::map::terrain::{Grid, LandKind};
        // Same corridor as ground_path weighted road-vs-rough: min cost diagonal.
        let mut b = Battle::new(
            3,
            2,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
            open_map(3, 2),
        );
        let mut g = Grid::default();
        g.resize(3, 2);
        for c in g.cells_mut() {
            c.land = LandKind::Road;
        }
        g.cells_mut()[1].land = LandKind::Rough;
        assert!(b.bind_terrain(g));
        let mut search = PathSearch::default();
        let step = b
            .terrain_search_first_step(&mut search, (0, 0), (2, 0), 1, false, 64)
            .expect("weighted path");
        assert_ne!(step, (1, 0));
        assert_eq!(step, (1, 1));
        // Geometric-only search (no land multiplier) would still prefer (1,0);
        // route_terrain_edge_cost must make rough more expensive than the diagonal.
        let rough = b.route_terrain_edge_cost(0, 1, 1);
        let diag = b.route_terrain_edge_cost(0, 4, 1); // (0,0)→(1,1) on width 3
        assert!(rough > COST_ORTH);
        assert_eq!(diag, COST_DIAG);
        assert!(rough.saturating_add(COST_ORTH) > diag.saturating_add(COST_DIAG));
    }

    #[test]
    fn path_wrap_sealed_pocket_is_blocked() {
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        for y in 0..h {
            blocked[(y * w + 2) as usize] = true;
        }
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1)], blocked);
        assert_eq!(
            b.path_wrap((0, 1), (4, 1), 1),
            PathWrapResult::Blocked
        );
    }

    #[test]
    fn search_first_step_best_effort_stops_before_wall() {
        // 1×5 corridor, cell 2 blocked.
        let blocked = [false, false, true, false, false];
        let mut search = PathSearch::default();
        let step = search_first_step(
            &mut search,
            5,
            5,
            1,
            0,
            4,
            true,
            64,
            |c| !blocked[c as usize],
        );
        assert_eq!(step, Some((1, 0)));
    }

    #[test]
    fn apply_path_wrap_arrives_and_retargets() {
        use super::super::Order;
        let mut b = Battle::new(
            5,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(5, 1),
        );
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Move { x: 4, y: 0 };
        b.agents[i].motion.carry = 3;
        b.agents[i].motion.pace = 9;
        assert!(b.apply_path_wrap(1, PathWrapResult::Arrived));
        assert!(matches!(b.agents[i].order, Order::Idle));
        assert_eq!(b.agents[i].motion.carry, 0);
        assert_eq!(b.agents[i].motion.pace, 0);

        b.agents[i].order = Order::Move { x: 4, y: 0 };
        assert!(b.apply_path_wrap(1, PathWrapResult::Retarget((2, 0))));
        assert!(matches!(
            b.agents[i].order,
            Order::Move { x: 2, y: 0 }
        ));
    }

    #[test]
    fn finish_move_path_on_goal_is_arrived() {
        let mut b = Battle::new(
            3,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 0)],
            open_map(3, 1),
        );
        assert_eq!(
            b.finish_move_path(1, (2, 0)),
            Some(PathWrapResult::Arrived)
        );
    }
}
