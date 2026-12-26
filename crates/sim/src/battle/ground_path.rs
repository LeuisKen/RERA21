//! Deterministic 8-neighbour ground path first-step for scaled movers.
//! Every step pays the destination terrain cost plus a small compass bias.
//! The estimate uses the remaining Euclidean distance. Straight / pure-diagonal runs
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
//! across searches. Ordinary vehicles may reuse up to 32 cells of a costly
//! completed detour. Each requested stride is checked against live occupancy.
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

mod corridor;
mod detour;
mod edit;
pub use edit::{CellEdit, TerrainEdit};
mod idle;
mod regions;
mod smoothing;
use super::Order;
use super::{
    Battle, KIND_INFANTRY, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER,
};
use crate::map::occupancy::TileMap;
use crate::map::terrain::{
    BridgeDeck, CellLevel, EdgeLink, Grid as TerrainGrid, IslandBank, IslandKey, LandKind,
    SpeedClass, WallPass, pack_deck, unpack_deck,
};
use alloc::collections::{BTreeMap, BinaryHeap};
use alloc::vec::Vec;
use core::cmp::Reverse;

/// One full-speed cell, in thousandths. Travel duration is computed separately.
const CELL_COST: u32 = 1000;
/// Medium+ maps: reverse sealed probe before a full A* flood.
const SEALED_MAP_CELLS: usize = 4096;
/// Max walkable nodes in a reverse sealed probe (exhaust → proven sealed).
const SEALED_PROBE_BUDGET: u32 = 64;

/// Per-search mover facts so neighbour expand never re-resolves id → unit/mode.
#[derive(Clone, Copy)]
pub(super) struct MoverFacts {
    id: u32,
    mode: u8,
    pub(super) speed: SpeedClass,
    pub(super) infantry: bool,
    pub(super) crush_walls: WallPass,
    sub: Option<u8>,
    walker_side: Option<u8>,
    /// One-based occupancy mark, valid only for the current entry search.
    facility: u32,
}

/// N,E,S,W then NE,SE,SW,NW. The one-based rank is the direction bias.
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
    pub(super) terrain: Option<TerrainGrid>,
    /// Dynamic ground/air marks + infantry sub-cell slots (optional).
    tiles: TileMap,
    /// Per-unit preferred infantry sub-cell (id → 0..=4). Sparse parallel vecs.
    sub_ids: Vec<u32>,
    sub_vals: Vec<u8>,
    /// Explicit map-wide override. Per-unit abilities never write this flag.
    crush_walls: bool,
    /// Per-speed-class island planes (Foot / Amphibious / … share no single buffer).
    islands: IslandBank,
    regions: regions::SurfaceRegions,
    /// Deck flag of the last successful [`Battle::ground_step`] arrival.
    last_arrive_bridge: bool,
    /// Second cell of a legal ground bend from the latest search, if any.
    following: Option<(i32, i32)>,
    /// The second route cell on the lower surface, including straight legs.
    pub(super) next_floor: Option<(i32, i32)>,
    /// Only movers with a retained path pay for a cell queue.
    routes: BTreeMap<u32, corridor::RetainedRoute>,
    /// Bounded prefixes from expensive, successful ground vehicle searches.
    detours: BTreeMap<u32, detour::Plan>,
    sectors: corridor::SectorChain,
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
    pub(super) fn discard_route(&mut self, id: u32) {
        self.routes.remove(&id);
        self.detours.remove(&id);
    }

    pub(super) fn discard_detour(&mut self, id: u32) {
        self.detours.remove(&id);
    }

    fn invalidate_caches(&mut self) {
        self.following = None;
        self.next_floor = None;
        self.routes.clear();
        self.detours.clear();
        self.islands.invalidate();
        self.regions.clear();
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
        let nodes = if dual { cells.saturating_mul(2) } else { cells };
        self.ensure_facts(nodes);
        self.fact_gen = self.fact_gen.wrapping_add(1);
        if self.fact_gen == 0 {
            self.fact_stamp.fill(0);
            self.fact_gen = 1;
        }
    }
}

/// Lexicographic min-(f, g, cell). A single unsigned comparison keeps heap
/// sifts cheap in a crowd. Keep all 32 bits of each field, including deck.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
struct Open(Reverse<u128>);

impl Open {
    fn new(f: u32, g: u32, cell: u32) -> Self {
        Self(Reverse(
            (u128::from(f) << 64) | (u128::from(g) << 32) | u128::from(cell),
        ))
    }

    fn cost_and_node(self) -> (u32, usize) {
        let Self(Reverse(key)) = self;
        ((key >> 32) as u32, key as u32 as usize)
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
            self.ground_path.tiles.resize(grid.width(), grid.height());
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
        self.deck_traffic.clear();
        for a in &mut self.agents {
            a.motion.flags &= !super::FLAG_ON_BRIDGE;
        }
        self.occ_dirty = true;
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

    /// Island of the ground below an object, in the plane that the last
    /// [`Self::island_id`] call selected.
    pub(super) fn selected_island(&self, i: usize) -> Option<u16> {
        let width = self.ground_path.terrain.as_ref()?.width();
        let [x, y, _] = self.object_center_256(i);
        TerrainGrid::island_at(
            self.ground_path.islands.active(),
            width,
            (x + 128).div_euclid(256),
            (y + 128).div_euclid(256),
            self.agents[i].motion.flags & super::FLAG_ON_BRIDGE != 0,
        )
    }

    /// Whether two deck nodes share a passability island for `id`'s speed class.
    pub fn same_island(&mut self, a: CellLevel, b: CellLevel, id: u32) -> bool {
        match (
            self.island_id(a.x, a.y, a.bridge, id),
            self.island_id(b.x, b.y, b.bridge, id),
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

    /// Test one admitted ground edge. Two sloped cells can share a floor
    /// even when their base levels differ. A low span replaces that floor.
    fn drive_floor_joins(&self, from: usize, to: usize, (dx, dy): (i32, i32)) -> bool {
        let Some(grid) = self.terrain_grid() else {
            return self.ground_levels.get(from) == self.ground_levels.get(to);
        };
        let a = &grid.cells()[from];
        let b = &grid.cells()[to];
        if a.bridge == BridgeDeck::Low || b.bridge == BridgeDeck::Low {
            return false;
        }
        if a.ramp == 0 && b.ramp == 0 {
            return a.z == b.z;
        }
        // Adjacent TMP floors meet at one corner for a diagonal step or
        // along an edge for an axial one. The positive boundary clamps to
        // +127, so integer samples on opposite sides can differ by one.
        let (x, y) = (128 * dx, 128 * dy);
        let joins = |u, v| {
            a.surface_z(false, x + u, y + v)
                .abs_diff(b.surface_z(false, -x + u, -y + v))
                <= 1
        };
        joins(0, 0) && ((dx != 0 && dy != 0) || (joins(-y, x) && joins(y, -x)))
    }

    /// Recheck the committed exit against live occupancy and terrain,
    /// bypassing the previous search's per-cell facts.
    pub(super) fn ground_drive_edge_open(&self, ui: usize, to: (i32, i32)) -> bool {
        let Some(u) = self.units.get(ui) else {
            return false;
        };
        if u.hp <= 0
            || !(self.is_ground_drive(ui) || self.is_ship_drive(ui))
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
        self.drive_floor_joins(from, dest, (to.0 - u.x, to.1 - u.y))
            && self.ground_edge_arrive(
                from,
                dest,
                false,
                &self.ground_mover_facts(u.id, a.mobility),
            ) == Some(false)
    }

    /// Borrow the bound terrain grid, if any.
    pub fn terrain_grid(&self) -> Option<&TerrainGrid> {
        self.ground_path.terrain.as_ref()
    }

    /// Edit bound terrain without exposing untracked writes to the backing slice.
    pub fn terrain_grid_mut(&mut self) -> Option<TerrainEdit<'_>> {
        self.ground_path.terrain.as_ref()?;
        Some(TerrainEdit(self))
    }

    /// Place / refresh a wall cell via the bound terrain grid.
    pub fn set_terrain_wall(&mut self, x: i32, y: i32, hp: u16) -> bool {
        self.set_terrain_wall_with_crushability(x, y, hp, false)
    }

    pub(in crate::battle) fn set_terrain_wall_with_crushability(
        &mut self,
        x: i32,
        y: i32,
        hp: u16,
        crushable: bool,
    ) -> bool {
        let Some(grid) = self.ground_path.terrain.as_mut() else {
            return false;
        };
        if !grid.set_wall_with_crushability(x, y, hp, crushable) {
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
            self.remove_destroyed_wall(x, y);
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

    #[inline]
    fn wall_power(&self, ui: usize) -> WallPass {
        let profile = self.unit_crush_profile(ui);
        if !profile.crusher && !profile.omni_crusher {
            WallPass::Blocked
        } else if profile.crush_walls {
            WallPass::All
        } else {
            WallPass::Crushable
        }
    }

    /// Ordinary crushers share the blocked profile until a soft wall exists.
    #[inline]
    pub(in crate::battle) fn path_wall_pass(&self, ui: Option<usize>) -> WallPass {
        if self.crush_walls() {
            return WallPass::All;
        }
        let Some(i) = ui else {
            return WallPass::Blocked;
        };
        if self.agents[i].motion.flags & super::FLAG_CRUSH_WALLS == 0
            && !self
                .terrain_grid()
                .is_some_and(TerrainGrid::has_crushable_walls)
        {
            return WallPass::Blocked;
        }
        self.wall_power(i)
    }

    /// Contact checks use the vehicle's actual ability. The path override
    /// never grants a destructive action. The caller resolves the deck.
    #[inline]
    pub(in crate::battle) fn can_crush_wall_at(&self, ui: usize, x: i32, y: i32) -> bool {
        self.terrain_grid()
            .and_then(|grid| grid.get(x, y))
            .is_some_and(|cell| cell.wall && cell.wall_hp != 0 && self.wall_power(ui).permits(cell))
    }

    /// Prepare connectivity for this unit's speed and wall-breaking capability.
    /// Other units retain their own traversal rules regardless of query order.
    pub fn sync_crush_path(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let facts = self.ground_mover_at(id, self.agents[i].mobility, Some(i));
        let _ = self.ensure_islands(&facts);
        true
    }

    /// Change a stationary unit's layer and occupancy together.
    pub fn set_unit_on_bridge(&mut self, id: u32, on_bridge: bool) -> bool {
        self.place_on_bridge(id, on_bridge)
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
        if self
            .terrain_grid()
            .is_some_and(|g| !g.sub_cell_free_of_terrain(x, y, sub))
        {
            return false;
        }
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
        self.ground_route_step(start, goal, id, 0)
    }

    pub(super) fn facility_step(&mut self, ui: usize, target: u32) -> (Option<(i32, i32)>, bool) {
        let Some(ti) = self.index_of(target) else {
            return (None, false);
        };
        let u = self.units[ui];
        let t = self.units[ti];
        if t.hp <= 0 || t.side != u.side || self.on_shelter_footprint(ui, ti) {
            return (None, false);
        }
        let step = self.ground_route_step((u.x, u.y), self.entry_goal(ti), u.id, ti as u32 + 1);
        let entering = step.is_some_and(|(x, y)| self.cell_on_shelter(ti, x, y));
        (step, entering)
    }

    fn ground_route_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
        facility: u32,
    ) -> Option<(i32, i32)> {
        self.ground_path.following = None;
        self.ground_path.next_floor = None;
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
        let mut mover = self.ground_mover_at(id, mode, ui);
        mover.facility = facility;
        let dual = self.ground_path.terrain.is_some();
        // One fact generation per ground_step: neighbour standability / land speed
        // fill once per cell/deck; never carried into the next search.
        self.ground_path.begin_facts(self.cell_count(), dual);
        let best_effort = ui.is_some_and(|i| matches!(self.agents[i].order, Order::Move { .. }));
        let retain = ui.is_some_and(|i| {
            let drive = self.is_ground_drive(i) && self.is_ship_drive(i);
            let foot = self.is_walking_infantry(i)
                && self.agents[i].maneuver == super::maneuvers::Maneuver::WalkMove;
            (drive || foot || facility != 0)
                && (self.units[i].x, self.units[i].y) == start
                && matches!(self.agents[i].order, Order::Move { x, y } if (x, y) == goal)
        });
        if retain && let Some(step) = self.retained_ground_step(start, goal, &mover) {
            return Some(step);
        }
        if dual
            && facility == 0
            && !retain
            && best_effort
            && !self.ground_path.detours.is_empty()
            && let Some(i) = ui
            && self.detour_move(i, start, goal)
            && let Some(step) = self.detour_step(start, goal, &mover)
        {
            return Some(step);
        }
        // Island gate: sealed opposite shore → no step (strict); Move best-effort
        // improves locally without flooding the origin island for a foreign goal.
        let mut island_sealed = false;
        if dual {
            let from_bridge = self.unit_on_bridge(id);
            let goal_bridge = self
                .move_surface(goal.0, goal.1, mode, Some(id))
                .is_some_and(|(_, deck)| deck);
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
                // A destination cell with a high span can belong to two islands.
                if a != b
                    && TerrainGrid::island_at(ids, width, goal.0, goal.1, !goal_bridge) != Some(a)
                {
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
        let corridor = if retain && !self.unit_on_bridge(id) {
            self.flat_corridor(start, goal, &mover)
        } else {
            None
        };
        self.ground_astar_step(start, goal, &mover, best_effort, corridor)
    }

    #[inline]
    fn ground_mover_facts(&self, id: u32, mode: u8) -> MoverFacts {
        self.ground_mover_at(id, mode, self.index_of(id))
    }

    pub(super) fn ground_mover_at(&self, id: u32, mode: u8, ui: Option<usize>) -> MoverFacts {
        let infantry = ui.is_some_and(|i| self.units[i].kind == KIND_INFANTRY);
        let speed = if let Some(i) = ui
            && (self.agents[i].speed_class.is_some() || self.is_ground_drive(i))
        {
            self.loco_speed_class(i)
        } else {
            match mode {
                MOBILITY_WATER => SpeedClass::Float,
                MOBILITY_AMPHIBIOUS => SpeedClass::Amphibious,
                _ if infantry => SpeedClass::Foot,
                _ => SpeedClass::Wheel,
            }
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
            crush_walls: self.path_wall_pass(ui),
            sub,
            facility: 0,
            walker_side: ui
                .filter(|&i| infantry && self.is_walking_infantry(i))
                .map(|i| self.units[i].side),
        }
    }

    /// A walker that is still in training. It crosses no walls, shares a
    /// cell with allied infantry, and owns no occupancy or preferred spot.
    pub(super) fn recruit_facts(
        &self,
        mode: u8,
        speed: Option<SpeedClass>,
        side: u8,
    ) -> MoverFacts {
        let mut mover = self.ground_mover_at(0, mode, None);
        mover.infantry = true;
        mover.walker_side = Some(side);
        mover.speed = speed.unwrap_or(match mode {
            MOBILITY_AMPHIBIOUS => SpeedClass::Amphibious,
            _ => SpeedClass::Foot,
        });
        mover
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
            // Uneven terrain speed forces A* so road detours can win.
            if speed != 1000 {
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
        let h0 = remaining_cost(start, goal);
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
            let h = remaining_cost((nx, ny), goal);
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
                        ) || !self.ground_fact_get_at(ni, (nx, ny), from_bridge, mover).0
                        {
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
        corridor: Option<corridor::Corridor>,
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

        if self.no_surface_progress(start_i, goal_i, mover, best_effort) {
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

        let h0 = remaining_cost(start, goal);
        self.ground_path
            .heap
            .push(Open::new(h0, 0, start_node as u32));

        let mut best_node = start_node;
        let mut best_h = h0;
        let mut found = false;
        let mut found_node = start_node;
        let mut expanded = 0usize;

        while let Some(open) = self.ground_path.heap.pop() {
            let (g, cur) = open.cost_and_node();
            if g != self.ground_path.g[cur] {
                continue;
            }
            let (cur_cell, cur_bridge) = if dual { unpack_deck(cur) } else { (cur, false) };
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
            expanded += 1;
            let (cx, cy) = self.cell_xy(cur_cell);
            for (direction, &(ox, oy)) in NEIGH8.iter().enumerate() {
                let nx = cx + ox;
                let ny = cy + oy;
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                if let Some(lane) = corridor {
                    // A corridor claims each cell on first discovery. The
                    // unrestricted terrain search below may relax edges.
                    let visited = if dual {
                        self.ground_path.seen[pack_deck(ni, false)] == stamp
                    } else {
                        self.bfs_seen[ni] == stamp
                    };
                    if visited || !self.in_corridor(lane, (nx, ny), ni, mover) {
                        continue;
                    }
                }
                let bias = direction as u32 + 1;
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
                            let step = terrain_cost(self.ground_path.fact_speed[node]) + bias;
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
                            let Some(ng) = g.checked_add(terrain_cost(speed) + bias) else {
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
                            (nx, ny),
                            goal,
                            &mut best_h,
                            &mut best_node,
                        );
                    }
                } else {
                    let Some(ng) = g.checked_add(CELL_COST + bias) else {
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
                        (nx, ny),
                        goal,
                        &mut best_h,
                        &mut best_node,
                    );
                }
            }
        }
        if corridor.is_some() {
            if found {
                return self.retain_ground_route(start_node, found_node, dual, mover);
            }
            // Live blockers can seal the entire corridor. Search the full
            // terrain graph before considering a best-effort destination.
            return self.ground_astar_step(start, goal, mover, best_effort, None);
        }
        if !found {
            self.label_surface(start_i, mover);
        }
        let end_node = if found {
            found_node
        } else if best_effort && best_node != start_node {
            best_node
        } else {
            return None;
        };
        // Skip cheap, direct, partial and multi-deck routes. Both thresholds
        // are admission policy only: they never truncate a running search.
        if dual
            && found
            && best_effort
            && !start_bridge
            && mover.facility == 0
            && !mover.infantry
            && expanded >= detour::MIN_EXPANDED
            && self.ground_path.g[end_node] > h0.saturating_add(detour::MIN_EXTRA_COST)
            && let Some(i) = self.index_of(mover.id)
            && self.detour_move(i, start, goal)
        {
            self.remember_detour(start_node, end_node, mover);
        }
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
        if !start_bridge
            && !step_bridge
            && !mover.infantry
            && matches!(mover.mode, MOBILITY_LAND | MOBILITY_WATER)
            && let Some(node) = second
        {
            let (exit, bridge) = if dual {
                unpack_deck(node)
            } else {
                (node, false)
            };
            if !bridge {
                self.ground_lookahead(start_i, step_cell, exit);
            }
        }
        Some(first)
    }

    /// The same wall and bend rules apply to searched and retained edges.
    fn ground_lookahead(&mut self, from: usize, step: usize, exit: usize) {
        let start = self.cell_xy(from);
        let first = self.cell_xy(step);
        let next = self.cell_xy(exit);
        self.ground_path.next_floor = Some(next);
        let a = (first.0 - start.0, first.1 - start.1);
        let b = (next.0 - first.0, next.1 - first.1);
        // Preserve the two admitted edges. A straight shortcut from start
        // to exit can cut across the rock beside a ramp.
        if a != b
            && a.0 * b.0 + a.1 * b.1 >= 0
            && self.drive_floor_joins(from, step, a)
            && self.drive_floor_joins(step, exit, b)
        {
            self.ground_path.following = Some(next);
        }
    }

    /// Admission for the selected cell uses the actual vehicle's speed class.
    /// No move out of that cell, or route to a resource, is required to appear.
    pub fn free_vehicle_cell_open(&mut self, (x, y): (i32, i32), speed: SpeedClass) -> bool {
        let Some(cell) = self.cell_index(x, y) else {
            return false;
        };
        if !self.cell_playable(x, y)
            || !self.spawn_cell_open(x, y, MOBILITY_LAND)
            || self.apron_cells.contains_key(&cell)
        {
            return false;
        }
        let mut mover = self.ground_mover_at(0, MOBILITY_LAND, None);
        mover.speed = speed;
        self.ground_cell_ok_at(cell, false, &mover)
    }

    /// Search from the building anchor, using its underlying terrain zone.
    /// Wheel admission belongs to the search, independent of final placement.
    pub fn nearby_free_vehicle_cell(
        &mut self,
        anchor: (i32, i32),
        walls: WallPass,
        reject_overlays: bool,
    ) -> Option<(i32, i32)> {
        self.ensure_occupancy();
        let wheel = self.ground_mover_at(0, MOBILITY_LAND, None);
        let mut zone = wheel;
        if walls == WallPass::All
            || (walls == WallPass::Crushable
                && self
                    .terrain_grid()
                    .is_some_and(TerrainGrid::has_crushable_walls))
        {
            zone.crush_walls = walls;
        }
        let origin = self.ensure_islands(&zone).and_then(|()| {
            let width = self.terrain_grid()?.width();
            TerrainGrid::island_at(
                self.ground_path.islands.active(),
                width,
                anchor.0,
                anchor.1,
                false,
            )
        });
        let frame = self.tick.saturating_sub(1);
        self.nearby_ground_for(anchor, &wheel, true, 1, frame, |cell, x, y| {
            // A drive-through bib is still part of a building at placement.
            if self.apron_cells.contains_key(&cell) {
                return None;
            }
            if let Some(grid) = self.terrain_grid() {
                if grid.cells()[cell].has_bridge() {
                    return None;
                }
                if let Some(id) = origin {
                    let plane = self.ground_path.islands.active();
                    if TerrainGrid::island_at(plane, grid.width(), x, y, false) != Some(id) {
                        return None;
                    }
                }
            }
            if reject_overlays
                && (self.mineral_present_at(cell)
                    || self.field.overlay_blocks_crate(x, y)
                    || self.field_has_live_crate(x, y))
            {
                return None;
            }
            Some(false)
        })
    }

    /// Legacy single-deck edge probe (tests / callers without deck state).
    #[inline]
    pub(super) fn ground_edge_ok(&self, from: usize, to: usize, mode: u8, id: u32) -> bool {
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
        let h = remaining_cost(nxy, goal);
        if h < *best_h {
            *best_h = h;
            *best_node = next_node;
        }
        let f = ng.saturating_add(h);
        self.ground_path
            .heap
            .push(Open::new(f, ng, next_node as u32));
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
    fn ground_fact_standable(&mut self, cell: usize, on_bridge: bool, mover: &MoverFacts) -> bool {
        self.ground_fact_get(cell, on_bridge, mover).0
    }

    #[inline]
    fn ground_fact_get(&mut self, cell: usize, on_bridge: bool, mover: &MoverFacts) -> (bool, u16) {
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
    pub(super) fn ground_cell_ok_at(
        &self,
        cell: usize,
        on_bridge: bool,
        mover: &MoverFacts,
    ) -> bool {
        self.ground_cell_probe(cell, self.cell_xy(cell), on_bridge, mover)
            .0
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
        // Test the physical floor only for a ground node. A bridge deck has
        // its own surface speed, independent of water and cliffs underneath.
        if on_bridge {
            if !self.deck_allowed(cell, mover.mode)
                || !self
                    .terrain_grid()
                    .is_some_and(|g| g.cells()[cell].has_bridge())
            {
                return (false, 0);
            }
        } else if !self.ground_surface_allows(cell, mover.mode, mover.speed) {
            return (false, 0);
        }
        let mut speed: u16 = 1000;
        if let Some(grid) = self.ground_path.terrain.as_ref() {
            speed = grid.passable_speed(
                x,
                y,
                mover.speed,
                mover.infantry,
                on_bridge,
                mover.crush_walls,
            );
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
        // Keep normal surface, deck and obstruction checks. No global
        // occupancy changes are needed to plan up to the first contact.
        if mover.facility != 0 && !on_bridge && self.layer_mark(cell, mover.mode) == mover.facility
        {
            return (true, speed);
        }
        if let Some(side) = mover.walker_side {
            let upper = on_bridge && self.high_deck_at(cell);
            return (self.walk_cell_open(cell, upper, mover.id, side), speed);
        }
        if on_bridge && self.high_deck_at(cell) {
            let Some(deck) = self.deck_traffic.get(&cell) else {
                return (true, speed);
            };
            if deck.id == mover.id {
                return (true, speed);
            }
            let soft = mover.infantry
                && mover.sub.is_some_and(|sub| {
                    self.mark_is_living_infantry(self.deck_mark(cell, true))
                        && !deck.slots.blocks(sub, mover.id)
                        && deck.slots.pick_free(sub).is_some()
                });
            let crush = !mover.infantry
                && self
                    .index_of(mover.id)
                    .is_some_and(|ui| self.can_crush_cell(ui, cell, true));
            return (soft || crush, speed);
        }
        // Infantry: same-cell peers only block matching sub-cells.
        if mover.infantry {
            if !on_bridge && let Some(mask) = self.terrain_object_mask(x, y) {
                let available = crate::map::INFANTRY_SUB_CELLS.into_iter().any(|sub| {
                    !crate::map::OccupationBits::test(sub, mask)
                        && !self.sub_cell_blocks_ground(x, y, sub, mover.id)
                        && self.infantry_layer_soft(cell, mover.id, sub)
                });
                return (available, speed);
            }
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
                return (self.infantry_layer_soft(cell, mover.id, sub), speed);
            }
        }
        (!self.route_layer_blocked(cell, mover.mode, mover.id), speed)
    }

    /// Route planning and goal selection must accept every spot that the
    /// actual stride can reserve. Probing must never advance the walk RNG.
    pub(super) fn walk_cell_open(&self, cell: usize, upper: bool, id: u32, side: u8) -> bool {
        let mark = self.deck_mark(cell, upper);
        if mark != 0 {
            let Some(other) = self.units.get(mark as usize - 1) else {
                return false;
            };
            if other.id != id
                && (other.kind != KIND_INFANTRY
                    || other.hp <= 0
                    || !self.orders_allied(side, other.side))
            {
                return false;
            }
        }
        let (x, y) = self.cell_xy(cell);
        let (slots, mask) = if upper {
            (self.deck_traffic.get(&cell).map(|d| &d.slots), None)
        } else {
            (
                self.occ_subs.sub_slots(x, y),
                self.terrain_object_mask(x, y),
            )
        };
        crate::map::INFANTRY_SUB_CELLS.into_iter().any(|sub| {
            mask.is_none_or(|m| !crate::map::OccupationBits::test(sub, m))
                && slots.is_none_or(|s| !s.blocks(sub, id))
                && (upper || !self.sub_cell_blocks_ground(x, y, sub, id))
        })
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

    fn ensure_islands(&mut self, facts: &MoverFacts) -> Option<()> {
        let key = IslandKey {
            speed: facts.speed,
            infantry: facts.infantry,
            crush_walls: facts.crush_walls,
        };
        let grid = self.ground_path.terrain.as_ref()?;
        self.ground_path.islands.islands_for(grid, key);
        Some(())
    }

    pub fn unit_on_bridge(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|ui| {
            self.units[ui].hp > 0 && self.agents[ui].motion.flags & super::FLAG_ON_BRIDGE != 0
        })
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

/// Nearby goals repeat the same integer roots across a formation. The
/// read-only 64 KiB table is shared by every battle and contains no map data.
const NEAR: usize = 128;
static NEAR_COST: [[u32; NEAR]; NEAR] = {
    let mut costs = [[0; NEAR]; NEAR];
    let mut x = 0;
    while x < NEAR {
        let mut y = 0;
        while y <= x {
            let cost = distance_cost(x as u64, y as u64);
            costs[x][y] = cost;
            costs[y][x] = cost;
            y += 1;
        }
        x += 1;
    }
    costs
};

const fn distance_cost(dx: u64, dy: u64) -> u32 {
    let squared = (dx * dx).saturating_add(dy * dy);
    squared
        .saturating_mul((CELL_COST * CELL_COST) as u64)
        .isqrt() as u32
}

/// Euclidean priority in thousandths, rounded down once. This can exceed
/// the cost of a diagonal route and favours early progress on both axes.
#[inline]
fn remaining_cost(at: (i32, i32), goal: (i32, i32)) -> u32 {
    let dx = at.0.abs_diff(goal.0);
    let dy = at.1.abs_diff(goal.1);
    if dx < NEAR as u32 && dy < NEAR as u32 {
        NEAR_COST[dx as usize][dy as usize]
    } else {
        distance_cost(u64::from(dx), u64::from(dy))
    }
}

/// Apply the destination's speed before adding the compass bias.
#[inline]
fn terrain_cost(speed: u16) -> u32 {
    match speed {
        1000 => CELL_COST,
        0 => 0,
        _ => (CELL_COST * 1000).div_ceil(u32::from(speed)),
    }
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
    use crate::map::terrain::CellLevel;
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
    fn a_walkable_apron_still_admits_the_neighbouring_turn() {
        let mut b = Battle::new(
            20,
            20,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 9, 7),
                u(2, SIDE_PLAYER, KIND_TANK, 11, 12),
            ],
            open_map(20, 20),
        );
        assert!(b.reserve_structure(1, 4, 3));
        assert!(b.set_refinery_access(1, true));
        let mover = b.ground_mover_facts(2, super::MOBILITY_LAND);
        let corridor = b.flat_corridor((11, 12), (13, 6), &mover).unwrap();
        assert!(b.passable_for(12, 9, 2));
        assert!(b.in_corridor(corridor, (13, 10), cell(20, 13, 10), &mover));
        assert!(b.remove_structure(1));
        assert!(!b.in_corridor(corridor, (13, 10), cell(20, 13, 10), &mover));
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
        // A blocked (2,1) queues (2,0) through two diagonals first. Two
        // eastward steps improve that cost before the rough approach.
        for airborne in [false, true, false] {
            let mode = if airborne {
                MOBILITY_FLY
            } else {
                super::MOBILITY_LAND
            };
            assert!(b.set_mobility(2, mode));
            let first = if airborne { (1, 1) } else { (1, 0) };
            assert_eq!(b.ground_step((0, 0), (3, 1), 1), Some(first));
            assert_eq!(b.ground_path.g[pack_deck(cell(4, 2, 0), false)], 2004);
            // Both routes pay two clear cells, a rough cell and E+E+SE.
            assert_eq!(b.ground_path.g[goal], 4010);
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
    fn drive_bend_rejects_bare_height_steps_and_low_spans() {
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

    fn sloped_drive(start: (i32, i32)) -> Battle {
        use crate::map::terrain::{Grid, LandKind};
        let mut b = Battle::new(
            12,
            10,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, start.0, start.1),
                u(2, SIDE_ENEMY, KIND_BASE, 11, 9),
            ],
            open_map(12, 10),
        );
        let mut grid = Grid::default();
        grid.resize(12, 10);
        // Two turns on a four-level rise. The inside corners are
        // impassable even though their TMP tiles also carry a slope.
        for (x, y, z, slope, terrain) in [
            (6, 2, 2, 0, 14),
            (5, 3, 2, 6, 13),
            (4, 4, 3, 3, 13),
            (3, 4, 4, 3, 13),
            (2, 3, 5, 11, 13),
            (2, 2, 6, 0, 14),
            (4, 3, 2, 2, 15),
            (3, 3, 5, 4, 15),
        ] {
            let tile = grid.get_mut(x, y).unwrap();
            tile.z = z;
            tile.ramp = slope;
            tile.terrain = terrain;
            tile.land = LandKind::from_terrain_byte(terrain);
        }
        assert!(b.bind_terrain(grid));
        assert!(b.configure_motion(1, 65));
        b
    }

    #[test]
    fn drive_bend_follows_both_edges_of_a_ramp_in_either_direction() {
        for (start, via, exit, cliff) in [
            ((5, 3), (4, 4), (3, 4), (4, 3)),
            ((3, 4), (2, 3), (2, 2), (3, 3)),
        ] {
            for (from, to) in [(start, exit), (exit, start)] {
                let mut b = sloped_drive(from);
                assert_eq!(b.ground_step(from, to, 1), Some(via));
                assert_eq!(b.following_ground_step(), Some(to));
                assert!(b.ground_drive_edge_open(0, via));
                assert!(!b.ground_drive_edge_open(0, cliff));
            }
        }
        // A climb alone cannot justify a turn across a disconnected corner.
        let mut b = sloped_drive((5, 3));
        b.terrain_grid_mut().unwrap().get_mut(5, 3).unwrap().ramp = 8;
        assert_eq!(b.ground_step((5, 3), (3, 4), 1), Some((4, 4)));
        assert_eq!(b.following_ground_step(), None);
    }

    #[test]
    fn drive_bend_rechecks_slope_orientation_at_handoff() {
        let mut b = sloped_drive((4, 4));
        let exit = (3, 4);
        assert!(b.ground_drive_edge_open(0, exit));
        b.terrain_grid_mut().unwrap().get_mut(3, 4).unwrap().ramp = 1;
        assert!(!b.ground_drive_edge_open(0, exit));
        // Opposing transverse slopes share the midpoint but leave a
        // discontinuity to either side of it.
        let mut grid = b.terrain_grid_mut().unwrap();
        grid.get_mut(4, 4).unwrap().ramp = 2;
        grid.get_mut(3, 4).unwrap().z = 3;
        grid.get_mut(3, 4).unwrap().ramp = 4;
        assert!(!b.ground_drive_edge_open(0, exit));
    }

    #[test]
    fn driving_up_a_bend_skips_the_middle_centre_and_reveals_only_at_the_exit() {
        use super::super::UnitSpec;
        let mut b = sloped_drive((5, 3));
        let spec = UnitSpec {
            max_hp: default_hp(KIND_TANK),
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 1,
            speed: 7,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        assert!(b.configure(1, spec));
        assert!(b.configure_body_turn(1, 225));
        assert!(b.seed_body_yaw(1, 160));
        b.move_to(&[1], 3, 4);
        b.tick();
        for second in [false, true] {
            assert!(b.agents[0].motion.track.bending());
            assert_eq!(b.agents[0].motion.track.exiting(), second);
            let ticks = b.stride_ticks(1);
            assert!(ticks > 0);
            assert_eq!(b.stride_age(1), u16::from(!second));
            for _ in b.stride_age(1)..ticks {
                assert_eq!(b.sight_origin(0), Some([5, 3, 208]));
                let ([x, y, z], deck) = b.surface_position(1).unwrap();
                assert!(!deck);
                assert_ne!((x, y), (4 * 256, 4 * 256));
                // Ground contact moves only on a paid interval, independent
                // of the visible hull's fractional motion across the slope.
                match b.tick_count() {
                    1 => assert_eq!((x, y, z), (5 * 256 - 11, 3 * 256 + 11, 214)),
                    9 => assert_eq!((x, y, z), (5 * 256 - 166, 3 * 256 + 166, 325)),
                    12 => assert_eq!((x, y, z), (5 * 256 - 228, 3 * 256 + 207, 352)),
                    19 => assert_eq!((x, y, z), (5 * 256 - 396, 4 * 256, 420)),
                    _ => {}
                }
                b.tick();
            }
        }
        assert_eq!(b.sight_origin(0), Some([3, 4, 468]));
        assert!(!b.agents[0].motion.track.bending());
    }

    #[test]
    fn idle_navigation_uses_visible_floor_without_exposing_a_player_order() {
        let mut b = Battle::new(
            12,
            12,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 5, 5)],
            open_map(12, 12),
        );
        // A single sentry is a campaign setup. A standalone skirmish
        // with no opponent has already ended and rejects player orders.
        b.set_campaign(true);
        assert_eq!(b.winner(), None);
        let pieces = (3..=7).map(|y| (5, y, 25, 9)).collect::<Vec<_>>();
        b.field_seed_bridges(&pieces, 1000);
        b.tick = 63;
        b.reposition_obscured_vehicles();
        assert_eq!(b.agents[0].order, Order::Idle);
        b.tick = 64;
        b.agents[0].sleeping = true;
        b.reposition_obscured_vehicles();
        assert_eq!(b.agents[0].order, Order::Idle);
        b.agents[0].sleeping = false;
        b.reposition_obscured_vehicles();
        assert!(matches!(b.agents[0].order, Order::Move { x: 7, .. }));
        assert_eq!(b.player_order_target(1), None);
        let automatic = b.agents[0].order;
        assert_eq!(b.order_move(&[1], -1, 5, false), 0);
        assert_eq!(b.agents[0].order, automatic);
        assert_eq!(b.player_order_target(1), None);
        b.move_to(&[1], 10, 5);
        let manual = Some(crate::battle::OrderTarget::Move { x: 10, y: 5 });
        assert_eq!(b.player_order_target(1), manual);
        b.reposition_obscured_vehicles();
        assert_eq!(b.agents[0].order, Order::Move { x: 10, y: 5 });
        b.tick();
        assert_eq!(b.player_order_target(1), manual);
    }

    #[test]
    fn idle_exit_uses_the_last_frame_of_each_period_without_drawing_randomness() {
        let pieces = (1..=9).map(|y| (5, y, 25, 9)).collect::<Vec<_>>();
        for (tick, y) in [(64, 5), (128, 4)] {
            let mut b = Battle::new(
                12,
                12,
                vec![u(1, SIDE_PLAYER, KIND_TANK, 5, 5)],
                open_map(12, 12),
            );
            b.set_campaign(true);
            b.field_seed_bridges(&pieces, 1000);
            let before = b.scenario_rng.clone();
            b.tick = tick - 1;
            b.reposition_obscured_vehicles();
            assert_eq!(b.agents[0].order, Order::Idle);
            b.tick = tick;
            b.reposition_obscured_vehicles();
            // On a long vertical span only the far side is visible. The
            // second ring visits its rows in order 3, 7, 4, 5, 6.
            assert_eq!(b.agents[0].order, Order::Move { x: 7, y });
            assert_eq!(b.scenario_rng, before);
        }
    }

    #[test]
    fn player_move_to_the_same_automatic_exit_shows_the_manual_target() {
        let mut b = Battle::new(
            12,
            12,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 5, 5)],
            open_map(12, 12),
        );
        b.set_campaign(true);
        let pieces = (3..=7).map(|y| (5, y, 25, 9)).collect::<Vec<_>>();
        b.field_seed_bridges(&pieces, 1000);
        b.tick = 62;
        b.tick();
        assert_eq!(b.agents[0].order, Order::Idle);
        b.tick();
        let Order::Move { x, y } = b.agents[0].order else {
            panic!("the idle sentry must have chosen a ground exit");
        };
        assert_eq!(b.player_order_target(1), None);
        assert_eq!(b.order_move(&[1], x, y, false), 1);
        let manual = Some(crate::battle::OrderTarget::Move { x, y });
        assert_eq!(b.player_order_target(1), manual);
        b.tick();
        assert_eq!(b.player_order_target(1), manual);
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
        // The underpass continues the flat floor. A mismatched slope,
        // low bridge or transition to the upper layer breaks a bend.
        assert!(b.ground_drive_edge_open(0, (1, 2)));
        assert!(!b.ground_drive_edge_open(0, (0, 2)));
        assert!(b.ground_drive_edge_open(0, (2, 2)));
        b.terrain_grid_mut().unwrap().get_mut(2, 2).unwrap().land = LandKind::Rock;
        assert!(!b.ground_drive_edge_open(0, (2, 2)));
        b.terrain_grid_mut().unwrap().get_mut(1, 2).unwrap().ramp = 1;
        assert!(!b.ground_drive_edge_open(0, (1, 2)));
        b.terrain_grid_mut().unwrap().get_mut(1, 2).unwrap().ramp = 0;
        assert!(b.set_terrain_bridge(1, 2, BridgeDeck::Low, 0, None));
        assert!(!b.ground_drive_edge_open(0, (1, 2)));
        assert!(b.set_terrain_bridge(1, 2, BridgeDeck::High, 4, None));
        assert!(b.set_terrain_bridge(1, 1, BridgeDeck::High, 4, None));
        assert!(b.ground_drive_edge_open(0, (1, 2)));
        assert!(b.set_loco_bridge(1, true));
        assert!(!b.ground_drive_edge_open(0, (1, 2)));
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
    fn near_and_far_priority_match_the_same_integer_root_at_the_boundary() {
        let limit = super::NEAR as i32;
        for x in 0..=limit + 1 {
            for y in 0..=limit + 1 {
                let expected = ((x * x + y * y) as u64 * 1_000_000).isqrt() as u32;
                assert_eq!(super::remaining_cost((x, -y), (0, 0)), expected);
            }
        }
        assert_eq!(
            super::remaining_cost((i32::MIN, 0), (i32::MAX, 0)),
            u32::MAX
        );
    }

    #[test]
    fn remaining_distance_uses_euclidean_thousandths_in_every_quadrant() {
        assert_eq!(super::remaining_cost((2, 2), (2, 2)), 0);
        assert_eq!(super::remaining_cost((2, 2), (1, 1)), 1414);
        assert_eq!(super::remaining_cost((4, 3), (6, 2)), 2236);
        assert_eq!(super::remaining_cost((4, 1), (1, 5)), 5000);
        assert_eq!(super::remaining_cost((0, 0), (2040, 1530)), 2_550_000);
    }

    #[test]
    fn open_bends_take_the_diagonal_before_the_cardinal_step() {
        use crate::map::terrain::{Grid, pack_deck};
        let mut b = Battle::new(
            5,
            5,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 2, 2)],
            open_map(5, 5),
        );
        for detailed in [false, true] {
            if detailed {
                let mut grid = Grid::default();
                grid.resize(5, 5);
                assert!(b.bind_terrain(grid));
            }
            for (goal, corner, cost) in [
                ((4, 1), (3, 1), 2007), // NE, E
                ((3, 0), (3, 1), 2006), // NE, N
                ((4, 3), (3, 3), 2008), // SE, E
                ((3, 4), (3, 3), 2009), // SE, S
                ((0, 3), (1, 3), 2011), // SW, W
                ((1, 4), (1, 3), 2010), // SW, S
                ((0, 1), (1, 1), 2012), // NW, W
                ((1, 0), (1, 1), 2009), // NW, N
            ] {
                assert_eq!(b.ground_step((2, 2), goal, 1), Some(corner));
                assert_eq!(b.following_ground_step(), Some(goal));
                let i = cell(5, goal.0, goal.1);
                let node = if detailed { pack_deck(i, false) } else { i };
                assert_eq!(b.ground_path.g[node], cost);
            }
        }
    }

    #[test]
    fn open_tie_break_keeps_min_f_then_g_then_cell() {
        use super::Open;
        let a = Open::new(10, 4, 7);
        let b = Open::new(10, 4, 3);
        assert!(b > a, "lower cell pops first when f and g tie");
        let c = Open::new(10, 3, 9);
        assert!(c > a, "lower g pops first when f ties");
        let d = Open::new(9, 99, 99);
        assert!(d > a, "lower f pops first");
        let high = Open::new(u32::MAX, u32::MAX - 1, u32::MAX);
        assert!(high > Open::new(u32::MAX, u32::MAX, 0));
        assert_eq!(high.cost_and_node(), (u32::MAX - 1, u32::MAX as usize));
    }

    #[test]
    fn narrow_maps_keep_compass_costs_when_index_deltas_coincide() {
        use crate::map::terrain::{Grid, LandKind, pack_deck};
        for width in [1, 2] {
            let x = width - 1;
            let mut b = Battle::new(
                width,
                3,
                vec![u(1, SIDE_PLAYER, KIND_TANK, x, 0)],
                open_map(width, 3),
            );
            let mut grid = Grid::default();
            grid.resize(width as u16, 3);
            grid.get_mut(0, 2).unwrap().land = LandKind::Rough;
            assert!(b.bind_terrain(grid));
            assert_eq!(b.ground_step((x, 0), (0, 2), 1), Some((0, 1)));
            let goal = pack_deck(cell(width, 0, 2), false);
            assert_eq!(b.ground_path.g[goal], if width == 1 { 3006 } else { 3010 });
        }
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
        b.terrain_grid_mut()
            .unwrap()
            .cell_mut(1)
            .unwrap()
            .bridge_elev = 6;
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
        use super::super::MOBILITY_AMPHIBIOUS;
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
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
        assert!(!b.same_island(CellLevel::ground(0, 0), CellLevel::ground(2, 0), 1));
        assert!(b.ground_step((0, 0), (2, 0), 1).is_none());
        // Amphibious joins shores through water without a bridge.
        assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
        assert!(b.same_island(CellLevel::ground(0, 0), CellLevel::ground(2, 0), 1));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        assert!(b.set_mobility(1, 0)); // land foot again
        assert!(b.set_terrain_bridge(1, 0, BridgeDeck::Low, 0, Some(LandKind::Road)));
        assert!(b.same_island(CellLevel::ground(0, 0), CellLevel::ground(2, 0), 1));
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        assert!(b.last_path_on_bridge());
    }

    #[test]
    fn wall_material_gates_intermediate_steps_contact_and_connectivity_per_mover() {
        use crate::map::terrain::{Grid, SpeedClass, WallPass};
        let mut b = Battle::new(
            5,
            1,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
            open_map(5, 1),
        );
        let mut grid = Grid::default();
        grid.resize(5, 1);
        grid.cells_mut()[1].terrain = 10; // beach underneath the overlay
        assert!(b.bind_terrain(grid));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_speed_class(1, Some(SpeedClass::Track)));
        assert!(b.configure_loco_flags(1, true, false, false, false, false));
        assert!(b.set_terrain_wall(3, 0, 50));
        assert_eq!(b.path_wall_pass(Some(0)), WallPass::Blocked);
        assert!(b.set_terrain_wall_with_crushability(1, 0, 50, true));
        for (crusher, omni, all, soft, hard) in [
            (true, false, false, true, false),
            (false, false, false, false, false),
            (false, true, true, true, true),
            (false, true, false, true, false),
            (false, false, true, false, false),
            (true, false, true, true, true),
            (true, false, false, true, false),
        ] {
            assert!(b.configure_loco_flags(1, crusher, omni, all, false, false));
            assert_eq!(b.can_crush_wall_at(0, 1, 0), soft);
            assert_eq!(b.can_crush_wall_at(0, 3, 0), hard);
            assert!(!b.can_crush_wall_at(0, 2, 0));
            assert_eq!(
                b.same_island(CellLevel::ground(0, 0), CellLevel::ground(2, 0), 1),
                soft
            );
            assert_eq!(
                b.same_island(CellLevel::ground(0, 0), CellLevel::ground(4, 0), 1),
                hard
            );
            assert_eq!(b.ground_step((0, 0), (2, 0), 1), soft.then_some((1, 0)));
            assert_eq!(b.ground_step((0, 0), (4, 0), 1), hard.then_some((1, 0)));
            let (grid, walls) = (b.terrain_grid().unwrap(), b.path_wall_pass(Some(0)));
            assert_eq!(
                grid.passable_speed(1, 0, SpeedClass::Track, false, false, walls),
                if soft { 800 } else { 0 }
            );
        }
        b.set_crush_walls(true);
        assert!(b.same_island(CellLevel::ground(0, 0), CellLevel::ground(4, 0), 1));
        assert!(!b.can_crush_wall_at(0, 3, 0));
        b.set_crush_walls(false);
        assert!(b.damage_terrain_wall(1, 0, 50));
        assert_eq!(b.path_wall_pass(Some(0)), WallPass::Blocked);
        assert!(!b.can_crush_wall_at(0, 1, 0));
        // While a stride reserves the destination, the overlay may still
        // be present. Travel uses the same beach speed as the search.
        b.terrain_grid_mut().unwrap().cell_mut(0).unwrap().terrain = 10;
        assert!(b.set_terrain_wall_with_crushability(0, 0, 50, true));
        assert_eq!(b.tile_speed_permille(0), 800);
    }

    #[test]
    fn formation_does_not_skip_a_wall_open_to_the_next_mover() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            ],
            open_map(5, 1),
        );
        let mut grid = crate::map::Grid::default();
        grid.resize(5, 1);
        assert!(grid.set_wall_with_crushability(3, 0, 50, true));
        assert!(b.bind_terrain(grid));
        b.order_ids = vec![1, 2];
        for id in [1, 2] {
            assert!(b.configure_loco_flags(id, id == 2, false, false, false, false));
        }
        b.assign_move_destinations(3, 0);
        assert_ne!(b.dests[0], (3, 0));
        assert_eq!(b.dests[1], (3, 0));
    }

    #[test]
    fn path_queries_do_not_share_wall_breaking_between_tracks() {
        use crate::map::terrain::Grid;
        for breaker in [1, 2] {
            let mut b = Battle::new(
                3,
                2,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                    u(2, SIDE_PLAYER, KIND_TANK, 0, 1),
                ],
                open_map(3, 2),
            );
            let mut grid = Grid::default();
            grid.resize(3, 2);
            assert!(b.bind_terrain(grid));
            for id in [1, 2] {
                assert!(b.set_terrain_wall(1, id as i32 - 1, 50));
                assert!(b.configure_locomotor(id, crate::battle::LocomotorKind::Drive));
                assert!(b.configure_motion(id, 65));
                assert!(b.configure_loco_flags(id, true, false, id == breaker, false, false));
            }
            for id in [1, 2, 1, 2] {
                let y = id as i32 - 1;
                assert!(b.sync_crush_path(3 - id));
                assert!(!b.crush_walls());
                assert_eq!(b.island_id(1, y, false, id).is_some(), id == breaker);
                let step = b.ground_step((0, y), (2, y), id);
                assert_eq!(step, (id == breaker).then_some((1, y)));
            }
            let y = breaker as i32 - 1;
            b.on_cell_entered(breaker as usize - 1, (0, y), (1, y));
            let grid = b.terrain_grid().unwrap();
            assert!(!grid.get(1, y).unwrap().wall);
            assert!(grid.get(1, 1 - y).unwrap().wall);
        }
    }

    #[test]
    fn drive_route_and_pace_use_the_same_surface_class() {
        use crate::map::terrain::{Grid, LandKind, LandSpeeds, SpeedClass};
        let mut b = Battle::new(
            3,
            2,
            vec![u(1, SIDE_PLAYER, KIND_TANK, 0, 0)],
            open_map(3, 2),
        );
        let mut grid = Grid::default();
        grid.resize(3, 2);
        grid.cells_mut()[0].land = LandKind::Rough;
        grid.cells_mut()[1].land = LandKind::Rough;
        let mut speeds = LandSpeeds::default();
        speeds.set(LandKind::Rough, SpeedClass::Track, 1000);
        speeds.set(LandKind::Rough, SpeedClass::Wheel, 400);
        grid.set_land_speeds(speeds);
        assert!(b.bind_terrain(grid));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        assert_eq!(b.tile_speed_permille(0), 1000);
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 0)));
        assert!(b.configure_speed_class(1, Some(SpeedClass::Wheel)));
        assert_eq!(b.tile_speed_permille(0), 400);
        assert_eq!(b.ground_step((0, 0), (2, 0), 1), Some((1, 1)));
        speeds.set(LandKind::Rough, SpeedClass::Wheel, 1500);
        b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
        assert_eq!(b.drive_track_pace(0, 20), 30);
        assert!(b.island_id(1, 0, false, 1).is_some());
        speeds.set(LandKind::Rough, SpeedClass::Wheel, 0);
        b.terrain_grid_mut().unwrap().set_land_speeds(speeds);
        assert_eq!(b.island_id(1, 0, false, 1), None);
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
        assert!(
            dx.max(dy) == 1 && dx + dy >= 1,
            "first step must be an 8-neighbour"
        );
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
        // The falling unit has released the deck, without a ground claim.
        assert!(b.field_add_bridge(0, 0, 24, 100)); // high concrete
        assert!(b.field_destroy_bridge_at(0, 0));
        assert!(!b.unit_on_bridge(1));
        assert_eq!(b.bridge_fall_height(1), Some(416));
        assert_eq!(b.deck_mark(0, true), 0);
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
        let mut b = Battle::new(w, h, vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 32)], blocked);
        let i = b.index_of(1).unwrap();
        b.agents[i].order = Order::Move { x: 62, y: 1 };
        let step = b.ground_step((1, 32), (62, 1), 1).expect("improve");
        let h0 = super::remaining_cost((1, 32), (62, 1));
        let h1 = super::remaining_cost(step, (62, 1));
        assert!(h1 < h0, "Move must approach the sealed goal");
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
        assert!(b.reinforce_exact(u(3, SIDE_ENEMY, KIND_INFANTRY, 1, 1), super::MOBILITY_LAND,));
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
        b.terrain_grid_mut().unwrap().cell_mut(1).unwrap().land = LandKind::Rough;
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
        assert_eq!(super::terrain_cost(speed), 2000);
        let again = b.ground_fact_get(cell, false, &mover);
        assert_eq!(again, (ok, speed));
    }

    #[test]
    fn terrain_cost_matches_weighted_ceil() {
        assert_eq!(super::terrain_cost(0), 0);
        assert_eq!(super::terrain_cost(1000), 1000);
        assert_eq!(super::terrain_cost(500), 2000);
        assert_eq!(super::terrain_cost(700), 1429);
    }
}
