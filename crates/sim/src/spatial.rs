//! A stable index for bounded integer grids. Build once per snapshot, then borrow
//! as many query iterators as needed. No stored references into a mutable world.

use alloc::vec;
use alloc::vec::Vec;

const SIDE: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub id: u32,
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialError {
    EmptyGrid,
    TooManyPoints,
    OutOfBounds { id: u32 },
}

pub struct SpatialIndex {
    width: u16,
    height: u16,
    offsets: Vec<u32>,
    points: Vec<Point>,
}

impl SpatialIndex {
    pub fn new(width: u16, height: u16) -> Result<Self, SpatialError> {
        if width == 0 || height == 0 {
            return Err(SpatialError::EmptyGrid);
        }
        let buckets = usize::from(width).div_ceil(SIDE) * usize::from(height).div_ceil(SIDE);
        Ok(Self {
            width,
            height,
            offsets: vec![0; buckets + 1],
            points: Vec::new(),
        })
    }

    /// Stable counting sort in O(points + buckets). Reuse both buffers and
    /// validate before modifying them, so an input error preserves the old view.
    pub fn rebuild(&mut self, points: &[Point]) -> Result<(), SpatialError> {
        u32::try_from(points.len()).map_err(|_| SpatialError::TooManyPoints)?;
        if let Some(p) = points
            .iter()
            .find(|p| p.x >= self.width || p.y >= self.height)
        {
            return Err(SpatialError::OutOfBounds { id: p.id });
        }

        let columns = usize::from(self.width).div_ceil(SIDE);
        let bucket = |p: &Point| usize::from(p.y) / SIDE * columns + usize::from(p.x) / SIDE;
        self.points.resize(points.len(), Point::default());
        self.offsets.fill(0);
        for p in points {
            self.offsets[bucket(p)] += 1;
        }
        // Inclusive prefix sums give exclusive bucket ends and a final sentinel.
        let mut end = 0;
        for count in &mut self.offsets {
            end += *count;
            *count = end;
        }
        // Fill backwards to turn ends into starts without a second cursor table.
        for p in points.iter().rev() {
            let cursor = &mut self.offsets[bucket(p)];
            *cursor -= 1;
            self.points[*cursor as usize] = *p;
        }
        Ok(())
    }

    /// Visit whole buckets overlapping the query square, in row-major bucket
    /// order and original input order within each bucket. May include points
    /// outside the square. A center beyond the grid is allowed.
    pub fn candidates(
        &self,
        x: u16,
        y: u16,
        radius: u16,
    ) -> impl DoubleEndedIterator<Item = &Point> {
        let columns = usize::from(self.width).div_ceil(SIDE);
        let rows = usize::from(self.height).div_ceil(SIDE);
        let span = |center: u16, limit: usize| {
            let start = usize::from(center.saturating_sub(radius)) / SIDE;
            let end = usize::from(center.saturating_add(radius)) / SIDE + 1;
            start.min(limit)..end.min(limit)
        };
        let cols = span(x, columns);
        span(y, rows).flat_map(move |row| {
            let base = row * columns;
            let start = self.offsets[base + cols.start] as usize;
            let end = self.offsets[base + cols.end] as usize;
            &self.points[start..end]
        })
    }

    /// Inclusive circle. Borrowed, lazy filtering supports early exit with
    /// `find` and backwards scans with `rev` without collecting a result list.
    pub fn within_radius(
        &self,
        x: u16,
        y: u16,
        radius: u16,
    ) -> impl DoubleEndedIterator<Item = &Point> {
        let limit = u64::from(radius).pow(2);
        self.candidates(x, y, radius).filter(move |p| {
            let dx = u64::from(p.x.abs_diff(x));
            let dy = u64::from(p.y.abs_diff(y));
            dx * dx + dy * dy <= limit
        })
    }
}
