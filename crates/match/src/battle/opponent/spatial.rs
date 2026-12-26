//! Threat map of the computer houses.
//!
//! The map has blocks of 4×4 cells. Every unit and building of a hostile house
//! adds its threat to its own block, and half of it for each step away to the
//! blocks around. A garrisoned building counts by its occupants, each worth
//! `[General] ThreatPerOccupant`.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Not connected yet: no path search reads the threat map"
    )
)]

use std::collections::HashMap;

use super::threat::{SIDE_MAX, SIDE_SLOTS};

/// Map cell (x, y).
pub(super) type HouseCell = (i32, i32);

/// A block is 4×4 cells.
const BUCKET_SHIFT: i32 = 2;
/// Threat of one occupant without a `ThreatPerOccupant` key.
pub(super) const DEFAULT_THREAT_PER_OCCUPANT: i32 = 10;

#[inline]
fn threat_bucket(cell: HouseCell) -> HouseCell {
    (cell.0 >> BUCKET_SHIFT, cell.1 >> BUCKET_SHIFT)
}

#[inline]
fn slot_key(bucket: HouseCell) -> u32 {
    ((bucket.1 as u32 & 0xffff) << 16) | (bucket.0 as u32 & 0xffff)
}

/// What one living unit or building adds to the maps of hostile houses.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FieldContribution {
    pub id: u32,
    /// House that owns the object.
    pub source: u8,
    pub cell: HouseCell,
    /// See [`SpatialThreat::value_of`].
    pub value: i32,
    pub building: bool,
}

/// The houses that keep a map, and who is allied with whom.
#[derive(Clone, Copy)]
pub(super) struct Viewers<'a> {
    pub houses: &'a [u8],
    pub allied: &'a dyn Fn(u8, u8) -> bool,
}

#[derive(Clone, Copy, Debug)]
struct Published {
    id: u32,
    source: u8,
    bucket: HouseCell,
    value: i32,
    building: bool,
}

impl From<FieldContribution> for Published {
    fn from(entry: FieldContribution) -> Self {
        Self {
            id: entry.id,
            source: entry.source,
            bucket: threat_bucket(entry.cell),
            value: entry.value,
            building: entry.building,
        }
    }
}

/// The map of one house.
#[derive(Clone, Debug, Default)]
struct HouseGrid {
    owner: u8,
    revision: u32,
    /// Threat by [`slot_key`]. Blocks without threat are absent.
    values: HashMap<u32, i32>,
}

/// Threat maps with the objects that they are made of.
#[derive(Clone, Debug)]
pub(super) struct SpatialThreat {
    published: Vec<Published>,
    /// Object id → place in `published`.
    id_index: HashMap<u32, usize>,
    /// One map for each house that has received a contribution.
    grids: Vec<HouseGrid>,
    /// Order of [`Self::rebuild`], kept for its capacity.
    order_buf: Vec<usize>,
    threat_per_occupant: i32,
    revision: u32,
}

impl Default for SpatialThreat {
    fn default() -> Self {
        Self {
            published: Vec::new(),
            id_index: HashMap::new(),
            grids: Vec::new(),
            order_buf: Vec::new(),
            threat_per_occupant: DEFAULT_THREAT_PER_OCCUPANT,
            revision: 0,
        }
    }
}

impl SpatialThreat {
    pub(super) fn with_threat_per_occupant(mut self, v: i32) -> Self {
        self.threat_per_occupant = v.max(0);
        self
    }

    /// Threat of one object. `occupants` is the garrison of a building.
    pub(super) fn value_of(&self, posed: i32, occupants: u32) -> i32 {
        if occupants > 0 {
            (occupants as i32).saturating_mul(self.threat_per_occupant)
        } else {
            posed.max(0)
        }
    }

    /// Changes whenever the map of `owner` changes.
    pub(super) fn revision(&self, owner: u8) -> u32 {
        self.grids
            .iter()
            .find(|g| g.owner == owner)
            .map_or(0, |g| g.revision)
    }

    /// Threat that `owner` meets at a cell.
    pub(super) fn at(&self, owner: u8, tile: HouseCell) -> i32 {
        let key = slot_key(threat_bucket(tile));
        self.grids
            .iter()
            .find(|g| g.owner == owner)
            .and_then(|g| g.values.get(&key).copied())
            .unwrap_or(0)
    }

    /// Add an object, or replace what it added before.
    pub(super) fn publish(&mut self, entry: FieldContribution, viewers: Viewers<'_>) {
        self.withdraw(entry.id, viewers);
        self.publish_fresh(entry, viewers);
    }

    /// Add an object that is not on the maps yet.
    pub(super) fn publish_fresh(&mut self, entry: FieldContribution, viewers: Viewers<'_>) {
        if entry.value <= 0 {
            return;
        }
        let entry = Published::from(entry);
        self.id_index.insert(entry.id, self.published.len());
        self.published.push(entry);
        self.distribute(entry, entry.value, viewers);
    }

    pub(super) fn withdraw(&mut self, id: u32, viewers: Viewers<'_>) {
        let Some(i) = self.id_index.remove(&id) else {
            return;
        };
        let entry = self.published.swap_remove(i);
        if let Some(moved) = self.published.get(i) {
            self.id_index.insert(moved.id, i);
        }
        self.distribute(entry, -entry.value, viewers);
    }

    /// Follow a unit to another cell. Nothing changes within the same block.
    pub(super) fn move_to(&mut self, entry: FieldContribution, viewers: Viewers<'_>) {
        let Some(&i) = self.id_index.get(&entry.id) else {
            return;
        };
        let prev = self.published[i];
        if !prev.building && threat_bucket(entry.cell) != prev.bucket {
            self.publish(entry, viewers);
        }
    }

    /// Compute the map of one house again, for example after a change of alliance.
    pub(super) fn rebuild(&mut self, owner: u8, allied: &dyn Fn(u8, u8) -> bool) {
        debug_assert!(owner <= SIDE_MAX, "owner out of range: {owner}");
        let gi = self.ensure_grid(owner);
        self.grids[gi].values.clear();
        self.revision = self.revision.wrapping_add(1);
        self.grids[gi].revision = self.revision;
        // Higher ids first, independent of the order in which they were added.
        self.order_buf.clear();
        self.order_buf.extend(0..self.published.len());
        self.order_buf
            .sort_by_key(|&i| std::cmp::Reverse(self.published[i].id));
        for i in 0..self.order_buf.len() {
            let e = self.published[self.order_buf[i]];
            if e.source != owner && !allied(owner, e.source) {
                self.adjust(gi, e.bucket, e.value);
            }
        }
    }

    pub(super) fn rebuild_all(&mut self, viewers: Viewers<'_>) {
        for &owner in viewers.houses {
            self.rebuild(owner, viewers.allied);
        }
    }

    /// Take over a list that several houses share, and compute the map of `owner`.
    pub(super) fn adopt_published(
        &mut self,
        entries: &[FieldContribution],
        owner: u8,
        allied: &dyn Fn(u8, u8) -> bool,
    ) {
        self.clear();
        for &entry in entries.iter().filter(|e| e.value > 0) {
            self.id_index.insert(entry.id, self.published.len());
            self.published.push(entry.into());
        }
        self.rebuild(owner, allied);
    }

    fn distribute(&mut self, entry: Published, value: i32, viewers: Viewers<'_>) {
        for &owner in viewers.houses {
            if owner == entry.source || (viewers.allied)(owner, entry.source) {
                continue;
            }
            let gi = self.ensure_grid(owner);
            self.adjust(gi, entry.bucket, value);
        }
    }

    fn ensure_grid(&mut self, owner: u8) -> usize {
        if let Some(i) = self.grids.iter().position(|g| g.owner == owner) {
            return i;
        }
        debug_assert!(self.grids.len() < SIDE_SLOTS, "more maps than houses");
        self.grids.push(HouseGrid {
            owner,
            ..HouseGrid::default()
        });
        self.grids.len() - 1
    }

    /// Add `value` to a block, and half of it for each step away to the blocks
    /// around. A negative value takes it back. No block goes below zero.
    fn adjust(&mut self, gi: usize, bucket: HouseCell, value: i32) {
        use std::collections::hash_map::Entry;
        let mut changed = false;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let part = value.abs() >> (dx.abs() + dy.abs());
                if part == 0 {
                    continue;
                }
                let delta = if value < 0 { -part } else { part };
                let key = slot_key((bucket.0 + dx, bucket.1 + dy));
                match self.grids[gi].values.entry(key) {
                    Entry::Occupied(mut cell) => {
                        let next = cell.get().saturating_add(delta).max(0);
                        if next != *cell.get() {
                            changed = true;
                            if next == 0 {
                                cell.remove();
                            } else {
                                *cell.get_mut() = next;
                            }
                        }
                    }
                    Entry::Vacant(cell) if delta > 0 => {
                        cell.insert(delta);
                        changed = true;
                    }
                    Entry::Vacant(_) => {}
                }
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
            self.grids[gi].revision = self.revision;
        }
    }

    /// Forget all objects and maps. The threat of an occupant stays.
    pub(super) fn clear(&mut self) {
        self.published.clear();
        self.id_index.clear();
        self.grids.clear();
        self.order_buf.clear();
        self.revision = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: Viewers<'static> = Viewers {
        houses: &[1],
        allied: &|_, _| false,
    };

    /// A unit of house 0.
    fn unit(id: u32, cell: HouseCell, value: i32) -> FieldContribution {
        FieldContribution {
            id,
            cell,
            value,
            ..FieldContribution::default()
        }
    }

    #[test]
    fn sparse_threat_keeps_more_than_a_thousand_buckets_and_clears_them() {
        let mut grid = SpatialThreat::default();
        let owner = grid.ensure_grid(1);
        for i in 0..144 {
            let cell = ((i % 12) * 4, (i / 12) * 4);
            grid.adjust(owner, cell, 40);
        }
        assert_eq!(grid.grids[owner].values.len(), 144 * 9);
        assert_eq!(grid.at(1, (176, 176)), 40);
        for i in 0..144 {
            grid.adjust(owner, ((i % 12) * 4, (i / 12) * 4), -40);
        }
        assert!(grid.grids[owner].values.is_empty());
    }

    #[test]
    fn spatial_falloff_neighbours_and_withdraw() {
        let mut s = SpatialThreat::default();
        s.publish(unit(10, (8, 8), 16), HOSTILE);
        assert_eq!(s.at(1, (8, 8)), 16);
        assert_eq!(s.at(1, (4, 8)), 8, "one block away");
        assert_eq!(s.at(1, (4, 4)), 4, "one block away on both axes");
        assert_eq!(s.at(1, (0, 8)), 0, "two blocks away");
        s.withdraw(10, HOSTILE);
        assert_eq!(s.at(1, (8, 8)), 0);
    }

    #[test]
    fn garrison_uses_threat_per_occupant() {
        let mut s = SpatialThreat::default().with_threat_per_occupant(15);
        let garrison = FieldContribution {
            building: true,
            ..unit(3, (0, 0), s.value_of(99, 2))
        };
        s.publish(garrison, HOSTILE);
        assert_eq!(s.at(1, (0, 0)), 30);
        assert_eq!(s.value_of(99, 0), 99, "an empty building counts by itself");
    }

    #[test]
    fn publish_keeps_more_than_sixty_four_entries() {
        let mut s = SpatialThreat::default();
        for i in 0..96u32 {
            s.publish(unit(i + 1, (i as i32 * 4, 0), 4), HOSTILE);
        }
        assert_eq!(s.published.len(), 96);
        assert!(s.at(1, (0, 0)) > 0);
        assert!(s.at(1, (380, 0)) > 0);
    }

    #[test]
    fn publish_fresh_and_adopt_skip_duplicate_scans() {
        let mut s = SpatialThreat::default();
        s.publish_fresh(unit(10, (8, 8), 16), HOSTILE);
        s.publish_fresh(unit(11, (20, 8), 8), HOSTILE);
        assert_eq!(s.published.len(), 2);
        assert_eq!(s.at(1, (8, 8)), 16);
        s.withdraw(10, HOSTILE);
        assert_eq!(s.published.len(), 1);
        assert_eq!(s.at(1, (8, 8)), 0);

        let entries = [
            unit(20, (4, 4), 12),
            FieldContribution {
                source: 2,
                building: true,
                ..unit(21, (40, 4), 9)
            },
        ];
        let mut seat = SpatialThreat::default();
        seat.adopt_published(&entries, 1, HOSTILE.allied);
        assert_eq!(seat.at(1, (4, 4)), 12);
        assert_eq!(seat.at(1, (40, 4)), 9);
    }

    #[test]
    fn grids_support_many_viewer_seats() {
        let mut s = SpatialThreat::default();
        let houses: Vec<u8> = (1..=24).collect();
        let viewers = Viewers {
            houses: &houses,
            ..HOSTILE
        };
        s.publish(unit(1, (8, 8), 16), viewers);
        for &owner in &houses {
            assert_eq!(s.at(owner, (8, 8)), 16, "house {owner}");
        }
    }

    #[test]
    fn rebuild_order_buf_and_slot_keys_stay_consistent() {
        let mut s = SpatialThreat::default();
        // Many objects in a few blocks share the same keys.
        for i in 0..48u32 {
            s.publish(unit(100 - i, (8 + (i as i32 % 3), 8), 4), HOSTILE);
        }
        let before = s.at(1, (8, 8));
        assert_eq!(before, 48 * 4);
        s.rebuild(1, HOSTILE.allied);
        assert_eq!(s.at(1, (8, 8)), before, "same map after a rebuild");
        s.withdraw(100, HOSTILE);
        let after = s.at(1, (8, 8));
        assert!(after < before);
        s.rebuild(1, HOSTILE.allied);
        assert_eq!(s.at(1, (8, 8)), after);
    }

    #[test]
    fn units_move_their_threat_and_new_allies_take_it_away() {
        let mut s = SpatialThreat::default();
        s.publish(unit(5, (8, 8), 16), HOSTILE);
        let start = s.revision(1);
        s.move_to(unit(5, (9, 11), 16), HOSTILE);
        assert_eq!(s.revision(1), start, "still in the same block");
        s.move_to(unit(5, (40, 8), 16), HOSTILE);
        assert_ne!(s.revision(1), start);
        assert_eq!((s.at(1, (8, 8)), s.at(1, (40, 8))), (0, 16));
        s.rebuild_all(Viewers {
            allied: &|_, _| true,
            ..HOSTILE
        });
        assert_eq!(s.at(1, (40, 8)), 0);
    }
}
