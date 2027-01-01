//! How a turret sits on its hull. `TurretOffset` moves the axis of rotation
//! along the hull, so its map direction follows the hull instead of the gun.
//! `FireAngle` raises the barrel only.

use super::{
    Art, HALF_H, HALF_W, HEIGHT, Incline, Ini, TypeKind, UNIT_SCALE, YAW32_CIRCLE,
    building::mount::elevation, flag_yes, normalize_id, parse_turret_offset, voxel_display_yaw,
    yaw32_to_rad,
};
use std::{cell::RefCell, collections::HashMap};

/// Authored per vehicle type, shared by every pose of that type.
#[derive(Debug, Default)]
pub(super) struct Rig {
    /// Without `Turret=yes` a type is one model, even where the archives
    /// hold turret or barrel files under its name.
    pub(super) turreted: bool,
    /// `TurretOffset` along the hull, in voxels. Attack lines start there
    /// with or without a turret.
    offset: f32,
    angle: u8,
    // A barrel is level when its vehicle enters the map and needs a few steps
    // to reach its angle. All vehicles of a type share the first picture of an
    // attitude. After a tank rolls off a transport in a heading that no other
    // one was drawn in, every gun of its type shows the lower barrel there.
    first: RefCell<HashMap<Attitude, i8>>,
}

/// Gun and hull headings in 32nds of a turn, and the ground under the hull.
/// The hull only counts where it moves the turret axis.
type Attitude = (u8, u8, u64);

/// One pose of the parts that turn on the hull.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pose {
    /// Absolute heading in radians. `None` follows the hull.
    pub(super) yaw: Option<f32>,
    pub(super) forward: f32,
    /// Barrel elevation in 32nds of a turn.
    pub(super) steps: i8,
}

fn step(yaw: u16) -> u8 {
    ((yaw % YAW32_CIRCLE + 180) / 360 % 32) as u8
}

/// Headings from 45 up to 225 degrees clockwise point towards the viewer.
pub(super) fn barrel_in_front(yaw: f32) -> bool {
    let (sin, cos) = yaw.sin_cos();
    let towards = cos + sin;
    towards > 1e-4 || towards > -1e-4 && cos > 0.
}

/// Two of the drawn steps lie on the border where the barrel passes behind
/// the turret. The exact heading decides the side, so keep it as the smallest
/// possible turn away from the step.
pub(super) fn display_yaw(yaw: u16) -> u16 {
    let shown = voxel_display_yaw(yaw);
    let border = matches!(shown, 4320 | 10080) && yaw % YAW32_CIRCLE > shown;
    shown + u16::from(border)
}

impl Rig {
    pub(super) fn read(rules: &Ini, art: &Ini, id: &str, section: &str) -> Self {
        // The offset is authored in leptons, 256 to a cell.
        let leptons = parse_turret_offset(art.get(section, "TurretOffset"));
        let offset = leptons as f32 / (256. * UNIT_SCALE);
        if !flag_yes(rules.get(id, "Turret")) {
            return Self {
                offset,
                ..Self::default()
            };
        }
        let angle = rules
            .get(id, "FireAngle")
            .and_then(|v| v.trim().parse::<i32>().ok());
        Self {
            turreted: true,
            offset,
            angle: angle.unwrap_or(8) as u8,
            first: Default::default(),
        }
    }

    /// Distance from the hull centre to the turret axis. Zero without a
    /// turret, whose picture has nothing to displace.
    fn forward(&self) -> f32 {
        if self.turreted { self.offset } else { 0. }
    }

    fn attitude(&self, hull: Option<u16>, gun: Option<u16>, incline: Incline) -> Option<Attitude> {
        let hull = step(hull?);
        Some((
            gun.map_or(hull, step),
            if self.forward() == 0. { 0 } else { hull },
            incline.key(),
        ))
    }

    /// Note the barrel of an attitude the first time it is drawn at rest.
    /// `age` counts the steps since the vehicle entered the map.
    pub(super) fn open(&self, hull: Option<u16>, gun: Option<u16>, incline: Incline, age: u32) {
        if self.settled() == 0 || !incline.resting() {
            return;
        }
        if let Some(attitude) = self.attitude(hull, gun, incline) {
            let mut first = self.first.borrow_mut();
            first
                .entry(attitude)
                .or_insert_with(|| elevation(self.angle, age));
        }
    }

    pub(super) fn elevation(&self, hull: Option<u16>, gun: Option<u16>, incline: Incline) -> i8 {
        let first = self.first.borrow();
        self.attitude(hull, gun, incline)
            .and_then(|attitude| first.get(&attitude).copied())
            .unwrap_or_else(|| self.settled())
    }

    pub(super) fn settled(&self) -> i8 {
        elevation(self.angle, u32::MAX)
    }

    /// Projected distance from the hull centre to the point the offset marks.
    fn anchor(&self, hull: u16, incline: Incline) -> Option<(i32, i32)> {
        if self.offset == 0. {
            return None;
        }
        let yaw = yaw32_to_rad(voxel_display_yaw(hull));
        let axis = Pose {
            forward: self.offset,
            ..Pose::default()
        };
        let socket = axis.socket(yaw);
        let [x, y, z] = incline
            .transform(yaw, 0, 0)
            .map_or(socket, |t| t.point(socket));
        Some((
            (HALF_W * (x - y) * UNIT_SCALE).round() as i32,
            ((HALF_H * (x + y) - HEIGHT * z) * UNIT_SCALE).round() as i32,
        ))
    }

    pub(super) fn mount(&self, yaw: Option<f32>, steps: i8) -> Pose {
        Pose {
            yaw,
            forward: self.forward(),
            steps,
        }
    }
}

impl Pose {
    /// Turret axis on the hull deck, in voxels along the map axes.
    pub(super) fn socket(self, hull: f32) -> [f32; 3] {
        let (y, x) = hull.sin_cos();
        [self.forward * x, self.forward * y, 0.]
    }

    pub(super) fn pitch(self) -> f32 {
        f32::from(self.steps) * std::f32::consts::TAU / 32.
    }
}

impl Art {
    /// Projected distance from the hull centre to the point `TurretOffset`
    /// marks, with the same heading steps and ground slope as the drawn hull.
    /// `None` until the vehicle has been drawn once.
    pub(crate) fn turret_anchor(
        &self,
        tid: &str,
        hull: u16,
        incline: Incline,
    ) -> Option<(i32, i32)> {
        let entry = self
            .types
            .get(tid)
            .or_else(|| self.types.get(&normalize_id(tid)))?;
        let TypeKind::VehicleVxl { rig, .. } = &entry.as_ref()?.kind else {
            return None;
        };
        rig.anchor(hull, incline)
    }
}

/// Raise a barrel in model space. The fulcrum is the model origin displaced
/// by the socket, with the displacement still in map axes. A barrel on an
/// offset turret therefore rides higher or lower as the hull turns.
pub(super) fn raise(matrix: &mut [f32; 12], pitch: f32, socket: [f32; 3]) {
    let (s, c) = pitch.sin_cos();
    let [ox, _, oz] = socket;
    matrix[3] += ox;
    matrix[11] += oz;
    for col in 0..4 {
        let (x, z) = (matrix[col], matrix[8 + col]);
        matrix[col] = c * x - s * z;
        matrix[8 + col] = s * x + c * z;
    }
    matrix[3] -= ox;
    matrix[11] -= oz;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig(rules: &str, art: &str) -> Rig {
        let ini = |text: &str| Ini::parse(text.as_bytes()).unwrap();
        Rig::read(&ini(rules), &ini(art), "Track", "Track")
    }

    #[test]
    fn the_socket_follows_the_hull_in_leptons_and_needs_a_turret() {
        let track = rig("[Track]\nTurret=yes\n", "[Track]\nTurretOffset=-80\n");
        // Headings run counter-clockwise from north, which is map -Y.
        for (hull, x, y) in [
            (0, 0., 80.),
            (90, 80., 0.),
            (180, 0., -80.),
            (270, -80., 0.),
        ] {
            let hull = yaw32_to_rad(hull * 32);
            for gun in [None, Some(0.), Some(2.)] {
                let [sx, sy, sz] = track
                    .mount(gun, 1)
                    .socket(hull)
                    .map(|v| v * UNIT_SCALE * 256.);
                assert!(
                    (sx - x).abs() < 1e-3 && (sy - y).abs() < 1e-3 && sz == 0.,
                    "{sx} {sy}"
                );
            }
        }
        for rules in ["[Track]\n", "[Track]\nTurret=no\n"] {
            let fixed = rig(rules, "[Track]\nTurretOffset=-80\n");
            assert!(!fixed.turreted);
            assert_eq!(fixed.mount(None, fixed.settled()), Pose::default());
            // The hull heading does not split its pictures either.
            let flat = Incline::default();
            assert_eq!(
                fixed.attitude(Some(0), Some(0), flat),
                fixed.attitude(Some(2880), Some(0), flat)
            );
        }
    }

    #[test]
    fn attack_lines_start_at_the_offset_with_or_without_a_turret() {
        let flat = Incline::default();
        for rules in ["[Track]\nTurret=yes\n", "[Track]\nTurret=no\n", "[Track]\n"] {
            let craft = rig(rules, "[Track]\nTurretOffset=50\n");
            // Facing north, east, south and west on the map.
            let ends = [0, 270, 180, 90].map(|hull| craft.anchor(hull * 32, flat).unwrap());
            assert_eq!(ends, [(6, -3), (6, 3), (-6, 3), (-6, -3)]);
            assert_eq!(rig(rules, "[Track]\n").anchor(0, flat), None);
        }
    }

    #[test]
    fn the_exact_heading_decides_the_side_of_the_border_steps() {
        let front = |yaw| barrel_in_front(yaw32_to_rad(display_yaw(yaw)));
        // Counter-clockwise from north: 135 degrees is excluded, 315 is not.
        for (yaw, expected) in [
            (0, false),
            (4320 - 100, false),
            (4320, false),
            (4320 + 100, true),
            (7200, true),
            (10080 - 100, true),
            (10080, true),
            (10080 + 100, false),
        ] {
            assert_eq!(front(yaw), expected, "{yaw}");
            assert_eq!(step(display_yaw(yaw)), step(yaw));
        }
        assert_eq!(display_yaw(3000), voxel_display_yaw(3000));
    }

    #[test]
    fn an_attitude_keeps_the_barrel_of_its_first_picture() {
        let flat = Incline::default();
        let ramp = Incline::sample([3; 4]);
        let tank = rig("[Track]\nTurret=yes\n", "[Track]\n");
        assert_eq!(tank.settled(), 1);
        tank.open(Some(0), Some(0), flat, 1);
        tank.open(Some(2880), Some(2880), flat, 2);
        assert_eq!(tank.elevation(Some(0), Some(0), flat), 0);
        // The hull is irrelevant while the turret sits on its centre.
        assert_eq!(tank.elevation(Some(720), Some(0), flat), 0);
        assert_eq!(tank.elevation(Some(0), Some(0), ramp), 1);
        assert_eq!(tank.elevation(Some(0), Some(360), flat), 1);
        assert_eq!(tank.elevation(Some(2880), Some(2880), flat), 1);
        assert_eq!(tank.elevation(None, None, flat), 1);
        // A tank that enters later starts level in every new heading, but
        // shows the raised barrel where another one was drawn before.
        tank.open(Some(5400), Some(5400), flat, 0);
        assert_eq!(tank.elevation(Some(5400), Some(5400), flat), 0);
        tank.open(Some(5400), Some(5400), flat, 900);
        assert_eq!(tank.elevation(Some(5400), Some(5400), flat), 0);
        tank.open(Some(2880), Some(2880), flat, 0);
        assert_eq!(tank.elevation(Some(2880), Some(2880), flat), 1);
        // A body on the move between two planes has no picture to keep.
        let climbing = Incline::sample([3, 0, 0, 0]);
        tank.open(Some(0), Some(0), climbing, 0);
        assert_eq!(tank.elevation(Some(0), Some(0), climbing), 1);

        let track = rig(
            "[Track]\nTurret=yes\nFireAngle=16\n",
            "[Track]\nTurretOffset=-80\n",
        );
        track.open(Some(0), Some(0), ramp, 0);
        track.open(Some(0), Some(0), ramp, 5);
        assert_eq!(track.settled(), 2);
        assert_eq!(track.elevation(Some(0), Some(0), ramp), 0);
        assert_eq!(track.elevation(Some(720), Some(0), ramp), 2);
    }

    #[test]
    fn an_offset_barrel_rides_with_the_hull_heading() {
        let identity = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
        let pitch = std::f32::consts::FRAC_PI_6;
        let tip = |socket| {
            let mut m = identity;
            raise(&mut m, pitch, socket);
            super::super::mul_mat_point(&m, 10., 0., 0.)
        };
        let [x, y, z] = tip([0.; 3]);
        assert!((x - 8.6603).abs() < 1e-3 && y == 0. && (z - 5.).abs() < 1e-3);
        let height = |yaw: u16| {
            tip(Pose {
                forward: -12.,
                ..Pose::default()
            }
            .socket(yaw32_to_rad(yaw * 32)))[2]
        };
        assert!((height(270) - (z - 6.)).abs() < 1e-3);
        assert!((height(90) - (z + 6.)).abs() < 1e-3);
        assert!((height(0) - z).abs() < 1e-3 && (height(180) - z).abs() < 1e-3);
    }
}
