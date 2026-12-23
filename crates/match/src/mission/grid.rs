//! Per-house power surplus and factory counts for campaign events 17 / 30 / 58.
//! Observation reuses one vec keyed by population slot; matching never invents houses.
//! `conditions_met` requires a completed `observe_grid` this advance; incomplete
//! rules lookups keep the predicates false (never a false positive win).

use rera21_sim::battle::{Battle, KIND_BASE};

use super::Mission;
use crate::rules::Techno;

#[derive(Clone, Copy, Default)]
struct HouseGrid {
    /// Net power surplus (sum of building `Power`; negative = drain).
    power: i32,
    /// Living buildings whose rules `Factory` field is non-empty.
    factories: u32,
}

/// Reusable per-house power / factory snapshot.
#[derive(Default)]
pub(super) struct Grid {
    houses: Vec<HouseGrid>,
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
        } else {
            for slot in &mut self.grid.houses {
                *slot = HouseGrid::default();
            }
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
            house.power = house.power.saturating_add(techno.power);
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
            30 => {
                let Some(slot) = self.grid_house_slot(param) else {
                    return false;
                };
                self.grid.houses.get(slot).is_some_and(|h| h.power < 0)
            }
            58 => {
                let Some(slot) = self.grid_house_slot(param) else {
                    return false;
                };
                self.grid.houses.get(slot).is_some_and(|h| h.power >= 0)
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
mod tests {
    use super::*;
    use std::collections::HashMap;

    use crate::rules::Techno;
    use rera21_sim::battle::{
        NavalProfile, Quarters, SIDE_ENEMY, SIDE_PLAYER, Special, Unit, default_hp,
    };

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> super::super::Sections {
        let mut map = super::super::Sections::new();
        for (name, entries) in rows {
            map.insert(
                (*name).to_string(),
                entries
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn battle(units: Vec<Unit>) -> Battle {
        Battle::new(20, 20, units, vec![false; 20 * 20])
    }

    fn techno(id: &str, power: i32, factory: &str) -> Techno {
        Techno {
            construction: None,
            burst_tail: Box::default(),
            id: id.into(),
            index: 0,
            kind: 2,
            strength: 1000,
            speed: 0,
            sight: 1,
            cost: 0,
            power,
            image: String::new(),
            owner: Vec::new(),
            prerequisites: Vec::new(),
            armor: String::new(),
            primary: None,
            secondary: None,
            harvester: false,
            refinery: false,
            factory: factory.into(),
            mobility: 0,
            tech_level: 0,
            build_cat: String::new(),
            deploys_into: String::new(),
            deploy_facing: 4,
            undeploys_into: String::new(),
            passengers: 0,
            size: 1,
            size_limit: 1,
            open_topped: false,
            brace: false,
            infantry_deploy: None,
            special: Special::default(),
            spin: None,
            quarters: Quarters::default(),
            naval: NavalProfile::default(),
            body_rates: None,
            wing: None,
            movement_scale: 0,
            locomotor: None,
            speed_class: None,
            jumpjet: None,
            lift_motion: [0; 7],
            drive_acceleration: None,
            marquee: Some(true),
            selectable_combatant: true,
            ignore_auto: false,
            threat_posed: None,
            low_threat_structure: false,
            unsellable: false,
            c4_delay: None,
            close_range: false,
            can_c4: false,
            guard_range_256: 0,
            air_range_bonus_256: 0,
            no_passive: false,
            foundation: None,
            water_bound: false,
            adjacent: 1,
            insignificant: false,
            tick_tank: false,
            returnable: false,
            needs_engineer: false,
            wall: false,
            can_be_occupied: false,
            construction_yard: false,
            turret: None,
            turret_rotate_sound: false,
            pips_draw_for_all: false,
            body_turn: None,
        }
    }

    fn two_house_mission(event_line: &str) -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", event_line)]),
            ("Actions", &[("trig", "1,8,0,0,0,0,0,0,A")]),
        ]);
        Mission::new(&secs)
    }

    fn lookup_map<'a>(map: &'a HashMap<u32, Techno>) -> impl Fn(u32) -> Option<&'a Techno> + 'a {
        move |id| map.get(&id)
    }

    #[test]
    fn techno_fixture_defaults_settlement_flags() {
        let t = techno("GACNST", 0, "BuildingType");
        assert!(!t.insignificant);
        assert!(!t.tick_tank);
        assert!(!t.returnable);
        assert!(!t.needs_engineer);
        assert!(!t.wall);
        assert!(!t.can_be_occupied);
        assert!(!t.construction_yard);
        assert_eq!(t.power, 0);
        assert_eq!(t.factory, "BuildingType");
    }

    #[test]
    fn never_observed_blocks_all_grid_events() {
        let mission = two_house_mission("1,17,0,0");
        assert!(!mission.grid_matches(0, 17, 0));
        assert!(!mission.grid_matches(0, 30, 0));
        assert!(!mission.grid_matches(0, 58, 0));
    }

    #[test]
    fn no_grid_events_skips_scan() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,8,0,0")]),
            ("Actions", &[("trig", "1,8,0,0,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.register_owner(1, "Greece");
        let types = HashMap::from([(1, techno("FACT", 0, "BuildingType"))]);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_BASE, 1, 1)]);
        mission.observe_grid(&b, lookup_map(&types));
        assert!(!mission.grid.observed);
        assert!(!mission.grid_matches(0, 17, 0));
    }

    #[test]
    fn no_factories_left_on_owner_house() {
        let mut mission = two_house_mission("1,17,0,0");
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Greece");
        let power = techno("GAPOWR", 200, "");
        let fact = techno("GACNST", 0, "BuildingType");
        let with_fact = HashMap::from([(1, fact.clone()), (2, power.clone())]);
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            unit(2, SIDE_PLAYER, KIND_BASE, 2, 2),
        ]);
        mission.observe_grid(&b, lookup_map(&with_fact));
        assert!(!mission.grid_matches(0, 17, 0));

        let only_power = HashMap::from([(2, power)]);
        let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        mission.observe_grid(&b, lookup_map(&only_power));
        assert!(mission.grid_matches(0, 17, 0));
    }

    #[test]
    fn unresolved_owner_house_blocks_no_factories() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            ("Tags", &[("t", "0,n,trig")]),
            ("Triggers", &[("trig", "Ghost,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,17,0,0")]),
            ("Actions", &[("trig", "1,8,0,0,0,0,0,0,A")]),
        ]);
        let mut mission = Mission::new(&secs);
        let b = battle(Vec::new());
        let empty: HashMap<u32, Techno> = HashMap::new();
        mission.observe_grid(&b, lookup_map(&empty));
        assert!(!mission.grid_matches(0, 17, 0));
    }

    #[test]
    fn low_and_full_power_use_numeric_house() {
        let mut mission = two_house_mission("1,30,0,0");
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Greece");
        let drain = techno("GAREFN", -50, "");
        let generator = techno("GAPOWR", 200, "");

        let low = HashMap::from([(1, drain.clone())]);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_BASE, 1, 1)]);
        mission.observe_grid(&b, lookup_map(&low));
        assert!(mission.grid_matches(0, 30, 0));
        assert!(!mission.grid_matches(0, 58, 0));

        let full = HashMap::from([(1, drain), (2, generator)]);
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            unit(2, SIDE_PLAYER, KIND_BASE, 2, 2),
        ]);
        mission.observe_grid(&b, lookup_map(&full));
        assert!(!mission.grid_matches(0, 30, 0));
        assert!(mission.grid_matches(0, 58, 0));
    }

    #[test]
    fn unknown_house_id_never_matches_power() {
        let mut mission = two_house_mission("1,58,0,0");
        let b = battle(Vec::new());
        let empty: HashMap<u32, Techno> = HashMap::new();
        mission.observe_grid(&b, lookup_map(&empty));
        assert!(mission.grid_matches(0, 58, 0));
        assert!(!mission.grid_matches(0, 58, 99));
        assert!(!mission.grid_matches(0, 30, 99));
    }

    #[test]
    fn alias_owner_registration_shares_house_slot() {
        let mut mission = two_house_mission("1,17,0,0");
        // Country alias "Greeks" maps to the same population slot as "Greece".
        mission.register_owner(1, "Greeks");
        let fact = techno("GACNST", 0, "BuildingType");
        let types = HashMap::from([(1, fact)]);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_BASE, 1, 1)]);
        mission.observe_grid(&b, lookup_map(&types));
        assert!(!mission.grid_matches(0, 17, 0));
    }

    #[test]
    fn same_side_houses_are_not_mixed() {
        let mut mission = two_house_mission("1,30,0,1");
        // Both buildings are SIDE_ENEMY; only Soviets should drain.
        mission.register_owner(1, "Greece");
        mission.register_owner(10, "Soviets");
        let generator = techno("GAPOWR", 200, "");
        let drain = techno("NARADR", -50, "");
        let types = HashMap::from([(1, generator), (10, drain)]);
        let b = battle(vec![
            unit(1, SIDE_ENEMY, KIND_BASE, 1, 1),
            unit(10, SIDE_ENEMY, KIND_BASE, 5, 5),
        ]);
        mission.observe_grid(&b, lookup_map(&types));
        // Soviets (house id 1) are low; Greece (0) is full.
        assert!(mission.grid_matches(0, 30, 1));
        assert!(!mission.grid_matches(0, 30, 0));
        assert!(mission.grid_matches(0, 58, 0));
        assert!(!mission.grid_matches(0, 58, 1));
    }

    #[test]
    fn missing_rules_with_buildings_does_not_false_trigger() {
        let mut mission = two_house_mission("1,17,0,0");
        mission.register_owner(1, "Greece");
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_BASE, 1, 1)]);
        // Lookup always misses while an owned base exists → incomplete.
        mission.observe_grid(&b, |_| None);
        assert!(!mission.grid.complete);
        assert!(!mission.grid_matches(0, 17, 0));
        assert!(!mission.grid_matches(0, 58, 0));
        assert!(!mission.grid_matches(0, 30, 0));
    }

    #[test]
    fn house_vec_reused_across_observes() {
        let mut mission = two_house_mission("1,58,0,0");
        mission.register_owner(1, "Greece");
        let generator = techno("GAPOWR", 100, "");
        let types = HashMap::from([(1, generator)]);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_BASE, 1, 1)]);
        mission.observe_grid(&b, lookup_map(&types));
        let cap = mission.grid.houses.capacity();
        mission.observe_grid(&b, lookup_map(&types));
        mission.observe_grid(&b, lookup_map(&types));
        assert!(mission.grid.houses.capacity() >= cap);
        assert_eq!(mission.grid.houses.len(), mission.house_pops.len());
        assert!(mission.grid_matches(0, 58, 0));
    }
}
