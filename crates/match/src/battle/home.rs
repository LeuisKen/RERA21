//! The centre of a base, for the local camera and for the recruits of computer
//! houses. Only a change to the house's buildings settles it.

use std::collections::HashMap;

use super::factory::PriceBook;
use super::{
    Battle, BattleSession, KIND_BASE, Rules, SIDE_PLAYER, Techno, Unit, UnitMeta, techno_for,
    unit_by_sorted_id, unit_visible,
};
use rera21_sim::battle::{BaseRefresh, BaseSite, HomeBase, KIND_TANK, mean_cell};

fn owned_here(unit: &Unit) -> bool {
    owned_by(SIDE_PLAYER, unit)
}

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
        battle.units().iter().enumerate().filter(owned)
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
        let building = |u: &Unit| u.kind == KIND_BASE && owned_here(u);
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
            .base_center_cell(SIDE_PLAYER)
            .filter(|&(x, y)| (0..self.width).contains(&x) && (0..self.height).contains(&y));
        if buildings.count() == 0 {
            // Mobile bases participate only after the last structure is gone.
            if let Some(rules) = rules
                && let Some((_, u)) = units
                    .iter()
                    .enumerate()
                    .filter(|&(_, u)| {
                        u.kind == KIND_TANK
                            && owned_here(u)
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
        let refresh = battle.take_base_refresh(SIDE_PLAYER);
        if opening || refresh.is_some() {
            self.home_center = self.settle_home_center(refresh);
        }
    }

    fn settle_home_center(&self, refresh: Option<BaseRefresh>) -> Option<[i32; 3]> {
        let battle = self.battle.as_ref()?;
        let rules = self.rules.as_ref();
        let buildings = battle
            .units()
            .iter()
            .enumerate()
            .filter(|&(_, u)| u.kind == KIND_BASE && owned_here(u));
        let last = buildings
            .clone()
            .max_by_key(|&(i, _)| battle.sight_visit_order(i))
            .map(|(_, u)| u.id);
        let prices = self.factory.crew_prices();
        let sites = base_sites(battle, rules, &self.unit_meta, prices, SIDE_PLAYER, refresh);
        let Some((x, y)) = mean_cell(&sites) else {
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
mod tests {
    use super::*;
    use crate::battle::{BattleResponse, Request};
    use serde_json::json;

    fn start(rows: &[(&str, u8, u8, i32, i32)]) -> BattleSession {
        let mut req = json!({
            "op":"start", "profileId":"yuri", "width":32, "height":32, "blocked":[],
            "rules":{
                "General":[["BaseUnit","Caravan, Wagon"]],
                "BuildingTypes":[["0","YARD"],["1","AIRPORT"],["2","PLANT"]],
                "VehicleTypes":[["0","WAGON"],["1","CARAVAN"],["2","AMCV"]],
                "InfantryTypes":[["0","TECH"]],
                "YARD":[["Strength","800"],["Factory","BuildingType"],["ConstructionYard","yes"],
                        ["Foundation","3x3"],["Cost","3000"]],
                "AIRPORT":[["Strength","800"],["Foundation","1x1"],["Insignificant","yes"],
                           ["Capturable","yes"],["NeedsEngineer","yes"]],
                "PLANT":[["Strength","800"],["Foundation","1x1"],["Cost","2000"]],
                "WAGON":[["Strength","240"],["Speed","4"]],
                "CARAVAN":[["Strength","240"],["Speed","4"]],
                "AMCV":[["Strength","240"],["Speed","4"]],
                "TECH":[["Strength","100"],["Speed","4"],["Engineer","yes"]]
            },
            "types":{},
            "units":[{"id":99,"side":1,"kind":1,"x":30,"y":30,"hp":240}]
        });
        for (i, &(tid, side, kind, x, y)) in rows.iter().enumerate() {
            let id = i + 1;
            let hp = [100, 240, 800][kind as usize];
            req["types"][id.to_string()] = json!(tid);
            req["units"].as_array_mut().unwrap().push(json!({
                "id":id, "side":side, "kind":kind, "x":x, "y":y, "hp":hp
            }));
        }
        let mut session = BattleSession::new();
        let state = session.handle(&serde_json::to_vec(&req).unwrap());
        assert!(matches!(state, BattleResponse::State { .. }), "{state:?}");
        session
    }

    #[test]
    fn airport_capture_keeps_the_yard_in_focus() {
        let mut s = start(&[
            ("AIRPORT", 3, 2, 3, 3),
            ("TECH", 0, 0, 2, 3),
            ("YARD", 0, 2, 20, 15),
        ]);
        let home = Some([21 * 256, 16 * 256, 0]);
        assert_eq!(s.player_home_position(), home);
        let order = s.dispatch(Request::Capture { id: 2, target: 1 });
        assert!(matches!(order, BattleResponse::State { .. }), "{order:?}");
        for _ in 0..8 {
            s.dispatch(Request::Step {
                ticks: 1,
                selected: vec![],
            });
            assert_eq!(s.player_home_position(), home);
        }
        assert_eq!(
            s.battle
                .as_ref()
                .unwrap()
                .units()
                .iter()
                .find(|u| u.id == 1)
                .unwrap()
                .side,
            SIDE_PLAYER
        );
    }

    #[test]
    fn active_yard_follows_the_primary_and_rechecks_ownership_and_destruction() {
        let mut s = start(&[
            ("YARD", 1, 2, 1, 1),
            ("YARD", 0, 2, 7, 8),
            ("YARD", 0, 2, 15, 16),
            ("WAGON", 0, 1, 26, 25),
        ]);
        let first = Some([8 * 256, 9 * 256, 0]);
        assert_eq!(s.player_home_position(), first);
        assert!(s.promote_factory(3));
        assert_eq!(s.player_home_position(), Some([16 * 256, 17 * 256, 0]));
        let b = s.battle.as_mut().unwrap();
        b.set_campaign(true);
        assert_eq!(b.scenario_transfer(&[3], 1), [3]);
        assert_eq!(s.player_home_position(), first);
        s.battle.as_mut().unwrap().scenario_destroy(&[2]);
        assert_eq!(s.player_home_position(), Some([26 * 256, 25 * 256, 0]));
    }

    #[test]
    fn mobile_focus_uses_the_effective_list_and_reverse_vehicle_order() {
        let mut s = start(&[
            ("WAGON", 0, 1, 4, 6),
            ("CARAVAN", 0, 1, 9, 8),
            ("AMCV", 0, 1, 14, 7),
            ("WAGON", 1, 1, 19, 10),
        ]);
        let b = s.battle.as_mut().unwrap();
        b.set_campaign(true);
        b.set_base_center_cell(SIDE_PLAYER, Some((11, 13)));
        assert_eq!(s.player_home_position(), Some([9 * 256, 8 * 256, 0]));
        s.battle
            .as_mut()
            .unwrap()
            .start_object_visits(&[(2, 0), (1, 0)]);
        assert_eq!(s.player_home_position(), Some([4 * 256, 6 * 256, 0]));
        s.battle.as_mut().unwrap().scenario_destroy(&[1, 2]);
        assert_eq!(s.player_home_position(), Some([11 * 256, 13 * 256, 0]));
        s.battle
            .as_mut()
            .unwrap()
            .set_base_center_cell(SIDE_PLAYER, None);
        assert_eq!(s.player_home_position(), None);
    }

    #[test]
    fn ordinary_buildings_use_house_centre_ahead_of_a_mobile_base() {
        let mut s = start(&[
            ("AIRPORT", 0, 2, 3, 3),
            ("PLANT", 0, 2, 15, 3),
            ("WAGON", 0, 1, 19, 19),
        ]);
        assert_eq!(s.player_home_position(), Some([2 * 256, 2 * 256, 0]));
        s.battle
            .as_mut()
            .unwrap()
            .start_object_visits(&[(2, 0), (1, 0)]);
        s.refresh_home_center(true);
        assert_eq!(s.player_home_position(), Some([14 * 256, 2 * 256, 0]));
        s.battle
            .as_mut()
            .unwrap()
            .set_base_center_cell(SIDE_PLAYER, Some((10, 11)));
        assert_eq!(s.player_home_position(), Some([10 * 256, 11 * 256, 0]));
    }

    #[test]
    fn centre_samples_the_roster_before_arrival_and_after_a_combat_loss() {
        let mut s = start(&[
            ("AIRPORT", 1, 2, 3, 3),
            ("PLANT", 0, 2, 15, 3),
            ("AIRPORT", 1, 2, 21, 20),
        ]);
        // With no previously owned building, use the sole object's centre.
        assert_eq!(s.player_home_position(), Some([15 * 256, 3 * 256, 0]));
        let b = s.battle.as_mut().unwrap();
        b.set_campaign(true);
        assert_eq!(b.scenario_transfer(&[1], 0), [1]);
        s.refresh_home_center(false);
        assert_eq!(s.player_home_position(), Some([14 * 256, 2 * 256, 0]));
        assert_eq!(s.battle.as_mut().unwrap().scenario_transfer(&[3], 0), [3]);
        s.refresh_home_center(false);
        assert_eq!(s.player_home_position(), Some([12 * 256, 3 * 256, 0]));
        s.battle.as_mut().unwrap().scenario_destroy(&[2]);
        s.refresh_home_center(false);
        assert_eq!(s.player_home_position(), Some([12 * 256, 12 * 256, 0]));
    }

    #[test]
    fn sale_samples_the_departing_structure_before_removing_its_footprint() {
        let mut s = start(&[
            ("AIRPORT", 0, 2, 3, 3),
            ("AIRPORT", 0, 2, 15, 3),
            ("AIRPORT", 0, 2, 21, 21),
        ]);
        assert_eq!(s.player_home_position(), Some([9 * 256, 3 * 256, 0]));
        assert!(s.battle.as_mut().unwrap().remove_structure(3));
        s.refresh_home_center(false);
        assert_eq!(s.player_home_position(), Some([13 * 256, 9 * 256, 0]));
    }

    #[test]
    fn a_computer_house_settles_its_base_on_the_same_membership() {
        fn settle(s: &mut BattleSession) -> Option<HomeBase> {
            let battle = s.battle.as_mut().unwrap();
            let refresh = battle.take_base_refresh(1);
            let rules = s.rules.as_ref().unwrap();
            computer_base(
                battle,
                rules,
                &s.unit_meta,
                PriceBook::default(),
                1,
                refresh,
            )
        }
        let mut s = start(&[
            ("YARD", 1, 2, 3, 3),
            ("PLANT", 1, 2, 12, 3),
            ("AIRPORT", 1, 2, 3, 20),
            ("PLANT", 0, 2, 25, 25),
        ]);
        let base = |centre, radius| Some(HomeBase { centre, radius });
        // The final placement of the map file is still on its way.
        assert_eq!(settle(&mut s), base((7, 4), 0x200));
        let b = s.battle.as_mut().unwrap();
        b.set_campaign(true);
        b.scenario_destroy(&[2]);
        assert_eq!(settle(&mut s), base((4, 7), 821));
        // A captured building joins with the next change.
        assert_eq!(s.battle.as_mut().unwrap().scenario_transfer(&[4], 1), [4]);
        assert_eq!(settle(&mut s), base((4, 7), 821));
        s.battle.as_mut().unwrap().scenario_destroy(&[3]);
        assert_eq!(settle(&mut s).unwrap().centre, (13, 13));
    }
}
