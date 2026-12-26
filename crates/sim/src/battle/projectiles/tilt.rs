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
mod tests {
    use alloc::{vec, vec::Vec};

    use super::super::{Ballistics, GunMount};
    use super::*;
    use crate::battle::{
        Battle, KIND_TANK, LocomotorKind, SIDE_ENEMY, SIDE_PLAYER, SyncStamp, TARGETS_GROUND, Unit,
        UnitSpec,
    };
    use crate::map::terrain::{Grid, LandKind};

    const LAUNCHER: GunMount = mount([64, 48, 180], 0);
    const HALF_TRACK: GunMount = mount([65, 0, 220], -80);
    const TWIN_GUN: GunMount = mount([160, 30, 150], 0);

    const fn mount(flh: [i16; 3], pivot: i16) -> GunMount {
        GunMount {
            flh,
            pivot,
            hull_fixed: false,
            building: false,
            voxel: false,
            turret_xy: [0; 2],
        }
    }

    fn mirrored(mut mount: GunMount) -> GunMount {
        mount.flh[1] = -mount.flh[1];
        mount
    }

    /// Clockwise 32-step heading, north at zero, to the simulation's angle.
    fn yaw(step: u16) -> u16 {
        (32 - step) % 32 * 360
    }

    /// Checksum in visit order: the coordinates of a whole table in one value.
    fn checksum(points: impl Iterator<Item = [i32; 3]>) -> u64 {
        let mut sum = SyncStamp::new(14_695_981_039_346_656_037);
        points.flatten().for_each(|v| sum.word(v as u32));
        sum.finish()
    }

    #[test]
    fn sockets_match_the_recorded_table_for_every_heading_on_every_ramp() {
        // Coordinates recorded from the reference client: both rounds of a
        // pair, 17 tile types, 32 hull headings by 32 turret headings.
        for (gun, expected) in [
            (LAUNCHER, 14_505_002_819_878_921_898),
            (HALF_TRACK, 9_670_381_302_723_749_753),
            (TWIN_GUN, 434_195_423_990_970_588),
        ] {
            let table = [gun, mirrored(gun)].into_iter().flat_map(|gun| {
                (0..17u8).flat_map(move |ramp| {
                    let body = Attitude::new([ramp; 4], 0);
                    (0..32).flat_map(move |hull| {
                        (0..32).map(move |turret| gun.tilted_offset(yaw(turret), yaw(hull), body))
                    })
                })
            });
            assert_eq!(checksum(table), expected, "{gun:?}");
        }
    }

    #[test]
    fn sockets_match_the_recorded_table_while_the_body_settles() {
        // Every pair of tile types on each of the three steps after the
        // change, 32 hull headings by 8 relative turret headings.
        for (gun, expected) in [
            (LAUNCHER, 13_956_661_485_236_774_547),
            (TWIN_GUN, 8_851_198_674_330_863_714),
        ] {
            let table = (0..17u8).flat_map(|to| {
                (0..17u8).flat_map(move |from| {
                    (0..3).flat_map(move |elapsed| {
                        let body = Attitude::new(
                            core::array::from_fn(|i| if i <= elapsed { to } else { from }),
                            0,
                        );
                        (0..32).flat_map(move |hull| {
                            (0..8).map(move |turret| {
                                gun.tilted_offset(yaw((hull + 4 * turret) % 32), yaw(hull), body)
                            })
                        })
                    })
                })
            });
            assert_eq!(checksum(table), expected, "{gun:?}");
        }
    }

    #[test]
    fn the_socket_leans_with_each_ramp_and_moves_over_three_steps() {
        let east = yaw(8);
        let at =
            |gun: GunMount, surfaces| gun.tilted_offset(east, east, Attitude::new(surfaces, 0));
        // Rising west, north, east and south: right tube, then left tube.
        for (ramp, right, left) in [
            (1, [-32, -48, 188], [-32, 47, 188]),
            (2, [63, -130, 133], [64, -46, 180]),
            (3, [143, -48, 125], [143, 47, 125]),
            (4, [64, 46, 180], [64, 129, 133]),
        ] {
            assert_eq!(at(LAUNCHER, [ramp; 4]), right);
            assert_eq!(at(mirrored(LAUNCHER), [ramp; 4]), left);
        }
        let turns = [[1, 0, 0, 0], [1, 1, 0, 0], [1, 1, 1, 0], [1; 4]].map(|s| at(HALF_TRACK, s));
        assert_eq!(
            turns,
            [[-15, 0, 220], [-52, 0, 214], [-87, 0, 202], [-120, 0, 184]]
        );
    }

    #[test]
    fn level_bodies_are_recognized_and_any_tile_type_restarts_the_change() {
        for ramp in [0, 17, 18, 19, 20] {
            assert!(Attitude::new([ramp; 4], 0).is_level());
            assert!(Attitude::new([ramp, 0, 0, 0], 4).is_level());
        }
        assert!(!Attitude::new([0, 1, 1, 1], 0).is_level());
        assert!(!Attitude::new([0; 4], -5).is_level());
        assert_eq!(slope_change([3; 4]), (3, None));
        assert_eq!(slope_change([3, 3, 0, 0]), (3, Some((0, 1))));
        // The other half of a corner has the same plane.
        assert_eq!(slope_change([9, 9, 9, 5]), (5, Some((5, 2))));
        assert_eq!(slope_change([9, 5, 1, 1]), (5, Some((5, 0))));
    }

    #[test]
    fn suspension_pitch_turns_the_socket_about_the_hull() {
        // Bow up by 275 mrad, facing east: a forward gun rises and moves back.
        let up = Attitude::new([0; 4], -275);
        assert_eq!(TWIN_GUN.tilted_offset(yaw(8), yaw(8), up), [113, -30, 187]);
        // The same pitch drops a gun that points over the stern.
        assert_eq!(TWIN_GUN.tilted_offset(yaw(24), yaw(8), up), [-194, 30, 101]);
    }

    fn on_ramp(ramp: u8, kind: LocomotorKind, weapon: Ballistics) -> Battle {
        let unit = |id, x, side| Unit {
            id,
            x,
            y: 1,
            kind: KIND_TANK,
            side,
            hp: 1000,
        };
        let mut battle = Battle::new(
            8,
            3,
            vec![unit(1, 1, SIDE_PLAYER), unit(2, 5, SIDE_ENEMY)],
            vec![false; 24],
        );
        let mut terrain = Grid::default();
        terrain.resize(8, 3);
        for cell in (0..8).flat_map(|x| (0..3).map(move |y| (x, y))) {
            let cell = terrain.get_mut(cell.0, cell.1).unwrap();
            cell.land = LandKind::from_terrain_byte(13);
            cell.terrain = 13;
            cell.ramp = ramp;
        }
        assert!(battle.bind_terrain(terrain));
        let armed = UnitSpec {
            max_hp: 1000,
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 1,
            rof: 40,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        for (id, spec) in [
            (1, armed),
            (
                2,
                UnitSpec {
                    targets: 0,
                    damage: 0,
                    ..armed
                },
            ),
        ] {
            assert!(battle.configure_locomotor(id, kind));
            assert!(battle.configure_motion(id, 65));
            assert!(battle.configure(id, spec));
            assert!(battle.configure_body_turn(id, 225));
            assert!(battle.seed_body_yaw(id, 64));
        }
        assert!(battle.configure_turret(1, 225, [false; 2], [false; 2]));
        assert!(battle.configure_ballistics(1, weapon, Ballistics::default()));
        battle.attack(&[1], 2);
        battle
    }

    /// Launch points of the first two rounds, relative to the body.
    fn launches(mut battle: Battle) -> Vec<[i32; 3]> {
        let mut points = Vec::new();
        for _ in 0..60 {
            battle.tick();
            let body = battle.surface_position_at(0).0;
            for shot in battle.shots().iter().filter(|shot| shot.from == 1) {
                let point = shot.effect.projectile_position.expect("launch point");
                points.push(core::array::from_fn(|i| point[i] - body[i]));
            }
        }
        points.truncate(2);
        points
    }

    fn weapons() -> [Ballistics; 3] {
        let pair = Ballistics {
            mount: LAUNCHER,
            burst: 2,
            burst_delays: [3; 7],
            edge_1000: 1000,
            ..Default::default()
        };
        [
            pair,
            Ballistics {
                style: 1,
                gravity: 6,
                speed_256: 100,
                ..pair
            },
            Ballistics {
                style: 2,
                turn: 20,
                speed_256: 100,
                acceleration_q8: 768,
                ..pair
            },
        ]
    }

    #[test]
    fn direct_ballistic_and_guided_rounds_leave_the_leaning_socket() {
        for weapon in weapons() {
            for (ramp, expected) in [
                (0, [[64, -48, 180], [64, 48, 180]]),
                (1, [[-32, -48, 188], [-32, 47, 188]]),
                (2, [[63, -130, 133], [64, -46, 180]]),
                (3, [[143, -48, 125], [143, 47, 125]]),
                (4, [[64, 46, 180], [64, 129, 133]]),
            ] {
                let battle = on_ramp(ramp, LocomotorKind::Drive, weapon);
                assert_eq!(
                    launches(battle),
                    expected,
                    "style {} ramp {ramp}",
                    weapon.style
                );
            }
            // A hovercraft keeps its level attitude above the same ramp.
            let hover = on_ramp(3, LocomotorKind::Hover, weapon);
            assert_eq!(
                launches(hover),
                [[64, -48, 180], [64, 48, 180]],
                "style {}",
                weapon.style
            );
        }
    }

    #[test]
    fn an_instant_round_reports_its_muzzle_when_the_body_leans_or_sparks_need_it() {
        let single = Ballistics {
            mount: TWIN_GUN,
            edge_1000: 1000,
            ..Default::default()
        };
        let stream = Ballistics {
            particle_stream: true,
            ..single
        };
        for (weapon, ramp, expected) in [
            (single, 0, None),
            (single, 3, Some([212, -30, 52])),
            (stream, 0, Some([160, -30, 150])),
            (stream, 3, Some([212, -30, 52])),
        ] {
            let mut battle = on_ramp(ramp, LocomotorKind::Drive, weapon);
            let shot = (0..60).find_map(|_| {
                battle.tick();
                battle.shots().first().copied()
            });
            let body = battle.surface_position_at(0).0;
            let point = shot.unwrap().effect.projectile_position;
            let offset = point.map(|point| core::array::from_fn(|i| point[i] - body[i]));
            assert_eq!(offset, expected, "ramp {ramp}");
        }
    }

    #[test]
    fn the_diagnostic_stamp_covers_the_attitude_and_the_save_stamp_does_not() {
        let battle = |ramps| {
            let mut battle = on_ramp(3, LocomotorKind::Drive, Ballistics::default());
            battle.agents[0].motion.ramp_history = ramps;
            (battle.save_stamp(), battle.sync_stamp())
        };
        let settled = battle(None);
        assert_eq!(battle(Some([0; 3])), settled);
        let climbing = battle(Some([3, 0, 0]));
        assert_eq!(climbing.0, settled.0);
        assert_ne!(climbing.1, settled.1);
        assert_ne!(climbing.1, battle(Some([3, 3, 0])).1);
    }
}
