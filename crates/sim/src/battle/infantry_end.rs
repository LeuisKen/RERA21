//! Ground infantry can finish their own body sequence after the lethal hit.
//! They are no longer targets, occupants, or units available for orders.

use super::{Battle, SyncStamp};
use alloc::{collections::BTreeMap, vec::Vec};

#[derive(Default)]
pub(super) struct InfantryEnds {
    frames: BTreeMap<u16, [u16; 4]>,
    active: Vec<Body>,
}

struct Body {
    id: u32,
    key: u16,
    visit: u64,
    end: u32,
}

impl Battle {
    /// Die1, Die2 and their water variants, from the infantry body sequence.
    pub fn set_infantry_end_frames(&mut self, key: u16, frames: [u16; 4]) {
        if self.campaign && key != 0 && frames != [0; 4] {
            self.infantry_ends.frames.insert(key, frames);
        }
    }

    /// Objects still counted by the scenario, but absent from the living roster.
    pub fn retiring_infantry(&self) -> impl Iterator<Item = (u32, u16)> + '_ {
        self.infantry_ends.active.iter().map(|b| (b.id, b.key))
    }

    pub(super) fn start_infantry_end(
        &mut self,
        i: usize,
        code: u8,
        [x, y, _]: [i32; 3],
        deck: bool,
    ) {
        if !self.campaign || !matches!(code, 1 | 2) {
            return;
        }
        let key = self.abilities.rows.get(i).map_or(0, |r| r.type_key);
        let Some(frames) = self.infantry_ends.frames.get(&key) else {
            return;
        };
        let unit = self.units[i];
        let wet = !deck && self.cell_is_water((x + 128).div_euclid(256), (y + 128).div_euclid(256));
        let count = frames[usize::from(code - 1) + 2 * usize::from(wet)];
        if count == 0 {
            return;
        }
        let visit = self.agents[i].activation;
        self.infantry_ends.active.push(Body {
            id: unit.id,
            key,
            visit,
            end: self.tick.saturating_add(count.into()),
        });
    }

    pub(super) fn advance_infantry_ends(&mut self) {
        if !self.infantry_ends.active.iter().any(|b| b.end <= self.tick) {
            return;
        }
        if self.infantry_ends.active.len() == 1 {
            self.infantry_ends.active.clear();
            return;
        }

        // Removing an object moves its direct successor into the slot just
        // visited. A living object between two bodies absorbs that missed visit.
        let mut live = self.take_active_visits();
        self.infantry_ends
            .active
            .sort_unstable_by_key(|b| (b.visit, b.id));
        let mut removed = None;
        let mut cursor = 0;
        self.infantry_ends.active.retain_mut(|b| {
            let slot = (b.visit, b.id);
            while cursor < live.len() && live[cursor] < slot {
                cursor += 1;
            }
            if let Some(previous) = removed.take()
                && (cursor == 0 || live[cursor - 1] < previous)
            {
                b.end = b.end.saturating_add(1);
                return true;
            }
            if self.tick < b.end {
                return true;
            }
            removed = Some(slot);
            false
        });
        live.clear();
        self.order_bank.visit_order = live;
    }

    pub(super) fn stamp_infantry_ends(&self, stamp: &mut SyncStamp) {
        if self.infantry_ends.active.is_empty() {
            return;
        }
        stamp.word(self.infantry_ends.active.len() as u32);
        for b in &self.infantry_ends.active {
            stamp.word(b.id);
            stamp.word(b.key.into());
            stamp.word(b.end);
            stamp.word(b.visit as u32);
            stamp.word((b.visit >> 32) as u32);
        }
    }
}
