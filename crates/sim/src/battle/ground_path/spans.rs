//! Elevated crossings join the regions of their two banks. A long span
//! counts as one region edge, but every tile still has to be traversed by
//! the ordinary two-layer search. The floor under a span is independent.
use super::{
    Battle, EdgeLink, IslandKey, MOBILITY_AMPHIBIOUS, MOBILITY_LAND, MoverFacts, NEIGH8,
    TerrainGrid, WallPass,
};
use alloc::{collections::BinaryHeap, vec, vec::Vec};
use core::cmp::Reverse;

type Lane = (usize, usize);
const NONE: u32 = u32::MAX;

#[derive(Default)]
pub(super) struct Crossings {
    planes: Vec<Plane>,
    open: BinaryHeap<Reverse<(u32, u32, u32)>>,
}

struct Plane {
    key: IslandKey<WallPass>,
    mode: u8,
    gated: bool,
    lanes: Vec<Lane>,
    levels: [Level; 3],
}

#[derive(Default)]
struct Level {
    region: Vec<u32>,
    zones: Vec<Zone>,
    links: Vec<Link>,
    path: Vec<u32>,
    visited: Vec<u32>,
    query: Option<(u32, u32, u32)>,
    revision: u32,
}

struct Zone {
    parent: u32,
    first: u32,
    cost: u32,
    previous: u32,
    via_span: bool,
    marked: bool,
}

struct Link {
    next: u32,
    to: u32,
    diagonal: bool,
    span: bool,
}

impl Battle {
    /// Register each traversable lane separately. A torn end with no level
    /// bank does not create a shortcut, even if its other half is intact.
    fn crossing_lanes(&self, grid: &TerrainGrid, mover: &MoverFacts) -> Vec<Lane> {
        let mut lanes = Vec::new();
        for p in self.field_bridge_pieces() {
            if !p.high || !p.alive() || p.prev != u16::MAX {
                continue;
            }
            let dx = i32::from(p.x_axis);
            let dy = 1 - dx;
            for side in -1..=1 {
                let x = i32::from(p.x) + dy * side;
                let y = i32::from(p.y) + dx * side;
                let bank = (x - dx, y - dy);
                let Some(start) = grid.index(bank.0, bank.1) else {
                    continue;
                };
                let mut at = (x, y);
                let deck = |at: (i32, i32)| {
                    grid.index(at.0, at.1).is_some_and(|cell| {
                        let c = &grid.cells()[cell];
                        self.deck_allowed(cell, mover.mode)
                            && c.is_high_bridge()
                            && c.bridge_along_x == Some(p.x_axis)
                            && grid.passable_speed(
                                at.0,
                                at.1,
                                mover.speed,
                                mover.infantry,
                                true,
                                mover.crush_walls,
                            ) > 0
                    })
                };
                if !deck(at) || grid.edge_ok(bank, false, at, true) == EdgeLink::Blocked {
                    continue;
                }
                loop {
                    let next = (at.0 + dx, at.1 + dy);
                    if !deck(next) {
                        if let Some(end) = grid.index(next.0, next.1)
                            && !grid.cells()[end].has_bridge()
                            && grid.edge_ok(at, true, next, false) != EdgeLink::Blocked
                        {
                            lanes.push((start, end));
                        }
                        break;
                    }
                    if grid.edge_ok(at, true, next, true) == EdgeLink::Blocked {
                        break;
                    }
                    at = next;
                }
            }
        }
        lanes
    }

    pub(super) fn span_corridor(
        &mut self,
        start: usize,
        goal: usize,
        mover: &MoverFacts,
        upper: bool,
    ) -> Option<usize> {
        // Swimming infantry can still choose the elevated route. Their
        // ground regions also include water, unlike a land-only walker's.
        if !(mover.mode == MOBILITY_LAND || (mover.infantry && mover.mode == MOBILITY_AMPHIBIOUS))
            || mover.facility != 0
            || mover.deck_goal
            || self.field_bridge_pieces().is_empty()
        {
            return None;
        }
        let grid = self.terrain_grid()?;
        if grid.cells()[goal].has_bridge() {
            // Explicit positions on either surface retain their layer.
            return None;
        }
        let key = IslandKey {
            speed: mover.speed,
            infantry: mover.infantry,
            crush_walls: mover.crush_walls,
        };
        let gated = self.path_playable_gate;
        let slot = if let Some(slot) = self
            .ground_path
            .crossings
            .planes
            .iter()
            .position(|p| p.key == key && p.gated == gated && p.mode == mover.mode)
        {
            slot
        } else {
            let lanes = self.crossing_lanes(grid, mover);
            let mut plane = Plane {
                key,
                mode: mover.mode,
                gated,
                lanes,
                levels: Default::default(),
            };
            if !plane.lanes.is_empty() {
                let ground: Vec<_> = (0..grid.cell_count())
                    .map(|i| {
                        let (x, y) = self.cell_xy(i);
                        self.ground_surface_allows(i, mover.mode, mover.speed)
                            && grid.passable_speed(
                                x,
                                y,
                                key.speed,
                                key.infantry,
                                false,
                                key.crush_walls,
                            ) > 0
                    })
                    .collect();
                for (idx, side) in [8, 4, 2].into_iter().enumerate() {
                    let (parents, levels) = plane.levels.split_at_mut(idx);
                    levels[0].build(grid, side, &ground, &plane.lanes, parents.last());
                }
            }
            let planes = &mut self.ground_path.crossings.planes;
            planes.push(plane);
            planes.len() - 1
        };
        let width = self.width as usize;
        let crossings = &mut self.ground_path.crossings;
        let plane = &mut crossings.planes[slot];
        if plane.lanes.is_empty() {
            return None;
        }
        // Only project the region query. The cell path starts at the unit
        // and still has to leave the deck by a physically valid edge.
        let from = if upper {
            plane.lanes.iter().find_map(|&(a, b)| {
                (a < start && start < b && (a / width == b / width || a % width == start % width))
                    .then(|| if start - a < b - start { a } else { b })
            })?
        } else {
            start
        };
        for idx in 0..plane.levels.len() {
            let (parents, levels) = plane.levels.split_at_mut(idx);
            if !levels[0].search(from, goal, parents.last(), &mut crossings.open) {
                return None;
            }
        }
        let fine = &plane.levels[2];
        (upper || fine.path.iter().any(|&z| fine.zones[z as usize].via_span)).then_some(slot)
    }

    /// A blocked approach on the far bank must not discard an already
    /// traversable crossing. A blockage earlier in the chain still needs
    /// an unrestricted search to discover alternate routes.
    pub(super) fn reached_destination_region(&self, slot: usize, cell: usize, goal: usize) -> bool {
        let coarse = &self.ground_path.crossings.planes[slot].levels[0];
        if coarse.region[cell] == NONE || coarse.region[goal] == NONE {
            return false;
        }
        if coarse.region[cell] == coarse.region[goal] {
            return true;
        }
        // A single final stride can cross a region boundary. Test that
        // exact floor edge, so a close cell below a cliff cannot qualify.
        let at = self.cell_xy(cell);
        let to = self.cell_xy(goal);
        at.0.abs_diff(to.0) <= 1
            && at.1.abs_diff(to.1) <= 1
            && self
                .terrain_grid()
                .is_some_and(|grid| grid.edge_ok(at, false, to, false) != EdgeLink::Blocked)
    }
}

impl Crossings {
    pub(super) fn invalidate(&mut self) {
        self.planes.clear();
    }

    pub(super) fn marked(&self, slot: usize, i: usize) -> bool {
        let fine = &self.planes[slot].levels[2];
        let z = fine.region[i];
        z != NONE && fine.zones[z as usize].marked
    }
}

impl Level {
    fn link(&mut self, from: u32, to: u32, diagonal: bool, span: bool) {
        let zone = &mut self.zones[from as usize];
        let mut cursor = zone.first;
        while cursor != NONE {
            let link = &mut self.links[cursor as usize];
            if link.to == to {
                link.diagonal &= diagonal;
                link.span &= span;
                return;
            }
            cursor = link.next;
        }
        self.links.push(Link {
            to,
            next: zone.first,
            diagonal,
            span,
        });
        zone.first = (self.links.len() - 1) as u32;
    }

    fn pair(&mut self, a: u32, b: u32, diagonal: bool, span: bool) {
        if a != b && a != NONE && b != NONE {
            self.link(a, b, diagonal, span);
            self.link(b, a, diagonal, span);
        }
    }

    /// Split aligned squares by connected floor. An upper ramp and an
    /// underpass in the same square do not create a connection.
    fn build(
        &mut self,
        grid: &TerrainGrid,
        side: i32,
        ground: &[bool],
        lanes: &[Lane],
        parents: Option<&Level>,
    ) {
        let width = usize::from(grid.width());
        self.region = vec![NONE; ground.len()];
        let mut stack = Vec::new();
        for i in 0..ground.len() {
            if !ground[i] || self.region[i] != NONE {
                continue;
            }
            let zone = self.zones.len() as u32;
            self.zones.push(Zone {
                parent: parents.map_or(NONE, |level| level.region[i]),
                first: NONE,
                cost: u32::MAX,
                previous: NONE,
                via_span: false,
                marked: false,
            });
            self.region[i] = zone;
            stack.push(i);
            while let Some(u) = stack.pop() {
                let (x, y) = ((u % width) as i32, (u / width) as i32);
                for (dx, dy) in NEIGH8 {
                    let (nx, ny) = (x + dx, y + dy);
                    let Some(v) = grid.index(nx, ny) else {
                        continue;
                    };
                    if !ground[v]
                        || self.region[v] == zone
                        || grid.cells()[u].z.abs_diff(grid.cells()[v].z) > 1
                    {
                        continue;
                    }
                    if x / side == nx / side && y / side == ny / side {
                        self.region[v] = zone;
                        stack.push(v);
                    } else if self.region[v] != NONE {
                        self.pair(zone, self.region[v], dx != 0 && dy != 0, false);
                    }
                }
            }
        }
        for &(a, b) in lanes {
            self.pair(self.region[a], self.region[b], false, true);
        }
    }

    /// Refine the selected corridor from coarse to fine. Store the costs
    /// in thousandths, with one extra unit only for a corner crossing.
    fn search(
        &mut self,
        start: usize,
        end: usize,
        parent: Option<&Level>,
        open: &mut BinaryHeap<Reverse<(u32, u32, u32)>>,
    ) -> bool {
        let (a, b) = (self.region[start], self.region[end]);
        if a == NONE || b == NONE {
            return false;
        }
        let query = (a, b, parent.map_or(0, |p| p.revision));
        if self.query == Some(query) {
            return !self.path.is_empty();
        }
        self.query = Some(query);
        self.revision = self.revision.wrapping_add(1);
        for z in self.path.drain(..) {
            self.zones[z as usize].marked = false;
        }
        open.clear();
        for id in self.visited.drain(..) {
            self.zones[id as usize].cost = u32::MAX;
        }
        self.visited.push(a);
        self.zones[a as usize].cost = 0;
        self.zones[a as usize].via_span = false;
        let mut serial = 0;
        open.push(Reverse((0, serial, a)));
        while let Some(Reverse((cost, _, at))) = open.pop() {
            if at == b {
                let mut cursor = b;
                loop {
                    self.path.push(cursor);
                    let z = &mut self.zones[cursor as usize];
                    z.marked = true;
                    if cursor == a {
                        break;
                    }
                    cursor = z.previous;
                }
                return true;
            }
            let zone = &self.zones[at as usize];
            if cost != zone.cost {
                continue;
            }
            let mut cursor = zone.first;
            while cursor != NONE {
                let link = &self.links[cursor as usize];
                cursor = link.next;
                let z = &mut self.zones[link.to as usize];
                let next = cost + 1000 + u32::from(link.diagonal);
                if next >= z.cost || parent.is_some_and(|p| !p.zones[z.parent as usize].marked) {
                    continue;
                }
                if z.cost == u32::MAX {
                    self.visited.push(link.to);
                }
                z.cost = next;
                z.previous = at;
                z.via_span = link.span;
                serial += 1;
                open.push(Reverse((next, serial, link.to)));
            }
        }
        false
    }
}
