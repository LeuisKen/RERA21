//! Physical range for ground weapons. The grid identifies possible contacts,
//! including a moving unit that has reserved the next cell on its route.
use super::super::{Ballistics, Battle, KIND_BASE, LEVEL_HEIGHT, range_square};

/// Direct and arcing bonuses in leptons, indexed by whole downhill levels.
/// Tile and deck elevations are independent bytes. Bind fractional INI
/// settings once so all live range comparisons stay in integer arithmetic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElevationModel(alloc::vec::Vec<[i32; 2]>);

impl ElevationModel {
    /// Resolve the bonus in whole cells once per height difference.
    pub fn from_increments(increment: u32, cells_for_steps: impl Fn(u32) -> u32) -> Self {
        if increment == 0 {
            return Self::default();
        }
        let entries = (0..=2 * u32::from(u8::MAX))
            .map(|drop| {
                let cells = cells_for_steps(drop / increment);
                let arc = cells.saturating_mul(256).min(i32::MAX as u32);
                let direct =
                    (u64::from(arc).pow(2) + u64::from(drop * LEVEL_HEIGHT).pow(2)).isqrt();
                [direct.min(i32::MAX as u64) as i32, arc as i32]
            })
            .collect();
        Self(entries)
    }

    pub(super) fn bonus(&self, from: i32, to: i32, arcing: bool) -> i32 {
        if from <= to {
            return 0;
        }
        let level = LEVEL_HEIGHT as i32;
        let drop = from.div_euclid(level) - to.div_euclid(level);
        self.0
            .get(drop as usize)
            .map_or(0, |pair| pair[usize::from(arcing)])
    }
}

#[derive(Clone, Copy)]
pub(in crate::battle) struct VehicleReach {
    planar: u64,
    spatial: u64,
    allowance: u64,
    floor: [i32; 2],
}

impl VehicleReach {
    pub(super) fn planar_squared(self) -> u64 {
        self.planar
    }

    fn between(from: [i32; 3], target: [i32; 3], size: Option<(i32, i32)>) -> Self {
        let (mut dx, mut dy) = (
            i64::from(target[0]) - i64::from(from[0]),
            i64::from(target[1]) - i64::from(from[1]),
        );
        let mut allowance = 0;
        if let Some((w, h)) = size {
            dx += (i64::from(w) - 1) * 128;
            dy += (i64::from(h) - 1) * 128;
            allowance = (w as u64 + h as u64) * 64;
        }
        let dz = u64::from(from[2].abs_diff(target[2]));
        let xy = dx
            .unsigned_abs()
            .saturating_pow(2)
            .saturating_add(dy.unsigned_abs().saturating_pow(2));
        Self {
            planar: range_square(xy),
            spatial: range_square(xy.saturating_add(dz * dz)),
            allowance,
            floor: [from[2], target[2]],
        }
    }

    /// Whole distance truncates after the square root. Compare squares at
    /// the next integer boundary to avoid a root for every candidate.
    pub(in crate::battle) fn within_horizontal(self, limit: u64) -> bool {
        self.planar < (limit + 1).saturating_pow(2)
    }

    pub(in crate::battle) fn within_spatial(self, limit: u64) -> bool {
        self.spatial < (limit + 1).saturating_pow(2)
    }

    pub(in crate::battle) fn below_minimum(self, minimum: u32) -> bool {
        self.spatial < u64::from(minimum).pow(2)
    }

    pub(in crate::battle) fn allows_gun(
        self,
        range: i32,
        gun: &Ballistics,
        elevation: &ElevationModel,
    ) -> bool {
        let arc = gun.arcing_range();
        let extra = if gun.subject_to_elevation && range > 0 {
            elevation.bonus(self.floor[0], self.floor[1], arc)
        } else {
            0
        };
        self.allows(range.saturating_add(extra), gun.minimum_256, arc)
    }

    pub(in crate::battle) fn allows(self, range: i32, minimum: u32, arcing: bool) -> bool {
        if range == i32::MAX {
            return true;
        }
        if range <= 0 || self.below_minimum(minimum) {
            return false;
        }
        if arcing {
            self.within_horizontal(range as u64)
        } else {
            self.spatial < (range as u64 + self.allowance + 1).saturating_pow(2)
        }
    }
}

impl Battle {
    pub fn set_elevation_model(&mut self, model: &ElevationModel) {
        self.elevation.clone_from(model);
    }

    pub(in crate::battle) fn weapon_origin(&self, ai: usize, cell_rangefinding: bool) -> [i32; 3] {
        let mut origin = self.object_center_256(ai);
        if self.agents[ai].motion.air_height != 0
            && self.air_target(ai)
            && let Some(([x, y, _], _, _)) = self.airfield.previous_launch(self.units[ai].id)
        {
            origin[0] = x;
            origin[1] = y;
        }
        if cell_rangefinding {
            origin[0] = (origin[0] + 128).div_euclid(256) * 256;
            origin[1] = (origin[1] + 128).div_euclid(256) * 256;
            origin[2] = self.floor_at_offset(ai, (0, 0)).0;
        }
        origin
    }

    pub(in crate::battle) fn weapon_reach(
        &self,
        ai: usize,
        ti: usize,
        cell_rangefinding: bool,
    ) -> VehicleReach {
        if let Some(reach) = self.elevated_reach(ai, ti, cell_rangefinding) {
            return reach;
        }
        self.vehicle_reach_from(ai, ti, self.weapon_origin(ai, cell_rangefinding))
    }

    pub(in crate::battle) fn ground_weapon_reach_from(
        &self,
        mut origin: [i32; 3],
        target: [i32; 3],
        high: bool,
    ) -> VehicleReach {
        if high {
            origin[2] = target[2];
        }
        let mut reach = Self::cell_reach_from(origin, target);
        if self.cell_is_water(
            (target[0] + 128).div_euclid(256),
            (target[1] + 128).div_euclid(256),
        ) {
            reach.floor = [0; 2];
        }
        reach
    }

    pub(in crate::battle) fn cell_reach_from(origin: [i32; 3], target: [i32; 3]) -> VehicleReach {
        VehicleReach::between(origin, target, None)
    }

    /// Resolve a surface shooter's range to a body above the terrain.
    /// The slot controls the source point. Below the air threshold only
    /// the range test uses ground Z; the projectile still sees the body.
    pub(in crate::battle) fn elevated_reach(
        &self,
        ai: usize,
        ti: usize,
        cell_rangefinding: bool,
    ) -> Option<VehicleReach> {
        let altitude = self.agents[ti].motion.air_height;
        if altitude == 0
            || self.agents[ai].mobility == super::super::MOBILITY_FLY
            || self.agents[ai].motion.air_height != 0
        {
            return None;
        }
        let origin = self.weapon_origin(ai, cell_rangefinding);
        let mut target = self.fire_target_position(ai, ti);
        if !self.air_target(ti) {
            target[2] = target[2].saturating_sub(altitude.min(i32::MAX as u32 / 2) as i32);
        }
        let mut reach = VehicleReach::between(origin, target, None);
        if self.air_target(ti) {
            reach.floor = [0; 2];
        }
        Some(reach)
    }

    /// Cell-based weapons aim from the launcher's floor centre to the
    /// live target spot. The target can occupy a fractional infantry slot.
    pub(in crate::battle) fn cell_weapon_reach(&self, ai: usize, ti: usize) -> VehicleReach {
        let u = self.units[ai];
        let (z, _) = self.floor_at_offset(ai, (0, 0));
        self.vehicle_reach_from(ai, ti, [u.x * 256, u.y * 256, z])
    }

    pub(in crate::battle) fn vehicle_reach(&self, ai: usize, ti: usize) -> VehicleReach {
        self.vehicle_reach_from(ai, ti, self.surface_position_at(ai).0)
    }

    pub(in crate::battle) fn vehicle_reach_from(
        &self,
        ai: usize,
        ti: usize,
        origin: [i32; 3],
    ) -> VehicleReach {
        let t = self.units[ti];
        let size =
            (t.kind == KIND_BASE).then(|| self.footprint(t.id).map_or((1, 1), |f| (f.w, f.h)));
        VehicleReach::between(origin, self.fire_target_position(ai, ti), size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_and_direct_reach_share_the_minimum_but_use_different_maxima() {
        let deck = VehicleReach::between([0; 3], [768, 1024, 416], None);
        assert!(deck.allows(1280, 1300, true));
        assert!(!deck.allows(1280, 0, false));
        assert!(!deck.allows(1280, 1350, true));
        let level = VehicleReach::between([0; 3], [768, 1024, 0], None);
        assert!(level.allows(1280, 1280, false));
        assert!(!level.allows(1279, 0, true));
        assert!(level.allows(i32::MAX, u32::MAX, false));
    }

    #[test]
    fn spawned_rockets_use_foundation_reach_without_extending_shells_or_ignoring_minimum() {
        let plant = |dx| VehicleReach::between([0; 3], [dx, 0, 0], Some((2, 2)));
        let elevation = ElevationModel::default();
        let range = 18 * 256;
        let mut shot = Ballistics {
            style: 1,
            minimum_256: 5 * 256,
            ..Default::default()
        };
        assert!(!plant(range).allows_gun(range, &shot, &elevation));
        shot.rocket = Some(Default::default());
        assert!(plant(range).allows_gun(range, &shot, &elevation));
        assert!(!plant(range + 256).allows_gun(range, &shot, &elevation));
        assert!(!plant(4 * 256).allows_gun(range, &shot, &elevation));
        assert!(plant(5 * 256).allows_gun(range, &shot, &elevation));
    }

    #[test]
    fn building_centres_are_symmetric_and_only_direct_fire_gets_extra_reach() {
        let west = VehicleReach::between([0; 3], [1024, -384, 0], Some((4, 4)));
        let east = VehicleReach::between([2816, 0, 0], [1024, -384, 0], Some((4, 4)));
        for r in [west, east] {
            assert!(!r.allows(1280, 0, true));
            assert!(r.allows(1408, 0, true));
            assert!(r.allows(896, 0, false));
            assert!(!r.allows(895, 0, false));
        }
    }
}

#[test]
fn downhill_bonus_is_quantized_before_capping_and_never_applies_uphill() {
    let model = ElevationModel::from_increments(4, |steps| (steps * 3 / 2).min(2));
    let level = LEVEL_HEIGHT as i32;
    assert_eq!(model.bonus(0, level, true), 0);
    assert_eq!(model.bonus(3 * level, 0, true), 0);
    assert_eq!(model.bonus(3 * level, 0, false), 3 * level);
    assert_eq!(model.bonus(4 * level, 0, true), 256);
    assert_eq!(model.bonus(8 * level, 0, true), 512);
    assert_eq!(model.bonus(12 * level, 0, true), 512);
    assert_eq!(ElevationModel::default().bonus(8 * level, 0, false), 0);
}
