//! Cache the stick and key faces by skin and size. Panels follow the active layout.
use super::{FLOAT, Rect, TEAM_FIRST, TEAM_LAST};
use crate::canvas::{Canvas, Image};
use crate::hud::TouchTheme;
mod glyph;

pub(super) type Color = [u8; 4];
pub(super) fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0., 1.);
    let f = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
    [f(0), f(1), f(2), 255]
}

fn shadow(theme: TouchTheme) -> Color {
    mix([0, 0, 0, 255], theme.base, 0.2)
}

fn bevel_depth(theme: TouchTheme) -> f32 {
    0.10 + 0.03 * f32::from(theme.bevel.clamp(1, 4))
}

fn face_limit(theme: TouchTheme) -> f32 {
    1.0 - bevel_depth(theme) - 0.04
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

fn disc(d: i32, theme: TouchTheme, f: impl Fn(f32, f32, f32, f32, f32) -> Color) -> Image {
    let r = d as f32 * 0.5;
    image(d, d, |i, j| {
        let x = (i as f32 + 0.5) / r - 1.;
        let y = (j as f32 + 0.5) / r - 1.;
        let t = (x * x + y * y).sqrt();
        if t >= 1. {
            return [0; 4];
        }
        let beam = (-0.58 * x - 0.81 * y) / t.max(0.0001);
        let mut color = f(x, y, t, beam, theme.texture(i, j));
        color[3] = ((1. - t) * r * 255.).min(f32::from(color[3])) as u8;
        color
    })
}

// An oxidized radial rim with two fine highlights separated by a cut groove.
fn bevel(theme: TouchTheme, t: f32, b: f32, g: f32) -> Color {
    let dark = shadow(theme);
    let depth = bevel_depth(theme);
    let outer = 1.0 - depth * 0.16;
    let shine = 1.0 - depth * 0.35;
    let cut = 1.0 - depth * 0.82;
    let groove = 1.0 - depth;
    let polish = mix(theme.metal, theme.highlight, (b - 0.55) * 0.95);
    let brushed = mix(dark, polish, 0.57 + b * 0.37 + g);
    match t {
        v if v > outer => dark,
        v if v > shine => mix(theme.metal, theme.highlight, b * 0.55),
        v if v > cut => brushed,
        v if v > groove => mix(dark, theme.metal, 0.45 - b * 0.6),
        _ => dark,
    }
}

fn cap(d: i32, theme: TouchTheme, pressed: bool) -> Image {
    let face = face_limit(theme);
    let ring = face + (1.0 - face) * 0.18;
    disc(d, theme, move |x, y, t, b, g| {
        if t > face {
            if pressed && (ring..0.97).contains(&t) {
                return mix(theme.accent, theme.highlight, b * 0.7);
            }
            if ((face + 0.045)..(face + 0.16)).contains(&t) && x.abs().min(y.abs()) < 0.064 {
                return mix(shadow(theme), theme.base, 0.6);
            }
            return bevel(theme, t, b, g);
        }
        let lit = if pressed {
            mix(theme.accent, theme.highlight, 0.5)
        } else {
            theme.accent
        };
        if t > face - 0.036 {
            return mix(theme.base, lit, 0.45 + b * 0.43 + g);
        }
        let shine = (1. - ((x + 0.23).powi(2) + (y + 0.58).powi(2)) * 2.0).max(0.);
        let base = mix(shadow(theme), theme.base, 0.91 - 0.4 * y - 0.75 * t * t);
        let face = mix(
            base,
            lit,
            g + if pressed {
                0.14 + t * t * 0.42
            } else {
                0.05 * (1. - t)
            },
        );
        mix(face, theme.highlight, shine * shine * 0.25 + g)
    })
}

fn wheel(theme: TouchTheme, radius: i32) -> Image {
    let face = face_limit(theme);
    disc(radius * 2, theme, move |x, y, t, b, g| {
        let (u, v) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if t > 1.0 - bevel_depth(theme) * 0.16 {
            return bevel(theme, t, b, g);
        }
        if t > face - 0.118 {
            if v < 0.156 && u > 0.70 || u < 0.75 && v < 0.102 {
                if u > 0.755 && v < (0.927 - u) * 0.73 {
                    return mix(
                        mix(theme.metal, theme.highlight, 0.55),
                        theme.highlight,
                        0.54 - v * 5.,
                    );
                }
                if v < 0.135 {
                    return mix(shadow(theme), theme.metal, 0.09 + b * 0.09);
                }
                return mix(theme.metal, theme.highlight, b * 0.42);
            }
            if u - v < 0.036 && (face - 0.062..face + 0.135).contains(&t) {
                return mix(shadow(theme), theme.base, 0.35 + b * 0.10);
            }
            let axis = ((u - v).abs() - 0.104).abs();
            if axis < 0.016 && (face - 0.06..face + 0.10).contains(&t) {
                return mix(theme.metal, theme.highlight, 0.36 + b * 0.40);
            }
            if t < face - 0.068 {
                return mix(shadow(theme), theme.metal, 0.32 - b * 0.54);
            }
            // A recessed annular groove interrupts the broad highlight.
            let ridge = if (face + 0.097..face + 0.119).contains(&t) {
                -0.23
            } else if (face + 0.084..face + 0.097).contains(&t) {
                0.12
            } else {
                0.
            };
            let brushed = g * 1.35 + (t * 265.).sin() * 0.035 + ridge;
            return bevel(
                theme,
                0.858 + (t - (face - 0.068)) * 0.46,
                b * 0.85,
                brushed,
            );
        }
        if t > face - 0.142 {
            return shadow(theme);
        }
        if t > face - 0.172 {
            return mix(shadow(theme), theme.accent, 0.42 + b * 0.33);
        }
        let mut pit = mix(
            shadow(theme),
            theme.base,
            0.15 + g + (t * 4. - 1.).max(0.) * (0.55 - b * 0.3),
        );
        pit[3] = 226;
        pit
    })
}

fn knob(theme: TouchTheme, radius: i32) -> Image {
    let face = face_limit(theme);
    let half = (47 * radius + super::STICK_RADIUS / 2) / super::STICK_RADIUS;
    disc(2 * half, theme, move |x, y, t, b, g| {
        if t > face {
            return bevel(theme, t, b, g);
        }
        if t > face - 0.07 {
            return mix(shadow(theme), theme.accent, 0.46 + 0.4 * b);
        }
        let (u, v) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if u > 0.265 && v < (0.50 - u) * 0.67 {
            return mix(theme.metal, theme.highlight, 0.72);
        }
        let shine = (1. - (x + 0.29).powi(2) * 2.6 - (y + 0.46).powi(2) * 3.5).max(0.);
        mix(
            mix(theme.base, theme.metal, 0.28 - y * 0.52 - t * 0.14),
            theme.highlight,
            shine * shine * 0.41 + g,
        )
    })
}

/// 64px cardinal move pad: rim notches plus a four-way cross, accent when held.
fn handle(theme: TouchTheme, pressed: bool) -> Image {
    let face = face_limit(theme);
    let ring = face + (1.0 - face) * 0.22;
    disc(64, theme, move |x, y, t, b, g| {
        let (u, v) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if t > face {
            if pressed && (ring..0.97).contains(&t) {
                return mix(theme.accent, theme.highlight, b * 0.7);
            }
            if ((face + 0.04)..(face + 0.17)).contains(&t) && v < 0.11 {
                return mix(shadow(theme), theme.base, 0.58);
            }
            return bevel(theme, t, b, g);
        }
        if v < 0.20 && u > 0.10 {
            let tip = mix(
                theme.metal,
                theme.highlight,
                if pressed {
                    0.62 + b * 0.28
                } else {
                    0.42 + b * 0.34
                },
            );
            if u > 0.52 && v < (0.90 - u) * 0.80 {
                return mix(tip, theme.highlight, 0.48 - v * 3.2);
            }
            if v < 0.125 {
                return mix(
                    shadow(theme),
                    tip,
                    0.28 + b * 0.18 + if pressed { 0.16 } else { 0. },
                );
            }
            return mix(theme.metal, tip, 0.55 + b * 0.2);
        }
        if u - v < 0.04 && (0.16..face - 0.02).contains(&t) {
            return mix(shadow(theme), theme.base, 0.40 + b * 0.12);
        }
        let lit = if pressed {
            mix(theme.accent, theme.highlight, 0.35)
        } else {
            theme.base
        };
        let shine = (1. - ((x + 0.20).powi(2) + (y + 0.42).powi(2)) * 2.8).max(0.);
        let face = mix(
            mix(shadow(theme), lit, 0.78 - 0.35 * t * t + g),
            theme.highlight,
            shine * shine * 0.22,
        );
        if pressed {
            mix(face, theme.accent, 0.10 + (1. - t) * 0.08)
        } else {
            face
        }
    })
}

fn attenuate(img: &mut Image, transparency: u8) {
    let keep = 100u16 - u16::from(transparency);
    if keep >= 100 {
        return;
    }
    for px in crate::canvas::as_pixels_mut(&mut img.pixels) {
        px[3] = ((u16::from(px[3]) * keep) / 100) as u8;
    }
}

fn strip(theme: TouchTheme) -> Image {
    let dark = shadow(theme);
    image(256, 108, |x, y| {
        let dist = y.min(107 - y);
        let stripe = ((x / 8 + y * 37) ^ (y * 73)).rem_euclid(37) as f32 / 1100.;
        let base = mix(
            theme.base,
            dark,
            0.42 - (y - 48).abs() as f32 * 0.005 + stripe,
        );
        match dist {
            0 | 6 | 10 => dark,
            1 | 2 => mix(theme.metal, theme.highlight, 0.32 + stripe),
            3..=5 => mix(theme.base, theme.metal, 1. - dist as f32 * 0.141),
            7 => mix(theme.metal, theme.accent, 0.30),
            8 | 9 | 11 | 13 => mix(theme.metal, theme.base, 0.78),
            _ => mix(base, theme.metal, stripe + theme.texture(x, y) * 0.42),
        }
    })
}

pub(super) struct Art {
    pub theme: TouchTheme,
    pub diameter: i32,
    pub transparency: u8,
    bar: Image,
    bolt: Image,
    pub wheel: Image,
    pub knob: Image,
    handle: [Image; 2],
    cap: [Image; 2],
    marks: [Image; 15],
}

impl Art {
    pub(super) fn new(theme: TouchTheme, diameter: i32, transparency: u8, radius: i32) -> Self {
        let transparency = transparency.min(super::MAX_TRANSPARENCY);
        let marks = std::array::from_fn(|i| {
            let id = if i == 14 {
                FLOAT
            } else if i <= TEAM_FIRST as usize {
                i as u8
            } else {
                i as u8 + TEAM_LAST - TEAM_FIRST
            };
            glyph::make(id, diameter * 46 / 96, theme)
        });
        let dark = shadow(theme);
        let mut wheel = wheel(theme, radius);
        let mut knob = knob(theme, radius);
        let mut grips = [handle(theme, false), handle(theme, true)];
        for grip in &mut grips {
            attenuate(grip, transparency);
        }
        attenuate(&mut wheel, transparency);
        attenuate(&mut knob, transparency);
        Self {
            theme,
            diameter,
            transparency,
            bar: strip(theme),
            bolt: disc(20, theme, move |x, y, t, b, g| {
                if t > 0.81 || t < 0.64 && (x + y).abs() < 0.19 {
                    dark
                } else {
                    mix(theme.metal, theme.highlight, b * 0.86 + g)
                }
            }),
            wheel,
            knob,
            handle: grips,
            cap: [cap(diameter, theme, false), cap(diameter, theme, true)],
            marks,
        }
    }

    pub(super) fn grip(&self, c: &mut Canvas, (x, y): (i32, i32), down: bool) {
        c.blit(&self.handle[down as usize], x - 32, y - 32);
    }

    pub(super) fn rail(&self, c: &mut Canvas, rect: Rect) {
        rect.cover(c);
        let (width, stride) = (c.w.min(rect.w.max(0) as usize) * 4, c.w * 4);
        let bottom = rect.y + rect.h;
        let dark = shadow(self.theme);
        let tile = &self.bar;
        for y in rect.y.max(0)..bottom.min(c.h as i32) {
            let offset = y - rect.y;
            let row = if bottom - y <= 14 {
                108 - (bottom - y)
            } else if offset < 14 {
                offset
            } else {
                14 + (offset - 14) % 80
            } as usize;
            let src = &tile.pixels[row * tile.w * 4..][..tile.w * 4];
            let line = &mut c.pixels[y as usize * stride..][..width];
            for span in line.chunks_mut(src.len()) {
                span.copy_from_slice(&src[..span.len()]);
            }
        }
        if rect.h >= 108 {
            let cy = rect.y + 54;
            c.rect(0, cy - 50, 22, 100, dark);
            c.outline(1, cy - 48, 20, 96, self.theme.metal);
            for i in -3..=3 {
                c.rect(5, cy + i * 10 - 4, 8, 8, self.theme.accent);
                c.rect(
                    14,
                    cy + i * 10 - 4,
                    3,
                    8,
                    mix(self.theme.accent, self.theme.highlight, 0.55),
                );
            }
        }
    }

    pub(super) fn key(
        &self,
        c: &mut Canvas,
        id: u8,
        (x, y): (i32, i32),
        pressed: bool,
        opacity: u8,
    ) {
        let half = self.diameter / 2;
        let i = match id {
            FLOAT => 14,
            id if id < TEAM_FIRST => id,
            TEAM_FIRST..=TEAM_LAST => TEAM_FIRST,
            id => id - (TEAM_LAST - TEAM_FIRST),
        };
        c.blit_faded(
            &self.cap[pressed as usize],
            x - half,
            y - half,
            [4096; 3],
            opacity,
        );
        if let Some(glyph) = self.marks.get(i as usize) {
            c.blit_faded(
                glyph,
                x - glyph.w as i32 / 2,
                y - self.diameter * 36 / 96 + i32::from(pressed) * 2,
                [4096; 3],
                opacity,
            );
        }
    }

    pub(super) fn console(&self, c: &mut Canvas, r: Rect) {
        let Rect { x, y, w, h } = r;
        r.cover(c);
        let theme = self.theme;
        let dark = shadow(theme);
        let frame = 12 + i32::from(theme.bevel.clamp(1, 4)) * 2;
        c.rect(x + 5, y + 7, w, h, [0, 0, 0, 120]);
        c.rect(x, y, w, h, dark);
        for d in 0..frame {
            let chrome = if d <= 1 || d == frame - 5 || d == frame - 2 {
                dark
            } else if d <= 3 || d == frame - 9 {
                mix(theme.metal, theme.highlight, 0.63)
            } else if (4..=10).contains(&d) {
                mix(theme.metal, theme.base, (d - 4) as f32 * 0.105)
            } else {
                mix(theme.base, theme.metal, 0.3)
            };
            c.outline(x + d, y + d, w - 2 * d, h - 2 * d, chrome);
        }
        for i in frame..h - frame {
            let t = if i % 4 == 0 { 0.60 } else { 0.50 };
            let color = if i < 106 {
                mix(theme.base, theme.metal, (106 - i) as f32 * 0.0026)
            } else {
                mix(theme.base, dark, t)
            };
            c.rect(x + frame, y + i, w - 2 * frame, 1, color);
        }
        c.rect(x + frame, y + 106, w - 2 * frame, 3, dark);
        c.rect(x + frame, y + 110, w - 2 * frame, 2, theme.metal);
        c.rect(x + 45, y + 489, w - 90, 2, dark);
        c.rect(x + 45, y + 491, w - 90, 2, mix(theme.metal, dark, 0.62));
        for dx in [false, true] {
            let across = |u| if dx { x + w - u } else { x + u };
            for dy in [false, true] {
                for i in 0..47 {
                    let len = 48 - (i - 19).max(0);
                    let steel = mix(theme.metal, dark, i as f32 * 0.012);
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
            c.rect(tx, y + 46, 104, 36, dark);
            c.outline(tx - 2, y + 44, 108, 40, mix(theme.metal, dark, 0.35));
            for k in 0..7 {
                let glow = if k >= 4 { theme.accent } else { theme.metal };
                let start = if dx { 6 - k } else { k };
                for v in 0..26 {
                    c.rect(
                        tx + 4 + start * 14 + (26 - v) / 4,
                        y + 51 + v,
                        7,
                        1,
                        mix(glow, theme.base, v as f32 * 0.021),
                    );
                }
            }
        }
    }

    pub(super) fn panel(&self, c: &mut Canvas, r: Rect, lit: bool) {
        r.cover(c);
        let Rect { x, y, w, h } = r;
        let theme = self.theme;
        let dark = shadow(theme);
        let color = if lit {
            mix(theme.accent, theme.highlight, 0.5)
        } else {
            theme.metal
        };
        let line = if lit {
            mix(theme.accent, theme.highlight, 0.5)
        } else {
            theme.accent
        };
        for v in 0..h {
            let d = v.min(h - 1 - v);
            let dx = (14 - d).max(0);
            let width = w - 2 * dx;
            let darken = if lit { 0.30 } else { 0.17 };
            let f = v as f32 / h as f32;
            let face = mix(
                theme.base,
                line,
                darken * (1. - f).powi(3) + if f > 0.5 { 0.0 } else { 0.042 },
            );
            let shade = match d {
                0 | 1 | 6..=8 => dark,
                2 | 3 => mix(color, theme.highlight, if f < 0.5 { 0.56 } else { 0.05 }),
                4 | 5 => mix(color, dark, 0.5),
                9..=10 => mix(dark, line, if f < 0.5 { 0.75 } else { 0.36 }),
                _ => face,
            };
            c.rect(x + dx, y + v, width, 1, shade);
            if d > 2 {
                c.rect(x + dx, y + v, 6, 1, dark);
                c.rect(x + dx + 1, y + v, 3, 1, color);
                c.rect(x + w - dx - 6, y + v, 6, 1, dark);
                c.rect(x + w - dx - 4, y + v, 3, 1, mix(color, dark, 0.35));
            }
        }
    }

    pub(super) fn selector(&self, c: &mut Canvas, rect: Rect, forward: bool) {
        let x = rect.x + rect.w - 244;
        let y = rect.y + 15;
        let h = rect.h - 30;
        let dark = shadow(self.theme);
        c.rect(x, y, 218, h, dark);
        c.outline(x, y, 218, h, mix(self.theme.metal, dark, 0.6));
        c.rect(x + 2, y + h - 2, 214, 2, self.theme.metal);
        let cy = rect.center().1;
        for delta in -10i32..=10 {
            c.rect(x + 198 - delta.abs(), cy + delta, 5, 1, self.theme.ink);
            if !forward {
                c.rect(x + 15 + delta.abs(), cy + delta, 5, 1, self.theme.ink);
            }
        }
    }
}
