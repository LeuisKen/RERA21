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
mod tests {
    use super::super::{
        Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ENEMY, SIDE_PLAYER, Unit,
        default_hp,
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

    fn open(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w as usize) * (h as usize)]
    }

    fn mask_rect(w: i32, h: i32, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<bool> {
        let mut m = vec![false; (w as usize) * (h as usize)];
        for y in y0..=y1 {
            for x in x0..=x1 {
                if let Some(i) = (y >= 0 && x >= 0 && x < w && y < h)
                    .then_some((y as usize) * (w as usize) + (x as usize))
                {
                    m[i] = true;
                }
            }
        }
        m
    }

    #[test]
    fn set_playable_rejects_wrong_length_keeps_prior() {
        let mut b = Battle::new(
            4,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 2),
            ],
            open(4, 3),
        );
        assert!(!b.set_playable(vec![true; 11]));
        assert!(!b.set_playable(vec![true; 13]));
        assert!(!b.set_playable(Vec::new()));
        assert!(b.playable.is_empty());
        let ok = mask_rect(4, 3, 0, 0, 2, 2);
        assert!(b.set_playable(ok.clone()));
        assert_eq!(b.playable, ok);
        assert!(!b.set_playable(vec![false; 5]));
        assert_eq!(b.playable, ok, "failed bind must not clear prior mask");
    }

    #[test]
    fn move_and_attack_move_reject_unplayable_without_cancel() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open(6, 3),
        );
        assert!(b.set_playable(mask_rect(6, 3, 0, 0, 3, 2)));
        b.move_to(&[1], 2, 1);
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Move { x: 2, y: 1 }));
        let saved = b.agents[i].order;
        // Outside playable but on map: reject and keep prior order.
        b.move_to(&[1], 5, 1);
        assert_eq!(b.agents[i].order, saved);
        b.attack_move(&[1], 5, 0);
        assert_eq!(b.agents[i].order, saved);
        // Inside playable still accepted.
        b.move_to(&[1], 3, 1);
        assert!(matches!(b.agents[i].order, Order::Move { x: 3, y: 1 }));
    }

    #[test]
    fn path_detours_unplayable_corridor_not_shortcut() {
        // Playable is a U-shape: left column, bottom row, right column.
        // Unplayable mid cells would be a straight shortcut.
        // Enemy base sits in the unplayable pocket so it does not seal the rim
        // and does not auto-fire on the mover.
        let w = 5;
        let h = 3;
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open(w, h),
        );
        let mut m = vec![false; (w * h) as usize];
        for y in 0..h {
            m[(y as usize) * (w as usize)] = true; // x=0
            m[(y as usize) * (w as usize) + 4] = true; // x=4
        }
        for x in 0..w {
            m[2 * (w as usize) + (x as usize)] = true; // y=2
        }
        assert!(b.set_playable(m));
        b.move_to(&[1], 4, 0);
        let mut saw_bottom = false;
        // Infantry period 5: U-rim needs ~8 steps; allow ample ticks.
        for _ in 0..80 {
            let i = b.index_of(1).unwrap();
            let u = b.units[i];
            assert!(
                b.cell_playable(u.x, u.y),
                "player path left playable mask at ({}, {})",
                u.x,
                u.y
            );
            if u.y == 2 {
                saw_bottom = true;
            }
            if u.x == 4 && u.y == 0 {
                break;
            }
            // Mid shortcut cells (1..3, y=0/1) must stay unused.
            if u.y < 2 && u.x >= 1 && u.x <= 3 {
                panic!("took unplayable shortcut at ({}, {})", u.x, u.y);
            }
            b.tick();
        }
        let u = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((u.x, u.y), (4, 0), "must arrive via playable rim");
        assert!(saw_bottom, "must detour along the playable bottom rim");
        assert_eq!(
            b.units().iter().find(|u| u.id == 2).unwrap().hp,
            default_hp(KIND_BASE),
            "enemy base must not engage the detouring unit"
        );
    }

    #[test]
    fn set_playable_invalidates_flow_and_gate_splits_cache() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            ],
            open(4, 1),
        );
        assert!(b.set_playable(vec![true, true, true, false]));
        // Warm an ungated field this tick.
        let warm = b.with_path_playable_gate(false, |b| b.field_step((0, 0), (2, 0), 1));
        assert!(warm.is_some());
        assert!(b.flow.ready && !b.flow.playable_gated);
        // Same tick, gated request must not reuse the ungated field.
        let gated = b.with_path_playable_gate(true, |b| b.field_step((0, 0), (1, 0), 1));
        assert!(
            gated.is_none(),
            "playable-gated path must not reuse ungated script field"
        );
        // Rebinding the mask drops any ready field.
        b.flow.ready = true;
        assert!(b.set_playable(vec![true; 4]));
        assert!(!b.flow.ready);
    }

    #[test]
    fn multi_cell_place_requires_playable_reserve_does_not() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 4, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_TANK, 1, 1),
            ],
            open(6, 4),
        );
        // Playable only left half; building at x=4 sits outside.
        assert!(b.set_playable(mask_rect(6, 4, 0, 0, 2, 3)));
        assert!(
            b.reserve_structure(1, 2, 2),
            "initial map building may occupy full map"
        );
        assert!(
            !b.can_place(4, 1, 2, 2),
            "player place rejects unplayable footprint"
        );
        assert!(
            b.can_place(0, 2, 2, 2),
            "player place allows playable footprint"
        );
        // Expand morph origin outside playable must fail.
        assert!(!b.morph_unit(3, 4, 1, KIND_BASE, default_hp(KIND_BASE), 2, 2));
        assert!(b.morph_unit(3, 0, 1, KIND_BASE, default_hp(KIND_BASE), 2, 2));
    }

    #[test]
    fn script_move_enters_from_unplayable_then_player_restricted() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 0, 1),
            ],
            open(6, 2),
        );
        assert!(b.set_playable(mask_rect(6, 2, 0, 0, 3, 1)));
        b.set_campaign(true);
        // Script may target / path outside the mask.
        b.script_move(SIDE_PLAYER, &[1], 5, 1);
        let i = b.index_of(1).unwrap();
        assert!(b.agents[i].path_outside);
        assert!(matches!(b.agents[i].order, Order::Move { x: 5, y: 1 }));
        b.tick();
        let u = b.units().iter().find(|u| u.id == 1).unwrap();
        assert_eq!((u.x, u.y), (5, 1));
        // Second leg is four cells with residual infantry move cooldown (period 5).
        b.script_move(SIDE_PLAYER, &[1], 2, 0);
        let i = b.index_of(1).unwrap();
        assert!(b.agents[i].path_outside);
        let mut prev = (5, 1);
        let mut steps = 0u32;
        for _ in 0..40 {
            b.tick();
            let u = b.units().iter().find(|u| u.id == 1).unwrap();
            let cur = (u.x, u.y);
            if cur != prev {
                steps += 1;
                let dx = (cur.0 - prev.0).abs();
                let dy = (cur.1 - prev.1).abs();
                assert!(
                    dx + dy == 1,
                    "script entry must step cell-by-cell, {:?} -> {:?}",
                    prev,
                    cur
                );
                prev = cur;
            }
            if cur == (2, 0) {
                break;
            }
        }
        assert_eq!(prev, (2, 0), "script must enter playable at (2, 0)");
        assert_eq!(steps, 4, "second script leg must walk exactly four cells");
        // Arrival clears the script-outside flag without test overrides.
        let i = b.index_of(1).unwrap();
        assert!(b.order_idle(1));
        assert!(!b.agents[i].path_outside);
        // Prior player order must survive a rejected out-of-mask command.
        b.move_to(&[1], 1, 0);
        let i = b.index_of(1).unwrap();
        let saved = b.agents[i].order;
        assert!(matches!(saved, Order::Move { x: 1, y: 0 }));
        b.move_to(&[1], 5, 0);
        assert_eq!(
            b.agents[i].order, saved,
            "unplayable player move must not replace the prior order"
        );
        b.attack_move(&[1], 5, 1);
        assert_eq!(
            b.agents[i].order, saved,
            "unplayable attack-move must not replace the prior order"
        );
        // Valid in-mask order restores restricted player pathing.
        b.move_to(&[1], 0, 0);
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Move { x: 0, y: 0 }));
        assert!(!b.agents[i].path_outside);
    }

    #[test]
    fn reinforce_may_land_outside_playable() {
        let mut b = Battle::new(
            5,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 0, 1),
            ],
            open(5, 2),
        );
        assert!(b.set_playable(mask_rect(5, 2, 0, 0, 2, 1)));
        assert!(b.reinforce(u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 0)));
        let u = b.units().iter().find(|u| u.id == 3).unwrap();
        assert!(
            !b.cell_playable(u.x, u.y) || (u.x, u.y) == (4, 0),
            "reinforce uses full map; preferred cell ({}, {})",
            u.x,
            u.y
        );
        assert_eq!((u.x, u.y), (4, 0));
    }

    #[test]
    fn set_playable_only_at_tick_zero() {
        let mut b = Battle::new(
            3,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
            ],
            open(3, 2),
        );
        let first = mask_rect(3, 2, 0, 0, 1, 1);
        assert!(b.set_playable(first.clone()));
        assert_eq!(b.playable, first);
        b.tick();
        assert_eq!(b.tick_count(), 1);
        assert!(
            !b.set_playable(vec![true; 6]),
            "mask bind must refuse after tick 0"
        );
        assert_eq!(b.playable, first, "failed late bind must keep prior mask");
    }

    #[test]
    fn attack_and_stop_clear_script_path_outside() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 0, 1),
            ],
            open(6, 2),
        );
        assert!(b.set_playable(mask_rect(6, 2, 0, 0, 3, 1)));
        b.set_campaign(true);
        b.script_move(SIDE_PLAYER, &[1], 5, 1);
        let i = b.index_of(1).unwrap();
        assert!(b.agents[i].path_outside);
        // Attack replaces the script move and must drop the outside flag.
        b.attack(&[1], 2);
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Attack { target: 2 }));
        assert!(!b.agents[i].path_outside);
        // Fresh script move, then script stop also clears the flag.
        b.script_move(SIDE_PLAYER, &[1], 5, 1);
        let i = b.index_of(1).unwrap();
        assert!(b.agents[i].path_outside);
        b.script_stop(SIDE_PLAYER, &[1]);
        let i = b.index_of(1).unwrap();
        assert!(b.order_idle(1));
        assert!(!b.agents[i].path_outside);
        // Script attack likewise must not inherit a prior outside move flag.
        b.script_move(SIDE_PLAYER, &[1], 4, 0);
        let i = b.index_of(1).unwrap();
        assert!(b.agents[i].path_outside);
        b.script_attack(SIDE_PLAYER, &[1], 2);
        let i = b.index_of(1).unwrap();
        assert!(matches!(b.agents[i].order, Order::Attack { target: 2 }));
        assert!(!b.agents[i].path_outside);
    }
}
