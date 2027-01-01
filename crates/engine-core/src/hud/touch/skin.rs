//! Opaque sidebar plate. Bake the metal once and re-engrave only changed keys.
use super::{Geometry, Rect};
use crate::{
    canvas::{Canvas, Image, as_pixels},
    hud::{
        TouchTheme,
        theme::{Artwork, Bounds},
    },
    menu::font::label,
};

type Rgba = [u8; 4];

/// Theme colours plus the shadow and bevel width derived from them.
#[derive(Clone, Copy)]
struct Alloy {
    theme: TouchTheme,
    shadow: Rgba,
    bevel: i32,
}

fn blend(a: Rgba, b: Rgba, factor: f32) -> Rgba {
    let t = factor.clamp(0., 1.);
    let f = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
    [f(0), f(1), f(2), 255]
}

fn inset(r: Rect, amount: i32) -> Rect {
    Rect {
        x: r.x + amount,
        y: r.y + amount,
        w: r.w - amount * 2,
        h: r.h - amount * 2,
    }
}

impl Alloy {
    fn new(theme: TouchTheme) -> Self {
        Self {
            theme,
            shadow: blend([0, 0, 0, 255], theme.base, 0.2),
            bevel: i32::from(theme.bevel.clamp(1, 4)),
        }
    }

    /// Width of a complete edge: the bevel between two dark seams.
    fn edge(self) -> i32 {
        self.bevel + 2
    }

    fn rim(self, r: Rect, x: i32, y: i32) -> Rgba {
        let dx = x.min(r.w - x - 1);
        let dy = y.min(r.h - y - 1);
        let d = dx.min(dy);
        let light = if dx < dy { x * 2 < r.w } else { y * 2 < r.h };
        let shine = (0.66 - ((y % 108) - 32).abs() as f32 * 0.022).max(0.);
        let metal = blend(self.theme.metal, self.theme.highlight, shine);
        let screw = (dx - 10).pow(2) + (dy - 10).pow(2);
        let level = if screw < 33 {
            if screw > 20 || (dx + dy - 20).abs() <= 1 {
                0.03
            } else {
                1. - (dy - 6) as f32 * 0.09
            }
        } else {
            let seam = self.bevel + 1;
            if d == 0 || d == seam || d == 15 {
                0.05
            } else if d == 1 || d == seam + 1 || d == 13 {
                if light { 1. } else { 0.39 }
            } else if d <= 12 {
                if light { 0.75 } else { 0.57 }
            } else if d == 14 || d == 16 {
                0.34
            } else {
                0.13
            }
        };
        blend(self.shadow, metal, level + self.theme.texture(x, y))
    }

    fn frame(self, r: Rect, x: i32, y: i32) -> Rgba {
        let dx = x.min(r.w - 1 - x);
        let dy = y.min(r.h - 1 - y);
        if dx < 18 || dy < 18 {
            if (6..=12).contains(&dx) && dy > 26 {
                let glow = if dx == 9 { 0.85 } else { 0.35 };
                return blend(self.shadow, self.theme.accent, glow);
            }
            return self.rim(r, x, y);
        }
        blend(self.shadow, self.theme.base, 0.5 + self.theme.texture(x, y))
    }

    fn scope(self, r: Rect, x: i32, y: i32) -> Rgba {
        let (u, v) = ((x - r.w / 2).abs(), (y - r.h / 2).abs());
        let radius = (u * u + v * v) as f32;
        let t = radius.sqrt();
        let mark = (t - 18.).abs() < 1.3 || (u.min(v) < 2 && (8..=29).contains(&u.max(v)));
        let lines =
            u.min(v) == 0 || (t % 34. < 1. && t < 109.) || (u.min(v) < 5 && u.max(v) % 17 == 0);
        let brightness = if mark {
            0.57
        } else if lines {
            0.19
        } else {
            0.04 + (y % 3) as f32 * 0.009
        };
        blend(
            self.shadow,
            self.theme.accent,
            brightness + (0.07 - radius * 0.000005).max(0.),
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    On,
    Dim,
    Ready,
}

impl State {
    fn from_frame(frame: usize) -> Self {
        match frame {
            2 => Self::Dim,
            3 => Self::Ready,
            1 | 4 => Self::On,
            _ => Self::Idle,
        }
    }
    // Every colour passes through `blend`, which keeps the plate opaque.
    fn ink(self, p: Alloy) -> Rgba {
        match self {
            Self::Idle => blend(p.shadow, p.theme.ink, 1.),
            Self::Dim => blend(p.shadow, p.theme.ink, 0.5),
            Self::On => p.theme.highlight,
            Self::Ready => p.shadow,
        }
    }

    fn border(self, p: Alloy) -> Rgba {
        match self {
            Self::Idle => blend(p.shadow, p.theme.metal, 1.),
            Self::Dim => blend(p.shadow, p.theme.metal, 0.55),
            Self::On => blend(p.shadow, p.theme.accent, 1.),
            Self::Ready => p.theme.highlight,
        }
    }
}

// Icon coordinates run from -16 to +16, independent of the touchscreen scale.
fn icon(id: usize, x: f32, y: f32) -> bool {
    let (u, v) = (x.abs(), y.abs());
    let ring = |cx: f32, cy: f32, r: f32| ((x - cx).hypot(y - cy) - r).abs() < 1.65;
    let disc = |cx: f32, cy: f32, r: f32| (x - cx).hypot(y - cy) <= r;
    match id {
        0 => {
            (u < 14. && (y + u - 8.).abs() < 2.3)
                || (u < 10. && (y + u + 1.).abs() < 2.2)
                || (u > 7. && u < 15. && (y - u + 16.).abs() < 2.5)
                || disc(0., 10., 2.2)
        }
        1 => {
            u <= 14.
                && ((y - (u - 7.).abs() * 0.6).abs() < 10.5 && (u >= 12. || (u - 6.).abs() < 1.4)
                    || ((y - (u - 7.).abs() * 0.6).abs() - 10.).abs() < 1.5)
        }
        2 => {
            !disc(0., 0., 5.)
                && (disc(0., 0., 11.)
                    || (disc(0., 0., 14.5) && (u.min(v) < 2.6 || (u - v).abs() < 3.7)))
        }
        3 => {
            (disc(6., -6., 8.8) && !disc(9., -9., 6.5))
                || ((x + y).abs() < 3.8 && (-11.5..=4.).contains(&x))
                || ring(-10., 10., 2.6)
        }
        4 => {
            ring(0., 0., 13.5)
                || (u < 1.3 && v <= 10.)
                || ((ring(0., -3.5, 3.9) && x < 2.) || (ring(0., 3.5, 3.9) && x > -2.))
        }
        5 => {
            ((-6.0..=12.).contains(&y) && u <= 12. && (u >= 4. || y <= 1.))
                || ((-6.0..=2.).contains(&y) && u < 15.)
                || (x > 3. && x < 10. && y < 0. && y > -14.)
                || (u < 13. && y > -11. && y < -4. && (x + 20.) % 8. < 4.5)
        }
        6 => {
            (v < 9. && u.min(v) < 1.7)
                || ((-13.0..=14.).contains(&y)
                    && ((u - 11. + (y - 1.).max(0.).powi(2) * 0.064).abs() < 1.7
                        || ((y + 13. - u * 0.28).abs() < 1.8 && u < 11.)))
        }
        7 => {
            (disc(0., -5., 9.5) && y < 0.)
                || (u < 12. && (y + 3.).abs() < 1.7)
                || disc(0., 0., 6.)
                || ((y - 14.).hypot(x) < 12. && y > 6. && y < 14.)
        }
        8 => {
            (u < 12. && (y - 3.).abs() < 3.)
                || (v < 5. && u < 8.)
                || ((y - 9.).abs() <= 3.5 && u < 14. && !((y - 9.).abs() < 1.5 && u % 7. < 4.))
                || ((x + 3.).abs() < 5. && (y + 5.).abs() < 3.)
                || ((-2.0..=15.).contains(&x) && (y + 7. + x * 0.18).abs() < 1.8)
        }
        9 | 10 => u < 12. && ((if id == 9 { y } else { -y }) + u - 6.).abs() < 2.65,
        _ => v < 12. && (x + v * 0.8 - 5.).abs() < 2.2,
    }
}

const TEXT: [(&str, &str); 11] = [
    ("外交", "Allies"),
    ("地图", "Map"),
    ("设置", "Options"),
    ("维修", "Repair"),
    ("变卖", "Sell"),
    ("建筑", "Build"),
    ("防御", "Defend"),
    ("步兵", "Troops"),
    ("车辆", "Units"),
    ("下页", "Next"),
    ("上页", "Prev"),
];

fn legend_size(r: Rect, zh: bool) -> i32 {
    (r.h * 2 / 5)
        .min(30)
        .min(if zh { r.w / 2 - 4 } else { r.w / 4 })
        .max(1)
}

/// Icon box height and vertical center inside a key. The fold handle has no label.
fn icon_box(r: Rect, id: usize) -> (i32, i32) {
    if id == 11 {
        (r.w.clamp(1, 36), r.h / 2)
    } else {
        ((r.h / 2 - 7).clamp(1, 40), r.h / 4 + 3)
    }
}

/// Mod artwork and its destination, relative to the key.
#[derive(Clone, Copy)]
struct Glyph<'a> {
    image: &'a Image,
    crop: Bounds,
    at: Rect,
}

impl<'a> Glyph<'a> {
    /// Fit the artwork above the label without changing its proportions.
    fn fit((image, crop): (&'a Image, Bounds), p: Alloy, r: Rect, id: usize) -> Option<Self> {
        let (iw, ih) = (crop.2 as i32, crop.3 as i32);
        if iw <= 0 || ih <= 0 {
            return None;
        }
        let (size, center) = icon_box(r, id);
        // Wide artwork may use the free space on both sides of the square symbol.
        let room = (r.w - 2 * (p.edge() + 2)).max(1);
        let (w, h) = if iw * size > ih * room {
            (room, (ih * room / iw).max(1))
        } else {
            ((iw * size / ih).max(1), size)
        };
        Some(Self {
            image,
            crop,
            at: Rect {
                x: (r.w - w) / 2,
                y: center - h / 2,
                w,
                h,
            },
        })
    }

    /// Average the covered source area. Weight by alpha so that transparent
    /// pixels never bleed their colour into the outline.
    fn sample(self, x: i32, y: i32) -> Option<(Rgba, f32)> {
        let (x, y) = (x - self.at.x, y - self.at.y);
        if !(0..self.at.w).contains(&x) || !(0..self.at.h).contains(&y) {
            return None;
        }
        let (ox, oy, iw, ih) = self.crop;
        let sx = iw as f32 / self.at.w as f32;
        let sy = ih as f32 / self.at.h as f32;
        let (x0, x1) = (x as f32 * sx, (x + 1) as f32 * sx);
        let (y0, y1) = (y as f32 * sy, (y + 1) as f32 * sy);
        let pixels = as_pixels(&self.image.pixels);
        let mut sum = [0f32; 3];
        let mut alpha = 0f32;
        for row in y0 as usize..(y1.ceil() as usize).min(ih) {
            let wy = y1.min((row + 1) as f32) - y0.max(row as f32);
            for col in x0 as usize..(x1.ceil() as usize).min(iw) {
                let wx = x1.min((col + 1) as f32) - x0.max(col as f32);
                let c = pixels[(oy + row) * self.image.w + ox + col];
                let a = f32::from(c[3]) / 255. * wx * wy;
                for (s, v) in sum.iter_mut().zip(c) {
                    *s += f32::from(v) * a;
                }
                alpha += a;
            }
        }
        if alpha <= 0. {
            return None;
        }
        let [r, g, b] = sum.map(|s| (s / alpha).round() as u8);
        Some(([r, g, b, 255], alpha / (sx * sy)))
    }
}

fn key(
    p: Alloy,
    r: Rect,
    id: usize,
    state: State,
    glyph: Option<Glyph<'_>>,
    x: i32,
    y: i32,
) -> Rgba {
    let dx = x.min(r.w - 1 - x);
    let dy = y.min(r.h - 1 - y);
    let border = state.border(p);
    let edge = p.edge();
    let d = dx.min(dy).min(dx + dy - (p.bevel * 2 + 1));
    if d < edge {
        if d < 0 {
            return blend(p.shadow, border, 0.02);
        }
        if d == 0 || d == edge - 1 {
            return blend(p.shadow, border, 0.08);
        }
        if y < edge || x < edge {
            let shine = if state == State::Dim { 0. } else { 0.35 };
            return blend(border, p.theme.highlight, shine);
        }
        return blend(p.shadow, border, 0.57);
    }
    let t = y as f32 / r.h as f32;
    let face = if state == State::Dim { 0.72 } else { 1. };
    let mut color = blend(
        p.shadow,
        p.theme.base,
        (1. - t * 0.76) * face + p.theme.texture(x, y),
    );
    if state == State::Ready {
        // Use the tab's existing flash phase. Light the whole key, including
        // skins that provide no separate frame for a completed item.
        let shine = (1. - (t - 0.45).abs() * 2.).max(0.);
        color = if d < edge + 3 {
            p.theme.highlight
        } else {
            blend(
                p.theme.accent,
                p.theme.highlight,
                0.16 + 0.48 * shine + p.theme.texture(x, y),
            )
        };
    } else if state == State::On {
        color = blend(color, border, 0.20 + (t - 0.45).abs() * 0.48);
        if (dy < edge + 3 && dx > r.w / 8) || (dx < edge + 2 && dy > r.h / 6) {
            color = border;
        }
    } else if t < 0.48 {
        color = blend(color, border, 0.055);
    }
    if let Some(glyph) = glyph {
        return match glyph.sample(x, y) {
            Some((ink, alpha)) => blend(
                color,
                ink,
                alpha * if state == State::Dim { 0.54 } else { 1. },
            ),
            None => color,
        };
    }
    let (size, center) = icon_box(r, id);
    let px = x - r.w / 2;
    let py = y - center;
    if px.abs() * 2 <= size && py.abs() * 2 <= size {
        let mut n = 0;
        for (sx, sy) in [(0., 0.), (0.5, 0.), (0., 0.5), (0.5, 0.5)] {
            n += i32::from(icon(
                id,
                (px as f32 + sx) * 32. / size as f32,
                (py as f32 + sy) * 32. / size as f32,
            ));
        }
        color = blend(color, state.ink(p), n as f32 * 0.25);
    }
    color
}

#[derive(Default)]
pub(super) struct Skin {
    plate: Vec<u8>,
    // A briefing and a diplomacy panel share a position but not a label.
    baked: Option<(Geometry, TouchTheme, bool)>,
    captions: [Option<Box<str>>; 9],
    states: [Option<usize>; 12],
    cover: Option<usize>,
}

// The ends of the credit strip retain their aspect. Stretch only the
// space between them, where the varying-width balance is drawn.
fn strip_pixel(image: &Image, r: Rect, x: i32, y: i32) -> Rgba {
    let (w, h) = (r.w as usize, r.h as usize);
    let (x, y) = (x as usize, y as usize);
    let cap = (image.w / 5).min(image.h);
    let span = (cap * h / image.h).min(w / 2);
    let sx = if x < span {
        x * cap / span
    } else if x >= w - span {
        image.w - 1 - (w - 1 - x) * cap / span
    } else {
        cap + (x - span) * (image.w - 2 * cap) / (w - 2 * span)
    };
    as_pixels(&image.pixels)[y * image.h / h * image.w + sx]
}

impl Skin {
    fn coat(&mut self, b: Rect, r: Rect, f: impl Fn(i32, i32) -> Rgba) {
        for y in r.y.max(b.y)..(r.y + r.h).min(b.y + b.h) {
            for x in r.x.max(b.x)..(r.x + r.w).min(b.x + b.w) {
                let i = (((y - b.y) * b.w + x - b.x) * 4) as usize;
                self.plate[i..i + 4].copy_from_slice(&f(x - r.x, y - r.y));
            }
        }
    }

    fn build(&mut self, g: &Geometry, p: Alloy, art: &Artwork) {
        let b = g.body;
        self.plate.resize((b.w * b.h * 4) as usize, 0);
        self.states.fill(None);
        let controls = g.top.into_iter().chain(g.tools).chain(g.tabs);
        for (id, r) in controls.enumerate() {
            let size = legend_size(r, art.style.zh);
            self.captions[id] = art
                .caption(id)
                .filter(|s| crate::menu::font::line_width(s, size as u32) <= r.w - 12)
                .map(Box::from);
        }
        self.cover = None;
        let right = g.header.x + g.header.w - b.x;
        self.coat(b, b, |x, y| {
            if x < right {
                return p.rim(Rect { w: right, ..b }, x, y);
            }
            let d = (x - right).min(b.w - 1 - x);
            let k = if d == 0 || d == p.bevel + 1 {
                0.06
            } else if d <= p.bevel {
                0.6 * (p.bevel + 1 - d) as f32 / p.bevel as f32
            } else if d < 12 || !(18..=118).contains(&(y % 136)) {
                0.15 + p.theme.texture(x, y)
            } else {
                [0.02, 0.015, 0.018, 0.04, 0.07, 0.12, 0.17, 0.21][(y % 8) as usize]
            };
            blend(p.shadow, p.theme.metal, k)
        });
        for r in [g.header, g.grid] {
            self.coat(b, r, |x, y| {
                let dx = x.min(r.w - 1 - x);
                let dy = y.min(r.h - 1 - y);
                if dx < p.edge() || dy <= p.bevel || (r == g.header && dx < 22) {
                    return p.rim(r, x, y);
                }
                blend(p.shadow, p.theme.base, 0.4 + p.theme.texture(x, y))
            });
        }
        if let Some(strip) = art.credits().filter(|im| im.w > 0 && im.h > 0) {
            let r = g.header;
            self.coat(b, r, |x, y| {
                let c = strip_pixel(strip, r, x, y);
                let border = x.min(r.w - 1 - x) < r.h / 2 || y.min(r.h - 1 - y) < r.h / 6;
                let opacity = if border { 1. } else { 0.43 };
                blend(p.shadow, c, opacity * f32::from(c[3]) / 255.)
            });
        }
        if let Some(r) = g.radar {
            let bezel = inset(r, -18);
            self.coat(b, bezel, |x, y| p.frame(bezel, x, y));
        }
    }

    // The shutter shares the live radar window. Fit the center of the
    // authored frame into that window without stretching the insignia.
    fn shutter(&mut self, g: &Geometry, p: Alloy, art: &Artwork) {
        let Some(r) = g.radar.filter(|r| r.w > 0 && r.h > 0) else {
            return;
        };
        let Some(img) = art.radar().filter(|im| im.w > 0 && im.h > 0) else {
            self.coat(g.body, r, |x, y| p.scope(r, x, y));
            return;
        };
        let pixels = as_pixels(&img.pixels);
        let (w, h) = (r.w as usize, r.h as usize);
        let sw = img.w.min((img.h * w / h).max(1));
        let sh = img.h.min((img.w * h / w).max(1));
        let (ox, oy) = ((img.w - sw) / 2, (img.h - sh) / 2);
        self.coat(g.body, r, |x, y| {
            let sx = ox + x as usize * sw / w;
            let sy = oy + y as usize * sh / h;
            let c = pixels[sy * img.w + sx];
            blend(p.shadow, c, f32::from(c[3]) / 255.)
        });
    }

    pub(super) fn draw(&mut self, c: &mut Canvas, g: &Geometry, art: &Artwork, frames: [usize; 6]) {
        let style = art.style;
        let b = g.body;
        if b.w <= 0 || b.h <= 0 {
            return;
        }
        let p = Alloy::new(style.theme);
        let baked = Some((*g, style.theme, art.campaign));
        if self.baked != baked {
            self.baked = baked;
            self.build(g, p, art);
        }
        if self.cover != Some(art.cover) {
            self.shutter(g, p, art);
            self.cover = Some(art.cover);
        }
        let [a, m, o] = g.top;
        let [repair, sell] = g.tools;
        let [base, def, inf, vehicles] = g.tabs;
        let [next, prev] = g.pages;
        let keys = [
            a, m, o, repair, sell, base, def, inf, vehicles, next, prev, g.fold,
        ];
        for (id, r) in keys.into_iter().enumerate() {
            if matches!(id, 9 | 10) || r.w <= 0 || r.h <= 0 {
                continue;
            }
            let frame = match id {
                1 => usize::from(g.radar.is_some()),
                3..=8 => frames[id - 3],
                _ => 0,
            };
            self.paint_key(g, art, id, r, frame);
        }
        self.blit(c, b, b);
        for (id, r) in keys[..9].iter().enumerate() {
            self.legend(c, art, id, *r);
        }
    }

    fn paint_key(&mut self, g: &Geometry, art: &Artwork, id: usize, r: Rect, frame: usize) -> bool {
        if self.states[id] == Some(frame) {
            return false;
        }
        let p = Alloy::new(art.style.theme);
        let state = State::from_frame(frame);
        let glyph = art
            .button(id, frame)
            .and_then(|image| Glyph::fit(image, p, r, id));
        self.coat(g.body, r, |x, y| key(p, r, id, state, glyph, x, y));
        self.states[id] = Some(frame);
        true
    }

    // Page availability is known only once the live catalog and support
    // strip have been reconciled. Use the same bounds as the hit targets.
    pub(super) fn pages(
        &mut self,
        c: &mut Canvas,
        g: &Geometry,
        art: &Artwork,
        enabled: [bool; 2],
    ) {
        for (i, r) in g.pages.into_iter().enumerate() {
            let id = 9 + i;
            if self.paint_key(g, art, id, r, if enabled[i] { 0 } else { 2 }) {
                self.blit(c, g.body, r);
            }
            self.legend(c, art, id, r);
        }
    }

    fn blit(&self, c: &mut Canvas, b: Rect, r: Rect) {
        c.labels.cover(r.x, r.y, r.w, r.h, c.w as i32);
        let x = r.x.max(b.x).max(0);
        let len = (r.x + r.w).min(b.x + b.w).min(c.w as i32) - x;
        if len <= 0 {
            return;
        }
        let n = len as usize * 4;
        for y in r.y.max(b.y).max(0)..(r.y + r.h).min(b.y + b.h).min(c.h as i32) {
            let src = ((y - b.y) * b.w + x - b.x) as usize * 4;
            let dst = (y as usize * c.w + x as usize) * 4;
            c.pixels[dst..dst + n].copy_from_slice(&self.plate[src..src + n]);
        }
    }
    fn legend(&self, c: &mut Canvas, art: &Artwork, id: usize, r: Rect) {
        let (cn, en) = if id == 0 && art.campaign {
            ("简报", "Brief")
        } else {
            TEXT[id]
        };
        let p = Alloy::new(art.style.theme);
        let zh = art.style.zh;
        if let Some(state) = self.states[id].map(State::from_frame) {
            let size = legend_size(r, zh);
            let text = self
                .captions
                .get(id)
                .and_then(Option::as_deref)
                .unwrap_or(if zh { cn } else { en });
            label(
                c,
                text,
                r.x + 3,
                r.y + (r.h * 3 / 4) - size / 2 - 2,
                r.w - 6,
                size as u32,
                true,
                state.ink(p),
            );
        }
    }
}
