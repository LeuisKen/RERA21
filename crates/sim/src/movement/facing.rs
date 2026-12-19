/// Heading in whole degrees. Queries normalize arbitrary input turns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Facing(pub u16);

impl Facing {
    /// Rotate toward `target` by at most `limit` degrees along the shortest arc.
    ///
    /// Angles are normalized into `[0, 360)`. A 180° tie prefers the positive
    /// direction. When the heading already matches or the arc length is strictly
    /// less than `limit`, the result snaps to the target and reports `0`.
    /// Otherwise the signed, clamped step is applied and reported.
    pub fn toward(self, target: Facing, limit: u16) -> (Facing, i16) {
        let from = normalize(self.0);
        let to = normalize(target.0);
        let delta = shortest_delta(from, to);
        let distance = delta.unsigned_abs();

        if delta == 0 || distance < limit {
            return (Facing(to), 0);
        }

        let step = if delta > 0 {
            limit as i16
        } else {
            -(limit as i16)
        };
        let next = normalize_i32(from as i32 + step as i32);
        (Facing(next), step)
    }
}

fn normalize(degrees: u16) -> u16 {
    degrees % 360
}

fn normalize_i32(degrees: i32) -> u16 {
    degrees.rem_euclid(360) as u16
}

/// Signed shortest arc in `(-180, 180]`. Exactly 180° prefers the positive side.
fn shortest_delta(from: u16, to: u16) -> i16 {
    let mut raw = to as i32 - from as i32;
    if raw > 180 {
        raw -= 360;
    } else if raw < -180 {
        raw += 360;
    } else if raw == -180 {
        raw = 180;
    }
    raw as i16
}
