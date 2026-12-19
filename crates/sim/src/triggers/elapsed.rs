/// A threshold expressed in simulation ticks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Elapsed(pub u32);

impl Elapsed {
    /// True only when `tick` is already strictly past the threshold.
    /// Inputs are integer logic frames; this does not convert seconds or
    /// consume events.
    pub fn matches(self, tick: u32) -> bool {
        tick > self.0
    }
}
