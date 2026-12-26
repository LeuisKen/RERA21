//! The ground plan of a building.

/// The rectangle of cells that a building stands on or wants to stand on.
/// `(x, y)` is the cell with the smallest coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Foundation {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Foundation {
    pub fn contains(self, (x, y): (i32, i32)) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.w)
            && y < self.y.saturating_add(self.h)
    }
}
