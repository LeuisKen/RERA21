//! Static lookup into painter order. A compact rectangle is cheaper than
//! hashing the same cells for every projection, pick and elevation sample.

use super::{Cell, HashMap};

pub(super) enum CellIndex {
    Grid {
        origin: (i32, i32),
        width: usize,
        slots: Box<[u32]>,
    },
    Sparse(HashMap<(i32, i32), usize>),
}

impl CellIndex {
    pub(super) fn build(cells: &[Cell]) -> Self {
        let Some(first) = cells.first() else {
            return Self::Sparse(HashMap::new());
        };
        let (mut x, mut y) = (first.rx, first.ry);
        let (mut right, mut bottom) = (x, y);
        for c in cells {
            x = x.min(c.rx);
            y = y.min(c.ry);
            right = right.max(c.rx);
            bottom = bottom.max(c.ry);
        }
        let span = |lo: i32, hi: i32| (lo.abs_diff(hi) as usize).checked_add(1);
        let bounds = span(x, right).and_then(|w| Some((w, w.checked_mul(span(y, bottom)?)?)));
        // Keep the dense allocation within 16 bytes per real
        // tile. Cropped, sparse and outlier coordinates stay safe.
        if let Some((width, len)) = bounds
            && len <= cells.len().saturating_mul(4)
            && cells.len() <= u32::MAX as usize
        {
            let mut slots = vec![u32::MAX; len].into_boxed_slice();
            for (i, cell) in cells.iter().enumerate() {
                slots[cell.ry.abs_diff(y) as usize * width + cell.rx.abs_diff(x) as usize] =
                    i as u32;
            }
            Self::Grid {
                origin: (x, y),
                width,
                slots,
            }
        } else {
            Self::Sparse(
                cells
                    .iter()
                    .enumerate()
                    .map(|(i, c)| ((c.rx, c.ry), i))
                    .collect(),
            )
        }
    }

    #[inline]
    pub(super) fn get(&self, &(x, y): &(i32, i32)) -> Option<usize> {
        match self {
            Self::Grid {
                origin,
                width,
                slots,
            } => {
                let col = x.abs_diff(origin.0) as usize;
                let row = y.abs_diff(origin.1) as usize;
                if col >= *width || y < origin.1 || x < origin.0 {
                    return None;
                }
                let i = *slots.get(row.checked_mul(*width)?.checked_add(col)?)?;
                (i != u32::MAX).then_some(i as usize)
            }
            Self::Sparse(cells) => cells.get(&(x, y)).copied(),
        }
    }
}
