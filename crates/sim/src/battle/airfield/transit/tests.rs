use super::*;
use crate::battle::{
    AirfieldSlot, CampaignEvent, KIND_BASE, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER,
    ScoreEvent, TARGETS_GROUND, Unit, UnitSpec,
};
use crate::time::scenario::ScenarioRng;
use alloc::{collections::BTreeSet, vec, vec::Vec};

const SIZE: i32 = 60;
const LEVEL: u16 = 1500;
const PAD: u32 = 100;
const TARGET: u32 = 101;
const STOPS: Landing = Landing::Never(Passing::Never);
const CIRCLES: Landing = Landing::Never(Passing::Always);

/// Speed, ROT and landing.
type Craft = (u16, u16, Landing);

/// The cargo plane, the MiG, the carrier's plane and the fighter with an
/// airfield.
const FLEET: [Craft; 4] = [
    (15, 2, STOPS),
    (16, 2, CIRCLES),
    (12, 3, Landing::Ground),
    (14, 3, Landing::Airfield),
];

/// The play area is the middle of the map.
fn in_play(x: i32, y: i32) -> bool {
    (10..SIZE - 10).contains(&x) && (10..SIZE - 10).contains(&y)
}

fn profile((speed, rot, landing): Craft) -> FixedWingProfile {
    FixedWingProfile {
        landing,
        attitude: Default::default(),
        speed,
        turn_step32: rot * 45,
        flight_level: LEVEL,
        ammo: 1,
        initial_ammo: 1,
        reload_ticks: 6,
        attack_rate_ticks: 14,
        slowdown_distance: 500,
    }
}

fn unit(id: u32, kind: u8, (x, y): (i32, i32)) -> Unit {
    Unit {
        id,
        side: SIDE_PLAYER,
        kind,
        hp: 150,
        x,
        y,
    }
}

/// Aircraft 1, 2, .. of a campaign, in the order of the list.
fn battle(craft: &[(Craft, (i32, i32))], others: &[Unit]) -> Battle {
    let mut units: Vec<_> = (1..)
        .zip(craft)
        .map(|(id, &(_, at))| unit(id, KIND_TANK, at))
        .collect();
    units.extend(others);
    let cells = (SIZE * SIZE) as usize;
    let mut b = Battle::new(SIZE, SIZE, units, vec![false; cells]);
    b.set_campaign(true);
    b.seed_scenario(168);
    assert!(
        b.set_playable(
            (0..SIZE * SIZE)
                .map(|i| in_play(i % SIZE, i / SIZE))
                .collect()
        )
    );
    let spec = UnitSpec {
        max_hp: 150,
        targets: TARGETS_GROUND,
        range_256: 6 * 256,
        damage: 150,
        rof: 10,
        speed: 14,
        armor: 3,
        verses: [1000; 11],
        secondary: None,
    };
    if others.iter().any(|u| u.id == TARGET) {
        let harmless = UnitSpec {
            max_hp: 60_000,
            targets: 0,
            damage: 0,
            speed: 0,
            ..spec
        };
        assert!(b.configure(TARGET, harmless));
    }
    for (id, &(kind, _)) in (1..).zip(craft) {
        assert!(b.set_mobility(id, MOBILITY_FLY));
        let speed = kind.0;
        assert!(b.configure(id, UnitSpec { speed, ..spec }));
        assert!(b.configure_craft(id, 0, 0, true));
        assert!(b.configure_fixed_wing(id, profile(kind), None));
        // To the south, like a plane that a trigger places on the map.
        assert!(b.deliver_aircraft(id, 128, true));
    }
    b
}

fn add_airfield(b: &mut Battle) {
    assert!(b.reserve_structure(PAD, 3, 2));
    b.configure_airfield(PAD, 7, true, &[None::<AirfieldSlot>; 4]);
}

/// An enemy that does not shoot and survives every attack.
fn target(at: (i32, i32)) -> Unit {
    Unit {
        side: SIDE_ENEMY,
        hp: 60_000,
        ..unit(TARGET, KIND_TANK, at)
    }
}

fn state(b: &Battle, id: u32) -> Flight {
    b.airfield.aircraft[&id].state
}

fn position(b: &Battle, id: u32) -> (i32, i32, u32) {
    let ([x, y, _], _) = b.surface_position(id).unwrap();
    (x, y, b.air_height(id))
}

fn distance(b: &Battle, id: u32, (x, y): (i32, i32)) -> i32 {
    let (px, py, _) = position(b, id);
    super::super::separation(px - x * CELL, py - y * CELL)
}

fn run(b: &mut Battle, ticks: u32) {
    for _ in 0..ticks {
        b.tick();
    }
}

/// Whether the aircraft has come to its end. It stands on the ground or in
/// the air, circles around its waypoint, or is gone.
fn settled(b: &Battle, id: u32) -> bool {
    let Some(i) = b.index_of(id) else { return true };
    let craft = &b.airfield.aircraft[&id];
    let f = &craft.state;
    b.agents[i].order == Order::Idle
        && match f.leg {
            Leg::Parked => f.delta == (0, 0),
            // Without any order, or for an aircraft that never lands.
            Leg::Holding => f.waypoint.is_none_or(|at| {
                matches!(craft.rule.landing, Landing::Never(_))
                    && distance(b, id, at) <= 2 * craft.rule.turning_circle() as i32
            }),
            _ => false,
        }
}

/// The ticks until the first aircraft have all come to their end.
fn wait(b: &mut Battle, count: u32, limit: u32) -> Option<u32> {
    (0..limit).find(|_| {
        b.tick();
        (1..=count).all(|id| settled(b, id))
    })
}

#[test]
fn a_flight_ends_the_way_its_type_can_land() {
    let goal = (38, 25);
    for kind in FLEET {
        let mut b = battle(&[(kind, (22, 30))], &[]);
        b.script_move(SIDE_PLAYER, &[1], goal.0, goal.1);
        assert!(wait(&mut b, 1, 900).is_some(), "{kind:?}");
        run(&mut b, 600);
        match kind.2 {
            STOPS => {
                assert!(distance(&b, 1, goal) < 50);
                assert_eq!(state(&b, 1).delta, (0, 0));
                assert_eq!(b.air_height(1), LEVEL.into());
            }
            CIRCLES => {
                assert_ne!(state(&b, 1).delta, (0, 0));
                assert!(distance(&b, 1, goal) < 8 * CELL);
                assert_eq!(b.air_height(1), LEVEL.into());
            }
            Landing::Ground => {
                assert_eq!(position(&b, 1), (goal.0 * CELL, goal.1 * CELL, 0));
            }
            // No airfield: the aircraft falls at its waypoint.
            _ => assert!(b.index_of(1).is_none()),
        }
    }
}

/// Offsets from the start and the height after a number of steps, as recorded
/// in the reference client on flat ground.
#[test]
fn flights_match_the_recorded_steps() {
    let cargo = [
        (1, (0, 0, 20)),
        (6, (4, 32, 120)),
        (14, (104, 247, 280)),
        (21, (292, 426, 420)),
        (41, (1005, 463, 820)),
        (81, (2325, -286, 1500)),
        (121, (3645, -1027, 1500)),
        (151, (4042, -1258, 1500)),
        (201, (4050, -1264, 1500)),
        (301, (4050, -1264, 1500)),
    ];
    let circling = [
        (6, (4, 36, 120)),
        (21, (310, 453, 420)),
        (81, (2422, -302, 1500)),
        (151, (4877, -1236, 1500)),
        (201, (4367, 147, 1500)),
        (301, (5024, -317, 1500)),
    ];
    let landing = [
        (6, (4, 26, 120)),
        (21, (309, 238, 420)),
        (81, (1938, -389, 1500)),
        (151, (3795, -1156, 1500)),
    ];
    for (kind, samples) in [
        (FLEET[0], &cargo[..]),
        (FLEET[1], &circling),
        (FLEET[2], &landing),
    ] {
        let mut b = battle(&[(kind, (22, 30))], &[]);
        b.script_move(SIDE_PLAYER, &[1], 38, 25);
        let mut step = 0;
        for &(at, (dx, dy, height)) in samples {
            run(&mut b, at - step);
            step = at;
            assert_eq!(
                position(&b, 1),
                (22 * CELL + dx, 30 * CELL + dy, height),
                "{kind:?} step {at}"
            );
        }
    }
}

#[test]
fn a_fighter_goes_home_from_its_waypoint_and_falls_only_without_an_airfield() {
    let mut b = battle(&[(FLEET[3], (22, 30))], &[unit(PAD, KIND_BASE, (24, 32))]);
    add_airfield(&mut b);
    b.script_move(SIDE_PLAYER, &[1], 38, 25);
    let mut nearest = i32::MAX;
    for _ in 0..900 {
        b.tick();
        nearest = nearest.min(distance(&b, 1, (38, 25)));
    }
    assert!(nearest < 50);
    assert_eq!((state(&b, 1).leg, b.air_height(1)), (Leg::Parked, 0));
    assert_eq!(state(&b, 1).home.unwrap().pad, PAD);
    assert!(b.script_flight_home(1));
    // The airfield falls while the fighter is under way again.
    b.script_move(SIDE_PLAYER, &[1], 38, 25);
    run(&mut b, 60);
    assert!(b.remove_structure(PAD));
    assert!(b.index_of(1).is_some());
    run(&mut b, 200);
    assert!(b.index_of(1).is_none());
}

/// The loss has no source. In a mission it also counts as damage.
#[test]
fn a_fighter_without_an_airfield_is_a_loss() {
    for campaign in [true, false] {
        let others = [unit(9, KIND_TANK, (40, 40)), target((40, 12))];
        let mut b = battle(&[(FLEET[3], (22, 30))], &others);
        b.set_campaign(campaign);
        if !campaign {
            assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 1)]));
            b.manage_skirmish_end();
        }
        assert_eq!(b.order_move(&[1], 38, 25, false), 1);
        let mut damage = Vec::new();
        for _ in 0..300 {
            let present = b.index_of(1).is_some();
            b.tick();
            if campaign && present && b.index_of(1).is_none() {
                assert_eq!(b.campaign_health_changes(), &[(1, 150, 0, 150, false)]);
            }
            damage.extend_from_slice(b.campaign_health_changes());
            assert_eq!(
                b.index_of(1).is_some(),
                b.campaign_events().is_empty() && b.score_events.is_empty()
            );
        }
        let scores: Vec<_> = b.drain_score_events().collect();
        if campaign {
            let loss = CampaignEvent::Destroyed { id: 1, attacker: 0 };
            assert_eq!(b.campaign_events(), [loss]);
            assert_eq!(damage, [(1, 150, 0, 150, false)]);
            assert!(scores.is_empty());
        } else {
            assert!(b.campaign_events().is_empty());
            assert!(
                matches!(
                    scores[..],
                    [ScoreEvent::Destroyed {
                        owner: SIDE_PLAYER,
                        killer: None,
                        ..
                    }]
                ),
                "{scores:?}"
            );
        }
    }
}

/// An airfield under construction takes no aircraft. This is also what the
/// reference client does.
#[test]
fn a_fighter_falls_while_its_only_airfield_is_under_construction() {
    for ticks in [400, 20] {
        let mut b = battle(&[(FLEET[3], (22, 30))], &[unit(PAD, KIND_BASE, (24, 32))]);
        add_airfield(&mut b);
        assert!(b.begin_buildup(PAD, ticks));
        b.script_move(SIDE_PLAYER, &[1], 38, 25);
        run(&mut b, 350);
        assert_eq!(b.index_of(1).is_none(), ticks == 400);
    }
}

/// Nothing gives new ammunition to an aircraft without an airfield. An order
/// to attack then changes neither its flight nor its landing.
#[test]
fn an_attack_order_without_ammunition_does_not_change_the_flight() {
    let goal = (38, 25);
    for kind in &FLEET[..3] {
        // On the way, at the waypoint, and during a descent.
        for wait in [60, 170, 200] {
            let mut twins = [(); 2].map(|_| {
                let mut b = battle(&[(*kind, (22, 30))], &[target((30, 40))]);
                b.airfield.aircraft.get_mut(&1).unwrap().state.ammo = 0;
                b.script_move(SIDE_PLAYER, &[1], goal.0, goal.1);
                run(&mut b, wait);
                b
            });
            if wait == 60 {
                // The order to attack replaces the order to move.
                twins[0].script_stop(SIDE_PLAYER, &[1]);
            }
            assert_eq!(twins[1].order_attack(&[1], TARGET, false), 1);
            for _ in 0..600 {
                for b in &mut twins {
                    b.tick();
                }
                assert_eq!(
                    position(&twins[0], 1),
                    position(&twins[1], 1),
                    "{kind:?} {wait}"
                );
            }
            assert!(settled(&twins[1], 1));
        }
    }
}

/// The same is true of an order to fire at a cell.
#[test]
fn an_attack_on_a_cell_without_ammunition_or_an_airfield_is_dropped() {
    for kind in &FLEET[..3] {
        let mut b = battle(&[(*kind, (22, 30))], &[target((30, 40))]);
        b.airfield.aircraft.get_mut(&1).unwrap().state.ammo = 0;
        b.script_move(SIDE_PLAYER, &[1], 38, 25);
        run(&mut b, 60);
        assert!(b.order_ground_one(1, 30, 38));
        b.tick();
        assert_eq!(b.player_order_target(1), None);
        for _ in 0..600 {
            b.tick();
            assert!(b.shots().is_empty());
        }
        assert!(settled(&b, 1));
    }
}

/// A fighter first gets new ammunition at home. Then it attacks.
#[test]
fn a_fighter_attacks_after_it_has_new_ammunition() {
    let others = [unit(PAD, KIND_BASE, (24, 32)), target((38, 25))];
    let mut b = battle(&[(FLEET[3], (22, 30))], &others);
    add_airfield(&mut b);
    b.airfield.aircraft.get_mut(&1).unwrap().state.ammo = 0;
    b.script_move(SIDE_PLAYER, &[1], 38, 25);
    run(&mut b, 60);
    assert_eq!(b.order_attack(&[1], TARGET, false), 1);
    b.tick();
    assert_eq!(state(&b, 1).leg, Leg::Returning);
    let hp = |b: &Battle| b.units()[b.index_of(TARGET).unwrap()].hp;
    let full = hp(&b);
    let mut reloaded = false;
    for _ in 0..900 {
        b.tick();
        reloaded |= state(&b, 1).ammo == 1;
        assert!(reloaded || hp(&b) == full);
    }
    assert!(hp(&b) < full);
    assert!(settled(&b, 1));
}

#[test]
fn an_arrival_outside_the_play_area_is_at_its_flight_level() {
    for kind in FLEET {
        let mut b = battle(&[(kind, (4, 30)), (kind, (22, 30))], &[]);
        assert_eq!(b.air_height(1), LEVEL.into());
        assert_eq!(b.air_height(2), 0);
        // The team can take its time. Nobody moves or falls meanwhile.
        run(&mut b, 50);
        assert_eq!(position(&b, 1), (4 * CELL, 30 * CELL, LEVEL.into()));
        assert_eq!(position(&b, 2), (22 * CELL, 30 * CELL, 0));
        // Without a team the fighter outside has nowhere to go.
        b.dismiss_aircraft(&[1, 2]);
        run(&mut b, 50);
        assert_eq!(b.index_of(1).is_none(), kind.2 == Landing::Airfield);
        assert_eq!(position(&b, 2), (22 * CELL, 30 * CELL, 0));
    }
}

#[test]
fn aircraft_with_the_same_waypoint_end_in_different_cells() {
    for kind in [FLEET[0], FLEET[2]] {
        let craft: Vec<_> = (0..5).map(|n| (kind, (16 + 2 * n, 40 - n))).collect();
        let mut b = battle(&craft, &[unit(9, KIND_TANK, (35, 22))]);
        for id in 1..=5 {
            b.script_move(SIDE_PLAYER, &[id], 35, 22);
        }
        assert!(wait(&mut b, 5, 1_500).is_some());
        let mut cells: Vec<_> = b.units().iter().map(|u| (u.x, u.y)).collect();
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), 6, "{kind:?}");
    }
}

#[test]
fn a_descending_aircraft_leaves_the_cell_to_a_unit_that_moves_in() {
    let mut b = battle(&[(FLEET[2], (22, 30))], &[unit(9, KIND_TANK, (42, 25))]);
    b.script_move(SIDE_PLAYER, &[1], 38, 25);
    while state(&b, 1).leg != Leg::Settling {
        b.tick();
    }
    run(&mut b, 5);
    let i = b.index_of(9).unwrap();
    let (old, new) = (b.cell_index(42, 25).unwrap(), b.cell_index(38, 25).unwrap());
    let mark = b.layer_mark(old, MOBILITY_LAND);
    b.occ_vacate_ground(old, MOBILITY_LAND, mark);
    b.set_layer_mark(new, MOBILITY_LAND, mark);
    b.units[i].x = 38;
    b.tick();
    assert_eq!(state(&b, 1).leg, Leg::Holding);
    assert!(wait(&mut b, 1, 900).is_some());
    let u = b.units()[0];
    assert_eq!(b.air_height(1), 0);
    assert_ne!((u.x, u.y), (38, 25));
    assert!((u.x - 38).abs() <= 1 && (u.y - 25).abs() <= 1);
}

#[test]
fn a_move_line_measures_the_distance_with_the_height() {
    let goal = (38, 25);
    let mut b = battle(&[(FLEET[2], (22, 30))], &[]);
    assert!(!b.script_arrived(9, goal, 512));
    b.script_move(SIDE_PLAYER, &[1], goal.0, goal.1);
    let mut arrival = None;
    for _ in 0..600 {
        b.tick();
        if b.script_arrived(1, goal, 512) {
            arrival.get_or_insert(b.air_height(1));
        } else {
            assert!(arrival.is_none());
        }
    }
    // Four cells is the limit in the air. The descent takes 50 a step.
    assert!((950..=1024).contains(&arrival.unwrap()));
    // At the flight level the way down is longer than that.
    let mut b = battle(&[(FLEET[0], (22, 30))], &[]);
    b.script_move(SIDE_PLAYER, &[1], goal.0, goal.1);
    run(&mut b, 900);
    assert!(!b.script_arrived(1, goal, 512));
    assert!(b.script_arrived(1, goal, 800));
}

/// Random orders to move, attack and stop, also without ammunition, and
/// airfields that come and go. Every flight has to end.
#[test]
fn random_flights_end() {
    for round in 0..60 {
        let mut rng = ScenarioRng::new(round);
        let mut taken = BTreeSet::new();
        let mut cell = |low: i32, high: i32| {
            let mut draw = || rng.range(low as u32..=high as u32) as i32;
            (draw(), draw())
        };
        let count = 6;
        let pad = cell(12, SIZE - 15);
        let mut free = |low, high| {
            loop {
                let (x, y) = cell(low, high);
                if (!(pad.0..pad.0 + 3).contains(&x) || !(pad.1..pad.1 + 2).contains(&y))
                    && taken.insert((x, y))
                {
                    return (x, y);
                }
            }
        };
        let craft: Vec<_> = (0..count)
            .map(|n| (FLEET[(n % 4) as usize], free(3, SIZE - 4)))
            .collect();
        let mut others: Vec<_> = (0..40)
            .map(|n| unit(50 + n, KIND_TANK, free(10, SIZE - 11)))
            .collect();
        others.push(unit(PAD, KIND_BASE, pad));
        others.push(target(free(10, SIZE - 11)));
        let mut twins = [battle(&craft, &others), battle(&craft, &others)];
        let mut plans = Vec::new();
        for _ in 0..12 {
            plans.push((
                cell(1, count),
                cell(2, SIZE - 3),
                cell(0, 9),
                cell(5, 250).0,
            ));
        }
        let airfield = cell(0, 2).0;
        let mut digests = [0; 2];
        for (b, digest) in twins.iter_mut().zip(&mut digests) {
            if airfield != 0 {
                add_airfield(b);
            }
            for &((id, _), goal, (what, _), pause) in &plans {
                match what {
                    9 => b.script_stop(SIDE_PLAYER, &[id as u32]),
                    6..=8 => _ = b.order_attack(&[id as u32], TARGET, false),
                    _ => b.script_move(SIDE_PLAYER, &[id as u32], goal.0, goal.1),
                }
                run(b, pause as u32);
            }
            if airfield == 2 {
                assert!(b.remove_structure(PAD));
            }
            b.dismiss_aircraft(&[1, 2, 3, 4, 5, 6]);
            assert!(
                wait(b, count as u32, 4_000).is_some(),
                "round {round}: {:?}",
                (1..=count as u32)
                    .filter(|&id| !settled(b, id))
                    .map(|id| (id, state(b, id).leg, state(b, id).waypoint, position(b, id)))
                    .collect::<Vec<_>>()
            );
            *digest = b.sync_stamp();
        }
        assert_eq!(digests[0], digests[1], "round {round}");
    }
}
