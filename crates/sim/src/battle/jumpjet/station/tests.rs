use super::*;
use crate::battle::jumpjet::tests::craft;

#[test]
fn moving_casualty_spins_until_touchdown_then_slides_to_rest() {
    use crate::battle::{Battle, KIND_INFANTRY, SIDE_PLAYER, Unit};
    use alloc::vec;
    let unit = Unit {
        id: 1,
        side: SIDE_PLAYER,
        kind: KIND_INFANTRY,
        x: 2,
        y: 2,
        hp: 125,
    };
    let mut battle = Battle::new(5, 5, vec![unit], vec![false; 25]);
    let profile = JumpjetProfile {
        climb: 20,
        crash: Some(25),
        balloon_hover: true,
        ..craft()
    };
    assert!(battle.configure_jumpjet(1, profile));
    let a = &mut battle.agents[0];
    a.motion.air_height = 500;
    a.move_cooldown = 2;
    a.motion.jet_leg = FlightLeg {
        station: Approach {
            delta: (73, -37),
            heading: JetHeading::new(44_412),
            demand: 15,
            ..Default::default()
        },
        to_spot: 3,
        remaining: 81,
        velocity: 13,
        cruise: 30,
        ..Default::default()
    };
    let mut fall = battle.infantry_fall(0).unwrap();
    let mut batch = fall;
    assert_eq!(fall.yaw32, JetHeading::new(44_412).yaw());
    assert_eq!(fall.touchdown(), 12);
    let expected = [
        (9, 27, 500),
        (-5, 33, 475),
        (-20, 38, 430),
        (-35, 41, 385),
        (-50, 43, 340),
        (-65, 43, 295),
        (-80, 42, 250),
        (-95, 39, 205),
        (-110, 35, 160),
        (-125, 29, 115),
        (-139, 22, 70),
        (-152, 14, 25),
        (-164, 4, 0),
        (-173, -5, 0),
        (-179, -12, 0),
        (-183, -17, 0),
        (-185, -20, 0),
        (-185, -20, 0),
    ];
    for (age, xyz) in expected.into_iter().enumerate() {
        let (x, y, _) = fall.advance_to(age as u32);
        assert_eq!((x, y, fall.height_at(age as u32)), xyz, "age {age}");
    }
    let parked = batch.advance_to(17);
    assert_eq!(parked, fall.advance_to(17));
    assert_eq!(parked, batch.advance_to(17));
    let (x, y, _) = batch.advance_to(29);
    assert_eq!((x, y), (-185, -20));

    // A direct order retains its horizontal velocity without a station
    // distance. After hovering, the stale velocity must not be reused.
    let leg = &mut battle.agents[0].motion.jet_leg;
    leg.remaining = 0;
    leg.turn = Some(Default::default());
    let mut direct = battle.infantry_fall(0).unwrap();
    let (x0, y0, _) = direct.advance_to(0);
    let (x1, y1, _) = direct.advance_to(1);
    assert_eq!((x1 - x0, y1 - y0), (-14, 6));
    battle.agents[0].motion.jet_leg.turn = None;
    let mut hover = battle.infantry_fall(0).unwrap();
    let (x0, y0, _) = hover.advance_to(0);
    let (x1, y1, _) = hover.advance_to(12);
    assert_eq!((x0, y0), (x1, y1));
}

#[test]
fn long_and_short_hover_approaches_keep_distinct_release_speeds() {
    let profile = JumpjetProfile {
        climb: 20,
        ..craft()
    };
    for (goal, can_fire, expected) in [
        (
            (320, 192),
            true,
            &[
                (1, 1),
                (4, 3),
                (9, 6),
                (15, 10),
                (23, 15),
                (33, 21),
                (45, 28),
                (58, 36),
                (73, 45),
                (90, 55),
                (108, 66),
                (128, 78),
                (150, 91),
                (174, 105),
                (195, 117),
                (213, 128),
                (229, 137),
                (242, 145),
                (253, 151),
                (265, 158),
                (277, 165),
                (287, 171),
                (294, 175),
                (299, 178),
                (301, 179),
                (303, 180),
                (320, 192),
            ][..],
        ),
        (
            (192, 64),
            false,
            &[
                (1, 0),
                (4, 1),
                (9, 2),
                (16, 4),
                (25, 7),
                (36, 10),
                (49, 14),
                (64, 19),
                (81, 24),
                (99, 30),
                (119, 37),
                (141, 45),
                (165, 53),
                (192, 64),
            ][..],
        ),
    ] {
        let mut leg = FlightLeg {
            station: Approach::new(-goal.0, -goal.1, 260, profile),
            to_spot: 2,
            cruise: profile.speed,
            ..Default::default()
        };
        for (i, &position) in expected.iter().enumerate() {
            leg.advance_station(profile);
            assert_eq!(
                leg.station.sample(goal.0, goal.1),
                position,
                "{goal:?} step {}",
                i + 1
            );
            assert_eq!(leg.remaining == 0, i + 1 == expected.len());
            if goal == (320, 192) && i >= 23 {
                assert_eq!(leg.velocity, [6, 3, 3, 3][i - 23]);
            }
        }
        assert_eq!(leg.velocity * 10 <= leg.cruise, can_fire);
        if goal == (320, 192) {
            assert_eq!(leg.station_heading().unwrap().raw(), 22976);
        }
    }
}

#[test]
fn turning_inside_one_cell_uses_the_last_hover_bearing_and_live_delta() {
    let mut heading = JetHeading::new(22976);
    for (dx, dy, expected) in [
        (0, 128, 24071),
        (0, 128, 25158),
        (-1, 127, 26250),
        (-3, 124, 27379),
        (-5, 119, 28545),
        (-7, 114, 29761),
        (-9, 107, 31056),
        (-10, 98, 32442),
        (-10, 87, 33961),
        (-8, 74, 33892),
        (-6, 62, 33773),
        (-4, 48, 33635),
        (-3, 37, 33611),
        (-2, 29, 33486),
        (-1, 24, 33201),
        (0, 22, 32767),
    ] {
        assert_eq!(
            heading.advance(dx, dy, 4),
            expected,
            "remaining ({dx}, {dy})"
        );
    }
    assert!(heading.aligned());
}

#[test]
fn hit_from_hover_restarts_forward_flight_into_another_subcell() {
    let profile = craft();
    let mut leg = FlightLeg {
        station: Approach {
            heading: JetHeading::new(22976),
            ..Default::default()
        },
        cruise: 30,
        to_spot: 2,
        ..Default::default()
    };
    assert!(!leg.redirect_station((64, -64), 2, profile));
    assert!(leg.redirect_station((64, -64), 4, profile));
    let path = [
        (0, 0, 22976),
        (0, 0, 24071),
        (1, 1, 25158),
        (3, 4, 26250),
        (5, 9, 27379),
        (7, 14, 28545),
        (9, 21, 29761),
        (10, 30, 31056),
        (10, 41, 32442),
        (8, 54, 33961),
        (6, 66, 33892),
        (4, 80, 33773),
        (3, 91, 33635),
        (2, 99, 33611),
        (1, 104, 33486),
        (0, 106, 33201),
        (0, 128, 32767),
    ];
    for (i, (dx, dy, raw)) in path.into_iter().enumerate() {
        leg.advance_station(profile);
        assert_eq!(leg.station.sample(64, 64), (64 + dx, -64 + dy), "step {i}");
        assert_eq!(leg.station_heading().unwrap().raw(), raw, "step {i}");
        assert_eq!(leg.remaining == 0, i == path.len() - 1);
        if i == 7 {
            assert!(leg.redirect_station((64 + dx, -64 + dy), 4, profile));
            assert_eq!(leg.velocity, 10);
        }
    }
}

#[test]
fn zero_speed_redirect_keeps_the_occupied_center_while_turning() {
    let mut leg = FlightLeg::default();
    let profile = JumpjetProfile {
        speed: 0,
        ..craft()
    };
    leg.station.face_from_rest(16384, 320, 192);
    for expected in [16384, 17491, 18596, 19701, 20806, 21911] {
        leg.station.turn_at_rest(profile.turn_rate);
        assert_eq!(leg.station.raw_heading(), expected);
    }
    assert!(!leg.redirect_station((0, 0), 2, profile));
    for i in 0..=13 {
        leg.station.turn_at_rest(profile.turn_rate);
        let raw = if i == 0 {
            21911
        } else {
            8315 + (13 - i) * 1045
        };
        assert_eq!(leg.station.raw_heading(), raw);
        assert_eq!((leg.velocity, leg.remaining, leg.to_spot), (0, 0, 0));
    }
}
