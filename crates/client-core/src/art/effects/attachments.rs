//! Attached world animations use the carrier for positioning, but occupy
//! the ground layer. Aircraft bodies cover them and projected shadows can
//! fall across them. Fuse icons are interface markers and stay separate.
use super::{
    AnimationKey, Art, Attachment, Canvas, Clip, Image, Library, Rc, View, flag_yes, paint_frame,
};
use crate::art::building::bounded_i32;
use crate::canvas::depth::Walls;
use std::borrow::Cow;

/// A controlled structure raises the marker ahead of its own roof.
/// The depth override leaves the screen anchor unchanged.
const ROOF_MARKER_Z_ADJUST: i32 = -1024;

pub(super) struct Style {
    clip: Rc<Clip>,
    sound: bool,
    flat: bool,
    dy: i32,
    adjust: i32,
}

pub(crate) struct Anchor {
    pub id: u32,
    pub age: u32,
    pub kind: Attachment,
    pub position: (i32, i32),
    pub lift: i32,
    pub cell: (i32, i32, u8),
    pub structure: bool,
}

struct Pending {
    clip: Rc<Clip>,
    frame: usize,
    id: u32,
    position: (i32, i32),
    gain: u32,
    flat: bool,
    lift: i32,
    shaded: Option<Image>,
}

#[derive(Default)]
pub(crate) struct AttachmentLayer {
    sprites: Vec<Pending>,
}

impl Art {
    fn attachment_style(&mut self, lib: &Library, kind: Attachment) -> Option<Style> {
        let key = match kind {
            Attachment::Controlled => "ControlledAnimationType",
            Attachment::Drain => "DrainAnimationType",
            Attachment::Permanent => "PermaControlledAnimationType",
        };
        let name = self.rules.get("CombatDamage", key)?.trim().to_owned();
        let clip = self.clip(lib, &name)?;
        let ini = &self.art_ini;
        Some(Style {
            clip,
            sound: ["StartSound", "Report", "StopSound"]
                .iter()
                .any(|key| ini.get(&name, key).is_some()),
            flat: flag_yes(ini.get(&name, "Flat")),
            dy: bounded_i32(ini.get(&name, "YDrawOffset"), 0),
            adjust: bounded_i32(ini.get(&name, "ZAdjust"), 0),
        })
    }
}

impl AttachmentLayer {
    pub(crate) fn queue(
        &mut self,
        art: &mut Art,
        lib: &Library,
        view: &View<'_>,
        (width, height): (i32, i32),
        anchor: Anchor,
    ) {
        let index = anchor.kind as usize;
        if art.effects.attached[index].is_none() {
            art.effects.attached[index] = Some(art.attachment_style(lib, anchor.kind));
        }
        let Some(Some(style)) = &art.effects.attached[index] else {
            return;
        };
        let clip = &style.clip;
        let Some(frame) = clip.index(anchor.age, true) else {
            return;
        };
        if style.sound {
            art.effects.sounds.push((
                AnimationKey::Attachment(anchor.id, index as u8),
                Rc::clone(clip),
                anchor.position,
            ));
        }
        let (x, y) = anchor.position;
        let y = y.saturating_add(style.dy);
        let [l, t, r, b] = clip.bounds[frame];
        if x + l >= width || y + t >= height || x + r <= 0 || y + b <= 0 {
            return;
        }
        let adjust = if anchor.structure && matches!(anchor.kind, Attachment::Controlled) {
            ROOF_MARKER_Z_ADJUST
        } else {
            style.adjust
        };
        self.sprites.push(Pending {
            clip: Rc::clone(clip),
            frame,
            gain: clip.gain(view, anchor.cell),
            flat: style.flat,
            // The art's screen shift must not change its world depth.
            lift: anchor.lift - style.dy - adjust,
            position: (x, y),
            id: anchor.id,
            shaded: None,
        });
    }

    /// The surface pass has already painted this shadow on the ground.
    /// Shade only the new animation pixels, never the underlying scene twice.
    pub(crate) fn cast(&mut self, shadow: &Image, (x, y): (i32, i32)) {
        for sprite in &mut self.sprites {
            let (cx, cy) = sprite.position;
            let [l, t, r, b] = sprite.clip.bounds[sprite.frame];
            let left = l + cx;
            let top = t + cy;
            if x >= r + cx
                || y >= b + cy
                || x + shadow.w as i32 <= left
                || y + shadow.h as i32 <= top
            {
                continue;
            }
            let Some(cel) =
                sprite.clip.frames[sprite.frame].get_or_init(|| sprite.clip.decode(sprite.frame))
            else {
                continue;
            };
            shade_overlap(&cel.image, &mut sprite.shaded, shadow, (x - left, y - top));
        }
    }

    pub(crate) fn paint(&mut self, c: &mut Canvas, art: &mut Art, walls: &Walls) {
        for sprite in self.sprites.drain(..) {
            paint_frame(
                &mut art.effects.drawn,
                &sprite.clip,
                sprite.id,
                sprite.frame,
                sprite.position,
                c.field_size(),
                |image, x, y| {
                    let mut visible = match sprite.shaded {
                        Some(shaded) => Cow::Owned(shaded),
                        None => Cow::Borrowed(image),
                    };
                    if sprite.flat {
                        walls.clip_flat(&mut visible, (x, y), sprite.lift);
                    } else {
                        walls.clip_upright(
                            &mut visible,
                            (x, y),
                            y + image.h as i32,
                            sprite.lift + crate::art::SHP_BODY_BIAS,
                        );
                    }
                    c.blit_animation(&visible, x, y, sprite.gain);
                },
            );
        }
    }
}

/// Preserve the shared palette frame. Allocate a private copy only when a
/// non-transparent shadow pixel actually crosses an animation pixel.
fn shade_overlap(original: &Image, shaded: &mut Option<Image>, shadow: &Image, (x, y): (i32, i32)) {
    let right = (x + shadow.w as i32).min(original.w as i32);
    let bottom = (y + shadow.h as i32).min(original.h as i32);
    for row in y.max(0)..bottom {
        for col in x.max(0)..right {
            let at = 4 * (row as usize * original.w + col as usize);
            let mask = 4 * ((row - y) as usize * shadow.w + (col - x) as usize);
            let alpha = shadow.pixels[mask + 3];
            if original.pixels[at + 3] == 0 || alpha == 0 {
                continue;
            }
            let pixel = &mut shaded.get_or_insert_with(|| original.clone()).pixels[at..at + 3];
            for channel in pixel {
                *channel = (u16::from(*channel) * u16::from(255 - alpha) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::effects::{Cel, Ini};
    use crate::library::ProfileId;
    use crate::lighting::FrameLight;
    use crate::terrain::test_terrain_with_map;
    use rera21_assets::pal::Palette;
    use std::cell::OnceCell;

    fn scene_art(full_light: bool) -> Art {
        let mut art = Art::bare_beams_host();
        let clip = Rc::new(Clip {
            name: "Marker".into(),
            full_light,
            running_frames: 0,
            above_fog: false,
            bytes: vec![],
            palette: Palette::parse(&[0; 768]).unwrap(),
            first: 0,
            rate: 200,
            normalized: false,
            opacity: Some(255),
            bounds: vec![[-1, 0, 3, 1]],
            frames: vec![OnceCell::from(Some(Cel {
                dx: -1,
                dy: 0,
                image: Image::new(4, 1, [200, 100, 50, 255].repeat(4)),
            }))],
        });
        art.rules = Ini::parse(
            b"[CombatDamage]\nControlledAnimationType=Marker\nPermaControlledAnimationType=Marker\nDrainAnimationType=Marker\n",
        )
        .unwrap();
        art.effects.clips.insert("Marker".into(), Some(clip));
        art
    }

    fn anchor(kind: Attachment) -> Anchor {
        Anchor {
            id: 17,
            kind,
            age: 8,
            position: (10, 10),
            lift: 0,
            cell: (2, 2, 0),
            structure: false,
        }
    }

    fn pixel(c: &Canvas, x: usize) -> [u8; 4] {
        let n = (10 * c.w + x) * 4;
        c.pixels[n..n + 4].try_into().unwrap()
    }

    #[test]
    fn carrier_animations_test_each_pixel_against_the_wall_and_keep_their_light_mode() {
        let mut c = Canvas::new();
        let mut layer = AttachmentLayer::default();
        let lib = Library::empty(ProfileId::Yuri);
        let land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(2, 2, 0, 1)]);
        let mut view = View::unlit(&land, (0, 0), 8);
        view.light = FrameLight::test_ambient(500);
        let wall = [9, 9, 9, 255];
        let mut body = Image::new(3, 1, wall.repeat(3));
        body.pixels[7] = 0;
        body.cache_relief(0, None, |x, _| if x == 2 { 20 } else { -20 });
        let mut walls = Walls::default();
        walls.register(&body, (9, 10), 0);
        for (full, expected) in [(true, [200, 100, 50, 255]), (false, [92, 46, 23, 255])] {
            let mut art = scene_art(full);
            for kind in [
                Attachment::Controlled,
                Attachment::Permanent,
                Attachment::Drain,
            ] {
                c.rect(9, 10, 4, 1, wall);
                layer.queue(&mut art, &lib, &view, c.field_size(), anchor(kind));
                layer.paint(&mut c, &mut art, &walls);
                assert_eq!(
                    [9, 10, 11, 12].map(|x| pixel(&c, x)),
                    [wall, expected, expected, expected]
                );
                assert!(layer.sprites.is_empty());
            }
            let mut roof = anchor(Attachment::Controlled);
            roof.structure = true;
            layer.queue(&mut art, &lib, &view, c.field_size(), roof);
            layer.paint(&mut c, &mut art, &walls);
            assert_eq!(pixel(&c, 9), expected);
        }
    }

    #[test]
    fn crossing_shadow_only_shades_covered_texels_for_the_current_draw() {
        let mut c = Canvas::new();
        let mut layer = AttachmentLayer::default();
        let lib = Library::empty(ProfileId::Yuri);
        let land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(2, 2, 0, 1)]);
        let view = View::unlit(&land, (0, 0), 8);
        let mut art = scene_art(false);
        let mask = Image::new(3, 1, [0, 0, 0, 128, 0, 0, 0, 0, 0, 0, 0, 128].to_vec());
        layer.queue(
            &mut art,
            &lib,
            &view,
            c.field_size(),
            anchor(Attachment::Drain),
        );
        layer.cast(&mask, (4, 10));
        assert!(layer.sprites[0].shaded.is_none());
        layer.cast(&mask, (8, 10));
        layer.paint(&mut c, &mut art, &Walls::default());
        assert_eq!(pixel(&c, 9), [200, 100, 50, 255]);
        assert_eq!(pixel(&c, 10), [99, 49, 24, 255]);
        assert_eq!(pixel(&c, 11), [200, 100, 50, 255]);
        layer.queue(
            &mut art,
            &lib,
            &view,
            c.field_size(),
            anchor(Attachment::Drain),
        );
        layer.paint(&mut c, &mut art, &Walls::default());
        assert_eq!(pixel(&c, 10), [200, 100, 50, 255]);
    }

    #[test]
    fn crop_after_art_shift_preserves_world_depth_and_offscreen_sound() {
        let mut layer = AttachmentLayer::default();
        let lib = Library::empty(ProfileId::Yuri);
        let land = test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(2, 2, 0, 1)]);
        let view = View::unlit(&land, (0, 0), 8);
        let mut art = scene_art(false);
        art.art_ini =
            Ini::parse(b"[Marker]\nStartSound=Charge\nFlat=yes\nYDrawOffset=-4\nZAdjust=3\n")
                .unwrap();
        layer.queue(&mut art, &lib, &view, (10, 6), anchor(Attachment::Drain));
        assert!(layer.sprites.is_empty());
        assert_eq!(art.effects.sounds.len(), 1);
        layer.queue(&mut art, &lib, &view, (10, 7), anchor(Attachment::Drain));
        assert_eq!(layer.sprites[0].position, (10, 6));
        assert_eq!(layer.sprites[0].lift, 1);
        assert!(layer.sprites[0].flat);
    }
}
