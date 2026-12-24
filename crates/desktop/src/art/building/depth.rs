//! Project the shared building depth relief onto a *cached* SHP composite.
//! The sprite is centred over the first cell. The relief is tied to the
//! opposite foundation corner and follows the art's independent displacement.

use super::{BUILDING_TOP_DY, CachedSprite, bounded_i32, section_get};
use crate::library::{Library, ProfileId};
use rera21_assets::shp::{Frame, Shp};

/// Buildings and scenery share a single relief format. Prefer the active
/// profile's sheet and decode the alternative only if needed.
pub(crate) fn load_relief(lib: &Library) -> Option<Frame> {
    read_relief(lib, lib.profile())
}

pub(super) fn read_relief(lib: &Library, profile: ProfileId) -> Option<Frame> {
    let sheets = match profile {
        ProfileId::Ra2 => ["buildngz.shp", "buildngz.sha"],
        ProfileId::Yuri => ["buildngz.sha", "buildngz.shp"],
    };
    sheets.into_iter().find_map(|name| {
        let bytes = lib.read(name).ok()?;
        let frame = Shp::parse(&bytes).ok()?.frame(0).ok()?;
        (frame.width != 0 && frame.height != 0).then_some(frame)
    })
}

#[derive(Debug, Default)]
pub(crate) struct Profile {
    foundation: (i32, i32),
    shift: (i32, i32),
    adjust: i32,
}

impl Profile {
    pub(crate) fn read(section: Option<&[(String, String)]>, foundation: (i32, i32)) -> Self {
        let shift = section_get(section, "ZShapePointMove")
            .and_then(|s| s.split_once(','))
            .map(|(x, y)| (bounded_i32(Some(x), 0), bounded_i32(Some(y), 0)))
            .unwrap_or_default();
        let adjust = bounded_i32(section_get(section, "NormalZAdjust"), 0);
        Self {
            foundation,
            shift,
            adjust,
        }
    }

    fn offset(&self, frame: &Frame, building_up: bool) -> (i32, i32) {
        // Coordinates in the shared sheet, measured from its top-left corner.
        const ORIGIN: (i32, i32) = (198, 446);
        let (w, h) = self.foundation;
        let (x, y) = if building_up { (0, 0) } else { self.shift };
        (
            ORIGIN.0 + frame.x + x - (w - h) * 30,
            ORIGIN.1 + frame.y + y - (w + h - 2) * 15 + BUILDING_TOP_DY,
        )
    }

    pub(super) fn bake(&self, sprite: &mut CachedSprite, sheet: Option<&Frame>, building_up: bool) {
        self.bake_image(
            &mut sprite.image,
            (sprite.ox, sprite.oy),
            sheet,
            building_up,
        );
        sprite.bytes = sprite.image.storage_bytes();
    }

    pub(crate) fn bake_image(
        &self,
        image: &mut crate::canvas::Image,
        (ox, oy): (i32, i32),
        sheet: Option<&Frame>,
        building_up: bool,
    ) {
        let Some(bottom) = image.shp_bottom else {
            return;
        };
        // The shared template supports up to seven columns. Larger footprints
        // and sets without the sheet use the ordinary upright SHP gradient.
        let Some(frame) = sheet.filter(|_| self.foundation.0 < 8) else {
            image.cache_relief(self.adjust, Some(bottom), |_, y| (y - bottom).div_euclid(3));
            return;
        };
        let (dx, dy) = self.offset(frame, building_up);
        let left = dx + ox;
        let top = dy + oy;
        // Seed at the last row of the body crop with the common two-row
        // foreground bias. Neither sheet padding nor shadow bounds affect it.
        let seed = -(bottom - 1) - crate::art::SHP_BODY_BIAS;
        image.cache_relief(self.adjust, None, |x, y| {
            seed - sample(frame, left + x, top + y)
        });
    }
}

fn sample(frame: &Frame, x: i32, y: i32) -> i32 {
    if x as usize >= frame.width || y as usize >= frame.height {
        return 0;
    }
    let value = frame.pixels[y as usize * frame.width + x as usize];
    // These are signed relief samples, not colour indices. Zero stays neutral.
    if value == 0 {
        0
    } else {
        i32::from(value.wrapping_sub(65) as i8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{Image, depth::Walls};
    use std::borrow::Cow;

    #[test]
    fn relief_samples_are_signed_and_zero_is_neutral() {
        let frame = Frame {
            x: 0,
            y: 0,
            width: 5,
            height: 1,
            pixels: vec![0, 64, 65, 68, 255],
        };
        assert_eq!(
            [-1, 0, 1, 2, 3, 4, 5].map(|x| sample(&frame, x, 0)),
            [0, 0, -1, 0, 3, -66, 0]
        );
    }

    #[test]
    fn apron_relief_leaves_both_exit_flanks_visible_but_hides_units_inside() {
        let profile = Profile::read(None, (3, 2));
        let mut sheet = Frame {
            x: 0,
            y: 0,
            width: 396,
            height: 477,
            pixels: vec![65; 396 * 477],
        };
        // Two synthetic setbacks on the left and right of the front edge.
        // A neutral surface at the same position must still occlude a unit.
        let flanks = [(-45, 30, 43), (-15, 45, 58), (75, 45, 58)];
        for (x, _, value) in flanks {
            let center = (profile.offset(&sheet, false).0 + x) as usize;
            for row in sheet.pixels.chunks_exact_mut(sheet.width) {
                row[center - 4..=center + 4].fill(value);
            }
        }
        let mut building = Image::new(170, 110, vec![255; 170 * 110 * 4]);
        building.shp_bottom = Some(104);
        let mut soldier = Image::new(9, 26, vec![255; 9 * 26 * 4]);
        soldier.shp_bottom = Some(26);
        for relief in [Some(&sheet), None] {
            profile.bake_image(&mut building, (-70, -50), relief, false);
            for (lift, scroll) in [(0, 0), (15, 7), (45, -13)] {
                let top = 100 - lift - scroll;
                let mut walls = Walls::default();
                walls.register(&building, (100 - 70, top - 50), lift);
                for (x, y, _) in flanks {
                    for dy in [0, -25] {
                        let foot = top + y + dy;
                        let mut shown = Cow::Borrowed(&soldier);
                        walls.clip(&mut shown, (100 + x - 4, foot - 20), foot, scroll, || lift);
                        let alpha = if dy == 0 && relief.is_some() { 255 } else { 0 };
                        assert!(shown.pixels.chunks_exact(4).all(|p| p[3] == alpha));
                    }
                }
            }
        }
    }

    #[test]
    fn foundation_shift_and_body_crop_determine_occlusion() {
        let entries = [
            ("ZShapePointMove".into(), "30,15".into()),
            ("NormalZAdjust".into(), "2".into()),
        ];
        let profile = Profile::read(Some(&entries), (3, 2));
        let mut frame = Frame {
            x: 0,
            y: 0,
            width: 396,
            height: 477,
            pixels: vec![0; 396 * 477],
        };
        assert_eq!(profile.offset(&frame, false), (198, 431));
        assert_eq!(profile.offset(&frame, true), (168, 416));
        let mut building = CachedSprite {
            image: Image::new(2, 6, vec![255; 48]),
            ox: 0,
            oy: -2,
            bytes: 0,
        };
        building.image.shp_bottom = Some(3);
        frame.pixels[431 * 396 + 198] = 76;
        frame.pixels[431 * 396 + 199] = 60;
        profile.bake(&mut building, Some(&frame), false);
        assert_eq!(building.bytes, building.image.storage_bytes());
        let mut walls = Walls::default();
        walls.register(&building.image, (40, 38), 0);
        let mut tank = Image::new(2, 1, vec![255; 8]);
        tank.model_bottom = Some(3);
        let mut shown = Cow::Borrowed(&tank);
        walls.clip(&mut shown, (40, 40), 40, 0, || 0);
        assert_eq!((shown.pixels[3], shown.pixels[7]), (0, 255));
    }
}
