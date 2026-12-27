//! Ground units have one physical layer except on elevated bridge spans.
//! Only occupied elevated cells need a second, independent occupancy record.

use super::{
    Battle, FLAG_ON_BRIDGE, KIND_BASE, KIND_INFANTRY, MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER,
    ground_path::MoverFacts,
};
use crate::map::occupancy::SubCellSlots;
use crate::map::terrain::{LandKind, SpeedClass};

#[derive(Default)]
pub(super) struct DeckCell {
    // Use stable ids so roster inserts and compaction need no second remap.
    pub(super) id: u32,
    /// Prior occupant while a crusher is still travelling to this deck cell.
    pub(super) covered: u32,
    pub(super) slots: SubCellSlots,
}

impl Battle {
    #[inline]
    pub(super) fn high_deck_at(&self, cell: usize) -> bool {
        self.terrain_grid()
            .and_then(|grid| grid.cells().get(cell))
            .is_some_and(|tile| tile.is_high_bridge())
    }

    /// Occupancy mark (roster index + 1). Low spans share ground occupancy.
    #[inline]
    pub(super) fn deck_mark(&self, cell: usize, upper: bool) -> u32 {
        if !upper {
            return self.layer_mark(cell, MOBILITY_LAND);
        }
        self.deck_traffic
            .get(&cell)
            .and_then(|deck| self.index_of(deck.id))
            .map_or(0, |ui| ui as u32 + 1)
    }

    pub(super) fn write_bridge_flag(&mut self, ui: usize, on_bridge: bool) {
        if on_bridge {
            self.agents[ui].motion.flags |= FLAG_ON_BRIDGE;
        } else {
            self.agents[ui].motion.flags &= !FLAG_ON_BRIDGE;
        }
    }

    /// Move a stationary unit between layers, including initial map placement.
    /// Resolve the source from occupancy: the deck may already have collapsed.
    pub(super) fn place_on_bridge(&mut self, id: u32, on_bridge: bool) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        let Some(cell) = self.cell_index(u.x, u.y) else {
            return false;
        };
        let mode = self.agents[ui].mobility;
        if on_bridge
            && (u.kind == KIND_BASE
                || u.hp <= 0
                || self.agents[ui].motion.bridge_fall != 0
                || matches!(mode, MOBILITY_FLY | MOBILITY_WATER)
                || !self.terrain_grid().is_some_and(|g| {
                    let mover = self.ground_mover_at(id, mode, Some(ui));
                    g.cells()[cell].has_bridge()
                        && g.passable_speed(
                            u.x,
                            u.y,
                            mover.speed,
                            mover.infantry,
                            true,
                            mover.crush_walls,
                        ) != 0
                }))
        {
            return false;
        }
        let was_on = self.agents[ui].motion.flags & FLAG_ON_BRIDGE != 0;
        if !was_on && !on_bridge {
            return true;
        }
        self.ensure_occupancy();
        let from_upper = was_on
            && self
                .deck_traffic
                .get(&cell)
                .is_some_and(|d| d.id == id || d.slots.slots().contains(&id));
        let to_upper = on_bridge && self.high_deck_at(cell);
        if from_upper == to_upper {
            self.write_bridge_flag(ui, on_bridge);
            return true;
        }
        let mark = ui as u32 + 1;
        let infantry = u.kind == KIND_INFANTRY;
        let preferred = self.unit_sub_cell(id);
        let dest = self.deck_mark(cell, to_upper);
        if u.hp > 0 && dest != 0 && dest != mark {
            if !infantry || !self.mark_is_living_infantry(dest) {
                return false;
            }
            let slots = if to_upper {
                self.deck_traffic.get(&cell).map(|d| &d.slots)
            } else {
                self.occ_subs.sub_slots(u.x, u.y)
            };
            if slots.is_none_or(|s| s.pick_free(preferred.unwrap_or(0)).is_none()) {
                return false;
            }
        }
        if infantry {
            self.infantry_release_at(id, u.x, u.y);
        }
        self.occ_vacate_ground(cell, mode, mark);
        self.write_bridge_flag(ui, on_bridge);
        if u.hp > 0 {
            if to_upper {
                self.deck_traffic.entry(cell).or_default().id = id;
            } else {
                self.set_layer_mark(cell, mode, mark);
            }
            if infantry {
                let _ = self.infantry_claim_at(id, u.x, u.y, preferred);
            }
        }
        true
    }

    pub(super) fn vacate_upper(&mut self, cell: usize, leaving_mark: u32) -> bool {
        let Some(deck) = self.deck_traffic.get_mut(&cell) else {
            return false;
        };
        let Some(unit) = self.units.get(leaving_mark.wrapping_sub(1) as usize) else {
            return false;
        };
        if deck.covered == unit.id {
            deck.covered = 0;
            return true;
        }
        if deck.id != unit.id {
            return false;
        }
        deck.slots.release_id(unit.id);
        if deck.covered != 0 {
            deck.id = core::mem::take(&mut deck.covered);
        } else if let Some(id) = deck
            .slots
            .slots()
            .iter()
            .copied()
            .filter(|&id| id != 0)
            .min()
        {
            deck.id = id;
        } else {
            self.deck_traffic.remove(&cell);
        }
        true
    }

    /// A deck replaces the underlying water/rock test, never the map limits.
    #[inline]
    pub(super) fn deck_allowed(&self, cell: usize, mode: u8) -> bool {
        !matches!(mode, MOBILITY_WATER | MOBILITY_FLY)
            && (!self.path_playable_gate || self.playable.is_empty() || self.playable[cell])
            && (!self.surfaces || !self.voids[cell])
    }

    /// Coarse surface gate shared by movement and path admission. Only
    /// shore-capable vessels may leave the water mask onto an authored beach.
    /// The detailed speed table can still close that beach to this class.
    #[inline]
    pub(super) fn ground_surface_allows(&self, cell: usize, mode: u8, speed: SpeedClass) -> bool {
        if mode == MOBILITY_WATER
            && speed == SpeedClass::FloatBeach
            && self.surfaces
            && !self.water[cell]
        {
            return self.terrain_passable_at(cell, MOBILITY_LAND)
                && self
                    .terrain_grid()
                    .is_some_and(|g| g.cells()[cell].land == LandKind::Beach);
        }
        self.terrain_passable_at(cell, mode)
    }

    /// Matching coordinates do not finish a move from underneath the road.
    pub(super) fn below_hover_goal(&self, ui: usize) -> bool {
        let u = self.units[ui];
        self.is_hovercraft(ui)
            && !self.agents[ui].path_outside
            && self.agents[ui].motion.flags & FLAG_ON_BRIDGE == 0
            && matches!(self.agents[ui].order, super::Order::Move {x,y} if (x,y)==(u.x,u.y))
            && self
                .cell_index(u.x, u.y)
                .is_some_and(|cell| self.high_deck_at(cell))
    }

    /// Resolve the destination layer before the formation checks occupancy.
    /// The path search still validates every edge, including entry and exit.
    pub(super) fn move_surface(
        &self,
        x: i32,
        y: i32,
        mode: u8,
        id: Option<u32>,
    ) -> Option<(usize, bool)> {
        let mover = id.and_then(|id| {
            let i = self.index_of(id)?;
            Some((i, self.ground_mover_at(id, mode, Some(i))))
        });
        self.move_surface_at(x, y, mode, mover)
    }

    /// Formation searches resolve the mover once and reuse its terrain
    /// capabilities across all candidate cells.
    pub(super) fn move_surface_at(
        &self,
        x: i32,
        y: i32,
        mode: u8,
        mover: Option<(usize, MoverFacts)>,
    ) -> Option<(usize, bool)> {
        let cell = self.cell_index(x, y)?;
        let Some(grid) = self.terrain_grid().filter(|_| mode != MOBILITY_FLY) else {
            return self
                .terrain_passable_at(cell, mode)
                .then_some((cell, false));
        };
        let tile = &grid.cells()[cell];
        let open = |upper| match mover {
            Some((_, m)) => {
                grid.passable_speed(x, y, m.speed, m.infantry, upper, m.crush_walls) != 0
            }
            None => upper || !tile.object_blocks(false),
        };
        let ground = match mover {
            Some((_, m)) => self.ground_surface_allows(cell, mode, m.speed),
            None => self.terrain_passable_at(cell, mode),
        } && open(false);
        if !tile.has_bridge() {
            return ground.then_some((cell, false));
        }
        let deck_open = tile.bridge_land.is_some() && self.deck_allowed(cell, mode) && open(true);
        // A hovercraft can travel on either floor, but a bridge destination
        // selects the road. Transit edges still consider both layers.
        if !tile.is_high_bridge() || mover.is_some_and(|(ui, _)| self.is_hovercraft(ui)) {
            return deck_open.then_some((cell, true));
        }
        if !deck_open {
            return ground.then_some((cell, false));
        }
        if !ground {
            return Some((cell, true));
        }
        let deck = mover.is_some_and(|(ui, _)| {
            let unit = self.units[ui];
            let on = self.agents[ui].motion.flags & FLAG_ON_BRIDGE != 0;
            grid.get(unit.x, unit.y).is_some_and(|from| {
                let z = from.height(on);
                z.abs_diff(tile.height(true)) < z.abs_diff(tile.height(false))
            })
        });
        Some((cell, deck))
    }
}

#[cfg(test)]
mod tests;
