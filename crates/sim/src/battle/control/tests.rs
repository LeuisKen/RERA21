use super::super::{
    Ballistics, KIND_INFANTRY, KIND_TANK, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, Shot, TARGETS_ALL,
    TARGETS_GROUND, Unit, UnitSpec, default_hp,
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

fn mc_spec(damage: i32, rof: u16, verses: [i32; 11]) -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 5 * 256,
        damage,
        rof,
        speed: 4,
        armor: 0,
        verses,
        secondary: None,
    }
}

fn mind_controller(b: &mut Battle, id: u32, capacity: u8, infinite: bool) {
    let verses = [1000; 11];
    assert!(b.configure(id, mc_spec(i32::from(capacity.max(1)), 12, verses),));
    assert!(b.configure_special(
        id,
        Special {
            capacity: u32::from(capacity),
            infinite,
            ..Special::default()
        },
    ));
}

#[test]
fn overload_default_table() {
    assert_eq!(
        Overload::default(),
        Overload::from_columns(&[3, 6, 10, 50], &[0, 50, 100, 500], &[30, 60, 60, 60])
    );
}

#[test]
fn guard_handoffs_clear_tasks_without_drawing_ai_decisions() {
    let mut b = Battle::new(
        9,
        5,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        ],
        open_map(9, 5),
    );
    b.enable_control_orders(ControlOrders::Guard);
    mind_controller(&mut b, 1, 1, false);
    let mut rng = b.scenario_rng.clone();
    assert!(b.control_fire(0, 1));
    assert_eq!(b.next_control_change().unwrap().roll, None);
    b.release_owner_links(1);
    assert_eq!(b.next_control_change().unwrap().roll, None);
    assert_eq!(b.scenario_rng.range(1..=1000), rng.range(1..=1000));
}

#[test]
fn only_automated_receivers_roll_and_temporary_ownership_is_reversible() {
    for (controller, victim) in [(SIDE_ENEMY, SIDE_PLAYER), (SIDE_PLAYER, SIDE_ENEMY)] {
        let mut b = Battle::new(
            9,
            5,
            vec![
                u(1, controller, KIND_INFANTRY, 5, 1),
                u(2, victim, KIND_INFANTRY, 2, 1),
            ],
            open_map(9, 5),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(7), []);
        let house = if controller == SIDE_ENEMY { 12 } else { 7 };
        b.assign_mission_house(1, house);
        b.assign_mission_house(2, 19 - house);
        b.enable_control_orders(ControlOrders::HouseDecision);
        mind_controller(&mut b, 1, 1, false);
        let mut rng = b.scenario_rng.clone();
        let expected = rng.range(1..=100) as u8;
        assert!(!b.control_fire(0, 0));
        assert!(b.next_control_change().is_none());
        assert!(b.control_fire(0, 1));
        let acquired = b.next_control_change().unwrap();
        assert_eq!(
            acquired.roll,
            (controller == SIDE_ENEMY).then_some(expected)
        );
        assert_eq!(b.mission_house(2), Some(house));
        b.release_owner_links(1);
        let released = b.next_control_change().unwrap();
        assert_eq!(released.controller_house, Some(house));
        assert_eq!(released.side, victim);
        assert_eq!(released.roll, (victim == SIDE_ENEMY).then_some(expected));
        assert_eq!(b.mission_house(2), Some(19 - house));
        // Failed attempts and release must not count as additional attacks.
        // The release returns the object to its house.
        assert_eq!(
            b.campaign_events(),
            &[
                super::super::CampaignEvent::Controlled {
                    target: 2,
                    controller: 1,
                    controller_house: Some(house),
                },
                super::super::CampaignEvent::OwnerChanged { id: 2 },
            ]
        );
        assert!(b.settled_wounds().is_empty());
        assert!(b.next_control_change().is_none());
        assert_eq!(b.scenario_rng.range(1..=1000), rng.range(1..=1000));
    }
}

#[test]
fn allied_house_only_receives_disclosure_when_commanded_by_the_player() {
    let mut b = Battle::new(
        9,
        5,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            u(2, SIDE_ALLY, KIND_INFANTRY, 2, 1),
        ],
        open_map(9, 5),
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(7), []);
    b.assign_mission_house(1, 12);
    b.assign_mission_house(2, 8);
    b.disclose_fire(0, 1, false);
    assert!(b.fire_sight().is_empty());
    b.set_mission_controlled_houses([8]);
    b.disclose_fire(0, 1, false);
    assert_eq!(b.fire_sight()[0].viewer, SIDE_PLAYER);
}

#[test]
fn control_disclosure_is_for_the_victim_before_transfer_only_on_success() {
    for concealed in [false, true] {
        let mut b = Battle::new(
            9,
            5,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(9, 5),
        );
        mind_controller(&mut b, 1, 1, false);
        b.agents[0].ballistics[0].concealed_fire = concealed;
        assert!(!b.control_fire(0, 0));
        assert!(b.fire_sight().is_empty());
        assert!(b.control_fire(0, 1));
        assert_eq!(b.units[1].side, SIDE_ENEMY);
        assert_eq!(b.fire_sight().len(), usize::from(!concealed));
        if let Some(event) = b.fire_sight().first() {
            assert_eq!((event.viewer, event.x, event.y), (SIDE_PLAYER, 5, 1));
        }
        b.tick();
        assert!(b.fire_sight().is_empty());
    }
}

#[test]
fn control_fire_transfers_side_without_hp_loss() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ],
        open_map(6, 4),
    );
    mind_controller(&mut b, 1, 1, false);
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    let hp_a = b.units[ai].hp;
    let hp_t = b.units[ti].hp;
    b.agents[ai].order = Order::Attack { target: 2 };
    b.agents[ti].order = Order::Attack { target: 1 };
    assert!(b.control_fire(ai, ti));
    assert_eq!(b.units[ti].side, SIDE_PLAYER);
    assert_eq!(b.units[ai].hp, hp_a);
    assert_eq!(b.units[ti].hp, hp_t);
    assert!(matches!(b.agents[ai].order, Order::Idle));
    assert!(matches!(b.agents[ti].order, Order::Idle));
    assert_eq!(b.agents[ai].cooldown, 12);
    assert!(b.is_controlled(2));
    let links: Vec<_> = b.control_links().collect();
    assert_eq!(links, vec![(1, 2)]);
}

#[test]
fn rejects_immune_air_nested_and_same_owner() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ALLY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            u(6, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
            u(7, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
        ],
        open_map(8, 4),
    );
    mind_controller(&mut b, 1, 3, false);
    mind_controller(&mut b, 4, 1, false);
    assert!(b.set_mobility(5, MOBILITY_FLY));
    assert!(b.configure_special(
        3,
        Special {
            immune: true,
            ..Special::default()
        },
    ));
    let ai = b.index_of(1).unwrap();
    assert!(!b.combat_may_target(ai, b.index_of(2).unwrap()), "ally");
    assert!(!b.control_eligible(ai, b.index_of(3).unwrap()), "immune");
    assert!(!b.control_eligible(ai, b.index_of(5).unwrap()), "air");
    assert!(!b.control_eligible(ai, b.index_of(6).unwrap()), "same side");
    // Enemy MC 4 takes player 7 → 4 is controlling; 7 is already controlled.
    let a4 = b.index_of(4).unwrap();
    assert!(b.control_fire(a4, b.index_of(7).unwrap()));
    assert!(b.is_controlling(4));
    assert!(
        !b.control_eligible(ai, b.index_of(4).unwrap()),
        "cannot nest onto an active controller"
    );
    assert!(
        !b.control_eligible(ai, b.index_of(7).unwrap()),
        "already controlled"
    );
}

#[test]
fn control_uses_the_shooters_surface_rules_at_launch_and_contact() {
    use super::super::{MOBILITY_WATER, NavalProfile};
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_TANK, 3, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
        ],
        open_map(8, 1),
    );
    mind_controller(&mut b, 1, 1, false);
    assert!(b.set_mobility(2, MOBILITY_WATER));
    let surface = NavalProfile {
        naval: true,
        underwater_type: true,
        ..Default::default()
    };
    assert!(b.configure_naval(2, surface));
    assert!(b.can_engage_target(0, 1));
    assert!(b.in_attack_range(0, 1, 3));
    assert!(b.rider_can_control(1, SIDE_PLAYER, None, &b.agents[0], 1));
    assert!(b.configure_naval(
        2,
        NavalProfile {
            underwater: true,
            ..surface
        }
    ));
    assert!(!b.can_engage_target(0, 1));
    assert!(!b.in_attack_range(0, 1, 3));
    assert!(!b.rider_can_control(1, SIDE_PLAYER, None, &b.agents[0], 1));
    assert!(!b.control_contact(0, 1, true));
    assert!(b.configure_naval(2, surface));
    for (sea, expected) in [(6, false), (1, false), (5, true)] {
        assert!(b.configure_naval(
            1,
            NavalProfile {
                sea,
                land: 1,
                ..Default::default()
            }
        ));
        assert_eq!(b.can_engage_target(0, 1), expected);
        assert!(!b.can_engage_target(0, 2));
    }
    assert!(b.control_contact(0, 1, true));
    assert!(b.control_links().eq([(1, 2)]));
}

#[test]
fn sync_stamp_tracks_release_and_overload_but_not_animation() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
        ],
        open_map(6, 3),
    );
    b.enable_control_orders(ControlOrders::HouseDecision);
    mind_controller(&mut b, 1, 3, true);
    assert!(b.control_fire(0, 1));
    let pending = b.sync_stamp();
    assert!(b.next_control_change().is_some());
    let held = b.sync_stamp();
    assert_ne!(pending, held);
    b.control.links[0].started += 1;
    b.control.overload[0].flash = 5;
    b.control.overload[0].roll = 2;
    assert_eq!(b.sync_stamp(), held);
    let original = b.control.links[0].original_house;
    b.control.links[0].original_house = Some((77, SIDE_ENEMY));
    assert_ne!(b.sync_stamp(), held);
    b.control.links[0].original_house = original;
    b.control.overload[0].countdown += 1;
    assert_ne!(b.sync_stamp(), held);
}

#[test]
fn forced_control_distinguishes_allied_and_neutral_houses_from_own_units() {
    for side in [SIDE_ALLY, SIDE_NEUTRAL, SIDE_PLAYER] {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
                u(2, side, KIND_INFANTRY, 1, 1),
            ],
            open_map(6, 3),
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(7), [(7, 10)]);
        b.assign_mission_house(2, if side == SIDE_PLAYER { 7 } else { 10 });
        mind_controller(&mut b, 1, 1, false);
        b.attack(&[1], 2);
        assert_eq!(b.agents[0].order, Order::Idle);
        assert!(!b.combat_may_target(0, 1));
        assert_eq!(b.control_eligible(0, 1), side != SIDE_PLAYER);
        assert!(b.can_force_attack(&[1], 2));
        assert_eq!(b.order_force_attack(&[1], 2, false), 1);
        assert!(b.forced_designation(0, 1));
        if side == SIDE_PLAYER {
            b.tick();
            assert!(b.shots().is_empty());
            assert!(!b.is_controlled(2));
            assert_eq!(b.agents[0].cooldown, 0);
        } else {
            assert!(b.control_fire(0, 1));
            assert_eq!(b.mission_house(2), Some(7));
            b.release_owner_links(1);
            assert_eq!(b.mission_house(2), Some(10));
        }
    }
}

#[test]
fn single_slot_releases_previous_multi_rejects_when_full() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(10, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(11, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            u(12, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
            u(13, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
        ],
        open_map(8, 3),
    );
    mind_controller(&mut b, 1, 1, false);
    let ai = b.index_of(1).unwrap();
    assert!(b.control_fire(ai, b.index_of(2).unwrap()));
    assert!(b.is_controlled(2));
    assert!(b.control_fire(ai, b.index_of(3).unwrap()));
    assert!(!b.is_controlled(2), "single-slot released prior victim");
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
    assert!(b.is_controlled(3));

    mind_controller(&mut b, 10, 2, false);
    let a10 = b.index_of(10).unwrap();
    assert!(b.control_fire(a10, b.index_of(11).unwrap()));
    assert!(b.control_fire(a10, b.index_of(12).unwrap()));
    assert!(
        !b.control_fire(a10, b.index_of(13).unwrap()),
        "multi-slot full rejects"
    );
    assert!(!b.is_controlled(13));
    assert_eq!(b.link_count(10), 2);
}

#[test]
fn infinite_single_slot_replaces_only_on_a_valid_contact() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ],
        open_map(8, 3),
    );
    mind_controller(&mut b, 1, 1, true);
    assert!(b.control_fire(0, 1));
    assert!(b.control_can_auto_acquire(0));
    assert!(!b.control_contact(0, 1, true));
    b.apply_curtain(3, 5, false);
    assert!(!b.control_contact(0, 2, true));
    assert!(b.control_links().eq([(1, 2)]));
    b.tick = 5;
    b.agents[0].cooldown = 7;
    b.agents[0].order = Order::Move { x: 6, y: 1 };
    assert!(b.control_contact(0, 2, true));
    assert!(b.control_links().eq([(1, 3)]));
    assert_eq!(b.units[1].side, SIDE_ENEMY);
    assert_eq!(b.agents[0].cooldown, 7);
    assert_eq!(b.agents[0].order, Order::Move { x: 6, y: 1 });
}

#[test]
fn captive_can_deploy_radiation_but_cannot_board_with_an_active_link() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 3),
    );
    mind_controller(&mut b, 1, 1, false);
    assert!(b.configure_rad_deploy(2, 30, 3, false, 0));
    assert!(b.control_fire(0, 1));
    assert!(!b.board(&[(1, 1)], 3, 4, 1));
    assert!(!b.board(&[(2, 1)], 3, 4, 1));
    assert!(b.can_toggle_stance(2));
    assert!(b.toggle_stance(2));
    assert!(b.is_deployed(2));
    assert!(b.control_links().eq([(1, 2)]));
    b.release_owner_links(1);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
}

#[test]
fn directed_house_relations_survive_control_and_reassignment() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ALLY, KIND_INFANTRY, 2, 1),
        ],
        open_map(6, 3),
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(7), [(10, 12), (11, 10)]);
    for (id, house) in [(1, 10), (2, 11), (3, 12)] {
        b.assign_mission_house(id, house);
    }
    mind_controller(&mut b, 1, 1, false);
    assert!(!b.combat_may_target(0, 2));
    assert!(b.control_fire(0, 1));
    assert_eq!(b.mission_house(2), Some(10));
    b.release_lost_control();
    assert!(b.is_controlled(2));
    b.assign_mission_house(1, 13);
    b.release_lost_control();
    assert!(!b.is_controlled(2));
    assert_eq!(b.mission_house(2), Some(11));
    assert!(b.control_fire(0, 1));
    b.assign_mission_house(2, 14);
    b.release_lost_control();
    assert!(!b.is_controlled(2));
    assert_eq!(b.mission_house(2), Some(14));
}

#[test]
fn permanent_takeover_frees_the_slot_without_permitting_a_second_temporary_capture() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(8, 3),
    );
    b.enable_control_orders(ControlOrders::HouseDecision);
    mind_controller(&mut b, 1, 1, false);
    mind_controller(&mut b, 3, 1, false);
    assert!(b.control_fire(0, 1));
    assert_eq!(b.next_control_change().unwrap().side, SIDE_PLAYER);
    assert_eq!(b.order_move(&[2], 5, 1, true), 1);
    assert_eq!(b.unit_order_depth(2), 1);
    assert!(b.power_capture(2, SIDE_PLAYER));
    assert_eq!(b.unit_order_depth(2), 0);
    assert_eq!(b.next_control_change().unwrap().side, SIDE_ENEMY);
    assert_eq!(b.units[1].side, SIDE_PLAYER);
    assert!(!b.is_controlled(2));
    assert!(b.control_can_auto_acquire(0));
    assert!(!b.control_fire(2, 1));
    assert!(!b.board(&[(2, 1)], 4, 4, 1));
    assert!(b.power_capture(2, SIDE_ENEMY));
    assert_eq!(b.units[1].side, SIDE_ENEMY);
}

#[test]
fn tower_settles_the_owning_grid_and_releases_in_reverse_acquisition_order() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_ENEMY, KIND_BASE, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
        ],
        open_map(8, 3),
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(7), []);
    b.assign_mission_house(1, 10);
    b.enable_control_orders(ControlOrders::HouseDecision);
    mind_controller(&mut b, 1, 3, false);
    b.agents[0].special.powered = true;
    b.add_house_power(10, -1);
    b.add_house_power(11, 10);
    assert!(!b.control_fire(0, 1));
    b.add_house_power(10, 1);
    for i in [3, 1, 2] {
        assert!(b.control_fire(0, i));
        assert_eq!(b.next_control_change().unwrap().unit, b.units[i].id);
    }
    assert!(!b.control_fire(0, 4));
    b.add_house_power(10, -1);
    b.release_lost_control();
    for id in [3, 2, 4] {
        assert_eq!(b.next_control_change().unwrap().unit, id);
        assert_eq!(b.mission_house(id), Some(7));
    }
    assert!(!b.control_fire(0, 4));
    b.add_house_power(10, 1);
    assert!(b.control_fire(0, 4));
    assert_eq!(b.scenario_sell(&[1]), [1]);
    assert_eq!(b.mission_house(5), Some(7));
    assert!(b.control_links().next().is_none());
}

#[test]
fn refused_building_control_keeps_a_move_order_only_for_mobile_controllers() {
    use crate::battle::MemberAction;

    let mut b = Battle::new(
        9,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 2),
            u(2, SIDE_ENEMY, KIND_BASE, 6, 2),
            u(3, SIDE_PLAYER, KIND_BASE, 1, 4),
        ],
        open_map(9, 5),
    );
    mind_controller(&mut b, 1, 1, false);
    mind_controller(&mut b, 3, 3, false);
    b.agents[2].spec.as_mut().unwrap().speed = 0;
    b.agents[1].special.immune = true;
    assert_eq!(b.group_pointer(&[1], 2), Some(MemberAction::Approach));
    assert_eq!(b.order_group_target(vec![3, 1], 2), [1]);
    assert!(matches!(b.agents[0].order, Order::Move { .. }));
    assert!(b.order_group_target(vec![3], 2).is_empty());
    assert!(!b.control_eligible(0, 1));
    assert!(!b.control_eligible(2, 1));
    assert!(b.control_links().next().is_none());
}

#[test]
fn a_refused_weapon_approaches_the_foundation_center_on_the_command_frame() {
    use crate::battle::{MemberAction, OrderTarget};

    let mut b = Battle::new(
        12,
        10,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 4),
            u(2, SIDE_ENEMY, KIND_BASE, 6, 4),
        ],
        open_map(12, 10),
    );
    assert!(b.reserve_structure(2, 2, 2));
    assert!(b.configure(1, mc_spec(1, 10, [0; 11])));
    for capacity in [0, 1] {
        assert!(b.configure_special(
            1,
            Special {
                capacity,
                ..Special::default()
            }
        ));
        // The first ring has five open cells. The other three are inside
        // the foundation and must never be chosen.
        for (frame, (x, y)) in [(6, 6), (7, 6), (8, 4), (8, 6), (8, 5), (6, 6)]
            .into_iter()
            .enumerate()
        {
            b.tick = frame as u32;
            assert_eq!(b.group_pointer(&[1], 2), Some(MemberAction::Approach));
            assert_eq!(b.order_group_target(vec![1], 2), [1]);
            assert_eq!(b.player_order_target(1), Some(OrderTarget::Move { x, y }));
            assert!(b.control_links().next().is_none());
        }
    }
}

#[test]
fn building_requires_positive_primary_verses() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
        ],
        open_map(5, 3),
    );
    let mut verses = [1000; 11];
    verses[5] = 0; // heavy armor immune
    assert!(b.configure(1, mc_spec(1, 10, verses)));
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    assert!(b.configure(
        2,
        UnitSpec {
            max_hp: 800,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 5,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(!b.control_eligible(ai, ti));
    let mut ok = [1000; 11];
    ok[5] = 500;
    assert!(b.configure(1, mc_spec(1, 10, ok)));
    assert!(b.control_eligible(ai, ti));
    assert!(b.control_fire(ai, ti));
    assert_eq!(b.units[ti].side, SIDE_PLAYER);
}

#[test]
fn release_on_owner_death_and_power_loss() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
        ],
        open_map(6, 3),
    );
    b.set_control_power(true);
    mind_controller(&mut b, 1, 1, false);
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            powered: true,
            ..Special::default()
        },
    ));
    mind_controller(&mut b, 3, 1, false);
    let a1 = b.index_of(1).unwrap();
    let a3 = b.index_of(3).unwrap();
    assert!(b.control_fire(a1, b.index_of(2).unwrap()));
    assert!(b.control_fire(a3, b.index_of(4).unwrap()));

    b.set_control_power(false);
    b.release_lost_control();
    assert!(!b.is_controlled(2), "powered tower released on blackout");
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
    assert!(b.is_controlled(4), "unpowered infantry keeps link");

    let oi = b.index_of(3).unwrap();
    b.units[oi].hp = 0;
    b.release_lost_control();
    assert!(!b.is_controlled(4));
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ENEMY);
}

#[test]
fn empty_controller_keeps_its_phase_through_release_and_rebind() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ],
        open_map(6, 3),
    );
    mind_controller(&mut b, 1, 2, true);
    b.set_overload(Overload::from_columns(
        &[1, 2, 3, 4],
        &[0, 10, 20, 30],
        &[4; 4],
    ));
    for _ in 0..31 {
        b.tick_control();
    }
    for i in 1..=2 {
        assert!(b.control_fire(0, i));
    }
    let hp = b.units[0].hp;
    for _ in 0..4 {
        b.tick_control();
    }
    assert_eq!(b.units[0].hp, hp);
    b.tick_control();
    assert_eq!(b.units[0].hp, hp - 10);
    b.release_owner_links(1);
    assert!(!b.control_load(1).unwrap().overloaded);
    for _ in 0..7 {
        b.tick_control();
    }
    mind_controller(&mut b, 1, 2, true);
    for i in 1..=2 {
        assert!(b.control_fire(0, i));
    }
    for _ in 0..2 {
        b.tick_control();
    }
    assert_eq!(b.units[0].hp, hp - 10);
    b.tick_control();
    assert_eq!(b.units[0].hp, hp - 20);
    assert_eq!(
        b.combat_visuals()
            .iter()
            .filter(|e| e.kind == crate::battle::CombatVisualKind::ControlOverload)
            .count(),
        2
    );
}

#[test]
fn infinite_overload_damages_and_releases_on_death() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
        ],
        open_map(10, 3),
    );
    mind_controller(&mut b, 1, 3, true);
    b.set_overload(Overload::from_columns(
        &[3, 6, 10, 50],
        &[0, 40, 100, 500],
        &[30, 60, 60, 60],
    ));
    let ai = b.index_of(1).unwrap();
    b.units[ai].hp = 100;
    for tid in [2u32, 3, 4, 5] {
        let ti = b.index_of(tid).unwrap();
        assert!(b.control_fire(ai, ti));
    }
    assert_eq!(b.link_count(1), 4);
    // 30 decrements then apply on the following tick.
    for _ in 0..30 {
        b.tick_control();
    }
    assert_eq!(b.units[ai].hp, 100, "no damage during countdown");
    b.tick_control();
    assert_eq!(b.units[ai].hp, 60, "row-1 overload damage");
    let load = b.control_load(1).unwrap();
    assert_eq!(
        (load.capacity, load.held, load.overloaded, load.flashing),
        (3, 4, true, true)
    );
    for _ in 0..9 {
        b.tick_control();
        assert!(b.control_load(1).unwrap().flashing);
    }
    b.tick_control();
    assert!(!b.control_load(1).unwrap().flashing);
    // Force lethal overload: drop hp and fire another overload tick at damage 40.
    b.units[ai].hp = 30;
    // countdown was reset to frames[1]=60; force ready.
    if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
        clock.countdown = 0;
    }
    b.tick_control();
    assert!(b.index_of(1).is_some());
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, 0);
    assert!(b.control_load(1).is_none());
    let count = |kind| b.combat_visuals().iter().filter(|e| e.kind == kind).count();
    assert_eq!(count(crate::battle::CombatVisualKind::ControlOverload), 1);
    assert_eq!(count(crate::battle::CombatVisualKind::ControlReleased), 4);
    assert!(!b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
    assert!(b.control.overload.is_empty());
}

#[test]
fn industrial_entry_releases_the_controller_only_after_admission() {
    use crate::battle::{BuildingUse, Quarters};
    let mut b = Battle::new(
        9,
        5,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_BASE, 3, 1),
            u(4, SIDE_PLAYER, KIND_BASE, 8, 4),
        ],
        open_map(9, 5),
    );
    b.set_campaign(true);
    mind_controller(&mut b, 1, 1, false);
    assert!(b.configure_quarters(
        3,
        Quarters {
            infantry_absorb: true,
            ..Default::default()
        }
    ));
    assert!(b.configure_lift(3, 2, 1, 1));
    assert!(b.control_fire(0, 1));
    assert!(!b.seek_control_facility(2, BuildingUse::Grinder));
    assert!(b.seek_control_facility(2, BuildingUse::BioReactor));
    assert!(b.is_controlled(2));
    assert!(!b.control_can_auto_acquire(0));
    b.tick_entries();
    b.release_lost_control();
    assert!(b.is_carried(2));
    assert_eq!(b.cargo_count(3), 1);
    assert!(b.control_can_auto_acquire(0));
    assert!(!b.is_controlled(2));
}

#[test]
fn recycling_a_captured_vehicle_refunds_current_owner_and_frees_slot() {
    use crate::battle::{BuildingUse, Quarters};
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
            u(3, SIDE_PLAYER, KIND_BASE, 3, 1),
            u(4, SIDE_ENEMY, KIND_TANK, 7, 1),
        ],
        open_map(8, 3),
    );
    b.set_economy(0);
    mind_controller(&mut b, 1, 1, false);
    b.configure_quarters(
        2,
        Quarters {
            refund: 350,
            ..Quarters::default()
        },
    );
    b.configure_quarters(
        3,
        Quarters {
            grinding: true,
            ..Quarters::default()
        },
    );
    assert!(!b.can_enter(&[2], 3, BuildingUse::Grinder));
    assert!(b.control_fire(0, 1));
    assert!(b.enter(&[2], 3, BuildingUse::Grinder));
    b.tick_entries();
    assert_eq!(b.credits(), 350);
    assert!(!b.is_controlled(2));
    assert!(b.control_can_auto_acquire(0));
    assert_eq!(b.units[b.index_of(2).unwrap()].hp, 0);
}

#[test]
fn temporary_control_of_loaded_transport_preserves_passengers_and_their_owner() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(8, SIDE_ENEMY, KIND_INFANTRY, 0, 1),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(10, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 3),
    );
    assert!(b.control.links.is_empty());
    assert!(b.control.overload.is_empty());
    assert!(b.board(&[(9, 1)], 10, 4, 1));
    mind_controller(&mut b, 8, 1, false);
    let ai = b.index_of(8).unwrap();
    let ti = b.index_of(10).unwrap();
    assert!(b.control_fire(ai, ti));
    assert_eq!(b.units[ti].side, SIDE_ENEMY);
    assert!(b.is_controlled(10));
    assert!(!b.is_controlled(9));
    assert!(
        b.passengers()
            .any(|(hull, u)| hull == 10 && u.id == 9 && u.side == SIDE_PLAYER)
    );
    b.release_owner_links(8);
    assert_eq!(b.units[ti].side, SIDE_PLAYER);
    assert!(b.unload_all(10));
    assert_eq!(b.units[b.index_of(9).unwrap()].side, SIDE_PLAYER);
}

#[test]
fn weapon_powered_gates_player_powered_buildings_only() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 1),
            u(2, SIDE_PLAYER, KIND_BASE, 1, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_BASE, 3, 1),
            u(5, SIDE_PLAYER, KIND_TANK, 4, 1),
        ],
        open_map(8, 3),
    );
    assert!(!b.weapon_powered(999), "invalid index");
    assert!(!b.weapon_powered(usize::MAX), "extreme invalid index");

    // Powered player defense needs the grid.
    assert!(b.configure_special(
        1,
        Special {
            powered: true,
            ..Special::default()
        },
    ));
    let tower = b.index_of(1).unwrap();
    b.set_control_power(false);
    assert!(!b.weapon_powered(tower), "blackout blocks powered tower");
    b.set_control_power(true);
    assert!(b.weapon_powered(tower), "power restored allows fire");

    // Unpowered-flag player building always fires.
    let plain = b.index_of(2).unwrap();
    b.set_control_power(false);
    assert!(b.weapon_powered(plain), "non-powered building ignores grid");

    // Player infantry with powered flag still fires (not a building).
    assert!(b.configure_special(
        3,
        Special {
            powered: true,
            ..Special::default()
        },
    ));
    let inf = b.index_of(3).unwrap();
    assert!(b.weapon_powered(inf), "powered flag on infantry ignored");

    // Enemy powered building ignores the player grid.
    assert!(b.configure_special(
        4,
        Special {
            powered: true,
            ..Special::default()
        },
    ));
    let enemy = b.index_of(4).unwrap();
    assert!(
        b.weapon_powered(enemy),
        "enemy building ignores player power"
    );

    // Ordinary tank always ok.
    let tank = b.index_of(5).unwrap();
    assert!(b.weapon_powered(tank));
}

#[test]
fn detach_scenario_drops_target_links_without_restoring_side() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
        ],
        open_map(8, 3),
    );
    mind_controller(&mut b, 1, 1, false);
    mind_controller(&mut b, 3, 1, false);
    assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
    assert!(b.control_fire(b.index_of(3).unwrap(), b.index_of(4).unwrap()));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);

    b.detach_scenario_control(&[2]);
    assert!(!b.is_controlled(2));
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_PLAYER,
        "target detach keeps current side for takeover"
    );
    assert!(b.is_controlled(4), "unrelated network untouched");
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_PLAYER);
    let links: Vec<_> = b.control_links().collect();
    assert_eq!(links, vec![(3, 4)]);
}

#[test]
fn detach_scenario_releases_victims_without_resetting_a_live_controller() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(10, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            u(11, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
        ],
        open_map(10, 3),
    );
    mind_controller(&mut b, 1, 3, true);
    mind_controller(&mut b, 10, 1, false);
    let ai = b.index_of(1).unwrap();
    for tid in [2u32, 3, 4] {
        assert!(b.control_fire(ai, b.index_of(tid).unwrap()));
    }
    assert!(b.control_fire(b.index_of(10).unwrap(), b.index_of(11).unwrap()));
    assert!(!b.control.overload.is_empty());
    assert_eq!(b.link_count(1), 3);

    b.detach_scenario_control(&[1]);
    assert!(!b.is_controlling(1));
    assert!(!b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.control_load(1).unwrap().held, 0);
    assert!(!b.control_load(1).unwrap().overloaded);
    assert!(b.is_controlled(11), "unrelated controller keeps link");
    assert_eq!(b.units[b.index_of(11).unwrap()].side, SIDE_PLAYER);
}

#[test]
fn detach_scenario_handles_both_roles_empty_and_partial_overload() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
        ],
        open_map(10, 3),
    );
    // Empty input / empty graph / unknown ids are no-ops.
    b.detach_scenario_control(&[]);
    b.detach_scenario_control(&[99]);
    assert!(b.control.links.is_empty());

    mind_controller(&mut b, 1, 3, true);
    let a1 = b.index_of(1).unwrap();
    for tid in [2u32, 4, 5] {
        assert!(b.control_fire(a1, b.index_of(tid).unwrap()));
    }
    // Scenario-shaped nest (fire path forbids this): 2 also holds 3.
    b.control.links.push(super::Link {
        ring: 0,
        started: b.tick_count(),
        owner: 2,
        target: 3,
        original_side: SIDE_ENEMY,
        original_house: None,
        controller_house: None,
        controller_side: SIDE_PLAYER,
    });
    let i3 = b.index_of(3).unwrap();
    b.units[i3].side = SIDE_PLAYER;
    assert_eq!(b.link_count(1), 3);
    assert!(b.control.overload.iter().any(|c| c.owner == 1));

    // Detach 2 as target then as controller: keep 2's side; restore 3.
    b.detach_scenario_control(&[2]);
    assert!(!b.is_controlled(2));
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_PLAYER,
        "incoming detach keeps takeover side"
    );
    assert!(!b.is_controlled(3));
    assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.link_count(1), 2, "partial release keeps other victims");
    assert!(
        b.control.overload.iter().any(|c| c.owner == 1),
        "overload stays while controller still holds links"
    );
    assert!(b.is_controlled(4));
    assert!(b.is_controlled(5));

    // A live controller continues its visit schedule after the last release.
    b.detach_scenario_control(&[4, 5]);
    assert!(!b.is_controlled(4));
    assert!(!b.is_controlled(5));
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_PLAYER);
    assert_eq!(b.units[b.index_of(5).unwrap()].side, SIDE_PLAYER);
    assert!(b.control.links.is_empty());
    assert_eq!(b.control_load(1).unwrap().held, 0);
    assert!(b.control.overload.iter().any(|clock| clock.owner == 1));
}

#[test]
fn skirmish_control_allows_side_four_and_guard_skips_teammate() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, 4, KIND_INFANTRY, 2, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
    mind_controller(&mut b, 1, 1, false);
    let ai = b.index_of(1).unwrap();
    assert!(
        !b.combat_may_target(ai, b.index_of(2).unwrap()),
        "same-team units are never passive contacts"
    );
    assert!(
        b.control_eligible(ai, b.index_of(3).unwrap()),
        "hostile side 4 eligible"
    );
    assert!(b.control_fire(ai, b.index_of(3).unwrap()));
    assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_PLAYER);
    assert!(b.is_controlled(3));
}

#[test]
fn restore_victim_neutral_when_original_owner_eliminated() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, 4, KIND_INFANTRY, 2, 1),
        ],
        open_map(8, 3),
    );
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
    mind_controller(&mut b, 1, 1, false);
    assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    b.mark_skirmish_eliminated(SIDE_ENEMY);
    let oi = b.index_of(1).unwrap();
    b.units[oi].hp = 0;
    b.release_lost_control();
    assert!(!b.is_controlled(2));
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_NEUTRAL,
        "defeated original owner restores to neutral"
    );

    // Unrelated seat eliminated: living original owner still restored.
    let mut live = Battle::new(
        8,
        3,
        vec![
            u(10, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(11, 4, KIND_INFANTRY, 1, 1),
            u(12, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        ],
        open_map(8, 3),
    );
    assert!(live.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
    mind_controller(&mut live, 11, 1, false);
    assert!(live.control_fire(live.index_of(11).unwrap(), live.index_of(10).unwrap()));
    live.mark_skirmish_eliminated(SIDE_ENEMY);
    let c = live.index_of(11).unwrap();
    live.units[c].hp = 0;
    live.release_lost_control();
    assert_eq!(
        live.units[live.index_of(10).unwrap()].side,
        SIDE_PLAYER,
        "living original owner still restored"
    );
}

#[test]
fn unfinished_building_ineligible_until_buildup_ready() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
        ],
        open_map(6, 3),
    );
    mind_controller(&mut b, 1, 1, false);
    assert!(b.configure(
        2,
        UnitSpec {
            max_hp: 800,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(b.control_eligible(ai, ti), "preset building is ready");
    assert!(b.begin_buildup(2, 3));
    assert!(!b.control_eligible(ai, ti), "buildup blocks control");
    assert!(!b.control_fire(ai, ti));
    // Age through the window: still waiting at T+total, ready at T+total+1.
    b.tick();
    b.tick();
    b.tick();
    assert!(b.buildup(2).is_some(), "T+n still waiting");
    assert!(!b.control_eligible(ai, ti));
    b.tick();
    assert!(b.buildup(2).is_none(), "T+n+1 ready");
    assert!(b.control_eligible(ai, ti), "ready recovers eligibility");
    assert!(b.control_fire(ai, ti));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
}

#[test]
fn overload_health_cross_threshold_lethal_zero_same_tick_warhead_no_replay() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 3, 1),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            u(8, SIDE_PLAYER, KIND_TANK, 6, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 7, 1),
        ],
        open_map(10, 3),
    );
    b.set_campaign(true);
    mind_controller(&mut b, 1, 3, true);
    let ai = b.index_of(1).unwrap();
    // Spec max_hp anchors threshold math for campaign health tuples.
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_special(
        1,
        Special {
            capacity: 3,
            infinite: true,
            ..Special::default()
        },
    ));
    b.units[ai].hp = 100;
    for tid in [2u32, 3, 4, 5] {
        assert!(b.control_fire(ai, b.index_of(tid).unwrap()));
    }

    // Zero-damage row (held ≤ first count): no HP event, no forged shot.
    b.set_overload(Overload::from_columns(
        &[10, 20, 30, 50],
        &[0, 40, 100, 500],
        &[30, 60, 60, 60],
    ));
    if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
        clock.countdown = 0;
    }
    b.tick_control();
    b.advance_projectiles();
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, 100);
    assert!(
        b.campaign_health_changes().is_empty(),
        "zero overload damage records nothing"
    );
    assert!(b.hits().is_empty(), "overload invents no shooter");

    // Damaging row: cross threshold 100 → 60 as combat (not pure script).
    b.set_overload(Overload::from_columns(
        &[3, 6, 10, 50],
        &[0, 40, 100, 500],
        &[30, 60, 60, 60],
    ));
    if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
        clock.countdown = 0;
    }
    assert!(b.configure(
        8,
        UnitSpec {
            max_hp: 240,
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 10,
            rof: 1,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure(
        9,
        UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    assert!(b.configure_ballistics(
        8,
        Ballistics {
            arm: 0,
            turn: 0,
            gravity: 0,
            instant: Default::default(),
            mount: Default::default(),
            laser_id: 0,
            impact_id: 0,
            style: 0,
            speed_256: 0,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"OVWH\0\0\0\0\0\0\0\0\0\0\0\0",
            burst: 1,
            burst_delays: [0; 7],
            minimum_256: 0,
            launch_ticks: 0,
            acceleration_q8: 0,
            beam: None,
            ..Default::default()
        },
        Ballistics::default(),
    ));
    let gun = b.index_of(8).unwrap();
    let victim = b.index_of(9).unwrap();
    b.units[victim].hp = 100;

    // tick_control stages overload into pending; advance promotes; then instant warhead.
    b.tick_control();
    b.advance_projectiles();
    b.shot_buf.push(Shot {
        effect: Default::default(),
        from: 8,
        to: 9,
        x: 6,
        y: 1,
        tx: 7,
        ty: 1,
        tick: b.tick,
        flight: 0,
        style: 0,
        anim: [0; 16],
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        beam: None,
    });
    assert!(b.fire_shot(0, gun, victim));

    let ai = b.index_of(1).unwrap();
    let max1 = b.unit_max_hp(ai);
    let ch = b.campaign_health_changes();
    assert!(
        ch.iter().any(|e| {
            e.0 == 1 && e.1 == 100.min(max1) && e.2 == 60.min(max1) && e.3 == max1 && e.4
        }),
        "overload combat crosses threshold with is_combat=true: {ch:?}"
    );
    assert!(
        ch.iter().any(|e| e.0 == 9 && e.4),
        "same-tick warhead also in observe buffer: {ch:?}"
    );
    assert!(
        !ch.iter().any(|e| e.0 == 1 && !e.4),
        "overload must not be marked pure script"
    );
    assert!(
        !b.hits().iter().any(|s| s.from == 1 && s.to == 1),
        "no self-shot forged for overload"
    );

    // Next advance clears readable buffer; countdown re-armed so no overload replay.
    b.advance_projectiles();
    assert!(
        !b.campaign_health_changes().iter().any(|e| e.0 == 1),
        "prior overload event must not replay"
    );

    // Lethal overload: combat drop to 0 and release victims.
    let ai = b.index_of(1).unwrap();
    b.units[ai].hp = 30;
    if let Some(clock) = b.control.overload.iter_mut().find(|c| c.owner == 1) {
        clock.countdown = 0;
    }
    b.tick_control();
    b.advance_projectiles();
    let ch3 = b.campaign_health_changes();
    assert!(
        ch3.iter().any(|e| e.0 == 1 && e.2 == 0 && e.4),
        "lethal overload combat event: {ch3:?}"
    );
    assert!(!b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ENEMY);
    assert!(b.control.overload.is_empty());
}

#[test]
fn grid_settlement_follows_site_visits_and_invalidates_only_the_same_owner() {
    let mut b = Battle::new(
        10,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            u(2, SIDE_PLAYER, KIND_BASE, 5, 2),
            u(3, SIDE_ENEMY, KIND_BASE, 6, 6),
        ],
        open_map(10, 8),
    );
    for i in 0..3 {
        b.visit_grid_site(i);
    }
    b.begin_grid_visits();
    let rated = b.units[0].hp;
    b.visit_grid_site(0);
    b.units[0].hp = rated / 4;
    b.units[2].hp -= 1;
    b.visit_grid_site(2);
    assert_eq!(b.grid_health(0), rated);
    b.units[1].hp -= 1;
    b.visit_grid_site(1);
    assert_eq!(b.grid_health(0), rated / 4);
    b.begin_grid_visits();
    b.visit_grid_site(0);
    assert_eq!(b.grid_health(0), rated / 4);
    b.begin_grid_visits();
    b.units[0].hp = rated;
    assert_eq!(b.grid_health(0), rated / 4);
    b.visit_grid_site(0);
    assert_eq!(b.grid_health(0), rated);
}
