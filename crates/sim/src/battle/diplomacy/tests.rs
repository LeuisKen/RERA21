use super::super::{
    KIND_INFANTRY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, default_hp,
};
use super::*;
use alloc::vec;
use alloc::vec::Vec;

fn u(id: u32, side: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        x,
        y,
        hp: default_hp(KIND_INFANTRY),
        kind: KIND_INFANTRY,
    }
}

fn open(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w * h) as usize]
}

#[test]
fn mission_house_follows_current_controller_and_same_side_reassignment() {
    let mut b = Battle::new(
        3,
        1,
        vec![u(1, SIDE_NEUTRAL, 0, 0), u(2, SIDE_NEUTRAL, 1, 0)],
        open(3, 1),
    );
    assert_eq!(b.mission_house(1), None);
    b.set_campaign(true);
    b.configure_mission_houses(Some(4), []);
    b.assign_mission_house(1, 5);
    b.assign_mission_house(2, 7);
    assert_eq!((b.mission_house(1), b.mission_house(2)), (Some(5), Some(7)));
    b.units[0].side = SIDE_PLAYER;
    assert_eq!(b.mission_house(1), Some(4));
    b.units[0].side = SIDE_ENEMY;
    assert_eq!(b.mission_house(1), None);
    b.assign_mission_house(1, 9);
    assert_eq!(b.mission_house(1), Some(9));
    b.assign_mission_house(1, 10);
    assert_eq!(b.mission_house(1), Some(10));
    assert_eq!(b.mission_house(2), Some(7));
}

#[test]
fn computer_control_follows_the_current_seat_or_mission_house() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, 0, 0),
            u(2, SIDE_ENEMY, 1, 0),
            u(3, 4, 2, 0),
            u(4, SIDE_NEUTRAL, 3, 0),
        ],
        open(4, 1),
    );
    assert!(b.set_skirmish_seats([(0, 1, false), (1, 2, false), (4, 1, true)]));
    assert!(!b.computer_controlled(0));
    assert!(!b.computer_controlled(1));
    assert!(b.computer_controlled(2));
    assert!(!b.computer_controlled(3));
    b.units[2].side = SIDE_ENEMY;
    assert!(!b.computer_controlled(2));
    b.units[2].side = 4;
    b.mark_skirmish_eliminated(4);
    assert!(!b.computer_controlled(2));

    let mut b = Battle::new(
        2,
        1,
        vec![u(1, SIDE_ENEMY, 0, 0), u(2, SIDE_NEUTRAL, 1, 0)],
        open(2, 1),
    );
    b.set_campaign(true);
    b.configure_mission_houses(Some(5), []);
    b.assign_mission_house(1, 5);
    assert!(!b.computer_controlled(0));
    b.assign_mission_house(1, 8);
    assert!(b.computer_controlled(0));
    b.units[0].side = SIDE_PLAYER;
    assert!(!b.computer_controlled(0));
    b.assign_mission_house(2, 8);
    assert!(!b.computer_controlled(1));
}

#[test]
fn three_way_hostility_and_allies() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, 0, 0),
            u(2, SIDE_ENEMY, 2, 0),
            u(3, 4, 4, 0),
        ],
        open(8, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
    assert!(b.skirmish_configured());
    assert!(b.hostile(0, 1) && b.hostile(0, 4) && b.hostile(1, 4));
    assert!(!b.allied(0, 1) && !b.allied(1, 4));
    assert!(!b.hostile(0, 0));
    assert!(b.allied(4, 4));
}

#[test]
fn side_four_alone_does_not_premature_win() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 3, 0)],
        open(4, 1),
    );
    // Legacy tables would treat missing side-1 as an instant player win.
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
    assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
    assert_eq!(b.winner(), None);
    assert!(b.hostile(0, 4));
}

#[test]
fn allies_reject_player_attack() {
    let mut b = Battle::new(
        6,
        1,
        vec![
            u(1, SIDE_PLAYER, 0, 0),
            u(2, SIDE_ENEMY, 2, 0),
            u(3, 4, 4, 0),
        ],
        open(6, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
    assert!(b.allied(0, 1));
    assert!(!b.hostile(0, 1));
    assert!(b.hostile(0, 4));
    b.attack(&[1], 2);
    assert!(
        b.order_idle(1),
        "same-team ally is not a legal attack target"
    );
    b.attack(&[1], 3);
    assert!(!b.order_idle(1), "hostile side 4 accepts attack");
}

#[test]
fn empty_seat_skip_and_illegal_inputs() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 2, 0)],
        open(4, 1),
    );
    // Skip unused computer seat 1.
    assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
    assert!(b.is_combatant(0) && b.is_combatant(4));
    assert!(!b.is_combatant(1));

    let mut bad = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
        open(4, 1),
    );
    assert!(!bad.set_skirmish_teams(&[(0, 0)])); // no enemy
    assert!(!bad.skirmish_configured());
    assert!(!bad.set_skirmish_teams(&[(1, 0), (4, 0)])); // missing player
    assert!(!bad.set_skirmish_teams(&[(0, 0), (0, 1), (1, 0)])); // duplicate 0
    assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0), (1, 2)])); // duplicate side
    assert!(!bad.set_skirmish_teams(&[(0, 0), (3, 0)])); // neutral seat
    assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0), (200, 0)])); // side too high
    let extra = rera21_profiles::seats::SIDE_MAX;
    assert!(!bad.set_skirmish_seats([(0, 0, false), (1, 0, true), (extra, 0, true)]));
    assert!(!bad.skirmish_configured());
    // Coverage: side-1 unit present but seats omit it.
    assert!(!bad.set_skirmish_teams(&[(0, 0), (4, 0)]));
    bad.set_campaign(true);
    assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0)]));
    bad.set_campaign(false);
    assert!(bad.set_skirmish_teams(&[(0, 0), (1, 0)]));
    bad.tick();
    assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0)])); // tick != 0
}

#[test]
fn same_team_win_loss_and_ai_move_for() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, 0, 0),
            u(2, SIDE_ENEMY, 1, 0),
            u(3, 4, 6, 0),
        ],
        open(8, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 2), (1, 2), (4, 0)]));
    assert_eq!(b.winner(), None);
    // Wipe only the hostile owner; player-team ally keeps the match alive for 0.
    let ti = b.index_of(3).unwrap();
    b.units[ti].hp = 0;
    b.refresh_winner();
    assert_eq!(b.winner(), Some(SIDE_PLAYER));

    let mut loss = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, 0, 0),
            u(2, SIDE_ENEMY, 1, 0),
            u(3, 4, 6, 0),
        ],
        open(8, 1),
    );
    assert!(loss.set_skirmish_teams(&[(0, 2), (1, 2), (4, 0)]));
    let p = loss.index_of(1).unwrap();
    let a = loss.index_of(2).unwrap();
    loss.units[p].hp = 0;
    loss.units[a].hp = 0;
    loss.refresh_winner();
    assert_eq!(loss.winner(), Some(SIDE_ENEMY));

    let mut move_b = Battle::new(
        6,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(4, 4, 4, 0)],
        open(6, 1),
    );
    assert!(move_b.set_skirmish_teams(&[(0, 0), (4, 0)]));
    move_b.ai_move(&[4], 1, 0); // wrapper still filters SIDE_ENEMY only
    assert_eq!(move_b.units().iter().find(|x| x.id == 4).unwrap().x, 4);
    move_b.ai_move_for(4, &[4], 1, 0);
    for _ in 0..20 {
        move_b.tick();
    }
    assert!(move_b.units().iter().find(|x| x.id == 4).unwrap().x < 4);
}

#[test]
fn legacy_unconfigured_rules_unchanged() {
    let b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
        open(4, 1),
    );
    assert!(!b.skirmish_configured());
    assert!(b.hostile(0, 1) && !b.hostile(0, 4));
    assert!(b.allied(0, 2) && !b.allied(0, 1));
    assert!(b.is_combatant(0) && b.is_combatant(1));
    assert!(!b.is_combatant(4));
}

#[test]
fn rejects_reserved_sides_and_team_above_four() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
        open(4, 1),
    );
    assert!(!b.set_skirmish_teams(&[(0, 0), (SIDE_ALLY, 0)]));
    assert!(!b.set_skirmish_teams(&[(0, 0), (SIDE_NEUTRAL, 0)]));
    assert!(!b.set_skirmish_teams(&[(0, 0), (1, 5)]));
    assert!(!b.skirmish_configured());
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 4)]));
    assert!(b.skirmish_configured());
}

#[test]
fn rejects_all_same_team_with_no_hostile() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 2, 0)],
        open(4, 1),
    );
    assert!(!b.set_skirmish_teams(&[(0, 1), (4, 1)]));
    assert!(!b.skirmish_configured());
    // Independent teams (0) still count as mutual hostiles.
    assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
}

#[test]
fn ai_move_for_rejects_player_side() {
    let mut b = Battle::new(
        6,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(4, 4, 4, 0)],
        open(6, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
    b.ai_move_for(SIDE_PLAYER, &[1], 2, 0);
    assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 0);
    // Unregistered side stays put as well.
    b.ai_move_for(1, &[4], 1, 0);
    assert_eq!(b.units().iter().find(|x| x.id == 4).unwrap().x, 4);
}

#[test]
fn extra_seat_local_auto_attack() {
    let mut b = Battle::new(
        8,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 2, 0)],
        open(8, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
    b.set_base_ai(true);
    b.tick();
    assert!(matches!(
        b.agents[b.index_of(2).unwrap()].order,
        Order::Guard { target: 1 }
    ));
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Guard { target: 2 }
    ));
}

#[test]
fn eliminated_mark_keeps_seats_and_clears_on_reconfig() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
        open(4, 1),
    );
    assert!(!b.skirmish_eliminated(SIDE_ENEMY));
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    b.mark_skirmish_eliminated(SIDE_ENEMY);
    assert!(b.skirmish_eliminated(SIDE_ENEMY));
    assert!(b.is_combatant(SIDE_ENEMY));
    assert!(b.hostile(SIDE_PLAYER, SIDE_ENEMY));
    // Fresh config zeroes the eliminated table; combatant rows rebuild from seats.
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    assert!(!b.skirmish_eliminated(SIDE_ENEMY));
    assert!(b.is_combatant(SIDE_ENEMY));
}

#[test]
fn campaign_make_ally_and_enemy_overlay() {
    let mut b = Battle::new(
        6,
        1,
        vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 3, 0)],
        open(6, 1),
    );
    b.set_campaign(true);
    assert!(b.hostile(SIDE_PLAYER, SIDE_ENEMY));
    assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, true));
    assert!(b.allied(SIDE_PLAYER, SIDE_ENEMY));
    assert!(!b.hostile(SIDE_PLAYER, SIDE_ENEMY));
    assert!(b.campaign_anger(SIDE_PLAYER).is_none());
    assert!(b.set_campaign_alliance(SIDE_PLAYER, SIDE_ENEMY, false));
    assert!(!b.allied(SIDE_PLAYER, SIDE_ENEMY));
    assert!(b.hostile(SIDE_PLAYER, SIDE_ENEMY));
    assert_eq!(b.campaign_anger(SIDE_PLAYER), Some(SIDE_ENEMY));
}

#[test]
fn preferred_target_and_cell_and_anger_rank() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            Unit {
                id: 1,
                side: SIDE_ENEMY,
                x: 0,
                y: 0,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: default_hp(KIND_BASE),
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
        ],
        open(8, 1),
    );
    b.set_campaign(true);
    b.set_preferred_target(SIDE_ENEMY, PREFERRED_BUILDING);
    assert_eq!(b.preferred_target(SIDE_ENEMY), PREFERRED_BUILDING);
    b.set_preferred_target_cell(SIDE_ENEMY, Some((4, 5)));
    assert_eq!(b.preferred_target_cell(SIDE_ENEMY), Some((4, 5)));
    // Base center must not collapse into preferred cell.
    b.set_base_center_cell(SIDE_ENEMY, Some((7, 8)));
    assert_eq!(b.base_center_cell(SIDE_ENEMY), Some((7, 8)));
    assert_eq!(b.preferred_target_cell(SIDE_ENEMY), Some((4, 5)));
    b.set_preferred_target_cell(SIDE_ENEMY, None);
    assert!(b.preferred_target_cell(SIDE_ENEMY).is_none());
    assert_eq!(
        b.base_center_cell(SIDE_ENEMY),
        Some((7, 8)),
        "clearing preferred must leave base center"
    );
    // Building filter picks id 2 over nearer infantry 3.
    assert_eq!(b.nearest_hostile_living(SIDE_ENEMY, 0, 0, None), Some(2));
    b.set_preferred_target(SIDE_ENEMY, PREFERRED_ANYTHING);
    b.set_campaign_anger(SIDE_ENEMY, Some(SIDE_PLAYER));
    assert_eq!(b.nearest_hostile_living(SIDE_ENEMY, 0, 0, None), Some(3));
}

#[test]
fn skirmish_transfer_moves_on_map_units() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, 0, 0),
            u(2, SIDE_ENEMY, 2, 0),
            u(3, 4, 4, 0),
        ],
        open(8, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
    assert_eq!(b.skirmish_transfer_assets(SIDE_ENEMY, SIDE_PLAYER), 1);
    assert_eq!(b.units()[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    assert_eq!(b.units()[b.index_of(3).unwrap()].side, 4);
    // Campaign / ended / same-side are no-ops.
    assert_eq!(b.skirmish_transfer_assets(SIDE_PLAYER, SIDE_PLAYER), 0);
    b.set_campaign(true);
    assert_eq!(b.skirmish_transfer_assets(SIDE_PLAYER, 4), 0);
}

#[test]
fn building_transfers_refresh_both_house_grids_without_touching_other_seats() {
    for to in [SIDE_ENEMY, SIDE_ALLY] {
        let site = |id, side, x| Unit {
            kind: KIND_BASE,
            hp: default_hp(KIND_BASE),
            ..u(id, side, x, 1)
        };
        let mut b = Battle::new(
            16,
            4,
            vec![
                site(1, SIDE_ENEMY, 1),
                site(2, SIDE_ENEMY, 4),
                site(3, to, 7),
                site(4, to, 10),
                site(5, to, 13),
            ],
            open(16, 4),
        );
        b.set_campaign(true);
        b.configure_mission_houses(None, []);
        b.assign_mission_house(1, 6);
        b.assign_mission_house(2, 6);
        b.assign_mission_house(3, 7);
        b.assign_mission_house(4, 8);
        for i in 0..5 {
            b.visit_grid_site(i);
        }
        b.begin_grid_visits();
        let rated = b.units[0].hp;
        // Damage after a visit stays pending unless this house changes owners.
        for unit in &mut b.units[1..5] {
            unit.hp -= 1;
        }
        b.assign_mission_house(1, 6);
        assert_eq!(b.grid_health(1), rated);
        b.transfer_owner(0, to, Some((7, to)));
        assert_eq!(b.mission_house(1), Some(7));
        assert_eq!(b.grid_health(1), rated - 1);
        assert_eq!(b.grid_health(2), rated - 1);
        assert_eq!(b.grid_health(3), rated);
        assert_eq!(b.grid_health(4), rated);
    }
}
