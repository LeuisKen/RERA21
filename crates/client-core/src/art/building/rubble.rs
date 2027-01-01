//! The former building supplies the anchor and sheet. The theater supplies
//! the ground palette, without owner colors or emissive unit indices.
use super::{
    Art, CachedSprite, Library, ShpAnchor, flag_yes, resolve_art_section, resolve_rules_image,
    resolve_shp,
};
use crate::{art::FrameKind, canvas::Canvas, lighting::Mode, scene::View};
use rera21_assets::pal::Palette;

impl Art {
    fn rubble_sprite(
        &mut self,
        lib: &Library,
        type_id: &str,
        palette: &Palette,
    ) -> Option<CachedSprite> {
        let name = resolve_rules_image(&self.rules, type_id);
        let section = resolve_art_section(&self.art_ini, &name, type_id);
        let ground = |file: &str, body, shadow| {
            Self::raster_indexed(
                lib,
                file,
                body,
                shadow,
                palette,
                ShpAnchor::Building,
                FrameKind::Terrain,
            )
        };
        if let Some(stem) = self.art_ini.get(&section, "Rubble") {
            let theater = flag_yes(self.art_ini.get(&section, "Theater"));
            if let Some(file) = resolve_shp(lib, stem, theater, &self.theater) {
                return ground(&file, 0, 0);
            }
        }
        // The fourth body cel holds the foundation after collapse. Shadow
        // cels in the second half of a short sheet cannot stand in for it.
        const RUIN: usize = 3;
        let plan = self.building_plan(lib, type_id)?;
        if plan.body_frames <= RUIN {
            return None;
        }
        ground(&plan.body_shp, RUIN, plan.body_shadow)
    }

    pub(crate) fn paint_rubble(&mut self, c: &mut Canvas, lib: &Library, view: &View<'_>) {
        let Some(session) = view.session else { return };
        let land = view.land;
        let (left, right, top, bottom) =
            crate::terrain::cell_range_for_view(view.cam, land.max_z(), c.field_size());
        for (x, y, index, id) in session.ground_rubble((left, top), (right, bottom)) {
            if !self.effects.rubble.contains_key(&index) {
                let sprite = self.rubble_sprite(lib, id, &land.ground_palette);
                self.effects.rubble.insert(index, sprite);
            }
            if let Some(Some(sprite)) = self.effects.rubble.get(&index) {
                let (sx, sy) = view.on_canvas(land.world(x, y));
                c.blit_gain(
                    &sprite.image,
                    sx + sprite.ox,
                    sy + sprite.oy,
                    view.light.gain(land, x, y, Mode::Full),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{bib_fixture_lib, raw_shp, test_art_with_palette};
    use crate::canvas::{SHADOW_A, as_pixels};
    use rera21_assets::ini::Ini;

    #[test]
    fn rubble_uses_a_companion_or_the_fourth_body_and_shadow_pair() {
        let clear = [0; 4];
        let body = [1, 0, 0, 0];
        let shadow = [0, 1, 0, 0];
        let companion = [0, 0, 1, 0];
        let (_root, lib) = bib_fixture_lib(&[
            (
                "house.shp",
                &raw_shp(
                    2,
                    2,
                    &[
                        &clear, &clear, &clear, &body, &clear, &clear, &clear, &shadow,
                    ],
                ),
            ),
            (
                "short.shp",
                &raw_shp(2, 2, &[&body, &body, &shadow, &shadow]),
            ),
            ("ruins.shp", &raw_shp(2, 2, &[&companion])),
        ]);
        let rules = Ini::parse(b"[LOT]\nImage=HOUSE\n[BLOCK]\nImage=SHORT\n").unwrap();
        let art = Ini::parse(b"[HOUSE]\nShadow=yes\n[SHORT]\nShadow=yes\n[HALL]\nRubble=RUINS\n")
            .unwrap();
        let mut art = test_art_with_palette(rules, art);
        let mut colors = [0; 768];
        colors[5] = 63;
        let palette = super::Palette::parse(&colors).unwrap();
        let sprite = art.rubble_sprite(&lib, "LOT", &palette).unwrap();
        let pixels = as_pixels(&sprite.image.pixels);
        assert_eq!(pixels[0], palette.rgba(1, None));
        assert_eq!(pixels[1][3], SHADOW_A);
        assert!(art.rubble_sprite(&lib, "BLOCK", &palette).is_none());
        let other = art.rubble_sprite(&lib, "HALL", &palette).unwrap();
        assert_eq!(as_pixels(&other.image.pixels)[2][3], 255);
    }
}
