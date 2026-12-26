//! Setup screen with a built-in wordmark and a procedural chassis.
use super::{Canvas, Rect};
use crate::canvas::{Image, as_pixels, as_pixels_mut};
use std::sync::LazyLock;

pub(super) type Color = [u8; 4];
pub(super) const GOLD: Color = [255, 223, 55, 255];
pub(super) const LIGHT: Color = [255, 249, 181, 255];
pub(super) const TEXT: Color = [239, 223, 182, 255];
pub(super) const DIM: Color = [191, 170, 131, 255];
pub(super) const ALERT: Color = [255, 117, 84, 255];
pub(super) const RULE: Color = [115, 48, 36, 255];
const BLACK: Color = [4, 3, 3, 255];
const STEEL: Color = [120, 117, 112, 255];
const SHADE: Color = [29, 27, 26, 255];
pub(super) const NOTICE: Rect = (106, 34, 270, 60);
const HEADER_Y: i32 = 25;
const HEADER_HEIGHT: i32 = 78;

fn gray(l: u8) -> Color {
    [l, l, l, 255]
}

fn mix(a: Color, b: Color, t: i32, n: i32) -> Color {
    let channel = |i: usize| ((i32::from(a[i]) * (n - t) + i32::from(b[i]) * t) / n) as u8;
    [channel(0), channel(1), channel(2), 255]
}

fn gradient(c: &mut Canvas, (x, y, w, h): Rect, top: Color, bottom: Color) {
    for i in 0..h {
        c.rect(x, y + i, w, 1, mix(top, bottom, i, (h - 1).max(1)));
    }
}

fn bevel(c: &mut Canvas, (x, y, w, h): Rect, lit: Color, dark: Color) {
    c.rect(x, y, w, 1, lit);
    c.rect(x, y, 1, h, lit);
    c.rect(x + 1, y + h - 1, w - 1, 1, dark);
    c.rect(x + w - 1, y + 1, 1, h - 2, dark);
}

fn inset((x, y, w, h): Rect, d: i32) -> Rect {
    (x + d, y + d, w - 2 * d, h - 2 * d)
}

/// A machined rim with a recessed black seal around the glass.
fn rim(c: &mut Canvas, rect: Rect) {
    for (i, (lit, dark)) in [
        (5, 5),
        (197, 127),
        (133, 80),
        (94, 56),
        (65, 40),
        (27, 117),
        (6, 41),
        (3, 3),
    ]
    .into_iter()
    .enumerate()
    {
        bevel(c, inset(rect, i as i32), gray(lit), gray(dark));
    }
}

fn screw(c: &mut Canvas, x: i32, y: i32) {
    for r in -7i32..=7 {
        let dx = ((49 - r * r) as f32).sqrt() as i32;
        c.rect(
            x - dx,
            y + r,
            2 * dx + 1,
            1,
            gray(if r == 7 { 125 } else { 8 }),
        );
        if dx > 2 {
            c.rect(x - dx + 2, y + r, 2 * dx - 3, 1, gray((85 - r * 8) as u8));
        }
    }
    for i in -3..=3 {
        c.rect(x + i, y - i, 1, 2, BLACK);
    }
}

fn grille(c: &mut Canvas, x: i32, y: i32, w: i32, n: i32) {
    for i in 0..n {
        let yy = y + i * 9;
        c.rect(x, yy, w, 5, BLACK);
        c.rect(x, yy + 5, w, 1, STEEL);
        c.rect(x + 2, yy + 3, w - 4, 1, SHADE);
    }
}

fn lamp(c: &mut Canvas, x: i32, y: i32, w: i32) {
    c.rect(x - 3, y - 3, w + 6, 15, BLACK);
    bevel(c, (x - 4, y - 4, w + 8, 17), SHADE, STEEL);
    gradient(c, (x, y, w, 9), [255, 83, 48, 255], [129, 0, 0, 255]);
    c.rect(x + 2, y + 1, w - 4, 2, [255, 184, 120, 255]);
}

// Filter the embedded logo once, weighting colours by coverage to keep the
// metallic edges clean where they meet the transparent background.
static WORDMARK: LazyLock<Image> = LazyLock::new(|| {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(crate::branding::LOGO))
        .read_info()
        .expect("embedded logo header");
    let mut pixels = vec![0; decoder.output_buffer_size().expect("embedded logo size")];
    let info = decoder
        .next_frame(&mut pixels)
        .expect("embedded logo pixels");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    let (w, h) = (info.width as usize, info.height as usize);
    let scale = w.div_ceil(544);
    // Discard the vertical padding outside the header before compositing.
    let height = h.div_ceil(scale).min(HEADER_HEIGHT as usize);
    let top = (h.div_ceil(scale) - height) / 2;
    let mut image = Image::new(w.div_ceil(scale), height, Vec::new());
    let source = pixels[..info.buffer_size()].chunks(w * 4 * scale).skip(top);
    for (rows, output) in source.zip(image.pixels.chunks_exact_mut(image.w * 4)) {
        for (x, dst) in (0..w).step_by(scale).zip(as_pixels_mut(output)) {
            let end = (x + scale).min(w);
            let mut rgb = [0u32; 3];
            let mut alpha = 0;
            for row in rows.chunks_exact(w * 4) {
                for src in as_pixels(&row[x * 4..end * 4]) {
                    let a = u32::from(src[3]);
                    alpha += a;
                    for i in 0..3 {
                        rgb[i] += u32::from(src[i]) * a;
                    }
                }
            }
            if alpha == 0 {
                continue;
            }
            let area = ((end - x) * (rows.len() / (w * 4))) as u32;
            for i in 0..3 {
                dst[i] = ((rgb[i] + alpha / 2) / alpha) as u8;
            }
            dst[3] = ((alpha + area / 2) / area) as u8;
        }
    }
    image
});

#[derive(Default)]
pub(super) struct Backdrop {
    cached: Option<(bool, Vec<u8>)>,
}

impl Backdrop {
    // Build the textured chassis once per layout, and drop it with the page.
    pub(super) fn paint(&mut self, c: &mut Canvas, scope: bool) {
        c.labels.clear();
        if let Some((previous, pixels)) = &self.cached
            && *previous == scope
            && pixels.len() == c.pixels.len()
        {
            c.pixels.copy_from_slice(pixels);
            return;
        }
        chassis(c);
        if scope {
            radar(c, 953, 503);
        }
        let (previous, pixels) = self.cached.get_or_insert_with(Default::default);
        *previous = scope;
        pixels.clone_from(&c.pixels);
    }
}

fn chassis(c: &mut Canvas) {
    // Brushed outer casing and recessed side vents.
    gradient(c, (0, 0, 1280, 960), gray(90), gray(27));
    for x in [0, 1220] {
        for i in 0..60 {
            let l = if i < 11 {
                45 + i * 12
            } else if i < 46 {
                113 - i * 2
            } else {
                42 + (i - 46) * 4
            };
            c.rect(x + i, 0, 1, 960, gray(l as u8));
        }
        for y in [20, 458, 898] {
            screw(c, x + 30, y + 20);
        }
        for y in [85, 528] {
            grille(c, x + 16, y, 28, 36);
        }
    }
    rim(c, (54, 16, 1172, 928));
    // A warm red wash over crosshatched black metal. No texture or game palette.
    for y in 24usize..936 {
        let dy = (y as i32 - 134).abs();
        let row = &mut c.pixels[(y * c.w + 62) * 4..(y * c.w + 1218) * 4];
        for (i, p) in as_pixels_mut(row).iter_mut().enumerate() {
            let edge = i.min(1155 - i) as i32;
            let light = (84 - dy / 2).max(0) * (750 - edge) / 750;
            let grain = (((i * 31 + y * 13) ^ (i * y)) % 6) as u8;
            let grid = if i % 48 == 0 || y % 48 == 0 { 14 } else { 0 };
            p.copy_from_slice(&[24 + light as u8 + grain + grid, 5 + grain, 5 + grain, 255]);
        }
    }
    for x in [63, 1209] {
        gradient(c, (x, 25, 8, 910), [130, 15, 9, 255], [42, 6, 4, 255]);
        c.rect(x + 2, 25, 1, 910, [239, 57, 34, 255]);
    }
    // Header rail and the bottom row of controls.
    for (y, h) in [(HEADER_Y, HEADER_HEIGHT), (810, 125)] {
        gradient(c, (72, y, 1136, h), gray(69), gray(20));
        bevel(c, (72, y, 1136, h), STEEL, BLACK);
        for x in [88, 1192] {
            screw(c, x, y + h / 2);
        }
    }
    c.blit(
        &WORDMARK,
        (c.w - WORDMARK.w) as i32 / 2,
        HEADER_Y + (HEADER_HEIGHT - WORDMARK.h as i32) / 2,
    );
    gradient(c, NOTICE, BLACK, [40, 10, 6, 255]);
    bevel(c, NOTICE, BLACK, STEEL);
    bevel(c, inset(NOTICE, 2), RULE, SHADE);
    for x in [920, 944, 968] {
        lamp(c, x, 60, 14);
    }
    for y in [103, 805] {
        c.rect(72, y, 1136, 5, BLACK);
        c.rect(72, y + 1, 1136, 1, [184, 42, 28, 255]);
    }
    // Recessed central screen with CRT scan lines.
    rim(c, (99, 257, 1082, 492));
    gradient(c, (107, 265, 1066, 476), [31, 9, 7, 255], [8, 6, 6, 255]);
    for y in (265..741).step_by(4) {
        c.rect(107, y, 1066, 1, [0, 0, 0, 54]);
    }
    for x in [108, 1168] {
        for y in [268, 687] {
            c.rect(x, y, 4, 51, [194, 42, 18, 255]);
        }
    }
    gradient(c, (73, 904, 1134, 30), gray(24), gray(9));
    c.rect(73, 904, 1134, 1, BLACK);
    c.rect(73, 905, 1134, 1, SHADE);
}

fn radar(c: &mut Canvas, cx: i32, cy: i32) {
    use std::f32::consts::{PI, TAU};
    // Static scope illustration. Its marks do not represent search results.
    for y in -188..=188 {
        for x in -188..=188 {
            let r2 = x * x + y * y;
            if r2 > 188 * 188 {
                continue;
            }
            let r = (r2 as f32).sqrt();
            let angle = (y as f32).atan2(x as f32);
            let color = if r >= 157.0 {
                let ticks = ((angle / TAU * 120.).round() - angle / TAU * 120.).abs();
                match r as i32 {
                    187.. => gray(10),
                    180..=186 => gray((82. - (x + y) as f32 * 0.23 + (184. - r) * 10.) as u8),
                    178..=179 => gray(10),
                    160..=177
                        if ticks < 0.1
                            && (r < 167. || (angle / TAU * 120.).round() as i32 % 5 == 0) =>
                    {
                        [218, 134, 60, 255]
                    }
                    159..=177 => [34, 9, 5, 255],
                    _ => [231, 50, 17, 255],
                }
            } else {
                let trail = (-PI * 0.22 - angle).rem_euclid(TAU);
                let sweep = (1. - trail * 0.75).max(0.).powi(2);
                let ring = (r % 39. - 0.7).abs() < 0.8;
                let cross = x == 0 || y == 0;
                let v = if ring || cross {
                    66
                } else if x % 26 == 0 || y % 26 == 0 {
                    22
                } else {
                    0
                };
                let scan = if y % 3 == 0 { 10 } else { 0 };
                let red = (72. - r * 0.23 + sweep * 139.) as u8;
                if trail * r < 2.0 {
                    [255, 154, 49, 255]
                } else {
                    [
                        red.saturating_add(v).saturating_sub(scan),
                        (6. + 18. * sweep) as u8 + v / 4,
                        4 + v / 7,
                        255,
                    ]
                }
            };
            c.rect(cx + x, cy + y, 1, 1, color);
        }
    }
    for (dx, dy) in [(-67, 56), (-36, -87), (66, -76), (98, -48), (58, 94)] {
        let (x, y) = (cx + dx, cy + dy);
        for r in (1..=10).rev() {
            let w = 2 * r + 1;
            c.rect(x - r, y - r, w, w, [255, 112, 12, 15]);
        }
        c.rect(x - 3, y - 3, 7, 7, GOLD);
        c.rect(x - 1, y - 1, 3, 3, LIGHT);
    }
    for sign in [-1, 1] {
        c.rect(cx + sign * 13, cy - 4, 2, 9, GOLD);
        c.rect(cx - 4, cy + sign * 13, 9, 2, GOLD);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Key {
    Normal,
    Primary,
    Destructive,
    Selected,
    Field,
}

pub(super) fn key(
    c: &mut Canvas,
    rect: Rect,
    kind: Key,
    hot: bool,
    down: bool,
    focus: bool,
) -> Color {
    let (x, y, w, h) = rect;
    if focus {
        c.outline(x - 4, y - 4, w + 8, h + 8, GOLD);
        c.outline(x - 3, y - 3, w + 6, h + 6, GOLD);
    }
    let (lit, shade) = if down { (SHADE, STEEL) } else { (STEEL, SHADE) };
    bevel(c, rect, BLACK, gray(112));
    bevel(c, inset(rect, 1), lit, shade);
    bevel(c, inset(rect, 2), lit, shade);
    bevel(c, inset(rect, 3), gray(52), gray(74));
    bevel(c, inset(rect, 4), BLACK, BLACK);
    let edge = if down || hot || focus {
        GOLD
    } else if kind == Key::Field {
        RULE
    } else {
        [170, 32, 16, 255]
    };
    let (ix, iy, iw, ih) = inset(rect, 5);
    c.outline(ix, iy, iw, ih, edge);
    let (bx, by, bw, bh) = inset(rect, 6);
    if kind == Key::Field {
        c.rect(bx, by, bw, bh, BLACK);
        return TEXT;
    }
    // A lit red lens behind a bevel, with darker ends and a fine glass reflection.
    let power = match kind {
        _ if down => 70,
        _ if hot => 252,
        Key::Primary => 205,
        Key::Destructive => 114,
        Key::Selected => 169,
        _ => 80,
    };
    for j in 0..bh {
        let dy = (j * 2 - bh).abs();
        let v = power - power * dy * dy / (bh * bh) * 3 / 4;
        let shine = if j < bh / 2 {
            16 - j * 14 / (bh / 2)
        } else {
            0
        };
        let row = [
            (v + shine).min(255) as u8,
            (shine + v / 15) as u8,
            (shine + v / 24) as u8,
            255,
        ];
        c.rect(bx, by + j, bw, 1, row);
    }
    let fade = bw / 4;
    for i in 0..fade {
        let alpha = (185 * (fade - i) * (fade - i) / (fade * fade)) as u8;
        for col in [bx + i, bx + bw - i - 1] {
            c.rect(col, by, 1, bh, [0, 0, 0, alpha]);
        }
    }
    bevel(
        c,
        (bx, by, bw, bh),
        if down { BLACK } else { [225, 70, 41, 255] },
        [70, 7, 4, 255],
    );
    if kind == Key::Selected {
        // Selected state stays legible even when the neighbouring key is highlighted.
        for i in 0..9 {
            c.rect(x + 15 + i, y + h / 2 - 8 + i, 1, 17 - i * 2, GOLD);
        }
    }
    if hot || down || focus {
        LIGHT
    } else if kind == Key::Destructive {
        [255, 229, 183, 255]
    } else {
        GOLD
    }
}

pub(super) fn step(c: &mut Canvas, x: i32, y: i32, n: i32) {
    let rect = (x, y, 46, 38);
    gradient(c, rect, [135, 17, 8, 255], [61, 6, 3, 255]);
    bevel(c, rect, [207, 58, 21, 255], RULE);
    crate::menu::font::label(c, &format!("{n:02}"), x, y + 6, 46, 22, true, GOLD);
}
