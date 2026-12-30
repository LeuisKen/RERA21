//! Static connectivity of the movement masks, independent of local traffic.
//! The surface graph is a superset of legal paths. It merges both bridge
//! floors and permits diagonals. Foundations are walls unless a vehicle can
//! drive over a part of them. Slopes and transient units are ignored.
//! Only a separation, never membership, proves anything about a live route.
use super::{Battle, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_WATER, MoverFacts, SpeedClass};
use alloc::vec::Vec;

#[derive(Clone, Copy)]
struct Bounds {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

/// Movers sharing a plane must agree about which foundations they can
/// cross. Armed units can breach hostile structures. Even unarmed units
/// need a house-specific plane when the map has gates.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PlaneKey {
    gate: bool,
    class: u8,
    owner: Option<(u8, Option<u32>)>,
    breach: bool,
}

#[derive(Default)]
struct Plane {
    key: PlaneKey,
    wall_revision: u64,
    labels: Vec<u32>,
    bounds: Vec<Bounds>,
}

#[derive(Default)]
pub(super) struct SurfaceRegions {
    // Land, amphibious, naval and beach-capable naval. Scripts can bypass
    // the playable mask; their searches must not reuse restricted labels.
    planes: Vec<Plane>,
}

impl SurfaceRegions {
    pub(super) fn clear(&mut self) {
        for plane in &mut self.planes {
            plane.labels.clear();
            plane.bounds.clear();
        }
    }

    fn slot(&mut self, key: PlaneKey) -> usize {
        let known = self.planes.iter().position(|plane| plane.key == key);
        known.unwrap_or_else(|| {
            self.planes.push(Plane {
                key,
                ..Plane::default()
            });
            self.planes.len() - 1
        })
    }
}

impl Battle {
    fn surface_plane(&mut self, mover: &MoverFacts) -> usize {
        let class = match mover.mode {
            MOBILITY_WATER if mover.speed == SpeedClass::FloatBeach => 3,
            MOBILITY_WATER => 2,
            MOBILITY_AMPHIBIOUS => 1,
            _ => 0,
        };
        let owner = if mover.breach != 0 {
            Some((mover.breach - 1) as usize)
        } else if !self.gates.is_empty() {
            self.index_of(mover.id)
        } else {
            None
        }
        .map(|ui| (self.units[ui].side, self.controlling_house(ui)));
        self.ground_path.regions.slot(PlaneKey {
            gate: self.path_playable_gate,
            class,
            owner,
            breach: mover.breach != 0,
        })
    }

    fn potential_surface(&self, cell: usize, mover: &MoverFacts) -> bool {
        if let Some(index) = self.layer_mark(cell, mover.mode).checked_sub(1)
            && self.units[index as usize].kind == crate::battle::KIND_BASE
            && !self.gate_route(index as usize, mover.id)
            && !self.has_driveway(index as usize)
            && self.obstacle_at(cell, &mover.any_breach()).is_none()
        {
            return false;
        }
        self.ground_surface_allows(cell, mover.mode, mover.speed)
            || (self.deck_allowed(cell, mover.mode)
                && self
                    .terrain_grid()
                    .is_some_and(|grid| grid.cells()[cell].has_bridge()))
    }

    /// Pending navigation survives a closed channel. Reuse the static
    /// connectivity plane across vessels and retry when the map changes.
    /// Shoreline approaches and live traffic still use normal path finding.
    pub(in crate::battle) fn waterway_closed(&mut self, ui: usize, x: i32, y: i32) -> bool {
        let u = self.units[ui];
        let (Some(start), Some(goal)) = (self.cell_index(u.x, u.y), self.cell_index(x, y)) else {
            return false;
        };
        let mover = self.ground_mover_at(u.id, MOBILITY_WATER, Some(ui));
        if !self.potential_surface(goal, &mover) {
            return false;
        }
        self.label_surface(start, &mover);
        self.no_surface_progress(start, goal, &mover, false)
    }

    /// A ship cannot approach a disconnected sea by sailing up to the
    /// obstacle. Prove separation without treating other ships as walls.
    pub(in crate::battle) fn sealed_water_order(&mut self, ui: usize, x: i32, y: i32) -> bool {
        let u = self.units[ui];
        if self.agents[ui].mobility != MOBILITY_WATER || self.agents[ui].path_outside {
            return false;
        }
        let (Some(start), Some(goal)) = (self.cell_index(u.x, u.y), self.cell_index(x, y)) else {
            return false;
        };
        let mover = self.ground_mover_at(u.id, MOBILITY_WATER, Some(ui));
        self.no_surface_progress(start, goal, &mover, false)
    }

    /// An order of the player ends when structures close every way to its
    /// cell. The unit does not drive up to them. Prove the separation without
    /// treating other units as walls.
    pub(in crate::battle) fn closed_order(&mut self, ui: usize, (x, y): (i32, i32)) -> bool {
        let u = self.units[ui];
        if self.agents[ui].mobility == MOBILITY_FLY || self.agents[ui].path_outside {
            return false;
        }
        let (Some(start), Some(goal)) = (self.cell_index(u.x, u.y), self.cell_index(x, y)) else {
            return false;
        };
        let mover = self.route_mover(ui);
        (mover.strict_goal || self.goal_zone(ui, (x, y)).is_some())
            && self.no_surface_progress(start, goal, &mover, false)
    }

    /// Strict orders require the target itself. Move can settle at any
    /// strictly nearer node, so test the intersection of that open disk
    /// with this region. Live occupancy is deliberately never cached.
    pub(super) fn no_surface_progress(
        &mut self,
        start: usize,
        goal: usize,
        mover: &MoverFacts,
        best_effort: bool,
    ) -> bool {
        let slot = self.surface_plane(mover);
        let plane = &self.ground_path.regions.planes[slot];
        if mover.facility != 0 || plane.wall_revision != self.flow.wall_revision {
            return false;
        }
        let labels = &plane.labels;
        // An invalid origin can have legal exits into multiple components.
        if labels.is_empty() || labels[start] == 0 || labels[start] == labels[goal] {
            return false;
        }
        if !best_effort || mover.strict_goal {
            return true;
        }
        let region = labels[start];
        let bounds = plane.bounds[region as usize - 1];
        let (sx, sy) = self.cell_xy(start);
        let (gx, gy) = self.cell_xy(goal);
        let square = |a: i32, b: i32| u64::from(a.abs_diff(b)).pow(2);
        let radius2 = square(sx, gx) + square(sy, gy);
        let nx = gx.clamp(bounds.left, bounds.right);
        let ny = gy.clamp(bounds.top, bounds.bottom);
        let dx2 = square(nx, gx);
        if dx2 + square(ny, gy) >= radius2 {
            return true;
        }
        let limit = radius2 - 1;
        let dy = (limit - dx2).isqrt() as i32;
        let top = bounds.top.max(gy.saturating_sub(dy));
        let bottom = bounds.bottom.min(gy.saturating_add(dy));
        for y in top..=bottom {
            let dx = (limit - square(y, gy)).isqrt() as i32;
            let left = bounds.left.max(gx.saturating_sub(dx));
            let right = bounds.right.min(gx.saturating_add(dx));
            for x in left..=right {
                let cell = y as usize * self.width as usize + x as usize;
                if self.ground_path.regions.planes[slot].labels[cell] != region
                    || !self.ground_goal_standable(cell, mover)
                {
                    continue;
                }
                // An open cell can be enclosed by a formation. Test its
                // incoming edges with this search's occupancy. Any unresolved
                // probe falls through to the full pathfinder.
                let deck = self.unit_on_bridge(mover.id);
                if !self.ground_fact_standable(start, deck, mover)
                    || !self.ground_goal_sealed(
                        start,
                        deck,
                        cell,
                        mover,
                        self.terrain_grid().is_some(),
                    )
                {
                    return false;
                }
            }
        }
        true
    }

    /// Pay for a plane only after a failed search. Each connected
    /// component is visited once between terrain edits, shared by all movers.
    pub(super) fn label_surface(&mut self, start: usize, mover: &MoverFacts) {
        let slot = self.surface_plane(mover);
        let plane = &mut self.ground_path.regions.planes[slot];
        if plane.wall_revision != self.flow.wall_revision {
            plane.labels.clear();
            plane.bounds.clear();
            plane.wall_revision = self.flow.wall_revision;
        }
        if (!plane.labels.is_empty() && plane.labels[start] != 0)
            || !self.potential_surface(start, mover)
        {
            return;
        }
        let mut plane = core::mem::take(&mut self.ground_path.regions.planes[slot]);
        let labels = &mut plane.labels;
        labels.resize(self.cell_count(), 0);
        let label = plane.bounds.len() as u32 + 1;
        let (left, top) = self.cell_xy(start);
        let mut area = Bounds {
            left,
            right: left,
            top,
            bottom: top,
        };
        self.bfs_queue.clear();
        let width = self.width as usize;
        let row = start - left as usize;
        self.claim_surface_run(labels, label, start, row..row + width, mover);
        while let (Some(first), Some(last)) =
            (self.bfs_queue.pop_front(), self.bfs_queue.pop_front())
        {
            let (left, y) = self.cell_xy(first as usize);
            let right = left + (last - first);
            area.left = area.left.min(left);
            area.right = area.right.max(right);
            area.top = area.top.min(y);
            area.bottom = area.bottom.max(y);
            // Include the two corners on each adjacent row. A single
            // diagonal contact connects the full run on the next row.
            for ny in [y - 1, y + 1] {
                if ny < 0 || ny >= self.height {
                    continue;
                }
                let row = ny as usize * width;
                let begin = row + (left - 1).max(0) as usize;
                let mut next = begin;
                let end = row + (right + 1).min(self.width - 1) as usize;
                while next <= end {
                    if labels[next] == 0 && self.potential_surface(next, mover) {
                        // Only the initial run can extend past the left edge.
                        let lo = if next == begin { row } else { next };
                        // The first cell past the run already failed its extension test.
                        next =
                            self.claim_surface_run(labels, label, next, lo..row + width, mover) + 2;
                    } else {
                        next += 1;
                    }
                }
            }
        }
        plane.bounds.push(area);
        self.ground_path.regions.planes[slot] = plane;
    }

    /// Mark a maximal horizontal run before enqueueing its inclusive
    /// endpoints in the existing search scratch.
    fn claim_surface_run(
        &mut self,
        labels: &mut [u32],
        label: u32,
        seed: usize,
        range: core::ops::Range<usize>,
        mover: &MoverFacts,
    ) -> usize {
        let mut first = seed;
        let mut last = seed;
        while first > range.start
            && labels[first - 1] == 0
            && self.potential_surface(first - 1, mover)
        {
            first -= 1;
        }
        while last + 1 < range.end
            && labels[last + 1] == 0
            && self.potential_surface(last + 1, mover)
        {
            last += 1;
        }
        if first == last {
            labels[first] = label;
        } else {
            labels[first..=last].fill(label);
        }
        self.bfs_queue.push_back(first as i32);
        self.bfs_queue.push_back(last as i32);
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, MOBILITY_LAND, Order, SIDE_PLAYER, Unit};
    use crate::map::terrain::{BridgeDeck, Grid, LandKind};
    use alloc::vec;

    fn tank(id: u32, x: i32) -> Unit {
        Unit {
            id,
            kind: KIND_TANK,
            x,
            y: 0,
            hp: 100,
            side: SIDE_PLAYER,
        }
    }

    #[test]
    fn surface_runs_match_eight_way_flood_components_and_extents() {
        for (width, height) in [(1, 19), (19, 1), (20, 20), (35, 23)] {
            let count = (width * height) as usize;
            for density in [0, 3, 7, 11] {
                let walls = (0..width * height)
                    .map(|i| {
                        let (x, y) = (i % width, i / width);
                        x != y && (x * 17 + y * 37 + x * y * 7) % 11 >= density
                    })
                    .collect();
                let mut battle = Battle::new(width, height, vec![tank(1, 0)], walls);
                let mover = battle.ground_mover_facts(1, MOBILITY_LAND);
                let slot = battle.surface_plane(&mover);
                let mut expected = vec![0; count];
                let mut bounds = Vec::new();
                for seed in (0..count).rev() {
                    battle.label_surface(seed, &mover);
                    if expected[seed] != 0 || !battle.potential_surface(seed, &mover) {
                        continue;
                    }
                    let label = bounds.len() as u32 + 1;
                    let (sx, sy) = battle.cell_xy(seed);
                    let mut extent = (sx, sy, sx, sy);
                    let mut pending = vec![seed];
                    expected[seed] = label;
                    while let Some(cell) = pending.pop() {
                        let (x, y) = battle.cell_xy(cell);
                        extent.0 = extent.0.min(x);
                        extent.1 = extent.1.min(y);
                        extent.2 = extent.2.max(x);
                        extent.3 = extent.3.max(y);
                        for (dx, dy) in super::super::NEIGH8 {
                            if let Some(next) = battle.cell_index(x + dx, y + dy)
                                && expected[next] == 0
                                && battle.potential_surface(next, &mover)
                            {
                                expected[next] = label;
                                pending.push(next);
                            }
                        }
                    }
                    bounds.push(extent);
                }
                let plane = &battle.ground_path.regions.planes[slot];
                assert_eq!(plane.labels, expected);
                let actual: Vec<_> = plane
                    .bounds
                    .iter()
                    .map(|b| (b.left, b.top, b.right, b.bottom))
                    .collect();
                assert_eq!(actual, bounds);
            }
        }
    }

    #[test]
    fn strict_pursuit_shares_failure_across_movers_but_move_still_approaches() {
        let mut cells = vec![false; 96 * 96];
        cells[49 * 96..50 * 96].fill(true);
        let mut battle = Battle::new(96, 96, vec![tank(1, 0), tank(2, 5)], cells);
        for id in [1, 2] {
            assert!(battle.set_mobility(id, MOBILITY_AMPHIBIOUS));
        }
        assert_eq!(battle.ground_step((0, 0), (61, 60), 1), None);
        let stamp = battle.bfs_stamp;
        assert_eq!(battle.ground_step((5, 0), (71, 83), 2), None);
        assert_eq!(battle.bfs_stamp, stamp);
        battle.agents[0].order = Order::Move { x: 61, y: 60 };
        assert!(battle.ground_step((0, 0), (61, 60), 1).is_some());
    }

    #[test]
    fn transient_occupants_do_not_split_a_driveway() {
        let mut battle = Battle::new(5, 1, vec![tank(1, 0), tank(2, 2)], vec![false; 5]);
        battle.rebuild_occupancy();
        assert_eq!(battle.ground_step((0, 0), (4, 0), 1), None);
        battle.units[1].hp = 0;
        battle.rebuild_occupancy();
        assert_eq!(battle.ground_step((0, 0), (4, 0), 1), Some((1, 0)));
    }

    #[test]
    fn restricted_routes_do_not_poison_scripts_or_other_surface_classes() {
        let mut battle = Battle::new(5, 1, vec![tank(1, 0)], vec![false; 5]);
        let barrier = vec![false, false, true, false, false];
        assert!(battle.set_playable(barrier.iter().map(|v| !v).collect()));
        let step = |b: &mut Battle| b.ground_step((0, 0), (4, 0), 1);
        assert_eq!(battle.with_path_playable_gate(true, step), None);
        assert_eq!(battle.with_path_playable_gate(false, step), Some((1, 0)));
        battle.set_surfaces(barrier, vec![]);
        assert_eq!(step(&mut battle), None);
        assert!(battle.set_mobility(1, MOBILITY_AMPHIBIOUS));
        assert_eq!(step(&mut battle), Some((1, 0)));
        assert!(battle.set_mobility(1, MOBILITY_LAND));
        assert_eq!(step(&mut battle), None);
        battle.set_surfaces(vec![], vec![]);
        assert_eq!(step(&mut battle), Some((1, 0)));
    }

    #[test]
    fn a_new_deck_joins_disconnected_masks_until_it_collapses() {
        let mut battle = Battle::new(
            5,
            1,
            vec![tank(1, 0)],
            vec![false, false, true, false, false],
        );
        let mut grid = Grid::default();
        grid.resize(5, 1);
        assert!(battle.bind_terrain(grid));
        let step = |b: &mut Battle| b.ground_step((0, 0), (4, 0), 1);
        assert_eq!(step(&mut battle), None);
        assert!(battle.set_terrain_bridge(2, 0, BridgeDeck::Low, 0, Some(LandKind::Road)));
        assert_eq!(step(&mut battle), Some((1, 0)));
        assert!(battle.destroy_terrain_bridge(2, 0));
        assert_eq!(step(&mut battle), None);
    }

    #[test]
    fn closest_available_cell_rechecks_traffic_before_resuming() {
        let mut b = Battle::new(
            5,
            3,
            vec![tank(1, 1), tank(2, 2)],
            vec![
                false, false, false, false, false, true, true, true, true, true, false, false,
                false, false, false,
            ],
        );
        b.rebuild_occupancy();
        b.agents[0].order = Order::Move { x: 2, y: 2 };
        let step = |b: &mut Battle| b.ground_step((1, 0), (2, 2), 1);
        assert_eq!(step(&mut b), None);
        let stamp = b.bfs_stamp;
        assert_eq!(step(&mut b), None);
        assert_eq!(b.bfs_stamp, stamp);
        b.units[1].hp = 0;
        b.rebuild_occupancy();
        assert_eq!(step(&mut b), Some((2, 0)));
        assert_eq!(b.ground_step((2, 0), (2, 2), 1), None);
    }

    #[test]
    fn a_better_cell_behind_a_formation_is_reconsidered_when_an_exit_opens() {
        let mut cells = vec![false; 64 * 64];
        cells[31 * 64..32 * 64].fill(true);
        let mut units = vec![tank(1, 15)];
        units[0].y = 30;
        for (x, y) in [(16, 30), (16, 29), (17, 29), (18, 29), (18, 30)] {
            let mut u = tank(units.len() as u32 + 1, x);
            u.y = y;
            units.push(u);
        }
        let mut b = Battle::new(64, 64, units, cells);
        b.rebuild_occupancy();
        b.agents[0].order = Order::Move { x: 17, y: 32 };
        let step = |b: &mut Battle| b.ground_step((15, 30), (17, 32), 1);
        assert_eq!(step(&mut b), None);
        let mover = b.route_mover(0);
        assert!(b.no_surface_progress(30 * 64 + 15, 32 * 64 + 17, &mover, true));
        b.units[1].hp = 0;
        b.rebuild_occupancy();
        assert_eq!(step(&mut b), Some((16, 30)));
    }

    fn channel(start: i32) -> Battle {
        let mut b = Battle::new(15, 3, vec![tank(1, start)], vec![false; 45]);
        b.set_campaign(true);
        b.set_surfaces(vec![true; 45], vec![]);
        let mut grid = Grid::default();
        grid.resize(15, 3);
        for cell in grid.cells_mut() {
            cell.land = LandKind::Water;
        }
        assert!(b.bind_terrain(grid));
        assert!(b.set_mobility(1, MOBILITY_WATER));
        let mut playable = vec![true; 45];
        for row in playable.chunks_mut(15) {
            row[..2].fill(false);
            row[7] = false;
        }
        assert!(b.set_playable(playable));
        b
    }

    #[test]
    fn naval_waypoint_waits_for_a_connected_play_area_and_resumes() {
        let mut b = channel(3);
        b.script_move(SIDE_PLAYER, &[1], 13, 0);
        for _ in 0..80 {
            b.tick();
        }
        assert_eq!((b.units[0].x, b.units[0].y), (3, 0));
        assert_eq!(b.agents[0].order, Order::Move { x: 13, y: 0 });
        let mut area = b.playable.clone();
        area[37] = true;
        assert!(b.reopen_playable(area));
        let mut passed = false;
        for _ in 0..100 {
            b.tick();
            let u = b.units[0];
            assert!(b.cell_playable(u.x, u.y));
            passed |= (u.x, u.y) == (7, 2);
        }
        assert!(passed);
        assert_eq!((b.units[0].x, b.units[0].y), (13, 0));
    }

    #[test]
    fn naval_waypoint_allows_arrivals_departures_and_cancellation() {
        let mut b = channel(0);
        b.script_move(SIDE_PLAYER, &[1], 13, 0);
        for _ in 0..80 {
            b.tick();
        }
        assert!((2..7).contains(&b.units[0].x));
        assert!(!b.order_idle(1));
        b.script_move(SIDE_PLAYER, &[1], 0, 0);
        for _ in 0..80 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 0);
        b.script_move(SIDE_PLAYER, &[1], 13, 0);
        b.script_stop(SIDE_PLAYER, &[1]);
        assert!(b.reopen_playable(vec![true; 45]));
        for _ in 0..80 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 0);
        assert!(b.order_idle(1));
    }

    #[test]
    fn ships_wait_on_their_side_of_a_fixed_barrier_until_a_gap_is_opened() {
        use crate::battle::KIND_BASE;
        for (width, goal) in [(12, 10), (96, 9), (96, 6)] {
            let mut b = Battle::new(
                width,
                width,
                vec![
                    tank(1, 0),
                    Unit {
                        kind: KIND_BASE,
                        ..tank(2, 3)
                    },
                    Unit {
                        kind: KIND_BASE,
                        y: 3,
                        ..tank(3, 3)
                    },
                ],
                vec![false; (width * width) as usize],
            );
            b.set_campaign(true);
            b.set_surfaces(vec![true; (width * width) as usize], vec![]);
            let mut g = Grid::default();
            g.resize(width as u16, width as u16);
            for cell in g.cells_mut() {
                cell.land = LandKind::Water;
            }
            assert!(b.bind_terrain(g));
            assert!(b.set_mobility(1, MOBILITY_WATER));
            assert!(b.reserve_starting_site(2, 1, 3));
            assert!(b.reserve_starting_site(3, 1, width - 3));
            assert_eq!(b.order_move(&[1], goal, 0, false), 1);
            for _ in 0..20 {
                b.tick();
            }
            assert_eq!((b.units[0].x, b.units[0].y), (0, 0));
            assert!(b.order_idle(1));
            // Only the far section disappears. A straight line is still
            // blocked, so this tests cache invalidation as well as the detour.
            assert!(b.remove_structure(3));
            assert_eq!(b.order_move(&[1], goal, 0, false), 1);
            for _ in 0..100 {
                b.tick();
            }
            assert_eq!((b.units[0].x, b.units[0].y), (goal, 0));
        }
    }

    #[test]
    fn a_moving_ship_cannot_seal_a_narrow_channel() {
        let mut b = Battle::new(14, 1, vec![tank(1, 0), tank(2, 3)], vec![false; 14]);
        b.set_campaign(true);
        b.set_surfaces(vec![true; 14], vec![]);
        let mut g = Grid::default();
        g.resize(14, 1);
        for cell in g.cells_mut() {
            cell.land = LandKind::Water;
        }
        assert!(b.bind_terrain(g));
        for id in [1, 2] {
            assert!(b.set_mobility(id, MOBILITY_WATER));
        }
        assert_eq!(b.order_move(&[1], 11, 0, false), 1);
        for _ in 0..12 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 2);
        assert!(!b.order_idle(1));
        assert_eq!(b.order_move(&[2], 13, 0, false), 1);
        for _ in 0..100 {
            b.tick();
        }
        assert_eq!(b.units[0].x, 11);
    }
}
