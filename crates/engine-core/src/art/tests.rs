use super::*;

#[test]
fn optical_house_light_tracks_authored_hues_and_neutral_intensity() {
    // Peak increments sampled before a bright background clips a channel.
    for (hsv, observed) in [
        ("104,241,195", [0, 206, 123]),
        ("153,214,212", [0, 125, 206]),
        ("43,239,255", [165, 166, 0]),
        ("0,230,255", [231, 0, 0]),
        ("25,230,255", [198, 137, 0]),
        ("201,201,189", [148, 0, 181]),
        ("119,143,255", [0, 178, 156]),
        ("221,102,255", [156, 105, 148]),
    ] {
        let color = house_light(hsv).unwrap();
        assert!(
            color
                .into_iter()
                .zip(observed)
                .all(|(v, ref_v)| v.abs_diff(ref_v) <= 8),
            "{hsv} produced {color:?}"
        );
    }
    let [r, g, b] = house_light("0,0,240").unwrap();
    assert!(r == g && g == b);
    assert_eq!(house_light("0,0,0"), Some([0; 3]));
    assert_eq!(house_light("broken"), None);
}

#[test]
fn beam_amplitude_grows_over_life_and_truncates() {
    assert_eq!(beam_amplitude(0), 0.0);
    // Mid-life: (256/6)*(7/15) → trunc1.
    let mid = beam_trunc1((BEAM_LEPTONS_PER_TILE / 6.0) * (7.0 / 15.0));
    assert_eq!(beam_amplitude(7), mid);
    let full = beam_trunc1(BEAM_LEPTONS_PER_TILE / 6.0);
    assert_eq!(beam_amplitude(BEAM_LIFE_TICKS), full);
    assert_eq!(beam_trunc1(42.666), 42.6);
}

#[test]
fn beam_world_height_round_trips_and_iso_lifts() {
    let y = beam_tile_height_to_world(2.0);
    assert!((beam_world_to_tile_height(y) - 2.0).abs() < 1e-9);
    let flat = beam_world3_to_iso(0.0, 0.0, 0.0);
    let lifted = beam_world3_to_iso(0.0, y, 0.0);
    // Higher world Y → smaller iso wy (toward top of screen).
    assert!(lifted.1 < flat.1);
    assert_eq!(flat.0, lifted.0);
}

#[test]
fn beam_wave_reaches_target_on_integer_tile_span() {
    let source = beam_cell_world3(0, 0, 0);
    let target = beam_cell_world3(2, 0, 0);
    let mut count = 0usize;
    let mut last = source;
    let mut first_y = source.1;
    beam_for_each_wave_point(source, target, 0.0, |x, y, z| {
        if count == 0 {
            first_y = y;
        }
        last = (x, y, z);
        count += 1;
    });
    assert!(count > 2);
    assert!((last.0 - target.0).abs() < 1e-6);
    assert!((last.1 - target.1).abs() < 1e-6);
    assert!((last.2 - target.2).abs() < 1e-6);
    assert!((first_y - source.1).abs() < 1e-9);
    // Non-zero amplitude displaces mid-span Y only.
    let mut mid_y = 0.0;
    let mut i = 0usize;
    let mut n = 0usize;
    beam_for_each_wave_point(source, target, 40.0, |_, y, _| {
        n += 1;
        let _ = y;
    });
    beam_for_each_wave_point(source, target, 40.0, |_, y, _| {
        if i == n / 2 {
            mid_y = y;
        }
        i += 1;
    });
    assert!(mid_y.abs() > 1.0);
}

#[test]
fn beam_flat_endpoints_match_terrain_world_formula() {
    // `Terrain::world` = `((x-y)*30, (x+y-z)*15)` — same as beam iso at amp 0.
    for (cx, cy, z) in [(0i32, 0i32, 0u8), (3, 1, 2), (5, 5, 4)] {
        let w3 = beam_cell_world3(cx, cy, z);
        let iso = beam_world3_to_iso(w3.0, w3.1, w3.2);
        let expect = ((cx - cy) * 30, (cx + cy - i32::from(z)) * 15);
        assert_eq!(iso, expect);
    }
}

#[test]
fn fire_flh_parse_direction_height_and_defaults() {
    assert_eq!(parse_fire_flh(None), None);
    assert_eq!(parse_fire_flh(Some("")), None);
    assert_eq!(parse_fire_flh(Some("1,2")), None);
    for raw in ["2,1,0,9", "NaN,0,0", "-1e30,0,0", "0,0,1e40"] {
        assert_eq!(parse_fire_flh(Some(raw)), None);
    }
    assert_eq!(parse_turret_offset(Some("1e40")), 0);
    assert_eq!(parse_fire_flh(Some("10,20,30")), Some((10, 20, 30)));
    assert_eq!(parse_fire_flh(Some("10.9, -4.1, 80")), Some((10, -4, 80)));
    assert_eq!(parse_turret_offset(None), 0);
    assert_eq!(parse_turret_offset(Some("128")), 128);

    let gun = rera21_match::battle::GunMount {
        flh: [100, 40, 80],
        ..Default::default()
    };
    assert_eq!(gun.offset(0, 0), [-40, -100, 80]);
    assert_eq!(gun.offset(270 * 32, 0), [100, -40, 80]);
    // Height only: iso wy decreases vs foot cell.
    let foot = beam_muzzle_world3(2, 3, 0, 0, 0, 0);
    let lifted = beam_muzzle_world3(2, 3, 0, 0, 80, 0);
    let foot_iso = beam_world3_to_iso(foot.0, foot.1, foot.2);
    let lift_iso = beam_world3_to_iso(lifted.0, lifted.1, lifted.2);
    assert!(lift_iso.1 < foot_iso.1);
    assert_eq!(lift_iso.0, foot_iso.0);
}

#[test]
fn art_fire_flh_picks_slot_without_kind_guess() {
    let art = Art::bare_beams_with_art_ini(
        Ini::parse(
            b"[DESO]\nPrimaryFireFLH=0,0,120\nSecondaryFireFLH=5,5,40\nTurretOffset=16\n[Optics]\nWeapon1FLH=48,0,184\n",
        )
        .unwrap(),
    );
    assert_eq!(art.fire_flh("Optics", 0, false), Some((48, 0, 184)));
    assert_eq!(art.fire_flh("DESO", 0, false), Some((0, 0, 120)));
    assert_eq!(art.fire_flh("DESO", 1, false), Some((5, 5, 40)));
    assert_eq!(art.turret_offset_leptons("DESO"), 16);
    assert_eq!(art.fire_flh("MISSING", 0, false), None);
    assert_eq!(art.fire_flh("", 0, false), None);
    assert_eq!(art.turret_offset_leptons("MISSING"), 0);
}

#[test]
fn beam_bags_on_separate_art_do_not_alias() {
    let mut a = BeamBag::default();
    let mut b = BeamBag::default();
    a.entries.push(BeamEntry {
        laser: None,
        source_air_height: 0,
        target_air_height: 0,
        from: 1,
        to: 2,
        fire_tick: 9,
        x: 0,
        y: 0,
        tx: 1,
        ty: 0,
        source_lift: 0,
        target_lift: 0,
        ox: 0,
        oy: 0,
        oz: 0,
        color: [0, 255, 0],
    });
    a.synced_tick = Some(9);
    assert_eq!(b.len(), 0);
    a.clear();
    assert_eq!(a.len(), 0);
    assert_eq!(b.len(), 0);
    b.entries.push(BeamEntry {
        laser: None,
        source_air_height: 0,
        target_air_height: 0,
        from: 0,
        to: 0,
        fire_tick: 0,
        x: 0,
        y: 0,
        tx: 0,
        ty: 0,
        source_lift: 0,
        target_lift: 0,
        ox: 0,
        oy: 0,
        oz: 0,
        color: [255, 0, 0],
    });
    assert_ne!(a.len(), b.len());
}

#[test]
fn facing_north_and_east_map_to_vxl_yaw() {
    // 0=north → 24/32 (3π/2); 2=east → 0 (+rx).
    assert_eq!(facing_to_vxl32(0), 24);
    assert_eq!(facing_to_vxl32(2), 0);
    assert_eq!(facing_to_vxl32(4), 8);
    assert_eq!(facing_to_vxl32(6), 16);
    assert_eq!(facing_to_vxl32(8), 24); // wraps
}

#[test]
fn yaw32_to_rad_cardinals_match_formula() {
    // (-yaw32/32 - 90) degrees; 0 N, 90 W, 180 S, 270 E.
    let n = yaw32_to_rad(0);
    let w = yaw32_to_rad(90 * 32);
    let s = yaw32_to_rad(180 * 32);
    let e = yaw32_to_rad(270 * 32);
    assert!((n - (-PI / 2.0)).abs() < 1e-5);
    assert!((w - (-PI)).abs() < 1e-5);
    assert!((s - (-3.0 * PI / 2.0)).abs() < 1e-5);
    assert!((e - (-2.0 * PI)).abs() < 1e-5 || e.abs() < 1e-5);
    // Absolute aim is not quantized to 8 facings.
    let odd = yaw32_to_rad(11 * 32 + 16); // 11.5°
    assert!((odd - yaw32_to_rad(0)).abs() > 1e-3);
    assert_eq!(YAW32_CIRCLE, 11520);
}

#[test]
fn body_facing_stays_put_when_turret_yaw_changes() {
    let body = facing8_to_rad(0);
    let a = part_yaw_rad(Role::Hull, body, Some(yaw32_to_rad(90 * 32)));
    let b = part_yaw_rad(Role::Hull, body, Some(yaw32_to_rad(270 * 32)));
    assert!((a - body).abs() < 1e-6);
    assert!((b - body).abs() < 1e-6);
    assert!((a - b).abs() < 1e-6);
}

#[test]
fn tur_and_barl_share_turret_yaw() {
    let body = facing8_to_rad(2);
    let tur = yaw32_to_rad(45 * 32);
    assert!((part_yaw_rad(Role::Turret, body, Some(tur)) - tur).abs() < 1e-6);
    assert!((part_yaw_rad(Role::Barrel, body, Some(tur)) - tur).abs() < 1e-6);
    assert!(
        (part_yaw_rad(Role::Turret, body, Some(tur)) - part_yaw_rad(Role::Barrel, body, Some(tur)))
            .abs()
            < 1e-6
    );
    // Missing turret yaw falls back to body for every part.
    assert!((part_yaw_rad(Role::Turret, body, None) - body).abs() < 1e-6);
    assert!((part_yaw_rad(Role::Barrel, body, None) - body).abs() < 1e-6);
}

fn cache_pose(
    kind: u8,
    side: u8,
    facing: u8,
    frame: u32,
    turret_yaw32: Option<u16>,
    chassis_yaw32: Option<u16>,
    panicked: bool,
) -> SpritePose {
    SpritePose {
        kind,
        owner: side.into(),
        facing,
        frame,
        turret_yaw32,
        turret_model: 0,
        chassis_yaw32,
        incline: Default::default(),
        panicked,
        stance: None,
        idle: None,
    }
}

fn stance_pose(
    facing: u8,
    frame: u32,
    panicked: bool,
    stance: Option<InfantryStance>,
) -> SpritePose {
    SpritePose {
        kind: KIND_INFANTRY,
        owner: 0.into(),
        facing,
        frame,
        turret_yaw32: None,
        turret_model: 0,
        chassis_yaw32: None,
        incline: Default::default(),
        panicked,
        stance,
        idle: None,
    }
}

fn sample_brace_seqs() -> InfantrySeqs {
    InfantrySeqs {
        ready: Seq {
            start: 0,
            frames: 1,
            facing_mult: 1,
        },
        walk: Seq {
            start: 8,
            frames: 6,
            facing_mult: 6,
        },
        panic: Seq {
            start: 56,
            frames: 6,
            facing_mult: 6,
        },
        deploy: Seq {
            start: 100,
            frames: 4,
            facing_mult: 4,
        },
        deployed: Seq {
            start: 140,
            frames: 3,
            facing_mult: 3,
        },
        undeploy: Seq {
            start: 160,
            frames: 5,
            facing_mult: 5,
        },
        idle1: Seq {
            start: 0,
            frames: 0,
            facing_mult: 0,
        },
        idle2: Seq {
            start: 0,
            frames: 0,
            facing_mult: 0,
        },
        idle1_facing: None,
        idle2_facing: None,
    }
}

#[test]
fn a_passenger_switches_mount_without_rotating_the_chassis_or_reusing_old_art() {
    let mut pose = cache_pose(1, 0, 0, 0, Some(120), Some(320), false);
    let original = sprite_cache_key("rig", pose);
    assert_eq!(turret_stem("rig", 0), "rigtur");
    pose.turret_model = 2;
    let service = sprite_cache_key("rig", pose);
    assert_ne!(original, service);
    assert!(service.contains("|b320|t120"));
    assert_eq!(turret_stem("rig", pose.turret_model), "rigtur2");
    pose.turret_model = 0;
    assert_eq!(sprite_cache_key("rig", pose), original);
}

#[test]
fn sprite_cache_key_includes_turret_yaw_under_limits() {
    let a = sprite_cache_key("MTNK", cache_pose(1, 0, 0, 0, Some(0), None, false));
    let b = sprite_cache_key("MTNK", cache_pose(1, 0, 0, 0, Some(90 * 32), None, false));
    let c = sprite_cache_key("MTNK", cache_pose(1, 0, 0, 0, None, None, false));
    let again = sprite_cache_key("mtnk", cache_pose(1, 0, 0, 0, Some(0), None, false));
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_eq!(a, again);
    assert!(!c.contains("|t"));
    assert!(a.contains("|t0"));
    // VEH turret path: yaw in key only when present; no building tick field.
    assert!(!a.contains("|IdleAnim"));
    assert!(!a.starts_with("b|"));
    assert!(!a.starts_with("L|"));
    // Memory stays under the byte cap. The entry cap leaves room for looping structures.
    assert_eq!(CACHE_ENTRY_LIMIT, 1024);
    assert_eq!(CACHE_BYTE_LIMIT, 48 * 1024 * 1024);
}

#[test]
fn sprite_cache_key_isolates_panic_slot_from_walk() {
    let walk = sprite_cache_key("E1", cache_pose(0, 0, 2, 3, None, None, false));
    let panic = sprite_cache_key("E1", cache_pose(0, 0, 2, 3, None, None, true));
    let stand_panic = sprite_cache_key("E1", cache_pose(0, 0, 2, 0, None, None, true));
    let stand = sprite_cache_key("E1", cache_pose(0, 0, 2, 0, None, None, false));
    assert_ne!(walk, panic, "Panic move must not reuse Walk cache key");
    assert!(panic.ends_with("|P"));
    assert!(!walk.contains("|P"));
    // Still frames keep Ready key even when panicked (no `|P` at frame 0).
    assert_eq!(stand, stand_panic);
    assert!(!stand_panic.contains("|P"));
}

#[test]
fn sprite_cache_key_distinguishes_chassis_within_octant() {
    // Same 8-way facing, different scripted hull → distinct VXL cache slots.
    let octant = 0u8; // north octant
    let a = sprite_cache_key("MTNK", cache_pose(1, 0, octant, 0, Some(0), Some(0), false));
    let mid = sprite_cache_key(
        "MTNK",
        cache_pose(1, 0, octant, 0, Some(0), Some(11 * 32 + 16), false),
    );
    let wrap = sprite_cache_key(
        "MTNK",
        cache_pose(1, 0, octant, 0, Some(0), Some(YAW32_CIRCLE), false),
    );
    assert_ne!(a, mid, "mid-angle chassis must not collide with cardinal");
    assert_eq!(a, wrap, "full-circle chassis yaw normalizes");
    assert!(a.contains("|b0"));
    assert!(mid.contains("|b"));
    // Unscripted key shape unchanged (no |b).
    let plain = sprite_cache_key("MTNK", cache_pose(1, 0, octant, 0, None, None, false));
    assert!(!plain.contains("|b"));
    assert!(!plain.contains("|t"));
}

#[test]
fn sprite_cache_key_reuses_buffer_case_and_long_id() {
    let pose = cache_pose(1, 0, 0, 0, None, None, false);
    let mut buf = String::new();
    let long = format!("{}{}", "ab", "c".repeat(400));
    write_sprite_cache_key(&mut buf, &long, pose, None, None);
    let first = buf.clone();
    let cap_after_long = buf.capacity();
    assert!(
        first.starts_with(&long.to_ascii_uppercase()),
        "overlong id must not truncate"
    );
    assert!(first.contains("|1|0|0|0"));
    // Second write of the same key reuses capacity (hit-path scratch).
    write_sprite_cache_key(&mut buf, &long, pose, None, None);
    assert_eq!(buf, first);
    assert!(buf.capacity() >= cap_after_long);
    // Case fold matches owned helper; mixed case collapses.
    write_sprite_cache_key(&mut buf, "mtnk", pose, None, None);
    assert_eq!(buf, sprite_cache_key("MTNK", pose));
    assert_eq!(
        sprite_cache_key("MtNk", pose),
        sprite_cache_key("mtnk", pose)
    );
    // Shorter id after a long one still reuses the buffer allocation.
    let cap = buf.capacity();
    write_sprite_cache_key(
        &mut buf,
        "e1",
        cache_pose(0, 0, 2, 3, None, None, false),
        None,
        None,
    );
    assert_eq!(buf, "E1|0|0|2|3");
    assert_eq!(buf.capacity(), cap);
}

#[test]
fn chassis_yaw32_mid_angles_differ_from_facing8() {
    // Orthogonal / non-45° hull keep absolute aim; 8-way path would snap.
    let same =
        |a: f32, b: f32| (a.cos() - b.cos()).abs() < 1e-4 && (a.sin() - b.sin()).abs() < 1e-4;
    let mid = 22 * 32 + 16; // 22.5°
    let ortho = 90 * 32; // west
    let body_mid = yaw32_to_rad(mid);
    let body_ortho = yaw32_to_rad(ortho);
    assert!(!same(body_mid, facing8_to_rad(0)));
    assert!(same(body_ortho, facing8_to_rad(6)));
    // Same turret, different chassis → part 0 moves, tur/barl stay.
    let tur = yaw32_to_rad(45 * 32);
    assert!((part_yaw_rad(Role::Hull, body_mid, Some(tur)) - body_mid).abs() < 1e-6);
    assert!((part_yaw_rad(Role::Hull, body_ortho, Some(tur)) - body_ortho).abs() < 1e-6);
    assert!((part_yaw_rad(Role::Turret, body_mid, Some(tur)) - tur).abs() < 1e-6);
    assert!((part_yaw_rad(Role::Turret, body_ortho, Some(tur)) - tur).abs() < 1e-6);
    assert!(!same(
        part_yaw_rad(Role::Hull, body_mid, Some(tur)),
        part_yaw_rad(Role::Hull, body_ortho, Some(tur))
    ));
}

#[test]
fn pick_infantry_seq_moving_panic_still_and_fallback() {
    let ready = Seq {
        start: 0,
        frames: 1,
        facing_mult: 1,
    };
    let walk = Seq {
        start: 8,
        frames: 6,
        facing_mult: 6,
    };
    let panic = Seq {
        start: 56,
        frames: 6,
        facing_mult: 6,
    };
    // Still: Ready regardless of panic flag.
    let (seq, anim, used) = pick_infantry_seq(ready, walk, panic, 0, true);
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
    assert!(!used);
    // Moving + panicked → Panic; same facing path via sequence_frame (no second reverse).
    let (seq, anim, used) = pick_infantry_seq(ready, walk, panic, 3, true);
    assert!(used);
    assert_eq!(seq.start, 56);
    assert_eq!(anim, 2);
    assert_eq!(
        sequence_frame(seq.start, seq.frames, seq.facing_mult, 0, anim, 0),
        56 + 7 * 6 + 2
    );
    // Moving without panic → Walk.
    let (seq, anim, used) = pick_infantry_seq(ready, walk, panic, 3, false);
    assert!(!used);
    assert_eq!(seq.start, 8);
    assert_eq!(anim, 2);
    // Panic missing / frames 0 → Walk fallback.
    let empty = Seq {
        start: 0,
        frames: 0,
        facing_mult: 0,
    };
    let (seq, anim, used) = pick_infantry_seq(ready, walk, empty, 4, true);
    assert!(!used);
    assert_eq!(seq.start, 8);
    assert_eq!(anim, 3);
    // Walk also empty → Ready.
    let no_walk = Seq {
        start: 0,
        frames: 0,
        facing_mult: 0,
    };
    let (seq, anim, used) = pick_infantry_seq(ready, no_walk, empty, 2, true);
    assert!(!used);
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
}

#[test]
fn infantry_sequence_reads_panic_or_leaves_empty() {
    let art = Ini::parse(
        b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nWalk=8,6,6\nPanic=56,6,6\n",
    )
    .expect("ini");
    let seqs = infantry_sequence(&art, "E1", 128);
    assert_eq!(seqs.ready.start, 0);
    assert_eq!(seqs.walk.start, 8);
    assert_eq!(seqs.walk.frames, 6);
    assert_eq!(seqs.panic.start, 56);
    assert_eq!(seqs.panic.frames, 6);
    assert_eq!(seqs.panic.facing_mult, 6);
    assert_eq!(seqs.deploy.frames, 0);
    assert_eq!(seqs.deployed.frames, 0);
    assert_eq!(seqs.undeploy.frames, 0);
    assert_eq!(seqs.idle1.frames, 0);
    assert_eq!(seqs.idle2.frames, 0);

    let no_panic =
        Ini::parse(b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nWalk=8,6,6\n")
            .expect("ini");
    let seqs = infantry_sequence(&no_panic, "E1", 128);
    assert_eq!(seqs.panic.frames, 0, "missing Panic must not forge frames");

    // Out-of-range Panic clamps to empty usable frames.
    let oob = Ini::parse(
        b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nWalk=8,6,6\nPanic=120,6,6\n",
    )
    .expect("ini");
    let seqs = infantry_sequence(&oob, "E1", 64);
    assert_eq!(
        seqs.panic.frames, 0,
        "Panic past body sheet must clamp to unusable frames"
    );
}

#[test]
fn infantry_sequence_reads_deploy_slots_once() {
    let art = Ini::parse(
        b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nWalk=8,6,6\n\
Deploy=100,4,4\nDeployed=140,3,3\nUndeploy=160,5,5\n",
    )
    .expect("ini");
    let seqs = infantry_sequence(&art, "E1", 256);
    assert_eq!(seqs.deploy.start, 100);
    assert_eq!(seqs.deploy.frames, 4);
    assert_eq!(seqs.deploy.facing_mult, 4);
    assert_eq!(seqs.deployed.start, 140);
    assert_eq!(seqs.deployed.frames, 3);
    assert_eq!(seqs.undeploy.start, 160);
    assert_eq!(seqs.undeploy.frames, 5);
    // Illegal / missing brace keys stay empty — no Ready forge.
    let partial = Ini::parse(
        b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nWalk=8,6,6\nDeployed=140,3,3\n",
    )
    .expect("ini");
    let seqs = infantry_sequence(&partial, "E1", 256);
    assert_eq!(seqs.deploy.frames, 0);
    assert_eq!(seqs.deployed.frames, 3);
    assert_eq!(seqs.undeploy.frames, 0);
    let oob = Ini::parse(b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nDeploy=200,4,4\n")
        .expect("ini");
    let seqs = infantry_sequence(&oob, "E1", 64);
    assert_eq!(seqs.deploy.frames, 0, "Deploy past sheet clamps empty");
}

#[test]
fn pick_infantry_deploy_transition_end_and_deployed_loop() {
    let seqs = sample_brace_seqs();
    // elapsed=0 → first Deploy frame.
    let (seq, anim, used, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 0,
        }),
        None,
        135,
    );
    assert!(!used);
    assert_eq!(seq.start, 100);
    assert_eq!(anim, 0);
    // Last Deploy frame.
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 3,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 100);
    assert_eq!(anim, 3);
    // Complete → Deployed at two ticks per frame.
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 4,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 140);
    assert_eq!(anim, 0);
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 5,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 140);
    assert_eq!(anim, 0);
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 6,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 140);
    assert_eq!(anim, 1);
    // Absurd elapsed still bounded by Deployed length.
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: u32::MAX,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 140);
    assert!(anim < 3);
    // Facing remap uses Deployed stride for distinct orientations.
    assert_ne!(
        sequence_frame(seq.start, seq.frames, seq.facing_mult, 0, anim, 0),
        sequence_frame(seq.start, seq.frames, seq.facing_mult, 2, anim, 0)
    );
}

#[test]
fn pick_infantry_undeploy_restore_and_missing_slots() {
    let seqs = sample_brace_seqs();
    // Undeploy mid-transition.
    let (seq, anim, used, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: false,
            elapsed: 2,
        }),
        None,
        135,
    );
    assert!(!used);
    assert_eq!(seq.start, 160);
    assert_eq!(anim, 2);
    // Complete Undeploy → Ready (still).
    let (seq, anim, used, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: false,
            elapsed: 5,
        }),
        None,
        135,
    );
    assert!(!used);
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
    // After Undeploy, walk + panic restore.
    let (seq, anim, used, _) = pick_infantry_draw(
        seqs,
        3,
        true,
        Some(InfantryStance {
            deployed: false,
            elapsed: 20,
        }),
        None,
        135,
    );
    assert!(used);
    assert_eq!(seq.start, 56);
    assert_eq!(anim, 2);
    // Missing Deploy → jump straight to Deployed.
    let mut no_deploy = seqs;
    no_deploy.deploy = empty_seq();
    let (seq, anim, _, _) = pick_infantry_draw(
        no_deploy,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 0,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 140);
    assert_eq!(anim, 0);
    // Missing Deployed → Ready static fallback (even if a walk frame is posed).
    let mut no_deployed = seqs;
    no_deployed.deployed = empty_seq();
    let (seq, anim, _, _) = pick_infantry_draw(
        no_deployed,
        3,
        true,
        Some(InfantryStance {
            deployed: true,
            elapsed: 10,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
    assert_eq!(
        stance_cache_parts(
            InfantryStance {
                deployed: true,
                elapsed: 10,
            },
            seqs.deploy,
            empty_seq(),
            seqs.undeploy,
        ),
        None,
        "missing Deployed must reuse ordinary Ready key"
    );
    // Missing Undeploy → immediate Ready/Walk.
    let mut no_undeploy = seqs;
    no_undeploy.undeploy = empty_seq();
    let (seq, anim, _, _) = pick_infantry_draw(
        no_undeploy,
        2,
        false,
        Some(InfantryStance {
            deployed: false,
            elapsed: 0,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 8);
    assert_eq!(anim, 1);
    // No stance → original fast path.
    let (seq, anim, used, _) = pick_infantry_draw(seqs, 0, false, None, None, 135);
    assert!(!used);
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
}

#[test]
fn stance_cache_keys_bound_slots_without_elapsed() {
    let seqs = sample_brace_seqs();
    let deploy = seqs.deploy;
    let deployed = seqs.deployed;
    let undeploy = seqs.undeploy;
    // Deploy start / end / Deployed share finite tags — never raw elapsed.
    let d0 = stance_cache_parts(
        InfantryStance {
            deployed: true,
            elapsed: 0,
        },
        deploy,
        deployed,
        undeploy,
    );
    let d_last = stance_cache_parts(
        InfantryStance {
            deployed: true,
            elapsed: 3,
        },
        deploy,
        deployed,
        undeploy,
    );
    let s0 = stance_cache_parts(
        InfantryStance {
            deployed: true,
            elapsed: 4,
        },
        deploy,
        deployed,
        undeploy,
    );
    let s1 = stance_cache_parts(
        InfantryStance {
            deployed: true,
            elapsed: 6,
        },
        deploy,
        deployed,
        undeploy,
    );
    let s_huge = stance_cache_parts(
        InfantryStance {
            deployed: true,
            elapsed: 10_000,
        },
        deploy,
        deployed,
        undeploy,
    );
    assert_eq!(d0, Some((STANCE_TAG_DEPLOY, 0)));
    assert_eq!(d_last, Some((STANCE_TAG_DEPLOY, 3)));
    assert_eq!(s0, Some((STANCE_TAG_DEPLOYED, 0)));
    assert_eq!(s1, Some((STANCE_TAG_DEPLOYED, 1)));
    assert_eq!(
        s_huge,
        Some((STANCE_TAG_DEPLOYED, (10_000usize - 4) / 2 % 3))
    );
    let k0 = sprite_cache_key_stance("E1", stance_pose(2, 0, false, None), d0);
    let k_last = sprite_cache_key_stance("E1", stance_pose(2, 0, false, None), d_last);
    let ks0 = sprite_cache_key_stance("E1", stance_pose(2, 0, false, None), s0);
    assert!(k0.ends_with("|D0"));
    assert!(k_last.ends_with("|D3"));
    assert!(ks0.ends_with("|S0"));
    assert_ne!(k0, k_last);
    assert_ne!(k0, ks0);
    assert!(!k0.contains("10000"));
    assert!(!ks0.contains("|P"));
    // Undeploy complete → ordinary path (no stance tag).
    assert_eq!(
        stance_cache_parts(
            InfantryStance {
                deployed: false,
                elapsed: 5,
            },
            deploy,
            deployed,
            undeploy,
        ),
        None
    );
    // Distinct facings keep separate Deployed keys; Ready vs Panic still isolated.
    let face0 = sprite_cache_key_stance(
        "E1",
        stance_pose(0, 0, false, None),
        Some((STANCE_TAG_DEPLOYED, 1)),
    );
    let face2 = sprite_cache_key_stance(
        "E1",
        stance_pose(2, 0, false, None),
        Some((STANCE_TAG_DEPLOYED, 1)),
    );
    assert_ne!(face0, face2);
    let ready_key = sprite_cache_key("E1", stance_pose(2, 0, false, None));
    let panic_key = sprite_cache_key("E1", stance_pose(2, 3, true, None));
    assert_ne!(ready_key, panic_key);
    assert!(panic_key.ends_with("|P"));
    assert!(!ready_key.contains("|P"));
    assert!(!ready_key.contains("|D"));
    assert!(!ready_key.contains("|S"));
    // Vehicle pose with a stance value must not grow infantry tags via ordinary writer.
    let veh = sprite_cache_key_stance("MTNK", cache_pose(1, 0, 0, 0, None, None, false), None);
    assert!(!veh.contains("|D"));
    assert!(!veh.contains("|S"));
    assert!(!veh.contains("|U"));
    // Finite Deployed anim cardinality ≤ sequence length.
    let mut seen = [false; 3];
    for elapsed in 4u32..40 {
        let tag = stance_cache_parts(
            InfantryStance {
                deployed: true,
                elapsed,
            },
            deploy,
            deployed,
            undeploy,
        )
        .expect("deployed tag");
        assert_eq!(tag.0, STANCE_TAG_DEPLOYED);
        assert!(tag.1 < 3);
        seen[tag.1] = true;
    }
    assert!(seen.iter().all(|&v| v));
}

#[test]
fn infantry_stance_types_hot_hit_multi_case_negative_and_ready() {
    // Seeded types hit via key_buf (trim + uppercase) — no resolve, no new map keys.
    let seqs = sample_brace_seqs();
    let mut art = test_art(Ini::default(), Ini::default());
    art.types.insert(
        "E1".into(),
        Some(TypeArt {
            kind: TypeKind::Infantry {
                shp: "e1.shp".into(),
                shadow_start: 0,
                fire: Default::default(),
                ready: seqs.ready,
                walk: seqs.walk,
                panic: seqs.panic,
                deploy: seqs.deploy,
                deployed: seqs.deployed,
                undeploy: seqs.undeploy,
                idle1: seqs.idle1,
                idle2: seqs.idle2,
                idle1_facing: seqs.idle1_facing,
                idle2_facing: seqs.idle2_facing,
            },
        }),
    );
    art.types.insert("GONE".into(), None);
    let before = art.types.len();
    let deploy_pose = stance_pose(
        2,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 1,
        }),
    );
    // Multi-case / whitespace ids share the same brace sequences.
    for id in ["E1", "e1", " E1 ", "e1\t"] {
        assert_eq!(
            infantry_brace_seqs_from_types(&mut art, id),
            TypesBraceHit::Hit(seqs.deploy, seqs.deployed, seqs.undeploy),
            "hot hit id {id:?}"
        );
        let tag = stance_cache_parts(
            deploy_pose.stance.expect("stance"),
            seqs.deploy,
            seqs.deployed,
            seqs.undeploy,
        );
        assert_eq!(tag, Some((STANCE_TAG_DEPLOY, 1)));
        // key_buf holds normalized id after lookup; sprite writer clears and reuses it.
        assert_eq!(art.key_buf, "E1");
        write_sprite_cache_key(&mut art.key_buf, id, deploy_pose, tag, None);
        assert!(art.key_buf.starts_with("E1|"));
        assert!(art.key_buf.ends_with("|D1"));
    }
    assert_eq!(art.types.len(), before, "hot hits must not grow types");
    // Negative cache: present None → Negative, never treated as miss.
    assert_eq!(
        infantry_brace_seqs_from_types(&mut art, "gone"),
        TypesBraceHit::Negative
    );
    assert_eq!(
        infantry_brace_seqs_from_types(&mut art, "Gone"),
        TypesBraceHit::Negative
    );
    assert_eq!(art.types.len(), before);
    // True miss stays Miss so caller may resolve once.
    assert_eq!(
        infantry_brace_seqs_from_types(&mut art, "e2"),
        TypesBraceHit::Miss
    );
    // Finite Deploy frames then Deployed loop; Undeploy end → Ready ordinary.
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 0,
        }),
        None,
        135,
    );
    assert_eq!((seq.start, anim), (100, 0));
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 4,
        }),
        None,
        135,
    );
    assert_eq!((seq.start, anim), (140, 0));
    let (seq, anim, used, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: false,
            elapsed: 5,
        }),
        None,
        135,
    );
    assert!(!used);
    assert_eq!((seq.start, anim), (0, 0), "retract done → Ready");
    assert_eq!(
        stance_cache_parts(
            InfantryStance {
                deployed: false,
                elapsed: 5,
            },
            seqs.deploy,
            seqs.deployed,
            seqs.undeploy,
        ),
        None
    );
    // Missing Deployed → Ready fallback matches empty-seq pick.
    let mut missing = seqs;
    missing.deployed = empty_seq();
    let (seq, anim, _, _) = pick_infantry_draw(
        missing,
        2,
        true,
        Some(InfantryStance {
            deployed: true,
            elapsed: 9,
        }),
        None,
        135,
    );
    assert_eq!((seq.start, anim), (0, 0));
    assert_eq!(
        stance_cache_parts(
            InfantryStance {
                deployed: true,
                elapsed: 9,
            },
            missing.deploy,
            missing.deployed,
            missing.undeploy,
        ),
        None
    );
}

#[test]
fn infantry_sequence_keeps_authored_deploy_triple_fields() {
    // Authored triple values stay as parsed — no material-name hardcode.
    let art = Ini::parse(
        b"[GI]\nSequence=GISequence\n[GISequence]\nReady=0,1,1\nWalk=8,6,6\n\
Deploy=300,15,0\nDeployed=292,1,1\nUndeploy=276,2,2\n",
    )
    .expect("ini");
    let seqs = infantry_sequence(&art, "GI", 512);
    assert_eq!(seqs.deploy, parse_seq("300,15,0"));
    assert_eq!(seqs.deployed, parse_seq("292,1,1"));
    assert_eq!(seqs.undeploy, parse_seq("276,2,2"));
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 0,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 300);
    assert_eq!(anim, 0);
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 15,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 292);
    assert_eq!(anim, 0);
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: false,
            elapsed: 1,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 276);
    assert_eq!(anim, 1);
    let (seq, anim, _, _) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: false,
            elapsed: 2,
        }),
        None,
        135,
    );
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
}

#[test]
fn eight_way_body_rad_matches_cardinal_yaw32() {
    // Body discrete path and absolute cardinals agree at N/E/S/W (mod 2π).
    let same =
        |a: f32, b: f32| (a.cos() - b.cos()).abs() < 1e-4 && (a.sin() - b.sin()).abs() < 1e-4;
    assert!(same(facing8_to_rad(0), yaw32_to_rad(0)));
    assert!(same(facing8_to_rad(2), yaw32_to_rad(270 * 32)));
    assert!(same(facing8_to_rad(4), yaw32_to_rad(180 * 32)));
    assert!(same(facing8_to_rad(6), yaw32_to_rad(90 * 32)));
}

#[test]
fn infantry_shp_facing_eight_way_remap() {
    assert_eq!(infantry_shp_facing(0), 7);
    assert_eq!(infantry_shp_facing(1), 6);
    assert_eq!(infantry_shp_facing(2), 5);
    assert_eq!(infantry_shp_facing(3), 4);
    assert_eq!(infantry_shp_facing(4), 3);
    assert_eq!(infantry_shp_facing(5), 2);
    assert_eq!(infantry_shp_facing(6), 1);
    assert_eq!(infantry_shp_facing(7), 0);
    assert_eq!(infantry_shp_facing(8), 7);
}

#[test]
fn sequence_frame_typical_ready_and_walk() {
    // Ready 0,1,1 — map north(0) → SHP 7 → frame 7
    assert_eq!(sequence_frame(0, 1, 1, 0, 0, 0), 7);
    // Ready east(2) → SHP 5
    assert_eq!(sequence_frame(0, 1, 1, 2, 0, 0), 5);
    // Walk 8,6,6 — north anim 3 → 8 + 7*6 + 3 = 53
    assert_eq!(sequence_frame(8, 6, 6, 0, 3, 0), 53);
    // Walk map facing 1 → SHP 6 → 8 + 6*6 + 0 = 44
    assert_eq!(sequence_frame(8, 6, 6, 1, 0, 0), 44);
}

#[test]
fn sequence_frame_eight_directions_ready() {
    let expected = [7usize, 6, 5, 4, 3, 2, 1, 0];
    for map_facing in 0u8..8 {
        assert_eq!(
            sequence_frame(0, 1, 1, map_facing, 0, 0),
            expected[map_facing as usize],
            "map facing {map_facing}"
        );
    }
}

#[test]
fn sequence_frame_stride_unequal_to_frame_count() {
    // frames=6, facing_mult=1 (not equal): north → 8 + 7*1 + 2 = 17
    assert_eq!(sequence_frame(8, 6, 1, 0, 2, 0), 17);
    // east → 8 + 5*1 + 0 = 13
    assert_eq!(sequence_frame(8, 6, 1, 2, 0, 0), 13);
}

#[test]
fn sequence_frame_zero_stride_ignores_direction() {
    assert_eq!(sequence_frame(8, 6, 0, 0, 3, 0), 11);
    assert_eq!(sequence_frame(8, 6, 0, 2, 3, 0), 11);
    assert_eq!(sequence_frame(8, 6, 0, 7, 0, 0), 8);
}

#[test]
fn sequence_frame_clamps_out_of_bounds() {
    // Would be 7 without clamp; body_count=4 → 3
    assert_eq!(sequence_frame(0, 1, 1, 0, 0, 4), 3);
    // Overflow-safe mul/add still clamps
    assert_eq!(sequence_frame(usize::MAX - 1, 1, 1, 0, 0, 10), 9);
    assert_eq!(sequence_frame(0, 1, 1, 0, 0, 0), 7); // no limit
}

#[test]
fn sentry_idle_follows_the_selected_slot_once_and_holds_each_stage_four_ticks() {
    let art = Ini::parse(
        b"[Guard]\nSequence=Seq\n[Seq]\nReady=0,1,1\nIdle1=56,15,0,S\nIdle2=71,15,0,E\n",
    )
    .unwrap();
    let seqs = infantry_sequence(&art, "Guard", 128);
    for (age, frame) in [(0, 56), (11, 58), (12, 59), (15, 59), (16, 60), (59, 70)] {
        assert_eq!(sentry_frame(seqs, 1, age, 3), Some(frame));
    }
    assert_eq!(sentry_frame(seqs, 1, 60, 3), None);
    assert_eq!(sentry_frame(seqs, 2, 0, 3), Some(71));
    assert_eq!(sentry_frame(seqs, 0, 0, 3), None);
}

#[test]
fn infantry_sequence_reads_idle_slots_and_facing_letters() {
    let art = Ini::parse(
        b"[GI]\nSequence=GISequence\n[GISequence]\nReady=0,1,1\nWalk=8,6,6\n\
Idle1=56,15,0,W\nIdle2=71,14,0,E\n",
    )
    .expect("ini");
    let seqs = infantry_sequence(&art, "GI", 512);
    assert_eq!(seqs.idle1.start, 56);
    assert_eq!(seqs.idle1.frames, 15);
    assert_eq!(seqs.idle1.facing_mult, 0);
    assert_eq!(seqs.idle1_facing, Some(1)); // W
    assert_eq!(seqs.idle2.start, 71);
    assert_eq!(seqs.idle2.frames, 14);
    assert_eq!(seqs.idle2_facing, Some(5)); // E
    // Missing Idle* stay empty — no Ready forge.
    let bare = Ini::parse(b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nWalk=8,6,6\n")
        .expect("ini");
    let seqs = infantry_sequence(&bare, "E1", 128);
    assert_eq!(seqs.idle1.frames, 0);
    assert_eq!(seqs.idle2.frames, 0);
    assert_eq!(seqs.idle1_facing, None);
    // Only Idle2 authored → Idle1 empty, Idle2 kept.
    let one = Ini::parse(b"[E1]\nSequence=E1Sequence\n[E1Sequence]\nReady=0,1,1\nIdle2=40,4,0,N\n")
        .expect("ini");
    let seqs = infantry_sequence(&one, "E1", 128);
    assert_eq!(seqs.idle1.frames, 0);
    assert_eq!(seqs.idle2.start, 40);
    assert_eq!(seqs.idle2.frames, 4);
    assert_eq!(seqs.idle2_facing, Some(7)); // N
    assert_eq!(shp_facing_to_map(7), 0);
    assert_eq!(shp_facing_to_map(5), 2);
    assert_eq!(shp_facing_to_map(1), 6);
}

#[test]
fn pick_infantry_idle_period_interval_priority_and_ready_fallback() {
    let mut seqs = sample_brace_seqs();
    seqs.idle1 = Seq {
        start: 56,
        frames: 4,
        facing_mult: 0,
    };
    seqs.idle2 = Seq {
        start: 71,
        frames: 3,
        facing_mult: 0,
    };
    seqs.idle1_facing = Some(1);
    seqs.idle2_facing = Some(5);
    let period = 10u32;
    // Before first cooldown → Ready.
    let (seq, anim, _, face) = pick_infantry_draw(seqs, 0, false, None, Some((2, 5)), period);
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
    assert_eq!(face, None);
    // Find a (unit, still) that lands inside an Idle fidget for this period.
    let mut hit = None;
    for unit in 0u32..32 {
        let cool = idle_cooldown_ticks(unit, period);
        for still in cool..cool.saturating_add(20) {
            if let Some((tag, seq, anim, face)) = pick_idle_fidget(seqs, unit, still, period) {
                hit = Some((unit, still, cool, tag, seq, anim, face));
                break;
            }
        }
        if hit.is_some() {
            break;
        }
    }
    let (unit, still, cool, tag, seq, anim, face) = hit.expect("authored idle must fire");
    assert!(matches!(tag, IDLE_TAG_1 | IDLE_TAG_2));
    assert!(seq.start == 56 || seq.start == 71);
    assert_eq!(
        anim,
        ((still % cool) / IDLE_TICKS_PER_FRAME) as usize % seq.frames
    );
    assert!(face == Some(1) || face == Some(5));
    // Two ticks share one SHP frame.
    if let Some((_, seq_a, anim_a, _)) = pick_idle_fidget(seqs, unit, cool, period)
        && let Some((_, seq_b, anim_b, _)) = pick_idle_fidget(seqs, unit, cool + 1, period)
    {
        assert_eq!(seq_a.start, seq_b.start);
        assert_eq!(anim_a, anim_b);
    }
    // Walk outranks idle.
    let (seq, anim, used, face) =
        pick_infantry_draw(seqs, 3, false, None, Some((unit, still)), period);
    assert!(!used);
    assert_eq!(seq.start, 8);
    assert_eq!(anim, 2);
    assert_eq!(face, None);
    // Deploy outranks idle.
    let (seq, anim, _, face) = pick_infantry_draw(
        seqs,
        0,
        false,
        Some(InfantryStance {
            deployed: true,
            elapsed: 1,
        }),
        Some((unit, still)),
        period,
    );
    assert_eq!(seq.start, 100);
    assert_eq!(anim, 1);
    assert_eq!(face, None);
    // Missing Idle* → Ready even with idle pose.
    let bare = sample_brace_seqs();
    let (seq, anim, _, face) = pick_infantry_draw(bare, 0, false, None, Some((1, 10_000)), period);
    assert_eq!(seq.start, 0);
    assert_eq!(anim, 0);
    assert_eq!(face, None);
}

#[test]
fn idle_cache_keys_use_slot_anim_not_unit_or_still() {
    let pose_a = SpritePose {
        kind: KIND_INFANTRY,
        owner: 0.into(),
        facing: 2,
        frame: 0,
        turret_yaw32: None,
        turret_model: 0,
        chassis_yaw32: None,
        incline: Default::default(),
        panicked: false,
        stance: None,
        idle: Some((7, 100)),
    };
    let pose_b = SpritePose {
        idle: Some((99, 5000)),
        ..pose_a
    };
    // Same resolved Idle1 frame 0 → identical keys regardless of unit/still.
    let ka = sprite_cache_key_idle("e1", pose_a, Some((IDLE_TAG_1, 0)));
    let kb = sprite_cache_key_idle("E1", pose_b, Some((IDLE_TAG_1, 0)));
    assert_eq!(ka, kb);
    assert!(ka.ends_with("|A0"));
    assert!(!ka.contains("7"));
    assert!(!ka.contains("100"));
    // Idle2 and later anim differ.
    let k2 = sprite_cache_key_idle("e1", pose_a, Some((IDLE_TAG_2, 0)));
    let k1b = sprite_cache_key_idle("e1", pose_a, Some((IDLE_TAG_1, 1)));
    assert_ne!(ka, k2);
    assert!(k2.ends_with("|B0"));
    assert_ne!(ka, k1b);
    // Ready (no idle tag) stays distinct.
    let ready = sprite_cache_key("e1", pose_a);
    assert!(!ready.contains("|A"));
    assert!(!ready.contains("|B"));
    assert_ne!(ready, ka);
    // Period parse: 0.15 minutes → 135 ticks at random=0.
    assert_eq!(idle_action_period_ticks(&Ini::default()), 135);
    let rules = Ini::parse(b"[AudioVisual]\nIdleActionFrequency=.15\n").expect("ini");
    assert_eq!(idle_action_period_ticks(&rules), 135);
    let rules = Ini::parse(b"[AudioVisual]\nIdleActionFrequency=0.2\n").expect("ini");
    assert_eq!(idle_action_period_ticks(&rules), 180);
}

#[test]
fn parse_and_clamp_infantry_seq() {
    let s = parse_seq("8,6,1");
    assert_eq!(s.start, 8);
    assert_eq!(s.frames, 6);
    assert_eq!(s.facing_mult, 1);
    let clamped = clamp_seq(s, 20);
    // max index 8 + 1*7 + (frames-1) < 20 → room = 20-8-7 = 5
    assert_eq!(clamped.frames, 5);
    assert_eq!(clamped.start, 8);
    assert_eq!(clamped.facing_mult, 1);

    let ready = parse_seq("0,1,1");
    assert_eq!(ready.facing_mult, 1);
    let walk = parse_seq("8,6,6");
    assert_eq!(walk.frames, 6);
    assert_eq!(walk.facing_mult, 6);

    let zero = parse_seq("4,3,0");
    assert_eq!(zero.facing_mult, 0);
    let clamped_zero = clamp_seq(zero, 5);
    // start=4, frames=3 → 4+3 > 5 → frames=1
    assert_eq!(clamped_zero.frames, 1);
}

#[test]
fn movement_clock_wraps_on_the_authored_strip_and_bounds_cache_entries() {
    let walk = parse_seq("8,9,9");
    let mut keys = std::collections::HashSet::new();
    for age in 0..2000 {
        let stage = movement_frame(age + 1, WALK_TICKS, walk.frames);
        let (_, index, _) = pick_infantry_seq(empty_seq(), walk, empty_seq(), stage, false);
        assert_eq!(index, (age as usize / 3) % 9);
        keys.insert(stage);
    }
    assert_eq!(keys.len(), walk.frames);
    assert_eq!(movement_frame(0, WALK_TICKS, 9), 0);
    assert_eq!(movement_frame(9, WALK_TICKS, 0), 0);
    assert_eq!(movement_frame(4, PANIC_TICKS, 7), 1);
    assert_eq!(movement_frame(5, PANIC_TICKS, 7), 2);
    assert_eq!(movement_frame(29, PANIC_TICKS, 7), 1);
}

#[test]
fn team_colors_by_side() {
    // Campaign / unset seats: side 0 follows player_color; others keep fixed tints.
    let none = [None; rera21_profiles::seats::SIDE_SLOTS];
    let grey = [240, 240, 240];
    assert_eq!(team_rgb(0, 0, &none, grey), PLAYER_COLORS[0]);
    assert_eq!(team_rgb(0, 3, &none, grey), PLAYER_COLORS[3]);
    assert_eq!(team_rgb(0, 8, &none, grey), PLAYER_COLORS[0]); // wraps
    assert_eq!(team_rgb(1, 5, &none, grey), [252, 0, 0]);
    assert_eq!(team_rgb(2, 5, &none, grey), [164, 68, 212]);
    assert_eq!(team_rgb(3, 5, &none, grey), grey);
    assert_ne!(team_rgb(3, 5, &none, grey), [164, 68, 212]);
    assert_ne!(team_rgb(3, 5, &none, grey), [252, 0, 0]);
}

fn test_art(rules: Ini, art_ini: Ini) -> Art {
    let neutral_rgb = building::light_grey_rgb(&rules);
    Art {
        effects: Default::default(),
        infantry_fire: Default::default(),
        vehicle_fire: Default::default(),
        recoil: Default::default(),
        attachments: Default::default(),
        vehicle_layers: Default::default(),
        deployments: HashMap::new(),
        campaign_paints: Vec::new(),
        local_house: None,
        house_palettes: Vec::new(),
        voxel_pages: None,
        beams: BeamBag::default(),
        idle_action_ticks: idle_action_period_ticks(&rules),
        shovel: mining::Shovel::default(),
        theater: theater_info("temperate"),
        rules,
        art_ini,
        palette: None,
        player_color: 0,
        seat_colors: [None; rera21_profiles::seats::SIDE_SLOTS],
        pips: crate::pips::Pips::default(),
        neutral_rgb,
        types: HashMap::new(),
        shapes: RefCell::new(HashMap::new()),
        building_plans: RefCell::new(HashMap::new()),
        building_scheme: None,
        animation_speed: 3,
        building_relief: None,
        cache: HashMap::new(),
        mobile_raster: Default::default(),
        order: VecDeque::new(),
        cache_bytes: 0,
        key_buf: String::new(),
    }
}

#[test]
fn cached_shp_spans_keep_soft_shadows_and_faded_clipped_pixels() {
    let mut art = test_art(Ini::default(), Ini::default());
    let mut raw = Image::new(8, 3, Vec::new());
    raw.shp_bottom = Some(2);
    raw.pixels[40..44].copy_from_slice(&[73, 154, 210, 255]);
    raw.pixels[48..52].copy_from_slice(&[18, 120, 88, 96]);
    raw.mark_emissive(10);
    raw.pixels[68..72].copy_from_slice(&[0, 0, 0, SHADOW_A]);
    art.insert_cache(
        "sheet".into(),
        CachedSprite {
            bytes: raw.storage_bytes(),
            image: raw.clone(),
            ox: -4,
            oy: -1,
        },
    );
    let cached = &art.cache["sheet"];
    assert_eq!(cached.image.covered_span(0, 0, 8), (0, 0));
    assert_eq!(cached.image.covered_span(1, 0, 8), (2, 5));
    assert_eq!(cached.image.covered_span(2, 0, 8), (1, 2));
    assert_eq!(cached.bytes, cached.image.storage_bytes());
    assert_eq!(
        art.cache_bytes,
        raw.storage_bytes() + 3 * std::mem::size_of::<(u16, u16)>()
    );

    let mut clipped = cached.image.clone();
    for occluded in [false, true] {
        if occluded {
            // A foreground wall can remove a pixel after the spans were indexed.
            raw.pixels[43] = 0;
            clipped.pixels[43] = 0;
        }
        for x in [-3, 0, 4] {
            for opacity in [0, 103, 255] {
                let render = |image: &Image| {
                    let mut c = crate::canvas::Canvas {
                        labels: Default::default(),
                        w: 8,
                        h: 3,
                        pixels: [81, 97, 142, 255].repeat(24),
                    };
                    c.blit_faded(image, x, 0, [4320, 3190, 3800], opacity);
                    c.pixels
                };
                assert_eq!(render(&clipped), render(&raw));
            }
        }
    }
}

fn seed_cache(art: &mut Art) {
    art.cache.insert(
        "x".into(),
        CachedSprite {
            image: Image::new(1, 1, vec![0, 0, 0, 0]),
            ox: 0,
            oy: 0,
            bytes: 4,
        },
    );
    art.order.push_back("x".into());
    art.cache_bytes = 4;
}

#[test]
fn set_player_color_updates_and_clears_cache() {
    let mut art = test_art(Ini::default(), Ini::default());
    seed_cache(&mut art);
    art.set_player_color(0); // no-op
    assert_eq!(art.cache.len(), 1);
    art.set_player_color(2);
    assert_eq!(art.player_color, 2);
    assert!(art.cache.is_empty());
    assert_eq!(art.cache_bytes, 0);
    assert_eq!(
        team_rgb(0, art.player_color, &art.seat_colors, art.neutral_rgb),
        PLAYER_COLORS[2]
    );
}

#[test]
fn set_seat_colors_2v2_and_empty_seats_bind_real_path() {
    // 2v2 on sides 0,1,4,5 with middle/later seats empty — real team_rgb path.
    let mut art = test_art(Ini::default(), Ini::default());
    let mut colors = [None; rera21_profiles::seats::SIDE_SLOTS];
    colors[0] = Some(0);
    colors[1] = Some(2);
    colors[4] = Some(3);
    colors[5] = Some(5);
    art.set_seat_colors(colors);
    assert_eq!(
        team_rgb(0, art.player_color, &art.seat_colors, art.neutral_rgb),
        PLAYER_COLORS[0]
    );
    assert_eq!(
        team_rgb(1, art.player_color, &art.seat_colors, art.neutral_rgb),
        PLAYER_COLORS[2]
    );
    assert_eq!(
        team_rgb(4, art.player_color, &art.seat_colors, art.neutral_rgb),
        PLAYER_COLORS[3]
    );
    assert_eq!(
        team_rgb(5, art.player_color, &art.seat_colors, art.neutral_rgb),
        PLAYER_COLORS[5]
    );
    // Empty seat / unset side keeps campaign fallback (not a remapped palette).
    assert_eq!(
        team_rgb(6, art.player_color, &art.seat_colors, art.neutral_rgb),
        [164, 68, 212]
    );
    assert_eq!(
        team_rgb(2, art.player_color, &art.seat_colors, art.neutral_rgb),
        [164, 68, 212]
    );
    // Side 3 neutrals use LightGrey, never purple/red.
    assert_eq!(
        team_rgb(3, art.player_color, &art.seat_colors, art.neutral_rgb),
        art.neutral_rgb
    );
    assert_eq!(art.neutral_rgb, [240, 240, 240]);
    // Cache clears only when the table actually changes.
    seed_cache(&mut art);
    art.set_seat_colors(colors);
    assert_eq!(art.cache.len(), 1);
    colors[0] = Some(1);
    art.set_seat_colors(colors);
    assert!(art.cache.is_empty());
    assert_eq!(art.cache_bytes, 0);
    assert_eq!(
        team_rgb(0, art.player_color, &art.seat_colors, art.neutral_rgb),
        PLAYER_COLORS[1]
    );
}

#[test]
fn mul_mat_identity_and_translation() {
    let a = [1.0, 0.0, 0.0, 2.0, 0.0, 1.0, 0.0, 3.0, 0.0, 0.0, 1.0, 4.0];
    let b = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let r = mul_mat(&a, &b);
    assert_eq!(r[3], 2.0);
    assert_eq!(r[7], 3.0);
    assert_eq!(r[11], 4.0);
    let p = mul_mat_point(&a, 1.0, 0.0, 0.0);
    assert_eq!(p, [3.0, 3.0, 4.0]);
}

#[test]
fn normals_preserve_bright_faces_for_dynamic_light() {
    let light = light_dir_map();
    let top = normal_code(0.0, 0.0, 1.0, light);
    let down = normal_code(0.0, 0.0, -1.0, light);
    assert_eq!(down, 1);
    assert!(top > down);
    assert_eq!(normal_code(light[0], light[1], light[2], light), 253);
    let sample = |value| crate::lighting::BodyLight::from([value; 3]).voxel(top)[0];
    assert!(sample(4096) > sample(3891));
    assert!(sample(3891) > sample(2048));
    assert!(sample(4096).abs_diff(sample(2048) * 2) <= 2);
}

#[test]
fn vehicle_shp_facing_eight_and_thirty_two() {
    let eight = [1usize, 2, 3, 4, 5, 6, 7, 0];
    for map_facing in 0u8..8 {
        assert_eq!(
            vehicle_shp_facing(map_facing, 8),
            eight[map_facing as usize],
            "8-way map facing {map_facing}"
        );
        assert_eq!(
            vehicle_shp_facing(map_facing, 32),
            eight[map_facing as usize] * 4,
            "32-way map facing {map_facing}"
        );
    }
    // Independent from infantry remap.
    assert_ne!(vehicle_shp_facing(0, 8), infantry_shp_facing(0));
    assert_eq!(vehicle_shp_facing(8, 8), vehicle_shp_facing(0, 8));
}

#[test]
fn section_matrix_uses_scaled_hva_without_base_mul() {
    let base = [2.0, 0.0, 0.0, 9.0, 0.0, 2.0, 0.0, 9.0, 0.0, 0.0, 2.0, 9.0];
    let hva_row = [1.0, 0.0, 0.0, 4.0, 0.0, 1.0, 0.0, 5.0, 0.0, 0.0, 1.0, 6.0];
    let section = Section {
        name: "body".into(),
        size: [1, 1, 1],
        min: [0.0, 0.0, 0.0],
        max: [1.0, 1.0, 1.0],
        scale: 0.5,
        transform: base,
        normals_mode: 2,
        voxels: Vec::new(),
    };
    let part = VxlPart {
        role: Role::Hull,
        sections: vec![section.clone()],
        hva: Some(Hva {
            names: vec!["body".into()],
            frames: vec![vec![hva_row]],
        }),
    };
    let got = section_matrix(&part, &part.sections[0], 0, 0);
    let expect = scale_hva_translation(hva_row, 0.5);
    assert_eq!(got, expect);
    // Must not be mul(hva, base).
    assert_ne!(got, mul_mat(&expect, &base));
    // Missing HVA falls back to section base.
    let no_hva = VxlPart {
        role: Role::Hull,
        sections: vec![section.clone()],
        hva: None,
    };
    assert_eq!(section_matrix(&no_hva, &no_hva.sections[0], 0, 0), base);
}

#[test]
fn cached_hull_and_gun_layers_match_one_raster_of_the_whole_vehicle() {
    let mut kit = tiny_vxl_kit(1);
    let mut turret = tiny_vxl_kit(1).parts.pop().unwrap();
    turret.role = Role::Barrel;
    let s = &mut turret.sections[0];
    s.voxels[0].color = 16;
    s.voxels[0].normal = 5;
    let pal = Palette::parse(&[41; 768]).unwrap();
    let mut cache = voxel_layers::Layers::default();
    kit.parts.push(turret);
    let team = Paint(0);
    let history = [[0; 4], [3; 4], [2; 4], [3, 3, 0, 0], [0, 3, 3, 3], [0; 4]];
    for (pass, samples) in history.into_iter().enumerate() {
        let incline = Incline::sample(samples);
        for body in [0, 72, 270, 513, 2059] {
            for tur in [0, 24, 71, 723, 2801, 5130, 9959] {
                let a = yaw32_to_rad(body);
                let b = yaw32_to_rad(tur);
                let colors = VoxelPalette {
                    colors: &pal,
                    pages: None,
                };
                for (forward, steps) in [(0., 0), (-13.25, 1)] {
                    let mount = turret::Pose {
                        yaw: Some(b),
                        forward,
                        steps,
                    };
                    let pose = ModelPose {
                        hull: a,
                        mount,
                        frame: 0,
                        incline,
                        shadow: Some(FULL_SHADOW),
                    };
                    let expected = rasterize_vxl(&kit.parts, colors, pose).unwrap().sprite();
                    let got = cache
                        .composite("vehicle", &kit.parts, colors, team, pose)
                        .unwrap();
                    assert_eq!((got.ox, got.oy), (expected.ox, expected.oy));
                    assert_eq!(got.image, expected.image);
                }
            }
        }
        // Five hulls and seven guns, which only need one layer per hull
        // when they are offset. Five distinct inclines: the last pass
        // reuses the flat layers.
        assert_eq!(cache.entry_count(), (5 + 7 + 5 * 7) * (pass + 1).min(5));
    }
}

const FULL_SHADOW: HullShadow = HullShadow {
    section: 0,
    half_size: false,
};

fn on_level_ground(hull: f32, mount: turret::Pose) -> ModelPose {
    ModelPose {
        hull,
        mount,
        frame: 0,
        incline: Incline::default(),
        shadow: Some(FULL_SHADOW),
    }
}

#[test]
fn an_offset_turret_moves_over_the_hull_without_a_shadow_of_its_own() {
    let mut kit = tiny_vxl_kit(1);
    let mut turret = tiny_vxl_kit(1).parts.pop().unwrap();
    turret.role = Role::Turret;
    turret.sections[0].voxels[0].color = 16;
    kit.parts.push(turret);
    for part in &mut kit.parts {
        // Centred on the axis of rotation, and wide enough for several pixels.
        part.sections[0].min = [-3., -3., 0.];
        part.sections[0].max = [3., 3., 6.];
    }
    let mut rgb = [0; 768];
    rgb[3 * 7] = 63;
    rgb[3 * 16 + 1] = 63;
    let pal = Palette::parse(&rgb).unwrap();
    let colors = VoxelPalette {
        colors: &pal,
        pages: None,
    };
    // Mean position of the pixels accepted by a predicate.
    let place = |plane: &voxel_layers::Plane, pick: fn(&[u8]) -> bool| {
        let mut sum = (0., 0., 0.);
        for (i, _) in plane
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, p)| pick(&p[..]))
        {
            sum.0 += (plane.x + (i % plane.w) as i32) as f32;
            sum.1 += (plane.y + (i / plane.w) as i32) as f32;
            sum.2 += 1.;
        }
        (sum.0 / sum.2, sum.1 / sum.2, sum.2)
    };
    let green = |p: &[u8]| p[1] > 0;
    let red = |p: &[u8]| p[0] > 0;
    let ground = |p: &[u8]| p[3] == SHADOW_A;
    for hull in [0, 1440, 2880, 7200] {
        let body = yaw32_to_rad(hull);
        for gun in [0, 4320] {
            let mount = |forward| turret::Pose {
                yaw: Some(yaw32_to_rad(gun)),
                forward,
                steps: 0,
            };
            let draw = |forward| {
                rasterize_vxl(&kit.parts, colors, on_level_ground(body, mount(forward))).unwrap()
            };
            // Over the same spot the turret hides the hull completely.
            let near = place(&draw(0.), green);
            let far = draw(-60.);
            let moved = place(&far, green);
            let [x, y, _] = mount(-60.).socket(body).map(|v| v * UNIT_SCALE);
            assert!(
                (moved.0 - near.0 - HALF_W * (x - y)).abs() < 1.5,
                "{hull} {gun}"
            );
            assert!(
                (moved.1 - near.1 - HALF_H * (x + y)).abs() < 1.5,
                "{hull} {gun}"
            );
            let still = on_level_ground(body, turret::Pose::default());
            let alone = rasterize_vxl(&kit.parts[..1], colors, still).unwrap();
            assert_eq!(place(&far, red), place(&alone, red));
            assert_eq!(place(&far, ground), place(&alone, ground));
        }
    }
}

#[test]
fn a_sunken_turret_covers_the_hull_and_the_barrel_turns_behind_it() {
    let mut parts = Vec::new();
    for (role, color, floor) in [
        (Role::Hull, 7, 0.),
        (Role::Turret, 8, -4.),
        (Role::Barrel, 9, -4.),
    ] {
        let mut part = tiny_vxl_kit(1).parts.pop().unwrap();
        part.role = role;
        let section = &mut part.sections[0];
        section.voxels[0].color = color;
        section.min = [-3., -3., floor];
        section.max = [3., 3., floor + 6.];
        parts.push(part);
    }
    let mut rgb = [0; 768];
    for channel in 0..3 {
        rgb[3 * (7 + channel) + channel] = 63;
    }
    let pal = Palette::parse(&rgb).unwrap();
    let colors = VoxelPalette {
        colors: &pal,
        pages: None,
    };
    // Clockwise from north. The viewer looks from the south-east.
    for (heading, shown, hidden) in [(45, 2, 1), (180, 2, 1), (225, 1, 2), (0, 1, 2)] {
        let yaw = Some(yaw32_to_rad((360 - heading) % 360 * 32));
        let mount = turret::Pose {
            yaw,
            ..Default::default()
        };
        let pose = on_level_ground(0., mount);
        let plane = rasterize_vxl(&parts, colors, pose).unwrap();
        let pixels = plane.rgba.as_chunks::<4>().0;
        let count = |channel: usize| pixels.iter().filter(|p| p[channel] > 0).count();
        assert_eq!(count(hidden), 0, "{heading}");
        assert!(count(shown) > 4, "{heading}");
        // The upper rows of the hull rise above the sunken pair.
        let alone = rasterize_vxl(&parts[..1], colors, pose).unwrap();
        let hull = alone.rgba.as_chunks::<4>().0.iter().filter(|p| p[0] > 0);
        assert!(count(0) < hull.count(), "{heading}");
    }
}

#[test]
fn a_floating_hull_and_its_shadow_keep_the_extent_that_decides_occlusion() {
    let mut parts = tiny_vxl_kit(1).parts;
    let section = &mut parts[0].sections[0];
    section.min = [-8., -4., 0.];
    section.max = [8., 4., 6.];
    let pal = Palette::parse(&[63; 768]).unwrap();
    let colors = VoxelPalette {
        colors: &pal,
        pages: None,
    };
    for yaw in [0., 1., 2.5] {
        let extent = |pass| {
            let mount = turret::Pose::default();
            let plane = rasterize_voxel_parts(&parts, colors, yaw, mount, 0, pass).unwrap();
            (plane.model_top, plane.model_bottom.unwrap())
        };
        let resting = extent(VoxelPass::Vehicle(Incline::default(), Some(FULL_SHADOW)));
        assert_eq!(extent(VoxelPass::Airframe(Incline::default())), resting);
        let flat = extent(VoxelPass::GroundProjection(FULL_SHADOW));
        // The floor of this hull is level with the ground.
        assert!((flat.1 - resting.1).abs() <= 1 && flat.0 > resting.0);
    }
}

#[test]
fn vehicle_cache_distinguishes_banks_and_both_ends_of_a_transition() {
    let mut pose = cache_pose(KIND_VEHICLE, 0, 2, 0, Some(2880), Some(2880), false);
    let mut keys = std::collections::HashSet::new();
    for history in [
        [0; 4],
        [1; 4],
        [3; 4],
        [3, 0, 0, 0],
        [3, 3, 0, 0],
        [3, 3, 3, 0],
        [0, 3, 3, 3],
    ] {
        pose.incline = Incline::sample(history);
        assert!(keys.insert(sprite_cache_key("vehicle", pose)));
    }
}

pub(super) fn tiny_vxl_kit(voxel_count: usize) -> VxlVehicleKit {
    let voxels = vec![
        rera21_assets::voxel::Voxel {
            x: 0,
            y: 0,
            z: 0,
            color: 7,
            normal: 1,
        };
        voxel_count.max(1)
    ];
    let part = VxlPart {
        role: Role::Hull,
        sections: vec![Section {
            name: "body".into(),
            size: [1, 1, 1],
            min: [0.0, 0.0, 0.0],
            max: [1.0, 1.0, 1.0],
            scale: 1.0,
            transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals_mode: 2,
            voxels,
        }],
        hva: Some(Hva {
            names: vec!["body".into()],
            frames: vec![vec![[
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
            ]]],
        }),
    };
    let parts = vec![part];
    let bytes = vxl_storage_bytes(&parts);
    VxlVehicleKit { parts, bytes }
}

fn vehicle_vxl_type(stem: &str) -> TypeArt {
    TypeArt {
        kind: TypeKind::VehicleVxl {
            stem: stem.to_ascii_lowercase(),
            rig: Rc::default(),
            shadow: Some(FULL_SHADOW),
            kit: Rc::new(RefCell::new(None)),
        },
    }
}

fn type_kit_cell(art: &Art, key: &str) -> Rc<RefCell<Option<VxlVehicleKit>>> {
    match art.types.get(key) {
        Some(Some(TypeArt {
            kind: TypeKind::VehicleVxl { kit, .. },
        })) => Rc::clone(kit),
        _ => panic!("missing vehicle vxl type {key}"),
    }
}

#[test]
fn a_vehicle_turn_has_the_same_angles_before_and_after_kit_caching() {
    let mut kit = tiny_vxl_kit(1);
    kit.parts.push(VxlPart {
        role: Role::Turret,
        ..Default::default()
    });
    let pose = cache_pose(KIND_VEHICLE, 0, 4, 5, Some(4050), Some(4035), false);
    let cold = vehicle_display_pose(pose, None);
    let warm = vehicle_display_pose(pose, Some(&kit));
    assert_eq!(
        (cold.chassis_yaw32, cold.turret_yaw32),
        (Some(3960), Some(3960))
    );
    assert_eq!(cold.chassis_yaw32, warm.chassis_yaw32);
    assert_eq!(cold.turret_yaw32, warm.turret_yaw32);
    // Until the kit is known, the request could be for directional SHP art.
    assert_eq!((cold.facing, cold.frame), (pose.facing, pose.frame));
}

#[test]
fn vehicle_pose_reuses_only_equivalent_rasters() {
    let mut kit = tiny_vxl_kit(1);
    let mut pose = cache_pose(KIND_VEHICLE, 0, 1, 0, Some(600), Some(1200), false);
    let idle = vehicle_display_pose(pose, Some(&kit));
    pose.facing = 4;
    pose.frame = 6;
    pose.turret_yaw32 = Some(1800);
    assert_eq!(vehicle_display_pose(pose, Some(&kit)), idle);
    assert_eq!(idle.chassis_yaw32, Some(1080));
    pose.chassis_yaw32 = Some(1201);
    assert_eq!(vehicle_display_pose(pose, Some(&kit)), idle);
    pose.chassis_yaw32 = Some(1260);
    assert_eq!(
        vehicle_display_pose(pose, Some(&kit)).chassis_yaw32,
        Some(1440)
    );
    assert_ne!(vehicle_display_pose(pose, Some(&kit)), idle);
    pose.chassis_yaw32 = Some(11519);
    assert_eq!(
        vehicle_display_pose(pose, Some(&kit)).chassis_yaw32,
        Some(0)
    );
    pose.chassis_yaw32 = None;
    assert_eq!(vehicle_display_pose(pose, Some(&kit)).facing, 4);
    let hva = kit.parts[0].hva.as_mut().unwrap();
    hva.frames.push(hva.frames[0].clone());
    kit.parts.push(VxlPart {
        role: Role::Turret,
        ..Default::default()
    });
    let animated = vehicle_display_pose(pose, Some(&kit));
    assert_eq!(animated.frame, 2);
    assert_eq!(animated.turret_yaw32, Some(1800));
    pose.frame = 5;
    assert_eq!(vehicle_display_pose(pose, Some(&kit)).frame, 0);
}

#[test]
fn vxl_kit_reuses_parsed_parts_across_type_clones() {
    let cell = Rc::new(RefCell::new(None));
    let kit = tiny_vxl_kit(4);
    let sections_ptr = kit.parts[0].sections.as_ptr();
    let voxels_ptr = kit.parts[0].sections[0].voxels.as_ptr();
    let hva_frames = kit.parts[0]
        .hva
        .as_ref()
        .map(|h| h.frames.len())
        .unwrap_or(0);
    *cell.borrow_mut() = Some(kit);
    let a = TypeArt {
        kind: TypeKind::VehicleVxl {
            stem: "mtnk".into(),
            rig: Rc::default(),
            shadow: Some(FULL_SHADOW),
            kit: Rc::clone(&cell),
        },
    };
    let b = a.clone();
    match (&a.kind, &b.kind) {
        (TypeKind::VehicleVxl { kit: ka, .. }, TypeKind::VehicleVxl { kit: kb, .. }) => {
            assert!(Rc::ptr_eq(ka, kb));
            let guard = ka.borrow();
            let hit = guard.as_ref().expect("parsed");
            // Same allocation — pose path clones TypeArt, not voxel buffers.
            assert_eq!(hit.parts[0].sections.as_ptr(), sections_ptr);
            assert_eq!(hit.parts[0].sections[0].voxels.as_ptr(), voxels_ptr);
            assert_eq!(
                hit.parts[0].hva.as_ref().map(|h| h.frames.len()),
                Some(hva_frames)
            );
        }
        _ => panic!("expected vehicle vxl"),
    }
}

#[test]
fn vxl_kit_budget_evicts_via_install_and_oversize_still_draws() {
    let mut art = test_art(Ini::default(), Ini::default());
    // Production type keys are normalize_id (ASCII uppercase).
    let chunk = VXL_KIT_BYTE_LIMIT / 3 + 32;
    for i in 0..3 {
        let id = format!("XV{i}");
        art.types
            .insert(id.clone(), Some(vehicle_vxl_type(&id.to_ascii_lowercase())));
        let cell = type_kit_cell(&art, &id);
        let mut kit = tiny_vxl_kit(1);
        kit.bytes = chunk;
        assert!(
            art.install_vxl_kit(&cell, kit).is_none(),
            "under-budget chunk must retain"
        );
    }
    assert!(art.resident_vxl_kit_bytes() <= VXL_KIT_BYTE_LIMIT);
    assert_eq!(
        [
            type_kit_cell(&art, "XV0").borrow().is_some(),
            type_kit_cell(&art, "XV1").borrow().is_some(),
            type_kit_cell(&art, "XV2").borrow().is_some(),
        ]
        .into_iter()
        .filter(|&live| live)
        .count(),
        2,
        "third install must evict one non-priority resident via production path"
    );

    // Priority type keeps geometry while later installs reclaim other slots.
    art.types
        .insert("MTNK".into(), Some(vehicle_vxl_type("mtnk")));
    let priority = type_kit_cell(&art, "MTNK");
    assert!(art.install_vxl_kit(&priority, tiny_vxl_kit(2)).is_none());
    for i in 0..4 {
        let id = format!("ZV{i}");
        art.types
            .insert(id.clone(), Some(vehicle_vxl_type(&id.to_ascii_lowercase())));
        let cell = type_kit_cell(&art, &id);
        let mut kit = tiny_vxl_kit(1);
        kit.bytes = chunk;
        let _ = art.install_vxl_kit(&cell, kit);
    }
    assert!(priority.borrow().is_some(), "priority kit retained");
    assert!(art.resident_vxl_kit_bytes() <= VXL_KIT_BYTE_LIMIT);

    // Single kit above the Art budget still rasters (ephemeral, not retained).
    let mut huge = tiny_vxl_kit(3);
    huge.bytes = VXL_KIT_BYTE_LIMIT.saturating_add(64);
    let hva_frames = huge.parts[0]
        .hva
        .as_ref()
        .map(|h| h.frames.len())
        .unwrap_or(0);
    art.types
        .insert("HEAVY".into(), Some(vehicle_vxl_type("heavy")));
    let heavy_cell = type_kit_cell(&art, "HEAVY");
    let before = art.resident_vxl_kit_bytes();
    let ephemeral = art
        .install_vxl_kit(&heavy_cell, huge)
        .expect("oversize must stay ephemeral");
    assert_eq!(art.resident_vxl_kit_bytes(), before);
    assert!(heavy_cell.borrow().is_none());
    assert!(!ephemeral.parts.is_empty());
    assert_eq!(
        ephemeral.parts[0].hva.as_ref().map(|h| h.frames.len()),
        Some(hva_frames)
    );
    assert!(art.resident_vxl_kit_bytes() <= VXL_KIT_BYTE_LIMIT);

    // Hit path: retained kit stays put without needing another install walk outcome.
    let again = art.install_vxl_kit(&priority, tiny_vxl_kit(9));
    assert!(again.is_none());
    assert!(priority.borrow().is_some());
    assert_eq!(
        priority
            .borrow()
            .as_ref()
            .map(|k| k.parts[0].sections[0].voxels.len()),
        Some(2)
    );
}

#[test]
fn vxl_kit_survives_sprite_tint_clear_and_keeps_yaw_split() {
    let mut art = test_art(Ini::default(), Ini::default());
    art.types
        .insert("GTNK".into(), Some(vehicle_vxl_type("gtnk")));
    let cell = type_kit_cell(&art, "GTNK");
    assert!(art.install_vxl_kit(&cell, tiny_vxl_kit(3)).is_none());
    seed_cache(&mut art);
    assert_eq!(art.cache.len(), 1);
    art.set_player_color(4);
    assert!(art.cache.is_empty());
    // Geometry kit is on the type entry — tint clear must not drop it.
    assert!(cell.borrow().is_some());
    assert!(Rc::strong_count(&cell) >= 1);
    let body = facing8_to_rad(2);
    let tur = yaw32_to_rad(90 * 32);
    assert!((part_yaw_rad(Role::Hull, body, Some(tur)) - body).abs() < 1e-6);
    assert!((part_yaw_rad(Role::Turret, body, Some(tur)) - tur).abs() < 1e-6);
}

#[test]
fn vxl_storage_charges_spare_capacity_without_counting_voxels_twice() {
    let mut kit = tiny_vxl_kit(10);
    let voxels = &mut kit.parts[0].sections[0].voxels;
    let before = voxels.capacity();
    voxels.reserve_exact(100);
    let growth = (voxels.capacity() - before) * std::mem::size_of_val(&voxels[0]);
    assert_eq!(vxl_storage_bytes(&kit.parts), kit.bytes + growth);
}

#[test]
fn light_dir_maps_world_y_up_to_rust_map_axes() {
    let d = light_dir_map();
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    assert!((len - 1.0).abs() < 1e-5);
    // (X,Y-up,Z)=LIGHT_WORLD → map (X,Z,Y); Z component is former world Y.
    assert!(d[2] > 0.0);
    assert!(d[0] < 0.0);
}

#[test]
fn normals_mode_counts() {
    assert_eq!(decoded_normals(1).len(), 16 * 3);
    assert_eq!(decoded_normals(2).len(), 36 * 3);
    assert_eq!(decoded_normals(4).len(), 244 * 3);
    assert!(normals_for(0).is_none());
    assert!(normals_for(9).is_none());
}

#[test]
fn theater_defaults_and_snow() {
    let t = theater_info("SNOW");
    assert_eq!(t.ext, ".sno");
    assert_eq!(t.new_theater, 'a');
    assert_eq!(t.unit_pal, "unitsno.pal");
    let d = theater_info("nope");
    assert_eq!(d.ext, ".tem");
    assert_eq!(d.unit_pal, "unittem.pal");
    assert_eq!(d.new_theater, 't');
}

#[test]
fn priority_mcv_mtnk_e1_kinds_and_rules_image() {
    assert_eq!(kind_hint_for_priority("MCV"), KIND_VEHICLE);
    assert_eq!(kind_hint_for_priority("AMCV"), KIND_VEHICLE);
    assert_eq!(kind_hint_for_priority("MTNK"), KIND_VEHICLE);
    assert_eq!(kind_hint_for_priority("GTNK"), KIND_VEHICLE);
    assert_eq!(kind_hint_for_priority("E1"), KIND_INFANTRY);
    assert_eq!(kind_hint_for_priority("GI"), KIND_INFANTRY);
    assert_eq!(kind_hint_for_priority("GACNST"), KIND_BUILDING);
    assert!(PRIORITY_TYPES.contains(&"MCV"));
    assert!(PRIORITY_TYPES.contains(&"MTNK"));
    assert!(PRIORITY_TYPES.contains(&"E1"));

    let rules = Ini::parse(
        b"[E1]\nImage=GI\n[GI]\nStrength=125\n[MTNK]\nImage=GTNK\n[GTNK]\nStrength=300\n[MCV]\nImage=AMCV\n[AMCV]\nStrength=1000\n",
    )
    .expect("rules");
    assert_eq!(resolve_rules_image(&rules, "E1"), "GI");
    assert_eq!(resolve_rules_image(&rules, "MTNK"), "GTNK");
    assert_eq!(resolve_rules_image(&rules, "MCV"), "AMCV");
    assert_eq!(resolve_rules_image(&rules, "GI"), "GI");
}

#[test]
fn voxel_kit_and_metadata_share_the_rules_image() {
    let rules = Ini::parse(b"[ALIAS]\nImage=BFRT\n").unwrap();
    let art =
        Ini::parse(b"[BFRT]\nVoxel=yes\nImage=SREF\n[SREF]\nVoxel=yes\n[FOOT]\nImage=SPRITE\n")
            .unwrap();
    for (id, expected) in [
        ("BFRT", "BFRT"),
        ("ALIAS", "BFRT"),
        ("SREF", "SREF"),
        ("FOOT", "SPRITE"),
    ] {
        let section = resolve_art_section(&art, &resolve_rules_image(&rules, id), id);
        assert_eq!(
            resolve_image_stem(&art, &rules, &section, id, &theater_info("temperate")),
            expected
        );
    }
}

#[test]
fn theater_unit_palette_names() {
    assert_eq!(theater_info("temperate").unit_pal, "unittem.pal");
    assert_eq!(theater_info("snow").unit_pal, "unitsno.pal");
    assert_eq!(theater_info("urban").unit_pal, "uniturb.pal");
    assert_eq!(theater_info("desert").unit_pal, "unitdes.pal");
}

#[test]
fn building_shape_reads_foundation_and_height() {
    let rules = Ini::parse(
        b"[BuildingTypes]\n0=GACNST\n1=NACNST\n2=YACNST\n3=GAPOWR\n\
[GACNST]\nImage=GACNST\n[NACNST]\nImage=NACNST\n[YACNST]\nImage=YACNST\n[GAPOWR]\nImage=GAPOWR\n",
    )
    .expect("rules");
    let art_ini = Ini::parse(
        b"[GACNST]\nFoundation=4x4\nHeight=4\n\
[NACNST]\nFoundation=4x4\nHeight=6\n\
[YACNST]\nFoundation=4x4\nHeight=4\n\
[GAPOWR]\nFoundation=2x2\nHeight=4\n",
    )
    .expect("art");
    let art = test_art(rules, art_ini);
    assert_eq!(art.building_shape("GACNST"), (4, 4, 4));
    assert_eq!(art.building_shape("NACNST"), (4, 4, 6));
    assert_eq!(art.building_shape("YACNST"), (4, 4, 4));
    assert_eq!(art.building_shape("GAPOWR"), (2, 2, 4));
    // Cache hit returns the same triple.
    assert_eq!(art.building_shape("gacnst"), (4, 4, 4));
}

#[test]
fn building_shape_image_redirect_and_fallbacks() {
    let rules = Ini::parse(b"[ALIAS]\nImage=REALBLD\n[FLAT]\nImage=FLAT\n").expect("rules");
    let art_ini =
        Ini::parse(b"[REALBLD]\nFoundation=3x2\nHeight=5\n[FLAT]\nFoundation=2x1\nHeight=0\n")
            .expect("art");
    let art = test_art(rules, art_ini);
    assert_eq!(art.building_shape("ALIAS"), (3, 2, 5));
    // Explicit Height=0 is legal and kept.
    assert_eq!(art.building_shape("FLAT"), (2, 1, 0));
    let short = Ini::parse(b"[OBJECT]\nFoundation=1x1\n").unwrap();
    assert_eq!(
        resolve_building_shape(&Ini::default(), &short, "OBJECT"),
        (1, 1, 2)
    );
    // Missing / synthetic → 1x1 H0.
    assert_eq!(art.building_shape("MISSING"), (1, 1, 0));
    assert_eq!(art.building_shape("BASE"), (1, 1, 0));
    assert_eq!(art.building_shape(""), (1, 1, 0));
    let wide = Ini::parse(b"[WIDE]\nFoundation=13x2\nHeight=3\n").expect("art");
    let art_wide = test_art(Ini::default(), wide);
    assert_eq!(art_wide.building_shape("WIDE"), (13, 2, 3));
    assert_eq!(parse_building_foundation(Some("2049x2")), None);
}

#[test]
fn building_sprite_centers_on_first_cell_top() {
    // pose-(0,15) is the diamond top; sheet centered there.
    assert_eq!(building_sprite_offset(40, 48), (-20, -24 - BUILDING_TOP_DY));
    assert_eq!(building_sprite_offset(1, 1), (0, 0 - BUILDING_TOP_DY));
    assert_eq!(BUILDING_TOP_DY, 15);
}

#[test]
fn covered_area_joins_body_and_shadow_inside_the_sheet() {
    let frame = |x, y, width, height| rera21_assets::shp::Frame {
        x,
        y,
        width,
        height,
        pixels: vec![1; width * height],
    };
    let sheet = (40, 48);
    let (body, shadow) = (frame(12, 4, 6, 20), frame(14, 20, 30, 8));
    assert_eq!(covered_area([Some(&body), None], sheet), (12, 4, 6, 20));
    assert_eq!(
        covered_area([Some(&body), Some(&shadow)], sheet),
        (12, 4, 28, 24)
    );
    // An empty cel still needs a valid image.
    assert_eq!(
        covered_area([Some(&frame(0, 0, 0, 0)), None], sheet),
        (0, 0, 1, 1)
    );
}

#[test]
fn infantry_shp_centers_on_full_sheet() {
    // GI sheet-style: foot at canvas center, not 3/4 height (avoids floating feet).
    assert_eq!(shp_sprite_offset(ShpAnchor::Infantry, 40, 48), (-20, -24));
    assert_eq!(shp_sprite_offset(ShpAnchor::Infantry, 1, 1), (0, 0));
    assert_eq!(shp_sprite_offset(ShpAnchor::Infantry, 33, 41), (-16, -20));
    // Odd sizes use truncating /2 (same as width/height integer center).
    assert_eq!(
        shp_sprite_offset(ShpAnchor::Infantry, 40, 48),
        shp_sprite_offset(ShpAnchor::Vehicle, 40, 48)
    );
}

#[test]
fn vehicle_sheet_centres_on_ground_and_building_uses_top_vertex() {
    assert_eq!(shp_sprite_offset(ShpAnchor::Vehicle, 40, 48), (-20, -24));
    assert_eq!(shp_sprite_offset(ShpAnchor::Vehicle, 1, 1), (0, 0));
    assert_eq!(
        shp_sprite_offset(ShpAnchor::Building, 40, 48),
        building_sprite_offset(40, 48)
    );
    assert_eq!(
        shp_sprite_offset(ShpAnchor::Building, 1, 1),
        building_sprite_offset(1, 1)
    );
}

#[test]
fn parse_building_foundation_and_height_bounds() {
    assert_eq!(parse_building_foundation(Some("4x4")), Some((4, 4)));
    assert_eq!(parse_building_foundation(Some(" 2 x 3 ")), Some((2, 3)));
    assert_eq!(parse_building_foundation(Some("0x2")), None);
    assert_eq!(parse_building_foundation(Some("wide")), None);
    assert_eq!(parse_building_height(Some("0")), 0);
    assert_eq!(parse_building_height(Some("6")), 6);
    assert_eq!(parse_building_height(None), 2);
    assert_eq!(parse_building_height(Some("invalid")), 2);
    assert_eq!(parse_building_height(Some("-3")), 0);
    assert_eq!(parse_building_height(Some("999")), HEIGHT_MAX);
}

#[test]
fn cold_weather_sheet_uses_type_flag_and_resolved_sprite_name() {
    let rules = Ini::parse(b"[SCOUT]\nImage=MAN\nAlternateArcticArt=yes\n[GUARD]\nImage=MAN\n[DRIVER]\nAlternateArcticArt=no\n").unwrap();
    let art = Ini::parse(b"[MAN]\nImage=SUIT.SHP\n[DRIVER]\nImage=BOOT\n").unwrap();
    let sheet = |id: &str, terrain: &str| {
        let art_id = resolve_art_section(&art, &resolve_rules_image(&rules, id), id);
        resolve_image_stem(&art, &rules, &art_id, id, &theater_info(terrain))
    };
    assert_eq!(sheet("SCOUT", "SNOW"), "SUITA");
    assert_eq!(sheet("SCOUT", "temperate"), "SUIT");
    assert_eq!(sheet("SCOUT", "urban"), "SUIT");
    assert_eq!(sheet("GUARD", "snow"), "SUIT");
    assert_eq!(sheet("DRIVER", "snow"), "BOOT");
}
