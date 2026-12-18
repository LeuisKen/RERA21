/// The map viewport excludes the HUD. Both positions use the same canvas origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomAnchor {
    pub viewport_origin: [f64; 2],
    pub viewport_size: [f64; 2],
    pub cursor: [f64; 2],
}
