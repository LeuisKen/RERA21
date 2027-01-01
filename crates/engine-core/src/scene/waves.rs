//! Bands of moving rings that displace and tint the finished picture. Sonar
//! pulses and magnetic fields differ in shape, tint and depth only.
use super::{Canvas, Fog};

pub(super) type Point = (i32, i32);

/// Pixels between the band and the edge of the view.
const MARGIN: i32 = 3;
/// Rings start over beyond this many columns. The reference client looks
/// the distance up in a table of that width.
const COLUMNS: i32 = 300;
/// Longest reach across the table plus the largest phase.
const SAMPLES: usize = 640;

/// Strength of the rings by distance and phase, 0 to 12.
pub(super) struct Rings([u8; SAMPLES]);

impl Rings {
    pub(super) fn new(frequency: f64, limit: u8) -> Self {
        Self(std::array::from_fn(|i| {
            let wave = (i as f64 * frequency).sin() * 12.0 + 0.49;
            (wave as i32).unsigned_abs().min(limit.into()) as u8
        }))
    }

    fn at(&self, index: i32) -> u8 {
        self.0[index.clamp(0, SAMPLES as i32 - 1) as usize]
    }
}

pub(super) struct Band<'a> {
    pub(super) corners: &'a [Point],
    /// Where the rings come from.
    pub(super) centre: Point,
    pub(super) rings: &'a Rings,
    pub(super) phase: i32,
    /// Neighbour the picture is taken from.
    pub(super) step: Point,
}

/// Brighten a channel by `gain` 256ths of itself. The picture of the
/// reference client keeps five bits of red and blue. The three lost ones
/// would show, multiplied, as a lighter field on dark ground.
pub(super) fn tint(value: u8, gain: i32) -> u8 {
    let value = i32::from(value & 0xF8);
    (value + ((value * gain) >> 8)).min(255) as u8
}

/// Unit vector along a wave of length `flat`. The reference client looks the
/// direction up by its cosine, in steps of 1/2048. Close to the x axis the
/// far end of a wave misses its anchor by a few pixels.
pub(super) fn heading(dx: f64, dy: f64, flat: f64) -> (f64, f64) {
    let x = ((dx / flat + 1.0) * 2048.0).trunc() / 2048.0 - 1.0;
    (x, (1.0 - x * x).sqrt().copysign(dy))
}

/// One of eight neighbours in the direction of `to`, or zero.
pub(super) fn neighbour(from: Point, to: Point) -> Point {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let axis = |x: i32, y: i32| {
        if f64::from(x.abs()) < f64::from(y.abs()) * (std::f64::consts::SQRT_2 - 1.0) {
            0
        } else {
            x.signum()
        }
    };
    (axis(dx, dy), axis(dy, dx))
}

/// Columns of a convex or folded outline on row `y`. A pixel belongs to the
/// outline that holds its upper left corner.
fn cuts(corners: &[Point], y: i32, out: &mut [i32; 6]) -> usize {
    let mut n = 0;
    let mut prev = corners[corners.len() - 1];
    for &cur in corners {
        if (cur.1 > y) != (prev.1 > y) {
            let (top, end) = if prev.1 < cur.1 {
                (prev, cur)
            } else {
                (cur, prev)
            };
            let run = (y - top.1) * (end.0 - top.0);
            out[n] = top.0 - (-run).div_euclid(end.1 - top.1);
            n += 1;
        }
        prev = cur;
    }
    out[..n].sort_unstable();
    n
}

/// Whole part of the distance to the centre, followed along a row.
struct Radius(i32);

impl Radius {
    fn follow(&mut self, (dx, dy): Point) -> i32 {
        let (mut x, mut y) = (dx.abs(), dy.abs());
        if x >= COLUMNS {
            x -= COLUMNS;
            y += 1;
        }
        let square = x * x + y * y;
        while self.0 * self.0 > square {
            self.0 -= 1;
        }
        while (self.0 + 1) * (self.0 + 1) <= square {
            self.0 += 1;
        }
        self.0
    }
}

impl Band<'_> {
    /// `cover` marks the hidden columns of a row, `tint` writes the pixel
    /// from its displaced sample and the strength of the ring.
    pub(super) fn draw(
        &self,
        c: &mut Canvas,
        fog: &Fog,
        cover: impl Fn(i32, i32, &mut [bool]),
        tint: impl Fn([u8; 3], u8) -> [u8; 3],
    ) {
        let width = c.w as i32;
        let limit = c.field_width() - MARGIN;
        let rows = || self.corners.iter().map(|p| p.1);
        let y0 = rows().min().unwrap_or(0).max(MARGIN);
        let y1 = rows().max().unwrap_or(0).min(c.h as i32 - MARGIN);
        let (sx, sy) = self.step;
        let mut local = [false; 2048];
        let mut extra;
        let hidden: &mut [bool] = if width as usize <= local.len() {
            &mut local
        } else {
            extra = vec![false; width as usize];
            &mut extra
        };
        let mut radius = Radius(0);
        // Walk towards the source of each sample, so that a tinted pixel
        // never feeds the next one.
        for row in y0..y1 {
            let y = if sy < 0 { y1 - 1 - (row - y0) } else { row };
            let mut edges = [0; 6];
            let n = cuts(self.corners, y, &mut edges);
            for pair in edges[..n].as_chunks::<2>().0 {
                let (x0, x1) = (pair[0].max(MARGIN), pair[1].min(limit));
                if x0 >= x1 {
                    continue;
                }
                let hidden = &mut hidden[..(x1 - x0) as usize];
                hidden.fill(false);
                cover(y, x0, hidden);
                for col in x0..x1 {
                    let x = if sx < 0 { x1 - 1 - (col - x0) } else { col };
                    if hidden[(x - x0) as usize] {
                        continue;
                    }
                    let radius = radius.follow((x - self.centre.0, y - self.centre.1));
                    let strength = self.rings.at(radius + self.phase);
                    let shift = match strength {
                        0..=1 => 0,
                        2..=6 => 1,
                        7..=9 => 2,
                        _ => 3,
                    };
                    let (from_x, from_y) = (x + shift * sx, y + shift * sy);
                    if shift != 0 && fog.opaque_at(from_x, from_y) {
                        continue;
                    }
                    let src = ((from_y * width + from_x) * 4) as usize;
                    let sample = [c.pixels[src], c.pixels[src + 1], c.pixels[src + 2]];
                    let at = ((y * width + x) * 4) as usize;
                    c.pixels[at..at + 3].copy_from_slice(&tint(sample, strength));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_are_symmetric_and_limited() {
        let weak = Rings::new(0.1, 9);
        let strong = Rings::new(0.125, 12);
        assert_eq!([0, 5, 16, 31, 47].map(|i| weak.at(i)), [0, 6, 9, 0, 9]);
        assert_eq!([0, 13, 25, 38].map(|i| strong.at(i)), [0, 12, 0, 11]);
        assert_eq!(weak.at(-3), weak.at(0));
        assert_eq!(weak.at(9000), weak.at(SAMPLES as i32 - 1));
    }

    #[test]
    fn outlines_that_share_a_side_neither_overlap_nor_leave_a_gap() {
        let (a, b) = ([(3, 2), (40, 19)], [(9, 41), (51, 60)]);
        let middle = [(6, 21), (45, 40)];
        let row = |corners: &[Point], y| {
            let mut out = [0; 6];
            let n = cuts(corners, y, &mut out);
            out[..n].to_vec()
        };
        let quad = |p: [Point; 2], q: [Point; 2]| [p[0], p[1], q[1], q[0]];
        let mut pixels = 0;
        for y in 0..64 {
            let whole: i32 = row(&[a[0], a[1], middle[1], b[1], b[0], middle[0]], y)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| p[1] - p[0])
                .sum();
            let parts: i32 = [row(&quad(a, middle), y), row(&quad(middle, b), y)]
                .iter()
                .flat_map(|r| r.as_chunks::<2>().0)
                .map(|p| p[1] - p[0])
                .sum();
            assert_eq!(parts, whole, "row {y}");
            pixels += whole;
        }
        assert!(pixels > 1000);
        // The top row belongs to an outline and the bottom row does not. A
        // side on a whole column owns that column on the left only.
        let square = [(5, 5), (9, 5), (9, 8), (5, 8)];
        assert!(row(&square, 4).is_empty());
        assert_eq!(row(&square, 5), [5, 9]);
        assert_eq!(row(&square, 7), [5, 9]);
        assert!(row(&square, 8).is_empty());
    }

    #[test]
    fn a_followed_radius_equals_the_root_and_starts_over_past_the_table() {
        let mut radius = Radius(0);
        for dy in [-130, -7, 0, 1, 64] {
            for dx in -450i32..=450 {
                let wrapped = dx.abs() >= COLUMNS;
                let x = dx.abs() - if wrapped { COLUMNS } else { 0 };
                let y = i32::abs(dy) + i32::from(wrapped);
                let root = f64::from(x * x + y * y).sqrt() as i32;
                assert_eq!(radius.follow((dx, dy)), root, "{dx} {dy}");
            }
        }
    }

    #[test]
    fn neighbours_split_the_circle_into_eight_parts() {
        let step = |x, y| neighbour((10, 10), (10 + x, 10 + y));
        assert_eq!(step(0, 0), (0, 0));
        for (x, y) in [
            (1, 0),
            (1, 1),
            (0, 1),
            (-1, 1),
            (-1, 0),
            (-1, -1),
            (0, -1),
            (1, -1),
        ] {
            assert_eq!(step(100 * x, 100 * y), (x, y));
        }
        assert_eq!((step(100, 41), step(100, 42)), ((1, 0), (1, 1)));
        assert_eq!((step(-41, -100), step(-42, -100)), ((0, -1), (-1, -1)));
    }

    #[test]
    fn headings_follow_the_cosine_table() {
        assert_eq!(heading(700.0, 0.0, 700.0), (1.0, 0.0));
        assert_eq!(heading(-700.0, 0.0, 700.0), (-1.0, 0.0));
        assert_eq!(heading(0.0, -700.0, 700.0), (0.0, -1.0));
        // One lepton to the side over 40 still counts as along the axis.
        let (dx, dy) = (-1840.0f64, 40.0f64);
        let (x, y) = heading(dx, dy, dx.hypot(dy));
        assert_eq!((x, y), (-1.0, 0.0));
        let (x, y) = heading(dx, 60.0, dx.hypot(60.0));
        assert!(x > -1.0 && (0.03..0.04).contains(&y));
    }
}
