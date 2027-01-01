use super::*;
use crate::battle::{KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};
use alloc::vec;

fn roster(count: u32, kind: u8) -> Battle {
    let mut units: Vec<_> = (1..=count)
        .map(|id| Unit {
            id,
            side: SIDE_PLAYER,
            x: ((id - 1) % 32) as i32,
            y: ((id - 1) / 32) as i32,
            hp: default_hp(kind),
            kind,
        })
        .collect();
    units.push(Unit {
        id: count + 1,
        side: SIDE_ENEMY,
        x: 95,
        y: 95,
        hp: default_hp(KIND_INFANTRY),
        kind: KIND_INFANTRY,
    });
    Battle::new(96, 96, units, vec![false; 96 * 96])
}

#[test]
fn worker_move_excludes_other_orders_and_only_finishes_a_known_drive() {
    let mut b = roster(1, KIND_TANK);
    b.set_worker(1, true);
    b.move_to(&[1], 7, 4);
    assert!(b.worker_move_active(1, false));
    b.agents[0].maneuver = Maneuver::Advance { x: 7, y: 4 };
    assert!(!b.worker_move_active(1, true));
    b.agents[0].maneuver = Maneuver::None;
    b.agents[0].order = Order::Attack { target: 2 };
    assert!(!b.worker_move_active(1, true));
    b.agents[0].order = Order::Idle;
    b.agents[0].move_cooldown = 1;
    b.agents[0].motion.stride = 4;
    assert!(!b.worker_move_active(1, false));
    assert!(b.worker_move_active(1, true));
    b.agents[0].move_cooldown = 0;
    assert!(!b.worker_move_active(1, true));
}

fn destinations(b: &Battle, count: u32) -> Vec<(i32, i32)> {
    (1..=count)
        .map(|id| match b.agents[b.index_of(id).unwrap()].order {
            Order::Move { x, y } => (x, y),
            other => panic!("unit {id} did not move: {other:?}"),
        })
        .collect()
}

#[test]
fn occupancy_and_orders_cross_the_sixteen_bit_boundary() {
    let count = 65_537u32;
    let ids: Vec<u32> = (1..=count).collect();
    let mut units: Vec<_> = ids
        .iter()
        .map(|&id| Unit {
            id,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
            hp: default_hp(KIND_TANK),
            x: ((id - 1) % 512) as i32,
            y: ((id - 1) / 512) as i32,
        })
        .collect();
    units.push(Unit {
        id: count + 1,
        side: SIDE_ENEMY,
        kind: KIND_TANK,
        x: 511,
        y: 319,
        hp: default_hp(KIND_TANK),
    });
    let mut b = Battle::new(512, 320, units, vec![false; 512 * 320]);
    assert_eq!(b.order_move(&ids, 255, 229, false), count);
    for id in [1, 65_535, 65_536, 65_537] {
        let i = (id - 1) as usize;
        assert_eq!(b.occ[i], id);
        assert!(matches!(b.agents[i].order, Order::Move { .. }));
    }
    assert!(b.set_mobility(count, crate::battle::MOBILITY_FLY));
    b.ensure_occupancy();
    assert_eq!(b.occ[count as usize - 1], 0);
    assert_eq!(b.air_occ[&(count as usize - 1)], count);
}

#[test]
fn full_selection_uses_one_formation_after_filtering() {
    for count in [129, 182, 512] {
        let mut b = roster(count, KIND_TANK);
        let mut ids = vec![count + 1, u32::MAX, count, count];
        ids.extend((1..=count).rev());
        assert_eq!(b.order_move(&ids, 60, 60, false), count);
        let mut cells = destinations(&b, count);
        assert_eq!(cells[0], (60, 60));
        assert!(b.unit_order_idle(count + 1));
        assert_eq!(b.order_attack_move(&ids, 60, 60, false), count);
        assert_eq!(destinations(&b, count), cells);
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), count as usize);
        assert_eq!(b.order_attack(&ids, count + 1, false), count);
        for id in 1..=count {
            assert_eq!(
                b.agents[b.index_of(id).unwrap()].order,
                Order::Attack { target: count + 1 }
            );
        }
        assert_eq!(b.order_stop(&ids), count);
        assert!((1..=count).all(|id| b.unit_order_idle(id)));
    }
}

#[test]
fn attack_only_interrupts_units_able_to_engage() {
    let mut b = roster(182, KIND_TANK);
    let ids: Vec<_> = (1..=182).collect();
    b.agents[127].special.engineer = true;
    assert_eq!(b.order_move(&ids, 55, 60, false), 182);
    assert_eq!(b.order_move(&ids, 64, 65, true), 182);
    let recipients = b.order_attack_now(&ids, 183);
    assert_eq!(recipients.len(), 181);
    assert_eq!(recipients.last(), Some(&182));
    assert!(!recipients.contains(&128));
    assert!(matches!(b.agents[127].order, Order::Move { .. }));
    assert_eq!(b.unit_order_depth(128), 1);
    assert_eq!(b.unit_order_depth(182), 0);
    assert!(b.order_attack_now(&[128], 183).is_empty());
    assert!(b.order_attack_now(&ids, 999).is_empty());
    assert_eq!(b.unit_order_depth(128), 1);
}

#[test]
fn ready_moves_keep_the_formation_and_the_next_waypoint() {
    let ids: Vec<_> = (1..=182).collect();
    let mut b = roster(182, KIND_TANK);
    assert_eq!(b.order_move(&ids, 65, 65, true), 182);
    assert_eq!(b.order_move(&ids, 50, 50, true), 182);
    assert_eq!(b.order_bank.pending_total(), 364);
    b.tick += 1;
    b.tick_order_queues();
    let mut cells = destinations(&b, 182);
    cells.sort_unstable();
    cells.dedup();
    assert_eq!(cells.len(), 182);
    assert!(ids.iter().all(|&id| b.unit_order_depth(id) == 1));
    b.tick += 1;
    b.tick_order_queues();
    assert_eq!(b.order_bank.pending_total(), 182);
    assert_eq!(b.order_move(&ids, 40, 40, false), 182);
    assert_eq!(b.order_bank.pending_total(), 0);
    assert!(b.order_bank.units.is_empty());
}

#[test]
fn separate_queued_commands_with_identical_targets_do_not_merge() {
    let mut b = roster(4, KIND_TANK);
    assert_eq!(b.order_move(&[1, 3], 60, 60, true), 2);
    assert_eq!(b.order_move(&[2, 4], 60, 60, true), 2);
    b.tick += 1;
    b.tick_order_queues();
    let cells = destinations(&b, 4);
    assert_eq!(cells[0], cells[1]);
    assert_eq!(cells[2], cells[3]);
    assert_ne!(cells[0], cells[2]);
}

#[test]
fn deep_queue_drains_in_order_past_byte_depth() {
    let mut b = roster(1, KIND_BASE);
    for i in 0..300 {
        assert_eq!(b.order_move(&[1], i % 64, i / 64 + 1, true), 1);
    }
    assert_eq!(b.unit_order_depth(1), 300);
    b.tick += 1;
    for i in 0..300 {
        b.tick_order_queues();
        assert_eq!(
            b.order_effects(),
            &[OrderEffect::RallyAt {
                building: 1,
                x: i % 64,
                y: i / 64 + 1,
            }]
        );
        b.clear_order_effects();
        b.tick += 1;
    }
    assert_eq!(b.order_bank.pending_total(), 0);
    assert!(b.order_bank.units.is_empty());
}

#[test]
fn cyclic_queue_reuses_legs_and_interrupts_only_the_ordered_member() {
    let mut b = roster(3, KIND_TANK);
    let ring = [(22, 22), (30, 24), (34, 31)];
    assert!(b.order_patrol(&[1, 2, 3], &ring, false));
    assert_eq!(b.order_bank.pending_total(), 9);
    let capacity = b.order_bank.units[&1].capacity();
    let first = b.order_bank.units[&1].front().unwrap().sequence;
    for step in 0..300 {
        // Unit 1 arrives earlier than the others, which have not advanced.
        b.agents[0].order = Order::Idle;
        b.tick_order_queues();
        assert_eq!(destinations(&b, 1)[0], ring[(step + 1) % 3]);
        assert!(matches!(b.agents[0].maneuver, Maneuver::Advance { .. }));
        assert_eq!(b.order_bank.pending_total(), 9);
    }
    assert_eq!(b.order_bank.units[&1].capacity(), capacity);
    assert_eq!(b.order_bank.units[&1].front().unwrap().sequence, first);
    assert_eq!(b.order_stop(&[1]), 1);
    assert_eq!(b.unit_order_depth(1), 0);
    assert_eq!(b.unit_order_depth(2), 3);
    assert_eq!(b.order_move(&[2], 9, 12, false), 1);
    b.units[2].side = SIDE_ENEMY;
    b.tick_order_queues();
    assert_eq!(b.order_bank.pending_total(), 0);
}

#[test]
fn invalid_patrol_cannot_replace_an_existing_order_or_leave_partial_legs() {
    let mut b = roster(1, KIND_TANK);
    assert_eq!(b.order_move(&[1], 14, 12, false), 1);
    let before = destinations(&b, 1);
    let points = [(6, 6), (8, 10), (96, 17)];
    assert!(!b.order_patrol(&[1], &points[..2], false));
    assert!(!b.order_patrol(&[1], &points, false));
    assert_eq!(destinations(&b, 1), before);
    assert_eq!(b.order_bank.pending_total(), 0);
}

#[test]
fn lost_ownership_releases_pending_orders() {
    let mut b = roster(3, KIND_TANK);
    assert_eq!(b.order_guard(&[1, 2, 3], true), 3);
    assert_eq!(b.order_guard(&[1, 2, 2, 4], true), 2);
    b.cancel_unit_orders(&[2, 2]);
    assert_eq!(b.order_bank.pending_total(), 3);
    b.units[0].side = SIDE_ENEMY;
    b.units[2].hp = 0;
    b.tick_order_queues();
    assert_eq!(b.order_bank.pending_total(), 0);
}

#[test]
fn an_accepted_cheer_key_starts_its_waiting_time_without_a_soldier() {
    let mut b = roster(182, KIND_INFANTRY);
    let ids: Vec<_> = (1..=182).collect();
    b.set_cheer_cooldown(42);
    assert!(b.order_cheer(&ids));
    assert_eq!(b.order_effects().len(), 182);
    assert!(!b.order_cheer(&ids));
    b.tick = 43;
    assert!(b.order_cheer(&[]));
    assert!(!b.order_cheer(&ids));
}

#[test]
fn each_seat_observes_the_initial_and_repeat_cheer_delays() {
    let mut b = roster(1, KIND_INFANTRY);
    assert!(b.set_skirmish_seats([(SIDE_PLAYER, 0, false), (SIDE_ENEMY, 0, false)]));
    assert!(b.register_human_bank(SIDE_ENEMY, 0));
    b.set_cheer_cooldown(120);
    b.tick = 20;
    for side in [SIDE_PLAYER, SIDE_ENEMY] {
        assert!(b.select_human(side));
        assert!(!b.order_cheer(&[]));
    }
    b.tick = 21;
    for side in [SIDE_ENEMY, SIDE_PLAYER] {
        assert!(b.select_human(side));
        assert!(b.order_cheer(&[]));
        assert!(!b.order_cheer(&[]));
    }
    b.tick = 141;
    assert!(!b.order_cheer(&[]));
    b.tick = 142;
    assert!(b.order_cheer(&[]));
    assert!(b.select_human(SIDE_ENEMY));
    assert!(b.order_cheer(&[]));
}

#[test]
fn a_later_cheer_does_not_end_the_cheer_of_other_soldiers() {
    let mut b = roster(3, KIND_INFANTRY);
    b.cheer(&[1, 2]);
    b.tick();
    b.cheer(&[3]);
    assert_eq!([1, 2, 3].map(|id| b.cheer_age(id)), [1, 1, 0].map(Some));
    assert_eq!(b.cheer_age(4), None);
}

#[test]
fn alliance_intents_and_overlay_keep_every_valid_pair() {
    let mut b = roster(1, KIND_INFANTRY);
    let mut seats = vec![(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)];
    seats.extend((4..=72).map(|id| (id, 0)));
    assert!(b.set_skirmish_teams(&seats));
    for id in (4..=72).rev() {
        assert!(b.toggle_alliance(SIDE_PLAYER, id, true));
        assert!(b.orders_allied(id, SIDE_PLAYER));
    }
    assert_eq!(b.alliance_intents().len(), 69);
    assert!(!b.toggle_alliance(SIDE_PLAYER, SIDE_NEUTRAL, true));
    b.clear_alliance_intents();
    assert!(b.toggle_alliance(4, SIDE_PLAYER, false));
    assert!(b.orders_hostile(SIDE_PLAYER, 4));
    assert!(b.orders_allied(SIDE_PLAYER, 5));
}
