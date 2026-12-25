//! A rotating gun can have either socket, or both. Only the barrel
//! elevates. Its transform also rotates the section normals.
use super::{Ini, Library, clean_name, strip_shape_ext};
use std::cell::Cell;

#[derive(Debug)]
pub(super) struct Gun {
    pub(super) turret: Option<String>,
    pub(super) barrel: Option<String>,
    angle: u8,
    offset: i32,
    // A stationary projection is first sampled when that facing is drawn.
    // Keep the sample across sprite eviction and player colour changes.
    first_pitch: [Cell<Option<i8>>; 32],
}

fn names(stem: &str, override_name: Option<&str>) -> (Option<String>, String) {
    let stem = stem.to_ascii_lowercase();
    // The first four bytes are the model prefix. A barrel replaces the
    // suffix starting at the first eligible TUR marker, including any tail.
    if let Some(n) = stem.get(4..).and_then(|s| s.find("tur")) {
        let barrel = format!("{}barl", &stem[..4 + n]);
        (Some(stem), barrel)
    } else {
        (
            None,
            override_name
                .map(|s| strip_shape_ext(s).to_ascii_lowercase())
                .unwrap_or(stem),
        )
    }
}

pub(in crate::art) fn elevation(angle: u8, age: u32) -> i8 {
    // One revolution is 256 angle units. Interpolate the shortest arc
    // from horizontal at three units per step in 16-bit facing space.
    let delta = i32::from(angle.wrapping_neg() as i8) * 256;
    let duration = delta.unsigned_abs() / (3 * 256);
    let left = duration.saturating_sub(age);
    let current = delta - delta.checked_div(duration as i32).unwrap_or(0) * left as i32;
    // Halfway ties round the facing up before converting it to elevation.
    -((current + 1024).div_euclid(2048) as i8)
}

impl Gun {
    pub(super) fn load(
        lib: &Library,
        rules: &Ini,
        art: &Ini,
        id: &str,
        art_id: &str,
        name: &str,
    ) -> Option<Self> {
        let custom = if super::flag_yes(rules.get(id, "BarrelAnimIsVoxel")) {
            clean_name(rules.get(id, "VoxelBarrelFile"))
        } else {
            None
        };
        let (turret, barrel) = names(name, custom.as_deref());
        let present = |stem: &String| lib.has(&format!("{stem}.vxl"));
        let turret = turret.filter(present);
        let barrel = Some(barrel).filter(present);
        if turret.is_none() && barrel.is_none() {
            return None;
        }
        let angle = rules
            .get(id, "FireAngle")
            .and_then(|v| v.trim().parse::<i32>().ok())
            .unwrap_or(8) as u8;
        let offset = super::super::parse_turret_offset(art.get(art_id, "TurretOffset")) / 8;
        Some(Self {
            turret,
            barrel,
            angle,
            offset,
            first_pitch: Default::default(),
        })
    }

    pub(super) fn sample(&self, yaw: usize, age: u32, recoiling: bool) -> i8 {
        if self.barrel.is_none() {
            return 0;
        }
        let pitch = elevation(self.angle, age);
        if self.turret.is_some() && recoiling {
            return pitch;
        }
        let slot = &self.first_pitch[yaw / 360];
        if let Some(sample) = slot.get() {
            return sample;
        }
        slot.set(Some(pitch));
        pitch
    }

    pub(super) fn transform(&self, pitch: i8, travel: [u32; 2]) -> Transform {
        let paired = self.turret.is_some();
        Transform {
            has_turret: paired,
            pitch,
            offset: if paired { self.offset } else { 0 },
            travel: if paired { travel } else { [0; 2] },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::art) struct Transform {
    has_turret: bool,
    pitch: i8,
    offset: i32,
    travel: [u32; 2],
}

impl Transform {
    pub(in crate::art) fn pitch_rad(self, index: usize) -> f32 {
        if self.has_turret && index == 0 {
            return 0.;
        }
        f32::from(self.pitch) * std::f32::consts::TAU / 32.0
    }

    pub(in crate::art) fn apply(self, index: usize, matrix: &mut [f32; 12]) {
        let barrel = !self.has_turret || index == 1;
        if barrel && self.pitch != 0 {
            let (s, c) = self.pitch_rad(index).sin_cos();
            for col in 0..4 {
                let (x, z) = (matrix[col], matrix[8 + col]);
                matrix[col] = c * x - s * z;
                matrix[8 + col] = s * x + c * z;
            }
        }
        // Elevation pivots around the socket, not the model origin.
        matrix[3] += self.offset as f32 - self.travel[usize::from(barrel)] as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reserved_prefix_and_barrel_only_overrides() {
        assert_eq!(names("ABCTUR", None), (None, "abctur".into()));
        assert_eq!(
            names("abcdTurTail", Some("other")),
            (Some("abcdturtail".into()), "abcdbarl".into())
        );
        assert_eq!(names("Top", Some("Other.VXL")), (None, "other".into()));
    }

    #[test]
    fn entry_turn_and_pitch_rounding() {
        assert_eq!([0, 1, 2].map(|t| elevation(8, t)), [0, 0, 1]);
        assert_eq!(
            [0, 4, 5, 12, 13, 16, 64, 248].map(|v| elevation(v, 100)),
            [0, 0, 1, 1, 2, 2, 8, -1]
        );
    }

    #[test]
    fn paired_model_keeps_socket_and_normal_transforms_separate() {
        let transform = Transform {
            has_turret: true,
            pitch: 8,
            offset: 4,
            travel: [1, 2],
        };
        let base = [1., 0., 0., 3., 0., 1., 0., 4., 0., 0., 1., 0.];
        let mut deck = base;
        let mut gun = base;
        transform.apply(0, &mut deck);
        transform.apply(1, &mut gun);
        assert_eq!([deck[0], deck[3], deck[8], deck[11]], [1., 6., 0., 0.]);
        assert!(gun[0].abs() < 1e-5 && (gun[8] - 1.).abs() < 1e-5);
        assert!((gun[3] - 2.).abs() < 1e-5 && (gun[11] - 3.).abs() < 1e-5);
    }
}
