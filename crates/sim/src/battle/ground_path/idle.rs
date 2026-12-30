//! Idle vehicle navigation away from visually covered ground cells.
use super::{Battle, MOBILITY_FLY, MOBILITY_LAND, Order, TerrainGrid};
use crate::battle::{KIND_TANK, maneuvers::Maneuver, motion::loco::LocomotorKind};

impl Battle {
    /// Probe the projected centre on the southeast diagonal. Each level
    /// shifts the inverse projection half a cell along both axes. Within
    /// each flat tile only the near edge can give the first intersection,
    /// so we can skip all the intermediate subcell probes.
    fn covered_ground(&self, grid: &TerrainGrid, x: i32, y: i32, level: u8) -> bool {
        let mut forward = None;
        for d in 1..=6 {
            let Some(tile) = grid.get(x + d, y + d) else {
                break;
            };
            let bridge = tile.is_high_bridge()
                && *forward.get_or_insert_with(|| self.bridge_projection_side(x, y));
            if i32::from(tile.height(bridge)) - i32::from(level) > 2 * (d - 1) {
                return true;
            }
        }
        false
    }

    fn idle_destination(&self, ui: usize, frame: u32) -> Option<(i32, i32)> {
        let u = self.units[ui];
        let grid = self.terrain_grid()?;
        let (x, y) = (u.x, u.y);
        let source = grid.get(x, y)?;
        if source.ramp != 0 || !self.covered_ground(grid, x, y, source.z) {
            return None;
        }
        self.nearby_ground_destination(ui, frame, |_, _| true)
    }

    /// Choose a passable square-ring candidate using the current frame.
    /// Callers provide any extra exclusions, such as a foundation being vacated.
    pub(in crate::battle) fn nearby_ground_destination(
        &self,
        ui: usize,
        frame: u32,
        allowed: impl Fn(i32, i32) -> bool,
    ) -> Option<(i32, i32)> {
        self.nearby_ground_at(ui, None, frame, |x, y| allowed(x, y).then_some(false))
    }

    /// A forced landing can change level, but the alternative must remain
    /// on the mover's connected terrain. Prepare the movement plane once.
    pub(in crate::battle) fn redirected_landing(
        &mut self,
        ui: usize,
        destination: (i32, i32),
    ) -> Option<(i32, i32)> {
        let u = self.units[ui];
        let origin = self.island_id(u.x, u.y, self.unit_on_bridge(u.id), u.id);
        let frame = self.tick.saturating_sub(1);
        self.nearby_ground_at(ui, Some(destination), frame, |x, y| {
            let (_, deck) = self.warp_site(ui, x, y)?;
            if let Some(zone) = origin {
                let width = self.terrain_grid()?.width();
                let plane = self.ground_path.islands.active();
                if TerrainGrid::island_at(plane, width, x, y, deck) != Some(zone) {
                    return None;
                }
            }
            Some(deck)
        })
    }

    /// Empty ground at `target` or in the nearest ring around it, passable at
    /// `speed` and connected to the place where the unit stands.
    pub(in crate::battle) fn vacant_ground_near(
        &mut self,
        ui: usize,
        target: (i32, i32),
        speed: crate::map::terrain::SpeedClass,
    ) -> Option<(i32, i32)> {
        let mut mover = self.ground_mover_at(0, MOBILITY_LAND, None);
        mover.speed = speed;
        self.connected_vacancy(ui, target, &mover, 0)
    }

    pub(in crate::battle) fn vacant_ground_for_vehicle(
        &mut self,
        ui: usize,
        target: (i32, i32),
    ) -> Option<(i32, i32)> {
        let mover = self.ground_mover_facts(self.units[ui].id, self.agents[ui].mobility);
        self.connected_vacancy(ui, target, &mover, 1)
    }

    fn connected_vacancy(
        &mut self,
        ui: usize,
        target: (i32, i32),
        mover: &super::MoverFacts,
        first_ring: i32,
    ) -> Option<(i32, i32)> {
        let u = self.units[ui];
        let origin = self.island_id(u.x, u.y, false, u.id);
        self.ensure_occupancy();
        let frame = self.tick.saturating_sub(1);
        self.nearby_ground_for(target, mover, None, first_ring, frame, |cell, x, y| {
            let connected = || {
                let (Some(zone), Some(grid)) = (origin, self.terrain_grid()) else {
                    return true;
                };
                let plane = self.ground_path.islands.active();
                TerrainGrid::island_at(plane, grid.width(), x, y, false) == Some(zone)
            };
            (self.layer_mark(cell, MOBILITY_LAND) == 0 && connected()).then_some(false)
        })
    }

    /// Search around a proposed destination. The surface probe excludes
    /// unavailable cells and distinguishes a bridge deck from the ground.
    pub(in crate::battle) fn nearby_ground_at(
        &self,
        ui: usize,
        landing: Option<(i32, i32)>,
        frame: u32,
        surface: impl Fn(i32, i32) -> Option<bool>,
    ) -> Option<(i32, i32)> {
        let u = &self.units[ui];
        let mover = self.ground_mover_facts(u.id, self.agents[ui].mobility);
        let level = match landing {
            Some(_) => None,
            None => Some(self.ground_level(u.x, u.y)?),
        };
        self.nearby_ground_for(
            landing.unwrap_or((u.x, u.y)),
            &mover,
            level,
            1,
            frame,
            |_, x, y| surface(x, y),
        )
    }

    /// Level of the ground of a cell, below any bridge.
    pub(super) fn ground_level(&self, x: i32, y: i32) -> Option<u16> {
        match self.terrain_grid() {
            Some(grid) => grid.get(x, y).map(|cell| cell.height(false)),
            None => {
                let cell = self.cell_index(x, y)?;
                Some(self.ground_levels.get(cell).map_or(0, |&z| z.into()))
            }
        }
    }

    /// A pending placement has movement facts but no live unit or occupied slot.
    /// With a `level`, cells two or more levels away from it are left out.
    pub(in crate::battle) fn nearby_ground_for(
        &self,
        (x, y): (i32, i32),
        mover: &super::MoverFacts,
        level: Option<u16>,
        first_ring: i32,
        frame: u32,
        surface: impl Fn(usize, i32, i32) -> Option<bool>,
    ) -> Option<(i32, i32)> {
        self.nearby_projected_cell((x, y), level, first_ring, frame, |cell, x, y| {
            surface(cell, x, y).is_some_and(|deck| self.ground_cell_ok_at(cell, deck, mover))
        })
    }

    /// Search the projected terrain in ring order. The caller supplies the
    /// movement and occupancy policy for the layer that will receive the unit.
    pub(in crate::battle) fn nearby_projected_cell(
        &self,
        (x, y): (i32, i32),
        level: Option<u16>,
        first_ring: i32,
        frame: u32,
        allowed: impl Fn(usize, i32, i32) -> bool,
    ) -> Option<(i32, i32)> {
        self.cell_index(x, y)?;
        let grid = self.terrain_grid();
        // The nearby-cell search chooses from the first ring with visible
        // ground. Its 24 slots and 32 rings are specific to this search.
        // Keep indirect candidates in the tail until a direct one is found.
        let mut choices = [(0, 0); 24];
        let (mut n, mut direct) = (0, 0);
        'search: for r in first_ring..32 {
            let rows = (-r..=r).flat_map(|d| [(x + d, y - r), (x + d, y + r)]);
            let sides = (1 - r..r).flat_map(|d| [(x - r, y + d), (x + r, y + d)]);
            for (tx, ty) in rows.chain(sides) {
                let Some(cell) = self.cell_index(tx, ty) else {
                    continue;
                };
                if !self.cell_playable(tx, ty) {
                    continue;
                }
                let projection = if let Some(grid) = grid {
                    let Some(tile) = grid.get(tx, ty) else {
                        continue;
                    };
                    let z = tile.height(tile.is_high_bridge());
                    if level.is_some_and(|level| level.abs_diff(z) >= 2) {
                        continue;
                    }
                    Some((grid, tile.z))
                } else {
                    if let Some(level) = level
                        && let Some(&z) = self.ground_levels.get(cell)
                        && level.abs_diff(z.into()) >= 2
                    {
                        continue;
                    }
                    None
                };
                if !allowed(cell, tx, ty) {
                    continue;
                }
                if projection.is_some_and(|(grid, z)| self.covered_ground(grid, tx, ty, z)) {
                    choices[choices.len() - 1 - n + direct] = (tx, ty);
                } else {
                    choices[direct] = (tx, ty);
                    direct += 1;
                }
                n += 1;
                if n == choices.len() {
                    break 'search;
                }
            }
            if direct != 0 {
                break;
            }
        }
        // The search rotates through candidates by frame, without advancing
        // the scenario random stream. Both lists use the same frame number.
        if direct != 0 {
            Some(choices[frame as usize % direct])
        } else if n != 0 {
            Some(choices[choices.len() - 1 - frame as usize % n])
        } else {
            None
        }
    }

    /// Runs after the drive phase. An automatic destination still needs
    /// normal hull rotation, path selection, occupancy and turn admission.
    pub(in crate::battle) fn reposition_obscured_vehicles(&mut self) {
        // The battle counter advances at the start of a step. The last
        // frame of the first scan period is frame 63, processed on tick 64.
        let Some(frame) = self.tick.checked_sub(1) else {
            return;
        };
        if frame % 64 != 63 || self.terrain_grid().is_none() {
            return;
        }
        self.ensure_occupancy();
        for ui in 0..self.units.len() {
            let u = self.units[ui];
            let a = &self.agents[ui];
            if u.hp <= 0
                || u.kind != KIND_TANK
                || a.order != Order::Idle
                || a.maneuver != Maneuver::None
                || a.move_cooldown != 0
                || a.sleeping
                || a.hunting
                || a.worker
                || a.mobility == MOBILITY_FLY
                || self.is_hovercraft(ui)
                || a.motion.kind == LocomotorKind::Chrono as u8
                || !self.unit_mobile(ui)
                || self.unit_on_bridge(u.id)
                || !self.body_turn_idle(u.id)
                || self.is_deployed(u.id)
                || self.unit_order_depth(u.id) != 0
            {
                continue;
            }
            if let Some((x, y)) = self.idle_destination(ui, frame) {
                let a = &mut self.agents[ui];
                a.order = Order::Move { x, y };
                a.maneuver = Maneuver::GuardMove;
                a.path_outside = false;
            }
        }
    }
}
