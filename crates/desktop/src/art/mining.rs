//! Directional shovel frames and loaded vehicle appearances.
use super::{Art, Image, KIND_VEHICLE, Library, Palette, Shp, blit_frame_indices};
use crate::canvas::Canvas;

fn gather_frame(yaw: u16, tick: u32, length: usize) -> usize {
    // Sheet begins at 45 degrees. Angles are counter-clockwise in 1/32 degree.
    let step = 45 * 32;
    let group = ((usize::from(yaw) + step / 2) / step + 7) % 8;
    group * length + tick as usize % length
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
        if count < 8 || w.checked_mul(h)?.checked_mul(count)? > 4_194_304 {
            return None;
        }
        let pal = Palette::parse(&lib.read("anim.pal").ok()?).ok()?;
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let f = sheet.frame(i).ok()?;
            let mut rgba = vec![0; w * h * 4];
            blit_frame_indices(&mut rgba, w, h, &f, &pal, None, false);
            frames.push(Image::new(w, h, rgba));
        }
        Some(Self { frames })
    }
}

impl Art {
    pub(crate) fn draw_harvest(&self, c: &mut Canvas, at: (i32, i32), yaw: u16, age: u32) {
        let frames = &self.shovel.frames;
        let length = frames.len() / 8;
        if length == 0 {
            return;
        }
        let image = &frames[gather_frame(yaw, age, length)];
        c.blit(image, at.0 - image.w as i32 / 2, at.1 - image.h as i32 / 2);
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
        assert_eq!(gather_frame(45 * 32, 0, 15), 0);
        assert_eq!(gather_frame(0, 14, 15), 119);
        assert_eq!(gather_frame(0, 15, 15), 105);
        assert_eq!(gather_frame(270 * 32, 3, 15), 78);
        assert_eq!(gather_frame(359 * 32, 0, 15), 105);
    }
}
