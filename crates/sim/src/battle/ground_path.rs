//! Deterministic 8-neighbour ground path first-step for scaled movers.
//! Cardinal edge cost 1000, diagonal 1414; octile heuristic with +200 on
//! heading change (heuristic only). Straight / pure-diagonal clear runs
//! short-circuit before A* when every step is full-speed — including when a
//! detailed terrain grid is bound (no cardinal-only gate).
//!
//! On medium+ maps (≥4096 cells), a reverse sealed-goal probe (budget 64)
//! proves tiny unreachable pockets before A*; Move best-effort then takes one
//! improving neighbour instead of flooding the origin component. Per-search
//! [`MoverFacts`] caches speed / infantry / sub-cell so neighbour expand does
//! not re-resolve unit id on every edge. Neighbour standability and land-speed
//! share a stamp-gated fact table on [`Scratch`] (filled once per cell/deck
//! within a `ground_step`); dynamic occupancy and map edits never reuse facts
//! across searches.
//!
//! Optional [`crate::map::terrain::Grid`] (bound on [`Scratch`]) adds bridge
//! upper/lower decks, wall crush, terrain-weighted edge costs (land speed
//! multiplier only), island connectivity (水陆), and infantry sub-cell soft
//! occupancy. Without a grid, behaviour matches the legacy ground_levels +
//! layer marks.
//!
//! # Upper-layer bind points
//!
//! | Call | Role |
//! |---|---|
//! | [`Battle::bind_terrain`] / [`Battle::clear_terrain`] | Attach / drop detailed grid |
//! | [`Battle::set_terrain_bridge`] / [`Battle::destroy_terrain_bridge`] | Deck sync + cache invalidate |
//! | [`Battle::set_terrain_wall`] / [`Battle::damage_terrain_wall`] | Wall crush path |
//! | [`Battle::island_id`] / [`Battle::same_island`] | Reachability / AI shore checks |
//! | [`Battle::invalidate_path_caches`] | Explicit flow + island rebuild |
//! | [`Battle::set_unit_on_bridge`] / [`Battle::last_path_on_bridge`] | Deck state |
//! | [`Battle::field_add_bridge`] / [`Battle::field_damage_bridge_cell`] / [`Battle::field_destroy_bridge_at`] / [`Battle::field_repair_bridge`] | Piece chain + collapse → lower layer |

use super::Order;
use super::{
    Battle, KIND_INFANTRY, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER,
};
use crate::map::occupancy::TileMap;
use crate::map::terrain::{
    BridgeDeck, EdgeLink, Grid as TerrainGrid, IslandBank, IslandKey, LandKind, SpeedClass,
    pack_deck, unpack_deck,
};
use alloc::collections::BinaryHeap;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Cardinal step cost (×1000 integer scale of tile edge).
const COST_ORTH: u32 = 1000;
/// Diagonal step cost (≈1000·√2).
const COST_DIAG: u32 = 1414;
/// Heuristic-only penalty when travel direction changes vs parent.
const TURN_H: u32 = 200;
/// √2−1 scaled by 1000 for octile heuristic (`max·1000 + min·414`).
const OCTILE_DIAG_EXTRA: u32 = 414;
/// Medium+ maps: reverse sealed probe before a full A* flood.
const SEALED_MAP_CELLS: usize = 4096;
/// Max walkable nodes in a reverse sealed probe (exhaust → proven sealed).
const SEALED_PROBE_BUDGET: u32 = 64;

/// Per-search mover facts so neighbour expand never re-resolves id → unit/mode.
#[derive(Clone, Copy)]
struct MoverFacts {
    id: u32,
    mode: u8,
    speed: SpeedClass,
    infantry: bool,
    sub: Option<u8>,
}

/// Stable 8-neighbour offsets: N,E,S,W then NE,SE,SW,NW.
const NEIGH8: [(i32, i32); 8] = [
    (0, -1),
    (1, 0),
    (0, 1),
    (-1, 0),
    (1, -1),
    (1, 1),
    (-1, 1),
    (-1, -1),
];

/// Reusable A* open set and g-scores (validity via [`Battle`] BFS stamp).
///
/// Also owns optional detailed terrain / sub-cell occupancy so bridge decks,
/// walls, and infantry slots can bind without a Battle field change.
/// Dual-deck searches keep their own seen/parent tables (2× cells) so Battle
/// BFS buffers stay single-layer for legacy callers.
#[derive(Default)]
pub(super) struct Scratch {
    heap: BinaryHeap<Open>,
    g: Vec<u32>,
    /// Dual-deck stamp / parent when a terrain grid is bound.
    seen: Vec<u32>,
    parent: Vec<i32>,
    stamp: u32,
    /// Detailed terrain (bridges, walls, land). Empty until [`Battle::bind_terrain`].
    terrain: Option<TerrainGrid>,
    /// Dynamic ground/air marks + infantry sub-cell slots (optional).
    tiles: TileMap,
    /// Per-unit preferred infantry sub-cell (id → 0..=4). Sparse parallel vecs.
    sub_ids: Vec<u32>,
    sub_vals: Vec<u8>,
    /// When set, pathing treats Wall land as Clear (Track / crush unit).
    crush_walls: bool,
    /// Path node bridge flags for the active mover (`true` = on deck).
    on_bridge_ids: Vec<u32>,
    on_bridge_flags: Vec<bool>,
    /// Per-speed-class island planes (Foot / Amphibious / … share no single buffer).
    islands: IslandBank,
    /// Deck flag of the last successful [`Battle::ground_step`] arrival.
    last_arrive_bridge: bool,
    /// Second cell of a legal ground bend from the latest search, if any.
    following: Option<(i32, i32)>,
    /// Per-search cell/deck fact generation (standable + land speed).
    fact_gen: u32,
    /// Stamp parallel to [`Self::fact_ok`] / [`Self::fact_speed`] (dual = 2× cells).
    fact_stamp: Vec<u32>,
    /// Standable for the mover at this cell/deck (valid when stamp == fact_gen).
    fact_ok: Vec<u8>,
    /// Land speed ‰ at this cell/deck (`0` = terrain-blocked; no grid → `1000`).
    fact_speed: Vec<u16>,
}

impl Scratch {
    fn invalidate_caches(&mut self) {
        self.following = None;
        self.islands.invalidate();
        // Drop fact generation so a later search cannot read pre-edit standability.
        self.fact_gen = self.fact_gen.wrapping_add(1);
        if self.fact_gen == 0 {
            self.fact_stamp.fill(0);
            self.fact_gen = 1;
        }
    }

    fn ensure_deck(&mut self, cells: usize) {
        let nodes = cells.saturating_mul(2);
        if self.g.len() < nodes {
            self.g.resize(nodes, 0);
        }
        if self.seen.len() < nodes {
            self.seen.resize(nodes, 0);
        }
        if self.parent.len() < nodes {
            self.parent.resize(nodes, -1);
        }
        self.ensure_facts(nodes);
    }

    fn ensure(&mut self, cells: usize) {
        if self.g.len() < cells {
            self.g.resize(cells, 0);
        }
        self.ensure_facts(cells);
    }

    fn ensure_facts(&mut self, nodes: usize) {
        if self.fact_stamp.len() < nodes {
            self.fact_stamp.resize(nodes, 0);
            self.fact_ok.resize(nodes, 0);
            self.fact_speed.resize(nodes, 0);
        }
    }

    fn begin_facts(&mut self, cells: usize, dual: bool) {
        let nodes = if dual {
            cells.saturating_mul(2)
        } else {
            cells
        };
        self.ensure_facts(nodes);
        self.fact_gen = self.fact_gen.wrapping_add(1);
        if self.fact_gen == 0 {
            self.fact_stamp.fill(0);
            self.fact_gen = 1;
        }
    }
}

/// Min-(f, g, cell) via max-heap reverse ordering for stable ties.
#[derive(Clone, Eq, PartialEq)]
struct Open {
    f: u32,
    g: u32,
    cell: u32,
}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .cmp(&self.f)
            .then_with(|| other.g.cmp(&self.g))
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Battle {
    /// Bind a detailed terrain grid (bridges / walls / land). Size must match
    /// the battle cell count. Invalidates the reusable flow field and islands.
    pub fn bind_terrain(&mut self, grid: TerrainGrid) -> bool {
        if grid.cell_count() != self.cell_count() {
            return false;
        }
        if self.ground_path.tiles.width() == 0 {
            self.ground_path
                .tiles
                .resize(grid.width(), grid.height());
        }
        // Keep `ground_levels` aligned for callers that only read z.
        let mut levels = Vec::new();
        grid.copy_levels(&mut levels);
        self.ground_levels = levels;
        self.ground_path.terrain = Some(grid);
        self.invalidate_path_caches();
        true
    }

    /// Clear detailed terrain (bridge / wall helpers fall back to legacy).
    pub fn clear_terrain(&mut self) {
        self.ground_path.terrain = None;
        self.ground_path.tiles.clear_dynamic();
        self.ground_path.sub_ids.clear();
        self.ground_path.sub_vals.clear();
        self.ground_path.on_bridge_ids.clear();
        self.ground_path.on_bridge_flags.clear();
        self.ground_path.islands.clear();
        self.invalidate_path_caches();
    }

    /// Drop flow + island caches after map edits (bridge collapse, walls, surfaces).
    pub fn invalidate_path_caches(&mut self) {
        self.flow.invalidate();
        self.ground_path.invalidate_caches();
    }

    /// Island id for `(x,y)` / deck under the mover's speed class.
    ///
    /// Rebuilds connectivity when the terrain generation or query key changes.
    /// Different speed classes keep separate planes (no whole-map thrash).
    /// `None` when the cell/deck is impassable for that mover.
    pub fn island_id(&mut self, x: i32, y: i32, on_bridge: bool, id: u32) -> Option<u16> {
        let facts = self.ground_mover_facts(id, self.mobility_of(id));
        self.ensure_islands(&facts)?;
        let width = self.ground_path.terrain.as_ref()?.width();
        TerrainGrid::island_at(self.ground_path.islands.active(), width, x, y, on_bridge)
    }

    /// Whether two deck nodes share a passability island for `id`'s speed class.
    pub fn same_island(
        &mut self,
        ax: i32,
        ay: i32,
        a_bridge: bool,
        bx: i32,
        by: i32,
        b_bridge: bool,
        id: u32,
    ) -> bool {
        match (
            self.island_id(ax, ay, a_bridge, id),
            self.island_id(bx, by, b_bridge, id),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// Deck flag produced by the last successful [`Self::ground_step`].
    #[inline]
    pub fn last_path_on_bridge(&self) -> bool {
        self.ground_path.last_arrive_bridge
    }

    /// Read immediately after a successful ground step. Only an admitted
    /// two-edge turn has a continuation; straight lines need no reservation.
    pub(super) fn following_ground_step(&self) -> Option<(i32, i32)> {
        self.ground_path.following
    }

    /// A curve must stay on one ground level. Even a route below a bridge
    /// uses the ordinary per-edge deck resolution instead of a curve.
    fn drive_ground_level(&self, cell: usize) -> Option<u8> {
        if let Some(grid) = self.terrain_grid() {
            let tile = grid.cells().get(cell)?;
            return (!tile.has_bridge()).then_some(tile.z);
        }
        Some(self.ground_levels.get(cell).copied().unwrap_or(0))
    }

    /// Recheck the committed exit against live occupancy and terrain,
    /// bypassing the previous search's per-cell facts.
    pub(super) fn ground_drive_edge_open(&self, ui: usize, to: (i32, i32)) -> bool {
        let Some(u) = self.units.get(ui) else {
            return false;
        };
        if u.hp <= 0
            || !self.is_ground_drive(ui)
            || self.unit_on_bridge(u.id)
            || u.x.abs_diff(to.0).max(u.y.abs_diff(to.1)) != 1
        {
            return false;
        }
        let (Some(from), Some(dest)) = (self.cell_index(u.x, u.y), self.cell_index(to.0, to.1))
        else {
            return false;
        };
        let a = &self.agents[ui];
        let outside = a.path_outside && matches!(a.order, Order::Move { .. });
        if !outside && !self.cell_playable(to.0, to.1) {
            return false;
        }
        let Some(level) = self.drive_ground_level(from) else {
            return false;
        };
        self.drive_ground_level(dest) == Some(level)
            && self.ground_edge_ok(from, dest, MOBILITY_LAND, u.id)
    }

    /// Borrow the bound terrain grid, if any.
    pub fn terrain_grid(&self) -> Option<&TerrainGrid> {
        self.ground_path.terrain.as_ref()
    }

    /// Borrow the bound terrain grid mutably (wall / bridge edits).
    pub fn terrain_grid_mut(&mut self) -> Option<&mut TerrainGrid> {
        self.ground_path.terrain.as_mut()
    }

    /// Place / refresh a wall cell via the bound terrain grid.
    pub fn set_terrain_wall(&mut self, x: i32, y: i32, hp: u16) -> bool {
        let Some(grid) = self.ground_path.terrain.as_mut() else {
            return false;
        };
        if !grid.set_wall(x, y, hp) {
            return false;
        }
        self.invalidate_path_caches();
        true
    }

    /// Damage a wall; destroys at 0 hp and opens the cell.
    pub fn damage_terrain_wall(&mut self, x: i32, y: i32, damage: u16) -> bool {
        let Some(grid) = self.ground_path.terrain.as_mut() else {
            return false;
        };
        let destroyed = grid.damage_wall(x, y, damage);
        if destroyed {
            self.invalidate_path_caches();
        }
        destroyed
    }

    /// Bind / clear a bridge deck on the terrain grid.
    pub fn set_terrain_bridge(
        &mut self,
        x: i32,
        y: i32,
        deck: BridgeDeck,
        elev: u8,
        land: Option<LandKind>,
    ) -> bool {
        let Some(grid) = self.ground_path.terrain.as_mut() else {
            return false;
        };
        if !grid.set_bridge(x, y, deck, elev, land) {
            return false;
        }
        self.invalidate_path_caches();
        true
    }

    /// Collapse a bridge deck (upper → lower layer for pathing / islands).
    pub fn destroy_terrain_bridge(&mut self, x: i32, y: i32) -> bool {
        let Some(grid) = self.ground_path.terrain.as_mut() else {
            return false;
        };
        if !grid.destroy_bridge(x, y) {
            return false;
        }
        self.invalidate_path_caches();
        true
    }

    /// Set whether subsequent ground pathing may crush walls.
    pub fn set_crush_walls(&mut self, crush: bool) {
        self.ground_path.crush_walls = crush;
    }

    /// Whether wall land is treated as crushable for pathing.
    #[inline]
    pub fn crush_walls(&self) -> bool {
        self.ground_path.crush_walls
    }

    /// Record unit bridge deck state for path elevation.
    pub fn set_unit_on_bridge(&mut self, id: u32, on_bridge: bool) -> bool {
        if self.index_of(id).is_none() {
            return false;
        }
        match self
            .ground_path
            .on_bridge_ids
            .binary_search(&id)
        {
            Ok(i) => self.ground_path.on_bridge_flags[i] = on_bridge,
            Err(i) => {
                self.ground_path.on_bridge_ids.insert(i, id);
                self.ground_path.on_bridge_flags.insert(i, on_bridge);
            }
        }
        true
    }

    /// Bind an infantry sub-cell preference (0..=4).
    pub fn set_unit_sub_cell(&mut self, id: u32, sub: u8) -> bool {
        if self.index_of(id).is_none() || sub > 4 {
            return false;
        }
        match self.ground_path.sub_ids.binary_search(&id) {
            Ok(i) => self.ground_path.sub_vals[i] = sub,
            Err(i) => {
                self.ground_path.sub_ids.insert(i, id);
                self.ground_path.sub_vals.insert(i, sub);
            }
        }
        true
    }

    /// Occupy an infantry sub-cell on the dynamic tile map.
    pub fn occupy_sub_cell(&mut self, x: i32, y: i32, sub: u8, id: u32) -> bool {
        if self.ground_path.tiles.width() == 0 {
            let (w, h) = (self.width.max(0) as u16, self.height.max(0) as u16);
            self.ground_path.tiles.resize(w, h);
        }
        self.ground_path
            .tiles
            .sub_slots_mut(x, y)
            .is_some_and(|s| s.occupy(sub, id))
    }

    /// Release an infantry sub-cell.
    pub fn release_sub_cell(&mut self, x: i32, y: i32, sub: u8, id: u32) -> bool {
        self.ground_path
            .tiles
            .sub_slots_mut(x, y)
            .is_some_and(|s| s.release(sub, id))
    }

    /// First step of a ground (non-fly) path from `start` toward `goal`.
    ///
    /// Clear axis-aligned or pure-diagonal corridors return the first cell
    /// without A*. Mixed headings and blocked corridors use stamped 8-neighbour
    /// A*. Ordinary [`Order::Move`] uses best-effort: after the open set is
    /// exhausted, backtrack from the closest reached cell when that cell is
    /// strictly nearer than `start`; other orders stay strict (`None`).
    ///
    /// On medium+ maps, a reverse sealed probe proves tiny unreachable goal
    /// pockets before a full A* flood; Move best-effort then takes one improving
    /// neighbour (reachable retry) instead of expanding the whole component.
    pub(super) fn ground_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<(i32, i32)> {
        self.ground_path.following = None;
        if start == goal {
            return None;
        }
        if !self.in_bounds(start.0, start.1) || !self.in_bounds(goal.0, goal.1) {
            return None;
        }
        let ui = self.index_of(id);
        let mode = ui.map_or(MOBILITY_LAND, |i| self.agents[i].mobility);
        if mode == MOBILITY_FLY {
            // Fly keeps the legacy 4-neighbour branch; this helper is ground-only.
            return None;
        }
        let mover = self.ground_mover_at(id, mode, ui);
        let dual = self.ground_path.terrain.is_some();
        // One fact generation per ground_step: neighbour standability / land speed
        // fill once per cell/deck; never carried into the next search.
        self.ground_path.begin_facts(self.cell_count(), dual);
        let best_effort = ui.is_some_and(|i| matches!(self.agents[i].order, Order::Move { .. }));
        // Island gate: sealed opposite shore → no step (strict); Move best-effort
        // improves locally without flooding the origin island for a foreign goal.
        let mut island_sealed = false;
        if dual {
            let from_bridge = self.unit_on_bridge(id);
            let goal_bridge = from_bridge
                && self
                    .ground_path
                    .terrain
                    .as_ref()
                    .is_some_and(|g| g.get(goal.0, goal.1).is_some_and(|c| c.has_bridge()));
            let _ = self.ensure_islands(&mover);
            let width = self
                .ground_path
                .terrain
                .as_ref()
                .map(|g| g.width())
                .unwrap_or(0);
            let ids = self.ground_path.islands.active();
            let a = TerrainGrid::island_at(ids, width, start.0, start.1, from_bridge);
            let b = TerrainGrid::island_at(ids, width, goal.0, goal.1, goal_bridge);
            if let (Some(a), Some(b)) = (a, b) {
                if a != b {
                    if !best_effort {
                        return None;
                    }
                    island_sealed = true;
                }
            }
        }
        if let Some((step, on_bridge)) = self.ground_clear_line(start, goal, &mover) {
            self.ground_path.last_arrive_bridge = on_bridge;
            return Some(step);
        }
        if island_sealed {
            let (step, on_bridge) = self.ground_improve_step(start, goal, &mover)?;
            self.ground_path.last_arrive_bridge = on_bridge;
            return Some(step);
        }
        let step = self.ground_astar_step(start, goal, &mover, best_effort)?;
        Some(step)
    }

    #[inline]
    fn ground_mover_facts(&self, id: u32, mode: u8) -> MoverFacts {
        self.ground_mover_at(id, mode, self.index_of(id))
    }

    fn ground_mover_at(&self, id: u32, mode: u8, ui: Option<usize>) -> MoverFacts {
        let infantry = ui.is_some_and(|i| self.units[i].kind == KIND_INFANTRY);
        let speed = match mode {
            MOBILITY_WATER => SpeedClass::Float,
            MOBILITY_AMPHIBIOUS => SpeedClass::Amphibious,
            _ if infantry => SpeedClass::Foot,
            _ if self.ground_path.crush_walls => SpeedClass::Track,
            _ => SpeedClass::Wheel,
        };
        let sub = match self.ground_path.sub_ids.binary_search(&id) {
            Ok(i) => Some(self.ground_path.sub_vals[i]),
            Err(_) => None,
        };
        MoverFacts {
            id,
            mode,
            speed,
            infantry,
            sub,
        }
    }

    /// Full-run clear cardinal or pure-diagonal corridor → first step + deck.
    fn ground_clear_line(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        mover: &MoverFacts,
    ) -> Option<((i32, i32), bool)> {
        let dx = goal.0 - start.0;
        let dy = goal.1 - start.1;
        if dx != 0 && dy != 0 && dx.abs() != dy.abs() {
            return None;
        }
        let sx = dx.signum();
        let sy = dy.signum();
        if sx == 0 && sy == 0 {
            return None;
        }
        let mut x = start.0;
        let mut y = start.1;
        let mut from_bridge = self.unit_on_bridge(mover.id);
        let mut first: Option<((i32, i32), bool)> = None;
        let mut prev_i = self.cell_index(x, y)?;
        loop {
            let nx = x + sx;
            let ny = y + sy;
            let ni = self.cell_index(nx, ny)?;
            let (arrive, speed) =
                self.ground_edge_with_speed(prev_i, ni, (nx, ny), from_bridge, mover)?;
            let base = if sx != 0 && sy != 0 {
                COST_DIAG
            } else {
                COST_ORTH
            };
            // Uneven terrain speed forces A* so road detours can win.
            if edge_cost_from_speed(base, speed) != base {
                return None;
            }
            if first.is_none() {
                first = Some(((nx, ny), arrive));
            }
            x = nx;
            y = ny;
            prev_i = ni;
            from_bridge = arrive;
            if x == goal.0 && y == goal.1 {
                return first;
            }
        }
    }

    /// One improving 8-neighbour step toward `goal` (Move best-effort when sealed).
    fn ground_improve_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        mover: &MoverFacts,
    ) -> Option<((i32, i32), bool)> {
        let start_i = self.cell_index(start.0, start.1)?;
        let from_bridge = self.unit_on_bridge(mover.id);
        let h0 = octile_h(start.0, start.1, goal.0, goal.1);
        let mut best: Option<((i32, i32), bool, u32)> = None;
        for &(ox, oy) in &NEIGH8 {
            let nx = start.0 + ox;
            let ny = start.1 + oy;
            let Some(ni) = self.cell_index(nx, ny) else {
                continue;
            };
            let Some((arrive, _)) =
                self.ground_edge_with_speed(start_i, ni, (nx, ny), from_bridge, mover)
            else {
                continue;
            };
            let h = octile_h(nx, ny, goal.0, goal.1);
            if h >= h0 {
                continue;
            }
            let better = match best {
                None => true,
                Some((_, _, bh)) => h < bh,
            };
            if better {
                best = Some(((nx, ny), arrive, h));
            }
        }
        best.map(|(xy, bridge, _)| (xy, bridge))
    }

    /// Whether the goal cell is standable on at least one deck for this mover.
    fn ground_goal_standable(&mut self, goal_i: usize, mover: &MoverFacts) -> bool {
        if self.ground_fact_standable(goal_i, false, mover) {
            return true;
        }
        let (gx, gy) = self.cell_xy(goal_i);
        self.ground_path
            .terrain
            .as_ref()
            .is_some_and(|g| g.get(gx, gy).is_some_and(|c| c.has_bridge()))
            && self.ground_fact_standable(goal_i, true, mover)
    }

    /// Reverse 8-neighbour probe from `goal` toward `start`.
    ///
    /// Returns `true` only when the goal component is fully exhausted within
    /// [`SEALED_PROBE_BUDGET`] without meeting `start` — proven sealed. Budget
    /// hit, meeting `start`, or maps below [`SEALED_MAP_CELLS`] return `false`
    /// so ordinary A* keeps shortest-path semantics (no false sealed / truncation).
    fn ground_goal_sealed(
        &mut self,
        start_i: usize,
        start_bridge: bool,
        goal_i: usize,
        mover: &MoverFacts,
        dual: bool,
    ) -> bool {
        if self.cell_count() < SEALED_MAP_CELLS {
            return false;
        }
        let cells = self.cell_count();
        if dual {
            self.ground_path.ensure_deck(cells);
            self.ground_path.stamp = self.ground_path.stamp.wrapping_add(1);
            if self.ground_path.stamp == 0 {
                self.ground_path.seen.fill(0);
                self.ground_path.stamp = 1;
            }
        } else {
            self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
            if self.bfs_stamp == 0 {
                self.bfs_seen.fill(0);
                self.bfs_stamp = 1;
            }
        }
        let stamp = if dual {
            self.ground_path.stamp
        } else {
            self.bfs_stamp
        };
        self.bfs_queue.clear();
        let mut visited: u32 = 0;
        let start_node = if dual {
            pack_deck(start_i, start_bridge)
        } else {
            start_i
        };

        // Seed every standable goal deck (dual) / the single cell (legacy).
        if dual {
            if self.ground_fact_standable(goal_i, false, mover) {
                let node = pack_deck(goal_i, false);
                self.ground_path.seen[node] = stamp;
                self.bfs_queue.push_back(node as i32);
                visited += 1;
            }
            let (gx, gy) = self.cell_xy(goal_i);
            let has = self
                .ground_path
                .terrain
                .as_ref()
                .is_some_and(|g| g.get(gx, gy).is_some_and(|c| c.has_bridge()));
            if has && self.ground_fact_standable(goal_i, true, mover) {
                let node = pack_deck(goal_i, true);
                if self.ground_path.seen[node] != stamp {
                    self.ground_path.seen[node] = stamp;
                    self.bfs_queue.push_back(node as i32);
                    visited += 1;
                }
            }
        } else if self.ground_fact_standable(goal_i, false, mover) {
            self.bfs_seen[goal_i] = stamp;
            self.bfs_queue.push_back(goal_i as i32);
            visited += 1;
        }
        if visited == 0 {
            // Goal not standable — treated as sealed for the caller.
            return true;
        }

        // Only connectivity and component size matter to this probe. Following
        // the frontier first usually reaches the budget with fewer edge tests.
        while let Some(cur) = self.bfs_queue.pop_back() {
            let cur_u = cur as usize;
            if cur_u == start_node {
                return false;
            }
            let (cur_cell, cur_bridge) = if dual {
                unpack_deck(cur_u)
            } else {
                (cur_u, false)
            };
            let (cx, cy) = self.cell_xy(cur_cell);
            for &(ox, oy) in &NEIGH8 {
                let nx = cx + ox;
                let ny = cy + oy;
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                // Reverse edge: can `ni` step onto `cur`? Only standable
                // predecessors count (formation walls seal); matches forward
                // A* reachability without false sealed on one-way ramps.
                if dual {
                    let has_bridge = self
                        .ground_path
                        .terrain
                        .as_ref()
                        .is_some_and(|g| g.get(nx, ny).is_some_and(|c| c.has_bridge()));
                    for from_bridge in [false, true] {
                        if from_bridge && !has_bridge {
                            continue;
                        }
                        let pred = pack_deck(ni, from_bridge);
                        if self.ground_path.seen[pred] == stamp {
                            continue;
                        }
                        // Every queued destination already passed the standability
                        // test for this mover. Only the incoming edge is new.
                        let grid = self.ground_path.terrain.as_ref().unwrap();
                        if !matches!(
                            grid.edge_ok((nx, ny), from_bridge, (cx, cy), cur_bridge),
                            EdgeLink::Open { .. }
                        ) || !self.ground_fact_get_at(ni, (nx, ny), from_bridge, mover).0 {
                            continue;
                        }
                        if visited >= SEALED_PROBE_BUDGET {
                            return false;
                        }
                        self.ground_path.seen[pred] = stamp;
                        self.bfs_queue.push_back(pred as i32);
                        visited += 1;
                    }
                } else {
                    if self.bfs_seen[ni] == stamp
                        || !self.ground_fact_get_at(ni, (nx, ny), false, mover).0
                    {
                        continue;
                    }
                    if !self.ground_levels.is_empty()
                        && self.ground_levels[ni].abs_diff(self.ground_levels[cur_cell]) > 1
                    {
                        continue;
                    }
                    if visited >= SEALED_PROBE_BUDGET {
                        return false;
                    }
                    self.bfs_seen[ni] = stamp;
                    self.bfs_queue.push_back(ni as i32);
                    visited += 1;
                }
            }
        }
        true
    }

    fn ground_astar_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        mover: &MoverFacts,
        best_effort: bool,
    ) -> Option<(i32, i32)> {
        let start_i = self.cell_index(start.0, start.1)?;
        let goal_i = self.cell_index(goal.0, goal.1)?;
        let start_bridge = self.unit_on_bridge(mover.id);
        let dual = self.ground_path.terrain.is_some();

        // Blocked / unstandable goal: skip the flood (matches legacy non-dual gate;
        // dual previously expanded the whole map when the goal deck was occupied).
        if !self.ground_goal_standable(goal_i, mover) {
            return None;
        }

        // Tiny sealed pockets: prove unreachable before A* on medium+ maps.
        if self.ground_goal_sealed(start_i, start_bridge, goal_i, mover, dual) {
            if !best_effort {
                return None;
            }
            let (step, on_bridge) = self.ground_improve_step(start, goal, mover)?;
            self.ground_path.last_arrive_bridge = on_bridge;
            return Some(step);
        }

        let cells = self.cell_count();
        if dual {
            self.ground_path.ensure_deck(cells);
            self.ground_path.stamp = self.ground_path.stamp.wrapping_add(1);
            if self.ground_path.stamp == 0 {
                self.ground_path.seen.fill(0);
                self.ground_path.stamp = 1;
            }
        } else {
            self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
            if self.bfs_stamp == 0 {
                self.bfs_seen.fill(0);
                self.bfs_stamp = 1;
            }
            self.ground_path.ensure(cells);
        }
        self.ground_path.heap.clear();

        let start_node = if dual {
            pack_deck(start_i, start_bridge)
        } else {
            start_i
        };
        let stamp = if dual {
            self.ground_path.stamp
        } else {
            self.bfs_stamp
        };

        if dual {
            self.ground_path.seen[start_node] = stamp;
            self.ground_path.parent[start_node] = -1;
            self.ground_path.g[start_node] = 0;
        } else {
            self.bfs_seen[start_i] = stamp;
            self.bfs_parent[start_i] = -1;
            self.ground_path.g[start_i] = 0;
        }

        let h0 = octile_h(start.0, start.1, goal.0, goal.1);
        self.ground_path.heap.push(Open {
            f: h0,
            g: 0,
            cell: start_node as u32,
        });

        let mut best_node = start_node;
        let mut best_h = h0;
        let mut found = false;
        let mut found_node = start_node;

        while let Some(Open { g, cell, .. }) = self.ground_path.heap.pop() {
            let cur = cell as usize;
            if g != self.ground_path.g[cur] {
                continue;
            }
            let (cur_cell, cur_bridge) = if dual {
                unpack_deck(cur)
            } else {
                (cur, false)
            };
            if dual {
                if cur_cell == goal_i {
                    // Prefer matching goal deck when the goal cell is reached.
                    found = true;
                    found_node = cur;
                    break;
                }
            } else if cur == goal_i {
                found = true;
                found_node = cur;
                break;
            }
            let (cx, cy) = self.cell_xy(cur_cell);
            let parent_idx = if dual {
                self.ground_path.parent[cur]
            } else {
                self.bfs_parent[cur]
            };
            let parent_travel = if dual {
                if parent_idx < 0 {
                    None
                } else {
                    let (pc, _) = unpack_deck(parent_idx as usize);
                    let (px, py) = self.cell_xy(pc);
                    Some((cx - px, cy - py))
                }
            } else {
                parent_travel(parent_idx, cx, cy, self.width)
            };
            for &(ox, oy) in &NEIGH8 {
                let nx = cx + ox;
                let ny = cy + oy;
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                let base = if ox != 0 && oy != 0 {
                    COST_DIAG
                } else {
                    COST_ORTH
                };
                if dual {
                    let has_bridge = self
                        .ground_path
                        .terrain
                        .as_ref()
                        .is_some_and(|g| g.get(nx, ny).is_some_and(|c| c.has_bridge()));
                    for want_bridge in [false, true] {
                        if want_bridge && !has_bridge {
                            continue;
                        }
                        let node = pack_deck(ni, want_bridge);
                        // Reached nodes have a valid passability and speed fact
                        // for this search. The start is the only exception and
                        // its zero cost always rejects an incoming edge.
                        let improved = if self.ground_path.seen[node] == stamp {
                            let old = self.ground_path.g[node];
                            if old <= g {
                                continue;
                            }
                            let step = edge_cost_from_speed(base, self.ground_path.fact_speed[node]);
                            let ng = g.saturating_add(step);
                            if ng >= old {
                                continue;
                            }
                            Some(ng)
                        } else {
                            None
                        };
                        // The destination may be known, but the incoming edge
                        // still needs its own elevation and deck check.
                        let grid = self.ground_path.terrain.as_ref().unwrap();
                        if !matches!(
                            grid.edge_ok((cx, cy), cur_bridge, (nx, ny), want_bridge),
                            EdgeLink::Open { .. }
                        ) {
                            continue;
                        }
                        let ng = if let Some(ng) = improved {
                            ng
                        } else {
                            let (standable, speed) =
                                self.ground_fact_get_at(ni, (nx, ny), want_bridge, mover);
                            if !standable {
                                continue;
                            }
                            let Some(ng) = g.checked_add(edge_cost_from_speed(base, speed)) else {
                                continue;
                            };
                            ng
                        };
                        self.ground_astar_push(
                            cur,
                            node,
                            ng,
                            stamp,
                            true,
                            (ox, oy),
                            parent_travel,
                            (nx, ny),
                            goal,
                            &mut best_h,
                            &mut best_node,
                        );
                    }
                } else {
                    // Without detailed terrain every passable edge costs its base.
                    let Some(ng) = g.checked_add(base) else {
                        continue;
                    };
                    if self.bfs_seen[ni] == stamp && self.ground_path.g[ni] <= ng {
                        continue;
                    }
                    if self
                        .ground_edge_with_speed(cur_cell, ni, (nx, ny), cur_bridge, mover)
                        .is_none()
                    {
                        continue;
                    }
                    self.ground_astar_push(
                        cur,
                        ni,
                        ng,
                        stamp,
                        false,
                        (ox, oy),
                        parent_travel,
                        (nx, ny),
                        goal,
                        &mut best_h,
                        &mut best_node,
                    );
                }
            }
        }
        let end_node = if found {
            found_node
        } else if best_effort && best_node != start_node {
            best_node
        } else {
            return None;
        };
        // Keep the child of the first step as we backtrack. No additional
        // search or path allocation is needed to look ahead one turn.
        let mut second = None;
        let mut cur = end_node as i32;
        let mut prev = if dual {
            self.ground_path.parent[end_node]
        } else {
            self.bfs_parent[end_node]
        };
        while prev >= 0 && prev != start_node as i32 {
            second = Some(cur as usize);
            cur = prev;
            prev = if dual {
                self.ground_path.parent[cur as usize]
            } else {
                self.bfs_parent[cur as usize]
            };
        }
        if prev != start_node as i32 {
            return None;
        }
        let (step_cell, step_bridge) = if dual {
            unpack_deck(cur as usize)
        } else {
            (cur as usize, false)
        };
        self.ground_path.last_arrive_bridge = step_bridge;
        let first = self.cell_xy(step_cell);
        if !start_bridge && !step_bridge && mover.mode == MOBILITY_LAND && !mover.infantry {
            if let Some(node) = second {
                let (exit, bridge) = if dual {
                    unpack_deck(node)
                } else {
                    (node, false)
                };
                let next = self.cell_xy(exit);
                let a = (first.0 - start.0, first.1 - start.1);
                let b = (next.0 - first.0, next.1 - first.1);
                // Both edges were admitted by this search. Keep only
                // non-straight 45° or 90° turns on flat, open ground.
                if !bridge
                    && a != b
                    && a.0 * b.0 + a.1 * b.1 >= 0
                    && self.drive_ground_level(start_i).is_some_and(|level| {
                        self.drive_ground_level(step_cell) == Some(level)
                            && self.drive_ground_level(exit) == Some(level)
                    })
                {
                    self.ground_path.following = Some(next);
                }
            }
        }
        Some(first)
    }

    /// Legacy single-deck edge probe (tests / callers without deck state).
    #[inline]
    fn ground_edge_ok(&self, from: usize, to: usize, mode: u8, id: u32) -> bool {
        let mover = self.ground_mover_facts(id, mode);
        self.ground_edge_arrive(from, to, self.unit_on_bridge(id), &mover)
            .is_some()
    }

    /// Resolve whether `from → to` is legal and which deck we arrive on.
    fn ground_edge_arrive(
        &self,
        from: usize,
        to: usize,
        from_bridge: bool,
        mover: &MoverFacts,
    ) -> Option<bool> {
        if self.ground_path.terrain.is_some() {
            let (tx, ty) = self.cell_xy(to);
            let has_to = self
                .ground_path
                .terrain
                .as_ref()
                .is_some_and(|g| g.get(tx, ty).is_some_and(|c| c.has_bridge()));
            // Prefer staying on / entering a deck when possible.
            for want in [true, false] {
                if want && !has_to {
                    continue;
                }
                if let Some(arrive) =
                    self.ground_edge_arrive_deck(from, to, from_bridge, want, mover)
                {
                    return Some(arrive);
                }
            }
            return None;
        }
        if !self.ground_cell_ok_at(to, false, mover) {
            return None;
        }
        if !self.ground_levels.is_empty() {
            let a = self.ground_levels[from];
            let b = self.ground_levels[to];
            if a.abs_diff(b) > 1 {
                return None;
            }
        }
        Some(false)
    }

    /// Return both facts from one probe so a straight run does not look up
    /// every destination again to check its travel cost.
    fn ground_edge_with_speed(
        &mut self,
        from: usize,
        to: usize,
        xy: (i32, i32),
        from_bridge: bool,
        mover: &MoverFacts,
    ) -> Option<(bool, u16)> {
        if let Some(grid) = self.ground_path.terrain.as_ref() {
            let origin = self.cell_xy(from);
            let has_to = grid.get(xy.0, xy.1).is_some_and(|c| c.has_bridge());
            for want in [true, false] {
                if want && !has_to {
                    continue;
                }
                let grid = self.ground_path.terrain.as_ref()?;
                let EdgeLink::Open { to_bridge, .. } = grid.edge_ok(origin, from_bridge, xy, want)
                else {
                    continue;
                };
                let (ok, speed) = self.ground_fact_get_at(to, xy, to_bridge, mover);
                if ok {
                    return Some((to_bridge, speed));
                }
            }
            return None;
        }
        let (ok, speed) = self.ground_fact_get_at(to, xy, false, mover);
        if !ok {
            return None;
        }
        if !self.ground_levels.is_empty() {
            let a = self.ground_levels[from];
            let b = self.ground_levels[to];
            if a.abs_diff(b) > 1 {
                return None;
            }
        }
        Some((false, speed))
    }

    fn ground_edge_arrive_deck(
        &self,
        from: usize,
        to: usize,
        from_bridge: bool,
        want_to: bool,
        mover: &MoverFacts,
    ) -> Option<bool> {
        let arrive = self.ground_edge_link_deck(from, to, from_bridge, want_to)?;
        if !self.ground_cell_ok_at(to, arrive, mover) {
            return None;
        }
        Some(arrive)
    }

    /// Elevation / bridge geometry only (no standability).
    #[inline]
    fn ground_edge_link_deck(
        &self,
        from: usize,
        to: usize,
        from_bridge: bool,
        want_to: bool,
    ) -> Option<bool> {
        let grid = self.ground_path.terrain.as_ref()?;
        let (fx, fy) = self.cell_xy(from);
        let (tx, ty) = self.cell_xy(to);
        match grid.edge_ok((fx, fy), from_bridge, (tx, ty), want_to) {
            EdgeLink::Blocked => None,
            EdgeLink::Open { to_bridge, .. } => Some(to_bridge),
        }
    }

    /// Record an admitted edge with a strictly better cost. Keep stale heap
    /// entries until pop so the (f, g, cell) ordering is unchanged.
    #[allow(clippy::too_many_arguments)]
    fn ground_astar_push(
        &mut self,
        cur: usize,
        next_node: usize,
        ng: u32,
        stamp: u32,
        dual: bool,
        travel: (i32, i32),
        parent_travel: Option<(i32, i32)>,
        nxy: (i32, i32),
        goal: (i32, i32),
        best_h: &mut u32,
        best_node: &mut usize,
    ) {
        if dual {
            self.ground_path.seen[next_node] = stamp;
            self.ground_path.parent[next_node] = cur as i32;
        } else {
            self.bfs_seen[next_node] = stamp;
            self.bfs_parent[next_node] = cur as i32;
        }
        self.ground_path.g[next_node] = ng;
        let h = move_h(octile_h(nxy.0, nxy.1, goal.0, goal.1), parent_travel, travel);
        if h < *best_h {
            *best_h = h;
            *best_node = next_node;
        }
        let f = ng.saturating_add(h);
        self.ground_path.heap.push(Open {
            f,
            g: ng,
            cell: next_node as u32,
        });
    }

    #[inline]
    fn fact_idx(&self, cell: usize, on_bridge: bool) -> usize {
        if self.ground_path.terrain.is_some() {
            pack_deck(cell, on_bridge)
        } else {
            cell
        }
    }

    /// Stamp-gated standability; fills land speed for later edge costs.
    #[inline]
    fn ground_fact_standable(
        &mut self,
        cell: usize,
        on_bridge: bool,
        mover: &MoverFacts,
    ) -> bool {
        self.ground_fact_get(cell, on_bridge, mover).0
    }

    #[inline]
    fn ground_fact_get(
        &mut self,
        cell: usize,
        on_bridge: bool,
        mover: &MoverFacts,
    ) -> (bool, u16) {
        self.ground_fact_get_at(cell, self.cell_xy(cell), on_bridge, mover)
    }

    /// Neighbour loops already have the coordinates that produced this index.
    #[inline]
    fn ground_fact_get_at(
        &mut self,
        cell: usize,
        xy: (i32, i32),
        on_bridge: bool,
        mover: &MoverFacts,
    ) -> (bool, u16) {
        let idx = self.fact_idx(cell, on_bridge);
        if idx < self.ground_path.fact_stamp.len()
            && self.ground_path.fact_stamp[idx] == self.ground_path.fact_gen
        {
            return (
                self.ground_path.fact_ok[idx] != 0,
                self.ground_path.fact_speed[idx],
            );
        }
        let (ok, speed) = self.ground_cell_probe(cell, xy, on_bridge, mover);
        if idx < self.ground_path.fact_stamp.len() {
            self.ground_path.fact_stamp[idx] = self.ground_path.fact_gen;
            self.ground_path.fact_ok[idx] = u8::from(ok);
            self.ground_path.fact_speed[idx] = speed;
        }
        (ok, speed)
    }

    #[inline]
    fn ground_cell_ok_at(&self, cell: usize, on_bridge: bool, mover: &MoverFacts) -> bool {
        self.ground_cell_probe(cell, self.cell_xy(cell), on_bridge, mover).0
    }

    /// Standability + destination land speed (once per probe; facts cache the pair).
    #[inline]
    fn ground_cell_probe(
        &self,
        cell: usize,
        (x, y): (i32, i32),
        on_bridge: bool,
        mover: &MoverFacts,
    ) -> (bool, u16) {
        // Indexed terrain check honours `path_playable_gate` so ordinary routes
        // cannot cut through unplayable cells; script moves clear the gate first.
        if !self.terrain_passable_at(cell, mover.mode) {
            return (false, 0);
        }
        let mut speed: u16 = 1000;
        // Wall overlay on detailed terrain: blocked unless crush / Track.
        if let Some(grid) = self.ground_path.terrain.as_ref() {
            // Only consult bridge land when the cell actually has a deck.
            let on_deck = on_bridge && grid.get(x, y).is_some_and(|c| c.has_bridge());
            let crush = self.ground_path.crush_walls;
            speed = grid.passable_speed(x, y, mover.speed, mover.infantry, on_deck, crush);
            if speed == 0 {
                return (false, 0);
            }
        }
        // Optional TileMap deck marks (high bridge upper vs lower).
        if self.ground_path.tiles.width() > 0
            && self
                .ground_path
                .tiles
                .deck_blocked(x, y, on_bridge, mover.id)
        {
            return (false, speed);
        }
        // Infantry: same-cell peers only block matching sub-cells.
        if mover.infantry {
            if let Some(sub) = mover.sub {
                if self.ground_path.tiles.width() > 0
                    && self.sub_cell_blocks_ground(x, y, sub, mover.id)
                {
                    return (false, speed);
                }
                // Soft: another infantry on the same layer with a different sub-cell
                // does not seal the tile for pathing.
                if !self.route_layer_blocked(cell, mover.mode, mover.id) {
                    return (true, speed);
                }
                // Layer mark occupied: allow when the occupant is infantry on a
                // different sub-cell (formation neighbour avoidance stays soft).
                let ok = self.infantry_layer_soft(cell, mover.id, sub)
                    || self.bridge_layer_soft(cell, (x, y), mover.id, on_bridge);
                return (ok, speed);
            }
        }
        if !self.route_layer_blocked(cell, mover.mode, mover.id) {
            return (true, speed);
        }
        // High-bridge lower/upper: opposite-deck peers do not seal the cell.
        (
            self.bridge_layer_soft(cell, (x, y), mover.id, on_bridge),
            speed,
        )
    }

    /// Sub-cell soft block: only living ground (non-fly) infantry on this tile.
    /// Air occupants may leave a stale sub claim after lift; they must not seal
    /// ground cross-layer pathing.
    fn sub_cell_blocks_ground(&self, x: i32, y: i32, sub: u8, self_id: u32) -> bool {
        let Some(holder) = self
            .ground_path
            .tiles
            .sub_slots(x, y)
            .and_then(|s| s.get(sub))
        else {
            return false;
        };
        if holder == self_id {
            return false;
        }
        let Some(ui) = self.index_of(holder) else {
            return false;
        };
        let other = &self.units[ui];
        if other.hp <= 0 || other.x != x || other.y != y {
            return false;
        }
        if self.agents[ui].mobility == MOBILITY_FLY {
            return false;
        }
        other.kind == KIND_INFANTRY
    }

    /// Opposite deck on a high bridge does not block (下层 / 上层分流).
    fn bridge_layer_soft(
        &self,
        cell: usize,
        (x, y): (i32, i32),
        self_id: u32,
        on_bridge: bool,
    ) -> bool {
        let high = self
            .ground_path
            .terrain
            .as_ref()
            .and_then(|g| g.get(x, y))
            .is_some_and(|c| c.is_high_bridge());
        if !high {
            return false;
        }
        let occ = self.layer_mark(cell, MOBILITY_LAND);
        if occ == 0 {
            return true;
        }
        let oi = (occ as usize).saturating_sub(1);
        if oi >= self.units.len() {
            return false;
        }
        let other = &self.units[oi];
        if other.id == self_id {
            return true;
        }
        self.unit_on_bridge(other.id) != on_bridge
    }

    fn ensure_islands(&mut self, facts: &MoverFacts) -> Option<()> {
        let key = IslandKey {
            speed: facts.speed,
            infantry: facts.infantry,
            crush_walls: self.ground_path.crush_walls,
        };
        let grid = self.ground_path.terrain.as_ref()?;
        self.ground_path.islands.ensure(grid, key);
        Some(())
    }

    #[inline]
    pub fn unit_on_bridge(&self, id: u32) -> bool {
        match self.ground_path.on_bridge_ids.binary_search(&id) {
            Ok(i) => self.ground_path.on_bridge_flags[i],
            Err(_) => false,
        }
    }

    /// The preferred infantry sub-cell, if assigned. This does not reserve a slot.
    #[inline]
    pub fn unit_sub_cell(&self, id: u32) -> Option<u8> {
        match self.ground_path.sub_ids.binary_search(&id) {
            Ok(i) => Some(self.ground_path.sub_vals[i]),
            Err(_) => None,
        }
    }

    /// Soft formation: peer infantry on another sub-cell is not a hard wall.
    fn infantry_layer_soft(&self, cell: usize, self_id: u32, self_sub: u8) -> bool {
        let occ = self.layer_mark(cell, super::MOBILITY_LAND);
        if occ == 0 {
            return true;
        }
        let oi = (occ as usize).saturating_sub(1);
        if oi >= self.units.len() {
            return false;
        }
        let other = &self.units[oi];
        if other.id == self_id {
            return true;
        }
        // Stale ground mark after lift: air peers never seal land pathing.
        if self.agents[oi].mobility == MOBILITY_FLY {
            return true;
        }
        if other.kind != KIND_INFANTRY {
            return false;
        }
        match self.unit_sub_cell(other.id) {
            Some(sub) => sub != self_sub,
            None => false,
        }
    }
}

#[inline]
fn octile_h(ax: i32, ay: i32, bx: i32, by: i32) -> u32 {
    let dx = (ax - bx).unsigned_abs();
    let dy = (ay - by).unsigned_abs();
    let (min, max) = if dx < dy { (dx, dy) } else { (dy, dx) };
    max.saturating_mul(COST_ORTH)
        .saturating_add(min.saturating_mul(OCTILE_DIAG_EXTRA))
}

/// Ordinary-move heuristic: octile to goal plus TURN_H on heading change.
/// Turn cost is never folded into g / `distanceToSource`.
#[inline]
fn move_h(h_goal: u32, parent_travel: Option<(i32, i32)>, travel: (i32, i32)) -> u32 {
    match parent_travel {
        Some(pt) if pt != travel => h_goal.saturating_add(TURN_H),
        _ => h_goal,
    }
}

/// Parent→current travel using already-known current coords (avoids re-dividing
/// `cur`). Parent still needs one index split; index-delta decoding is not used
/// because width 1/2 make 8-neighbour deltas collide at edges.
#[inline]
fn parent_travel(parent: i32, cx: i32, cy: i32, width: i32) -> Option<(i32, i32)> {
    if parent < 0 || width <= 0 {
        return None;
    }
    let w = width as usize;
    let p = parent as usize;
    let py = (p / w) as i32;
    let px = (p - py as usize * w) as i32;
    Some((cx - px, cy - py))
}

/// Destination land-speed scales an octile base (`ceil(base·1000 / speed)`).
#[inline]
fn edge_cost_from_speed(base: u32, speed: u16) -> u32 {
    if speed == 1000 {
        return base;
    }
    if speed == 0 {
        return 0;
    }
    let m = u32::from(speed);
    base.saturating_mul(1000).saturating_add(m - 1) / m
}

// Medium+ maps run a reverse sealed probe before A*; Move best-effort improves
// locally when the goal pocket is proven sealed. MoverFacts caches speed /
// infantry / sub-cell for the search so neighbour expand skips id lookups.
// Scratch cell facts reuse standability + land speed within one ground_step.

#[cfg(test)]
mod tests {
    use super::super::{
        Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, SIDE_ENEMY, SIDE_PLAYER,
        Unit, default_hp,
    };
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
        vec![false; (w as usize) * (h as usize)]
    }

    fn levels_flat(w: i32, h: i32, z: u8) -> Vec<u8> {
        vec![z; (w as usize) * (h as usize)]
    }

    fn cell(w: i32, x: i32, y: i32) -> usize {
        (y as usize) * (w as usize) + (x as usize)
    }

    #[test]
    fn cheaper_approach_to_rough_goal_tracks_live_occupancy() {
        use crate::map::terrain::{Grid, LandKind, pack_deck};
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            open_map(4, 2),
        );
        let mut grid = Grid::default();
        grid.resize(4, 2);
        grid.get_mut(3, 1).unwrap().land = LandKind::Rough;
        assert!(b.bind_terrain(grid));
        let goal = pack_deck(cell(4, 3, 1), false);
        // The diagonal into the rough goal is found first. When (2,1) opens,
        // the cheaper cardinal approach must replace that queued parent.
        for airborne in [false, true, false] {
            let mode = if airborne {
                MOBILITY_FLY
            } else {
                super::MOBILITY_LAND
            };
            assert!(b.set_mobility(2, mode));
            assert_eq!(b.ground_step((0, 0), (3, 1), 1), Some((1, 0)));
            let expected = if airborne { 2414 + 2000 } else { 2000 + 2828 };
            assert_eq!(b.ground_path.g[goal], expected);
            assert_eq!(b.following_ground_step(), airborne.then_some((2, 1)));
        }
    }

    #[test]
    fn flat_decks_match_plain_grid_on_turns_and_retargeting() {
        use crate::map::terrain::Grid;
        for (w, h) in [(2, 7), (9, 6), (64, 64)] {
            let mut blocked = open_map(w, h);
            for x in 0..w {
                blocked[cell(w, x, 2)] = x != 1;
            }
            let units = vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)];
            let mut plain = Battle::new(w, h, units.clone(), blocked.clone());
            let mut detailed = Battle::new(w, h, units, blocked);
            let mut grid = Grid::default();
            grid.resize(w as u16, h as u16);
            assert!(detailed.bind_terrain(grid));
            for goal in [(0, h - 1), (w - 1, h - 1), (w - 1, 0), (0, h - 1)] {
                let step = plain.ground_step((0, 0), goal, 1);
                assert!(step.is_some());
                assert_eq!(detailed.ground_step((0, 0), goal, 1), step);
                assert_eq!(
                    detailed.following_ground_step(),
                    plain.following_ground_step()
                );
                assert!(!detailed.last_path_on_bridge());
            }
        }
    }

    #[test]
    fn drive_bend_uses_the_second_parent_edge_and_expires_on_the_next_search() {
        use crate::map::terrain::Grid;
        for detailed in [false, true] {
            let mut blocked = vec![true; 15];
            for (x, y) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 2)] {
                blocked[cell(5, x, y)] = false;
            }
            let mut b = Battle::new(5, 3, vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)], blocked);
            if detailed {
                let mut grid = Grid::default();
                grid.resize(5, 3);
                assert!(b.bind_terrain(grid));
            }
            assert_eq!(b.ground_step((0, 0), (4, 2), 1), Some((1, 0)));
            assert_eq!(b.following_ground_step(), Some((2, 1)));
            assert_eq!(b.ground_step((0, 0), (1, 0), 1), Some((1, 0)));
            assert_eq!(b.following_ground_step(), None);
            assert_eq!(b.ground_step((0, 0), (4, 2), 1), Some((1, 0)));
            assert_eq!(b.following_ground_step(), Some((2, 1)));
            assert_eq!(b.ground_step((0, 0), (0, 0), 1), None);
            assert_eq!(b.following_ground_step(), None);
        }
    }

    #[test]
    fn drive_bend_does_not_reserve_two_straight_edges_before_a_later_turn() {
        let mut blocked = vec![true; 8];
        for (x, y) in [(0, 0), (1, 0), (2, 0), (3, 1)] {
            blocked[cell(4, x, y)] = false;
        }
        let mut b = Battle::new(4, 2, vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)], blocked);
        assert_eq!(b.ground_step((0, 0), (3, 1), 1), Some((1, 0)));
        assert_eq!(b.following_ground_step(), None);
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        assert_eq!(b.following_ground_step(), None);
    }

    #[test]
    fn drive_bend_only_reserves_level_ground_without_bridges() {
        use crate::map::terrain::{BridgeDeck, Grid};
        let mut blocked = open_map(3, 2);
        blocked[cell(3, 1, 0)] = true;
        let mut b = Battle::new(3, 2, vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)], blocked);
        let mut grid = Grid::default();
        grid.resize(3, 2);
        assert!(b.bind_terrain(grid.clone()));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 1)));
        assert_eq!(b.following_ground_step(), Some((2, 0)));
        grid.get_mut(2, 0).unwrap().z = 1;
        assert!(b.bind_terrain(grid.clone()));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 1)));
        assert_eq!(b.following_ground_step(), None);
        grid.get_mut(2, 0).unwrap().z = 0;
        assert!(grid.set_bridge(1, 1, BridgeDeck::Low, 0, None));
        assert!(b.bind_terrain(grid));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 1)));
        assert_eq!(b.following_ground_step(), None);
    }

    #[test]
    fn drive_exit_rechecks_occupants_bounds_playable_and_surface() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut b = Battle::new(
            4,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
            ],
            open_map(4, 3),
        );
        assert!(b.configure_motion(1, 65));
        assert!(!b.ground_drive_edge_open(0, (1, 1)));
        assert!(!b.ground_drive_edge_open(0, (3, 1)));
        assert!(!b.ground_drive_edge_open(0, (i32::MIN, 1)));
        assert!(!b.ground_drive_edge_open(0, (2, 1)));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.ground_drive_edge_open(0, (2, 1)));
        let mut playable = vec![true; 12];
        playable[cell(4, 2, 1)] = false;
        assert!(b.set_playable(playable));
        assert!(!b.ground_drive_edge_open(0, (2, 1)));
        let mut grid = Grid::default();
        grid.resize(4, 3);
        assert!(grid.set_bridge(1, 2, BridgeDeck::High, 4, None));
        grid.get_mut(0, 2).unwrap().z = 1;
        assert!(b.bind_terrain(grid));
        assert!(!b.ground_drive_edge_open(0, (1, 2)));
        assert!(!b.ground_drive_edge_open(0, (0, 2)));
        assert!(b.ground_drive_edge_open(0, (2, 2)));
        b.terrain_grid_mut().unwrap().get_mut(2, 2).unwrap().land = LandKind::Rock;
        assert!(!b.ground_drive_edge_open(0, (2, 2)));
    }

    #[test]
    fn clear_cardinal_and_diagonal_return_first_step() {
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 7, 7),
            ],
            open_map(8, 8),
        );
        assert_eq!(b.ground_step((1, 1), (6, 1), 1), Some((2, 1)));
        assert_eq!(b.ground_step((1, 1), (1, 5), 1), Some((1, 2)));
        assert_eq!(b.ground_step((1, 1), (5, 5), 1), Some((2, 2)));
    }

    #[test]
    fn long_clear_line_does_not_jump_obstacle() {
        let w = 20;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[cell(w, 10, 1)] = true;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                // Keep goal (19,1) empty; park the foe off the path goal.
                u(2, SIDE_ENEMY, KIND_TANK, 19, 0),
            ],
            blocked,
        );
        let step = b.ground_step((0, 1), (19, 1), 1).expect("detour");
        assert_ne!(step, (10, 1));
        let dx = step.0.abs();
        let dy = (step.1 - 1).abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
    }

    #[test]
    fn height_cliff_blocks_edge_same_layer_blocks_cell() {
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                // Goal (4,1) stays empty.
                u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(w, h),
        );
        let mut levels = levels_flat(w, h, 2);
        levels[cell(w, 1, 1)] = 4; // cliff vs start height 2
        b.ground_levels = levels;
        let step = b
            .ground_step((0, 1), (4, 1), 1)
            .expect("detour around cliff");
        assert_ne!(step, (1, 1), "must not step onto height-cliff neighbour");

        // Same-layer occupancy on (1,1): peer blocks even with flat height.
        b.ground_levels = levels_flat(w, h, 0);
        b.units[2].x = 1;
        b.units[2].y = 1;
        b.rebuild_occupancy();
        let step = b
            .ground_step((0, 1), (4, 1), 1)
            .expect("detour around peer");
        assert_ne!(step, (1, 1));
    }

    #[test]
    fn air_occupancy_does_not_block_ground_cross_layer() {
        let mut b = Battle::new(
            5,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                // Goal (4,1) empty; foe parked elsewhere.
                u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            ],
            open_map(5, 3),
        );
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert_eq!(b.ground_step((0, 1), (4, 1), 1), Some((1, 1)));
    }

    #[test]
    fn diagonal_allowed_without_orthogonal_clearance() {
        // Both orthogonal cells beside the diagonal edge are blocked; baseline
        // does not require them open, so (0,1)→(1,0) stays a legal edge.
        let w = 3;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[cell(w, 0, 0)] = true;
        blocked[cell(w, 1, 1)] = true;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 2),
            ],
            blocked,
        );
        let from = b.cell_index(0, 1).unwrap();
        let to = b.cell_index(1, 0).unwrap();
        assert!(b.ground_edge_ok(from, to, 0, 1));
        assert_eq!(b.ground_step((0, 1), (2, 0), 1), Some((1, 0)));
    }

    #[test]
    fn detour_around_wall_and_out_of_bounds_none() {
        let w = 5;
        let h = 3;
        let mut blocked = open_map(w, h);
        for y in 0..h {
            blocked[cell(w, 2, y)] = true;
        }
        // Leave a gap at (2,2) so a south detour exists.
        blocked[cell(w, 2, 2)] = false;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                // Goal (4,1) empty.
                u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
            ],
            blocked,
        );
        let step = b.ground_step((0, 1), (4, 1), 1).expect("detour");
        assert_ne!(step.0, 2);
        assert!(b.ground_step((0, 1), (99, 99), 1).is_none());
        assert!(b.ground_step((-1, 0), (1, 0), 1).is_none());
    }

    #[test]
    fn sealed_pocket_returns_none_near_and_far() {
        let mut blocked = open_map(6, 3);
        for y in 0..3 {
            blocked[cell(6, 2, y)] = true;
        }
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                // Goal (5,1) empty; Idle → strict unreachable.
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
            ],
            blocked,
        );
        assert!(b.ground_step((0, 1), (5, 1), 1).is_none());

        let mut far = open_map(40, 40);
        for y in 0..40 {
            far[cell(40, 20, y)] = true;
        }
        let mut b = Battle::new(
            40,
            40,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 20),
                u(2, SIDE_ENEMY, KIND_TANK, 38, 19),
            ],
            far,
        );
        assert!(b.ground_step((1, 20), (38, 20), 1).is_none());
    }

    #[test]
    fn move_order_best_effort_advances_to_far_wall() {
        let mut blocked = open_map(8, 1);
        blocked[3] = true;
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                // Goal (6,0) empty and beyond the wall.
                u(2, SIDE_ENEMY, KIND_TANK, 7, 0),
            ],
            blocked,
        );
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Move { x: 6, y: 0 };
        assert_eq!(b.ground_step((0, 0), (6, 0), 1), Some((1, 0)));

        // Already at the closest reachable cell → no further progress.
        b.agents[i].order = Order::Move { x: 6, y: 0 };
        assert!(b.ground_step((2, 0), (6, 0), 1).is_none());

        // Non-Move stays strict: sealed far goal → None even from the origin.
        b.agents[i].order = Order::Idle;
        assert!(b.ground_step((0, 0), (6, 0), 1).is_none());
    }

    #[test]
    fn repeated_calls_are_deterministic() {
        let mut blocked = open_map(7, 5);
        blocked[cell(7, 3, 2)] = true;
        blocked[cell(7, 3, 1)] = true;
        let mut b = Battle::new(
            7,
            5,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 2),
                // Goal (5,2) empty.
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
            ],
            blocked,
        );
        let a = b.ground_step((1, 2), (5, 2), 1);
        let c = b.ground_step((1, 2), (5, 2), 1);
        assert_eq!(a, c);
        let step = a.expect("reachable detour");
        let dx = (step.0 - 1).abs();
        let dy = (step.1 - 2).abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
    }

    #[test]
    fn move_h_adds_turn_only_on_heading_change() {
        let east = (1, 0);
        let south = (0, 1);
        let h_goal = 5_000;
        // Straight continuation: no TURN_H.
        assert_eq!(super::move_h(h_goal, Some(east), east), h_goal);
        // Heading change: +TURN_H on h only.
        assert_eq!(
            super::move_h(h_goal, Some(east), south),
            h_goal + super::TURN_H
        );
        // No parent travel (start expansion): never turn-penalize.
        assert_eq!(super::move_h(h_goal, None, south), h_goal);
    }

    #[test]
    fn best_effort_prefers_lower_h_including_turn() {
        // Smaller raw octile with a turn vs larger raw octile continuing straight:
        // bare order prefers the turn; move_h reverses it when the gap is < TURN_H.
        let east = (1, 0);
        let south = (0, 1);
        let raw_turn = super::octile_h(0, 0, 7, 0);
        let raw_straight = super::octile_h(0, 0, 5, 5);
        assert!(
            raw_turn < raw_straight,
            "raw octile alone ranks the turned cell better"
        );
        let h_turn = super::move_h(raw_turn, Some(east), south);
        let h_straight = super::move_h(raw_straight, Some(east), east);
        assert_eq!(h_turn, raw_turn + super::TURN_H);
        assert_eq!(h_straight, raw_straight);
        assert!(
            h_straight < h_turn,
            "straight ranks better once turn is in h"
        );
    }

    #[test]
    fn open_tie_break_keeps_min_f_then_g_then_cell() {
        // Equal f and g: lower cell index wins (max-heap reverses Ord).
        let a = super::Open {
            f: 10,
            g: 4,
            cell: 7,
        };
        let b = super::Open {
            f: 10,
            g: 4,
            cell: 3,
        };
        assert!(b > a, "lower cell pops first when f and g tie");
        let c = super::Open {
            f: 10,
            g: 3,
            cell: 9,
        };
        assert!(c > a, "lower g pops first when f ties");
        let d = super::Open {
            f: 9,
            g: 99,
            cell: 99,
        };
        assert!(d > a, "lower f pops first");
    }

    #[test]
    fn parent_travel_matches_coords_on_width_one_and_edges() {
        // width=1: only N/S neighbours; index math must match cell_xy split.
        assert_eq!(super::parent_travel(-1, 0, 2, 1), None);
        assert_eq!(super::parent_travel(0, 0, 1, 1), Some((0, 1)));
        assert_eq!(super::parent_travel(2, 0, 1, 1), Some((0, -1)));
        // width=2 edge: SW from (1,0)→(0,1) shares delta +1 with E elsewhere.
        assert_eq!(super::parent_travel(1, 0, 1, 2), Some((-1, 1)));
        assert_eq!(super::parent_travel(0, 1, 0, 2), Some((1, 0)));
    }

    #[test]
    fn near_path_block_forces_stable_detour_step() {
        let w = 6;
        let h = 3;
        let mut blocked = open_map(w, h);
        blocked[cell(w, 2, 1)] = true;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 5, 0),
            ],
            blocked,
        );
        let first = b.ground_step((0, 1), (5, 1), 1).expect("detour");
        assert_ne!(first, (2, 1));
        let again = b.ground_step((0, 1), (5, 1), 1);
        assert_eq!(again, Some(first));
        let dx = first.0.abs();
        let dy = (first.1 - 1).abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
    }

    #[test]
    fn playable_gate_blocks_ordinary_route_script_clears() {
        let w = 5;
        let h = 2;
        let mut mask = vec![true; (w * h) as usize];
        mask[cell(w, 2, 0)] = false;
        mask[cell(w, 2, 1)] = false;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 1),
            ],
            open_map(w, h),
        );
        assert!(b.set_playable(mask));
        // Gated ordinary path cannot cross the unplayable column.
        let gated = b.with_path_playable_gate(true, |b| b.ground_step((0, 0), (4, 0), 1));
        assert!(gated.is_none());
        // Script / ungated path may leave the mask.
        let open = b.with_path_playable_gate(false, |b| b.ground_step((0, 0), (4, 0), 1));
        assert_eq!(open, Some((1, 0)));
    }

    #[test]
    fn illegal_cells_and_width_one_corridor() {
        // Height-1 empty corridor: no foe on the goal (manual ground_step).
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 1),
        );
        assert!(b.ground_step((0, 0), (-1, 0), 1).is_none());
        assert!(b.ground_step((0, 0), (0, 1), 1).is_none());
        assert!(b.ground_step((99, 0), (3, 0), 1).is_none());
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));

        // Goal occupied by enemy → reject (strict occupancy).
        let mut occupied = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open_map(4, 1),
        );
        assert!(occupied.ground_step((0, 0), (3, 0), 1).is_none());

        // Blocked height-1: Idle strict None; Move best-effort first step.
        let mut blocked = open_map(5, 1);
        blocked[2] = true;
        let mut sealed = Battle::new(5, 1, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)], blocked);
        assert!(sealed.ground_step((0, 0), (4, 0), 1).is_none());
        let i = sealed.index_of(1).unwrap();
        sealed.agents[i].order = Order::Move { x: 4, y: 0 };
        assert_eq!(sealed.ground_step((0, 0), (4, 0), 1), Some((1, 0)));

        // Width-1 height-5 vertical corridor with mid block.
        let mut vblocked = open_map(1, 5);
        vblocked[cell(1, 0, 2)] = true;
        let mut vertical =
            Battle::new(1, 5, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)], vblocked);
        assert!(vertical.ground_step((0, 0), (0, 4), 1).is_none());
        let vi = vertical.index_of(1).unwrap();
        vertical.agents[vi].order = Order::Move { x: 0, y: 4 };
        assert_eq!(vertical.ground_step((0, 0), (0, 4), 1), Some((0, 1)));
    }

    #[test]
    fn terrain_passable_coord_and_index_agree() {
        let mut blocked = open_map(3, 2);
        blocked[cell(3, 1, 0)] = true;
        let b = Battle::new(
            3,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
            ],
            blocked,
        );
        assert!(!b.terrain_passable(-1, 0, 0));
        assert!(!b.terrain_passable(1, 0, 0));
        let i = b.cell_index(1, 0).unwrap();
        assert!(!b.terrain_passable_at(i, 0));
        let open_i = b.cell_index(0, 1).unwrap();
        assert!(b.terrain_passable(0, 1, 0));
        assert!(b.terrain_passable_at(open_i, 0));
    }

    #[test]
    fn bridge_deck_blocks_unequal_height_and_allows_equal() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut b = Battle::new(
            3,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(3, 1),
        );
        let mut g = Grid::default();
        g.resize(3, 1);
        assert!(g.set_bridge(0, 0, BridgeDeck::High, 4, Some(LandKind::Clear)));
        assert!(g.set_bridge(1, 0, BridgeDeck::High, 4, Some(LandKind::Clear)));
        assert!(g.set_bridge(2, 0, BridgeDeck::High, 4, Some(LandKind::Clear)));
        assert!(b.bind_terrain(g));
        assert!(b.set_unit_on_bridge(1, true));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        // Unequal deck elev: seal the middle link.
        b.terrain_grid_mut().unwrap().cells_mut()[1].bridge_elev = 6;
        assert!(b.ground_step((0, 0), (2, 0), 1).is_none());
    }

    #[test]
    fn wall_blocks_until_crushed_or_destroyed() {
        use crate::map::terrain::Grid;
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 1),
        );
        let mut g = Grid::default();
        g.resize(4, 1);
        assert!(b.bind_terrain(g));
        assert!(b.set_terrain_wall(1, 0, 50));
        // Foot cannot cross the wall.
        assert!(b.ground_step((0, 0), (3, 0), 1).is_none());
        b.set_crush_walls(true);
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
        b.set_crush_walls(false);
        assert!(b.damage_terrain_wall(1, 0, 50));
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
    }

    #[test]
    fn infantry_sub_cell_soft_occupancy_allows_other_slot() {
        use crate::map::terrain::Grid;
        let mut b = Battle::new(
            3,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            ],
            open_map(3, 1),
        );
        let mut g = Grid::default();
        g.resize(3, 1);
        assert!(b.bind_terrain(g));
        assert!(b.set_unit_sub_cell(1, 2));
        assert!(b.set_unit_sub_cell(2, 4));
        assert!(b.occupy_sub_cell(1, 0, 4, 2));
        // Peer on sub 4 must not seal sub 2 for unit 1; goal (2,0) stays empty.
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        // Same sub-cell: hard block on the only corridor cell.
        assert!(b.release_sub_cell(1, 0, 4, 2));
        assert!(b.occupy_sub_cell(1, 0, 2, 2));
        assert!(b.set_unit_sub_cell(2, 2));
        b.rebuild_occupancy();
        assert!(b.ground_step((0, 0), (2, 0), 1).is_none());
    }

    #[test]
    fn water_islands_split_foot_and_bridge_reconnects() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        use super::super::MOBILITY_AMPHIBIOUS;
        let mut b = Battle::new(
            3,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(3, 1),
        );
        let mut g = Grid::default();
        g.resize(3, 1);
        g.cells_mut()[0].land = LandKind::Clear;
        g.cells_mut()[1].land = LandKind::Water;
        g.cells_mut()[2].land = LandKind::Clear;
        assert!(b.bind_terrain(g));
        assert!(!b.same_island(0, 0, false, 2, 0, false, 1));
        assert!(b.ground_step((0, 0), (2, 0), 1).is_none());
        // Amphibious joins shores through water without a bridge.
        assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
        assert!(b.same_island(0, 0, false, 2, 0, false, 1));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        assert!(b.set_mobility(1, 0)); // land foot again
        assert!(b.set_terrain_bridge(1, 0, BridgeDeck::Low, 0, Some(LandKind::Road)));
        assert!(b.same_island(0, 0, false, 2, 0, false, 1));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        assert!(b.last_path_on_bridge());
    }

    #[test]
    fn weighted_path_prefers_road_over_rough() {
        use crate::map::terrain::{Grid, LandKind};
        // Corridor: start -- rough -- goal on top row; road on bottom.
        //  S R G
        //  . . .
        // Wheel ×2 rough makes (0,0)→(1,0)→(2,0) cost 3000; paved diagonal
        // (0,0)→(1,1)→(2,0) costs 2828. Min weighted cost takes the legal
        // diagonal and never steps onto the slow cell first.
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
        g.cells_mut()[1].land = LandKind::Rough; // (1,0)
        assert!(b.bind_terrain(g));
        let step = b.ground_step((0, 0), (2, 0), 1).expect("path");
        assert_ne!(step, (1, 0), "must not step onto double-cost rough first");
        let dx = step.0.abs();
        let dy = step.1.abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1, "first step must be an 8-neighbour");
        assert_eq!(
            step,
            (1, 1),
            "min weighted cost uses the paved diagonal, not a cardinal-only south"
        );
        // Arrival cell is Road (index 1+3 = (1,1)).
        assert_eq!(
            b.terrain_grid().unwrap().get(step.0, step.1).unwrap().land,
            LandKind::Road
        );
    }

    #[test]
    fn terrain_open_diagonal_clear_line_first_step() {
        use crate::map::terrain::{Grid, LandKind};
        // Uniform Road: pure diagonal short-circuit must survive bind_terrain
        // (no D1 cardinal-only gate) and return the first diagonal cell.
        let mut b = Battle::new(
            5,
            5,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(5, 5),
        );
        let mut g = Grid::default();
        g.resize(5, 5);
        for c in g.cells_mut() {
            c.land = LandKind::Road;
        }
        assert!(b.bind_terrain(g));
        assert_eq!(b.ground_step((0, 0), (4, 4), 1), Some((1, 1)));
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
        // Mixed heading (not pure diagonal / cardinal) still reaches via A*.
        let mixed = b.ground_step((0, 0), (3, 1), 1).expect("mixed");
        let dx = mixed.0.abs();
        let dy = mixed.1.abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
    }

    #[test]
    fn high_bridge_lower_layer_soft_and_collapse_drops() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            ],
            open_map(2, 1),
        );
        let mut g = Grid::default();
        g.resize(2, 1);
        assert!(g.set_bridge(0, 0, BridgeDeck::High, 4, Some(LandKind::Clear)));
        assert!(g.set_bridge(1, 0, BridgeDeck::High, 4, Some(LandKind::Clear)));
        assert!(b.bind_terrain(g));
        assert!(b.set_unit_on_bridge(1, true));
        // Peer on ground under high bridge must not seal the deck for unit 1.
        b.rebuild_occupancy();
        assert_eq!(b.ground_step((0, 0), (1, 0), 1), Some((1, 0)));
        assert!(b.last_path_on_bridge());
        // Collapse: deck unit drops to lower layer when ground is clear.
        assert!(b.field_add_bridge(0, 0, 24, 100)); // high concrete
        assert!(b.field_destroy_bridge_at(0, 0));
        assert!(!b.unit_on_bridge(1));
    }

    #[test]
    fn terrain_edit_invalidates_flow_generation() {
        use crate::map::terrain::Grid;
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open_map(4, 1),
        );
        let mut g = Grid::default();
        g.resize(4, 1);
        assert!(b.bind_terrain(g));
        let warm = b.field_step((0, 0), (2, 0), 1);
        assert!(warm.is_some());
        assert!(b.flow.ready);
        assert!(b.set_terrain_wall(1, 0, 40));
        assert!(!b.flow.ready, "wall edit must invalidate flow");
    }

    #[test]
    fn sealed_goal_large_map_skips_full_astar_flood() {
        // 64×64: tiny terrain pocket (3×3 room) — reverse probe seals, skips A*.
        let w = 64;
        let h = 64;
        let mut blocked = open_map(w, h);
        // Room at top-right: open (61..63, 0..2); wall ring seals it from the west.
        for x in 60..64 {
            blocked[cell(w, x, 3)] = true;
        }
        for y in 0..3 {
            blocked[cell(w, 60, y)] = true;
        }
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 32),
                u(2, SIDE_ENEMY, KIND_TANK, 62, 1),
            ],
            blocked,
        );
        assert!(b.cell_count() >= 4096);
        // Goal (62,1) inside the sealed room; foe parked off the goal cell.
        b.units[1].x = 62;
        b.units[1].y = 0;
        b.rebuild_occupancy();
        assert!(b.ground_step((1, 32), (62, 1), 1).is_none());
        let stamp = b.bfs_stamp;
        let covered = b.bfs_seen.iter().filter(|&&m| m == stamp).count();
        assert!(
            covered <= 64,
            "sealed reverse probe must early-exit without flooding, covered={covered}"
        );
        assert!(covered >= 1, "goal pocket must keep a stamp mark");
    }

    #[test]
    fn sealed_goal_large_map_move_improves_without_flood() {
        let w = 64;
        let h = 64;
        let mut blocked = open_map(w, h);
        for x in 60..64 {
            blocked[cell(w, x, 3)] = true;
        }
        for y in 0..3 {
            blocked[cell(w, 60, y)] = true;
        }
        let mut b = Battle::new(
            w,
            h,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 32)],
            blocked,
        );
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Move { x: 62, y: 1 };
        let step = b.ground_step((1, 32), (62, 1), 1).expect("improve");
        let h0 = super::octile_h(1, 32, 62, 1);
        let h1 = super::octile_h(step.0, step.1, 62, 1);
        assert!(h1 < h0, "Move best-effort must cut octile toward the sealed goal");
        let dx = (step.0 - 1).abs();
        let dy = (step.1 - 32).abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
        let stamp = b.bfs_stamp;
        let covered = b.bfs_seen.iter().filter(|&&m| m == stamp).count();
        assert!(
            covered <= 64,
            "improve path must not run full A*, covered={covered}"
        );
    }

    #[test]
    fn sealed_probe_narrow_door_still_finds_shortest_first_step() {
        // Large map with a one-cell door into a room: must not false-seal.
        let w = 64;
        let h = 64;
        let mut blocked = open_map(w, h);
        for x in 60..64 {
            blocked[cell(w, x, 3)] = true;
        }
        for y in 0..3 {
            blocked[cell(w, 60, y)] = true;
        }
        blocked[cell(w, 60, 1)] = false; // door on the west wall
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 62, 0),
            ],
            blocked,
        );
        let step = b.ground_step((1, 1), (62, 1), 1).expect("door path");
        let dx = (step.0 - 1).abs();
        let dy = (step.1 - 1).abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
        assert!(step.0 >= 1, "first step advances toward the door");
        let again = b.ground_step((1, 1), (62, 1), 1);
        assert_eq!(again, Some(step), "reachable path stays deterministic");
    }

    #[test]
    fn dual_terrain_occupied_goal_rejects_without_flood() {
        use crate::map::terrain::Grid;
        let w = 64;
        let h = 64;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 32),
                u(2, SIDE_ENEMY, KIND_TANK, 50, 32),
            ],
            open_map(w, h),
        );
        let mut g = Grid::default();
        g.resize(w as u16, h as u16);
        assert!(b.bind_terrain(g));
        let stamp_before = b.ground_path.stamp;
        // Occupied goal: standable gate rejects before probe/A* (dual previously flooded).
        assert!(b.ground_step((1, 32), (50, 32), 1).is_none());
        assert_eq!(
            b.ground_path.stamp, stamp_before,
            "occupied goal must not begin a dual A* / sealed stamp"
        );
        assert!(
            b.ground_path.heap.is_empty(),
            "occupied goal must not push open-set nodes"
        );
    }

    #[test]
    fn crowded_formation_seal_on_large_map_is_strict_none() {
        // Goal cell empty but ringed by stationary peers — reverse probe seals.
        let w = 64;
        let h = 64;
        let mut units = vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 32)];
        // Seal (63,32) with NESW peers (goal itself empty).
        units.push(u(10, SIDE_ENEMY, KIND_INFANTRY, 62, 32));
        units.push(u(11, SIDE_ENEMY, KIND_INFANTRY, 63, 31));
        units.push(u(12, SIDE_ENEMY, KIND_INFANTRY, 63, 33));
        // Diagonals also filled so 8-neighbour reverse cannot escape the pocket.
        units.push(u(13, SIDE_ENEMY, KIND_INFANTRY, 62, 31));
        units.push(u(14, SIDE_ENEMY, KIND_INFANTRY, 62, 33));
        let mut b = Battle::new(w, h, units, open_map(w, h));
        assert!(b.ground_step((0, 32), (63, 32), 1).is_none());
        let stamp = b.bfs_stamp;
        let covered = b.bfs_seen.iter().filter(|&&m| m == stamp).count();
        assert!(
            covered <= 64,
            "formation seal must not flood the map, covered={covered}"
        );
    }

    #[test]
    fn single_layer_peer_block_still_detours_with_cell_facts() {
        // Legacy single-layer: dynamic occupancy must remain visible after a
        // prior search filled neighbour facts on the open corridor.
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
            ],
            open_map(w, h),
        );
        assert_eq!(b.ground_step((0, 1), (4, 1), 1), Some((1, 1)));
        // Seal the first step cell; next search must not reuse the open fact.
        assert!(b.reinforce_exact(
            u(3, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            super::MOBILITY_LAND,
        ));
        let step = b.ground_step((0, 1), (4, 1), 1).expect("detour");
        assert_ne!(step, (1, 1));
        let dx = step.0.abs();
        let dy = (step.1 - 1).abs();
        assert!(dx.max(dy) == 1 && dx + dy >= 1);
    }

    #[test]
    fn bridge_path_survives_repeated_fact_searches() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 1),
        );
        let mut g = Grid::default();
        g.resize(4, 1);
        for x in 0..4 {
            assert!(g.set_bridge(x, 0, BridgeDeck::High, 4, Some(LandKind::Clear)));
        }
        assert!(b.bind_terrain(g));
        assert!(b.set_unit_on_bridge(1, true));
        let first = b.ground_step((0, 0), (3, 0), 1);
        assert_eq!(first, Some((1, 0)));
        assert!(b.last_path_on_bridge());
        // Same corridor again: fact table regenerates, decision unchanged.
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), first);
        assert!(b.last_path_on_bridge());
        // Collapse middle deck → sealed across the gap.
        assert!(b.destroy_terrain_bridge(1, 0));
        assert!(b.ground_step((0, 0), (3, 0), 1).is_none());
    }

    #[test]
    fn road_seal_and_wall_edit_drop_stale_speed_facts() {
        use crate::map::terrain::{Grid, LandKind};
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
            open_map(4, 1),
        );
        let mut g = Grid::default();
        g.resize(4, 1);
        for c in g.cells_mut() {
            c.land = LandKind::Road;
        }
        assert!(b.bind_terrain(g));
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
        // Wall on the corridor: Foot/Wheel without crush cannot cross.
        assert!(b.set_terrain_wall(1, 0, 40));
        assert!(b.ground_step((0, 0), (3, 0), 1).is_none());
        // Crush opens the same cell; speed/standable facts must refresh.
        b.set_crush_walls(true);
        assert_eq!(b.ground_step((0, 0), (3, 0), 1), Some((1, 0)));
        b.set_crush_walls(false);
        assert!(b.damage_terrain_wall(1, 0, 40));
        // Rough replaces Road: clear-line must refuse and A* may still step east
        // when no faster paved detour exists on a 1-row map.
        b.terrain_grid_mut().unwrap().cells_mut()[1].land = LandKind::Rough;
        b.invalidate_path_caches();
        let step = b.ground_step((0, 0), (3, 0), 1).expect("rough corridor");
        assert_eq!(step, (1, 0));
        // Fact hit equals probe: Wheel rough speed 500 → orth cost 2000.
        let mover = b.ground_mover_facts(1, 0);
        b.ground_path.begin_facts(b.cell_count(), true);
        let cell = b.cell_index(1, 0).unwrap();
        let (ok, speed) = b.ground_fact_get(cell, false, &mover);
        assert!(ok);
        assert_eq!(speed, 500);
        assert_eq!(super::edge_cost_from_speed(1000, speed), 2000);
        let again = b.ground_fact_get(cell, false, &mover);
        assert_eq!(again, (ok, speed));
    }

    #[test]
    fn edge_cost_from_speed_matches_weighted_ceil() {
        assert_eq!(super::edge_cost_from_speed(1000, 0), 0);
        assert_eq!(super::edge_cost_from_speed(1000, 1000), 1000);
        assert_eq!(super::edge_cost_from_speed(1000, 500), 2000);
        assert_eq!(super::edge_cost_from_speed(1414, 500), 2828);
        assert_eq!(super::edge_cost_from_speed(1000, 700), 1429);
    }
}
