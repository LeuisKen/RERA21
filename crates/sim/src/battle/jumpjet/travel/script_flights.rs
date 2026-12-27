use super::super::tests::craft;
use super::*;
use crate::battle::{CampaignEvent, KIND_TANK, SIDE_PLAYER, Unit};
use alloc::{vec, vec::Vec};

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
fn only_a_script_flight_ends_outside_the_playable_mask() {
    let mut b = airframe();
    let mask = (0..28 * 24).map(|i| i % 28 < 14).collect();
    assert!(b.set_playable(mask));
    assert_eq!(b.order_move(&[1], 18, 10, false), 0);
    b.script_move(SIDE_PLAYER, &[1], 18, 10);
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
    // The way back needs no permission.
    assert_eq!(b.order_move(&[1], 12, 10, false), 1);
    for _ in 0..300 {
        b.tick();
    }
    assert_eq!((b.units[0].x, b.units[0].y), (12, 10));
    assert_eq!(b.air_height(1), 0);
}

/// A force move takes the authority over from a script. It flies the same
/// line as a plain move.
#[test]
fn script_flight_force_move_takes_over_in_both_modes() {
    use crate::battle::{KIND_BASE, MoveSource, SIDE_ENEMY};

    let field = |campaign: bool| {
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
        b
    };
    for campaign in [false, true] {
        let (mut b, mut plain) = (field(campaign), field(campaign));
        if campaign {
            b.script_move(SIDE_PLAYER, &[1], 18, 10);
            assert_eq!(b.agents[0].outside_source, MoveSource::Script);
        }
        // Input validation rejects a target outside the playable mask.
        // Rejection must preserve an existing script order. A legal
        // player order, on the other hand, must replace its authority.
        assert_eq!(b.order_force_move(&[1], 18, 10, false), 0);
        assert_eq!(b.agents[0].path_outside, campaign);
        assert_eq!(b.order_force_move(&[1], 17, 7, false), 1);
        assert_eq!(b.agents[0].outside_source, MoveSource::Player);
        assert_eq!(plain.order_move(&[1], 17, 7, false), 1);
        for _ in 0..300 {
            b.tick();
            plain.tick();
            assert_eq!(b.surface_position(1), plain.surface_position(1));
            assert_eq!(b.air_height(1), plain.air_height(1));
        }
        assert_eq!((b.units[0].x, b.units[0].y), (17, 7));
        assert!(!b.agents[0].path_outside);
    }
}

/// Craft that never land: an airship, a Siege Chopper and a Rocketeer.
const HOVERING: [(u8, bool); 3] = [(KIND_TANK, true), (KIND_TANK, false), (KIND_INFANTRY, true)];

fn fleet((kind, balloon_hover): (u8, bool), cells: &[(i32, i32)]) -> Battle {
    let units = (1..)
        .zip(cells)
        .map(|(id, &(x, y))| Unit {
            id,
            side: SIDE_PLAYER,
            kind,
            hp: 100,
            x,
            y,
        })
        .collect();
    let mut b = Battle::new(28, 24, units, vec![false; 28 * 24]);
    b.set_campaign(true);
    b.seed_scenario(5);
    for id in 1..=cells.len() as u32 {
        assert!(b.configure_motion(id, 100));
        assert!(b.configure_body_turn(id, 180));
        assert!(b.seed_body_yaw(id, 64));
        assert!(b.configure_jumpjet(
            id,
            JumpjetProfile {
                balloon_hover,
                deploy_to_land: !balloon_hover,
                ..craft()
            }
        ));
    }
    b
}

fn play_area(b: &mut Battle, open: impl Fn(i32, i32) -> bool) {
    let mask = (0..24 * 28).map(|i| open(i % 28, i / 28)).collect();
    assert!(b.set_playable(mask));
}

fn run(b: &mut Battle, ticks: u32) {
    for _ in 0..ticks {
        b.tick();
    }
}

#[test]
fn hovering_craft_fly_the_line_of_a_player_order_for_a_script() {
    for craft in HOVERING {
        let mut direct = fleet(craft, &[(5, 15)]);
        let mut scripted = fleet(craft, &[(5, 15)]);
        assert_eq!(direct.order_move(&[1], 21, 9, false), 1);
        scripted.script_move(SIDE_PLAYER, &[1], 21, 9);
        for _ in 0..400 {
            direct.tick();
            scripted.tick();
            let (at, _) = scripted.surface_position(1).unwrap();
            assert_eq!(direct.surface_position(1).unwrap().0, at);
            assert_eq!(direct.air_height(1), scripted.air_height(1));
            // Stay within one cell of the line between both ends.
            let (dx, dy) = (at[0] - 5 * CELL, at[1] - 15 * CELL);
            assert!((dx * 6 + dy * 16).abs() < CELL * 17, "{craft:?} {at:?}");
        }
        assert_eq!((scripted.units[0].x, scripted.units[0].y), (21, 9));
        assert!(!scripted.agents[0].path_outside);
    }
}

#[test]
fn hovering_craft_cross_the_edge_of_the_play_area_without_a_detour() {
    // The straight line cuts the closed corner twice as wide as a cell.
    for craft in HOVERING {
        for (from, to) in [((3, 12), (20, 5)), ((20, 5), (3, 12))] {
            let mut open = fleet(craft, &[from]);
            let mut masked = fleet(craft, &[from]);
            play_area(&mut masked, |x, y| x >= 8 && !(x < 14 && y > 7));
            open.script_move(SIDE_PLAYER, &[1], to.0, to.1);
            masked.script_move(SIDE_PLAYER, &[1], to.0, to.1);
            for _ in 0..400 {
                open.tick();
                masked.tick();
                assert_eq!(open.surface_position(1), masked.surface_position(1));
            }
            assert_eq!((masked.units[0].x, masked.units[0].y), to);
        }
    }
}

/// Reinforcements lift off by themselves. The order of their script follows.
#[test]
fn a_rocketeer_does_not_jump_when_its_order_follows_the_lift_off() {
    let mut b = fleet((KIND_INFANTRY, true), &[(12, 12)]);
    let mut last = None;
    for tick in 0..120 {
        if tick == 3 {
            b.script_move(SIDE_PLAYER, &[1], 20, 9);
        }
        b.tick();
        if b.air_height(1) == 0 {
            continue;
        }
        let (at, _) = b.surface_position(1).unwrap();
        let old = last.replace(at).unwrap_or(at);
        let step = (at[0] - old[0]).pow(2) + (at[1] - old[1]).pow(2);
        assert!(step <= 31 * 31, "{tick} {old:?} {at:?}");
    }
}

#[test]
fn craft_that_share_a_waypoint_end_in_separate_cells() {
    for craft in HOVERING {
        let mut b = fleet(craft, &[(4, 10), (4, 11), (4, 12), (4, 13)]);
        b.script_move(SIDE_PLAYER, &[1, 2, 3, 4], 18, 12);
        run(&mut b, 600);
        let mut cells: Vec<_> = b.units.iter().map(|u| (u.x, u.y)).collect();
        assert!(cells.contains(&(18, 12)));
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), 4, "{craft:?}");
        for i in 0..4 {
            assert_eq!(b.agents[i].order, Order::Idle);
            assert!(b.script_move_settled(i as u32 + 1));
        }
    }
}

#[test]
fn a_team_that_stops_in_flight_ends_over_the_cell_below() {
    for craft in HOVERING {
        let mut b = fleet(craft, &[(4, 15)]);
        b.script_move(SIDE_PLAYER, &[1], 22, 9);
        run(&mut b, 110);
        let cell = (b.units[0].x, b.units[0].y);
        assert!(b.agents[0].motion.jet_leg.velocity != 0);
        b.script_stop(SIDE_PLAYER, &[1]);
        run(&mut b, 120);
        assert_eq!(b.agents[0].order, Order::Idle);
        assert_eq!((b.units[0].x, b.units[0].y), cell, "{craft:?}");
        let (at, _) = b.surface_position(1).unwrap();
        let offset = (at[0] - cell.0 * CELL, at[1] - cell.1 * CELL);
        if craft.0 == KIND_TANK {
            assert_eq!(offset, (0, 0));
        } else {
            assert_eq!((offset.0.abs(), offset.1.abs()), (64, 64));
        }
    }
}

#[test]
fn a_team_that_stops_outside_the_play_area_returns_to_it() {
    let mut b = fleet(HOVERING[0], &[(12, 10)]);
    play_area(&mut b, |x, _| x < 16);
    b.script_move(SIDE_PLAYER, &[1], 24, 10);
    while b.units[0].x < 19 {
        b.tick();
    }
    b.script_stop(SIDE_PLAYER, &[1]);
    run(&mut b, 200);
    // Every cell of the first ring that touches the play area is as near.
    assert_eq!(b.units[0].x, 15);
    assert!((6..=14).contains(&b.units[0].y));
    assert_eq!(b.agents[0].order, Order::Idle);
    assert!(!b.agents[0].path_outside);
}

#[test]
fn only_craft_that_never_land_arrive_at_a_waypoint_in_flight() {
    const STRAY: u32 = 2 * CELL as u32;
    for craft in HOVERING {
        let mut b = fleet(craft, &[(4, 12)]);
        b.script_move(SIDE_PLAYER, &[1], 22, 12);
        // On the ground the plain stray distance applies.
        assert_eq!(b.script_arrived(1, (5, 12), STRAY), craft.1);
        assert!(!b.script_arrived(1, (6, 12), STRAY));
        let mut arrived = false;
        for _ in 0..400 {
            b.tick();
            let (at, _) = b.surface_position(1).unwrap();
            let (dx, dy) = (at[0] - 22 * CELL, at[1] - 12 * CELL);
            // Twice the stray distance is 1,024 leptons, 500 of them height.
            let near = dx * dx + dy * dy < 1_024 * 1_024 - 500 * 500 - 2_000;
            let end = b.script_arrived(1, (22, 12), STRAY);
            assert!(craft.1 || end == b.script_move_settled(1));
            if end != near {
                let edge = (dx * dx + dy * dy - (1_024 * 1_024 - 500 * 500)).abs();
                assert!(!craft.1 || edge < 4_000, "{craft:?} {dx} {dy}");
            }
            arrived |= near && !b.script_move_settled(1);
        }
        assert!(arrived);
        assert!(b.script_arrived(1, (22, 12), STRAY));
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
