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

/// Scenario type role for clear polls; absent / unknown must not force a clear.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeRole {
    Building,
    Land,
    Naval,
    Air,
    /// A building whose mobile form counts towards the land force.
    Deployed,
    /// Insignificant objects still belong to the owner's unit roster.
    Insignificant,
    /// DontScore excludes this type from both sets of counters.
    Unscored,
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
    /// Normalized type id → stock role, resolved once from the active rules.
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
    fn role(&mut self, raw: Option<&str>) -> Option<TypeRole> {
        raw.and_then(|id| lookup_role(&self.roles, &mut self.scratch, id.trim()))
    }

    /// Events 9 and 11 use the house's infantry and vehicle lists.
    /// Keep an unknown unit present rather than prematurely clearing its house.
    pub(super) fn counts_unit(&mut self, raw: Option<&str>) -> bool {
        !matches!(self.role(raw), Some(TypeRole::Air | TypeRole::Unscored))
    }

    pub(super) fn counts_building(&mut self, raw: Option<&str>) -> bool {
        !matches!(
            self.role(raw),
            Some(TypeRole::Insignificant | TypeRole::Unscored | TypeRole::Deployed)
        )
    }

    fn reset_stock(&mut self) {
        for h in &mut self.houses {
            h.has_naval = false;
            h.has_land = false;
            h.has_unknown = false;
        }
    }

    fn note_building(&mut self, owner: usize, raw: Option<&str>) {
        if self.role(raw) == Some(TypeRole::Deployed)
            && let Some(house) = self.houses.get_mut(owner)
        {
            house.has_land = true;
        }
    }

    fn note_stock(&mut self, owner: usize, raw: Option<&str>) {
        let Some(house) = self.houses.get_mut(owner) else {
            return;
        };
        match raw.and_then(|id| lookup_role(&self.roles, &mut self.scratch, id.trim())) {
            None => house.has_unknown = true,
            Some(TypeRole::Naval) => house.has_naval = true,
            Some(TypeRole::Land) => house.has_land = true,
            Some(
                TypeRole::Air
                | TypeRole::Building
                | TypeRole::Insignificant
                | TypeRole::Unscored
                | TypeRole::Deployed,
            ) => {}
        }
    }

    /// Read Infantry / Vehicle / Aircraft / Building type lists once.
    pub(super) fn configure(&mut self, rule_sections: Option<&Sections>) {
        self.roles.clear();
        let Some(rules) = rule_sections else {
            return;
        };
        let index = SectionIndex::new(rules);
        ingest_types(&index, "BuildingTypes", TypeRole::Building, &mut self.roles);
        ingest_types(&index, "AircraftTypes", TypeRole::Air, &mut self.roles);
        ingest_types(&index, "InfantryTypes", TypeRole::Land, &mut self.roles);
        ingest_types(&index, "VehicleTypes", TypeRole::Land, &mut self.roles);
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
            self.losses.reset_stock();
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
    /// Events 55 / 56: P2 house has no living naval / land stock.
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
                let Some(slot) = self.loss_house_slot(param) else {
                    return false;
                };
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
        if need_clear {
            if building {
                self.losses.note_building(owner, resolve(id));
            } else {
                self.losses.note_stock(owner, resolve(id));
            }
        }
    }

    /// Infantry leave house and type stock when their own body strip ends.
    /// A separate effect such as an explosion does not hold an infantry slot.
    pub(crate) fn count_retiring_infantry(
        &mut self,
        battle: &Battle,
        rules: Option<&crate::rules::Rules>,
    ) {
        for (id, key) in battle.retiring_infantry() {
            let raw = rules
                .and_then(|r| r.get_by_index(key.checked_sub(1)?))
                .map(|t| t.id.as_str());
            if let Some(&owner) = self.owner_by_unit.get(&id) {
                if let Some(pop) = self.house_pops.get_mut(owner) {
                    pop.has_units |= self.losses.counts_unit(raw);
                }
                if self.losses.need_clear {
                    self.losses.note_stock(owner, raw);
                }
            }
            if !self.tech_types.is_empty()
                && let Some(tid) = raw
            {
                self.note_type(tid);
            }
        }
    }

    /// Update level checks after an action, leaving cumulative loss history intact.
    pub(super) fn refresh_stock<'a, 'b>(
        &mut self,
        units: impl Iterator<Item = &'a rera21_sim::battle::Unit>,
        resolve: impl Fn(u32) -> Option<&'b str>,
    ) {
        if !self.losses.need_clear {
            return;
        }
        self.losses.reset_stock();
        for u in units {
            if let Some(&owner) = self.owner_by_unit.get(&u.id) {
                if u.kind == KIND_BASE {
                    self.losses.note_building(owner, resolve(u.id));
                } else {
                    self.losses.note_stock(owner, resolve(u.id));
                }
            }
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
        let fields = index.get(&name).unwrap_or_default();
        let flag = |key| entry(fields, key).is_some_and(parse_bool_flag);
        let stock = match role {
            TypeRole::Air => TypeRole::Air,
            _ if flag("DontScore") => TypeRole::Unscored,
            _ if flag("Insignificant") => TypeRole::Insignificant,
            TypeRole::Building if deployed_land_unit(index, fields) => TypeRole::Deployed,
            TypeRole::Land if flag("Naval") => TypeRole::Naval,
            _ => role,
        };
        roles.entry(name).or_insert(stock);
    }
}

/// A one-cell deployable or a deployed resource gatherer contributes to the
/// land-force tally. A regular yard that can pack into a vehicle stays a building.
fn deployed_land_unit(index: &SectionIndex<'_>, fields: &[(String, String)]) -> bool {
    let Some(mobile) = entry(fields, "UndeploysInto").filter(|name| !is_none(name)) else {
        return false;
    };
    entry(fields, "Foundation").and_then(crate::rules::parse_foundation_size) == Some((1, 1))
        || index
            .get(mobile)
            .and_then(|fields| entry(fields, "ResourceGatherer"))
            .is_some_and(parse_bool_flag)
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
mod tests;
