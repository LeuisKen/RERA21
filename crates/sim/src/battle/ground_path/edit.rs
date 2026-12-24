//! Bound terrain edits share the same invalidation rules as wall and bridge
//! changes. A borrow alone must never change a vehicle's next decision.
use super::Battle;
use crate::map::terrain::{Cell, Grid, LandSpeeds, TerrainObject};
use core::ops::{Deref, DerefMut};

pub struct TerrainEdit<'a>(pub(super) &'a mut Battle);

impl Deref for TerrainEdit<'_> {
    type Target = Grid;

    fn deref(&self) -> &Grid {
        self.0.terrain_grid().expect("bound terrain")
    }
}

impl TerrainEdit<'_> {
    pub fn get_mut(&mut self, x: i32, y: i32) -> Option<CellEdit<'_>> {
        self.cell_mut(self.index(x, y)?)
    }

    pub fn cell_mut(&mut self, index: usize) -> Option<CellEdit<'_>> {
        let value = *self.cells().get(index)?;
        Some(CellEdit {
            battle: self.0,
            index,
            value,
        })
    }

    pub fn set_land_speeds(&mut self, speeds: LandSpeeds) {
        let grid = self.0.ground_path.terrain.as_mut().expect("bound terrain");
        let before = grid.generation();
        grid.set_land_speeds(speeds);
        if grid.generation() != before {
            self.0.invalidate_path_caches();
        }
    }

    pub fn place_object(&mut self, object: TerrainObject) -> bool {
        let grid = self.0.ground_path.terrain.as_mut().expect("bound terrain");
        if !grid.place_object(object) {
            return false;
        }
        self.0.invalidate_path_caches();
        true
    }
}

/// Stage just the addressed cell. Leaving it unchanged costs no route rebuild.
pub struct CellEdit<'a> {
    battle: &'a mut Battle,
    index: usize,
    value: Cell,
}

impl Deref for CellEdit<'_> {
    type Target = Cell;

    fn deref(&self) -> &Cell {
        &self.value
    }
}

impl DerefMut for CellEdit<'_> {
    fn deref_mut(&mut self) -> &mut Cell {
        &mut self.value
    }
}

impl Drop for CellEdit<'_> {
    fn drop(&mut self) {
        let grid = self
            .battle
            .ground_path
            .terrain
            .as_mut()
            .expect("bound terrain");
        let height_changed = grid.cells()[self.index].z != self.value.z;
        if grid.replace_cell(self.index, self.value) {
            if height_changed && let Some(z) = self.battle.ground_levels.get_mut(self.index) {
                *z = self.value.z;
            }
            self.battle.invalidate_path_caches();
        }
    }
}
