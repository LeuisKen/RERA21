/// Read-only export values in fixed-point world units, independent of simulation storage.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct PoseSample {
    pub id: u32,
    pub xyz: [i32; 3],
    pub yaw_turn: u16,
    pub eye_height: u16,
}
