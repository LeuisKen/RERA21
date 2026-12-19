//! Sidebar presentation uses elapsed UI time, independent of match speed.

use super::{Canvas, Power, ShpArt};
use std::time::{Duration, Instant};

const COVER_FPS: u32 = 30;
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
    started: Option<Instant>,
    pub frame: usize,
}

impl RadarCover {
    pub fn update(&mut self, enabled: bool, len: usize, now: Instant) {
        if self.requested != Some(enabled) {
            // The initial snapshot opens directly at the appropriate endpoint.
            self.started = (self.requested.is_some() && len > 1).then_some(now);
            self.requested = Some(enabled);
        }
        let last = len.saturating_sub(1);
        let step = self
            .started
            .map_or(len, |start| elapsed_frames(start, now, COVER_FPS));
        if step >= len {
            self.started = None;
        }
        // Hold the final image for its full frame before revealing the map.
        self.frame = if enabled {
            step.min(last)
        } else {
            last.saturating_sub(step)
        };
    }

    pub fn transitioning(&self) -> bool {
        self.started.is_some()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Image;

    #[test]
    fn radar_sheet_plays_in_both_directions_and_holds_its_end_frame() {
        let now = Instant::now();
        let mut cover = RadarCover::default();
        cover.update(false, 33, now);
        assert!(!cover.live() && !cover.transitioning());
        for open in [true, false] {
            let start = if open {
                now
            } else {
                now + Duration::from_secs(2)
            };
            for frame in 0usize..33 {
                let at = start + Duration::from_millis((frame as u64 * 1000).div_ceil(30));
                cover.update(open, 33, at);
                assert_eq!(cover.frame, if open { frame } else { 32 - frame });
                assert!(cover.transitioning() && !cover.live());
            }
            cover.update(open, 33, start + Duration::from_millis(1099));
            assert!(!cover.live());
            cover.update(open, 33, start + Duration::from_millis(1100));
            assert!(!cover.transitioning());
            assert_eq!(cover.live(), open);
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
