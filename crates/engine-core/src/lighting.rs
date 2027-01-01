//! Frame-local light sampler. Material selection is separate from the cached artwork.

use crate::terrain::Terrain;
use rera21_match::battle::{BattleSession, LocalLight, RadiationField, SceneLight, UnitDto};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    None,
    Ambient,
    Full,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct FrameLight<'a> {
    state: Option<SceneLight>,
    session: Option<&'a BattleSession>,
    field: Option<(&'a RadiationField, u64)>,
    lamps: Option<&'a crate::decor::CellLights>,
}

impl<'a> FrameLight<'a> {
    #[cfg(test)]
    pub(crate) fn test_ambient(ambient: i32) -> Self {
        Self {
            state: Some(SceneLight {
                ambient,
                ground: 0,
                level: 8,
                tint: [1000; 3],
                force_tint: false,
                extra_vehicle: 0,
                extra_air: 0,
                extra_infantry: 0,
            }),
            ..Self::default()
        }
    }

    pub(crate) fn new(session: Option<&'a BattleSession>) -> Self {
        let state = session.map(BattleSession::scene_light);
        let field = session.and_then(BattleSession::radiation_field);
        Self {
            state,
            session,
            field,
            lamps: None,
        }
    }

    pub(crate) fn with_lamps(mut self, lamps: &'a crate::decor::CellLights) -> Self {
        self.lamps = Some(lamps);
        self
    }

    pub(crate) fn key(&self) -> (Option<SceneLight>, u64, u64) {
        (
            self.state,
            self.field.map_or(0, |(_, revision)| revision),
            self.lamps.map_or(0, |g| g.revision()),
        )
    }

    fn local(&self, x: i32, y: i32) -> Option<LocalLight> {
        let mut light = self.lamps.and_then(|grid| grid.at(x, y));
        if let Some(rad) = self.field.and_then(|(field, _)| field.at(x, y)) {
            let sum = light.get_or_insert_with(LocalLight::default);
            sum.power = sum.power.saturating_add(rad.power);
            for (channel, value) in sum.tint.iter_mut().zip(rad.tint) {
                *channel = channel.saturating_add(value);
            }
        }
        light
    }

    pub(crate) fn gain(&self, land: &Terrain, x: i32, y: i32, mode: Mode) -> [u32; 3] {
        self.at(x, y, land.z_at(x, y), mode, 0)
    }

    pub(crate) fn at(&self, x: i32, y: i32, z: u8, mode: Mode, extra: i32) -> [u32; 3] {
        let Some(base) = self.state else {
            return [4096; 3];
        };
        if mode == Mode::None {
            return [4096; 3];
        }
        diffuse(base, z, mode, extra, self.local(x, y))
    }

    /// The world animation palette has 53 brightness rows. It samples the
    /// surface light level without inheriting the ground palette's RGB tint.
    pub(crate) fn animation_gain(&self, (x, y, z): (i32, i32, u8)) -> u32 {
        let Some(s) = self.state else { return 4096 };
        let field = self.local(x, y).map_or(0, |lamp| lamp.power);
        let level = s
            .ambient
            .saturating_sub(s.ground)
            .saturating_add(s.level.saturating_mul(i32::from(z)))
            .saturating_add(field);
        palette_gain(level)
    }

    pub(crate) fn body(&self, land: &Terrain, unit: &UnitDto, flash: u8) -> BodyLight {
        self.body_in_shade(land, unit, flash, false)
    }

    pub(crate) fn body_in_shade(
        &self,
        land: &Terrain,
        unit: &UnitDto,
        flash: u8,
        shade: bool,
    ) -> BodyLight {
        let Some(s) = self.state else {
            return [4096 + u32::from(flash) * 16; 3].into();
        };
        let extra = match unit.kind {
            0 => s.extra_infantry,
            1 if unit.sortie => s.extra_air,
            1 => s.extra_vehicle,
            _ => 0,
        };
        let deck = self
            .session
            .map_or(0, |s| s.deck_elevation(unit.id, unit.x, unit.y));
        let z = land.z_at(unit.x, unit.y).saturating_add(deck);
        self.sample_body(
            s,
            (unit.x, unit.y, z),
            extra.saturating_sub(if shade { 500 } else { 0 }),
            flash,
        )
    }

    /// The actor can leave the live unit list before its last airborne frame.
    pub(crate) fn falling_vehicle(&self, cell: (i32, i32, u8), aircraft: bool) -> BodyLight {
        let Some(s) = self.state else {
            return [4096; 3].into();
        };
        self.sample_body(
            s,
            cell,
            if aircraft {
                s.extra_air
            } else {
                s.extra_vehicle
            },
            0,
        )
    }

    pub(crate) fn falling_infantry(&self, cell: (i32, i32, u8)) -> BodyLight {
        let Some(s) = self.state else {
            return [4096; 3].into();
        };
        self.sample_body(s, cell, s.extra_infantry, 0)
    }

    fn sample_body(
        &self,
        s: SceneLight,
        (x, y, z): (i32, i32, u8),
        extra: i32,
        flash: u8,
    ) -> BodyLight {
        let dose = self
            .local(x, y)
            .map_or(0.0, |lamp| lamp.power as f32 * 0.001);
        BodyLight::sample(s, z, extra, dose, flash)
    }
}

/// Sprite and voxel coefficients are calculated once per object, outside the pixel loop.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct BodyLight {
    pub(crate) sprite: [u32; 3],
    pub(crate) designation: Option<[u8; 3]>,
    /// Only unit palettes have an independently lit band at 240..=254.
    pub(crate) emissive: Option<u32>,
    indirect: [i32; 3],
    direct: [i32; 3],
}

impl From<[u32; 3]> for BodyLight {
    fn from(sprite: [u32; 3]) -> Self {
        let direct = sprite.map(|v| v.min(65535) as i32);
        Self {
            designation: None,
            sprite,
            emissive: None,
            direct,
            indirect: direct.map(|v| (v * 4 + 2) / 5),
        }
    }
}

impl BodyLight {
    fn sample(s: SceneLight, z: u8, extra: i32, dose: f32, flash: u8) -> Self {
        let ambient = (s.ambient as f32 - s.ground as f32) * 0.001;
        let local = s.level as f32 * f32::from(z) * 0.001 + dose;
        let extra = extra as f32 * 0.001;
        let highlight = f32::from(flash) / 256.0;
        let tint = if s.force_tint {
            s.tint.map(|v| v as f32 * 0.001)
        } else {
            [1.0; 3]
        };
        // Unit palettes select one brightness row before applying the map tint.
        // Truncate the Q16 tint at its upper boundary, then use Q12 per pixel.
        let level = ((ambient + local + extra) * (1.0 + highlight) * 1000.0).round() as i32;
        let row = palette_row(level);
        let channels = if s.force_tint { s.tint } else { [1000; 3] };
        let sprite = channels.map(|v| {
            let base = (i64::from(v) * 65536 - 1).max(0) / 1000;
            (base * i64::from(row) / (26 * 16)).min(65535) as u32
        });
        // Ambient sky and directional light have different weights. Tile and
        // highlight irradiance feed both terms independently, before clipping.
        let additional = local + extra + 2.0 * highlight * ambient;
        let coeff = |weight: f32| {
            tint.map(|t| {
                ((t * ambient * weight + additional) * 4096.0)
                    .round()
                    .clamp(-65535.0, 65535.0) as i32
            })
        };
        Self {
            designation: None,
            sprite,
            emissive: Some((row * 4096 / 6).min(4096)),
            indirect: coeff(0.8),
            direct: coeff(1.0),
        }
    }

    pub(crate) fn modulate(&mut self, intensity: u16) {
        let scale = i32::from(intensity);
        let scaled = |v: i32| ((v * scale) >> 8).min(8192);
        self.sprite = self.sprite.map(|v| scaled(v as i32) as u32);
        self.emissive = self.emissive.map(|v| scaled(v as i32) as u32);
        self.indirect = self.indirect.map(scaled);
        self.direct = self.direct.map(scaled);
    }

    #[inline]
    pub(crate) fn voxel(&self, normal: u8) -> [u32; 3] {
        // Codes 1..=253 carry the clamped cosine of the light direction.
        let dot = i32::from(normal) - 1;
        std::array::from_fn(|c| {
            (self.indirect[c] + (self.direct[c] * dot + 126) / 252).max(0) as u32
        })
    }
}

fn palette_row(level: i32) -> u32 {
    let intensity = ((level.clamp(0, 2000) as u32 * 261) >> 11).min(254);
    intensity * 52 / 254
}

fn palette_gain(level: i32) -> u32 {
    palette_row(level) * 4096 / 26
}

fn q12(v: f32) -> u32 {
    (v * 4096.0).round().clamp(0.0, 65535.0) as u32
}

fn diffuse(base: SceneLight, z: u8, mode: Mode, extra: i32, field: Option<LocalLight>) -> [u32; 3] {
    if mode == Mode::None {
        return [4096; 3];
    }
    let full = mode == Mode::Full;
    let mut intensity =
        (base.ambient as f32 - base.ground as f32 + base.level as f32 * f32::from(z)) * 0.001;
    let mut tint = if full || base.force_tint {
        base.tint.map(|m| m as f32 * 0.001)
    } else {
        [1.0; 3]
    };
    if let Some(source) = field {
        intensity += source.power as f32 * 0.001;
        if full {
            // Normalize all lamps together. A saturated channel also limits
            // the brightness row shared by the other two channels.
            let rgb = std::array::from_fn::<_, 3, _>(|i| {
                base.tint[i].saturating_add(source.tint[i]).clamp(0, 2000)
            });
            let peak = rgb[0].max(rgb[1]).max(rgb[2]);
            let q = peak * 65536 / 1000;
            if q < 66 {
                return [q12(extra as f32 * 0.001); 3];
            }
            tint = rgb.map(|c| (c * 65536 / q).min(1000) as f32 * 0.001);
            let level = (intensity * 1000.0).round().clamp(0.0, 2000.0) as i32;
            intensity = ((level * q) >> 16).min(2000) as f32 * 0.001;
        }
    }
    tint.map(|v| q12(v * intensity + extra as f32 * 0.001))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{Canvas, Image};

    #[test]
    fn animation_uses_the_surface_row_without_terrain_hue() {
        let light = FrameLight {
            state: Some(SceneLight {
                ambient: 800,
                level: 28,
                tint: [1000, 1000, 680],
                ..white()
            }),
            ..FrameLight::default()
        };
        assert_eq!(light.animation_gain((0, 0, 2)), 22 * 4096 / 26);
        assert_eq!(palette_gain(1000), 4096);
        assert_eq!(palette_gain(500), 12 * 4096 / 26);
        assert_eq!(palette_gain(-1), 0);
        assert_eq!(palette_gain(2001), 8192);
    }

    fn white() -> SceneLight {
        SceneLight {
            ambient: 1000,
            ground: 0,
            level: 8,
            tint: [1000; 3],
            force_tint: false,
            extra_vehicle: 0,
            extra_air: 0,
            extra_infantry: 0,
        }
    }

    #[test]
    fn unit_palette_steps_through_bridge_shade_and_preserves_lamp_intensity() {
        let mut canvas = Canvas::new();
        let image = Image::new(2, 1, [53, 191, 115, 255].repeat(2))
            .with_normals(vec![0, crate::canvas::EMISSIVE]);
        for (level, gain) in [
            (200, 787),
            (556, 2205),
            (700, 2835),
            (1000, 4095),
            (1056, 4253),
            (1200, 4883),
        ] {
            let s = SceneLight {
                ambient: level,
                ..white()
            };
            let light = BodyLight::sample(s, 0, 0, 0.0, 0);
            assert_eq!(light.sprite, [gain; 3]);
            canvas.blit_gain(&image, 0, 0, light);
            assert_eq!(canvas.pixels[1], ((191 * gain) >> 12) as u8);
            assert_eq!(canvas.pixels[5], if level == 200 { 159 } else { 191 });
        }
        // Ground and effect passes use their own gain and rounding policy.
        canvas.blit_gain(&image, 0, 0, [2048; 3]);
        assert_eq!(&canvas.pixels[..8], &[27, 96, 58, 255, 27, 96, 58, 255]);
    }

    #[test]
    fn palette_and_voxel_share_height_but_apply_local_light_independently() {
        let base = SceneLight {
            force_tint: true,
            tint: [1000, 500, 250],
            ..white()
        };
        let light = BodyLight::sample(base, 5, 100, 0.06, 128);
        assert_eq!(light.sprite, [7246, 3623, 1811]);
        assert_eq!(light.voxel(1), [8192, 6554, 5734]);
        let mut image =
            Image::new(3, 1, [100, 100, 100, 255].repeat(3)).with_normals(vec![1, 253, 0]);
        image.mark_unlit(2, 0, true);
        let mut canvas = Canvas::new();
        canvas.blit_gain(&image, 0, 0, light);
        assert_eq!(
            &canvas.pixels[..12],
            &[200, 160, 140, 255, 255, 255, 255, 255, 100, 100, 100, 255]
        );
        image.mark_unlit(2, 0, false);
        canvas.blit_gain(&image, 0, 0, BodyLight::sample(white(), 0, 0, 0.0, 0));
        assert_eq!(
            &canvas.pixels[..12],
            &[80, 80, 80, 255, 180, 180, 180, 255, 99, 99, 99, 255]
        );
    }

    #[test]
    fn light_scales_the_palette_instead_of_painting_over_pixels() {
        let sample =
            |tint, power| diffuse(white(), 0, Mode::Full, 0, Some(LocalLight { tint, power }));
        assert_eq!(sample([0; 3], 0), [4096; 3]);
        assert_eq!(sample([0, 1000, 0], 100), [4096, 8192, 4096]);
        assert_eq!(sample([0, 500, 0], 50), [4296, 6451, 4296]);
        assert_eq!(sample([1000, 0, 0], 0), [8192, 4096, 4096]);
        assert_eq!(sample([0, 1800, 0], 200), sample([0, 1000, 0], 100));
        let mut c = Canvas::new();
        let src = Image::new(3, 1, vec![0, 0, 0, 255, 40, 60, 80, 255, 10, 20, 30, 0]);
        c.clear([1, 2, 3, 255]);
        c.blit_gain(&src, 0, 0, sample([0, 1000, 0], 100));
        assert_eq!(
            &c.pixels[..12],
            &[0, 0, 0, 255, 40, 120, 80, 255, 1, 2, 3, 255]
        );
    }

    #[test]
    fn only_full_materials_receive_local_tint_and_terrain_uses_height() {
        let base = white();
        let source = Some(LocalLight {
            power: 100,
            tint: [0, 1000, 0],
        });
        assert_eq!(diffuse(base, 4, Mode::Ambient, 0, source), [4637; 3]);
        let force = SceneLight {
            force_tint: true,
            tint: [1000, 500, 250],
            ..base
        };
        assert_eq!(
            diffuse(force, 0, Mode::Ambient, 0, None),
            [4096, 2048, 1024]
        );
        let f = FrameLight {
            state: Some(force),
            session: None,
            field: None,
            lamps: None,
        };
        assert_eq!(f.at(1, 2, 3, Mode::None, 800), [4096; 3]);
        assert_ne!(f.key(), FrameLight::default().key());
    }
}
