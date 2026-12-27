//! Firing sockets and discrete projectile travel. All coordinates are leptons.
//! Launch, collision timing and presentation must use the same muzzle.
use super::super::{Battle, turret};
use super::guidance;
use super::tilt::{self, Attitude};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GunMount {
    pub flh: [i16; 3],
    pub pivot: i16,
    /// A passenger points its weapon at the target from a fixed hull port.
    pub hull_fixed: bool,
    pub building: bool,
    /// A voxel mount must finish rotating before it can fire.
    pub voxel: bool,
    pub turret_xy: [i16; 2],
}

impl GunMount {
    /// Fixed screen offset from the building's aiming centre, in map axes.
    pub(in crate::battle) fn aim_offset(self) -> [i32; 2] {
        let [sx, sy] = self.turret_xy.map(i32::from);
        [(2 * sy + sx) * 128 / 30, (2 * sy - sx) * 128 / 30]
    }

    fn facing(angle: u16) -> i32 {
        (32 - (i32::from(angle) + 180) / 360).rem_euclid(32)
    }

    /// Signed half-step lookup rounds odd negative angles toward zero.
    fn rotation(delta: i32) -> (i64, i64) {
        let phase = -256 * delta + 2 * i32::from(delta > 0);
        super::guidance::phase_wave(phase.rem_euclid(8192) as usize)
    }

    /// The vehicle art has separate quantized body and relative turret
    /// rotations. Preserve their signed deltas until after phase rounding.
    fn vehicle_offset(self, yaw: u16, hull: u16) -> [i32; 3] {
        use super::guidance::SCALE;
        let yaw = if self.hull_fixed { hull } else { yaw };
        let body = Self::facing(hull);
        let (ts, tc) = Self::rotation(Self::facing(yaw) - body);
        let (bs, bc) = Self::rotation(body - 8);
        // Compose the two Q24 transforms before truncating the socket.
        // Combining angles instead loses the precision of each rotation.
        let s = (bs * tc + bc * ts) / SCALE;
        let c = (bc * tc - bs * ts) / SCALE;
        let [f, l, h] = self.flh.map(i64::from);
        let pivot = i64::from(self.pivot);
        [
            ((f * c - l * s + pivot * bc) / SCALE) as i32,
            ((-f * s - l * c - pivot * bs) / SCALE) as i32,
            h as i32,
        ]
    }

    /// The flight frame uses the visible heading. The socket also turns
    /// relative to the course, before bank and pitch are applied.
    pub(super) fn airborne_offset(
        self,
        yaw: u16,
        pose: super::super::airfield::LaunchAttitude,
    ) -> [i32; 3] {
        use super::guidance::SCALE;
        let course = Self::facing(pose.course);
        let mount = if self.hull_fixed {
            course
        } else {
            Self::facing(yaw)
        };
        let (s, c) = Self::rotation(mount - course);
        let [forward, left, height] = self.flh.map(i64::from);
        let f = forward * c - left * s + i64::from(self.pivot) * SCALE;
        let l = forward * s + left * c;
        let h = height * SCALE;
        let rotate_plane = |x: i64, y: i64, angle: i32| {
            if angle == 0 {
                return (x, y);
            }
            let phase = (i64::from(angle) * 8192 / 360_000).rem_euclid(8192);
            tilt::turn(x, y, guidance::phase_wave(phase as usize))
        };
        let (l, h) = rotate_plane(l, h, pose.roll);
        let (f, h) = rotate_plane(f, h, pose.pitch);
        let (s, c) = Self::rotation(mount - 8);
        let project = |x: i64, y: i64| {
            ((i128::from(x) * i128::from(c) + i128::from(y) * i128::from(s))
                / i128::from(SCALE).pow(2)) as i32
        };
        [project(f, -l), -project(l, f), (h / SCALE) as i32]
    }

    /// The socket of a body that is not level. The mount turns on the hull,
    /// the suspension pitches the hull, and the slope tilts all of them
    /// after the heading. Only the finished point is truncated.
    pub(super) fn tilted_offset(self, yaw: u16, hull: u16, body: Attitude) -> [i32; 3] {
        use super::guidance::SCALE;
        let hull = Self::facing(hull);
        let mount = if self.hull_fixed {
            hull
        } else {
            Self::facing(yaw)
        };
        let [forward, left, height] = self.flh.map(|v| i64::from(v) * SCALE);
        let (x, y) = tilt::turn(forward, left, Self::rotation(mount - hull));
        let [x, y, z] = body.rock([x + i64::from(self.pivot) * SCALE, y, height]);
        let (x, y) = tilt::turn(x, y, Self::rotation(hull - 8));
        let [x, y, z] = body.lean([x, y, z]);
        [x, -y, z].map(|v| (v / SCALE) as i32)
    }

    /// Map axes (x, y, height), relative to the cell centre.
    pub fn offset(self, yaw: u16, hull: u16) -> [i32; 3] {
        let yaw = if self.hull_fixed { hull } else { yaw };
        let [f, l, h] = self.flh;
        let (mut x, mut y) = if self.building && self.voxel {
            // A fixed mount has a single world rotation and no chassis.
            let (s, c) = Self::rotation(Self::facing(yaw) - 8);
            let (f, l) = (i64::from(f), i64::from(l));
            let scale = super::guidance::SCALE;
            (
                ((f * c - l * s) / scale) as i32,
                ((-f * s - l * c) / scale) as i32,
            )
        } else {
            rotate(f, l, yaw)
        };
        if self.pivot != 0 {
            let (px, py) = rotate(self.pivot, 0, hull);
            x += px;
            y += py;
        }
        if self.building {
            // The building anchor is a cell corner. TurretAnimX/Y are pixels
            // in a 60 x 30 isometric tile; neither rotates with the turret.
            let [tx, ty] = self.aim_offset();
            x += tx - 128;
            y += ty - 128;
        }
        [x, y, i32::from(h)]
    }
}

fn rotate(forward: i16, left: i16, yaw: u16) -> (i32, i32) {
    // Sockets rotate with the displayed 32-way mount. Preserve the full
    // logical heading on the vehicle so sub-frame turns continue to accrue.
    let dir = (usize::from(yaw) + 180) / 360 % 32;
    let (sin, cos) = turret::socket_direction(dir);
    let f = i64::from(forward);
    let l = i64::from(left);
    (
        ((-f * sin - l * cos) / 1_000_000_000_000) as i32,
        ((-f * cos + l * sin) / 1_000_000_000_000) as i32,
    )
}

/// Deck crossings, intercepts and foundation hits require physical samples.
#[derive(Clone, Copy)]
pub(super) struct Shell {
    pub position: [i32; 3],
    pub step: [i32; 4],
    pub lead: Option<super::lead::Travel>,
}

impl Shell {
    pub(super) fn cross_deck(
        &mut self,
        grid: Option<&crate::map::terrain::Grid>,
    ) -> Option<super::ImpactCollision> {
        let before = self.position;
        self.step[2] = self.step[2].saturating_sub(self.step[3]);
        if let Some(terminal) = self.lead.and_then(|travel| travel.vertical_speed) {
            self.step[2] = self.step[2].max(-i32::from(terminal.get()));
        }
        for (p, v) in self.position.iter_mut().zip(self.step) {
            *p = p.saturating_add(v);
        }
        // World coordinates truncate after the addition. Below zero this
        // differs by one from adding a velocity rounded down at launch.
        if self.position[2] < 0 && self.lead.is_some_and(|p| p.fractional_z) {
            self.position[2] += 1;
        }
        let grid = grid?;
        let cell = |p: [i32; 3]| ((p[0] + 128).div_euclid(256), (p[1] + 128).div_euclid(256));
        let (x, y) = cell(self.position);
        let surface = grid.get(x, y)?;
        if !surface.is_high_bridge() {
            let (px, py) = cell(before);
            if !grid.get(px, py).is_some_and(|c| c.is_high_bridge()) {
                return None;
            }
        }
        let deck = surface.surface_z(
            false,
            self.position[0] - x * 256,
            self.position[1] - y * 256,
        ) + 4 * 104;
        if before[2] >= deck && self.position[2] < deck {
            self.position[2] = deck;
            Some(super::ImpactCollision::OnBridge)
        } else if before[2] < deck && self.position[2] >= deck {
            self.position[2] = deck - 20;
            Some(super::ImpactCollision::UnderBridge)
        } else {
            None
        }
    }
}

impl Battle {
    /// `None` while the body is level, and for everything that does not
    /// roll on its slope: infantry, buildings, hovercraft and aircraft.
    fn tilted_mount(&self, i: usize, mount: GunMount, yaw: u16, hull: u16) -> Option<[i32; 3]> {
        let body = Attitude::new(self.vehicle_surfaces_at(i), self.vehicle_pitch_mrad_at(i));
        (!body.is_level()).then(|| mount.tilted_offset(yaw, hull, body))
    }

    /// Socket of unit `i` relative to its body, in map axes. Rounds, scatter,
    /// beams and muzzle flashes all start here.
    pub(super) fn mount_offset(&self, i: usize, mount: GunMount, yaw: u16, hull: u16) -> [i32; 3] {
        self.tilted_mount(i, mount, yaw, hull)
            .unwrap_or_else(|| mount.offset(yaw, hull))
    }

    pub(super) fn body_tilted(&self, i: usize) -> bool {
        !Attitude::new(self.vehicle_surfaces_at(i), self.vehicle_pitch_mrad_at(i)).is_level()
    }

    pub(super) fn shell_origin(&self, ai: usize, mount: GunMount, yaw: u16, hull: u16) -> [i32; 3] {
        let base = self.missile_target(Some(ai), 0, 0);
        let offset = self.tilted_mount(ai, mount, yaw, hull).unwrap_or_else(|| {
            if self.is_ground_drive(ai) && self.agents[ai].turret.is_some() {
                mount.vehicle_offset(yaw, hull)
            } else {
                mount.offset(yaw, hull)
            }
        });
        core::array::from_fn(|n| base[n].saturating_add(offset[n]))
    }

    pub(super) fn launch_arc(
        &self,
        ai: usize,
        ti: Option<usize>,
        aim: (i32, i32),
        mount: GunMount,
        bearings: (u16, u16),
        gravity: u16,
    ) -> (u16, [i32; 4]) {
        let [ox, oy, oz] = self.shell_origin(ai, mount, bearings.0, bearings.1);
        let height = |ui: usize, x: i32, y: i32| {
            let deck = self.unit_on_bridge(self.units[ui].id);
            let z = self
                .terrain_grid()
                .and_then(|g| g.get(x, y))
                .map_or(0, |cell| cell.surface_z(deck, 0, 0));
            i64::from(z) + i64::from(self.agents[ui].motion.air_height)
        };
        let dx = i64::from(aim.0) * 256 - i64::from(ox);
        let dy = i64::from(aim.1) * 256 - i64::from(oy);
        let dz = ti.map_or_else(
            || i64::from(self.missile_target(None, aim.0, aim.1)[2]),
            |ti| height(ti, aim.0, aim.1),
        ) - i64::from(oz);
        solve(dx, dy, dz, i64::from(gravity))
    }
}

// The range calculation keeps 13 significant fractional bits before the
// square root. A nominally integral range can land just below a speed boundary.
fn range(n: u64) -> i64 {
    crate::battle::range_square(n).isqrt() as i64
}

// Both roots use a 14-significant-bit operand. Keep the intervening
// fractional velocity in Q24 instead of rounding it to a whole lepton.
const ONE: u128 = 1 << 24;

fn round_mantissa(value: u128) -> u128 {
    let shift = (u128::BITS - value.leading_zeros()).saturating_sub(24);
    if shift == 0 {
        return value;
    }
    let half = 1u128 << (shift - 1);
    let ties = (value >> shift) & 1;
    ((value + half - 1 + ties) >> shift) << shift
}

fn root_q24(value: u128) -> u128 {
    let value = round_mantissa(value);
    let bits = u128::BITS - value.leading_zeros();
    let drop = bits.saturating_sub(14);
    // Shift in pairs for the square root. Only discarded bits may be
    // removed here, even at the longest range of an artillery piece.
    let pairs = bits.saturating_sub(104).next_multiple_of(2);
    let square = (value >> drop) << (drop - pairs + 24);
    round_mantissa(square.isqrt() << (pairs / 2))
}

/// Invert the quarter wave on the same 2048 cosine bins used at launch.
/// The angle is first truncated to a bearing (65534 units per turn), then
/// converted to half phases and rounded. In phase units the threshold for
/// sample i is (8i - 4.5) * 8192 / 65534. Interpolate the adjacent cosines
/// at that boundary so a half phase isn't rounded twice.
fn elevation(bin: i64) -> usize {
    let mut low = 0_usize;
    let mut high = 2048;
    while low < high {
        let mid = (low + high).div_ceil(2);
        let left = 18_432 - mid as i64;
        let right = 32_767 - left;
        let at_boundary =
            guidance::phase_wave(mid - 1).1 * left + guidance::phase_wave(mid).1 * right;
        if at_boundary > bin * (guidance::SCALE / 2048) * 32_767 {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

fn pitch(d: i64, dz: i64, g: i64, speed: i64) -> (i64, i64) {
    let v2 = i128::from(speed).pow(2);
    let g = i128::from(g);
    let z = i128::from(dz);
    let d2 = i128::from(d).pow(2);
    let discriminant = v2 * (v2 - 2 * g * z) - g * g * d2;
    if dz > 0 || discriminant <= 0 {
        // Use a 45-degree launch without adding energy to reach the target.
        return guidance::phase_wave(1024);
    }
    // Horizontal speed squared for the low arc. The velocity, not the
    // already rounded elevation, decides whether the barrel points down.
    let numerator = (v2 - g * z) as u128 * ONE + root_q24(discriminant as u128 * ONE);
    let denominator = (2 * (d2 + z * z)) as u128;
    let horizontal = root_q24(numerator * d2 as u128 / denominator);
    let bin = (horizontal * 2048 / (speed as u128 * ONE)) as i64;
    let (sin, cos) = guidance::phase_wave(elevation(bin));
    (if g * d2 + 2 * v2 * z < 0 { -sin } else { sin }, cos)
}

pub(super) fn solve(dx: i64, dy: i64, dz: i64, g: i64) -> (u16, [i32; 4]) {
    let (ticks, step, _) = solve_sampled(dx, dy, dz, g);
    (ticks, step)
}

pub(super) fn solve_sampled(dx: i64, dy: i64, dz: i64, g: i64) -> (u16, [i32; 4], bool) {
    let d = range((dx * dx + dy * dy) as u64);
    trajectory(dx, dy, dz, g, d, muzzle_speed(d, g))
}

pub(super) fn muzzle_speed(distance: i64, gravity: i64) -> i64 {
    scaled_muzzle_speed(distance, gravity, false)
}

pub(super) fn scaled_muzzle_speed(distance: i64, gravity: i64, floater: bool) -> i64 {
    let factor = if floater { 3 } else { 6 };
    (factor * distance * gravity / 5).isqrt()
}

pub(super) fn trajectory(
    dx: i64,
    dy: i64,
    dz: i64,
    g: i64,
    d: i64,
    speed: i64,
) -> (u16, [i32; 4], bool) {
    if d == 0 || g == 0 || speed == 0 {
        return (0, [0; 4], false);
    }
    let (up, across) = pitch(d, dz, g, speed);
    let (north, east) = guidance::wave(guidance::bearing(-dy, dx));
    let scale = i128::from(guidance::SCALE);
    let horizontal = i128::from(speed) * i128::from(across);
    let vx = (horizontal * i128::from(east)).div_euclid(scale * scale);
    let vy = (-horizontal * i128::from(north)).div_euclid(scale * scale);
    let vertical = i128::from(speed) * i128::from(up);
    let vz = vertical.div_euclid(scale);
    let step = [vx as i32, vy as i32, vz as i32, g as i32];
    // Integration precedes the first paint. Test the shell against the target
    // in all three dimensions, including its height above terrain.
    let vx = vx as i64;
    let vy = vy as i64;
    let vz = vz as i64;
    let crossed = |n: i64| {
        let x = dx - vx * n;
        let y = dy - vy * n;
        let z = dz - vz * n + g * n * (n + 1) / 2;
        x * dx + y * dy <= 0
            || (dz <= 0 && z >= 0 && g * n >= vz)
            || (dz > 0 && x * x + y * y <= 128 * 128)
            || (x.abs() <= 128
                && y.abs() <= 128
                && z.abs() <= 128
                && x * x + y * y + z * z <= 128 * 128)
    };
    let mut lo = 1;
    let mut hi = 1;
    while hi < 65_536 && !crossed(hi) {
        lo = hi + 1;
        hi *= 2;
    }
    while lo < hi {
        let n = (lo + hi) / 2;
        if crossed(n) {
            hi = n;
        } else {
            lo = n + 1;
        }
    }
    ((lo - 1) as u16, step, vertical % scale != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turret_socket_composes_body_and_relative_rotation_before_truncation() {
        let gun = GunMount {
            flh: [150, 0, 100],
            ..Default::default()
        };
        assert_eq!(gun.vehicle_offset(270 * 32, 270 * 32), [150, 0, 100]);
        assert_eq!(gun.vehicle_offset(270 * 32, 90 * 32), [149, 0, 100]);
        assert_eq!(gun.vehicle_offset(180 * 32, 135 * 32), [0, 149, 100]);
        assert_eq!(gun.vehicle_offset(90 * 32, 270 * 32), [-149, 0, 100]);
        for (frame, x, y) in [(10, 138, 57), (12, 106, 105), (3, 83, -124), (14, 57, 138)] {
            assert_eq!(
                gun.vehicle_offset((32 - frame) * 360, 270 * 32),
                [x, y, 100]
            );
        }
        for body in 0..32 {
            let yaw = ((32 - body) % 32) * 360;
            let north = if matches!(body, 0 | 8) { -150 } else { -149 };
            assert_eq!(gun.vehicle_offset(0, yaw), [0, north, 100]);
            let east = if body == 8 { 150 } else { 149 };
            assert_eq!(gun.vehicle_offset(270 * 32, yaw), [east, 0, 100]);
        }
    }

    #[test]
    fn shell_retains_its_horizontal_step_at_deck_contact() {
        use crate::map::terrain::{BridgeDeck, Grid, LandKind};
        let mut g = Grid::default();
        g.resize(2, 1);
        g.cells_mut()[1].z = 2;
        assert!(g.set_bridge(1, 0, BridgeDeck::High, 4, Some(LandKind::Road)));
        let mut shell = Shell {
            lead: None,
            position: [121, 0, 654],
            step: [74, 0, -34, 6],
        };
        assert_eq!(
            shell.cross_deck(Some(&g)),
            Some(crate::combat::ImpactCollision::OnBridge)
        );
        assert_eq!(shell.position, [195, 0, 624]);
        assert_eq!(super::super::scatter::damage(600, 61, 76, 500, 1000), 359);
        let mut below = Shell {
            lead: None,
            position: [121, 0, 600],
            step: [74, 0, 34, 6],
        };
        assert_eq!(
            below.cross_deck(Some(&g)),
            Some(crate::combat::ImpactCollision::UnderBridge)
        );
        assert_eq!(below.position, [195, 0, 604]);
    }

    #[test]
    fn firing_socket_uses_world_axes_and_pixel_pivot() {
        let gun = GunMount {
            flh: [90, 50, 100],
            building: true,
            ..Default::default()
        };
        assert_eq!(gun.offset(270 * 32, 0), [-38, -178, 100]);
        let mounted = GunMount { voxel: true, ..gun };
        assert_eq!(mounted.offset(270 * 32, 0), [-38, -178, 100]);
        assert_eq!(mounted.offset(270 * 32 - 360, 0), [-31, -159, 100]);
        assert_eq!(mounted.offset(180 * 32, 0), [-78, -39, 100]);
        let gun = GunMount {
            flh: [250, 0, 230],
            building: true,
            turret_xy: [3, 28],
            ..Default::default()
        };
        assert_eq!(gun.offset(270 * 32 + 360, 0), [368, 50, 230]);
    }
    #[test]
    fn launch_pitch_is_quantized_before_each_velocity_component() {
        for (range, height, speed, phase) in [
            (733, -100, 76, 349),
            (361, -100, 50, 220),
            (874, -100, 79, 452),
            (378, -143, 52, 58),
            (874, -310, 79, 91),
            (1183, 216, 92, 1024),
        ] {
            assert_eq!(pitch(range, height, 6, speed), guidance::phase_wave(phase));
        }
        let (_, step, fractional) = trajectory(-314, -663, -100, 6, 733, 76);
        assert_eq!(step, [-32, -67, 20, 6]);
        assert!(fractional);
    }

    #[test]
    fn shell_displacement_and_contact_are_measured_from_the_muzzle() {
        for (d, t, step) in [
            (362, 4, [49, 0, 8, 6]),
            (618, 7, [63, 0, 19, 6]),
            (874, 10, [74, 0, 26, 6]),
        ] {
            assert_eq!(solve(d, 0, -100, 6), (t, step));
        }
        assert_eq!(solve(1424, -50, -230, 6), (13, [96, -3, 28, 6]));
        assert_eq!(solve(106, 0, -100, 6).0, 0);
    }
}
