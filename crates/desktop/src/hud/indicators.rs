//! Sidebar presentation uses elapsed UI time, independent of match speed.

use super::{Canvas, Power, ShpArt};
use std::time::{Duration, Instant};

const COVER_TICK_MS: u128 = 16;
const COVER_INTERVAL: u128 = 4;
const PIP_STEP: Duration = Duration::from_millis(50);
const FLASH_FPS: u32 = 15;
const FLASH_CYCLES: usize = 10;

fn elapsed_frames(start: Instant, now: Instant, fps: u32) -> usize {
    let elapsed = now.saturating_duration_since(start).as_nanos();
    usize::try_from(elapsed * u128::from(fps) / 1_000_000_000).unwrap_or(usize::MAX)
}

#[derive(Default)]
pub(super) struct RadarCover {
    requested: Option<bool>,
    epoch: Option<Instant>,
    next_tick: u128,
    moving: bool,
    pub frame: usize,
}

impl RadarCover {
    /// Report the start of each direction change exactly once. Initial load,
    /// restored frames and visits that merely step the sheet are silent.
    pub fn update(&mut self, enabled: bool, len: usize, now: Instant) -> bool {
        let epoch = *self.epoch.get_or_insert(now);
        let last = len.saturating_sub(1);
        let target = if enabled { last } else { 0 };
        let changed = self.requested.is_some_and(|old| old != enabled);
        if self.requested != Some(enabled) {
            // Start at the correct endpoint on initial load. Subsequent signal
            // reversals retain both the current frame and the pending timer.
            self.requested = Some(enabled);
            self.moving = changed;
        }
        if !self.moving || last == 0 {
            self.frame = target;
            self.moving = false;
            return changed;
        }
        self.frame = self.frame.min(last);
        let tick = now.saturating_duration_since(epoch).as_millis() / COVER_TICK_MS;
        if tick < self.next_tick {
            return changed;
        }
        // A due UI visit advances one image and rearms the timer from now.
        // A slow presentation must not skip through the rest of the sheet.
        self.next_tick = tick + COVER_INTERVAL;
        self.frame = if enabled {
            (self.frame + 1).min(last)
        } else {
            self.frame.saturating_sub(1)
        };
        self.moving = self.frame != target;
        changed
    }

    pub fn transitioning(&self) -> bool {
        self.moving
    }

    pub fn live(&self) -> bool {
        self.requested == Some(true) && !self.transitioning()
    }
}

/// Stacks from the bottom up: demand, first 100 units of surplus, extra supply.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Pips([i32; 3]);

impl Pips {
    fn for_power(power: &Power, height: i32, spacing: i32) -> Self {
        let drain = power.drain.max(0);
        let peak = power.output.max(drain);
        if peak == 0 {
            return Self([1, 0, 0]);
        }
        let reserve = (peak - drain).min(100);
        let scale = f64::from(peak.max(100)) / 100.0;
        let fraction =
            (1.0 + ((scale + 5.0) / 5e7).log10() / (2.0 * (scale + 3.0))).clamp(0.0, 1.0);
        // Retain fractional height until rounding each colored stack to whole pips.
        let per_unit = f64::from(height) * fraction / f64::from(spacing) / f64::from(peak);
        Self([drain, reserve, peak - drain - reserve].map(|n| (f64::from(n) * per_unit) as i32))
    }

    fn step(&mut self, target: Self) {
        let Some(i) = (0..3).find(|&i| self.0[i] != target.0[i]) else {
            return;
        };
        let delta = (target.0[i] - self.0[i]).signum();
        self.0[i] += delta;
        if delta > 0 && i < 2 {
            // Recolor existing surplus as demand rises. Keep the last warning pip.
            let donor = if i == 0 && self.0[1] > 1 { 1 } else { 2 };
            self.0[donor] = (self.0[donor] - 1).max(0);
        }
    }
}

#[derive(Default)]
pub(super) struct PowerMeter {
    sample: Option<(i32, i32, i32, i32)>,
    visible: Pips,
    target: Pips,
    last_step: Option<Instant>,
    flash_start: Option<Instant>,
    pub highlighted: bool,
}

impl PowerMeter {
    pub fn update(&mut self, power: &Power, height: i32, pip_h: i32, now: Instant) {
        let sample = (power.output, power.drain, height, pip_h);
        if self.sample != Some(sample) {
            self.sample = Some(sample);
            self.target = Pips::for_power(power, height, pip_h + 1);
            self.flash_start = (self.visible == self.target).then_some(now);
        }
        if self.last_step.is_none() || self.visible != self.target {
            if let Some(last) = self.last_step {
                if now.saturating_duration_since(last) < PIP_STEP {
                    return;
                }
                self.visible.step(self.target);
            } else {
                self.visible = Pips([1, 0, 0]);
            }
            self.last_step = Some(now);
            self.highlighted = true;
            self.flash_start = (self.visible == self.target).then_some(now);
        } else if let Some(start) = self.flash_start {
            let phase = elapsed_frames(start, now, FLASH_FPS);
            if phase >= 2 * FLASH_CYCLES {
                self.flash_start = None;
            }
            self.highlighted = self.flash_start.is_some() && phase % 2 == 0;
        }
    }

    pub fn counts(&self) -> [i32; 3] {
        self.visible.0
    }

    pub fn draw(&self, c: &mut Canvas, art: &ShpArt, x: i32, y: i32, height: i32) {
        let Some(base) = art.frames.first() else {
            return;
        };
        let pip_h = art.h.max(1);
        let bottom = y + height - pip_h;
        for i in 0..height / pip_h {
            c.blit(base, x, bottom - i * pip_h);
        }
        let mut counts = self.visible.0;
        let flash = art.frames.get(4).filter(|_| self.highlighted);
        if let Some(top) = counts
            .iter_mut()
            .rev()
            .find(|n| **n > 0)
            .filter(|_| flash.is_some())
        {
            *top -= 1;
        }
        let mut py = bottom;
        for (frame, count) in counts.into_iter().enumerate() {
            for _ in 0..count {
                if py < y {
                    return;
                }
                // The sheet stores supply, reserve, demand in reverse stack order.
                if let Some(img) = art.frames.get(3 - frame) {
                    c.blit(img, x, py);
                }
                py -= pip_h + 1;
            }
        }
        if let Some(img) = flash.filter(|_| py >= y) {
            c.blit(img, x, py);
        }
    }
}

pub(super) fn power_title(format: Option<&str>, power: &Power) -> String {
    if let Some((prefix, rest)) = format.and_then(|s| s.split_once("%d")) {
        if let Some((mid, suffix)) = rest.split_once("%d") {
            return format!("{prefix}{}{mid}{}{suffix}", power.output, power.drain);
        }
    }
    format!("电力={}\n负载={}", power.output, power.drain)
}

/// The UI clock has no meaning in another process. Retain elapsed time
/// within a power step or radar tick and rebase it onto the new clock.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct SavedIndicators {
    sample: Option<(i32, i32, i32, i32)>,
    visible: [i32; 3],
    target: [i32; 3],
    step_age: Option<Duration>,
    flash_age: Option<Duration>,
    highlighted: bool,
    requested: Option<bool>,
    moving: bool,
    frame: usize,
    remaining: u8,
    phase_ns: u32,
}

const COVER_QUANTUM_NS: u128 = COVER_TICK_MS * 1_000_000;

impl SavedIndicators {
    pub(super) fn capture(meter: &PowerMeter, radar: &RadarCover, now: Instant) -> Self {
        let age = |start| now.saturating_duration_since(start);
        let ns = radar.epoch.map_or(0, |start| age(start).as_nanos());
        Self {
            sample: meter.sample,
            visible: meter.visible.0,
            target: meter.target.0,
            step_age: meter.last_step.map(|t| age(t).min(PIP_STEP)),
            flash_age: meter.flash_start.map(age),
            highlighted: meter.highlighted,
            requested: radar.requested,
            moving: radar.moving,
            frame: radar.frame,
            remaining: radar.next_tick.saturating_sub(ns / COVER_QUANTUM_NS) as u8,
            phase_ns: (ns % COVER_QUANTUM_NS) as u32,
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.visible
            .iter()
            .chain(&self.target)
            .all(|n| (0..=super::CANVAS_H).contains(n))
            && u128::from(self.remaining) <= COVER_INTERVAL
            && u128::from(self.phase_ns) < COVER_QUANTUM_NS
    }

    pub(super) fn restore(self, now: Instant) -> (PowerMeter, RadarCover) {
        let rebase = |age| now.checked_sub(age);
        let meter = PowerMeter {
            sample: self.sample,
            visible: Pips(self.visible),
            target: Pips(self.target),
            last_step: self.step_age.and_then(rebase),
            flash_start: self.flash_age.and_then(rebase),
            highlighted: self.highlighted,
        };
        let cover = RadarCover {
            requested: self.requested,
            moving: self.moving,
            epoch: rebase(Duration::from_nanos(u64::from(self.phase_ns))),
            next_tick: u128::from(self.remaining),
            frame: self.frame,
        };
        (meter, cover)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Image;

    #[test]
    fn radar_sound_follows_edges_not_animation_frames_or_save_restoration() {
        let now = Instant::now();
        for initial in [false, true] {
            let mut cover = RadarCover::default();
            assert!(!cover.update(initial, 33, now));
            assert!(cover.update(!initial, 33, now));
            assert!(!cover.update(!initial, 33, now + Duration::from_millis(64)));
            let saved = SavedIndicators::capture(&PowerMeter::default(), &cover, now);
            let (_, mut restored) = saved.restore(now);
            assert!(!restored.update(!initial, 33, now));
            assert!(restored.update(initial, 33, now));
            assert!(!restored.update(initial, 33, now));
        }
    }

    #[test]
    fn radar_cover_steps_on_four_ui_ticks_and_opens_at_the_last_image() {
        let now = Instant::now();
        let mut cover = RadarCover::default();
        cover.update(false, 33, now);
        assert!(!cover.live() && !cover.transitioning());
        for open in [true, false] {
            let start = if open {
                now
            } else {
                now + Duration::from_secs(4)
            };
            for step in 1usize..=32 {
                let at = start + Duration::from_millis((step as u64 - 1) * 64);
                if step > 1 {
                    cover.update(open, 33, at - Duration::from_millis(1));
                    assert!(cover.transitioning() && !cover.live());
                    assert_eq!(cover.frame, if open { step - 1 } else { 33 - step });
                }
                cover.update(open, 33, at);
                assert_eq!(cover.frame, if open { step } else { 32 - step });
                assert_eq!(cover.transitioning(), step != 32);
                assert_eq!(cover.live(), open && step == 32);
            }
        }
    }

    #[test]
    fn radar_reverses_in_place_and_a_stalled_draw_advances_only_one_image() {
        let start = Instant::now();
        let mut cover = RadarCover::default();
        cover.update(false, 33, start);
        for (ms, enabled, expected) in [
            (15, true, 1),
            (63, true, 1),
            (64, true, 2),
            (65, false, 2),
            (128, false, 1),
            (170, true, 1),
            (192, true, 2),
            (10_000, true, 3),
            (10_000, true, 3),
        ] {
            cover.update(enabled, 33, start + Duration::from_millis(ms));
            assert_eq!(cover.frame, expected);
            assert!(cover.transitioning() && !cover.live());
        }
    }

    #[test]
    fn radar_missing_or_static_sheet_never_traps_input() {
        let now = Instant::now();
        for len in [0, 1] {
            let mut cover = RadarCover::default();
            for enabled in [true, false, true] {
                cover.update(enabled, len, now);
                assert_eq!(cover.live(), enabled);
                assert_eq!(cover.frame, 0);
                assert!(!cover.transitioning());
            }
        }
    }

    #[test]
    fn loading_rebases_the_meter_and_moving_radar_on_a_new_clock() {
        let t = Instant::now();
        let mut meter = PowerMeter::default();
        let mut cover = RadarCover::default();
        let power = Power {
            output: 200,
            drain: 50,
        };
        meter.update(&power, 600, 2, t);
        cover.update(false, 33, t);
        cover.update(true, 33, t);
        let saved_at = t + Duration::from_millis(42);
        let saved = SavedIndicators::capture(&meter, &cover, saved_at);
        assert!(saved.valid());
        let resumed_at = t + Duration::from_secs(1000);
        let (mut resumed_meter, mut resumed_cover) = saved.restore(resumed_at);
        for delta in [0, 7, 8, 21, 22, 23, 56, 155] {
            let elapsed = Duration::from_millis(delta);
            meter.update(&power, 600, 2, saved_at + elapsed);
            cover.update(true, 33, saved_at + elapsed);
            resumed_meter.update(&power, 600, 2, resumed_at + elapsed);
            resumed_cover.update(true, 33, resumed_at + elapsed);
            assert_eq!(resumed_meter.counts(), meter.counts());
            assert_eq!(resumed_cover.frame, cover.frame);
        }
    }

    #[test]
    fn meter_prioritizes_demand_and_moves_only_once_per_interval() {
        let t = Instant::now();
        let mut meter = PowerMeter::default();
        let mut power = Power {
            output: 200,
            drain: 50,
        };
        meter.update(&power, 600, 2, t);
        assert_eq!(meter.counts(), [1, 0, 0]);
        assert_eq!(meter.target.0, [15, 31, 15]);
        meter.update(&power, 600, 2, t + Duration::from_millis(49));
        assert_eq!(meter.counts(), [1, 0, 0]);
        meter.update(&power, 600, 2, t + PIP_STEP);
        assert_eq!(meter.counts(), [2, 0, 0]);
        for i in 2..=60 {
            meter.update(&power, 600, 2, t + PIP_STEP * i);
        }
        assert_eq!(meter.counts(), [15, 31, 15]);
        assert!(meter.highlighted);
        meter.update(&power, 600, 2, t + Duration::from_millis(3067));
        assert!(!meter.highlighted);
        meter.update(&power, 600, 2, t + Duration::from_millis(3134));
        assert!(meter.highlighted);
        meter.update(&power, 600, 2, t + Duration::from_millis(4334));
        assert!(!meter.highlighted && meter.flash_start.is_none());
        power.drain = 200;
        meter.update(&power, 600, 2, t + Duration::from_secs(5));
        assert_eq!(meter.counts(), [16, 30, 15]);
        assert!(meter.highlighted);
        power.drain = 0;
        assert_eq!(Pips::for_power(&power, 600, 3).0, [0, 31, 31]);
        assert_eq!(Pips::for_power(&Power::default(), 600, 3).0, [1, 0, 0]);
        assert_eq!(
            power_title(Some("產能=%d\n負載=%d"), &power),
            "產能=200\n負載=0"
        );
    }

    #[test]
    fn top_pip_uses_the_fifth_frame_without_extending_the_column() {
        let mut art = ShpArt {
            copies: Vec::new(),
            w: 1,
            h: 1,
            frames: (0u8..5)
                .map(|i| Image::new(1, 1, vec![i, 0, 0, 255]))
                .collect(),
        };
        let mut canvas = Canvas::new();
        let meter = PowerMeter {
            visible: Pips([1, 1, 1]),
            highlighted: true,
            ..Default::default()
        };
        for top in [4, 1] {
            meter.draw(&mut canvas, &art, 0, 0, 7);
            let row = |y: usize| canvas.pixels[y * canvas.w * 4];
            assert_eq!([row(6), row(4), row(2), row(0)], [3, 2, top, 0]);
            art.frames.pop();
        }
    }
}
