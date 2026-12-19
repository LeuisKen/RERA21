//! Campaign action 127 chrono battlefield screen transition (display-only).
//!
//! Samples a retained battlefield snapshot with y-up radial rotation and
//! RGB565 whitening. Parent `game` wires `mod chrono`. No sim / HUD coupling.

use crate::canvas::Canvas;

/// Battlefield visible width (sidebar starts at this x).
const VIEW_W: i32 = 1112;
/// Battlefield visible height (matches native canvas height).
const VIEW_H: i32 = 960;
/// Pure-white hold length in sim ticks (verified).
const WHITE_TICKS: u32 = 45;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Source,
    White,
    Destination,
}

/// Retained chrono overlay for the battlefield view.
///
/// Inactive → no retained buffers. Capture only on `(phase, start_tick)` change
/// for source/destination; white does not sample.
#[derive(Debug, Default)]
pub(super) struct ChronoScreen {
    /// Battlefield RGBA8 snapshot (`VIEW_W * VIEW_H * 4`), empty when inactive.
    snapshot: Vec<u8>,
    snap_phase: Option<Phase>,
    snap_start: Option<u32>,
    /// Dense sin/cos by `r²` for the current step (no per-pixel hash / trig).
    sc_by_r2: Vec<(f32, f32)>,
    cache_step: Option<u32>,
    /// Test/observability: successful source/destination captures.
    #[cfg(test)]
    capture_count: u32,
}

impl ChronoScreen {
    /// Drop retained snapshot and trig table (leave / reopen / effect end).
    /// Already-idle calls are a no-op (no repeated free of empty buffers).
    pub(super) fn release(&mut self) {
        if self.snapshot.is_empty()
            && self.snap_phase.is_none()
            && self.snap_start.is_none()
            && self.sc_by_r2.is_empty()
            && self.cache_step.is_none()
        {
            return;
        }
        self.snapshot.clear();
        self.snapshot.shrink_to_fit();
        self.snap_phase = None;
        self.snap_start = None;
        self.clear_angle_table();
    }

    /// Apply after scene + target lines and before bottom bar / sidebar HUD.
    ///
    /// `phase_info` is [`BattleSession::chrono_screen_phase`] →
    /// `(start_tick, age, duration)`. `None` / inactive → release and return.
    pub(super) fn apply(&mut self, c: &mut Canvas, phase_info: Option<(u32, u32, u32)>) {
        let Some((start, age, duration)) = phase_info else {
            self.release();
            return;
        };
        let Some((phase, step)) = classify(age, duration) else {
            self.release();
            return;
        };

        match phase {
            Phase::White => {
                // White hold does not sample; drop step table until fade resumes.
                self.clear_angle_table();
                fill_battlefield_white(c);
            }
            Phase::Source | Phase::Destination => {
                if self.snap_phase != Some(phase) || self.snap_start != Some(start) {
                    self.capture(c);
                    self.snap_phase = Some(phase);
                    self.snap_start = Some(start);
                    // Phase / effect switch: drop prior step table.
                    self.clear_angle_table();
                }
                self.render(c, step, duration);
            }
        }
    }

    fn clear_angle_table(&mut self) {
        if self.sc_by_r2.is_empty() && self.cache_step.is_none() {
            return;
        }
        self.sc_by_r2.clear();
        self.sc_by_r2.shrink_to_fit();
        self.cache_step = None;
    }

    fn capture(&mut self, c: &Canvas) {
        let w = VIEW_W as usize;
        let h = VIEW_H as usize;
        let need = w.saturating_mul(h).saturating_mul(4);
        if self.snapshot.len() != need {
            self.snapshot.resize(need, 0);
        }
        let cw = c.w;
        let copy_w = w.min(cw);
        let copy_h = h.min(c.h);
        for y in 0..copy_h {
            let src = y.saturating_mul(cw).saturating_mul(4);
            let dst = y.saturating_mul(w).saturating_mul(4);
            let bytes = copy_w.saturating_mul(4);
            self.snapshot[dst..dst + bytes].copy_from_slice(&c.pixels[src..src + bytes]);
        }
        #[cfg(test)]
        {
            self.capture_count = self.capture_count.saturating_add(1);
        }
    }

    fn render(&mut self, c: &mut Canvas, step: u32, duration: u32) {
        if self.snapshot.is_empty() || duration == 0 {
            return;
        }
        let w = VIEW_W;
        let h = VIEW_H;
        let cx = w / 2;
        let cy = h / 2;
        let corner2 = ((cx * cx + cy * cy) as u32).max(1);
        let weight = (u64::from(step).saturating_mul(255) / u64::from(duration)).min(255) as u32;
        let amp = 0.001_f32 * (step as f32) * (step as f32 + 1.0);

        // step == 0: amplitude 0 → identity sample, but RGB565 round-trip still applies.
        if step == 0 {
            blit_snapshot_quantized(c, &self.snapshot, weight);
            return;
        }

        self.ensure_angle_table(step, corner2, amp);

        let sw = VIEW_W as usize;
        let cw = c.w;
        let ch = c.h;
        let max_x = (w - 1) as f32;
        let max_y = (h - 1) as f32;
        let cx_f = cx as f32;
        let cy_f = cy as f32;
        let table = self.sc_by_r2.as_slice();
        let table_last = table.len().saturating_sub(1);

        for y in 0..h {
            if y as usize >= ch {
                break;
            }
            let ly = cy - y;
            for x in 0..w {
                if x as usize >= cw {
                    break;
                }
                let lx = x - cx;
                // r² shared by all sign combinations of (lx, ly); table is dense by r².
                let r2 = (lx * lx + ly * ly) as u32;
                let (sine, cosine) = table[(r2 as usize).min(table_last)];
                let rx = cosine * (lx as f32) - sine * (ly as f32);
                let ry = sine * (lx as f32) + cosine * (ly as f32);
                let sx = clamp_floor(rx + cx_f, 0.0, max_x);
                // y-up local → canvas y-down.
                let sy = clamp_floor(cy_f - ry, 0.0, max_y);
                let src = snapshot_pixel(&self.snapshot, sw, sx, sy);
                let out = whiten_rgb565(src[0], src[1], src[2], weight);
                let di = (y as usize * cw + x as usize) * 4;
                c.pixels[di..di + 4].copy_from_slice(&out);
            }
        }
    }

    /// Rebuild dense `r² → (sin, cos)` once per step; reuse backing storage.
    fn ensure_angle_table(&mut self, step: u32, corner2: u32, amp: f32) {
        let n = (corner2 as usize).saturating_add(1);
        if self.cache_step == Some(step) && self.sc_by_r2.len() == n {
            return;
        }
        if self.sc_by_r2.len() != n {
            // Identity default until filled; avoids a second pass on resize growth.
            self.sc_by_r2.resize(n, (0.0, 1.0));
        }
        let corner2_f = corner2 as f32;
        for (r2, slot) in self.sc_by_r2.iter_mut().enumerate() {
            *slot = sin_cos_at(r2 as u32, corner2_f, amp);
        }
        self.cache_step = Some(step);
    }
}

/// Map `(age, duration)` to phase + step. `duration == 0` → `None`.
fn classify(age: u32, duration: u32) -> Option<(Phase, u32)> {
    if duration == 0 {
        return None;
    }
    let d = u64::from(duration);
    let age = u64::from(age);
    let total = d.saturating_mul(2).saturating_add(u64::from(WHITE_TICKS));
    if age >= total {
        return None;
    }
    if age < d {
        Some((Phase::Source, age as u32))
    } else if age < d + u64::from(WHITE_TICKS) {
        Some((Phase::White, duration))
    } else {
        let step = (total - age).min(u64::from(u32::MAX));
        Some((Phase::Destination, step as u32))
    }
}

fn fill_battlefield_white(c: &mut Canvas) {
    let w = VIEW_W.min(c.w as i32);
    let h = VIEW_H.min(c.h as i32);
    let white = [255_u8, 255, 255, 255];
    for y in 0..h as usize {
        let row = y * c.w * 4;
        for x in 0..w as usize {
            let i = row + x * 4;
            c.pixels[i..i + 4].copy_from_slice(&white);
        }
    }
}

fn blit_snapshot_quantized(c: &mut Canvas, snap: &[u8], weight: u32) {
    let w = VIEW_W as usize;
    let h = VIEW_H as usize;
    let copy_w = w.min(c.w);
    let copy_h = h.min(c.h);
    for y in 0..copy_h {
        let src_row = y * w * 4;
        let dst_row = y * c.w * 4;
        for x in 0..copy_w {
            let si = src_row + x * 4;
            let di = dst_row + x * 4;
            let out = whiten_rgb565(snap[si], snap[si + 1], snap[si + 2], weight);
            c.pixels[di..di + 4].copy_from_slice(&out);
        }
    }
}

fn snapshot_pixel(snap: &[u8], w: usize, x: i32, y: i32) -> [u8; 4] {
    let x = x.max(0) as usize;
    let y = y.max(0) as usize;
    if x >= w || y >= VIEW_H as usize {
        return [0, 0, 0, 255];
    }
    let i = (y * w + x) * 4;
    if i + 4 > snap.len() {
        return [0, 0, 0, 255];
    }
    [snap[i], snap[i + 1], snap[i + 2], snap[i + 3]]
}

fn clamp_floor(v: f32, lo: f32, hi: f32) -> i32 {
    let v = if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    };
    v.floor() as i32
}

/// Exact radial angle trig for one `r²` (shared by all lattice points with that radius²).
fn sin_cos_at(r2: u32, corner2: f32, amp: f32) -> (f32, f32) {
    let radial = (1.0 - (r2 as f32) / corner2) * 5.0;
    let angle = radial * radial * amp;
    (angle.sin(), angle.cos())
}

/// RGB565 quantize, whiten toward (31, 63, 31), expand back to 8-bit opaque.
fn whiten_rgb565(r: u8, g: u8, b: u8, weight: u32) -> [u8; 4] {
    let r5 = u32::from(r) / 8;
    let g6 = u32::from(g) / 4;
    let b5 = u32::from(b) / 8;
    let r5 = r5 + (31_u32.saturating_sub(r5)).saturating_mul(weight) / 256;
    let g6 = g6 + (63_u32.saturating_sub(g6)).saturating_mul(weight) / 256;
    let b5 = b5 + (31_u32.saturating_sub(b5)).saturating_mul(weight) / 256;
    [
        ((r5.saturating_mul(255)) / 31).min(255) as u8,
        ((g6.saturating_mul(255)) / 63).min(255) as u8,
        ((b5.saturating_mul(255)) / 31).min(255) as u8,
        255,
    ]
}

#[cfg(test)]
mod tests {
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
}
