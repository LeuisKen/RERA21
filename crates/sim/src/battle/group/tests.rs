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
            repairable: true,
            bridge_repair_hut: true,
            ..Quarters::default()
        }
    ));
    assert_eq!(b.group_pointer(&[1], 5), Some(MemberAction::Fire));
    assert!(b.configure_abilities(
        5,
        crate::battle::UnitAbilityBind {
            damage_immune: true,
            ..Default::default()
        }
    ));
    assert_eq!(b.group_pointer(&[1], 5), Some(MemberAction::Approach));
    assert!(!b.can_force_attack(&[1], 5));
    b.agents[1].special.engineer = true;
    assert!(b.engineer_service_site(&[2], 5));
    assert_eq!(
        b.group_pointer(&[2], 5),
        None,
        "a lone refusal has no recipient"
    );
    assert_eq!(b.group_pointer(&[1, 2], 5), Some(MemberAction::NoEnter));
    // An ordinary civilian structure offers an engineer no service.
    assert!(b.configure_quarters(5, Quarters::default()));
    assert!(b.configure_abilities(5, Default::default()));
    assert!(!b.engineer_service_site(&[2], 5));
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
fn airstrike_pointer_follows_the_representative_and_the_building() {
    let mut b = squad(0);
    assert!(b.configure_c4(4, None, true));
    let ui = b.index_of(2).unwrap();
    b.agents[ui].ballistics[0].mig_attack_cursor = true;
    assert_eq!(b.group_pointer(&[2], 5), Some(MemberAction::Fire));
    assert_eq!(b.group_pointer(&[1, 2], 4), Some(MemberAction::Airstrike));
    assert_eq!(b.attack_pointer(&[1, 2], 4), Some(MemberAction::Airstrike));
    assert_eq!(b.group_pointer(&[3, 2], 4), Some(MemberAction::Fire));
    assert_eq!(b.group_pointer(&[2, 3], 4), Some(MemberAction::Airstrike));
    assert_eq!(b.order_group_target(vec![1, 2], 4), [1, 2]);
    assert!(matches!(b.agents[ui].order, Order::Attack { target: 4 }));
    b.agents[ui].ballistics[0].sabotage_cursor = true;
    assert_eq!(b.group_pointer(&[2], 4), Some(MemberAction::Sabotage));
    b.agents[ui].ballistics[0].sabotage_cursor = false;
    assert!(b.configure_c4(4, None, false));
    assert_eq!(b.group_pointer(&[2], 4), Some(MemberAction::Fire));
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
    for agent in &b.agents[..2] {
        assert!(matches!(
            agent.order,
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
