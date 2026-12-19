use super::BASE_TICKS_PER_SECOND;

/// A scenario countdown. Expiration is observed on entry to a running tick.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Countdown {
    pub ticks: u32,
    pub running: bool,
}

impl Countdown {
    pub const fn is_running(self) -> bool {
        self.running
    }

    pub fn start(&mut self) {
        self.running = true;
    }

    pub fn stop(&mut self) {
        self.running = false;
    }

    /// Whole game-seconds represented by the current tick remainder.
    pub const fn seconds(self) -> u32 {
        self.ticks / BASE_TICKS_PER_SECOND
    }

    /// Replace the remainder from a non-negative second count.
    pub fn set_seconds(&mut self, seconds: u32) {
        self.ticks = seconds.saturating_mul(BASE_TICKS_PER_SECOND);
    }

    /// Add (or subtract, saturating at zero) whole seconds.
    pub fn add_seconds(&mut self, seconds: i32) {
        let delta = i64::from(seconds).saturating_mul(i64::from(BASE_TICKS_PER_SECOND));
        if delta >= 0 {
            self.ticks = self.ticks.saturating_add(delta as u32);
        } else {
            let sub = (-delta) as u32;
            self.ticks = self.ticks.saturating_sub(sub);
        }
    }

    /// Advance one sim tick. Stopped timers stay unchanged and return `false`.
    /// While running, a positive remainder only decrements; expiration fires
    /// once when entering an update already at zero.
    pub fn advance(&mut self) -> bool {
        if !self.running {
            return false;
        }
        if self.ticks == 0 {
            self.running = false;
            return true;
        }
        self.ticks -= 1;
        false
    }
}
