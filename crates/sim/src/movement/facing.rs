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

    /// Alias for [`Facing::toward`] (baseline `FacingUtil.tick`).
    #[inline]
    pub fn tick(self, target: Facing, limit: u16) -> (Facing, i16) {
        self.toward(target, limit)
    }

    /// Map-cell step `(dx, dy)` → facing degrees (0° north, 90° west, clockwise).
    ///
    /// Matches baseline `FacingUtil.fromMapCoords` on integer cell deltas:
    /// `(-atan2(dy, dx)° - 90) mod 360`. Zero delta keeps north.
    pub fn from_cell_delta(dx: i32, dy: i32) -> Facing {
        if dx == 0 && dy == 0 {
            return Facing(0);
        }
        // Discrete 8-way table avoids float atan2 while matching map octants.
        // N, NE, E, SE, S, SW, W, NW in facing degrees (west = +90).
        let facing = match (dx.signum(), dy.signum()) {
            (0, -1) => 0,     // N
            (1, -1) => 315,   // NE
            (1, 0) => 270,    // E
            (1, 1) => 225,    // SE
            (0, 1) => 180,    // S
            (-1, 1) => 135,   // SW
            (-1, 0) => 90,    // W
            (-1, -1) => 45,   // NW
            _ => 0,
        };
        Facing(facing)
    }

    /// Unit vector on the map plane for this facing (leptons-scale 1000).
    /// Returns `(dx, dy)` with y south-positive (cell space).
    pub fn to_cell_dir(self) -> (i16, i16) {
        // Snap to nearest 45° octant (0..7).
        let oct = ((u32::from(normalize(self.0)) + 22) / 45) % 8;
        match oct {
            0 => (0, -1000),     // N
            1 => (-707, -707),   // NW (45°)
            2 => (-1000, 0),     // W (90°)
            3 => (-707, 707),    // SW
            4 => (0, 1000),      // S
            5 => (707, 707),     // SE
            6 => (1000, 0),      // E (270°)
            _ => (707, -707),    // NE (315°)
        }
    }

    /// Normalized degrees in `[0, 360)`.
    #[inline]
    pub fn degrees(self) -> u16 {
        normalize(self.0)
    }

    /// Absolute shortest arc in degrees between two headings (`0..=180`).
    #[inline]
    pub fn arc_abs(self, other: Facing) -> u16 {
        shortest_delta(normalize(self.0), normalize(other.0)).unsigned_abs()
    }

    /// True when the shortest arc to `other` is strictly below `limit` degrees.
    /// Used by continuous drive turns (gentle bend under 90° with momentum).
    #[inline]
    pub fn within(self, other: Facing, limit: u16) -> bool {
        self.arc_abs(other) < limit
    }
}

fn normalize(degrees: u16) -> u16 {
    degrees % 360
}

fn normalize_i32(degrees: i32) -> u16 {
    degrees.rem_euclid(360) as u16
}

/// Signed shortest arc in `(-180, 180]`. Exactly 180° prefers the positive side
/// (baseline `FacingUtil.tick`: when both arcs equal, step is `+limit`).
/// Crossing north (e.g. 350° → 10°) yields a small positive delta, never a
/// fixed snap through a hard-coded heading.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toward_snaps_when_within_limit() {
        let (f, d) = Facing(10).toward(Facing(20), 15);
        assert_eq!(f, Facing(20));
        assert_eq!(d, 0);
    }

    #[test]
    fn toward_steps_shortest_arc_and_prefers_positive_180() {
        let (f, d) = Facing(0).toward(Facing(180), 45);
        assert_eq!(f, Facing(45));
        assert_eq!(d, 45);
        let (f2, d2) = Facing(10).toward(Facing(350), 10);
        assert_eq!(f2, Facing(0));
        assert_eq!(d2, -10);
    }

    #[test]
    fn cell_delta_octants_match_map_facing() {
        assert_eq!(Facing::from_cell_delta(0, -1), Facing(0));
        assert_eq!(Facing::from_cell_delta(1, 0), Facing(270));
        assert_eq!(Facing::from_cell_delta(0, 1), Facing(180));
        assert_eq!(Facing::from_cell_delta(-1, 0), Facing(90));
        assert_eq!(Facing::from_cell_delta(1, -1), Facing(315));
        assert_eq!(Facing::from_cell_delta(0, 0), Facing(0));
    }

    #[test]
    fn to_cell_dir_round_trips_cardinals() {
        assert_eq!(Facing(0).to_cell_dir(), (0, -1000));
        assert_eq!(Facing(90).to_cell_dir(), (-1000, 0));
        assert_eq!(Facing(180).to_cell_dir(), (0, 1000));
        assert_eq!(Facing(270).to_cell_dir(), (1000, 0));
    }

    #[test]
    fn arc_abs_and_within_for_continuous_turns() {
        assert_eq!(Facing(0).arc_abs(Facing(45)), 45);
        assert_eq!(Facing(0).arc_abs(Facing(270)), 90);
        assert!(Facing(0).within(Facing(45), 90));
        assert!(!Facing(0).within(Facing(90), 90));
        assert!(Facing(10).within(Facing(350), 30));
    }
}
