use super::*;

fn fill_view(c: &mut Canvas, rgba: [u8; 4]) {
    for y in 0..VIEW_H as usize {
        for x in 0..VIEW_W as usize {
            let i = (y * c.w + x) * 4;
            c.pixels[i..i + 4].copy_from_slice(&rgba);
        }
    }
}

fn fill_sidebar(c: &mut Canvas, rgba: [u8; 4]) {
    for y in 0..c.h {
        for x in VIEW_W as usize..c.w {
            let i = (y * c.w + x) * 4;
            c.pixels[i..i + 4].copy_from_slice(&rgba);
        }
    }
}

fn pixel(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

fn corner2() -> u32 {
    let cx = VIEW_W / 2;
    let cy = VIEW_H / 2;
    ((cx * cx + cy * cy) as u32).max(1)
}

/// Manual sample for one canvas pixel under the verified radial formula.
fn expected_sample(snap: &[u8], x: i32, y: i32, step: u32, duration: u32) -> [u8; 4] {
    let cx = VIEW_W / 2;
    let cy = VIEW_H / 2;
    let lx = x - cx;
    let ly = cy - y;
    let r2 = (lx * lx + ly * ly) as u32;
    let amp = 0.001_f32 * (step as f32) * (step as f32 + 1.0);
    let (sine, cosine) = sin_cos_at(r2, corner2() as f32, amp);
    let rx = cosine * (lx as f32) - sine * (ly as f32);
    let ry = sine * (lx as f32) + cosine * (ly as f32);
    let sx = clamp_floor(rx + cx as f32, 0.0, (VIEW_W - 1) as f32);
    let sy = clamp_floor(cy as f32 - ry, 0.0, (VIEW_H - 1) as f32);
    let src = snapshot_pixel(snap, VIEW_W as usize, sx, sy);
    let weight = (u64::from(step).saturating_mul(255) / u64::from(duration)).min(255) as u32;
    whiten_rgb565(src[0], src[1], src[2], weight)
}

#[test]
fn white_hold_is_exactly_forty_five_ticks() {
    let d = 10_u32;
    let mut white = 0_u32;
    let mut source = 0_u32;
    let mut dest = 0_u32;
    for age in 0..(2 * d + WHITE_TICKS + 5) {
        match classify(age, d) {
            Some((Phase::Source, step)) => {
                source += 1;
                assert_eq!(step, age);
            }
            Some((Phase::White, step)) => {
                white += 1;
                assert_eq!(step, d);
            }
            Some((Phase::Destination, step)) => {
                dest += 1;
                assert_eq!(step, 2 * d + WHITE_TICKS - age);
            }
            None => {
                assert!(age >= 2 * d + WHITE_TICKS);
            }
        }
    }
    assert_eq!(source, d);
    assert_eq!(white, WHITE_TICKS);
    assert_eq!(dest, d);
    assert_eq!(classify(2 * d + WHITE_TICKS, d), None);
    assert_eq!(classify(0, 0), None);
}

#[test]
fn source_to_destination_switch_and_sidebar_untouched() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    let sidebar = [10_u8, 20, 30, 255];
    fill_sidebar(&mut c, sidebar);
    fill_view(&mut c, [40, 80, 120, 255]);

    // Source phase capture.
    fx.apply(&mut c, Some((100, 0, 8)));
    assert_eq!(fx.capture_count, 1);
    assert_eq!(pixel(&c, VIEW_W, 10), sidebar);
    assert_eq!(pixel(&c, VIEW_W + 50, 100), sidebar);

    // Same phase / start: no second capture; canvas can change underneath.
    fill_view(&mut c, [1, 2, 3, 255]);
    fill_sidebar(&mut c, sidebar);
    fx.apply(&mut c, Some((100, 3, 8)));
    assert_eq!(fx.capture_count, 1);
    // Still sampling the first snapshot, not the overwritten (1,2,3) view.
    let mid = pixel(&c, VIEW_W / 2, VIEW_H / 2);
    assert_ne!(mid, [1, 2, 3, 255]);
    assert_eq!(pixel(&c, VIEW_W, 10), sidebar);

    // White: no capture, battlefield white, sidebar intact.
    fill_sidebar(&mut c, sidebar);
    fx.apply(&mut c, Some((100, 8, 8)));
    assert_eq!(fx.capture_count, 1);
    assert_eq!(pixel(&c, 0, 0), [255, 255, 255, 255]);
    assert_eq!(pixel(&c, VIEW_W / 2, VIEW_H / 2), [255, 255, 255, 255]);
    assert_eq!(pixel(&c, VIEW_W, 10), sidebar);

    // Destination: new capture of current canvas battlefield.
    fill_view(&mut c, [200, 100, 50, 255]);
    fill_sidebar(&mut c, sidebar);
    fx.apply(&mut c, Some((100, 8 + WHITE_TICKS, 8)));
    assert_eq!(fx.capture_count, 2);
    assert_eq!(pixel(&c, VIEW_W, 10), sidebar);
}

#[test]
fn same_phase_captures_once_new_start_recaptures() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [9, 9, 9, 255]);
    fx.apply(&mut c, Some((1, 0, 4)));
    fx.apply(&mut c, Some((1, 1, 4)));
    fx.apply(&mut c, Some((1, 2, 4)));
    assert_eq!(fx.capture_count, 1);
    // New effect start_tick → recapture even in source again.
    fx.apply(&mut c, Some((99, 0, 4)));
    assert_eq!(fx.capture_count, 2);
}

#[test]
fn leave_release_does_not_reuse_old_snapshot() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [11, 22, 33, 255]);
    fx.apply(&mut c, Some((5, 1, 6)));
    assert_eq!(fx.capture_count, 1);
    assert!(!fx.snapshot.is_empty());
    fx.release();
    assert!(fx.snapshot.is_empty());
    assert!(fx.snap_phase.is_none());
    // Fresh game: inactive then new phase allocates a new capture.
    fx.apply(&mut c, None);
    assert!(fx.snapshot.is_empty());
    fill_view(&mut c, [80, 80, 80, 255]);
    fx.apply(&mut c, Some((50, 0, 3)));
    assert_eq!(fx.capture_count, 2);
    // step 0 still RGB565-quantizes; must not show the prior (11,22,33) snap.
    let mid = pixel(&c, VIEW_W / 2, VIEW_H / 2);
    assert_eq!(mid, whiten_rgb565(80, 80, 80, 0));
}

#[test]
fn paused_same_step_keeps_identical_pixels() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [64, 128, 192, 255]);
    fx.apply(&mut c, Some((0, 4, 10)));
    let a = c.pixels.clone();
    // Mutate live scene under the overlay; same step must repaint identically.
    fill_view(&mut c, [0, 0, 0, 255]);
    fx.apply(&mut c, Some((0, 4, 10)));
    assert_eq!(c.pixels, a);
}

#[test]
fn whiten_moves_toward_channel_maxima_and_stays_opaque() {
    let out = whiten_rgb565(0, 0, 0, 0);
    assert_eq!(out[3], 255);
    assert_eq!(out[0], 0);
    let hot = whiten_rgb565(0, 0, 0, 255);
    assert_eq!(hot[3], 255);
    assert!(hot[0] > 200, "R should approach white");
    assert!(hot[1] > 200, "G should approach white");
    assert!(hot[2] > 200, "B should approach white");
    let mid = whiten_rgb565(80, 40, 80, 128);
    assert_eq!(mid[3], 255);
    // Quantize 80/8=10, 40/4=10, 80/8=10; weight 128.
    let r5 = 10 + (31 - 10) * 128 / 256;
    let g6 = 10 + (63 - 10) * 128 / 256;
    let b5 = 10 + (31 - 10) * 128 / 256;
    assert_eq!(mid[0], ((r5 * 255) / 31) as u8);
    assert_eq!(mid[1], ((g6 * 255) / 63) as u8);
    assert_eq!(mid[2], ((b5 * 255) / 31) as u8);
}

#[test]
fn clamp_floor_and_extreme_step_stay_in_bounds() {
    assert_eq!(clamp_floor(-1.5, 0.0, 10.0), 0);
    assert_eq!(clamp_floor(10.9, 0.0, 10.0), 10);
    assert_eq!(clamp_floor(3.7, 0.0, 10.0), 3);
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    let sidebar = [1_u8, 2, 3, 255];
    fill_sidebar(&mut c, sidebar);
    fill_view(&mut c, [255, 0, 0, 255]);
    // Large step still clamps samples; no panic / OOB; sidebar untouched.
    fx.apply(&mut c, Some((0, 7, 8)));
    assert_eq!(pixel(&c, 0, 0)[3], 255);
    assert_eq!(pixel(&c, VIEW_W - 1, VIEW_H - 1)[3], 255);
    assert_eq!(pixel(&c, VIEW_W, 0), sidebar);
    assert_eq!(pixel(&c, VIEW_W + 20, VIEW_H / 2), sidebar);
}

#[test]
fn sampled_pixels_match_manual_radial_formula() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    // Spatially varying snapshot so wrong sample coords are detectable.
    for y in 0..VIEW_H as usize {
        for x in 0..VIEW_W as usize {
            let i = (y * c.w + x) * 4;
            c.pixels[i] = (x % 256) as u8;
            c.pixels[i + 1] = (y % 256) as u8;
            c.pixels[i + 2] = ((x + y) % 256) as u8;
            c.pixels[i + 3] = 255;
        }
    }
    let duration = 8_u32;
    let step = 3_u32;
    fx.apply(&mut c, Some((0, step, duration)));
    let samples = [
        (VIEW_W / 2, VIEW_H / 2),
        (VIEW_W / 2 + 40, VIEW_H / 2 - 30),
        (VIEW_W / 2 - 80, VIEW_H / 2 + 50),
        (10, 10),
        (VIEW_W - 10, VIEW_H - 10),
    ];
    for (x, y) in samples {
        assert_eq!(
            pixel(&c, x, y),
            expected_sample(&fx.snapshot, x, y, step, duration),
            "sample mismatch at ({x},{y})"
        );
    }
}

#[test]
fn positive_negative_quadrants_share_r2_trig() {
    let amp = 0.001_f32 * 4.0 * 5.0;
    let c2 = corner2() as f32;
    // Four signed lattice points with identical r² must share (sin, cos).
    let pairs = [(30_i32, 40_i32), (120, 7), (1, 200), (556, 0), (0, 480)];
    for (ax, ay) in pairs {
        let r2 = (ax * ax + ay * ay) as u32;
        let base = sin_cos_at(r2, c2, amp);
        for (sx, sy) in [(ax, ay), (-ax, ay), (ax, -ay), (-ax, -ay)] {
            let r = (sx * sx + sy * sy) as u32;
            assert_eq!(r, r2);
            assert_eq!(sin_cos_at(r, c2, amp), base);
        }
    }
    // Dense table mirrors the same equality after a real render step.
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [50, 60, 70, 255]);
    fx.apply(&mut c, Some((0, 4, 10)));
    assert!(!fx.sc_by_r2.is_empty());
    for (ax, ay) in pairs {
        let r2 = (ax * ax + ay * ay) as u32;
        let idx = r2 as usize;
        assert!(idx < fx.sc_by_r2.len());
        let sc = fx.sc_by_r2[idx];
        assert_eq!(sc, sin_cos_at(r2, c2, amp));
    }
}

#[test]
fn cross_step_table_and_pixels_differ_same_step_reuses() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [32, 64, 96, 255]);
    fx.apply(&mut c, Some((0, 2, 10)));
    let step2_px = pixel(&c, VIEW_W / 2 + 100, VIEW_H / 2 + 80);
    assert_eq!(fx.cache_step, Some(2));
    let probes = [0_usize, 1, 100, 10_000, corner2() as usize];
    let step2_sc: Vec<(f32, f32)> = probes.iter().map(|&i| fx.sc_by_r2[i]).collect();
    let table_ptr = fx.sc_by_r2.as_ptr();
    let table_len = fx.sc_by_r2.len();

    // Same step: table reused in place (no rebuild / realloc).
    fill_view(&mut c, [1, 1, 1, 255]);
    fx.apply(&mut c, Some((0, 2, 10)));
    assert_eq!(fx.cache_step, Some(2));
    assert_eq!(fx.sc_by_r2.len(), table_len);
    assert_eq!(fx.sc_by_r2.as_ptr(), table_ptr);
    for (i, &idx) in probes.iter().enumerate() {
        assert_eq!(fx.sc_by_r2[idx], step2_sc[i]);
    }
    assert_eq!(pixel(&c, VIEW_W / 2 + 100, VIEW_H / 2 + 80), step2_px);

    // Next step: trig probes and off-center sample must change.
    fx.apply(&mut c, Some((0, 5, 10)));
    assert_eq!(fx.cache_step, Some(5));
    let mut changed = false;
    for (i, &idx) in probes.iter().enumerate() {
        if fx.sc_by_r2[idx] != step2_sc[i] {
            changed = true;
            break;
        }
    }
    assert!(changed, "step change must refresh r² trig");
    let step5_px = pixel(&c, VIEW_W / 2 + 100, VIEW_H / 2 + 80);
    assert_ne!(step5_px, step2_px);
}

#[test]
fn white_and_inactive_drop_angle_table() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [8, 16, 24, 255]);
    fx.apply(&mut c, Some((0, 3, 6)));
    assert!(!fx.sc_by_r2.is_empty());
    fx.apply(&mut c, Some((0, 6, 6))); // white
    assert!(fx.sc_by_r2.is_empty());
    assert!(fx.cache_step.is_none());
    // Snapshot retained across white (destination will recapture on switch).
    assert!(!fx.snapshot.is_empty());
    fx.apply(&mut c, None);
    assert!(fx.sc_by_r2.is_empty());
    assert!(fx.snapshot.is_empty());
}

#[test]
fn idle_release_is_noop_effect_end_drops_buffers() {
    let mut fx = ChronoScreen::default();
    let mut c = Canvas::new();
    fill_view(&mut c, [7, 14, 21, 255]);
    fx.apply(&mut c, Some((0, 2, 5)));
    assert!(!fx.snapshot.is_empty());
    assert!(!fx.sc_by_r2.is_empty());
    // Effect ends: release snapshot + angle table once.
    fx.apply(&mut c, None);
    assert!(fx.snapshot.is_empty());
    assert!(fx.sc_by_r2.is_empty());
    assert!(fx.snap_phase.is_none());
    assert!(fx.cache_step.is_none());
    let snap_cap = fx.snapshot.capacity();
    let table_cap = fx.sc_by_r2.capacity();
    let snap_ptr = fx.snapshot.as_ptr();
    let table_ptr = fx.sc_by_r2.as_ptr();
    // Still idle: repeated release must not churn empty buffers.
    fx.apply(&mut c, None);
    fx.release();
    fx.apply(&mut c, None);
    assert!(fx.snapshot.is_empty());
    assert!(fx.sc_by_r2.is_empty());
    assert_eq!(fx.snapshot.capacity(), snap_cap);
    assert_eq!(fx.sc_by_r2.capacity(), table_cap);
    assert_eq!(fx.snapshot.as_ptr(), snap_ptr);
    assert_eq!(fx.sc_by_r2.as_ptr(), table_ptr);
    // Past total age with phase_info still Some → classify None → release.
    fill_view(&mut c, [9, 9, 9, 255]);
    fx.apply(&mut c, Some((1, 0, 4)));
    assert!(!fx.snapshot.is_empty());
    let past = 2 * 4 + WHITE_TICKS;
    fx.apply(&mut c, Some((1, past, 4)));
    assert!(fx.snapshot.is_empty());
    assert!(fx.sc_by_r2.is_empty());
    assert!(fx.snap_phase.is_none());
}
