//! Doorway movement regression tests for legacy infantry on a producer footprint.
use alloc::vec;
use alloc::vec::Vec;

use super::Battle;
use crate::battle::{KIND_BASE, KIND_INFANTRY, SIDE_PLAYER, Unit};

fn u(id: u32, kind: u8, x: i32, y: i32) -> Unit {
    Unit {
        id,
        side: SIDE_PLAYER,
        x,
        y,
        hp: 100,
        kind,
    }
}

fn open(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w * h) as usize]
}

#[test]
fn doorway_exit_ground_step_clears_blocked_preferred_diagonal() {
    // Door (7,5) with preferred (7,6) occupied: the only clear exit is SE (8,6).
    let mut b = Battle::new(
        16,
        12,
        vec![u(1, KIND_BASE, 6, 4), u(2, KIND_INFANTRY, 7, 6)],
        open(16, 12),
    );
    b.set_campaign(true);
    assert!(b.reserve_structure(1, 3, 2));
    assert!(b.spawn_barracks_infantry(
        Unit {
            id: 3,
            side: SIDE_PLAYER,
            x: 7,
            y: 5,
            hp: 100,
            kind: KIND_INFANTRY,
        },
        0,
        1,
        0,
    ));
    assert_eq!(b.agents[b.index_of(3).unwrap()].motion.scale, 0);
    b.move_to(&[3], 8, 6);
    for _ in 0..16 {
        b.tick();
    }
    let out = b.units().iter().find(|u| u.id == 3).unwrap();
    assert_eq!((out.x, out.y), (8, 6), "diagonal leave from stacked door");
}
