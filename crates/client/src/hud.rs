//! HUD layout uses logical canvas pixels, independent of framebuffer density.

pub mod production;
pub mod touch;
pub mod viewport;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Space reserved outside the battlefield. Overlay controls consume input separately.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Gutters {
    pub left: u32,
    pub right: u32,
    pub bottom: u32,
}
