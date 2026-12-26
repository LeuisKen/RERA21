//! Carrier wing launches and sortie craft binding for [`Battle`].
//! Parent owns `Agent::{wing_slots,sortie_home}`, `Battle::launches`, combat
//! apply interception, and pre-winner orphan cleanup. Match layer spawns craft
//! and consumes [`AirLaunch`] requests; this module never deals host damage.
//!
//! Submodules: [`flight`] (ammo / takeoff / land / crash), [`missile`] (pause /
//! tilt / raise), with dive clocks in [`super::naval`].

mod flight;
mod missile;

pub use missile::{MissileFlightRules, MissileRules, staging_ticks};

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
        self.agents[ai].cooldown = rof;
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
mod tests {
    use super::*;
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL,
        TARGETS_GROUND, Unit, UnitSpec, WeaponSpec,
    };
    use alloc::vec;

    fn open_map(w: i32, h: i32) -> alloc::vec::Vec<bool> {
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

    fn dual_wing_primary() -> UnitSpec {
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 15,
            rof: 12,
            speed: 0,
            armor: 2,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 6 * 256,
                damage: 10,
                rof: 10,
                verses: [1000; 11],
            }),
        }
    }

    #[test]
    fn wing_fire_emits_launch_not_shot_and_applies_rof() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, dual_wing_primary()));
        assert!(b.configure_wing(1, WING_PRIMARY));
        b.attack(&[1], 2);
        b.tick();
        assert!(b.air_launches().is_empty());
        assert!(b.shots().is_empty());
        assert!(b.admitting_wing_order(1));
        assert_eq!(b.agents[0].cooldown, 0);
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.air_launches(), &[AirLaunch { host: 1, target: 2 }]);
        assert!(b.shots().is_empty(), "wing slot must not emit Shot");
        let enemy_hp = b.units().iter().find(|x| x.id == 2).unwrap().hp;
        assert_eq!(enemy_hp, 100, "host wing fire deals no direct damage");
        let cd = b.agents[b.index_of(1).unwrap()].cooldown;
        assert_eq!(cd, 12);
        // Still cooling: no second launch.
        b.tick();
        assert!(b.air_launches().is_empty());
    }

    #[test]
    fn force_fire_designates_a_cell_without_firing_the_parent_weapon() {
        use crate::orders::{OrderFocus, OrderKind, OrderSpec};
        let mut b = Battle::new(
            12,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 3, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 11, 7),
            ],
            open_map(12, 8),
        );
        assert!(b.configure(1, dual_wing_primary()));
        assert!(b.configure_wing(1, WING_PRIMARY));
        let aim = OrderSpec::immediate(OrderKind::ForceAttack, OrderFocus::Cell { x: 6, y: 4 });
        assert_eq!(b.issue_player_orders(&[1], aim), 1);
        b.tick();
        assert!(b.air_launches().is_empty());
        assert!(b.admitting_wing_order(1));
        b.tick();
        assert_eq!(b.air_launches(), &[AirLaunch { host: 1, target: 0 }]);
        assert_eq!(b.wing_ground_target(1), Some((6, 4)));
        assert!(b.shots().iter().all(|s| s.from != 1));
        b.stop(&[1]);
        assert!(!b.wing_order_active(1, 0));
        assert!(b.wing_ground_target(1).is_none());
    }

    #[test]
    fn navigation_keeps_only_a_committed_deck_assignment() {
        let mut b = embarked_flight();
        assert!(b.configure(
            1,
            UnitSpec {
                speed: 4,
                ..dual_wing_primary()
            }
        ));
        assert!(b.configure_wing(1, WING_PRIMARY));
        b.attack(&[1], 2);
        b.move_to(&[1], 12, 12);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { .. }
        ));
        assert!(!b.wing_order_active(1, 2));
        b.attack(&[1], 2);
        b.accept_wing_mission(1, 2);
        b.move_to(&[1], 12, 12);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { .. }
        ));
        assert!(b.wing_order_active(1, 2));
        assert!(!b.wing_order_active(1, 3));
        let before = b.sync_stamp();
        let mission = b.wing_missions.remove(&1).unwrap();
        assert_ne!(before, b.sync_stamp());
        b.wing_missions.insert(1, mission);
        b.stop(&[1]);
        assert!(!b.wing_order_active(1, 2));
    }

    #[test]
    fn committed_cell_follows_neither_host_nor_occupant() {
        use crate::orders::{OrderFocus, OrderKind, OrderSpec};
        let mut b = embarked_flight();
        assert!(b.configure(
            1,
            UnitSpec {
                speed: 4,
                ..dual_wing_primary()
            }
        ));
        assert!(b.configure_wing(1, WING_PRIMARY));
        let force = OrderSpec::immediate(OrderKind::ForceAttack, OrderFocus::Cell { x: 23, y: 21 });
        assert_eq!(b.issue_player_orders(&[1], force), 1);
        b.accept_wing_mission(1, 0);
        b.move_to(&[1], 12, 12);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { .. }
        ));
        assert_eq!(b.wing_ground_target(1), Some((23, 21)));
        b.attack(&[1], 2);
        assert!(b.wing_ground_target(1).is_none());
        b.accept_wing_mission(1, 2);
        b.move_to(&[1], 13, 13);
        assert!(b.wing_order_active(1, 2));
        let i = b.index_of(1).unwrap();
        b.assign_side(i, SIDE_ENEMY);
        assert!(!b.wing_order_active(1, 2));
    }

    #[test]
    fn redirect_uses_the_ready_flight_without_resetting_reload() {
        let mut b = embarked_flight();
        assert!(b.configure(
            1,
            UnitSpec {
                speed: 4,
                ..dual_wing_primary()
            }
        ));
        assert!(b.configure_wing(1, WING_PRIMARY));
        assert!(b.reinforce_as(
            u(4, SIDE_ENEMY, KIND_TANK, 23, 21),
            crate::battle::MOBILITY_LAND
        ));
        assert!(b.reinforce_as(
            u(5, SIDE_ENEMY, KIND_TANK, 41, 21),
            crate::battle::MOBILITY_LAND
        ));
        b.attack(&[1], 2);
        b.accept_wing_mission(1, 2);
        let i = b.index_of(1).unwrap();
        b.agents[i].cooldown = 12;
        b.attack(&[1], 5);
        assert!(b.wing_redirect(1, 2).is_none());
        b.attack(&[1], 4);
        assert_eq!(b.wing_redirect(1, 2), Some(4));
        b.accept_wing_mission(1, 4);
        assert!(b.wing_redirect(1, 4).is_none());
        assert_eq!(b.agents[i].cooldown, 12);
        b.move_to(&[1], 12, 12);
        assert!(!b.wing_order_active(1, 2));
        assert!(b.wing_order_active(1, 4));
    }

    fn embarked_flight() -> Battle {
        embarked_flight_with_facing(None)
    }

    fn embarked_flight_with_facing(facing: Option<u8>) -> Battle {
        let mut b = Battle::new(
            52,
            46,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 26, 22),
                u(2, SIDE_ENEMY, KIND_TANK, 22, 24),
            ],
            open_map(52, 46),
        );
        for id in [1, 2] {
            assert!(b.configure(
                id,
                UnitSpec {
                    damage: 0,
                    targets: 0,
                    ..gun()
                }
            ));
        }
        if let Some(raw) = facing {
            assert!(b.configure_body_turn(1, 45));
            assert!(b.seed_body_yaw(1, raw));
        }
        assert!(b.reinforce_as(u(3, SIDE_PLAYER, KIND_TANK, 26, 22), MOBILITY_FLY));
        assert!(b.configure(3, gun()));
        assert!(b.bind_sortie(3, 1));
        assert!(b.configure_craft(3, 1, 1, true));
        assert!(b.start_deck_flight(
            3,
            crate::battle::FixedWingProfile {
                attitude: Default::default(),
                speed: 12,
                turn_step32: 135,
                flight_level: 1500,
                initial_ammo: 0,
                ammo: 0,
                reload_ticks: 0,
                slowdown_distance: 500,
                attack_rate_ticks: 14,
            }
        ));
        assert!(b.sortie_attack(3, 1, 2));
        b
    }

    #[test]
    fn a_turning_ship_launches_along_the_hull() {
        let mut b = embarked_flight_with_facing(Some(32));
        assert_eq!(b.body_yaw32(3), b.body_yaw32(1));
        assert_ne!(b.body_yaw32(3), Some(0));
        let i = b.index_of(3).unwrap();
        b.agents[i].order = Order::Idle;
        b.assemble_deck_flight(3);
        for _ in 0..4 {
            b.tick();
        }
        let position = b.surface_position(3).unwrap().0;
        let deck = b.surface_position(1).unwrap().0;
        assert!(position[0] > deck[0] && position[1] < deck[1]);
    }

    #[test]
    fn a_second_launch_uses_the_ship_column_while_the_first_is_climbing() {
        let mut b = embarked_flight();
        b.tick();
        let own = u(4, SIDE_PLAYER, KIND_TANK, 26, 22);
        assert!(!b.place_deck_flight(own, 2));
        assert!(b.place_deck_flight(own, 1));
        assert_eq!(b.surface_position(4), b.surface_position(1));
        assert_eq!(b.surface_position(3), b.surface_position(1));
        let at = b.cell_index(26, 22).unwrap();
        assert!(b.air_transit.contains_key(&at));
        assert!(b.reinforce_as(u(5, SIDE_PLAYER, KIND_TANK, 26, 22), MOBILITY_FLY));
        assert_ne!(b.surface_position(5), b.surface_position(1));
        assert!(b.bind_sortie(4, 1));
        b.dock_sorties(&[4]);
        b.ensure_occupancy();
        assert!(!b.air_transit.contains_key(&at));
        assert_eq!(
            b.layer_mark(at, MOBILITY_FLY),
            b.index_of(3).unwrap() as u32 + 1
        );
    }

    #[test]
    fn formation_throttle_follows_move_visits_before_the_attack_order() {
        fn northward_travel(interval: u32) -> i32 {
            let mut b = embarked_flight();
            // A point beside a ship in open water is not a landing site.
            b.set_surfaces(vec![true; 52 * 46], vec![]);
            assert!(b.configure_wing(1, 1));
            b.set_ground_move_ticks(interval);
            let i = b.index_of(3).unwrap();
            b.agents[i].order = Order::Idle;
            for step in 1..=20 {
                b.tick();
                if step == 10 {
                    b.assemble_deck_flight(3);
                }
                assert!(b.shots().is_empty());
            }
            b.surface_position(1).unwrap().0[1] - b.surface_position(3).unwrap().0[1]
        }
        // A delayed revisit leaves the formation goal active throughout
        // acceleration. A timely visit first brakes toward the ship itself.
        assert_eq!(northward_travel(30), 123);
        assert!(matches!(northward_travel(14), 99 | 111 | 119));
    }

    #[test]
    fn weapon_tracks_the_objective_while_the_flight_clears_a_missed_pass() {
        let mut b = embarked_flight();
        let mut tracked_independently = false;
        for _ in 0..360 {
            b.tick();
            let course = b.airfield.yaw(3).unwrap();
            let sight = b.airframe_yaw32(3).unwrap();
            let delta = course.abs_diff(sight);
            tracked_independently |= delta.min(360 * 32 - delta) > 45 * 32;
            if let Some(shot) = b.shots().iter().find(|s| s.from == 3) {
                assert!(tracked_independently);
                assert_eq!(shot.to, 2);
                return;
            }
        }
        panic!("missed approach never acquired a release bearing");
    }

    #[test]
    fn a_deck_aircraft_clears_the_target_and_returns_to_its_own_berth() {
        let mut b = embarked_flight();
        let mut released = false;
        let mut flew_past = false;
        let mut docked = false;
        for _ in 0..800 {
            b.tick();
            for shot in b.shots() {
                assert_eq!(shot.from, 3);
                assert!(!released);
            }
            if !b.shots().is_empty() {
                assert!(b.air_height(3) > 0);
                assert_ne!(b.surface_position(3), b.surface_position(1));
                assert_eq!(b.spend_craft_ammo(3, 1), 1);
                released = true;
            }
            if released {
                let pos = b.surface_position(3).unwrap().0;
                flew_past |= pos[1] < 22 * 256 || pos[0] < 22 * 256;
                if b.recover_deck_flight(3) {
                    docked = true;
                    break;
                }
            }
        }
        assert!(released && flew_past && docked);
        assert_eq!(b.air_height(3), 0);
        assert_eq!(b.surface_position(3), b.surface_position(1));
    }

    #[test]
    fn overflight_keeps_both_aircraft_indexed_and_does_not_block_the_wing() {
        let mut b = embarked_flight();
        let i = b.index_of(3).unwrap();
        b.agents[i].order = Order::Idle;
        b.assemble_deck_flight(3);
        assert!(b.reinforce_as(u(4, SIDE_PLAYER, KIND_TANK, 26, 21), MOBILITY_FLY));
        assert!(b.configure(
            4,
            UnitSpec {
                damage: 0,
                targets: 0,
                ..gun()
            }
        ));
        let cell = b.cell_index(26, 21).unwrap();
        let parked = b.index_of(4).unwrap() as u32 + 1;
        let mut shared = false;
        for _ in 0..30 {
            b.tick();
            shared |= b.air_transit.contains_key(&cell);
            assert_eq!(b.layer_mark(cell, MOBILITY_FLY), parked);
        }
        assert!(shared);
        assert!(!b.air_transit.contains_key(&cell));
        assert!(b.units[b.index_of(3).unwrap()].y < 21);
    }

    #[test]
    fn an_armed_return_can_rejoin_a_live_mission_without_a_second_takeoff() {
        let mut b = embarked_flight();
        assert!(b.configure(1, dual_wing_primary()));
        assert!(b.configure_wing(1, WING_PRIMARY));
        assert!(b.reinforce_as(
            u(4, SIDE_ENEMY, KIND_TANK, 23, 21),
            crate::battle::MOBILITY_LAND
        ));
        b.attack(&[1], 2);
        b.accept_wing_mission(1, 2);
        for _ in 0..12 {
            b.tick();
        }
        b.stop(&[1]);
        assert!(!b.recover_deck_flight(3));
        assert!(
            !b.sortie_attack(3, 1, 2),
            "a cancelled mission cannot revive itself"
        );
        b.tick();
        let before = (b.object_center(3), b.body_yaw32(3), b.airframe_yaw32(3));
        let i = b.index_of(3).unwrap();
        b.agents[i].cooldown = 7;
        b.attack(&[1], 4);
        b.accept_wing_mission(1, 4);
        assert!(b.sortie_attack(3, 1, 4));
        assert_eq!(
            (b.object_center(3), b.body_yaw32(3), b.airframe_yaw32(3)),
            before
        );
        assert_eq!(b.agents[i].cooldown, 7);
        assert_eq!(b.craft_ammo(3), Some(1));
        for _ in 0..360 {
            b.tick();
            if let Some(shot) = b.shots().iter().find(|s| s.from == 3) {
                assert_eq!(shot.to, 4);
                return;
            }
        }
        panic!("the surviving aircraft never attacked its new objective");
    }

    #[test]
    fn a_spent_sortie_cannot_be_recalled_into_combat() {
        let mut b = embarked_flight();
        assert!(b.configure(1, dual_wing_primary()));
        assert!(b.configure_wing(1, WING_PRIMARY));
        b.attack(&[1], 2);
        b.accept_wing_mission(1, 2);
        b.tick();
        assert_eq!(b.spend_craft_ammo(3, 1), 1);
        assert!(!b.recover_deck_flight(3));
        assert!(!b.sortie_attack(3, 1, 2));
        assert!(b.order_idle(3));
        assert_eq!(b.craft_ammo(3), Some(0));
    }

    #[test]
    fn recalling_a_sortie_before_release_preserves_its_ammunition() {
        let mut b = embarked_flight();
        b.tick();
        assert!(!b.recover_deck_flight(3));
        for _ in 0..200 {
            b.tick();
            assert!(b.shots().is_empty());
            if b.recover_deck_flight(3) {
                assert_eq!(b.spend_craft_ammo(3, 1), 1);
                return;
            }
        }
        panic!("recalled craft never docked");
    }

    #[test]
    fn only_the_current_forced_order_can_authorize_a_non_hostile_sortie() {
        use crate::orders::{OrderFocus, OrderKind, OrderSpec};
        let mut b = embarked_flight();
        assert!(b.configure(
            1,
            UnitSpec {
                speed: 4,
                ..dual_wing_primary()
            }
        ));
        assert!(b.configure_wing(1, WING_PRIMARY));
        assert!(b.reinforce_as(
            u(4, SIDE_PLAYER, KIND_TANK, 23, 21),
            crate::battle::MOBILITY_LAND
        ));
        assert!(!b.sortie_attack(3, 1, 4));
        let force = OrderSpec::immediate(OrderKind::ForceAttack, OrderFocus::Unit { id: 4 });
        assert_eq!(b.issue_player_orders(&[1], force), 1);
        assert!(b.wing_forced_target(1, 4));
        assert!(b.sortie_attack(3, 1, 4));
        let craft = b.index_of(3).unwrap();
        let victim = b.index_of(4).unwrap();
        assert!(b.directed_fire(craft, victim));
        b.accept_wing_mission(1, 4);
        b.move_to(&[1], 12, 12);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Move { .. }
        ));
        assert!(b.directed_fire(craft, victim));
        assert!(!b.wing_forced_target(1, 3));
        b.units[victim].side = SIDE_NEUTRAL;
        assert!(!b.directed_fire(craft, victim));
        b.units[victim].side = SIDE_PLAYER;
        b.stop(&[1]);
        assert!(!b.directed_fire(craft, victim));
        assert!(!b.sortie_attack(3, 1, 4));
        assert!(b.sortie_attack(3, 1, 2));
    }

    #[test]
    fn no_wing_slots_keeps_ordinary_shot_path() {
        let mut b = Battle::new(
            3,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(3, 1),
        );
        assert!(b.configure(1, gun()));
        // wing_slots stays 0 — fast path must not intercept.
        b.attack(&[1], 2);
        b.tick();
        assert!(b.air_launches().is_empty());
        assert_eq!(b.shots().len(), 1);
        assert!(b.units().iter().find(|x| x.id == 2).unwrap().hp < 100);
    }

    #[test]
    fn sortie_bind_return_dock_and_home_query() {
        let mut b = Battle::new(
            6,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(4, SIDE_PLAYER, KIND_TANK, 2, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(6, 2),
        );
        assert!(b.configure(3, gun()));
        assert!(b.set_mobility(3, MOBILITY_FLY));
        assert!(b.sortie_attack(3, 1, 9));
        assert_eq!(b.sortie_home(3), Some(1));
        assert!(b.agents[b.index_of(3).unwrap()].worker);
        // Same home may re-order; another living same-side unit as home is rejected.
        assert!(b.sortie_attack(3, 1, 9));
        assert!(!b.sortie_attack(3, 4, 9), "already bound to another home");
        assert_eq!(b.sortie_home(3), Some(1));
        assert!(matches!(
            b.agents[b.index_of(3).unwrap()].order,
            Order::Attack { target: 9 }
        ));
        assert!(b.sortie_return(3));
        assert!(matches!(
            b.agents[b.index_of(3).unwrap()].order,
            Order::Move { x: 0, y: 0 }
        ));
        // Dock only the sortie craft; carrier and enemy remain.
        b.dock_sorties(&[3]);
        assert!(b.units().iter().all(|x| x.id != 3));
        assert!(b.units().iter().any(|x| x.id == 1 && x.hp > 0));
        assert!(b.units().iter().any(|x| x.id == 9 && x.hp > 0));
        assert_eq!(b.sortie_home(3), None);
    }

    #[test]
    fn carrier_death_clears_orphans_before_winner() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(8, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.configure(2, gun()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.sortie_attack(2, 1, 8));
        assert!(b.agents[b.index_of(2).unwrap()].worker);
        // Kill carrier; craft must not remain to decide the skirmish.
        let hi = b.index_of(1).unwrap();
        b.units[hi].hp = 0;
        b.cull_dead();
        b.cull_sorties();
        assert!(b.units().iter().all(|x| x.id != 2), "orphan craft removed");
        b.refresh_winner();
        assert_eq!(b.winner(), Some(SIDE_ENEMY));
    }

    #[test]
    fn side_change_orphans_sortie_craft() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(8, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.configure(2, gun()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.sortie_attack(2, 1, 8));
        // Carrier flips side → craft is orphaned.
        let hi = b.index_of(1).unwrap();
        b.units[hi].side = SIDE_ENEMY;
        b.cull_sorties();
        assert!(b.units().iter().all(|x| x.id != 2));
    }

    #[test]
    fn sortie_attack_rejects_illegal_target_and_missing_home() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(2, gun()));
        assert!(
            !b.sortie_attack(2, 1, 9),
            "non-fly craft cannot bind as sortie"
        );
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(!b.sortie_attack(2, 1, 3), "same-side target illegal");
        assert!(!b.sortie_attack(2, 99, 3), "missing home");
        assert!(!b.sortie_attack(2, 0, 9), "home == 0 illegal");
        assert!(!b.sortie_attack(2, 2, 9), "id == home illegal");
        assert_eq!(b.sortie_home(2), None);
        assert!(!b.configure_wing(99, WING_PRIMARY));
        assert!(!b.sortie_return(2));
        b.dock_sorties(&[2]); // unbound: no-op
        assert!(b.units().iter().any(|x| x.id == 2 && x.hp > 0));
    }

    #[test]
    fn bind_sortie_then_illegal_attack_keeps_dockable_craft() {
        let mut b = Battle::new(
            5,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(4, SIDE_PLAYER, KIND_TANK, 3, 0),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            open_map(5, 1),
        );
        assert!(b.configure(2, gun()));
        assert!(!b.bind_sortie(2, 1), "non-fly cannot bind");
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(!b.bind_sortie(2, 0), "home == 0");
        assert!(!b.bind_sortie(2, 2), "id == home");
        assert!(!b.bind_sortie(2, 99), "missing home");
        assert!(b.bind_sortie(2, 1));
        assert_eq!(b.sortie_home(2), Some(1));
        assert!(b.agents[b.index_of(2).unwrap()].worker);
        // Same home is idempotent; other home rejected while bound.
        assert!(b.bind_sortie(2, 1));
        assert!(!b.bind_sortie(2, 4), "already bound to another home");
        assert_eq!(b.sortie_home(2), Some(1));
        // Illegal target must not attack; binding stays so dock can clear ghosts.
        assert!(
            !b.sortie_attack(2, 1, 3),
            "same-side target illegal after bind"
        );
        assert_eq!(b.sortie_home(2), Some(1));
        assert!(b.units().iter().any(|x| x.id == 2 && x.hp > 0));
        b.dock_sorties(&[2]);
        assert!(b.units().iter().all(|x| x.id != 2), "bound craft docked");
        assert!(b.units().iter().any(|x| x.id == 1 && x.hp > 0));
        assert_eq!(b.sortie_home(2), None);
    }

    #[test]
    fn secondary_wing_bit_only_when_secondary_selected() {
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            ],
            open_map(4, 1),
        );
        // Primary hits ground; mark only secondary as wing — ground engage uses primary.
        let mut spec = dual_wing_primary();
        spec.secondary = Some(WeaponSpec {
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 10,
            rof: 10,
            verses: [1000; 11],
        });
        assert!(b.configure(1, spec));
        assert!(b.configure_wing(1, WING_SECONDARY));
        b.attack(&[1], 2);
        b.tick();
        // Primary selected → ordinary shot, not launch.
        assert!(b.air_launches().is_empty());
        assert_eq!(b.shots().len(), 1);
    }
}
