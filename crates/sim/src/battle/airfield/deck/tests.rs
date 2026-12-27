use super::*;
use crate::battle::{KIND_TANK, MOBILITY_WATER, SIDE_PLAYER, Unit};
use alloc::vec;

fn launch(coast: bool) -> Battle {
    let ship = Unit {
        id: 1,
        side: SIDE_PLAYER,
        kind: KIND_TANK,
        x: 9,
        y: 9,
        hp: 100,
    };
    let opponent = Unit {
        id: 2,
        side: crate::battle::SIDE_ENEMY,
        x: 20,
        y: 20,
        ..ship
    };
    let mut b = Battle::new(24, 24, vec![ship, opponent], vec![false; 24 * 24]);
    let mut water = vec![true; 24 * 24];
    if coast {
        water[8 * 24 + 9] = false;
    }
    b.set_surfaces(water, vec![false; 24 * 24]);
    assert!(b.set_mobility(1, MOBILITY_WATER));
    assert!(b.configure_wing(1, 1));
    assert!(b.place_deck_flight(Unit { id: 3, ..ship }, 1));
    assert!(b.bind_sortie(3, 1));
    assert!(b.start_deck_flight(
        3,
        FixedWingProfile {
            landing: Default::default(),
            attitude: Default::default(),
            speed: 12,
            turn_step32: 135,
            flight_level: 1500,
            initial_ammo: 0,
            ammo: 0,
            reload_ticks: 0,
            attack_rate_ticks: 2,
            slowdown_distance: 500,
        }
    ));
    b.ensure_occupancy();
    b
}

#[test]
fn near_bank_window_includes_an_octant_on_either_side_of_north() {
    let limit = 3 * CELL;
    for edge in [8192_u16, 8192_u16.wrapping_neg()] {
        assert!(can_bank(0, edge, limit));
        assert!(can_bank(edge, 0, limit - 1));
    }
    for outside in [8193_u16, 8193_u16.wrapping_neg(), 32768] {
        assert!(!can_bank(0, outside, limit));
        assert!(can_bank(0, outside, limit + 1));
    }
}

#[test]
fn returning_flight_banks_when_its_displacement_carries_it_past_the_limit() {
    let mut b = launch(false);
    let i = b.index_of(3).unwrap();
    assert!(!b.recover_deck_flight(3));
    assert!(b.move_airframe_column(i, 6, 9));
    let f = &mut b.airfield.aircraft.get_mut(&3).unwrap().state;
    f.lift = 2;
    f.course = Heading::default();
    f.offset = (0, -31);
    // The deck is due east, slightly south of the aircraft. The mount
    // can track it before a turn is legal for the northbound airframe.
    b.tick += 1;
    assert!(b.advance_fixed_wing(i));
    let near = b.airfield.aircraft[&3].state;
    let dy = -i32::from(near.offset.1);
    assert_eq!(separation(3 * CELL, dy), 3 * CELL);
    assert_eq!(near.course.target(), 0);
    assert_eq!(near.mount.target(), bearing(3 * CELL, dy));
    b.tick += 1;
    assert!(b.advance_fixed_wing(i));
    let far = b.airfield.aircraft[&3].state;
    let dy = -i32::from(far.offset.1);
    assert!(separation(3 * CELL, dy) > 3 * CELL);
    assert_eq!(far.course.target(), bearing(3 * CELL, dy));
    assert_ne!(far.course.target(), near.mount.target());
}

#[test]
fn deck_facing_only_overrides_sight_inside_the_terminal_cell() {
    let mut f = super::super::Flight::default();
    let goal = (0, 0);
    let landing = 16384;
    f.steer_deck((0, CELL), goal, 135, Some(landing));
    assert_eq!(f.mount.target(), bearing(0, -CELL));
    f.steer_deck((0, CELL - 1), goal, 135, Some(landing));
    assert_eq!(f.mount.target(), landing);
    assert_eq!(f.course.target(), bearing(0, 1 - CELL));
}

#[test]
fn water_formation_scans_before_sampling_each_move_visit() {
    let mut b = launch(false);
    b.set_ground_move_ticks(14);
    let i = b.index_of(3).unwrap();
    let mut expected = b.scenario_rng.clone();
    let deck = (9 * CELL, 9 * CELL);
    for point in [(9 * CELL, 8 * CELL), (9 * CELL, 10 * CELL)] {
        let state = b.airfield.aircraft[&3].state;
        assert_eq!(state.move_goal(), Some(point));
        assert!(b.airfield.deck_claims.contains(&(point, 3)));
        b.tick = state.enter_check;
        // The requested point and the first surrounding ring.
        expected.range(0..=7);
        expected.range(0..=7);
        let revisit = b.tick + 14 + expected.range(0..=2) + 2;
        assert!(b.advance_fixed_wing(i));
        let f = b.airfield.aircraft[&3].state;
        assert_eq!(f.move_goal(), Some(deck));
        assert_eq!(f.enter_check, revisit);
        assert_eq!(b.scenario_rng, expected);
        assert_eq!(b.airfield.deck_claims.len(), 1);
        assert!(b.airfield.deck_claims.contains(&(deck, 3)));
        b.assemble_deck_flight(3);
        b.tick = revisit - 1;
        assert!(b.advance_fixed_wing(i));
        assert_eq!(b.scenario_rng, expected);
    }
    assert!(!b.recover_deck_flight(3));
    assert!(b.airfield.deck_claims.is_empty());
}

#[test]
fn clear_formation_point_is_kept_until_the_order_changes() {
    let mut b = launch(true);
    let i = b.index_of(3).unwrap();
    let mut expected = b.scenario_rng.clone();
    expected.range(0..=2);
    assert!(b.advance_fixed_wing(i));
    assert_eq!(
        b.airfield.aircraft[&3].state.move_goal(),
        Some((9 * CELL, 8 * CELL))
    );
    assert_eq!(b.scenario_rng, expected);
    assert!(!b.waypoint_open(4, 9, 8, None));
    b.assemble_deck_flight(3);
    assert!(b.waypoint_open(4, 9, 8, None));
    assert!(b.begin_crash(3, 4));
    assert!(b.airfield.deck_claims.is_empty());
}

#[test]
fn formation_lands_by_post_motion_distance_then_lifts_on_reassignment() {
    for (pre, settles) in [(30, true), (35, false)] {
        let mut b = launch(false);
        let i = b.index_of(3).unwrap();
        b.assemble_deck_flight(3);
        let f = &mut b.airfield.aircraft.get_mut(&3).unwrap().state;
        f.offset = (0, -pre);
        f.course = Heading::default();
        f.height = 120;
        f.lift = 2;
        b.tick += 1;
        f.enter_check = b.tick;
        for _ in 0..4 {
            f.thrust.advance(30, 500, 500);
        }
        assert!(b.advance_fixed_wing(i));
        let now = b.airfield.aircraft[&3].state;
        assert_eq!(now.offset, (0, -pre - 15));
        assert_eq!(now.height, 140);
        assert_eq!(now.leg == Leg::Deck(DeckPhase::Settling), settles);
        if !settles {
            continue;
        }
        b.tick += 1;
        assert!(b.advance_fixed_wing(i));
        let next = b.airfield.aircraft[&3].state;
        assert_eq!((next.offset, next.height), ((0, -44), 120));
        b.tick += 1;
        assert!(b.advance_fixed_wing(i));
        let before = b.airfield.aircraft[&3].state;
        assert_eq!((before.offset, before.height), ((0, -40), 100));
        b.tick += 1;
        b.resume_deck_formation(3);
        assert!(b.advance_fixed_wing(i));
        let resumed = b.airfield.aircraft[&3].state;
        assert_eq!(resumed.leg, Leg::Deck(DeckPhase::Assembling));
        assert_eq!((resumed.offset, resumed.height), (before.offset, 120));
    }
}

#[test]
fn a_moving_deck_is_available_only_beneath_the_hull() {
    let mut b = launch(false);
    let i = b.index_of(1).unwrap();
    let a = &mut b.agents[i];
    a.motion.stride = 12;
    a.motion.from_x = 8;
    a.motion.from_y = 10;
    a.move_cooldown = 9;
    let near = (8 * CELL, 10 * CELL);
    let reserved = (9 * CELL, 9 * CELL);
    let expected = b.scenario_rng.clone();
    assert_eq!(b.landing_waypoint(3, near), near);
    assert_eq!(b.scenario_rng, expected);
    assert!(!b.waypoint_open(3, 9, 9, Some((8, 10))));
    assert_eq!(b.landing_waypoint(3, (8 * CELL, 11 * CELL)), near);
    b.agents[i].move_cooldown = 3;
    assert_eq!(b.landing_waypoint(3, (9 * CELL, 10 * CELL)), reserved);
    let expected = b.scenario_rng.clone();
    assert_eq!(b.landing_waypoint(3, reserved), reserved);
    assert_eq!(b.scenario_rng, expected);
}

#[test]
fn only_eligible_platforms_replace_water_as_a_landing_surface() {
    let mut b = launch(false);
    let ship = Unit {
        id: 4,
        side: SIDE_PLAYER,
        kind: KIND_TANK,
        x: 13,
        y: 12,
        hp: 100,
    };
    assert!(b.reinforce_as(ship, MOBILITY_WATER));
    b.ensure_occupancy();
    assert!(!b.waypoint_open(3, 13, 12, None));
    assert!(b.configure_wing(4, 2));
    assert!(b.waypoint_open(3, 13, 12, None));
    assert_eq!(
        b.landing_waypoint(3, (13 * CELL, 11 * CELL)),
        (13 * CELL, 12 * CELL)
    );
    assert!(b.configure_wing(4, 0));
    assert!(!b.waypoint_open(3, 13, 12, None));
}

#[test]
fn reservations_survive_another_owners_removal_and_clear_on_crash() {
    let mut b = Battle::new(24, 24, vec![], vec![false; 24 * 24]);
    for id in [1, 2] {
        let craft = Unit {
            id,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
            x: 9,
            y: 9,
            hp: 100,
        };
        assert!(b.reinforce_as(craft, MOBILITY_FLY));
        assert!(b.configure_fixed_wing(
            id,
            FixedWingProfile {
                landing: Default::default(),
                attitude: Default::default(),
                speed: 12,
                turn_step32: 135,
                flight_level: 1500,
                initial_ammo: 0,
                ammo: 0,
                reload_ticks: 0,
                attack_rate_ticks: 2,
                slowdown_distance: 500,
            },
            None
        ));
        b.airfield.aircraft.get_mut(&id).unwrap().state.leg = Leg::Deck(DeckPhase::Clear(0));
        b.route_deck_egress(id, (8, 16), 20);
    }
    assert!(!b.waypoint_open(1, 8, 16, None));
    b.airfield.forget(2);
    assert!(b.waypoint_open(1, 8, 16, None));
    assert!(!b.waypoint_open(3, 8, 16, None));
    assert!(b.begin_crash(1, 5));
    assert!(b.waypoint_open(3, 8, 16, None));
    assert!(b.airfield.deck_claims.is_empty());
}

#[test]
fn a_move_from_the_map_edge_checks_ground_and_only_draws_for_a_search() {
    let mut b = Battle::new(24, 24, vec![], vec![false; 24 * 24]);
    let mut playable = vec![false; 24 * 24];
    playable[12 * 24 + 6] = true;
    playable[12 * 24 + 9] = true;
    assert!(b.set_playable(playable));
    let mut water = vec![false; 24 * 24];
    water[12 * 24 + 6] = true;
    b.set_surfaces(water, vec![false; 24 * 24]);
    let landing = (9 * CELL, 12 * CELL);
    let mut expected = b.scenario_rng.clone();
    assert_eq!(b.landing_waypoint(1, landing), landing);
    assert_eq!(b.scenario_rng, expected);
    assert_eq!(b.landing_waypoint(1, (3 * CELL, 12 * CELL)), landing);
    for _ in 0..=6 {
        expected.range(0..=7);
    }
    assert_eq!(b.scenario_rng, expected);
}
