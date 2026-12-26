//! Object clicks choose one pointer but are interpreted by each selected member.
use super::{Battle, KIND_BASE, Order, SIDE_NEUTRAL};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberAction {
    Occupy,
    Capture,
    Infiltrate,
    Repair,
    Demolish,
    Plant,
    Disarm,
    Fire,
    /// Weapon attack with a demolition pointer, distinct from entering a building.
    Sabotage,
    Approach,
    NoEnter,
    NoFire,
}

impl Battle {
    /// Higher priority wins. Within a class use the nearest center in world
    /// space, retaining selection order on equal quantized distances.
    pub(super) fn pointer_member(&self, ids: &[u32], target: u32) -> Option<u32> {
        let Some(ti) = self.index_of(target) else {
            return None;
        };
        self.pointer_member_at(ids, self.object_center_256(ti))
    }

    /// The cursor uses one representative even when the order has several recipients.
    pub fn cell_pointer_member(&self, ids: &[u32], x: i32, y: i32) -> Option<u32> {
        if !self.in_bounds(x, y) {
            return None;
        }
        if let [id] = ids {
            return self.player_controls(*id).then_some(*id);
        }
        self.pointer_member_at(ids, [x * 256, y * 256, 0])
    }

    fn pointer_member_at(&self, ids: &[u32], point: [i32; 3]) -> Option<u32> {
        ids.iter()
            .copied()
            .filter_map(|id| {
                let ui = self.index_of(id)?;
                let unit = self.units[ui];
                if !self.player_controls_at(ui) {
                    return None;
                }
                let spec = self.agents[ui].spec.as_ref();
                let priority = if self.is_berserk(id) {
                    0
                } else if self.is_warped(id) || !self.weapon_powered(ui) {
                    1
                } else if !spec.is_some_and(|s| s.targets != 0 || s.secondary.is_some()) {
                    2
                } else if unit.kind == KIND_BASE {
                    3
                } else if spec.is_some_and(|s| {
                    s.secondary.as_ref().map_or(s.damage > 0, |second| {
                        (i64::from(s.damage) + i64::from(second.damage)) / 2 > 0
                    })
                }) {
                    5
                } else {
                    4
                };
                let origin = self.object_center_256(ui);
                let square = (0..3)
                    .map(|axis| u64::from(origin[axis].abs_diff(point[axis])).pow(2))
                    .sum::<u64>();
                Some((id, priority, super::range_square(square).isqrt()))
            })
            .min_by_key(|&(_, priority, distance)| (core::cmp::Reverse(priority), distance))
            .map(|(id, _, _)| id)
    }

    /// Whether the unit carries any weapon, usable against the target or not.
    fn armed(&self, ui: usize) -> bool {
        self.agents[ui].special.engineer
            || self.agents[ui]
                .spec
                .as_ref()
                .is_none_or(|s| s.targets != 0 || s.secondary.is_some())
    }

    pub(super) fn directed_fire(&self, ui: usize, ti: usize) -> bool {
        let home = self.agents[ui].sortie_home;
        if home != 0 {
            // A sortie borrows the current designation, never a durable
            // permission to attack the victim's whole side.
            return !self.agents[ui].retaliate
                && matches!(self.agents[ui].order, Order::Attack { target } if target == self.units[ti].id)
                && self.index_of(home).is_some_and(|hi| {
                    self.units[ui].side == self.units[hi].side && self.wing_designation(hi, ti)
                });
        }
        self.forced_designation(ui, ti)
            || self.answers_fire(ui, ti)
            || self.objective_designation(ui, ti)
    }

    /// Return fire names one attacker. It never extends to its neighbors.
    pub(super) fn answers_fire(&self, ui: usize, ti: usize) -> bool {
        self.agents[ui].explicit_fire == Some(super::ExplicitFire::Answer)
            && (self.units[ti].side == SIDE_NEUTRAL || self.hostile_contact(ui, ti))
            && self.units[ti].hp > 0
            && matches!(self.agents[ui].order, Order::Attack { target } | Order::Guard { target }
                if target == self.units[ti].id)
    }

    /// Holds for the ordered building alone, and only while the team's house
    /// has not declared its owner an ally.
    fn objective_designation(&self, ui: usize, ti: usize) -> bool {
        self.agents[ui].explicit_fire == Some(super::ExplicitFire::Objective)
            && !self.agents[ui].retaliate
            && matches!(self.agents[ui].order, Order::Attack { target } if target == self.units[ti].id)
            && self.units[ti].hp > 0
            && !self.declared_ally(ui, ti)
    }

    pub(super) fn forced_designation(&self, ui: usize, ti: usize) -> bool {
        self.player_controls_at(ui)
            && self.agents[ui].explicit_fire
                == Some(super::ExplicitFire::Forced(self.units[ti].side))
            && !self.agents[ui].retaliate
            && matches!(self.agents[ui].order, Order::Attack { target } if target == self.units[ti].id)
            && self.units[ti].hp > 0
    }

    fn member_action(&self, id: u32, ti: usize, open: bool) -> Option<MemberAction> {
        use MemberAction::*;
        let ui = self.index_of(id)?;
        let tgt = self.units[ti];
        if ui == ti
            || !self.player_controls_at(ui)
            || self.is_berserk(id)
            || self.agents[ui].motion.bridge_fall != 0
        {
            return None;
        }
        let target = tgt.id;
        if self.can_disarm_charge(id, target) {
            return Some(Disarm);
        }
        if self.can_plant_charge(id, target) {
            return Some(Plant);
        }
        if tgt.kind == KIND_BASE {
            if let Some(capture) = self.engineer_target(id, target) {
                if self.visible_ivan_ticks(target).is_none() {
                    return Some(if capture { Capture } else { Repair });
                }
            }
            if self.can_infiltrate(id, target) {
                return Some(Infiltrate);
            }
            if self.can_demolish(id, target) {
                return Some(Demolish);
            }
            if open && self.garrison_occupant_ok(ui) {
                return Some(Occupy);
            }
            if self.is_player_engineer(id) {
                // A civilian object without any service is refused like a
                // vehicle, not like a closed door.
                return if tgt.side == SIDE_NEUTRAL && !self.engineer_service_site(target) {
                    self.unit_mobile(ui).then_some(Approach)
                } else {
                    Some(NoEnter)
                };
            }
        }
        let neutral = tgt.side == SIDE_NEUTRAL;
        if neutral && !self.armed(ui) {
            // Without a weapon there is no attack to refuse. The click
            // inspects the object.
            return None;
        }
        if neutral && (self.is_bridge_hut(ti) || self.declared_ally(ui, ti)) {
            // A friendly or indestructible object blocks the shot but can
            // still be approached.
            return self.unit_mobile(ui).then_some(Approach);
        }
        if self.hostile_contact(ui, ti) || neutral {
            if self.accepts_player_attack(ui, ti) {
                return Some(if self.sabotage_weapon(ui, ti) {
                    Sabotage
                } else {
                    Fire
                });
            }
            if self.unit_mobile(ui) {
                return Some(NoFire);
            }
        }
        None
    }

    pub(super) fn sabotage_weapon(&self, ui: usize, ti: usize) -> bool {
        self.units[ui].kind == super::KIND_INFANTRY
            && self
                .selected_ballistics(ui, ti)
                .is_some_and(|gun| gun.sabotage_cursor)
    }

    pub fn attack_slot(&self, id: u32, target: u32) -> Option<u8> {
        self.select_engage_weapon(self.index_of(id)?, self.index_of(target)?)
            .map(|(slot, _)| slot)
    }

    pub fn ground_attack_slot(&self, id: u32, x: i32, y: i32) -> Option<u8> {
        self.ground_weapon(self.index_of(id)?, x, y)
            .map(|(slot, _)| slot)
    }

    /// An attack reticle only promises immediate reach for a single attacker.
    /// Group commands can involve different weapons and movement orders.
    pub fn attack_in_reach(&self, ids: &[u32], target: u32) -> bool {
        let [id] = ids else { return false };
        let (Some(ai), Some(ti)) = (self.index_of(*id), self.index_of(target)) else {
            return false;
        };
        let (a, t) = (&self.units[ai], &self.units[ti]);
        ai != ti
            && self.player_controls_at(ai)
            && t.hp > 0
            && self.in_attack_range(ai, ti, super::chebyshev(a.x, a.y, t.x, t.y))
    }

    /// A refused shot still brings the unit to a mobile target or to any
    /// object of a map owner.
    fn approaches_refused(&self, ti: usize) -> bool {
        self.units[ti].kind != KIND_BASE || self.units[ti].side == SIDE_NEUTRAL
    }

    /// Hover is read-only and does not run path finding or materialize ids.
    pub fn group_pointer(&self, ids: &[u32], target: u32) -> Option<MemberAction> {
        let ti = self.index_of(target)?;
        if self.winner.is_some() || self.units[ti].hp <= 0 {
            return None;
        }
        let open = self.shelter_open(ti);
        let owner = self.pointer_member(ids, target)?;
        let primary = self.member_action(owner, ti, open);
        // A mobile unit without a suitable weapon still approaches its
        // target. A denied cursor must not discard the current selection.
        if primary == Some(MemberAction::NoFire) && self.approaches_refused(ti) {
            return primary;
        }
        if matches!(
            primary,
            Some(MemberAction::NoEnter | MemberAction::NoFire) | None
        ) {
            // A refusal is actionable only if another member can respond.
            let other = ids
                .iter()
                .copied()
                .filter(|id| *id != owner)
                .filter_map(|id| self.member_action(id, ti, open))
                .find(|a| !matches!(a, MemberAction::NoEnter | MemberAction::NoFire))?;
            return primary.or(Some(other));
        }
        primary
    }

    /// Revalidate on release. Invalid members never consume another member's
    /// seat, cancel its approach, or turn a neutral house into an enemy.
    pub fn order_group_target(&mut self, mut ids: Vec<u32>, target: u32) -> Vec<u32> {
        use MemberAction::*;
        if self.group_pointer(&ids, target).is_none() {
            ids.clear();
            return ids;
        }
        let ti = self.index_of(target).expect("validated target");
        let open = self.shelter_open(ti);
        let tgt = self.units[ti];
        ids.sort_unstable();
        ids.dedup();
        let mut attacks = Vec::new();
        let mut approaches = Vec::new();
        ids.retain(|&id| match self.member_action(id, ti, open) {
            Some(Capture) => self.capture(id, target),
            Some(Infiltrate) => self.infiltrate(id, target),
            Some(Repair) => self.repair_building(id, target),
            Some(Occupy) => self.approach_shelter(id, target),
            Some(Demolish) => self.demolish(id, target),
            Some(Plant) => self.order_place_bomb(&[id], target, false) > 0,
            Some(Disarm) => !self.order_disarm_charge(&[id], target).is_empty(),
            Some(Fire | Sabotage) => {
                attacks.push(id);
                false
            }
            Some(Approach) => {
                approaches.push(id);
                false
            }
            Some(NoFire) if self.approaches_refused(ti) => {
                approaches.push(id);
                false
            }
            _ => false,
        });
        if !attacks.is_empty() {
            if tgt.side == SIDE_NEUTRAL {
                let accepted = self.order_force_attack(&attacks, target, false);
                debug_assert_eq!(accepted as usize, attacks.len());
                ids.extend_from_slice(&attacks);
            } else {
                ids.extend_from_slice(self.order_attack_now(&attacks, target));
            }
        }
        if !approaches.is_empty() && self.order_move(&approaches, tgt.x, tgt.y, false) > 0 {
            ids.extend_from_slice(&approaches);
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_INFANTRY, KIND_TANK, Quarters, SIDE_ENEMY, SIDE_PLAYER, Unit};
    use alloc::vec;

    fn unit(id: u32, kind: u8, side: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            kind,
            side,
            x,
            y,
            hp: 100,
        }
    }

    fn squad(capacity: u8) -> Battle {
        let mut battle = Battle::new(
            10,
            10,
            vec![
                unit(1, KIND_TANK, SIDE_PLAYER, 1, 4),
                unit(2, KIND_INFANTRY, SIDE_PLAYER, 4, 4),
                unit(3, KIND_INFANTRY, SIDE_PLAYER, 5, 5),
                unit(4, KIND_BASE, SIDE_NEUTRAL, 5, 4),
                unit(5, KIND_TANK, SIDE_ENEMY, 9, 9),
            ],
            vec![false; 100],
        );
        for id in [2, 3] {
            assert!(battle.configure_quarters(
                id,
                Quarters {
                    occupier: true,
                    ..Quarters::default()
                }
            ));
        }
        assert!(battle.configure_quarters(
            4,
            Quarters {
                capacity,
                ..Quarters::default()
            }
        ));
        battle
    }

    #[test]
    fn cell_feedback_ranks_peers_by_distance_and_keeps_selection_ties() {
        let b = squad(0);
        assert_eq!(b.cell_pointer_member(&[1, 2, 3], 5, 5), Some(3));
        assert_eq!(b.cell_pointer_member(&[3, 2, 1], 1, 4), Some(1));
        assert_eq!(b.cell_pointer_member(&[2, 3], 4, 5), Some(2));
        assert_eq!(b.cell_pointer_member(&[3, 2], 4, 5), Some(3));
        assert_eq!(b.cell_pointer_member(&[5], 9, 9), None);
        assert_eq!(b.cell_pointer_member(&[], 1, 4), None);
    }

    #[test]
    fn civilian_orders_follow_the_issuing_house_and_leave_force_fire_available() {
        let mut b = squad(0);
        b.set_campaign(true);
        b.configure_mission_houses(Some(1), [(2, 1)]);
        b.assign_mission_house(4, 2);
        assert_eq!(b.group_pointer(&[1], 4), Some(MemberAction::Fire));
        b.set_house_alliance(1, 2, true);
        assert_eq!(b.group_pointer(&[1], 4), Some(MemberAction::Approach));
        assert_eq!(b.order_group_target(vec![1], 4), [1]);
        assert!(matches!(
            b.player_order_target(1),
            Some(super::super::OrderTarget::Move { .. })
        ));
        assert!(b.can_force_attack(&[1], 4));
        assert_eq!(b.order_force_attack(&[1], 4, false), 1);
        assert!(matches!(
            b.player_order_target(1),
            Some(super::super::OrderTarget::Attack { target: 4 })
        ));
        b.set_house_alliance(1, 2, false);
        assert_eq!(b.order_group_target(vec![1], 4), [1]);
        assert_eq!(b.group_pointer(&[1], 4), Some(MemberAction::Fire));
    }

    fn civilians() -> Battle {
        let mut b = Battle::new(
            16,
            8,
            vec![
                unit(1, KIND_TANK, SIDE_PLAYER, 2, 2),
                unit(2, KIND_INFANTRY, SIDE_PLAYER, 2, 4),
                unit(3, KIND_TANK, SIDE_NEUTRAL, 4, 2),
                unit(4, KIND_INFANTRY, SIDE_NEUTRAL, 4, 4),
                unit(5, KIND_BASE, SIDE_NEUTRAL, 6, 6),
                unit(6, KIND_TANK, SIDE_ENEMY, 15, 7),
            ],
            vec![false; 128],
        );
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        b
    }

    #[test]
    fn a_direct_click_attacks_any_map_object_while_guards_pass_it_over() {
        for target in [3, 4, 5] {
            let mut b = civilians();
            let ti = b.index_of(target).unwrap();
            assert_eq!(b.group_pointer(&[1], target), Some(MemberAction::Fire));
            assert_eq!(b.group_pointer(&[1, 2], target), Some(MemberAction::Fire));
            assert!(!b.combat_may_target(0, ti));
            assert_eq!(b.nearest_hostile_in_weapon_range(0), None);
            for _ in 0..40 {
                b.tick();
            }
            assert_eq!(b.agents[0].order, Order::Idle);
            assert_eq!(b.units[ti].hp, 100);
            assert_eq!(b.order_group_target(vec![1], target), [1]);
            assert_eq!(b.agents[0].order, Order::Attack { target });
            assert!(b.directed_fire(0, ti));
            for _ in 0..400 {
                b.tick();
            }
            // The permission ends with the victim. Its neighbors stay safe.
            assert!(
                b.index_of(target).is_none_or(|i| b.units[i].hp <= 0),
                "{target}"
            );
            assert_eq!(b.agents[0].order, Order::Idle);
            for other in [3, 4, 5].into_iter().filter(|&id| id != target) {
                assert_eq!(
                    b.units[b.index_of(other).unwrap()].hp,
                    100,
                    "{target} {other}"
                );
            }
        }
    }

    #[test]
    fn an_unarmed_member_inspects_and_an_unsuited_weapon_approaches_a_map_object() {
        use crate::battle::{TARGETS_AIR, UnitSpec};
        let spec = |targets| UnitSpec {
            max_hp: 100,
            targets,
            range_256: 768,
            damage: 6,
            rof: 5,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        for target in [3, 4, 5] {
            let mut b = civilians();
            b.agents[0].spec = Some(spec(0));
            assert_eq!(b.group_pointer(&[1], target), None);
            assert!(b.order_group_target(vec![1], target).is_empty());
            b.agents[0].spec = Some(spec(TARGETS_AIR));
            assert_eq!(b.group_pointer(&[1], target), Some(MemberAction::NoFire));
            assert_eq!(b.order_group_target(vec![1], target), [1]);
            assert!(matches!(b.agents[0].order, Order::Move { .. }));
        }
    }

    #[test]
    fn the_allied_map_owner_refuses_the_shot_until_the_object_changes_hands() {
        let mut b = civilians();
        for target in [3, 4, 5] {
            b.set_common_ally(target);
            assert_eq!(b.group_pointer(&[1], target), Some(MemberAction::Approach));
            assert_eq!(b.order_group_target(vec![1], target), [1]);
            assert!(matches!(b.agents[0].order, Order::Move { .. }));
        }
        b.assign_side(2, SIDE_ENEMY);
        assert_eq!(b.group_pointer(&[1], 3), Some(MemberAction::Fire));
        assert!(b.hostile_contact(0, 2));
    }

    #[test]
    fn a_bridge_hut_refuses_guns_and_an_idle_engineer_differently() {
        let mut b = civilians();
        assert!(b.configure_quarters(
            5,
            Quarters {
                bridge_repair_hut: true,
                ..Quarters::default()
            }
        ));
        assert_eq!(b.group_pointer(&[1], 5), Some(MemberAction::Approach));
        assert!(!b.can_force_attack(&[1], 5));
        b.agents[1].special.engineer = true;
        assert!(b.engineer_service_site(5));
        assert_eq!(
            b.group_pointer(&[2], 5),
            None,
            "a lone refusal has no recipient"
        );
        assert_eq!(b.group_pointer(&[1, 2], 5), Some(MemberAction::NoEnter));
        // An ordinary civilian structure offers an engineer no service.
        assert!(b.configure_quarters(5, Quarters::default()));
        assert!(!b.engineer_service_site(5));
        assert_eq!(b.group_pointer(&[2], 5), Some(MemberAction::Approach));
        assert_eq!(b.group_pointer(&[2], 3), Some(MemberAction::NoFire));
    }

    #[test]
    fn group_pointer_chooses_nearest_peer_without_forcing_its_order_on_everyone() {
        let mut b = squad(2);
        assert_eq!(b.group_pointer(&[1], 4), Some(MemberAction::Fire));
        assert_eq!(b.group_pointer(&[1, 2, 3], 4), Some(MemberAction::Occupy));
        assert_eq!(b.group_pointer(&[3, 2, 1], 4), Some(MemberAction::Occupy));
        let mut accepted = b.order_group_target(vec![1, 2, 2, 3], 4);
        accepted.sort_unstable();
        assert_eq!(accepted, [1, 2, 3]);
        assert_eq!(b.garrison_target_of(2), Some(4));
        assert_eq!(b.garrison_target_of(3), Some(4));
        assert!(b.directed_fire(0, 3));
        assert!(!b.hostile(SIDE_PLAYER, SIDE_NEUTRAL));
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(4), 2);
        assert!(!b.directed_fire(0, b.index_of(4).unwrap()));
    }

    #[test]
    fn group_arrival_obeys_seats_and_does_not_eject_the_winner() {
        let mut b = squad(1);
        assert_eq!(b.order_group_target(vec![3, 2], 4).len(), 2);
        b.tick_garrisons();
        assert_eq!(b.shelter_cargo_count(4), 1);
        assert!(b.is_carried(2));
        assert!(!b.is_carried(3));
        assert_eq!(b.garrison_target_of(3), None);
        assert_eq!(b.group_pointer(&[3], 4), None);
        assert!(b.begin_shelter_exit(4));
        assert_eq!(b.shelter_cargo_count(4), 0);
        assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_NEUTRAL);
    }

    #[test]
    fn unarmed_members_approach_a_mobile_contact_without_a_shooter() {
        for mut ids in [vec![2], vec![3, 2]] {
            let mut b = squad(1);
            for &id in &ids {
                let ui = b.index_of(id).unwrap();
                b.agents[ui].special.engineer = true;
            }
            assert_eq!(b.group_pointer(&ids, 5), Some(MemberAction::NoFire));
            let mut accepted = b.order_group_target(ids.clone(), 5);
            accepted.sort_unstable();
            ids.sort_unstable();
            assert_eq!(accepted, ids);
            for id in ids {
                assert!(matches!(
                    b.agents[b.index_of(id).unwrap()].order,
                    Order::Move { .. }
                ));
            }
        }
    }

    #[test]
    fn sabotage_reticle_follows_the_selected_slot_without_changing_the_order() {
        let mut b = squad(0);
        let ui = b.index_of(2).unwrap();
        use crate::battle::{TARGETS_AIR, TARGETS_GROUND, UnitSpec, WeaponSpec};
        let spec = UnitSpec {
            max_hp: 100,
            targets: TARGETS_AIR,
            range_256: 768,
            damage: 6,
            rof: 5,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_GROUND,
                range_256: 384,
                damage: 40,
                rof: 20,
                verses: [1000; 11],
            }),
        };
        b.agents[ui].spec = Some(spec);
        b.agents[ui].ballistics[1].sabotage_cursor = true;
        assert_eq!(b.attack_slot(2, 5), Some(1));
        assert!(b.approaches_for_demolition(2, 5));
        assert!(!b.approaches_for_demolition(2, 99));
        assert_eq!(b.group_pointer(&[2], 5), Some(MemberAction::Sabotage));
        assert_eq!(b.order_group_target(vec![2], 5), [2]);
        assert!(matches!(b.agents[ui].order, Order::Attack { target: 5 }));
        b.agents[ui].spec.as_mut().unwrap().targets = TARGETS_GROUND;
        assert_eq!(b.attack_slot(2, 5), Some(0));
        assert!(!b.approaches_for_demolition(2, 5));
        assert_eq!(b.group_pointer(&[2], 5), Some(MemberAction::Fire));
    }

    #[test]
    fn two_in_range_attackers_keep_the_group_reticle_and_both_accept_the_order() {
        let mut b = Battle::new(
            10,
            10,
            vec![
                unit(1, KIND_TANK, SIDE_PLAYER, 1, 3),
                unit(2, KIND_TANK, SIDE_PLAYER, 1, 5),
                unit(3, KIND_TANK, SIDE_ENEMY, 3, 4),
            ],
            vec![false; 100],
        );
        assert!(b.attack_in_reach(&[1], 3) && b.attack_in_reach(&[2], 3));
        assert!(!b.attack_in_reach(&[1, 2], 3));
        b.attack(&[1, 2], 3);
        for i in 0..2 {
            assert!(matches!(
                b.agents[i].order,
                super::super::Order::Attack { target: 3 }
            ));
        }
    }

    #[test]
    fn immediate_reach_is_for_one_shooter_and_never_changes_its_orders() {
        let mut b = squad(1);
        b.units[4].x = 2;
        b.units[4].y = 4;
        let order = b.agents[0].order;
        assert!(b.attack_in_reach(&[1], 5));
        assert!(!b.attack_in_reach(&[1, 2], 5));
        assert!(!b.attack_in_reach(&[2, 1], 5));
        assert!(!b.attack_in_reach(&[1], 99));
        assert!(!b.attack_in_reach(&[], 5));
        b.units[4].x = 9;
        assert!(!b.attack_in_reach(&[1], 5));
        assert_eq!(b.agents[0].order, order);
    }

    #[test]
    fn group_fire_cannot_make_a_noncombatant_fire() {
        let mut b = squad(1);
        b.agents[1].special.engineer = true;
        assert!(b.order_group_target(vec![2, 1], 5).contains(&1));
        assert!(matches!(b.agents[0].order, Order::Attack { target: 5 }));
        assert!(!matches!(b.agents[1].order, Order::Attack { .. }));
        assert!(b.order_group_target(vec![5], 1).is_empty());
    }

    #[test]
    fn queued_object_resolves_each_member_and_preserves_followup_movement() {
        let mut b = squad(2);
        assert!(b.queue_group_target(&[1, 2, 3], 4));
        assert_eq!(b.order_move(&[1], 7, 7, true), 1);
        assert_eq!(b.garrison_target_of(2), None);
        assert!(!b.directed_fire(0, 3));
        b.tick_order_queues();
        assert_eq!(b.garrison_target_of(2), Some(4));
        assert_eq!(b.garrison_target_of(3), Some(4));
        assert!(b.directed_fire(0, 3));
        assert_eq!(b.unit_order_depth(1), 1);
        assert_eq!(b.unit_order_depth(2), 0);
    }

    #[test]
    fn queued_attack_rechecks_hostility_and_skips_a_lost_target() {
        let mut b = squad(1);
        assert!(b.queue_group_target(&[1], 5));
        assert_eq!(b.order_move(&[1], 7, 7, true), 1);
        b.units[4].side = SIDE_PLAYER;
        b.tick_order_queues();
        assert!(!matches!(b.agents[0].order, Order::Attack { .. }));
        assert_eq!(b.unit_order_depth(1), 1);
        b.tick_order_queues();
        assert!(matches!(b.agents[0].order, Order::Move { .. }));
    }
}
