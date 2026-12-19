/// A scenario countdown. Expiration is observed on entry to a running tick.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Countdown {
    pub ticks: u32,
    pub running: bool,
}

impl Countdown {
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
