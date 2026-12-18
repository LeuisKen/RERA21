/// Near-plane origin and normalized direction in Z-up presentation space.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct Ray {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
}
