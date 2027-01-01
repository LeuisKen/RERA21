use super::*;
use crate::art::{BEAM_LEPTONS_PER_TILE, beam_trunc1};
use crate::canvas::Canvas;
use crate::scene::VIEW_W;
use rera21_assets::ini::Ini;

fn shot_beam(tick: u32, from: u32, color: [u8; 3]) -> ShotDto {
    ShotDto {
        laser: None,
        from,
        to: from + 1,
        x: 1,
        y: 1,
        tx: 4,
        ty: 1,
        tick,
        flight: 0,
        style: 0,
        anim: String::new(),
        beam: Some(color),
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        source_lift: 0,
        impact_light: None,
        animation_id: 0,
        rotary_pair: None,
        gunner_mode: None,
        elite: false,
        source_air_height: 0,
        target_air_height: 0,
        arc: None,
        projectile_position: None,
        target_lift: 0,
    }
}

fn shot_tracer(tick: u32) -> ShotDto {
    ShotDto {
        laser: None,
        from: 9,
        to: 10,
        x: 0,
        y: 0,
        tx: 1,
        ty: 0,
        tick,
        flight: 0,
        style: 0,
        anim: String::new(),
        beam: None,
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
        source_lift: 0,
        impact_light: None,
        animation_id: 0,
        rotary_pair: None,
        gunner_mode: None,
        elite: false,
        source_air_height: 0,
        target_air_height: 0,
        arc: None,
        projectile_position: None,
        target_lift: 0,
    }
}

fn unit(id: u32, type_id: Option<&str>) -> UnitDto {
    UnitDto {
        id,
        side: 0,
        kind: 0,
        x: 1,
        y: 1,
        hp: 100,
        type_id: type_id.map(str::to_string),
        max_hp: None,
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

#[test]
fn retain_expire_and_rewind() {
    let mut bag = BeamBag::default();
    let a = shot_beam(10, 1, [0, 255, 0]);
    push_beam(&mut bag, &a, 0, 0, 0);
    push_beam(&mut bag, &shot_tracer(10), 0, 0, 0);
    assert_eq!(bag.len(), 1);

    expire(&mut bag, 10 + BEAM_LIFE_TICKS - 1);
    assert_eq!(bag.len(), 1);
    expire(&mut bag, 10 + BEAM_LIFE_TICKS);
    assert_eq!(bag.len(), 0);

    push_beam(&mut bag, &shot_beam(20, 2, [255, 0, 0]), 0, 0, 0);
    assert!(begin_tick(&mut bag, 20));
    assert_eq!(bag.len(), 1);
    assert!(begin_tick(&mut bag, 0));
    assert_eq!(bag.len(), 0);
    assert!(!begin_tick(&mut bag, 0));
    assert!(begin_tick(&mut BeamBag::default(), 0));
}

#[test]
fn optical_pulse_fades_additively_and_clips_at_the_sidebar() {
    let mut c = Canvas::new();
    let ray = LaserDto {
        duration: 10,
        width: 3,
        ..LaserDto::default()
    };
    let x = VIEW_W - 2;
    let offset = |x: i32, y: i32| (y as usize * 1280 + x as usize) * 4;
    let center = offset(x, 20);
    let edge = offset(x, 21);
    for (elapsed, green) in [(0, 255), (5, 180), (10, 80)] {
        c.clear([20, 80, 0, 255]);
        draw_laser(
            &mut c,
            (x - 4, 20),
            (x + 12, 20),
            [0, 200, 80],
            ray,
            elapsed,
        );
        assert_eq!(c.pixels[center + 1], green);
        assert_eq!(c.pixels[center], if elapsed == 0 { 32 } else { 20 });
        assert_eq!(c.pixels[offset(VIEW_W, 20) + 1], 80);
        if elapsed < 10 {
            assert!(c.pixels[edge + 1] > 80 && c.pixels[edge + 1] < green);
        }
    }
}

#[test]
fn optical_halo_is_symmetric_and_boosted_only_in_the_core() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    let mut ray = LaserDto {
        duration: 15,
        width: 3,
        ..LaserDto::default()
    };
    draw_laser(&mut c, (10, 10), (30, 30), [0, 192, 64], ray, 0);
    let green = |c: &Canvas, x: usize, y: usize| c.pixels[(y * c.w + x) * 4 + 1];
    for (n, value) in [192, 96, 48, 24, 0].into_iter().enumerate() {
        assert_eq!(green(&c, 20, 20 - n), value);
        assert_eq!(green(&c, 20, 20 + n), value);
    }
    ray.width = 5;
    draw_laser(&mut c, (40, 10), (40, 30), [0, 192, 64], ray, 0);
    assert_eq!(green(&c, 40, 20), 255);
    assert_eq!(green(&c, 42, 20), 192);
    assert_eq!(green(&c, 45, 20), 24);
    assert_eq!(green(&c, 46, 20), 0);
}

#[test]
fn fixed_building_pixels_apply_per_socket_after_flh_only_for_optics() {
    let mut art = Art::bare_beams_with_art_ini(Ini::parse(
        b"[POST]\nPrimaryFireFLH=0,0,378\nPrimaryFirePixelOffset=0,-4\nSecondaryFirePixelOffset=15,0\n"
    ).unwrap());
    let mut source = unit(1, Some("POST"));
    source.kind = super::super::KIND_BASE;
    let mut shot = shot_beam(1, 1, [0, 200, 100]);
    let units = [source];
    assert_eq!(muzzle_delta_for(&mut art, &units, &shot), (-128, 378, -128));
    shot.laser = Some(LaserDto::default());
    let (x, y, z) = muzzle_delta_for(&mut art, &units, &shot);
    assert_eq!(beam_world3_to_iso(x.into(), y.into(), z.into()), (0, -73));
    shot.slot = 1;
    let (x, y, z) = muzzle_delta_for(&mut art, &units, &shot);
    assert_eq!(beam_world3_to_iso(x.into(), y.into(), z.into()), (15, -15));
}

#[test]
fn optical_and_wave_beams_expire_independently() {
    let mut bag = BeamBag::default();
    let mut ray = shot_beam(8, 1, [255, 0, 0]);
    ray.laser = Some(LaserDto {
        duration: 4,
        width: 2,
        ..LaserDto::default()
    });
    ray.source_air_height = 79;
    ray.target_air_height = 281;
    push_beam(&mut bag, &ray, 0, 0, 0);
    push_beam(&mut bag, &shot_beam(8, 2, [0, 255, 0]), 0, 0, 0);
    expire(&mut bag, 11);
    assert_eq!(bag.len(), 2);
    assert_eq!(
        (
            bag.entries[0].source_air_height,
            bag.entries[0].target_air_height
        ),
        (79, 281)
    );
    expire(&mut bag, 12);
    assert_eq!(bag.len(), 1);
    assert!(bag.entries[0].laser.is_none());
}

#[test]
fn bag_grows_with_active_events() {
    let mut bag = BeamBag::default();
    let n = 512;
    for i in 0..(n as u32) {
        push_beam(&mut bag, &shot_beam(5, i, [1, 2, 3]), 0, 0, 0);
    }
    assert_eq!(bag.len(), n);
    assert!(bag.entries.capacity() >= n);
}

#[test]
fn expire_before_ingest_drops_stale_then_keeps_new() {
    let mut bag = BeamBag::default();
    push_beam(&mut bag, &shot_beam(1, 1, [9, 9, 9]), 0, 0, 0);
    assert_eq!(bag.len(), 1);
    expire(&mut bag, 1 + BEAM_LIFE_TICKS);
    assert_eq!(bag.len(), 0);
    push_beam(&mut bag, &shot_beam(20, 2, [1, 2, 3]), 0, 0, 0);
    assert_eq!(bag.len(), 1);
    assert_eq!(bag.entries[0].fire_tick, 20);
}

#[test]
fn two_bags_stay_isolated() {
    let mut a = BeamBag::default();
    let mut b = BeamBag::default();
    push_beam(&mut a, &shot_beam(3, 1, [0, 255, 0]), 0, 0, 0);
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 0);
    push_beam(&mut b, &shot_beam(7, 2, [255, 0, 0]), 0, 0, 0);
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 1);
    assert_eq!(a.entries[0].color, [0, 255, 0]);
    assert_eq!(b.entries[0].color, [255, 0, 0]);
    a.clear();
    assert_eq!(a.len(), 0);
    assert_eq!(b.len(), 1);
}

#[test]
fn offscreen_segment_rejected() {
    assert!(!segment_may_show(
        (crate::scene::VIEW_W, crate::scene::VIEW_H),
        (-200, -200),
        (-100, -100)
    ));
    assert!(segment_may_show(
        (crate::scene::VIEW_W, crate::scene::VIEW_H),
        (0, 0),
        (10, 10)
    ));
    assert!(segment_may_show(
        (crate::scene::VIEW_W, crate::scene::VIEW_H),
        (-10, 100),
        (10, 100)
    ));
}

#[test]
fn amplitude_matches_art_helper_across_life() {
    assert_eq!(beam_amplitude(0), 0.0);
    assert!(beam_amplitude(BEAM_LIFE_TICKS / 2) > 0.0);
    assert_eq!(
        beam_amplitude(BEAM_LIFE_TICKS),
        beam_trunc1(BEAM_LEPTONS_PER_TILE / 6.0)
    );
}

#[test]
fn muzzle_falls_back_without_type_or_flh_and_lifts_with_primary() {
    let mut art = Art::bare_beams_with_art_ini(
        Ini::parse(b"[DESO]\nPrimaryFireFLH=0,0,120\nSecondaryFireFLH=0,0,40\n").unwrap(),
    );
    let units = [unit(1, Some("DESO"))];
    let mut primary = shot_beam(1, 1, [0, 255, 0]);
    primary.slot = 0;
    primary.yaw32 = 0;
    let (ox, oy, oz) = muzzle_delta_for(&mut art, &units, &primary);
    assert_eq!((ox, oy, oz), (0, 120, 0), "primary vertical FLH");

    let mut secondary = primary.clone();
    secondary.slot = 1;
    assert_eq!(
        muzzle_delta_for(&mut art, &units, &secondary),
        (0, 40, 0),
        "secondary slot FLH"
    );

    // Unassigned type_id → foot sample.
    assert_eq!(
        muzzle_delta_for(&mut art, &[unit(1, None)], &primary),
        (0, 0, 0)
    );
    // Fog-cleared from id.
    let mut fog = primary.clone();
    fog.from = 0;
    assert_eq!(muzzle_delta_for(&mut art, &units, &fog), (0, 0, 0));
    // Missing art key → foot.
    assert_eq!(
        muzzle_delta_for(&mut art, &[unit(1, Some("E1"))], &primary),
        (0, 0, 0)
    );

    // Ingest freezes muzzle offsets for the beam lifetime.
    let mut bag = BeamBag::default();
    push_beam(&mut bag, &primary, ox, oy, oz);
    assert_eq!(bag.entries[0].oy, 120);
    assert_eq!(bag.entries[0].ox, 0);
}

#[test]
fn barrel_rotates_independently_from_hull_mount() {
    let mut art = Art::bare_beams_with_art_ini(
        Ini::parse(b"[GUN]\nPrimaryFireFLH=100,0,40\nTurretOffset=20\n").unwrap(),
    );
    let mut shot = shot_beam(1, 2, [1, 1, 1]);
    shot.yaw32 = 270 * 32;
    shot.hull_yaw32 = 180 * 32;
    let units = [unit(2, Some("GUN"))];
    assert_eq!(muzzle_delta_for(&mut art, &units, &shot), (100, 40, 20));
}

#[test]
fn muzzle_direction_rotates_forward_with_yaw() {
    let mut art =
        Art::bare_beams_with_art_ini(Ini::parse(b"[GUN]\nPrimaryFireFLH=100,0,0\n").unwrap());
    let units = [unit(2, Some("GUN"))];
    let mut north = shot_beam(1, 2, [1, 1, 1]);
    north.yaw32 = 0;
    assert_eq!(muzzle_delta_for(&mut art, &units, &north), (0, 0, -100));
    let mut east = north.clone();
    east.yaw32 = 270 * 32;
    let e = muzzle_delta_for(&mut art, &units, &east);
    assert_eq!(e.0, 100);
    assert_eq!(e.1, 0);
    assert!(e.2.abs() <= 1);
}

#[test]
fn redraw_same_tick_does_not_duplicate_without_dedupe_scan() {
    let land = crate::terrain::test_terrain_with_map(
        8,
        8,
        [0, 0, 8, 8],
        vec![(1, 1, 0, 13), (4, 1, 0, 13)],
    );
    let mut art = Art::bare_beams_host();
    let shots = vec![shot_beam(3, 1, [0, 255, 0]), shot_beam(3, 2, [255, 0, 0])];
    let units = [unit(1, None), unit(2, None)];
    let snap = Snapshot {
        tick: 3,
        units: &units,
        shots: &shots,
        impacts: &[],
    };
    let mut c = Canvas::new();
    sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
    assert_eq!(art.beams.len(), 2);
    let cap = art.beams.entries.capacity();
    sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
    assert_eq!(art.beams.len(), 2, "redraw must not double-admit");
    assert_eq!(
        art.beams.entries.capacity(),
        cap,
        "steady redraw keeps capacity"
    );
}

#[test]
fn disk_segment_projects_its_own_world_endpoints_and_expires() {
    let terrain = crate::terrain::test_terrain_with_map(16, 16, [2, 2, 10, 8], vec![]);
    let mut shot = shot_beam(20, 1, [196, 0, 180]);
    let start = [256, 256, 104];
    shot.laser = Some(LaserDto {
        width: 2,
        duration: 4,
        segment: Some([start, [512, 256, 104]]),
        ..Default::default()
    });
    let mut bag = BeamBag::default();
    push_beam(&mut bag, &shot, 0, 0, 0);
    let mut canvas = Canvas::new();
    canvas.clear([0, 0, 0, 255]);
    let camera = (0, 0);
    draw_one(&mut canvas, &terrain, camera, &bag.entries[0], 20);
    let red = |world| {
        let (x, y) = world_to_screen(camera, world);
        canvas.pixels[(y as usize * canvas.w + x as usize) * 4]
    };
    assert!(red(beam_world3_to_iso(256.0, 104.0, 256.0)) > 0);
    assert_eq!(red(beam_world3_to_iso(256.0, 0.0, 256.0)), 0);
    expire(&mut bag, 24);
    assert!(bag.entries.is_empty());
}

#[test]
fn alternate_control_ports_fall_back_to_the_normal_primary() {
    let ini = Ini::parse(
        b"[Caster]\nPrimaryFireFLH=14,0,120\nAlternateFLH0=0,30,80\nAlternateFLH4=-25,0,95\n",
    )
    .unwrap();
    let mut art = Art::bare_beams_with_art_ini(ini);
    let ports = art.beam_mount("Caster").control_ports;
    assert_eq!(ports[0], [0, 30, 80]);
    assert_eq!(ports[1..4], [[14, 0, 120]; 3]);
    assert_eq!(ports[4], [-25, 0, 95]);
}

#[test]
fn control_arc_has_fixed_world_rise_at_different_ranges() {
    for span in [64, 256] {
        let mut c = Canvas::new();
        draw_control(&mut c, (20, 120), (20 + span, 120), [70, 80, 90], 20);
        let at = |x: i32, y: i32| {
            let offset = (y as usize * c.w + x as usize) * 4;
            &c.pixels[offset..offset + 4]
        };
        let apex = 120 - crate::motion::height_pixels(512.);
        assert_eq!(at(20 + span / 2, apex), &[70, 80, 90, 255]);
        assert_eq!(at(20 + span / 2, apex - 1), &[0; 4]);
        assert_eq!(at(20 + span, 120), &[70, 80, 90, 255]);
    }
}

/// A walker and a tank shoot from a ramp, and a craft that hovers shoots from
/// the air. All targets are to the west, so the east end of a ray is its start.
#[test]
fn a_ray_starts_at_the_muzzle_on_a_ramp_and_in_the_air() {
    use rera21_match::battle::{BattleResponse, BattleSession, NativeOpening};
    const SIZE: i32 = 20;
    const RAMP: i32 = 10;
    let level = |x: i32| u8::from(x > RAMP);
    let ray = serde_json::json!([
        ["Damage", "1"],
        ["Range", "6"],
        ["ROF", "30"],
        ["Projectile", "Light"],
        ["Warhead", "Heat"],
        ["IsLaser", "yes"],
        ["LaserInnerColor", "0,200,80"],
        ["LaserDuration", "10"]
    ]);
    let request = serde_json::from_value(serde_json::json!({
        "profileId": "yuri", "width": SIZE, "height": SIZE, "blocked": [],
        "rules": {
            "InfantryTypes": [["0", "WALKER"], ["1", "FLYER"]],
            "VehicleTypes": [["0", "TANK"], ["1", "PLATE"]],
            "WALKER": [["Strength", "100"], ["Speed", "4"], ["Primary", "Ray"]],
            "FLYER": [["Strength", "100"], ["Speed", "9"], ["Primary", "Ray"],
                      ["Locomotor", "Jumpjet"], ["MovementZone", "Fly"], ["BalloonHover", "yes"],
                      ["HoverAttack", "yes"], ["JumpjetHeight", "500"], ["JumpjetClimb", "20"],
                      ["JumpjetSpeed", "30"]],
            "TANK": [["Strength", "300"], ["Speed", "6"], ["Primary", "Ray"]],
            "PLATE": [["Strength", "9000"]],
            "Ray": ray,
            "Light": [["Inviso", "yes"]],
            "Heat": [["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        },
        "types": {"1": "WALKER", "2": "TANK", "3": "FLYER", "4": "PLATE", "5": "PLATE", "6": "PLATE"},
        "units": [
            {"id": 1, "side": 0, "kind": 0, "x": RAMP, "y": 4, "hp": 100},
            {"id": 2, "side": 0, "kind": 1, "x": RAMP, "y": 8, "hp": 300},
            {"id": 3, "side": 0, "kind": 0, "x": 16, "y": 12, "hp": 100},
            {"id": 4, "side": 1, "kind": 1, "x": 5, "y": 4, "hp": 9000},
            {"id": 5, "side": 1, "kind": 1, "x": 5, "y": 8, "hp": 9000},
            {"id": 6, "side": 1, "kind": 1, "x": 5, "y": 12, "hp": 9000}
        ]
    }))
    .unwrap();
    let cells = || (0..SIZE * SIZE).map(|i| (i % SIZE, i / SIZE));
    let mut session = BattleSession::new();
    let opened = session.start_native(
        request,
        NativeOpening {
            playable: vec![true; cells().count()],
            ground_levels: cells().map(|(x, _)| level(x)).collect(),
            facings: &Default::default(),
            terrain: vec![],
            ramps: (0..SIZE).map(|y| (RAMP, y, 1)).collect(),
            terrain_objects: vec![],
            smudges: vec![],
            bridges: vec![],
            overlays: vec![],
        },
    );
    assert!(matches!(opened, BattleResponse::State { .. }), "{opened:?}");
    for id in 1..=3 {
        let order = serde_json::json!({"op": "attack", "ids": [id], "target": id + 3});
        session.handle(&serde_json::to_vec(&order).unwrap());
    }

    let map = cells().map(|(x, y)| (x, y, level(x), 0)).collect();
    let mut land = crate::terrain::test_terrain_with_map(SIZE, SIZE, [0, 0, SIZE, SIZE], map);
    for y in 0..SIZE {
        land.set_test_ramp(RAMP, y, 1);
    }
    let cam = land.world(RAMP, 8);
    let mut art = Art::bare_beams_host();
    let mut c = Canvas::new();
    let mut shooters = std::collections::BTreeMap::new();
    for _ in 0..200 {
        let state = session.handle(br#"{"op":"step","ticks":1}"#);
        let snap = Snapshot::from(&state).unwrap();
        retain(&mut art, &land, &snap);
        for shot in snap.shots.iter().filter(|shot| shot.laser.is_some()) {
            let [x, y, z] = shot.projectile_position.unwrap().map(f64::from);
            let muzzle = world_to_screen(cam, crate::motion::project_leptons(x, y, z));
            c.clear([0; 4]);
            let drawn = |b: &&BeamEntry| (b.from, b.fire_tick) == (shot.from, shot.tick);
            let beam = art.beams.entries.iter().find(drawn).unwrap();
            draw_one(&mut c, &land, cam, beam, shot.tick);
            // The middle of the column at the east end of the ray.
            let lit = |x: i32, y: i32| c.pixels[(y as usize * c.w + x as usize) * 4 + 1] != 0;
            let column = |x: &i32| (0..c.h as i32).filter(|&y| lit(*x, y)).collect::<Vec<_>>();
            let east = (0..c.w as i32)
                .rev()
                .find(|x| !column(x).is_empty())
                .unwrap();
            let rows = column(&east);
            let start = (east, (rows[0] + rows[rows.len() - 1]) / 2);
            let miss = (start.0 - muzzle.0, start.1 - muzzle.1);
            assert!(miss.0.abs() <= 2 && miss.1.abs() <= 2, "{shot:?} {miss:?}");
            shooters.insert(shot.from, (shot.x == RAMP, shot.source_air_height));
        }
    }
    assert_eq!(
        shooters,
        [(1, (true, 0)), (2, (true, 0)), (3, (false, 500))].into()
    );
}
