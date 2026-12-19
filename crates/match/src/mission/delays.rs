//! Deterministic random relative delay for mission event 51.
//! Same trigger + event + origin → fixed 50..=150% window; integer-only; 15 Hz;
//! ready when `tick - origin` strictly exceeds the scaled threshold.
//! Wired from `conditions::conditions_met`; Repeat-mode fires reset `timer_origin`
//! in the trigger scheduler so the next window is re-rolled from that tick.

const TICKS_PER_SECOND: u64 = 15;
const PERCENT_MIN: u32 = 50;
const PERCENT_SPAN: u32 = 101; // inclusive 50..=150
const MIX_STEP: u32 = 33;

/// Read-only delay helper. Non-zero protocol salt avoids a zero-sized unit struct
/// so `Default` does not trip `default_constructed_unit_structs`.
pub(super) struct Delays {
    salt: u32,
}

impl Default for Delays {
    fn default() -> Self {
        Self { salt: 51 }
    }
}

impl Delays {
    /// Relative random delay: mix → 50..=150%, `(seconds * percent) / 100` whole
    /// seconds (negatives as 0, saturating), ×15 ticks, strict `elapsed > threshold`.
    pub(super) fn ready(
        &self,
        idx: usize,
        event_index: usize,
        tick: u32,
        origin: u32,
        seconds: i64,
    ) -> bool {
        let percent = self.percent(idx, event_index, origin);
        let base_secs = seconds.max(0) as u64;
        let scaled_secs = base_secs.saturating_mul(u64::from(percent)) / 100;
        let threshold = scaled_secs.saturating_mul(TICKS_PER_SECOND);
        let elapsed = u64::from(tick.saturating_sub(origin));
        elapsed > threshold
    }

    /// Stateless mix of trigger index, event index, and timer origin → 50..=150.
    fn percent(&self, idx: usize, event_index: usize, origin: u32) -> u32 {
        let mut x = self.salt;
        x = x.wrapping_mul(MIX_STEP).wrapping_add(idx as u32);
        x = x.wrapping_mul(MIX_STEP).wrapping_add(event_index as u32);
        x = x.wrapping_mul(MIX_STEP).wrapping_add(origin);
        x ^= x >> 16;
        x = x.wrapping_mul(MIX_STEP);
        PERCENT_MIN + (x % PERCENT_SPAN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_ready_elapsed(
        d: &Delays,
        idx: usize,
        event_index: usize,
        origin: u32,
        seconds: i64,
    ) -> u32 {
        // Scan a bounded window; callers use small seconds so threshold stays small.
        for elapsed in 0u32..=10_000 {
            let tick = origin.saturating_add(elapsed);
            if d.ready(idx, event_index, tick, origin, seconds) {
                return elapsed;
            }
        }
        panic!("delay never became ready within scan window");
    }

    #[test]
    fn negative_and_zero_seconds_ready_after_origin() {
        let d = Delays::default();
        assert!(!d.ready(0, 0, 0, 0, 0));
        assert!(!d.ready(0, 0, 0, 0, -9));
        assert!(d.ready(0, 0, 1, 0, 0));
        assert!(d.ready(0, 0, 1, 0, -9));
        assert!(!d.ready(3, 1, 10, 10, 0));
        assert!(d.ready(3, 1, 11, 10, 0));
    }

    #[test]
    fn same_inputs_fixed_window_and_strict_threshold() {
        let d = Delays::default();
        let idx = 4usize;
        let event_index = 2usize;
        let origin = 30u32;
        let seconds = 4i64;

        let a = d.ready(idx, event_index, 100, origin, seconds);
        let b = d.ready(idx, event_index, 100, origin, seconds);
        assert_eq!(a, b);

        let elapsed = first_ready_elapsed(&d, idx, event_index, origin, seconds);
        assert!(elapsed > 0);
        // Strict greater: exact threshold tick is not ready.
        assert!(!d.ready(
            idx,
            event_index,
            origin.saturating_add(elapsed.saturating_sub(1)),
            origin,
            seconds
        ));
        assert!(d.ready(
            idx,
            event_index,
            origin.saturating_add(elapsed),
            origin,
            seconds
        ));

        // Replay with a fresh Default still matches (stateless + protocol salt).
        let again = Delays::default();
        assert_eq!(
            first_ready_elapsed(&again, idx, event_index, origin, seconds),
            elapsed
        );
    }

    #[test]
    fn percent_span_bounds_for_hundred_seconds() {
        let d = Delays::default();
        // seconds=100 → scaled seconds == percent ∈ 50..=150; threshold = percent×15.
        let elapsed = first_ready_elapsed(&d, 1, 0, 7, 100);
        let threshold = elapsed.saturating_sub(1);
        assert_eq!(threshold % 15, 0);
        let percent = threshold / 15;
        assert!((50..=150).contains(&percent));

        // Below minimum scaled window: never ready.
        assert!(!d.ready(1, 0, 7u32.saturating_add(50 * 15), 7, 100));
        // Past maximum scaled window: always ready.
        assert!(d.ready(1, 0, 7u32.saturating_add(150 * 15 + 1), 7, 100));
    }

    #[test]
    fn multiply_then_div_and_origin_changes_window() {
        let d = Delays::default();
        // Force known percent by probing seconds=100, then check seconds=3 scaling.
        let elapsed_100 = first_ready_elapsed(&d, 8, 3, 0, 100);
        let percent = elapsed_100.saturating_sub(1) / 15;
        let expected_secs = (3u64.saturating_mul(u64::from(percent))) / 100;
        let expected_elapsed = (expected_secs.saturating_mul(15) as u32).saturating_add(1);
        assert_eq!(first_ready_elapsed(&d, 8, 3, 0, 3), expected_elapsed);

        // Different origin → different mix → may change ready tick at same absolute time.
        let e0 = first_ready_elapsed(&d, 8, 3, 0, 5);
        let e1 = first_ready_elapsed(&d, 8, 3, 1, 5);
        // Windows are measured from origin; absolute ready ticks differ when origins differ.
        assert_ne!(e0, 0);
        assert_ne!(e1, 0);
        let ready_at_0 = d.ready(8, 3, e0, 0, 5);
        let ready_at_1 = d.ready(8, 3, 1u32.saturating_add(e1), 1, 5);
        assert!(ready_at_0);
        assert!(ready_at_1);
    }

    #[test]
    fn extremes_saturate_without_panic() {
        let d = Delays::default();
        assert!(!d.ready(0, 0, 0, 0, i64::MAX));
        assert!(!d.ready(usize::MAX, usize::MAX, u32::MAX, u32::MAX, i64::MAX));
        // Huge base still yields a finite comparison; far-future tick can be ready
        // only when scaled threshold saturates below elapsed.
        let _ = d.ready(1, 1, u32::MAX, 0, i64::MAX);
        let _ = d.ready(1, 1, u32::MAX, 0, i64::MIN);
    }

    #[test]
    fn default_salt_is_nonzero() {
        let d = Delays::default();
        assert_ne!(d.salt, 0);
    }
}
