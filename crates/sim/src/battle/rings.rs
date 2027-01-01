//! Square and cell-spread enumeration for bounded placement and area effects.
//! Square rings clip to the map. Disk offsets include off-map samples.

/// Disk rows grouped by max(|x|, |y|) + min(|x|, |y|)/2.
/// Exclude the preceding disk from each row. The first northern row
/// runs east to west. Both placement and blast resolution observe this order.
pub(super) fn spread_offsets(radius: i32) -> impl Iterator<Item = (i32, i32)> {
    core::iter::once((0, 0)).chain((1..=radius).flat_map(|r| {
        (-r..=r).flat_map(move |y| {
            let edge = |n: i32| (n - y.abs() / 2).min(2 * (n - y.abs()) + 1);
            let outer = edge(r);
            let inner = edge(r - 1);
            let left_end = if inner < 0 { outer + 1 } else { -inner };
            let right_start = if inner < 0 { outer + 1 } else { inner + 1 };
            (-outer..left_end)
                .chain(right_start..=outer)
                .map(move |x| (if r == 1 && y == -1 { -x } else { x }, y))
        })
    }))
}

/// Mission transfers use the common disk, then the beginning of a larger
/// perimeter. The fringe sweeps columns in alternating hemispheres, starting
/// with the two poles. Its caps are seven cells wide.
pub(super) fn house_offsets() -> impl Iterator<Item = (i32, i32)> {
    const SITES: usize = 351;
    const INNER: i32 = 10;
    const EXTENT: i32 = INNER + 1;
    const DIAGONAL: i32 = 2 * EXTENT / 3;
    let cap = (1..=DIAGONAL).map(|x| (x, if x <= 3 { EXTENT } else { EXTENT - x / 2 }));
    let sides = (1..=DIAGONAL).rev().map(|y| (EXTENT - y / 2, y));
    let fringe = cap
        .chain(sides)
        .flat_map(|(x, y)| [(-x, y), (x, y), (-x, -y), (x, -y)]);
    spread_offsets(INNER)
        .chain([(0, EXTENT), (0, -EXTENT)])
        .chain(fringe)
        .take(SITES)
}

/// Lazy Chebyshev rings around `(x, y)` clipped to `[0, width) × [0, height)`.
///
/// Radius runs `0..=max(width, height) + 2`. Within each ring, offsets are
/// enumerated with `dy` ascending then `dx` ascending: full top/bottom rows,
/// middle rows only the left/right ends.
#[derive(Clone)]
pub(super) struct Rings {
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
    max_r: i32,
    r: i32,
    dy: i32,
    dx: i32,
    done: bool,
}

impl Rings {
    pub(super) fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        let width = width.max(0);
        let height = height.max(0);
        let max_r = width.max(height).saturating_add(2);
        Self {
            origin_x: x,
            origin_y: y,
            width,
            height,
            max_r,
            r: 0,
            dy: 0,
            dx: 0,
            done: width == 0 || height == 0,
        }
    }

    #[inline]
    fn in_bounds(&self, cx: i32, cy: i32) -> bool {
        cx >= 0 && cy >= 0 && cx < self.width && cy < self.height
    }

    /// Advance `(dx, dy, r)` to the next perimeter sample (may be out of map).
    fn advance(&mut self) {
        if self.r == 0 {
            self.r = 1;
            if self.r > self.max_r {
                self.done = true;
                return;
            }
            self.dy = -1;
            self.dx = -1;
            return;
        }

        let r = self.r;
        if self.dy == -r || self.dy == r {
            // Full horizontal edge.
            if self.dx < r {
                self.dx += 1;
                return;
            }
            if self.dy < r {
                self.dy += 1;
                self.dx = -r;
                return;
            }
            // Finished ring `r`.
            self.r = r.saturating_add(1);
            if self.r > self.max_r {
                self.done = true;
            } else {
                self.dy = -self.r;
                self.dx = -self.r;
            }
            return;
        }

        // Middle row: only the two ends, left then right.
        if self.dx == -r {
            self.dx = r;
            return;
        }
        self.dy += 1;
        self.dx = -r;
    }
}

impl Iterator for Rings {
    type Item = (i32, i32);

    fn next(&mut self) -> Option<(i32, i32)> {
        while !self.done {
            let dx = self.dx;
            let dy = self.dy;
            self.advance();
            let cx = self.origin_x.saturating_add(dx);
            let cy = self.origin_y.saturating_add(dy);
            if self.in_bounds(cx, cy) {
                return Some((cx, cy));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Rings;
    use alloc::collections::BTreeSet;
    use alloc::vec::Vec;

    #[test]
    fn house_fringe_starts_at_the_poles_and_finishes_on_a_side() {
        let sites = super::house_offsets().collect::<Vec<_>>();
        assert_eq!(sites.len(), 351);
        assert_eq!(
            &sites[309..315],
            &[(0, 11), (0, -11), (-1, 11), (1, 11), (-1, -11), (1, -11)]
        );
        assert_eq!(sites.last(), Some(&(9, -5)));
        assert_eq!(
            sites.iter().copied().collect::<BTreeSet<_>>().len(),
            sites.len()
        );
    }

    /// Legacy triple loop (including interior skips) for order oracle.
    fn legacy(x: i32, y: i32, width: i32, height: i32) -> Vec<(i32, i32)> {
        let width = width.max(0);
        let height = height.max(0);
        let mut out = Vec::new();
        if width == 0 || height == 0 {
            return out;
        }
        let max_r = width.max(height).saturating_add(2);
        for r in 0..=max_r {
            for dy in -r..=r {
                for dx in -r..=r {
                    if r > 0 && dx.abs() != r && dy.abs() != r {
                        continue;
                    }
                    let cx = x.saturating_add(dx);
                    let cy = y.saturating_add(dy);
                    if cx >= 0 && cy >= 0 && cx < width && cy < height {
                        out.push((cx, cy));
                    }
                }
            }
        }
        out
    }

    fn collected(x: i32, y: i32, width: i32, height: i32) -> Vec<(i32, i32)> {
        Rings::new(x, y, width, height).collect()
    }

    fn assert_matches(x: i32, y: i32, width: i32, height: i32) {
        let got = collected(x, y, width, height);
        let want = legacy(x, y, width, height);
        assert_eq!(got, want, "origin=({x},{y}) size={width}x{height}");
        let mut seen = BTreeSet::new();
        for cell in &got {
            assert!(seen.insert(*cell), "duplicate {cell:?} on {width}x{height}");
        }
    }

    #[test]
    fn center_small_square_matches_legacy() {
        assert_matches(1, 1, 3, 3);
        assert_matches(2, 2, 5, 5);
    }

    #[test]
    fn edge_and_corner_origins() {
        assert_matches(0, 0, 4, 4);
        assert_matches(3, 0, 4, 4);
        assert_matches(0, 3, 4, 4);
        assert_matches(3, 3, 4, 4);
        assert_matches(2, 0, 5, 3);
    }

    #[test]
    fn origin_outside_map() {
        assert_matches(-1, -1, 3, 3);
        assert_matches(10, 10, 3, 3);
        assert_matches(-2, 1, 4, 2);
        assert_matches(1, -5, 2, 4);
    }

    #[test]
    fn extreme_origins_saturate_without_panic() {
        assert_matches(i32::MIN, i32::MIN, 2, 2);
        assert_matches(i32::MAX, i32::MAX, 2, 2);
        assert_matches(i32::MIN, 0, 3, 1);
        assert_matches(0, i32::MAX, 1, 3);
    }

    #[test]
    fn non_square_maps() {
        assert_matches(0, 0, 2, 5);
        assert_matches(1, 2, 5, 2);
        assert_matches(3, 0, 7, 3);
        assert_matches(0, 4, 3, 8);
    }

    #[test]
    fn empty_and_degenerate_yield_nothing() {
        assert!(collected(0, 0, 0, 0).is_empty());
        assert!(collected(0, 0, 0, 5).is_empty());
        assert!(collected(0, 0, 5, 0).is_empty());
        assert!(collected(0, 0, -3, 4).is_empty());
    }

    #[test]
    fn covers_every_cell_exactly_once_when_origin_inside() {
        for &(w, h) in &[(1, 1), (2, 3), (4, 4), (3, 6)] {
            let cells = collected(0, 0, w, h);
            assert_eq!(cells.len(), (w * h) as usize);
            let set: BTreeSet<_> = cells.into_iter().collect();
            assert_eq!(set.len(), (w * h) as usize);
        }
    }

    #[test]
    fn ring1_order_dy_then_dx() {
        // Origin (1,1) on 3x3: r=0 then the eight neighbors in legacy order.
        let cells = collected(1, 1, 3, 3);
        assert_eq!(
            &cells[..9],
            &[
                (1, 1),
                (0, 0),
                (1, 0),
                (2, 0),
                (0, 1),
                (2, 1),
                (0, 2),
                (1, 2),
                (2, 2),
            ]
        );
    }
}
