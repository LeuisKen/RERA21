#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthLevel {
    Green,
    Yellow,
    Red,
}

/// Current, committed hit points. Projected incoming changes are excluded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Health {
    pub current: u32,
    pub maximum: u32,
}
