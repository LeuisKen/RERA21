use super::*;
use crate::battle::{BuildingPulse, MemberAction, OrderTarget, Quarters, Unit};
use alloc::vec;

fn scene() -> Battle {
    let unit = |id, side, kind, x, y| Unit {
        id,
        side,
        kind,
        hp: 100,
        x,
        y,
    };
    let mut b = Battle::new(
        12,
        8,
        vec![
            unit(1, SIDE_PLAYER, KIND_TANK, 1, 1),
            unit(2, SIDE_ALLY, KIND_TANK, 2, 1),
            unit(3, SIDE_ALLY, KIND_TANK, 2, 3),
            unit(4, SIDE_ENEMY, KIND_TANK, 3, 1),
            unit(5, SIDE_ALLY, KIND_INFANTRY, 7, 5),
            unit(6, SIDE_ENEMY, KIND_BASE, 8, 5),
            unit(7, SIDE_ENEMY, KIND_INFANTRY, 6, 5),
        ],
        vec![false; 12 * 8],
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(10), [(10, 20), (20, 10), (10, 30), (40, 20)]);
    for (id, slot) in [
        (1, 10),
        (2, 20),
        (3, 30),
        (4, 40),
        (5, 20),
        (6, 40),
        (7, 50),
    ] {
        b.assign_mission_house(id, slot);
    }
    b.set_mission_controlled_houses([50, 20, 20]);
    b
}

#[test]
fn mission_sight_follows_the_source_declaration_independently_of_orders() {
    let mut b = scene();
    assert_eq!(b.mission_sight_at(0), Some(true));
    assert_eq!(b.mission_sight_at(1), Some(false));
    b.configure_mission_sight(true, [20]);
    assert_eq!(b.mission_sight_at(1), Some(false));
    b.configure_mission_sight(true, []);
    assert_eq!(b.mission_sight_at(1), Some(true));
    assert_eq!(b.mission_sight_at(2), Some(false));
    assert_eq!(b.mission_sight_at(6), Some(false));
    assert!(b.player_controls(7));
    b.set_house_alliance(30, 10, true);
    assert_eq!(b.mission_sight_at(2), Some(true));
    b.set_house_alliance(30, 10, false);
    assert_eq!(b.mission_sight_at(2), Some(false));
    b.assign_mission_house(3, 10);
    assert_eq!(b.mission_sight_at(2), Some(true));
    b.set_campaign(false);
    assert_eq!(b.mission_sight_at(2), None);
}

#[test]
fn mission_control_is_live_per_house_and_does_not_grant_skirmish_rights() {
    let mut b = scene();
    assert_eq!(b.diplomacy.controlled_houses, [20, 50]);
    assert!(b.player_controls(1));
    assert!(b.player_controls_at(1));
    assert!(!b.player_controls(3));
    assert!(b.player_controls(7));
    assert!(!b.player_controls(4));
    assert!(!b.player_controls_at(usize::MAX));
    assert!(!b.player_controls(100));
    assert_eq!(b.mission_house(2), Some(20));
    assert_eq!(b.units[1].side, b.units[2].side);
    b.assign_mission_house(2, 30);
    assert!(!b.player_controls(2));
    b.assign_mission_house(2, 20);
    b.units[1].side = SIDE_ENEMY;
    assert!(!b.player_controls(2));
    b.units[1].side = SIDE_ALLY;
    b.set_campaign(false);
    assert!(b.player_controls(1));
    assert!(!b.player_controls(2));
    assert_eq!(b.order_move(&[2], 4, 3, false), 0);
    assert_eq!(b.order_attack(&[2], 4, false), 0);
    b.set_campaign(true);
    b.set_mission_controlled_houses([]);
    assert!(b.player_controls(1));
    assert!(!b.player_controls(2));
}

#[test]
fn mission_control_move_stop_and_queued_admission_recheck_current_owner() {
    let mut b = scene();
    assert_eq!(b.order_move(&[2, 3, 2], 5, 1, false), 1);
    assert!(matches!(
        b.player_order_target(2),
        Some(OrderTarget::Move { .. })
    ));
    assert!(b.order_idle(3));
    assert_eq!(b.order_stop(&[2, 3]), 1);
    assert!(b.order_idle(2));
    assert_eq!(b.order_move(&[2], 5, 2, true), 1);
    b.assign_mission_house(2, 30);
    b.tick_order_queues();
    b.assign_mission_house(2, 20);
    b.tick_order_queues();
    assert!(b.order_idle(2));
    assert_eq!(b.order_force_move(&[2, 3], 5, 1, false), 1);
    b.stop(&[2]);
    assert!(b.order_idle(2));
}

#[test]
fn mission_control_fire_obeys_the_issuing_house_and_live_alliance_changes() {
    let mut b = scene();
    assert!(b.combat_may_target(1, 3));
    assert!(!b.combat_may_target(3, 1));
    assert!(!b.can_player_attack(&[2], 1));
    assert!(b.can_player_attack(&[2], 4));
    assert_eq!(b.group_pointer(&[2, 3], 4), Some(MemberAction::Fire));
    assert_eq!(b.order_group_target(vec![3, 2], 4), [2]);
    assert_eq!(
        b.player_order_target(2),
        Some(OrderTarget::Attack { target: 4 })
    );
    assert!(b.combat_may_target(1, 3));
    assert!(!b.directed_fire(1, 3));
    b.set_house_alliance(20, 40, true);
    assert!(!b.combat_may_target(1, 3));
    assert!(!b.can_player_attack(&[2], 4));
    assert_eq!(b.order_attack(&[2], 4, false), 0);
    assert_eq!(b.order_force_attack(&[2], 4, false), 1);
    assert!(b.directed_fire(1, 3));
    assert_eq!(b.mission_house(2), Some(20));
    assert_eq!(b.units[1].side, SIDE_ALLY);
    assert_eq!(b.units[3].side, SIDE_ENEMY);
    assert!(!b.hostile(SIDE_ALLY, SIDE_ENEMY));
}

#[test]
fn mission_control_attack_reaches_the_weapon_and_damages_its_target() {
    let mut b = scene();
    assert!(b.player_opposes_target(&[2], 4));
    assert_eq!(b.order_attack(&[2], 4, false), 1);
    b.tick();
    assert!(b.agents[1].cooldown > 0);
    assert!(b.units[3].hp < 100);
}

#[test]
fn mission_declarations_do_not_leak_between_houses_on_one_side() {
    for links in [[(10, 40), (50, 10)], [(50, 10), (10, 40)]] {
        let mut b = scene();
        b.configure_mission_houses(Some(10), links);
        assert!(!b.combat_may_target(0, 3));
        assert!(b.combat_may_target(3, 0));
        assert!(b.combat_may_target(0, 6));
        assert!(!b.combat_may_target(6, 0));
        assert!(!b.player_opposes_target(&[1], 4));
        assert!(b.player_opposes_target(&[1], 7));
        b.set_house_alliance(10, 40, false);
        assert!(b.combat_may_target(0, 3));
        b.set_house_alliance(10, 50, true);
        assert!(!b.combat_may_target(0, 6));
        assert!(b.combat_may_target(0, 3));
    }
}

#[test]
fn mission_control_spy_admission_cancellation_and_consumption_retain_owner() {
    let mut b = scene();
    for id in [5, 7] {
        assert!(b.configure_quarters(
            id,
            Quarters {
                infiltrate: true,
                ..Default::default()
            }
        ));
    }
    assert!(b.configure_quarters(
        6,
        Quarters {
            spyable: true,
            ..Default::default()
        }
    ));
    assert_eq!(b.group_pointer(&[5], 6), Some(MemberAction::Infiltrate));
    assert_eq!(b.order_group_target(vec![5], 6), [5]);
    assert_eq!(b.player_interaction_target(5), Some(6));
    b.assign_mission_house(5, 30);
    b.tick_engineers();
    b.assign_mission_house(5, 20);
    assert!(b.player_controls(5));
    assert_eq!(b.player_interaction_target(5), None);
    b.set_house_alliance(20, 40, true);
    assert!(!b.can_infiltrate(5, 6));
    b.set_house_alliance(20, 40, false);
    assert!(b.can_infiltrate(7, 6));
    assert_eq!(b.order_repair_engineer(5, 6, false), 1);
    b.tick_engineers();
    assert!(!b.player_controls(5));
    assert_eq!(b.mission_house(6), Some(40));
    assert!(b.building_pulses().iter().any(|p| matches!(
        p,
        BuildingPulse::Infiltrated {
            building: 6,
            actor: 5,
            side: SIDE_ALLY,
            house: Some(20),
        }
    )));
}

fn engineering_party() -> Battle {
    let mut b = scene();
    b.agents[4].special.engineer = true;
    b.agents[5].special.capturable = true;
    assert!(b.configure_quarters(
        6,
        Quarters {
            repairable: true,
            ..Default::default()
        }
    ));
    b.units[5].hp = 50;
    b
}

#[test]
fn controlled_engineer_takes_ownership_before_scripted_transfer() {
    use crate::battle::CampaignEvent;
    let mut b = engineering_party();
    b.set_house_alliance(10, 40, true);
    assert_eq!(b.engineer_target(5, 6), Some(true));
    assert!(!b.engineer_service_site(&[5], 6));
    assert_eq!(b.group_pointer(&[3, 5], 6), Some(MemberAction::Capture));
    assert_eq!(b.order_group_target(vec![3, 5], 6), [5]);
    assert!(b.campaign_events().is_empty());
    b.tick_engineers();
    assert_eq!(b.mission_house(6), Some(20));
    assert_eq!(b.units[4].hp, 0);
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Enter {
                target: 6,
                actor: 5
            },
            CampaignEvent::Consumed { id: 5 },
            CampaignEvent::OwnerChanged { id: 6 },
        ]
    );
}

#[test]
fn revoked_engineer_orders_do_not_turn_into_computer_orders() {
    let mut b = engineering_party();
    assert!(b.capture(5, 6));
    b.set_mission_controlled_houses([]);
    b.tick_engineers();
    assert_eq!(b.agents[4].engineer_target, None);
    assert_eq!(b.engineer_target(5, 6), None);
    assert!(!b.capture(5, 6));
    assert!(b.campaign_events().is_empty());
    assert_eq!(b.mission_house(6), Some(40));
    b.set_mission_controlled_houses([20]);
    b.tick_engineers();
    assert!(b.campaign_events().is_empty());
    assert!(b.capture(5, 6));
    b.set_house_alliance(20, 40, true);
    b.tick_engineers();
    assert_eq!(b.units[5].hp, 50);
    assert_eq!(b.engineer_target(5, 6), Some(false));
    assert!(b.engineer_service_site(&[5], 6));
    assert!(b.repair_building(5, 6));
    b.set_house_alliance(20, 40, false);
    b.tick_engineers();
    assert_eq!(b.mission_house(6), Some(40));
    assert!(b.campaign_events().is_empty());
    b.set_house_alliance(20, 40, true);
    assert!(b.repair_building(5, 6));
    b.tick_engineers();
    assert_eq!(b.units[5].hp, b.unit_max_hp(5));
    assert_eq!(b.units[4].hp, 0);
}

#[test]
fn completing_repairs_preserves_another_houses_capture_order() {
    let mut b = engineering_party();
    b.set_house_alliance(20, 40, true);
    b.agents[6].special.engineer = true;
    b.units[6].x = 8;
    b.units[6].y = 4;
    assert!(b.repair_building(5, 6));
    assert!(b.capture(7, 6));
    b.tick_engineers();
    assert_eq!(b.units[5].hp, b.unit_max_hp(5));
    assert_eq!(b.mission_house(6), Some(50));
    assert_eq!(b.units[4].hp, 0);
    assert_eq!(b.units[6].hp, 0);
}
