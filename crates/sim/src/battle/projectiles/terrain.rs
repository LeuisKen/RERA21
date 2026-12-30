//! Resolve the line of fire before committing a shot. Range and pursuit
//! share this decision, so a blocked weapon can seek a clear firing cell.
use super::{Ballistics, Battle};
use crate::map::terrain::{Cell, Grid};

fn walls_obstruct(origin: &Cell, target: Option<&Cell>) -> bool {
    target.is_some_and(|cell| cell.z >= origin.z)
}

// Both pursuit and impact sample the same ray between cell centres.
// Rounding each step towards the firing cell misses walls on shallow diagonals.
fn intermediate_cells(ax: i32, ay: i32, tx: i32, ty: i32) -> impl Iterator<Item = (i32, i32)> {
    let steps = (tx - ax).abs().max((ty - ay).abs()).max(1);
    let dx = (tx - ax) * 256 / steps;
    let dy = (ty - ay) * 256 / steps;
    (1..steps).map(move |i| {
        (
            ax + (128 + i * dx).div_euclid(256),
            ay + (128 + i * dy).div_euclid(256),
        )
    })
}

fn living_wall(grid: &Grid, x: i32, y: i32) -> bool {
    grid.get(x, y)
        .is_some_and(|cell| cell.wall && cell.wall_hp > 0)
}

impl Battle {
    pub(in crate::battle) fn has_clear_shot(&self, ai: usize, ti: usize, gun: Ballistics) -> bool {
        if !gun.subject_to_cliffs && !gun.subject_to_walls {
            return true;
        }
        let a = self.units[ai];
        self.clear_from(a.x, a.y, self.unit_on_bridge(a.id), ti, gun)
    }

    /// A walking sentry can notice a unit within range on the roadway
    /// overhead, but has to step out from under it before firing.
    pub(in crate::battle) fn can_leave_underpass(&self, ai: usize, ti: usize) -> bool {
        let a = self.units[ai];
        if self.agents[ti].motion.flags & super::super::FLAG_ON_BRIDGE == 0
            || !self.is_walking_infantry(ai)
            || self.is_braced(ai)
            || self.is_sticky_watch(ai)
            || self.unit_on_bridge(a.id)
            || !self
                .terrain_grid()
                .and_then(|grid| grid.get(a.x, a.y))
                .is_some_and(|cell| cell.is_high_bridge())
        {
            return false;
        }
        self.tracked_weapon(ai, ti).is_some_and(|(slot, weapon)| {
            let gun = self.agents[ai].ballistics[usize::from(slot)];
            gun.subject_to_cliffs
                && self.weapon_reach(ai, ti, gun.cell_rangefinding).allows_gun(
                    weapon.range_256,
                    &gun,
                    &self.elevation,
                )
        })
    }

    /// Pursuit normally follows the path to the victim. If a weapon is
    /// already within reach but obstructed, stop at a reachable adjacent
    /// firing position instead of driving through it to attack at point blank.
    pub(in crate::battle) fn firing_step(&self, ai: usize, ti: usize) -> Option<(i32, i32)> {
        if !self.is_ground_drive(ai) {
            return None;
        }
        let a = self.units[ai];
        let t = self.units[ti];
        let (slot, weapon) = self.tracked_weapon(ai, ti)?;
        let gun = self.agents[ai].ballistics[usize::from(slot)];
        if !gun.subject_to_cliffs
            || !self.weapon_reach(ai, ti, gun.cell_rangefinding).allows_gun(
                weapon.range_256,
                &gun,
                &self.elevation,
            )
            || self.has_clear_shot(ai, ti, gun)
        {
            return None;
        }
        let from = self.cell_index(a.x, a.y)?;
        let deck = self.unit_on_bridge(a.id);
        let grid = self.terrain_grid()?;
        let mut best = None;
        for (dx, dy) in [
            (0, -1),
            (1, 0),
            (0, 1),
            (-1, 0),
            (-1, -1),
            (1, -1),
            (1, 1),
            (-1, 1),
        ] {
            let (x, y) = (a.x + dx, a.y + dy);
            let Some(to) = self.cell_index(x, y) else {
                continue;
            };
            let cell = &grid.cells()[to];
            let upper = deck && cell.has_bridge();
            let origin = [x * 256, y * 256, cell.surface_z(upper, 0, 0)];
            if !self.cell_playable(x, y)
                || !self.vehicle_reach_from(ai, ti, origin).allows_gun(
                    weapon.range_256,
                    &gun,
                    &self.elevation,
                )
                || !self.ground_edge_ok(from, to, self.agents[ai].mobility, a.id)
                || !self.clear_from(x, y, upper, ti, gun)
            {
                continue;
            }
            let rank = (dx * dx + dy * dy, (x - t.x).abs() + (y - t.y).abs());
            if best.is_none_or(|(prior, _)| rank < prior) {
                best = Some((rank, (x, y)));
            }
        }
        best.map(|(_, cell)| cell)
    }

    /// The next grid cell is reserved before its centre is reached. When
    /// leaving cover, the reservation alone must not grant a line of fire.
    pub(in crate::battle) fn entering_firing_position(&self, ai: usize, ti: usize) -> bool {
        let a = &self.agents[ai];
        if a.move_cooldown == 0 || !self.is_ground_drive(ai) {
            return false;
        }
        let Some((slot, _)) = self.tracked_weapon(ai, ti) else {
            return false;
        };
        let gun = a.ballistics[usize::from(slot)];
        let m = &a.motion;
        gun.subject_to_cliffs
            && !self.clear_from(
                i32::from(m.from_x),
                i32::from(m.from_y),
                m.from_bridge,
                ti,
                gun,
            )
    }

    pub(in crate::battle) fn clear_from(
        &self,
        ax: i32,
        ay: i32,
        deck: bool,
        ti: usize,
        gun: Ballistics,
    ) -> bool {
        let t = self.units[ti];
        self.clear_to_layer(ax, ay, deck, (t.x, t.y, self.unit_on_bridge(t.id)), gun)
    }

    pub(in crate::battle) fn clear_to_cell(
        &self,
        ax: i32,
        ay: i32,
        deck: bool,
        (tx, ty): (i32, i32),
        gun: Ballistics,
    ) -> bool {
        self.clear_to_layer(ax, ay, deck, (tx, ty, true), gun)
    }

    /// A downhill shot clears intervening walls. The destination itself
    /// can still be a wall selected by a ground attack.
    pub(super) fn first_wall_on_path(
        &self,
        ax: i32,
        ay: i32,
        tx: i32,
        ty: i32,
    ) -> Option<(i32, i32)> {
        let grid = self.terrain_grid()?;
        if (ax, ay) == (tx, ty) {
            return None;
        }
        if walls_obstruct(grid.get(ax, ay)?, grid.get(tx, ty))
            && let Some(hit) =
                intermediate_cells(ax, ay, tx, ty).find(|&(x, y)| living_wall(grid, x, y))
        {
            return Some(hit);
        }
        living_wall(grid, tx, ty).then_some((tx, ty))
    }

    fn clear_to_layer(
        &self,
        ax: i32,
        ay: i32,
        deck: bool,
        (tx, ty, target_deck): (i32, i32, bool),
        gun: Ballistics,
    ) -> bool {
        let Some(grid) = self.terrain_grid() else {
            return true;
        };
        let Some(origin) = grid.get(ax, ay) else {
            return true;
        };
        // A round fired from the underpass cannot travel through the
        // roadway overhead, even for two units in the same map cell.
        if gun.subject_to_cliffs
            && !deck
            && target_deck
            && origin.is_high_bridge()
            && grid.get(tx, ty).is_some_and(|cell| cell.is_high_bridge())
        {
            return false;
        }
        let source = origin.height(deck);
        let walls = gun.subject_to_walls && walls_obstruct(origin, grid.get(tx, ty));
        let mut last = source;
        for (x, y) in intermediate_cells(ax, ay, tx, ty) {
            let Some(cell) = grid.get(x, y) else { continue };
            if gun.subject_to_cliffs {
                let anchor = cell.is_high_bridge()
                    && self
                        .field_bridge_overlay(x, y)
                        .is_some_and(|(_, _, live)| live);
                let level = cell.height(anchor);
                if level > source && level.saturating_sub(last) >= 4 {
                    return false;
                }
                last = level;
            }
            if walls && cell.wall && cell.wall_hp > 0 && !gun.wall && !gun.wall_absolute {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit};
    use crate::map::terrain::Grid;
    use alloc::vec;

    #[test]
    fn rising_cliff_rejects_only_obstructed_projectiles() {
        let tank = |id, side, x| Unit {
            id,
            side,
            kind: KIND_TANK,
            x,
            y: 0,
            hp: 100,
        };
        let mut b = Battle::new(
            6,
            1,
            vec![tank(1, SIDE_PLAYER, 5), tank(2, SIDE_ENEMY, 0)],
            vec![false; 6],
        );
        let mut grid = Grid::default();
        grid.resize(6, 1);
        for (x, level) in [6, 6, 6, 2, 2, 2].into_iter().enumerate() {
            grid.cells_mut()[x].z = level;
        }
        assert!(b.bind_terrain(grid));
        let gun = Ballistics {
            subject_to_cliffs: true,
            ..Ballistics::default()
        };
        assert!(!b.has_clear_shot(0, 1, gun));
        assert!(b.has_clear_shot(1, 0, gun));
        assert!(b.has_clear_shot(0, 1, Ballistics::default()));
        for (x, level) in [6, 5, 4, 3, 2, 2].into_iter().enumerate() {
            b.terrain_grid_mut().unwrap().cell_mut(x).unwrap().z = level;
        }
        assert!(b.has_clear_shot(0, 1, gun));
    }
}
