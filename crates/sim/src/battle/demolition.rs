//! C4 demolition: configure fuse / vulnerability, approach footprint edge, plant, detonate.
//! Reuses engineer edge BFS; does not rebuild occupancy or consume the planter.
//! Sparse active-building tracking; first planter id/owner win; typed fuse results.

use super::{
    Battle, Demolition, KIND_BASE, KIND_INFANTRY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL,
    SIDE_PLAYER,
};

impl Battle {
    /// Bind C4 fuse (`delay`) and building vulnerability (`can_c4`) on a living unit.
    pub fn configure_c4(&mut self, id: u32, delay: Option<u32>, can_c4: bool) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.agents[i].c4_delay = delay;
        self.agents[i].can_c4 = can_c4;
        true
    }

    /// Whether `id` currently holds a planted C4 charge (`setCharge` / `hasCharge`).
    /// `Some(_)` including `Some(0)` is armed — unlike Timer `activeTicks > 0` only.
    pub fn charged(&self, id: u32) -> bool {
        match self.index_of(id) {
            Some(i) => self.agents[i].charge_until.is_some(),
            None => false,
        }
    }

    /// Drop a planted charge (`clearCharge`): timer + first-attacker provenance.
    pub fn clear_charge(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.agents[i].charge_until.is_none() {
            return false;
        }
        self.clear_charge_at(i);
        true
    }

    /// Fuse-expiry demolitions recorded during the latest [`Battle::tick`].
    pub fn demolitions(&self) -> &[Demolition] {
        &self.demolitions
    }

    /// Explicit player C4 order against a living empty neutral shelter.
    /// Sets [`Order::Attack`]; cancels boarding / garrison / capture / maneuver.
    /// Does not relax ordinary [`Battle::attack`], script attack, or Guard.
    pub fn demolish(&mut self, id: u32, target: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if !self.demolish_planter_ok(ui) {
            return false;
        }
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        if !self.c4_pair(ui, ti) || self.units[ti].side != SIDE_NEUTRAL {
            return false;
        }

        self.cancel_boarding(&[id]);
        self.cancel_garrison(&[id]);
        self.cancel_capture(&[id]);
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        self.clear_maneuver(ui);
        self.agents[ui].sleeping = false;
        self.agents[ui].hunting = false;
        self.agents[ui].order = Order::Attack { target };
        self.agents[ui].retaliate = false;
        true
    }

    /// Living hostile C4 infantry → C4-vulnerable building (0/2↔1), or player →
    /// empty SIDE_NEUTRAL shelter with garrison capacity.
    pub(super) fn c4_pair(&self, ui: usize, ti: usize) -> bool {
        if ui >= self.units.len() || ti >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        if u.hp <= 0 || t.hp <= 0 {
            return false;
        }
        if u.kind != KIND_INFANTRY || t.kind != KIND_BASE {
            return false;
        }
        let sides_ok = if self.skirmish_configured() {
            self.hostile(u.side, t.side)
        } else {
            matches!(
                (u.side, t.side),
                (SIDE_PLAYER | SIDE_ALLY, SIDE_ENEMY) | (SIDE_ENEMY, SIDE_PLAYER | SIDE_ALLY)
            )
        };
        // Explicit empty-neutral shelter demolish stays legal (player only).
        let neutral_ok = u.side == SIDE_PLAYER
            && t.side == SIDE_NEUTRAL
            && self.agents[ti]
                .quarters
                .as_ref()
                .is_some_and(|q| q.capacity > 0)
            && self.shelter_cargo_count(t.id) == 0;
        if !sides_ok && !neutral_ok {
            return false;
        }
        if self.agents[ui].c4_delay.is_none() {
            return false;
        }
        self.agents[ti].can_c4
    }

    fn demolish_planter_ok(&self, ui: usize) -> bool {
        if ui >= self.units.len() {
            return false;
        }
        let u = self.units[ui];
        u.side == SIDE_PLAYER
            && u.hp > 0
            && u.kind == KIND_INFANTRY
            && self.agents[ui].c4_delay.is_some()
    }

    /// Approach goal for explicit Attack C4.
    /// `None` when already Chebyshev-adjacent (plant next) or no legal pair.
    /// Far legs chase the building anchor via ordinary `next_step`; near legs use
    /// the shared edge BFS (pinned in `Maneuver::Advance`) so large maps do not
    /// re-flood every step. See [`Battle::capture_attack_approach_goal`].
    pub(super) fn c4_goal(&mut self, ui: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.c4_pair(ui, ti) {
            return None;
        }
        if self.adjacent_to_capture_target(ui, ti) {
            return None;
        }
        self.capture_attack_approach_goal(ui, ti)
    }

    /// Plant on an adjacent legal pair (`setCharge`).
    /// First positive fuse sets absolute `charge_until` plus first attacker id/owner;
    /// repeats leave the timer and provenance alone. Non-positive delay does not arm
    /// (sell stays unblocked via [`Battle::charged`]). Planter always drops Attack →
    /// Idle and survives. No-op when not adjacent.
    pub(super) fn plant_c4(&mut self, ui: usize, ti: usize) {
        if !self.c4_pair(ui, ti) {
            return;
        }
        if !matches!(self.agents[ui].order, Order::Attack { .. }) {
            return;
        }
        if !self.adjacent_to_capture_target(ui, ti) {
            return;
        }
        // Baseline skips plant while the building is invulnerable / warped.
        if self.status_blocks_demolition(self.units[ti].id) {
            return;
        }
        // TODO(compat): baseline EnterBuildingTask interior enter before setCharge;
        // edge-adjacent plant stands in until that trait exists here.
        if self.agents[ti].charge_until.is_none() {
            let delay = self.agents[ui].c4_delay.unwrap_or(0);
            // Non-positive duration: no arm, no sparse insert, planter still idles.
            if delay > 0 {
                let target_id = self.units[ti].id;
                self.agents[ti].charge_until = Some(self.tick.saturating_add(delay));
                self.agents[ti].charge_attacker = Some(self.units[ui].id);
                self.agents[ti].charge_owner = Some(self.units[ui].side);
                self.charge_insert(target_id);
            }
        }
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.clear_maneuver(ui);
    }

    /// Advance active fuses (`Timer.tick` / `onTick`): sparse id order only.
    /// Empty `charges` is O(1). Expired living targets take `hp = 0` for cull and
    /// append a typed [`Demolition`] (no forged Shot / damage numbers).
    pub(super) fn tick_charges(&mut self) {
        if self.charges.is_empty() {
            return;
        }
        let now = self.tick;
        let mut w = 0usize;
        let n = self.charges.len();
        let mut i = 0usize;
        while i < n {
            let id = self.charges[i];
            i = i.saturating_add(1);
            let Some(ti) = self.index_of(id) else {
                // Dead / culled / id gone: drop stale sparse entry (safe under reuse).
                continue;
            };
            let Some(until) = self.agents[ti].charge_until else {
                // Cleared or never armed on this occupant: drop.
                continue;
            };
            if self.units[ti].hp <= 0 {
                // Already dying by other means: drop charge provenance with the corpse.
                self.clear_charge_fields(ti);
                continue;
            }
            if now < until {
                self.charges[w] = id;
                w = w.saturating_add(1);
                continue;
            }
            // Baseline skips destroy while invulnerable / warped; keep the fuse armed.
            if self.status_blocks_demolition(id) {
                self.charges[w] = id;
                w = w.saturating_add(1);
                continue;
            }
            // TODO(compat): bridge buildings take cabHutTrait.demolishBridge instead of
            // DeathType.Demolish when that trait is wired.
            let attacker = self.agents[ti].charge_attacker;
            let owner = self.agents[ti].charge_owner.unwrap_or(self.units[ti].side);
            self.clear_charge_fields(ti);
            // Living→dead via fuse; attacker is the charge planter (first wins).
            // No forged attacker when provenance is missing — Demolition still uses 0.
            let before = self.units[ti].hp;
            self.units[ti].hp = 0;
            self.demolitions.push(Demolition {
                target: id,
                attacker: attacker.unwrap_or(0),
                owner,
            });
            if before > 0 {
                if let Some(attacker_id) = attacker {
                    self.record_campaign_event(super::CampaignEvent::Destroyed {
                        id,
                        attacker: attacker_id,
                    });
                }
            }
        }
        self.charges.truncate(w);
    }

    fn clear_charge_at(&mut self, ti: usize) {
        let id = self.units[ti].id;
        self.clear_charge_fields(ti);
        self.charge_remove(id);
    }

    fn clear_charge_fields(&mut self, ti: usize) {
        self.agents[ti].charge_until = None;
        self.agents[ti].charge_attacker = None;
        self.agents[ti].charge_owner = None;
    }

    fn charge_insert(&mut self, id: u32) {
        match self.charges.binary_search(&id) {
            Ok(_) => {}
            Err(i) => self.charges.insert(i, id),
        }
    }

    fn charge_remove(&mut self, id: u32) {
        if let Ok(i) = self.charges.binary_search(&id) {
            self.charges.remove(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        CampaignEvent, Demolition, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS, Order,
        Quarters, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, default_hp,
        maneuvers::Maneuver,
    };
    use super::*;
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

    fn shelter(cap: u8) -> Quarters {
        Quarters {
            capacity: cap,
            red_percent: 25,
            ..Quarters::default()
        }
    }

    #[test]
    fn c4_amphib_from_water_reaches_two_wide_building() {
        // Left half water, right half land. Amphib SEAL starts on water and must
        // reach a standable edge of a 2×1 C4-vulnerable building on land.
        // Row: W W W L L L L L  (y = 1)
        let w = 8;
        let h = 3;
        let mut water = open_map(w, h);
        for y in 0..h {
            for x in 0..3 {
                water[(y * w + x) as usize] = true;
            }
        }
        let mut b = Battle::new(
            w,
            h,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 4, 1),
            ],
            open_map(w, h),
        );
        b.set_surfaces(water, open_map(w, h));
        assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
        assert!(b.reserve_structure(2, 2, 1));
        assert!(b.configure_c4(1, Some(3), false));
        assert!(b.configure_c4(2, None, true));
        b.attack(&[1], 2);
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ));

        let mut planted = false;
        let mut n = 0;
        while n < 64 {
            let ai = b.index_of(1).unwrap();
            b.agents[ai].move_cooldown = 0;
            b.tick();
            if b.charged(2) {
                planted = true;
                break;
            }
            // Planter must survive and keep closing from water onto the land edge.
            assert!(
                b.units().iter().any(|x| x.id == 1 && x.hp > 0),
                "planter died before plant"
            );
            n += 1;
        }
        assert!(
            planted,
            "amphib C4 must plant on 2-wide building from water"
        );
        let seal = b.units().iter().find(|x| x.id == 1).unwrap();
        assert!(seal.hp > 0, "planter survives");
        assert!(
            matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
            "planter drops Attack after plant"
        );
        // Must have left open water (x<=2) onto a land/edge cell by the 2-wide footprint.
        assert!(
            seal.x >= 3,
            "expected approach onto land-side edge, got ({},{})",
            seal.x,
            seal.y
        );
    }

    #[test]
    fn demolish_sets_attack_and_plants_empty_neutral_shelter() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        // Player+neutral only → auto-winner; campaign keeps demolish/tick live.
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(2), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_quarters(2, shelter(5)));
        assert!(b.demolish(1, 2));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        assert!(matches!(b.agents[ui].order, Order::Attack { target: 2 }));
        assert!(b.c4_pair(ui, ti));
        b.tick();
        assert!(b.charged(2), "adjacent demolish plants on the next tick");
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Idle
        ));
        assert_eq!(
            b.units().iter().find(|x| x.id == 2).unwrap().hp,
            default_hp(KIND_BASE)
        );
        b.tick();
        b.tick();
        assert!(
            !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
            "fuse destroys the shelter"
        );
    }

    #[test]
    fn demolish_cancels_garrison_boarding_capture_maneuver() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 3, 1),
                u(3, SIDE_ENEMY, KIND_BASE, 5, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure_c4(1, Some(3), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_quarters(2, shelter(3)));
        let ui = b.index_of(1).unwrap();
        b.agents[ui].garrison_target = Some(2);
        b.agents[ui].engineer_target = Some(3);
        b.agents[ui].maneuver = Maneuver::Hold;
        b.agents[ui].order = Order::Move { x: 0, y: 0 };
        b.agents[ui].sleeping = true;
        b.agents[ui].hunting = true;
        assert!(b.demolish(1, 2));
        let ui = b.index_of(1).unwrap();
        assert!(b.agents[ui].garrison_target.is_none());
        assert!(b.agents[ui].engineer_target.is_none());
        assert_eq!(b.agents[ui].maneuver, Maneuver::None);
        assert!(!b.agents[ui].sleeping);
        assert!(!b.agents[ui].hunting);
        assert!(matches!(b.agents[ui].order, Order::Attack { target: 2 }));
    }

    #[test]
    fn demolish_rejects_invalid_pairs_and_ordinary_attack_skips_neutral() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(3, SIDE_NEUTRAL, KIND_BASE, 2, 1),
                u(4, SIDE_NEUTRAL, KIND_BASE, 4, 1),
                u(5, SIDE_NEUTRAL, KIND_INFANTRY, 6, 1),
                u(6, SIDE_ENEMY, KIND_BASE, 7, 1),
                u(7, SIDE_ALLY, KIND_BASE, 8, 1),
                u(8, SIDE_PLAYER, KIND_TANK, 9, 1),
            ],
            open_map(10, 4),
        );
        assert!(b.configure_c4(1, Some(3), false));
        assert!(b.configure_c4(3, None, true));
        assert!(b.configure_quarters(3, shelter(4)));
        assert!(b.configure_c4(4, None, true));
        // capacity 0 → not a shelter pair
        assert!(b.configure_quarters(4, shelter(0)));
        assert!(b.configure_c4(6, None, true));
        assert!(b.configure_quarters(6, shelter(2)));
        assert!(b.configure_c4(7, None, true));
        assert!(b.configure_quarters(7, shelter(2)));

        assert!(!b.demolish(2, 3), "non-C4 infantry");
        assert!(!b.demolish(8, 3), "tank cannot demolish");
        assert!(!b.demolish(1, 4), "zero-capacity building");
        assert!(!b.demolish(1, 5), "civilian mobile is not a shelter");
        assert!(
            !b.demolish(1, 6),
            "enemy building uses attack, not demolish"
        );
        assert!(!b.demolish(1, 7), "ally building");
        assert!(!b.demolish(1, 99), "missing target");
        assert!(!b.demolish(99, 3), "missing planter");

        // Ordinary attack must not latch onto neutrals.
        b.attack(&[1], 3);
        assert!(
            !matches!(
                b.agents[b.index_of(1).unwrap()].order,
                Order::Attack { target: 3 }
            ),
            "attack must not accept neutral shelters"
        );

        let ui = b.index_of(1).unwrap();
        b.units[ui].hp = 0;
        assert!(!b.demolish(1, 3));
        b.units[ui].hp = default_hp(KIND_INFANTRY);
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        assert!(!b.demolish(1, 3));
    }

    #[test]
    fn demolish_cancels_when_target_turns_friendly() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 3, 1),
            ],
            open_map(6, 4),
        );
        // Player+neutral only → auto-winner; campaign keeps demolish/tick live.
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(5), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_quarters(2, shelter(3)));
        assert!(b.demolish(1, 2));
        // Simulate occupy / transfer: shelter becomes friendly before plant.
        let ti = b.index_of(2).unwrap();
        b.units[ti].side = SIDE_PLAYER;
        b.tick();
        assert!(!b.charged(2), "friendly shelter must not receive a charge");
        assert!(
            matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
            "Attack must cancel when the target turns friendly"
        );
        assert_eq!(
            b.units().iter().find(|x| x.id == 2).unwrap().hp,
            default_hp(KIND_BASE)
        );
    }

    #[test]
    fn guard_and_forced_attack_without_pair_never_plant_neutral() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        // Player+neutral only → auto-winner; campaign keeps tick live for Guard/Attack.
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(3), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_quarters(2, shelter(2)));
        let ui = b.index_of(1).unwrap();
        let hp0 = b.units[b.index_of(2).unwrap()].hp;

        b.agents[ui].order = Order::Guard { target: 2 };
        b.tick();
        assert!(!b.charged(2), "Guard never plants");
        assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().hp, hp0);

        // Attack on a can_c4=false shelter: c4_pair fails; neutral gate idles.
        assert!(b.configure_c4(2, None, false));
        let ui = b.index_of(1).unwrap();
        b.agents[ui].order = Order::Attack { target: 2 };
        b.tick();
        assert!(!b.charged(2));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Idle
        ));
        assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().hp, hp0);
    }

    #[test]
    fn skirmish_c4_pair_hostile_side_four_not_teammate() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, 4, KIND_BASE, 3, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        assert!(b.configure_c4(1, Some(1), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_c4(3, None, true));
        let ui = b.index_of(1).unwrap();
        assert!(
            !b.c4_pair(ui, b.index_of(2).unwrap()),
            "same-team building blocked"
        );
        assert!(
            b.c4_pair(ui, b.index_of(3).unwrap()),
            "hostile side 4 C4-ok"
        );
    }

    #[test]
    fn zero_delay_does_not_arm_or_block_sell() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_NEUTRAL, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(0), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_quarters(2, shelter(2)));
        assert!(b.demolish(1, 2));
        b.tick();
        assert!(!b.charged(2), "non-positive fuse must not arm");
        assert!(b.charges.is_empty(), "sparse list stays empty");
        assert!(
            matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
            "planter still completes plant step"
        );
        assert!(
            b.units().iter().any(|x| x.id == 1 && x.hp > 0),
            "planter not consumed"
        );
        // Sell gates (match layer) key off charged(); unarmed ⇒ not blocked.
        assert!(!b.charged(2));
    }

    #[test]
    fn repeat_plant_keeps_first_attacker_and_fuse() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            ],
            open_map(8, 4),
        );
        assert!(b.configure_c4(1, Some(5), false));
        assert!(b.configure_c4(3, Some(1), false));
        assert!(b.configure_c4(2, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        let uj = b.index_of(3).unwrap();
        b.agents[ui].order = Order::Attack { target: 2 };
        b.plant_c4(ui, ti);
        assert!(b.charged(2));
        let until = b.agents[ti].charge_until;
        assert_eq!(b.agents[ti].charge_attacker, Some(1));
        assert_eq!(b.agents[ti].charge_owner, Some(SIDE_PLAYER));
        // Second planter with a shorter fuse must not refresh or steal ownership.
        b.agents[uj].order = Order::Attack { target: 2 };
        b.plant_c4(uj, ti);
        assert_eq!(b.agents[ti].charge_until, until);
        assert_eq!(b.agents[ti].charge_attacker, Some(1));
        assert_eq!(b.agents[ti].charge_owner, Some(SIDE_PLAYER));
        assert_eq!(b.charges, vec![2]);
        assert!(matches!(
            b.agents[b.index_of(3).unwrap()].order,
            Order::Idle
        ));
    }

    #[test]
    fn fuse_expiry_records_typed_demolition() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        assert!(b.configure_c4(1, Some(2), false));
        assert!(b.configure_c4(2, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        b.agents[ui].order = Order::Attack { target: 2 };
        b.plant_c4(ui, ti);
        assert!(b.charged(2));
        assert!(b.demolitions().is_empty());
        b.tick();
        assert!(b.charged(2), "still armed before deadline");
        assert!(b.demolitions().is_empty());
        b.tick();
        assert!(
            !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
            "deadline destroys the building"
        );
        assert_eq!(
            b.demolitions(),
            &[Demolition {
                target: 2,
                attacker: 1,
                owner: SIDE_PLAYER,
            }]
        );
        assert!(b.charges.is_empty());
        assert!(b.shots().is_empty(), "demolition must not forge Shot rows");
    }

    #[test]
    fn early_remove_and_id_reuse_does_not_hit_new_occupant() {
        // Target id must exceed every survivor after cull so reinforce accepts reuse.
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(8, 4),
        );
        assert!(b.configure_c4(1, Some(4), false));
        assert!(b.configure_c4(9, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(9).unwrap();
        b.agents[ui].order = Order::Attack { target: 9 };
        b.plant_c4(ui, ti);
        assert!(b.charged(9));
        // Premature death before fuse: no Demolition, sparse entry dropped on tick.
        b.units[ti].hp = 0;
        b.tick();
        assert!(b.index_of(9).is_none());
        assert!(b.demolitions().is_empty());
        assert!(!b.charges.contains(&9));
        // Reuse id 9 for a fresh vulnerable building (9 > survivors 1,2).
        assert!(b.reinforce(u(9, SIDE_ENEMY, KIND_BASE, 2, 1)));
        assert!(b.configure_c4(9, None, true));
        assert!(!b.charged(9), "reuse must start uncharged");
        b.tick();
        b.tick();
        b.tick();
        b.tick();
        assert!(
            b.units().iter().any(|x| x.id == 9 && x.hp > 0),
            "reused id must not inherit the old fuse"
        );
        assert!(
            b.demolitions().iter().all(|d| d.target != 9),
            "stale fuse must not attribute demolition to the new occupant"
        );
    }

    #[test]
    fn multi_target_batch_tick_stable_id_order() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(5, SIDE_ENEMY, KIND_BASE, 5, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 7, 1),
                u(8, SIDE_ENEMY, KIND_BASE, 8, 1),
            ],
            open_map(10, 4),
        );
        assert!(b.configure_c4(1, Some(1), false));
        assert!(b.configure_c4(3, Some(1), false));
        assert!(b.configure_c4(4, Some(1), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_c4(5, None, true));
        assert!(b.configure_c4(8, None, true));
        // Plant in non-id order; sparse list must still advance by stable id.
        for (planter, target) in [(4, 8), (1, 2), (3, 5)] {
            let ui = b.index_of(planter).unwrap();
            let ti = b.index_of(target).unwrap();
            b.agents[ui].order = Order::Attack { target };
            b.plant_c4(ui, ti);
        }
        assert_eq!(b.charges, vec![2, 5, 8]);
        b.tick();
        assert_eq!(
            b.demolitions(),
            &[
                Demolition {
                    target: 2,
                    attacker: 1,
                    owner: SIDE_PLAYER,
                },
                Demolition {
                    target: 5,
                    attacker: 3,
                    owner: SIDE_PLAYER,
                },
                Demolition {
                    target: 8,
                    attacker: 4,
                    owner: SIDE_PLAYER,
                },
            ]
        );
        assert!(b.charges.is_empty());
        // Same batch again with clear_charge mid-way must stay consistent for leftovers.
        let mut b2 = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(5, SIDE_ENEMY, KIND_BASE, 5, 1),
            ],
            open_map(10, 4),
        );
        assert!(b2.configure_c4(1, Some(1), false));
        assert!(b2.configure_c4(3, Some(1), false));
        assert!(b2.configure_c4(2, None, true));
        assert!(b2.configure_c4(5, None, true));
        for (planter, target) in [(1, 2), (3, 5)] {
            let ui = b2.index_of(planter).unwrap();
            let ti = b2.index_of(target).unwrap();
            b2.agents[ui].order = Order::Attack { target };
            b2.plant_c4(ui, ti);
        }
        assert!(b2.clear_charge(2));
        assert!(!b2.charged(2));
        b2.tick();
        assert_eq!(
            b2.demolitions(),
            &[Demolition {
                target: 5,
                attacker: 3,
                owner: SIDE_PLAYER,
            }]
        );
    }

    #[test]
    fn campaign_c4_fuse_records_destroyed_with_charge_attacker() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(9, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(2), false));
        assert!(b.configure_c4(2, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        b.agents[ui].order = Order::Attack { target: 2 };
        b.plant_c4(ui, ti);
        assert!(b.charged(2));
        assert!(b.campaign_events().is_empty(), "plant is not Destroyed");
        b.tick();
        assert!(b.charged(2));
        assert!(b.campaign_events().is_empty());
        b.tick();
        assert!(
            !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
            "fuse still destroys"
        );
        assert_eq!(
            b.demolitions(),
            &[Demolition {
                target: 2,
                attacker: 1,
                owner: SIDE_PLAYER,
            }]
        );
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }]
        );
        assert!(b.shots().is_empty());
        b.clear_campaign_events();
        assert!(b.campaign_events().is_empty());
    }

    #[test]
    fn campaign_c4_destroyed_keeps_first_planter_not_second() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(2), false));
        assert!(b.configure_c4(3, Some(1), false));
        assert!(b.configure_c4(2, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        let uj = b.index_of(3).unwrap();
        b.agents[ui].order = Order::Attack { target: 2 };
        b.plant_c4(ui, ti);
        b.agents[uj].order = Order::Attack { target: 2 };
        b.plant_c4(uj, ti);
        assert_eq!(b.agents[ti].charge_attacker, Some(1));
        b.tick();
        b.tick();
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Destroyed { id: 2, attacker: 1 }],
            "Destroyed must use first charge attacker"
        );
        assert_eq!(
            b.demolitions(),
            &[Demolition {
                target: 2,
                attacker: 1,
                owner: SIDE_PLAYER,
            }]
        );
    }

    #[test]
    fn non_campaign_c4_fuse_creates_no_destroyed_events() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            ],
            open_map(6, 4),
        );
        assert!(b.configure_c4(1, Some(1), false));
        assert!(b.configure_c4(2, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(2).unwrap();
        b.agents[ui].order = Order::Attack { target: 2 };
        b.plant_c4(ui, ti);
        b.tick();
        assert!(
            !b.units().iter().any(|x| x.id == 2 && x.hp > 0),
            "demolition still applies"
        );
        assert_eq!(
            b.demolitions(),
            &[Demolition {
                target: 2,
                attacker: 1,
                owner: SIDE_PLAYER,
            }]
        );
        assert!(
            b.campaign_events().is_empty(),
            "non-campaign must not record Destroyed"
        );
    }

    #[test]
    fn campaign_c4_early_remove_does_not_record_destroyed_from_fuse() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(9, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(4), false));
        assert!(b.configure_c4(9, None, true));
        let ui = b.index_of(1).unwrap();
        let ti = b.index_of(9).unwrap();
        b.agents[ui].order = Order::Attack { target: 9 };
        b.plant_c4(ui, ti);
        // Premature death before fuse: no Demolition and no Destroyed from charge.
        b.units[ti].hp = 0;
        b.tick();
        assert!(b.index_of(9).is_none());
        assert!(b.demolitions().is_empty());
        assert!(
            !b.campaign_events()
                .iter()
                .any(|e| matches!(e, CampaignEvent::Destroyed { id: 9, .. })),
            "early remove must not forge fuse Destroyed"
        );
    }

    #[test]
    fn campaign_multi_c4_batch_destroyed_stable_id_order() {
        let mut b = Battle::new(
            10,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
                u(5, SIDE_ENEMY, KIND_BASE, 5, 1),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 7, 1),
                u(8, SIDE_ENEMY, KIND_BASE, 8, 1),
            ],
            open_map(10, 4),
        );
        b.set_campaign(true);
        assert!(b.configure_c4(1, Some(1), false));
        assert!(b.configure_c4(3, Some(1), false));
        assert!(b.configure_c4(4, Some(1), false));
        assert!(b.configure_c4(2, None, true));
        assert!(b.configure_c4(5, None, true));
        assert!(b.configure_c4(8, None, true));
        for (planter, target) in [(4, 8), (1, 2), (3, 5)] {
            let ui = b.index_of(planter).unwrap();
            let ti = b.index_of(target).unwrap();
            b.agents[ui].order = Order::Attack { target };
            b.plant_c4(ui, ti);
        }
        b.tick();
        assert_eq!(
            b.campaign_events(),
            &[
                CampaignEvent::Destroyed { id: 2, attacker: 1 },
                CampaignEvent::Destroyed { id: 5, attacker: 3 },
                CampaignEvent::Destroyed { id: 8, attacker: 4 },
            ]
        );
        assert_eq!(b.demolitions().len(), 3);
    }
}
