//! Deterministic simulation time: activity clocks, scenario countdowns,
//! global tick/pause gate, and shared RNG for synced openings.
pub mod activity;
pub mod countdown;
pub mod random;
pub(crate) mod scenario;
pub use scenario::{BoardingReports, ScenarioRng};

/// Simulation ticks that equal one game second (match clock / countdown seconds).
pub const BASE_TICKS_PER_SECOND: u32 = 15;

/// Global deterministic battle clock: absolute tick plus pause gate.
///
/// Host playback still converts wall deltas through match `BattleClock`; this
/// type is the in-sim tick counter that orders, timers, and sync consume.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Clock {
    pub tick: u32,
    pub paused: bool,
}

impl Clock {
    pub const fn new() -> Self {
        Self {
            tick: 0,
            paused: false,
        }
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// Flip pause; returns the new paused state.
    pub fn toggle(&mut self) -> bool {
        self.paused = !self.paused;
        self.paused
    }

    pub const fn is_paused(self) -> bool {
        self.paused
    }

    pub const fn current_tick(self) -> u32 {
        self.tick
    }

    /// Consume one sim tick when running. Returns whether the tick advanced.
    pub fn advance(&mut self) -> bool {
        if self.paused {
            return false;
        }
        self.tick = self.tick.saturating_add(1);
        true
    }

    /// Advance `steps` ticks while running; stops early if paused mid-batch.
    /// Returns how many ticks were actually consumed.
    pub fn advance_by(&mut self, steps: u32) -> u32 {
        let mut done = 0u32;
        while done < steps {
            if !self.advance() {
                break;
            }
            done = done.saturating_add(1);
        }
        done
    }

    /// Clear tick and resume.
    pub fn reset(&mut self) {
        self.tick = 0;
        self.paused = false;
    }
}
