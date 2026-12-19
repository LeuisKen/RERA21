/// Per-object activity measured in simulation ticks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Activity {
    pub start: Option<u32>,
    pub duration: u32,
    pub remaining: u32,
}

impl Activity {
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
