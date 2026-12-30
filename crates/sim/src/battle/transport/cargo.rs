//! Limbo keeps boarding order. The two sorted tables hold only keys and
//! dense row numbers, even when scenario IDs are sparse. A carrier's range
//! is in boarding order so both weapon ports and LIFO exits can use it.
use super::{Admission, Agent, CargoEntry, Unit};
use alloc::vec::Vec;
use core::ops::{Index, IndexMut};

#[derive(Default)]
pub(super) struct Cargo {
    rows: Vec<CargoEntry>,
    by_id: Vec<(u32, u32)>,
    by_carrier: Vec<(u32, u32)>,
}

pub(super) struct Loss {
    pub first_slot: u32,
    pub carrier: u32,
    pub cell: (i32, i32, u8),
}

impl Cargo {
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(super) fn iter(&self) -> core::slice::Iter<'_, CargoEntry> {
        self.rows.iter()
    }

    pub(super) fn iter_mut(&mut self) -> core::slice::IterMut<'_, CargoEntry> {
        self.rows.iter_mut()
    }

    pub(super) fn slot(&self, id: u32) -> Option<usize> {
        let i = self.by_id.binary_search_by_key(&id, |e| e.0).ok()?;
        Some(self.by_id[i].1 as usize)
    }

    pub(super) fn rider(&self, id: u32) -> Option<&CargoEntry> {
        Some(&self.rows[self.slot(id)?])
    }

    pub(super) fn rider_mut(&mut self, id: u32) -> Option<&mut CargoEntry> {
        let slot = self.slot(id)?;
        Some(&mut self.rows[slot])
    }

    pub(super) fn max_id(&self) -> Option<u32> {
        self.by_id.last().map(|e| e.0)
    }

    pub(super) fn max_passenger_id(&self) -> Option<u32> {
        self.by_id.iter().rev().find_map(|&(id, slot)| {
            (self.rows[slot as usize].admission != Admission::Depot).then_some(id)
        })
    }

    fn seats(&self, carrier: u32) -> core::ops::Range<usize> {
        let start = self.by_carrier.partition_point(|e| e.0 < carrier);
        let len = self.by_carrier[start..].partition_point(|e| e.0 == carrier);
        start..start + len
    }

    /// Snapshot each host once, before any evacuation can reshuffle the roster.
    pub(super) fn refresh_positions(&mut self, units: &[Unit], agents: &[Agent]) -> Vec<Loss> {
        let mut dying = Vec::new();
        for seats in self.by_carrier.chunk_by(|a, b| a.0 == b.0) {
            let (carrier, first_slot) = seats[0];
            let Some(i) = Unit::index_in_sorted(units, carrier) else {
                continue;
            };
            let host = units[i];
            let cell = (host.x, host.y, agents[i].mobility);
            if host.hp <= 0 {
                dying.push(Loss {
                    first_slot,
                    carrier,
                    cell,
                });
                continue;
            }
            for &(_, slot) in seats {
                let e = &mut self.rows[slot as usize];
                (e.last_x, e.last_y, e.last_mobility) = cell;
            }
        }
        dying
    }

    /// Carrier IDs may now be absent, so use the first rider's cached cell.
    pub(super) fn missing_hosts(&self, units: &[Unit]) -> Vec<Loss> {
        let mut missing = Vec::new();
        for seats in self.by_carrier.chunk_by(|a, b| a.0 == b.0) {
            let (carrier, first_slot) = seats[0];
            if Unit::index_in_sorted(units, carrier).is_some_and(|i| units[i].hp > 0) {
                continue;
            }
            let e = &self.rows[first_slot as usize];
            missing.push(Loss {
                first_slot,
                carrier,
                cell: (e.last_x, e.last_y, e.last_mobility),
            });
        }
        missing
    }

    pub(super) fn slots(&self, carrier: u32) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.by_carrier[self.seats(carrier)]
            .iter()
            .map(|e| e.1 as usize)
    }

    pub(super) fn passenger_groups(
        &self,
    ) -> impl Iterator<Item = (u32, impl Iterator<Item = &Unit>)> {
        let rows = &self.rows;
        self.by_carrier
            .chunk_by(|a, b| a.0 == b.0)
            .map(move |seats| {
                let passengers = seats.iter().filter_map(move |&(_, slot)| {
                    let entry = &rows[slot as usize];
                    (entry.admission != Admission::Depot).then_some(&entry.unit)
                });
                (seats[0].0, passengers)
            })
    }

    pub(super) fn first(&self, carrier: u32) -> Option<&CargoEntry> {
        self.slots(carrier).next().map(|slot| &self.rows[slot])
    }

    pub(super) fn last_slot(&self, carrier: u32) -> Option<usize> {
        self.slots(carrier).next_back()
    }

    pub(super) fn last_passenger(&self, carrier: u32) -> Option<usize> {
        self.slots(carrier)
            .rfind(|&i| self.rows[i].admission != Admission::Depot)
    }

    pub(super) fn occupied_size(&self, carrier: u32) -> u32 {
        self.slots(carrier).fold(0u32, |sum, i| {
            sum.saturating_add(u32::from(self.rows[i].size))
        })
    }

    pub(super) fn visit_reverse_mut(
        &mut self,
        carrier: u32,
        mut visit: impl FnMut(&mut CargoEntry),
    ) {
        for &(_, slot) in self.by_carrier[self.seats(carrier)].iter().rev() {
            visit(&mut self.rows[slot as usize]);
        }
    }

    pub(super) fn push(&mut self, entry: CargoEntry) {
        let slot = u32::try_from(self.rows.len()).expect("one row per unit id");
        let id = entry.unit.id;
        let carrier = entry.carrier_id;
        let i = self.by_id.partition_point(|e| e.0 < id);
        debug_assert!(self.by_id.get(i).is_none_or(|e| e.0 != id));
        let end = self.by_carrier.partition_point(|e| e.0 <= carrier);
        self.by_id.insert(i, (id, slot));
        self.by_carrier.insert(end, (carrier, slot));
        self.rows.push(entry);
    }

    pub(super) fn extend(&mut self, manifest: Vec<CargoEntry>) {
        self.rows.reserve(manifest.len());
        self.by_id.reserve(manifest.len());
        self.by_carrier.reserve(manifest.len());
        for entry in manifest {
            self.push(entry);
        }
    }

    /// A script may remove a whole house in one action. Compact all rows
    /// together and return the affected hosts for independent mount refresh.
    /// IDs have already been checked for membership and deduplicated.
    pub(super) fn discard(&mut self, ids: &[u32]) -> Vec<u32> {
        let mut removed: Vec<u32> = ids
            .iter()
            .map(|&id| self.slot(id).expect("listed rider") as u32)
            .collect();
        removed.sort_unstable();
        let mut old = 0;
        let mut next = removed.iter().copied().peekable();
        self.rows.retain(|_| {
            let keep = next.next_if_eq(&old).is_none();
            old += 1;
            keep
        });

        let remap = |slot: &mut u32| match removed.binary_search(slot) {
            Ok(_) => false,
            Err(before) => {
                *slot -= before as u32;
                true
            }
        };
        self.by_id.retain_mut(|(_, slot)| remap(slot));
        let mut affected = Vec::new();
        self.by_carrier.retain_mut(|(carrier, slot)| {
            let keep = remap(slot);
            if !keep && affected.last() != Some(&*carrier) {
                affected.push(*carrier);
            }
            keep
        });
        affected
    }

    pub(super) fn remove(&mut self, slot: usize) -> CargoEntry {
        let entry = self.rows.remove(slot);
        let slot = slot as u32;
        let i = self
            .by_id
            .binary_search(&(entry.unit.id, slot))
            .expect("cargo id");
        let j = self
            .by_carrier
            .binary_search(&(entry.carrier_id, slot))
            .expect("cargo seat");
        self.by_id.remove(i);
        self.by_carrier.remove(j);
        // Ordered removal shifts the suffix. Patch row numbers in the
        // compact tables. Popping the tail needs no remap.
        if (slot as usize) < self.rows.len() {
            for index in [&mut self.by_id, &mut self.by_carrier] {
                for (_, row) in index {
                    *row -= u32::from(*row > slot);
                }
            }
        }
        entry
    }
}

impl Index<usize> for Cargo {
    type Output = CargoEntry;

    fn index(&self, slot: usize) -> &Self::Output {
        &self.rows[slot]
    }
}

impl IndexMut<usize> for Cargo {
    fn index_mut(&mut self, slot: usize) -> &mut Self::Output {
        &mut self.rows[slot]
    }
}
