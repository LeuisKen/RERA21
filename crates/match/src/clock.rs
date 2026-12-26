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
mod tests;
