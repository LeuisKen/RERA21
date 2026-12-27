//! The shadow of a voxel hull on the ground.

use super::incline::Rotation;
use super::{
    Frag, HALF_H, HALF_W, HEIGHT, Ini, SHADOW_A, Section, UNIT_SCALE, VxlPart, coverage_from_step,
    flag_yes, flight, in_type_list, mul_mat_point, section_matrix, section_step,
};

#[cfg(test)]
mod tests;

/// The light comes from the left. It moves a shadow of any size by this many
/// pixels.
const LIGHT_SHIFT: f32 = 3.0;

/// One section of the hull in its first animation frame, pressed on the lower
/// face of its box. That face can lie below the footpoint, as in an airship
/// that is modelled around its centre. Other sections, such as rotors, and
/// mounted parts cast no shadow.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct HullShadow {
    pub(super) section: usize,
    /// Considered aircraft cast a shadow of half their size at every height,
    /// also while they stand on the ground.
    pub(super) half_size: bool,
}

impl HullShadow {
    /// `id` is the type in the rules, `art_name` its section in the art file.
    pub(super) fn read(rules: &Ini, art: &Ini, id: &str, art_name: &str) -> Option<Self> {
        if flag_yes(rules.get(id, "NoShadow")) {
            return None;
        }
        Some(Self {
            section: flight::shadow_index(art, art_name)?,
            half_size: considered_aircraft(rules, id),
        })
    }

    pub(super) fn scale(self) -> f32 {
        if self.half_size { 0.5 } else { 1.0 }
    }

    /// Append the voxels of `section`. `ground` tilts the shadow with the
    /// surface under the hull. Without it the surface is level.
    pub(super) fn project(
        self,
        hull: &VxlPart,
        section: &Section,
        (cos, sin): (f32, f32),
        ground: Option<Rotation>,
        out: &mut Vec<Frag>,
    ) {
        let mat = section_matrix(hull, section, self.section, 0);
        let step = section_step(section);
        let size = step.map(|s| s * self.scale());
        let (hx, hy) = match ground {
            Some(plane) => plane.coverage(size, cos, sin),
            None => coverage_from_step(size, cos, sin),
        };
        let hy = hy.min(hx);
        let scale = UNIT_SCALE * self.scale();
        out.extend(section.voxels.iter().filter(|v| v.color != 0).map(|v| {
            let [x, y, z] = mul_mat_point(
                &mat,
                section.min[0] + (f32::from(v.x) + 0.5) * step[0],
                section.min[1] + (f32::from(v.y) + 0.5) * step[1],
                section.min[2],
            );
            let flat = [
                (x * cos + y * sin) * scale,
                (x * sin - y * cos) * scale,
                z * scale,
            ];
            let [x, y, z] = ground.map_or(flat, |plane| plane.apply(flat));
            Frag {
                normal: 0,
                sx: HALF_W * (x - y) + LIGHT_SHIFT,
                sy: HALF_H * (x + y) - HEIGHT * z,
                z: x + y + 2.0 * z - 1_000.0,
                r: 0,
                g: 0,
                b: 0,
                a: SHADOW_A,
                hx,
                hy,
            }
        }));
    }
}

/// Aircraft types are considered aircraft unless their section says no.
/// Vehicles and infantry have to say yes.
pub(crate) fn considered_aircraft(rules: &Ini, id: &str) -> bool {
    match rules.get(id, "ConsideredAircraft") {
        Some(value) => flag_yes(Some(value)),
        None => in_type_list(rules, "AircraftTypes", id),
    }
}
