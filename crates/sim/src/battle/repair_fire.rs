//! Restorative fire on an order or on watch. The active armament (including an
//! embarked gunner) determines the eligible armor, dose, reach and reload.
use super::{
    Battle, CombatVisualKind, KIND_BASE, MOBILITY_FLY, Order, SIDE_NEUTRAL, SIDE_PLAYER, WeaponRef,
    maneuvers::Maneuver, select_slot, targets_match, turret,
};

impl Battle {
    /// A repair-only armament has no hostile fallback when a damaged
    /// opponent is under the pointer.
    pub fn player_repair_weapon(&self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let unit = self.units[ui];
        unit.side == SIDE_PLAYER && unit.hp > 0 && self.mends(ui)
    }

    /// The armament restores and never harms. On watch such a unit looks for
    /// damaged allies instead of enemies.
    pub(super) fn mends(&self, ui: usize) -> bool {
        self.agents[ui].spec.as_ref().is_some_and(|s| {
            let secondary = s.secondary.as_ref().map_or(0, |gun| gun.damage);
            (s.damage < 0 || secondary < 0) && s.damage <= 0 && secondary <= 0
        })
    }

    /// The current target, ordered or found on watch, is to be repaired.
    pub(super) fn mending(&self, ui: usize) -> bool {
        match self.agents[ui].order {
            Order::Repair { .. } => true,
            Order::Guard { .. } => self.mends(ui),
            _ => false,
        }
    }

    /// `ui` can repair `ti` without moving.
    pub(super) fn mends_from_here(&self, ui: usize, ti: usize) -> bool {
        self.repair_weapon(ui, ti)
            .is_some_and(|(slot, gun)| self.repair_in_reach(ui, ti, slot, gun))
    }

    /// Read-only counterpart of the immediate order. A rider in limbo is
    /// never a separate weapon source or a target.
    pub fn can_repair_target(&self, id: u32, target: u32) -> bool {
        let (Some(ui), Some(ti)) = (self.index_of(id), self.index_of(target)) else {
            return false;
        };
        self.winner.is_none()
            && self.units[ui].side == SIDE_PLAYER
            && self.repair_weapon(ui, ti).is_some()
    }

    /// Only actual recipients relinquish pending movement and reservations.
    pub fn order_repair_target(&mut self, ids: &[u32], target: u32) -> &[u32] {
        self.order_ids.clear();
        let Some(ti) = self.index_of(target) else {
            return &[];
        };
        if self.winner.is_some() {
            return &[];
        }
        for &id in ids {
            if let Some(ui) = self.index_of(id)
                && self.units[ui].side == SIDE_PLAYER
                && self.repair_weapon(ui, ti).is_some()
            {
                self.order_ids.push(id);
            }
        }
        self.order_ids.sort_unstable();
        self.order_ids.dedup();
        if self.order_ids.is_empty() {
            return &[];
        }
        self.cancel_boarding_for_orders();
        self.cancel_engineer_for_orders();
        for n in 0..self.order_ids.len() {
            let Some(ui) = self.index_of(self.order_ids[n]) else {
                continue;
            };
            let a = &mut self.agents[ui];
            turret::cancel_body_turning(&mut a.body);
            a.order = Order::Repair { target };
            a.maneuver = Maneuver::None;
            a.retaliate = false;
            a.path_outside = false;
        }
        &self.order_ids
    }

    /// This path handles direct ground repair, not airborne projectile
    /// simulation or the engineer's single-use building interaction.
    pub(super) fn repair_weapon(&self, ui: usize, ti: usize) -> Option<(u8, WeaponRef<'_>)> {
        let source = &self.agents[ui];
        let spec = source.spec.as_ref()?;
        if spec.damage >= 0 && !spec.secondary.as_ref().is_some_and(|gun| gun.damage < 0) {
            return None;
        }
        let u = self.units[ui];
        let t = self.units[ti];
        if ui == ti
            || t.side == SIDE_NEUTRAL
            || u.kind == KIND_BASE
            || t.kind == KIND_BASE
            || u.hp <= 0
            || t.hp <= 0
            || t.hp >= self.unit_max_hp(ti)
            || !self.orders_allied(u.side, t.side)
            || source.mobility == MOBILITY_FLY
            || self.agents[ti].mobility == MOBILITY_FLY
            || source.motion.bridge_fall != 0
            || self.agents[ti].motion.bridge_fall != 0
            || self.factory_delivering(ui)
            || self.is_controlled(u.id)
            || !self.weapon_powered(ui)
        {
            return None;
        }
        let armor = self.agents[ti]
            .spec
            .as_ref()
            .map_or(0, |v| usize::from(v.armor.min(10)));
        let pref = self.weapon_preference(ui, ti, false);
        let (slot, weapon) = select_slot(spec, pref, source.naval.promoted, |weapon| {
            weapon.damage < 0
                && weapon.range_256 > 0
                && targets_match(weapon.targets, false)
                && weapon.verses[armor] > 0
        })?;
        let shot = source.ballistics[usize::from(slot)];
        (shot.style == 0 && shot.launch_ticks == 0).then_some((slot, weapon))
    }

    /// Mount aiming and terrain clearance must use the same slot as the order.
    pub(super) fn tracked_weapon(&self, ui: usize, ti: usize) -> Option<(u8, WeaponRef<'_>)> {
        if self.mending(ui) {
            self.repair_weapon(ui, ti)
        } else {
            self.select_engage_weapon(ui, ti)
        }
    }

    pub(super) fn repair_in_reach(
        &self,
        ui: usize,
        ti: usize,
        slot: u8,
        weapon: WeaponRef<'_>,
    ) -> bool {
        let shot = self.agents[ui].ballistics[usize::from(slot)];
        self.vehicle_reach(ui, ti)
            .allows(weapon.range_256, shot.minimum_256, false)
            && self.has_clear_shot(ui, ti, shot)
    }

    pub(super) fn repair_destination(&mut self, ui: usize, target: u32) -> Option<(i32, i32)> {
        let Some(ti) = self.index_of(target) else {
            self.agents[ui].order = Order::Idle;
            return None;
        };
        let Some((slot, weapon)) = self.repair_weapon(ui, ti) else {
            self.agents[ui].order = Order::Idle;
            return None;
        };
        let minimum = self.agents[ui].ballistics[usize::from(slot)].minimum_256;
        if self.repair_in_reach(ui, ti, slot, weapon)
            || self.vehicle_reach(ui, ti).below_minimum(minimum)
            || self.is_braced(ui)
        {
            self.agents[ui].firing_goal = None;
            return None;
        }
        self.ordered_firing_destination(ui, ti)
    }

    /// Whether a repair releases on this visit. The release itself
    /// shares the queue, reload and projectile pass of every other weapon.
    pub(super) fn repair_fire_ready(&mut self, ui: usize, ti: usize) -> bool {
        let Some((slot, weapon)) = self.repair_weapon(ui, ti) else {
            self.agents[ui].order = Order::Idle;
            return false;
        };
        self.agents[ui].cooldown == 0
            && self.agents[ti].warp_until <= self.tick
            && self.repair_in_reach(ui, ti, slot, weapon)
            && !self.entering_firing_position(ui, ti)
            && self.turret_may_fire(ui, ti)
            && self.body_may_fire(ui, ti)
    }

    /// A restorative round lands on its target with the full authored dose.
    /// Armor only decides whether the weapon may be used, never the amount.
    /// A target that a chrono weapon is erasing gains nothing.
    pub(super) fn restore_health(&mut self, target: u32, dose: i32) {
        if self.is_warped(target) || !self.heal_hitpoints(target, dose) {
            return;
        }
        if let Some(ti) = self.index_of(target) {
            self.emit_visual(ti, CombatVisualKind::Restored);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        Ballistics, KIND_INFANTRY, KIND_TANK, OrderTarget, SIDE_ENEMY, TARGETS_GROUND, Unit,
        UnitSpec, WeaponSpec,
    };
    use super::*;
    use alloc::vec;

    fn fixture(x: i32, y: i32) -> Battle {
        let mut b = Battle::new(
            12,
            10,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK,
                    x: 2,
                    y: 3,
                    hp: 200,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK,
                    x,
                    y,
                    hp: 75,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    kind: KIND_INFANTRY,
                    x: 1,
                    y: 3,
                    hp: 60,
                },
                Unit {
                    id: 4,
                    side: SIDE_ENEMY,
                    kind: KIND_TANK,
                    x: 9,
                    y: 7,
                    hp: 125,
                },
            ],
            vec![false; 120],
        );
        b.set_campaign(true);
        for id in [1, 2, 4] {
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: 300,
                    targets: TARGETS_GROUND,
                    range_256: 460,
                    damage: if id == 1 { -50 } else { 0 },
                    rof: 4,
                    speed: 6,
                    armor: 5,
                    verses: [0, 0, 0, 1000, 1000, 1000, 0, 0, 0, 1000, 1000],
                    secondary: None,
                }
            ));
        }
        b
    }

    #[test]
    fn restorative_fire_rechecks_alliances_and_rejects_ineligible_receivers() {
        let mut b = fixture(3, 4);
        for id in [1, 3, 4] {
            assert!(!b.can_repair_target(1, id));
        }
        assert!(!b.can_player_attack(&[1], 4));
        assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, true));
        assert!(b.can_repair_target(1, 4));
        b.move_to(&[2], 5, 5);
        let keep = b.player_order_target(2);
        assert_eq!(b.order_repair_target(&[1, 2, 1], 4), &[1]);
        assert_eq!(b.player_order_target(2), keep);
        assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, false));
        b.tick();
        assert_eq!(b.player_order_target(1), None);
        assert_eq!(b.units[b.index_of(4).unwrap()].hp, 125);
    }

    #[test]
    fn a_repair_unit_on_guard_serves_damaged_allies_without_an_order() {
        // The reach of the weapon limits an ordinary guard and a guard order.
        for (campaign, ordered, x, served) in [
            (true, false, 3, true),
            (true, false, 4, false),
            (true, true, 3, true),
            (true, true, 4, false),
            (false, false, 3, true),
            (false, true, 3, true),
        ] {
            let mut b = fixture(x, 3);
            b.seed_scenario(7);
            if !campaign {
                b.set_campaign(false);
                assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
                b.set_base_ai(true);
            }
            b.set_infantry_guard_ticks(26, 40, 5, 36);
            b.set_passive_search(9, None);
            assert!(b.configure_motion(1, 65));
            assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
            // Infantry has no entry in the repair table, and the enemy is no patient.
            b.units[2].hp = 5;
            if ordered {
                b.guard(&[1]);
            }
            for _ in 0..200 {
                b.tick();
            }
            let label = (campaign, ordered, x);
            assert_eq!(b.units[1].hp == 300, served, "{label:?}");
            assert_eq!((b.units[2].hp, b.units[3].hp), (5, 125));
            assert_eq!(b.units[0].x, 2, "{label:?}");
            assert_eq!(b.agents[0].order, Order::Idle, "{label:?}");
            assert_eq!(b.player_order_target(1), None);
        }
    }

    #[test]
    fn a_vehicle_that_was_just_teleported_is_not_repaired() {
        let mut b = fixture(3, 3);
        b.hold_chrono(2, 12);
        b.order_repair_target(&[1], 2);
        for _ in 0..11 {
            b.tick();
        }
        assert_eq!(b.units[1].hp, 75);
        for _ in 0..20 {
            b.tick();
        }
        assert!(b.units[1].hp > 75);
    }

    #[test]
    fn restorative_fire_uses_physical_reach_rearm_and_max_health() {
        let mut b = fixture(3, 4);
        assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        assert_eq!(
            b.player_order_target(1),
            Some(OrderTarget::Repair { target: 2 })
        );
        let mut pulses = vec![];
        let mut health = 75;
        for _ in 0..32 {
            b.tick();
            let actual = b.units[b.index_of(2).unwrap()].hp;
            assert_eq!(b.shots().len(), usize::from(actual != health));
            if actual != health {
                pulses.push((b.tick_count(), actual));
                health = actual;
            }
        }
        assert_eq!(pulses, [(1, 125), (5, 175), (9, 225), (13, 275), (17, 300)]);
        assert!(b.order_repair_target(&[1], 2).is_empty());
        assert_eq!(b.player_order_target(1), None);
    }

    #[test]
    fn each_dose_releases_one_reported_round_and_no_combat_events() {
        let mut b = fixture(3, 4);
        let shot = Ballistics {
            inviso: true,
            particle_stream: true,
            ..Default::default()
        };
        assert!(b.configure_ballistics(1, shot, Ballistics::default()));
        b.agents[0].report_variant = 7;
        assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        let mut doses = 0;
        for _ in 0..32 {
            let before = b.units[1].hp;
            b.tick();
            assert!(b.hits().is_empty() && b.combat_wounds().is_empty());
            assert!(b.projectiles.disclosures.is_empty());
            let restored = b
                .combat_visuals()
                .iter()
                .filter(|e| e.kind == CombatVisualKind::Restored)
                .map(|e| (e.target, e.tick));
            if b.units[1].hp == before {
                assert!(b.shots().is_empty());
                assert_eq!(restored.count(), 0);
                b.combat_visuals.clear();
                continue;
            }
            assert!(restored.eq([(2, b.tick_count())]));
            b.combat_visuals.clear();
            let [round] = b.shots() else {
                panic!("one round per dose")
            };
            assert_eq!((round.from, round.to, round.tick), (1, 2, b.tick_count()));
            assert_eq!(
                (round.effect.damage, round.flight, round.style),
                (-50, 0, 0)
            );
            assert_eq!(round.effect.report.map(|(_, variant)| variant), Some(7));
            assert!(round.effect.projectile_position.is_some());
            doses += 1;
        }
        assert_eq!((doses, b.units[1].hp), (5, 300));
        // The recipient never treats the round as an attack.
        assert_eq!(b.agents[1].order, Order::Idle);
    }

    #[test]
    fn rank_changes_neither_the_dose_nor_the_reload() {
        use crate::battle::abilities::{VeteranLevel, VeteranRate, ability_bits};
        for (stream, reload) in [(true, 80), (false, 48)] {
            let mut b = fixture(3, 4);
            b.agents[0].spec.as_mut().unwrap().rof = 80;
            let shot = Ballistics {
                particle_stream: stream,
                ..Default::default()
            };
            assert!(b.configure_ballistics(1, shot, Ballistics::default()));
            let rates = &mut b.abilities.globals.veteran;
            rates.rof = VeteranRate::from_parts(VeteranRate::SCALE * 6 / 10);
            rates.combat = VeteranRate::from_parts(VeteranRate::SCALE * 11 / 10);
            let rank = &mut b.abilities.rows[0].veteran;
            rank.elite_bits = ability_bits::FIREPOWER | ability_bits::ROF;
            rank.level = VeteranLevel::Elite;
            assert_eq!(b.order_repair_target(&[1], 2), &[1]);
            b.tick();
            assert_eq!(b.units[1].hp, 125);
            assert_eq!(b.agents[0].cooldown, reload);
        }
    }

    #[test]
    fn mobile_repair_holds_fire_until_in_reach_and_stops_on_redirect() {
        let mut b = fixture(7, 4);
        assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        b.tick();
        assert_eq!(b.units[1].hp, 75);
        for _ in 0..160 {
            if b.units[1].hp > 75 {
                break;
            }
            b.tick();
        }
        assert_eq!(b.units[1].hp, 125);
        assert!(b.vehicle_reach(0, 1).allows(460, 0, false));
        b.move_to(&[1], 1, 1);
        for _ in 0..16 {
            b.tick();
        }
        assert_eq!(b.units[1].hp, 125);
    }

    #[test]
    fn boarding_changes_guidance_and_removing_the_rider_revokes_repair() {
        let mut b = fixture(3, 3);
        let gun = |damage| WeaponSpec {
            targets: TARGETS_GROUND,
            damage,
            range_256: 460,
            rof: 5,
            verses: [1000; 11],
        };
        let mode = |d| (gun(d), gun(0), Ballistics::default(), Ballistics::default());
        assert!(b.configure_turret(1, 160, [true, false], [true, false]));
        assert!(b.configure_gunner_aim(
            1,
            &[mode(20), mode(-50)],
            [(true, true, 0), (false, false, 2)].into_iter()
        ));
        assert!(!b.can_repair_target(1, 2));
        assert!(b.configure_rider(3, 1, -1, true, true));
        assert!(b.board(&[(3, 1)], 1, 1, 1));
        let turret = b.agents[0].turret.unwrap();
        assert!(b.player_repair_weapon(1));
        assert_eq!(turret.model, 2);
        assert!(!turret.guided[0] && !turret.omni[0]);
        assert_eq!(b.order_repair_target(&[1], 2), &[1]);
        b.tick();
        assert_eq!(b.units[1].hp, 75, "must turn before healing");
        assert!(b.unload_all(1));
        assert!(!b.player_repair_weapon(1));
        assert_eq!(b.agents[0].turret.unwrap().model, 0);
        assert!(b.agents[0].turret.unwrap().guided[0]);
        b.tick();
        assert_eq!(b.units[1].hp, 75);
        assert_eq!(b.player_order_target(1), None);
    }
}
