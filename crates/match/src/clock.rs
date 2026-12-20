//! Local battle clock: untrusted wall deltas → bounded sim steps.
//! No system time, graphics, or extra crates. Sim still uses 15 ticks = 1 game second.

/// Playback levels 0..8 → sim ticks per real second. 7/8 are local high-speed.
/// Level 9 (via `set_local_speed` only) is native extreme: 900 tick/s.
const SPEED_HZ: [u32; 10] = [10, 12, 15, 20, 30, 45, 60, 120, 300, 900];
const MAX_STEPS_NORMAL: u32 = 8;
const MAX_STEPS_FAST: u32 = 24;
const MAX_STEPS_EXTREME: u32 = 48;
const FAST_FORWARD_HZ: u32 = 120;
/// Nudge past IEEE edges so a carry just under an integer still fires.
const STEP_EPS: f64 = 1e-9;
const DEFAULT_LEVEL: u32 = 6;
const SHARED_MAX_LEVEL: u32 = 8;
const LOCAL_MAX_LEVEL: u32 = 9;

/// Deterministic wall-delta accumulator. Speed only remaps real time onto ticks.
#[derive(Debug)]
pub struct BattleClock {
    level: u32,
    /// Whole ticks awaiting a later batch, independent of playback speed.
    pending: u64,
    /// Sub-tick interpolation phase, kept separate even under sustained load.
    fraction: f64,
}

impl Default for BattleClock {
    fn default() -> Self {
        Self {
            level: DEFAULT_LEVEL,
            pending: 0,
            fraction: 0.0,
        }
    }
}

impl BattleClock {
    /// Clamp to 0..8. Non-finite → default level 6; otherwise truncate toward zero.
    pub fn set_speed(&mut self, level: f64) {
        self.level = clamp_shared_level(level);
    }

    /// Native single-player gears 0..9. Levels 0..8 match `set_speed`; 9 is extreme local.
    pub fn set_local_speed(&mut self, level: u32) {
        self.level = if level > LOCAL_MAX_LEVEL {
            LOCAL_MAX_LEVEL
        } else {
            level
        };
    }

    pub fn speed(&self) -> u32 {
        self.level
    }

    pub fn hz(&self) -> u32 {
        SPEED_HZ[self.level as usize]
    }

    /// Discard all pending ticks and the interpolation phase, keeping speed.
    pub fn reset(&mut self) {
        self.pending = 0;
        self.fraction = 0.0;
    }

    pub fn alpha(&self) -> f64 {
        self.fraction.max(0.0)
    }

    /// Emit one batch of at most 8 steps (24 at 7/8, 48 at local 9).
    /// Later calls, including zero deltas, drain previously accrued ticks.
    /// A pause or invalid delta leaves both pending steps and phase untouched.
    pub fn advance(&mut self, delta_ms: f64, running: bool, fast: bool) -> u32 {
        if !running || !delta_ms.is_finite() || delta_ms < 0.0 {
            return 0;
        }
        if delta_ms > 0.0 {
            let hz = if fast { FAST_FORWARD_HZ } else { self.hz() };
            let ticks = delta_ms * f64::from(hz) / 1000.0;
            // The first unrepresentable whole tick is 2^64. Reject before
            // casting, as a saturating float cast would poison future batches.
            if ticks >= u64::MAX as f64 {
                return 0;
            }
            let phase = self.fraction + ticks.fract();
            let carry = (phase + STEP_EPS) as u32;
            let Some(pending) = self
                .pending
                .checked_add(ticks as u64)
                .and_then(|n| n.checked_add(u64::from(carry)))
            else {
                return 0;
            };
            self.pending = pending;
            // Keep any tiny negative rounding correction for the next delta.
            self.fraction = phase - f64::from(carry);
        }

        let steps = self.pending.min(u64::from(max_steps_for(self.level)));
        self.pending -= steps;
        steps as u32
    }
}

fn max_steps_for(level: u32) -> u32 {
    if level >= LOCAL_MAX_LEVEL {
        MAX_STEPS_EXTREME
    } else if level >= 7 {
        MAX_STEPS_FAST
    } else {
        MAX_STEPS_NORMAL
    }
}

fn clamp_shared_level(value: f64) -> u32 {
    if !value.is_finite() {
        return DEFAULT_LEVEL;
    }
    let i = value.trunc() as i64;
    if i < 0 {
        0
    } else if i > i64::from(SHARED_MAX_LEVEL) {
        SHARED_MAX_LEVEL
    } else {
        i as u32
    }
}

/// Session playback gate: owns [`BattleClock`] plus pause / fast-forward latches.
///
/// Hosts that need syncable pause/resume should drive this instead of calling
/// `BattleClock::advance(..., running, …)` with an external bool. Fractional
/// alpha is preserved across pause (same as web / desktop menu freeze).
#[derive(Debug, Default)]
pub struct MatchClock {
    clock: BattleClock,
    paused: bool,
    fast: bool,
}

impl MatchClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clock(&self) -> &BattleClock {
        &self.clock
    }

    pub fn clock_mut(&mut self) -> &mut BattleClock {
        &mut self.clock
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// Flip pause; returns the previous paused state (pre-toggle).
    pub fn toggle_pause(&mut self) -> bool {
        let was = self.paused;
        self.paused = !was;
        was
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn set_fast(&mut self, fast: bool) {
        self.fast = fast;
    }

    pub fn is_fast(&self) -> bool {
        self.fast
    }

    pub fn set_speed(&mut self, level: f64) {
        self.clock.set_speed(level);
    }

    pub fn set_local_speed(&mut self, level: u32) {
        self.clock.set_local_speed(level);
    }

    pub fn speed(&self) -> u32 {
        self.clock.speed()
    }

    pub fn hz(&self) -> u32 {
        self.clock.hz()
    }

    pub fn alpha(&self) -> f64 {
        self.clock.alpha()
    }

    pub fn reset(&mut self) {
        self.clock.reset();
    }

    /// Advance wall delta only while unpaused. Passes through to [`BattleClock`].
    pub fn advance(&mut self, delta_ms: f64) -> u32 {
        self.clock.advance(delta_ms, !self.paused, self.fast)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFRESH_HZ: [u32; 5] = [30, 60, 75, 120, 144];
    const ONE_MINUTE_MS: f64 = 60_000.0;
    const TICKS_PER_GAME_SEC: u32 = 15;

    fn clock_at(level: f64) -> BattleClock {
        let mut c = BattleClock::default();
        c.set_speed(level);
        c
    }

    fn clock_local(level: u32) -> BattleClock {
        let mut c = BattleClock::default();
        c.set_local_speed(level);
        c
    }

    fn assert_batches(c: &mut BattleClock, mut remaining: u32, budget: u32) {
        let alpha = c.alpha();
        while remaining > 0 {
            let batch = remaining.min(budget);
            assert_eq!(c.advance(0.0, true, false), batch);
            assert_eq!(c.alpha(), alpha);
            remaining -= batch;
        }
        assert_eq!(c.advance(0.0, true, false), 0);
    }

    #[test]
    fn default_is_speed_six_with_zero_alpha() {
        let mut c = BattleClock::default();
        assert_eq!(c.speed(), 6);
        assert_eq!(c.hz(), 60);
        assert_eq!(c.alpha(), 0.0);
        assert_eq!(c.advance(0.0, true, false), 0);
    }

    #[test]
    fn set_speed_clamps_and_maps_hz() {
        let mut c = clock_at(3.0);
        assert_eq!(c.speed(), 3);
        assert_eq!(c.hz(), 20);

        c.set_speed(-2.0);
        assert_eq!(c.speed(), 0);
        assert_eq!(c.hz(), 10);

        c.set_speed(99.0);
        assert_eq!(c.speed(), 8);
        assert_eq!(c.hz(), 300);

        c.set_speed(f64::NAN);
        assert_eq!(c.speed(), 6);

        c.set_speed(2.9);
        assert_eq!(c.speed(), 2);
        assert_eq!(c.hz(), 15);

        c.set_speed(f64::INFINITY);
        assert_eq!(c.speed(), 6);
        c.set_speed(f64::NEG_INFINITY);
        assert_eq!(c.speed(), 6);
    }

    #[test]
    fn half_tick_keeps_alpha_then_emits_one() {
        let mut c = clock_at(6.0);
        assert_eq!(c.advance(1000.0 / 60.0 / 2.0, true, false), 0);
        assert!(c.alpha() > 0.49 && c.alpha() < 0.51);

        assert_eq!(c.advance(1000.0 / 60.0 / 2.0, true, false), 1);
        assert!(c.alpha() >= 0.0 && c.alpha() < 0.05);

        assert_eq!(c.advance(10_000.0, true, false), MAX_STEPS_NORMAL);
        assert_batches(&mut c, 600 - MAX_STEPS_NORMAL, MAX_STEPS_NORMAL);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 1);
    }

    #[test]
    fn pause_freezes_remainder_reset_keeps_speed() {
        let mut c = clock_at(6.0);
        c.advance(1000.0 / 60.0 / 2.0, true, false);
        let frozen = c.alpha();
        assert!(frozen > 0.0);

        assert_eq!(c.advance(1000.0, false, false), 0);
        assert!((c.alpha() - frozen).abs() < 1e-9);
        assert_eq!(c.advance(500.0, false, false), 0);
        assert!((c.alpha() - frozen).abs() < 1e-9);

        c.set_speed(3.0);
        c.reset();
        assert_eq!(c.alpha(), 0.0);
        assert_eq!(c.speed(), 3);
        assert_eq!(c.advance(0.0, true, false), 0);
    }

    #[test]
    fn non_finite_or_negative_delta_does_not_corrupt() {
        let mut c = clock_at(6.0);
        c.advance(1000.0 / 60.0 / 2.0, true, false);
        let mid = c.alpha();

        assert_eq!(c.advance(f64::NAN, true, false), 0);
        assert_eq!(c.advance(f64::INFINITY, true, false), 0);
        assert_eq!(c.advance(f64::NEG_INFINITY, true, false), 0);
        assert_eq!(c.advance(-5.0, true, false), 0);
        assert!((c.alpha() - mid).abs() < 1e-9);

        assert_eq!(c.advance(1000.0 / 60.0 / 2.0, true, false), 1);
    }

    #[test]
    fn fast_forward_is_fixed_120hz() {
        let mut c = clock_at(0.0);
        assert_eq!(
            c.advance(1000.0 / f64::from(FAST_FORWARD_HZ), true, true),
            1
        );
        assert!(c.alpha() < 1e-6);
        assert_eq!(
            c.advance(2.0 * (1000.0 / f64::from(FAST_FORWARD_HZ)), true, true),
            2
        );
    }

    #[test]
    fn slow_frame_catches_up_alongside_new_ticks() {
        let mut c = clock_at(6.0);
        let mut got = c.advance(5_000.0, true, false);
        assert_eq!(got, MAX_STEPS_NORMAL);
        for _ in 0..60 {
            let batch = c.advance(1000.0 / 60.0, true, false);
            assert!(batch <= MAX_STEPS_NORMAL);
            got += batch;
        }
        assert_eq!(got, 360);
        assert_eq!(c.advance(0.0, true, false), 0);
    }

    #[test]
    fn same_tick_count_is_same_game_time_at_every_speed() {
        let ticks = 45u32;
        for level in 0u32..=8 {
            let mut c = clock_at(f64::from(level));
            let period = 1000.0 / f64::from(c.hz());
            let mut emitted = 0u32;
            while emitted < ticks {
                emitted += c.advance(period, true, false);
            }
            assert_eq!(emitted, ticks);
            assert_eq!(emitted / TICKS_PER_GAME_SEC, 3);
        }
    }

    #[test]
    fn speed_change_mid_stream_keeps_beat() {
        let mut c = clock_at(6.0);
        let mut total = 0u32;
        for _ in 0..30 {
            total += c.advance(1000.0 / 60.0, true, false);
        }
        assert_eq!(total, 30);

        c.set_speed(2.0);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 0);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 0);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 0);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 1);
        total += 1;

        c.set_speed(6.0);
        for _ in 0..15 {
            total += c.advance(1000.0 / 60.0, true, false);
        }
        assert_eq!(total, 46);

        c.set_speed(7.0);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 2);
        c.set_speed(8.0);
        assert_eq!(c.advance(1000.0 / 60.0, true, false), 5);
    }

    #[test]
    fn one_minute_multi_refresh_zero_drift_speed_six() {
        let sim_hz = 60u32;
        let expect = (ONE_MINUTE_MS * f64::from(sim_hz) / 1000.0) as u32;
        assert_eq!(expect, 3600);

        for &refresh in &REFRESH_HZ {
            let mut c = clock_at(6.0);
            let frame_ms = 1000.0 / f64::from(refresh);
            let frames = ((ONE_MINUTE_MS * f64::from(refresh)) / 1000.0).round() as u32;
            let mut ticks = 0u32;
            for _ in 0..frames {
                ticks += c.advance(frame_ms, true, false);
            }
            ticks += c.advance(0.0, true, false);
            assert_eq!(
                ticks,
                expect,
                "refresh {refresh}Hz → {ticks} (want {expect}), alpha={}",
                c.alpha()
            );
            assert_eq!(ticks / TICKS_PER_GAME_SEC, 240);
        }
    }

    #[test]
    fn one_minute_multi_refresh_zero_drift_fast_tiers() {
        for level in [7u32, 8] {
            let sim_hz = SPEED_HZ[level as usize];
            let expect = (ONE_MINUTE_MS * f64::from(sim_hz) / 1000.0) as u32;
            assert_eq!(expect, if level == 7 { 7200 } else { 18000 });

            for &refresh in &REFRESH_HZ {
                let mut c = clock_at(f64::from(level));
                let frame_ms = 1000.0 / f64::from(refresh);
                let frames = ((ONE_MINUTE_MS * f64::from(refresh)) / 1000.0).round() as u32;
                let mut ticks = 0u32;
                for _ in 0..frames {
                    let step = c.advance(frame_ms, true, false);
                    assert!(
                        step <= MAX_STEPS_FAST,
                        "level {level} refresh {refresh}Hz step {step}"
                    );
                    ticks += step;
                }
                ticks += c.advance(0.0, true, false);
                assert_eq!(
                    ticks,
                    expect,
                    "level {level} refresh {refresh}Hz → {ticks} (want {expect}), alpha={}",
                    c.alpha()
                );
            }
        }
    }

    #[test]
    fn step_caps_differ_for_normal_and_fast_tiers() {
        for level in 0..=9 {
            let mut c = clock_local(level);
            let budget = match level {
                0..=6 => MAX_STEPS_NORMAL,
                7..=8 => MAX_STEPS_FAST,
                _ => MAX_STEPS_EXTREME,
            };
            let expected = 60 * c.hz();
            assert_eq!(c.advance(60_000.0, true, false), budget);
            assert_batches(&mut c, expected - budget, budget);
            assert_eq!(c.advance(1000.0 / f64::from(c.hz()), true, false), 1);
        }
    }

    #[test]
    fn speed_switch_preserves_remainder_forward() {
        let mut c = clock_at(6.0);
        c.advance(1000.0 / 60.0 / 2.0, true, false);
        let mid = c.alpha();
        assert!(mid > 0.4 && mid < 0.6);

        c.set_speed(7.0);
        assert!((c.alpha() - mid).abs() < 1e-9);
        assert_eq!(c.advance(1000.0 / 120.0 / 2.0, true, false), 1);

        c.set_speed(8.0);
        c.advance(1000.0 / 300.0 / 2.0, true, false);
        let a8 = c.alpha();
        assert!(a8 > 0.0);

        c.set_speed(4.0);
        assert!((c.alpha() - a8).abs() < 1e-9);
        assert_eq!(c.advance(0.0, false, false), 0);
        assert!((c.alpha() - a8).abs() < 1e-9);
    }

    #[test]
    fn long_frames_keep_pending_ticks_and_fraction_separate() {
        let mut c6 = clock_at(6.0);
        c6.advance(1000.0 / 60.0 / 3.0, true, false);
        assert_eq!(c6.advance(120_000.0, true, false), MAX_STEPS_NORMAL);
        assert!((c6.alpha() - 1.0 / 3.0).abs() < STEP_EPS);
        assert_batches(&mut c6, 7_200 - MAX_STEPS_NORMAL, MAX_STEPS_NORMAL);

        let mut c8 = clock_at(8.0);
        assert_eq!(c8.advance(1_000_000.0, true, false), MAX_STEPS_FAST);
        assert_batches(&mut c8, 300_000 - MAX_STEPS_FAST, MAX_STEPS_FAST);
        assert_eq!(c8.advance(1000.0 / 300.0, true, false), 1);
    }

    #[test]
    fn float_boundary_repeated_near_period_does_not_miss() {
        let mut c = clock_at(6.0);
        let period = 1000.0 / 60.0;
        let mut ticks = 0u32;
        for _ in 0..600 {
            ticks += c.advance(period, true, false);
        }
        assert_eq!(ticks, 600);
    }

    #[test]
    fn two_clocks_are_independent() {
        let mut a = clock_at(6.0);
        let mut b = clock_at(2.0);
        a.advance(1000.0 / 60.0 / 2.0, true, false);
        assert!(a.alpha() > 0.4);
        assert_eq!(b.alpha(), 0.0);
        assert_eq!(b.advance(1000.0 / 15.0, true, false), 1);
        assert!(a.alpha() > 0.4);
        assert_eq!(a.speed(), 6);
        assert_eq!(b.speed(), 2);
        a.reset();
        assert_eq!(a.alpha(), 0.0);
        assert_eq!(b.hz(), 15);
    }

    #[test]
    fn invalid_and_out_of_range_deltas_neither_add_nor_consume_pending_ticks() {
        let mut c = clock_at(8.0);
        assert_eq!(c.advance(105.0, true, false), MAX_STEPS_FAST);
        for invalid in [f64::NAN, f64::INFINITY, -1.0, 1e21, f64::MAX] {
            assert_eq!(c.advance(invalid, true, false), 0);
            assert_eq!(c.alpha(), 0.5);
        }
        assert_batches(&mut c, 31 - MAX_STEPS_FAST, MAX_STEPS_FAST);
        assert_eq!(c.advance(1000.0 / 300.0, true, false), 1);
    }

    #[test]
    fn pending_integer_overflow_rejects_only_the_invalid_addition() {
        let mut c = clock_at(7.0);
        assert_eq!(c.advance(12.5, true, false), 1);
        assert_eq!(c.advance(1e20, true, false), MAX_STEPS_FAST);
        assert_eq!(c.advance(1e20, true, false), 0);
        assert_eq!(c.alpha(), 0.5);
        assert_eq!(c.advance(0.0, true, false), MAX_STEPS_FAST);
        c.reset();
        assert_eq!(c.advance(0.0, true, false), 0);
        assert_eq!(c.alpha(), 0.0);
    }

    #[test]
    fn set_local_speed_maps_zero_through_nine() {
        let mut c = BattleClock::default();
        for level in 0u32..=8 {
            c.set_local_speed(level);
            assert_eq!(c.speed(), level);
            assert_eq!(c.hz(), SPEED_HZ[level as usize]);
        }
        c.set_local_speed(9);
        assert_eq!(c.speed(), 9);
        assert_eq!(c.hz(), 900);

        c.set_local_speed(99);
        assert_eq!(c.speed(), 9);
        assert_eq!(c.hz(), 900);

        // Shared setter still cannot open gear 9.
        c.set_speed(9.0);
        assert_eq!(c.speed(), 8);
        assert_eq!(c.hz(), 300);
    }

    #[test]
    fn sustained_low_refresh_retains_fifteen_minutes_at_local_extreme() {
        let mut c = clock_local(9);
        let seconds = 15 * 60;
        let mut emitted = 0;
        for _ in 0..seconds * 15 {
            let steps = c.advance(1000.0 / 15.0, true, false);
            assert_eq!(steps, MAX_STEPS_EXTREME);
            emitted += steps;
        }
        assert_batches(&mut c, seconds * 900 - emitted, MAX_STEPS_EXTREME);
        assert!(c.alpha() < STEP_EPS);
    }

    #[test]
    fn local_extreme_switch_and_pause_keep_alpha() {
        let mut c = clock_local(6);
        c.advance(1000.0 / 60.0 / 2.0, true, false);
        let mid = c.alpha();
        assert!(mid > 0.4 && mid < 0.6);

        c.set_local_speed(9);
        assert_eq!(c.speed(), 9);
        assert_eq!(c.hz(), 900);
        assert!((c.alpha() - mid).abs() < 1e-9);

        assert_eq!(c.advance(1000.0, false, false), 0);
        assert!((c.alpha() - mid).abs() < 1e-9);

        // Finish the half tick at extreme Hz; remainder must clear cleanly.
        let need_ms = (1.0 - mid) * 1000.0 / 900.0;
        assert_eq!(c.advance(need_ms, true, false), 1);
        assert!(c.alpha() < 0.05);

        c.set_local_speed(4);
        c.advance(1000.0 / 30.0 / 2.0, true, false);
        let a4 = c.alpha();
        assert!(a4 > 0.0);
        assert_eq!(c.advance(0.0, false, false), 0);
        assert!((c.alpha() - a4).abs() < 1e-9);
    }

    #[test]
    fn one_minute_30_60_120_zero_drift_local_extreme() {
        const LOCAL_REFRESH: [u32; 3] = [30, 60, 120];
        let sim_hz = 900u32;
        let expect = (ONE_MINUTE_MS * f64::from(sim_hz) / 1000.0) as u32;
        assert_eq!(expect, 54_000);

        for &refresh in &LOCAL_REFRESH {
            let mut c = clock_local(9);
            let frame_ms = 1000.0 / f64::from(refresh);
            let frames = ((ONE_MINUTE_MS * f64::from(refresh)) / 1000.0).round() as u32;
            let mut ticks = 0u32;
            for _ in 0..frames {
                let step = c.advance(frame_ms, true, false);
                assert!(step <= MAX_STEPS_EXTREME, "refresh {refresh}Hz step {step}");
                ticks += step;
            }
            ticks += c.advance(0.0, true, false);
            assert_eq!(
                ticks,
                expect,
                "refresh {refresh}Hz → {ticks} (want {expect}), alpha={}",
                c.alpha()
            );
            assert_eq!(ticks / TICKS_PER_GAME_SEC, 3_600);
        }
    }

    #[test]
    fn match_clock_pause_preserves_alpha_and_resume_emits() {
        let mut m = MatchClock::new();
        m.set_speed(6.0);
        assert_eq!(m.advance(1000.0 / 60.0 / 2.0), 0);
        let mid = m.alpha();
        assert!(mid > 0.4 && mid < 0.6);

        m.pause();
        assert!(m.is_paused());
        assert_eq!(m.advance(1000.0), 0);
        assert!((m.alpha() - mid).abs() < 1e-9);

        m.resume();
        assert!(!m.is_paused());
        assert_eq!(m.advance(1000.0 / 60.0 / 2.0), 1);
        assert!(m.alpha() < 0.05);
    }

    #[test]
    fn pause_speed_changes_and_reset_with_a_pending_batch() {
        let mut m = MatchClock::new();
        m.set_fast(true);
        assert_eq!(m.advance(212.5), MAX_STEPS_NORMAL); // 25.5 ticks
        m.pause();
        assert_eq!(m.advance(0.0), 0);
        assert_eq!(m.advance(60_000.0), 0);
        assert_eq!(m.alpha(), 0.5);
        m.set_fast(false);
        m.set_local_speed(9);
        m.resume();
        assert_eq!(m.advance(5.0), 22); // 17.5 pending + 4.5 at the new rate
        assert_eq!(m.alpha(), 0.0);
        assert_eq!(m.advance(0.0), 0);
        assert_eq!(m.advance(105.0), MAX_STEPS_EXTREME);
        m.pause();
        m.reset();
        assert!(m.is_paused());
        assert_eq!(m.speed(), 9);
        assert_eq!(m.alpha(), 0.0);
        m.resume();
        assert_eq!(m.advance(0.0), 0);
    }

    #[test]
    fn match_clock_toggle_and_fast_forward() {
        let mut m = MatchClock::new();
        assert!(!m.toggle_pause());
        assert!(m.is_paused());
        assert!(m.toggle_pause());
        assert!(!m.is_paused());

        m.set_fast(true);
        assert!(m.is_fast());
        assert_eq!(m.advance(1000.0 / f64::from(FAST_FORWARD_HZ)), 1);
    }
}
