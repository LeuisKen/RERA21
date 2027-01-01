//! Pixel work for the metal and buttons is done only on a change of skin or size.
use super::{FLOAT, Rect, TEAM_FIRST, TEAM_LAST};
use crate::canvas::{Canvas, Image};
mod glyph;

pub(super) type Color = [u8; 4];
const DARK: Color = [7, 9, 13, 255];
const LIGHT: Color = [250, 250, 243, 255];
const GOLD: Color = [255, 193, 75, 255];

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub base: Color,
    pub rim: Color,
    pub edge: Color,
    pub ink: Color,
}

impl Palette {
    fn new(side: u8) -> Self {
        match side {
            1 => Self {
                base: [49, 29, 23, 255],
                rim: [182, 145, 83, 255],
                edge: [242, 75, 45, 255],
                ink: [255, 224, 163, 255],
            },
            2 => Self {
                base: [34, 22, 44, 255],
                rim: [140, 116, 158, 255],
                edge: [220, 115, 255, 255],
                ink: [244, 213, 255, 255],
            },
            _ => Self {
                base: [22, 34, 47, 255],
                rim: [123, 147, 169, 255],
                edge: [84, 205, 253, 255],
                ink: [188, 234, 255, 255],
            },
        }
    }
}

pub(super) fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0., 1.);
    let f = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
    [f(0), f(1), f(2), 255]
}

fn image(w: i32, h: i32, f: impl Fn(i32, i32) -> Color) -> Image {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            pixels.extend_from_slice(&f(x, y));
        }
    }
    Image::new(w as usize, h as usize, pixels)
}

fn grain(x: i32, y: i32) -> f32 {
    let p = (y * 173 + x * 37) ^ ((x * 83 + y * 51) >> 2);
    ((p & 63) as f32 - 31.) * 0.0013
}

fn disc(d: i32, f: impl Fn(f32, f32, f32, f32, f32) -> Color) -> Image {
    let r = d as f32 * 0.5;
    image(d, d, |i, j| {
        let x = (i as f32 + 0.5) / r - 1.;
        let y = (j as f32 + 0.5) / r - 1.;
        let t = (x * x + y * y).sqrt();
        if t >= 1. {
            return [0; 4];
        }
        let beam = (-0.58 * x - 0.81 * y) / t.max(0.0001);
        let mut color = f(x, y, t, beam, grain(i, j));
        color[3] = ((1. - t) * r * 255.).min(f32::from(color[3])) as u8;
        color
    })
}

// An oxidized radial rim with two fine highlights separated by a cut groove.
fn bevel(p: Palette, t: f32, b: f32, g: f32) -> Color {
    let polish = mix(p.rim, LIGHT, (b - 0.55) * 0.95);
    let cut = mix(DARK, polish, 0.57 + b * 0.37 + g);
    match t {
        v if v > 0.972 => DARK,
        v if v > 0.94 => mix(p.rim, LIGHT, b * 0.55),
        v if v > 0.86 => cut,
        v if v > 0.83 => mix(DARK, p.rim, 0.45 - b * 0.6),
        _ => DARK,
    }
}

fn cap(d: i32, p: Palette, pressed: bool) -> Image {
    disc(d, |x, y, t, b, g| {
        if t > 0.79 {
            if pressed && (0.85..0.97).contains(&t) {
                return mix(GOLD, LIGHT, b * 0.7);
            }
            if (0.835..0.95).contains(&t) && x.abs().min(y.abs()) < 0.064 {
                return mix(DARK, p.base, 0.6);
            }
            return bevel(p, t, b, g);
        }
        let lit = if pressed { GOLD } else { p.edge };
        if t > 0.754 {
            return mix(p.base, lit, 0.45 + b * 0.43 + g);
        }
        let shine = (1. - ((x + 0.23).powi(2) + (y + 0.58).powi(2)) * 2.0).max(0.);
        let base = mix(DARK, p.base, 0.91 - 0.4 * y - 0.75 * t * t);
        let face = mix(
            base,
            lit,
            g + if pressed {
                0.14 + t * t * 0.42
            } else {
                0.05 * (1. - t)
            },
        );
        mix(face, LIGHT, shine * shine * 0.25 + g)
    })
}

fn wheel(p: Palette) -> Image {
    disc(208, |x, y, t, b, g| {
        let (u, v) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if t > 0.967 {
            return bevel(p, t, b, g);
        }
        if t > 0.672 {
            if v < 0.156 && u > 0.70 || u < 0.75 && v < 0.102 {
                if u > 0.755 && v < (0.927 - u) * 0.73 {
                    return mix([219, 205, 170, 255], LIGHT, 0.54 - v * 5.);
                }
                if v < 0.135 {
                    return mix(DARK, p.rim, 0.09 + b * 0.09);
                }
                return mix(p.rim, LIGHT, b * 0.42);
            }
            if u - v < 0.036 && (0.728..0.925).contains(&t) {
                return mix(DARK, p.base, 0.35 + b * 0.10);
            }
            let axis = ((u - v).abs() - 0.104).abs();
            if axis < 0.016 && (0.73..0.89).contains(&t) {
                return mix(p.rim, LIGHT, 0.36 + b * 0.40);
            }
            if t < 0.722 {
                return mix(DARK, p.rim, 0.32 - b * 0.54);
            }
            // A recessed annular groove interrupts the broad highlight.
            let ridge = if (0.887..0.909).contains(&t) {
                -0.23
            } else if (0.874..0.887).contains(&t) {
                0.12
            } else {
                0.
            };
            let brushed = g * 1.35 + (t * 265.).sin() * 0.035 + ridge;
            return bevel(p, 0.858 + (t - 0.722) * 0.46, b * 0.85, brushed);
        }
        if t > 0.648 {
            return DARK;
        }
        if t > 0.618 {
            return mix(DARK, p.edge, 0.42 + b * 0.33);
        }
        let mut pit = mix(
            DARK,
            p.base,
            0.15 + g + (t * 4. - 1.).max(0.) * (0.55 - b * 0.3),
        );
        pit[3] = 226;
        pit
    })
}

fn knob(p: Palette) -> Image {
    disc(94, |x, y, t, b, g| {
        if t > 0.79 {
            return bevel(p, t, b, g);
        }
        if t > 0.72 {
            return mix(DARK, p.edge, 0.46 + 0.4 * b);
        }
        let (u, v) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if u > 0.265 && v < (0.50 - u) * 0.67 {
            return [255, 236, 188, 255];
        }
        let highlight = (1. - (x + 0.29).powi(2) * 2.6 - (y + 0.46).powi(2) * 3.5).max(0.);
        mix(
            mix(p.base, p.rim, 0.28 - y * 0.52 - t * 0.14),
            LIGHT,
            highlight * highlight * 0.41 + g,
        )
    })
}

fn strip(p: Palette) -> Image {
    image(256, 108, |x, y| {
        let dist = y.min(107 - y);
        let stripe = ((x / 8 + y * 37) ^ (y * 73)).rem_euclid(37) as f32 / 1100.;
        let base = mix(p.base, DARK, 0.42 - (y - 48).abs() as f32 * 0.005 + stripe);
        match dist {
            0 | 6 | 10 => DARK,
            1 | 2 => mix(p.rim, LIGHT, 0.32 + stripe),
            3..=5 => mix(p.base, p.rim, 1. - dist as f32 * 0.141),
            7 => mix(p.rim, p.edge, 0.30),
            8 | 9 | 11 | 13 => mix(p.rim, p.base, 0.78),
            _ => mix(base, p.rim, stripe + grain(x, y) * 0.42),
        }
    })
}

// Dark horizontal vanes behind a slotted steel guard. Repeating only
// the recessed texture keeps the safe area independent of the dock height.
fn grille(p: Palette) -> Image {
    image(256, 24, |x, y| {
        let row = y % 8;
        let col = x % 64;
        let bias = grain(x, y);
        let light = match col {
            0 | 1 => 0.04,
            2 => 0.36,
            3..=6 => 0.23,
            7 => 0.09,
            _ => match row {
                0 | 1 => 0.02,
                2 => 0.09,
                3 => 0.29,
                4 => 0.23,
                5 => 0.16,
                _ => 0.08,
            },
        };
        mix(DARK, p.rim, light + bias)
    })
}

pub(super) struct Art {
    pub side: u8,
    pub diameter: i32,
    pub p: Palette,
    bar: Image,
    grille: Image,
    bolt: Image,
    pub wheel: Image,
    pub knob: Image,
    cap: [Image; 2],
    marks: [Image; 15],
}

impl Art {
    pub(super) fn new(side: u8, diameter: i32) -> Self {
        let p = Palette::new(side);
        let marks = std::array::from_fn(|i| {
            let id = if i == 14 {
                FLOAT
            } else if i <= TEAM_FIRST as usize {
                i as u8
            } else {
                i as u8 + TEAM_LAST - TEAM_FIRST
            };
            glyph::make(id, diameter * 46 / 96, p)
        });
        Self {
            p,
            side,
            diameter,
            bar: strip(p),
            grille: grille(p),
            bolt: disc(20, |x, y, t, b, g| {
                if t > 0.81 || t < 0.64 && (x + y).abs() < 0.19 {
                    DARK
                } else {
                    mix(p.rim, LIGHT, b * 0.86 + g)
                }
            }),
            wheel: wheel(p),
            knob: knob(p),
            cap: [cap(diameter, p, false), cap(diameter, p, true)],
            marks,
        }
    }

    pub(super) fn rail(&self, c: &mut Canvas, rect: Rect, safe_bottom: i32) {
        rect.cover(c);
        let (width, stride) = (c.w.min(rect.w.max(0) as usize) * 4, c.w * 4);
        let bottom = rect.y + rect.h;
        let vent = safe_bottom.clamp(0, rect.h);
        let footer = bottom - vent;
        if vent > 0 {
            c.labels.cover(0, footer, c.w as i32, vent, c.w as i32);
        }
        for y in rect.y.max(0)..bottom.min(c.h as i32) {
            let (tile, row) = if y >= footer && y < bottom - 3 {
                (&self.grille, (y - footer) as usize % self.grille.h)
            } else {
                let offset = y - rect.y;
                let end = if y >= footer { bottom } else { footer };
                let line = if end - y <= 14 {
                    108 - (end - y)
                } else if offset < 14 {
                    offset
                } else {
                    14 + (offset - 14) % 80
                };
                (&self.bar, line as usize)
            };
            let src = &tile.pixels[row * tile.w * 4..][..tile.w * 4];
            // The guard runs under both the field and the sidebar.
            let bytes = if y >= footer { stride } else { width };
            let line = &mut c.pixels[y as usize * stride..][..bytes];
            for span in line.chunks_mut(src.len()) {
                span.copy_from_slice(&src[..span.len()]);
            }
        }
        if footer - rect.y >= 108 {
            let cy = rect.y + 54;
            c.rect(0, cy - 50, 22, 100, DARK);
            c.outline(1, cy - 48, 20, 96, self.p.rim);
            for i in -3..=3 {
                c.rect(5, cy + i * 10 - 4, 8, 8, self.p.edge);
                c.rect(14, cy + i * 10 - 4, 3, 8, mix(self.p.edge, LIGHT, 0.55));
            }
        }
    }

    pub(super) fn key(&self, c: &mut Canvas, id: u8, (x, y): (i32, i32), pressed: bool) {
        let half = self.diameter / 2;
        let i = match id {
            FLOAT => 14,
            id if id < TEAM_FIRST => id,
            TEAM_FIRST..=TEAM_LAST => TEAM_FIRST,
            id => id - (TEAM_LAST - TEAM_FIRST),
        };
        c.blit(&self.cap[pressed as usize], x - half, y - half);
        if let Some(glyph) = self.marks.get(i as usize) {
            c.blit(
                glyph,
                x - glyph.w as i32 / 2,
                y - self.diameter * 36 / 96 + i32::from(pressed) * 2,
            );
        }
    }

    pub(super) fn console(&self, c: &mut Canvas, r: Rect) {
        let Rect { x, y, w, h } = r;
        r.cover(c);
        let p = self.p;
        c.rect(x + 5, y + 7, w, h, [0, 0, 0, 120]);
        c.rect(x, y, w, h, DARK);
        for d in 0..20 {
            let chrome = match d {
                0 | 1 | 15 | 18 => DARK,
                2 | 3 | 11 => mix(p.rim, LIGHT, 0.63),
                4..=10 => mix(p.rim, p.base, (d - 4) as f32 * 0.105),
                _ => mix(p.base, p.rim, 0.3),
            };
            c.outline(x + d, y + d, w - 2 * d, h - 2 * d, chrome);
        }
        for i in 20..h - 20 {
            let t = if i % 4 == 0 { 0.60 } else { 0.50 };
            let color = if i < 106 {
                mix(p.base, p.rim, (106 - i) as f32 * 0.0026)
            } else {
                mix(p.base, DARK, t)
            };
            c.rect(x + 20, y + i, w - 40, 1, color);
        }
        c.rect(x + 20, y + 106, w - 40, 3, DARK);
        c.rect(x + 20, y + 110, w - 40, 2, p.rim);
        c.rect(x + 45, y + 489, w - 90, 2, DARK);
        c.rect(x + 45, y + 491, w - 90, 2, mix(p.rim, DARK, 0.62));
        for dx in [false, true] {
            let across = |u| if dx { x + w - u } else { x + u };
            for dy in [false, true] {
                for i in 0..47 {
                    let len = 48 - (i - 19).max(0);
                    let steel = mix(p.rim, DARK, i as f32 * 0.012);
                    c.rect(
                        across(if dx { len } else { 2 }),
                        if dy { y + h - 3 - i } else { y + 2 + i },
                        len - 2,
                        1,
                        steel,
                    );
                }
                c.blit(
                    &self.bolt,
                    across(20) - 10,
                    if dy { y + h - 30 } else { y + 10 },
                );
            }
            // Recessed grip on each side of the title.
            let tx = across(if dx { 164 } else { 60 });
            c.rect(tx, y + 46, 104, 36, DARK);
            c.outline(tx - 2, y + 44, 108, 40, mix(p.rim, DARK, 0.35));
            for k in 0..7 {
                let glow = if k >= 4 { p.edge } else { p.rim };
                let start = if dx { 6 - k } else { k };
                for v in 0..26 {
                    c.rect(
                        tx + 4 + start * 14 + (26 - v) / 4,
                        y + 51 + v,
                        7,
                        1,
                        mix(glow, p.base, v as f32 * 0.021),
                    );
                }
            }
        }
    }

    pub(super) fn panel(&self, c: &mut Canvas, r: Rect, lit: bool) {
        r.cover(c);
        let Rect { x, y, w, h } = r;
        let p = self.p;
        let color = if lit { GOLD } else { p.rim };
        let line = if lit { GOLD } else { p.edge };
        for v in 0..h {
            let d = v.min(h - 1 - v);
            let dx = (14 - d).max(0);
            let width = w - 2 * dx;
            let darken = if lit { 0.30 } else { 0.17 };
            let f = v as f32 / h as f32;
            let face = mix(
                p.base,
                line,
                darken * (1. - f).powi(3) + if f > 0.5 { 0.0 } else { 0.042 },
            );
            let shade = match d {
                0 | 1 | 6..=8 => DARK,
                2 | 3 => mix(color, LIGHT, if f < 0.5 { 0.56 } else { 0.05 }),
                4 | 5 => mix(color, DARK, 0.5),
                9..=10 => mix(DARK, line, if f < 0.5 { 0.75 } else { 0.36 }),
                _ => face,
            };
            c.rect(x + dx, y + v, width, 1, shade);
            if d > 2 {
                c.rect(x + dx, y + v, 6, 1, DARK);
                c.rect(x + dx + 1, y + v, 3, 1, color);
                c.rect(x + w - dx - 6, y + v, 6, 1, DARK);
                c.rect(x + w - dx - 4, y + v, 3, 1, mix(color, DARK, 0.35));
            }
        }
    }
    pub(super) fn selector(&self, c: &mut Canvas, rect: Rect, forward: bool) {
        let x = rect.x + rect.w - 244;
        let y = rect.y + 15;
        let h = rect.h - 30;
        c.rect(x, y, 218, h, DARK);
        c.outline(x, y, 218, h, mix(self.p.rim, DARK, 0.6));
        c.rect(x + 2, y + h - 2, 214, 2, self.p.rim);
        let cy = rect.center().1;
        for delta in -10i32..=10 {
            c.rect(x + 198 - delta.abs(), cy + delta, 5, 1, self.p.ink);
            if !forward {
                c.rect(x + 15 + delta.abs(), cy + delta, 5, 1, self.p.ink);
            }
        }
    }
}
