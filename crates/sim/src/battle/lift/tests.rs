use super::super::{
    KIND_INFANTRY, MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER, NavalProfile,
    SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, default_hp,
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

fn with_enemy(mut units: Vec<Unit>) -> Battle {
    if !units.iter().any(|u| u.side == SIDE_ENEMY && u.hp > 0) {
        units.push(u(99, SIDE_ENEMY, KIND_INFANTRY, 7, 7));
    }
    let mut b = Battle::new(8, 8, units, open_map(8, 8));
    b.set_campaign(true);
    b
}

#[test]
fn script_carrier_requires_live_tank_capacity() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
    ]);
    assert!(b.configure_lift(1, 5, 1, 1));
    assert!(b.configure_lift(3, 0, 1, 1));
    assert!(b.script_carrier(1));
    assert!(!b.script_carrier(2));
    assert!(!b.script_carrier(3));
    assert!(!b.script_carrier(404));
    let dead = b.index_of(1).unwrap();
    b.units[dead].hp = 0;
    assert!(!b.script_carrier(1));
}

#[test]
fn instant_prefers_last_carrier_and_splits_capacity() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
        u(10, SIDE_PLAYER, KIND_TANK, 0, 1),
        u(11, SIDE_PLAYER, KIND_TANK, 1, 1),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 0, 1, 1));
    assert!(b.configure_lift(3, 0, 1, 1));
    assert!(b.configure_lift(10, 1, 1, 1));
    assert!(b.configure_lift(11, 2, 1, 1));
    let ids = [1, 2, 3, 10, 11];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));
    assert!(b.is_carried(3));
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    // Last suitable (11) fills first (capacity 2), remainder on 10.
    assert!(cargo.contains(&(11, 1)));
    assert!(cargo.contains(&(11, 2)));
    assert!(cargo.contains(&(10, 3)));
    assert!(b.index_of(1).is_none());
    assert!(b.index_of(10).is_some());
    assert!(b.index_of(11).is_some());
}

#[test]
fn preloaded_vehicle_reserves_the_arrival_cell_in_either_order() {
    for host in [0, 1] {
        let mut b = Battle::new(1, 1, vec![], open_map(1, 1));
        b.set_campaign(true);
        let members = [0, 1].map(|i| {
            let (kind, mode) = if i == host {
                (KIND_TANK, MOBILITY_LAND)
            } else {
                (KIND_INFANTRY, MOBILITY_AMPHIBIOUS)
            };
            (u(i as u32 + 1, SIDE_PLAYER, kind, 0, 0), mode)
        });
        assert!(b.reinforce_loaded_team(&members, Some(host), |b, i| {
            assert!(b.configure_lift(members[i].0.id, u8::from(i == host), 1, 1));
        }));
        assert_eq!(b.units, vec![members[host].0]);
        assert!(b.is_carried(members[1 - host].0.id));
        assert!(b.campaign_events().is_empty());
        assert!(!b.spawn_cell_open(0, 0, MOBILITY_LAND));
    }
}

#[test]
fn swimming_passenger_can_board_a_ground_transport_in_either_order() {
    for instant in [true, false] {
        for ids in [[1, 2], [2, 1]] {
            let mut b = with_enemy(vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
            ]);
            assert!(b.set_mobility(1, MOBILITY_AMPHIBIOUS));
            assert!(b.configure_lift(1, 0, 1, 1));
            assert!(b.configure_lift(2, 1, 1, 3));
            assert!(b.script_load(SIDE_PLAYER, &ids, instant));
            let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
            assert_eq!(cargo, vec![(2, 1)], "instant={instant}, ids={ids:?}");
        }
    }
}

#[test]
fn water_mobility_and_foreign_aircraft_do_not_set_team_priority() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 3, 1),
        u(4, SIDE_ENEMY, KIND_TANK, 4, 1),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 1, 1, 3));
    assert!(b.configure_lift(3, 0, 1, 3));
    assert!(b.configure_lift(4, 1, 1, 3));
    assert!(b.set_mobility(3, MOBILITY_WATER));
    assert!(b.set_mobility(4, MOBILITY_FLY));
    assert!(b.script_load(SIDE_PLAYER, &[1, 2, 3, 4], true));
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    assert_eq!(cargo, vec![(2, 1)]);
}

#[test]
fn naval_team_without_a_naval_transport_only_boards_in_play() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_TANK, 2, 1),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 1, 1, 3));
    assert!(b.configure_naval(
        1,
        NavalProfile {
            naval: true,
            ..NavalProfile::default()
        }
    ));
    assert!(b.script_load(SIDE_PLAYER, &[2, 1], true));
    assert!(!b.is_carried(1));
    assert!(b.script_load(SIDE_PLAYER, &[2, 1], false));
    assert!(b.is_carried(1));
}

#[test]
fn instant_prefers_a_naval_transport_for_a_naval_team() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        u(2, SIDE_PLAYER, KIND_TANK, 2, 3),
        u(3, SIDE_PLAYER, KIND_TANK, 3, 3),
    ]);
    assert!(b.set_mobility(2, MOBILITY_LAND));
    assert!(b.configure_naval(
        3,
        NavalProfile {
            naval: true,
            ..NavalProfile::default()
        }
    ));
    assert!(b.set_mobility(3, MOBILITY_WATER));
    assert!(b.configure_lift(1, 0, 1, 1));
    // Empty land APC is not a preferred naval carrier — it rides as cargo.
    assert!(b.configure_lift(2, 5, 1, 1));
    assert!(b.configure_lift(3, 5, 1, 1));
    let ids = [1, 2, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    assert_eq!(cargo, vec![(3, 1), (3, 2)]);
    assert!(b.index_of(3).is_some());
    assert!(b.index_of(2).is_none());
}

#[test]
fn instant_skips_flyer_building_foreign_and_size_limit() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
        u(3, SIDE_PLAYER, KIND_BASE, 3, 1),
        u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
        u(5, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
        u(9, SIDE_PLAYER, KIND_TANK, 1, 2),
    ]);
    assert!(b.set_mobility(4, MOBILITY_FLY));
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(5, 0, 1, 3));
    assert!(b.configure_lift(9, 4, 1, 1));
    let ids = [1, 2, 3, 4, 5, 9];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(b.is_carried(1));
    assert!(!b.is_carried(2));
    assert!(!b.is_carried(3));
    assert!(!b.is_carried(4));
    assert!(!b.is_carried(5), "size above carrier size_limit");
    assert!(b.index_of(2).is_some());
    assert!(b.index_of(9).is_some());
}

#[test]
fn approach_waits_on_pending_without_reset_then_completes() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 6, 1),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(3, 4, 1, 1));
    let ids = [1, 3];
    assert!(!b.script_load(SIDE_PLAYER, &ids, false));
    assert!(b.scenario_pending(1));
    assert!(!b.is_carried(1));
    // Pending must not be re-issued.
    assert!(!b.script_load(SIDE_PLAYER, &ids, false));
    assert!(b.scenario_pending(1));
    let mut boarded = false;
    for _ in 0..80 {
        b.tick();
        if b.is_carried(1) {
            boarded = true;
            break;
        }
    }
    assert!(boarded);
    assert!(b.script_load(SIDE_PLAYER, &ids, false));
    assert!(!b.scenario_pending(1));
}

#[test]
fn script_load_reserves_one_seat_per_visit_while_other_passengers_are_walking() {
    for seats in [1, 2] {
        let mut b = with_enemy(vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            u(3, SIDE_PLAYER, KIND_TANK, 6, 1),
        ]);
        for id in [1, 2] {
            assert!(b.configure_lift(id, 0, 1, 1));
        }
        assert!(b.configure_lift(3, seats, 1, 1));
        let ids = [1, 2, 3];
        assert!(!b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.scenario_pending(1));
        assert!(!b.scenario_pending(2));
        b.tick();
        assert!(!b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.scenario_pending(1));
        assert_eq!(b.scenario_pending(2), seats == 2);
        assert_eq!(b.transport_occupied_size(3), u32::from(seats));
        for _ in 0..80 {
            b.tick();
            if b.script_load(SIDE_PLAYER, &ids, false) {
                break;
            }
        }
        assert!(b.script_load(SIDE_PLAYER, &ids, false));
        assert!(b.is_carried(1));
        assert_eq!(b.is_carried(2), seats == 2);
        assert_eq!(b.cargo_count(3), usize::from(seats));
    }
}

#[test]
fn script_load_unload_reject_non_campaign_ended_and_bad_side() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 0, 1, 1));
    assert!(b.configure_lift(3, 4, 1, 1));
    let ids = [1, 3];

    b.set_campaign(false);
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(!b.is_carried(1), "non-campaign must not embark");
    assert!(b.index_of(1).is_some());

    b.set_campaign(true);
    assert!(b.script_load(SIDE_NEUTRAL, &ids, true));
    assert!(!b.is_carried(1), "side 3 must not embark");

    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(b.is_carried(1));
    b.end_campaign(SIDE_PLAYER);
    assert!(b.script_unload(SIDE_PLAYER, &ids));
    assert!(b.is_carried(1), "ended campaign must not unload");
    assert!(b.script_load(SIDE_ALLY, &[2, 3], true));
    assert!(!b.is_carried(2), "ended campaign must not load");
    assert!(b.index_of(2).is_some());
}

#[test]
fn capacity_size_blocks_second_size_two_on_capacity_three() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
    ]);
    // Size=2 already aboard a capacity-3 hold leaves only 1 free — second Size=2 fails.
    assert!(b.configure_lift(1, 0, 1, 2));
    assert!(b.configure_lift(2, 0, 1, 2));
    assert!(b.configure_lift(3, 3, 2, 1));
    let first = [1, 3];
    assert!(b.script_load(SIDE_PLAYER, &first, true));
    assert!(b.is_carried(1));
    assert_eq!(b.lift_cargo_slots(3), 2);
    let second = [2, 3];
    assert!(b.script_load(SIDE_PLAYER, &second, true));
    assert!(
        !b.is_carried(2),
        "occupied size 2 + size 2 exceeds capacity 3"
    );
    assert!(b.index_of(2).is_some());
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    assert_eq!(cargo, vec![(3, 1)]);
}

#[test]
fn approach_skips_excess_when_no_seat() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 0, 1, 1));
    assert!(b.configure_lift(3, 1, 1, 1));
    let ids = [1, 2, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, false));
    assert!(b.is_carried(1));
    assert!(!b.is_carried(2));
    assert!(b.index_of(2).is_some());
    // Excess remains boardable only if seats free — capacity full → done.
    assert!(b.script_load(SIDE_PLAYER, &ids, false));
}

#[test]
fn a_team_vehicle_lets_its_riders_out_one_per_mission_visit() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 6),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 6, 6),
        u(3, SIDE_PLAYER, KIND_TANK, 5, 5),
        // A target in range does not keep an armed car from opening its door.
        u(4, SIDE_ENEMY, KIND_BASE, 7, 5),
    ]);
    b.set_unload_ticks(14);
    for id in 1..=3 {
        assert!(b.configure_motion(id, 100));
    }
    assert!(b.configure_body_turn(3, 180));
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 0, 1, 1));
    assert!(b.configure_lift(3, 2, 1, 1));
    let ids = [1, 2, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    let mut out = Vec::new();
    for _ in 0..80 {
        // The team asks on every step without hurrying the driver.
        let empty = b.script_unload(SIDE_PLAYER, &ids);
        assert_eq!(empty, out.len() == 2);
        b.tick();
        for id in [1, 2] {
            if !b.is_carried(id) && !out.iter().any(|&(seen, _)| seen == id) {
                out.push((id, b.tick_count()));
            }
        }
    }
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].0, 2, "the last one in is the first one out");
    assert!((14..=16).contains(&(out[1].1 - out[0].1)), "{out:?}");
}

#[test]
fn unload_retries_when_adjacent_blocked() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        u(3, SIDE_PLAYER, KIND_TANK, 3, 4),
        // Fill the entire Chebyshev-1 ring around the carrier.
        u(10, SIDE_PLAYER, KIND_INFANTRY, 2, 3),
        u(11, SIDE_PLAYER, KIND_INFANTRY, 2, 4),
        u(12, SIDE_PLAYER, KIND_INFANTRY, 2, 5),
        u(13, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
        u(14, SIDE_PLAYER, KIND_INFANTRY, 3, 5),
        u(15, SIDE_PLAYER, KIND_INFANTRY, 4, 3),
        u(16, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
        u(17, SIDE_PLAYER, KIND_INFANTRY, 4, 5),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(3, 2, 1, 1));
    let ids = [1, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(b.is_carried(1));
    assert!(
        !b.script_unload(SIDE_PLAYER, &ids),
        "blocked ring must leave cargo aboard"
    );
    assert!(b.is_carried(1));
    // Clear one adjacent cell, then unload succeeds.
    let blocker = b.index_of(10).unwrap();
    b.units[blocker].hp = 0;
    b.tick();
    assert!(b.script_unload(SIDE_PLAYER, &ids));
    assert!(!b.is_carried(1));
    assert!(b.index_of(1).is_some());
}

#[test]
fn air_class_selected_when_team_has_flying_carrier() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_TANK, 1, 2),
        u(3, SIDE_PLAYER, KIND_TANK, 2, 2),
    ]);
    assert!(b.set_mobility(2, MOBILITY_LAND));
    assert!(b.set_mobility(3, MOBILITY_FLY));
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 5, 1, 1));
    assert!(b.configure_lift(3, 5, 1, 1));
    let ids = [1, 2, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    // Ground APC is cargo under an air preferred band.
    assert_eq!(cargo, vec![(3, 1), (3, 2)]);
}

#[test]
fn amphibious_transport_is_preferred_when_marked_naval() {
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_TANK, 1, 2),
        u(3, SIDE_PLAYER, KIND_TANK, 2, 2),
    ]);
    assert!(b.set_mobility(2, MOBILITY_LAND));
    assert!(b.configure_naval(
        3,
        NavalProfile {
            naval: true,
            ..NavalProfile::default()
        }
    ));
    assert!(b.set_mobility(3, MOBILITY_AMPHIBIOUS));
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 5, 1, 1));
    assert!(b.configure_lift(3, 5, 1, 1));
    assert!(b.script_load(SIDE_PLAYER, &[1, 2, 3], true));
    let cargo: Vec<_> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    assert_eq!(cargo, vec![(3, 1), (3, 2)]);
}

#[test]
fn full_preload_never_records_campaign_enter() {
    use super::super::CampaignEvent;
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(2, 0, 1, 1));
    assert!(b.configure_lift(3, 4, 1, 1));
    let ids = [1, 2, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));
    assert!(
        b.campaign_events().is_empty(),
        "Full instant preload must not Enter"
    );
    assert!(b.script_unload(SIDE_PLAYER, &ids));
    assert!(b.campaign_events().is_empty());
    // Contrast: approach board raises Enter on real embark.
    let _ = b.script_load(SIDE_PLAYER, &ids, false);
    if !b.is_carried(1) {
        assert!(b.scenario_pending(1));
        let mut boarded = false;
        for _ in 0..80 {
            b.tick();
            if b.is_carried(1) {
                boarded = true;
                break;
            }
        }
        assert!(boarded);
    }
    assert_eq!(
        b.campaign_events()
            .iter()
            .filter(|e| matches!(
                e,
                CampaignEvent::Enter {
                    target: 3,
                    actor: 1
                }
            ))
            .count(),
        1,
        "opcode-14 approach must Enter once on embark"
    );
}

#[test]
fn approach_adjacent_enter_once_unload_silent() {
    use super::super::CampaignEvent;
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(3, 4, 1, 1));
    let ids = [1, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, false));
    assert!(b.is_carried(1));
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Enter {
            target: 3,
            actor: 1
        }]
    );
    b.clear_campaign_events();
    assert!(b.script_unload(SIDE_PLAYER, &ids));
    assert!(b.campaign_events().is_empty());
}

/// Instant load/unload must reinsert the same ability row (purchase / auto-repair).
#[test]
fn script_load_unload_preserves_ability_row() {
    use super::super::{UnitAbilityBind, VeteranLevel};
    let mut b = with_enemy(vec![
        u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        u(3, SIDE_PLAYER, KIND_TANK, 2, 2),
    ]);
    assert!(b.configure_lift(1, 0, 1, 1));
    assert!(b.configure_lift(3, 4, 1, 1));
    let bind = UnitAbilityBind {
        purchase: 777,
        cost: 777,
        self_healing: true,
        initial_level: VeteranLevel::Veteran,
        ..Default::default()
    };
    assert!(b.configure_abilities(1, bind));
    let before = b.veteran_level(1);
    let ids = [1, 3];
    assert!(b.script_load(SIDE_PLAYER, &ids, true));
    assert!(b.is_carried(1));
    assert!(b.index_of(1).is_none(), "limbo drops roster ability row");
    assert!(b.script_unload(SIDE_PLAYER, &ids));
    assert!(!b.is_carried(1));
    let ui = b.index_of(1).expect("restored");
    assert_eq!(b.veteran_level(1), before);
    assert!(
        ui < b.abilities.rows.len() && b.abilities.rows[ui].purchase == 777,
        "purchase survives limbo ownership"
    );
    assert!(
        b.abilities.rows[ui].self_heal.enabled,
        "self-heal survives exit so off-carrier repair still works"
    );
}

#[test]
fn transport_and_foot_share_only_their_own_team_entry_until_approach() {
    for tank_first in [true, false] {
        let mut b = Battle::new(8, 8, vec![], open_map(8, 8));
        b.set_campaign(true);
        let (tank, foot) = if tank_first { (1, 2) } else { (2, 1) };
        for id in [1, 2] {
            let kind = if id == tank { KIND_TANK } else { KIND_INFANTRY };
            assert!(b.reinforce_team_member(
                u(id, SIDE_PLAYER, kind, 3, 3),
                MOBILITY_LAND,
                1,
                id == tank
            ));
            assert!(b.configure_lift(id, u8::from(id == tank), 1, 1));
        }
        assert!(b.units.iter().all(|u| (u.x, u.y) == (3, 3)));
        let cell = b.cell_index(3, 3).unwrap();
        for rebuild in [false, true] {
            if rebuild {
                b.rebuild_occupancy_with_structures();
            }
            assert_eq!(b.layer_mark(cell, MOBILITY_LAND), tank);
            assert_eq!(b.occ_covered.get(&cell), Some(&foot));
            assert!(!b.walk_cell_open(cell, false, 3, SIDE_PLAYER));
        }
        assert!(!b.script_load(SIDE_PLAYER, &[1, 2], false));
        assert!(!b.is_carried(foot));
        assert!(b.campaign_events().is_empty());
        let moving = if tank_first { foot } else { tank };
        assert_eq!(b.scenario_teleport(&[moving], 4, 3), vec![moving]);
        assert!(!b.spawn_cell_open(3, 3, MOBILITY_LAND));
        assert!(b.script_load(SIDE_PLAYER, &[1, 2], false));
        assert!(b.is_carried(foot));
        let (vehicle_x, empty_x) = if moving == tank { (4, 3) } else { (3, 4) };
        assert!(b.spawn_cell_open(empty_x, 3, MOBILITY_LAND));
        assert!(!b.spawn_cell_open(vehicle_x, 3, MOBILITY_LAND));
        assert!(b.reinforce_team_member(
            u(3, SIDE_PLAYER, KIND_INFANTRY, vehicle_x, 3),
            MOBILITY_LAND,
            3,
            false
        ));
        assert_ne!(
            (b.units.last().unwrap().x, b.units.last().unwrap().y),
            (vehicle_x, 3)
        );
    }
}

#[test]
fn preloaded_surface_chain_keeps_all_riders_but_new_orders_obey_capacity() {
    let mut b = Battle::new(8, 8, vec![], open_map(8, 8));
    b.set_campaign(true);
    let members = [
        (u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3), MOBILITY_LAND),
        (u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 3), MOBILITY_AMPHIBIOUS),
        (u(3, SIDE_PLAYER, KIND_TANK, 3, 3), MOBILITY_LAND),
    ];
    assert!(b.reinforce_loaded_team(&members, Some(2), |b, i| {
        let id = members[i].0.id;
        let size = if i == 1 { 2 } else { 1 };
        assert!(b.configure_lift(id, u8::from(i == 2), 1, size));
        assert!(b.configure_abilities(
            id,
            super::super::UnitAbilityBind {
                purchase: id,
                ..Default::default()
            }
        ));
    }));
    assert_eq!(b.cargo_count(3), 2);
    assert_eq!(b.transport_occupied_size(3), 3);
    assert_eq!(b.script_transport_vacancies(3), 0);
    assert!(b.reinforce(u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 4)));
    assert!(b.configure_lift(4, 0, 1, 1));
    assert!(!b.board(&[(4, 1)], 3, 1, 1));
    assert!(b.script_load(SIDE_PLAYER, &[3, 4], false));
    assert!(!b.is_carried(4));
    assert!(b.script_unload(SIDE_PLAYER, &[3]));
    assert_eq!(b.script_transport_vacancies(3), 1);
    assert!(!b.board(&[(2, 2)], 3, 5, 1));
    for id in [1, 2] {
        let ui = b.index_of(id).unwrap();
        assert_eq!(b.abilities.rows[ui].purchase, id);
    }
}
