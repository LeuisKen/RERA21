use super::*;
use crate::battle::{KIND_INFANTRY, SIDE_ENEMY, SIDE_PLAYER, Unit, UnitSpec};
use alloc::{vec, vec::Vec};

const ATTACKER: u32 = 1;
const BUILDING: u32 = 2;
const PLAYER: u32 = 0;
const COMPUTER: u32 = 1;

fn spec(damage: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 1000,
        speed: 6,
        range_256: 5 * 256,
        damage,
        rof: 10,
        armor: 0,
        targets: 1,
        verses: [1000; 11],
        secondary: None,
    }
}

/// A unit of the player beside a building of the computer.
fn siege(kind: u8) -> Battle {
    let unit = |id, side, kind, x| Unit {
        id,
        side,
        kind,
        x,
        y: 4,
        hp: 1000,
    };
    let mut b = Battle::new(
        12,
        12,
        vec![
            unit(ATTACKER, SIDE_PLAYER, kind, 3),
            unit(BUILDING, SIDE_ENEMY, KIND_BASE, 6),
        ],
        vec![false; 144],
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(PLAYER), []);
    b.assign_mission_house(ATTACKER, PLAYER);
    b.assign_mission_house(BUILDING, COMPUTER);
    assert!(b.configure(ATTACKER, spec(10)));
    assert!(b.configure(BUILDING, spec(0)));
    assert!(b.reserve_structure(BUILDING, 2, 2));
    b
}

/// Attackers of the calls during the next steps, with the health of the building.
fn calls(b: &mut Battle, steps: u32) -> Vec<(u32, u32)> {
    b.attack(&[ATTACKER], BUILDING);
    let mut out = vec![];
    for _ in 0..steps {
        b.tick();
        out.extend(b.help_calls().iter().map(|c| (c.victim, c.attacker)));
        assert!(b.help_calls().iter().all(|c| c.house == COMPUTER));
    }
    out
}

#[test]
fn every_hit_on_an_unarmed_building_of_the_computer_is_a_call() {
    for kind in [KIND_TANK, KIND_INFANTRY] {
        let mut b = siege(kind);
        let hits = calls(&mut b, 60);
        assert!(hits.len() > 2);
        assert!(hits.iter().all(|&c| c == (BUILDING, ATTACKER)));
        let lost = 1000 - b.units[b.index_of(BUILDING).unwrap()].hp;
        assert_eq!(hits.len() as i32, lost / 10);
    }
}

#[test]
fn a_hit_without_damage_is_a_call_too() {
    let mut b = siege(KIND_TANK);
    assert!(b.power_arm_invulnerable(BUILDING, 1000));
    assert!(calls(&mut b, 60).len() > 2);
    assert_eq!(b.units[1].hp, 1000);
}

#[test]
fn armed_buildings_and_buildings_of_a_person_do_not_call() {
    let mut b = siege(KIND_TANK);
    assert!(b.configure(BUILDING, spec(5)));
    assert_eq!(calls(&mut b, 60), []);
    let mut b = siege(KIND_TANK);
    b.set_mission_controlled_houses([COMPUTER]);
    assert_eq!(calls(&mut b, 60), []);
    // A skirmish has its own answer.
    let mut b = siege(KIND_TANK);
    b.set_campaign(false);
    assert_eq!(calls(&mut b, 60), []);
}

#[test]
fn an_ally_and_an_aircraft_bring_no_help() {
    let hit = |b: &mut Battle| {
        b.call_for_help(1, ATTACKER);
        b.help.calls.len()
    };
    let mut b = siege(KIND_TANK);
    assert_eq!(hit(&mut b), 1);
    b.set_house_alliance(COMPUTER, PLAYER, true);
    assert_eq!(hit(&mut b), 1);
    let mut b = siege(KIND_TANK);
    b.agents[0].mobility = crate::battle::MOBILITY_FLY;
    assert_eq!(hit(&mut b), 0);
}

#[test]
fn a_rescuer_searches_near_the_building_before_it_waits_for_a_place() {
    let mut b = siege(KIND_TANK);
    b.assign_mission_house(ATTACKER, COMPUTER);
    b.units[0].side = SIDE_ENEMY;
    b.agents[0].relief = Relief::Rescue { building: BUILDING };
    for _ in 0..40 {
        b.tick();
    }
    assert_eq!(b.agents[0].relief, Relief::Recalled);
    assert_eq!(b.take_recalled_helpers(), [ATTACKER]);
    let base = HomeBase {
        centre: (9, 9),
        radius: 0,
    };
    b.recall_helper(ATTACKER, base);
    assert!(matches!(b.agents[0].order, Order::Move { .. }));
    for _ in 0..200 {
        b.tick();
    }
    assert_eq!(b.agents[0].relief, Relief::None);
    assert!(b.is_area_watch(0));
    let u = b.units[0];
    assert!((u.x - 9).abs().max((u.y - 9).abs()) <= 3);
    // A second call for the same unit has no effect.
    b.recall_helper(ATTACKER, base);
    assert_eq!(b.agents[0].order, Order::Idle);
}

#[test]
fn a_demolition_charge_calls_for_the_unit_that_planted_it() {
    let mut b = siege(KIND_INFANTRY);
    assert!(b.configure(ATTACKER, spec(0)));
    assert!(b.configure_motion(ATTACKER, 100));
    b.seed_infantry_spots(&[(ATTACKER, 4)]);
    assert!(b.configure_c4(ATTACKER, Some(20), false));
    assert!(b.configure_c4(BUILDING, None, true));
    assert_eq!(calls(&mut b, 120), [(BUILDING, ATTACKER)]);
    assert!(b.index_of(BUILDING).is_none());
}

#[test]
fn a_rescuer_under_fire_fights_on_its_own_account() {
    let mut b = siege(KIND_TANK);
    b.units[0].side = SIDE_ENEMY;
    b.assign_mission_house(ATTACKER, COMPUTER);
    b.agents[0].relief = Relief::Rescue { building: BUILDING };
    assert!(b.end_rescue_for(0, 1));
    assert_eq!(b.agents[0].relief, Relief::None);
}
