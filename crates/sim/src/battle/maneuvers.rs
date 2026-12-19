//! Attack-move, hold-ground guard, and scatter maneuvers for player orders.
//! Parent `Battle` owns `Agent::maneuver`, tick wiring, and clear sites.

use alloc::vec::Vec;

use super::{Battle, KIND_BASE, MOBILITY_FLY, Order, SIDE_ENEMY, SIDE_PLAYER, chebyshev};

/// Persistent route / stance layered on top of [`Order`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Maneuver {
    None,
    /// Attack-move destination (formation cell). Resume after temporary Guard.
    Advance {
        x: i32,
        y: i32,
    },
    /// Manual hold-ground: keep auto-acquiring in-range enemies without chase.
    Hold,
}

impl Battle {
    /// Attack-move living player units toward `(x, y)`. Rejects non-player / missing /
    /// dead ids and out-of-bounds, unplayable, or extreme coordinates without changing orders.
    pub fn attack_move(&mut self, ids: &[u32], x: i32, y: i32) {
        if self.winner.is_some() {
            return;
        }
        if x == i32::MIN || y == i32::MIN || x == i32::MAX || y == i32::MAX {
            return;
        }
        if !self.in_bounds(x, y) {
            return;
        }
        // Playable-mask destinations: reject before canceling prior orders.
        if !self.player_dest_playable(x, y) {
            return;
        }
        if !self.player_command_ids_ok(ids) {
            return;
        }
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.agents[i].garrison_target = None;
            }
        }
        // Legal attack-move undeploys braced infantry before pathing.
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.leave_stance(i);
            }
        }
        // Formation + Move orders; unarmed mobiles still receive a path.
        self.move_to(ids, x, y);
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            // Explicit player order wakes sleep / drops hunt.
            self.agents[i].sleeping = false;
            self.agents[i].hunting = false;
            // Recipients always drop prior maneuver; only pathing units Advance.
            if let Order::Move { x: dx, y: dy } = self.agents[i].order {
                self.agents[i].maneuver = Maneuver::Advance { x: dx, y: dy };
            } else {
                self.agents[i].maneuver = Maneuver::None;
            }
        }
    }

    /// Manual hold-ground for living player units. Rejects foreign / missing / dead ids
    /// without changing any orders. Does not undeploy braced infantry (hold in place).
    pub fn guard(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        if !self.player_command_ids_ok(ids) {
            return;
        }
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            self.agents[i].garrison_target = None;
            self.agents[i].order = Order::Idle;
            self.agents[i].retaliate = false;
            self.agents[i].path_outside = false;
            self.agents[i].maneuver = Maneuver::Hold;
            // Explicit player order wakes sleep / drops hunt.
            self.agents[i].sleeping = false;
            self.agents[i].hunting = false;
        }
    }

    /// Scatter living player ground mobiles outward from the group center.
    /// Ignores flyers and buildings. Rejects foreign / missing / dead ids atomically.
    pub fn scatter(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        if !self.player_command_ids_ok(ids) {
            return;
        }
        self.cancel_boarding(ids);
        self.cancel_capture(ids);
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.agents[i].garrison_target = None;
            }
        }
        // Legal scatter undeploys braced infantry before dispersing.
        for &id in ids {
            if let Some(i) = self.index_of(id) {
                self.leave_stance(i);
            }
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if !self.unit_mobile(i) || self.units[i].kind == KIND_BASE {
                continue;
            }
            if self.agents[i].mobility == MOBILITY_FLY {
                continue;
            }
            self.order_ids.push(id);
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return;
        }

        let mut sum_x: i64 = 0;
        let mut sum_y: i64 = 0;
        for &id in &self.order_ids {
            let i = self.index_of(id).unwrap();
            sum_x += i64::from(self.units[i].x);
            sum_y += i64::from(self.units[i].y);
        }
        let n = self.order_ids.len() as i64;
        let cx = (sum_x / n) as i32;
        let cy = (sum_y / n) as i32;

        self.ensure_occupancy();
        self.dests.clear();
        self.dests.reserve(self.order_ids.len());
        let mut claimed: Vec<usize> = Vec::new();
        self.with_path_playable_gate(true, |b| {
            for (slot, &id) in b.order_ids.iter().enumerate() {
                let i = b.index_of(id).unwrap();
                let ux = b.units[i].x;
                let uy = b.units[i].y;
                let mode = b.agents[i].mobility;
                let (sx, sy) = scatter_seed(ux, uy, cx, cy, slot);
                let cell = b
                    .first_free_spiral_for_claim(sx, sy, mode, &claimed)
                    .or_else(|| b.first_free_spiral_for_claim(ux, uy, mode, &claimed))
                    .unwrap_or((ux, uy));
                if let Some(ci) = b.cell_index(cell.0, cell.1) {
                    claimed.push(ci);
                }
                b.dests.push(cell);
            }
        });

        for (n, &id) in self.order_ids.iter().enumerate() {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let (dx, dy) = self.dests[n];
            self.agents[i].order = Order::Move { x: dx, y: dy };
            self.agents[i].retaliate = false;
            self.agents[i].path_outside = false;
            self.agents[i].maneuver = Maneuver::None;
            // Explicit player order wakes sleep / drops hunt.
            self.agents[i].sleeping = false;
            self.agents[i].hunting = false;
        }
    }

    /// Clear maneuver state by agent index.
    pub(super) fn clear_maneuver(&mut self, ui: usize) {
        if ui < self.agents.len() {
            self.agents[ui].maneuver = Maneuver::None;
        }
    }

    /// Drive Advance / Hold against the current targeting index (read-only queries).
    /// Called after [`Battle::prepare_targeting_index`] and before [`Battle::base_defense`].
    pub(super) fn update_maneuvers(&mut self) {
        for ui in 0..self.units.len() {
            if self.units[ui].hp <= 0 {
                continue;
            }
            match self.agents[ui].maneuver {
                Maneuver::None => {}
                Maneuver::Advance { x, y } => self.update_advance(ui, x, y),
                Maneuver::Hold => self.update_hold(ui),
            }
        }
    }

    fn update_advance(&mut self, ui: usize, dest_x: i32, dest_y: i32) {
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        if ux == dest_x && uy == dest_y {
            // Arrived: do not resume attack-move after this point.
            self.agents[ui].maneuver = Maneuver::None;
            return;
        }

        match self.agents[ui].order {
            Order::Guard { target } => {
                if !self.maneuver_target_valid(ui, target) {
                    self.agents[ui].order = Order::Move {
                        x: dest_x,
                        y: dest_y,
                    };
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Move { .. } | Order::Idle => {
                if let Some(target) = self.pick_maneuver_target(ui) {
                    self.agents[ui].order = Order::Guard { target };
                    self.agents[ui].retaliate = false;
                    return;
                }
                if matches!(self.agents[ui].order, Order::Idle) {
                    self.agents[ui].order = Order::Move {
                        x: dest_x,
                        y: dest_y,
                    };
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Attack { .. } => {
                // Explicit attack supersedes advance; clear sites drop the maneuver.
            }
        }
    }

    fn update_hold(&mut self, ui: usize) {
        match self.agents[ui].order {
            Order::Idle => {
                if let Some(target) = self.pick_maneuver_target(ui) {
                    self.agents[ui].order = Order::Guard { target };
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Guard { target } => {
                if !self.maneuver_target_valid(ui, target) {
                    // Drop to Idle; resolve_movement also clears chase. Reacquire next tick.
                    self.agents[ui].order = Order::Idle;
                    self.agents[ui].retaliate = false;
                }
            }
            Order::Move { .. } => {
                // Hold is in-place; cancel leftover walk then reacquire.
                self.agents[ui].order = Order::Idle;
                self.agents[ui].retaliate = false;
                if let Some(target) = self.pick_maneuver_target(ui) {
                    self.agents[ui].order = Order::Guard { target };
                }
            }
            Order::Attack { .. } => {}
        }
    }

    fn pick_maneuver_target(&self, ui: usize) -> Option<u32> {
        if !self.has_weapon(ui) {
            return None;
        }
        // Configured skirmish ignores the side hint inside targeting (hostile pass).
        let target = self.nearest_living_in_weapon_range(ui, SIDE_ENEMY)?;
        let ti = self.index_of(target)?;
        if !self.can_engage_target(ui, ti) {
            return None;
        }
        Some(target)
    }

    /// Living enemy still in selected-weapon range (no chase).
    fn maneuver_target_valid(&self, ui: usize, target: u32) -> bool {
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if self.units[ti].hp <= 0 {
            return false;
        }
        let foe_ok = if self.skirmish_configured() {
            self.hostile(self.units[ui].side, self.units[ti].side)
        } else {
            self.units[ti].side == SIDE_ENEMY
        };
        if !foe_ok {
            return false;
        }
        if !self.can_engage_target(ui, ti) {
            return false;
        }
        let dist = chebyshev(
            self.units[ui].x,
            self.units[ui].y,
            self.units[ti].x,
            self.units[ti].y,
        );
        self.in_attack_range(ui, ti, dist)
    }

    /// Every id must be a living player unit; otherwise the whole command is rejected.
    fn player_command_ids_ok(&self, ids: &[u32]) -> bool {
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                return false;
            };
            let u = self.units[i];
            if u.side != SIDE_PLAYER || u.hp <= 0 {
                return false;
            }
        }
        true
    }
}

/// One step outward from the group center; stacked-on-center uses a stable cardinal.
fn scatter_seed(ux: i32, uy: i32, cx: i32, cy: i32, slot: usize) -> (i32, i32) {
    let dx = ux.saturating_sub(cx);
    let dy = uy.saturating_sub(cy);
    if dx == 0 && dy == 0 {
        return match slot % 4 {
            0 => (ux.saturating_add(1), uy),
            1 => (ux, uy.saturating_add(1)),
            2 => (ux.saturating_sub(1), uy),
            _ => (ux, uy.saturating_sub(1)),
        };
    }
    (
        ux.saturating_add(dx.signum()),
        uy.saturating_add(dy.signum()),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, Order, SIDE_ENEMY, SIDE_PLAYER,
        TARGETS_ALL, Unit, UnitSpec, WeaponSpec, default_hp,
    };
    use super::Maneuver;
    use crate::battle::Battle;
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
        vec![false; (w * h) as usize]
    }

    fn armed(range_cells: i32, damage: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn unarmed_mobile() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 4,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    #[test]
    fn attack_move_fires_then_resumes_and_clears_on_arrival() {
        let mut b = Battle::new(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
                u(9, SIDE_ENEMY, KIND_BASE, 11, 0),
            ],
            open_map(12, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(2, 50, 4)));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 40,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [0; 11],
                secondary: None,
            },
        ));

        b.attack_move(&[1], 8, 0);
        let i = b.index_of(1).unwrap();
        assert!(matches!(
            b.agents[i].maneuver,
            Maneuver::Advance { x: 8, y: 0 }
        ));
        assert!(matches!(b.agents[i].order, Order::Move { x: 8, y: 0 }));

        let mut saw_guard = false;
        let mut resumed = false;
        for _ in 0..80 {
            b.tick();
            let i = b.index_of(1).unwrap();
            if matches!(b.agents[i].order, Order::Guard { target: 2 }) {
                saw_guard = true;
            }
            if saw_guard && matches!(b.agents[i].order, Order::Move { x: 8, y: 0 }) {
                resumed = true;
            }
            if b.units().iter().find(|u| u.id == 1).unwrap().x == 8 {
                break;
            }
        }
        assert!(saw_guard, "attack-move must temporarily Guard in range");
        assert!(
            resumed,
            "must restore Advance destination after target dies"
        );
        let i = b.index_of(1).unwrap();
        assert_eq!(b.units[i].x, 8);
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
    }

    #[test]
    fn attack_move_unarmed_still_paths() {
        // 6x2 so the unarmed unit can path around a stationary blocker on row 0.
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(6, 2),
        );
        b.set_campaign(true);
        assert!(b.configure(1, unarmed_mobile()));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 0,
                verses: [0; 11],
                secondary: None,
            },
        ));
        b.attack_move(&[1], 5, 0);
        let i = b.index_of(1).unwrap();
        assert!(matches!(
            b.agents[i].maneuver,
            Maneuver::Advance { x: 5, y: 0 }
        ));
        for _ in 0..40 {
            b.tick();
            if matches!(b.agents[b.index_of(1).unwrap()].order, Order::Guard { .. }) {
                panic!("unarmed advance must not open Guard");
            }
            if b.units().iter().find(|u| u.id == 1).unwrap().x == 5 {
                break;
            }
        }
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 5);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);
    }

    #[test]
    fn guard_holds_and_does_not_chase() {
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_INFANTRY, 9, 0),
            ],
            open_map(10, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(2, 12, 8)));
        b.guard(&[1]);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::Hold);

        b.tick();
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
        let x0 = b.units().iter().find(|u| u.id == 1).unwrap().x;

        if let Some(i) = b.index_of(2) {
            b.units[i].x = 9;
        }
        b.tick();
        assert!(b.order_idle(1));
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, x0);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::Hold);
        assert!(
            !matches!(
                b.agents[b.index_of(1).unwrap()].order,
                Order::Guard { target: 3 }
            ),
            "hold must not acquire out-of-range foe"
        );
    }

    #[test]
    fn new_orders_cancel_advance() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
            ],
            open_map(8, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, armed(3, 12, 8)));
        b.attack_move(&[1], 6, 0);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].maneuver,
            Maneuver::Advance { .. }
        ));

        b.move_to(&[1], 1, 0);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);

        b.attack_move(&[1], 6, 0);
        b.attack(&[1], 2);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);

        b.attack_move(&[1], 6, 0);
        b.stop(&[1]);
        assert_eq!(b.agents[b.index_of(1).unwrap()].maneuver, Maneuver::None);
        assert!(b.order_idle(1));
    }

    #[test]
    fn rejects_foreign_id_and_oob_without_changes() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        b.attack_move(&[1], 4, 0);
        let i = b.index_of(1).unwrap();
        let saved_order = b.agents[i].order;
        let saved_maneuver = b.agents[i].maneuver;

        b.attack_move(&[1, 2], 5, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.guard(&[1, 2]);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.scatter(&[1, 2]);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.attack_move(&[1], 99, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        b.attack_move(&[1], i32::MAX, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);

        // Unplayable in-bounds destination must not cancel either.
        let mut mask = open_map(6, 1);
        mask[5] = false;
        for cell in mask.iter_mut().take(5) {
            *cell = true;
        }
        assert!(b.set_playable(mask));
        b.attack_move(&[1], 5, 0);
        assert_eq!(b.agents[i].order, saved_order);
        assert_eq!(b.agents[i].maneuver, saved_maneuver);
    }

    #[test]
    fn scatter_is_stable_and_skips_fly_and_base() {
        let mut b = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(2, SIDE_PLAYER, KIND_TANK, 4, 4),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 8, 8),
            ],
            open_map(9, 9),
        );
        // Player-only setup already won; campaign clears winner so scatter runs.
        b.set_campaign(true);
        assert!(b.set_mobility(5, MOBILITY_FLY));
        let i5 = b.index_of(5).unwrap();
        let i4 = b.index_of(4).unwrap();
        b.agents[i5].maneuver = Maneuver::Advance { x: 8, y: 8 };
        b.agents[i4].maneuver = Maneuver::Hold;

        b.scatter(&[1, 2, 3, 4, 5]);
        assert_eq!(b.agents[i5].maneuver, Maneuver::Advance { x: 8, y: 8 });
        assert_eq!(b.agents[i4].maneuver, Maneuver::Hold);

        let mut cells = Vec::new();
        for id in [1u32, 2, 3] {
            let i = b.index_of(id).unwrap();
            assert_eq!(b.agents[i].maneuver, Maneuver::None);
            let Order::Move { x, y } = b.agents[i].order else {
                panic!("ground mobile {id} must receive Move");
            };
            cells.push((x, y));
        }
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), 3, "scatter destinations must not overlap");

        let first = cells;
        let mut b2 = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(2, SIDE_PLAYER, KIND_TANK, 4, 4),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
                u(4, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 8, 8),
            ],
            open_map(9, 9),
        );
        b2.set_campaign(true);
        assert!(b2.set_mobility(5, MOBILITY_FLY));
        b2.scatter(&[1, 2, 3, 4, 5]);
        let mut second = Vec::new();
        for id in [1u32, 2, 3] {
            let Order::Move { x, y } = b2.agents[b2.index_of(id).unwrap()].order else {
                panic!("expected Move");
            };
            second.push((x, y));
        }
        second.sort_unstable();
        assert_eq!(first, second);
    }

    #[test]
    fn clear_maneuver_by_index() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open_map(4, 1),
        );
        let i = b.index_of(1).unwrap();
        b.agents[i].maneuver = Maneuver::Hold;
        b.clear_maneuver(i);
        assert_eq!(b.agents[i].maneuver, Maneuver::None);
        b.clear_maneuver(999);
    }

    #[test]
    fn attack_move_and_scatter_leave_stance_guard_keeps_it() {
        // Secondary + brace so leave_stance / is_deployed are meaningful once stance lands.
        let mut b = Battle::new(
            9,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            ],
            open_map(9, 3),
        );
        b.set_campaign(true);
        let dual = UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 10,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 12,
                rof: 10,
                verses: [1000; 11],
            }),
        };
        assert!(b.configure(1, dual));
        assert!(b.configure(2, dual));
        assert!(b.configure(3, dual));
        assert!(b.configure_stance(1, true));
        assert!(b.configure_stance(2, true));
        assert!(b.configure_stance(3, true));
        assert!(b.toggle_stance(1));
        assert!(b.toggle_stance(2));
        assert!(b.toggle_stance(3));
        assert!(b.is_deployed(1));
        assert!(b.is_deployed(2));
        assert!(b.is_deployed(3));

        b.guard(&[1]);
        assert!(b.is_deployed(1), "guard must not undeploy");

        b.attack_move(&[2], 7, 1);
        assert!(!b.is_deployed(2), "attack-move undeploys");

        b.scatter(&[3]);
        assert!(!b.is_deployed(3), "scatter undeploys");
    }
}
