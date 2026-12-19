//! Keep impact animations and their transient light on the same simulation
//! timeline. Projection is deferred so moving the camera also moves the light.
use super::{Art, Canvas, Clip, Image, Library, Rc, Terrain, paint};
use rera21_match::battle::ShotDto;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Bursts {
    events: Vec<Strike>,
    gradients: HashMap<u8, Image>,
    painted_lights: usize,
}

struct Strike {
    target: u32,
    origin: (i32, i32),
    tick: u32,
    anim: Option<Rc<Clip>>,
    brightness: Option<u8>,
}

fn pulse(strength: u8, age: u32) -> Option<u8> {
    const ENVELOPE: [u16; 10] = [5, 45, 63, 55, 47, 39, 31, 23, 15, 7];
    let scale = ENVELOPE.get(age as usize)?;
    (strength > 0).then(|| ((u16::from(strength.min(63)) * scale) >> 6) as u8)
}

fn gradient(level: u8) -> Image {
    let radius = i32::from(level) * 2 + 1;
    let w = 2 * radius + 1;
    let h = radius;
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    let strength = f32::from(level) * 4.0 + 12.0;
    for y in -(h / 2)..=h / 2 {
        for x in -radius..=radius {
            let r = ((x * x + 4 * y * y) as f32).sqrt() / radius as f32;
            let alpha = (strength * (1.0 - r).max(0.0)).round() as u8;
            pixels.extend_from_slice(&[255, 255, 255, alpha]);
        }
    }
    Image::new(w as usize, h as usize, pixels)
}

impl Art {
    pub(crate) fn note_impact(&mut self, lib: &Library, land: &Terrain, shot: &ShotDto) {
        let anim = if shot.anim.is_empty() {
            None
        } else {
            self.clip(lib, &shot.anim)
        };
        if anim.is_none() && shot.impact_light.is_none() {
            return;
        }
        self.effects.bursts.events.push(Strike {
            target: shot.to,
            origin: land.world_lifted(shot.tx, shot.ty, shot.target_lift),
            tick: shot.tick,
            anim,
            brightness: shot.impact_light,
        });
    }

    pub(super) fn expire_strikes(&mut self, now: u32) {
        self.effects.bursts.events.retain(|event| {
            let age = now.wrapping_sub(event.tick);
            event.anim.as_ref().is_some_and(|clip| clip.index(age, false).is_some())
                || event.brightness.and_then(|b| pulse(b, age)).is_some()
        });
    }

    pub(crate) fn paint_impacts(&mut self, canvas: &mut Canvas, cam: (i32, i32), now: u32) {
        let fx = &mut self.effects;
        let bursts = &mut fx.bursts;
        bursts.painted_lights = 0;
        bursts.events.retain(|event| {
            let age = now.wrapping_sub(event.tick);
            let x = 556 + event.origin.0 - cam.0;
            let y = 480 + event.origin.1 - cam.1;
            let mut active = false;
            if let Some(clip) = &event.anim {
                if let Some(index) = clip.index(age, false) {
                    paint(canvas, &mut fx.drawn, clip, event.target, index, x, y);
                    active = true;
                }
            }
            if let Some(level) = event.brightness.and_then(|b| pulse(b, age)) {
                let radius = i32::from(level) * 2 + 1;
                if x + radius >= 0
                    && x - radius < 1112
                    && y + radius / 2 >= 0
                    && y - radius / 2 < 960
                {
                    let sprite = bursts
                        .gradients
                        .entry(level)
                        .or_insert_with(|| gradient(level));
                    canvas.blit(sprite, x - radius, y - radius / 2);
                    bursts.painted_lights += 1;
                }
                active = true;
            }
            active
        });
    }

    pub(crate) fn painted_impact_lights(&self) -> usize {
        self.effects.bursts.painted_lights
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_peak_and_falloff_end_without_a_final_stale_frame() {
        assert_eq!(pulse(0, 0), None);
        assert_eq!(pulse(25, 2), Some(24));
        assert_eq!(pulse(25, 9), Some(2));
        assert_eq!(pulse(25, 10), None);
        let img = gradient(24);
        assert_eq!((img.w, img.h), (99, 49));
        let alpha = |x: usize, y: usize| img.pixels[(x + y * img.w) * 4 + 3];
        assert_eq!(alpha(49, 24), 108);
        assert_eq!(alpha(0, 24), 0);
        assert_eq!(alpha(69, 24), alpha(49, 34));
        assert!(alpha(69, 24) > alpha(79, 24));
    }

    #[test]
    fn bursts_survive_multiple_steps_and_reuse_one_gradient() {
        let mut art = Art::bare_beams_host();
        let mut canvas = Canvas::new();
        for target in 0..128 {
            art.effects.bursts.events.push(Strike {
                target,
                origin: (0, 0),
                tick: 7,
                anim: None,
                brightness: Some(25),
            });
        }
        art.paint_impacts(&mut canvas, (0, 0), 9);
        assert_eq!(art.painted_impact_lights(), 128);
        assert_eq!(art.effects.bursts.gradients.len(), 1);
        art.paint_impacts(&mut canvas, (9000, 9000), 10);
        assert_eq!(art.painted_impact_lights(), 0);
        assert_eq!(art.effects.bursts.events.len(), 128);
        art.expire_combat_effects(17);
        assert!(art.effects.bursts.events.is_empty());
    }
}
