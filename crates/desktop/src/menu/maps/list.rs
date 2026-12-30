//! Map list drawing and input share the same logical coordinates.
use super::super::{
    dialogs::{Rect, contains},
    load_pcx,
};
use super::{Canvas, Image, Library, ROW_H};
use crate::library::ProfileId;

const ARROW: i32 = 22;
const BAR: i32 = 20;
const RED: [u8; 4] = [255, 0, 0, 255];
const REPEAT_DELAY_MS: u128 = 500;
const REPEAT_MS: u128 = 25;

#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    pub mode: Rect,
    pub maps: Rect,
    inset: i32,
}

impl Layout {
    pub fn new(profile: ProfileId) -> Self {
        match profile {
            ProfileId::Ra2 => Self {
                mode: (110, 186, 197, 264),
                maps: (332, 186, 197, 264),
                inset: 1,
            },
            ProfileId::Yuri => Self {
                mode: (114, 125, 199, 350),
                maps: (336, 125, 199, 350),
                inset: 2,
            },
        }
    }

    pub fn visible(self) -> usize {
        ((self.maps.3 - self.inset * 2) / ROW_H) as usize
    }

    fn bar(self) -> Rect {
        let (x, y, w, h) = self.maps;
        let pad = self.inset - 1;
        (x + w - BAR - pad, y + pad, BAR, h - pad * 2)
    }

    fn track(self) -> (i32, i32) {
        let (_, y, _, h) = self.bar();
        (y + 1 + ARROW, h - 2 * (1 + ARROW))
    }

    pub fn rows(self, (x, y, w, _): Rect, scrolling: bool) -> Rect {
        let width = w - 2 * self.inset - if scrolling { BAR } else { 0 };
        (
            x + self.inset,
            y + self.inset,
            width,
            self.visible() as i32 * ROW_H,
        )
    }

    pub fn row(self, rect: Rect, scrolling: bool, xy: (i32, i32)) -> Option<usize> {
        let rows = self.rows(rect, scrolling);
        if !contains(xy, rows) {
            return None;
        }
        Some(((xy.1 - rows.1) / ROW_H) as usize)
    }

    pub fn frame(self, c: &mut Canvas, (x, y, w, h): Rect) {
        if self.inset == 1 {
            c.outline(x, y, w, h, RED);
        } else {
            super::super::dialogs::bevel(c, (x, y, w, h));
        }
    }
}

#[derive(Debug)]
struct Art {
    arrows: [[Option<Image>; 2]; 2],
    grip: [Option<Image>; 3],
}

impl Art {
    fn load(lib: &Library) -> Self {
        let load = |name| load_pcx(lib, name);
        Self {
            arrows: [
                ["uparrowr.pcx", "uparrowp.pcx"],
                ["dnarrowr.pcx", "dnarrowp.pcx"],
            ]
            .map(|names| {
                names.map(|name| {
                    load(name).filter(|i| i.w <= (BAR - 2) as usize && i.h <= ARROW as usize)
                })
            }),
            grip: ["sbgript.pcx", "sbgripm.pcx", "sbgripb.pcx"].map(load),
        }
    }

    // Clip the last tile to the thumb, then cover both ends. This runs only
    // when changing the range, never on the drag or redraw path.
    fn thumb(&self, height: i32) -> Option<Image> {
        let [Some(top), Some(middle), Some(bottom)] = &self.grip else {
            return None;
        };
        let (w, h) = ((BAR - 2) as usize, height as usize);
        let mut canvas = Canvas {
            w,
            h,
            labels: Default::default(),
            pixels: vec![0; w * h * 4],
        };
        for y in (0..h).step_by(middle.h) {
            canvas.blit(middle, 0, y as i32);
        }
        canvas.blit(top, 0, 0);
        canvas.blit(bottom, 0, height - bottom.h as i32);
        Some(Image::new(w, h, canvas.pixels))
    }
}

#[derive(Debug)]
enum Capture {
    Drag,
    Arrow { step: i32, repeat_at: u128 },
}

#[derive(Debug)]
pub(in crate::menu) struct MapList {
    pub(super) layout: Layout,
    pub(super) first: usize,
    max: usize,
    height: i32,
    // Preserve the pixel position between row boundaries while scrubbing.
    pixel: Option<i32>,
    capture: Option<Capture>,
    wheel: f64,
    art: Box<Art>,
    thumb: Option<Image>,
}

impl MapList {
    pub fn new(lib: &Library) -> Self {
        Self {
            layout: Layout::new(lib.profile()),
            first: 0,
            max: 0,
            height: 0,
            pixel: None,
            capture: None,
            wheel: 0.,
            art: Box::new(Art::load(lib)),
            thumb: None,
        }
    }

    pub fn reset(&mut self, len: usize) {
        self.cancel();
        self.first = 0;
        self.pixel = None;
        self.max = len.saturating_sub(self.layout.visible());
        let (_, track) = self.layout.track();
        // The grip shrinks logarithmically with the number of scroll positions.
        let height = if self.max == 0 {
            0
        } else {
            ((f64::from(track) * (1.0 - (self.max as f64).ln_1p() * 0.2)) as i32).max(14)
        };
        if height != self.height {
            self.height = height;
            self.thumb = if self.scrolling() {
                self.art.thumb(height)
            } else {
                None
            };
        }
    }

    pub fn scrolling(&self) -> bool {
        self.max != 0
    }

    pub fn reveal(&mut self, index: usize) {
        let first = self
            .first
            .min(index)
            .max((index + 1).saturating_sub(self.layout.visible()))
            .min(self.max);
        if first != self.first {
            self.first = first;
            self.pixel = None;
        }
    }

    fn step(&mut self, delta: i32) {
        self.first = self
            .first
            .saturating_add_signed(delta as isize)
            .min(self.max);
        self.pixel = None;
    }

    pub fn key(&mut self, delta: i32) {
        self.cancel();
        self.step(delta);
    }

    pub fn wheel(&mut self, lines: f32) {
        if !self.scrolling() || self.capture.is_some() || !lines.is_finite() {
            return;
        }
        let delta = -f64::from(lines);
        if delta * self.wheel < 0. {
            self.wheel = 0.;
        }
        self.wheel += delta;
        let whole = self.wheel.trunc() as i32;
        if whole != 0 {
            self.step(whole);
            self.wheel = self.wheel.fract();
        }
        if (self.first == 0 && delta < 0.) || (self.first == self.max && delta > 0.) {
            self.wheel = 0.;
        }
    }

    pub fn cancel(&mut self) {
        self.capture = None;
        self.wheel = 0.;
    }

    fn thumb_y(&self) -> i32 {
        self.pixel.unwrap_or_else(|| {
            let (top, h) = self.layout.track();
            top + ((h - self.height) as usize * self.first / self.max.max(1)) as i32
        })
    }

    fn scrub(&mut self, y: i32) {
        let (top, h) = self.layout.track();
        let travel = h - self.height;
        let offset = (y + 1 - self.height / 2 - top).clamp(0, travel);
        self.first = offset as usize * self.max / travel as usize;
        self.pixel = Some(top + offset);
    }

    fn arrow(&self, xy: (i32, i32)) -> i32 {
        let (top, h) = self.layout.track();
        if !contains(xy, self.layout.bar()) {
            0
        } else if xy.1 < top {
            -1
        } else if xy.1 >= top + h {
            1
        } else {
            0
        }
    }

    pub fn press(&mut self, xy: (i32, i32), now: u128) -> bool {
        self.cancel();
        if !self.scrolling() || !contains(xy, self.layout.bar()) {
            return false;
        }
        let step = self.arrow(xy);
        self.capture = Some(if step != 0 {
            self.step(step);
            Capture::Arrow {
                step,
                repeat_at: now + REPEAT_DELAY_MS,
            }
        } else {
            if !(self.thumb_y()..self.thumb_y() + self.height).contains(&xy.1) {
                self.scrub(xy.1);
            }
            Capture::Drag
        });
        true
    }

    pub fn motion(&mut self, xy: (i32, i32)) {
        let step = self.arrow(xy);
        match self.capture.as_mut() {
            Some(Capture::Drag) => self.scrub(xy.1),
            Some(Capture::Arrow { step: active, .. }) => *active = step,
            None => {}
        }
    }

    pub fn release(&mut self, xy: (i32, i32)) {
        self.motion(xy);
        self.capture = None;
    }

    pub fn tick(&mut self, now: u128) {
        if let Some(Capture::Arrow { step, repeat_at }) = self.capture
            && now >= repeat_at
        {
            if step != 0 {
                self.step(step);
            }
            self.capture = Some(Capture::Arrow {
                step,
                repeat_at: now + REPEAT_MS,
            });
        }
    }

    pub fn draw(&self, c: &mut Canvas) {
        if !self.scrolling() {
            return;
        }
        let (x, y, w, h) = self.layout.bar();
        let pad = self.layout.inset - 1;
        self.layout
            .frame(c, (x - pad, y - pad, w + pad * 2, h + pad * 2));
        let pressed = match self.capture {
            Some(Capture::Arrow { step, .. }) => step,
            _ => 0,
        };
        for (i, ay) in [y + 1, y + h - 1 - ARROW].into_iter().enumerate() {
            let down = pressed == [-1, 1][i];
            let pair = &self.art.arrows[i];
            if let Some(img) = pair[usize::from(down)].as_ref().or(pair[0].as_ref()) {
                c.blit(img, x + 1, ay);
            } else {
                c.rect(
                    x + 1,
                    ay,
                    w - 2,
                    ARROW,
                    if down { RED } else { super::SELECT },
                );
                for row in 0..6 {
                    let offset = if i == 0 { row } else { 5 - row };
                    c.rect(
                        x + w / 2 - row,
                        ay + 8 + offset,
                        1 + row * 2,
                        1,
                        super::YELLOW,
                    );
                }
            }
        }
        if let Some(img) = &self.thumb {
            c.blit(img, x + 1, self.thumb_y());
        } else {
            c.rect(x + 1, self.thumb_y(), w - 2, self.height, super::SELECT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(profile: ProfileId, count: usize) -> MapList {
        let mut list = MapList::new(&Library::empty(profile));
        list.reset(count);
        list
    }

    #[test]
    fn grip_uses_available_range_and_tracks_pixels_between_rows() {
        for (profile, count, visible, height, y, row) in [
            (ProfileId::Ra2, 31, 13, 89, 279, 3),
            (ProfileId::Yuri, 91, 18, 42, 219, 14),
        ] {
            let mut bar = list(profile, count);
            assert_eq!(bar.layout.visible(), visible);
            let (x, _, _, _) = bar.layout.bar();
            let (top, h) = bar.layout.track();
            assert_eq!((bar.thumb_y(), bar.height), (top, height));
            assert!(bar.press((x + 5, top + 4), 0));
            assert_eq!(bar.thumb_y(), top);
            bar.motion((x - 150, y));
            assert_eq!(bar.first, row);
            let thumb = bar.thumb_y();
            bar.motion((x - 150, y + 1));
            assert_eq!(bar.thumb_y(), thumb + 1);
            assert_eq!(bar.first, row);
            bar.release((x - 150, top + h + 50));
            assert_eq!(bar.first, count - visible);
            assert_eq!(bar.thumb_y() + height, top + h);
            bar.motion((x, top));
            assert_eq!(bar.first, count - visible);
            assert!(bar.press((x, top), 100));
            assert_eq!(bar.first, 0);
            bar.cancel();
            bar.motion((x, top + h));
            assert_eq!(bar.first, 0);
        }
    }

    #[test]
    fn arrows_repeat_only_during_capture_and_do_not_catch_up() {
        let mut bar = list(ProfileId::Yuri, 91);
        let (x, y, _, h) = bar.layout.bar();
        let down = (x + 8, y + h - 8);
        assert!(bar.press(down, 0));
        assert_eq!(bar.first, 1);
        bar.tick(499);
        assert_eq!(bar.first, 1);
        bar.tick(500);
        assert_eq!(bar.first, 2);
        bar.tick(524);
        assert_eq!(bar.first, 2);
        bar.motion((x - 1, down.1));
        bar.tick(525);
        assert_eq!(bar.first, 2);
        bar.motion(down);
        bar.tick(3000);
        assert_eq!(bar.first, 3);
        bar.release(down);
        bar.tick(4000);
        assert_eq!(bar.first, 3);
        bar.press(down, 5000);
        bar.reset(bar.layout.visible());
        bar.tick(6000);
        assert_eq!(bar.first, 0);
        assert!(!bar.scrolling());
        assert!(!bar.press(down, 7000));
    }

    #[test]
    fn wheel_preserves_distance_and_discards_stale_partial_steps() {
        let mut bar = list(ProfileId::Ra2, 31);
        bar.wheel(-0.25);
        assert_eq!(bar.first, 0);
        bar.wheel(-0.75);
        assert_eq!(bar.first, 1);
        bar.wheel(-2.75);
        assert_eq!(bar.first, 3);
        bar.wheel(1.);
        assert_eq!(bar.first, 2);
        bar.wheel(-0.75);
        bar.cancel();
        bar.wheel(-0.5);
        assert_eq!(bar.first, 2);
        bar.wheel(-f32::MAX);
        assert_eq!(bar.first, 18);
        bar.wheel(0.5);
        bar.reset(40);
        bar.wheel(-0.5);
        assert_eq!(bar.first, 0);
        bar.wheel(-0.5);
        assert_eq!(bar.first, 1);
    }

    #[test]
    fn grip_tiles_are_clipped_with_both_caps_preserved() {
        let tile = |color, h| Some(Image::new(18, h, [color, 0, 0, 255].repeat(18 * h)));
        let art = Art {
            arrows: Default::default(),
            grip: [tile(1, 2), tile(2, 30), tile(3, 2)],
        };
        for h in [14, 42, 89] {
            let image = art.thumb(h).unwrap();
            let (pixels, trailing_bytes) = image.pixels.as_chunks::<4>();
            let (rows, trailing_pixels) = pixels.as_chunks::<18>();
            assert!(trailing_bytes.is_empty() && trailing_pixels.is_empty());
            assert_eq!(rows.len(), image.h);
            for (i, row) in rows.iter().enumerate() {
                let expected = if i < 2 {
                    1
                } else if i >= image.h - 2 {
                    3
                } else {
                    2
                };
                assert_eq!(row, &[[expected, 0, 0, 255]; 18]);
            }
        }
    }
}
