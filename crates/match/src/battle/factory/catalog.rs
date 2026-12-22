//! Rules-driven production catalog: house filter, tech gate, prereqs, factory class,
//! aircraft pad slots, and primary-factory bookkeeping. No fixed type-id allowlist.

use super::naval::{is_shipyard, is_war_factory, needs_shipyard};
use super::queues::{Q_AIRCRAFT, Q_DEFENSES, Q_INFANTRY, Q_LAND, Q_NAVAL, Q_STRUCTURES};
use super::{
    Battle, Card, FACTORY_BUILDING, FACTORY_INFANTRY, KIND_BUILDING, KIND_INFANTRY, KIND_VEHICLE,
    ProducerCounts, Rules, SIDE_PLAYER, TAB_AIRCRAFT, TAB_DEFENSES, TAB_INFANTRY, TAB_STRUCTURES,
    TAB_VEHICLES, Techno, UnitMeta, eq_id, techno_foundation,
};
use crate::rules::PrereqCategory;

/// Factory=AircraftType producers (helipads / airfields).
pub(super) const FACTORY_AIRCRAFT: &str = "AircraftType";

/// Classic MP tech cap when session dialog tech is absent (rules have no mpDialog field).
pub(super) const DEFAULT_MAX_TECH: i32 = 10;

/// Primary / count slots: Building, Infantry, War, Ship, Aircraft.
pub(super) const PRIMARY_SLOTS: usize = 5;
pub(in crate::battle) const P_BUILDING: usize = 0;
pub(in crate::battle) const P_INFANTRY: usize = 1;
pub(in crate::battle) const P_WAR: usize = 2;
pub(in crate::battle) const P_SHIP: usize = 3;
pub(in crate::battle) const P_AIR: usize = 4;

/// Sorted sparse rally points keyed by producer building id.
#[derive(Clone, Default)]
pub(super) struct RallyBook {
    entries: Vec<Rally>,
}

#[derive(Clone, Copy)]
struct Rally {
    producer: u32,
    cell: Option<(i32, i32)>,
    /// An automatic ground exit is not a flight destination.
    assigned: bool,
}

impl RallyBook {
    fn entry(&self, producer: u32) -> Option<Rally> {
        self.entries
            .binary_search_by_key(&producer, |e| e.producer)
            .ok()
            .map(|i| self.entries[i])
    }

    pub(super) fn get(&self, producer: u32) -> Option<(i32, i32)> {
        self.entry(producer).and_then(|r| r.cell)
    }

    pub(super) fn assigned(&self, producer: u32) -> Option<(i32, i32)> {
        self.entry(producer).filter(|r| r.assigned).and_then(|r| r.cell)
    }

    pub(super) fn set(&mut self, producer: u32, cell: (i32, i32), assigned: bool) {
        self.store(producer, Some(cell), assigned);
    }

    pub(super) fn initialized(&self, producer: u32) -> bool {
        self.entry(producer).is_some()
    }

    pub(super) fn store(&mut self, producer: u32, cell: Option<(i32, i32)>, assigned: bool) {
        let point = Rally { producer, cell, assigned };
        match self.entries.binary_search_by_key(&producer, |e| e.producer) {
            Ok(i) => self.entries[i] = point,
            Err(i) => self.entries.insert(i, point),
        }
    }

    pub(super) fn clear(&mut self, producer: u32) {
        if let Ok(i) = self.entries.binary_search_by_key(&producer, |e| e.producer) {
            self.entries.remove(i);
        }
    }

    /// Drop rallies whose producer is no longer a living player building.
    pub(super) fn retain_live(&mut self, live: &[u32]) {
        self.entries.retain(|e| live.binary_search(&e.producer).is_ok());
    }
}

/// Primary factory ids + counts by producer class (min id = primary heir).
/// Optional `crown` overrides auto min-id heir until the crowned id is lost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PrimaryState {
    pub primary: [Option<u32>; PRIMARY_SLOTS],
    pub counts: [u32; PRIMARY_SLOTS],
    pub crown: [Option<u32>; PRIMARY_SLOTS],
}

impl PrimaryState {
    pub(super) fn note(&mut self, slot: usize, id: u32) {
        if slot >= PRIMARY_SLOTS {
            return;
        }
        self.counts[slot] = self.counts[slot].saturating_add(1);
        match self.primary[slot] {
            Some(cur) if cur <= id => {}
            _ => self.primary[slot] = Some(id),
        }
    }

    pub(super) fn get(&self, slot: usize) -> Option<u32> {
        // Crown wins until `retain_live` clears a lost producer.
        if let Some(c) = self.crown.get(slot).copied().flatten() {
            return Some(c);
        }
        self.primary.get(slot).copied().flatten()
    }

    pub(super) fn set_crown(&mut self, slot: usize, id: Option<u32>) {
        if slot < PRIMARY_SLOTS {
            self.crown[slot] = id;
        }
    }

    pub(super) fn count(&self, slot: usize) -> u32 {
        self.counts.get(slot).copied().unwrap_or(0)
    }

    /// Drop crowns whose producer is no longer live.
    pub(super) fn retain_live(&mut self, live: &[u32]) {
        for slot in 0..PRIMARY_SLOTS {
            if let Some(id) = self.crown[slot] {
                if live.binary_search(&id).is_err() {
                    self.crown[slot] = None;
                }
            }
        }
    }
}

/// Helipad dock book: reserved / occupied pad slots for AirportBound production.
#[derive(Clone, Default)]
pub(super) struct PadBook {
    /// `(pad_building_id, dock_index) → craft_id` (0 = reserved empty pending spawn).
    slots: Vec<(u32, u8, u32)>,
}

impl PadBook {
    pub(super) fn clear(&mut self) {
        self.slots.clear();
    }

    pub(super) fn release_craft(&mut self, craft: u32) {
        self.slots.retain(|(_, _, id)| *id != craft);
    }

    pub(super) fn release_dock(&mut self, pad: u32, dock: u8) {
        self.slots.retain(|(p, d, _)| !(*p == pad && *d == dock));
    }

    pub(super) fn release_pad(&mut self, pad: u32) {
        self.slots.retain(|(p, _, _)| *p != pad);
    }

    pub(super) fn retain_live_pads(&mut self, live: &[u32]) {
        self.slots.retain(|(p, _, _)| live.binary_search(p).is_ok());
    }

    pub(super) fn retain_live_craft(&mut self, b: &Battle) {
        self.slots.retain(|(_, _, craft)| {
            *craft == 0
                || b.units()
                    .binary_search_by_key(craft, |u| u.id)
                    .ok()
                    .is_some_and(|i| b.units()[i].hp > 0)
        });
    }

    /// Reserved + occupied dock count across every pad (FIFO air capacity source).
    pub(super) fn used_total(&self) -> u32 {
        self.slots.len() as u32
    }

    /// Count reserved+occupied docks on `pad`.
    pub(super) fn used_on(&self, pad: u32) -> u8 {
        self.slots.iter().filter(|(p, _, _)| *p == pad).count() as u8
    }

    /// True when `craft` already holds a dock (any pad).
    pub(super) fn holds_craft(&self, craft: u32) -> bool {
        craft != 0 && self.slots.iter().any(|(_, _, id)| *id == craft)
    }

    /// True when `(pad, dock)` is already reserved or occupied.
    pub(super) fn is_taken(&self, pad: u32, dock: u8) -> bool {
        self.slots.iter().any(|(p, d, _)| *p == pad && *d == dock)
    }

    pub(super) fn occupy(&mut self, pad: u32, dock: u8, craft: u32) {
        if let Some(slot) = self.slots.iter_mut().find(|(p, d, _)| *p == pad && *d == dock) {
            slot.2 = craft;
            return;
        }
        self.slots.push((pad, dock, craft));
        self.slots.sort_unstable_by_key(|&(p, d, _)| (p, d));
    }

    /// First free dock index on `pad` given `capacity`, or `None`.
    pub(super) fn first_free(&self, pad: u32, capacity: u8) -> Option<u8> {
        for dock in 0..capacity {
            if !self.is_taken(pad, dock) {
                return Some(dock);
            }
        }
        None
    }

    /// Release docks whose craft left the pad cell (takeoff) or died.
    /// Reserved (`craft == 0`) rows stay until spawn finishes or the pad is lost.
    pub(super) fn release_departed(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &std::collections::HashMap<u32, UnitMeta>,
    ) {
        self.slots.retain(|&(pad, dock, craft)| {
            if craft == 0 {
                return true;
            }
            let Some(ci) = b.units().binary_search_by_key(&craft, |u| u.id).ok() else {
                return false;
            };
            if b.units()[ci].hp <= 0 {
                return false;
            }
            let Some(pi) = b.units().binary_search_by_key(&pad, |u| u.id).ok() else {
                return false;
            };
            let pad_u = &b.units()[pi];
            if pad_u.hp <= 0 {
                return false;
            }
            let (w, h) = match b.structure_size(pad) {
                Some(size) if size.0 > 0 && size.1 > 0 => size,
                _ => {
                    let tid = meta.get(&pad).and_then(|m| m.type_id.as_deref());
                    tid.and_then(|t| rules.get(t))
                        .map(techno_foundation)
                        .unwrap_or((1, 1))
                }
            };
            let offsets = meta.get(&pad).and_then(|m| m.type_id.as_deref())
                .and_then(|name| rules.get(name)).and_then(|t| rules.abilities(t.index))
                .map_or(&[][..], |ab| ab.docking_offsets.as_slice());
            let (dx, dy) = dock_cell(pad_u.x, pad_u.y, w, h, dock, offsets);
            let craft_u = &b.units()[ci];
            // Still docked only while on the booked cell (Chebyshev 0).
            craft_u.x == dx && craft_u.y == dy && !b.aircraft_airborne(craft)
        });
    }

    /// Re-dock living AirportBound craft that sit on a free helipad cell (return path).
    /// Builds a cell→(pad,dock) index once, then matches craft by position — never
    /// rescans every helipad per aircraft (eliminates O(craft × pads) full-field walks).
    pub(super) fn reclaim_landed(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &std::collections::HashMap<u32, UnitMeta>,
    ) {
        // One pad pass → free dock cells. Keyed by (x, y); first free dock wins.
        let mut free_cells: Vec<((i32, i32), u32, u8)> = Vec::new();
        for unit in b.units() {
            if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BUILDING {
                continue;
            }
            if b.buildup(unit.id).is_some() {
                continue;
            }
            let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(techno) = rules.get(tid) else {
                continue;
            };
            if !is_aircraft_factory(techno) {
                continue;
            }
            let Some(ab) = rules.abilities(techno.index) else {
                continue;
            };
            if !ab.helipad {
                continue;
            }
            let cap = ab.number_of_docks.max(1);
            let (w, h) = match b.structure_size(unit.id) {
                Some(size) if size.0 > 0 && size.1 > 0 => size,
                _ => techno_foundation(techno),
            };
            for dock in 0..cap {
                if self.is_taken(unit.id, dock) {
                    continue;
                }
                let (dx, dy) = dock_cell(unit.x, unit.y, w, h, dock, &ab.docking_offsets);
                free_cells.push(((dx, dy), unit.id, dock));
            }
        }
        if free_cells.is_empty() {
            return;
        }
        free_cells.sort_unstable_by_key(|&((x, y), pad, dock)| (x, y, pad, dock));

        let mut reclaim: Vec<(u32, u8, u32)> = Vec::new();
        for unit in b.units() {
            if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind == KIND_BUILDING {
                continue;
            }
            if self.holds_craft(unit.id) || b.aircraft_airborne(unit.id) {
                continue;
            }
            let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(techno) = rules.get(tid) else {
                continue;
            };
            if !is_pad_aircraft(rules, techno) {
                continue;
            }
            // Binary search the free-cell index by craft position (no per-craft pad walk).
            let key = (unit.x, unit.y);
            let start = free_cells.partition_point(|&((x, y), _, _)| (x, y) < key);
            if let Some(&((_, _), pad, dock)) = free_cells.get(start) {
                if free_cells[start].0 == key {
                    reclaim.push((pad, dock, unit.id));
                    // Consume this cell so a second craft on the same tile cannot double-book.
                    free_cells.remove(start);
                }
            }
        }
        for (pad, dock, craft) in reclaim {
            if !self.is_taken(pad, dock) && !self.holds_craft(craft) {
                self.occupy(pad, dock, craft);
            }
        }
    }
}

/// Spy-unlocked factory classes (baseline FactoryType.InfantryType / UnitType).
pub(super) const VET_INFANTRY: u8 = 1 << 0;
pub(super) const VET_UNIT: u8 = 1 << 1;

/// Map infiltrate `factory_kind` (1 infantry / 2 unit) onto veteran bits.
pub(in crate::battle) fn veteran_bit_for_factory_kind(kind: u8) -> Option<u8> {
    match kind {
        1 => Some(VET_INFANTRY),
        2 => Some(VET_UNIT),
        _ => None,
    }
}

/// The house flag selects art by catalog class. Naval vehicles can use
/// alternate art even though factory training excludes naval products.
pub(in crate::battle) fn veteran_cameo(mask: u8, rules: &Rules, t: &Techno) -> bool {
    let unlocked = match t.kind {
        KIND_INFANTRY => mask & VET_INFANTRY != 0,
        KIND_VEHICLE => mask & VET_UNIT != 0 && !rules.aircraft_type(t.index),
        KIND_BUILDING => mask & VET_UNIT != 0 && !t.undeploys_into.is_empty(),
        _ => false,
    };
    unlocked && rules.abilities(t.index).map_or(t.kind != KIND_BUILDING, |a| a.trainable)
}

pub(super) fn veteran_covers(mask: u8, rules: &Rules, t: &Techno) -> bool {
    (t.kind == KIND_INFANTRY || !t.naval.naval) && veteran_cameo(mask, rules, t)
}

/// True when `techno` is an AircraftTypes product (fly + no hull ROT) or ConsideredAircraft.
pub(super) fn is_aircraft_product(rules: &Rules, techno: &Techno) -> bool {
    if techno.kind != KIND_VEHICLE {
        return false;
    }
    if rules.considered_aircraft(techno.index) {
        return true;
    }
    // AircraftTypes ingest forces fly and clears body_turn; VehicleTypes keep Some(rot).
    techno.mobility == 2 && techno.body_turn.is_none()
}

pub(super) fn is_aircraft_factory(techno: &Techno) -> bool {
    eq_id(&techno.factory, FACTORY_AIRCRAFT)
}

/// PadAircraft name or AirportBound ability — occupies a helipad dock.
pub(super) fn is_pad_aircraft(rules: &Rules, techno: &Techno) -> bool {
    if !is_aircraft_product(rules, techno) {
        return false;
    }
    if rules
        .general
        .pad_aircraft
        .iter()
        .any(|n| eq_id(n, &techno.id))
    {
        return true;
    }
    rules
        .abilities(techno.index)
        .is_some_and(|a| a.airport_bound)
}

pub(in crate::battle) fn producer_slot(techno: &Techno) -> Option<usize> {
    if eq_id(&techno.factory, FACTORY_BUILDING) {
        Some(P_BUILDING)
    } else if eq_id(&techno.factory, FACTORY_INFANTRY) {
        Some(P_INFANTRY)
    } else if is_aircraft_factory(techno) {
        Some(P_AIR)
    } else if is_shipyard(techno) {
        Some(P_SHIP)
    } else if is_war_factory(techno) {
        Some(P_WAR)
    } else {
        None
    }
}

pub(in crate::battle) fn product_primary_slot(rules: &Rules, techno: &Techno) -> Option<usize> {
    match techno.kind {
        KIND_BUILDING => Some(P_BUILDING),
        KIND_INFANTRY => Some(P_INFANTRY),
        // Helipad-bound only; ConsideredAircraft without AirportBound crowns the war factory.
        KIND_VEHICLE if is_pad_aircraft(rules, techno) => Some(P_AIR),
        KIND_VEHICLE if needs_shipyard(techno) => Some(P_SHIP),
        KIND_VEHICLE => Some(P_WAR),
        _ => None,
    }
}

pub(super) fn tab_for(rules: &Rules, techno: &Techno) -> u8 {
    match techno.kind {
        KIND_INFANTRY => TAB_INFANTRY,
        KIND_VEHICLE if is_pad_aircraft(rules, techno) => TAB_AIRCRAFT,
        KIND_VEHICLE => TAB_VEHICLES,
        KIND_BUILDING => {
            if eq_id(&techno.build_cat, "Combat") {
                TAB_DEFENSES
            } else {
                TAB_STRUCTURES
            }
        }
        _ => TAB_STRUCTURES,
    }
}

/// Production FIFO index from resolved kind / naval / aircraft rules.
pub(super) fn prod_queue_for(rules: &Rules, techno: &Techno) -> u8 {
    match techno.kind {
        KIND_INFANTRY => Q_INFANTRY as u8,
        KIND_VEHICLE if is_pad_aircraft(rules, techno) => Q_AIRCRAFT as u8,
        KIND_VEHICLE if needs_shipyard(techno) => Q_NAVAL as u8,
        KIND_VEHICLE => Q_LAND as u8,
        KIND_BUILDING => {
            if eq_id(&techno.build_cat, "Combat") {
                Q_DEFENSES as u8
            } else {
                Q_STRUCTURES as u8
            }
        }
        _ => Q_STRUCTURES as u8,
    }
}

/// House + tech + stolen + BuildLimit≠0 admissibility for catalog membership.
/// Factory / ordinary prereq gates still apply separately at enable time.
pub(super) fn catalog_admits(
    rules: &Rules,
    faction: u8,
    techno: &Techno,
    max_tech: i32,
    country: Option<&str>,
    stolen: u8,
) -> bool {
    if !rules.faction_owns(faction, techno) {
        return false;
    }
    if !rules.available_to_country(techno, country) {
        return false;
    }
    if !rules.meets_stolen_tech(techno, stolen) {
        return false;
    }
    // TechLevel -1 = never buildable; above session/max → hidden.
    if techno.tech_level < 0 || techno.tech_level > max_tech {
        return false;
    }
    // BuildLimit 0 → never for the human arm (baseline isAvailableForProduction).
    if rules.build_limit_of(techno) == 0 {
        return false;
    }
    matches!(
        techno.kind,
        KIND_INFANTRY | KIND_VEHICLE | KIND_BUILDING
    )
}

/// True when owned + queued count is under BuildLimit (negative = lifetime counter).
pub(super) fn admits_build_limit(
    limit: i32,
    owned: u32,
    queued: u32,
    lifetime: u32,
) -> bool {
    if limit == i32::MAX {
        return true;
    }
    if limit == 0 {
        return false;
    }
    if limit < 0 {
        return lifetime < (-limit) as u32;
    }
    owned.saturating_add(queued) < limit as u32
}

/// Positive finite BuildLimit needs a one-shot owned+queued roster tally.
/// Unlimited (`i32::MAX`) and zero/negative limits skip unit/queue counting.
#[inline]
pub(super) fn limit_needs_roster_tally(limit: i32) -> bool {
    limit > 0 && limit != i32::MAX
}

/// Build sorted catalog cards + parallel queue indices from every indexed techno.
pub(super) fn rebuild_cards(
    faction: u8,
    rules: &Rules,
    producers: &ProducerCounts,
    output: i32,
    drain: i32,
    max_tech: i32,
    country: Option<&str>,
    stolen: u8,
    prices: &super::PriceBook,
    charge_ticks: impl Fn(&Techno, &ProducerCounts, i32, i32) -> u32,
) -> (Vec<Card>, Vec<u8>) {
    let mut paired: Vec<(Card, u8)> = Vec::new();
    for techno in rules.iter() {
        if !catalog_admits(rules, faction, techno, max_tech, country, stolen) {
            continue;
        }
        let (w, h) = techno_foundation(techno);
        let tab = tab_for(rules, techno);
        let qi = prod_queue_for(rules, techno);
        let ticks = charge_ticks(techno, producers, output, drain);
        paired.push((
            Card {
                type_id: techno.id.clone(),
                kind: techno.kind.min(2),
                tab,
                cost: prices.price(rules, techno),
                ticks,
                w,
                h,
                unlocked: false,
                enabled: false,
                water_bound: techno.water_bound,
                adjacent: techno.adjacent,
            },
            qi,
        ));
    }
    paired.sort_by(|a, b| a.0.type_id.cmp(&b.0.type_id));
    let catalog = paired.iter().map(|(c, _)| c.clone()).collect();
    let queues = paired.into_iter().map(|(_, q)| q).collect();
    (catalog, queues)
}

pub(super) fn has_factory_for(owned: &[String], rules: &Rules, techno: &Techno) -> bool {
    match techno.kind {
        KIND_BUILDING => owned.iter().any(|id| {
            rules
                .get(id)
                .map(|t| eq_id(&t.factory, FACTORY_BUILDING))
                .unwrap_or(false)
        }),
        KIND_INFANTRY => owned.iter().any(|id| {
            rules
                .get(id)
                .map(|t| eq_id(&t.factory, FACTORY_INFANTRY))
                .unwrap_or(false)
        }),
        KIND_VEHICLE if is_pad_aircraft(rules, techno) => owned.iter().any(|id| {
            rules
                .get(id)
                .map(is_aircraft_factory)
                .unwrap_or(false)
        }),
        KIND_VEHICLE => {
            let want_yard = needs_shipyard(techno);
            owned.iter().any(|id| {
                rules
                    .get(id)
                    .map(|t| {
                        if want_yard {
                            is_shipyard(t)
                        } else {
                            is_war_factory(t)
                        }
                    })
                    .unwrap_or(false)
            })
        }
        _ => false,
    }
}

pub(super) fn meets_prerequisites_with_proc(
    owned: &[String],
    rules: &Rules,
    techno: &Techno,
    proc_alt: bool,
) -> bool {
    if techno.prerequisites.is_empty() {
        return true;
    }
    for req in &techno.prerequisites {
        if !prereq_satisfied(owned, rules, req, proc_alt) {
            return false;
        }
    }
    true
}

fn prereq_satisfied(owned: &[String], rules: &Rules, req: &str, proc_alt: bool) -> bool {
    let upper = req.to_ascii_uppercase();
    let cat = match upper.as_str() {
        "POWER" => Some(PrereqCategory::Power),
        "FACTORY" => Some(PrereqCategory::Factory),
        "BARRACKS" => Some(PrereqCategory::Barracks),
        "RADAR" => Some(PrereqCategory::Radar),
        "TECH" => Some(PrereqCategory::Tech),
        "PROC" => Some(PrereqCategory::Proc),
        _ => None,
    };
    if let Some(cat) = cat {
        let names = &rules.general.prereq[cat as usize];
        if !names.is_empty() {
            if names.iter().any(|n| owned.iter().any(|id| eq_id(id, n))) {
                return true;
            }
            // PROC also met by PrerequisiteProcAlternate vehicles.
            return cat == PrereqCategory::Proc && proc_alt;
        }
        // Empty General list → classic stock fallback (keeps bare test rules working).
        return match cat {
            PrereqCategory::Power => {
                owned_intersects(owned, &["GAPOWR", "NAPOWR", "NANRCT", "YAPOWR"])
            }
            PrereqCategory::Barracks => {
                owned_intersects(owned, &["NAHAND", "GAPILE", "YABRCK"])
            }
            PrereqCategory::Proc => {
                owned_intersects(owned, &["GAREFN", "NAREFN", "YAREFN"]) || proc_alt
            }
            PrereqCategory::Factory => {
                owned_intersects(owned, &["GAWEAP", "NAWEAP", "YAWEAP"])
            }
            PrereqCategory::Radar => {
                owned_intersects(owned, &["GAAIRC", "NARADR", "AMRADR", "NAPSIS"])
            }
            PrereqCategory::Tech => {
                owned_intersects(owned, &["GATECH", "NATECH", "YATECH"])
            }
        };
    }
    owned.iter().any(|id| eq_id(id, req))
}

fn owned_intersects(owned: &[String], names: &[&str]) -> bool {
    names.iter().any(|n| owned.iter().any(|id| eq_id(id, n)))
}

/// Free aircraft pad slots: sum(Helipad docks) − PadBook reserved/occupied docks.
/// Takeoff releases a book row so the FIFO can accept another craft; living flyers
/// that have left the pad no longer consume capacity.
pub(super) fn air_slot_capacity(
    b: &Battle,
    rules: &Rules,
    meta: &std::collections::HashMap<u32, UnitMeta>,
    pads: &PadBook,
) -> usize {
    let mut docks: u32 = 0;
    for unit in b.units() {
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        // Order slots are available on placement. Actual docking and
        // delivery still require a finished pad in find_air_pad.
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        if let Some(ab) = rules.abilities(techno.index) {
            if ab.helipad {
                docks = docks.saturating_add(u32::from(ab.number_of_docks.max(1)));
            }
        }
    }
    docks.saturating_sub(pads.used_total()) as usize
}

/// Default rally cell just outside the producer footprint (east of door / south edge).
pub(super) fn default_rally_for(
    b: &Battle,
    rules: &Rules,
    producer: u32,
    fx: i32,
    fy: i32,
    factory_t: &Techno,
) -> Option<(i32, i32)> {
    let (w, h) = match b.structure_size(producer) {
        Some(size) if size.0 > 0 && size.1 > 0 => size,
        _ => techno_foundation(factory_t),
    };
    if is_shipyard(factory_t) {
        return b.shipyard_rendezvous(producer, fx, fy);
    }
    if is_aircraft_factory(factory_t) {
        return Some((fx.saturating_add(w / 2), fy.saturating_add(h / 2)));
    }
    // Infantry factories use the barracks exterior rally (south / SE of exit), not the
    // war-factory door-east default — that lands units behind the pad or through walls.
    if eq_id(&factory_t.factory, FACTORY_INFANTRY) {
        return Some(barracks_route(fx, fy, w, h, rules.barracks_door(factory_t.index)).1);
    }
    // Ground war factory: one cell east of the factory door (Bib apron → door at x+w−1).
    let apron = rules
        .factory_lane(factory_t.index)
        .is_some_and(|lane| lane.apron);
    let door_x = fx
        .saturating_add(w)
        .saturating_sub(i32::from(apron));
    let lane_y = fy.saturating_add(h / 2);
    Some((door_x.saturating_add(1), lane_y))
}

/// Relative exit cell inside an infantry-factory footprint.
///
/// Compact / short footprints park on the south edge (mid-south when wider than 2);
/// larger footprints use the south-west corner.
fn barracks_exit_rel(w: i32, h: i32, south: bool) -> (i32, i32) {
    let w = w.max(1);
    let h = h.max(1);
    if w <= 2 || h <= 2 {
        let mut rx = w.saturating_sub(1);
        let ry = h.saturating_sub(1);
        if south && w > 2 {
            rx = w / 2;
        }
        (rx, ry)
    } else {
        (0, h.saturating_sub(1))
    }
}

/// Door and first exterior waypoint. Untagged producers use the open edge of the footprint.
pub(super) fn barracks_route(
    fx: i32, fy: i32, w: i32, h: i32, door: Option<crate::rules::BarracksDoor>,
) -> ((i32, i32), (i32, i32)) {
    let south = (w > 2 && h > 2)
        || door.map_or(w > 2, |kind| kind == crate::rules::BarracksDoor::South);
    let (dx, dy) = barracks_exit_rel(w, h, south);
    let start = (fx.saturating_add(dx), fy.saturating_add(dy));
    let end = (
        start.0.saturating_add(i32::from(!south && w <= 2)),
        start.1.saturating_add(i32::from(south || h <= 2)),
    );
    (start, end)
}

/// Production, landing and dock accounting use the same authored offset.
fn dock_cell(fx: i32, fy: i32, w: i32, h: i32, dock: u8,
    offsets: &[Option<rera21_sim::battle::AirfieldSlot>]) -> (i32, i32) {
    let authored = offsets.get(usize::from(dock)).copied().flatten();
    let (x, y) = rera21_sim::battle::AirfieldSlot::offset(w, h, dock, authored);
    (fx + (x + 128).div_euclid(256), fy + (y + 128).div_euclid(256))
}

/// Pick primary (then id-ordered) air factory with a free dock for AirportBound spawn.
pub(super) fn find_air_pad(
    b: &Battle,
    rules: &Rules,
    meta: &std::collections::HashMap<u32, UnitMeta>,
    primary: &PrimaryState,
    pads: &PadBook,
) -> Option<(u32, u8, i32, i32)> {
    let prefer = primary.get(P_AIR);
    let n = b.units().len();
    for pass in 0..2u8 {
        for i in 0..n {
            let u = &b.units()[i];
            if u.side != SIDE_PLAYER || u.hp <= 0 || u.kind != KIND_BUILDING {
                continue;
            }
            if pass == 0 && prefer.is_some() {
                if prefer != Some(u.id) {
                    continue;
                }
            } else if prefer == Some(u.id) {
                continue;
            }
            if b.buildup(u.id).is_some() {
                continue;
            }
            let Some(tid) = meta.get(&u.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(techno) = rules.get(tid) else {
                continue;
            };
            if !is_aircraft_factory(techno) {
                continue;
            }
            let Some(ab) = rules.abilities(techno.index) else {
                continue;
            };
            if !ab.helipad {
                continue;
            }
            let cap = ab.number_of_docks.max(1);
            let Some(dock) = pads.first_free(u.id, cap) else {
                continue;
            };
            let (w, h) = match b.structure_size(u.id) {
                Some(size) if size.0 > 0 && size.1 > 0 => size,
                _ => techno_foundation(techno),
            };
            let (x, y) = dock_cell(u.x, u.y, w, h, dock, &ab.docking_offsets);
            return Some((u.id, dock, x, y));
        }
        if pass == 0 && prefer.is_none() {
            break;
        }
    }
    None
}
