use super::*;

#[test]
fn facing_north_and_east() {
    assert_eq!(facing_from_delta(0, -1), 0);
    assert_eq!(facing_from_delta(1, -1), 1);
    assert_eq!(facing_from_delta(1, 0), 2);
    assert_eq!(facing_from_delta(1, 1), 3);
    assert_eq!(facing_from_delta(0, 1), 4);
    assert_eq!(facing_from_delta(-1, 1), 5);
    assert_eq!(facing_from_delta(-1, 0), 6);
    assert_eq!(facing_from_delta(-1, -1), 7);
}

#[test]
fn raw_map_facing_cardinals_and_wrap() {
    // 0N/64E/128S/192W after 256-period negate → clockwise map facing.
    assert_eq!(map_facing_from_raw(0), 0);
    assert_eq!(map_facing_from_raw(32), 1);
    assert_eq!(map_facing_from_raw(64), 2);
    assert_eq!(map_facing_from_raw(128), 4);
    assert_eq!(map_facing_from_raw(192), 6);
    assert_eq!(map_facing_from_raw(255), 0);
    assert_eq!(map_facing_from_raw(2), 0);
    assert_eq!(map_facing_from_raw(42), 1);
    // Full 256-byte domain stays in 0..7 and matches yaw32 bridge.
    for raw in 0u8..=255 {
        let face = map_facing_from_raw(raw);
        assert!(face < FACINGS, "raw {raw}");
        let yaw = u16::from(raw.wrapping_neg()).wrapping_mul(45);
        assert_eq!(map_facing_from_yaw32(yaw), face, "raw {raw}");
    }
}

#[test]
fn yaw32_eight_way_and_half_step_boundary() {
    // ForceFacing octants (CCW deg×32) → clockwise map facing.
    assert_eq!(map_facing_from_yaw32(0), 0); // N
    assert_eq!(map_facing_from_yaw32(315 * 32), 1); // NE
    assert_eq!(map_facing_from_yaw32(270 * 32), 2); // E
    assert_eq!(map_facing_from_yaw32(225 * 32), 3); // SE
    assert_eq!(map_facing_from_yaw32(180 * 32), 4); // S
    assert_eq!(map_facing_from_yaw32(135 * 32), 5); // SW
    assert_eq!(map_facing_from_yaw32(90 * 32), 6); // W
    assert_eq!(map_facing_from_yaw32(45 * 32), 7); // NW

    // Exact half-octant (22.5°): half-up toward the next SHP bucket, then invert.
    assert_eq!(map_facing_from_yaw32(720), 7); // 22.5° → same as raw 240 after negate
    assert_eq!(map_facing_from_yaw32(719), 0); // just below half-step stays north
    assert_eq!(map_facing_from_yaw32(721), 7);
    assert_eq!(map_facing_from_raw(240), 7);
    assert_eq!(map_facing_from_raw(241), 0);
    // Opposite half-step (337.5°): raw 16 after negate lands on the boundary.
    assert_eq!(map_facing_from_yaw32(10_800), 0);
    assert_eq!(map_facing_from_yaw32(10_799), 1);
    assert_eq!(map_facing_from_raw(16), 0);
    assert_eq!(map_facing_from_raw(17), 1);

    // Seed wrapping_neg(raw)×45 path matches map_facing_from_raw for cardinals.
    for raw in [0u8, 2, 32, 42, 64, 128, 192, 255] {
        let yaw = u16::from(raw.wrapping_neg()).wrapping_mul(45);
        assert_eq!(
            map_facing_from_yaw32(yaw),
            map_facing_from_raw(raw),
            "raw {raw}"
        );
    }
}

#[test]
fn initial_facings_apply_once_then_travel_overrides() {
    let mut initials = HashMap::new();
    initials.insert(1, 0u8);
    initials.insert(2, 32u8);
    initials.insert(3, 64u8);
    initials.insert(4, 128u8);
    initials.insert(5, 192u8);
    initials.insert(6, 255u8);
    let mut motion = Motion::with_initial_facings(initials);
    let first = vec![
        infantry(1, 2, 2),
        infantry(2, 3, 2),
        infantry(3, 4, 2),
        infantry(4, 5, 2),
        infantry(5, 6, 2),
        infantry(6, 7, 2),
    ];
    motion.update(&state_with(0, first.clone()));
    assert_eq!(motion.tracks.get(&1).expect("1").facing, 0);
    assert_eq!(motion.tracks.get(&2).expect("2").facing, 1);
    assert_eq!(motion.tracks.get(&3).expect("3").facing, 2);
    assert_eq!(motion.tracks.get(&4).expect("4").facing, 4);
    assert_eq!(motion.tracks.get(&5).expect("5").facing, 6);
    assert_eq!(motion.tracks.get(&6).expect("6").facing, 0);
    assert!(motion.initial_facings.is_empty());

    // Travel east: same as raw-64 seed facing; overrides only when delta changes it.
    let mut u1 = first[0].clone();
    u1.x = 3;
    u1.stride = 4;
    u1.stride_age = 0;
    motion.update(&state_with(1, vec![u1]));
    assert_eq!(motion.tracks.get(&1).expect("moved").facing, 2);

    // Drop track (e.g. left snapshot), then reappear: must not restore raw 0.
    motion.update(&state_with(2, vec![]));
    assert!(!motion.tracks.contains_key(&1));
    motion.update(&state_with(3, vec![infantry(1, 3, 2)]));
    assert_eq!(motion.tracks.get(&1).expect("reappear").facing, 0);
    assert!(!motion.initial_facings.contains_key(&1));
}

#[test]
fn fogged_id_does_not_consume_until_first_track() {
    let mut initials = HashMap::new();
    initials.insert(9, 192u8);
    let mut motion = Motion::with_initial_facings(initials);
    // Other units visible first: id 9 stays pending (no shroud grab).
    motion.update(&state_with(0, vec![infantry(1, 0, 0)]));
    assert!(motion.initial_facings.contains_key(&9));
    assert_eq!(motion.tracks.get(&1).expect("other").facing, 0);
    motion.update(&state_with(1, vec![infantry(9, 4, 4)]));
    assert_eq!(motion.tracks.get(&9).expect("reveal").facing, 6);
    assert!(!motion.initial_facings.contains_key(&9));
}

#[test]
fn raw_64_192_new_track_matches_same_and_opposite_travel() {
    let mut initials = HashMap::new();
    initials.insert(1, 64u8);
    initials.insert(2, 192u8);
    let mut motion = Motion::with_initial_facings(initials);
    motion.update(&state_with(0, vec![infantry(1, 4, 4), infantry(2, 6, 4)]));
    assert_eq!(motion.tracks.get(&1).expect("east seed").facing, 2);
    assert_eq!(motion.tracks.get(&2).expect("west seed").facing, 6);

    // Same-direction travel keeps seeded facing.
    let mut east = infantry(1, 4, 4);
    east.x = 5;
    east.stride = 4;
    east.stride_age = 0;
    motion.update(&state_with(1, vec![east, infantry(2, 6, 4)]));
    assert_eq!(motion.tracks.get(&1).expect("east travel").facing, 2);

    // Opposite travel overrides west seed to east.
    let mut west = infantry(2, 6, 4);
    west.x = 7;
    west.stride = 4;
    west.stride_age = 0;
    motion.update(&state_with(2, vec![infantry(1, 5, 4), west]));
    assert_eq!(motion.tracks.get(&2).expect("west→east").facing, 2);
    assert_eq!(motion.tracks.get(&1).expect("hold").facing, 2);
}

#[test]
fn default_motion_without_initials_stays_north_until_travel() {
    let mut motion = Motion::default();
    motion.update(&state_with(0, vec![infantry(8, 1, 1)]));
    assert_eq!(motion.tracks.get(&8).expect("spawn").facing, 0);
    let mut u = infantry(8, 1, 1);
    u.y = 2;
    u.stride = 3;
    motion.update(&state_with(1, vec![u]));
    assert_eq!(motion.tracks.get(&8).expect("south").facing, 4);
}

#[test]
fn teleport_vs_adjacent() {
    assert!(!is_stride_teleport(1, 0));
    assert!(!is_stride_teleport(-1, 0));
    assert!(!is_stride_teleport(1, 1));
    assert!(is_stride_teleport(2, 0));
    assert!(is_stride_teleport(0, -3));
}

#[test]
fn stride_map_point_is_linear_no_brake() {
    let start = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.0);
    assert_eq!(start, (3.0, 4.0));
    let end = stride_map_point(3.0, 4.0, 4.0, 4.0, 1.0);
    assert_eq!(end, (4.0, 4.0));
    let mid = stride_map_point(0.0, 0.0, 10.0, 0.0, 0.5);
    assert!((mid.0 - 5.0).abs() < 1e-12);
    let q = stride_map_point(0.0, 0.0, 1.0, 0.0, 0.25);
    assert!((q.0 - 0.25).abs() < 1e-12);
}

#[test]
fn adjacent_strides_keep_uniform_velocity() {
    let before = stride_map_point(0.0, 0.0, 1.0, 0.0, 0.9);
    let at_end = stride_map_point(0.0, 0.0, 1.0, 0.0, 1.0);
    let at_start = stride_map_point(1.0, 0.0, 2.0, 0.0, 0.0);
    let after = stride_map_point(1.0, 0.0, 2.0, 0.0, 0.1);
    assert!((at_end.0 - 1.0).abs() < 1e-12);
    assert!((at_start.0 - 1.0).abs() < 1e-12);
    assert!((at_end.0 - before.0 - (after.0 - at_start.0)).abs() < 1e-12);

    let dur = 4u16;
    let mut samples = Vec::new();
    for cell in 0..3 {
        let start_tick = cell * u32::from(dur);
        for e in 0..u32::from(dur) {
            for &alpha in &[0.0, 0.5] {
                let p = stride_progress(start_tick + e, start_tick, dur, alpha);
                let pt = stride_map_point(f64::from(cell), 0.0, f64::from(cell + 1), 0.0, p);
                samples.push(pt.0);
            }
        }
    }
    for i in 1..samples.len() {
        assert!(
            samples[i] + 1e-12 >= samples[i - 1],
            "monotonic {} → {}",
            samples[i - 1],
            samples[i]
        );
    }
    let d0 = samples[1] - samples[0];
    let d1 = samples[3] - samples[2];
    assert!((d0 - d1).abs() < 1e-12);
}

#[test]
fn stride_age_anchors_mid_batch_progress() {
    // Moved at tick 10 (stride 10), drawn at tick 14 (age 4) → progress 0.4.
    let hitch_start = stride_step_start_tick(14, 4);
    assert_eq!(hitch_start, 10);
    let hitch_p = stride_progress(14, hitch_start, 10, 0.0);
    assert!((hitch_p - 0.4).abs() < 1e-12);
    let hitch_x = stride_map_point(3.0, 0.0, 4.0, 0.0, hitch_p).0;
    assert!((hitch_x - 3.4).abs() < 1e-12);
    assert!(hitch_x > 3.0 + 1e-9);
}

#[test]
fn project_frac_continuous_at_cell_joint() {
    let flat = |x: i32, y: i32| ((x - y) * 30, (x + y) * 15);
    let map_end = stride_map_point(2.0, 4.0, 3.0, 4.0, 1.0);
    let map_start = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.0);
    let a = project_map_frac(flat, map_end.0, map_end.1);
    let b = project_map_frac(flat, map_start.0, map_start.1);
    assert!((a.0 - b.0).abs() < 1e-9);
    assert!((a.1 - b.1).abs() < 1e-9);

    let mid_map = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.5);
    let mid_screen = project_map_frac(flat, mid_map.0, mid_map.1);
    let p3 = flat(3, 4);
    let p4 = flat(4, 4);
    let expected_x = (f64::from(p3.0) + f64::from(p4.0)) * 0.5;
    let expected_y = (f64::from(p3.1) + f64::from(p4.1)) * 0.5;
    assert!((mid_screen.0 - expected_x).abs() < 1e-9);
    assert!((mid_screen.1 - expected_y).abs() < 1e-9);
}

#[test]
fn motion_update_tracks_stride_and_facing_east() {
    let mut motion = Motion::default();
    let u0 = UnitDto {
        id: 1,
        side: 0,
        kind: 0,
        x: 3,
        y: 4,
        hp: 100,
        type_id: Some("E1".into()),
        max_hp: Some(100),
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    };
    let s0 = state_with(0, vec![u0.clone()]);
    motion.update(&s0);
    let mut u1 = u0.clone();
    u1.x = 4;
    u1.stride = 8;
    u1.stride_age = 2;
    let s1 = state_with(12, vec![u1]);
    motion.update(&s1);
    let track = motion.tracks.get(&1).expect("track");
    assert_eq!(track.cell_x, 4);
    assert_eq!(track.cell_y, 4);
    assert_eq!(track.from_x, 3.0);
    assert_eq!(track.from_y, 4.0);
    assert_eq!(track.start_tick, 10); // 12 - 2
    assert_eq!(track.stride_dur, 8);
    assert_eq!(track.facing, 2); // +x = east
    assert!(track.moving);

    // Mid-stride progress at tick 12 age 2 → (2+0)/8 = 0.25
    let p = stride_progress(12, track.start_tick, track.stride_dur, 0.0);
    assert!((p - 0.25).abs() < 1e-12);
    let pt = stride_map_point(track.from_x, track.from_y, 4.0, 4.0, p);
    assert!((pt.0 - 3.25).abs() < 1e-12);
}

#[test]
fn motion_teleport_snaps_without_lerp() {
    let mut motion = Motion::default();
    let u0 = UnitDto {
        id: 7,
        side: 0,
        kind: 1,
        x: 1,
        y: 1,
        hp: 240,
        type_id: Some("MTNK".into()),
        max_hp: None,
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    };
    motion.update(&state_with(0, vec![u0.clone()]));
    let mut u1 = u0;
    let heading = motion.tracks[&7].facing;
    motion.note_warp(7, 2, 1, 1);
    u1.x = 2;
    motion.update(&state_with(1, vec![u1.clone()]));
    assert_eq!(motion.tracks[&7].facing, heading);
    assert!(!motion.tracks[&7].moving);
    u1.x = 5;
    u1.y = 1;
    u1.stride = 10;
    motion.update(&state_with(5, vec![u1]));
    let track = motion.tracks.get(&7).expect("track");
    assert_eq!(track.from_x, 5.0);
    assert_eq!(track.cell_x, 5);
    assert!(!track.moving);
    assert_eq!(track.stride_dur, 0);
    // Multi-cell snap still records travel facing from overall delta (+x).
    assert_eq!(track.facing, 2);
}

#[test]
fn eight_way_travel_then_stop_keeps_facing_and_zeros_walk_frame() {
    let steps: [(i32, i32, u8); 8] = [
        (0, -1, 0),
        (1, -1, 1),
        (1, 0, 2),
        (1, 1, 3),
        (0, 1, 4),
        (-1, 1, 5),
        (-1, 0, 6),
        (-1, -1, 7),
    ];
    for (i, &(dx, dy, want_face)) in steps.iter().enumerate() {
        let mut motion = Motion::default();
        let id = 10 + i as u32;
        let u0 = infantry(id, 8, 8);
        motion.update(&state_with(0, vec![u0.clone()]));
        let mut u1 = u0.clone();
        u1.x = 8 + dx;
        u1.y = 8 + dy;
        u1.stride = 6;
        u1.stride_age = 1;
        motion.update(&state_with(4, vec![u1.clone()]));
        {
            let track = motion.tracks.get(&id).expect("moving track");
            assert_eq!(track.facing, want_face);
            assert!(track.moving);
            let (mx, my, _, face, frame) = sample_track(track, 4, 0.0, &u1);
            assert_eq!(face, want_face);
            assert!(frame > 0, "walk frame while moving");
            assert!((mx - f64::from(8)).abs() > 1e-9 || (my - f64::from(8)).abs() > 1e-9);
        }
        // Stop: same cell, stride cooldown cleared → idle stand.
        let mut u2 = u1;
        u2.stride = 0;
        u2.stride_age = 0;
        motion.update(&state_with(20, vec![u2.clone()]));
        let track = motion.tracks.get(&id).expect("idle track");
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        assert_eq!(track.facing, want_face, "idle keeps last travel face");
        let (_mx, _my, _, face, frame) = sample_track(track, 20, 0.0, &u2);
        assert_eq!(face, want_face);
        assert_eq!(frame, 0, "walk frame resets on stand");
        assert_eq!(track.facing, want_face);
    }
}

#[test]
fn walking_phase_survives_hidden_steps_and_interpolation_but_not_a_stop() {
    let mut motion = Motion::default();
    let mut u = infantry(3, 9, 5);
    u.stride = 25;
    u.stride_age = 24;
    let state = state_with(90, vec![u.clone()]);
    motion.sync_snapshot(&state, |_, _, _| 0, |_| Some((2, Some((77, 6)))));
    for alpha in [0.0, 0.25, 1.0] {
        let (_, _, _, facing, phase) = sample_track(&motion.tracks[&3], 90, alpha, &u);
        assert_eq!((facing, phase), (6, 78));
    }
    u.stride = 0;
    u.stride_age = 0;
    motion.sync_snapshot(
        &state_with(91, vec![u.clone()]),
        |_, _, _| 0,
        |_| Some((2, Some((78, 6)))),
    );
    assert_eq!(sample_track(&motion.tracks[&3], 91, 0.0, &u).4, 79);
    motion.update(&state_with(92, vec![u.clone()]));
    assert_eq!(sample_track(&motion.tracks[&3], 92, 0.0, &u).4, 0);
    assert_eq!(motion.tracks[&3].idle_since, 92);
}

#[test]
fn stride_gap_same_cell_keeps_facing_without_walk() {
    let mut motion = Motion::default();
    let u0 = infantry(3, 2, 5);
    motion.update(&state_with(0, vec![u0.clone()]));
    let mut u1 = u0.clone();
    u1.x = 3;
    u1.y = 5;
    u1.stride = 8;
    u1.stride_age = 0;
    motion.update(&state_with(1, vec![u1.clone()]));
    assert_eq!(motion.tracks.get(&3).expect("east").facing, 2);

    // Same cell while stride still live: facing held across the cooldown gap.
    let mut u_cool = u1.clone();
    u_cool.stride = 3;
    u_cool.stride_age = 5;
    motion.update(&state_with(6, vec![u_cool.clone()]));
    {
        let track = motion.tracks.get(&3).expect("cooldown");
        assert_eq!(track.cell_x, 3);
        assert_eq!(track.facing, 2);
        let (_mx, _my, _, face, _) = sample_track(track, 6, 0.0, &u_cool);
        assert_eq!(face, 2);
    }

    // Empty stride window: still on cell, stride 0 → stand, face unchanged.
    let mut u_idle = u_cool;
    u_idle.stride = 0;
    u_idle.stride_age = 0;
    motion.update(&state_with(10, vec![u_idle.clone()]));
    let track = motion.tracks.get(&3).expect("gap");
    assert!(!track.moving);
    assert_eq!(track.stride_dur, 0);
    assert_eq!(track.facing, 2);
    let (_mx, _my, _, face, frame) = sample_track(track, 10, 0.0, &u_idle);
    assert_eq!(face, 2);
    assert_eq!(frame, 0);
}

#[test]
fn batched_multi_cell_step_snaps_but_keeps_travel_facing() {
    let mut motion = Motion::default();
    let u0 = infantry(9, 4, 4);
    motion.update(&state_with(0, vec![u0.clone()]));
    // Host batch skipped intermediate cells: +2 east in one snapshot.
    let mut u1 = u0;
    u1.x = 6;
    u1.y = 4;
    u1.stride = 8;
    u1.stride_age = 2;
    motion.update(&state_with(8, vec![u1.clone()]));
    let track = motion.tracks.get(&9).expect("batch");
    assert_eq!(track.cell_x, 6);
    assert_eq!(track.cell_y, 4);
    assert_eq!(track.from_x, 6.0);
    assert_eq!(track.from_y, 4.0);
    assert!(!track.moving);
    assert_eq!(track.stride_dur, 0);
    assert_eq!(track.facing, 2);
    let (mx, my, _, face, frame) = sample_track(track, 8, 0.0, &u1);
    assert_eq!((mx, my), (6.0, 4.0));
    assert_eq!(face, 2);
    assert_eq!(frame, 0);
    assert!(is_stride_teleport(2, 0));

    // Diagonal multi-cell batch → NE facing from overall delta.
    let mut u2 = u1;
    u2.x = 8;
    u2.y = 2;
    motion.update(&state_with(9, vec![u2]));
    let track = motion.tracks.get(&9).expect("diag batch");
    assert_eq!(track.facing, 1);
    assert_eq!(track.from_x, 8.0);
    assert!(!track.moving);
}

#[test]
fn target_click_flash_starts_once_and_expires() {
    let mut motion = Motion::default();
    let u = infantry(1, 2, 2);
    motion.update(&state_with(10, vec![u.clone()]));
    assert_eq!(motion.tracks.get(&1).expect("track").flash_start, None);

    motion.flash_object(1, 10);
    motion.update(&state_with(10, vec![u.clone()]));
    let track = motion.tracks.get(&1).expect("armed");
    assert_eq!(track.flash_start, Some(10));
    let lit = (10..20).map(|tick| flash_q8_at(10, tick) == FLASH_Q8_ON);
    assert!(lit.eq([
        true, true, false, false, true, true, false, false, false, false
    ]));
    assert!(!flash_finished(10, 16));
    assert!(flash_finished(10, 17));

    motion.update(&state_with(17, vec![u.clone()]));
    assert_eq!(motion.tracks.get(&1).expect("done").flash_start, None);

    motion.update(&state_with(18, vec![u]));
    assert_eq!(motion.tracks.get(&1).expect("no replay").flash_start, None);
}

#[test]
fn each_restored_dose_restarts_the_flash_of_a_live_track() {
    let mut motion = Motion::default();
    let u = infantry(1, 2, 2);
    motion.flash_object(1, 9);
    assert!(motion.tracks.is_empty());
    motion.update(&state_with(10, vec![u.clone()]));
    for tick in [10, 13] {
        motion.flash_object(1, tick);
        let land = flat_land();
        let pose =
            |now| motion.poses(&state_with(now, vec![u.clone()]), &land, (0, 0), 0.0)[0].flash_q8;
        assert_eq!(
            [pose(tick), pose(tick + 2), pose(tick + 4)],
            [FLASH_Q8_ON, 0, FLASH_Q8_ON]
        );
    }
    motion.update(&state_with(20, vec![u]));
    assert_eq!(motion.tracks[&1].flash_start, None);
}

/// Sync one unit at `tick` and report whether its body is drawn bright.
fn lit_at(motion: &mut Motion, unit: &UnitDto, tick: u32) -> bool {
    let state = state_with(tick, vec![unit.clone()]);
    motion.update(&state);
    motion.poses(&state, &flat_land(), (0, 0), 0.0)[0].flash_q8 == FLASH_Q8_ON
}

#[test]
fn scripted_flash_runs_for_its_whole_duration_in_pairs_of_steps() {
    let mut building = infantry(2, 1, 1);
    building.kind = 2;
    for mut u in [infantry(1, 1, 1), building] {
        let mut motion = Motion::default();
        u.flash_until = 30;
        for tick in 11..40 {
            let left = 30u32.saturating_sub(tick + 1);
            let lit = lit_at(&mut motion, &u, tick);
            assert_eq!(lit, matches!(left % 4, 2 | 3), "tick {tick}");
            // The click clock stays idle.
            assert_eq!(motion.tracks[&u.id].flash_start, None);
        }
    }
}

#[test]
fn late_discovery_joins_the_running_scripted_flash() {
    let mut u = infantry(1, 1, 1);
    u.flash_until = 100;
    let mut watched = Motion::default();
    let mut late = Motion::default();
    for tick in 0..110 {
        let lit = lit_at(&mut watched, &u, tick);
        if tick >= 61 {
            assert_eq!(lit_at(&mut late, &u, tick), lit, "tick {tick}");
        }
    }
    // Lost in the shroud and found again, still on the same clock.
    late.update(&state_with(110, vec![]));
    u.flash_until = 120;
    assert!(lit_at(&mut late, &u, 113));
    assert!(!lit_at(&mut late, &u, 115));

    // Even before the first sync gives the unit a track.
    let state = state_with(113, vec![u]);
    let poses = Motion::default().poses(&state, &flat_land(), (0, 0), 0.0);
    assert_eq!(poses[0].flash_q8, FLASH_Q8_ON);
}

#[test]
fn click_and_scripted_flashes_keep_separate_clocks() {
    let mut motion = Motion::default();
    let mut u = infantry(1, 1, 1);
    u.flash_until = 41;
    // 20 steps left: the scripted flash is in its normal pair.
    assert!(!lit_at(&mut motion, &u, 20));
    motion.flash_object(1, 20);
    assert!(lit_at(&mut motion, &u, 20));
    // A later scripted end neither restarts nor prolongs the click.
    u.flash_until = 60;
    let _ = lit_at(&mut motion, &u, 23);
    assert_eq!(motion.tracks[&1].flash_start, Some(20));
    // The click is over. The scripted flash goes on to its own end.
    assert!(!lit_at(&mut motion, &u, 27));
    assert_eq!(motion.tracks[&1].flash_start, None);
    assert!(lit_at(&mut motion, &u, 57));
    assert!(!lit_at(&mut motion, &u, 60));
    // A click alone still plays after the scripted flash.
    motion.flash_object(1, 61);
    assert!(lit_at(&mut motion, &u, 61));
}

#[test]
fn expired_and_dead_units_never_flash() {
    let mut motion = Motion::default();
    let mut missed = infantry(3, 0, 0);
    missed.flash_until = 8;
    assert!(!lit_at(&mut motion, &missed, 8));
    assert!(!lit_at(&mut motion, &missed, 9));

    let mut dead = infantry(4, 4, 4);
    dead.hp = 0;
    dead.flash_until = 20;
    let state = state_with(17, vec![dead]);
    motion.update(&state);
    let poses = motion.poses(&state, &flat_land(), (0, 0), 0.0);
    assert!(poses.is_empty());
}

#[test]
fn target_click_skip_frames_and_stopped_clock() {
    let mut motion = Motion::default();
    let u = infantry(5, 3, 3);
    motion.update(&state_with(0, vec![u.clone()]));
    motion.flash_object(5, 0);
    assert_eq!(motion.tracks.get(&5).expect("arm").flash_start, Some(0));

    // Skip several ticks in one update: absolute start keeps phase.
    motion.update(&state_with(5, vec![u.clone()]));
    assert_eq!(motion.tracks.get(&5).expect("skip").flash_start, Some(0));
    // Two of seven steps remain: the second lit pair.
    assert_eq!(flash_q8_at(0, 5), FLASH_Q8_ON);

    // Stop-clock: same tick again does not advance or restart.
    motion.update(&state_with(5, vec![u.clone()]));
    assert_eq!(motion.tracks.get(&5).expect("pause").flash_start, Some(0));
    let land = flat_land();
    let poses = motion.poses(&state_with(5, vec![u.clone()]), &land, (0, 0), 0.0);
    assert_eq!(poses[0].flash_q8, FLASH_Q8_ON);

    // New click after finish.
    motion.update(&state_with(12, vec![u.clone()]));
    assert_eq!(motion.tracks.get(&5).expect("ended").flash_start, None);
    motion.flash_object(5, 13);
    motion.update(&state_with(13, vec![u]));
    assert_eq!(motion.tracks.get(&5).expect("rearm").flash_start, Some(13));
}

#[test]
fn target_click_poses_expose_flash_q8_for_body_blit() {
    let mut motion = Motion::default();
    let u = infantry(6, 1, 1);
    motion.update(&state_with(20, vec![u.clone()]));
    motion.flash_object(6, 20);
    let land = flat_land();
    let on = motion.poses(&state_with(20, vec![u.clone()]), &land, (0, 0), 0.0);
    assert_eq!(on[0].flash_q8, FLASH_Q8_ON);
    let off = motion.poses(&state_with(23, vec![u]), &land, (0, 0), 0.0);
    assert_eq!(off[0].flash_q8, 0);
}

#[test]
fn update_same_tick_remove_reappear_clears_flash() {
    let mut motion = Motion::default();
    let u = infantry(11, 2, 2);
    // Arm a click play, then drop from fog at the same sim tick.
    motion.update(&state_with(15, vec![u.clone()]));
    motion.flash_object(11, 15);
    assert_eq!(motion.tracks.get(&11).expect("armed").flash_start, Some(15));
    motion.update(&state_with(15, vec![]));
    assert!(!motion.tracks.contains_key(&11));

    // Reappear same tick: recycled id must not inherit the prior flash play.
    motion.update(&state_with(15, vec![u.clone()]));
    let track = motion.tracks.get(&11).expect("reappear");
    assert_eq!(track.flash_start, None);
    assert_eq!(track.cell_x, 2);
    assert_eq!(track.cell_y, 2);

    // A fresh click after recycle still arms normally.
    motion.flash_object(11, 15);
    motion.update(&state_with(15, vec![u]));
    assert_eq!(motion.tracks.get(&11).expect("rearm").flash_start, Some(15));
}

#[test]
fn update_case_only_type_id_keeps_track_and_string() {
    let mut motion = Motion::default();
    let mut u = infantry(12, 4, 4);
    u.type_id = Some("E1".into());
    motion.update(&state_with(1, vec![u.clone()]));
    let ptr_before = motion.tracks.get(&12).expect("spawn").type_id.as_ptr();
    let face_before = motion.tracks.get(&12).expect("spawn").facing;

    // Case-only change: no morph reset; reuse stored uppercase String.
    u.type_id = Some("e1".into());
    motion.update(&state_with(2, vec![u.clone()]));
    let track = motion.tracks.get(&12).expect("same");
    assert_eq!(track.type_id, "E1");
    assert_eq!(track.type_id.as_ptr(), ptr_before);
    assert_eq!(track.facing, face_before);
    assert!(!track.moving);
    assert_eq!(track.flash_start, None);

    // Whitespace-trimmed equivalent also keeps the buffer.
    u.type_id = Some("  E1  ".into());
    motion.update(&state_with(3, vec![u]));
    let track = motion.tracks.get(&12).expect("trim");
    assert_eq!(track.type_id.as_ptr(), ptr_before);
    assert_eq!(track.type_id, "E1");
}

#[test]
fn update_real_morph_resets_pose_and_flash() {
    let mut motion = Motion::default();
    let mut u = infantry(13, 3, 3);
    motion.update(&state_with(5, vec![u.clone()]));
    motion.flash_object(13, 5);
    // Start a stride so morph must clear walk state.
    u.x = 4;
    u.stride = 6;
    u.stride_age = 0;
    motion.update(&state_with(6, vec![u.clone()]));
    {
        let track = motion.tracks.get(&13).expect("moving");
        assert!(track.moving);
        assert_eq!(track.facing, 2);
        assert_eq!(track.flash_start, Some(5));
        assert_eq!(track.type_id, "E1");
    }

    // Real type change: snap pose (no inherited walk/flash start); store new name.
    u.type_id = Some("e2".into());
    u.stride = 0;
    u.stride_age = 0;
    motion.update(&state_with(7, vec![u.clone()]));
    let track = motion.tracks.get(&13).expect("morph");
    assert_eq!(track.type_id, "E2");
    assert_eq!(track.cell_x, 4);
    assert_eq!(track.from_x, 4.0);
    assert!(!track.moving);
    assert_eq!(track.stride_dur, 0);
    assert_eq!(track.facing, 0); // snap facing; scene facing already consumed
    assert_eq!(track.flash_start, None);

    // Kind change alone is also a recycle/morph.
    motion.flash_object(13, 7);
    u.kind = 1;
    motion.update(&state_with(8, vec![u]));
    let track = motion.tracks.get(&13).expect("kind morph");
    assert_eq!(track.kind, 1);
    assert_eq!(track.type_id, "E2");
    assert_eq!(track.facing, 0);
    assert!(!track.moving);
    assert_eq!(track.flash_start, None);
}

#[test]
fn update_march_keeps_click_flash_overlay() {
    let mut motion = Motion::default();
    let mut u = infantry(14, 5, 5);
    motion.update(&state_with(10, vec![u.clone()]));

    // Click highlight while standing.
    motion.flash_object(14, 10);
    motion.update(&state_with(10, vec![u.clone()]));
    assert_eq!(motion.tracks.get(&14).expect("flash").flash_start, Some(10));

    // Begin east stride without resetting the in-flight click play.
    u.x = 6;
    u.stride = 8;
    u.stride_age = 0;
    motion.update(&state_with(11, vec![u.clone()]));
    let track = motion.tracks.get(&14).expect("march");
    assert!(track.moving);
    assert_eq!(track.facing, 2);
    assert_eq!(track.flash_start, Some(10));
    assert_eq!(flash_q8_at(10, 11), FLASH_Q8_ON);

    let land = flat_land();
    let poses = motion.poses(&state_with(11, vec![u.clone()]), &land, (0, 0), 0.0);
    assert_eq!(poses.len(), 1);
    assert_eq!(poses[0].flash_q8, FLASH_Q8_ON);
    assert!(poses[0].frame > 0, "walk frame while marching");
    assert_eq!(poses[0].facing, 2);

    // Mid-stride progress still overlays the same click phase.
    let (_mx, _my, _, face, frame) = sample_track(track, 11, 0.0, &u);
    assert_eq!(face, 2);
    assert!(frame > 0);
    assert_eq!(flash_q8_at(10, 13), 0); // restore slot under the stride
}

#[test]
fn doorway_birth_skips_door_lerps_from_real_door() {
    let mut motion = Motion::default();
    // Host noted the barracks door; first sample already at exterior mid-stride.
    motion.note_doorway_births([(21, 7, 5)]);
    let mut u = infantry(21, 7, 6);
    u.stride = 8;
    u.stride_age = 2;
    motion.update(&state_with(20, vec![u.clone()]));
    let track = motion.tracks.get(&21).expect("exit");
    assert_eq!(track.from_x, 7.0);
    assert_eq!(track.from_y, 5.0);
    assert_eq!(track.cell_x, 7);
    assert_eq!(track.cell_y, 6);
    assert_eq!(track.start_tick, 18);
    assert_eq!(track.stride_dur, 8);
    assert!(track.moving);
    assert_eq!(track.facing, 4); // south door→exterior
    assert!(!motion.doorway_births.contains_key(&21));

    let p = stride_progress(20, track.start_tick, track.stride_dur, 0.0);
    assert!((p - 0.25).abs() < 1e-12);
    let (mx, my, _, face, frame) = sample_track(track, 20, 0.0, &u);
    assert!((mx - 7.0).abs() < 1e-12);
    assert!((my - 5.25).abs() < 1e-12, "must not flash at exterior y=6");
    assert_eq!(face, 4);
    assert!(frame > 0);
}

#[test]
fn doorway_birth_idle_outside_catch_up_and_opening_untouched() {
    let mut motion = Motion::default();
    // Opening escort: no doorway note → snap at cell (no fake door walk).
    motion.update(&state_with(0, vec![infantry(1, 3, 3)]));
    let open = motion.tracks.get(&1).expect("opening");
    assert_eq!(open.from_x, 3.0);
    assert_eq!(open.from_y, 3.0);
    assert!(!open.moving);
    assert_eq!(open.stride_dur, 0);

    // Trained infantry first seen idle outside after skipping the whole exit.
    motion.note_doorway_births([(22, 7, 5)]);
    motion.update(&state_with(40, vec![infantry(22, 7, 6)]));
    let track = motion.tracks.get(&22).expect("catch-up");
    assert_eq!((track.from_x, track.from_y), (7.0, 5.0));
    assert_eq!((track.cell_x, track.cell_y), (7, 6));
    assert_eq!(track.start_tick, 40);
    assert_eq!(track.stride_dur, 1);
    assert!(track.moving);
    assert_eq!(track.facing, 4);
    let (mx, my, _, _, _) = sample_track(track, 40, 0.0, &infantry(22, 7, 6));
    assert!((mx - 7.0).abs() < 1e-12);
    assert!((my - 5.0).abs() < 1e-12, "alpha 0 starts on the door");
}

#[test]
fn doorway_birth_still_on_door_and_non_adjacent_snap() {
    let mut motion = Motion::default();
    // First sample still on the door: ordinary snap, birth consumed.
    motion.note_doorway_births([(23, 7, 5)]);
    motion.update(&state_with(1, vec![infantry(23, 7, 5)]));
    let at_door = motion.tracks.get(&23).expect("door");
    assert_eq!(at_door.from_x, 7.0);
    assert_eq!(at_door.from_y, 5.0);
    assert!(!at_door.moving);
    assert!(!motion.doorway_births.contains_key(&23));

    // Non-adjacent first sight: refuse slide, snap at cell.
    motion.note_doorway_births([(24, 7, 5)]);
    motion.update(&state_with(2, vec![infantry(23, 7, 5), infantry(24, 9, 6)]));
    let far = motion.tracks.get(&24).expect("far");
    assert_eq!(far.from_x, 9.0);
    assert_eq!(far.from_y, 6.0);
    assert!(!far.moving);
    assert_eq!(far.stride_dur, 0);

    // Note after track exists is ignored (no stale re-seed on reappear).
    motion.note_doorway_births([(23, 0, 0)]);
    assert!(!motion.doorway_births.contains_key(&23));
}

fn infantry(id: u32, x: i32, y: i32) -> UnitDto {
    UnitDto {
        id,
        side: 0,
        kind: 0,
        x,
        y,
        hp: 100,
        type_id: Some("E1".into()),
        max_hp: Some(100),
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

fn flat_land() -> Terrain {
    crate::terrain::test_terrain_with_map(
        16,
        16,
        [0, 0, 14, 14],
        vec![(1, 1, 0, 0), (2, 2, 0, 0), (3, 3, 0, 0), (4, 4, 0, 0)],
    )
}

fn vehicle(id: u32, x: i32, y: i32) -> UnitDto {
    UnitDto {
        kind: KIND_VEHICLE,
        type_id: Some("MTNK".into()),
        ..infantry(id, x, y)
    }
}

#[test]
fn air_height_lifts_the_pick_point_and_preserves_ground_projection() {
    let motion = Motion::default();
    let land = flat_land();
    let mut aircraft = vehicle(1, 4, 4);
    let cam = (10, 60);
    let (x, y) = map_to_screen(&land, 4.0, 4.0, cam, 0.0);
    for height in [0, 10, 500, 750, 0] {
        aircraft.air_height = height;
        let state = state_with(1, vec![aircraft.clone()]);
        let pose = motion.poses(&state, &land, cam, 0.0)[0];
        assert_eq!((pose.x, pose.y + air_lift(height)), (x, y));
    }
    assert_eq!(air_lift(500), 72);
    assert_eq!(air_lift(750), 108);
}

#[test]
fn hover_rounds_the_combined_height_without_sliding_the_shadow_or_pointer_cell() {
    let motion = Motion::default();
    let land = crate::terrain::test_terrain_with_map(16, 16, [0, 0, 14, 14], vec![(4, 5, 2, 0)]);
    let state = state_with(1, vec![vehicle(1, 4, 5)]);
    let grounded = motion.poses(&state, &land, (0, 0), 1.0)[0];
    for (clearance, lift) in [(0, 0), (53, 7), (81, 11), (82, 12), (103, 15)] {
        let mut pose = grounded;
        pose.apply_hover(208, clearance);
        assert_eq!(pose.y, grounded.y - lift);
        assert_eq!(pose.y + pose.shadow_drop, grounded.y);
        assert_eq!(
            pose.y + pose.cell_offset.1,
            grounded.y + grounded.cell_offset.1
        );
        assert_eq!(pose.surface, grounded.surface);
    }
}

#[test]
fn waypoint_and_standing_use_the_same_subcell_height_as_the_last_stride() {
    let mut motion = Motion::default();
    let land = flat_land();
    let mut u = infantry(1, 4, 4);
    let mut points = Vec::new();
    for (tick, stride, age) in [(4, 3, Some(2)), (5, 0, Some(3)), (6, 0, None)] {
        u.stride = stride;
        let state = state_with(tick, vec![u.clone()]);
        motion.sync_snapshot(&state, |_, _, _| 0, |_| Some((2, age.map(|n| (n, 2)))));
        let pose = motion.sample_poses(
            &state,
            &land,
            (0, 0),
            1.0,
            |_, _, _| 0,
            |_| Some(([(64, -64); 2], Some([52, 52]))),
        )[0];
        assert_eq!(pose.frame != 0, age.is_some());
        points.push((pose.x, pose.y));
    }
    assert_eq!(points, [(ORIGIN_X + 15, ORIGIN_Y + 112); 3]);
}

#[test]
fn opening_infantry_have_distinct_pick_points_and_keep_them_until_departure() {
    let mut motion = Motion::default();
    let land = flat_land();
    let state = state_with(
        0,
        vec![infantry(1, 4, 4), infantry(2, 4, 4), infantry(3, 4, 4)],
    );
    motion.sync_snapshot(&state, |_, _, _| 0, |id| Some((id as u8 + 1, None)));
    let (cx, cy) = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
    let poses = motion.poses(&state, &land, (0, 0), 0.0);
    assert_eq!(
        poses
            .iter()
            .map(|p| (p.x - cx, p.y - cy))
            .collect::<Vec<_>>(),
        [(15, 0), (-15, 0), (0, 7)]
    );
    for pose in &poses {
        assert_eq!(
            (pose.x + pose.cell_offset.0, pose.y + pose.cell_offset.1),
            (cx, cy)
        );
    }
    let mut walker = infantry(1, 5, 4);
    walker.stride = 4;
    let moving = state_with(1, vec![walker]);
    motion.sync_snapshot(&moving, |_, _, _| 0, |_| Some((4, None)));
    let start = motion.poses(&moving, &land, (0, 0), 0.0)[0];
    assert_eq!((start.x, start.y), (poses[0].x, poses[0].y));
    let track = &motion.tracks[&1];
    assert_eq!(track.spot_offset(3, 0.0), (7, 3));
    assert_eq!(track.spot_offset(5, 0.0), (0, 7));
}

#[test]
fn airborne_infantry_use_absolute_height_and_truncate_before_camera_translation() {
    let motion = Motion::default();
    let land = crate::terrain::test_terrain_with_map(16, 16, [0, 0, 14, 14], vec![(4, 5, 2, 0)]);
    let mut foot = infantry(1, 4, 5);
    foot.air_height = 60;
    let state = state_with(1, vec![foot]);
    let pose = motion.sample_poses(
        &state,
        &land,
        (0, 0),
        0.,
        |_, _, _| 0,
        |_| Some(([(0, 1); 2], None)),
    )[0];
    assert_eq!((pose.x, pose.y), (ORIGIN_X - 30, ORIGIN_Y + 135 - 38));
    assert_eq!(pose.y + pose.shadow_drop, ORIGIN_Y + 105);
}

#[test]
fn horizontal_projection_is_symmetric_across_the_map_diagonal() {
    let land = flat_land();
    for floor in [None, Some([0, 0])] {
        for direction in [-1, 1] {
            let x = 4.0 + f64::from(direction * 28) / 256.0;
            let projected = drive_to_screen(&land, (x, 4.0), floor, 0.0, (91, 37), 0.0);
            assert_eq!(projected.0, ORIGIN_X - 91 + direction * 3);
        }
    }
}

#[test]
fn drive_uses_fractional_offsets_before_a_grid_step() {
    let mut motion = Motion::default();
    let land = flat_land();
    let state = state_with(8, vec![vehicle(1, 4, 4)]);
    motion.update(&state);
    let cam = (123, 91);
    let (cx, cy) = map_to_screen(&land, 4.0, 4.0, cam, 0.0);
    let sample = |alpha| {
        let pose = motion.sample_poses(
            &state,
            &land,
            cam,
            alpha,
            |_, _, _| 0,
            |_| Some(([(1, -25), (2, -50)], None)),
        )[0];
        (pose.x - cx, pose.y - cy)
    };
    assert_eq!(sample(0.0), (3, -2));
    assert_eq!(sample(0.5), (4, -3));
    assert_eq!(sample(1.0), (6, -3));
    assert_eq!(sample(f64::NAN), sample(0.0));
    assert_eq!(sample(1.5), sample(1.0));
    let standalone = motion.poses(&state, &land, cam, 0.5)[0];
    assert_eq!((standalone.x, standalone.y), (cx, cy));
}

#[test]
fn drive_crosses_cell_boundaries_without_reapplying_stride() {
    let mut motion = Motion::default();
    let land = flat_land();
    let before = state_with(20, vec![vehicle(1, 4, 4)]);
    motion.update(&before);
    let end = motion.sample_poses(
        &before,
        &land,
        (0, 0),
        1.0,
        |_, _, _| 0,
        |_| Some(([(0, -235), (0, -261)], None)),
    )[0];
    let mut next = vehicle(1, 4, 3);
    next.stride = 8;
    let after = state_with(21, vec![next]);
    motion.update(&after);
    let start = motion.sample_poses(
        &after,
        &land,
        (0, 0),
        0.0,
        |_, _, _| 0,
        |_| Some(([(0, -5), (0, -31)], None)),
    )[0];
    assert_eq!((end.x, end.y), (start.x, start.y));
    assert!(start.frame > 0);
    assert_eq!(start.facing, 0);
    let (cx, cy) = map_to_screen(&land, 4.0, 3.0, (0, 0), 0.0);
    assert_eq!((start.x - cx, start.y - cy), (0, -1));
}

#[test]
fn vehicle_pick_tracks_the_painted_cell_on_both_diagonal_approaches() {
    let land = flat_land();
    let cam = (10, 60);
    let center = map_to_screen(&land, 4.0, 4.0, cam, 0.0);
    let motion = Motion::default();
    let state = state_with(5, vec![vehicle(1, 4, 4)]);
    for dir in [-1i16, 1] {
        let offsets = [(176 * dir, -176 * dir), (112 * dir, -112 * dir)];
        let sample = |alpha| {
            motion.sample_poses(
                &state,
                &land,
                cam,
                alpha,
                |_, _, _| 0,
                |_| Some((offsets, None)),
            )[0]
        };
        let before = sample(0.25);
        let after = sample(1.0);
        let hit =
            |p: &Pose| crate::input::ground_hit(p, center.0 - 11, center.1 - 5, (1, 1)).is_some();
        assert!(!hit(&before), "the reserved cell is still empty");
        assert!(hit(&after), "the hull crossed into the cursor cell");
        assert_eq!(
            before.x + before.cell_offset.0,
            center.0 + i32::from(dir) * 60
        );
        assert_eq!(after.x + after.cell_offset.0, center.0);
    }
}

#[test]
fn diagonal_vehicle_keeps_the_departure_surface_at_the_shared_corner() {
    let land = flat_land();
    for (dx, dy) in [(1, -1), (-1, 1), (1, 1), (-1, -1)] {
        let start = (4 - dx, 4 - dy);
        let mut motion = Motion::default();
        let before = state_with(1, vec![vehicle(1, start.0, start.1)]);
        motion.update_with_deck_fn(&before, |_, _, _| 4);
        let mut unit = vehicle(1, 4, 4);
        unit.stride = 15;
        let state = state_with(2, vec![unit]);
        motion.update_with_deck_fn(&state, |_, _, _| 0);
        for (from, to, frac, cell) in [
            (129, 127, 0.0, start),
            (129, 127, 0.5, start),
            (128, 110, 0.0, start),
            (129, 127, 1.0, (4, 4)),
        ] {
            let sample = |k| ((-dx * k) as i16, (-dy * k) as i16);
            let pose = motion.sample_poses(
                &state,
                &land,
                (0, 0),
                frac,
                |_, _, _| 0,
                |_| Some(([sample(from), sample(to)], None)),
            )[0];
            let surface = pose.surface.unwrap();
            assert_eq!(surface.xy, cell, "heading {dx},{dy} from {from} at {frac}");
            assert_eq!(surface.lift, if cell == start { 4 } else { 0 });
        }
    }
}

#[test]
fn vehicle_pick_keeps_the_departure_layer_until_the_half_cell_boundary() {
    let land = flat_land();
    for lift in [0u8, 4] {
        let mut motion = Motion::default();
        let before = state_with(1, vec![vehicle(1, 3, 4)]);
        motion.update_with_deck_fn(&before, |_, _, _| lift);
        let mut unit = vehicle(1, 4, 4);
        unit.stride = 8;
        let state = state_with(2, vec![unit]);
        motion.update_with_deck_fn(&state, |_, _, _| 0);
        let center = |alpha| {
            let pose = motion.sample_poses(
                &state,
                &land,
                (0, 0),
                alpha,
                |_, _, _| 0,
                |_| Some(([(-129, 0), (-127, 0)], Some([104 * i32::from(lift), 0]))),
            )[0];
            (pose.x + pose.cell_offset.0, pose.y + pose.cell_offset.1)
        };
        assert_eq!(
            center(0.0),
            map_to_screen(&land, 3.0, 4.0, (0, 0), f64::from(lift))
        );
        assert_eq!(center(0.5), map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0));
    }
}

#[test]
fn walking_infantry_pick_crosses_the_edge_with_the_displayed_foot() {
    let mut rider = infantry(1, 4, 4);
    rider.stride = 8;
    let land = flat_land();
    let state = state_with(1, vec![rider]);
    for (fraction, cx) in [(0.0, 3), (0.25, 3), (0.5, 4), (1.0, 4)] {
        let pose = Motion::default().sample_poses(
            &state,
            &land,
            (0, 0),
            fraction,
            |_, _, _| 0,
            |_| Some(([(-200, 64), (-56, 64)], None)),
        )[0];
        assert_eq!(pose.surface.unwrap().xy, (cx, 4));
        assert_eq!(
            (pose.x + pose.cell_offset.0, pose.y + pose.cell_offset.1),
            map_to_screen(&land, f64::from(cx), 4.0, (0, 0), 0.0)
        );
    }
}

#[test]
fn drive_keeps_deck_and_walk_while_missing_samples_keep_the_snap() {
    let mut motion = Motion::default();
    let land = flat_land();
    motion.update(&state_with(0, vec![vehicle(1, 3, 4), vehicle(2, 1, 1)]));
    let mut moving = vehicle(1, 4, 4);
    moving.stride = 8;
    moving.stride_age = 4;
    moving.flash_until = 16;
    let mut dead = vehicle(4, 4, 4);
    dead.hp = 0;
    let state = state_with(5, vec![moving, vehicle(2, 6, 5), infantry(3, 4, 4), dead]);
    motion.update_with_deck_fn(&state, |id, _, _| if id == 1 { 4 } else { 0 });
    let fallback = motion.poses(&state, &land, (0, 0), 0.0);
    let driven = motion.sample_poses(
        &state,
        &land,
        (0, 0),
        0.0,
        |_, _, _| 0,
        |id| match id {
            1 => Some(([(1, -25), (2, -50)], None)),
            2 => None,
            _ => panic!("unexpected drive lookup for {id}"),
        },
    );
    assert_eq!(driven.len(), 3);
    assert_eq!(driven[1..], fallback[1..]);
    let snapped = map_to_screen(&land, 6.0, 5.0, (0, 0), 0.0);
    assert_eq!((driven[1].x, driven[1].y), snapped);
    let (x, y) = map_to_screen(&land, 4.0, 4.0, (0, 0), 2.0);
    let (cx, cy) = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
    assert_eq!(
        driven[0],
        Pose {
            x: x + 3,
            y: y - 2,
            cell_offset: (cx - x - 3, cy - y + 2),
            ..fallback[0]
        }
    );
}

fn state_with(tick: u32, units: Vec<UnitDto>) -> BattleResponse {
    BattleResponse::State {
        tick,
        winner: None,
        units: Box::new(units),
        credits: 0,
        queue: Box::new(Vec::new()),
        remaining: 0,
        stock: false,
        shots: Box::new(Vec::new()),
        impacts: None,
        catalog: Box::new(Vec::new()),
        current: None,
        queues: None,
        power: rera21_match::battle::Power::default(),
        depleted: Box::new(Vec::new()),
        vision: None,
        mission: None,
        cargo: None,
        controls: None,
        deployed: None,
        support: None,
        descents: None,
    }
}

#[test]
fn ingress_stride_poses_then_drops_without_fake_lerp() {
    // Authoritative cell step into a shelter cell, then cargo removal: Motion
    // follows stride/age while the unit is listed, and drops the track when
    // embark removes it — no invented post-embark slide.
    let mut motion = Motion::default();
    let land = flat_land();
    let mut u = infantry(30, 3, 4);
    motion.update(&state_with(0, vec![u.clone()]));
    assert!(motion.tracks.contains_key(&30));

    u.x = 4;
    u.y = 4;
    u.stride = 9;
    u.stride_age = 0;
    motion.update(&state_with(1, vec![u.clone()]));
    let track = motion.tracks.get(&30).expect("ingress");
    assert!(track.moving);
    assert_eq!(track.stride_dur, 9);
    assert_eq!((track.from_x, track.from_y), (3.0, 4.0));
    let p = stride_progress(1, track.start_tick, track.stride_dur, 0.25);
    let (mx, my) = stride_map_point(track.from_x, track.from_y, 4.0, 4.0, p);
    assert!(mx > 3.0 && mx < 4.0);
    assert_eq!(my, 4.0);
    let poses = motion.poses(&state_with(1, vec![u.clone()]), &land, (0, 0), 0.25);
    assert_eq!(poses.len(), 1);
    assert!(poses[0].frame > 0, "walk frame from real stride");

    // Embarked: unit gone from the field snapshot → track pruned, no leftover lerp.
    motion.update(&state_with(2, vec![]));
    assert!(!motion.tracks.contains_key(&30));
    let empty = motion.poses(&state_with(2, vec![]), &land, (0, 0), 0.5);
    assert!(empty.is_empty());
}

#[test]
fn deck_pose_lifts_high_bridge_by_half_h_times_elev() {
    let mut motion = Motion::default();
    let land = flat_land();
    let u = infantry(1, 4, 4);
    // High-bridge deck elev 4 → 60px screen lift (same scale as cell z).
    motion.update_with_deck_fn(&state_with(0, vec![u.clone()]), |_, _, _| 4);
    let track = motion.tracks.get(&1).expect("track");
    assert_eq!(track.to_elev, 4);
    let poses = motion.poses(&state_with(0, vec![u.clone()]), &land, (0, 0), 0.0);
    let flat = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
    let lifted = map_to_screen(&land, 4.0, 4.0, (0, 0), 4.0);
    assert_eq!((poses[0].x, poses[0].y), lifted);
    assert_eq!(flat.1 - lifted.1, TILE_HALF_H * 4);
    assert_eq!(lifted.0, flat.0, "deck lift is vertical only");
}

#[test]
fn deck_enter_and_exit_lerp_elev_with_stride() {
    let mut motion = Motion::default();
    let land = flat_land();
    let mut u = infantry(2, 3, 4);
    motion.update_with_deck_fn(&state_with(0, vec![u.clone()]), |_, _, _| 0);
    assert_eq!(motion.tracks.get(&2).expect("ground").to_elev, 0);

    // Enter high deck: ground → elev 4 across an 8-tick stride.
    u.x = 4;
    u.stride = 8;
    u.stride_age = 0;
    motion.update_with_deck_fn(&state_with(1, vec![u.clone()]), |_, _, _| 4);
    let track = motion.tracks.get(&2).expect("enter");
    assert_eq!(track.from_elev, 0);
    assert_eq!(track.to_elev, 4);
    let (_, _, mid_elev, ..) = sample_track(track, 1, 0.0, &u);
    // age 0 at start_tick 1 → progress 0; advance age via tick.
    let (_, _, half_elev, ..) = sample_track(track, 5, 0.0, &u);
    assert!((mid_elev - 0.0).abs() < 1e-9);
    assert!(
        (half_elev - 2.0).abs() < 1e-9,
        "mid-stride elev {half_elev}"
    );
    let enter_pose = {
        let (mx, my, elev, ..) = sample_track(track, 5, 0.0, &u);
        map_to_screen(&land, mx, my, (0, 0), elev)
    };
    let ground_mid = map_to_screen(&land, 3.5, 4.0, (0, 0), 0.0);
    assert_eq!(ground_mid.1 - enter_pose.1, TILE_HALF_H * 2);

    // Arrive / stand on deck, then exit back to ground.
    u.stride = 0;
    motion.update_with_deck_fn(&state_with(10, vec![u.clone()]), |_, _, _| 4);
    assert_eq!(motion.tracks.get(&2).expect("on deck").to_elev, 4);

    u.x = 3;
    u.stride = 8;
    u.stride_age = 0;
    motion.update_with_deck_fn(&state_with(11, vec![u.clone()]), |_, _, _| 0);
    let exit = motion.tracks.get(&2).expect("exit");
    assert_eq!(exit.from_elev, 4);
    assert_eq!(exit.to_elev, 0);
    let (_, _, exit_half, ..) = sample_track(exit, 15, 0.0, &u);
    assert!((exit_half - 2.0).abs() < 1e-9, "exit mid elev {exit_half}");
}

#[test]
fn deck_collapse_and_under_bridge_peer_stay_at_ground() {
    let mut motion = Motion::default();
    let land = flat_land();
    // Unit on deck.
    let on_deck = infantry(3, 4, 4);
    motion.update_with_deck_fn(&state_with(0, vec![on_deck.clone()]), |id, _, _| {
        if id == 3 { 4 } else { 0 }
    });
    assert_eq!(motion.tracks.get(&3).expect("deck").to_elev, 4);

    // Collapse: same cell, match reports elev 0 → snap down (no leftover lift).
    motion.update_with_deck_fn(&state_with(1, vec![on_deck.clone()]), |_, _, _| 0);
    let collapsed = motion.tracks.get(&3).expect("collapsed");
    assert_eq!(collapsed.from_elev, 0);
    assert_eq!(collapsed.to_elev, 0);
    let pose = motion.poses(&state_with(1, vec![on_deck.clone()]), &land, (0, 0), 0.0);
    let flat = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
    assert_eq!((pose[0].x, pose[0].y), flat);

    // Same-cell under-deck peer never receives deck elev (id-gated lookup).
    let under = infantry(4, 4, 4);
    motion.update_with_deck_fn(
        &state_with(2, vec![on_deck.clone(), under.clone()]),
        |id, _, _| if id == 3 { 4 } else { 0 },
    );
    assert_eq!(motion.tracks.get(&3).expect("deck again").to_elev, 4);
    assert_eq!(motion.tracks.get(&4).expect("under").to_elev, 0);
    let poses = motion.poses(&state_with(2, vec![on_deck, under]), &land, (0, 0), 0.0);
    let deck_y = poses.iter().find(|p| p.id == 3).expect("deck pose").y;
    let under_y = poses.iter().find(|p| p.id == 4).expect("under pose").y;
    assert_eq!(under_y - deck_y, TILE_HALF_H * 4);
}

#[test]
fn map_to_screen_deck_matches_world_z_scale() {
    let land = flat_land();
    let (x0, y0) = map_to_screen(&land, 2.0, 2.0, (0, 0), 0.0);
    let (x1, y1) = map_to_screen(&land, 2.0, 2.0, (0, 0), 4.0);
    assert_eq!(x0, x1);
    assert_eq!(y0 - y1, TILE_HALF_H * 4);
    assert_eq!(lerp_elev_u8(0, 4, 0.5), 2);
    assert_eq!(lerp_elev_u8(4, 0, 0.25), 3);
}

#[test]
fn prune_distinct_tracks_on_same_tick_replacements_and_visit_wrap() {
    let unit = |id, kind| UnitDto {
        kind,
        ..infantry(id, 1, 1)
    };
    let state = |rows| state_with(7, rows);
    let mut motion = Motion {
        visit_gen: u32::MAX - 2,
        ..Motion::default()
    };
    let a = unit(1, KIND_INFANTRY);
    motion.update(&state(vec![a.clone()]));
    motion.note_doorway_births([(4, 0, 1)]);
    motion.update(&state(vec![a.clone(), unit(2, KIND_INFANTRY)]));
    assert!(motion.doorway_births.is_empty());

    // Three rows, three keys after insertion, but only two IDs were listed.
    let mut dead = unit(3, KIND_VEHICLE);
    dead.hp = 0;
    motion.update(&state(vec![a, unit(1, KIND_VEHICLE), dead]));
    assert_eq!(motion.visit_gen, 0);
    assert_eq!(motion.tracks.len(), 2);
    assert_eq!(motion.tracks[&1].kind, KIND_VEHICLE);
    assert!(motion.tracks.contains_key(&3));

    // Repeated visits to a newly added ID also count only once.
    let d = unit(4, KIND_INFANTRY);
    motion.update(&state(vec![d.clone(), d.clone(), d]));
    assert_eq!(motion.tracks.len(), 1);
    assert!(motion.tracks.contains_key(&4));
    motion.update(&state(Vec::new()));
    assert!(motion.tracks.is_empty());
}
