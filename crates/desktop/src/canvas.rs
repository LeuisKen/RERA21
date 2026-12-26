//! Fixed-size RGBA8 software canvas and image blit helpers.

pub(crate) mod depth;
pub(crate) mod shade;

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

/// Fixed 1280×960 RGBA8 drawing surface.
#[derive(Clone, Debug)]
pub struct Canvas {
    pub(crate) labels: crate::menu::font::Labels,
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u8>,
}

impl Canvas {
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

        let dst_x0 = x.max(0);
        let dst_y0 = y.max(0);
        let dst_x1 = x.saturating_add(iw).min(cw);
        let dst_y1 = y.saturating_add(ih).min(ch);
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
mod tests {
    use super::*;

    fn px(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
        let i = (y * c.w + x) * 4;
        [
            c.pixels[i],
            c.pixels[i + 1],
            c.pixels[i + 2],
            c.pixels[i + 3],
        ]
    }

    #[test]
    fn indexed_opaque_rows_resample_light_after_clipping_and_palette_changes() {
        let mut rgba = vec![];
        for v in 0..=255u8 {
            rgba.extend([v, 255 - v, v.wrapping_mul(37), 255]);
        }
        let mut img = Image::new(256, 1, rgba);
        img.index_coverage();
        let mut c = Canvas::new();
        for left in [0, 1, 17, 215] {
            for gain in [[3101, 4070, 4697], [0, 65535, 2048], [4096; 3], [1719; 3]] {
                for bias in [0, 2048] {
                    c.blit_modulated(&img, -(left as i32), 0, gain.into(), bias);
                    for x in left..img.w {
                        let mut expected = [255; 4];
                        for channel in 0..3 {
                            let v = u32::from(img.pixels[4 * x + channel]);
                            expected[channel] = ((v * gain[channel] + bias) / 4096).min(255) as u8;
                        }
                        assert_eq!(px(&c, x - left, 0), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn cropped_map_rows_match_full_padding_for_clipping_lighting_and_fades() {
        let mut raw = Image::new(17, 9, vec![]);
        for y in 1..8 {
            for x in y..17 - y {
                let offset = (y * 17 + x) * 4;
                let a = match y {
                    3 if x != 8 => 0,
                    5 => 255,
                    _ => [0, 255, 82, 255][(x + y) % 4],
                };
                raw.pixels[offset..offset + 4].copy_from_slice(&[93, 112, 67, a]);
            }
        }
        let mut cached = raw.clone();
        cached.index_coverage();
        assert_eq!(cached.covered_span(0, 0, 17), (0, 0));
        assert_eq!(cached.covered_span(3, 0, 17), (8, 9));
        for x in -17..22 {
            for y in [-7, -1, 0, 6, 10] {
                let render = |image: &Image| {
                    let mut c = Canvas {
                        labels: Default::default(),
                        w: 22,
                        h: 11,
                        pixels: [45, 73, 151, 255].repeat(22 * 11),
                    };
                    c.blit(image, x, y);
                    c.blit_gain(image, x - 1, y, [4000, 5070, 1040]);
                    c.blit_gain(image, x + 1, y - 2, [5070, 4096, 1800]);
                    c.blit_faded(image, x + 1, y + 1, [4096; 3], 127);
                    c.pixels
                };
                assert_eq!(render(&cached), render(&raw), "clipped at {x},{y}");
            }
        }
    }

    #[test]
    fn indexed_transparency_preserves_empty_rows_single_pixels_and_clipped_edges() {
        let mut image = Image::new(7, 4, vec![]);
        for (i, alpha) in [(7, 255), (10, 128), (13, 1), (19, 255), (21, 33), (26, 128)] {
            image.pixels[i * 4..i * 4 + 4].copy_from_slice(&[160, 100, 77, alpha]);
        }
        let mut indexed = image.clone();
        indexed.index_coverage();
        assert_eq!(&*indexed.coverage, &[(0, 0), (0, 7), (5, 6), (0, 6)]);
        for x in [-5, -1, 0, 1277] {
            for y in [-2, 0, 958] {
                let mut a = Canvas::new();
                let mut b = Canvas::new();
                a.blit_gain(&image, x, y, [3700, 4100, 2000]);
                b.blit_gain(&indexed, x, y, [3700, 4100, 2000]);
                assert!(a.pixels == b.pixels);
            }
        }
    }

    #[test]
    fn new_canvas_is_fixed_size() {
        let c = Canvas::new();
        assert_eq!(c.w, 1280);
        assert_eq!(c.h, 960);
        assert_eq!(c.pixels.len(), 1280 * 960 * 4);
    }

    #[test]
    fn clear_fills_every_pixel() {
        let mut c = Canvas::new();
        c.clear([1, 2, 3, 255]);
        assert_eq!(px(&c, 0, 0), [1, 2, 3, 255]);
        assert_eq!(px(&c, 1279, 959), [1, 2, 3, 255]);
        assert_eq!(px(&c, 640, 480), [1, 2, 3, 255]);
    }

    #[test]
    fn rect_clips_all_four_edges() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        c.rect(-4, -3, 10, 8, [9, 8, 7, 255]);
        assert_eq!(px(&c, 0, 0), [9, 8, 7, 255]);
        assert_eq!(px(&c, 5, 4), [9, 8, 7, 255]);
        assert_eq!(px(&c, 6, 0), [0, 0, 0, 255]);
        assert_eq!(px(&c, 0, 5), [0, 0, 0, 255]);

        c.rect(1275, 955, 20, 20, [4, 5, 6, 255]);
        assert_eq!(px(&c, 1279, 959), [4, 5, 6, 255]);
        assert_eq!(px(&c, 1274, 959), [0, 0, 0, 255]);
    }

    #[test]
    fn glow_scales_the_canvas_and_clips_at_its_edges() {
        let mut c = Canvas::new();
        c.clear([40, 100, 200, 255]);
        let mask = Image::new(
            3,
            1,
            vec![255, 255, 255, 0, 255, 255, 255, 51, 255, 255, 255, 255],
        );
        c.blit_glow(&mask, 4, 0);
        assert_eq!(px(&c, 4, 0), [40, 100, 200, 255]);
        assert_eq!(px(&c, 5, 0), [48, 120, 240, 255]);
        assert_eq!(px(&c, 6, 0), [80, 200, 255, 255]);
        c.blit_glow(&mask, -2, 1);
        assert_eq!(
            (px(&c, 0, 1), px(&c, 1, 1)),
            ([80, 200, 255, 255], [40, 100, 200, 255])
        );
        c.blit_glow(&mask, 1278, 959);
        assert_eq!(px(&c, 1279, 959), [48, 120, 240, 255]);
        c.blit_glow(&mask, 1280, 0);
    }

    #[test]
    fn outline_is_hollow_one_pixel() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 0]);
        c.outline(10, 10, 5, 4, [255, 0, 0, 255]);
        assert_eq!(px(&c, 10, 10), [255, 0, 0, 255]);
        assert_eq!(px(&c, 14, 13), [255, 0, 0, 255]);
        assert_eq!(px(&c, 11, 11), [0, 0, 0, 0]);
        assert_eq!(px(&c, 12, 12), [0, 0, 0, 0]);
    }

    #[test]
    fn blit_skips_transparent_and_fast_copies_opaque_rows() {
        let mut c = Canvas::new();
        c.clear([7, 7, 7, 255]);

        let mut pixels = Vec::new();
        // row 0: fully opaque red
        for _ in 0..3 {
            pixels.extend_from_slice(&[255, 0, 0, 255]);
        }
        // row 1: mixed — transparent center
        pixels.extend_from_slice(&[0, 255, 0, 255]);
        pixels.extend_from_slice(&[0, 0, 0, 0]);
        pixels.extend_from_slice(&[0, 0, 255, 255]);

        let img = Image::new(3, 2, pixels);
        c.blit(&img, 2, 2);
        assert_eq!(px(&c, 2, 2), [255, 0, 0, 255]);
        assert_eq!(px(&c, 4, 2), [255, 0, 0, 255]);
        assert_eq!(px(&c, 2, 3), [0, 255, 0, 255]);
        assert_eq!(px(&c, 3, 3), [7, 7, 7, 255]);
        assert_eq!(px(&c, 4, 3), [0, 0, 255, 255]);
    }

    #[test]
    fn mirage_opacity_preserves_body_lighting_and_cached_pixels() {
        let mut c = Canvas::new();
        for img in [
            Image::new(1, 1, vec![200, 40, 80, 255]),
            Image::new(1, 1, vec![200, 40, 80, 255]).with_normals(vec![0]),
        ] {
            c.clear([0, 0, 0, 255]);
            c.blit_faded(&img, 0, 0, [2048, 4096, 4096], 128);
            assert_eq!(px(&c, 0, 0), [50, 20, 40, 255]);
            assert_eq!(img.pixels, [200, 40, 80, 255]);
        }
    }

    #[test]
    fn blit_flash_lights_body_skips_shadow_and_restores_via_zero() {
        let mut c = Canvas::new();
        c.clear([10, 10, 10, 255]);
        // 2×2: opaque body, transparent, semi body, ground shadow.
        let img = Image::new(
            2,
            2,
            vec![
                100, 50, 0, 255, // body
                0, 0, 0, 0, // transparent
                80, 40, 20, 128, // semi
                0, 0, 0, SHADOW_A, // shadow
            ],
        );
        c.blit_flash(&img, 1, 1, 128);
        // 100 + 100*128/256 = 150
        assert_eq!(px(&c, 1, 1), [150, 75, 0, 255]);
        assert_eq!(px(&c, 2, 1), [10, 10, 10, 255], "transparent keeps dst");
        // lit semi then blend-over opaque dst
        let lit_r = lighten_channel(80, 128);
        let lit_g = lighten_channel(40, 128);
        let lit_b = lighten_channel(20, 128);
        let mut expect = [10, 10, 10, 255];
        blend_over(&mut expect, &[lit_r, lit_g, lit_b, 128]);
        assert_eq!(px(&c, 1, 2), expect);
        // Shadow unchanged RGB/A path (blended as original black).
        let mut shadow_dst = [10, 10, 10, 255];
        blend_over(&mut shadow_dst, &[0, 0, 0, SHADOW_A]);
        assert_eq!(px(&c, 2, 2), shadow_dst);

        // flash_q8=0 restores ordinary blit colors (no lighten).
        let mut plain = Canvas::new();
        plain.clear([10, 10, 10, 255]);
        plain.blit(&img, 1, 1);
        let mut zero = Canvas::new();
        zero.clear([10, 10, 10, 255]);
        zero.blit_flash(&img, 1, 1, 0);
        assert_eq!(zero.pixels, plain.pixels);
    }

    #[test]
    fn blit_flash_clips_edges_like_blit() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        let img = Image::new(4, 4, [40, 40, 40, 255].repeat(16));
        c.blit_flash(&img, -2, -1, 128);
        // 40 + 40*128/256 = 60
        assert_eq!(px(&c, 0, 0), [60, 60, 60, 255]);
        assert_eq!(px(&c, 1, 2), [60, 60, 60, 255]);
        assert_eq!(px(&c, 2, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn blit_clips_when_partially_offscreen() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        let img = Image::new(4, 4, [11, 22, 33, 255].repeat(16));
        c.blit(&img, -2, -1);
        assert_eq!(px(&c, 0, 0), [11, 22, 33, 255]);
        assert_eq!(px(&c, 1, 2), [11, 22, 33, 255]);
        assert_eq!(px(&c, 2, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn rect_blends_semitransparent_over_opaque_destination() {
        let mut c = Canvas::new();
        c.clear([100, 50, 0, 255]);
        c.rect(3, 4, 2, 1, [0, 0, 200, 128]);
        // opaque-dst path: (s*sa + d*inv) / 255, alpha stays 255
        assert_eq!(px(&c, 3, 4), [49, 24, 100, 255]);
        assert_eq!(px(&c, 4, 4), [49, 24, 100, 255]);
        assert_eq!(px(&c, 5, 4), [100, 50, 0, 255]);
        assert_eq!(px(&c, 3, 5), [100, 50, 0, 255]);
    }

    #[test]
    fn transparent_source_keeps_destination_color_and_alpha() {
        let mut c = Canvas::new();
        c.clear([9, 8, 7, 200]);
        c.rect(1, 1, 3, 2, [255, 0, 0, 0]);
        assert_eq!(px(&c, 1, 1), [9, 8, 7, 200]);

        let img = Image::new(1, 1, vec![1, 2, 3, 0]);
        c.blit(&img, 10, 10);
        assert_eq!(px(&c, 10, 10), [9, 8, 7, 200]);

        c.outline(20, 20, 1, 1, [4, 5, 6, 0]);
        assert_eq!(px(&c, 20, 20), [9, 8, 7, 200]);
    }

    #[test]
    fn transparent_destination_keeps_source_alpha() {
        // Menus clear to transparent; first draw must retain source α.
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 0]);
        c.rect(0, 0, 1, 1, [40, 50, 60, 128]);
        assert_eq!(px(&c, 0, 0), [40, 50, 60, 128]);

        let img = Image::new(1, 1, vec![10, 20, 30, 64]);
        c.blit(&img, 2, 2);
        assert_eq!(px(&c, 2, 2), [10, 20, 30, 64]);
    }

    #[test]
    fn blend_over_two_semitransparent_pixels() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 0]);
        c.rect(0, 0, 1, 1, [255, 0, 0, 128]);
        c.rect(0, 0, 1, 1, [0, 0, 255, 128]);
        // denom = 128*255 + 128*127 = 48896
        // a = round(48896/255) = 192
        // r = round((255*128*127)/48896) = 85
        // b = round((255*128*255)/48896) = 170
        assert_eq!(px(&c, 0, 0), [85, 0, 170, 192]);
    }

    #[test]
    fn clear_still_assigns_without_blending() {
        let mut c = Canvas::new();
        c.rect(0, 0, 2, 2, [255, 0, 0, 128]);
        c.clear([0, 0, 0, 0]);
        assert_eq!(px(&c, 0, 0), [0, 0, 0, 0]);
        assert_eq!(px(&c, 1, 1), [0, 0, 0, 0]);
    }

    #[test]
    fn rect_clip_still_applies_with_blended_fill() {
        let mut c = Canvas::new();
        c.clear([1, 1, 1, 255]);
        c.rect(-2, -2, 4, 4, [0, 0, 255, 128]);
        assert_eq!(px(&c, 0, 0), [0, 0, 128, 255]);
        assert_eq!(px(&c, 1, 1), [0, 0, 128, 255]);
        assert_eq!(px(&c, 2, 0), [1, 1, 1, 255]);
        assert_eq!(px(&c, 0, 2), [1, 1, 1, 255]);
    }

    #[test]
    fn text_maps_lowercase_and_respects_size_height() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 0]);
        c.text("a", 0, 0, 7, [255, 255, 255, 255]);

        let mut upper = Canvas::new();
        upper.clear([0, 0, 0, 0]);
        upper.text("A", 0, 0, 7, [255, 255, 255, 255]);
        assert_eq!(c.pixels, upper.pixels);

        let mut tall = Canvas::new();
        tall.clear([0, 0, 0, 0]);
        tall.text("A", 0, 0, 14, [255, 255, 255, 255]);
        let mut any = false;
        for y in 0..14 {
            for x in 0..10 {
                if px(&tall, x, y)[3] != 0 {
                    any = true;
                }
            }
        }
        assert!(any);
        // Glyph target height is `size`; row 14 must stay empty at origin.
        for x in 0..10 {
            assert_eq!(px(&tall, x, 14)[3], 0);
        }
    }

    #[test]
    fn text_digits_and_punctuation_draw() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 0]);
        c.text("9:!", 1, 1, 7, [1, 2, 3, 255]);
        let mut lit = 0usize;
        for y in 1..8 {
            for x in 1..20 {
                if px(&c, x, y) == [1, 2, 3, 255] {
                    lit += 1;
                }
            }
        }
        assert!(lit > 10);
    }

    #[test]
    fn image_new_resizes_pixel_buffer() {
        let img = Image::new(2, 2, vec![1, 2, 3, 4]);
        assert_eq!(img.pixels.len(), 16);
        assert_eq!(&img.pixels[..4], &[1, 2, 3, 4]);
    }

    #[test]
    fn non_positive_rect_is_noop() {
        let mut c = Canvas::new();
        c.clear([5, 5, 5, 255]);
        c.rect(10, 10, 0, 4, [9, 9, 9, 255]);
        c.rect(10, 10, 4, -1, [9, 9, 9, 255]);
        c.outline(10, 10, 0, 4, [9, 9, 9, 255]);
        assert_eq!(px(&c, 10, 10), [5, 5, 5, 255]);
    }
}
