/// Read-only export values in fixed-point world units, independent of simulation storage.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct PoseSample {
    pub id: u32,
    pub xyz: [i32; 3],
    pub yaw_turn: u16,
    pub eye_height: u16,
}

impl PoseSample {
    /// Convert fixed-point pose to display units. 256 ticks = 1 unit; yaw 65536 = one turn.
    pub fn to_view(self) -> super::EntityView {
        const SCALE: f32 = 256.0;
        let yaw_radians = f32::from(self.yaw_turn) / 65536.0 * core::f32::consts::TAU;
        super::EntityView {
            id: self.id,
            position: [
                self.xyz[0] as f32 / SCALE,
                self.xyz[1] as f32 / SCALE,
                self.xyz[2] as f32 / SCALE,
            ],
            yaw_radians,
            eye_height: f32::from(self.eye_height) / SCALE,
        }
    }
}
