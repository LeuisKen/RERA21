/// Per-object activity measured in simulation ticks.
///
/// Mirrors baseline unit `Timer`: `remaining` is active ticks left, `duration`
/// is the initial span, `start` is the wall tick when armed (`None` = no start).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Activity {
    pub start: Option<u32>,
    pub duration: u32,
    pub remaining: u32,
}

impl Activity {
    /// Armed when any positive remainder is left.
    pub const fn is_active(self) -> bool {
        self.remaining > 0
    }

    pub const fn ticks_left(self) -> u32 {
        self.remaining
    }

    pub const fn initial_ticks(self) -> u32 {
        self.duration
    }

    /// Arm for `ticks` from optional wall-clock `now`.
    pub fn set_active_for(&mut self, ticks: u32, now: Option<u32>) {
        self.remaining = ticks;
        self.duration = ticks;
        self.start = now;
    }

    /// Clear to idle (inactive).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Advance one sim tick against wall-clock `now`.
    /// Zero remaining stays unchanged and returns `false`. Otherwise decrement
    /// first; expire once when remaining hits zero, or when a start makes
    /// elapsed time strictly exceed duration.
    pub fn advance(&mut self, now: u32) -> bool {
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        let overdue = match self.start {
            Some(start) => now.saturating_sub(start) > self.duration,
            None => false,
        };
        if self.remaining == 0 || overdue {
            *self = Self::default();
            true
        } else {
            false
        }
    }
}
