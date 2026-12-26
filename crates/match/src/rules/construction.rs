//! Per-type body animation control, resolved once while loading the rules.

use super::{SectionIndex, parse_number};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Construction {
    frames: u16,
    interval: u32,
}

impl Construction {
    pub(super) fn from_section(index: &SectionIndex<'_>, id: &str, kind: u8) -> Option<Self> {
        if kind != rera21_sim::battle::KIND_BASE {
            return None;
        }
        // A rules-only host with no bound sheet retains the nominal window.
        let frames = index
            .value(id, "BuildupFrames")?
            .trim()
            .parse::<u16>()
            .ok()?;
        let minutes = parse_number(index.value("General", "BuildupTime")?)?;
        if frames < 2 || minutes < 0.0 {
            return None;
        }
        let interval = minute_ticks(minutes) / u32::from(frames);
        Some(Self { frames, interval })
    }

    /// The visit advancing to the last body frame opens the facility. A
    /// stationary clock is acknowledged on the visit following startup.
    pub(crate) fn active_ticks(self) -> u32 {
        (u32::from(self.frames - 1) * self.interval).max(1)
    }

    /// The renderer divides the full cycle by its visible frame count. The
    /// cycle excludes the first mission visit and any queue wait before it.
    pub(crate) fn animation(self, elapsed: u32, last_waiting: u32) -> (u32, u32) {
        let first = last_waiting.saturating_sub(self.active_ticks() - 1);
        let cycle = u32::from(self.frames) * self.interval;
        (elapsed.saturating_sub(first), cycle.max(1))
    }
}

/// Truncate the product of the stored binary minutes and 900 before
/// distributing ticks. For example, .06 is stored just below 6/100; a
/// rounded multiplication alone would incorrectly promote its budget to 54.
pub(super) fn minute_ticks(minutes: f64) -> u32 {
    let rounded = minutes * 900.0;
    if rounded >= f64::from(u32::MAX) {
        return u32::MAX;
    }
    let ticks = rounded as u32;
    if rounded == f64::from(ticks) && minutes.mul_add(900.0, -rounded) < 0.0 {
        ticks.saturating_sub(1)
    } else {
        ticks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_intervals_truncate_before_advancing() {
        assert_eq!(minute_ticks(0.06), 53);
        assert_eq!(minute_ticks(0.05), 45);
        assert_eq!(minute_ticks(0.25), 225);
        assert_eq!(minute_ticks(0.0), 0);
        for (frames, interval) in [
            (18, 2),
            (25, 2),
            (26, 2),
            (27, 1),
            (29, 1),
            (31, 1),
            (54, 0),
        ] {
            assert_eq!(minute_ticks(0.06) / frames, interval);
        }
    }
}
