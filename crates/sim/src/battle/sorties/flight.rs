//! Sortie craft flight overlay: ammo, takeoff / land, crash descent.
//! State lives on [`NavalProfile`] craft fields; parent [`super`] owns bind /
//! return / dock / orphan cull. Match [`Wings`] mirrors ammo and drives dock.

use super::super::{Battle, Order, MOBILITY_FLY, maneuvers::Maneuver};

/// Default crash descent length when rules omit a flight level (grid ticks).
const DEFAULT_CRASH_TICKS: u16 = 30;
/// Hard cap on crash descent so orphan craft cannot linger indefinitely.
const MAX_CRASH_TICKS: u16 = 180;

impl Battle {
    /// Bind craft ammo + crashability on a living flyer. Does not change orders.
    /// Missing / dead / non-fly ids return `false`.
    pub fn configure_craft(&mut self, id: u32, ammo: u8, ammo_max: u8, crashable: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if self.agents[i].mobility != MOBILITY_FLY {
            return false;
        }
        let naval = &mut self.agents[i].naval;
        let max = ammo_max;
        let ammo = if max == 0 { 0 } else { ammo.min(max) };
        naval.ammo = ammo;
        naval.ammo_max = max;
        naval.crashable = crashable;
        true
    }

    /// Remaining craft ammo, or `None` when missing / not a craft overlay.
    pub fn craft_ammo(&self, id: u32) -> Option<u8> {
        let i = self.index_of(id)?;
        let n = &self.agents[i].naval;
        if n.ammo_max == 0 && n.ammo == 0 && !n.crashable && n.crash_left == 0 {
            return None;
        }
        Some(n.ammo)
    }

    /// Spend up to `n` craft rounds; returns the amount actually spent.
    pub fn spend_craft_ammo(&mut self, id: u32, n: u8) -> u8 {
        let Some(i) = self.index_of(id) else {
            return 0;
        };
        let naval = &mut self.agents[i].naval;
        if naval.ammo_max == 0 {
            return 0;
        }
        let spent = n.min(naval.ammo);
        naval.ammo = naval.ammo.saturating_sub(spent);
        spent
    }

    /// Reload docked craft ammo toward `ammo_max` by one round. No-op when full / unset.
    pub fn reload_craft_ammo(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        let naval = &mut self.agents[i].naval;
        if naval.ammo_max == 0 || naval.ammo >= naval.ammo_max {
            return false;
        }
        naval.ammo = naval.ammo.saturating_add(1);
        true
    }

    /// Whether the unit is mid crash descent.
    pub fn is_crashing(&self, id: u32) -> bool {
        self.index_of(id)
            .is_some_and(|i| self.agents[i].naval.crash_left > 0)
    }

    /// Start crash descent on a living flyer. Clears orders; keeps `sortie_home`.
    /// `ticks == 0` uses [`DEFAULT_CRASH_TICKS`]. Returns `false` when missing / dead / not fly.
    pub fn begin_crash(&mut self, id: u32, ticks: u16) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if self.agents[i].mobility != MOBILITY_FLY {
            return false;
        }
        let left = if ticks == 0 {
            DEFAULT_CRASH_TICKS
        } else {
            ticks.min(MAX_CRASH_TICKS)
        };
        self.agents[i].naval.crash_left = left;
        self.agents[i].naval.crashable = true;
        self.agents[i].order = Order::Idle;
        self.agents[i].retaliate = false;
        self.agents[i].maneuver = Maneuver::None;
        self.agents[i].hunting = false;
        self.agents[i].sleeping = false;
        // Cancel missile staging — crash owns the craft.
        self.agents[i].naval.missile_stage = 0;
        self.agents[i].naval.missile_left = 0;
        true
    }

    /// Land a bound sortie craft onto an explicit pad cell (airport / helipad).
    /// Issues Move; caller docks when Chebyshev ≤ 1. Rejects ended battles so
    /// post-match craft orders stay frozen, plus unbound / dead / out-of-bounds /
    /// crashing craft.
    pub fn sortie_land(&mut self, id: u32, x: i32, y: i32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        if self.agents[ui].sortie_home == 0 {
            return false;
        }
        if self.agents[ui].naval.crash_left > 0 {
            return false;
        }
        if !self.in_bounds(x, y) {
            return false;
        }
        self.agents[ui].order = Order::Move { x, y };
        self.agents[ui].retaliate = false;
        self.agents[ui].maneuver = Maneuver::None;
        true
    }

    /// Takeoff gate: living bound flyer not crashing and (if ammo tracked) has rounds.
    pub fn sortie_may_takeoff(&self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if self.agents[i].mobility != MOBILITY_FLY {
            return false;
        }
        if self.agents[i].sortie_home == 0 {
            return false;
        }
        let n = &self.agents[i].naval;
        if n.crash_left > 0 {
            return false;
        }
        if n.ammo_max > 0 && n.ammo == 0 {
            return false;
        }
        if n.missile_stage > 0 && n.missile_stage < super::missile::STAGE_FLY {
            return false;
        }
        true
    }

    /// Advance crash descents: decrement timers; destroy craft that reach the ground.
    /// Fast path when no craft has `crash_left > 0`.
    pub(super) fn tick_crashes(&mut self) {
        let mut any = false;
        for a in &self.agents {
            if a.naval.crash_left > 0 {
                any = true;
                break;
            }
        }
        if !any {
            return;
        }
        let mut killed = false;
        for i in 0..self.units.len() {
            let left = self.agents[i].naval.crash_left;
            if left == 0 || self.units[i].hp <= 0 {
                continue;
            }
            // Crashing craft cannot keep combat orders.
            self.agents[i].order = Order::Idle;
            self.agents[i].retaliate = false;
            if left <= 1 {
                self.agents[i].naval.crash_left = 0;
                self.agents[i].sortie_home = 0;
                self.units[i].hp = 0;
                killed = true;
            } else {
                self.agents[i].naval.crash_left = left - 1;
            }
        }
        if killed {
            self.cull_dead();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitSpec,
    };
    use alloc::vec;

    fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        alloc::vec![false; (w as usize) * (h as usize)]
    }

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: 100,
            kind,
        }
    }

    fn gun() -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 20,
            rof: 8,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn craft_ammo_spend_reload_and_takeoff_gate() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open(4, 1),
        );
        assert!(b.configure(2, gun()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.bind_sortie(2, 1));
        assert!(b.configure_craft(2, 2, 3, true));
        assert_eq!(b.craft_ammo(2), Some(2));
        assert!(b.sortie_may_takeoff(2));
        assert_eq!(b.spend_craft_ammo(2, 2), 2);
        assert_eq!(b.craft_ammo(2), Some(0));
        assert!(!b.sortie_may_takeoff(2), "empty ammo blocks takeoff");
        assert!(b.reload_craft_ammo(2));
        assert_eq!(b.craft_ammo(2), Some(1));
        assert!(b.sortie_may_takeoff(2));
    }

    #[test]
    fn crash_descent_kills_after_ticks() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open(4, 1),
        );
        assert!(b.configure(2, gun()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.sortie_attack(2, 1, 9));
        assert!(b.begin_crash(2, 2));
        assert!(b.is_crashing(2));
        b.tick_crashes();
        assert!(b.units().iter().any(|x| x.id == 2 && x.hp > 0));
        assert_eq!(b.agents[b.index_of(2).unwrap()].naval.crash_left, 1);
        b.tick_crashes();
        assert!(b.units().iter().all(|x| x.id != 2), "crash must remove craft");
    }

    #[test]
    fn sortie_land_moves_toward_pad() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open(6, 2),
        );
        assert!(b.winner().is_none(), "open match needs both sides");
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.bind_sortie(2, 1));
        assert!(b.sortie_land(2, 4, 1));
        assert!(matches!(
            b.agents[b.index_of(2).unwrap()].order,
            Order::Move { x: 4, y: 1 }
        ));
    }

    #[test]
    fn ended_match_rejects_sortie_orders_and_move() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open(6, 2),
        );
        assert!(b.configure(2, gun()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.bind_sortie(2, 1));
        assert!(b.sortie_land(2, 4, 1));
        // Settle the match: remove the only hostile, then freeze craft orders.
        let ei = b.index_of(9).unwrap();
        b.units[ei].hp = 0;
        b.cull_dead();
        b.refresh_winner();
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
        let before = b.units().iter().find(|x| x.id == 2).unwrap().clone();
        let prior = b.agents[b.index_of(2).unwrap()].order;
        assert!(!b.bind_sortie(2, 1), "ended: no re-bind");
        assert!(!b.sortie_land(2, 3, 0), "ended: no land order");
        assert!(!b.sortie_return(2), "ended: no return order");
        assert!(!b.sortie_attack(2, 1, 9), "ended: no attack order");
        b.move_to(&[2], 3, 1);
        assert_eq!(
            b.agents[b.index_of(2).unwrap()].order, prior,
            "ended: order must stay frozen"
        );
        let after = b.units().iter().find(|x| x.id == 2).unwrap();
        assert_eq!((after.x, after.y), (before.x, before.y), "ended: no move");
        b.tick();
        let after_tick = b.units().iter().find(|x| x.id == 2).unwrap();
        assert_eq!(
            (after_tick.x, after_tick.y),
            (before.x, before.y),
            "ended tick must not advance craft"
        );
    }
}
