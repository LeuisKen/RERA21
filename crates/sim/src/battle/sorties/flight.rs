//! Sortie craft flight overlay: ammo, takeoff / land, crash descent.
//! State lives on [`NavalProfile`] craft fields; parent [`super`] owns bind /
//! return / dock / orphan cull. Match [`Wings`] mirrors ammo and drives dock.

use super::super::{Battle, CombatVisualKind, MOBILITY_FLY, Order, maneuvers::Maneuver};

impl Battle {
    /// Bind craft ammo + crashability on a living flyer. Does not change orders.
    /// Missing / dead / non-fly ids return `false`.
    pub fn configure_craft(&mut self, id: u32, ammo: u16, ammo_max: u16, crashable: bool) -> bool {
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

    pub fn craft_load(&self, id: u32) -> Option<(u16, u16)> {
        let naval = &self.agents[self.index_of(id)?].naval;
        (naval.ammo_max != 0).then_some((naval.ammo, naval.ammo_max))
    }

    /// Remaining craft ammo, or `None` when missing / not a craft overlay.
    pub fn craft_ammo(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        let n = &self.agents[i].naval;
        if n.ammo_max == 0 && n.ammo == 0 && !n.crashable && n.crash_left == 0 {
            return None;
        }
        Some(n.ammo)
    }

    /// Spend up to `n` craft rounds; returns the amount actually spent.
    pub fn spend_craft_ammo(&mut self, id: u32, n: u16) -> u16 {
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

    /// Detach the physical wreck before the owner and its hangar disappear.
    /// The caller compacts the roster after processing all affected craft.
    pub(in crate::battle) fn detach_sortie_wreck(&mut self, i: usize) -> bool {
        let agent = &self.agents[i];
        if !agent.naval.crashable
            || agent.naval.missile_spawn
            || agent.mobility != MOBILITY_FLY
            || agent.motion.air_height == 0
            || self.units[i].kind != crate::battle::KIND_TANK
        {
            return false;
        }
        self.expire_combat_target(self.units[i].id);
        self.units[i].hp = 0;
        self.release_wreck(i, false);
        true
    }

    /// A positive duration schedules an explicit scripted removal. Ordinary
    /// sortie losses use physical descent and retire the combatant immediately.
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
        if self.agents[i].naval.crash_left > 0 {
            return true;
        }
        if ticks == 0 {
            if !self.detach_sortie_wreck(i) {
                return false;
            }
            self.cull_dead();
            return true;
        }
        self.emit_visual(i, CombatVisualKind::CrashStarted);
        self.airfield.release_deck_claim(id);
        self.agents[i].naval.crash_left = ticks;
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
                self.emit_visual(i, CombatVisualKind::CrashImpact);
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
mod tests;
