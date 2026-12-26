//! Reuse the first few cells of a long, complete ground detour. The route
//! belongs to one vehicle, never to a whole formation. Only the geometry
//! survives between searches: occupancy and reservations are always live.

use super::{Battle, MoverFacts, Order, SpeedClass, WallPass, unpack_deck};
use alloc::collections::VecDeque;

type Point = (i32, i32);
const PREFIX: usize = 32;
const MIN_DISTANCE: u32 = 16;
pub(super) const MIN_EXPANDED: usize = 1024;
pub(super) const MIN_EXTRA_COST: u32 = 8 * super::CELL_COST;

pub(super) struct Plan {
    goal: usize,
    gated: bool,
    speed: SpeedClass,
    walls: WallPass,
    // Current cell followed by upcoming cells, in travel order.
    cells: VecDeque<u32>,
}

impl Battle {
    /// Plans affect later choices even if the next two cells remain free.
    /// Hash logical order only, independent of deque layout and allocation.
    pub(in crate::battle) fn stamp_detours(&self, mix: &mut impl FnMut(u32)) {
        let plans = &self.ground_path.detours;
        if plans.is_empty() {
            return;
        }
        mix(plans.len() as u32);
        for (&id, plan) in plans {
            mix(id);
            mix(plan.goal as u32);
            mix(u32::from(plan.gated));
            mix(plan.speed as u32);
            mix(plan.walls as u32);
            mix(plan.cells.len() as u32);
            for &cell in &plan.cells {
                mix(cell);
            }
        }
    }

    pub(super) fn detour_move(&self, i: usize, start: Point, goal: Point) -> bool {
        self.is_ground_drive(i)
            && !self.is_ship_drive(i)
            && start.0.abs_diff(goal.0).max(start.1.abs_diff(goal.1)) >= MIN_DISTANCE
            && (self.units[i].x, self.units[i].y) == start
            && matches!(self.agents[i].order, Order::Move { x, y } if (x, y) == goal)
    }

    pub(super) fn remember_detour(&mut self, start: usize, end: usize, mover: &MoverFacts) {
        let Some(grid) = self.terrain_grid() else {
            return;
        };
        let mut node = end;
        let mut cells = VecDeque::with_capacity(PREFIX + 1);
        // Parent pointers run backwards. Limit storage even on very long paths.
        loop {
            let (cell, deck) = unpack_deck(node);
            if deck || grid.cells()[cell].has_bridge() {
                return;
            }
            if cells.len() > PREFIX {
                cells.pop_back();
            }
            cells.push_front(cell as u32);
            if node == start {
                break;
            }
            let Ok(parent) = usize::try_from(self.ground_path.parent[node]) else {
                return;
            };
            node = parent;
        }
        self.ground_path.detours.insert(
            mover.id,
            Plan {
                goal: unpack_deck(end).0,
                gated: self.path_playable_gate,
                speed: mover.speed,
                walls: mover.crush_walls,
                cells,
            },
        );
    }

    pub(super) fn detour_step(
        &mut self,
        start: Point,
        goal: Point,
        mover: &MoverFacts,
    ) -> Option<Point> {
        let from = self.cell_index(start.0, start.1)?;
        let target = self.cell_index(goal.0, goal.1)?;
        let plan = self.ground_path.detours.get_mut(&mover.id)?;
        // A turn can keep the current cell for multiple updates. A committed
        // bend can also reserve two consecutive cells between search calls.
        for _ in 0..2 {
            if plan.cells.front().copied() == Some(from as u32) {
                break;
            }
            plan.cells.pop_front();
        }
        let usable = plan.goal == target
            && plan.gated == self.path_playable_gate
            && plan.speed == mover.speed
            && plan.walls == mover.crush_walls
            && plan.cells.front().copied() == Some(from as u32)
            && plan.cells.len() >= 3;
        if !usable {
            self.ground_path.detours.remove(&mover.id);
            return None;
        }
        let (mut first, mut second) = (plan.cells[1] as usize, plan.cells[2] as usize);
        let third = plan.cells.get(3).copied().map(|c| c as usize);
        if self.unit_on_bridge(mover.id) || !self.ground_cell_ok_at(target, false, mover) {
            self.ground_path.detours.remove(&mover.id);
            return None;
        }
        if self.ground_edge_arrive(from, first, false, mover) != Some(false) {
            let Some(alt) = self.alternate_middle(from, first, second, mover) else {
                self.ground_path.detours.remove(&mover.id);
                return None;
            };
            self.ground_path.detours.get_mut(&mover.id)?.cells[1] = alt as u32;
            first = alt;
        } else if self.ground_edge_arrive(first, second, false, mover) != Some(false) {
            let Some(alt) = third
                .and_then(|to| self.alternate_middle(first, second, to, mover))
                .filter(|&v| v != from)
            else {
                self.ground_path.detours.remove(&mover.id);
                return None;
            };
            self.ground_path.detours.get_mut(&mover.id)?.cells[2] = alt as u32;
            second = alt;
        }
        self.ground_path.last_arrive_bridge = false;
        self.ground_lookahead(from, first, second);
        Some(self.cell_xy(first))
    }

    // A vehicle temporarily claimed one cell. Keep the same two-edge span
    // only if another full-speed ground square can join its endpoints.
    fn alternate_middle(
        &self,
        from: usize,
        blocked: usize,
        to: usize,
        mover: &MoverFacts,
    ) -> Option<usize> {
        let (x, y) = self.cell_xy(from);
        let (gx, gy) = self.cell_xy(to);
        let grid = self.terrain_grid()?;
        super::NEIGH8.iter().find_map(|&(dx, dy)| {
            let (nx, ny) = (x + dx, y + dy);
            if gx.abs_diff(nx).max(gy.abs_diff(ny)) != 1 {
                return None;
            }
            let cell = self.cell_index(nx, ny)?;
            if cell == blocked
                || grid.cells()[cell].has_bridge()
                || grid.cells()[cell].wall
                || grid.passable_speed(nx, ny, mover.speed, false, false, mover.crush_walls) < 1000
            {
                return None;
            }
            (self.ground_edge_arrive(from, cell, false, mover) == Some(false)
                && self.ground_edge_arrive(cell, to, false, mover) == Some(false))
            .then_some(cell)
        })
    }
}

#[cfg(test)]
mod tests;
