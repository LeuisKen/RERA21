//! Resizable RGBA8 software canvas and image blit helpers.

pub(crate) mod depth;
mod mobile;
pub(crate) mod shade;
pub(crate) use mobile::MobileRaster;

const CANVAS_W: usize = 1280;
const CANVAS_H: usize = 960;
const FONT_W: i32 = 5;
const FONT_H: i32 = 7;
const FONT_ADV: i32 = 6;
/// Ground-shadow alpha baked by art. It halves the ground; body pixels stay above this.
pub(crate) const SHADOW_A: u8 = 128;
/// Material codes: 0 indexed, 1..=253 directional, 254 lamp, 255 unlit.
pub(crate) const EMISSIVE: u8 = 254;

/// Packed RGBA bytes as whole pixels. An incomplete pixel at the end is left out.
pub(crate) fn as_pixels(bytes: &[u8]) -> &[[u8; 4]] {
    bytes.as_chunks().0
}

/// The mutable form of [`as_pixels`].
pub(crate) fn as_pixels_mut(bytes: &mut [u8]) -> &mut [[u8; 4]] {
    bytes.as_chunks_mut().0
}

/// Owned RGBA8 image buffer.
#[derive(Clone, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u8>,
    // Optional material plane. Empty for ordinary terrain and UI sprites.
    material: Vec<u8>,
    coverage: Box<[(u16, u16)]>,
    // Fully transparent rows above and below the indexed body and its shadow.
    // Keep the sheet origin and offsets for depth clipping and picking.
    empty_rows: (u16, u16),
    /// Exclusive bottom of the posed model relative to its pivot. Independent
    /// of canvas padding, transparent pixels and the separate ground shadow.
    pub(crate) model_top: i32,
    pub(crate) model_bottom: Option<i32>,
    /// Exclusive crop bottom relative to this canvas, excluding the shadow.
    pub(crate) shp_bottom: Option<i32>,
    relief: Option<std::sync::Arc<depth::Relief>>,
}

impl Image {
    pub fn new(w: usize, h: usize, mut pixels: Vec<u8>) -> Self {
        let need = w.saturating_mul(h).saturating_mul(4);
        if pixels.len() != need {
            pixels.resize(need, 0);
        }
        Self {
            w,
            h,
            pixels,
            coverage: Box::default(),
            empty_rows: (0, 0),
            material: Vec::new(),
            model_bottom: None,
            model_top: 0,
            shp_bottom: None,
            relief: None,
        }
    }

    /// Index the nontransparent extent only after the sprite is finalized.
    /// Holes inside each interval still use the ordinary per-pixel alpha test.
    pub(crate) fn index_coverage(&mut self) {
        if self.w == 0 || self.w > u16::MAX as usize {
            return;
        }
        self.coverage = self
            .pixels
            .chunks_exact(self.w * 4)
            .map(|row| {
                let mut pixels = as_pixels(row).iter();
                let Some(left) = pixels.position(|p| p[3] != 0) else {
                    return (0, 0);
                };
                let end = pixels
                    .rposition(|p| p[3] != 0)
                    .map_or(left + 1, |i| left + i + 2);
                (left as u16, end as u16)
            })
            .collect();
        // Clipping may remove additional pixels, never expose new ones.
        let spans = &*self.coverage;
        let top = spans
            .iter()
            .position(|&(_, end)| end != 0)
            .unwrap_or(spans.len());
        let bottom = spans
            .iter()
            .rev()
            .position(|&(_, end)| end != 0)
            .unwrap_or(0);
        self.empty_rows = (
            u16::try_from(top).unwrap_or(0),
            u16::try_from(bottom).unwrap_or(0),
        );
    }

    #[inline]
    pub(crate) fn covered_span(&self, row: usize, start: usize, end: usize) -> (usize, usize) {
        match self.coverage.get(row) {
            Some(&(left, right)) => (start.max(left as usize), end.min(right as usize)),
            None => (start, end),
        }
    }

    pub(crate) fn mark_unlit(&mut self, x: usize, y: usize, unlit: bool) {
        if x >= self.w || y >= self.h {
            return;
        }
        if self.material.is_empty() {
            if !unlit {
                return;
            }
            self.material.resize(self.w * self.h, 0);
        }
        self.material[y * self.w + x] = if unlit { 255 } else { 0 };
    }

    pub(crate) fn mark_emissive(&mut self, at: usize) {
        if self.material.is_empty() {
            self.material.resize(self.w * self.h, 0);
        }
        self.material[at] = EMISSIVE;
    }

    /// A covered pixel takes the top layer's lighting data, including voxel normals.
    pub(crate) fn copy_material(&mut self, dst: usize, src: &Image, at: usize, unlit: bool) {
        let value = if unlit {
            255
        } else {
            src.material.get(at).copied().unwrap_or(0)
        };
        if self.material.is_empty() {
            // Indexed voxel colours still own their material at zero gain
            // code, so a composite keeps the plane for later overlays.
            if value == 0 && src.material.is_empty() {
                return;
            }
            self.material.resize(self.w * self.h, 0);
        }
        self.material[dst] = value;
    }

    pub(crate) fn storage_bytes(&self) -> usize {
        self.pixels.len()
            + self.material.len()
            + std::mem::size_of_val(&*self.coverage)
            + self.relief.as_ref().map_or(0, |r| r.bytes())
    }

    pub(crate) fn with_normals(mut self, material: Vec<u8>) -> Self {
        assert_eq!(material.len(), self.w * self.h);
        self.material = material;
        self
    }
}

/// RGBA8 drawing surface in logical pixels.
#[derive(Clone, Debug)]
pub struct Canvas {
    pub(crate) labels: crate::menu::font::Labels,
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub(crate) fn resize(&mut self, w: usize, h: usize) {
        if (self.w, self.h) != (w, h) {
            self.w = w;
            self.h = h;
            self.pixels.resize(w * h * 4, 0);
            self.labels.clear();
        }
    }

    /// World buffers reserve the same right gutter as the native sidebar.
    /// This lets a 1:1 battlefield render straight into the output canvas.
    #[inline]
    pub(crate) fn field_width(&self) -> i32 {
        self.w.saturating_sub(168) as i32
    }

    pub(crate) fn field_size(&self) -> (i32, i32) {
        (self.field_width(), self.h as i32)
    }

    pub fn new() -> Self {
        Self {
            labels: Default::default(),
            w: CANVAS_W,
            h: CANVAS_H,
            pixels: vec![0; CANVAS_W * CANVAS_H * 4],
        }
    }

    pub fn clear(&mut self, c: [u8; 4]) {
        self.labels.clear();
        for px in as_pixels_mut(&mut self.pixels) {
            px.copy_from_slice(&c);
        }
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
        if c[3] == 0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = clip_bounds(x, y, w, h, self.w, self.h) else {
            return;
        };
        let opaque = c[3] == 255;
        for py in y0..y1 {
            let row = py as usize * self.w * 4;
            for px in x0..x1 {
                let i = row + px as usize * 4;
                let dst = &mut self.pixels[i..i + 4];
                if opaque {
                    dst.copy_from_slice(&c);
                } else {
                    blend_over(dst, &c);
                }
            }
        }
    }

    pub fn outline(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        if w == 1 && h == 1 {
            self.put(x, y, c);
            return;
        }
        if h == 1 {
            self.h_line(x, y, w, c);
            return;
        }
        if w == 1 {
            self.v_line(x, y, h, c);
            return;
        }
        self.h_line(x, y, w, c);
        self.h_line(x, y + h - 1, w, c);
        self.v_line(x, y + 1, h - 2, c);
        self.v_line(x + w - 1, y + 1, h - 2, c);
    }

    pub fn blit(&mut self, img: &Image, x: i32, y: i32) {
        self.blit_flash(img, x, y, 0);
    }

    /// Body blit with optional target-click extraLight (`flash_q8` in Q8).
    ///
    /// `flash_q8 == 0` reuses the ordinary zero-alloc opaque-row fast path.
    /// Transparent pixels stay skipped; ground shadows (`RGB=0`, `α≤SHADOW_A`) are
    /// blended unchanged. Body RGB uses `c + c*q8/256` (palette extraLight);
    /// alpha is preserved. Does not rewrite palette caches or allocate.
    pub fn blit_flash(&mut self, img: &Image, x: i32, y: i32, flash_q8: u8) {
        self.blit_modulated(img, x, y, [4096 + u32::from(flash_q8) * 16; 3].into(), 0);
    }

    /// Per-channel diffuse multiplier in Q12. Never changes alpha or the source sprite.
    pub(crate) fn blit_gain(
        &mut self,
        img: &Image,
        x: i32,
        y: i32,
        gain: impl Into<crate::lighting::BodyLight>,
    ) {
        self.blit_modulated(img, x, y, gain.into(), 2048);
    }

    /// Animated palette levels truncate before blending onto the water or ground.
    pub(crate) fn blit_animation(&mut self, img: &Image, x: i32, y: i32, gain: u32) {
        self.blit_modulated(img, x, y, [gain; 3].into(), 0);
    }

    /// Brighten what is already drawn in proportion to the mask's alpha. A
    /// dark hull keeps its contrast, unlike under a white overlay.
    pub(crate) fn blit_glow(&mut self, mask: &Image, x: i32, y: i32) {
        let Some((x0, y0, x1, y1)) =
            clip_bounds(x, y, mask.w as i32, mask.h as i32, self.w, self.h)
        else {
            return;
        };
        let span = (x1 - x0) as usize * 4;
        for py in y0..y1 {
            let to = (py as usize * self.w + x0 as usize) * 4;
            let from = ((py - y) as usize * mask.w + (x0 - x) as usize) * 4;
            let row = as_pixels_mut(&mut self.pixels[to..to + span]);
            let gains = as_pixels(&mask.pixels[from..from + span]);
            for (dst, src) in row.iter_mut().zip(gains) {
                let gain = 255 + u32::from(src[3]);
                for c in &mut dst[..3] {
                    *c = (u32::from(*c) * gain / 255).min(255) as u8;
                }
            }
        }
    }

    fn blit_modulated(
        &mut self,
        img: &Image,
        x: i32,
        y: i32,
        light: crate::lighting::BodyLight,
        bias: u32,
    ) {
        self.blit_lit::<false>(img, x, y, light, bias, 255, None);
    }

    pub(crate) fn blit_mobile(
        &mut self,
        img: &Image,
        (x, y): (i32, i32),
        light: crate::lighting::BodyLight,
        opacity: u8,
        cache: &mut MobileRaster,
    ) {
        if opacity != 255 || img.model_bottom.is_none() || img.material.is_empty() {
            self.blit_faded(img, x, y, light, opacity);
            return;
        }
        if cache.try_blit(self, img, (x, y), light) {
            return;
        }
        self.blit_gain(img, x, y, light);
    }

    /// Fade only the body. The cached sprite and ground shadow remain unchanged.
    pub(crate) fn blit_faded(
        &mut self,
        img: &Image,
        x: i32,
        y: i32,
        light: impl Into<crate::lighting::BodyLight>,
        opacity: u8,
    ) {
        if opacity == 255 {
            self.blit_gain(img, x, y, light);
        } else {
            self.blit_lit::<true>(img, x, y, light.into(), 2048, opacity, None);
        }
    }

    fn blit_masked(
        &mut self,
        img: &Image,
        (x, y): (i32, i32),
        light: crate::lighting::BodyLight,
        opacity: u8,
        mask: &mut depth::Occlusion,
    ) {
        if opacity == 255 {
            self.blit_lit::<false>(img, x, y, light, 2048, 255, Some(mask));
        } else {
            self.blit_lit::<true>(img, x, y, light, 2048, opacity, Some(mask));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_lit<const FADE: bool>(
        &mut self,
        img: &Image,
        x: i32,
        y: i32,
        light: crate::lighting::BodyLight,
        bias: u32,
        opacity: u8,
        mut mask: Option<&mut depth::Occlusion>,
    ) {
        let alpha = |value: u8| {
            if FADE {
                ((u32::from(value) * u32::from(opacity) + 127) / 255) as u8
            } else {
                value
            }
        };
        let gain = light.sprite;
        let sprite_bias = if light.emissive.is_some() { 0 } else { bias };
        let lamps = light.emissive.map_or(gain, |g| [g; 3]);
        if img.w == 0 || img.h == 0 {
            return;
        }
        let iw = img.w as i32;
        let ih = img.h as i32;
        let cw = self.w as i32;
        let ch = self.h as i32;

        let (top, bottom) = img.empty_rows;
        let dst_x0 = x.max(0);
        let dst_y0 = y.saturating_add(i32::from(top)).max(0);
        let dst_x1 = x.saturating_add(iw).min(cw);
        let dst_y1 = y.saturating_add(ih - i32::from(bottom)).min(ch);
        if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
            return;
        }

        let src_x0 = dst_x0 - x;
        let src_y0 = dst_y0 - y;
        let copy_w = dst_x1 - dst_x0;

        for row in 0..(dst_y1 - dst_y0) {
            let sy = (src_y0 + row) as usize;
            let dy = (dst_y0 + row) as usize;
            let (left, right) = img.covered_span(sy, src_x0 as usize, (src_x0 + copy_w) as usize);
            if left >= right {
                continue;
            }
            let src_off = (sy * img.w + left) * 4;
            let dst_off = (dy * self.w + dst_x0 as usize + (left - src_x0 as usize)) * 4;
            let bytes = (right - left) * 4;
            let src_row = &img.pixels[src_off..src_off + bytes];
            let src_row = match mask.as_deref_mut() {
                Some(mask) => mask.visible_row(src_off, src_row),
                None => src_row,
            };
            let dst_row = &mut self.pixels[dst_off..dst_off + bytes];

            // Designation applies a packed colour mask only to body pixels.
            // The depth pass already removed all covered source runs.
            if let Some(mask) = light.designation
                && img.material.is_empty()
            {
                for (s, d) in as_pixels(src_row).iter().zip(as_pixels_mut(dst_row)) {
                    if s[3] == 0 {
                        continue;
                    }
                    if is_ground_shadow(s) {
                        blend_over(d, s);
                        continue;
                    }
                    let channel = |i: usize| {
                        (((u32::from(s[i]) * gain[i] + sprite_bias) >> 12).min(255) as u8) | mask[i]
                    };
                    blend_over(d, &[channel(0), channel(1), channel(2), alpha(s[3])]);
                }
                continue;
            }
            if !img.material.is_empty() {
                let material = &img.material[src_off / 4..src_off / 4 + bytes / 4];
                for ((s, d), &m) in as_pixels(src_row)
                    .iter()
                    .zip(as_pixels_mut(dst_row))
                    .zip(material)
                {
                    if s[3] == 0 {
                        continue;
                    }
                    if m == 255 || is_ground_shadow(s) {
                        blend_over(d, s);
                        continue;
                    }
                    let (g, bias) = match m {
                        0 => (gain, sprite_bias),
                        EMISSIVE => (lamps, sprite_bias),
                        _ => (light.voxel(m), bias),
                    };
                    let mask = light.designation.unwrap_or([0; 3]);
                    let rgb =
                        |i: usize| ((u32::from(s[i]) * g[i] + bias) >> 12).min(255) as u8 | mask[i];
                    let pixel = [rgb(0), rgb(1), rgb(2), alpha(s[3])];
                    if pixel[3] == 255 {
                        d.copy_from_slice(&pixel);
                    } else {
                        blend_over(d, &pixel);
                    }
                }
                continue;
            }
            // Only the visible row is authoritative: the depth pass may have
            // punched holes into an otherwise opaque sprite.
            if !FADE && row_fully_opaque(src_row) {
                if gain == [4096; 3] {
                    dst_row.copy_from_slice(src_row);
                } else {
                    shade_opaque_row(src_row, dst_row, gain, sprite_bias);
                }
                continue;
            }
            if !FADE && gain == [4096; 3] {
                for (s, d) in as_pixels(src_row).iter().zip(as_pixels_mut(dst_row)) {
                    blend_over(d, s);
                }
                continue;
            }

            for (s, d) in as_pixels(src_row).iter().zip(as_pixels_mut(dst_row)) {
                if s[3] == 0 {
                    continue;
                }
                if is_ground_shadow(s) {
                    blend_over(d, s);
                    continue;
                }
                let lit = [
                    ((u32::from(s[0]) * gain[0] + sprite_bias) >> 12).min(255) as u8,
                    ((u32::from(s[1]) * gain[1] + sprite_bias) >> 12).min(255) as u8,
                    ((u32::from(s[2]) * gain[2] + sprite_bias) >> 12).min(255) as u8,
                    alpha(s[3]),
                ];
                if lit[3] == 255 {
                    d.copy_from_slice(&lit);
                } else {
                    blend_over(d, &lit);
                }
            }
        }
    }

    pub fn text(&mut self, s: &str, x: i32, y: i32, size: u32, c: [u8; 4]) {
        if size == 0 {
            return;
        }
        if self.labels.active {
            let width = (self.w as i32).saturating_sub(x);
            crate::menu::font::label(self, s, x, y, width, size, false, c);
            return;
        }
        self.bitmap_text(s, x, y, size, c);
    }

    pub(crate) fn bitmap_text(&mut self, s: &str, x: i32, y: i32, size: u32, c: [u8; 4]) {
        let size = size as i32;
        let mut cursor = x;
        for ch in s.chars() {
            let ch = ch.to_ascii_uppercase();
            if let Some(rows) = glyph(ch) {
                for gy in 0..FONT_H {
                    let (y0, y1) = span(gy, FONT_H, size);
                    if y1 <= y0 {
                        continue;
                    }
                    let bits = rows[gy as usize];
                    for gx in 0..FONT_W {
                        if bits & (1 << (FONT_W - 1 - gx)) == 0 {
                            continue;
                        }
                        let (x0, x1) = span(gx, FONT_W, size * FONT_W / FONT_H);
                        if x1 <= x0 {
                            continue;
                        }
                        self.rect(cursor + x0, y + y0, x1 - x0, y1 - y0, c);
                    }
                }
            }
            cursor = cursor.saturating_add(size * FONT_ADV / FONT_H);
        }
    }

    fn put(&mut self, x: i32, y: i32, c: [u8; 4]) {
        if x < 0 || y < 0 {
            return;
        }
        let x = x as usize;
        let y = y as usize;
        if x >= self.w || y >= self.h {
            return;
        }
        let i = (y * self.w + x) * 4;
        blend_over(&mut self.pixels[i..i + 4], &c);
    }

    fn h_line(&mut self, x: i32, y: i32, w: i32, c: [u8; 4]) {
        self.rect(x, y, w, 1, c);
    }

    fn v_line(&mut self, x: i32, y: i32, h: i32, c: [u8; 4]) {
        self.rect(x, y, 1, h, c);
    }
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new()
    }
}

/// Keep the Q12 transform independent of the destination so the compiler
/// can process a row in parallel. No cached colours survive a light change.
fn shade_opaque_row(src: &[u8], dst: &mut [u8], gain: [u32; 3], bias: u32) {
    let channel = |c: u8, g: u32| ((u32::from(c) * g + bias) >> 12).min(255) as u8;
    for (s, d) in as_pixels(src).iter().zip(as_pixels_mut(dst)) {
        d[0] = channel(s[0], gain[0]);
        d[1] = channel(s[1], gain[1]);
        d[2] = channel(s[2], gain[2]);
        d[3] = 255;
    }
}

fn row_fully_opaque(row: &[u8]) -> bool {
    as_pixels(row).iter().all(|p| p[3] == 255)
}

fn is_ground_shadow(px: &[u8]) -> bool {
    px[0] == 0 && px[1] == 0 && px[2] == 0 && px[3] > 0 && px[3] <= SHADOW_A
}

/// `c + c*q8/256` saturating — matches palette `diffuse += extraLight * diffuse`.
#[cfg(test)]
fn lighten_channel(c: u8, q8: u8) -> u8 {
    let c = u16::from(c);
    let add = (c * u16::from(q8)) / 256;
    (c + add).min(255) as u8
}

/// Porter-Duff source-over for straight (non-premultiplied) RGBA8.
///
/// Fast paths: source α=0 keeps destination; source α=255 copies; destination
/// α=0 keeps source (including α); opaque destination blends RGB only.
fn blend_over(dst: &mut [u8], src: &[u8]) {
    let src_a = src[3];
    if src_a == 0 {
        return;
    }
    if src_a == 255 {
        dst.copy_from_slice(src);
        return;
    }
    let sa = u32::from(src_a);
    let da = u32::from(dst[3]);
    if da == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let inv = 255 - sa;
    if da == 255 {
        // Opaque destination: blend RGB only; alpha stays 255.
        dst[0] = ((u32::from(src[0]) * sa + u32::from(dst[0]) * inv) / 255) as u8;
        dst[1] = ((u32::from(src[1]) * sa + u32::from(dst[1]) * inv) / 255) as u8;
        dst[2] = ((u32::from(src[2]) * sa + u32::from(dst[2]) * inv) / 255) as u8;
        dst[3] = 255;
        return;
    }
    // Semi-over-semi: unquantized denom = sa*255 + da*inv; RGB/A round to nearest.
    let denom = sa * 255 + da * inv;
    if denom == 0 {
        return;
    }
    for k in 0..3 {
        let s = u32::from(src[k]);
        let d = u32::from(dst[k]);
        let num = s * sa * 255 + d * da * inv;
        dst[k] = ((num + denom / 2) / denom).min(255) as u8;
    }
    dst[3] = ((denom + 127) / 255).min(255) as u8;
}

fn clip_bounds(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cw: usize,
    ch: usize,
) -> Option<(i32, i32, i32, i32)> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let cw = cw as i32;
    let ch = ch as i32;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = x.saturating_add(w).min(cw);
    let y1 = y.saturating_add(h).min(ch);
    if x0 >= x1 || y0 >= y1 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn span(i: i32, n: i32, total: i32) -> (i32, i32) {
    if n <= 0 || total <= 0 {
        return (0, 0);
    }
    (i * total / n, (i + 1) * total / n)
}

/// Original 5×7 ASCII bitmaps (rows top→bottom, bit4 = leftmost).
fn glyph(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        '"' => [0b01010, 0b01010, 0b01010, 0, 0, 0, 0],
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '$' => [
            0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100,
        ],
        '%' => [
            0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011,
        ],
        '&' => [
            0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101,
        ],
        '\'' => [0b00100, 0b00100, 0b00100, 0, 0, 0, 0],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '*' => [0b00000, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        ',' => [0, 0, 0, 0, 0b00100, 0b00100, 0b01000],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0, 0b00100],
        '/' => [
            0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        ':' => [0, 0b00100, 0, 0, 0, 0b00100, 0],
        ';' => [0, 0b00100, 0, 0, 0b00100, 0b00100, 0b01000],
        '<' => [
            0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010,
        ],
        '=' => [0, 0b11111, 0, 0b11111, 0, 0, 0],
        '>' => [
            0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000,
        ],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        '@' => [
            0b01110, 0b10001, 0b10111, 0b10101, 0b10110, 0b10000, 0b01110,
        ],
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00001, 0b00001, 0b00001, 0b00001, 0b10001, 0b10001, 0b01110,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10001, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01110, 0b10001, 0b10000, 0b01110, 0b00001, 0b10001, 0b01110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '[' => [
            0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110,
        ],
        '\\' => [
            0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001,
        ],
        ']' => [
            0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110,
        ],
        '^' => [0b00100, 0b01010, 0b10001, 0, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        '`' => [0b01000, 0b00100, 0, 0, 0, 0, 0],
        '{' => [
            0b00010, 0b00100, 0b00100, 0b01000, 0b00100, 0b00100, 0b00010,
        ],
        '|' => [
            0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        '}' => [
            0b01000, 0b00100, 0b00100, 0b00010, 0b00100, 0b00100, 0b01000,
        ],
        '~' => [0, 0b01000, 0b10101, 0b00010, 0, 0, 0],
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
