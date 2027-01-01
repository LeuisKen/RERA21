//! Independent AlphaImage light sprites for buildings and terrain.
//!
//! Frame 0 is rasterized with a fixed grayscale alpha palette. Blit uses
//! destination-color multiply-add (`dst + dst*src/255`), clipped to the battle
//! viewport only (never the HUD strip). Sheets are cached by SHP name so the
//! same asset is never decoded twice.

use crate::canvas::{Canvas, Image, as_pixels, as_pixels_mut};
use crate::scene::View;
use rera21_assets::shp::Shp;
use std::collections::HashMap;

/// Diamond-top lift: floor((iso tile size + 1) / 2).
pub const ALPHA_LIFT: i32 = 15;

/// One placed AlphaImage sprite (pre-resolved frame index).
#[derive(Clone, Copy, Debug)]
pub struct AlphaSprite {
    pub rx: f64,
    pub ry: f64,
    pub frame: usize,
    lift: i32,
    terrain: bool,
}

/// Pre-baked AlphaImage for a building type (shared sheet + foundation center).
#[derive(Clone, Copy, Debug)]
pub struct AlphaRecipe {
    pub frame: usize,
    pub fw: i32,
    pub fh: i32,
}

impl AlphaRecipe {
    /// Foundation-center cell for a building anchored at `(x, y)`.
    #[inline]
    pub fn center(&self, x: i32, y: i32) -> (f64, f64) {
        let fw = self.fw.max(1);
        let fh = self.fh.max(1);
        (
            f64::from(x) + f64::from(fw - 1) * 0.5,
            f64::from(y) + f64::from(fh - 1) * 0.5,
        )
    }

    #[inline]
    pub fn to_sprite(self, rx: f64, ry: f64) -> AlphaSprite {
        AlphaSprite {
            rx,
            ry,
            frame: self.frame,
            lift: ALPHA_LIFT,
            terrain: false,
        }
    }
}

/// Cached AlphaImage sheets plus placed sprites.
#[derive(Clone, Debug, Default)]
pub struct Alphas {
    pub items: Vec<AlphaSprite>,
    pub frames: Vec<Image>,
    frame_keys: HashMap<String, usize>,
}

impl Alphas {
    /// Decode frame 0 of an AlphaImage SHP into the sheet cache.
    ///
    /// Keyed by lowercase filename. Returns `None` when the file has no frames
    /// or fails to parse — callers must skip without inventing pixels.
    pub fn warm_shp(&mut self, shp_name: &str, bytes: &[u8]) -> Option<usize> {
        let key = shp_name.to_ascii_lowercase();
        if let Some(&id) = self.frame_keys.get(&key) {
            return Some(id);
        }
        let shp = Shp::parse(bytes).ok()?;
        if shp.frame_count() == 0 || shp.width.saturating_mul(shp.height) > 4096 * 4096 {
            return None;
        }
        let fr = shp.frame(0).ok()?;
        let img = raster_alpha_frame(&shp, &fr);
        let id = self.frames.len();
        self.frames.push(img);
        self.frame_keys.insert(key, id);
        Some(id)
    }

    /// Build a recipe for a warmed frame + foundation.
    #[inline]
    pub fn recipe(frame: usize, foundation: (i32, i32)) -> AlphaRecipe {
        AlphaRecipe {
            frame,
            fw: foundation.0.max(1),
            fh: foundation.1.max(1),
        }
    }

    /// Place a pre-baked recipe at foundation center `(rx, ry)`.
    pub fn push_recipe(&mut self, recipe: AlphaRecipe, rx: f64, ry: f64) {
        self.items.push(recipe.to_sprite(rx, ry));
    }

    /// Place a warmed frame at cell center `(rx, ry)` (terrain / 1×1).
    pub fn push_frame(&mut self, frame: usize, rx: f64, ry: f64, at_ground: bool) {
        let lift = if at_ground { 0 } else { ALPHA_LIFT };
        self.items.push(AlphaSprite {
            rx,
            ry,
            frame,
            lift,
            terrain: true,
        });
    }
}

/// Rules `AlphaImage` value: empty → absent; any non-empty token (including
/// `none` / `null`) is kept as a lookup name.
pub fn alpha_image_name(rules: &HashMap<String, String>) -> Option<&str> {
    let raw = super::lighting::rules_get(rules, "AlphaImage")?;
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(s)
    }
}

/// Fixed AlphaImage palette: indices ≤127 → black; else `2*(index-127)` gray.
#[inline]
pub fn alpha_palette_rgb(index: u8) -> [u8; 3] {
    if index <= 127 {
        [0, 0, 0]
    } else {
        let v = (2u16 * u16::from(index - 127)).min(255) as u8;
        [v, v, v]
    }
}

/// Rasterize one AlphaImage frame with the fixed grayscale palette.
pub fn raster_alpha_frame(shp: &Shp<'_>, fr: &rera21_assets::shp::Frame) -> Image {
    let sheet_w = shp.width.max(1);
    let sheet_h = shp.height.max(1);
    let mut pixels = vec![0u8; sheet_w.saturating_mul(sheet_h).saturating_mul(4)];
    for row in 0..fr.height {
        let dy = fr.y + row as i32;
        if dy < 0 || dy as usize >= sheet_h {
            continue;
        }
        for col in 0..fr.width {
            let dx = fr.x + col as i32;
            if dx < 0 || dx as usize >= sheet_w {
                continue;
            }
            let idx = fr.pixels[row * fr.width + col];
            if idx == 0 {
                continue;
            }
            let rgb = alpha_palette_rgb(idx);
            let di = (dy as usize * sheet_w + dx as usize) * 4;
            pixels[di] = rgb[0];
            pixels[di + 1] = rgb[1];
            pixels[di + 2] = rgb[2];
            pixels[di + 3] = 255;
        }
    }
    Image::new(sheet_w, sheet_h, pixels)
}

/// Destination-color multiply-add: `dst += dst * src / 255` per channel.
#[inline]
pub fn blend_alpha(dst: &mut [u8], sr: u8, sg: u8, sb: u8) {
    for (i, s) in [sr, sg, sb].into_iter().enumerate() {
        let v = dst[i];
        let amount = ((u16::from(v) * u16::from(s) + 127) / 255) as u8;
        dst[i] = v.saturating_add(amount);
    }
}

/// Project cached AlphaImage sprites onto the battlefield viewport.
pub fn draw_alpha_items(alphas: &Alphas, items: &[AlphaSprite], c: &mut Canvas, view: &View<'_>) {
    if items.is_empty() {
        return;
    }
    for sprite in items {
        if sprite.terrain
            && view
                .session
                .is_some_and(|s| !s.scenery_visible(sprite.rx as i32, sprite.ry as i32))
        {
            continue;
        }
        let Some(frame) = alphas.frames.get(sprite.frame) else {
            continue;
        };
        blit_alpha(c, view, sprite, frame);
    }
}

fn blit_alpha(c: &mut Canvas, view: &View<'_>, sprite: &AlphaSprite, frame: &Image) {
    if frame.w == 0 || frame.h == 0 {
        return;
    }
    let (sx, sy) = view.on_canvas(super::project_point(view.land, sprite.rx, sprite.ry));
    let fw = frame.w as i32;
    let fh = frame.h as i32;
    let dx = sx - fw / 2;
    let dy = sy - sprite.lift - fh / 2;
    // Coarse reject before walking pixels.
    let (width, height) = c.field_size();
    if dx + fw <= 0 || dy + fh <= 0 || dx >= width || dy >= height {
        return;
    }
    let dst_x0 = dx.max(0);
    let dst_y0 = dy.max(0);
    let dst_x1 = dx.saturating_add(fw).min(width);
    let dst_y1 = dy.saturating_add(fh).min(height);
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }
    let src_x0 = dst_x0 - dx;
    let src_y0 = dst_y0 - dy;
    let cw = c.w;
    for row in 0..(dst_y1 - dst_y0) {
        let sy = (src_y0 + row) as usize;
        let dy = (dst_y0 + row) as usize;
        let src_off = (sy * frame.w + src_x0 as usize) * 4;
        let dst_off = (dy * cw + dst_x0 as usize) * 4;
        let copy_w = (dst_x1 - dst_x0) as usize;
        let src_row = &frame.pixels[src_off..src_off + copy_w * 4];
        let dst_row = &mut c.pixels[dst_off..dst_off + copy_w * 4];
        for (s, d) in as_pixels(src_row).iter().zip(as_pixels_mut(dst_row)) {
            if s[3] == 0 {
                continue;
            }
            if s[0] | s[1] | s[2] == 0 {
                continue;
            }
            blend_alpha(d, s[0], s[1], s[2]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decor::{ORIGIN_X, ORIGIN_Y};

    #[test]
    fn alpha_palette_is_black_then_rising_gray() {
        assert_eq!(alpha_palette_rgb(0), [0, 0, 0]);
        assert_eq!(alpha_palette_rgb(127), [0, 0, 0]);
        assert_eq!(alpha_palette_rgb(128), [2, 2, 2]);
        assert_eq!(alpha_palette_rgb(191), [128, 128, 128]);
        assert_eq!(alpha_palette_rgb(255), [255, 255, 255]);
    }

    #[test]
    fn blend_alpha_brightens_destination_color() {
        let mut pixel = [80u8, 40, 20, 255];
        blend_alpha(&mut pixel, 255, 128, 0);
        assert_eq!(pixel[0], 160); // 80 + 80
        assert_eq!(pixel[1], 60); // 40 + 20
        assert_eq!(pixel[2], 20); // unchanged
        assert_eq!(pixel[3], 255);
    }

    #[test]
    fn black_source_is_noop() {
        let mut pixel = [90u8, 90, 90, 255];
        blend_alpha(&mut pixel, 0, 0, 0);
        assert_eq!(pixel, [90, 90, 90, 255]);
    }

    #[test]
    fn warm_shp_reuses_sheet_and_takes_frame_zero() {
        let mut alphas = Alphas::default();
        // Two frames: index-200 gray on frame0, index-255 on frame1 — only 0 is used.
        let mut f0 = vec![0u8; 16];
        f0[5] = 200;
        let mut f1 = vec![0u8; 16];
        f1[5] = 255;
        let bytes = raw_shp(4, 4, &[&f0, &f1]);
        let a = alphas.warm_shp("Glow.SHP", &bytes).expect("warm");
        let b = alphas.warm_shp("glow.shp", &bytes).expect("reuse");
        assert_eq!(a, b);
        assert_eq!(alphas.frames.len(), 1);
        let img = &alphas.frames[a];
        assert_eq!(img.w, 4);
        assert_eq!(img.h, 4);
        let expected = alpha_palette_rgb(200);
        let i = 5 * 4;
        assert_eq!(&img.pixels[i..i + 3], &expected);
        // Frame1's index-255 must not appear.
        assert!(
            as_pixels(&img.pixels)
                .iter()
                .all(|p| p[0] != 255 || p[3] == 0)
        );
    }

    #[test]
    fn empty_or_missing_shp_yields_no_frame() {
        let mut alphas = Alphas::default();
        assert!(alphas.warm_shp("gone.shp", b"not-a-shp").is_none());
        let zero = {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&2i16.to_le_bytes());
            bytes.extend_from_slice(&2i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes
        };
        assert!(alphas.warm_shp("zero.shp", &zero).is_none());
    }

    #[test]
    fn alpha_image_name_skips_blank_keeps_tokens() {
        let mut rules = HashMap::new();
        assert!(alpha_image_name(&rules).is_none());
        rules.insert("AlphaImage".into(), "  ".into());
        assert!(alpha_image_name(&rules).is_none());
        rules.insert("AlphaImage".into(), "GLOW".into());
        assert_eq!(alpha_image_name(&rules), Some("GLOW"));
        rules.insert("AlphaImage".into(), "none".into());
        assert!(alpha_image_name(&rules).is_none());
        // Case-insensitive: exact key wins first; mixed-case still resolves.
        let mut mixed = HashMap::new();
        mixed.insert("alphaimage".into(), "null".into());
        assert_eq!(alpha_image_name(&mixed), Some("null"));
    }

    #[test]
    fn recipe_centers_foundation() {
        let r = Alphas::recipe(3, (2, 3));
        assert_eq!(r.frame, 3);
        let (rx, ry) = r.center(4, 5);
        assert!((rx - 4.5).abs() < f64::EPSILON);
        assert!((ry - 6.0).abs() < f64::EPSILON);
    }

    #[test]
    fn blit_clips_to_battle_view_not_hud_strip() {
        let land = super::super::tests::bare_land("TEMPERATE", vec![]);
        let frame = Image::new(4, 4, vec![255; 4 * 4 * 4]);
        let sprite = Alphas::recipe(0, (1, 1)).to_sprite(1.0, 1.0);
        let mut c = Canvas::new();
        let (wx, wy) = land.world(1, 1);
        for (w, h) in [(1280, 960), (1820, 1090), (496, 240)] {
            c.resize(w, h);
            c.clear([50, 50, 50, 255]);
            let cam = (
                wx + ORIGIN_X - c.field_width(),
                wy + ORIGIN_Y - ALPHA_LIFT - h as i32,
            );
            blit_alpha(&mut c, &View::unlit(&land, cam, 0), &sprite, &frame);
            let boundary = ((h - 1) * c.w + c.field_width() as usize) * 4;
            assert_eq!(&c.pixels[boundary - 4..boundary], &[100, 100, 100, 255]);
            assert_eq!(&c.pixels[boundary..boundary + 4], &[50, 50, 50, 255]);
        }
    }

    fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
        let header_end = 8 + frames.len() * 24;
        let mut payloads = Vec::new();
        for pixels in frames {
            let offset = (header_end + payloads.len()) as i32;
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&w.to_le_bytes());
            bytes.extend_from_slice(&h.to_le_bytes());
            bytes.push(1);
            bytes.extend_from_slice(&[0, 0, 0]);
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            payloads.extend_from_slice(pixels);
        }
        bytes.extend_from_slice(&payloads);
        bytes
    }
}
