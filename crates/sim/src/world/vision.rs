/// Only the player attributes needed for sharing live sight.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisionParty {
    pub id: u16,
    pub observer: bool,
    pub neutral: bool,
    pub passive: bool,
    pub scenario_house: bool,
    pub scenario_control: bool,
}

/// Resolved alliance permissions in each direction. An unformed link
/// contributes no permission. Sight grants no control over allied units.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisionLink {
    pub allied: [bool; 2],
    pub shares_vision: bool,
}

impl VisionLink {
    /// Whether `a` and `b` may share live sight through this link.
    /// Same id or an observer always passes. Otherwise both alliance
    /// directions must already be true, neither party may be neutral or
    /// passive, and a scenario house also needs mutual control or an
    /// explicit vision share.
    pub fn allows(self, a: VisionParty, b: VisionParty) -> bool {
        if a.id == b.id || a.observer || b.observer {
            return true;
        }
        if !(self.allied[0] && self.allied[1]) {
            return false;
        }
        if a.neutral || b.neutral || a.passive || b.passive {
            return false;
        }
        if a.scenario_house || b.scenario_house {
            return (a.scenario_control && b.scenario_control) || self.shares_vision;
        }
        true
    }
}
