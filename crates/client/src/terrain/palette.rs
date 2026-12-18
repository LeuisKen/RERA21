/// One entry from the selected terrain, unit or animation palette.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexedColor {
    pub index: u8,
    /// Decoded eight-bit channels before applying the player's color.
    pub rgb: [u8; 3],
}
