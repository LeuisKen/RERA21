use glam::{Mat4, Vec3, Vec4};

/// Near-plane origin and normalized direction in Z-up presentation space.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct Ray {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
}

impl Ray {
    /// Unproject a normalized device coordinate through a column-major
    /// view-projection matrix using wgpu clip depth 0 (near) and 1 (far).
    pub fn unproject(columns: [[f32; 4]; 4], ndc: [f32; 2]) -> Option<Self> {
        if !ndc.iter().all(|v| v.is_finite()) {
            return None;
        }
        if !(-1.0..=1.0).contains(&ndc[0]) || !(-1.0..=1.0).contains(&ndc[1]) {
            return None;
        }
        if !columns.iter().flatten().copied().all(f32::is_finite) {
            return None;
        }

        let matrix = Mat4::from_cols_array_2d(&columns);
        let det = matrix.determinant();
        if !det.is_finite() || det == 0.0 {
            return None;
        }
        let inverse = matrix.inverse();
        if !inverse.to_cols_array().iter().copied().all(f32::is_finite) {
            return None;
        }

        let origin = unproject_depth(inverse, ndc, 0.0)?;
        let far = unproject_depth(inverse, ndc, 1.0)?;
        let delta = Vec3::from(far) - Vec3::from(origin);
        let length = delta.length();
        if !length.is_finite() || length == 0.0 {
            return None;
        }
        let direction = (delta / length).to_array();
        if !direction.iter().copied().all(f32::is_finite) {
            return None;
        }
        Some(Self { origin, direction })
    }
}

fn unproject_depth(inverse: Mat4, ndc: [f32; 2], depth: f32) -> Option<[f32; 3]> {
    let clip = Vec4::new(ndc[0], ndc[1], depth, 1.0);
    let world = inverse * clip;
    if !world.w.is_finite() || world.w == 0.0 {
        return None;
    }
    let point = (world.truncate() / world.w).to_array();
    if !point.iter().copied().all(f32::is_finite) {
        return None;
    }
    Some(point)
}
