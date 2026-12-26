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
        self.invalidate_path_caches();
        true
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
