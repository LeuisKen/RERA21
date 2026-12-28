//! Campaign action 127 chrono battlefield screen transition (display-only).
//!
//! Samples a retained battlefield snapshot with y-up radial rotation and
//! RGB565 whitening. Parent `game` wires `mod chrono`. No sim / HUD coupling.

use crate::canvas::Canvas;

/// Battlefield visible width (sidebar starts at this x).
#[cfg(test)]
const VIEW_W: i32 = 1112;
/// Battlefield visible height (matches native canvas height).
#[cfg(test)]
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
    raster: (i32, i32),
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
        if self.raster != c.field_size() {
            self.release();
            self.raster = c.field_size();
        }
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
        let w = c.field_width() as usize;
        let h = c.h;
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
        let w = c.field_width();
        let h = c.h as i32;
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

        let sw = c.field_width() as usize;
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
    let w = c.field_width();
    let h = c.h as i32;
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
    let w = c.field_width() as usize;
    let h = c.h;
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
    if x >= w || y >= snap.len() / w {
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
mod tests;
