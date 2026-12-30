//! Per-house power surplus and factory counts for campaign events 17 / 30 / 58.
//! Observation reuses one vec keyed by population slot; matching never invents houses.
//! `conditions_met` requires a completed `observe_grid` this advance; incomplete
//! rules lookups keep the predicates false (never a false positive win).

use rera21_sim::battle::{Battle, KIND_BASE};

use super::Mission;
use crate::rules::Techno;

#[derive(Clone, Copy, Default)]
struct HouseGrid {
    /// Net power after health and admitted passengers. Negative means a deficit.
    power: i32,
    /// The map clock runs before houses publish their current balance.
    settled_low: Option<bool>,
    /// Living buildings whose rules `Factory` field is non-empty.
    factories: u32,
}

/// Reusable per-house power / factory snapshot.
#[derive(Default)]
pub(super) struct Grid {
    houses: Vec<HouseGrid>,
    pub(super) reading_clock: bool,
    /// True after a scan while any trigger still needs 17 / 30 / 58.
    observed: bool,
    /// False when owned bases existed but no techno resolved (missing rules / types).
    complete: bool,
}

impl Mission {
    /// Refresh per-house kind-2 power and factory counts before `advance`.
    ///
    /// Skips the unit walk when no trigger event 17 / 30 / 58 is present.
    /// `lookup` is called at most once per living building in a scan.
    pub(crate) fn observe_grid<'a>(
        &mut self,
        battle: &Battle,
        lookup: impl Fn(u32) -> Option<&'a Techno>,
    ) {
        if !self.needs_grid() {
            self.grid.observed = false;
            self.grid.complete = false;
            return;
        }

        let n = self.house_pops.len();
        if self.grid.houses.len() != n {
            self.grid.houses.resize_with(n, HouseGrid::default);
        }
        let settled = self.grid.observed && self.grid.complete;
        for slot in &mut self.grid.houses {
            *slot = HouseGrid {
                settled_low: settled.then_some(slot.power < 0),
                ..Default::default()
            };
        }

        let mut bases = 0u32;
        let mut typed = 0u32;
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            let Some(&slot) = self.owner_by_unit.get(&unit.id) else {
                continue;
            };
            if slot >= self.grid.houses.len() {
                continue;
            }
            bases = bases.saturating_add(1);
            let Some(techno) = lookup(unit.id) else {
                continue;
            };
            typed = typed.saturating_add(1);
            let house = &mut self.grid.houses[slot];
            if battle.is_building_turned_on(unit.id) {
                let power = self.houses.supply.net(unit, techno);
                if power <= 0
                    || !self
                        .houses
                        .supply
                        .blacked_out(battle, unit.side, slot as u32)
                {
                    house.power = house.power.saturating_add(power);
                }
            }
            if !techno.factory.is_empty() {
                house.factories = house.factories.saturating_add(1);
            }
        }

        self.grid.observed = true;
        self.grid.complete = typed > 0 || bases == 0;
    }

    /// Event 17: trigger `owner_house` has zero factories.
    /// Events 30 / 58: P2 house id is known and power `< 0` / `>= 0`.
    pub(super) fn grid_matches(&self, idx: usize, kind: u32, param: i64) -> bool {
        if !self.grid.observed || !self.grid.complete {
            return false;
        }
        match kind {
            17 => {
                let Some(slot) = self.triggers.get(idx).and_then(|t| t.owner_house) else {
                    return false;
                };
                self.grid.houses.get(slot).is_some_and(|h| h.factories == 0)
            }
            30 | 58 => {
                let Some(slot) = self.grid_house_slot(param) else {
                    return false;
                };
                self.grid.houses.get(slot).is_some_and(|h| {
                    let low = if self.grid.reading_clock {
                        h.settled_low.unwrap_or(h.power < 0)
                    } else {
                        h.power < 0
                    };
                    low == (kind == 30)
                })
            }
            _ => false,
        }
    }

    fn needs_grid(&self) -> bool {
        self.triggers
            .iter()
            .flat_map(|t| t.events.iter())
            .any(|ev| matches!(ev.kind, 17 | 30 | 58))
    }

    fn grid_house_slot(&self, house_id: i64) -> Option<usize> {
        let key = self.house_by_id.get(&house_id)?;
        self.house_pop_index.get(key).copied()
    }
}

#[cfg(test)]
mod tests;
