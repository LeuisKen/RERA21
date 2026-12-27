use super::*;
use crate::battle::{
    KIND_INFANTRY, KIND_TANK, Order, Quarters, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER,
    TARGETS_GROUND, Unit, UnitSpec, WeaponSpec,
};
use alloc::vec;

const HARMLESS: SearchTraits = SearchTraits {
    barred: false,
    insignificant: false,
    harmless: true,
    sight: None,
};

fn gun(verses: i32) -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 5 * 256,
        damage: 10,
        rof: 10,
        speed: 4,
        armor: 0,
        verses: [verses; 11],
        secondary: None,
    }
}

/// Unit 1 stands next to unit 2. Seats 0 (a person) and 1 (a computer)
/// share the field with the owner of the map objects.
fn pair(actor: u8, victim: u8, kind: u8) -> Battle {
    let unit = |id, side, kind, x| Unit {
        id,
        side,
        kind,
        x,
        y: 2,
        hp: 100,
    };
    let mut b = Battle::new(
        24,
        6,
        vec![
            unit(1, actor, KIND_TANK, 2),
            unit(2, victim, kind, 4),
            unit(5, victim, KIND_INFANTRY, 16),
            unit(8, SIDE_PLAYER, KIND_TANK, 22),
            unit(9, SIDE_ENEMY, KIND_TANK, 23),
        ],
        vec![false; 144],
    );
    assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
    assert!(b.configure(1, gun(1000)));
    b
}

fn found(b: &mut Battle) -> bool {
    b.prepare_targeting_index();
    b.nearest_hostile_in_weapon_range(0) == Some(2)
}

#[test]
fn only_a_person_leaves_a_harmless_building_alone() {
    for (actor, victim, expected) in [
        (SIDE_PLAYER, SIDE_ENEMY, false),
        (SIDE_ENEMY, SIDE_PLAYER, true),
        (SIDE_NEUTRAL, SIDE_PLAYER, true),
        (SIDE_NEUTRAL, SIDE_ENEMY, true),
    ] {
        let mut b = pair(actor, victim, KIND_BASE);
        assert!(found(&mut b), "a plain building is a target for {actor}");
        assert!(b.configure_search(2, HARMLESS));
        assert_eq!(found(&mut b), expected, "{actor} against {victim}");
        assert!(b.configure_search(
            2,
            SearchTraits {
                barred: true,
                ..HARMLESS
            }
        ));
        assert!(!found(&mut b));
    }
}

#[test]
fn a_script_team_of_the_player_picks_harmless_buildings() {
    let mut b = Battle::new(
        8,
        6,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                x: 2,
                y: 2,
                hp: 100,
            },
            Unit {
                id: 2,
                side: SIDE_NEUTRAL,
                kind: KIND_BASE,
                x: 4,
                y: 2,
                hp: 100,
            },
        ],
        vec![false; 48],
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(1), []);
    b.assign_mission_house(2, 2);
    assert!(b.configure(1, gun(1000)));
    assert!(b.configure_search(2, HARMLESS));
    assert!(!found(&mut b));
    b.set_script_members(&[1]);
    assert!(found(&mut b));
    b.set_script_members(&[]);
    // Another house of the mission acts like a computer until the player
    // is allowed to command it.
    b.units[0].side = SIDE_ENEMY;
    b.assign_mission_house(1, 7);
    assert!(found(&mut b));
    b.set_mission_controlled_houses([7]);
    assert!(!found(&mut b));
}

#[test]
fn occupants_make_a_harmless_building_a_target() {
    let mut b = pair(SIDE_PLAYER, SIDE_ENEMY, KIND_BASE);
    assert!(b.configure_quarters(
        2,
        Quarters {
            capacity: 5,
            ..Default::default()
        }
    ));
    assert!(b.configure_search(
        2,
        SearchTraits {
            insignificant: true,
            ..HARMLESS
        }
    ));
    assert!(!found(&mut b));
    b.embark_at(2, 1, 2, true);
    assert!(found(&mut b));
}

#[test]
fn mind_control_makes_an_insignificant_civilian_a_target() {
    let insignificant = SearchTraits {
        insignificant: true,
        ..Default::default()
    };
    let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_INFANTRY);
    assert!(b.configure_search(2, insignificant));
    assert!(!found(&mut b));
    b.control.permanent.insert(2, 0);
    assert!(found(&mut b));
    assert!(b.configure_search(
        2,
        SearchTraits {
            barred: true,
            ..insignificant
        }
    ));
    assert!(!found(&mut b));
}

#[test]
fn a_search_needs_two_percent_and_an_order_needs_any_damage() {
    for (verses, expected) in [(20, true), (19, false), (10, false)] {
        let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_TANK);
        assert!(b.configure(1, gun(verses)));
        assert_eq!(found(&mut b), expected, "{verses}");
        assert_eq!(b.hunt_nearest_foe(0) == Some(2), expected);
        assert!(b.can_engage_target(0, 1));
        // A contact that is already engaged stays valid.
        b.agents[0].order = Order::Guard { target: 2 };
        assert!(b.maneuver_target_valid(0, 2));
    }
    // The slot that would fire decides, not the strongest warhead.
    let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_TANK);
    let mut spec = gun(10);
    spec.secondary = Some(WeaponSpec {
        targets: TARGETS_GROUND,
        range_256: 5 * 256,
        damage: 10,
        rof: 10,
        verses: [1000; 11],
    });
    assert!(b.configure(1, spec));
    assert!(!found(&mut b));
    spec.verses = [0; 11];
    assert!(b.configure(1, spec));
    assert!(found(&mut b));
}

#[test]
fn team_search_respects_closed_areas_but_explicit_orders_still_name_objects() {
    let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_BASE);
    b.set_campaign(true);
    let locate =
        |b: &Battle| b.script_quarry_target(SIDE_ENEMY, &[1], &[], |u, _| u.kind == KIND_BASE);
    assert_eq!(locate(&b), Some(2));
    let closed: alloc::vec::Vec<bool> = (0..144).map(|i| i % 24 < 4).collect();
    assert!(b.set_playable(closed.clone()));
    assert!(!found(&mut b));
    assert_eq!(locate(&b), None);
    assert!(b.script_can_attack(SIDE_ENEMY, &[1], 2));
    assert!(b.reopen_playable(vec![true; 144]));
    assert_eq!(locate(&b), Some(2));
    assert!(b.reopen_playable(closed));
    assert_eq!(locate(&b), None);
}

#[test]
fn a_contact_must_enter_once_before_it_can_be_followed_beyond_the_edge() {
    let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_TANK);
    let mask: alloc::vec::Vec<bool> = (0..144).map(|i| i % 24 < 4).collect();
    assert!(b.set_playable(mask.clone()));
    assert!(!b.acquisition_candidate(0, 1));
    b.units[1].x = 3;
    assert!(b.acquisition_candidate(0, 1));
    b.tick_agent_clock(1);
    b.units[1].x = 4;
    assert!(b.acquisition_candidate(0, 1));
    let stamp = b.sync_stamp();
    assert!(b.reopen_playable(mask));
    assert_ne!(stamp, b.sync_stamp());
    assert!(!b.acquisition_candidate(0, 1));
}
