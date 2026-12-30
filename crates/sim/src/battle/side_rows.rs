//! A view of the current roster, separate from samples frozen for a strategy step.
//! Row order is the battle's unit order, including entries awaiting compaction.
//! Changes to health and position are always read from the actual unit.
use super::{Battle, KIND_BASE, Unit};
use alloc::vec::Vec;

#[derive(Default)]
pub(super) struct SideRows {
    ready: bool,
    by_side: Vec<Vec<usize>>,
    buildings: Vec<usize>,
}

impl SideRows {
    fn side_bucket_mut(&mut self, side: u8) -> &mut Vec<usize> {
        let i = usize::from(side);
        if self.by_side.len() <= i {
            self.by_side.resize_with(i + 1, Vec::new);
        }
        &mut self.by_side[i]
    }

    fn push(&mut self, i: usize, u: &Unit) {
        self.side_bucket_mut(u.side).push(i);
        if u.kind == KIND_BASE {
            self.buildings.push(i);
        }
    }

    /// Batch index shifts (passengers, dead rows and middle insertions).
    /// The next read uses the primary roster until the next preparation.
    pub(super) fn invalidate(&mut self) {
        self.ready = false;
    }

    pub(super) fn insert(&mut self, i: usize, units: &[Unit]) {
        if self.ready {
            if i + 1 == units.len() {
                self.push(i, &units[i]);
            } else {
                self.invalidate();
            }
        }
    }

    pub(super) fn reindex_owner(&mut self, i: usize, old: u8, new: u8) {
        if self.ready && old != new {
            remove(self.side_bucket_mut(old), i);
            insert(self.side_bucket_mut(new), i);
        }
    }

    pub(super) fn reindex_kind(&mut self, i: usize, old: u8, new: u8) {
        if self.ready && old != new {
            if old == KIND_BASE {
                remove(&mut self.buildings, i);
            }
            if new == KIND_BASE {
                insert(&mut self.buildings, i);
            }
        }
    }
}

fn insert(rows: &mut Vec<usize>, i: usize) {
    rows.insert(rows.partition_point(|&row| row < i), i);
}

fn remove(rows: &mut Vec<usize>, i: usize) {
    let pos = rows.binary_search(&i).expect("indexed roster row");
    rows.remove(pos);
}

impl Battle {
    /// Enable or refresh side queries before visiting the computer houses.
    /// Repeated calls are constant time while indices have not shifted.
    pub fn prepare_side_rows(&mut self) {
        let rows = &mut self.side_rows;
        if !rows.ready {
            for side in &mut rows.by_side {
                side.clear();
            }
            rows.buildings.clear();
            for (i, u) in self.units.iter().enumerate() {
                rows.push(i, u);
            }
            rows.ready = true;
        }
    }

    /// Owners with at least one row, including passive owners and pending
    /// removals, in ascending order regardless of the index state.
    pub fn unit_sides(&self) -> impl Iterator<Item = u8> {
        let mut present = [false; u8::MAX as usize + 1];
        let count = if self.side_rows.ready {
            for (flag, rows) in present.iter_mut().zip(&self.side_rows.by_side) {
                *flag = !rows.is_empty();
            }
            self.side_rows.by_side.len()
        } else {
            for unit in &self.units {
                present[usize::from(unit.side)] = true;
            }
            present.len()
        };
        present
            .into_iter()
            .take(count)
            .enumerate()
            .filter_map(|(i, found)| found.then_some(i as u8))
    }

    /// Current units of this side in roster order. Includes dead units.
    pub fn units_on_side(&self, side: u8) -> impl Iterator<Item = (usize, &Unit)> {
        let rows = self
            .side_rows
            .by_side
            .get(usize::from(side))
            .map_or(&[][..], Vec::as_slice);
        self.indexed_rows(rows, move |u| u.side == side)
    }

    /// All buildings in roster order. Includes buildings awaiting removal.
    pub fn building_rows(&self) -> impl Iterator<Item = (usize, &Unit)> {
        self.indexed_rows(&self.side_rows.buildings, |u| u.kind == KIND_BASE)
    }

    fn indexed_rows<'a>(
        &'a self,
        rows: &'a [usize],
        matches: impl Fn(&Unit) -> bool + 'a,
    ) -> impl Iterator<Item = (usize, &'a Unit)> + 'a {
        let (indexed, direct) = if self.side_rows.ready {
            (rows, &[][..])
        } else {
            (&[][..], self.units.as_slice())
        };
        indexed
            .iter()
            .map(|&i| (i, &self.units[i]))
            .chain(direct.iter().enumerate().filter(move |(_, u)| matches(u)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::KIND_TANK;
    use alloc::vec;

    fn unit(id: u32, side: u8) -> Unit {
        Unit {
            id,
            side,
            kind: KIND_TANK,
            x: id as i32,
            y: 1,
            hp: 200,
        }
    }

    fn compare(b: &Battle) {
        let mut sides: Vec<_> = b.units().iter().map(|u| u.side).collect();
        sides.sort_unstable();
        sides.dedup();
        assert!(b.unit_sides().eq(sides));
        for side in 0..=u8::MAX {
            let expected = b.units().iter().enumerate().filter(|(_, u)| u.side == side);
            assert!(b.units_on_side(side).eq(expected), "side {side}");
        }
        let buildings = b
            .units()
            .iter()
            .enumerate()
            .filter(|(_, u)| u.kind == KIND_BASE);
        assert!(b.building_rows().eq(buildings));
    }

    #[test]
    fn live_buckets_match_ordered_scans_through_insertion_conversion_capture_and_cull() {
        let mut b = Battle::new(
            32,
            16,
            vec![unit(5, 161), unit(3, 0), unit(7, 161)],
            vec![false; 512],
        );
        compare(&b);
        let initial = b.save_stamp();
        b.prepare_side_rows();
        compare(&b);
        assert_eq!(initial, b.save_stamp());
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0), (161, 0)]));
        assert!(b.deploy_ai_base(161, 7, 800, 1, 1));
        compare(&b);
        b.assign_side(0, 161);
        b.assign_side(1, 4);
        compare(&b);
        assert!(b.reinforce(unit(9, 4)));
        assert!(b.side_rows.ready);
        compare(&b);

        b.units[1].hp = 0;
        compare(&b);
        b.compact_living_units(true);
        compare(&b);
        b.prepare_side_rows();
        compare(&b);
    }

    #[test]
    fn boarding_and_unloading_restore_current_side_order() {
        let foot = Unit {
            kind: crate::battle::KIND_INFANTRY,
            ..unit(1, 0)
        };
        let mut b = Battle::new(8, 4, vec![foot, unit(2, 0), unit(5, 1)], vec![false; 32]);
        b.prepare_side_rows();
        assert!(b.board(&[(1, 1)], 2, 4, 1));
        assert!(b.is_carried(1));
        compare(&b);
        b.prepare_side_rows();
        compare(&b);
        assert!(b.unload(2));
        assert!(!b.side_rows.ready);
        compare(&b);
        b.prepare_side_rows();
        compare(&b);
    }
}
