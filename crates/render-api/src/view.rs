//! One player's visible entities. Poses are presentation values, never authoritative inputs.
//! Right-handed, +Z up. Yaw zero faces +Y and positive yaw turns toward +X.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityView {
    pub id: u32,
    pub position: [f32; 3],
    pub yaw_radians: f32,
    pub eye_height: f32,
}

/// The producer filters visibility before publishing a view. IDs are unique within a view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldView<'a> {
    pub tick: u32,
    pub entities: &'a [EntityView],
}

pub mod observer;
pub mod pose;
