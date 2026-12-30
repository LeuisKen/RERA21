//! Every cargo query must agree with a plain walk over the cargo list, whatever
//! order riders enter, change owner, vanish or leave.
use super::*;
use alloc::vec;

const A: u32 = 40;
const B: u32 = 600;

/// Every id used below, their neighbours, and ids that never exist.
const PROBES: [u32; 22] = [
    0,
    1,
    5,
    6,
    17,
    A,
    41,
    90,
    300,
    301,
    B,
    601,
    899,
    900,
    901,
    3_999,
    4_000,
    4_001,
    69_999,
    70_000,
    70_001,
    u32::MAX,
];

fn unit(id: u32, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side: SIDE_PLAYER,
        x,
        y,
        hp: default_hp(kind),
        kind,
    }
}

/// `expected` is the literal `(carrier, passenger)` boarding order.
#[track_caller]
fn assert_cargo(b: &Battle, expected: &[(u32, u32)]) {
    let list: Vec<(u32, u32, bool)> = b
        .transport
        .cargo
        .iter()
        .map(|e| (e.carrier_id, e.unit.id, e.unit.hp > 0))
        .collect();
    let order: Vec<(u32, u32)> = list.iter().map(|&(c, id, _)| (c, id)).collect();
    assert_eq!(order, expected, "cargo list order");
    let public: Vec<(u32, u32)> = b.passengers().map(|(c, u)| (c, u.id)).collect();
    assert_eq!(public, order, "passenger order");
    assert_eq!(b.carried_count(), list.len(), "carried count");

    for carrier in [A, B, 9_999] {
        let living = list.iter().filter(|e| e.0 == carrier && e.2).count();
        assert_eq!(b.cargo_count(carrier), living, "count of {carrier}");
        let last = list.iter().rfind(|e| e.0 == carrier).map(|e| e.1);
        assert_eq!(
            b.cargo_head(carrier).map(|u| u.id),
            last,
            "next rider out of {carrier}"
        );
        for id in PROBES {
            assert_eq!(
                b.carrier_holds(carrier, id),
                list.contains(&(carrier, id, true)),
                "{carrier} holds {id}"
            );
        }
    }
    for id in PROBES {
        let carried = list.iter().any(|e| e.1 == id);
        assert_eq!(b.is_carried(id), carried, "carried {id}");
        assert!(!carried || b.index_of(id).is_none(), "{id} exists twice");
        let free = b.units.iter().all(|u| u.id < id) && list.iter().all(|e| e.1 < id);
        assert_eq!(b.can_append_unit_id(id), free, "append {id}");
    }
}

#[track_caller]
fn load(b: &mut Battle, carrier: u32, rider: u32) {
    assert!(b.board(&[(rider, 1)], carrier, 8, 1), "load {rider}");
}

#[test]
fn cargo_queries_match_the_list_through_interleaved_changes() {
    // One free column separates the carriers. A rider in it can reach both.
    let mut b = Battle::new(
        9,
        5,
        vec![
            unit(5, KIND_INFANTRY, 2, 1),
            unit(17, KIND_INFANTRY, 2, 3),
            unit(A, KIND_TANK, 3, 2),
            unit(90, KIND_INFANTRY, 6, 1),
            unit(300, KIND_INFANTRY, 6, 2),
            unit(B, KIND_TANK, 5, 2),
            unit(900, KIND_INFANTRY, 3, 1),
            unit(4_000, KIND_INFANTRY, 6, 3),
            unit(70_000, KIND_INFANTRY, 3, 3),
        ],
        vec![false; 9 * 5],
    );
    b.set_campaign(true);
    assert_cargo(&b, &[]);

    // Alternate carriers, with ids out of order inside each hold.
    let mut expected = Vec::new();
    for (carrier, rider) in [
        (A, 5),
        (B, 90),
        (A, 900),
        (B, 4_000),
        (A, 17),
        (B, 300),
        (A, 70_000),
    ] {
        load(&mut b, carrier, rider);
        expected.push((carrier, rider));
        assert_cargo(&b, &expected);
    }

    // A new owner changes neither the seat nor the order.
    assert_eq!(
        b.scenario_cargo(&[900, 300, A, 6], Some(SIDE_ENEMY)),
        [300, 900]
    );
    assert_cargo(&b, &expected);
    for (_, rider) in b.passengers() {
        let enemy = matches!(rider.id, 300 | 900);
        assert_eq!(rider.side == SIDE_ENEMY, enemy, "owner of {}", rider.id);
    }

    // Remove one rider from the middle of each hold.
    assert_eq!(b.scenario_cargo(&[17, 4_000], None), [17, 4_000]);
    assert_cargo(&b, &[(A, 5), (B, 90), (A, 900), (B, 300), (A, 70_000)]);

    // Emptying one carrier leaves the other one's riders in order.
    assert!(b.unload(A));
    assert_cargo(&b, &[(B, 90), (B, 300)]);

    // The first rider in was the last one out, onto the shared column.
    load(&mut b, B, 5);
    assert_cargo(&b, &[(B, 90), (B, 300), (B, 5)]);
    load(&mut b, A, 70_000);
    assert_cargo(&b, &[(B, 90), (B, 300), (B, 5), (A, 70_000)]);
    assert!(!b.can_append_unit_id(4_000), "a carried id is in use");

    // Deleting the highest id makes the ids below it available again.
    assert_eq!(b.scenario_cargo(&[70_000], None), [70_000]);
    assert_cargo(&b, &[(B, 90), (B, 300), (B, 5)]);
    assert!(b.can_append_unit_id(4_000));
    assert!(!b.can_append_unit_id(900));

    assert!(b.unload(B));
    assert_cargo(&b, &[]);
    let roster: Vec<u32> = b.units.iter().map(|u| u.id).collect();
    assert_eq!(roster, [5, A, 90, 300, B, 900]);
}
