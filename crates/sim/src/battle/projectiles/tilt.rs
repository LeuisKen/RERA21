//! Body attitude of a ground vehicle, applied to the socket it fires from.
//! Angles are samples of the launch wave, 8192 to a turn. Lengths are Q24
//! leptons with x along the heading at angle zero, y to the left and z up.

use super::guidance::{SCALE, phase_wave};

/// Lean of a whole ramp face, and of the shallower corner tiles.
const FACE: i32 = 667;
const CORNER: i32 = 486;
/// Component of a diagonal unit axis. It is slightly more than half the
/// square root of two, because the root that normalizes it is tabulated.
const DIAGONAL: i64 = 11_863_646;
/// Steps a body takes to settle on the next plane.
const SETTLE: i64 = 3;

pub(super) type Point = [i64; 3];

/// Rotate the pair (a, b) counter-clockwise by a sampled angle.
#[inline]
pub(super) fn turn(a: i64, b: i64, (sin, cos): (i64, i64)) -> (i64, i64) {
    let mix = |x: i64, y: i64| {
        ((i128::from(x) * i128::from(cos) + i128::from(y) * i128::from(sin)) / i128::from(SCALE))
            as i64
    };
    (mix(a, -b), mix(b, a))
}

#[inline]
fn wave(angle: i32) -> (i64, i64) {
    phase_wave(angle.rem_euclid(8192) as usize)
}

/// Tiles that share a plane share a value: the two halves of a corner have
/// different heights at the wheels and the same lean. All other tiles,
/// half-height ones included, keep the body level.
fn plane(ramp: u8) -> u8 {
    match ramp {
        1..=8 | 13..=16 => ramp,
        9..=12 => ramp - 4,
        _ => 0,
    }
}

/// Read the supporting tile and its three preceding samples as the current
/// plane and, while the body settles, the previous plane with the steps
/// since the change. Any other tile type restarts the change, even one that
/// lies on the same plane.
pub fn slope_change([now, history @ ..]: [u8; 4]) -> (u8, Option<(u8, u8)>) {
    let change = history
        .into_iter()
        .zip(0u8..)
        .find(|&(ramp, _)| ramp != now)
        .map(|(ramp, elapsed)| (plane(ramp), elapsed));
    (plane(now), change)
}

/// Direction of the horizontal axis in eighths of a turn, and the lean.
fn lean(plane: u8) -> (i32, i32) {
    let ramp = i32::from(plane);
    match plane {
        0 => (0, 0),
        1..=4 => ((8 - 2 * ramp).rem_euclid(8), FACE),
        5..=8 => ((15 - 2 * ramp).rem_euclid(8), CORNER),
        _ => ((15 - 2 * ramp).rem_euclid(8), FACE),
    }
}

/// Attitude at rest: turn to the axis of the slope, lean and turn back.
fn settled([x, y, z]: Point, plane: u8) -> Point {
    let (eighths, lean) = lean(plane);
    if lean == 0 {
        return [x, y, z];
    }
    let axis = eighths * 1024;
    // The return angle is rounded to half samples. Every multiple of an
    // eighth turn except zero ends up two samples past the exact one.
    let back = if axis == 0 { 0 } else { 2 - axis };
    let (x, y) = turn(x, y, wave(back));
    let (y, z) = turn(y, z, wave(lean));
    let (x, y) = turn(x, y, wave(axis));
    [x, y, z]
}

/// Quaternion of a lean. Its axis is horizontal, so the vertical component
/// stays zero during a blend: store x, y and w.
fn rotor(plane: u8) -> [i64; 3] {
    let (eighths, lean) = lean(plane);
    let (sin, cos) = wave((lean + 1) / 2);
    let axis = |eighths: i32| match eighths.rem_euclid(8) {
        0 => SCALE,
        1 | 7 => DIAGONAL,
        3 | 5 => -DIAGONAL,
        4 => -SCALE,
        _ => 0,
    };
    [
        axis(eighths) * sin / SCALE,
        axis(eighths - 2) * sin / SCALE,
        cos,
    ]
}

/// Inverse cosine in 1/256 samples. The cosine is first truncated to steps
/// of 1/2048, the resolution of the reference client.
fn arc_cosine(cosine: i64) -> i64 {
    const STEP: i64 = SCALE / 2048;
    let cosine = cosine.div_euclid(STEP) * STEP;
    let (mut low, mut high) = (0, 2048);
    while high - low > 1 {
        let mid = (low + high) / 2;
        if phase_wave(mid).1 >= cosine {
            low = mid
        } else {
            high = mid
        }
    }
    let (left, right) = (phase_wave(low).1, phase_wave(high).1);
    low as i64 * 256 + (left - cosine) * 256 / (left - right)
}

/// Spherical blend between two planes. The body still has its old attitude
/// on the step the tile changes.
fn blend(from: u8, to: u8, elapsed: u8) -> [i64; 3] {
    let start = rotor(from);
    if elapsed == 0 || from == to {
        return start;
    }
    let end = rotor(to);
    let dot = start.iter().zip(end).map(|(a, b)| a * b).sum::<i64>() / SCALE;
    let angle = arc_cosine(dot);
    let sin = |angle: i64| phase_wave(((angle + 128) / 256) as usize).0;
    let elapsed = i64::from(elapsed);
    let (a, b) = (
        sin(angle * (SETTLE - elapsed) / SETTLE),
        sin(angle * elapsed / SETTLE),
    );
    let whole = sin(angle);
    core::array::from_fn(|i| (start[i] * a + end[i] * b) / whole)
}

fn spin(point: Point, [x, y, w]: [i64; 3]) -> Point {
    let double = |a: i64, b: i64| a * b / (SCALE / 2);
    let (xx, yy, xy) = (double(x, x), double(y, y), double(x, y));
    let (xw, yw) = (double(x, w), double(y, w));
    [
        [SCALE - yy, xy, yw],
        [xy, SCALE - xx, -xw],
        [-yw, xw, SCALE - xx - yy],
    ]
    .map(|row| {
        let sum: i128 = row
            .iter()
            .zip(point)
            .map(|(&a, b)| i128::from(a) * i128::from(b))
            .sum();
        (sum / i128::from(SCALE)) as i64
    })
}

/// What tilts the body of a vehicle on the step it fires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Attitude {
    plane: u8,
    /// Previous plane and steps since the change, until the body settles.
    change: Option<(u8, u8)>,
    /// Suspension pitch in milliradians, positive with the bow down.
    pitch: i16,
}

impl Attitude {
    pub(super) fn new(surfaces: [u8; 4], pitch: i16) -> Self {
        let (plane, change) = slope_change(surfaces);
        // Smaller angles leave the body matrix untouched.
        let pitch = if pitch.unsigned_abs() < 5 { 0 } else { pitch };
        Self {
            plane,
            change,
            pitch,
        }
    }

    pub(super) fn is_level(self) -> bool {
        self.pitch == 0 && self.plane == 0 && self.change.is_none_or(|(from, _)| from == 0)
    }

    /// Suspension pitch acts in the frame of the hull, before its heading.
    pub(super) fn rock(self, [x, y, z]: Point) -> Point {
        if self.pitch == 0 {
            return [x, y, z];
        }
        // Radians to half samples, then to the nearest sample.
        let half = i32::from(self.pitch) * 26_076 / 10_000;
        let (z, x) = turn(z, x, wave(half / 2 + (half & 1)));
        [x, y, z]
    }

    /// The slope acts on the hull after its heading.
    pub(super) fn lean(self, point: Point) -> Point {
        match self.change {
            None => settled(point, self.plane),
            Some((from, elapsed)) => spin(point, blend(from, self.plane, elapsed)),
        }
    }
}

#[cfg(test)]
mod tests;
