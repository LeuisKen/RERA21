//! Sea access is checked when choosing a base site or a team objective.
//! Moving ships do not split the underlying navigation regions.
use super::{Battle, IslandKey, MOBILITY_WATER, SpeedClass, TerrainGrid, WallPass};

type Point = (i32, i32);

impl Battle {
    /// Only a real break in the land route with a viable surface crossing
    /// calls for a landing craft. Missing terrain or a cliff alone does not.
    pub fn needs_sea_crossing(&mut self, home: Point, rival: Point) -> bool {
        let Some(grid) = self.ground_path.terrain.as_ref() else {
            return false;
        };
        let mut zones = |speed| {
            let ids = self.ground_path.islands.islands_for(
                grid,
                IslandKey {
                    speed,
                    infantry: false,
                    crush_walls: WallPass::All,
                },
            );
            let at = |(x, y)| TerrainGrid::island_at(ids, grid.width(), x, y, false);
            at(home).zip(at(rival))
        };
        zones(SpeedClass::Track).is_some_and(|(a, b)| a != b)
            && zones(SpeedClass::Hover).is_some_and(|(a, b)| a == b)
    }

    /// Reject a nearby inland pond if ships launched there could not reach
    /// the rival coast. The ordinary yard search still orders legal sites.
    pub fn overseas_dock(
        &mut self,
        home: Point,
        rival: Point,
        size: Point,
        yard_center_twice: Point,
        reach: i32,
    ) -> Option<Point> {
        let grid = self.ground_path.terrain.as_ref()?;
        let width = grid.width();
        self.ground_path.islands.islands_for(
            grid,
            IslandKey {
                speed: SpeedClass::Float,
                infantry: false,
                crush_walls: WallPass::Blocked,
            },
        );
        let ids = self.ground_path.islands.active();
        let zone = |x, y| TerrainGrid::island_at(ids, width, x, y, false);
        let r = reach.clamp(0, self.width.max(self.height));
        let mut coast = alloc::vec::Vec::new();
        for y in (rival.1 - r).max(0)..=(rival.1 + r).min(self.height - 1) {
            for x in (rival.0 - r).max(0)..=(rival.0 + r).min(self.width - 1) {
                if self.cell_is_water(x, y)
                    && self.cell_playable(x, y)
                    && let Some(sea) = zone(x, y)
                    && !coast.contains(&sea)
                {
                    coast.push(sea);
                }
            }
        }
        if coast.is_empty() {
            return None;
        }
        self.dock_site_where(home, size, |x, y| {
            let dx = i64::from(2 * x + 1 - yard_center_twice.0);
            let dy = i64::from(2 * y + 1 - yard_center_twice.1);
            dx * dx + dy * dy <= (2 * i64::from(reach)).saturating_pow(2)
                && zone(x, y).is_some_and(|sea| coast.contains(&sea))
        })
    }

    /// Prepare terrain planes once per naval objective before ranking
    /// possible contacts through the immutable unit table.
    pub fn chart_ships(&mut self, ids: &[u32]) -> bool {
        if self.ground_path.terrain.is_none() || ids.is_empty() {
            return false;
        }
        for &id in ids {
            let Some(i) = self.index_of(id) else {
                return false;
            };
            if self.agents[i].mobility != MOBILITY_WATER {
                return false;
            }
            let facts = self.ground_mover_at(id, MOBILITY_WATER, Some(i));
            self.ensure_islands(&facts);
        }
        true
    }

    /// A shore objective needs at least one applicable gun with a firing
    /// position in its own sea. Final line of fire is tested on arrival.
    pub fn ships_can_bombard(&self, ids: &[u32], target: u32) -> bool {
        let Some(ti) = self.index_of(target) else {
            return false;
        };
        let Some(grid) = self.ground_path.terrain.as_ref() else {
            return true;
        };
        let victim = self.units[ti];
        ids.iter().any(|&id| {
            let Some(i) = self.index_of(id) else {
                return false;
            };
            let Some((slot, weapon)) = self.select_engage_weapon(i, ti) else {
                return self.agents[i].spec.is_none();
            };
            if weapon.range_256 == i32::MAX {
                return true;
            }
            let facts = self.ground_mover_at(id, MOBILITY_WATER, Some(i));
            let Some(plane) = self.ground_path.islands.ready_plane(
                grid,
                IslandKey {
                    speed: facts.speed,
                    infantry: facts.infantry,
                    crush_walls: facts.crush_walls,
                },
            ) else {
                return true;
            };
            let at = |x, y| TerrainGrid::island_at(plane, grid.width(), x, y, false);
            let unit = self.units[i];
            let Some(sea) = at(unit.x, unit.y) else {
                return false;
            };
            let gun = &self.agents[i].ballistics[usize::from(slot)];
            let (w, h) = self.structure_size(target).unwrap_or((1, 1));
            let radius =
                (weapon.range_256.max(0) / 256 + w.max(h) + 1).min(self.width.max(self.height));
            let (x, y) = (victim.x, victim.y);
            ((y - radius).max(0)..=(y + radius).min(self.height - 1)).any(|ty| {
                ((x - radius).max(0)..=(x + radius).min(self.width - 1)).any(|tx| {
                    at(tx, ty) == Some(sea)
                        && self.cell_playable(tx, ty)
                        && self
                            .vehicle_reach_from(i, ti, self.rally_point(tx, ty))
                            .allows_gun(weapon.range_256, gun, &self.elevation)
                })
            })
        })
    }
}
