//! Adaptive send window for one LAN link: how many sealed turns the room owner
//! may have outstanding. Wall-clock samples only decide when a packet is sent;
//! nothing here may reach the simulation, a turn's contents or a state hash.

const MIN: u32 = 2;
const MAX: u32 = 16;
const START: u32 = 8;
/// A stalled process must not poison the average for minutes afterwards.
const MAX_RTT: u32 = 5_000;
/// Fixed-point units per step, so that shrinking can be gradual.
const UNIT: u32 = 256;
/// Each sample closes 1/16 of the gap when shrinking: always under one step.
const SHRINK: u32 = 16;

#[derive(Default)]
pub(super) struct Pacer {
    estimate: Option<Estimate>,
}

struct Estimate {
    /// Smoothed RTT in 1/8 ms, gain 1/8.
    smooth: u32,
    /// Four times the mean deviation in ms, gain 1/4.
    jitter: u32,
    /// Current window in 1/`UNIT` steps.
    window: u32,
}

impl Pacer {
    /// Feed one round trip and the current duration of a simulation step.
    pub(super) fn observe(&mut self, rtt_ms: u32, step_ms: u32) {
        let rtt = rtt_ms.min(MAX_RTT);
        if let Some(e) = &mut self.estimate {
            // Deviation is measured against the average before this sample.
            let deviation = rtt.abs_diff(e.smooth / 8);
            e.jitter = e.jitter - e.jitter.div_ceil(4) + deviation;
            e.smooth = e.smooth - e.smooth / 8 + rtt;
        }
        // With a single sample, assume a deviation of half the round trip.
        let e = self.estimate.get_or_insert(Estimate {
            smooth: rtt * 8,
            jitter: rtt * 2,
            window: START * UNIT,
        });
        // One extra step covers the turn being executed by the receiver.
        let steps = (e.smooth / 8 + e.jitter).div_ceil(step_ms.max(1)) + 1;
        let target = steps.clamp(MIN, MAX) * UNIT;
        if target >= e.window {
            e.window = target;
        } else {
            e.window -= (e.window - target).div_ceil(SHRINK);
        }
    }

    /// Turns that may be outstanding, always within 2..=16.
    pub(super) fn window(&self) -> u32 {
        self.estimate
            .as_ref()
            .map_or(START, |e| e.window.div_ceil(UNIT))
    }

    /// Smoothed round trip, or zero before the first sample.
    pub(super) fn rtt_ms(&self) -> u32 {
        self.estimate.as_ref().map_or(0, |e| e.smooth / 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(samples: &[u32], step_ms: u32) -> Pacer {
        let mut p = Pacer::default();
        for &rtt in samples.iter().cycle().take(400) {
            p.observe(rtt, step_ms);
        }
        p
    }

    #[test]
    fn starts_at_eight_and_does_not_collapse_on_the_first_sample() {
        let mut p = Pacer::default();
        assert_eq!((p.window(), p.rtt_ms()), (8, 0));
        p.observe(1, 33);
        assert_eq!((p.window(), p.rtt_ms()), (8, 1));
    }

    #[test]
    fn grows_within_a_few_samples() {
        let mut p = settled(&[10], 33);
        assert_eq!((p.window(), p.rtt_ms()), (2, 10));
        p.observe(200, 33);
        assert_eq!(p.window(), 8);
        for _ in 0..3 {
            p.observe(200, 33);
        }
        assert_eq!(p.window(), 16);
    }

    #[test]
    fn shrinks_by_at_most_one_step_per_sample() {
        let mut p = Pacer::default();
        p.observe(1_000, 33);
        assert_eq!(p.window(), 16);
        for _ in 0..300 {
            let before = p.window();
            p.observe(5, 33);
            assert!(p.window() <= before && before - p.window() <= 1);
        }
        assert_eq!((p.window(), p.rtt_ms()), (2, 5));
    }

    #[test]
    fn jitter_needs_a_larger_window_than_a_steady_link() {
        let steady = settled(&[60], 20);
        assert_eq!((steady.window(), steady.rtt_ms()), (4, 60));
        assert!(settled(&[30, 90], 20).window() > steady.window());
    }

    #[test]
    fn shorter_steps_need_a_larger_window() {
        assert_eq!(settled(&[60], 60).window(), 2);
        assert_eq!(settled(&[60], 15).window(), 5);
    }

    #[test]
    fn extreme_samples_stay_in_bounds() {
        let mut p = Pacer::default();
        let extremes = [0, 1, u32::MAX];
        for _ in 0..100 {
            for rtt in extremes {
                for step in extremes {
                    p.observe(rtt, step);
                    assert!((MIN..=MAX).contains(&p.window()));
                    assert!(p.rtt_ms() <= MAX_RTT);
                }
            }
        }
    }
}
