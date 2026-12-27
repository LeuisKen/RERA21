//! Playable-cell mask for player pathing and placement.
//!
//! Empty mask = legacy (full map). A bound mask does not rewrite terrain, void,
//! structures, vision, or scripts. Path helpers consult [`Battle::path_playable_gate`]
//! via [`Battle::terrain_passable`] so reinforce / reserve stay full-map unless gated.

use super::Battle;
use alloc::vec::Vec;

impl Battle {
    /// Bind a row-major playable mask (`true` = playable). Length must equal the
    /// cell count; otherwise leaves state unchanged. Only accepted at tick 0
    /// (same gate as the match session wrapper). Does not edit blocked / water /
    /// void / occupancy. Invalidates the reusable flow field so gated and ungated
    /// path caches cannot share a generation.
    pub fn set_playable(&mut self, cells: Vec<bool>) -> bool {
        self.tick == 0 && self.reopen_playable(cells)
    }

    /// Replace the mask in a running battle, for a mission that opens or closes
    /// parts of its map. Orders already given keep their destinations.
    pub fn reopen_playable(&mut self, cells: Vec<bool>) -> bool {
        if cells.len() != self.cell_count() {
            return false;
        }
        self.playable = cells;
        // A map change establishes a new boundary even for stationary objects.
        for ui in 0..self.units.len() {
            self.agents[ui].search_entered = self.reached_search_area(ui);
        }
        self.invalidate_path_caches();
        true
    }

    /// New arrivals can be queried before their first object visit.
    #[inline]
    pub(super) fn entered_play_area(&self, ui: usize) -> bool {
        self.agents[ui].search_entered || !self.has_playable_mask() || self.reached_search_area(ui)
    }

    /// Check the actual occupied cell, not a reservation for the next stride.
    pub(super) fn reached_search_area(&self, ui: usize) -> bool {
        let u = &self.units[ui];
        if u.hp <= 0 {
            return false;
        }
        let a = &self.agents[ui];
        if a.motion.stride > 0 && a.move_cooldown > 0 {
            return self
                .sight_origin(ui)
                .is_some_and(|[x, y, _]| self.cell_playable(x, y));
        }
        self.cell_playable(u.x, u.y)
    }

    /// Whether a playable mask is bound (non-empty).
    #[inline]
    pub(super) fn has_playable_mask(&self) -> bool {
        !self.playable.is_empty()
    }

    /// Playable query. No mask → every in-map cell is treated as playable.
    /// Out of map → `false` when a mask is bound; `true` when unrestricted.
    #[inline]
    pub fn cell_playable(&self, x: i32, y: i32) -> bool {
        if self.playable.is_empty() {
            return true;
        }
        match self.cell_index(x, y) {
            Some(i) => self.playable.get(i).copied().unwrap_or(false),
            None => false,
        }
    }

    /// A naval reinforcement can start outside the current play area, and
    /// an exit waypoint can lead out of it. Neither grants a shortcut
    /// between two separate bodies of water inside the mission boundary.
    pub(super) fn naval_waypoint_inside(&self, ui: usize) -> bool {
        let a = &self.agents[ui];
        a.mobility == super::MOBILITY_WATER
            && a.path_outside
            && a.outside_source == super::MoveSource::Script
            && matches!(a.order, super::Order::Move { x, y } if self.cell_playable(x, y))
            && self.entered_play_area(ui)
    }

    /// Player Move / AttackMove destination gate: with a mask, reject cells outside
    /// the playable area (and off-map). Without a mask, defer to legacy callers.
    #[inline]
    pub(super) fn player_dest_playable(&self, x: i32, y: i32) -> bool {
        if self.playable.is_empty() {
            return true;
        }
        self.cell_playable(x, y)
    }

    /// Run `body` with the path playable gate set for restricted routing.
    /// Restores the previous gate value afterward.
    pub(super) fn with_path_playable_gate<R>(
        &mut self,
        restrict: bool,
        body: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let prev = self.path_playable_gate;
        self.path_playable_gate = restrict && self.has_playable_mask();
        let out = body(self);
        self.path_playable_gate = prev;
        out
    }
}

#[cfg(test)]
mod tests;
