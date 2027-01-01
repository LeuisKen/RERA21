//! A discharge is anchored in world space. Repainting the same tick, moving
//! the camera or hiding a bolt never advances the battle random stream.
use super::{Canvas, Point, World, project};
use crate::scene::draw_line;

const LIFE: u32 = 17;
const MIN_SPAN: i32 = 64;
const MAX_DEPTH: u8 = 8;

type Vertex = [f64; 3];
type Strands = [Vertex; 3];

pub(super) struct Discharge {
    tick: u32,
    phase: u32,
    start: Vertex,
    end: Vertex,
    span: i32,
    edge: [u8; 4],
}

impl Discharge {
    pub(super) fn new(tick: u32, id: u32, from: World, to: World, alternate: bool) -> Self {
        let span = ((from.0 - to.0).powi(2) + (from.1 - to.1).powi(2) + (from.2 - to.2).powi(2))
            .sqrt() as i32;
        Self {
            tick,
            phase: id.wrapping_mul(31).wrapping_add(tick) % 257,
            start: [from.0, from.1, from.2],
            end: [to.0, to.1, to.2],
            span,
            edge: if alternate {
                [255, 255, 80, 255]
            } else {
                [80, 80, 255, 255]
            },
        }
    }

    pub(super) fn live(&self, now: u32) -> bool {
        now.wrapping_sub(self.tick) < LIFE
    }

    pub(super) fn paint(&self, canvas: &mut Canvas, offset: Point, now: u32) {
        if !self.live(now) || self.span == 0 {
            return;
        }
        let phase = self.phase + now.wrapping_sub(self.tick);
        let mut ink = Ink {
            canvas,
            offset,
            edge: self.edge,
            phase: f64::from(phase) * std::f64::consts::TAU,
            split_span: self.span * 102 / 256,
            noise: phase + 1,
        };
        ink.stroke([self.start; 3], [self.end; 3], self.span, 0);
    }
}

struct Ink<'a> {
    canvas: &'a mut Canvas,
    offset: Point,
    edge: [u8; 4],
    phase: f64,
    split_span: i32,
    noise: u32,
}

impl Ink<'_> {
    fn scatter(&mut self, radius: i32) -> f64 {
        let x = self.noise;
        let x = x ^ (x << 13);
        let x = x ^ (x >> 17);
        self.noise = x ^ (x << 5);
        f64::from((self.noise % (2 * radius + 1) as u32) as i32 - radius)
    }

    fn stroke(&mut self, a: Strands, b: Strands, span: i32, depth: u8) {
        if span <= MIN_SPAN || depth == MAX_DEPTH {
            for i in [1, 2, 0] {
                let (x, y) = project(a[i].into());
                let (u, v) = project(b[i].into());
                let (dx, dy) = self.offset;
                let color = if i == 0 { [255; 4] } else { self.edge };
                draw_line(self.canvas, x + dx, y + dy, u + dx, v + dy, color);
            }
            return;
        }
        let radius = span * 23 / 256;
        let mut middle: Strands =
            std::array::from_fn(|i| std::array::from_fn(|k| (a[i][k] + b[i][k]) * 0.5));
        if depth == 0 {
            // Low-frequency drift is shared by all three strands.
            let w = |period: f64| (self.phase / period).sin() * f64::from(radius);
            let drift = [
                w(7.0) + w(10.0),
                (w(9.0) + w(11.0)) * 0.5 + f64::from(radius),
                w(8.0) + w(12.0),
            ];
            for p in &mut middle {
                for k in 0..3 {
                    p[k] += drift[k];
                }
            }
        }
        let [main, left, right] = &mut middle;
        for ((center, a), b) in main.iter_mut().zip(left).zip(right) {
            *center += if span <= MIN_SPAN * 2 {
                self.scatter(1) * f64::from(radius * 2)
            } else {
                self.scatter(radius)
            };
            for strand in [a, b] {
                *strand = if span > self.split_span {
                    *center + self.scatter(radius) * 0.5
                } else {
                    *strand + self.scatter(radius)
                };
            }
        }
        self.stroke(a, middle, span / 2, depth + 1);
        self.stroke(middle, b, span / 2, depth + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::as_pixels;

    #[test]
    fn three_strands_redraw_identically_and_expire_on_simulation_time() {
        let bolt = Discharge::new(50, 3, (0.0, 300.0, 0.0), (1100.0, 0.0, 0.0), true);
        let draw = |now| {
            let mut canvas = Canvas::new();
            bolt.paint(&mut canvas, (300, 300), now);
            canvas.pixels
        };
        let first = draw(50);
        assert!(as_pixels(&first).contains(&[255, 255, 80, 255]));
        assert!(as_pixels(&first).contains(&[255; 4]));
        assert!(first == draw(50));
        assert!(first != draw(51));
        assert!(bolt.live(66));
        assert!(!bolt.live(67));
        assert!(draw(67).iter().all(|&v| v == 0));
    }
}
