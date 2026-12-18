/// Shroud samples in screen grid order. True means unexplored, including out of bounds.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShroudPatch {
    pub center: bool,
    /// North, east, south, west.
    pub edges: [bool; 4],
    /// Northwest, northeast, southeast, southwest.
    pub corners: [bool; 4],
}
