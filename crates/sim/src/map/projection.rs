/// Integer displacement in logical screen pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScreenDelta {
    pub x: i32,
    pub y: i32,
}

impl ScreenDelta {
    /// Convert screen delta to world delta.
    ///
    /// Axes use `(2y + x) * 256 / 60` and `(2y - x) * 256 / 60`, each rounded
    /// toward negative infinity. Inputs are widened to `i64` before arithmetic.
    pub fn to_world(self) -> (i64, i64) {
        let x = i64::from(self.x);
        let y = i64::from(self.y);
        let world_x = ((2 * y + x) * 256).div_euclid(60);
        let world_y = ((2 * y - x) * 256).div_euclid(60);
        (world_x, world_y)
    }
}
