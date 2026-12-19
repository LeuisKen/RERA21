//! Native menu text via swash alpha masks (system CJK fonts, canvas fallback).

use crate::canvas::Canvas;
use std::collections::HashMap;
use std::sync::Mutex;
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::Format;
use swash::{CacheKey, FontDataRef, FontRef, GlyphId};

const SHADOW: [u8; 4] = [0, 0, 0, 255];
const SHADOW_DX: i32 = 1;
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
    if !with_engine(|eng| eng.draw(c, s, x, y, w, size, center, color, None)) {
        c.text(s, x, y, size, color);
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
                c.text(line, x, ly, size, color);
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

struct CachedGlyph {
    mask: Vec<u8>,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    advance: i32,
}

struct FontEngine {
    data: Vec<u8>,
    offset: u32,
    key: CacheKey,
    context: ScaleContext,
    glyphs: HashMap<(GlyphId, u32), CachedGlyph>,
}

enum EngineSlot {
    Missing,
    Ready(Box<FontEngine>),
}

static ENGINE: Mutex<Option<EngineSlot>> = Mutex::new(None);

fn with_engine(f: impl FnOnce(&mut FontEngine)) -> bool {
    with_engine_value(f).is_some()
}

fn with_engine_value<R>(f: impl FnOnce(&mut FontEngine) -> R) -> Option<R> {
    let Ok(mut guard) = ENGINE.lock() else {
        return None;
    };
    if guard.is_none() {
        *guard = Some(match FontEngine::load() {
            Some(eng) => EngineSlot::Ready(Box::new(eng)),
            None => EngineSlot::Missing,
        });
    }
    match guard.as_mut() {
        Some(EngineSlot::Ready(eng)) => Some(f(eng.as_mut())),
        _ => None,
    }
}

impl FontEngine {
    fn load() -> Option<Self> {
        let (data, index) = load_font_bytes()?;
        let font = FontRef::from_index(&data, index)?;
        Some(Self {
            offset: font.offset,
            key: font.key,
            data,
            context: ScaleContext::new(),
            glyphs: HashMap::new(),
        })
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
        let baseline = {
            let metrics = self.font_ref().metrics(&[]).scale(size as f32);
            y + metrics.ascent.round() as i32
        };
        // Horizontal clip is hard; vertical allows descent + 1px shadow.
        let mut bottom = y.saturating_add(size as i32).saturating_add(4);
        if let Some(limit) = clip_bottom {
            bottom = bottom.min(limit);
        }
        let clip = (x, y - 1, x.saturating_add(w), bottom);

        let mut advances = Vec::with_capacity(s.chars().count());
        let mut total = 0i32;
        for ch in s.chars() {
            let adv = self.glyph_advance(ch, size);
            if total.saturating_add(adv) > w {
                break;
            }
            advances.push((ch, adv));
            total = total.saturating_add(adv);
        }

        let mut pen = if center {
            x + (w - total).max(0) / 2
        } else {
            x
        };

        for (ch, adv) in advances {
            let gid = mapped_glyph(&self.font_ref(), ch);
            if let Some(gid) = gid {
                if let Some(g) = self.glyph(gid, size) {
                    blit_mask(c, g, pen, baseline, SHADOW, clip, SHADOW_DX, SHADOW_DY);
                    blit_mask(c, g, pen, baseline, color, clip, 0, 0);
                }
            }
            pen = pen.saturating_add(adv);
        }
    }

    fn glyph_advance(&mut self, ch: char, size: u32) -> i32 {
        let Some(gid) = mapped_glyph(&self.font_ref(), ch) else {
            return if ch == ' ' {
                (size as i32 / 3).max(1)
            } else {
                0
            };
        };
        if let Some(g) = self.glyph(gid, size) {
            return g.advance;
        }
        self.font_ref()
            .glyph_metrics(&[])
            .scale(size as f32)
            .advance_width(gid)
            .round() as i32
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
        // Still usable for advance if mask empty (e.g. space).
        let advance = font
            .glyph_metrics(&[])
            .scale(ppem)
            .advance_width(gid)
            .round() as i32;
        return Some(CachedGlyph {
            mask: Vec::new(),
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            advance,
        });
    }

    let advance = font
        .glyph_metrics(&[])
        .scale(ppem)
        .advance_width(gid)
        .round() as i32;
    Some(CachedGlyph {
        mask: image.data,
        left: image.placement.left,
        top: image.placement.top,
        width: image.placement.width,
        height: image.placement.height,
        advance,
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
    let a = cover as u32;
    if a >= 255 {
        dst.copy_from_slice(&color);
        return;
    }
    let inv = 255 - a;
    dst[0] = ((color[0] as u32 * a + dst[0] as u32 * inv) / 255) as u8;
    dst[1] = ((color[1] as u32 * a + dst[1] as u32 * inv) / 255) as u8;
    dst[2] = ((color[2] as u32 * a + dst[2] as u32 * inv) / 255) as u8;
    dst[3] = 255;
}

fn load_font_bytes() -> Option<(Vec<u8>, usize)> {
    if let Ok(path) = std::env::var("RERA21_FONT") {
        if let Some(pair) = read_face(&path) {
            return Some(pair);
        }
    }
    for path in candidate_paths() {
        if let Some(pair) = read_face(path) {
            return Some(pair);
        }
    }
    None
}

fn candidate_paths() -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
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
        // Prefer Medium (~500) with CJK coverage.
        let score = if has_cjk { 10_000 } else { 0 } + if has_ascii { 100 } else { 0 }
            - (weight - 500).abs();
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
        assert!(short.0 > 0 && short.0 < 280, "short tip must hug content: {short:?}");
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
