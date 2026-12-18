use super::{Gutters, Rect};

/// Projected map dimensions and HUD insets share the canvas coordinate system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Battlefield {
    pub viewport: Rect,
    pub gutters: Gutters,
    pub map_width: u32,
    pub map_height: u32,
}
