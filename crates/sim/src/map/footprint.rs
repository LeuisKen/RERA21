//! Building / object footprints: clipped cell iterators and impassable-row masks.
//! Column-major cell walk matches placement / occupation paint order.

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

    /// Impassable footprint for path blockers (baseline building `isBlockerObject`).
    ///
    /// `impassable_cols` is the number of western columns that block (`numberImpassableRows`
    /// / foundation width, or factory width−apron). Infantry typically uses full width.
    /// Returns a rect clipped to those columns (height unchanged). Zero cols → empty.
    pub fn impassable(self, impassable_cols: u16) -> Rect {
        let w = self.width.min(impassable_cols);
        Rect {
            x: self.x,
            y: self.y,
            width: w,
            height: self.height,
        }
    }

    /// Whether `(px, py)` lies in the impassable blocker rect (inclusive origin,
    /// exclusive far edge after shrinking by one cell on each axis when extent > 0,
    /// matching baseline `rectContainsPoint` with `width-1` / `height-1`).
    pub fn blocks_point(self, impassable_cols: u16, px: i32, py: i32) -> bool {
        let block = self.impassable(impassable_cols);
        if block.width == 0 || block.height == 0 {
            return false;
        }
        let x1 = block
            .x
            .saturating_add(i32::from(block.width.saturating_sub(1)));
        let y1 = block
            .y
            .saturating_add(i32::from(block.height.saturating_sub(1)));
        px >= block.x && py >= block.y && px <= x1 && py <= y1
    }
}

#[cfg(test)]
mod tests {
    use super::Rect;

    #[test]
    fn impassable_cols_and_point_block() {
        let r = Rect {
            x: 2,
            y: 3,
            width: 4,
            height: 3,
        };
        let west = r.impassable(2);
        assert_eq!(
            west,
            Rect {
                x: 2,
                y: 3,
                width: 2,
                height: 3
            }
        );
        // width-1 / height-1 inclusive far edge.
        assert!(r.blocks_point(2, 2, 3));
        assert!(r.blocks_point(2, 3, 5));
        assert!(!r.blocks_point(2, 4, 3));
        assert!(!r.blocks_point(0, 2, 3));
    }
}
