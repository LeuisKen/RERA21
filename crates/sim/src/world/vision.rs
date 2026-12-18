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
