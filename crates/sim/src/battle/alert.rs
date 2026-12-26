//! Map sleep / wake and campaign hunt missions.

use super::{Battle, KIND_BASE, Order, SIDE_ENEMY, SIDE_PLAYER, chebyshev, maneuvers::Maneuver};
use alloc::vec::Vec;

mod approach;
mod threat;

#[derive(Clone, Debug)]
pub(super) struct GroundHunt {
    rate: u32,
    /// Usually empty. Some maps assign ids in a different order from placement.
    placement: Vec<u32>,
    /// Current roster slots dispatched by the ordered pass. Only reordered
    /// maps need this scratch space. A new unit can reuse a vacated slot.
    pub(super) dispatched: Vec<bool>,
}

/// Idle hunt retries are spaced 15 ticks apart, dispersed by unit id.
const HUNT_RETRY_PERIOD: u32 = 15;

impl Battle {
    /// Reconsider a held approach when the target moves outside this
    /// multiple of the approach radius, independently of a mission clock.
    pub fn set_approach_reset(&mut self, multiplier: u32) {
        self.approach_reset = multiplier;
    }

    /// The Hunt clock is independent of takeoff, hovering and landing.
    pub fn set_rotor_hunt_ticks(&mut self, ticks: u32) {
        self.rotor_hunt_ticks = Some(ticks);
    }

    /// Set the mission rate independently of Guard, Attack and weapon reload.
    pub fn configure_ground_hunt(&mut self, rate: u32, reset: u32, placements: &[(u32, u8)]) {
        // Formation ids reflect placement priority, not mission visitation.
        // Preserve the authored interleaving of vehicles and foot soldiers
        // only if the ordinary id pass would visit them out of order.
        let mobile = placements.iter().map(|&(id, _)| id).filter(|&id| {
            self.index_of(id).is_some_and(|i| {
                self.agents[i].motion.jet != 0
                    || self.is_ground_drive(i)
                    || self.is_walking_infantry(i)
            })
        });
        let placement = if mobile.clone().is_sorted() {
            Vec::new()
        } else {
            mobile.collect()
        };
        self.set_approach_reset(reset);
        self.ground_hunt = Some(GroundHunt {
            rate,
            placement,
            dispatched: Vec::new(),
        });
    }

    pub(super) fn timed_jet_hunter(&self, i: usize) -> bool {
        let a = &self.agents[i];
        a.hunting && a.motion.jet != 0 && self.campaign && self.rotor_hunt_ticks.is_some()
    }

    pub(super) fn timed_hunter(&self, i: usize) -> bool {
        self.timed_ground_hunter(i) || self.timed_jet_hunter(i)
    }

    pub(super) fn timed_ground_hunter(&self, i: usize) -> bool {
        let a = &self.agents[i];
        // Skirmish has no campaign hunt pass. Its mobile units must continue
        // to visit Hunt after berserk clears. Engineers have a capture search.
        a.hunting
            && !a.special.engineer
            && a.mobility != super::MOBILITY_FLY
            && !self.timed_jet_hunter(i)
            && (!self.campaign
                || self.is_berserk(self.units[i].id)
                || (self.ground_hunt.is_some() && a.spec.is_some() && self.is_ground_drive(i)))
    }

    /// The active mission owns the object's turn in the scenario sequence.
    /// Changing from Guard to Capture must not move it behind the other guards.
    fn visit_placed_mobile(&mut self, explored: &dyn Fn(u8, i32, i32) -> bool) {
        let Some(config) = &mut self.ground_hunt else {
            return;
        };
        config.dispatched.clear();
        if config.placement.is_empty() {
            return;
        }
        let mut ids = core::mem::take(&mut config.placement);
        let mut dispatched = core::mem::take(&mut config.dispatched);
        dispatched.resize(self.units.len(), false);
        ids.retain(|&id| {
            let Some(i) = self.index_of(id) else {
                return false;
            };
            if self.units[i].hp <= 0 || dispatched[i] {
                return false;
            }
            if self.agents[i].worker {
                self.visit_placed_miner_guard(i);
            } else {
                self.visit_mobile_mission(i, explored);
            }
            dispatched[i] = true;
            true
        });
        if let Some(config) = &mut self.ground_hunt {
            config.placement = ids;
            config.dispatched = dispatched;
        }
    }

    /// Mark living non-building units as sleeping (suppresses autonomous fire).
    /// In skirmish only map-owned noncombatants may receive this mission.
    pub fn scenario_sleep(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 || u.kind == KIND_BASE || (!self.campaign && u.side != super::SIDE_NEUTRAL)
            {
                continue;
            }
            self.agents[i].sleeping = true;
            self.agents[i].retaliate = false;
        }
    }

    /// Clear sleep only on units that are already marked sleeping.
    /// Active (non-sleeping) units are left unchanged.
    pub fn scenario_wake(&mut self, ids: &[u32]) {
        if self.winner.is_some() {
            return;
        }
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 || u.kind == KIND_BASE || (!self.campaign && u.side != super::SIDE_NEUTRAL)
            {
                continue;
            }
            if !self.agents[i].sleeping {
                continue;
            }
            self.agents[i].sleeping = false;
        }
    }

    /// Cancel orders / board / garrison / capture and begin map-wide hunt.
    /// Side 0↔1 only; skips workers, unarmed units, and buildings.
    /// Drives and jumpjets with a bound mission rate acquire on their
    /// first visit. Other units acquire immediately and stagger idle retries.
    pub fn scenario_hunt(&mut self, ids: &[u32]) {
        if !self.campaign || self.winner.is_some() || ids.is_empty() {
            return;
        }
        self.order_ids.clear();
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            let u = self.units[i];
            if u.hp <= 0 || u.kind == KIND_BASE {
                continue;
            }
            if u.side != SIDE_PLAYER && u.side != SIDE_ENEMY {
                continue;
            }
            if self.agents[i].worker || !self.has_weapon(i) {
                continue;
            }
            self.order_ids.push(id);
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return;
        }
        let selected = core::mem::take(&mut self.order_ids);
        self.cancel_boarding(&selected);
        self.cancel_garrison(&selected);
        self.cancel_capture(&selected);
        for &id in &selected {
            let Some(i) = self.index_of(id) else {
                continue;
            };
            self.begin_hunt(i);
        }
    }

    pub fn hunt_after_control(&mut self, id: u32) {
        let Some(i) = self.index_of(id) else { return };
        if !self.computer_controlled(i)
            || self.units[i].hp <= 0
            || self.units[i].kind == KIND_BASE
            || self.agents[i].worker
            || !self.has_weapon(i)
        {
            return;
        }
        self.cancel_boarding(&[id]);
        self.cancel_garrison(&[id]);
        self.cancel_capture(&[id]);
        self.cancel_entry(&[id]);
        self.begin_hunt(i);
    }

    fn begin_hunt(&mut self, i: usize) {
        self.agents[i].garrison_target = None;
        self.agents[i].engineer_target = None;
        self.agents[i].sleeping = false;
        self.agents[i].hunting = true;
        self.agents[i].firing_goal = None;
        self.agents[i].retaliate = false;
        self.agents[i].maneuver = Maneuver::None;
        if self.timed_hunter(i) {
            self.agents[i].scan.visit = self.tick.saturating_add(1);
            self.agents[i].order = Order::Idle;
            return;
        }
        if let Some(target) = self.hunt_nearest_foe(i) {
            self.agents[i].order = Order::Attack { target };
        } else {
            self.agents[i].order = Order::Idle;
        }
    }

    /// Keep a valid target. Timed missions share the mobile turn with Guard.
    pub(super) fn tick_hunters(&mut self, explored: &dyn Fn(u8, i32, i32) -> bool) {
        if !self.campaign || self.winner.is_some() {
            return;
        }
        for ui in 0..self.units.len() {
            if !self.agents[ui].hunting {
                continue;
            }
            if self.units[ui].hp <= 0 || self.units[ui].kind == KIND_BASE {
                self.agents[ui].hunting = false;
                continue;
            }
            let side = self.units[ui].side;
            if side != SIDE_PLAYER && side != SIDE_ENEMY && !self.is_berserk(self.units[ui].id) {
                self.agents[ui].hunting = false;
                continue;
            }
            if self.timed_hunter(ui) {
                continue;
            }
            if let Order::Attack { target } = self.agents[ui].order {
                if let Some(ti) = self.index_of(target)
                    && self.units[ti].hp > 0
                    && self.can_engage_target(ui, ti)
                {
                    continue;
                }
                self.agents[ui].order = Order::Idle;
            }
            if !matches!(self.agents[ui].order, Order::Idle) {
                continue;
            }
            if self.agents[ui].worker || !self.has_weapon(ui) {
                continue;
            }
            let id = self.units[ui].id;
            if self.tick % HUNT_RETRY_PERIOD != id % HUNT_RETRY_PERIOD {
                continue;
            }
            if let Some(target) = self.hunt_nearest_foe(ui) {
                self.agents[ui].order = Order::Attack { target };
                self.agents[ui].retaliate = false;
                self.agents[ui].maneuver = Maneuver::None;
            }
        }
        self.visit_placed_mobile(explored);
    }

    pub(super) fn visit_hunt(&mut self, ui: usize) {
        let a = &self.agents[ui];
        if a.sleeping
            || a.worker
            || self.tick < a.scan.visit
            || !matches!(a.order, Order::Attack { .. } | Order::Idle)
        {
            return;
        }
        let flying = self.timed_jet_hunter(ui);
        let rate = if flying {
            self.rotor_hunt_ticks
        } else {
            self.ground_hunt.as_ref().map(|config| config.rate)
        }
        .or(self.abilities.globals.hunt_ticks)
        .unwrap_or(HUNT_RETRY_PERIOD);
        // Refresh the search deadline even when retaining a live contact.
        // The next mission interval is drawn only after the approach visit.
        self.agents[ui]
            .scan
            .schedule(self.tick, self.targeting_delay, &mut self.scenario_rng);
        let held = match self.agents[ui].order {
            Order::Attack { target } => self.index_of(target).filter(|&ti| {
                self.units[ti].hp > 0
                    && self.combat_may_target(ui, ti)
                    && self.can_engage_target(ui, ti)
                    && self.auto_target_visible(ui, ti)
            }),
            _ => None,
        };
        let contact = held.or_else(|| self.hunt_nearest_foe(ui).and_then(|id| self.index_of(id)));
        if let Some(ti) = contact {
            let target = self.units[ti].id;
            let previous = held.and(self.agents[ui].firing_goal);
            self.agents[ui].order = Order::Attack { target };
            self.agents[ui].retaliate = false;
            // Flight owns its approach throughout climb and cruise. Only a
            // surface vehicle reserves a firing cell during the mission visit.
            if !flying {
                self.ensure_occupancy();
                self.agents[ui].firing_goal =
                    self.hunt_approach(ui, ti, previous, self.approach_reset);
            }
        } else {
            self.agents[ui].order = Order::Idle;
            self.agents[ui].firing_goal = None;
        }
        let interval = self.next_mission_interval(rate);
        self.agents[ui].scan.visit = self.tick.saturating_add(interval);
    }

    /// Ordinary missions pick their nearest combatant foe. A berserk mission
    /// can also pursue its own side and rates eligible contacts by threat.
    /// Skips targets that fail [`Battle::can_engage_target`] (weapon / captive rules)
    /// or [`Battle::auto_target_visible`] (cloak / disguise), matching auto-acquire.
    pub(super) fn hunt_nearest_foe(&self, ui: usize) -> Option<u32> {
        if !self.has_weapon(ui) || self.agents[ui].worker {
            return None;
        }
        if self.agents[ui].special.capacity > 0 && !self.control_can_auto_acquire(ui) {
            return None;
        }
        if self.is_berserk(self.units[ui].id) {
            return self.berserk_hunt_target(ui);
        }
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        let mut best: Option<(i32, u32)> = None;
        for (ti, u) in self.units.iter().enumerate() {
            if u.hp <= 0 || !self.combat_may_target(ui, ti) {
                continue;
            }
            if !self.acquisition_candidate(ui, ti)
                || !self.can_engage_target(ui, ti)
                || !self.worth_firing_at(ui, ti)
            {
                continue;
            }
            if !self.auto_target_visible(ui, ti) {
                continue;
            }
            let d = chebyshev(ux, uy, u.x, u.y);
            let better = match best {
                None => true,
                Some((bd, bid)) => d < bd || (d == bd && u.id < bid),
            };
            if better {
                best = Some((d, u.id));
            }
        }
        best.map(|(_, id)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_PLAYER, Unit,
        UnitSpec, default_hp,
    };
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
        vec![false; (w as usize).saturating_mul(h as usize)]
    }

    fn gun(range_cells: i32, damage: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof: 8,
            speed: 5,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn a_hunter_rearms_after_its_search_and_before_the_next_object() {
        use crate::battle::KIND_TANK;
        let mut b = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 4),
            ],
            open_map(9, 9),
        );
        b.seed_scenario(3);
        assert!(b.configure(1, gun(4, 10)));
        b.agents[0].hunting = true;
        b.tick = 1;
        b.prepare_targeting_index();
        let mut stream = b.scenario_rng.clone();
        stream.range(0..=2); // Target search
        stream.range(0..=2); // Mission interval
        let reload = 8 + stream.range(0..=2) as u16;
        b.visit_mobile_mission(0, &|_, _, _| true);
        assert_eq!(b.agents[0].cooldown, reload);
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.scenario_rng, stream);
        b.resolve_combat();
        assert_eq!(b.shots().len(), 1);
    }

    #[test]
    fn berserk_hunt_scores_both_weapons_and_keeps_only_an_eligible_contact() {
        use crate::battle::{KIND_TANK, ThreatGlobals};
        let mut b = Battle::new(
            9,
            9,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 4),
                u(2, SIDE_ENEMY, KIND_TANK, 4, 4),
                u(3, SIDE_ENEMY, KIND_TANK, 4, 5),
                u(4, SIDE_ENEMY, KIND_TANK, 5, 4),
            ],
            open_map(9, 9),
        );
        for id in 1..=4 {
            let mut spec = gun(5, 6);
            if id == 4 {
                spec.verses = [100; 11];
            }
            assert!(b.configure(id, spec));
        }
        b.abilities.globals.threat = ThreatGlobals {
            target_effectiveness_q16: -200 * 65536,
            target_distance_q16: -10 * 65536,
            ..Default::default()
        };
        assert_eq!(b.hunt_nearest_foe(1), Some(1));
        assert!(b.status_berserk_start(1, 100));
        assert_eq!(b.hunt_nearest_foe(1), Some(4));
        b.tick += 1;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.agents[1].order, Order::Attack { target: 4 });
        b.agents[2].order = Order::Attack { target: 2 };
        assert_eq!(b.hunt_nearest_foe(1), Some(3));
        b.tick = b.agents[1].scan.visit;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.agents[1].order, Order::Attack { target: 4 });
        b.abilities.rows[3].berserk_friendly = true;
        b.tick = b.agents[1].scan.visit;
        b.update_maneuvers(&|_, _, _| true);
        assert_eq!(b.agents[1].order, Order::Attack { target: 3 });
    }

    #[test]
    fn recovering_skirmish_hunter_drops_friendly_contact_and_seeks_a_hostile_seat() {
        use crate::battle::KIND_TANK;
        for kind in [KIND_TANK, KIND_INFANTRY] {
            let mut b = Battle::new(
                7,
                3,
                vec![
                    u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                    u(2, SIDE_ENEMY, KIND_TANK, 4, 1),
                    u(3, 4, kind, 5, 1),
                ],
                open_map(7, 3),
            );
            assert!(b.set_skirmish_seats([
                (SIDE_PLAYER, 1, false),
                (SIDE_ENEMY, 2, false),
                (4, 2, true)
            ]));
            for id in 1..=3 {
                assert!(b.configure(id, gun(5, 6)));
            }
            assert!(b.status_berserk_start(2, 1));
            b.agents[2].order = Order::Attack { target: 2 };
            b.tick += 1;
            b.tick_status();
            assert!(!b.is_berserk(3));
            assert!(b.timed_ground_hunter(2));
            b.update_maneuvers(&|_, _, _| true);
            assert_eq!(b.agents[2].order, Order::Attack { target: 1 });
            assert!(b.agents[2].scan.visit > b.tick);
        }
    }

    #[test]
    fn skirmish_sleep_keeps_parked_targets_stationary_but_vulnerable() {
        use crate::battle::{KIND_TANK, SIDE_NEUTRAL};
        let mut b = Battle::new(
            10,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_NEUTRAL, KIND_TANK, 1, 0),
                u(3, SIDE_ENEMY, KIND_TANK, 9, 0),
            ],
            open_map(10, 1),
        );
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        b.scenario_sleep(&[1, 2, 3]);
        assert!(!b.agents[0].sleeping && b.agents[1].sleeping && !b.agents[2].sleeping);
        let hp = b.units[1].hp;
        assert_eq!(b.order_force_attack(&[1], 2, false), 1);
        b.tick();
        assert!(b.units[1].hp > 0 && b.units[1].hp < hp);
        assert_eq!(b.agents[1].order, Order::Idle);
        assert!(b.agents[1].sleeping && !b.agents[1].retaliate);
        assert_eq!((b.units[1].x, b.units[1].y), (1, 0));
        assert_eq!(b.winner(), None);
    }

    #[test]
    fn sleep_wake_only_marked_and_campaign_gated() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
                u(3, SIDE_ENEMY, KIND_BASE, 4, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 6, 0),
            ],
            open_map(8, 1),
        );
        b.scenario_sleep(&[1, 2, 3]);
        assert!(!b.agents[b.index_of(1).unwrap()].sleeping);
        b.set_campaign(true);
        b.scenario_sleep(&[1, 2, 3, 4]);
        assert!(b.agents[b.index_of(1).unwrap()].sleeping);
        assert!(b.agents[b.index_of(2).unwrap()].sleeping);
        assert!(
            !b.agents[b.index_of(3).unwrap()].sleeping,
            "buildings ignore sleep"
        );
        assert!(b.agents[b.index_of(4).unwrap()].sleeping);

        // Wake only clears marked sleepers; active unit 4 stays sleeping until listed
        // while non-sleeper stays untouched when woken without the flag.
        let i2 = b.index_of(2).unwrap();
        b.agents[i2].sleeping = false;
        b.agents[i2].order = Order::Attack { target: 4 };
        b.scenario_wake(&[1, 2]);
        assert!(!b.agents[b.index_of(1).unwrap()].sleeping);
        assert!(
            matches!(
                b.agents[b.index_of(2).unwrap()].order,
                Order::Attack { target: 4 }
            ),
            "wake must not rewrite active non-sleepers"
        );
        assert!(b.agents[b.index_of(4).unwrap()].sleeping);
        b.scenario_wake(&[4]);
        assert!(!b.agents[b.index_of(4).unwrap()].sleeping);

        b.end_campaign(SIDE_PLAYER);
        b.scenario_sleep(&[1]);
        assert!(!b.agents[b.index_of(1).unwrap()].sleeping);
    }

    #[test]
    fn hunt_nearest_engageable_skips_worker_ally_and_invalid_weapon() {
        let mut b = Battle::new(
            16,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
                u(3, SIDE_ALLY, KIND_INFANTRY, 2, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
                u(5, SIDE_PLAYER, KIND_INFANTRY, 10, 0),
                u(6, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            ],
            open_map(16, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gun(5, 12)));
        assert!(b.configure(2, gun(5, 12)));
        assert!(b.configure(3, gun(5, 12)));
        assert!(b.configure(4, gun(5, 12)));
        assert!(b.configure(5, gun(5, 12)));
        // Ground-only gun: flyer 6 is illegal; land 4 is farther but valid.
        assert!(b.set_mobility(6, MOBILITY_FLY));
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 1,
                range_256: 12 * 256,
                damage: 12,
                rof: 8,
                speed: 5,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        b.set_worker(2, true);

        b.scenario_hunt(&[1, 2, 3]);
        let a1 = &b.agents[b.index_of(1).unwrap()];
        assert!(a1.hunting);
        assert!(matches!(a1.order, Order::Attack { target: 4 }));
        assert!(
            !b.agents[b.index_of(2).unwrap()].hunting,
            "workers skip hunt"
        );
        assert!(
            !b.agents[b.index_of(3).unwrap()].hunting,
            "side2 must not hunt"
        );

        // Equal distance: smaller id wins (player 4 and a twin at same cell is N/A;
        // place two foes same dist via different axes).
        let mut tie = Battle::new(
            5,
            5,
            vec![
                u(10, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
                u(20, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(7, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            ],
            open_map(5, 5),
        );
        tie.set_campaign(true);
        assert!(tie.configure(10, gun(8, 10)));
        assert!(tie.configure(20, gun(8, 10)));
        assert!(tie.configure(7, gun(8, 10)));
        tie.scenario_hunt(&[10]);
        assert!(matches!(
            tie.agents[tie.index_of(10).unwrap()].order,
            Order::Attack { target: 7 }
        ));
    }

    #[test]
    fn hunt_reacquires_after_target_loss_on_stagger() {
        let mut b = Battle::new(
            12,
            1,
            vec![
                u(15, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 9, 0),
            ],
            open_map(12, 1),
        );
        b.set_campaign(true);
        assert!(b.configure(15, gun(4, 20)));
        assert!(b.configure(2, gun(4, 20)));
        assert!(b.configure(8, gun(4, 20)));
        b.scenario_hunt(&[15]);
        assert!(matches!(
            b.agents[b.index_of(15).unwrap()].order,
            Order::Attack { target: 2 }
        ));

        // Simulate quarry death → idle; retry only when tick ≡ id (mod 15).
        let hi = b.index_of(15).unwrap();
        b.agents[hi].order = Order::Idle;
        let ti = b.index_of(2).unwrap();
        b.units[ti].hp = 0;
        b.tick = 1;
        b.tick_hunters(&|_, _, _| true);
        assert!(
            b.order_idle(15),
            "off-cadence idle must not rescan every tick"
        );
        b.tick = 15; // 15 % 15 == 15 % 15
        b.tick_hunters(&|_, _, _| true);
        assert!(matches!(
            b.agents[b.index_of(15).unwrap()].order,
            Order::Attack { target: 8 }
        ));
    }

    #[test]
    fn hunt_ignored_outside_campaign() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
            ],
            open_map(6, 1),
        );
        assert!(b.configure(1, gun(5, 10)));
        b.scenario_hunt(&[1]);
        assert!(!b.agents[b.index_of(1).unwrap()].hunting);
        assert!(b.order_idle(1));
    }
}
