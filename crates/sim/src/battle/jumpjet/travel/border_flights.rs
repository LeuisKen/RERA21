//! Real maps are diamonds in the cell grid. Their borders run diagonally, so
//! a flight along one passes the corners of cells on the other side.
use super::*;
use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit, chebyshev};
use crate::time::scenario::ScenarioRng;
use alloc::vec::Vec;

const SIZE: i32 = 40;
/// Longest flight across the map with the slowest craft, plus the search for
/// a free cell at the end.
const PATIENCE: u32 = 3_000;

#[derive(Clone, Copy, Debug)]
struct Craft {
    kind: u8,
    balloon_hover: bool,
    deploy_to_land: bool,
    speed: u16,
    turn_rate: u16,
}

const ROCKETEER: Craft = Craft {
    kind: KIND_INFANTRY,
    balloon_hover: true,
    deploy_to_land: false,
    speed: 30,
    turn_rate: 4,
};
const DISC: Craft = Craft {
    kind: KIND_TANK,
    speed: 15,
    ..ROCKETEER
};
const AIRSHIP: Craft = Craft {
    speed: 5,
    turn_rate: 1,
    ..DISC
};
const SIEGE_CHOPPER: Craft = Craft {
    kind: KIND_TANK,
    balloon_hover: false,
    deploy_to_land: true,
    ..ROCKETEER
};
const TRANSPORT: Craft = Craft {
    deploy_to_land: false,
    ..SIEGE_CHOPPER
};
const HOVERING: [Craft; 4] = [AIRSHIP, DISC, SIEGE_CHOPPER, ROCKETEER];
const ALL: [Craft; 5] = [AIRSHIP, DISC, SIEGE_CHOPPER, ROCKETEER, TRANSPORT];

fn on_map(x: i32, y: i32) -> bool {
    (20..60).contains(&(x + y)) && (x - y).abs() < 20
}

fn in_play(x: i32, y: i32) -> bool {
    (24..55).contains(&(x + y)) && (x - y).abs() < 15
}

fn cells(open: fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
    (0..SIZE * SIZE)
        .map(|i| (i % SIZE, i / SIZE))
        .filter(|&(x, y)| open(x, y))
        .collect()
}

fn border(open: fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
    let steps = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let mut edge = cells(open);
    edge.retain(|&(x, y)| steps.iter().any(|(dx, dy)| !open(x + dx, y + dy)));
    edge
}

fn map(craft: Craft, starts: &[(i32, i32)], hole: fn(i32, i32) -> bool) -> Battle {
    let units = (1..)
        .zip(starts)
        .map(|(id, &(x, y))| Unit {
            id,
            side: SIDE_PLAYER,
            kind: craft.kind,
            hp: 100,
            x,
            y,
        })
        .collect();
    let size = (SIZE * SIZE) as usize;
    let mut b = Battle::new(SIZE, SIZE, units, alloc::vec![false; size]);
    b.set_campaign(true);
    b.seed_scenario(7);
    let grid = |test: &dyn Fn(i32, i32) -> bool| {
        (0..SIZE * SIZE)
            .map(|i| test(i % SIZE, i / SIZE))
            .collect::<Vec<_>>()
    };
    assert!(b.set_playable(grid(&in_play)));
    b.set_surfaces(alloc::vec![], grid(&|x, y| !on_map(x, y) || hole(x, y)));
    for id in 1..=starts.len() as u32 {
        assert!(b.configure_motion(id, 100));
        assert!(b.configure_body_turn(id, 180));
        assert!(b.seed_body_yaw(id, 64));
        assert!(b.configure_jumpjet(
            id,
            JumpjetProfile {
                balloon_hover: craft.balloon_hover,
                deploy_to_land: craft.deploy_to_land,
                climb: 20,
                speed: craft.speed,
                turn_rate: craft.turn_rate,
                ..super::super::tests::craft()
            }
        ));
    }
    b
}

fn solid(_: i32, _: i32) -> bool {
    false
}

fn settle(b: &mut Battle, limit: u32) -> bool {
    for _ in 0..limit {
        b.tick();
        if (0..b.units.len()).all(|i| {
            let a = &b.agents[i];
            a.order == Order::Idle && a.motion.jet_leg.velocity == 0
        }) {
            return true;
        }
    }
    false
}

/// Send the craft one after the other, so that no formation spreads them.
#[test]
fn craft_of_a_player_settle_around_every_cell_of_the_slanted_border() {
    for (n, &goal) in border(in_play).iter().enumerate() {
        let craft = HOVERING[n % HOVERING.len()];
        let mut b = map(craft, &[(20, 18), (18, 20), (20, 20), (22, 20)], solid);
        for id in 1..=4 {
            assert_eq!(b.order_move(&[id], goal.0, goal.1, false), 1);
        }
        assert!(settle(&mut b, PATIENCE), "{craft:?} {goal:?}");
        let mut ends: Vec<_> = b.units.iter().map(|u| (u.x, u.y)).collect();
        assert!(ends.contains(&goal));
        // Only an airship slips over the border when it makes room.
        let airship = craft.kind == KIND_TANK && craft.balloon_hover;
        assert!(airship || ends.iter().all(|&(x, y)| in_play(x, y)));
        ends.sort_unstable();
        ends.dedup();
        assert_eq!(ends.len(), 4, "{craft:?} {goal:?}");
    }
}

#[test]
fn a_player_order_along_the_slanted_border_takes_the_straight_line() {
    for craft in ALL {
        // Both ends lie on the last row of cells inside the play area.
        let mut b = map(craft, &[(8, 22)], solid);
        assert_eq!(b.order_move(&[1], 20, 34, false), 1);
        assert!(settle(&mut b, PATIENCE), "{craft:?}");
        assert_eq!((b.units[0].x, b.units[0].y), (20, 34));
    }
}

#[test]
fn teams_fly_along_the_edge_of_the_map() {
    let edge = border(on_map);
    for (n, &from) in edge.iter().enumerate() {
        // Other sides, corners and the same side, all from every cell.
        for skip in [7, 23, 41] {
            let to = edge[(n + skip) % edge.len()];
            let craft = ALL[(n + skip) % ALL.len()];
            let mut b = map(craft, &[from], solid);
            b.script_move(SIDE_PLAYER, &[1], to.0, to.1);
            assert!(settle(&mut b, PATIENCE), "{craft:?} {from:?} {to:?}");
            assert_eq!((b.units[0].x, b.units[0].y), to);
        }
    }
}

#[test]
fn a_hole_in_the_map_neither_stops_a_flight_nor_holds_its_end() {
    let hole = |x: i32, y: i32| (17..22).contains(&x) && (18..23).contains(&y);
    for craft in ALL {
        for to in [(28, 22), (19, 20)] {
            let mut b = map(craft, &[(10, 18)], hole);
            b.script_move(SIDE_PLAYER, &[1], to.0, to.1);
            assert!(settle(&mut b, PATIENCE), "{craft:?} {to:?}");
            assert_eq!((b.units[0].x, b.units[0].y), to);
        }
    }
}

/// The craft sinks while the cell ahead lies lower. It has to arrive at a
/// waypoint next to the cliff from every side, for every height of the cliff.
#[test]
fn craft_arrive_at_the_edge_of_a_cliff() {
    let starts = [
        (12, 20),
        (28, 20),
        (20, 12),
        (20, 28),
        (13, 14),
        (27, 26),
        (26, 14),
        (14, 26),
    ];
    for levels in [1, 2, 4, 8] {
        for craft in ALL {
            for (n, from) in starts.into_iter().enumerate() {
                let goal = [(20, 20), (19, 19), (20, 21)][n % 3];
                let mut b = map(craft, &[from], solid);
                let high = |i: i32| u8::from(i % SIZE + i / SIZE < 41) * levels;
                assert!(b.set_ground_levels((0..SIZE * SIZE).map(high).collect()));
                if n % 2 == 0 {
                    b.script_move(SIDE_PLAYER, &[1], goal.0, goal.1);
                } else {
                    assert_eq!(b.order_move(&[1], goal.0, goal.1, false), 1);
                }
                assert!(settle(&mut b, PATIENCE), "{levels} {craft:?} {from:?}");
                assert_eq!((b.units[0].x, b.units[0].y), goal);
            }
        }
    }
}

/// A script can order an attack before its team has entered the play area.
#[test]
fn an_airship_outside_the_play_area_attacks_only_after_a_move_inside() {
    use crate::battle::{SIDE_ENEMY, TARGETS_GROUND, UnitSpec};
    let mut b = map(AIRSHIP, &[(8, 26), (20, 20)], solid);
    b.units[1].side = SIDE_ENEMY;
    let spec = UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 2 * CELL,
        damage: 1,
        rof: 30,
        speed: 5,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    assert!(b.configure(1, spec) && b.configure(2, UnitSpec { targets: 0, ..spec }));
    b.scenario_sleep(&[2]);
    b.script_attack(SIDE_PLAYER, &[1], 2);
    for _ in 0..400 {
        b.tick();
    }
    assert_eq!((b.units[0].x, b.units[0].y), (8, 26));
    b.script_move(SIDE_PLAYER, &[1], 10, 23);
    for _ in 0..400 {
        b.tick();
    }
    b.script_attack(SIDE_PLAYER, &[1], 2);
    for _ in 0..600 {
        b.tick();
    }
    assert!(chebyshev(b.units[0].x, b.units[0].y, 20, 20) <= 3);
}

/// Two to eight hovering craft with random orders of a player or a script. A second
/// order or a stop can come at any time. Every order has to end.
#[test]
fn every_random_flight_ends() {
    let mut rng = ScenarioRng::new(153);
    let mut pick = |from: &[(i32, i32)]| from[rng.range(0..=from.len() as u32 - 1) as usize];
    let (inside, all) = (cells(in_play), cells(on_map));
    let (inner_edge, outer_edge) = (border(in_play), border(on_map));
    let mut dice = ScenarioRng::new(31);
    for round in 0..240 {
        let craft = HOVERING[round % HOVERING.len()];
        let scripted = round % 3 != 0;
        let hole = |x: i32, y: i32| (x * 7 + y * 3) % 23 == 0;
        let count = 2 + round % 7;
        let mut starts: Vec<(i32, i32)> = Vec::new();
        while starts.len() < count {
            let cell = pick(if scripted { &all } else { &inside });
            if !starts.contains(&cell) && !hole(cell.0, cell.1) {
                starts.push(cell);
            }
        }
        let mut b = map(craft, &starts, if round % 2 == 0 { hole } else { solid });
        for _ in 0..3 {
            let goal = pick(match (scripted, dice.range(0..=1)) {
                (true, 0) => &outer_edge,
                (true, _) => &all,
                (false, 0) => &inner_edge,
                (false, _) => &inside,
            });
            let ids: Vec<u32> = (1..=count as u32).collect();
            if scripted {
                b.script_move(SIDE_PLAYER, &ids, goal.0, goal.1);
            } else {
                for id in ids {
                    let _ = b.order_move(&[id], goal.0, goal.1, false);
                }
            }
            for _ in 0..dice.range(0..=300) {
                b.tick();
            }
        }
        if round % 5 == 0 {
            b.script_stop(SIDE_PLAYER, &[1, 2]);
        }
        let started = b.tick;
        if !settle(&mut b, 2 * PATIENCE) {
            let stuck: Vec<_> = (0..count)
                .filter(|&i| b.agents[i].order != Order::Idle)
                .map(|i| (b.units[i], b.agents[i].order, b.jumpjet_samples(i)))
                .collect();
            panic!("round {round} {craft:?} from step {started}: {stuck:?}");
        }
    }
}

/// A rally ends the way of each member near the goal. No member may jump to
/// the middle of its cell, and Siege Choppers do not share one.
#[test]
fn a_rally_brings_each_craft_smoothly_to_its_own_cell() {
    for craft in HOVERING {
        let starts = [(12, 20), (13, 21), (12, 22), (14, 20), (14, 22), (13, 19)];
        let mut b = map(craft, &starts, solid);
        let ids = [1, 2, 3, 4, 5, 6];
        let place = |b: &Battle, id: u32| b.surface_position(id).unwrap().0;
        let mut first = true;
        for _ in 0..PATIENCE {
            let before = ids.map(|id| place(&b, id));
            let _ = b.script_gather(SIDE_PLAYER, &ids, (27, 21), 512, false, first);
            first = false;
            b.tick();
            for (id, old) in ids.into_iter().zip(before) {
                let new = place(&b, id);
                let step = (new[0] - old[0]).pow(2) + (new[1] - old[1]).pow(2);
                assert!(step <= 100 * 100, "{craft:?} {id} {old:?} {new:?}");
                let cruising = b.agents[id as usize - 1].motion.jet_leg.velocity > 0;
                assert!(!cruising || step <= (i32::from(craft.speed) + 2).pow(2));
            }
        }
        let mut ends: Vec<_> = b.units.iter().map(|u| (u.x, u.y)).collect();
        ends.sort_unstable();
        ends.dedup();
        assert_eq!(ends.len(), 6, "{craft:?}");
    }
}
