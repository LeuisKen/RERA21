//! Theater smudges are ground art, below decorations, buildings and the shroud.
use super::{Art, Canvas, Cel, Library, Shp, Terrain};
use crate::lighting::{FrameLight, Mode};
use rera21_match::battle::BattleSession;

impl Art {
    fn smudge_cel(&self, lib: &Library, land: &Terrain, kind: u16) -> Option<Cel> {
        let name = self
            .rules
            .section("SmudgeTypes")?
            .get(usize::from(kind.checked_sub(1)?))?
            .1
            .trim();
        let stem = self.art_ini.get(name, "Image").unwrap_or(name).trim();
        let theater = super::flag_yes(self.art_ini.get(name, "Theater"));
        let file = super::resolve_shp(lib, stem, theater, &self.theater)?;
        let data = lib.read(&file).ok()?;
        let shp = Shp::parse(&data).ok()?;
        let f = shp.frame(0).ok()?;
        let pixels = f
            .pixels
            .into_iter()
            .flat_map(|i| land.ground_palette.rgba(i, None))
            .collect();
        Some(Cel {
            dx: f.x - shp.width as i32 / 2,
            dy: f.y - shp.height as i32 / 2,
            image: crate::canvas::Image::new(f.width, f.height, pixels),
        })
    }

    pub(crate) fn paint_ground_marks(
        &mut self,
        c: &mut Canvas,
        lib: &Library,
        land: &Terrain,
        cam: (i32, i32),
        session: &BattleSession,
    ) {
        let light = FrameLight::new(Some(session));
        for m in session.ground_marks() {
            let (x, y) = (i32::from(m.x), i32::from(m.y));
            let (wx, wy) = land.world(x, y);
            let sx = 556 + wx - cam.0;
            // The anchor is the north vertex of the first cell. The SHP
            // already contains the offset for the rest of the foundation.
            let sy = 480 + wy - cam.1 - crate::art::HALF_H as i32;
            let pad = 60 * i32::from(m.width.max(m.height));
            if sx < -pad || sx >= 1112 + pad || sy < -pad || sy >= 960 + pad {
                continue;
            }
            if !self.effects.smudges.contains_key(&m.kind) {
                let cel = self.smudge_cel(lib, land, m.kind);
                self.effects.smudges.insert(m.kind, cel);
            }
            if let Some(Some(cel)) = self.effects.smudges.get(&m.kind) {
                c.blit_gain(
                    &cel.image,
                    sx + cel.dx,
                    sy + cel.dy,
                    light.gain(land, x, y, Mode::Full),
                );
            }
        }
    }
}
