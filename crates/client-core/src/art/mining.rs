//! Directional shovel frames and loaded vehicle appearances.
use super::{Art, Image, KIND_VEHICLE, Library, Palette, Shp, blit_frame_indices};
use crate::canvas::Canvas;
use crate::motion::project_leptons;

/// Quantize clockwise from north. Both the sheet and the tool mount use
/// this octant, including the half-way case between two facings.
fn shovel_facing(yaw: u16) -> usize {
    const STEP: usize = 45 * 32;
    let clockwise = 8 * STEP - usize::from(yaw) % (8 * STEP);
    (clockwise + STEP / 2) / STEP % 8
}

fn gather_frame(facing: usize, time: u32, length: usize) -> usize {
    (7 - facing) * length + time as usize % length
}

fn gather_offset((x, y): (i32, i32), facing: usize) -> (i32, i32) {
    // Advance 30 leptons along the hull, truncating the map coordinate
    // before projection. A negative diagonal component therefore rounds down.
    const REACH: i32 = 30;
    const DIAGONAL: i32 = (REACH * REACH / 2).isqrt();
    const AXIS: [i32; 8] = [
        0,
        DIAGONAL,
        REACH,
        DIAGONAL,
        0,
        -DIAGONAL - 1,
        -REACH,
        -DIAGONAL - 1,
    ];
    let (dx, dy) = (AXIS[facing], AXIS[(facing + 6) % 8]);
    let (x, y) = (f64::from(x) * 256.0, f64::from(y) * 256.0);
    let base = project_leptons(x, y, 0.0);
    let tip = project_leptons(x + f64::from(dx), y + f64::from(dy), 0.0);
    (tip.0 - base.0, tip.1 - base.1)
}

#[derive(Default)]
pub(super) struct Shovel {
    frames: Vec<Image>,
}

impl Shovel {
    pub(super) fn load(lib: &Library) -> Option<Self> {
        let data = lib.read("oregath.shp").ok()?;
        let sheet = Shp::parse(&data).ok()?;
        let (w, h) = (sheet.width, sheet.height);
        let count = sheet.frame_count();
        if count < 8 || count % 8 != 0 || w.checked_mul(h)?.checked_mul(count)? > 4_194_304 {
            return None;
        }
        let pal = Palette::parse(&lib.read("anim.pal").ok()?).ok()?;
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let f = sheet.frame(i).ok()?;
            let mut image = Image::new(w, h, Vec::new());
            blit_frame_indices(&mut image, &f, &pal, super::FrameKind::Animation);
            frames.push(image);
        }
        Some(Self { frames })
    }
}

impl Art {
    pub(crate) fn draw_harvest(
        &self,
        c: &mut Canvas,
        at: (i32, i32),
        cell: (i32, i32),
        yaw: u16,
        time: u32,
    ) {
        let frames = &self.shovel.frames;
        let length = frames.len() / 8;
        if length == 0 {
            return;
        }
        let facing = shovel_facing(yaw);
        let image = &frames[gather_frame(facing, time, length)];
        let (dx, dy) = gather_offset(cell, facing);
        c.blit(
            image,
            at.0 + dx - image.w as i32 / 2,
            at.1 + dy - image.h as i32 / 2,
        );
    }

    pub(crate) fn unloading_class(&mut self, lib: &Library, type_id: &str) -> Option<String> {
        let id = self.rules.get(type_id, "UnloadingClass")?.trim().to_owned();
        self.resolve_type(lib, &id, KIND_VEHICLE)?;
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shovel_loops_within_its_own_octant() {
        let frame = |yaw, time| gather_frame(shovel_facing(yaw), time, 15);
        assert_eq!(frame(45 * 32, 0), 0);
        assert_eq!(frame(0, 14), 119);
        assert_eq!(frame(0, 15), 105);
        assert_eq!(frame(270 * 32, 3), 78);
        assert_eq!(frame(359 * 32, 0), 105);
        assert_eq!(frame(720, 0), 105);
        assert_eq!(frame(721, 0), 0);
    }

    #[test]
    fn shovel_projects_the_world_mount_before_rounding() {
        let east = shovel_facing(270 * 32);
        assert_eq!(gather_offset((5, 9), east), (4, 1));
        assert_eq!(gather_offset((9, 5), east), (3, 1));
        assert_eq!(gather_offset((5, 9), shovel_facing(315 * 32)), (6, -1));
        assert_eq!(gather_offset((5, 9), shovel_facing(135 * 32)), (-5, -1));
    }
}
