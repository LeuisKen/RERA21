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
    pub target: u32,
}

impl Battle {
    /// Bind wing launcher bits on a living unit. Bit0 = primary, bit1 = secondary.
    /// Does not change HP, orders, or weapons. Missing / dead ids return `false`.
    pub fn configure_wing(&mut self, id: u32, slots: u8) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.agents[i].wing_slots = slots;
        true
    }

    /// Wing launch requests from the most recent combat apply phase of [`Battle::tick`].
    pub fn air_launches(&self) -> &[AirLaunch] {
        &self.launches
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
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if !self.sortie_target_ok(ui, ti) {
            return false;
        }
        if !self.can_engage_target(ui, ti) {
            return false;
        }
        self.agents[ui].sortie_home = home;
        self.agents[ui].order = Order::Attack { target };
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
            && self.select_engage_weapon(ai, ti)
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
        let bit = if slot == 0 {
            WING_PRIMARY
        } else {
            WING_SECONDARY
        };
        if slots & bit == 0 {
            return false;
        }
        let host = self.units[ai].id;
        let target = self.units[ti].id;
        let rof = weapon.rof;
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
        let mut crash_ids = alloc::vec::Vec::new();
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
            if self.agents[i].naval.crashable {
                crash_ids.push(self.units[i].id);
            } else {
                self.agents[i].sortie_home = 0;
                self.agents[i].order = Order::Idle;
                self.units[i].hp = 0;
                killed = true;
            }
        }
        for id in crash_ids {
            let _ = self.begin_crash(id, 0);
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
