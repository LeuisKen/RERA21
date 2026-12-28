use super::*;

#[test]
fn saturated_bearings_keep_the_quadrant_on_both_sides_of_south() {
    assert_eq!(bearing(-512, -1), 32766);
    assert_eq!(bearing(-512, 0), 32767);
    assert_eq!(bearing(-512, 1), 32767);
    assert_eq!(bearing(512, 1), 0);
    assert_eq!(bearing(512, -1), 0);
}

fn flight(position: [i32; 3], yaw: u16) -> Missile {
    Missile::new(
        0,
        position,
        yaw,
        Ballistics {
            turn: 100,
            speed_256: 179,
            acceleration_q8: 3 * 256,
            arm: 2,
            ..Ballistics::default()
        },
    )
}

fn flat(_: i32, _: i32) -> Option<Surface> {
    Some(Surface::default())
}

#[test]
fn banked_hardpoint_combines_mount_and_course_before_truncation() {
    use crate::battle::{GunMount, airfield::LaunchAttitude};
    let mount = GunMount {
        flh: [0, 32, 0],
        ..Default::default()
    };
    let mut pose = LaunchAttitude {
        course: 15 * 360,
        pitch: 0,
        roll: -30_000,
    };
    assert_eq!(mount.airborne_offset(20 * 360, pose), [-7, -29, -8]);
    assert_eq!(mount.airborne_offset(21 * 360, pose), [-18, -25, -6]);
    pose.roll = 0;
    assert_eq!(mount.airborne_offset(pose.course, pose), [31, 6, 0]);
    pose.roll = 30_000;
    assert_eq!(mount.airborne_offset(20 * 360, pose), [-7, -29, 8]);
}

#[test]
fn strafing_round_leaves_the_mount_at_primary_speed_and_uses_airframe_aim() {
    let rules = Ballistics {
        turn: 1,
        arm: 2,
        speed_256: 76,
        acceleration_q8: 3 * 256,
        ..Ballistics::default()
    };
    let center = [1024, 1024, 520];
    let mount = [1046, 1046, 520];
    let target = [476, 1497, 0];
    let mut bomb = Missile::new(0, mount, 0, rules);
    assert_eq!(
        bomb.aircraft_release(center, target, rules.speed_256),
        Some(12)
    );
    assert_eq!(bomb.advance(target, Target::Ground, flat), Course::Flying);
    assert_eq!(bomb.position, [1000, 1086, 476]);
    let mut ground = Missile::new(0, mount, 0, rules);
    assert_eq!(ground.advance(target, Target::Ground, flat), Course::Flying);
    assert!(length(ground.delta(mount)) < 6);
    let mut guided = Missile::new(0, mount, 0, Ballistics { turn: 2, ..rules });
    assert_eq!(
        guided.aircraft_release(center, target, rules.speed_256),
        None
    );
    assert_eq!(guided.velocity, [0; 3]);
}

#[test]
fn armed_fuse_and_surface_contact_resolve_together_on_the_target_layer() {
    let aim = [512, 512, 208];
    let mut dive = Missile::new(
        0,
        [512, 512, 248],
        0,
        Ballistics {
            speed_256: 64,
            turn: 1,
            arm: 2,
            ..Ballistics::default()
        },
    );
    dive.age = 3;
    dive.initial_aim = aim;
    dive.velocity = [8 * UNIT, 0, -63 * UNIT];
    let water = |_, _| {
        Some(Surface {
            floor: aim[2],
            deck: None,
        })
    };
    let mut safe = dive;
    safe.age = 1;
    assert_eq!(safe.advance(aim, Target::Ground, water), Course::Impact);
    assert_ne!(safe.position, aim);
    let mut nearby = dive;
    assert_eq!(nearby.advance(aim, Target::Ground, water), Course::Impact);
    assert_eq!(nearby.position, aim);
    let mut far = dive;
    far.position[0] += CELL;
    assert_eq!(far.advance(aim, Target::Ground, water), Course::Impact);
    assert!(far.position[0] > aim[0] + CELL);
    let deck = |_, _| {
        Some(Surface {
            floor: aim[2],
            deck: Some(232),
        })
    };
    assert_eq!(dive.advance(aim, Target::Ground, deck), Course::Impact);
    assert_eq!(dive.position[2], 232);
}

#[test]
fn stationary_air_contact_follows_the_mounted_launcher_from_climb_to_fuse() {
    let mut m = Missile::new(
        0,
        [0, 0, 100],
        270 * 32,
        Ballistics {
            arm: 2,
            turn: 80,
            speed_256: 256,
            acceleration_q8: 3 * 256,
            ..Ballistics::default()
        },
    );
    let target = [1062, 178, 500];
    let mut age = 0;
    for (tick, point) in [
        (1, [3, 0, 119]),
        (5, [33, 3, 222]),
        (10, [135, 17, 303]),
        (15, [327, 48, 303]),
        (20, [584, 89, 367]),
        (25, [907, 146, 454]),
    ] {
        while age < tick {
            assert_eq!(m.advance(target, Target::Airborne, flat), Course::Flying);
            age += 1;
        }
        assert_eq!(m.position, point);
    }
    assert_eq!(m.advance(target, Target::Airborne, flat), Course::Impact);
    assert_eq!(m.position, target);
}

#[test]
fn moving_air_target_can_settle_before_the_intercept() {
    let mut missile = Missile::new(
        0,
        [0, 0, 100],
        9000,
        Ballistics {
            arm: 2,
            turn: 80,
            speed_256: 256,
            acceleration_q8: 3 * 256,
            ..Ballistics::default()
        },
    );
    let station = [1394, -126, 500];
    for age in 1..=29 {
        let target = match age {
            1 => [1373, -111, 500],
            2 => [1373, -112, 500],
            3 => [1375, -114, 500],
            _ => station,
        };
        assert_eq!(
            missile.advance(target, Target::Airborne, flat),
            Course::Flying
        );
        match age {
            1 => assert_eq!(missile.position, [3, 0, 119]),
            9 => assert_eq!(missile.position, [98, -3, 358]),
            18 => assert_eq!(missile.position, [456, -32, 374]),
            27 => assert_eq!(missile.position, [1064, -87, 419]),
            29 => assert_eq!(missile.position, [1230, -105, 457]),
            _ => {}
        }
    }
    assert_eq!(
        missile.advance(station, Target::Airborne, flat),
        Course::Impact
    );
    assert_eq!(missile.position, station);
}

#[test]
fn initial_pitch_uses_height_dead_band_and_launch_heading() {
    let m = flight([0, 0, 100], 270 * 32);
    assert_eq!(m.accelerate([1373, -111, 500]).map(|v| v / UNIT), [3, 0, 1]);
    assert_eq!(m.accelerate([1441, -47, 500]).map(|v| v / UNIT), [3, 0, 0]);
    assert_eq!(m.accelerate([500, 0, 300])[2], 0);
    assert!(m.accelerate([500, 0, 301])[2] > 0);

    let mut m = flight([0, 0, 980], 7642);
    let target = [1045, -976, 0];
    assert_eq!(m.advance(target, Target::Ground, flat), Course::Flying);
    assert_eq!(m.position, [2, 1, 960]);
    assert!(m.velocity[1] < 0);
    for _ in 2..=31 {
        assert_eq!(m.advance(target, Target::Ground, flat), Course::Flying);
    }
    assert_eq!(m.position, [975, -909, 65]);
    assert_eq!(m.advance(target, Target::Ground, flat), Course::Impact);
    assert_eq!(m.position, target);
}

#[test]
fn suspension_changes_guidance_height_without_raising_the_floor() {
    use crate::battle::{KIND_TANK, LocomotorKind, Unit};
    let unit = Unit {
        id: 1,
        side: 0,
        kind: KIND_TANK,
        hp: 100,
        x: 1,
        y: 1,
    };
    let mut b = Battle::new(3, 3, alloc::vec![unit], alloc::vec![false; 9]);
    b.set_campaign(true);
    b.set_hover_suspension(120 << 16, (2 << 16) / 5, 36 << 32, 6);
    assert!(b.configure_locomotor(1, LocomotorKind::Hover));
    for _ in 0..32 {
        b.tick();
        let (_, height) = b.hover_clearances().next().unwrap();
        let floor = b.ground_aim_point(1, 1);
        assert_eq!(
            b.missile_target(Some(0), 1, 1),
            [256, 256, floor[2] + height as i32]
        );
    }
    assert!(b.missile_target(Some(0), 1, 1)[2] > b.ground_aim_point(1, 1)[2]);
}

#[test]
fn level_round_turns_without_lifting_and_still_hits_terrain() {
    let mut low = Missile::new(
        0,
        [0, 0, 209],
        270 * 32,
        Ballistics {
            speed_256: 64,
            turn: 12,
            arm: 2,
            acceleration_q8: 3 * 256,
            level: true,
            ..Ballistics::default()
        },
    );
    let surface = |_, _| {
        Some(Surface {
            floor: 208,
            deck: Some(624),
        })
    };
    for _ in 0..12 {
        assert_eq!(
            low.advance([1536, 256, 208], Target::Ground, surface),
            Course::Flying
        );
        assert_eq!((low.position[2], low.velocity[2]), (209, 0));
    }
    assert!(low.position[0] > 0 && low.position[1] > 0);
    let mut shore = low;
    assert_eq!(
        shore.advance([1536, 256, 208], Target::Ground, |_, _| Some(Surface {
            floor: 312,
            deck: None
        })),
        Course::Impact
    );
    assert_eq!(shore.position[2], 312);
    for _ in 0..40 {
        if low.advance([1536, 256, 208], Target::Ground, surface) == Course::Impact {
            return;
        }
        assert_eq!(low.position[2], 209);
    }
    panic!("level round did not reach the target");
}

#[test]
fn level_cruise_then_dive_on_horizontal_distance() {
    let mut m = flight([0, 0, 320], 205 * 32);
    let target = [1310, -206, 0];
    for tick in 1..=29 {
        assert_eq!(m.advance(target, Target::Ground, flat), Course::Flying);
        match tick {
            1 => assert_eq!(m.position, [1, 3, 338]),
            2 => {
                assert_eq!(m.position, [5, 3, 360]);
                // Reprojection loses a small fraction of nominal speed.
                assert_eq!(length(m.velocity) * 100 / UNIT, 696);
            }
            8 => assert_eq!(m.position, [83, -6, 505]),
            11 => assert_eq!(m.position, [173, -18, 487]),
            19 => assert_eq!(m.velocity[2], 0),
            20 => {
                assert_eq!(m.position, [597, -83, 344]);
                assert!(length(m.delta(target)) > i64::from(3 * CELL));
                assert!(m.velocity[2] < -25 * UNIT);
            }
            29 => assert_eq!(m.position, [1190, -181, 61]),
            _ => {}
        }
    }
    assert_eq!(m.advance(target, Target::Ground, flat), Course::Impact);
}

#[test]
fn terrain_probe_uses_new_heading_and_aircraft_skip_cruise() {
    let mut m = flight([0, 0, 520], 270 * 32);
    let mut direct = m;
    let target = [4, 1500, 520];
    let ridge = |x, y| {
        Some(Surface {
            floor: if (x, y) == (4, 24) { LEVEL } else { 0 },
            deck: None,
        })
    };
    assert_eq!(m.advance(target, Target::Ground, ridge), Course::Flying);
    assert_eq!(m.position, [4, 0, 538]);
    assert!(m.velocity[2] > 0);
    assert_eq!(
        direct.advance(target, Target::Aircraft, ridge),
        Course::Flying
    );
    assert_eq!(direct.position, [4, 0, 520]);
    assert_eq!(direct.velocity[2], 0);
}

#[test]
fn anti_air_sphere_is_strict_and_ground_fuse_arms_separately() {
    let launch = flight([0, 0, 520], 270 * 32);
    let mut edge = launch;
    assert_eq!(
        edge.advance([132, 0, 520], Target::Airborne, flat),
        Course::Flying
    );
    let mut above = launch;
    assert_eq!(
        above.advance([104, 0, 620], Target::Airborne, flat),
        Course::Flying
    );
    let mut air = launch;
    assert_eq!(
        air.advance([131, 0, 520], Target::Airborne, flat),
        Course::Impact
    );
    let mut ground = launch;
    assert_eq!(
        ground.advance([64, 0, 520], Target::Ground, flat),
        Course::Flying
    );
    assert_eq!(
        ground.advance([64, 0, 520], Target::Ground, flat),
        Course::Flying
    );
    assert_eq!(
        ground.advance([64, 0, 520], Target::Ground, flat),
        Course::Impact
    );
}

#[test]
fn a_receding_armed_round_bursts_where_it_passed_the_aim() {
    let mut m = flight([0, 0, 520], 270 * 32);
    m.age = 3;
    m.initial_aim = [0, 0, 520];
    m.last_half_range = 0;
    m.velocity = [100 * UNIT, 0, 0];
    assert_eq!(
        m.advance([600, 0, 520], Target::Ground, flat),
        Course::Impact
    );
    assert_eq!(m.position, [103, 0, 520]);
}

#[test]
fn launch_point_cannot_pull_the_missile_to_a_distant_unit() {
    let mut m = flight([0, 0, 520], 270 * 32);
    let aim = [80, 0, 520];
    for _ in 0..2 {
        assert_eq!(m.advance(aim, Target::Ground, flat), Course::Flying);
    }
    let escaped = [3000, 0, 520];
    assert_eq!(m.advance(escaped, Target::Ground, flat), Course::Impact);
    assert!(m.position[0] < aim[0]);
    assert!(length(m.delta(escaped)) > 10 * i64::from(CELL));
}

#[test]
fn terrain_intercepts_fast_rounds_and_allows_flight_under_a_deck() {
    let mut m = flight([512, 0, 96], 0);
    let bridge = |_, _| {
        Some(Surface {
            floor: 0,
            deck: Some(416),
        })
    };
    assert_eq!(m.contact([0, 0, 96], bridge), Course::Flying);
    assert_eq!(m.contact([512, 0, 420], bridge), Course::Impact);
    assert_eq!(m.position[2], 416);
    let mut m = flight([512, 0, 96], 0);
    assert_eq!(
        m.contact([0, 0, 96], |x, _| Some(Surface {
            floor: if grid_cell(x) == 1 { 208 } else { 0 },
            deck: None,
        })),
        Course::Impact
    );
    assert_eq!(m.position, [256, 0, 208]);
    assert_eq!(m.contact([0, 0, 96], |_, _| None), Course::Expired);
}

#[test]
fn stalled_round_expires_and_extreme_ranges_do_not_overflow() {
    let mut stopped = flight([0, 0, 520], 270 * 32);
    stopped.cap = 0;
    for _ in 0..60 {
        assert_eq!(
            stopped.advance([2000, 0, 520], Target::Ground, flat),
            Course::Flying
        );
    }
    assert_eq!(
        stopped.advance([2000, 0, 520], Target::Ground, flat),
        Course::Expired
    );
    let mut fast = flight([i32::MIN, i32::MAX, 520], u16::MAX);
    fast.cap = u16::MAX;
    fast.accel = 0;
    let _ = fast.advance([i32::MAX, i32::MIN, i32::MAX], Target::Aircraft, flat);
    assert!(length(fast.velocity) > 0);
}

#[test]
fn release_keeps_the_air_contact_before_the_target_moves() {
    let mut shot = flight([0, 0, 100], 270 * 32);
    shot.air_lock = true;
    shot.initial_aim = [900, 0, 1100];
    let moved = [900, 0, 100];
    assert_eq!(shot.advance(moved, Target::Aircraft, flat), Course::Flying);
    assert_eq!(shot.initial_aim, [900, 0, 1100]);
    assert!(shot.position[2] > 100);
}

#[test]
fn safety_fuse_uses_starting_clearance_and_bursts_after_the_move() {
    let terrain = |_: i32, _: i32| {
        Some(Surface {
            floor: 200,
            deck: None,
        })
    };
    let mut shot = flight([0, 0, 800], 0);
    shot.air_lock = true;
    shot.initial_aim = [1500, 0, 600];
    shot.velocity = [30 * UNIT, 0, 0];
    let mut higher = shot;
    let mut tracking = shot;
    let edge = Target::LostAirContact {
        safety_altitude: 600,
    };
    let above = Target::LostAirContact {
        safety_altitude: 601,
    };
    assert_eq!(
        shot.advance(shot.initial_aim, edge, terrain),
        Course::Impact
    );
    assert!(shot.position[2] > 800);
    assert_eq!(
        higher.advance(higher.initial_aim, above, terrain),
        Course::Flying
    );
    assert_eq!(higher.position, shot.position);
    assert_eq!(
        higher.advance(higher.initial_aim, above, terrain),
        Course::Impact
    );
    assert_eq!(
        tracking.advance(tracking.initial_aim, Target::Aircraft, terrain),
        Course::Flying
    );
}

#[test]
fn an_interceptor_without_a_contact_climbs_on_its_existing_heading() {
    let mut shot = flight([0, 0, 400], 0);
    shot.air_lock = true;
    shot.initial_aim = [1500, 0, 600];
    shot.velocity = [30 * UNIT, -15 * UNIT, 2 * UNIT];
    shot.age = 2;
    let start = shot.position;
    let lost = Target::LostAirContact {
        safety_altitude: Battle::DEFAULT_MISSILE_SAFETY_ALTITUDE,
    };
    assert_eq!(shot.advance(shot.initial_aim, lost, flat), Course::Flying);
    let [x, y, rise] = core::array::from_fn(|i| shot.position[i] - start[i]);
    assert!(x > 0 && y < 0 && (x + 2 * y).abs() <= 1);
    assert!((rise as i64 - length([i64::from(x), i64::from(y), 0])).abs() <= 1);
}
