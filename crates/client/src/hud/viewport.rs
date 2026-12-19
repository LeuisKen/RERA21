use super::{Gutters, Rect};

/// Projected map dimensions and HUD insets share the canvas coordinate system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Battlefield {
    pub viewport: Rect,
    pub gutters: Gutters,
    pub map_width: u32,
    pub map_height: u32,
}

impl Battlefield {
    /// Logical-pixel battlefield after HUD gutters, capped by the projected map.
    pub fn world_rect(self) -> Rect {
        let x = self.viewport.x.saturating_add(self.gutters.left);
        let y = self.viewport.y;
        let width = self
            .viewport
            .width
            .saturating_sub(self.gutters.left)
            .saturating_sub(self.gutters.right)
            .min(self.map_width)
            .max(1);
        let height = self
            .viewport
            .height
            .saturating_sub(self.gutters.bottom)
            .min(self.map_height)
            .max(1);
        Rect {
            x,
            y,
            width,
            height,
        }
    }
}
