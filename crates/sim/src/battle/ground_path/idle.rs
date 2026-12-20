//! Idle vehicle navigation away from visually covered ground cells.
use super::{Battle, MOBILITY_FLY, Order, TerrainGrid};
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
        let mover = self.ground_mover_facts(u.id, self.agents[ui].mobility);
        // The nearby-cell search chooses from the first ring with visible
        // ground. Its 24 slots and 32 rings are specific to this search.
        // Keep indirect candidates in the tail until a direct one is found.
        let mut choices = [(0, 0); 24];
        let (mut n, mut direct) = (0, 0);
        'search: for r in 1..32 {
            let rows = (-r..=r).flat_map(|d| [(x + d, y - r), (x + d, y + r)]);
            let sides = (1 - r..r).flat_map(|d| [(x - r, y + d), (x + r, y + d)]);
            for (tx, ty) in rows.chain(sides) {
                let Some(tile) = grid.get(tx, ty) else {
                    continue;
                };
                if u16::from(source.z).abs_diff(tile.height(tile.is_high_bridge())) >= 2
                    || !self.cell_playable(tx, ty)
                {
                    continue;
                }
                let Some(cell) = self.cell_index(tx, ty) else {
                    continue;
                };
                if !self.ground_cell_ok_at(cell, false, &mover) {
                    continue;
                }
                if self.covered_ground(grid, tx, ty, tile.z) {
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
        let Some(frame) = self.tick.checked_sub(1) else { return };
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
                a.maneuver = Maneuver::ClearView;
                a.path_outside = false;
            }
        }
    }
}
