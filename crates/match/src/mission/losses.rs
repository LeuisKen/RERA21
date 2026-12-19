//! Cumulative building / unit loss counters (events 15 / 16) and naval / land
//! unit-clear polls (events 55 / 56). Type tables are read once in `configure`;
//! observation reuses two id maps and skips the unit walk when unused.
//! Events 15 / 16 ignore `Consumed` / `Deleted` / `Sold` campaign removals and
//! cargo board (passengers stay alive). Combat losses attribute to the House in
//! `owner_by_unit` at observe time (death-time owner), not the prior-frame slot,
//! so a same-turn house flip before destroy counts for the new House — including
//! distinct Houses that share a side.

use std::collections::{HashMap, HashSet};
use std::mem;

use rera21_sim::battle::{Battle, CampaignEvent, KIND_BASE};

use super::{Mission, Sections};

const MAX_TYPE_NAMES: usize = 4096;

/// Scenario type role for clear polls; absent / unknown must not force a clear.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeRole {
    Building,
    Land,
    Naval,
    Air,
}

#[derive(Clone, Copy)]
struct Tracked {
    owner: usize,
    building: bool,
}

#[derive(Clone, Copy, Default)]
struct HouseLoss {
    buildings: u32,
    units: u32,
    /// Living naval VehicleTypes (incl. cargo) after the last clear scan.
    has_naval: bool,
    /// Living non-naval infantry / vehicles (incl. cargo).
    has_land: bool,
    /// Living object with unresolved / unlisted type — blocks 55 / 56.
    has_unknown: bool,
}

/// Per-mission loss tracker. Wired onto [`Mission`] by the integrator.
#[derive(Default)]
pub(super) struct Losses {
    houses: Vec<HouseLoss>,
    /// Prior-frame living ids → owner slot and building/unit class.
    prev: HashMap<u32, Tracked>,
    /// Scratch alive map; swapped with `prev` each observe.
    next: HashMap<u32, Tracked>,
    /// Normalized type id → role from rules lists + `Naval`.
    roles: HashMap<String, TypeRole>,
    /// Reused only when a type id needs ASCII uppercasing for role lookup.
    scratch: String,
    seeded: bool,
    /// True after a scan while any trigger still needs 15 / 16 / 55 / 56.
    observed: bool,
    need_count: bool,
    need_clear: bool,
}

impl Losses {
    /// Read Infantry / Vehicle / Aircraft / Building type lists once.
    pub(super) fn configure(&mut self, rule_sections: Option<&Sections>) {
        self.roles.clear();
        let Some(rules) = rule_sections else {
            return;
        };
        let index = SectionIndex::new(rules);
        ingest_types(&index, "BuildingTypes", TypeRole::Building, &mut self.roles);
        ingest_types(&index, "AircraftTypes", TypeRole::Air, &mut self.roles);
        ingest_infantry_or_vehicle(&index, "InfantryTypes", &mut self.roles);
        ingest_infantry_or_vehicle(&index, "VehicleTypes", &mut self.roles);
    }
}

impl Mission {
    /// Diff living roster (+ limbo cargo) for loss counts and naval / land clears.
    ///
    /// `resolve` returns the unit type id when known. First observe only seeds;
    /// same-id owner / kind changes, board / unload, and MCV→base are not losses.
    pub(crate) fn observe_losses<'a>(
        &mut self,
        battle: &Battle,
        resolve: impl Fn(u32) -> Option<&'a str>,
    ) {
        let (need_count, need_clear) = self.loss_needs();
        if !need_count && !need_clear {
            self.losses.observed = false;
            self.losses.need_count = false;
            self.losses.need_clear = false;
            return;
        }
        self.losses.need_count = need_count;
        self.losses.need_clear = need_clear;

        let n = self.house_pops.len();
        if self.losses.houses.len() != n {
            self.losses.houses.resize_with(n, HouseLoss::default);
        }
        if need_clear {
            for h in &mut self.losses.houses {
                h.has_naval = false;
                h.has_land = false;
                h.has_unknown = false;
            }
        }

        self.losses.next.clear();
        self.collect_alive(battle, &resolve, need_clear);

        if !self.losses.seeded {
            mem::swap(&mut self.losses.prev, &mut self.losses.next);
            self.losses.seeded = true;
            self.losses.observed = true;
            return;
        }

        if need_count {
            // 15 / 16 count combat/scenario destroy only — never Consumed, Deleted,
            // Sold, or cargo board (board keeps the id alive in `next`).
            let mut skip = HashSet::new();
            for event in battle.campaign_events() {
                match *event {
                    CampaignEvent::Consumed { id }
                    | CampaignEvent::Deleted { id }
                    | CampaignEvent::Sold { id } => {
                        skip.insert(id);
                    }
                    _ => {}
                }
            }
            let mut losses: Vec<(usize, bool)> = Vec::new();
            for (&id, tracked) in &self.losses.prev {
                if self.losses.next.contains_key(&id) {
                    continue;
                }
                if skip.contains(&id) {
                    continue;
                }
                // Prefer `owner_by_unit` so same-turn ChangeHouse / transfer before
                // destroy credits the death-time House (not the prior-frame slot).
                let owner = self
                    .owner_by_unit
                    .get(&id)
                    .copied()
                    .unwrap_or(tracked.owner);
                losses.push((owner, tracked.building));
            }
            for (owner, building) in losses {
                if let Some(house) = self.losses.houses.get_mut(owner) {
                    if building {
                        house.buildings = house.buildings.saturating_add(1);
                    } else {
                        house.units = house.units.saturating_add(1);
                    }
                }
            }
        }

        mem::swap(&mut self.losses.prev, &mut self.losses.next);
        self.losses.observed = true;
    }

    /// Drop a sold structure from prev/next so its removal is not a combat loss.
    /// Caller invokes only after a successful sale.
    pub(crate) fn forget_sale(&mut self, id: u32) {
        self.losses.prev.remove(&id);
        self.losses.next.remove(&id);
    }

    /// Events 15 / 16: owner-house losses `>=` P2 (negative P2 never matches).
    /// Events 55 / 56: P2 house appeared and has no living naval / land stock.
    pub(super) fn loss_matches(&self, idx: usize, kind: u32, param: i64) -> bool {
        if !self.losses.observed {
            return false;
        }
        match kind {
            15 | 16 => {
                if !self.losses.need_count || param < 0 {
                    return false;
                }
                let Some(slot) = self.triggers.get(idx).and_then(|t| t.owner_house) else {
                    return false;
                };
                let Some(house) = self.losses.houses.get(slot) else {
                    return false;
                };
                let count = if kind == 15 {
                    house.buildings
                } else {
                    house.units
                };
                i64::from(count) >= param
            }
            55 | 56 => {
                if !self.losses.need_clear {
                    return false;
                }
                // Empty type tables cannot classify stock; empty / building-only
                // rosters must not false-clear when rules are unknown.
                if self.losses.roles.is_empty() {
                    return false;
                }
                let Some(slot) = self.loss_house_slot(param) else {
                    return false;
                };
                let Some(pop) = self.house_pops.get(slot) else {
                    return false;
                };
                if !pop.ever_seen {
                    return false;
                }
                let Some(house) = self.losses.houses.get(slot) else {
                    return false;
                };
                if house.has_unknown {
                    return false;
                }
                if kind == 55 {
                    !house.has_naval
                } else {
                    !house.has_land
                }
            }
            _ => false,
        }
    }

    fn loss_needs(&self) -> (bool, bool) {
        let mut need_count = false;
        let mut need_clear = false;
        for ev in self.triggers.iter().flat_map(|t| t.events.iter()) {
            match ev.kind {
                15 | 16 => need_count = true,
                55 | 56 => need_clear = true,
                _ => {}
            }
            if need_count && need_clear {
                break;
            }
        }
        (need_count, need_clear)
    }

    fn loss_house_slot(&self, house_id: i64) -> Option<usize> {
        let key = self.house_by_id.get(&house_id)?;
        self.house_pop_index.get(key).copied()
    }

    fn collect_alive<'a>(
        &mut self,
        battle: &Battle,
        resolve: &impl Fn(u32) -> Option<&'a str>,
        need_clear: bool,
    ) {
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            self.note_alive(unit.id, unit.kind == KIND_BASE, resolve, need_clear);
        }
        for (_, unit) in battle.passengers() {
            if unit.hp <= 0 {
                continue;
            }
            self.note_alive(unit.id, unit.kind == KIND_BASE, resolve, need_clear);
        }
    }

    fn note_alive<'a>(
        &mut self,
        id: u32,
        building: bool,
        resolve: &impl Fn(u32) -> Option<&'a str>,
        need_clear: bool,
    ) {
        let Some(&owner) = self.owner_by_unit.get(&id) else {
            return;
        };
        self.losses.next.insert(id, Tracked { owner, building });
        if !need_clear {
            return;
        }
        let role = match resolve(id) {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(lookup_role(
                        &self.losses.roles,
                        &mut self.losses.scratch,
                        trimmed,
                    ))
                }
            }
        };
        let Some(house) = self.losses.houses.get_mut(owner) else {
            return;
        };
        match role {
            None => house.has_unknown = true,
            Some(Some(TypeRole::Naval)) => house.has_naval = true,
            Some(Some(TypeRole::Land)) => house.has_land = true,
            Some(Some(TypeRole::Air)) | Some(Some(TypeRole::Building)) => {}
            Some(None) => house.has_unknown = true,
        }
    }
}

/// Borrow trimmed id when already ASCII-upper; otherwise uppercase into `scratch`.
fn lookup_role(
    roles: &HashMap<String, TypeRole>,
    scratch: &mut String,
    trimmed: &str,
) -> Option<TypeRole> {
    if trimmed.bytes().all(|b| !b.is_ascii_lowercase()) {
        return roles.get(trimmed).copied();
    }
    scratch.clear();
    scratch.push_str(trimmed);
    scratch.make_ascii_uppercase();
    roles.get(scratch.as_str()).copied()
}

fn ingest_types(
    index: &SectionIndex<'_>,
    list: &str,
    role: TypeRole,
    roles: &mut HashMap<String, TypeRole>,
) {
    let Some(entries) = index.get(list) else {
        return;
    };
    for (key, value) in entries {
        if roles.len() >= MAX_TYPE_NAMES {
            break;
        }
        if key.trim().parse::<i64>().is_err() {
            continue;
        }
        if is_none(value) {
            continue;
        }
        let name = normalize(value);
        if name.is_empty() {
            continue;
        }
        roles.entry(name).or_insert(role);
    }
}

fn ingest_infantry_or_vehicle(
    index: &SectionIndex<'_>,
    list: &str,
    roles: &mut HashMap<String, TypeRole>,
) {
    let Some(entries) = index.get(list) else {
        return;
    };
    for (key, value) in entries {
        if roles.len() >= MAX_TYPE_NAMES {
            break;
        }
        if key.trim().parse::<i64>().is_err() {
            continue;
        }
        if is_none(value) {
            continue;
        }
        let name = normalize(value);
        if name.is_empty() {
            continue;
        }
        let naval = index
            .get(&name)
            .and_then(|e| entry(e, "Naval"))
            .map(parse_bool_flag)
            .unwrap_or(false);
        let role = if naval {
            TypeRole::Naval
        } else {
            TypeRole::Land
        };
        roles.entry(name).or_insert(role);
    }
}

struct SectionIndex<'a> {
    map: HashMap<String, &'a [(String, String)]>,
}

impl<'a> SectionIndex<'a> {
    fn new(sections: &'a Sections) -> Self {
        let mut map = HashMap::new();
        for (name, entries) in sections {
            map.insert(normalize(name), entries.as_slice());
        }
        Self { map }
    }

    fn get(&self, name: &str) -> Option<&'a [(String, String)]> {
        self.map.get(&normalize(name)).copied()
    }
}

fn entry<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn normalize(s: &str) -> String {
    s.trim().to_ascii_uppercase()
}

fn is_none(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("<none>") || s.trim().is_empty()
}

fn parse_bool_flag(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK, SIDE_PLAYER, Unit, default_hp};

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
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

    fn mission_with(event_line: &str) -> Mission {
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

    fn rules_types() -> Sections {
        sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            ("VehicleTypes", &[("0", "HTK"), ("1", "DEST"), ("2", "MCV")]),
            ("AircraftTypes", &[("0", "ORCA")]),
            ("BuildingTypes", &[("0", "FACT")]),
            ("DEST", &[("Naval", "yes")]),
            ("HTK", &[("Naval", "no")]),
            ("MCV", &[("Naval", "no")]),
            ("E1", &[("Naval", "no")]),
        ])
    }

    fn types_map(pairs: &[(u32, &str)]) -> HashMap<u32, String> {
        pairs
            .iter()
            .map(|(id, name)| (*id, (*name).to_string()))
            .collect()
    }

    fn resolve_from<'a>(map: &'a HashMap<u32, String>) -> impl Fn(u32) -> Option<&'a str> + 'a {
        move |id| map.get(&id).map(String::as_str)
    }

    #[test]
    fn seed_then_unit_and_building_loss_count_once() {
        let mut mission = mission_with("1,16,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Greece");
        let types = types_map(&[(1, "E1"), (2, "FACT")]);
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_BASE, 2, 2),
        ]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 16, 1));
        assert!(!mission.loss_matches(0, 15, 1));

        let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(mission.loss_matches(0, 16, 1));
        assert!(!mission.loss_matches(0, 15, 1));
        // Same absence must not double-count.
        mission.observe_losses(&b, resolve_from(&types));
        assert!(mission.loss_matches(0, 16, 1));
        assert!(!mission.loss_matches(0, 16, 2));

        let b = battle(vec![]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(mission.loss_matches(0, 15, 1));
        assert!(!mission.loss_matches(0, 15, -1));
        // Wide i64 thresholds must not wrap via `as u32`.
        assert!(!mission.loss_matches(0, 15, i64::from(u32::MAX) + 1));
        assert!(!mission.loss_matches(0, 16, i64::from(u32::MAX) + 1));
    }

    #[test]
    fn sale_board_unload_and_kind_change_are_not_combat_losses() {
        let mut mission = mission_with("1,15,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Greece");
        mission.register_owner(3, "Greece");
        let types = types_map(&[(1, "E1"), (3, "MCV")]);

        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(3, SIDE_PLAYER, KIND_TANK, 2, 2),
        ]);
        b.set_campaign(true);
        mission.observe_losses(&b, resolve_from(&types));

        // Board passenger: still alive in cargo — not a unit loss.
        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 16, 1));

        // Unload back onto the map.
        assert!(b.unload(3));
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 16, 1));

        // Same id MCV → base is not a unit or building loss.
        let types = types_map(&[(1, "E1"), (3, "FACT")]);
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(3, SIDE_PLAYER, KIND_BASE, 2, 2),
        ]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 16, 1));
        assert!(!mission.loss_matches(0, 15, 1));

        // Successful sale: drop from prev/next only — no permanent sold set.
        mission.forget_sale(3);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 15, 1));
    }

    #[test]
    fn empty_type_table_does_not_false_clear_empty_or_building_only() {
        let mut mission = mission_with("1,55,0,0");
        // No configure → roles empty; unclear rules must not clear.
        mission.register_owner(2, "Greece");
        mission.observe_population(&[unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)], 0);

        let types = types_map(&[(2, "FACT")]);
        let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 55, 0));
        assert!(!mission.loss_matches(0, 56, 0));

        let empty = battle(vec![]);
        mission.observe_losses(&empty, resolve_from(&types));
        assert!(!mission.loss_matches(0, 55, 0));
        assert!(!mission.loss_matches(0, 56, 0));
    }

    #[test]
    fn lowercase_type_id_resolves_via_scratch() {
        let mut mission = mission_with("1,56,0,0");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Greece");
        mission.observe_population(&[unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)], 0);
        let types = types_map(&[(1, "e1")]);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 56, 0));
    }

    #[test]
    fn transport_sink_counts_cargo_and_clear_polls_respect_roles() {
        let mut mission = mission_with("1,55,0,0");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Greece");
        mission.register_owner(3, "Greece");
        // Mark house appeared (observe_population path used by 55 / 56).
        mission.observe_population(
            &[
                unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
                unit(3, SIDE_PLAYER, KIND_TANK, 2, 2),
            ],
            0,
        );

        let types = types_map(&[(1, "E1"), (3, "DEST")]);
        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(3, SIDE_PLAYER, KIND_TANK, 2, 2),
        ]);
        b.set_campaign(true);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 55, 0));
        assert!(!mission.loss_matches(0, 56, 0));

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        mission.observe_losses(&b, resolve_from(&types));
        // Cargo still counts as living land stock.
        assert!(!mission.loss_matches(0, 56, 0));

        // Carrier + cargo gone → unit losses and both clears.
        let empty = battle(vec![]);
        mission.observe_losses(&empty, resolve_from(&types));
        assert!(mission.loss_matches(0, 55, 0));
        assert!(mission.loss_matches(0, 56, 0));

        // Rebuild with only aircraft: neither class blocks, clears stay true.
        mission.register_owner(9, "Greece");
        let air = types_map(&[(9, "ORCA")]);
        let b = battle(vec![unit(9, SIDE_PLAYER, KIND_TANK, 0, 0)]);
        mission.observe_population(&[unit(9, SIDE_PLAYER, KIND_TANK, 0, 0)], 0);
        mission.observe_losses(&b, resolve_from(&air));
        assert!(mission.loss_matches(0, 55, 0));
        assert!(mission.loss_matches(0, 56, 0));

        // Unknown type must not false-clear.
        let mystery = types_map(&[(9, "????")]);
        mission.observe_losses(&b, resolve_from(&mystery));
        assert!(!mission.loss_matches(0, 55, 0));
        assert!(!mission.loss_matches(0, 56, 0));
    }

    #[test]
    fn unrelated_events_skip_unit_scan() {
        let mut mission = mission_with("1,8,0,0");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Greece");
        let types = types_map(&[(1, "E1")]);
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.losses.observed);
        assert!(!mission.loss_matches(0, 16, 0));
        assert!(!mission.loss_matches(0, 55, 0));
    }

    #[test]
    fn campaign_consumed_deleted_sold_excluded_from_loss_counts() {
        let mut mission = mission_with("2,15,0,1,16,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Greece");
        mission.register_owner(3, "Greece");
        let types = types_map(&[(1, "E1"), (2, "FACT"), (3, "HTK")]);
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_BASE, 2, 2),
            unit(3, SIDE_PLAYER, KIND_TANK, 3, 3),
        ]);
        mission.observe_losses(&b, resolve_from(&types));

        // Consumed / Deleted / Sold removals must not increment 15 / 16.
        let mut gone = battle(vec![]);
        gone.set_campaign(true);
        gone.record_campaign_event(CampaignEvent::Consumed { id: 1 });
        gone.record_campaign_event(CampaignEvent::Sold { id: 2 });
        gone.record_campaign_event(CampaignEvent::Deleted { id: 3 });
        mission.observe_losses(&gone, resolve_from(&types));
        assert!(!mission.loss_matches(0, 15, 1));
        assert!(!mission.loss_matches(0, 16, 1));

        // Ordinary absence (no exclude event) still counts once.
        let mut mission = mission_with("1,16,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(4, "Greece");
        let types = types_map(&[(4, "E1")]);
        let b = battle(vec![unit(4, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        mission.observe_losses(&b, resolve_from(&types));
        mission.observe_losses(&battle(vec![]), resolve_from(&types));
        assert!(mission.loss_matches(0, 16, 1));
    }

    /// Greece / Soviets / Cuba triggers in INI order → indices 0 / 1 / 2.
    fn mission_tri_house_loss(event_line: &str) -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Cuba", &[("Country", "Cubans"), ("Allies", "Soviets")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "Cuba")],
            ),
            ("Waypoints", &[("0", "1001")]),
            ("TaskForces", &[("0", "tf")]),
            ("tf", &[("0", "1,E1")]),
            ("TeamTypes", &[("0", "tm")]),
            (
                "tm",
                &[("House", "Greece"), ("TaskForce", "tf"), ("Waypoint", "A")],
            ),
            (
                "Tags",
                &[
                    ("tG", "0,n,trigG"),
                    ("tS", "0,n,trigS"),
                    ("tC", "0,n,trigC"),
                ],
            ),
            (
                "Triggers",
                &[
                    ("trigG", "Greece,<none>,n,0,1,1,1,0"),
                    ("trigS", "Soviets,<none>,n,0,1,1,1,0"),
                    ("trigC", "Cuba,<none>,n,0,1,1,1,0"),
                ],
            ),
            (
                "Events",
                &[
                    ("trigG", event_line),
                    ("trigS", event_line),
                    ("trigC", event_line),
                ],
            ),
            (
                "Actions",
                &[
                    ("trigG", "1,8,0,0,0,0,0,0,A"),
                    ("trigS", "1,8,0,0,0,0,0,0,A"),
                    ("trigC", "1,8,0,0,0,0,0,0,A"),
                ],
            ),
        ]);
        Mission::new(&secs)
    }

    #[test]
    fn same_turn_house_flip_then_destroy_counts_death_time_owner() {
        // Event 16 on each House; unit starts Soviets, flips to Cuba (same side),
        // then disappears before the next observe — credit Cuba, not Soviets.
        let mut mission = mission_tri_house_loss("1,16,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Soviets");
        let types = types_map(&[(1, "E1")]);
        let b = battle(vec![unit(1, 1, KIND_INFANTRY, 1, 1)]);
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(0, 16, 1));
        assert!(!mission.loss_matches(1, 16, 1));
        assert!(!mission.loss_matches(2, 16, 1));

        // Same-turn flip (no observe between register and absence).
        mission.register_owner(1, "Cuba");
        mission.observe_losses(&battle(vec![]), resolve_from(&types));
        assert!(
            !mission.loss_matches(1, 16, 1),
            "prior House must not receive the loss"
        );
        assert!(
            mission.loss_matches(2, 16, 1),
            "death-time House (Cuba) must receive the unit loss"
        );
        assert!(!mission.loss_matches(0, 16, 1));
        // Threshold 2 still unmet.
        assert!(!mission.loss_matches(2, 16, 2));

        // Event 15: building flip Greece → Soviets then destroy.
        let mut mission = mission_tri_house_loss("1,15,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(2, "Greece");
        let types = types_map(&[(2, "FACT")]);
        let b = battle(vec![unit(2, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        mission.observe_losses(&b, resolve_from(&types));
        mission.register_owner(2, "Soviets");
        mission.observe_losses(&battle(vec![]), resolve_from(&types));
        assert!(!mission.loss_matches(0, 15, 1), "old Greece must not count");
        assert!(
            mission.loss_matches(1, 15, 1),
            "death-time Soviets building"
        );
        assert!(!mission.loss_matches(2, 15, 1));
    }

    #[test]
    fn alive_same_turn_house_flip_is_not_a_loss() {
        let mut mission = mission_tri_house_loss("1,16,0,1");
        mission.losses.configure(Some(&rules_types()));
        mission.register_owner(1, "Soviets");
        let types = types_map(&[(1, "E1")]);
        let b = battle(vec![unit(1, 1, KIND_INFANTRY, 1, 1)]);
        mission.observe_losses(&b, resolve_from(&types));
        mission.register_owner(1, "Cuba");
        // Still alive under the new House — transfer must not increment 16.
        mission.observe_losses(&b, resolve_from(&types));
        assert!(!mission.loss_matches(1, 16, 1));
        assert!(!mission.loss_matches(2, 16, 1));
    }
}
