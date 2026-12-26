//! Destinations and landing sites are exclusive. Aircraft passing through a
//! column retain separate positions and remain visible to area queries.
use super::Battle;
use alloc::collections::btree_map::Entry;

impl Battle {
    pub(super) fn claim_air_mark(&mut self, cell: usize, mut mark: u32) {
        let mut head = match self.air_occ.entry(cell) {
            Entry::Vacant(slot) => {
                slot.insert(mark);
                return;
            }
            Entry::Occupied(slot) => slot,
        };
        let primary = head.get_mut();
        if *primary == mark {
            return;
        }
        // Keep a parked aircraft accessible to its airfield. Within the
        // flight layer the highest roster mark represents the column, even
        // after a full occupancy rebuild in stable id order.
        let key = |m: u32| {
            let a = &self.agents[m as usize - 1];
            (
                a.motion.air_height == 0 && a.motion.jet == 0 && a.naval.rocket_key == 0,
                m,
            )
        };
        if key(mark) > key(*primary) {
            core::mem::swap(primary, &mut mark);
        }
        let stack = self.air_transit.entry(cell).or_default();
        if let Err(pos) = stack.binary_search(&mark) {
            stack.insert(pos, mark);
        }
    }

    pub(super) fn release_air_mark(&mut self, cell: usize, leaving: u32) {
        let Entry::Occupied(mut head) = self.air_occ.entry(cell) else {
            return;
        };
        if let Entry::Occupied(mut slot) = self.air_transit.entry(cell) {
            let stack = slot.get_mut();
            if *head.get() == leaving {
                *head.get_mut() = stack.pop().expect("nonempty transit column");
            } else if let Ok(pos) = stack.binary_search(&leaving) {
                stack.remove(pos);
            }
            if stack.is_empty() {
                slot.remove();
            }
        } else if *head.get() == leaving {
            head.remove();
        }
    }
}
