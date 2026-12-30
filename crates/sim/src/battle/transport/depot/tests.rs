use super::*;
use crate::battle::{
    FLAG_CRUSHER, KIND_TANK, LocomotorKind, MOBILITY_LAND, SIDE_ENEMY, SIDE_PLAYER, UnitSpec,
};
use alloc::{vec, vec::Vec};

const DEPOT: u32 = 1;
const DOOR: (i32, i32) = (5, 5);

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side,
        kind,
        x,
        y,
        hp: 100,
    }
}

/// A 2x2 depot at (4, 4) and the given other units.
fn yard(others: &[Unit]) -> Battle {
    let mut units = vec![unit(DEPOT, SIDE_PLAYER, KIND_BASE, 4, 4)];
    units.extend_from_slice(others);
    let mut b = Battle::new(12, 12, units, vec![false; 144]);
    b.set_campaign(true);
    assert!(b.reserve_structure(DEPOT, 2, 2));
    b.watch_worker_depot(DEPOT);
    b
}

fn hire(b: &mut Battle, id: u32) -> bool {
    b.spawn_worker(
        DEPOT,
        unit(id, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        MOBILITY_LAND,
    ) && b.configure(
        id,
        UnitSpec {
            max_hp: 100,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ) && b.configure_locomotor(id, LocomotorKind::Foot)
        && b.configure_motion(id, 100)
}

fn standable(b: &mut Battle, id: u32) -> Vec<(i32, i32)> {
    (4..6)
        .flat_map(|y| (4..6).map(move |x| (x, y)))
        .filter(|&(x, y)| b.worker_may_stand(id, x, y))
        .collect()
}

#[test]
fn only_the_crew_passes_the_door_and_the_cell_north_of_it() {
    let mut b = yard(&[
        unit(2, SIDE_PLAYER, KIND_INFANTRY, 8, 5),
        unit(3, SIDE_ENEMY, KIND_TANK, 9, 5),
    ]);
    b.set_worker(2, true);
    assert_eq!(b.depot_door(DEPOT), Some(DOOR));
    assert!(standable(&mut b, 2).is_empty());
    assert!(hire(&mut b, 4));
    assert_eq!(standable(&mut b, 4), [(5, 4), DOOR]);
    // The worker covers the mark of the building. The cell stays closed.
    let u = b.units()[b.index_of(4).unwrap()];
    assert_eq!((u.x, u.y), DOOR);
    assert!(standable(&mut b, 2).is_empty());
    let i = b.index_of(3).unwrap();
    b.agents[i].motion.flags |= FLAG_CRUSHER;
    let cell = b.cell_index(DOOR.0, DOOR.1).unwrap();
    assert!(!b.can_crush_cell(i, cell, false));
    assert!(!b.can_place(DOOR.0, DOOR.1, 1, 1));
}

#[test]
fn the_door_holds_three_workers_and_each_one_steps_off() {
    let mut b = yard(&[]);
    for id in 2..5 {
        assert!(hire(&mut b, id));
        let order = b.agents[b.index_of(id).unwrap()].order;
        assert!(
            matches!(order, Order::Move { x, y } if (x, y) != DOOR),
            "{order:?}"
        );
    }
    assert!(!hire(&mut b, 5));
    assert!(b.index_of(5).is_none());
    for _ in 0..60 {
        b.tick();
    }
    assert!(hire(&mut b, 5));
}

#[test]
fn a_worker_walks_in_rests_and_leaves_healed() {
    let mut b = yard(&[]);
    assert!(hire(&mut b, 2));
    b.move_to(&[2], 8, 8);
    for _ in 0..200 {
        b.tick();
    }
    assert!(!b.store_worker(DEPOT, 2), "the door is the only entrance");
    let i = b.index_of(2).unwrap();
    assert_eq!((b.units[i].x, b.units[i].y), (8, 8));
    b.units[i].hp = 30;
    b.move_to(&[2], DOOR.0, DOOR.1);
    for _ in 0..200 {
        b.tick();
    }
    assert!(b.store_worker(DEPOT, 2));
    assert!(b.is_carried(2));
    assert!(b.carrier_holds(DEPOT, 2));
    assert_eq!(b.cargo_count(DEPOT), 1);
    assert!(!b.can_append_unit_id(2));
    assert!(b.passengers().next().is_none());
    assert!(b.passengers_of(DEPOT).next().is_none());
    assert!(b.passenger(2).is_none());
    assert_eq!(b.max_roster_or_passenger_id(), DEPOT);
    b.transfer_living_passengers(SIDE_PLAYER, SIDE_ENEMY);
    assert_eq!(b.cargo_repair_view(2).unwrap().side, SIDE_PLAYER);
    assert!(b.cargo_head(DEPOT).is_none());
    assert!(b.transport.firing_occupant(DEPOT, 0).is_none());
    assert!(!b.release_worker(99, 2));
    let cell = b.cell_index(DOOR.0, DOOR.1).unwrap();
    assert_eq!(b.depot_on(cell), Some(DEPOT));
    assert!(b.release_worker(DEPOT, 2));
    assert!(!b.is_carried(2));
    assert_eq!(b.cargo_count(DEPOT), 0);
    let u = b.units()[b.index_of(2).unwrap()];
    assert_eq!((u.x, u.y, u.hp), (DOOR.0, DOOR.1, 100));
    assert_eq!(standable(&mut b, 2), [(5, 4), DOOR]);
}

#[test]
fn a_mobile_depot_takes_its_crew_aboard_in_its_own_cell() {
    let mut b = yard(&[unit(2, SIDE_PLAYER, KIND_INFANTRY, 8, 5)]);
    assert!(hire(&mut b, 3));
    b.move_to(&[3], 7, 7);
    for _ in 0..200 {
        b.tick();
    }
    assert!(b.morph_unit(DEPOT, 4, 4, KIND_TANK, 100, 1, 1));
    assert_eq!(b.depot_door(DEPOT), Some((4, 4)));
    assert!(b.worker_may_stand(3, 4, 4));
    assert!(!b.worker_may_stand(2, 4, 4));
    b.move_to(&[3], 4, 4);
    for _ in 0..200 {
        b.tick();
    }
    assert!(!b.release_worker(DEPOT, 3));
    assert!(b.store_worker(DEPOT, 3));
    let cell = b.cell_index(4, 4).unwrap();
    assert_eq!(b.depot_on(cell), Some(DEPOT));
}

#[test]
fn a_freed_worker_loses_the_way_through_the_door() {
    let mut b = yard(&[]);
    assert!(hire(&mut b, 2));
    b.move_to(&[2], 8, 8);
    for _ in 0..200 {
        b.tick();
    }
    b.free_worker(2, SIDE_PLAYER);
    assert!(standable(&mut b, 2).is_empty());
}

/// Whether the door cell still knows the depot that stands on it.
fn door_is_intact(b: &Battle) -> bool {
    let door = b.depot_door(DEPOT).unwrap();
    let cell = b.cell_index(door.0, door.1).unwrap();
    b.depot_on(cell) == Some(DEPOT)
}

#[test]
fn a_new_building_elsewhere_keeps_the_door_below_a_crowd() {
    let mut b = yard(&[
        unit(2, SIDE_PLAYER, KIND_BASE, 9, 9),
        unit(3, SIDE_PLAYER, KIND_INFANTRY, 8, 5),
    ]);
    for id in 4..7 {
        assert!(hire(&mut b, id));
    }
    assert!(b.reserve_structure(2, 2, 2));
    assert!(door_is_intact(&b));
    assert!(standable(&mut b, 3).is_empty());
    for _ in 0..60 {
        b.tick();
        assert!(door_is_intact(&b));
    }
    // The crowd has left. The cell belongs to the building alone.
    assert!(!b.can_place(DOOR.0, DOOR.1, 1, 1));
    assert!(standable(&mut b, 3).is_empty());
    assert!(hire(&mut b, 7));
}

#[test]
fn a_new_building_elsewhere_keeps_a_vehicle_below_its_boarding_crew() {
    let mut b = yard(&[
        unit(2, SIDE_PLAYER, KIND_BASE, 9, 9),
        unit(3, SIDE_PLAYER, KIND_INFANTRY, 8, 5),
    ]);
    for (id, x) in [(4, 7), (5, 8), (6, 9)] {
        assert!(hire(&mut b, id));
        b.move_to(&[id], x, 2);
        for _ in 0..200 {
            b.tick();
        }
    }
    assert!(b.morph_unit(DEPOT, 4, 4, KIND_TANK, 100, 1, 1));
    for id in 4..7 {
        b.move_to(&[id], 4, 4);
    }
    for _ in 0..300 {
        b.tick();
    }
    let cell = b.cell_index(4, 4).unwrap();
    for id in 4..7 {
        let u = b.units()[b.index_of(id).unwrap()];
        assert_eq!((u.x, u.y), (4, 4), "{id}");
    }
    assert!(b.reserve_structure(2, 2, 2));
    assert!(door_is_intact(&b));
    for id in 4..7 {
        assert!(b.store_worker(DEPOT, id));
        assert!(door_is_intact(&b), "{id}");
    }
    assert!(!b.worker_may_stand(3, 4, 4));
    // The vehicle drives off and leaves nothing behind.
    b.move_to(&[DEPOT], 4, 8);
    for _ in 0..300 {
        b.tick();
    }
    assert_ne!(b.depot_door(DEPOT), Some((4, 4)));
    assert_eq!(b.depot_on(cell), None);
    assert!(b.can_place(4, 4, 1, 1));
}

/// Compare the marks of every cell with the roster.
fn check_marks(b: &Battle, note: &str) {
    for cell in 0..144 {
        let (x, y) = b.cell_xy(cell);
        let here: Vec<u32> = b
            .units()
            .iter()
            .filter(|u| {
                let (w, h) = b.structure_size(u.id).unwrap_or((1, 1));
                (u.x..u.x + w).contains(&x) && (u.y..u.y + h).contains(&y)
            })
            .map(|u| u.id)
            .collect();
        let name = |mark: u32| b.units()[mark as usize - 1].id;
        let top = b.occ[cell];
        assert_eq!(top == 0, here.is_empty(), "{note} {x},{y} {here:?}");
        for mark in [Some(top), b.occ_covered.get(&cell).copied()] {
            if let Some(mark) = mark.filter(|&mark| mark != 0) {
                assert!(here.contains(&name(mark)), "{note} {x},{y} {here:?}");
            }
        }
        let depot = here.contains(&DEPOT).then_some(DEPOT);
        assert_eq!(b.depot_on(cell), depot, "{note} {x},{y} {here:?}");
    }
}

#[test]
fn marks_follow_the_roster_through_crowds_rebuilds_and_the_loss_of_the_depot() {
    for seed in 1..=60u32 {
        let mut b = yard(&[
            unit(2, SIDE_PLAYER, KIND_BASE, 9, 9),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 8, 5),
        ]);
        let mut state = seed;
        let mut roll = |n: u32| {
            state = state.wrapping_mul(69_069).wrapping_add(1);
            (state >> 16) % n
        };
        let mut next = 4;
        for turn in 0..400 {
            let door = b.depot_door(DEPOT).unwrap();
            let id = 4 + roll(5);
            match roll(8) {
                0..=2 => b.move_to(&[id], door.0, door.1),
                3 => b.move_to(&[id], roll(12) as i32, roll(12) as i32),
                4 => b.move_to(&[3], roll(12) as i32, roll(12) as i32),
                5 if b.is_carried(id) => {
                    b.release_worker(DEPOT, id);
                }
                5 if next < 9 => next += u32::from(hire(&mut b, next)),
                5 | 6 => {
                    b.store_worker(DEPOT, id);
                }
                _ => {
                    // A walker beside the building can prevent the larger size.
                    let side = 1 + roll(2) as i32;
                    b.reserve_structure(2, side, side);
                }
            }
            if turn % 100 == 99 {
                // Pack up or unfold in place where the ground allows it.
                let u = b.units()[b.index_of(DEPOT).unwrap()];
                let (kind, size) = match u.kind {
                    KIND_BASE => (KIND_TANK, 1),
                    _ => (KIND_BASE, 2),
                };
                b.morph_unit(DEPOT, u.x, u.y, kind, 100, size, size);
            }
            for _ in 0..3 {
                b.tick();
            }
            check_marks(&b, &alloc::format!("seed {seed} turn {turn}"));
        }
        let i = b.index_of(DEPOT).unwrap();
        b.units[i].hp = 0;
        for _ in 0..3 {
            b.tick();
        }
        assert!(b.index_of(DEPOT).is_none());
        check_marks(&b, "lost depot");
    }
}
