//! Opaque sidebar plate. Bake the metal once and re-engrave only changed keys.
use super::{Geometry, Rect};
use crate::{canvas::Canvas, menu::font::label};

type Rgba = [u8; 4];
const BLACK: Rgba = [5, 7, 10, 255];
const WHITE: Rgba = [247, 248, 247, 255];
const GOLD: Rgba = [255, 210, 116, 255];

#[derive(Clone, Copy)]
struct Alloy {
    base: Rgba,
    metal: Rgba,
    lamp: Rgba,
}

fn blend(a: Rgba, b: Rgba, factor: f32) -> Rgba {
    let t = factor.clamp(0., 1.);
    let f = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
    [f(0), f(1), f(2), 255]
}

fn grain(x: i32, y: i32) -> f32 {
    let v = (y * 173 + x * 37) ^ ((x * 83 + y * 51) >> 2);
    ((v & 63) as f32 - 31.) * 0.0014 + ((y * 27 % 31) as f32 - 15.) * 0.002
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
    fn new(side: u8) -> Self {
        let (base, metal, lamp) = match side {
            1 => ([49, 29, 23, 255], [182, 145, 83, 255], [248, 72, 34, 255]),
            2 => (
                [34, 22, 44, 255],
                [140, 116, 158, 255],
                [220, 115, 255, 255],
            ),
            _ => ([22, 34, 47, 255], [123, 147, 169, 255], [84, 205, 253, 255]),
        };
        Self { base, metal, lamp }
    }

    fn rim(self, r: Rect, x: i32, y: i32) -> Rgba {
        let dx = x.min(r.w - x - 1);
        let dy = y.min(r.h - y - 1);
        let d = dx.min(dy);
        let light = if dx < dy { x * 2 < r.w } else { y * 2 < r.h };
        let shine = (0.66 - ((y % 108) - 32).abs() as f32 * 0.022).max(0.);
        let metal = blend(self.metal, WHITE, shine);
        let screw = (dx - 10).pow(2) + (dy - 10).pow(2);
        let level = if screw < 33 {
            if screw > 20 || (dx + dy - 20).abs() <= 1 {
                0.03
            } else {
                1. - (dy - 6) as f32 * 0.09
            }
        } else {
            match d {
                0 | 4 | 15 => 0.05,
                1 | 5 | 13 => {
                    if light {
                        1.
                    } else {
                        0.39
                    }
                }
                2..=3 | 6..=12 => {
                    if light {
                        0.75
                    } else {
                        0.57
                    }
                }
                14 | 16 => 0.34,
                _ => 0.13,
            }
        };
        blend(BLACK, metal, level + grain(x, y))
    }

    fn frame(self, r: Rect, x: i32, y: i32) -> Rgba {
        let dx = x.min(r.w - 1 - x);
        let dy = y.min(r.h - 1 - y);
        if dx < 18 || dy < 18 {
            if (6..=12).contains(&dx) && dy > 26 {
                return blend(BLACK, self.lamp, if dx == 9 { 0.85 } else { 0.35 });
            }
            return self.rim(r, x, y);
        }
        blend(BLACK, self.base, 0.5 + grain(x, y))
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
            BLACK,
            self.lamp,
            brightness + (0.07 - radius * 0.000005).max(0.),
        )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    On,
    Dim,
}

impl State {
    fn ink(self, p: Alloy) -> Rgba {
        match self {
            Self::Idle => blend(p.metal, WHITE, 0.78),
            Self::Dim => blend(BLACK, p.metal, 0.81),
            Self::On => GOLD,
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

fn key(p: Alloy, r: Rect, id: usize, state: State, x: i32, y: i32) -> Rgba {
    let dx = x.min(r.w - 1 - x);
    let dy = y.min(r.h - 1 - y);
    let selected = state == State::On;
    let border = if selected { GOLD } else { p.metal };
    let d = dx.min(dy).min(dx + dy - 7);
    if d < 5 {
        let edge = match d {
            0 | 4 => 0.08,
            1..=3 => {
                if y <= 4 || x <= 4 {
                    0.95
                } else {
                    0.57
                }
            }
            _ => 0.02,
        };
        return blend(BLACK, border, edge);
    }
    if dy < 8 && dx > r.w / 8 && dx < r.w / 4 && selected {
        return border;
    }
    let t = y as f32 / r.h as f32;
    let mut color = blend(BLACK, p.base, 1. - t * 0.76 + grain(x, y));
    color = blend(
        color,
        if selected { GOLD } else { p.metal },
        if selected {
            0.12 + (t - 0.45).abs() * 0.34
        } else if t < 0.48 {
            0.055
        } else {
            0.
        },
    );
    let size = if id == 11 {
        r.w.min(36)
    } else {
        (r.h / 2 - 7).min(40)
    }
    .max(1);
    let px = x - r.w / 2;
    let py = y - if id == 11 { r.h / 2 } else { r.h / 4 + 3 };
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
    geometry: Option<(Geometry, u8)>,
    states: [Option<State>; 12],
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

    fn build(&mut self, g: &Geometry, p: Alloy) {
        let b = g.body;
        self.plate.resize((b.w * b.h * 4) as usize, 0);
        self.states.fill(None);
        let right = g.header.x + g.header.w - b.x;
        self.coat(b, b, |x, y| {
            if x < right {
                return p.rim(Rect { w: right, ..b }, x, y);
            }
            let d = (x - right).min(b.w - 1 - x);
            let k = if d < 5 {
                [0.06, 0.6, 0.38, 0.2, 0.06][d as usize]
            } else if d < 12 || !(18..=118).contains(&(y % 136)) {
                0.15 + grain(x, y)
            } else {
                [0.02, 0.015, 0.018, 0.04, 0.07, 0.12, 0.17, 0.21][(y % 8) as usize]
            };
            blend(BLACK, p.metal, k)
        });
        for r in [g.header, g.grid] {
            self.coat(b, r, |x, y| {
                let dx = x.min(r.w - 1 - x);
                let dy = y.min(r.h - 1 - y);
                if dx < 5 || dy < 4 || (r == g.header && dx < 22) {
                    return p.rim(r, x, y);
                }
                blend(BLACK, p.base, 0.4 + grain(x, y))
            });
        }
        if let Some(r) = g.radar.filter(|r| r.w > 0 && r.h > 0) {
            let bezel = inset(r, -18);
            self.coat(b, bezel, |x, y| p.frame(bezel, x, y));
            self.coat(b, r, |x, y| p.scope(r, x, y));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        c: &mut Canvas,
        g: &Geometry,
        side: u8,
        zh: bool,
        active: [bool; 6],
        enabled: [bool; 4],
    ) {
        let b = g.body;
        if b.w <= 0 || b.h <= 0 {
            return;
        }
        let p = Alloy::new(side);
        if self.geometry != Some((*g, side)) {
            self.geometry = Some((*g, side));
            self.build(g, p);
        }
        let [a, m, o] = g.top;
        let [repair, sell] = g.tools;
        let [base, def, inf, vehicles] = g.tabs;
        let [next, prev] = g.pages;
        let keys = [
            a, m, o, repair, sell, base, def, inf, vehicles, next, prev, g.fold,
        ];
        for (id, r) in keys.into_iter().enumerate() {
            if r.w <= 0 || r.h <= 0 {
                continue;
            }
            let state = if (5..9).contains(&id) && !enabled[id - 5] {
                State::Dim
            } else if (id == 1 && g.radar.is_some()) || ((3..9).contains(&id) && active[id - 3]) {
                State::On
            } else {
                State::Idle
            };
            if self.states[id] != Some(state) {
                self.coat(b, r, |x, y| key(p, r, id, state, x, y));
                self.states[id] = Some(state);
            }
        }
        c.labels.cover(b.x, b.y, b.w, b.h, c.w as i32);
        let x = b.x.max(0);
        let len = (b.x + b.w).min(c.w as i32) - x;
        if len <= 0 {
            return;
        }
        let n = len as usize * 4;
        for y in b.y.max(0)..(b.y + b.h).min(c.h as i32) {
            let src = ((y - b.y) * b.w + x - b.x) as usize * 4;
            let dst = (y as usize * c.w + x as usize) * 4;
            c.pixels[dst..dst + n].copy_from_slice(&self.plate[src..src + n]);
        }
        for (id, (r, (cn, en))) in keys.into_iter().zip(TEXT).enumerate() {
            if let Some(state) = self.states[id] {
                let size = (r.h * 2 / 5)
                    .min(30)
                    .min(if zh { r.w / 2 - 4 } else { r.w / 4 })
                    .max(1);
                label(
                    c,
                    if zh { cn } else { en },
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
}
