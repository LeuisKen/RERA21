//! Deterministic 8-neighbour ground path first-step for scaled movers.
//! Cardinal edge cost 1000, diagonal 1414; octile heuristic with +200 on
//! heading change (heuristic only). Straight / pure-diagonal clear runs
//! short-circuit before A*.

use super::Order;
use super::{Battle, MOBILITY_FLY};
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
#[derive(Default)]
pub(super) struct Scratch {
    heap: BinaryHeap<Open>,
    g: Vec<u32>,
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
    /// First step of a ground (non-fly) path from `start` toward `goal`.
    ///
    /// Clear axis-aligned or pure-diagonal corridors return the first cell
    /// without A*. Mixed headings and blocked corridors use stamped 8-neighbour
    /// A*. Ordinary [`Order::Move`] uses best-effort: after the open set is
    /// exhausted, backtrack from the closest reached cell when that cell is
    /// strictly nearer than `start`; other orders stay strict (`None`).
    pub(super) fn ground_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
    ) -> Option<(i32, i32)> {
        if start == goal {
            return None;
        }
        if !self.in_bounds(start.0, start.1) || !self.in_bounds(goal.0, goal.1) {
            return None;
        }
        let mode = self.mobility_of(id);
        if mode == MOBILITY_FLY {
            // Fly keeps the legacy 4-neighbour branch; this helper is ground-only.
            return None;
        }
        if let Some(step) = self.ground_clear_line(start, goal, id, mode) {
            return Some(step);
        }
        self.ground_astar_step(start, goal, id, mode)
    }

    /// Full-run clear cardinal or pure-diagonal corridor → first step.
    fn ground_clear_line(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
        mode: u8,
    ) -> Option<(i32, i32)> {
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
        let mut first: Option<(i32, i32)> = None;
        let mut prev_i = self.cell_index(x, y)?;
        loop {
            let nx = x + sx;
            let ny = y + sy;
            let ni = self.cell_index(nx, ny)?;
            if !self.ground_edge_ok(prev_i, ni, mode, id) {
                return None;
            }
            if first.is_none() {
                first = Some((nx, ny));
            }
            x = nx;
            y = ny;
            prev_i = ni;
            if x == goal.0 && y == goal.1 {
                return first;
            }
        }
    }

    fn ground_astar_step(
        &mut self,
        start: (i32, i32),
        goal: (i32, i32),
        id: u32,
        mode: u8,
    ) -> Option<(i32, i32)> {
        let start_i = self.cell_index(start.0, start.1)?;
        let goal_i = self.cell_index(goal.0, goal.1)?;
        if !self.ground_cell_ok(goal_i, mode, id) {
            return None;
        }

        let best_effort = self
            .index_of(id)
            .is_some_and(|i| matches!(self.agents[i].order, Order::Move { .. }));

        let cells = self.cell_count();
        // TODO(compat): large sealed goals still expand broadly; add a reverse
        // sealed probe / expansion budget once map-scale limits are fixed.
        self.bfs_stamp = self.bfs_stamp.wrapping_add(1);
        if self.bfs_stamp == 0 {
            self.bfs_seen.fill(0);
            self.bfs_stamp = 1;
        }
        let stamp = self.bfs_stamp;
        self.ground_path.ensure(cells);
        self.ground_path.heap.clear();

        self.bfs_seen[start_i] = stamp;
        self.bfs_parent[start_i] = -1;
        self.ground_path.g[start_i] = 0;
        let h0 = octile_h(start.0, start.1, goal.0, goal.1);
        self.ground_path.heap.push(Open {
            f: h0,
            g: 0,
            cell: start_i as u32,
        });

        let mut best_i = start_i;
        let mut best_h = h0;
        let mut found = false;
        while let Some(Open { g, cell, .. }) = self.ground_path.heap.pop() {
            let cur = cell as usize;
            if g != self.ground_path.g[cur] {
                continue;
            }
            if cur == goal_i {
                found = true;
                break;
            }
            let (cx, cy) = self.cell_xy(cur);
            let parent_travel = parent_travel(self.bfs_parent[cur], cx, cy, self.width);
            for &(ox, oy) in &NEIGH8 {
                let nx = cx + ox;
                let ny = cy + oy;
                let Some(ni) = self.cell_index(nx, ny) else {
                    continue;
                };
                let step = if ox != 0 && oy != 0 {
                    COST_DIAG
                } else {
                    COST_ORTH
                };
                let ng = match g.checked_add(step) {
                    Some(v) => v,
                    None => continue,
                };
                // Skip stamp-hit non-improving nodes before the read-only edge check.
                if self.bfs_seen[ni] == stamp && ng >= self.ground_path.g[ni] {
                    continue;
                }
                if !self.ground_edge_ok(cur, ni, mode, id) {
                    continue;
                }
                self.bfs_seen[ni] = stamp;
                self.bfs_parent[ni] = cur as i32;
                // g is edge costs only; turn penalty stays out of g.
                self.ground_path.g[ni] = ng;
                let travel = (ox, oy);
                let h = move_h(octile_h(nx, ny, goal.0, goal.1), parent_travel, travel);
                // bestEffort ranks by h = f−g (includes turn), not bare goal octile.
                if h < best_h {
                    best_h = h;
                    best_i = ni;
                }
                let f = ng.saturating_add(h);
                self.ground_path.heap.push(Open {
                    f,
                    g: ng,
                    cell: ni as u32,
                });
            }
        }
        let end_i = if found {
            goal_i
        } else if best_effort && best_i != start_i {
            best_i
        } else {
            return None;
        };
        // Walk parents back to the step after start.
        let mut cur = end_i as i32;
        let mut prev = self.bfs_parent[end_i];
        while prev >= 0 && prev != start_i as i32 {
            cur = prev;
            prev = self.bfs_parent[cur as usize];
        }
        if prev != start_i as i32 {
            return None;
        }
        Some(self.cell_xy(cur as usize))
    }

    #[inline]
    fn ground_edge_ok(&self, from: usize, to: usize, mode: u8, id: u32) -> bool {
        if !self.ground_cell_ok(to, mode, id) {
            return false;
        }
        if !self.ground_levels.is_empty() {
            let a = self.ground_levels[from];
            let b = self.ground_levels[to];
            if a.abs_diff(b) > 1 {
                return false;
            }
        }
        true
    }

    #[inline]
    fn ground_cell_ok(&self, cell: usize, mode: u8, id: u32) -> bool {
        // Indexed terrain check honours `path_playable_gate` so ordinary routes
        // cannot cut through unplayable cells; script moves clear the gate first.
        if !self.terrain_passable_at(cell, mode) {
            return false;
        }
        !self.route_layer_blocked(cell, mode, id)
    }
}

impl Scratch {
    fn ensure(&mut self, cells: usize) {
        if self.g.len() < cells {
            self.g.resize(cells, 0);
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

// TODO(compat): bridge upper/lower layers, vehicle inertia curves, infantry
// sub-cells, terrain speed multipliers, legacy scale==0 routing, and AI threat
// paths are out of scope for this ground helper; replace when those surfaces exist.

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
}
