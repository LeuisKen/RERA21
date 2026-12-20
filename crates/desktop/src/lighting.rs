//! Frame-local light sampler. Material selection is separate from the cached artwork.

use crate::terrain::Terrain;
use rera21_match::battle::{BattleSession, SceneLight, UnitDto};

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
    field: Option<(&'a BattleSession, [u8; 3], u16, u16)>,
}

impl<'a> FrameLight<'a> {
    pub(crate) fn new(session: Option<&'a BattleSession>) -> Self {
        let state = session.map(BattleSession::scene_light);
        let field = session.filter(|s| s.radiation_active()).and_then(|s| {
            let (rgb, max, intensity) = s.radiation_light()?;
            Some((s, rgb, max, intensity))
        });
        Self {
            state,
            session,
            field,
        }
    }

    pub(crate) fn key(&self) -> (Option<SceneLight>, u64) {
        (
            self.state,
            self.field.map_or(0, |(s, ..)| s.radiation_revision()),
        )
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
        let local = self.field.and_then(|(s, rgb, max, intensity)| {
            let level = s.radiation_at(x, y);
            (level > 0).then_some((rgb, intensity, level, max))
        });
        diffuse(base, z, mode, extra, local)
    }

    /// The world animation palette has 53 brightness rows. It samples the
    /// surface light level without inheriting the ground palette's RGB tint.
    pub(crate) fn animation_gain(&self, (x, y, z): (i32, i32, u8)) -> u32 {
        let Some(s) = self.state else { return 4096 };
        let field = self.field.map_or(0, |(session, _, max, power)| {
            (u32::from(session.radiation_at(x, y).min(max)) * u32::from(power)
                / u32::from(max.max(1))) as i32
        });
        let level = s.ambient.saturating_sub(s.ground)
            .saturating_add(s.level.saturating_mul(i32::from(z)))
            .saturating_add(field);
        palette_gain(level)
    }

    pub(crate) fn body(&self, land: &Terrain, unit: &UnitDto, flash: u8) -> BodyLight {
        self.body_in_shade(land, unit, flash, false)
    }

    pub(crate) fn body_in_shade(&self, land: &Terrain, unit: &UnitDto, flash: u8, shade: bool) -> BodyLight {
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
        self.sample_body(s, (unit.x, unit.y, z), extra.saturating_sub(if shade { 500 } else { 0 }), flash)
    }

    /// The actor can leave the live unit list before its last airborne frame.
    pub(crate) fn falling_infantry(&self, cell: (i32, i32, u8)) -> BodyLight {
        let Some(s) = self.state else { return [4096; 3].into() };
        self.sample_body(s, cell, s.extra_infantry, 0)
    }

    fn sample_body(&self, s: SceneLight, (x, y, z): (i32, i32, u8), extra: i32, flash: u8) -> BodyLight {
        let dose = self.field.map_or(0.0, |(session, _, max, power)| {
            fraction(session.radiation_at(x, y), max) * f32::from(power) * 0.001
        });
        BodyLight::sample(s, z, extra, dose, flash)
    }
}

/// Sprite and voxel coefficients are calculated once per object, outside the pixel loop.
#[derive(Clone, Copy)]
pub(crate) struct BodyLight {
    pub(crate) sprite: [u32; 3],
    indirect: [i32; 3],
    direct: [i32; 3],
}

impl From<[u32; 3]> for BodyLight {
    fn from(sprite: [u32; 3]) -> Self {
        let direct = sprite.map(|v| v.min(65535) as i32);
        Self {
            sprite,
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
        let sprite = tint.map(|v| q12((v * (ambient + local) + extra) * (1.0 + highlight)));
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
            sprite,
            indirect: coeff(0.8),
            direct: coeff(1.0),
        }
    }

    #[inline]
    pub(crate) fn voxel(&self, normal: u8) -> [u32; 3] {
        // Codes 1..=254 carry the clamped cosine of the light direction.
        let dot = i32::from(normal) - 1;
        std::array::from_fn(|c| {
            (self.indirect[c] + (self.direct[c] * dot + 126) / 253).max(0) as u32
        })
    }
}

fn palette_gain(level: i32) -> u32 {
    let intensity = ((level.clamp(0, 2000) as u32 * 261) >> 11).min(254);
    let row = intensity * 52 / 254;
    row * 4096 / 26
}

fn q12(v: f32) -> u32 {
    (v * 4096.0).round().clamp(0.0, 65535.0) as u32
}
fn fraction(dose: u16, cap: u16) -> f32 {
    f32::from(dose.min(cap)) / f32::from(cap.max(1))
}

fn diffuse(
    base: SceneLight,
    z: u8,
    mode: Mode,
    extra: i32,
    field: Option<([u8; 3], u16, u16, u16)>,
) -> [u32; 3] {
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
    if let Some((rgb, power, dose, cap)) = field {
        let weight = fraction(dose, cap);
        intensity += weight * f32::from(power) * 0.001;
        if full {
            for (c, additive) in tint.iter_mut().zip(rgb) {
                *c += weight * f32::from(additive) / 255.0;
            }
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
            state: Some(SceneLight { ambient: 800, level: 28, tint: [1000,1000,680], ..white() }),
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
    fn palette_and_voxel_share_height_but_apply_local_light_independently() {
        let base = SceneLight {
            force_tint: true,
            tint: [1000, 500, 250],
            ..white()
        };
        let light = BodyLight::sample(base, 5, 100, 0.06, 128);
        assert_eq!(light.sprite, [7373, 3994, 2304]);
        assert_eq!(light.voxel(1), [8192, 6554, 5734]);
        let mut image =
            Image::new(3, 1, [100, 100, 100, 255].repeat(3)).with_normals(vec![1, 254, 0]);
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
            &[80, 80, 80, 255, 180, 180, 180, 255, 100, 100, 100, 255]
        );
    }

    #[test]
    fn light_scales_the_palette_instead_of_painting_over_pixels() {
        let green = [0, 255, 0];
        let sample = |rgb, intensity, level| {
            diffuse(
                white(),
                0,
                Mode::Full,
                0,
                Some((rgb, intensity, level, 500)),
            )
        };
        assert_eq!(sample(green, 100, 0), [4096; 3]);
        assert_eq!(sample(green, 100, 500), [4506, 9011, 4506]);
        assert_eq!(sample(green, 100, 250), [4301, 6451, 4301]);
        assert_eq!(sample([255, 0, 0], 0, 500), [8192, 4096, 4096]);
        assert_eq!(sample(green, 100, 999), sample(green, 100, 500));
        let mut c = Canvas::new();
        let src = Image::new(3, 1, vec![0, 0, 0, 255, 40, 60, 80, 255, 10, 20, 30, 0]);
        c.clear([1, 2, 3, 255]);
        c.blit_gain(&src, 0, 0, sample(green, 100, 500));
        assert_eq!(
            &c.pixels[..12],
            &[0, 0, 0, 255, 44, 132, 88, 255, 1, 2, 3, 255]
        );
    }

    #[test]
    fn only_full_materials_receive_local_tint_and_terrain_uses_height() {
        let base = white();
        let source = Some(([0, 255, 0], 100, 500, 500));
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
        };
        assert_eq!(f.at(1, 2, 3, Mode::None, 800), [4096; 3]);
        assert_ne!(f.key(), FrameLight::default().key());
    }
}
