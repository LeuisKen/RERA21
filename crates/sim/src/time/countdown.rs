/// A scenario countdown. Expiration is observed on entry to a running tick.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Countdown {
    pub ticks: u32,
    pub running: bool,
}
