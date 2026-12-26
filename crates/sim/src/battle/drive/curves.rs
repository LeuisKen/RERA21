//! Quantized steering paths. The four shapes are shared by every rotation
//! and reflection. Each increment is a longitudinal and transverse distance
//! in leptons per paid interval. Accumulate them once at compile time.
use super::{Bend, diagonal};

type Point = (i32, i32);

const fn integrate<const N: usize>(mut at: Point, velocities: [(i8, i8); N]) -> [Point; N] {
    let mut points = [(0, 0); N];
    let mut i = 0;
    while i < N {
        at.0 += velocities[i].0 as i32;
        at.1 += velocities[i].1 as i32;
        points[i] = at;
        i += 1;
    }
    points
}

// The centre of a diagonal lies on a cell corner. Keep its contact point
// one lepton inside the departure cell until the following interval.
pub(super) fn diagonal_run(n: i32) -> i32 {
    8 * n - i32::from(n == 16)
}

fn axial_corner(n: i32) -> Point {
    const CORNER: [Point; 39] = integrate(
        (0, 0),
        [
            (11, 0),
            (10, 0),
            (11, 0),
            (11, 0),
            (10, 1),
            (11, 2),
            (11, 2),
            (10, 2),
            (11, 3),
            (11, 3),
            (10, 3),
            (12, 4),
            (10, 4),
            (8, 4),
            (10, 6),
            (9, 3),
            (8, 6),
            (10, 7),
            (8, 5),
            (8, 6),
            (8, 9),
            (5, 9),
            (7, 9),
            (4, 8),
            (5, 13),
            (4, 12),
            (3, 9),
            (3, 13),
            (4, 9),
            (4, 10),
            (3, 10),
            (2, 9),
            (1, 11),
            (1, 11),
            (1, 10),
            (1, 11),
            (0, 11),
            (0, 10),
            (0, 11),
        ],
    );
    if n == 0 {
        (0, 0)
    } else {
        CORNER[(n - 1) as usize]
    }
}

pub(super) fn axial_steering(paid: i32) -> i32 {
    // Hull rotation lags the first lateral motion, then briefly overshoots
    // the outgoing tangent by two units of the 256-step heading circle.
    const YAW: [u8; 26] = [
        1, 1, 2, 3, 4, 5, 8, 12, 16, 20, 23, 27, 32, 36, 39, 43, 47, 51, 54, 57, 60, 62, 63, 64,
        64, 66,
    ];
    match paid {
        ..=6 => 0,
        7..=32 => i32::from(YAW[(paid - 7) as usize]),
        _ => 64,
    }
}

fn diagonal_corner(n: i32) -> Point {
    // The forward axis bisects the bend. The transverse component reverses
    // sign at its apex, and both ends join ordinary diagonal runs.
    const CORNER: [Point; 27] = integrate(
        (136, 136),
        [
            (8, 7),
            (7, 7),
            (8, 8),
            (9, 8),
            (8, 7),
            (7, 8),
            (7, 7),
            (6, 6),
            (10, 5),
            (10, 5),
            (8, 4),
            (11, 3),
            (10, 1),
            (11, 1),
            (11, -1),
            (10, -1),
            (10, -3),
            (9, -4),
            (8, -5),
            (10, -5),
            (10, -6),
            (7, -7),
            (5, -8),
            (8, -7),
            (8, -8),
            (8, -8),
            (8, -7),
        ],
    );
    match n {
        0..=17 => (diagonal_run(n), diagonal_run(n)),
        18..=44 => CORNER[(n - 18) as usize],
        _ => {
            let out = diagonal_run(n - 30);
            (256 + out, 256 - out)
        }
    }
}

fn enter_diagonal(n: i32) -> Point {
    const CORNER: [Point; 22] = integrate(
        (121, 0),
        [
            (8, 0),
            (10, 0),
            (10, 0),
            (11, 2),
            (11, 2),
            (9, 2),
            (11, 2),
            (10, 3),
            (9, 4),
            (10, 4),
            (10, 4),
            (10, 4),
            (9, 4),
            (11, 5),
            (9, 4),
            (7, 4),
            (12, 6),
            (9, 4),
            (8, 7),
            (9, 5),
            (12, 7),
            (10, 4),
        ],
    );
    match n {
        0..=11 => (11 * n, 0),
        12..=33 => CORNER[(n - 12) as usize],
        _ => {
            let out = diagonal_run(n - 23);
            (256 + out, out)
        }
    }
}

fn leave_diagonal(n: i32) -> Point {
    // An outgoing axial leg starts with a paid stationary interval. Its
    // straight tail covers 32 leptons per three intervals, rounded to nearest.
    const CORNER: [Point; 23] = integrate(
        (168, 168),
        [
            (6, 3),
            (10, 7),
            (8, 6),
            (9, 6),
            (9, 7),
            (8, 4),
            (9, 5),
            (8, 7),
            (10, 5),
            (9, 4),
            (10, 6),
            (10, 3),
            (9, 4),
            (11, 4),
            (10, 3),
            (9, 3),
            (10, 2),
            (11, 2),
            (9, 2),
            (11, 2),
            (11, 2),
            (10, 1),
            (8, 0),
        ],
    );
    match n {
        0 => (0, 0),
        1..=22 => (diagonal_run(n - 1), diagonal_run(n - 1)),
        23..=45 => CORNER[(n - 23) as usize],
        _ => (512 - ((57 - n) * 32 + 1) / 3, 256),
    }
}

impl Bend {
    pub(super) fn point(self, paid: i32) -> super::Offset {
        let kind = (diagonal(self.entry), diagonal(self.exit));
        let (forward, side) = match kind {
            (false, false) => axial_corner(paid),
            (false, true) => enter_diagonal(paid),
            (true, false) => leave_diagonal(paid),
            (true, true) => diagonal_corner(paid),
        };
        let axis = |a: i8, b: i8| {
            let (a, b) = (i32::from(a), i32::from(b));
            let (f, s) = match kind {
                (false, false) => (a, b),
                (false, true) => (a, b - a),
                (true, false) => (b, a - b),
                (true, true) => ((a + b) / 2, (a - b) / 2),
            };
            let reserved = if self.second { a + b } else { a };
            (forward * f + side * s - 256 * reserved) as i16
        };
        (
            axis(self.entry.0, self.exit.0),
            axis(self.entry.1, self.exit.1),
        )
    }
}
