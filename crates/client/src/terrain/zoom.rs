/// The map viewport excludes the HUD. Both positions use the same canvas origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomAnchor {
    pub viewport_origin: [f64; 2],
    pub viewport_size: [f64; 2],
    pub cursor: [f64; 2],
}

impl ZoomAnchor {
    /// Keeps the map point under the cursor fixed across a scale change.
    ///
    /// That point is `pan` plus the cursor offset from the game viewport center
    /// divided by the current scale. Non-positive and NaN scales fall back to 1
    /// independently. Subpixels are preserved; pan is not rounded or clamped.
    pub fn pan_after(self, pan: [f64; 2], from: f64, to: f64) -> [f64; 2] {
        let from = sanitize_scale(from);
        let to = sanitize_scale(to);
        let center = [
            self.viewport_origin[0] + self.viewport_size[0] * 0.5,
            self.viewport_origin[1] + self.viewport_size[1] * 0.5,
        ];
        let offset = [self.cursor[0] - center[0], self.cursor[1] - center[1]];
        [
            pan[0] + offset[0] / from - offset[0] / to,
            pan[1] + offset[1] / from - offset[1] / to,
        ]
    }
}

fn sanitize_scale(scale: f64) -> f64 {
    if scale > 0.0 && scale.is_finite() {
        scale
    } else {
        1.0
    }
}
