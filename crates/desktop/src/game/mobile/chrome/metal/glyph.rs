//! Vector marks on a 44-unit square. Coverage is sampled once per size.
use super::super::{
    CANCEL, COMBAT, CYCLE, DEPLOY, EVENT, FLOAT, FORCE, GUARD, HOME, MOVE_ATTACK, PLAN, SAME,
    SETTINGS, STOP, TEAM_FIRST,
};
use super::{Color, TouchTheme, image, mix};
use crate::canvas::Image;

type Point = (f32, f32);

#[derive(Clone, Copy)]
struct Pen {
    x: f32,
    y: f32,
}
impl Pen {
    fn line(self, a: Point, b: Point, w: f32) -> bool {
        let (vx, vy) = (b.0 - a.0, b.1 - a.1);
        let (x, y) = (self.x - a.0, self.y - a.1);
        let len = (vx * vx + vy * vy).max(0.001);
        let k = ((vx * x + vy * y) / len).clamp(0., 1.);
        (x - k * vx).powi(2) + (y - k * vy).powi(2) <= w * w * 0.25
    }
    fn stroke(self, path: &[Point], w: f32) -> bool {
        path.windows(2).any(|ab| self.line(ab[0], ab[1], w))
    }
    fn disc(self, (x, y): Point, r: f32) -> bool {
        (self.x - x).powi(2) + (self.y - y).powi(2) <= r * r
    }
    fn ring(self, at: Point, r: f32, w: f32) -> bool {
        self.disc(at, r + w / 2.) && !self.disc(at, r - w / 2.)
    }
    fn unit(self, x: f32, y: f32) -> bool {
        self.disc((x, y - 4.), 3.8)
            || ((self.y - y) >= 1. && self.y <= y + 7. && self.disc((x, y + 6.), 5.5))
    }
    fn mark(self, id: u8) -> bool {
        let Pen { x, y } = self;
        let mirror = Self { x: x.abs(), y };
        let quad = Self {
            x: x.abs(),
            y: y.abs(),
        };
        match id {
            MOVE_ATTACK => {
                let reticle = Self {
                    x: (x - 6.).abs(),
                    y: (y + 6.).abs(),
                };
                self.ring((6., -6.), 9., 2.6)
                    || reticle.line((6., 0.), (14., 0.), 2.8)
                    || reticle.line((0., 6.), (0., 14.), 2.8)
                    || self.stroke(
                        &[(-17., 17.), (-5., 5.), (-12., 5.), (-5., 5.), (-5., 12.)],
                        3.6,
                    )
            }
            FORCE => {
                self.ring((0., 0.), 15., 2.) && x.abs() > 6.
                    || quad.line((13., 0.), (20., 0.), 2.6)
                    || self.stroke(&[(4., -18.), (-6., 1.), (6., -1.), (-4., 18.)], 4.7)
            }
            CANCEL => quad.line((0., 0.), (14., 14.), 6.1),
            TEAM_FIRST => {
                quad.stroke(&[(17., 9.), (17., 17.), (9., 17.)], 3.)
                    || self.unit(0., -6.)
                    || mirror.unit(7., 7.)
            }
            SAME => {
                mirror.unit(9., 3.)
                    || self.unit(0., -8.)
                    || mirror.stroke(&[(13., -11.), (18., -5.), (13., 1.)], 2.6)
            }
            DEPLOY => {
                self.stroke(
                    &[(-14., -6.), (0., -13.), (14., -6.), (0., 1.), (-14., -6.)],
                    2.4,
                ) || mirror.stroke(&[(14., -6.), (14., 8.), (0., 15.), (0., 1.)], 2.4)
                    || mirror.line((6., -17.), (17., -12.), 2.4)
            }
            GUARD => {
                mirror.stroke(
                    &[(0., -18.), (15., -12.), (13., 5.), (9., 12.), (0., 18.)],
                    3.,
                ) || self.stroke(&[(-7., -1.), (-2., 5.), (7., -6.)], 3.2)
            }
            STOP => x.abs() < 14. && y.abs() < 14. && x.abs() + y.abs() < 25.,
            PLAN => {
                self.stroke(&[(-16., 11.), (-5., -9.), (5., 4.), (16., -12.)], 3.3)
                    || self.disc((-16., 11.), 4.)
                    || self.disc((-5., -9.), 4.)
                    || self.disc((5., 4.), 4.)
                    || self.disc((16., -12.), 4.)
            }
            COMBAT => {
                quad.line((0., 0.), (15., 15.), 3.6)
                    || mirror.stroke(&[(9., -15.), (15., -15.), (15., -9.)], 3.5)
                    || mirror.line((14., 4.), (4., 14.), 3.4)
                    || mirror.disc((15., 15.), 2.5)
            }
            CYCLE => {
                let edge = if y < 0. { self } else { Self { x: -x, y: -y } };
                self.ring((0., 0.), 14., 3.) && y.abs() > 4.
                    || edge.stroke(&[(6., -7.), (15., -3.), (17., -13.)], 3.)
            }
            SETTINGS => {
                let (u, v) = (
                    (x + y) * std::f32::consts::FRAC_1_SQRT_2,
                    (y - x) * std::f32::consts::FRAC_1_SQRT_2,
                );
                !self.disc((0., 0.), 6.7)
                    && (self.disc((0., 0.), 14.)
                        || self.disc((0., 0.), 18.)
                            && x.abs().min(y.abs()).min(u.abs()).min(v.abs()) < 3.7)
            }
            HOME => mirror.stroke(
                &[
                    (0., -16.),
                    (17., -1.),
                    (13., -4.),
                    (13., 14.),
                    (4., 14.),
                    (4., 4.),
                    (0., 4.),
                ],
                3.5,
            ),
            EVENT => {
                self.ring((0., 0.), 17., 2.9)
                    || self.line((0., -9.), (0., 2.), 4.)
                    || self.disc((0., 9.), 2.5)
            }
            FLOAT => (3.0..16.0).contains(&x.abs()) && (3.0..16.0).contains(&y.abs()),
            _ => false,
        }
    }
}

pub(super) fn make(id: u8, d: i32, p: TouchTheme) -> Image {
    let ink: Color = match id {
        FORCE | STOP | EVENT => mix(p.accent, p.highlight, 0.48),
        CANCEL => mix(p.accent, p.ink, 0.72),
        _ => p.ink,
    };
    let width = d as f32 / 2.;
    image(d, d, move |x, y| {
        let coord = |i: i32, offset: f32| (i as f32 + offset - width) * 22. / width;
        let mut coverage = 0;
        for dx in [0.25, 0.75] {
            for dy in [0.25, 0.75] {
                coverage += u8::from(
                    Pen {
                        x: coord(x, dx),
                        y: coord(y, dy),
                    }
                    .mark(id),
                );
            }
        }
        let mut c = ink;
        c[3] = (coverage as u16 * 255 / 4) as u8;
        c
    })
}
