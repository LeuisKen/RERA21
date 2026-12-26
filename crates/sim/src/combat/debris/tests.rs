use super::*;

#[test]
fn launch_site_changes_landing_time_without_rerolling_motion() {
    let mut launch = Launch::shp(25 * SCALE, 29 * SCALE, 900, None);
    launch.vertical.1 = launch.vertical.0;
    let run = |site| {
        let mut draws = 0;
        let motion = launch.start_at(site, &mut || {
            draws += 1;
            draws
        });
        let mut f = Flight::new(motion, 0, 0, 208);
        let mut z = [0; 3];
        for height in &mut z {
            *height = f.position().2;
            f.step();
        }
        let mut age = z.len();
        while !f.below(208) && age < 100 {
            f.step();
            age += 1;
        }
        (motion, draws, z, age)
    };
    let (surface, a, z, contact) = run(LaunchSite::Surface);
    let (blast, b, raised, later) = run(LaunchSite::Blast);
    assert_eq!(a, b);
    assert_eq!(
        Motion {
            z: blast.z,
            ..surface
        },
        blast
    );
    assert_eq!((z, contact), ([218, 245, 271], 41));
    assert_eq!((raised, later), ([238, 265, 291], 42));
    launch.voxel = true;
    let voxel = launch.start(&mut || 1);
    assert_eq!(voxel.z, surface.z);
}

#[test]
fn measured_three_piece_launch_keeps_the_body_and_shadow_together() {
    // Captured words beginning at the count draw, then the six words
    // belonging to each launch and finally the explosion selector.
    let mut words = [
        1_016_953_153_u32,
        1_815_723_745,
        327_978_865,
        3_400_500_773,
        1_665_649_698,
        3_738_835_947,
        5_824_720,
        1_737_384_182,
        3_537_378_862,
        3_913_564_789,
        615_389_033,
        3_617_510_740,
        1_769_498_129,
        1_905_018_454,
        3_033_917_039,
        2_468_430_824,
        4_244_515_991,
        3_775_120_508,
        3_697_767_266,
        1_781_225_037,
    ]
    .into_iter();
    let profile = Profile {
        min: 3,
        max: 3,
        explosions: 1,
        pieces: alloc::vec![Launch::shp(25_000, 25_000, 900, Some((220, 600)))],
        ..Profile::default()
    };
    let loss = profile.roll(&mut || words.next().expect("unexpected draw"));
    assert_eq!(words.next(), None);
    assert_eq!(loss.explosion, Some(0));
    assert_eq!(loss.pieces.len(), 3);
    let expected = [(-2, -10, 30, 48), (-18, 9, 27, 38), (-3, -18, 39, 78)];
    for ((index, m), (x, y, z, distance)) in loss.pieces.into_iter().zip(expected) {
        assert_eq!(index, 0);
        assert_eq!(m.delay, 1);
        assert_eq!(m.z, 30 * SCALE);
        assert_eq!((m.vx, m.vy, m.vz), (x * SCALE, y * SCALE, z * SCALE));
        let mut flight = Flight::new(m, 55 * 256, 68 * 256, 208);
        for _ in 0..23 {
            flight.step();
        }
        let (px, py, pz) = flight.position();
        assert_eq!((px, py), (55 * 256 + x * 23, 68 * 256 + y * 23));
        assert_eq!(((pz - 208) * 15 + 52) / 104, distance);
    }
}

#[test]
fn absolute_position_and_velocity_round_separately_before_landing() {
    // Ages count actual updates. Removal of another object can skip a visit.
    // The two bursts originate at a cell centre and a moving subcell point.
    for (x, vx, vy, vz, ages, heights, contact, hit) in [
        (
            14080,
            -2,
            -10,
            30,
            [4, 10, 14, 15, 42],
            [344, 461, 511, 520, 233],
            43,
            (13994, 16978),
        ),
        (
            14080,
            -18,
            9,
            27,
            [4, 10, 14, 15, 38],
            [332, 431, 469, 475, 226],
            39,
            (13378, 17759),
        ),
        (
            14080,
            -3,
            -18,
            39,
            [4, 10, 14, 54, 55],
            [379, 550, 636, 264, 226],
            56,
            (13912, 16400),
        ),
        (
            13418,
            21,
            -4,
            27,
            [4, 10, 14, 15, 38],
            [332, 431, 469, 475, 226],
            39,
            (14237, 17252),
        ),
        (
            13418,
            20,
            -5,
            36,
            [4, 10, 14, 15, 51],
            [367, 521, 595, 610, 217],
            52,
            (14458, 17148),
        ),
    ] {
        let m = Motion {
            z: 30 * SCALE,
            vx: vx * SCALE,
            vy: vy * SCALE,
            vz: vz * SCALE,
            ..Motion::default()
        };
        let mut f = Flight::new(m, x, 68 * 256, 208);
        assert_eq!(f.position(), (x, 68 * 256, 238));
        for age in 1..=contact {
            f.step();
            if let Some(i) = ages.iter().position(|&a| a == age) {
                assert_eq!(f.position().2, heights[i], "vz={vz} age={age}");
            }
            assert_eq!(f.below(208), age == contact, "vz={vz} age={age}");
        }
        assert!(!f.land(208, 0));
        assert_eq!(f.position(), (hit.0, hit.1, 208));
    }
}

#[test]
fn bounce_retains_fractional_motion_and_reverses_spin() {
    let motion = Motion {
        vx: 6 * SCALE,
        vy: -3 * SCALE,
        vz: -5 * SCALE,
        angle: 359 * SCALE,
        spin: SCALE,
        ..Motion::default()
    };
    let mut f = Flight::new(motion, 200, 300, 208);
    assert!(!f.below(208));
    f.step();
    assert!(f.below(208));
    assert_eq!(f.angle, 0);
    let mut slow = f;
    assert!(!slow.land(208, 200));
    assert!(f.land(208, 500));
    assert_eq!(f.position(), (206, 297, 208));
    f.step();
    assert_eq!(f.angle, 359 * SCALE);
    assert_eq!(f.position(), (209, 295, 209));
    f.step();
    assert_eq!(f.position(), (212, 294, 210));
}

#[test]
fn count_sorts_the_reduced_ceiling_and_only_explosion_draws_for_a_singleton() {
    assert_eq!(count(0, 0, &mut || panic!()), 0);
    assert_eq!(count(0, 1, &mut || panic!()), 0);
    assert_eq!(count(3, 3, &mut || 0), 2);
    assert_eq!(pick_piece(1, &mut || panic!()), Some(0));
    let mut words = [3, 2, 7, 9].into_iter();
    let mut next = || words.next().unwrap();
    assert_eq!(pick_piece(3, &mut next), Some(2));
    assert_eq!(pick_explosion(1, false, &mut next), Some(0));
    assert_eq!(pick_explosion(4, true, &mut next), Some(3));
    assert_eq!(words.next(), None);
}

#[test]
fn voxel_lists_wrap_until_the_budget_is_spent_and_zero_lists_do_not_loop() {
    let launch = Launch {
        voxel: true,
        spin: (12_000, 24_000),
        ..Launch::shp(10_000, 28_000, 900, None)
    };
    let mut profile = Profile {
        min: 3,
        max: 4,
        pieces: alloc::vec![launch, launch],
        voxel_maximums: alloc::vec![1, 1],
        ..Profile::default()
    };
    let loss = profile.roll(&mut || 1);
    assert_eq!(loss.pieces.len(), 3);
    for (i, (index, m)) in loss.pieces.into_iter().enumerate() {
        assert_eq!(index, i % 2);
        assert_eq!(m.z, 10 * SCALE);
        assert_eq!(m.spin, 12 * SCALE);
    }
    profile.voxel_maximums.fill(0);
    assert!(profile.roll(&mut || panic!()).pieces.is_empty());
}
