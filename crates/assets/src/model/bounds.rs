/// Bounds in presentation space, after applying node transforms.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Bounds {
    /// Axis-aligned box from Z-up positions. Empty or non-finite → `None`.
    pub fn from_positions(points: &[[f32; 3]]) -> Option<Self> {
        let mut iter = points.iter();
        let first = *iter.next()?;
        if !first[0].is_finite() || !first[1].is_finite() || !first[2].is_finite() {
            return None;
        }
        let mut min = first;
        let mut max = first;
        for point in iter {
            let p = *point;
            if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                return None;
            }
            for axis in 0..3 {
                if p[axis] < min[axis] {
                    min[axis] = p[axis];
                }
                if p[axis] > max[axis] {
                    max[axis] = p[axis];
                }
            }
        }
        Some(Self { min, max })
    }
}
