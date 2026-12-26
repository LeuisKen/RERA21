//! The ground mask is hot path data. Only authored scenery needs the
//! additional identity, material and shared health of a whole footprint.
use super::Grid;
use alloc::{collections::BTreeMap, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainObject {
    pub x: i32,
    pub y: i32,
    pub width: u8,
    pub height: u8,
    pub mask: u8,
    pub hp: i32,
    pub armor: u8,
    pub immune: bool,
    /// May be targeted without the force-fire modifier or a terrain weapon.
    pub legal_target: bool,
}

impl TerrainObject {
    fn cells(self) -> impl Iterator<Item = (i32, i32)> {
        (0..self.height).flat_map(move |j| {
            (0..self.width).map(move |i| (self.x + i32::from(i), self.y + i32::from(j)))
        })
    }

    /// Resolve one receiver for a rectangle even if several cells are in a blast.
    pub(crate) fn nearest(self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(self.x, self.x + i32::from(self.width) - 1),
            y.clamp(self.y, self.y + i32::from(self.height) - 1),
        )
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Objects {
    by_cell: BTreeMap<usize, usize>,
    rows: Vec<TerrainObject>,
}

impl Grid {
    pub fn place_object(&mut self, object: TerrainObject) -> bool {
        if object.width == 0
            || object.height == 0
            || object.x < 0
            || object.y < 0
            || object.x > i32::from(self.width) - i32::from(object.width)
            || object.y > i32::from(self.height) - i32::from(object.height)
            || object
                .cells()
                .any(|(x, y)| self.get(x, y).is_none_or(|c| c.terrain_object))
        {
            return false;
        }
        let id = self.objects.rows.len();
        for (x, y) in object.cells() {
            let i = self.index(x, y).expect("validated footprint");
            self.objects.by_cell.insert(i, id);
            self.set_occupy_bits(x, y, object.mask);
        }
        self.objects.rows.push(object);
        true
    }

    #[inline]
    pub fn object_at(&self, x: i32, y: i32) -> Option<&TerrainObject> {
        let i = self.index(x, y)?;
        if !self.cells[i].terrain_object {
            return None;
        }
        self.objects.rows.get(*self.objects.by_cell.get(&i)?)
    }

    /// Keep authored art that did not bind to a simulation object. Only a
    /// recorded destruction can hide a sprite, shadow or light.
    pub fn object_destroyed(&self, x: i32, y: i32) -> bool {
        let Some(i) = self.index(x, y) else {
            return false;
        };
        !self.cells[i].terrain_object && self.objects.by_cell.contains_key(&i)
    }

    pub(crate) fn objects(&self) -> &[TerrainObject] {
        &self.objects.rows
    }

    /// The caller invalidates route caches once per blast, only for a removal.
    pub(crate) fn hurt_object(&mut self, x: i32, y: i32, damage: i32) -> bool {
        let Some(id) = self.index(x, y).and_then(|i| self.objects.by_cell.get(&i)) else {
            return false;
        };
        let piece = &mut self.objects.rows[*id];
        if piece.immune || damage <= 0 || piece.hp <= 0 {
            return false;
        }
        piece.hp = piece.hp.saturating_sub(damage).max(0);
        if piece.hp > 0 {
            return false;
        }
        for (cx, cy) in piece.cells() {
            let i = self.index(cx, cy).expect("placed footprint");
            self.cells[i].terrain_object = false;
            self.cells[i].occupy_bits = 0;
        }
        self.generation = self.generation.wrapping_add(1);
        true
    }
}
