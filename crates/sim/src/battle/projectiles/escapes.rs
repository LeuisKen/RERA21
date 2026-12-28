//! A survivor enters the object list after the effects already created by
//! the blast. Keep only its first unbroken stride in that order. Ordinary
//! movement, idle crew and new orders use the normal mobile visit.

use super::{
    super::{Order, SyncStamp, maneuvers::Maneuver},
    Battle, Projectiles,
};

#[derive(Clone, Copy)]
pub(super) struct Escape {
    unit: u32,
    after: u64,
    flights: usize,
}

impl Battle {
    /// Append-only unit IDs and effect IDs keep both lookups and visits ordered.
    pub(in crate::battle) fn queue_crew_stride(&mut self, unit: u32, after: u64) {
        let p = &mut self.projectiles;
        if let Ok(i) = p.animations.binary_search_by_key(&after, |a| a.id) {
            p.escapes.push(Escape {
                unit,
                after,
                flights: p.animations[i].before,
            });
        }
    }

    fn on_crew_stride(&self, ui: usize) -> bool {
        let a = &self.agents[ui];
        let u = &self.units[ui];
        a.move_cooldown != 0
            && a.maneuver == Maneuver::WalkMove
            && a.order == (Order::Move { x: u.x, y: u.y })
            && u.hp > 0
    }

    pub(in crate::battle) fn deferred_crew_stride(&self, ui: usize) -> bool {
        let rows = &self.projectiles.escapes;
        !rows.is_empty()
            && self.on_crew_stride(ui)
            && rows
                .binary_search_by_key(&self.units[ui].id, |r| r.unit)
                .is_ok()
    }

    pub(super) fn stamp_crew_strides(&self, stamp: &mut SyncStamp) {
        // Death or embarkation can compact the roster after the effect pass.
        // Preserve the read/write cursor and hash only surviving visits.
        let p = &self.projectiles;
        let active = p.escapes.iter().filter(|row| {
            self.index_of(row.unit).is_some_and(|ui| {
                self.units[ui].hp > 0
                    && (self.agents[ui].move_cooldown == 0 || self.on_crew_stride(ui))
            })
        });
        let count = active.clone().count();
        if count == 0 {
            return;
        }
        stamp.word(count as u32);
        let mut after = 0;
        for row in active {
            after = row.after;
            stamp.word(row.unit);
            stamp.wide(row.after);
            stamp.word(row.flights as u32);
        }
        for fx in p.animations.iter().take_while(|fx| fx.id <= after) {
            stamp.wide(fx.id);
            fx.stamp_timing(stamp);
        }
    }
}

#[derive(Default)]
pub(super) struct Pass {
    read: usize,
    write: usize,
}

impl Pass {
    pub(super) fn due(&self, p: &Projectiles, read: usize, fx: usize) -> bool {
        p.escapes.get(self.read).is_some_and(|row| {
            row.flights <= read && p.animations.get(fx).is_none_or(|a| a.id > row.after)
        })
    }

    pub(super) fn visit(
        &mut self,
        battle: &mut Battle,
        flights: usize,
        fx: usize,
        skipped: &mut usize,
    ) {
        let mut row = battle.projectiles.escapes[self.read];
        self.read += 1;
        let Some(ui) = battle.index_of(row.unit) else {
            return;
        };
        if !battle.on_crew_stride(ui) {
            return;
        }
        let displaced = battle.missed_contact_visit(row.unit);
        if *skipped != 0 {
            *skipped -= 1;
            // A contact skip has already postponed this same stride.
            if !displaced {
                let m = &mut battle.agents[ui].motion;
                m.walk_arrival = m.walk_arrival.saturating_add(1);
            }
        } else if !displaced {
            battle.advance_move_clock(ui);
            battle.visit_walk_move(ui);
        }
        // Once no older effects or rounds remain the next mobile pass has
        // the same visit order. No permanent marker follows the unit.
        if (fx != 0 || flights != 0) && battle.on_crew_stride(ui) {
            row.flights = flights;
            battle.projectiles.escapes[self.write] = row;
            self.write += 1;
        }
    }

    pub(super) fn finish(self, p: &mut Projectiles) {
        p.escapes.truncate(self.write);
    }
}
