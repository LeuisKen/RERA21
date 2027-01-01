//! The centre of a base, for the local camera and for the recruits of computer
//! houses. Only a change to the house's buildings settles it.

use std::collections::HashMap;

use super::factory::PriceBook;
use super::{
    Battle, BattleSession, KIND_BASE, Rules, SIDE_PLAYER, Techno, Unit, UnitMeta, techno_for,
    unit_by_sorted_id, unit_visible,
};
use rera21_sim::battle::{BaseRefresh, BaseSite, HomeBase, KIND_TANK, mean_cell};

fn owned_by(side: u8, unit: &Unit) -> bool {
    unit.side == side && unit.hp > 0 && !unit.in_parasite_limbo()
}

/// The buildings of `side` that count at `refresh`, or at the start of a match
/// without one. An expensive building weighs more.
fn base_sites(
    battle: &Battle,
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    prices: PriceBook,
    side: u8,
    refresh: Option<BaseRefresh>,
) -> Vec<BaseSite> {
    let buildings = || {
        let owned = |&(_, u): &(usize, &Unit)| u.kind == KIND_BASE && owned_by(side, u);
        battle.units_on_side(side).filter(owned)
    };
    // The centre samples the house roster before appending arrivals.
    // At scenario start the final placement is the pending arrival.
    let incoming = match refresh {
        Some(refresh) => refresh.incoming,
        None => buildings()
            .max_by_key(|&(i, _)| battle.sight_visit_order(i))
            .map(|(_, u)| u.id),
    };
    let weight = |techno: Option<&Techno>| {
        1 + rules
            .zip(techno)
            .map_or(0, |(rules, t)| prices.price(rules, t) / 1000)
    };
    let departing = refresh.and_then(|r| r.departing).map(|(at, index)| {
        let techno = rules.and_then(|r| r.get_by_index(index?));
        BaseSite {
            at,
            weight: weight(techno),
        }
    });
    buildings()
        .filter(|&(_, u)| Some(u.id) != incoming)
        .filter_map(|(_, u)| {
            let techno = rules.and_then(|r| techno_for(meta, r, u.id));
            Some(BaseSite {
                at: battle.object_center(u.id)?,
                weight: weight(techno),
            })
        })
        .chain(departing)
        .collect()
}

pub(super) fn opening_hunt_center(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    prices: PriceBook,
) -> Option<(i32, i32)> {
    mean_cell(&base_sites(
        battle,
        Some(rules),
        meta,
        prices,
        SIDE_PLAYER,
        None,
    ))
}

/// The base of a computer house after `refresh`. A change belongs to the frame
/// that is being processed, one less than the count of completed steps.
pub(super) fn computer_base(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    prices: PriceBook,
    side: u8,
    refresh: Option<BaseRefresh>,
) -> Option<HomeBase> {
    let sites = base_sites(battle, Some(rules), meta, prices, side, refresh);
    battle.home_base(side, &sites, battle.tick_count().saturating_sub(1))
}

impl BattleSession {
    /// Local base focus in leptons relative to the centre of cell (0, 0).
    /// A primary producer only qualifies if its type is a construction yard.
    pub fn player_home_position(&self) -> Option<[i32; 3]> {
        let battle = self.battle.as_ref()?;
        let units = battle.units();
        let rules = self.rules.as_ref();
        let building = |u: &Unit| u.kind == KIND_BASE && owned_by(battle.human_side(), u);
        let yard = |u: &Unit| {
            rules
                .and_then(|r| techno_for(&self.unit_meta, r, u.id))
                .is_some_and(|t| t.construction_yard)
        };

        // The common case uses the factory index without a roster walk.
        if let Some(u) = self
            .factory
            .primary_yard()
            .and_then(|id| unit_by_sorted_id(units, id))
            .filter(|u| building(u) && yard(u))
        {
            return battle.object_center(u.id);
        }
        // Object activation and numeric id order differ on authored maps.
        let buildings = units.iter().enumerate().filter(|&(_, u)| building(u));
        if let Some((_, u)) = buildings
            .clone()
            .filter(|&(_, u)| yard(u))
            .min_by_key(|&(i, _)| battle.sight_visit_order(i))
        {
            return battle.object_center(u.id);
        }
        let scripted = battle
            .base_center_cell(battle.human_side())
            .filter(|&(x, y)| (0..self.width).contains(&x) && (0..self.height).contains(&y));
        if buildings.count() == 0 {
            // Mobile bases participate only after the last structure is gone.
            if let Some(rules) = rules
                && let Some((_, u)) = units
                    .iter()
                    .enumerate()
                    .filter(|&(_, u)| {
                        u.kind == KIND_TANK
                            && owned_by(battle.human_side(), u)
                            && techno_for(&self.unit_meta, rules, u.id).is_some_and(|t| {
                                !rules.aircraft_type(t.index)
                                    && rules
                                        .base_units
                                        .iter()
                                        .any(|id| id.eq_ignore_ascii_case(&t.id))
                            })
                    })
                    .max_by_key(|&(i, _)| battle.sight_visit_order(i))
            {
                return battle.object_center(u.id);
            }
        }
        if let Some(cell) = scripted {
            return Some(ground_center(battle, cell));
        }
        self.home_center
    }

    pub(super) fn refresh_home_center(&mut self, opening: bool) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let refresh = battle.take_base_refresh(battle.human_side());
        if opening || refresh.is_some() {
            self.home_center = self.settle_home_center(refresh);
        }
    }

    fn settle_home_center(&mut self, refresh: Option<BaseRefresh>) -> Option<[i32; 3]> {
        let battle = self.battle.as_ref()?;
        let rules = self.rules.as_ref();
        let buildings = battle
            .units()
            .iter()
            .enumerate()
            .filter(|&(_, u)| u.kind == KIND_BASE && owned_by(battle.human_side(), u));
        let last = buildings
            .clone()
            .max_by_key(|&(i, _)| battle.sight_visit_order(i))
            .map(|(_, u)| u.id);
        let prices = self.factory.crew_prices();
        let sites = base_sites(
            battle,
            rules,
            &self.unit_meta,
            prices,
            battle.human_side(),
            refresh,
        );
        let mean = mean_cell(&sites);
        if let Some(mission) = self.mission.as_mut() {
            mission.hunt_center = mean;
        }
        let Some((x, y)) = mean else {
            return battle.object_center(last?);
        };
        self.open_home_cell(battle, x, y, refresh.map_or(0, |r| r.tick))
            .map(|cell| ground_center(battle, cell))
            .or_else(|| battle.object_center(last?))
    }

    fn open_home_cell(&self, battle: &Battle, x: i32, y: i32, tick: u32) -> Option<(i32, i32)> {
        // The refresh frame selects from the first free perimeter. Pressing
        // the hotkey never advances the scenario's random stream.
        let open = |&(cx, cy): &(i32, i32)| {
            battle.placement_cell_clear(cx, cy, false, |u| {
                unit_visible(u, self.vision.as_ref(), battle)
            })
        };
        if open(&(x, y)) {
            return Some((x, y));
        }
        const SEARCH_RINGS: i32 = 32;
        let mut ring = [(0, 0); 24];
        for r in 1..SEARCH_RINGS.min(self.width.saturating_add(self.height)) {
            let rows = (-r..=r).flat_map(|d| [(x + d, y - r), (x + d, y + r)]);
            let sides = (1 - r..r).flat_map(|d| [(x - r, y + d), (x + r, y + d)]);
            let mut count = 0;
            for (dst, candidate) in ring.iter_mut().zip(rows.chain(sides).filter(open)) {
                *dst = candidate;
                count += 1;
            }
            if count != 0 {
                return Some(ring[tick as usize % count]);
            }
        }
        None
    }
}

fn ground_center(battle: &Battle, (x, y): (i32, i32)) -> [i32; 3] {
    let height = battle
        .terrain_grid()
        .and_then(|grid| grid.get(x, y))
        .map_or(0, |cell| cell.surface_z(false, 0, 0));
    [x * 256, y * 256, height]
}

#[cfg(test)]
mod tests;
