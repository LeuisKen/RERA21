//! Ground infantry can finish their own body sequence after the lethal hit.
//! They cannot be targeted, block a path, or receive orders. A passing
//! jumpjet still clears the body until its final object visit.

use super::{Battle, SyncStamp};
use alloc::{collections::BTreeMap, vec::Vec};

#[derive(Default)]
pub(super) struct InfantryEnds {
    frames: BTreeMap<u16, [u16; 4]>,
    active: Vec<Body>,
    clearance: GroundBodies,
}

#[derive(Default)]
struct GroundBodies {
    counts: BTreeMap<usize, u32>,
    // Retirement is batched before movement. Only flyers visited before the
    // last departing body in a cell still see it on the same simulation step.
    departed: BTreeMap<usize, (u64, u32)>,
}

impl GroundBodies {
    fn remove(&mut self, body: &Body) {
        let Some(cell) = body.cell else {
            return;
        };
        let Some(count) = self.counts.get_mut(&cell) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            self.counts.remove(&cell);
            self.departed.insert(cell, (body.visit, body.id));
        }
    }
}

struct Body {
    id: u32,
    key: u16,
    visit: u64,
    end: u32,
    cell: Option<usize>,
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
        let (cx, cy) = ((x + 128).div_euclid(256), (y + 128).div_euclid(256));
        let wet = !deck && self.cell_is_water(cx, cy);
        let count = frames[usize::from(code - 1) + 2 * usize::from(wet)];
        if count == 0 {
            return;
        }
        let cell = if deck { None } else { self.cell_index(cx, cy) };
        if let Some(c) = cell {
            *self.infantry_ends.clearance.counts.entry(c).or_default() += 1;
        }
        let visit = self.agents[i].activation;
        self.infantry_ends.active.push(Body {
            id: unit.id,
            key,
            visit,
            cell,
            end: self.tick.saturating_add(count.into()),
        });
    }

    pub(super) fn clears_infantry_body(&self, ui: usize, cell: usize) -> bool {
        let ground = &self.infantry_ends.clearance;
        ground.counts.contains_key(&cell)
            || ground
                .departed
                .get(&cell)
                .is_some_and(|&last| (self.agents[ui].activation, self.units[ui].id) < last)
    }

    pub(super) fn advance_infantry_ends(&mut self) {
        self.infantry_ends.clearance.departed.clear();
        if !self.infantry_ends.active.iter().any(|b| b.end <= self.tick) {
            return;
        }
        if self.infantry_ends.active.len() == 1 {
            self.infantry_ends
                .clearance
                .remove(&self.infantry_ends.active[0]);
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
        let ground = &mut self.infantry_ends.clearance;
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
            ground.remove(b);
            removed = Some(slot);
            false
        });
        live.clear();
        self.order_bank.visit_order = live;
    }

    pub(super) fn stamp_infantry_ends(&self, stamp: &mut SyncStamp) {
        let departed = &self.infantry_ends.clearance.departed;
        if self.infantry_ends.active.is_empty() && departed.is_empty() {
            return;
        }
        stamp.word(self.infantry_ends.active.len() as u32);
        for b in &self.infantry_ends.active {
            stamp.word(b.id);
            stamp.word(b.key.into());
            stamp.word(b.end);
            stamp.word(b.visit as u32);
            stamp.word((b.visit >> 32) as u32);
            stamp.optional(b.cell.map(|cell| cell as u32));
        }
        stamp.word(departed.len() as u32);
        for (&cell, &(visit, id)) in departed {
            stamp.word(cell as u32);
            stamp.wide(visit);
            stamp.word(id);
        }
    }
}
