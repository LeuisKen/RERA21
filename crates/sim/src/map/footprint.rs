/// A rectangle with a signed origin and non-negative extent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
}

/// Lazy clipped cells of a [`Rect`] against a map, in column-major order:
/// fixed `x`, then ascending `y`, then the next `x`.
#[derive(Clone, Debug)]
pub struct Cells {
    x: u16,
    y: u16,
    x_end: u16,
    y_start: u16,
    y_end: u16,
}

impl Iterator for Cells {
    type Item = (u16, u16);

    fn next(&mut self) -> Option<(u16, u16)> {
        if self.x >= self.x_end {
            return None;
        }
        let item = (self.x, self.y);
        self.y = self.y.saturating_add(1);
        if self.y >= self.y_end {
            self.y = self.y_start;
            self.x = self.x.saturating_add(1);
        }
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.x >= self.x_end {
            return (0, Some(0));
        }
        let cols = usize::from(self.x_end - self.x);
        let rows = usize::from(self.y_end - self.y_start);
        let remaining_in_col = usize::from(self.y_end - self.y);
        let n = remaining_in_col + (cols - 1) * rows;
        (n, Some(n))
    }
}

impl ExactSizeIterator for Cells {}

impl Rect {
    /// Cells in the intersection of this rectangle and the map `[0, width) × [0, height)`.
    /// Origin is inclusive, far edges exclusive. Clips before iterating; sparse holes
    /// are left to the caller via `filter`.
    pub fn cells(self, width: u16, height: u16) -> Cells {
        let map_w = i64::from(width);
        let map_h = i64::from(height);
        let x0 = i64::from(self.x);
        let y0 = i64::from(self.y);
        let x1 = x0 + i64::from(self.width);
        let y1 = y0 + i64::from(self.height);

        let clip_x0 = x0.max(0).min(map_w);
        let clip_x1 = x1.max(0).min(map_w);
        let clip_y0 = y0.max(0).min(map_h);
        let clip_y1 = y1.max(0).min(map_h);

        if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
            return Cells {
                x: 0,
                y: 0,
                x_end: 0,
                y_start: 0,
                y_end: 0,
            };
        }

        Cells {
            x: clip_x0 as u16,
            y: clip_y0 as u16,
            x_end: clip_x1 as u16,
            y_start: clip_y0 as u16,
            y_end: clip_y1 as u16,
        }
    }
}
