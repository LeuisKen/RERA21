//! A ground pose is shared by all rigid parts, regardless of their yaw.
//! Integer contact samples keep cache keys independent of camera and frame rate.

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Incline {
    from: u8,
    to: u8,
    elapsed: u8,
    pitch_mrad: i16,
    roll_mrad: i16,
    airborne: bool,
}

impl Incline {
    pub(crate) fn sample(history: [u8; 4]) -> Self {
        // The two halves of a corner have different height profiles but
        // the same vehicle attitude. Half-height plateaus are level.
        let [to, a, b, c] = history.map(|ramp| match ramp {
            1..=8 | 13..=16 => ramp,
            9..=12 => ramp - 4,
            _ => 0,
        });
        for (elapsed, from) in [a, b, c].into_iter().enumerate() {
            if from != to {
                return Self {
                    from,
                    to,
                    elapsed: elapsed as u8,
                    ..Self::default()
                };
            }
        }
        Self {
            from: to,
            to,
            elapsed: 0,
            ..Self::default()
        }
    }

    pub(crate) fn with_pitch(mut self, pitch_mrad: i16) -> Self {
        self.pitch_mrad = if pitch_mrad.unsigned_abs() < 5 {
            0
        } else {
            pitch_mrad
        };
        self
    }

    /// Positive roll lifts the starboard edge. The hull pivots at its waterline.
    pub(crate) fn with_roll(mut self, mrad: i16) -> Self {
        self.roll_mrad = mrad;
        self
    }

    /// A body in the air turns about its own centre. One on the ground
    /// tips over its lower edge, which also lifts and shifts it.
    pub(crate) fn airborne(mut self) -> Self {
        self.airborne = true;
        self
    }

    /// The body has settled on its plane and its suspension is still.
    pub(super) fn resting(self) -> bool {
        self.from == self.to && !self.rocking()
    }

    pub(super) fn rocking(self) -> bool {
        self.pitch_mrad != 0 || self.roll_mrad != 0
    }

    pub(super) fn key(self) -> u64 {
        u64::from(self.from)
            | (u64::from(self.to) << 5)
            | (u64::from(self.elapsed) << 10)
            | (u64::from(self.pitch_mrad as u16) << 12)
            | (u64::from(self.roll_mrad as u16) << 28)
            | (u64::from(self.airborne) << 44)
    }

    /// All sections share the first hull section's support edges. Resolve the
    /// planar shift in chassis space and lift vertically, even on a ramp.
    pub(super) fn transform(self, yaw: f32, length: u8, width: u8) -> Option<Transform> {
        let (slope, ground) = self.rotations()?;
        if !self.rocking() {
            return Some(Transform {
                body: slope,
                ground,
                offset: [0.; 3],
            });
        }
        let (y, x) = yaw.sin_cos();
        let mut body = slope;
        let mut lift = 0.;
        let mut lateral = 0.;
        let mut forward = 0.;
        let support = |mrad: i16, half: f32| {
            let angle = f32::from(mrad) * 0.001;
            let phase = (angle * (16384. / std::f32::consts::TAU)) as i32;
            let index = ((phase / 2).rem_euclid(8192) + (phase & 1)).min(8191);
            let (s, c) = (index as f32 * (std::f32::consts::TAU / 8192.)).sin_cos();
            let shift = (half - (half * c).trunc()).trunc().copysign(angle);
            (s, c, shift, half * s.abs())
        };
        if self.roll_mrad != 0 {
            // Width includes both outer voxel columns. VXL local Y is reversed.
            let (s, c, shift, rise) = support(self.roll_mrad, (f32::from(width) + 1.) * 0.5);
            body = body.with_local_rotation(x, y, s, c);
            lateral = shift;
            lift += rise;
        }
        if self.pitch_mrad != 0 {
            let (s, c, shift, rise) = support(self.pitch_mrad, f32::from(length) * 0.5);
            body = body.with_local_rotation(-y, x, s, c);
            forward = shift;
            lift += rise;
        }
        if self.airborne {
            return Some(Transform {
                body,
                ground,
                offset: [0.; 3],
            });
        }
        let mut offset = slope.apply([x * forward + y * lateral, y * forward - x * lateral, 0.]);
        offset[2] += lift.trunc();
        Some(Transform {
            body,
            ground,
            offset,
        })
    }

    /// Shadow follows the contacted plane at once. The body takes three
    /// simulation steps to settle, even when several steps share one draw.
    pub(super) fn rotations(self) -> Option<(Rotation, Rotation)> {
        if self == Self::default() {
            return None;
        }
        let end = Rotor::surface(self.to);
        let ground = end.matrix();
        let body = if self.from == self.to {
            ground
        } else {
            Rotor::surface(self.from).toward(end, self.elapsed).matrix()
        };
        Some((body, ground))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Transform {
    pub(super) body: Rotation,
    pub(super) ground: Rotation,
    pub(super) offset: [f32; 3],
}

impl Transform {
    #[inline]
    pub(super) fn point(self, point: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = self.body.apply(point);
        [x + self.offset[0], y + self.offset[1], z + self.offset[2]]
    }
}

// Rotate about the horizontal cross-slope axis. The quaternion has no
// vertical component, including during changes of slope direction.
#[derive(Clone, Copy)]
struct Rotor([f32; 3]);

impl Rotor {
    fn surface(ramp: u8) -> Self {
        // Calibrated model angles, separate from the height of the footpoint.
        let (dx, dy, degrees) = match ramp {
            1 => (1., 0., 29.31153_f32),
            2 => (0., 1., 29.31153),
            3 => (-1., 0., 29.31153),
            4 => (0., -1., 29.31153),
            5..=8 | 13..=16 => {
                let d = std::f32::consts::FRAC_1_SQRT_2;
                let (x, y) = [(d, d), (-d, d), (-d, -d), (d, -d)][usize::from((ramp - 5) % 4)];
                (x, y, if ramp < 9 { 21.357425 } else { 29.31153 })
            }
            _ => return Self([0., 0., 1.]),
        };
        let (s, c) = (degrees.to_radians() * 0.5).sin_cos();
        Self([dy * s, -dx * s, c])
    }

    fn toward(self, end: Self, elapsed: u8) -> Self {
        if elapsed == 0 {
            return self;
        }
        let cosine = dot(self.0, end.0);
        if cosine >= 1.0 - f32::EPSILON {
            return end;
        }
        // All rotations lie in the same hemisphere.
        let angle = cosine.acos();
        let part = angle * (f32::from(elapsed) / 3.);
        let inv = angle.sin().recip();
        let (a, b) = ((angle - part).sin() * inv, part.sin() * inv);
        Self(std::array::from_fn(|i| a * self.0[i] + b * end.0[i]))
    }

    fn matrix(self) -> Rotation {
        let [x, y, w] = self.0;
        let xy = 2. * x * y;
        let xw = 2. * x * w;
        let yw = 2. * y * w;
        Rotation([
            [1. - 2. * y * y, xy, yw],
            [xy, 1. - 2. * x * x, -xw],
            [-yw, xw, 1. - 2. * (x * x + y * y)],
        ])
    }
}

#[derive(Clone, Copy)]
pub(super) struct Rotation([[f32; 3]; 3]);

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Rotation {
    /// Compose a rotation about the horizontal unit axis (x, y, 0).
    fn with_local_rotation(self, x: f32, y: f32, s: f32, c: f32) -> Self {
        let d = c - 1.;
        let xy = -d * y * x;
        let local = Self([
            [1. + d * y * y, xy, s * y],
            [xy, 1. + d * x * x, -s * x],
            [-s * y, s * x, c],
        ]);
        Self(self.0.map(|row| local.inverse(row)))
    }

    #[inline]
    pub(super) fn apply(self, v: [f32; 3]) -> [f32; 3] {
        self.0.map(|row| dot(row, v))
    }

    pub(super) fn inverse(self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let [a, b, c] = self.0;
        std::array::from_fn(|i| x * a[i] + y * b[i] + z * c[i])
    }

    /// Project all three axes. A raised voxel can span columns as well as rows.
    pub(super) fn coverage(self, step: [f32; 3], cos: f32, sin: f32) -> (f32, f32) {
        use super::{COVER_CAP, HALF_H, HALF_W, HEIGHT, UNIT_SCALE};
        let mut hx = 0.0_f32;
        let mut hy = 0.0_f32;
        for (axis, width) in [[cos, sin, 0.], [sin, -cos, 0.], [0., 0., 1.]]
            .into_iter()
            .zip(step)
        {
            let [x, y, z] = self.apply(axis);
            let radius = width.abs() * 0.5 * UNIT_SCALE;
            hx = hx.max((HALF_W * (x - y)).abs() * radius);
            hy = hy.max((HALF_H * (x + y) - HEIGHT * z).abs() * radius);
        }
        (hx.clamp(0.51, COVER_CAP), hy.clamp(0.51, COVER_CAP))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roll_raises_the_hull_around_its_lower_edge_without_lifting_the_shadow() {
        let flat = Incline::default();
        assert!(flat.with_roll(0).transform(0., 40, 31).is_none());
        assert_ne!(flat.with_roll(785).key(), flat.with_roll(-785).key());
        assert_ne!(flat.with_roll(785), flat.with_roll(900));
        assert_ne!(flat.with_roll(-785), flat.with_roll(-900));
        for heading in 0..32 {
            let yaw = heading as f32 * std::f32::consts::TAU / 32.;
            let (y, x) = yaw.sin_cos();
            let bow = [20. * x, 20. * y, 0.];
            let starboard = [-y, x, 0.];
            for roll in [-785, 785] {
                let t = flat.with_roll(roll).transform(yaw, 40, 31).unwrap();
                assert_eq!(t.offset[2], 11.);
                let sign = f32::from(roll.signum());
                assert!((dot(t.offset, starboard) + sign * 5.).abs() < 1e-4);
                let lower = starboard.map(|v| v * (-16. * sign));
                assert!(t.point(lower)[2].abs() < 1.);
                assert_eq!(t.ground.apply(starboard), starboard);
                for (a, b) in t.body.apply(bow).into_iter().zip(bow) {
                    assert!((a - b).abs() < 1e-4);
                }
                let edge = t.body.apply(starboard);
                assert!((edge[2] * sign - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.001);
                assert!((dot(edge, edge) - 1.).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn airborne_body_turns_about_its_centre_with_the_same_attitude() {
        let tilted = Incline::default().with_roll(2400).with_pitch(-700);
        let flying = tilted.airborne();
        assert_ne!(tilted.key(), flying.key());
        for yaw in [0., 1., 4.] {
            let ground = tilted.transform(yaw, 40, 31).unwrap();
            let air = flying.transform(yaw, 40, 31).unwrap();
            assert_ne!(ground.offset, [0.; 3]);
            assert_eq!(air.offset, [0.; 3]);
            for axis in [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]] {
                assert_eq!(air.body.apply(axis), ground.body.apply(axis));
            }
        }
    }

    #[test]
    fn pitch_and_roll_share_one_support_plane_and_one_rounded_lift() {
        let base = Incline::sample([5, 5, 3, 3]).with_pitch(-275);
        assert_eq!(base.with_roll(0).key(), base.key());
        assert_ne!(base.with_roll(275).key(), base.key());
        assert_ne!(
            base.with_roll(275).key(),
            base.with_pitch(275).with_roll(-275).key()
        );
        let yaw = 1.2;
        let pitched = base.transform(yaw, 40, 31).unwrap();
        let rolled = Incline::default()
            .with_roll(-450)
            .transform(yaw, 40, 31)
            .unwrap();
        let combined = base.with_roll(-450).transform(yaw, 40, 31).unwrap();
        let p = [3., -2., 6.];
        let (slope, _) = base.rotations().unwrap();
        let planar = slope.inverse(combined.offset);
        let normal = slope.inverse([0., 0., 1.]);
        // Both partial lifts are added before truncation.
        assert!(((planar[2] / normal[2]) - 12.).abs() < 1e-4);
        assert_ne!(combined.offset, pitched.offset);
        assert_eq!(combined.ground.apply(p), pitched.ground.apply(p));
        let expected = slope.apply(rolled.body.apply(slope.inverse(pitched.body.apply(p))));
        for (a, b) in combined.body.apply(p).into_iter().zip(expected) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn pitch_uses_chassis_axes_and_never_lifts_the_shadow() {
        let flat = Incline::default();
        assert_eq!(flat, flat.with_pitch(-4));
        let up = flat.with_pitch(-275);
        assert_ne!(up.key(), flat.key());
        assert_ne!(up.key(), flat.with_pitch(275).key());
        for heading in 0..32 {
            let yaw = heading as f32 * std::f32::consts::TAU / 32.;
            let (y, x) = yaw.sin_cos();
            let t = up.transform(yaw, 40, 31).unwrap();
            let nose = [20. * x, 20. * y, 0.];
            assert!((10.3..10.6).contains(&t.point(nose)[2]));
            assert!(t.point([-20. * x, -20. * y, 0.])[2].abs() < 1.);
            assert_eq!(t.ground.apply(nose), nose);
            let side = [-y, x, 0.];
            assert!(t.body.apply(side)[2].abs() < 1e-5);
            let forward = t.body.inverse(t.body.apply(nose));
            for j in 0..3 {
                assert!((forward[j] - nose[j]).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn rocking_precedes_slope_and_contact_remains_independent() {
        let ramp = Incline::sample([2, 2, 0, 0]);
        let (slope, ground) = ramp.rotations().unwrap();
        let tilted = ramp.with_pitch(-200);
        let combined = tilted.transform(0., 40, 31).unwrap();
        let flat = Incline::default()
            .with_pitch(-200)
            .transform(0., 40, 31)
            .unwrap();
        assert_ne!(tilted.key(), ramp.key());
        assert_ne!(tilted.key(), Incline::default().with_pitch(-200).key());
        let axis = [1., 0., 0.];
        let expected = slope.apply(flat.body.apply(axis));
        let actual = combined.body.apply(axis);
        for j in 0..3 {
            assert!((actual[j] - expected[j]).abs() < 1e-5);
        }
        assert_eq!(
            combined.ground.apply([0., 1., 0.]),
            ground.apply([0., 1., 0.])
        );
    }

    #[test]
    fn opposing_ramps_lift_opposite_ends_and_transverse_tracks_bank() {
        for (r, x, y) in [
            (1, 1., 0.),
            (2, 0., 1.),
            (3, -1., 0.),
            (4, 0., -1.),
            (5, 1., 1.),
            (6, -1., 1.),
            (7, -1., -1.),
            (8, 1., -1.),
        ] {
            let (m, _) = Incline::sample([r; 4]).rotations().unwrap();
            assert!(m.apply([x, y, 0.])[2] > 0.48);
            assert!(m.apply([-y, x, 0.])[2].abs() < 1e-6);
            let v = [1., -2., 3.];
            let inv = m.inverse(m.apply(v));
            for k in 0..3 {
                assert!((inv[k] - v[k]).abs() < 1e-5);
            }
        }
        for r in 5..=8 {
            assert_eq!(
                Incline::sample([r, r + 4, r, r + 4]),
                Incline::sample([r; 4])
            );
            assert_ne!(Incline::sample([r + 8; 4]), Incline::sample([r; 4]));
        }
        for r in [0, 17, 18, 19, 20, 255] {
            assert!(Incline::sample([r; 4]).rotations().is_none());
        }
    }

    #[test]
    fn contact_shadow_changes_immediately_while_body_takes_three_steps() {
        let axis = [-1., 0., 0.];
        for n in 0..=3 {
            let rising = Incline::sample(std::array::from_fn(|i| if i <= n { 3 } else { 0 }));
            let leaving = Incline::sample(std::array::from_fn(|i| if i <= n { 0 } else { 3 }));
            let (body, ground) = rising.rotations().unwrap();
            let expected = (29.31153_f32.to_radians() * n as f32 / 3.).sin();
            assert!((body.apply(axis)[2] - expected).abs() < 1e-5);
            assert!(ground.apply(axis)[2] > 0.48);
            if n == 3 {
                assert!(leaving.rotations().is_none());
            } else {
                let (body, ground) = leaving.rotations().unwrap();
                assert!(body.apply(axis)[2] > 0.);
                assert_eq!(ground.apply(axis), axis);
            }
        }
    }
}
