use super::*;
use crate::battle::{KIND_INFANTRY, LocomotorKind, TARGETS_GROUND, Unit, UnitSpec, WeaponSpec};
use alloc::vec;

fn patrol(distance: i32) -> Battle {
    let unit = |id, side, x| Unit {
        id,
        side,
        kind: KIND_INFANTRY,
        x,
        y: 2,
        hp: 100,
    };
    let mut b = Battle::new(
        20,
        5,
        vec![unit(1, SIDE_PLAYER, 2), unit(2, SIDE_ENEMY, 2 + distance)],
        vec![false; 100],
    );
    b.seed_scenario(3);
    b.set_passive_search(27, None);
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 384,
            damage: 10,
            rof: 30,
            speed: 6,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: 0,
                range_256: 1280,
                damage: 99,
                rof: 1,
                verses: [1000; 11]
            }),
        }
    ));
    assert!(b.configure_locomotor(1, LocomotorKind::Foot));
    assert!(b.configure_motion(1, 100));
    b.abilities.rows[0].guard_area = true;
    b.agents[0].ballistics[0].cell_rangefinding = true;
    b.tick = 48;
    b.resume_default_watch(0);
    b
}

fn health(b: &Battle, id: u32) -> i32 {
    b.index_of(id).map_or(0, |i| b.units[i].hp)
}

#[test]
fn a_player_can_post_a_sentry_without_default_area_guard() {
    let mut b = patrol(5);
    b.interrupt_watch(0);
    b.abilities.rows[0].guard_area = false;
    assert!(!b.is_area_watch(0));
    assert_eq!(b.order_guard(&[1], false), 1);
    for _ in 0..160 {
        b.tick();
    }
    assert!(b.units[0].x > 2);
    assert!(health(&b, 2) < 100);
}

#[test]
fn an_area_guard_leaves_enemies_on_other_ground_alone() {
    use crate::map::terrain::{Grid, LandKind};
    for river in [true, false] {
        let mut b = patrol(2);
        // The whole river is within the reach of the weapon.
        let spec = b.agents[0].spec.as_mut().unwrap();
        spec.range_256 = 3 * 256;
        spec.secondary = None;
        let mut grid = Grid::default();
        grid.resize(20, 5);
        if river {
            for y in 0..5 {
                grid.cells_mut()[y * 20 + 3].land = LandKind::Water;
            }
        }
        assert!(b.bind_terrain(grid));
        for _ in 0..90 {
            b.tick();
        }
        assert_eq!(health(&b, 2) == 100, river);
        if river {
            assert_eq!(b.agents[0].order, Order::Idle);
            // The first one to land is a target.
            (b.units[1].x, b.units[1].y) = (1, 3);
            b.rebuild_occupancy();
            for _ in 0..60 {
                b.tick();
            }
            assert!(health(&b, 2) < 100);
        }
    }
}

#[test]
fn an_area_guard_gives_up_a_target_that_offers_no_firing_position() {
    let mut b = patrol(2);
    b.agents[0].spec.as_mut().unwrap().secondary = None;
    let mut units = b.units.clone();
    // Scenery takes every cell from which the weapon reaches the target.
    for n in (0..9).filter(|&n| n != 4) {
        units.push(Unit {
            id: 10 + n as u32,
            side: crate::battle::SIDE_NEUTRAL,
            kind: KIND_BASE,
            x: 3 + n % 3,
            y: 1 + n / 3,
            hp: 100,
        });
    }
    let mut other = Battle::new(20, 5, units, vec![false; 100]);
    other.seed_scenario(3);
    other.set_passive_search(27, None);
    assert!(other.configure(1, b.agents[0].spec.unwrap()));
    assert!(other.configure_locomotor(1, LocomotorKind::Foot));
    assert!(other.configure_motion(1, 100));
    other.abilities.rows[0].guard_area = true;
    other.agents[0].ballistics[0].cell_rangefinding = true;
    let mut b = other;
    let mut released = false;
    for _ in 0..200 {
        b.tick();
        assert!((b.units[0].x - 2).abs() <= 4, "it stays near its post");
        released |= matches!(b.agents[0].order, Order::Move { x, y } if (x, y) != (2, 2))
            && b.walking_to_post(0);
    }
    assert_eq!(health(&b, 2), 100);
    assert!(released);
}

#[test]
fn a_mission_unit_without_a_placed_guard_watches_its_surroundings() {
    for (guards, scripted, found) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let mut b = patrol(1);
        b.set_campaign(true);
        assert!(b.configure(
            2,
            UnitSpec {
                damage: 0,
                targets: 0,
                secondary: None,
                ..b.agents[0].spec.unwrap()
            }
        ));
        b.abilities.rows[0].guard_area = false;
        b.agents[0].ground_guard = None;
        if guards {
            b.set_infantry_guard_ticks(26, 40, 5, 36);
        }
        if scripted {
            b.set_script_members(&[1]);
        }
        for _ in 0..60 {
            b.tick();
        }
        assert_eq!(b.units[1].hp < 100, found, "{guards} {scripted}");
    }
}

#[test]
fn scanner_discovers_without_extending_fire_or_overriding_guard_range() {
    for (distance, override_range, found) in
        [(9, 0, true), (10, 0, false), (3, 2, true), (4, 2, false)]
    {
        let mut b = patrol(distance);
        assert!(b.configure_guard(1, override_range, false));
        b.visit_ground_guard(0);
        assert_eq!(
            b.agents[0].order == Order::Guard { target: 2 },
            found,
            "{distance}"
        );
        assert!(!b.in_attack_range(0, 1, distance));
        assert_eq!(b.select_engage_weapon(0, 1).unwrap().0, 0);
    }
}

#[test]
fn area_scan_respects_exploration_and_computer_control() {
    for (human, revealed, found) in [
        (true, false, false),
        (false, false, true),
        (true, true, true),
    ] {
        let mut b = patrol(3);
        if !human {
            b.units[0].side = SIDE_ENEMY;
            b.units[1].side = SIDE_PLAYER;
        }
        b.visit_ground_guard_with_sight(0, &|_, x, y| revealed && (x, y) == (5, 2));
        assert_eq!(b.agents[0].order == Order::Guard { target: 2 }, found);
    }
}

#[test]
fn stop_keeps_an_authored_local_post_but_finishing_move_starts_a_new_patrol() {
    let mut b = patrol(3);
    b.scenario_ground_guard(1, 26);
    b.stop(&[1]);
    b.resume_default_watch(0);
    assert!(!b.is_area_watch(0));
    b.agents[0].order = Order::Move { x: 4, y: 2 };
    b.stop(&[1]);
    b.resume_default_watch(0);
    assert!(b.is_area_watch(0));
}

#[test]
fn fractional_patrol_radius_is_doubled_before_rounding_to_search_rings() {
    let mut b = patrol(4);
    assert!(b.configure_guard_256(1, 640, false));
    b.visit_ground_guard(0);
    assert_eq!(b.agents[0].order, Order::Guard { target: 2 });
    assert!(b.agents[0].walk_visited);
    b.agents[0].walk_visited = false;
    b.abilities.rows[0].hold_distance = true;
    assert!(b.area_destination(0, 1).is_some());
    b.units[0].side = SIDE_ENEMY;
    b.units[1].side = SIDE_PLAYER;
    assert!(b.area_destination(0, 1).is_none());
}

#[test]
fn reserving_a_firing_cell_does_not_finish_the_stride() {
    let mut b = patrol(1);
    b.agents[0].move_cooldown = 1;
    assert!(!b.in_attack_range(0, 1, 1));
    b.agents[0].move_cooldown = 0;
    assert!(b.in_attack_range(0, 1, 1));
}
