//! Desktop text for menus, in-game controls and messages. Glyphs use system font outlines.

use crate::canvas::Canvas;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::Format;
use swash::{CacheKey, FontDataRef, FontRef, GlyphId};

const SHADOW: [u8; 4] = [0, 0, 0, 89];
const SHADOW_DX: i32 = 0;
const SHADOW_DY: i32 = 1;
/// Line step for wrapped runs: size 14 → 15 so three lines fit in ~46px.
const WRAP_LINE_GAP: i32 = 1;
/// Matches the bitmap fallback advance used by [`Canvas::text`] (`FONT_ADV / FONT_H`).
const FALLBACK_ADV_NUM: i32 = 6;
const FALLBACK_ADV_DEN: i32 = 7;

/// Draw `s` into the logical text box at `(x, y)` with max width `w` and pixel height `size`.
///
/// When `center` is true, the drawn run is horizontally centered in the box.
/// Color is caller-supplied (menu uses bright yellow). Clipping never paints past `w`.
/// Missing system fonts fall back to [`Canvas::text`].
/// Single-line only — does not wrap; see [`label_wrap`] for multi-line boxes.
#[allow(clippy::too_many_arguments)]
pub fn label(
    c: &mut Canvas,
    s: &str,
    x: i32,
    y: i32,
    w: i32,
    size: u32,
    center: bool,
    color: [u8; 4],
) {
    if size == 0 || w <= 0 || s.is_empty() {
        return;
    }
    if with_weight(c.labels.weight, |eng| {
        eng.draw(c, s, x, y, w, size, center, color, None)
    })
    .is_none()
    {
        c.bitmap_text(s, x, y, size, color);
    }
}

/// Glyphs behind the typing position that have not settled into their colour.
pub(crate) const TYPING_TAIL: usize = 8;

/// Colour of a glyph `age` places behind the newest typed one.
pub(crate) fn typing_ink([r, g, b]: [u8; 3], age: usize) -> [u8; 4] {
    if age >= TYPING_TAIL {
        return [r, g, b, 255];
    }
    // The typing highlight starts from the packed display colour.
    // Use the eight fixed-point steps before returning to the original ink.
    let opacity = (255 / TYPING_TAIL * (TYPING_TAIL - age)) as u16;
    let tint = |base: u8, shift: u32| {
        let base = (u16::from(base) >> shift) << shift;
        (base + (((255u16 - base) * opacity) >> 8)) as u8
    };
    [tint(r, 3), tint(g, 2), tint(b, 3), 255]
}

/// Draw a line up to its typing position. `typed` runs on past the last glyph
/// while the highlight fades.
#[allow(clippy::too_many_arguments)]
pub(crate) fn typed_line(
    c: &mut Canvas,
    s: &str,
    x: i32,
    y: i32,
    w: i32,
    size: u32,
    typed: usize,
    [r, g, b]: [u8; 3],
) {
    let settled = typed.saturating_sub(TYPING_TAIL);
    let end = s.char_indices().nth(settled).map_or(s.len(), |(i, _)| i);
    label(c, &s[..end], x, y, w, size, false, [r, g, b, 255]);
    let mut at = x + line_width(&s[..end], size);
    for (i, ch) in s[end..].chars().enumerate() {
        let Some(age) = typed.checked_sub(settled + i + 1) else {
            break;
        };
        let mut buf = [0; 4];
        let ch = ch.encode_utf8(&mut buf);
        label(
            c,
            ch,
            at,
            y,
            x + w - at,
            size,
            false,
            typing_ink([r, g, b], age),
        );
        at += line_width(ch, size);
    }
}

pub(crate) fn line_width(s: &str, size: u32) -> i32 {
    measured_width(s, size, Weight::Regular)
}

pub(super) fn bold_line_width(s: &str, size: u32) -> i32 {
    measured_width(s, size, Weight::Bold)
}

fn measured_width(s: &str, size: u32, weight: Weight) -> i32 {
    with_weight(weight, |eng| eng.fitting(s, size, i32::MAX).1)
        .unwrap_or_else(|| (s.chars().count() as i32).saturating_mul(fallback_advance(size)))
}

/// A missing sprite's identifier belongs to the scene, below fog and interface chrome.
pub(crate) fn world_label(c: &mut Canvas, s: &str, cx: i32, y: i32, size: u32, color: [u8; 4]) {
    let width = line_width(s, size);
    let x = cx - width / 2;
    if !with_engine(|eng| eng.paint(c, s, x, y, width, size, false, color, None, 1.0)) {
        c.bitmap_text(s, x, y, size, color);
    }
}

/// Draw wrapped text into a box of width `w` and max height `max_h`.
///
/// Uses the same glyph advances as [`label`]. Chinese / other non-word glyphs break
/// per character; ASCII words break on word boundaries; CSF `\n` / `\r\n` / `\r`
/// stay as hard breaks; overlong words split per character. Soft-wrapped lines do
/// not start with ASCII spaces. Does not re-enter the font mutex via [`label`].
#[allow(clippy::too_many_arguments)]
pub fn label_wrap(
    c: &mut Canvas,
    s: &str,
    x: i32,
    y: i32,
    w: i32,
    max_h: i32,
    size: u32,
    color: [u8; 4],
) {
    if size == 0 || w <= 0 || max_h <= 0 || s.is_empty() {
        return;
    }
    let line_h = (size as i32).saturating_add(WRAP_LINE_GAP).max(1);
    if !with_engine(|eng| eng.draw_wrapped(c, s, x, y, w, max_h, line_h, size, color)) {
        let adv = fallback_advance(size);
        let lines = wrap_plain(s, w, |_| adv);
        let box_bottom = y.saturating_add(max_h);
        for (i, line) in lines.iter().enumerate() {
            let ly = y.saturating_add((i as i32).saturating_mul(line_h));
            if ly >= box_bottom {
                break;
            }
            if !line.is_empty() {
                c.bitmap_text(line, x, ly, size, color);
            }
        }
    }
}

/// Pixel-width wrap used by loading briefings (and regression tests).
///
/// `advance` returns the horizontal advance for one printable character.
pub fn wrap_plain(s: &str, width: i32, mut advance: impl FnMut(char) -> i32) -> Vec<String> {
    if width <= 0 {
        return Vec::new();
    }
    let measured: Vec<(char, i32)> = s
        .chars()
        .map(|ch| {
            let a = if ch == '\n' || ch == '\r' {
                0
            } else {
                advance(ch).max(0)
            };
            (ch, a)
        })
        .collect();
    wrap_measured(&measured, width)
}

/// Line step used by [`label_wrap`] / [`measure_wrap`] (size + 1px gap).
pub fn wrap_line_height(size: u32) -> i32 {
    (size as i32).saturating_add(WRAP_LINE_GAP).max(1)
}

/// Measure wrapped text with the same glyph advances as [`label_wrap`].
///
/// Returns `(content_w, content_h)` for the ink box after wrapping to `max_w`.
/// Short strings shrink below `max_w`; empty / invalid inputs yield `(0, 0)`.
pub fn measure_wrap(s: &str, max_w: i32, size: u32) -> (i32, i32) {
    if size == 0 || max_w <= 0 || s.is_empty() {
        return (0, 0);
    }
    let line_h = wrap_line_height(size);
    if let Some(m) = with_engine_value(|eng| eng.measure_wrapped(s, max_w, line_h, size)) {
        return m;
    }
    let adv = fallback_advance(size);
    let lines = wrap_plain(s, max_w, |_| adv);
    measure_lines_width_height(&lines, line_h, |line| {
        (line.chars().count() as i32).saturating_mul(adv)
    })
}

fn measure_lines_width_height(
    lines: &[String],
    line_h: i32,
    mut line_width: impl FnMut(&str) -> i32,
) -> (i32, i32) {
    if lines.is_empty() {
        return (0, 0);
    }
    let width = lines
        .iter()
        .map(|line| line_width(line).max(0))
        .max()
        .unwrap_or(0);
    let height = (lines.len() as i32).saturating_mul(line_h.max(1));
    (width, height)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
    Line {
        text: std::ops::Range<usize>,
        x: i32,
        y: i32,
        w: i32,
        size: u32,
        center: bool,
        color: [u8; 4],
        bottom: Option<i32>,
        grid: i32,
    },
    Cover {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        grid: i32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Weight {
    #[default]
    Regular,
    Bold,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Labels {
    pub active: bool,
    weight: Weight,
    // All lines share a reusable UTF-8 buffer, even across a menu transition.
    text: String,
    ops: Vec<Op>,
}

impl Labels {
    #[allow(clippy::too_many_arguments)]
    fn line(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        size: u32,
        center: bool,
        color: [u8; 4],
        bottom: Option<i32>,
        grid: i32,
    ) {
        let start = self.text.len();
        self.text.push_str(text);
        self.ops.push(Op::Line {
            text: start..self.text.len(),
            x,
            y,
            w,
            size,
            center,
            color,
            bottom,
            grid,
        });
    }

    pub fn begin(&mut self) {
        self.active = true;
        self.clear();
    }
    pub(super) fn begin_bold(&mut self) {
        self.begin();
        self.weight = Weight::Bold;
    }
    pub fn clear(&mut self) {
        self.weight = Weight::Regular;
        self.text.clear();
        self.ops.clear();
    }
    fn intersects(&self, x: i32, y: i32, w: i32, h: i32, grid: i32) -> bool {
        self.ops.iter().any(|op| {
            let Op::Line {
                x: lx,
                y: ly,
                w: lw,
                size,
                grid: lg,
                ..
            } = *op
            else {
                return false;
            };
            let g = i64::from(grid);
            let l = i64::from(lg);
            i64::from(x) * l < i64::from(lx + lw) * g
                && i64::from(x + w) * l > i64::from(lx) * g
                && i64::from(y) * l < i64::from(ly + size as i32 + 4) * g
                && i64::from(y + h) * l > i64::from(ly - 1) * g
        })
    }
    pub fn cover(&mut self, x: i32, y: i32, w: i32, h: i32, grid: i32) {
        if self.active && self.intersects(x, y, w, h, grid) {
            self.ops.push(Op::Cover { x, y, w, h, grid });
        }
    }
    pub fn cursor(&mut self, img: &crate::canvas::Image, x: i32, y: i32) {
        if !self.active || !self.intersects(x, y, img.w as i32, img.h as i32, 1280) {
            return;
        }
        let w = img.w;
        let h = img.h;
        let stride = w * 4;
        for row in 0..h {
            let mut run_start: Option<usize> = None;
            for col in 0..w {
                let idx = row * stride + col * 4;
                let a = img.pixels[idx + 3];
                if a != 0 {
                    if run_start.is_none() {
                        run_start = Some(col);
                    }
                } else {
                    if let Some(start) = run_start.take() {
                        self.ops.push(Op::Cover {
                            x: x + start as i32,
                            y: y + row as i32,
                            w: (col - start) as i32,
                            h: 1,
                            grid: 1280,
                        });
                    }
                }
            }
            if let Some(start) = run_start {
                self.ops.push(Op::Cover {
                    x: x + start as i32,
                    y: y + row as i32,
                    w: (w - start) as i32,
                    h: 1,
                    grid: 1280,
                });
            }
        }
    }
}
/// Cached native-pixel layer. Only upload tiles that contained or will contain ink.
/// Static menus remain cached while their background movie keeps advancing.
pub(crate) struct Overlay {
    pub pixels: Canvas,
    last: Labels,
    touched: Vec<bool>,
    dirty: Vec<bool>,
}
const TILE: usize = 128;
impl Overlay {
    pub fn new(w: u32, h: u32) -> Self {
        let (w, h) = (w as usize, h as usize);
        let n = w.div_ceil(TILE) * h.div_ceil(TILE);
        Self {
            pixels: Canvas {
                w,
                h,
                pixels: vec![0; w * h * 4],
                labels: Labels::default(),
            },
            last: Labels::default(),
            touched: vec![false; n],
            dirty: vec![false; n],
        }
    }

    pub fn update(&mut self, labels: &Labels) -> bool {
        if self.last == *labels {
            return false;
        }
        self.last.active = labels.active;
        self.last.weight = labels.weight;
        self.last.text.clone_from(&labels.text);
        self.last.ops.clone_from(&labels.ops);
        let c = &mut self.pixels;
        let stride = c.w.div_ceil(TILE);
        self.dirty.copy_from_slice(&self.touched);
        for (index, bit) in self.touched.iter_mut().enumerate() {
            if !*bit {
                continue;
            }
            *bit = false;
            let x0 = index % stride * TILE;
            let y0 = index / stride * TILE;
            let x1 = (x0 + TILE).min(c.w);
            for y in y0..(y0 + TILE).min(c.h) {
                c.pixels[(y * c.w + x0) * 4..(y * c.w + x1) * 4].fill(0);
            }
        }
        if labels.ops.is_empty() {
            return true;
        }
        with_weight(labels.weight, |eng| {
            if eng.last_width != c.w {
                eng.glyphs.clear();
                eng.last_width = c.w;
            }
            for op in &labels.ops {
                match *op {
                    Op::Line {
                        ref text,
                        x,
                        y,
                        w,
                        size,
                        center,
                        color,
                        bottom,
                        grid,
                    } => {
                        let scale = c.w as f32 / grid as f32;
                        let px = |n: i32| (n as f32 * scale).round().max(0.0) as usize;
                        let x1 = px(x + w).min(c.w);
                        let y1 = px(y + size as i32 + 4).min(c.h);
                        for j in px(y - 1) / TILE..y1.div_ceil(TILE) {
                            for i in px(x) / TILE..x1.div_ceil(TILE) {
                                self.touched[j * stride + i] = true;
                                self.dirty[j * stride + i] = true;
                            }
                        }
                        eng.paint(
                            c,
                            &labels.text[text.clone()],
                            x,
                            y,
                            w,
                            size,
                            center,
                            color,
                            bottom,
                            scale,
                        );
                    }
                    Op::Cover { x, y, w, h, grid } => {
                        // Clear covered text at the same physical pixel centres as the overlay.
                        let edge = |n: i32, dim: usize, src: i32| {
                            ((f64::from(n) * dim as f64 / f64::from(src) - 0.5).ceil() as usize)
                                .min(dim)
                        };
                        let (x0, x1) = (edge(x, c.w, grid), edge(x + w, c.w, grid));
                        for row in edge(y, c.h, grid * 3 / 4)..edge(y + h, c.h, grid * 3 / 4) {
                            c.pixels[(row * c.w + x0) * 4..(row * c.w + x1) * 4].fill(0);
                        }
                    }
                }
            }
        });
        true
    }
    pub fn upload(&self, queue: &wgpu::Queue, texture: &wgpu::Texture) {
        let c = &self.pixels;
        for (row, bits) in self.dirty.chunks(c.w.div_ceil(TILE)).enumerate() {
            let mut i = 0;
            while i < bits.len() {
                if !bits[i] {
                    i += 1;
                    continue;
                }
                let x = i * TILE;
                while i < bits.len() && bits[i] {
                    i += 1;
                }
                let y = row * TILE;
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        origin: wgpu::Origin3d {
                            x: x as u32,
                            y: y as u32,
                            z: 0,
                        },
                        ..texture.as_image_copy()
                    },
                    &c.pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: ((y * c.w + x) * 4) as u64,
                        bytes_per_row: Some((c.w * 4) as u32),
                        rows_per_image: None,
                    },
                    wgpu::Extent3d {
                        width: ((i * TILE).min(c.w) - x) as u32,
                        height: TILE.min(c.h - y) as u32,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }
    /// Compose the same art and native label coverage as the window shader.
    pub fn capture(&self, base: &Canvas) -> Canvas {
        let mut out = self.pixels.clone();
        crate::present::composite(base, &mut out);
        out
    }
}

struct CachedGlyph {
    mask: Vec<u8>,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
}

struct FontEngine {
    data: Arc<Vec<u8>>,
    offset: u32,
    key: CacheKey,
    last_width: usize,
    context: ScaleContext,
    glyphs: HashMap<(GlyphId, u32), CachedGlyph>,
    advances: HashMap<(char, u32), i32>,
}

enum EngineSlot {
    Missing,
    Ready {
        regular: Box<FontEngine>,
        bold: Option<Box<FontEngine>>,
    },
}

static ENGINE: Mutex<Option<EngineSlot>> = Mutex::new(None);

fn with_engine(f: impl FnOnce(&mut FontEngine)) -> bool {
    with_engine_value(f).is_some()
}

fn with_engine_value<R>(f: impl FnOnce(&mut FontEngine) -> R) -> Option<R> {
    with_weight(Weight::Regular, f)
}

fn with_weight<R>(weight: Weight, f: impl FnOnce(&mut FontEngine) -> R) -> Option<R> {
    let Ok(mut guard) = ENGINE.lock() else {
        return None;
    };
    if guard.is_none() {
        *guard = Some(match FontEngine::load() {
            Some(eng) => EngineSlot::Ready {
                regular: Box::new(eng),
                bold: None,
            },
            None => EngineSlot::Missing,
        });
    }
    match guard.as_mut() {
        Some(EngineSlot::Ready { regular, bold }) => {
            let face = match weight {
                Weight::Regular => regular,
                Weight::Bold => bold.get_or_insert_with(|| Box::new(regular.bold_face())),
            };
            Some(f(face))
        }
        _ => None,
    }
}

impl FontEngine {
    fn load() -> Option<Self> {
        let (data, index) = load_font_bytes()?;
        let font = FontRef::from_index(&data, index)?;
        let (offset, key) = (font.offset, font.key);
        Some(Self::new(Arc::new(data), offset, key))
    }

    fn new(data: Arc<Vec<u8>>, offset: u32, key: CacheKey) -> Self {
        Self {
            offset,
            key,
            data,
            last_width: 0,
            context: ScaleContext::new(),
            glyphs: HashMap::new(),
            advances: HashMap::new(),
        }
    }

    // Keep separate advances and glyph caches, but share a collection's font bytes.
    fn bold_face(&self) -> Self {
        if let Some(font) = FontDataRef::new(&self.data).and_then(|faces| {
            faces.fonts().find(|face| {
                face.localized_strings()
                    .find_by_id(swash::StringId::PostScript, None)
                    .is_some_and(|s| s.to_string() == "PingFangSC-Semibold")
            })
        }) {
            return Self::new(Arc::clone(&self.data), font.offset, font.key);
        }
        if std::env::var_os("RERA21_FONT").is_none() {
            for path in bold_paths() {
                if let Some((data, index)) = read_face(path)
                    && let Some(font) = FontRef::from_index(&data, index)
                {
                    let (offset, key) = (font.offset, font.key);
                    return Self::new(Arc::new(data), offset, key);
                }
            }
        }
        Self::new(Arc::clone(&self.data), self.offset, self.key)
    }

    fn font_ref(&self) -> FontRef<'_> {
        FontRef {
            data: &self.data,
            offset: self.offset,
            key: self.key,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_wrapped(
        &mut self,
        c: &mut Canvas,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        max_h: i32,
        line_h: i32,
        size: u32,
        color: [u8; 4],
    ) {
        let lines = self.wrap_lines(s, w, size);
        let box_bottom = y.saturating_add(max_h);
        for (i, line) in lines.iter().enumerate() {
            let ly = y.saturating_add((i as i32).saturating_mul(line_h));
            if ly >= box_bottom {
                break;
            }
            if line.is_empty() {
                continue;
            }
            self.draw(c, line, x, ly, w, size, false, color, Some(box_bottom));
        }
    }

    fn measure_wrapped(&mut self, s: &str, max_w: i32, line_h: i32, size: u32) -> (i32, i32) {
        let (end, width) = self.fitting(s, size, max_w);
        if end == s.len() {
            return (width, line_h);
        }
        let lines = self.wrap_lines(s, max_w, size);
        let mut width = 0i32;
        for line in &lines {
            let mut w = 0i32;
            for ch in line.chars() {
                w = w.saturating_add(self.glyph_advance(ch, size).max(0));
            }
            width = width.max(w);
        }
        let height = if lines.is_empty() {
            0
        } else {
            (lines.len() as i32).saturating_mul(line_h.max(1))
        };
        (width, height)
    }

    fn wrap_lines(&mut self, s: &str, max_w: i32, size: u32) -> Vec<String> {
        let measured: Vec<(char, i32)> = s
            .chars()
            .map(|ch| {
                let a = if ch == '\n' || ch == '\r' {
                    0
                } else {
                    self.glyph_advance(ch, size)
                };
                (ch, a)
            })
            .collect();
        wrap_measured(&measured, max_w)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        c: &mut Canvas,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        size: u32,
        center: bool,
        color: [u8; 4],
        clip_bottom: Option<i32>,
    ) {
        if c.labels.active {
            let (end, advance) = self.fitting(s, size, w);
            if end == 0 {
                return;
            }
            // Leave space for overhang without invalidating a whole row of the HUD.
            let width = if center {
                w
            } else {
                w.min(advance.saturating_add(2))
            };
            c.labels.line(
                &s[..end],
                x,
                y,
                width,
                size,
                center,
                color,
                clip_bottom,
                c.w as i32,
            );
            return;
        }
        self.paint(c, s, x, y, w, size, center, color, clip_bottom, 1.0);
    }

    // Layout and wrapping are stable across monitors. Only the final glyph is
    // rasterized at the drawable's pixel density, never a resized bitmap.
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        c: &mut Canvas,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        size: u32,
        center: bool,
        color: [u8; 4],
        clip_bottom: Option<i32>,
        scale: f32,
    ) {
        let px = |n: i32| (n as f32 * scale).round() as i32;
        let ppem = px(size as i32).max(1) as u32;
        // Center the em square, including the font's natural descent. The legacy
        // label coordinates specify the top of the em, not the full line box.
        let metrics = self.font_ref().metrics(&[]).scale(ppem as f32);
        let baseline =
            px(y) + ((metrics.ascent - metrics.descent + ppem as f32) * 0.5).round() as i32;
        let mut bottom = y.saturating_add(size as i32).saturating_add(4);
        if let Some(limit) = clip_bottom {
            bottom = bottom.min(limit);
        }
        let clip = (px(x), px(y - 1), px(x.saturating_add(w)), px(bottom));
        let (end, total) = self.fitting(s, size, w);
        let mut pen = x as f32 + if center { (w - total) as f32 * 0.5 } else { 0. };
        for ch in s[..end].chars() {
            let pen_px = (pen * scale).round() as i32;
            pen += self.glyph_advance(ch, size) as f32;
            let Some(gid) = mapped_glyph(&self.font_ref(), ch) else {
                continue;
            };
            if let Some(g) = self.glyph(gid, ppem) {
                blit_mask(c, g, pen_px, baseline, SHADOW, clip, SHADOW_DX, SHADOW_DY);
                blit_mask(c, g, pen_px, baseline, color, clip, 0, 0);
            }
        }
    }

    fn fitting(&mut self, text: &str, size: u32, max_width: i32) -> (usize, i32) {
        let mut width = 0;
        let mut consumed = 0;
        for (idx, ch) in text.char_indices() {
            if matches!(ch, '\n' | '\r') {
                break;
            }
            let adv = self.glyph_advance(ch, size);
            if adv > max_width - width {
                break;
            }
            width += adv;
            consumed = idx + ch.len_utf8();
        }
        (consumed, width)
    }
    fn glyph_advance(&mut self, ch: char, size: u32) -> i32 {
        if let Some(width) = self.advances.get(&(ch, size)) {
            return *width;
        }
        let font = self.font_ref();
        let advance = match mapped_glyph(&font, ch) {
            Some(gid) => font
                .glyph_metrics(&[])
                .scale(size as f32)
                .advance_width(gid)
                .round()
                .max(0.0) as i32,
            None if ch == ' ' => (size as i32 / 3).max(1),
            None => 0,
        };
        self.advances.insert((ch, size), advance);
        advance
    }

    fn glyph(&mut self, gid: GlyphId, size: u32) -> Option<&CachedGlyph> {
        let key = (gid, size);
        if !self.glyphs.contains_key(&key) {
            let font = FontRef {
                data: &self.data,
                offset: self.offset,
                key: self.key,
            };
            let cached = rasterize(&mut self.context, &font, gid, size)?;
            self.glyphs.insert(key, cached);
        }
        self.glyphs.get(&key)
    }
}

fn mapped_glyph(font: &FontRef<'_>, ch: char) -> Option<GlyphId> {
    let gid = font.charmap().map(ch);
    if gid == 0 { None } else { Some(gid) }
}

fn fallback_advance(size: u32) -> i32 {
    (size as i32)
        .saturating_mul(FALLBACK_ADV_NUM)
        .saturating_div(FALLBACK_ADV_DEN)
        .max(1)
}

fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '\'' || ch == '-'
}

/// Layout wrapped lines from pre-measured `(char, advance)` pairs.
fn wrap_measured(chars: &[(char, i32)], width: i32) -> Vec<String> {
    if width <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut idx = 0usize;
    let mut ended_with_break = false;
    while idx < chars.len() {
        let ch = chars[idx].0;
        if ch == '\r' || ch == '\n' {
            soft_wrap_measured(&chars[start..idx], width, &mut out);
            if ch == '\r' && idx + 1 < chars.len() && chars[idx + 1].0 == '\n' {
                idx += 2;
            } else {
                idx += 1;
            }
            start = idx;
            ended_with_break = true;
            continue;
        }
        ended_with_break = false;
        idx += 1;
    }
    if start < chars.len() || out.is_empty() || ended_with_break {
        soft_wrap_measured(&chars[start..], width, &mut out);
    }
    out
}

fn soft_wrap_measured(chars: &[(char, i32)], width: i32, out: &mut Vec<String>) {
    if chars.is_empty() {
        out.push(String::new());
        return;
    }
    let mut line = String::new();
    let mut line_w = 0i32;
    let mut i = 0usize;
    while i < chars.len() {
        let (ch, adv) = chars[i];
        if is_word_char(ch) {
            let word_start = i;
            i += 1;
            while i < chars.len() && is_word_char(chars[i].0) {
                i += 1;
            }
            let word = &chars[word_start..i];
            let word_w = word.iter().fold(0i32, |acc, (_, a)| acc.saturating_add(*a));
            place_word(word, word_w, width, &mut line, &mut line_w, out);
            continue;
        }
        i += 1;
        if ch == ' ' && line.is_empty() {
            continue;
        }
        if line_w.saturating_add(adv) <= width || line.is_empty() {
            line.push(ch);
            line_w = line_w.saturating_add(adv);
            if line_w > width {
                out.push(std::mem::take(&mut line));
                line_w = 0;
            }
        } else {
            out.push(std::mem::take(&mut line));
            line_w = 0;
            if ch == ' ' {
                continue;
            }
            line.push(ch);
            line_w = adv;
            if line_w > width {
                out.push(std::mem::take(&mut line));
                line_w = 0;
            }
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
}

fn place_word(
    word: &[(char, i32)],
    word_w: i32,
    width: i32,
    line: &mut String,
    line_w: &mut i32,
    out: &mut Vec<String>,
) {
    if word.is_empty() {
        return;
    }
    if *line_w > 0 && line_w.saturating_add(word_w) > width {
        out.push(std::mem::take(line));
        *line_w = 0;
    }
    if word_w <= width {
        for &(ch, adv) in word {
            line.push(ch);
            *line_w = line_w.saturating_add(adv);
        }
        return;
    }
    for &(ch, adv) in word {
        if *line_w > 0 && line_w.saturating_add(adv) > width {
            out.push(std::mem::take(line));
            *line_w = 0;
        }
        line.push(ch);
        *line_w = line_w.saturating_add(adv);
        if *line_w > width {
            out.push(std::mem::take(line));
            *line_w = 0;
        }
    }
}

fn rasterize(
    context: &mut ScaleContext,
    font: &FontRef<'_>,
    gid: GlyphId,
    size: u32,
) -> Option<CachedGlyph> {
    let ppem = size as f32;
    let mut scaler = context.builder(*font).size(ppem).hint(true).build();
    let image = Render::new(&[Source::Bitmap(StrikeWith::ExactSize), Source::Outline])
        .format(Format::Alpha)
        .render(&mut scaler, gid)?;

    if image.content != Content::Mask || image.placement.width == 0 || image.placement.height == 0 {
        return Some(CachedGlyph {
            mask: Vec::new(),
            left: 0,
            top: 0,
            width: 0,
            height: 0,
        });
    }

    Some(CachedGlyph {
        mask: image.data,
        left: image.placement.left,
        top: image.placement.top,
        width: image.placement.width,
        height: image.placement.height,
    })
}

#[allow(clippy::too_many_arguments)]
fn blit_mask(
    c: &mut Canvas,
    g: &CachedGlyph,
    pen_x: i32,
    baseline: i32,
    color: [u8; 4],
    clip: (i32, i32, i32, i32),
    ox: i32,
    oy: i32,
) {
    if g.width == 0 || g.height == 0 || g.mask.is_empty() {
        return;
    }
    let (cx0, cy0, cx1, cy1) = clip;
    let x0 = pen_x + g.left + ox;
    let y0 = baseline - g.top + oy;
    let mw = g.width as i32;
    let mh = g.height as i32;
    let cw = c.w as i32;
    let ch = c.h as i32;

    for row in 0..mh {
        let py = y0 + row;
        if py < cy0 || py >= cy1 || py < 0 || py >= ch {
            continue;
        }
        let src_row = row as usize * g.width as usize;
        for col in 0..mw {
            let px = x0 + col;
            if px < cx0 || px >= cx1 || px < 0 || px >= cw {
                continue;
            }
            let a = g.mask[src_row + col as usize];
            if a == 0 {
                continue;
            }
            blend_pixel(c, px as usize, py as usize, color, a);
        }
    }
}

fn blend_pixel(c: &mut Canvas, x: usize, y: usize, color: [u8; 4], cover: u8) {
    let i = (y * c.w + x) * 4;
    let dst = &mut c.pixels[i..i + 4];
    // Text tiles are transparent and store premultiplied color, including the shadow.
    let a = (u32::from(cover) * u32::from(color[3]) + 127) / 255;
    let inv = 255 - a;
    for k in 0..3 {
        dst[k] = ((u32::from(color[k]) * a + u32::from(dst[k]) * inv + 127) / 255) as u8;
    }
    dst[3] = (a + (u32::from(dst[3]) * inv + 127) / 255) as u8;
}

fn load_font_bytes() -> Option<(Vec<u8>, usize)> {
    if let Ok(path) = std::env::var("RERA21_FONT")
        && let Some(pair) = read_face(&path)
    {
        return Some(pair);
    }
    #[cfg(target_os = "macos")]
    if let Some(pair) = system_regular() {
        return Some(pair);
    }
    for path in candidate_paths() {
        if let Some(pair) = read_face(path) {
            return Some(pair);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn system_regular() -> Option<(Vec<u8>, usize)> {
    use std::path::{Path, PathBuf};
    for path in [
        "/System/Library/Fonts",
        "/System/Library/Fonts/Supplemental",
        "/Library/Fonts",
    ] {
        if let Some(pair) = read_ttc(Path::new(path), "PingFang.ttc") {
            return Some(pair);
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/System/Library/AssetsV2") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("com_apple_MobileAsset_Font") {
                if let Ok(dir) = std::fs::read_dir(entry.path()) {
                    for sub in dir.flatten() {
                        let asset = sub.path();
                        if asset.extension().is_some_and(|s| s == "asset") {
                            roots.push(asset.join("AssetData"));
                        }
                    }
                }
            }
        }
    }

    roots.sort_unstable();
    roots.iter().find_map(|dir| read_ttc(dir, "PingFang.ttc"))
}
#[cfg(target_os = "macos")]
fn read_ttc(dir: &std::path::Path, file_name: &str) -> Option<(Vec<u8>, usize)> {
    let path = dir.join(file_name);
    let data = std::fs::read(&path).ok()?;
    let index = regular_face(&data)?;
    // Validate the selected face before handing it back.
    let _ = FontRef::from_index(&data, index)?;
    Some((data, index))
}

#[cfg(target_os = "macos")]
fn regular_face(data: &[u8]) -> Option<usize> {
    let fonts = FontDataRef::new(data)?;
    fonts.fonts().position(|face| {
        face.localized_strings()
            .find_by_id(swash::StringId::PostScript, None)
            .is_some_and(|name| name.to_string() == "PingFangSC-Regular")
    })
}

fn bold_paths() -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
        "C:\\Windows\\Fonts\\msyhbd.ttc",
    ]
}

fn candidate_paths() -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyhbd.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
    ]
}

fn read_face(path: &str) -> Option<(Vec<u8>, usize)> {
    let data = std::fs::read(path).ok()?;
    let index = pick_index(&data)?;
    // Validate selected face.
    let _ = FontRef::from_index(&data, index)?;
    Some((data, index))
}

fn pick_index(data: &[u8]) -> Option<usize> {
    let fonts = FontDataRef::new(data)?;
    if fonts.is_empty() {
        return None;
    }
    let mut best: Option<(usize, i32)> = None;
    for i in 0..fonts.len() {
        let font = fonts.get(i)?;
        let cmap = font.charmap();
        let has_cjk = cmap.map('中') != 0 || cmap.map('一') != 0;
        let has_ascii = cmap.map('A') != 0;
        if !has_cjk && !has_ascii {
            continue;
        }
        let weight = font.attributes().weight().0 as i32;
        // Prefer Regular (~400) with CJK coverage.
        let score = if has_cjk { 10_000 } else { 0 } + if has_ascii { 100 } else { 0 }
            - (weight - 400).abs();
        match best {
            Some((_, s)) if s >= score => {}
            _ => best = Some((i, score)),
        }
    }
    best.map(|(i, _)| i).or(Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::as_pixels;

    #[test]
    fn bold_layer_invalidates_cached_text_and_resets_before_menu() {
        let mut labels = Labels::default();
        let mut overlay = Overlay::new(320, 240);
        let line = |q: &mut Labels| q.line("RERA21", 8, 8, 180, 22, false, [255; 4], None, 320);
        labels.begin();
        line(&mut labels);
        assert!(overlay.update(&labels));
        let regular = overlay.pixels.pixels.clone();
        labels.begin_bold();
        line(&mut labels);
        assert!(overlay.update(&labels));
        assert!(!overlay.update(&labels));
        labels.clear();
        line(&mut labels);
        assert!(overlay.update(&labels));
        assert_eq!(labels.weight, Weight::Regular);
        assert_eq!(overlay.pixels.pixels, regular);
    }

    #[test]
    fn native_utf8_lines_reuse_storage_and_stop_at_the_row_edge() {
        if with_engine_value(|_| ()).is_none() {
            return;
        }
        let mut c = Canvas::new();
        c.labels.begin();
        let msg = "HUD 123";
        c.text(msg, 2, 20, 14, [255; 4]);
        assert_eq!(&c.labels.text, msg);
        assert!(!c.labels.intersects(700, 20, 32, 16, 1280));
        let n = c.labels.text.capacity();
        c.labels.begin();
        assert_eq!(c.labels.text.capacity(), n);
        label(
            &mut c,
            "A中B",
            0,
            14,
            line_width("A中", 14),
            14,
            false,
            [255; 4],
        );
        assert_eq!(&c.labels.text, "A中");
        c.labels.begin();
        world_label(&mut c, "UNIT", 120, 80, 14, [255; 4]);
        assert!(c.labels.ops.is_empty());
        assert!(c.pixels.iter().any(|&v| v > 0));
        c.clear([0, 0, 0, 255]);
        let mut layer = Overlay::new(1280, 960);
        layer.update(&c.labels);
        assert_eq!(layer.capture(&c).pixels, c.pixels);
    }

    #[test]
    fn regular_shadow_composes_premultiplied_coverage() {
        let mut c = Canvas {
            labels: Default::default(),
            w: 1,
            h: 1,
            pixels: vec![0; 4],
        };
        blend_pixel(&mut c, 0, 0, SHADOW, 255);
        assert_eq!(c.pixels, [0, 0, 0, 89]);
        blend_pixel(&mut c, 0, 0, [255, 214, 0, 255], 128);
        assert_eq!(c.pixels, [128, 107, 0, 172]);
    }

    #[test]
    fn native_ink_is_cached_then_erased_on_transition() {
        if with_engine_value(|_| ()).is_none() {
            return;
        }
        let mut q = Labels::default();
        q.begin();
        q.line(
            "Test",
            640,
            201,
            144,
            15,
            true,
            [255, 214, 0, 255],
            None,
            800,
        );
        let mut layer = Overlay::new(1120, 840);
        assert!(layer.update(&q));
        assert!(as_pixels(&layer.pixels.pixels).iter().any(|p| p[0] > 180));
        assert!(!layer.update(&q));
        q.cover(630, 195, 170, 42, 800);
        assert!(layer.update(&q));
        assert!(layer.pixels.pixels.iter().all(|&v| v == 0));
        q.begin();
        q.line(
            "Test",
            640,
            201,
            144,
            15,
            true,
            [255, 214, 0, 255],
            None,
            800,
        );
        assert!(layer.update(&q));
        q.begin();
        assert!(layer.update(&q));
        assert!(layer.pixels.pixels.iter().all(|&v| v == 0));
        assert!(layer.dirty.iter().any(|b| *b));
    }

    #[test]
    fn native_cursor_preserves_transparent_gaps_over_text() {
        let mut q = Labels::default();
        q.begin();
        q.line("Text", 100, 100, 80, 15, false, [255; 4], None, 800);
        let mut pixels = vec![255; 12];
        pixels[7] = 0;
        let img = crate::canvas::Image::new(3, 1, pixels);
        q.cursor(&img, 0, 0);
        assert_eq!(q.ops.len(), 1);
        q.cursor(&img, 160, 160);
        assert!(matches!(q.ops[1], Op::Cover { x: 160, w: 1, .. }));
        assert!(matches!(q.ops[2], Op::Cover { x: 162, w: 1, .. }));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn installed_regular_face_is_selected_by_name() {
        if std::env::var_os("RERA21_FONT").is_some() || system_regular().is_none() {
            return;
        }
        let actual = with_engine_value(|eng| {
            eng.font_ref()
                .localized_strings()
                .find_by_id(swash::StringId::PostScript, None)
                .unwrap()
                .to_string()
        })
        .unwrap();
        assert_eq!(actual, "PingFangSC-Regular");
        println!("selected face {actual}");
    }

    fn unit_adv(ch: char) -> i32 {
        if ch == ' ' {
            1
        } else if (ch as u32) > 0x7f {
            2
        } else {
            1
        }
    }

    #[test]
    fn wrap_plain_breaks_cjk_per_glyph() {
        // width 6 → three CJK glyphs (adv 2) fit one line; fourth wraps.
        let lines = wrap_plain("中文换行测", 6, unit_adv);
        assert_eq!(lines, vec!["中文换".to_string(), "行测".to_string()]);
    }

    #[test]
    fn wrap_plain_breaks_latin_on_words() {
        let lines = wrap_plain("one two three", 7, unit_adv);
        assert_eq!(lines, vec!["one two".to_string(), "three".to_string(),]);
    }

    #[test]
    fn wrap_plain_keeps_csf_newlines() {
        let lines = wrap_plain("甲乙\n丙丁", 100, unit_adv);
        assert_eq!(lines, vec!["甲乙".to_string(), "丙丁".to_string()]);
        let crlf = wrap_plain("ab\r\ncd", 100, unit_adv);
        assert_eq!(crlf, vec!["ab".to_string(), "cd".to_string()]);
        let trailing = wrap_plain("ok\n", 100, unit_adv);
        assert_eq!(trailing, vec!["ok".to_string(), String::new()]);
    }

    #[test]
    fn wrap_plain_splits_overlong_latin_word() {
        let lines = wrap_plain("abcdefghij", 4, unit_adv);
        assert_eq!(
            lines,
            vec!["abcd".to_string(), "efgh".to_string(), "ij".to_string(),]
        );
    }

    #[test]
    fn wrap_plain_bounds_empty_width_and_exact_fit() {
        assert!(wrap_plain("hello", 0, unit_adv).is_empty());
        assert!(wrap_plain("hello", -3, unit_adv).is_empty());
        let exact = wrap_plain("abcd", 4, unit_adv);
        assert_eq!(exact, vec!["abcd".to_string()]);
        // Soft wrap must not leave a leading space on the next line.
        let spaced = wrap_plain("aa bb", 2, unit_adv);
        assert_eq!(spaced, vec!["aa".to_string(), "bb".to_string()]);
    }

    #[test]
    fn wrap_plain_mixed_cjk_latin_inside_skirmish_width() {
        // Synthetic advances: CJK 14, ASCII 8, space 4 — skirmish box is 394.
        let adv = |ch: char| {
            if ch == ' ' {
                4
            } else if (ch as u32) > 0x7f {
                14
            } else {
                8
            }
        };
        let text = "特种部队可空降至战场。Airborne troops land behind enemy lines.";
        let lines = wrap_plain(text, 394, adv);
        assert!(
            lines.len() >= 2,
            "expected wrap inside 394px, got {lines:?}"
        );
        for line in &lines {
            let w: i32 = line.chars().map(adv).sum();
            assert!(w <= 394, "line {line:?} width {w} exceeds box");
        }
        // Three lines of size-14 text at step 15 fit the ~46px skirmish box.
        let line_h = 14i32 + WRAP_LINE_GAP;
        assert!(line_h.saturating_mul(3) <= 46);
    }

    #[test]
    fn label_wrap_smoke_handles_newline_and_long_token() {
        let mut c = Canvas {
            labels: Default::default(),
            w: 64,
            h: 64,
            pixels: vec![0; 64 * 64 * 4],
        };
        // Must not panic or re-enter the font mutex via label(); empty pixels OK if
        // the host has no CJK face and the bitmap fallback skips some glyphs.
        label_wrap(
            &mut c,
            "Hello\nWorld-and-a-very-long-token",
            2,
            2,
            40,
            46,
            14,
            [255, 255, 0, 255],
        );
        let lines = wrap_plain("Hello\nWorld-and-a-very-long-token", 40, |_| {
            fallback_advance(14)
        });
        assert!(
            lines.len() >= 3,
            "newline + long token should wrap: {lines:?}"
        );
    }

    #[test]
    fn measure_wrap_shrinks_short_text_and_wraps_long() {
        let short = measure_wrap("就绪", 280, 12);
        assert!(
            short.0 > 0 && short.0 < 280,
            "short tip must hug content: {short:?}"
        );
        assert_eq!(short.1, wrap_line_height(12));

        let long = measure_wrap("abcdefghijklmnopqrstuvwxyzABCDEF", 40, 12);
        assert!(long.0 <= 40, "wrapped width must stay in max: {long:?}");
        assert!(
            long.1 >= wrap_line_height(12) * 2,
            "long ASCII must wrap to multiple lines: {long:?}"
        );

        assert_eq!(measure_wrap("", 40, 12), (0, 0));
        assert_eq!(measure_wrap("x", 0, 12), (0, 0));
    }
}
