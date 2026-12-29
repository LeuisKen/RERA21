//! Carrier wing launches and sortie craft binding for [`Battle`].
//! Parent owns `Agent::{wing_slots,sortie_home}`, `Battle::launches`, combat
//! apply interception, and pre-winner orphan cleanup. Match layer spawns craft
//! and consumes [`AirLaunch`] requests; this module never deals host damage.
//!
//! Submodules: [`flight`] (ammo / takeoff / land / crash), [`missile`] (pause /
//! tilt / raise), with dive clocks in [`super::naval`].

mod flight;
mod missile;

use super::{Battle, Order, SIDE_ALLY, SIDE_NEUTRAL, SIDE_PLAYER, maneuvers::Maneuver};

/// Primary weapon is a wing launcher.
pub const WING_PRIMARY: u8 = 1;
/// Secondary weapon is a wing launcher.
pub const WING_SECONDARY: u8 = 2;

/// One carrier request to launch a wing craft at `target` (no host Shot / damage).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AirLaunch {
    pub host: u32,
    /// Object id, or zero for the host's fixed-cell attack order.
    pub target: u32,
}

/// A directed order updates the host before the weapon can nominate it
/// to a hangar. Guard contacts originate in the weapon visit itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WingCommand {
    Ready,
    Queued,
    Admitted,
}

impl WingCommand {
    pub(super) fn admit(&mut self) {
        *self = match *self {
            Self::Queued => Self::Admitted,
            Self::Admitted | Self::Ready => Self::Ready,
        };
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WingMission {
    Object { id: u32, forced_side: Option<u8> },
    Cell(i32, i32),
}

impl Battle {
    /// Accept only orders that reached an actual aircraft hangar. Merely
    /// clicking an out-of-range target cannot authorize a later launch.
    pub fn accept_wing_mission(&mut self, host: u32, target: u32) {
        let Some(i) = self.index_of(host) else { return };
        let mission = match self.weapon_order(i) {
            Order::AttackGround { x, y, .. } if target == 0 => WingMission::Cell(x, y),
            Order::Attack { target: id } if id == target => {
                let Some(ti) = self.index_of(id) else { return };
                let forced_side = self
                    .forced_designation(i, ti)
                    .then_some(self.units[ti].side);
                WingMission::Object { id, forced_side }
            }
            // Automatic guard contacts still expire with the sensor contact.
            _ => {
                self.wing_missions.remove(&host);
                return;
            }
        };
        self.wing_missions.insert(host, mission);
    }

    /// A newly admitted directive belongs to the host. An existing
    /// patrol keeps its own orders until the next weapon visit.
    pub fn admitting_wing_order(&self, host: u32) -> bool {
        self.index_of(host)
            .is_some_and(|i| self.agents[i].wing_command == WingCommand::Admitted)
    }

    /// Redirect an existing wing without waiting for the host's weapon
    /// reload. An uncommitted launcher still needs a normal firing visit.
    pub fn wing_redirect(&self, host: u32, previous: u32) -> Option<u32> {
        let i = self.index_of(host)?;
        let next = match self.agents[i].order {
            Order::Attack { target } if target != previous => target,
            Order::AttackGround { x, y, .. }
                if self.wing_missions.get(&host) != Some(&WingMission::Cell(x, y)) =>
            {
                0
            }
            _ => return None,
        };
        self.wing_can_launch(host, next).then_some(next)
    }

    fn sailing_mission(&self, i: usize) -> Option<WingMission> {
        if !matches!(self.weapon_order(i), Order::Idle | Order::Move { .. }) {
            return None;
        }
        self.wing_missions.get(&self.units[i].id).copied()
    }

    pub(super) fn stamp_wing_missions(&self, state: &mut super::stamp::SyncStamp) {
        state.word(self.wing_missions.len() as u32);
        for (&host, mission) in &self.wing_missions {
            state.word(host);
            match *mission {
                WingMission::Cell(x, y) => {
                    state.word(0);
                    state.point((x, y));
                }
                WingMission::Object { id, forced_side } => {
                    state.word(id);
                    state.optional(forced_side.map(u32::from));
                }
            }
        }
    }

    /// Bind wing launcher bits on a living unit. Bit0 = primary, bit1 = secondary.
    /// Does not change HP, orders, or weapons. Missing / dead ids return `false`.
    pub fn configure_wing(&mut self, id: u32, slots: u8) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if slots == 0 {
            self.wing_missions.remove(&id);
        }
        self.agents[i].wing_slots = slots;
        true
    }

    /// Wing launch requests from the most recent combat apply phase of [`Battle::tick`].
    pub fn air_launches(&self) -> &[AirLaunch] {
        &self.launches
    }

    /// A cell stays a cell even if a unit moves across it after designation.
    pub fn wing_ground_target(&self, host: u32) -> Option<(i32, i32)> {
        let i = self.index_of(host)?;
        match self.weapon_order(i) {
            Order::AttackGround { x, y, .. } => Some((x, y)),
            _ => match self.sailing_mission(i)? {
                WingMission::Cell(x, y) => Some((x, y)),
                WingMission::Object { .. } => None,
            },
        }
    }

    /// Navigation preserves a committed attack. Stop explicitly recalls it.
    pub fn wing_order_active(&self, host: u32, target: u32) -> bool {
        let Some(i) = self.index_of(host) else {
            return false;
        };
        match self.weapon_order(i) {
            Order::Attack { target: id } | Order::Guard { target: id } => id == target,
            Order::AttackGround { .. } => target == 0,
            _ => match self.sailing_mission(i) {
                Some(WingMission::Object { id, .. }) => id == target,
                Some(WingMission::Cell(..)) => target == 0,
                None => false,
            },
        }
    }

    /// Only the live, explicitly addressed victim of a forced order is
    /// eligible for a non-hostile sortie.
    pub fn wing_forced_target(&self, host: u32, target: u32) -> bool {
        let (Some(hi), Some(ti)) = (self.index_of(host), self.index_of(target)) else {
            return false;
        };
        host != target && self.agents[hi].wing_slots != 0 && self.wing_designation(hi, ti)
    }

    pub(super) fn wing_designation(&self, hi: usize, ti: usize) -> bool {
        self.forced_designation(hi, ti)
            || (self.player_controls_at(hi)
                && self.units[ti].hp > 0
                && matches!(self.sailing_mission(hi),
                    Some(WingMission::Object { id, forced_side: Some(side) })
                        if id == self.units[ti].id && side == self.units[ti].side))
    }

    /// Recheck the selected weapon and range when a serviced berth opens.
    /// A submerged target may have surfaced while the aircraft was away.
    pub fn wing_can_launch(&self, host: u32, target: u32) -> bool {
        let Some(i) = self.index_of(host) else {
            return false;
        };
        if !self.wing_order_active(host, target)
            || self.offline_at(i)
            || self.chrono_frozen(i)
            || self.grip_blocks_action(i)
        {
            return false;
        }
        let weapon = if let Some((x, y)) = self.wing_ground_target(host) {
            if !self.in_ground_range(i, x, y) {
                return false;
            }
            self.ground_weapon(i, x, y)
        } else {
            let Some(ti) = self.index_of(target) else {
                return false;
            };
            let (a, b) = (&self.units[i], &self.units[ti]);
            if !self.in_attack_range(i, ti, super::chebyshev(a.x, a.y, b.x, b.y)) {
                return false;
            }
            self.select_engage_weapon(i, ti)
        };
        weapon.is_some_and(|(slot, _)| self.agents[i].wing_slots & (1 << slot) != 0)
    }

    /// No ordnance was fired when the hangar abandoned a pending launch.
    pub fn cancel_wing_launch(&mut self, host: u32) {
        self.wing_missions.remove(&host);
        if let Some(i) = self.index_of(host)
            && self.agents[i].wing_slots != 0
        {
            self.agents[i].cooldown = 0;
        }
    }

    /// Carrier id for an active sortie craft, or `None` when unbound / missing.
    pub fn sortie_home(&self, id: u32) -> Option<u32> {
        let i = self.index_of(id)?;
        let home = self.agents[i].sortie_home;
        if home == 0 { None } else { Some(home) }
    }

    /// Bind a living same-side fly craft to `home` before Attack.
    /// Rejects ended battles, `id == home`, `home == 0`, missing / dead parties,
    /// non-fly mobility, side mismatch, crashing craft, and craft already bound
    /// to another home. On success sets `sortie_home` and `worker` only.
    pub fn bind_sortie(&mut self, id: u32, home: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if home == 0 || id == home {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        if self.agents[ui].mobility != super::MOBILITY_FLY {
            return false;
        }
        if self.agents[ui].naval.crash_left > 0 {
            return false;
        }
        let bound = self.agents[ui].sortie_home;
        if bound != 0 && bound != home {
            return false;
        }
        let Some(hi) = self.index_of(home) else {
            return false;
        };
        if self.units[hi].hp <= 0 {
            return false;
        }
        if self.units[ui].side != self.units[hi].side {
            return false;
        }
        self.agents[ui].sortie_home = home;
        self.agents[ui].worker = true;
        true
    }

    /// Bind a living craft to `home` and order Attack on a legal `target`.
    /// Rejects missing / dead parties, ended battles, `id == home`, `home == 0`,
    /// non-fly mobility, craft already bound to another home, friendly / neutral /
    /// ally (player) targets, and craft that cannot engage. On success sets
    /// `sortie_home`, marks `worker`, and clears retaliate / maneuver.
    pub fn sortie_attack(&mut self, id: u32, home: u32, target: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        if home == 0 || id == home {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        if self.agents[ui].mobility != super::MOBILITY_FLY {
            return false;
        }
        if self.agents[ui].naval.crash_left > 0 {
            return false;
        }
        let bound = self.agents[ui].sortie_home;
        if bound != 0 && bound != home {
            return false;
        }
        let Some(hi) = self.index_of(home) else {
            return false;
        };
        if self.units[hi].hp <= 0 {
            return false;
        }
        if self.units[ui].side != self.units[hi].side {
            return false;
        }
        let order = if target == 0 && self.deck_aircraft(id) {
            let Some((x, y)) = self.wing_ground_target(home) else {
                return false;
            };
            if self.ground_weapon(ui, x, y).is_none() {
                return false;
            }
            Order::AttackGround {
                x,
                y,
                scenery: false,
            }
        } else {
            let Some(ti) = self.index_of(target) else {
                return false;
            };
            if (!self.sortie_target_ok(ui, ti) && !self.wing_forced_target(home, target))
                || !self.can_engage_target(ui, ti)
            {
                return false;
            }
            Order::Attack { target }
        };
        if !self.resume_deck_attack(ui, home, target) {
            return false;
        }
        self.agents[ui].sortie_home = home;
        self.agents[ui].order = order;
        self.agents[ui].retaliate = false;
        self.agents[ui].maneuver = Maneuver::None;
        self.agents[ui].sleeping = false;
        self.agents[ui].hunting = false;
        self.agents[ui].worker = true;
        true
    }

    /// Order a bound sortie craft to move toward its living carrier. No damage.
    /// Rejects ended battles so post-match craft orders stay frozen. Returns
    /// `false` when unbound, missing, dead, crashing, or the home is gone.
    pub fn sortie_return(&mut self, id: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        if self.agents[ui].naval.crash_left > 0 {
            return false;
        }
        let home = self.agents[ui].sortie_home;
        if home == 0 {
            return false;
        }
        let Some(hi) = self.index_of(home) else {
            return false;
        };
        if self.units[hi].hp <= 0 {
            return false;
        }
        let (x, y) = (self.units[hi].x, self.units[hi].y);
        self.agents[ui].order = Order::Move { x, y };
        self.agents[ui].retaliate = false;
        self.agents[ui].maneuver = Maneuver::None;
        true
    }

    /// Remove only listed sortie craft (bound `sortie_home != 0`). Others untouched.
    /// Clears the craft from the field immediately; does not alter non-sortie units.
    /// Crashing craft are left to finish descent (not force-docked).
    pub fn dock_sorties(&mut self, ids: &[u32]) {
        let mut any = false;
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            if self.agents[i].sortie_home == 0 {
                continue;
            }
            if self.agents[i].naval.crash_left > 0 {
                continue;
            }
            self.agents[i].sortie_home = 0;
            self.agents[i].order = Order::Idle;
            self.agents[i].retaliate = false;
            self.agents[i].maneuver = Maneuver::None;
            self.agents[i].naval.ammo = 0;
            self.agents[i].naval.crash_left = 0;
            self.agents[i].naval.missile_stage = 0;
            self.units[i].hp = 0;
            any = true;
        }
        if any {
            self.cull_dead();
        }
    }

    /// Apply-phase wing / dive intercept. Returns `true` when the shot was
    /// consumed (dive surfacing, crash lock, or wing launch) with no Shot damage.
    pub(super) fn try_air_launch(&mut self, ai: usize, ti: usize) -> bool {
        if ai >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        // Crashing attackers never fire or launch.
        if self.agents[ai].naval.crash_left > 0 {
            return true;
        }
        // Missile still in pause/tilt/raise: consume the attempt.
        let mstage = self.agents[ai].naval.missile_stage;
        if mstage == missile::STAGE_PAUSE
            || mstage == missile::STAGE_TILT
            || mstage == missile::STAGE_RAISE
        {
            return true;
        }
        // Dynamic dive: surface first; block while surfacing.
        let attacker_id = self.units[ai].id;
        if self.agents[ai].naval.dive_enabled()
            && self
                .select_engage_weapon(ai, ti)
                .is_some_and(|(slot, _)| !self.agents[ai].ballistics[usize::from(slot)].silent_fire)
            && self.prepare_dive_fire(attacker_id)
        {
            return true;
        }
        let slots = self.agents[ai].wing_slots;
        // Hot path: ordinary units never allocate or re-select for wings.
        if slots == 0 {
            return false;
        }
        let Some((slot, weapon)) = self.select_engage_weapon(ai, ti) else {
            return false;
        };
        self.dispatch_air_launch(ai, Some(ti), slot, weapon.rof)
    }

    pub(super) fn dispatch_air_launch(
        &mut self,
        ai: usize,
        ti: Option<usize>,
        slot: u8,
        rof: u16,
    ) -> bool {
        let bit = if slot == 0 {
            WING_PRIMARY
        } else {
            WING_SECONDARY
        };
        if self.agents[ai].wing_slots & bit == 0 {
            return false;
        }
        if self.agents[ai].wing_command == WingCommand::Admitted {
            return true;
        }
        let host = self.units[ai].id;
        let target = if let Some(ti) = ti {
            self.disclose_fire(
                ai,
                ti,
                self.agents[ai].ballistics[usize::from(slot)].concealed_fire,
            );
            self.units[ti].id
        } else {
            0
        };
        self.launches.push(AirLaunch { host, target });
        // A designation fires a real weapon. Only a hangar request uses
        // the launcher's unmodified interval.
        self.agents[ai].cooldown = if self.agents[ai].ballistics[usize::from(slot)].designate {
            self.full_rearm(host, None, rof)
        } else {
            rof
        };
        self.agents[ai].burst = Default::default();
        true
    }

    /// Tick dive / crash / missile stages, then orphan sortie craft whose carrier
    /// is missing, dead, or on another side. Crashable orphans begin descent
    /// instead of instant remove. Runs before win refresh.
    pub(super) fn cull_sorties(&mut self) {
        self.tick_dives();
        self.tick_crashes();
        self.tick_missile_stages();

        let mut any_bound = false;
        for a in &self.agents {
            if a.sortie_home != 0 {
                any_bound = true;
                break;
            }
        }
        if !any_bound {
            return;
        }

        let mut killed = false;
        for i in 0..self.units.len() {
            let home = self.agents[i].sortie_home;
            if home == 0 || self.units[i].hp <= 0 {
                continue;
            }
            if self.agents[i].naval.crash_left > 0 {
                continue;
            }
            let orphan = match self.index_of(home) {
                None => true,
                Some(hi) => self.units[hi].hp <= 0 || self.units[hi].side != self.units[i].side,
            };
            if !orphan || self.is_airlift(self.units[i].id) {
                continue;
            }
            if !self.detach_sortie_wreck(i) {
                self.agents[i].sortie_home = 0;
                self.agents[i].order = Order::Idle;
                self.units[i].hp = 0;
            }
            killed = true;
        }
        if killed {
            self.cull_dead();
        }
    }

    /// Mothership / sortie engage filter: configured skirmish uses hostile
    /// (side #4 ok, same-team blocked); legacy keeps owner / neutral / ally gates.
    fn sortie_target_ok(&self, ui: usize, ti: usize) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let attacker = &self.units[ui];
        let target = &self.units[ti];
        if target.hp <= 0 {
            return false;
        }
        if self.skirmish_configured() {
            return self.hostile(attacker.side, target.side);
        }
        if target.side == attacker.side || target.side == SIDE_NEUTRAL {
            return false;
        }
        if attacker.side == SIDE_PLAYER && target.side == SIDE_ALLY {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests;
