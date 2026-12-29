//! Radial scatter is sampled once per round, before any splash victims are visited.

use super::{Ballistics, Battle, InstantAim, WAVE_SCALE, guidance, mul_millipercent};

const ANGLE_MAX: u32 = i32::MAX as u32 - 1;

/// The draw is a fraction of a turn measured counterclockwise from east.
/// Convert to the signed north bearing used by projectile flight, truncating
/// only after subtracting the quarter turn.
fn bearing(draw: u32) -> i16 {
    let span = i64::from(ANGLE_MAX);
    ((span - 4 * i64::from(draw)) * 65_534 / (4 * span)) as i16
}

impl Battle {
    pub(super) fn flak_aim(
        &mut self,
        ai: usize,
        ti: Option<usize>,
        cell: (i32, i32),
        rules: Ballistics,
        bearings: (u16, u16),
        limit: u32,
    ) -> Option<[i32; 3]> {
        if (limit == 0 && rules.instant == InstantAim::Direct)
            || rules.style == 2
            || rules.launch_ticks != 0
            || rules.laser_id != 0
        {
            return None;
        }
        let target = self.missile_target(ti, cell.0, cell.1);
        let mut point = target;
        if limit != 0 {
            let weapon = match ti {
                Some(ti) => self.select_base_weapon(ai, ti)?.1,
                None => self.ground_weapon(ai, cell.0, cell.1)?.1,
            };
            let range = u32::try_from(weapon.range_256).ok().filter(|&r| r != 0)?;
            let base = self.missile_target(Some(ai), 0, 0);
            let offset = self.mount_offset(ai, rules.mount, bearings.0, bearings.1);
            let origin = core::array::from_fn(|i| base[i].saturating_add(offset[i]));
            let draws = &mut self.scenario_rng;
            let radial = draws.range(0..=limit);
            let angle = bearing(draws.range(0..=ANGLE_MAX));
            point = displace(origin, target, range, radial, angle);
        }
        if rules.instant != InstantAim::Direct {
            // An invisible round starts at its sampled destination with zero
            // velocity. Its range fuse sees the step from that point, while
            // the target fuse measures distance to the original victim.
            let drop = i32::from(rules.gravity);
            point[2] = point[2].saturating_sub(drop);
            if rules.instant != InstantAim::Inaccurate {
                let radius = if ti.is_some_and(|i| self.air_target(i)) {
                    128
                } else {
                    42
                };
                if (rules.instant == InstantAim::ArmedProximity && drop < 64)
                    || distance(point, target) < radius
                {
                    return Some(target);
                }
            }
        }
        let x = point[0].saturating_add(128).div_euclid(256);
        let y = point[1].saturating_add(128).div_euclid(256);
        self.cell_index(x, y)?;
        if rules.instant != InstantAim::Direct {
            let floor = self.missile_target(None, x, y)[2];
            point[2] = point[2].max(floor);
        }
        Some(point)
    }
}

pub(super) fn distance(a: [i32; 3], b: [i32; 3]) -> u32 {
    let square = a.into_iter().zip(b).fold(0u64, |sum, (x, y)| {
        sum.saturating_add(u64::from(x.abs_diff(y)).pow(2))
    });
    square.isqrt() as u32
}

fn displace(
    origin: [i32; 3],
    [x, y, z]: [i32; 3],
    range: u32,
    radial: u32,
    angle: i16,
) -> [i32; 3] {
    let travel = distance(origin, [x, y, z]);
    let radius = u64::from(radial) * u64::from(travel) / u64::from(range);
    let radius = radius.min(i32::MAX as u64) as i64;
    let (sin, cos) = guidance::wave(angle);
    let project = |component: i64| (component * radius).div_euclid(WAVE_SCALE) as i32;
    [
        x.saturating_add(project(cos)),
        y.saturating_add(project(-sin)),
        z,
    ]
}

/// Truncate the radial falloff before multiplying by the victim's armour factor.
pub(super) fn damage(base: i32, dist: u32, spread: u16, edge: u16, verse: i32) -> i32 {
    mul_millipercent(falloff(base, dist, spread, edge), verse)
}

pub(super) fn falloff(base: i32, dist: u32, spread: u16, edge: u16) -> i32 {
    if spread == 0 || dist == 0 {
        return base;
    }
    let span = u32::from(spread);
    if dist > span {
        return 0;
    }
    let scale = i64::from(span - dist) * 1000 + i64::from(dist) * i64::from(edge);
    let reduced = i64::from(base) * scale / (i64::from(span) * 1000);
    reduced.clamp(0, i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scatter_uses_slant_range_and_preserves_height() {
        let target = [768, 0, 1024];
        assert_eq!(
            displace([0; 3], target, 2560, 128, bearing(ANGLE_MAX / 4)),
            [768, -64, 1024]
        );
        assert_eq!(
            displace([0; 3], target, 1280, 128, bearing(ANGLE_MAX / 2)),
            [640, 0, 1024]
        );
        assert_eq!(displace([0; 3], target, 1280, 0, 8192), target);
    }

    #[test]
    fn scatter_direction_uses_the_full_range_and_preserves_the_next_draw() {
        let mut draws = crate::time::scenario::ScenarioRng::new(3);
        for _ in 0..590 {
            draws.next_u32();
        }
        let radial = draws.range(0..=512);
        let angle = bearing(draws.range(0..=ANGLE_MAX));
        assert_eq!(radial, 162);
        let origin = [13_200, 17_450, 393];
        let target = [14_528, 17_728, 708];
        assert_eq!(
            displace(origin, target, 12 * 256, radial, angle),
            [14_502, 17_659, 708],
        );
        assert_eq!(draws.next_u32(), 926_851_662);
    }

    #[test]
    fn scatter_falloff_rounds_before_armor() {
        let hit = |d| damage(40, d, 256, 100, 1500);
        assert_eq!(
            [hit(0), hit(5), hit(60), hit(256), hit(257)],
            [60, 58, 46, 6, 0]
        );
        assert_eq!(distance([0; 3], [36, 48, 0]), 60);
    }
}
