//! Two-point relocation. The source freezes first. Arrival recovery is
//! independent of that timer and belongs to each unit.
use std::collections::HashMap;

use rera21_sim::battle::{Battle, KIND_BASE, KIND_INFANTRY, LocomotorKind};

use super::super::UnitMeta;
use super::powers::{CELL_3X3, Powers};
use crate::rules::Rules;

// Blast, arm the departure timer on the next visit, expire it after
// 60 ticks, then process the departure on the following visit.
const DEPARTURE_TICKS: u32 = 1 + Battle::CHRONO_TRANSIT_TICKS;

#[derive(Clone, Debug, Default)]
pub(super) struct ChronoGlobals {
    pub delay: u32,
}

struct Pending {
    id: u32,
    slot: usize,
    destination: (i32, i32),
}

pub(super) struct ChronoEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    x2: i32,
    y2: i32,
    recovery: u32,
    settle_at: Option<u32>,
    pending: Vec<Pending>,
}

impl ChronoEffect {
    pub(super) fn new(side: u8, x: i32, y: i32, x2: i32, y2: i32, recovery: u32) -> Self {
        Self {
            side,
            x,
            y,
            x2,
            y2,
            recovery,
            settle_at: None,
            pending: Vec::new(),
        }
    }

    /// Both blast animations belong to the field, even on an empty source.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        powers: &mut Powers,
        missile_spawn: &HashMap<String, bool>,
    ) -> bool {
        let tick = battle.tick_count();
        let Some(settle_at) = self.settle_at else {
            battle.chrono_blast(self.side, self.x, self.y, false);
            battle.chrono_blast(self.side, self.x2, self.y2, true);
            let settle_at = tick.saturating_add(DEPARTURE_TICKS);
            self.settle_at = Some(settle_at);
            let until = settle_at.saturating_add(1);
            // One stable roster pass. A kill marks HP here; compaction is a
            // separate simulation phase. No grid-wide scan per selected cell.
            for i in 0..battle.units().len() {
                let u = battle.units()[i];
                if u.hp <= 0
                    || u.kind == KIND_BASE
                    || u.x.abs_diff(self.x) > 1
                    || u.y.abs_diff(self.y) > 1
                    || !powers.allows_hit(u.id, tick)
                    || !battle.chrono_eligible(u.id)
                {
                    continue;
                }
                let Some(slot) = CELL_3X3
                    .iter()
                    .position(|&offset| offset == (u.x - self.x, u.y - self.y))
                else {
                    continue;
                };
                let type_id = meta
                    .get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .unwrap_or("");
                if missile_spawn
                    .keys()
                    .any(|name| name.eq_ignore_ascii_case(type_id))
                {
                    continue;
                }
                let can_teleport = rules.get(type_id).is_some_and(|t| {
                    t.locomotor == Some(LocomotorKind::Chrono)
                        || rules.abilities(t.index).is_some_and(|a| a.teleporter)
                });
                if (u.kind == KIND_INFANTRY || battle.power_organic(u.id)) && !can_teleport {
                    battle.power_destroy(u.id, 0);
                    continue;
                }
                battle.power_clear_orders(u.id);
                powers.set_warped(u.id, until);
                battle.power_arm_invulnerable(u.id, until);
                self.pending.push(Pending {
                    id: u.id,
                    slot,
                    destination: (self.x2 + u.x - self.x, self.y2 + u.y - self.y),
                });
            }
            // Freeze the completed snapshot. A swimmer ejected by the field
            // must not join the transfer just because it has a later roster ID.
            for entry in &self.pending {
                battle.hold_chrono(entry.id, until);
            }
            self.pending.sort_unstable_by_key(|p| (p.slot, p.id));
            return self.pending.is_empty();
        };
        if tick < settle_at {
            return false;
        }
        let retry_delay = (tick > settle_at).then_some(self.recovery);
        self.pending.retain_mut(|p| {
            powers.clear_warped(p.id);
            battle.power_clear_invulnerable(p.id);
            let (x, y) = p.destination;
            let Some(next) = battle.settle_chrono(p.id, x, y, retry_delay) else {
                return false;
            };
            p.destination = next;
            let until = tick.saturating_add(2);
            battle.hold_chrono(p.id, until);
            powers.set_warped(p.id, until);
            battle.power_arm_invulnerable(p.id, until);
            true
        });
        self.pending.is_empty()
    }
}
