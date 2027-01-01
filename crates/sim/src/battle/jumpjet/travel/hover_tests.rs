use super::*;
use crate::battle::{
    SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitSpec, jumpjet::FlightContact,
    maneuvers::Maneuver,
};
use alloc::vec;

const ROW: i32 = 3;
const NEAR: i32 = 13;
const FAR: i32 = 19;

fn flight(advance: bool, destination: i32) -> Battle {
    let flyer = Unit {
        id: 1,
        side: SIDE_PLAYER,
        kind: KIND_INFANTRY,
        x: 2,
        y: ROW,
        hp: 125,
    };
    let target = Unit {
        id: 2,
        side: SIDE_ENEMY,
        x: 11,
        ..flyer
    };
    let mut b = Battle::new(23, 7, vec![flyer, target], vec![false; 23 * 7]);
    b.set_campaign(true);
    b.seed_scenario(3);
    let gun = UnitSpec {
        max_hp: flyer.hp,
        targets: TARGETS_GROUND,
        range_256: 5 * CELL,
        damage: 25,
        rof: 30,
        speed: 9,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    assert!(b.configure(1, gun));
    assert!(b.configure(
        2,
        UnitSpec {
            speed: 0,
            targets: 0,
            damage: 0,
            ..gun
        }
    ));
    b.scenario_sleep(&[2]);
    let profile = JumpjetProfile {
        balloon_hover: true,
        climb: 20,
        ..super::super::tests::craft()
    };
    assert!(b.configure_motion(1, 100));
    assert!(b.configure_body_turn(1, profile.turn_rate * 45));
    assert!(b.configure_jumpjet(1, profile));
    assert!(b.seed_jumpjet_spot(1, 2));
    let accepted = if advance {
        b.order_attack_move(&[1], destination, ROW, false)
    } else {
        b.order_move(&[1], destination, ROW, false)
    };
    assert_eq!(accepted, 1);
    b
}

fn contact() -> Battle {
    let mut b = flight(true, FAR);
    for _ in 0..300 {
        b.tick();
        if b.agents[0].scan.flight == FlightContact::Queued(2) {
            assert_eq!(b.agents[0].order, Order::Move { x: FAR, y: ROW });
            assert!(b.agents[0].motion.jet_leg.turn.is_some());
            return b;
        }
    }
    panic!("enemy was never acquired on the active leg");
}

#[test]
fn attack_move_flies_past_a_contact_on_the_same_route_as_move() {
    let mut advance = flight(true, FAR);
    let mut plain = flight(false, FAR);
    let mut queued = false;
    let mut lost = false;
    let mut settling = false;
    for _ in 0..320 {
        advance.tick();
        plain.tick();
        let a = &advance.agents[0];
        let u = advance.units[0];
        assert_eq!((u.x, u.y), (plain.units[0].x, plain.units[0].y));
        assert_eq!(advance.jumpjet_samples(0), plain.jumpjet_samples(0));
        assert_eq!(advance.air_height(1), plain.air_height(1));
        assert_eq!(
            a.motion.jet_leg.velocity,
            plain.agents[0].motion.jet_leg.velocity
        );
        assert_eq!(plain.agents[0].scan.flight, FlightContact::None);
        assert_eq!(advance.units[1].hp, 125);
        assert_eq!(plain.units[1].hp, 125);
        assert!(advance.shots().is_empty() && plain.shots().is_empty());
        assert_eq!(advance.order_bank.pending_total(), 0);
        if a.order == Order::Idle {
            assert_eq!((u.x, u.y), (FAR, ROW));
            assert_eq!(a.maneuver, Maneuver::None);
            assert_eq!(a.scan.flight, FlightContact::None);
            assert!(a.motion.jet_leg.turn.is_none());
            assert!(queued && lost && settling);
            return;
        }
        assert_eq!(a.order, Order::Move { x: FAR, y: ROW });
        assert_eq!(a.maneuver, Maneuver::Advance { x: FAR, y: ROW });
        queued |= a.scan.flight == FlightContact::Queued(2);
        lost |= queued && a.scan.flight == FlightContact::Lost;
        settling |= (u.x, u.y) == (FAR, ROW) && a.motion.jet_leg.turn.is_some();
    }
    panic!("flight did not reach the reserved spot");
}

#[test]
fn both_commands_can_fire_at_a_near_destination_after_braking() {
    for advance in [false, true] {
        let mut b = flight(advance, NEAR);
        let mut tracked = false;
        let mut fired = false;
        for _ in 0..320 {
            b.tick();
            let a = &b.agents[0];
            if a.scan.flight.target() == Some(2) {
                tracked = true;
                assert_eq!(a.order, Order::Move { x: NEAR, y: ROW });
                if !advance {
                    assert_eq!((b.units[0].x, b.units[0].y), (NEAR, ROW));
                }
            }
            if b.shots().iter().any(|s| s.from == 1 && s.to == 2) {
                assert!(!a.motion.jet_leg.infantry_in_motion());
                assert_eq!((b.units[0].x, b.units[0].y), (NEAR, ROW));
                fired = true;
            }
            if fired && a.motion.jet_leg.turn.is_none() {
                assert_eq!(a.maneuver, Maneuver::None);
                assert_eq!(a.scan.flight, FlightContact::None);
                assert_eq!(a.order, Order::Guard { target: 2 });
                break;
            }
        }
        assert!(tracked && fired);
        assert!(b.units[1].hp < 125);
    }
}

// Move the stationary contact between two exact cells without advancing the
// flyer or creating a timed mission transfer.
fn reposition_contact(b: &mut Battle, x: i32, y: i32) {
    let ui = b.index_of(2).unwrap();
    b.ensure_occupancy();
    let (cell, deck) = b.warp_site(ui, x, y).unwrap();
    b.commit_warp(ui, (x, y), cell, deck, false, None);
}

#[test]
fn an_expired_target_does_not_clear_or_redraw_the_flight_leg() {
    let mut b = contact();
    let spot = b.agents[0].motion.jet_leg.to_spot;
    reposition_contact(&mut b, 0, 0);
    b.tick();
    assert_eq!(b.agents[0].scan.flight, FlightContact::Lost);
    let rng = b.scenario_rng.clone();
    let profile = b.jet_profile(0);
    assert!(b.prepare_hover_move(0, profile));
    assert_eq!(b.scenario_rng, rng);
    assert_eq!(b.agents[0].motion.jet_leg.to_spot, spot);
    reposition_contact(&mut b, 10, ROW);
    b.tick();
    assert_eq!(b.agents[0].scan.flight, FlightContact::Queued(2));
    assert_eq!(b.agents[0].order, Order::Move { x: FAR, y: ROW });
    assert!(b.shots().is_empty());
}

#[test]
fn stop_and_new_orders_discard_the_queued_contact() {
    for stop in [false, true] {
        let mut b = contact();
        let queued_stamp = b.sync_stamp();
        b.agents[0].scan.flight = FlightContact::Lost;
        assert_ne!(b.sync_stamp(), queued_stamp);
        b.agents[0].scan.flight = FlightContact::Queued(2);
        assert_eq!(b.order_move(&[1], -1, ROW, false), 0);
        assert_eq!(b.agents[0].scan.flight, FlightContact::Queued(2));
        if stop {
            assert_eq!(b.order_stop(&[1]), 1);
            assert_eq!(b.agents[0].order, Order::Idle);
        } else {
            let at = b.jumpjet_samples(0).unwrap()[0];
            assert_eq!(b.order_move(&[1], 3, ROW, false), 1);
            assert_eq!(b.jumpjet_samples(0).unwrap()[0], at);
        }
        assert_eq!(b.agents[0].scan.flight, FlightContact::None);
        assert_eq!(b.agents[0].maneuver, Maneuver::None);
        reposition_contact(&mut b, 0, 0);
        for _ in 0..20 {
            b.tick();
            assert_ne!(b.agents[0].order, Order::Move { x: FAR, y: ROW });
            assert_eq!(b.agents[0].scan.flight, FlightContact::None);
            assert!(b.shots().is_empty());
        }
    }
}

#[test]
fn firing_action_needs_the_approach_speed_and_full_windup() {
    let mut b = contact();
    let profile = b.jet_profile(0);
    assert_eq!(b.arrival_fire_target(0), None);
    b.agents[0].motion.jet_leg.velocity = profile.speed / 10 + 1;
    assert!(!b.flight_infantry_ready(0, 2, (0, 0)));
    assert_eq!(b.infantry_fire_stage(1), None);
    b.agents[0].motion.jet_leg.velocity = profile.speed / 10;
    assert_eq!(b.arrival_fire_target(0), None);
    assert!(!b.flight_infantry_ready(0, 2, (0, 0)));
    assert_eq!(b.infantry_fire_stage(1), Some(0));
    let due = b.tick + u32::from(profile.ground_fire_up);
    while b.tick < due {
        b.tick += 1;
        assert_eq!(b.flight_infantry_ready(0, 2, (2, due)), b.tick == due);
    }
}
