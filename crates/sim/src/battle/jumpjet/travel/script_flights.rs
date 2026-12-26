use super::super::tests::craft;
use super::*;
use crate::battle::{CampaignEvent, KIND_TANK, SIDE_PLAYER, Unit};
use alloc::vec;

fn airframe() -> Battle {
    let mut b = Battle::new(
        28,
        24,
        vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
            hp: 100,
            x: 12,
            y: 10,
        }],
        vec![false; 28 * 24],
    );
    b.set_campaign(true);
    assert!(b.configure_motion(1, 100));
    assert!(b.configure_jumpjet(1, craft()));
    assert!(b.configure_body_turn(1, 180));
    assert!(b.seed_body_yaw(1, 64));
    b
}

#[test]
fn script_flight_same_path_inside_playable_area() {
    let mut direct = airframe();
    let mut scripted = airframe();
    direct.move_to(&[1], 20, 7);
    scripted.script_move(SIDE_PLAYER, &[1], 20, 7);
    for _ in 0..300 {
        direct.tick();
        scripted.tick();
        assert_eq!(
            (direct.units[0].x, direct.units[0].y),
            (scripted.units[0].x, scripted.units[0].y)
        );
        assert_eq!(direct.air_height(1), scripted.air_height(1));
        assert_eq!(direct.body_yaw32(1), scripted.body_yaw32(1));
        assert_eq!(direct.drive_offsets_256(1), scripted.drive_offsets_256(1));
        if scripted.script_move_settled(1) {
            break;
        }
    }
    assert_eq!(
        scripted.campaign_events(),
        &[CampaignEvent::Touchdown { id: 1, x: 20, y: 7 }]
    );
    assert!(!scripted.agents[0].path_outside);
}

#[test]
fn script_flight_mask_permission_is_limited_to_active_move() {
    let mut b = airframe();
    let mut playable = vec![true; 28 * 24];
    for y in 0..24 {
        for x in 14..28 {
            playable[y * 28 + x] = false;
        }
    }
    assert!(b.set_playable(playable));
    let mut voids = vec![false; 28 * 24];
    voids[10 * 28 + 25] = true;
    b.set_surfaces(vec![], voids);
    assert!(!b.rotor_cell_open(0, 18, 10));
    b.script_move(SIDE_PLAYER, &[1], 18, 10);
    assert!(b.rotor_cell_open(0, 18, 10));
    assert!(!b.rotor_cell_open(0, 25, 10));
    assert!(!b.rotor_cell_open(0, 28, 10));
    for _ in 0..300 {
        b.tick();
        if b.script_move_settled(1) {
            break;
        }
    }
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Touchdown {
            id: 1,
            x: 18,
            y: 10
        }]
    );
    assert!(!b.agents[0].path_outside);
    assert!(!b.rotor_cell_open(0, 18, 10));
    b.script_move(SIDE_PLAYER, &[1], 12, 10);
    assert!(b.rotor_cell_open(0, 16, 10));
    b.stop(&[1]);
    assert!(!b.rotor_cell_open(0, 16, 10));
}

#[test]
fn script_flight_force_move_keeps_its_own_path_in_both_modes() {
    use crate::battle::{KIND_BASE, SIDE_ENEMY};

    for campaign in [false, true] {
        let mut b = airframe();
        assert!(b.reinforce_exact(
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                kind: KIND_BASE,
                hp: 100,
                x: 1,
                y: 1,
            },
            MOBILITY_LAND
        ));
        b.set_campaign(campaign);
        assert!(b.winner().is_none());
        let mut playable = vec![true; 28 * 24];
        playable[10 * 28 + 18] = false;
        assert!(b.set_playable(playable));
        if campaign {
            b.script_move(SIDE_PLAYER, &[1], 18, 10);
            assert!(b.script_rotor_move(0));
            assert!(b.rotor_cell_open(0, 18, 10));
        }
        // Input validation rejects a target outside the playable mask.
        // Rejection must preserve an existing script order. A legal
        // player order, on the other hand, must replace its authority.
        assert_eq!(b.order_force_move(&[1], 18, 10, false), 0);
        assert_eq!(b.script_rotor_move(0), campaign);
        assert_eq!(b.order_force_move(&[1], 17, 10, false), 1);
        assert!(b.rotor_cell_open(0, 17, 10));
        assert!(b.agents[0].path_outside);
        assert!(!b.script_rotor_move(0));
        assert!(!b.rotor_cell_open(0, 18, 10));
        assert!(!b.prepare_rotor_turn(0, craft()));
        assert!(b.agents[0].motion.jet_leg.turn.is_none());
        if campaign {
            b.script_move(SIDE_PLAYER, &[1], 18, 10);
            assert!(b.script_rotor_move(0));
        }
    }
}

fn loaded_members(carrier: u32) -> [(Unit, u8); 3] {
    [1, 2, 3].map(|id| {
        let (kind, mode) = if id == carrier {
            (KIND_TANK, MOBILITY_FLY)
        } else {
            (KIND_INFANTRY, MOBILITY_LAND)
        };
        (
            Unit {
                id,
                side: SIDE_PLAYER,
                kind,
                hp: 100,
                x: 12,
                y: 10,
            },
            mode,
        )
    })
}

fn spawn_loaded(b: &mut Battle, carrier: u32) {
    let members = loaded_members(carrier);
    let mut bound = [false; 3];
    assert!(b.reinforce_loaded_flight(&members, |b, i| {
        assert!(!bound[i]);
        bound[i] = true;
        let id = members[i].0.id;
        if id == carrier {
            assert!(b.configure_motion(id, 100));
            assert!(b.configure_jumpjet(id, craft()));
            assert!(b.configure_body_turn(id, 180));
            assert!(b.seed_body_yaw(id, 64));
            assert!(b.configure_lift(id, 2, 1, 3));
        } else {
            assert!(b.configure_lift(id, 0, 0, 1));
            assert!(b.spawn_cell_open(12, 10, MOBILITY_LAND));
        }
    }));
    assert_eq!(bound, [true; 3]);
}

#[test]
fn script_flight_preloaded_order_does_not_change_initial_occupancy_or_climb() {
    for carrier in [1, 2, 3] {
        let mut b = Battle::new(28, 24, vec![], vec![false; 28 * 24]);
        b.set_campaign(true);
        spawn_loaded(&mut b, carrier);
        assert_eq!(b.units.len(), 1);
        assert_eq!(b.units[0].id, carrier);
        assert_eq!(b.cargo_count(carrier), 2);
        for id in 1..=3 {
            assert_eq!(b.is_carried(id), id != carrier);
        }
        assert!(b.campaign_events().is_empty());
        assert!(!b.spawn_cell_open(12, 10, MOBILITY_LAND));
        assert!(b.spawn_cell_open(12, 10, MOBILITY_FLY));
        assert_eq!(b.air_height(carrier), 0);
        b.script_move(SIDE_PLAYER, &[1, 2, 3], 20, 7);
        b.tick();
        assert_eq!(b.air_height(carrier), 0);
        b.tick();
        assert_eq!(b.air_height(carrier), craft().climb);
        assert!(b.campaign_events().is_empty());
        for _ in 0..300 {
            b.tick();
            if b.script_move_settled(carrier) {
                break;
            }
        }
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Touchdown {
                id: carrier,
                x: 20,
                y: 7
            }]
        );
        assert_eq!(b.cargo_count(carrier), 2);
    }
}

#[test]
fn script_flight_preloaded_respects_blocked_ground() {
    let mut b = Battle::new(28, 24, vec![], vec![false; 28 * 24]);
    b.set_campaign(true);
    let mut water = vec![false; 28 * 24];
    water[10 * 28 + 12] = true;
    b.set_surfaces(water, vec![]);
    let members = loaded_members(3);
    assert!(b.reinforce_loaded_flight(&members, |b, i| {
        if i == 2 {
            assert!(b.configure_jumpjet(3, craft()));
            assert!(b.configure_lift(3, 2, 1, 3));
        } else {
            assert!(b.configure_lift(members[i].0.id, 0, 0, 1));
        }
    }));
    assert_eq!(b.air_height(3), craft().height);
    assert_eq!(b.cargo_count(3), 2);
    assert!(b.campaign_events().is_empty());
    assert!(!b.spawn_cell_open(12, 10, MOBILITY_FLY));
}

#[test]
fn script_flight_preloaded_invalid_spawn_has_no_partial_members() {
    let mut b = Battle::new(28, 24, vec![], vec![false; 28 * 24]);
    let members = loaded_members(3);
    assert!(!b.reinforce_loaded_flight(&members, |_, _| panic!("non-campaign")));
    b.set_campaign(true);
    let mut duplicate = members;
    duplicate[1].0.id = duplicate[0].0.id;
    assert!(!b.reinforce_loaded_flight(&duplicate, |_, _| panic!("duplicate")));
    b.set_surfaces(vec![], vec![true; 28 * 24]);
    assert!(!b.reinforce_loaded_flight(&members, |_, _| panic!("no spawn cell")));
    assert!(b.units.is_empty());
    assert_eq!(b.cargo_count(3), 0);
    assert!(b.campaign_events().is_empty());
}
