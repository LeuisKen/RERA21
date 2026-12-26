//! Campaign world-event observer: cell / object entry, line cross, tagged combat
//! loss from `CampaignEvent`, health thresholds, building presence, discovery /
//! selection focus, new-building / produce pulses (19 / 20 / 21 / 22),
//! near-waypoint (34), bridge collapse (31), and immediate-entry / compound
//! delivery helpers. Consumed by `Mission` via `matches` / `consume` /
//! `repeat` / `clear`; no snapshot output.

mod conditions;
mod health;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem;

use rera21_sim::battle::{Battle, CampaignEvent, KIND_BASE, KIND_INFANTRY, KIND_TANK};

use super::{Mission, RepeatMode, Sections, TriggerEvent};

use conditions::{
    BridgeState, DeliveredEntries, EventSubject, is_compound_entry_set, is_immediate_entry_set,
    push_unique,
};

pub(crate) use conditions::EventSubject as EnterLossSubject;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TargetId {
    Cell(i32),
    Unit(u32),
}

#[derive(Clone, Copy)]
struct EnterPulse {
    /// CellTag tile enter, or tagged object enter (`CampaignEvent::Enter` target).
    target: TargetId,
    /// Tile overflight only; object enters always count for event 1.
    airborne: bool,
    house: Option<usize>,
}

/// Ground move into a cell this tick (no tag string); keyed under x / y for 25 / 26.
/// `cell` is the real entered cell key — OnceAll debits this, not the line marker.
#[derive(Clone, Copy)]
struct MovePulse {
    cell: i32,
    house: Option<usize>,
}

#[derive(Clone, Copy)]
struct AttackPulse {
    unit: u32,
    attacker_house: Option<usize>,
}

#[derive(Clone, Copy)]
struct BuildPulse {
    bidx: usize,
    house: Option<usize>,
}

/// New on-field unit/aircraft production (events 20 / 21 / 22).
#[derive(Clone, Copy)]
struct ProducePulse {
    /// Trigger event kind: 20 vehicle, 21 infantry, 22 aircraft.
    kind: u32,
    tidx: usize,
    house: Option<usize>,
}

/// Real tile enter this tick (had a prior on-field position); used by event 34.
#[derive(Clone, Copy)]
struct TileEnter {
    x: i32,
    y: i32,
    house: Option<usize>,
}

#[derive(Clone)]
pub(super) struct TagBind {
    pub(super) tag: String,
    pub(super) repeat: RepeatMode,
}

/// Per-trigger / per-tag world pulses and OnceAll progress.
pub(super) struct WorldEvents {
    /// Trigger index → inherited tag binding (absent = no tag).
    binds: Vec<Option<TagBind>>,
    /// Cell key → normalized tag (sparse reverse index).
    cell_to_tag: HashMap<i32, String>,
    /// Event-25 tags → CellTag cells (only tags bound to triggers that list 25).
    line_cells_h: HashMap<String, Vec<i32>>,
    /// Event-26 tags → CellTag cells (only tags bound to triggers that list 26).
    line_cells_v: HashMap<String, Vec<i32>>,
    /// Any line-cross CellTag registered; gates per-tick move-pulse work.
    line_watch: bool,
    /// Unit id → normalized tag (from `objectTags` only).
    object_tags: HashMap<u32, String>,
    /// Registered objects still unknown to the player, in stable id order.
    unseen: Vec<u32>,
    /// Building type name (normalized) → 0-based first-occurrence index.
    building_index: HashMap<String, usize>,
    /// VehicleTypes occurrence ordinal (event 20).
    vehicle_index: HashMap<String, usize>,
    /// InfantryTypes occurrence ordinal (event 21).
    infantry_index: HashMap<String, usize>,
    /// AircraftTypes occurrence ordinal (event 22); never merged into vehicles.
    aircraft_index: HashMap<String, usize>,
    /// Map waypoint number → (rx, ry) for ComesNearWaypoint (34).
    waypoints: HashMap<u32, (i32, i32)>,
    /// True when any bound trigger lists event 34 (gates tile-enter collection).
    near_watch: bool,
    /// True when any bound trigger lists EnteredBy (1) or 59 (gates cell/object enter pulses).
    enter_watch: bool,
    extended_cell_entry: bool,
    /// `[Houses]` id → population slot (sorted house-key order, aligned with Mission).
    house_id_to_slot: HashMap<i64, usize>,
    /// OnceAll remaining targets per trigger index.
    once_all: HashMap<usize, HashSet<TargetId>>,
    /// Prior-frame living unit ids.
    prev_alive: HashSet<u32>,
    /// Scratch alive set; swapped with `prev_alive` each observe.
    next_alive: HashSet<u32>,
    /// Prior-frame positions for living units.
    prev_pos: HashMap<u32, (i32, i32)>,
    /// Scratch positions; swapped with `prev_pos` each observe.
    next_pos: HashMap<u32, (i32, i32)>,
    /// Prior-frame live building unit ids (registered `BuildingTypes` only).
    prev_buildings: HashSet<u32>,
    /// Scratch building set; swapped with `prev_buildings` each observe.
    next_buildings: HashSet<u32>,
    /// First `observe` only seeds state (no entry / death / build pulses).
    seeded: bool,
    /// House slot → building-type index → live count.
    building_counts: HashMap<usize, HashMap<usize, u32>>,
    /// Living building unit id → `BuildingTypes` occurrence ordinal (house optional).
    pub(super) building_ordinals: HashMap<u32, usize>,
    /// This-frame pulses (cleared by `clear`).
    enters: HashMap<String, Vec<EnterPulse>>,
    /// This-frame non-air moves by destination y (event 25); no tag strings.
    move_by_y: HashMap<i32, Vec<MovePulse>>,
    /// This-frame non-air moves by destination x (event 26); no tag strings.
    move_by_x: HashMap<i32, Vec<MovePulse>>,
    attacks: HashMap<String, Vec<AttackPulse>>,
    /// Event 7: sourced combat `Destroyed` only.
    destroy_sourced: HashMap<String, Vec<u32>>,
    /// Events 29 / 48: `Destroyed`, permanent `OwnerChanged`, `Sold`.
    removed: HashMap<String, Vec<u32>>,
    /// Event 48 only: `Consumed` (not ordinary combat / capture loss for 29).
    consumed: HashMap<String, Vec<u32>>,
    /// Combat health-band pulses: 0=100% (38), 1=50% (39), 2=25% (40).
    health_combat: [HashMap<String, Vec<u32>>; 3],
    /// Any health-band pulses: 0=100% (41), 1=50% (42), 2=25% (43).
    health_any: [HashMap<String, Vec<u32>>; 3],
    /// Tag → discovered CellTag cells / on-field object units (event 4).
    discovered: HashMap<String, Vec<TargetId>>,
    /// Tag → selected on-field object units (event 33).
    selected: HashMap<String, Vec<u32>>,
    /// New live buildings this frame (event 19); seed / transfers excluded.
    builds: Vec<BuildPulse>,
    /// New on-field produce pulses (20 / 21 / 22); seed / transfer / cargo excluded.
    produces: Vec<ProducePulse>,
    /// Real on-field tile enters this frame (event 34); birth / unload excluded.
    tile_enters: Vec<TileEnter>,
    /// Bridge piece HP diff → collapse cell keys (event 31).
    bridge: BridgeState,
    /// Immediately delivered EnterObject pulses (compound dedup).
    delivered_entries: DeliveredEntries,
    /// Same-tick Enter targets that preceded a loss on the same id (capture path).
    pre_loss_enters: Vec<EventSubject>,
}

impl WorldEvents {
    pub(super) fn new(sections: &Sections, by_id: &HashMap<String, usize>) -> Self {
        let index = SectionIndex::new(sections);
        let tags = read_tags(&index);
        let tag_names: HashSet<&str> = tags.iter().map(|(t, _)| t.as_str()).collect();
        let links = read_trigger_links(&index, by_id);
        let house_id_to_slot = read_house_id_to_slot(&index);
        let n = by_id
            .values()
            .copied()
            .max()
            .map_or(0, |i| i.saturating_add(1));
        let mut binds = vec![None; n];
        // Later tags win. A visited link and its entire suffix are already
        // bound, so a cycle or shared chain requires no extra traversal.
        for (tag, info) in tags.iter().rev() {
            if tag.is_empty() {
                continue;
            }
            let Some(&start) = by_id.get(&info.trigger) else {
                continue;
            };
            let mut idx = start;
            while idx < binds.len() && binds[idx].is_none() {
                binds[idx] = Some(TagBind {
                    tag: tag.clone(),
                    repeat: info.repeat,
                });
                let Some(next) = links.get(&idx).and_then(|l| l.attached) else {
                    break;
                };
                idx = next;
            }
        }

        // Tags that actually need line watches: Events 25 / 26 on bound triggers.
        // TODO(compat): when [Events] is absent (standalone WorldEvents tests), every
        // inherited bind participates so matches(25/26) keep working; real maps always
        // ship Events and then only listed 25/26 tags are indexed.
        let (want_h, want_v) = read_line_want_tags(&index, by_id, &binds);

        // Single O(N) pass over CellTags; reverse index for OnceAll + filtered line cells.
        let mut tag_cells: HashMap<String, Vec<i32>> = HashMap::new();
        let mut cell_to_tag: HashMap<i32, String> = HashMap::new();
        let mut line_cells_h: HashMap<String, Vec<i32>> = HashMap::new();
        let mut line_cells_v: HashMap<String, Vec<i32>> = HashMap::new();
        if let Some(entries) = index.get("CellTags") {
            for (key, value) in entries {
                if is_none(value) {
                    continue;
                }
                let Ok(cell) = key.trim().parse::<i32>() else {
                    continue;
                };
                let tag = normalize(value);
                if tag.is_empty() || !tag_names.contains(tag.as_str()) {
                    continue;
                }
                if want_h.contains(tag.as_str()) {
                    line_cells_h.entry(tag.clone()).or_default().push(cell);
                }
                if want_v.contains(tag.as_str()) {
                    line_cells_v.entry(tag.clone()).or_default().push(cell);
                }
                tag_cells.entry(tag.clone()).or_default().push(cell);
                cell_to_tag.insert(cell, tag);
            }
        }
        let line_watch = !line_cells_h.is_empty() || !line_cells_v.is_empty();
        let near_watch = read_near_watch(&index, by_id);
        let enter_watch = read_enter_watch(&index, by_id);
        let waypoints = read_waypoints(&index);

        let mut once_all = HashMap::new();
        for (idx, bind) in binds.iter().enumerate() {
            let Some(bind) = bind else {
                continue;
            };
            if bind.repeat != RepeatMode::OnceAll {
                continue;
            }
            let mut set = HashSet::new();
            if let Some(cells) = tag_cells.get(&bind.tag) {
                for &cell in cells {
                    set.insert(TargetId::Cell(cell));
                }
            }
            once_all.insert(idx, set);
        }

        Self {
            binds,
            cell_to_tag,
            line_cells_h,
            line_cells_v,
            line_watch,
            object_tags: HashMap::new(),
            unseen: Vec::new(),
            building_index: HashMap::new(),
            vehicle_index: HashMap::new(),
            infantry_index: HashMap::new(),
            aircraft_index: HashMap::new(),
            waypoints,
            near_watch,
            enter_watch,
            extended_cell_entry: rera21_profiles::classic::YURI.module.extended_cell_entry,
            house_id_to_slot,
            once_all,
            prev_alive: HashSet::new(),
            next_alive: HashSet::new(),
            prev_pos: HashMap::new(),
            next_pos: HashMap::new(),
            prev_buildings: HashSet::new(),
            next_buildings: HashSet::new(),
            seeded: false,
            building_counts: HashMap::new(),
            building_ordinals: HashMap::new(),
            enters: HashMap::new(),
            move_by_y: HashMap::new(),
            move_by_x: HashMap::new(),
            attacks: HashMap::new(),
            destroy_sourced: HashMap::new(),
            removed: HashMap::new(),
            consumed: HashMap::new(),
            health_combat: [HashMap::new(), HashMap::new(), HashMap::new()],
            health_any: [HashMap::new(), HashMap::new(), HashMap::new()],
            discovered: HashMap::new(),
            selected: HashMap::new(),
            builds: Vec::new(),
            produces: Vec::new(),
            tile_enters: Vec::new(),
            bridge: BridgeState::default(),
            delivered_entries: DeliveredEntries::default(),
            pre_loss_enters: Vec::new(),
        }
    }

    /// Overlay Mission `house_by_id` → population slots onto `house_id_to_slot`
    /// so OnceAll house filters stay aligned after Countries resolve.
    pub(super) fn bind_house_slots(
        &mut self,
        houses: &HashMap<i64, String>,
        slots: &HashMap<String, usize>,
    ) {
        self.house_id_to_slot.clear();
        for (&id, name) in houses {
            if let Some(&slot) = slots.get(name) {
                self.house_id_to_slot.insert(id, slot);
            }
        }
    }

    pub(super) fn configure(
        &mut self,
        rule_sections: Option<&Sections>,
        object_tags: &BTreeMap<String, String>,
    ) {
        self.building_index.clear();
        self.vehicle_index.clear();
        self.infantry_index.clear();
        self.aircraft_index.clear();
        if let Some(rules) = rule_sections {
            let index = SectionIndex::new(rules);
            load_type_index(&index, "BuildingTypes", &mut self.building_index);
            load_type_index(&index, "VehicleTypes", &mut self.vehicle_index);
            load_type_index(&index, "InfantryTypes", &mut self.infantry_index);
            load_type_index(&index, "AircraftTypes", &mut self.aircraft_index);
        }

        // Drop prior unit targets from OnceAll sets, then re-register.
        for set in self.once_all.values_mut() {
            set.retain(|t| matches!(t, TargetId::Cell(_)));
        }
        self.object_tags.clear();
        for (id_raw, tag_raw) in object_tags {
            let Ok(id) = id_raw.trim().parse::<u32>() else {
                continue;
            };
            if is_none(tag_raw) {
                continue;
            }
            let tag = normalize(tag_raw);
            if tag.is_empty() {
                continue;
            }
            self.object_tags.insert(id, tag);
        }
        self.unseen.clear();
        self.unseen.extend(self.object_tags.keys().copied());
        self.unseen.sort_unstable();
        for (idx, bind) in self.binds.iter().enumerate() {
            let Some(bind) = bind else {
                continue;
            };
            if bind.repeat != RepeatMode::OnceAll {
                continue;
            }
            let set = self.once_all.entry(idx).or_default();
            for (&unit, tag) in &self.object_tags {
                if tag == &bind.tag {
                    set.insert(TargetId::Unit(unit));
                }
            }
        }
        // Pre-seed health band keys so observe hits can push without cloning tags.
        for m in self
            .health_combat
            .iter_mut()
            .chain(self.health_any.iter_mut())
        {
            m.retain(|k, _| self.object_tags.values().any(|t| t == k));
            for tag in self.object_tags.values() {
                m.entry(tag.clone()).or_default().clear();
            }
        }
    }

    pub(super) fn observe<'a>(
        &mut self,
        battle: &Battle,
        resolve: impl Fn(u32) -> Option<(&'a str, bool)>,
        owner_by_unit: &HashMap<u32, usize>,
    ) {
        self.enters.clear();
        if self.line_watch {
            self.move_by_y.clear();
            self.move_by_x.clear();
        }
        self.attacks.clear();
        self.destroy_sourced.clear();
        self.removed.clear();
        self.consumed.clear();
        // Clear pulse vectors in place; keep pre-seeded tag keys (no per-hit String alloc).
        for m in self
            .health_combat
            .iter_mut()
            .chain(self.health_any.iter_mut())
        {
            for v in m.values_mut() {
                v.clear();
            }
        }
        self.discovered.clear();
        self.selected.clear();
        self.builds.clear();
        self.produces.clear();
        if self.near_watch {
            self.tile_enters.clear();
        }
        // Bridge pulses / delivered-entry ledger live until `clear` so the host can
        // feed bridges (`Mission::observe_bridges`) and note immediate Enter delivery
        // after `observe` this tick.
        self.pre_loss_enters.clear();
        self.building_counts.clear();
        self.building_ordinals.clear();
        self.next_alive.clear();
        self.next_pos.clear();
        self.next_buildings.clear();

        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            self.next_alive.insert(unit.id);
            self.next_pos.insert(unit.id, (unit.x, unit.y));
            if let Some((type_id, _)) = resolve(unit.id) {
                if unit.kind == KIND_BASE {
                    let key = normalize(type_id);
                    if let Some(&bidx) = self.building_index.get(&key) {
                        // Ordinals cover every live registered building; house is optional.
                        self.building_ordinals.insert(unit.id, bidx);
                        self.next_buildings.insert(unit.id);
                        if let Some(&house) = owner_by_unit.get(&unit.id) {
                            *self
                                .building_counts
                                .entry(house)
                                .or_default()
                                .entry(bidx)
                                .or_insert(0) += 1;
                        }
                    }
                }
            }
        }

        // Limbo cargo leaves the active roster but stays alive for mission survival.
        // Skip positions so passengers never emit enter cell / tile pulses.
        for (_, unit) in battle.passengers() {
            if unit.hp <= 0 {
                continue;
            }
            self.next_alive.insert(unit.id);
        }

        if !self.seeded {
            mem::swap(&mut self.prev_alive, &mut self.next_alive);
            mem::swap(&mut self.prev_pos, &mut self.next_pos);
            mem::swap(&mut self.prev_buildings, &mut self.next_buildings);
            self.seeded = true;
            return;
        }

        // Event 19: first frame a live registered building id appears (spawn or MCV→base).
        // Starting buildings were seeded above; owner transfers of existing ids do not pulse.
        for (&id, &bidx) in &self.building_ordinals {
            if self.prev_buildings.contains(&id) {
                continue;
            }
            self.builds.push(BuildPulse {
                bidx,
                house: owner_by_unit.get(&id).copied(),
            });
        }

        // Events 20 / 21 / 22: first on-field appearance of a non-building id.
        // Seed, owner transfer, and cargo exit stay in prev_alive → no produce pulse.
        if !self.vehicle_index.is_empty()
            || !self.infantry_index.is_empty()
            || !self.aircraft_index.is_empty()
        {
            for unit in battle.units() {
                if unit.hp <= 0 || unit.kind == KIND_BASE {
                    continue;
                }
                if self.prev_alive.contains(&unit.id) {
                    continue;
                }
                let Some((type_id, _)) = resolve(unit.id) else {
                    continue;
                };
                let key = normalize(type_id);
                let house = owner_by_unit.get(&unit.id).copied();
                // AircraftTypes wins over VehicleTypes so flyers are never mixed as vehicles.
                if let Some(&tidx) = self.aircraft_index.get(&key) {
                    self.produces.push(ProducePulse {
                        kind: 22,
                        tidx,
                        house,
                    });
                } else if unit.kind == KIND_INFANTRY {
                    if let Some(&tidx) = self.infantry_index.get(&key) {
                        self.produces.push(ProducePulse {
                            kind: 21,
                            tidx,
                            house,
                        });
                    }
                } else if unit.kind == KIND_TANK {
                    if let Some(&tidx) = self.vehicle_index.get(&key) {
                        self.produces.push(ProducePulse {
                            kind: 20,
                            tidx,
                            house,
                        });
                    }
                }
            }
        }

        // Entry pulses: move into a CellTag (spawn / first sight never counts).
        // Line crosses 25/26: one non-air move pulse per mover, reused via x/y maps.
        // Event 34: same real-move filter (birth / unload have no prev_pos).
        // Skip the mover walk entirely when no enter / near / line events are bound.
        if self.enter_watch || self.near_watch || self.line_watch {
            for unit in battle.units() {
                if unit.hp <= 0 {
                    continue;
                }
                let (id, x, y) = (unit.id, unit.x, unit.y);
                let Some(&(px, py)) = self.prev_pos.get(&id) else {
                    continue;
                };
                if (px, py) == (x, y) {
                    continue;
                }
                let airborne = resolve(id).map(|(_, air)| air).unwrap_or(false);
                let house = owner_by_unit.get(&id).copied();
                if self.near_watch {
                    self.tile_enters.push(TileEnter { x, y, house });
                }
                if self.enter_watch {
                    self.enter_cell(battle, id, x, y, airborne, house);
                }
                if self.line_watch && !airborne {
                    if let Some(cell) = cell_key(x, y) {
                        let pulse = MovePulse { cell, house };
                        if !self.line_cells_h.is_empty() {
                            self.move_by_y.entry(y).or_default().push(pulse);
                        }
                        if !self.line_cells_v.is_empty() {
                            self.move_by_x.entry(x).or_default().push(pulse);
                        }
                    }
                }
            }
        }

        // Health threshold pulses from real campaign HP drops (not removals).
        health::collect_health_pulses(
            battle.campaign_health_changes(),
            &self.object_tags,
            &mut self.health_combat,
            &mut self.health_any,
        );

        // Use one completed tick of damage. Attached attackers can hurt
        // a host without a projectile, and a projectile also records a wound.
        for &(unit, _, _, source, _, _) in battle.settled_wounds() {
            let Some(tag) = self.object_tags.get(&unit) else {
                continue;
            };
            let attacker_house = owner_by_unit.get(&source).copied();
            self.attacks
                .entry(tag.clone())
                .or_default()
                .push(AttackPulse {
                    unit,
                    attacker_house,
                });
        }

        // Object enter / loss pulses from the campaign event chain (real order).
        // Absence alone never raises 7 / 29 / 48; Deleted is silent; cargo hide is not death.
        // Enter that precedes same-target OwnerChanged / Destroyed / Sold → pre_loss_enters
        // (Mission fires immediate EnteredBy before evaluating linked 29 / 48).
        let mut pending_enter: HashMap<u32, u32> = HashMap::new();
        for event in battle.campaign_events() {
            match *event {
                CampaignEvent::Touchdown { id, x, y } => {
                    if self.enter_watch {
                        self.enter_cell(battle, id, x, y, false, owner_by_unit.get(&id).copied());
                    }
                }
                CampaignEvent::Enter { target, actor } => {
                    // No EnteredBy (1/59) bound → skip pulses and capture pre_loss tracking.
                    if !self.enter_watch {
                        continue;
                    }
                    let Some(tag) = self.object_tags.get(&target) else {
                        continue;
                    };
                    // Capture path: Enter before same-target loss → pre_loss_enters.
                    pending_enter.insert(target, actor);
                    // Source = actor house; target = entered object (never the building owner).
                    let house = owner_by_unit.get(&actor).copied();
                    self.enters
                        .entry(tag.clone())
                        .or_default()
                        .push(EnterPulse {
                            target: TargetId::Unit(target),
                            airborne: false,
                            house,
                        });
                }
                CampaignEvent::Destroyed { id, attacker } => {
                    let Some(tag) = self.object_tags.get(&id) else {
                        continue;
                    };
                    // 29 / 48 always; event 7 only when a real firer is present (never 0).
                    let sub = EventSubject::destroyed(id, attacker);
                    let bucket = self.removed.entry(tag.clone()).or_default();
                    push_unique(bucket, id);
                    if sub.sourced_kill() {
                        let sourced = self.destroy_sourced.entry(tag.clone()).or_default();
                        push_unique(sourced, id);
                    }
                    if let Some(actor) = pending_enter.remove(&id) {
                        self.pre_loss_enters.push(EventSubject::enter(id, actor));
                    }
                }
                CampaignEvent::OwnerChanged { id } | CampaignEvent::Sold { id } => {
                    let Some(tag) = self.object_tags.get(&id) else {
                        continue;
                    };
                    let bucket = self.removed.entry(tag.clone()).or_default();
                    push_unique(bucket, id);
                    if let Some(actor) = pending_enter.remove(&id) {
                        self.pre_loss_enters.push(EventSubject::enter(id, actor));
                    }
                }
                CampaignEvent::Consumed { id } => {
                    let Some(tag) = self.object_tags.get(&id) else {
                        continue;
                    };
                    let bucket = self.consumed.entry(tag.clone()).or_default();
                    push_unique(bucket, id);
                }
                CampaignEvent::Deleted { .. } => {}
            }
        }

        mem::swap(&mut self.prev_alive, &mut self.next_alive);
        mem::swap(&mut self.prev_pos, &mut self.next_pos);
        mem::swap(&mut self.prev_buildings, &mut self.next_buildings);
    }

    // Both a move and a vertical landing can reach the same tagged cell.
    // Merge equivalent arrivals within this observation window.
    fn enter_cell(
        &mut self,
        battle: &Battle,
        id: u32,
        x: i32,
        y: i32,
        airborne: bool,
        house: Option<usize>,
    ) {
        let Some(cell) = cell_key(x, y) else { return };
        let Some(tag) = self.cell_to_tag.get(&cell) else {
            return;
        };
        if !airborne
            && battle.terrain_grid().is_some_and(|grid| {
                grid.index(x, y)
                    .is_some_and(|i| grid.cells()[i].is_high_bridge())
            })
            && !battle.unit_on_bridge(id)
        {
            return;
        }
        let pulses = match self.enters.get_mut(tag) {
            Some(pulses) => pulses,
            None => self.enters.entry(tag.clone()).or_default(),
        };
        let target = TargetId::Cell(cell);
        if !pulses
            .iter()
            .any(|p| p.target == target && p.house == house && p.airborne == airborne)
        {
            pulses.push(EnterPulse {
                target,
                airborne,
                house,
            });
        }
    }

    /// Diff living bridge pieces for event 31. Call each advance with
    /// `(x, y, hp)` rows (include `hp == 0` wrecks so collapse is visible).
    ///
    /// Host path: [`Mission::observe_bridges`] after `observe_world`, feeding
    /// `battle.field_bridge_pieces()`.
    pub(super) fn observe_bridges(&mut self, pieces: impl Iterator<Item = (i32, i32, u16)>) {
        self.bridge.observe(pieces);
    }

    /// A tagged object can enter the player's knowledge only once. An
    /// off-field passenger has no tile until it disembarks.
    pub(super) fn discover_objects(
        &mut self,
        opening: bool,
        known: impl Fn(u32, i32, i32) -> bool,
    ) -> bool {
        self.discovered.clear();
        self.unseen.retain(|&id| {
            let Some(&(x, y)) = self.prev_pos.get(&id) else {
                return true;
            };
            if !self.prev_alive.contains(&id) || !known(id, x, y) {
                return true;
            }
            if !opening {
                self.discovered
                    .entry(self.object_tags[&id].clone())
                    .or_default()
                    .push(TargetId::Unit(id));
            }
            false
        });
        !self.discovered.is_empty()
    }

    pub(super) fn clear_discovery(&mut self) {
        self.discovered.clear();
    }

    #[cfg(test)]
    fn observe_focus(&mut self, selected: &[u32], explored: impl Fn(i32, i32) -> bool) {
        self.discover_objects(false, |_, x, y| explored(x, y));
        self.observe_selection_and_cells(selected, explored);
    }

    pub(super) fn observe_selection_and_cells(
        &mut self,
        selected: &[u32],
        explored: impl Fn(i32, i32) -> bool,
    ) {
        self.selected.clear();
        self.next_alive.clear();
        for &id in selected {
            if let Some(tag) = self.object_tags.get(&id)
                && self.prev_pos.contains_key(&id)
                && self.prev_alive.contains(&id)
                && self.next_alive.insert(id)
            {
                self.selected.entry(tag.clone()).or_default().push(id);
            }
        }

        for (&cell, tag) in &self.cell_to_tag {
            let Some((x, y)) = cell_xy(cell) else {
                continue;
            };
            if explored(x, y) {
                self.discovered
                    .entry(tag.clone())
                    .or_default()
                    .push(TargetId::Cell(cell));
            }
        }
    }

    pub(super) fn matches(&self, idx: usize, kind: u32, param: i64, house: Option<usize>) -> bool {
        if kind == 32 || kind == 57 {
            return self.building_match(kind, param, house);
        }
        if kind == 19 {
            return self.build_pulse_match(param, house);
        }
        if kind == 20 || kind == 21 || kind == 22 {
            return self.produce_pulse_match(kind, param, house);
        }
        if kind == 34 {
            return self.near_waypoint_match(param, house);
        }
        let Some(bind) = self.bind(idx) else {
            return false;
        };
        if bind.tag.is_empty() {
            return false;
        }
        match kind {
            1 => self.enter_match(&bind.tag, house, false),
            59 => self.extended_cell_entry && self.enter_match(&bind.tag, house, true),
            25 => self.line_match_h(&bind.tag, house),
            26 => self.line_match_v(&bind.tag, house),
            4 => self
                .discovered
                .get(&bind.tag)
                .is_some_and(|v| !v.is_empty()),
            33 => self.selected.get(&bind.tag).is_some_and(|v| !v.is_empty()),
            6 => self.attack_match(&bind.tag, None),
            44 => self.attack_match(&bind.tag, house),
            7 => self
                .destroy_sourced
                .get(&bind.tag)
                .is_some_and(|v| !v.is_empty()),
            29 => self.removed.get(&bind.tag).is_some_and(|v| !v.is_empty()),
            48 => {
                self.removed.get(&bind.tag).is_some_and(|v| !v.is_empty())
                    || self.consumed.get(&bind.tag).is_some_and(|v| !v.is_empty())
            }
            38..=40 => Self::health_match(&self.health_combat, kind - 38, &bind.tag),
            41..=43 => Self::health_match(&self.health_any, kind - 41, &bind.tag),
            31 => self.bridge_match(&bind.tag),
            _ => false,
        }
    }

    pub(super) fn consume(&mut self, idx: usize, events: &[TriggerEvent]) -> bool {
        let (tag, once_all) = match self.bind(idx) {
            Some(bind) => (bind.tag.clone(), bind.repeat == RepeatMode::OnceAll),
            None => return true,
        };
        if !once_all {
            return true;
        }
        if !self.once_all.contains_key(&idx) {
            return true;
        }
        let mut debit: Vec<TargetId> = Vec::new();
        for ev in events {
            match ev.kind {
                1 | 59 => {
                    let Some(want) = self.event_house_want(ev.param) else {
                        // Unresolved house id: do not debit any targets.
                        continue;
                    };
                    if let Some(pulses) = self.enters.get(&tag) {
                        for p in pulses {
                            // EnterTile (1) rejects air; object enter and 59 allow.
                            if ev.kind == 1 && p.airborne {
                                continue;
                            }
                            if !house_ok(want, p.house) {
                                continue;
                            }
                            // Compound dedup: skip EnterObject already delivered on
                            // this same trigger instance (peer compounds still debit).
                            if let TargetId::Unit(uid) = p.target {
                                if self.entry_was_delivered(idx, uid) {
                                    continue;
                                }
                            }
                            debit.push(p.target);
                        }
                    }
                }
                31 => {
                    for &cell in self.bridge.pulses() {
                        if self.cell_to_tag.get(&cell).is_some_and(|t| t == &tag) {
                            debit.push(TargetId::Cell(cell));
                        }
                    }
                }
                25 => {
                    let Some(want) = self.event_house_want(ev.param) else {
                        continue;
                    };
                    self.debit_line_h(&tag, want, &mut debit);
                }
                26 => {
                    let Some(want) = self.event_house_want(ev.param) else {
                        continue;
                    };
                    self.debit_line_v(&tag, want, &mut debit);
                }
                6 => {
                    if let Some(pulses) = self.attacks.get(&tag) {
                        for p in pulses {
                            debit.push(TargetId::Unit(p.unit));
                        }
                    }
                }
                44 => {
                    let Some(want) = self.event_house_want(ev.param) else {
                        continue;
                    };
                    if let Some(pulses) = self.attacks.get(&tag) {
                        for p in pulses {
                            if !house_ok(want, p.attacker_house) {
                                continue;
                            }
                            debit.push(TargetId::Unit(p.unit));
                        }
                    }
                }
                7 => {
                    if let Some(ids) = self.destroy_sourced.get(&tag) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                }
                29 => {
                    if let Some(ids) = self.removed.get(&tag) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                }
                48 => {
                    if let Some(ids) = self.removed.get(&tag) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                    if let Some(ids) = self.consumed.get(&tag) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                }
                4 => {
                    if let Some(targets) = self.discovered.get(&tag) {
                        debit.extend(targets.iter().copied());
                    }
                }
                33 => {
                    if let Some(ids) = self.selected.get(&tag) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                }
                38..=40 => {
                    let band = (ev.kind - 38) as usize;
                    if let Some(ids) = self.health_combat.get(band).and_then(|m| m.get(&tag)) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                }
                41..=43 => {
                    let band = (ev.kind - 41) as usize;
                    if let Some(ids) = self.health_any.get(band).and_then(|m| m.get(&tag)) {
                        for &id in ids {
                            debit.push(TargetId::Unit(id));
                        }
                    }
                }
                _ => {}
            }
        }
        let remaining = self.once_all.get_mut(&idx).expect("once_all checked");
        for t in debit {
            remaining.remove(&t);
        }
        remaining.is_empty()
    }

    pub(super) fn repeat(&self, idx: usize) -> Option<RepeatMode> {
        self.bind(idx).map(|b| b.repeat)
    }

    /// Rebuild the full OnceAll target set for `idx` from the init binding
    /// (CellTags + configured object tags). Dead units stay in `object_tags`,
    /// so a finished→Enable restart does not drop them. No-op for non-OnceAll.
    pub(super) fn restart_once_all(&mut self, idx: usize) {
        let Some(bind) = self.bind(idx) else {
            return;
        };
        if bind.repeat != RepeatMode::OnceAll {
            return;
        }
        let tag = bind.tag.clone();
        let mut set = HashSet::new();
        for (&cell, t) in &self.cell_to_tag {
            if t == &tag {
                set.insert(TargetId::Cell(cell));
            }
        }
        for (&unit, t) in &self.object_tags {
            if t == &tag {
                set.insert(TargetId::Unit(unit));
            }
        }
        self.once_all.insert(idx, set);
    }

    pub(super) fn clear(&mut self) {
        self.enters.clear();
        if self.line_watch {
            self.move_by_y.clear();
            self.move_by_x.clear();
        }
        self.attacks.clear();
        self.destroy_sourced.clear();
        self.removed.clear();
        self.consumed.clear();
        for m in self
            .health_combat
            .iter_mut()
            .chain(self.health_any.iter_mut())
        {
            for v in m.values_mut() {
                v.clear();
            }
        }
        self.discovered.clear();
        self.selected.clear();
        self.builds.clear();
        self.produces.clear();
        if self.near_watch {
            self.tile_enters.clear();
        }
        self.bridge.clear_pulses();
        self.delivered_entries.clear();
        self.pre_loss_enters.clear();
    }

    /// Unit ids carrying the trigger's inherited object tag, sorted ascending.
    pub(super) fn tagged_ids(&self, idx: usize) -> Vec<u32> {
        let Some(bind) = self.bind(idx) else {
            return Vec::new();
        };
        if bind.tag.is_empty() {
            return Vec::new();
        }
        let mut ids: Vec<u32> = self
            .object_tags
            .iter()
            .filter(|(_, tag)| *tag == &bind.tag)
            .map(|(&id, _)| id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Whether trigger `idx` inherits `tag` (normalized trim + ASCII case).
    pub(super) fn has_tag(&self, idx: usize, tag: &str) -> bool {
        let Some(bind) = self.bind(idx) else {
            return false;
        };
        tag_eq_normalized(tag, &bind.tag)
    }

    /// True when the trigger's event set is EnterObject-only (immediate capture path).
    pub(super) fn immediate_entry_events(events: &[TriggerEvent]) -> bool {
        is_immediate_entry_set(events)
    }

    /// True when EnterObject shares the set with another discrete pulse (deferred).
    pub(super) fn compound_entry_events(events: &[TriggerEvent]) -> bool {
        is_compound_entry_set(events)
    }

    /// Enter subjects that preceded a same-target loss this observe (capture / C4).
    pub(super) fn pre_loss_enters(&self) -> &[EventSubject] {
        &self.pre_loss_enters
    }

    /// Mark an object-enter as immediately delivered so this trigger's OnceAll
    /// consume skips re-debiting the same target (compound peers are untouched).
    pub(super) fn note_delivered_entry(&mut self, idx: usize, target: u32) -> bool {
        if self.bind(idx).is_none() {
            return false;
        }
        let Ok(trigger) = u32::try_from(idx) else {
            return false;
        };
        self.delivered_entries.note(trigger, target)
    }

    /// Bridge collapse cell keys this observe (event 31); empty after `clear`.
    pub(super) fn bridge_pulses(&self) -> &[i32] {
        self.bridge.pulses()
    }

    fn entry_was_delivered(&self, idx: usize, target: u32) -> bool {
        let Ok(trigger) = u32::try_from(idx) else {
            return false;
        };
        self.delivered_entries.contains(trigger, target)
    }

    /// Event 31: collapsed bridge cell shares a CellTag with the trigger bind.
    /// Untagged binds (empty tag) match any collapse on the map.
    fn bridge_match(&self, tag: &str) -> bool {
        if tag.is_empty() {
            return self.bridge.matches(None);
        }
        let pulses = self.bridge.pulses();
        if pulses.is_empty() {
            return false;
        }
        pulses
            .iter()
            .any(|cell| self.cell_to_tag.get(cell).is_some_and(|t| t == tag))
    }

    /// EnterObject unit targets observed this tick for `tag` (actor house filtered).
    fn enter_object_targets(&self, tag: &str, house: Option<usize>) -> Vec<u32> {
        let mut out = Vec::new();
        let Some(pulses) = self.enters.get(tag) else {
            return out;
        };
        for p in pulses {
            let TargetId::Unit(uid) = p.target else {
                continue;
            };
            if !house_ok(house, p.house) {
                continue;
            }
            push_unique(&mut out, uid);
        }
        out
    }

    pub(super) fn bind(&self, idx: usize) -> Option<&TagBind> {
        self.binds.get(idx)?.as_ref()
    }

    /// `None` = unresolved house id; `Some(None)` = wildcard; `Some(Some(slot))` = filter.
    fn event_house_want(&self, param: i64) -> Option<Option<usize>> {
        if param == -1 {
            Some(None)
        } else {
            self.house_id_to_slot.get(&param).copied().map(Some)
        }
    }

    fn enter_match(&self, tag: &str, house: Option<usize>, allow_air: bool) -> bool {
        let Some(pulses) = self.enters.get(tag) else {
            return false;
        };
        pulses.iter().any(|p| {
            if !allow_air && p.airborne {
                return false;
            }
            house_ok(house, p.house)
        })
    }

    /// Event 25: any non-air move sharing y with a CellTag bound to `tag`.
    fn line_match_h(&self, tag: &str, house: Option<usize>) -> bool {
        let Some(cells) = self.line_cells_h.get(tag) else {
            return false;
        };
        for &cell in cells {
            let Some((_, cy)) = cell_xy(cell) else {
                continue;
            };
            if let Some(pulses) = self.move_by_y.get(&cy) {
                if pulses.iter().any(|p| house_ok(house, p.house)) {
                    return true;
                }
            }
        }
        false
    }

    /// Event 26: any non-air move sharing x with a CellTag bound to `tag`.
    fn line_match_v(&self, tag: &str, house: Option<usize>) -> bool {
        let Some(cells) = self.line_cells_v.get(tag) else {
            return false;
        };
        for &cell in cells {
            let Some((cx, _)) = cell_xy(cell) else {
                continue;
            };
            if let Some(pulses) = self.move_by_x.get(&cx) {
                if pulses.iter().any(|p| house_ok(house, p.house)) {
                    return true;
                }
            }
        }
        false
    }

    /// Event 25 OnceAll: debit the real entered cell(s) on a matching y, never the markers.
    fn debit_line_h(&self, tag: &str, want: Option<usize>, debit: &mut Vec<TargetId>) {
        let Some(cells) = self.line_cells_h.get(tag) else {
            return;
        };
        for &marker in cells {
            let Some((_, cy)) = cell_xy(marker) else {
                continue;
            };
            let Some(pulses) = self.move_by_y.get(&cy) else {
                continue;
            };
            for p in pulses {
                if house_ok(want, p.house) {
                    debit.push(TargetId::Cell(p.cell));
                }
            }
        }
    }

    /// Event 26 OnceAll: debit the real entered cell(s) on a matching x, never the markers.
    fn debit_line_v(&self, tag: &str, want: Option<usize>, debit: &mut Vec<TargetId>) {
        let Some(cells) = self.line_cells_v.get(tag) else {
            return;
        };
        for &marker in cells {
            let Some((cx, _)) = cell_xy(marker) else {
                continue;
            };
            let Some(pulses) = self.move_by_x.get(&cx) else {
                continue;
            };
            for p in pulses {
                if house_ok(want, p.house) {
                    debit.push(TargetId::Cell(p.cell));
                }
            }
        }
    }

    fn health_match(map: &[HashMap<String, Vec<u32>>; 3], band: u32, tag: &str) -> bool {
        let Ok(i) = usize::try_from(band) else {
            return false;
        };
        map.get(i)
            .and_then(|m| m.get(tag))
            .is_some_and(|v| !v.is_empty())
    }

    fn attack_match(&self, tag: &str, house: Option<usize>) -> bool {
        let Some(pulses) = self.attacks.get(tag) else {
            return false;
        };
        pulses.iter().any(|p| house_ok(house, p.attacker_house))
    }

    fn building_match(&self, kind: u32, param: i64, house: Option<usize>) -> bool {
        let Some(house) = house else {
            return false;
        };
        if param < 0 {
            return false;
        }
        let Ok(bidx) = usize::try_from(param) else {
            return false;
        };
        if bidx >= self.building_index.len() {
            return false;
        }
        let count = self
            .building_counts
            .get(&house)
            .and_then(|m| m.get(&bidx))
            .copied()
            .unwrap_or(0);
        match kind {
            32 => count > 0,
            57 => count == 0,
            _ => false,
        }
    }

    fn build_pulse_match(&self, param: i64, house: Option<usize>) -> bool {
        let Some(house) = house else {
            return false;
        };
        if param < 0 {
            return false;
        }
        let Ok(bidx) = usize::try_from(param) else {
            return false;
        };
        if bidx >= self.building_index.len() {
            return false;
        }
        self.builds
            .iter()
            .any(|p| p.bidx == bidx && p.house == Some(house))
    }

    fn produce_pulse_match(&self, kind: u32, param: i64, house: Option<usize>) -> bool {
        let Some(house) = house else {
            return false;
        };
        if param < 0 {
            return false;
        }
        let Ok(tidx) = usize::try_from(param) else {
            return false;
        };
        let len = match kind {
            20 => self.vehicle_index.len(),
            21 => self.infantry_index.len(),
            22 => self.aircraft_index.len(),
            _ => return false,
        };
        if tidx >= len {
            return false;
        }
        self.produces
            .iter()
            .any(|p| p.kind == kind && p.tidx == tidx && p.house == Some(house))
    }

    /// Event 34: real EnterTile within planar squared distance < 4 of a known waypoint.
    fn near_waypoint_match(&self, param: i64, house: Option<usize>) -> bool {
        let Some(house) = house else {
            return false;
        };
        if param < 0 {
            return false;
        }
        let Ok(wp) = u32::try_from(param) else {
            return false;
        };
        let Some(&(wx, wy)) = self.waypoints.get(&wp) else {
            return false;
        };
        self.tile_enters.iter().any(|e| {
            if e.house != Some(house) {
                return false;
            }
            let dx = i64::from(e.x) - i64::from(wx);
            let dy = i64::from(e.y) - i64::from(wy);
            dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) < 4
        })
    }
}

impl Mission {
    pub(crate) fn bind_campaign_profile(&mut self, module: &rera21_profiles::classic::ClassicRts) {
        self.recruits
            .set_require_both_defense_teams(module.require_both_defense_teams);
        self.world.extended_cell_entry = module.extended_cell_entry;
        self.recruits.exclude_engaged = module.exclude_engaged_recruits;
    }

    /// Diff real field bridge pieces for event 31, then mirror collapse into
    /// the condition pulse buffer so `conditions_met` / `bridge_matches` holds.
    ///
    /// Call after `observe_world` each advance. Include wrecks (`hp == 0`) so
    /// collapse is visible. Tag-aware checks use [`Self::bridge_event_matches`].
    pub(crate) fn observe_bridges(&mut self, battle: &Battle) {
        self.world.observe_bridges(
            battle
                .field_bridge_pieces()
                .iter()
                .map(|p| (i32::from(p.x), i32::from(p.y), p.hp)),
        );
        // Copy pulse keys before mutating condition buffers (avoid borrow overlap).
        let pulses: Vec<i32> = self.world.bridge_pulses().to_vec();
        if pulses.is_empty() {
            return;
        }
        // Wildcard so the stub `bridge_matches` (any non-empty) holds.
        self.observe_bridge_destroy(0);
        for cell in pulses {
            if cell > 0 {
                self.observe_bridge_destroy(cell as u32);
            }
        }
    }

    /// Tag-aware event 31: collapsed CellTag cell shares the trigger's bind tag.
    ///
    /// Prefer this over the stub `bridge_matches` once conditions dispatch wires it.
    pub(crate) fn bridge_event_matches(&self, idx: usize) -> bool {
        self.world.matches(idx, 31, 0, None)
    }

    /// Fire EnterObject-only triggers immediately after observe, before loss
    /// evaluation / `advance` (capture path: Enter → actions → OwnerChanged).
    ///
    /// Notes each delivered (trigger, target) so that instance's OnceAll consume
    /// does not re-debit; same-tag compound peers still see the enter.
    /// Returns reinforce arrivals produced.
    pub(crate) fn deliver_immediate_entries(&mut self, tick: u32) -> Vec<super::Arrival> {
        let mut arrivals = Vec::new();
        // Snapshot runnable indices so EnableTrigger cannot enlarge this set.
        let mut candidates: Vec<usize> = Vec::new();
        for &idx in &self.run_order {
            let t = &self.triggers[idx];
            if t.finished
                || t.disabled
                || t.destroyed
                || (t.difficulty_bits & self.difficulty_mask) == 0
            {
                continue;
            }
            if !WorldEvents::immediate_entry_events(&t.events) {
                continue;
            }
            candidates.push(idx);
        }
        for idx in candidates {
            let tag = match self.world.bind(idx) {
                Some(b) if !b.tag.is_empty() => b.tag.clone(),
                _ => continue,
            };
            let Some(enter_ev) = self.triggers[idx]
                .events
                .iter()
                .find(|e| matches!(e.kind, 1 | 59))
            else {
                continue;
            };
            let want = if enter_ev.param == -1 {
                None
            } else {
                let Some(key) = self.house_by_id.get(&enter_ev.param) else {
                    continue;
                };
                let Some(&slot) = self.house_pop_index.get(key) else {
                    continue;
                };
                Some(slot)
            };
            let targets = self.world.enter_object_targets(&tag, want);
            if targets.is_empty() {
                continue;
            }
            if !self.conditions_met(idx, tick) {
                continue;
            }
            // Debit OnceAll first (delivered ledger still empty for this instance).
            let ready = self.world.consume(idx, &self.triggers[idx].events);
            // Then note so `advance` does not re-debit this instance's enter.
            for &target in &targets {
                let _ = self.world.note_delivered_entry(idx, target);
            }
            if !ready {
                continue;
            }
            self.fire_trigger(idx, tick, &mut arrivals);
        }
        arrivals
    }

    /// Enter subjects that preceded same-target OwnerChanged / Destroyed / Sold.
    pub(crate) fn pre_loss_enters(&self) -> &[EnterLossSubject] {
        self.world.pre_loss_enters()
    }

    /// Whether the trigger's event set is EnterObject-only (immediate path).
    pub(crate) fn immediate_entry_events(events: &[TriggerEvent]) -> bool {
        WorldEvents::immediate_entry_events(events)
    }

    /// Whether EnterObject shares the set with another discrete pulse.
    pub(crate) fn compound_entry_events(events: &[TriggerEvent]) -> bool {
        WorldEvents::compound_entry_events(events)
    }
}

fn house_ok(want: Option<usize>, got: Option<usize>) -> bool {
    match want {
        None => true,
        Some(h) => got == Some(h),
    }
}

fn cell_key(x: i32, y: i32) -> Option<i32> {
    if x < 0 || y < 0 {
        return None;
    }
    y.checked_mul(1000)?.checked_add(x)
}

fn cell_xy(cell: i32) -> Option<(i32, i32)> {
    if cell < 0 {
        return None;
    }
    Some((cell % 1000, cell / 1000))
}

struct TagInfo {
    repeat: RepeatMode,
    trigger: String,
}

struct TriggerLink {
    attached: Option<usize>,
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

/// Tags in INI order so conflicting trigger binds stay deterministic.
fn read_tags(index: &SectionIndex<'_>) -> Vec<(String, TagInfo)> {
    let mut out = Vec::new();
    let Some(entries) = index.get("Tags") else {
        return out;
    };
    for (id, value) in entries {
        if is_none(id) {
            continue;
        }
        let fields: Vec<&str> = value.split(',').map(str::trim).collect();
        if fields.len() < 3 {
            continue;
        }
        let trigger_id = fields[2];
        if trigger_id.is_empty() || is_none(trigger_id) {
            continue;
        }
        let tag = normalize(id);
        if tag.is_empty() {
            continue;
        }
        let repeat = match fields[0] {
            "1" => RepeatMode::OnceAll,
            "2" => RepeatMode::Repeat,
            _ => RepeatMode::OnceAny,
        };
        out.push((
            tag,
            TagInfo {
                repeat,
                trigger: normalize(trigger_id),
            },
        ));
    }
    out
}

/// First-occurrence type table index (numeric keys only; duplicates keep the first).
fn load_type_index(index: &SectionIndex<'_>, section: &str, out: &mut HashMap<String, usize>) {
    let Some(entries) = index.get(section) else {
        return;
    };
    let mut seen = HashSet::new();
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
        if !seen.insert(name.clone()) {
            continue;
        }
        let idx = out.len();
        out.insert(name, idx);
    }
}

/// Map `[Waypoints]` number → (rx, ry); same cell decode as Mission.
fn read_waypoints(index: &SectionIndex<'_>) -> HashMap<u32, (i32, i32)> {
    let mut out = HashMap::new();
    let Some(entries) = index.get("Waypoints") else {
        return out;
    };
    for (k, v) in entries {
        let Ok(number) = k.trim().parse::<u32>() else {
            continue;
        };
        let Ok(cell) = v.trim().parse::<i64>() else {
            continue;
        };
        if !(0..i64::from(i32::MAX)).contains(&cell) {
            continue;
        }
        let cell = cell as i32;
        let ry = cell / 1000;
        let rx = cell - ry * 1000;
        out.insert(number, (rx, ry));
    }
    out
}

/// True when any registered trigger lists ComesNearWaypoint (34).
fn read_near_watch(index: &SectionIndex<'_>, by_id: &HashMap<String, usize>) -> bool {
    let Some(entries) = index.get("Events") else {
        // TODO(compat): standalone WorldEvents without [Events] still collects tile
        // enters so matches(34) works in unit tests; Mission maps always ship Events.
        return true;
    };
    for (id, value) in entries {
        if !by_id.contains_key(&normalize(id)) {
            continue;
        }
        for kind in event_kinds(value) {
            if kind == 34 {
                return true;
            }
        }
    }
    false
}

/// True when any registered trigger lists EnteredBy (1) or cross-house enter (59).
fn read_enter_watch(index: &SectionIndex<'_>, by_id: &HashMap<String, usize>) -> bool {
    let Some(entries) = index.get("Events") else {
        // TODO(compat): standalone WorldEvents without [Events] still collects enters
        // so matches(1/59) work in unit tests; Mission maps always ship Events.
        return true;
    };
    for (id, value) in entries {
        if !by_id.contains_key(&normalize(id)) {
            continue;
        }
        for kind in event_kinds(value) {
            if kind == 1 || kind == 59 {
                return true;
            }
        }
    }
    false
}

/// Collect tags that need horizontal (25) / vertical (26) CellTag indexes.
fn read_line_want_tags(
    index: &SectionIndex<'_>,
    by_id: &HashMap<String, usize>,
    binds: &[Option<TagBind>],
) -> (HashSet<String>, HashSet<String>) {
    let mut want_h = HashSet::new();
    let mut want_v = HashSet::new();
    let Some(entries) = index.get("Events") else {
        // TODO(compat): standalone WorldEvents without [Events] still serves matches(25/26)
        // for every inherited bind that later receives CellTags. Replace when callers always
        // pass Events (Mission path already does).
        for bind in binds.iter().flatten() {
            if !bind.tag.is_empty() {
                want_h.insert(bind.tag.clone());
                want_v.insert(bind.tag.clone());
            }
        }
        return (want_h, want_v);
    };
    for (id, value) in entries {
        let Some(&idx) = by_id.get(&normalize(id)) else {
            continue;
        };
        let Some(bind) = binds.get(idx).and_then(|b| b.as_ref()) else {
            continue;
        };
        if bind.tag.is_empty() {
            continue;
        }
        for kind in event_kinds(value) {
            match kind {
                25 => {
                    want_h.insert(bind.tag.clone());
                }
                26 => {
                    want_v.insert(bind.tag.clone());
                }
                _ => {}
            }
        }
    }
    (want_h, want_v)
}

/// Lightweight Events scan: yield each event kind without allocating TriggerEvent rows.
fn event_kinds(value: &str) -> Vec<u32> {
    let tokens: Vec<&str> = value.split(',').map(str::trim).collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let Ok(count) = tokens[0].parse::<i64>() else {
        return Vec::new();
    };
    let Ok(count) = usize::try_from(count) else {
        return Vec::new();
    };
    if count == 0 || count > tokens.len().saturating_sub(1) / 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count.min(16));
    let mut i = 1usize;
    for _ in 0..count {
        if i + 1 >= tokens.len() {
            break;
        }
        let Ok(kind) = tokens[i].parse::<i64>() else {
            break;
        };
        let param_kind = tokens[i + 1].parse::<i64>().unwrap_or(0);
        i += 2;
        let n_params: usize = if param_kind == 2 { 2 } else { 1 };
        if i + n_params > tokens.len() {
            break;
        }
        i += n_params;
        out.push(kind.max(0) as u32);
    }
    out
}

fn read_trigger_links(
    index: &SectionIndex<'_>,
    by_id: &HashMap<String, usize>,
) -> HashMap<usize, TriggerLink> {
    let mut out = HashMap::new();
    let Some(entries) = index.get("Triggers") else {
        return out;
    };
    for (id, value) in entries {
        let Some(&idx) = by_id.get(&normalize(id)) else {
            continue;
        };
        let fields: Vec<&str> = value.split(',').map(str::trim).collect();
        if fields.len() < 2 {
            out.insert(idx, TriggerLink { attached: None });
            continue;
        }
        let attached_raw = fields[1];
        let attached = if attached_raw.is_empty() || is_none(attached_raw) {
            None
        } else {
            by_id.get(&normalize(attached_raw)).copied()
        };
        out.insert(idx, TriggerLink { attached });
    }
    out
}

/// Map `[Houses]` numeric ids to sorted-key population slots (Mission-compatible).
fn read_house_id_to_slot(index: &SectionIndex<'_>) -> HashMap<i64, usize> {
    let Some(list) = index.get("Houses") else {
        return HashMap::new();
    };
    let mut id_to_key: Vec<(i64, String)> = Vec::new();
    let mut keys = HashSet::new();
    for (slot, (k, name)) in list.iter().enumerate() {
        let name = name.trim();
        if name.is_empty() || is_none(name) {
            continue;
        }
        let key = normalize(name);
        let id = k.trim().parse::<i64>().unwrap_or(slot as i64);
        keys.insert(key.clone());
        id_to_key.push((id, key));
    }
    let mut sorted: Vec<String> = keys.into_iter().collect();
    sorted.sort();
    let key_to_slot: HashMap<&str, usize> = sorted
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let mut out = HashMap::new();
    for (id, key) in id_to_key {
        if let Some(&s) = key_to_slot.get(key.as_str()) {
            out.insert(id, s);
        }
    }
    out
}

fn normalize(s: &str) -> String {
    s.trim().to_ascii_uppercase()
}

/// Compare raw tag text to an already-normalized stored tag without allocating.
fn tag_eq_normalized(raw: &str, stored: &str) -> bool {
    let raw = raw.trim().as_bytes();
    let stored = stored.as_bytes();
    if raw.len() != stored.len() {
        return false;
    }
    raw.iter()
        .zip(stored.iter())
        .all(|(a, b)| a.to_ascii_uppercase() == *b)
}

fn is_none(s: &str) -> bool {
    s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("<none>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp};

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

    fn by_id(ids: &[(&str, usize)]) -> HashMap<String, usize> {
        ids.iter().map(|(k, v)| (normalize(k), *v)).collect()
    }

    fn ev(kind: u32) -> TriggerEvent {
        TriggerEvent {
            kind,
            param: -1,
            type_name: None,
        }
    }

    fn ev_param(kind: u32, param: i64) -> TriggerEvent {
        TriggerEvent {
            kind,
            param,
            type_name: None,
        }
    }

    fn map_enter() -> (Sections, HashMap<String, usize>) {
        let secs = sections(&[
            (
                "Tags",
                &[("tagA", "2,EnterGate,trigA"), ("tagB", "1,AllGates,trigB")],
            ),
            (
                "Triggers",
                &[
                    ("trigA", "Greece,<none>,EnterGate,0,1,1,1,0"),
                    ("trigB", "Greece,trigB2,AllGates,0,1,1,1,0"),
                    ("trigB2", "Greece,<none>,AllGatesAttached,0,1,1,1,0"),
                    ("trigC", "Greece,<none>,Orphan,0,1,1,1,0"),
                ],
            ),
            (
                "CellTags",
                &[("5005", "tagA"), ("6006", "tagB"), ("7007", "tagB")],
            ),
        ]);
        let ids = by_id(&[("trigA", 0), ("trigB", 1), ("trigB2", 2), ("trigC", 3)]);
        (secs, ids)
    }

    #[test]
    fn initial_stand_and_spawn_do_not_enter_cell_tags() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        world.configure(None, &BTreeMap::new());
        let owners = HashMap::new();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 1, -1, None));
        world.clear();

        // Newborn at tagged cell: still no pulse.
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 1, -1, None));
    }

    #[test]
    fn canopy_touches_down_on_its_own_cell_once_for_the_landing_house() {
        use rera21_sim::battle::MOBILITY_LAND;
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners = [(1, 0)].into_iter().collect();
        let mut b = battle(vec![]);
        b.set_campaign(true);
        world.observe(&b, |_| None, &owners);
        let mut reports = b.board_airlift(1);
        let foot = unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5);
        assert!(
            b.release_paratrooper(foot, MOBILITY_LAND, 0, 256, false, &mut reports)
                .is_some()
        );
        assert!(b.advance_paratrooper(1, 1));
        world.observe(&b, |_| Some(("E1", true)), &owners);
        assert!(!world.matches(0, 1, -1, None));
        world.clear();
        assert!(!b.advance_paratrooper(1, 0));
        assert!(!b.advance_paratrooper(1, 0));
        assert_eq!(
            b.campaign_events(),
            &[CampaignEvent::Touchdown { id: 1, x: 5, y: 5 }]
        );
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 1, -1, Some(0)));
        assert!(!world.matches(0, 1, -1, Some(1)));
        b.clear_campaign_events();
        world.clear();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 1, -1, None));
    }

    #[test]
    fn elevated_cell_tag_observes_the_deck_instead_of_the_lane_below() {
        use rera21_sim::map::terrain::{BridgeDeck, Grid, LandKind};
        let (secs, ids) = map_enter();
        let owners = [(1, 0)].into_iter().collect();
        for deck in [false, true] {
            let mut world = WorldEvents::new(&secs, &ids);
            let start = battle(vec![unit(1, SIDE_PLAYER, KIND_TANK, 5, 4)]);
            world.observe(&start, |_| Some(("Tank", false)), &owners);
            let mut b = battle(vec![unit(1, SIDE_PLAYER, KIND_TANK, 5, 5)]);
            let mut grid = Grid::default();
            grid.resize(20, 20);
            assert!(grid.set_bridge(5, 5, BridgeDeck::High, 4, Some(LandKind::Road)));
            assert!(b.bind_terrain(grid));
            if deck {
                assert!(b.set_unit_on_bridge(1, true));
            }
            world.observe(&b, |_| Some(("Tank", false)), &owners);
            assert_eq!(world.matches(0, 1, -1, Some(0)), deck);
        }
    }

    #[test]
    fn move_into_cell_tag_pulses_and_repeat_can_reenter() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 1, -1, None));
        assert!(world.matches(0, 1, -1, Some(0)));
        assert!(
            !world.matches(0, 1, -1, Some(1)),
            "wrong house must not match"
        );
        assert_eq!(world.repeat(0), Some(RepeatMode::Repeat));
        assert!(world.consume(0, &[ev(1)]));
        world.clear();

        // Leave and re-enter: Repeat allows another pulse.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 1, -1, None));
    }

    #[test]
    fn campaign_profile_selects_extended_entry_for_the_same_overflight() {
        use rera21_profiles::classic;
        let (mut sections, _) = map_enter();
        sections.insert(
            "Triggers".into(),
            vec![("trigA".into(), "House,<none>,n,0,1,1,1,0".into())],
        );
        sections.insert("Events".into(), vec![("trigA".into(), "1,59,0,-1".into())]);
        sections.insert(
            "Actions".into(),
            vec![("trigA".into(), "1,46,0,0,0,0,0,0,A".into())],
        );
        for (profile, allowed) in [(classic::RA2, false), (classic::YURI, true)] {
            let mut m = Mission::new(&sections);
            m.bind_campaign_profile(&profile.module);
            for (tick, x) in [(0, 4), (1, 5)] {
                let b = battle(vec![unit(1, SIDE_PLAYER, KIND_TANK, x, 5)]);
                m.observe_world(&b, |_| Some(("Air", true)));
                m.advance(tick);
            }
            assert_eq!(m.input_locked(), allowed, "{}", profile.id);
        }
    }

    #[test]
    fn airborne_overflight_counts_for_59_not_1() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(9, 0)].into_iter().collect();
        let b = battle(vec![unit(9, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("ORCA", true)), &owners);
        world.clear();
        let b = battle(vec![unit(9, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("ORCA", true)), &owners);
        assert!(!world.matches(0, 1, -1, None));
        assert!(world.matches(0, 59, -1, None));
    }

    #[test]
    fn empty_tag_trigger_never_matches_world_events() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(3, 1, -1, None), "orphan trigger has no tag");
    }

    #[test]
    fn tagged_ids_follow_inherited_tag_and_ignore_unrelated() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        // tagB binds trigB (1) and attaches to trigB2 (2); tagA binds trigA (0).
        tags.insert("11".into(), "tagB".into());
        tags.insert("7".into(), "tagB".into());
        tags.insert("3".into(), "tagA".into());
        tags.insert("99".into(), "other".into());
        world.configure(None, &tags);

        assert_eq!(world.tagged_ids(1), vec![7, 11]);
        assert_eq!(
            world.tagged_ids(2),
            vec![7, 11],
            "attached trigger inherits the same object tag"
        );
        assert_eq!(world.tagged_ids(0), vec![3]);
        assert!(
            world.tagged_ids(3).is_empty(),
            "orphan trigger has no inherited tag"
        );
        assert!(
            !world.tagged_ids(1).contains(&3),
            "tagA object must not hit tagB trigger"
        );
        assert!(
            !world.tagged_ids(1).contains(&99),
            "unrelated object tag must not hit"
        );
    }

    #[test]
    fn attached_trigger_inherits_once_all_and_multi_cell_accumulates() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        assert_eq!(world.repeat(1), Some(RepeatMode::OnceAll));
        assert_eq!(world.repeat(2), Some(RepeatMode::OnceAll));
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 6, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(1, 1, -1, None));
        assert!(
            world.matches(2, 1, -1, None),
            "attached inherits same tag pulses"
        );
        assert!(
            !world.consume(1, &[ev(1)]),
            "one of two cells still remaining"
        );
        assert!(!world.consume(2, &[ev(1)]));
        world.clear();

        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 7, 7)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(1, 1, -1, None));
        assert!(world.consume(1, &[ev(1)]));
        assert!(
            world.consume(2, &[ev(1)]),
            "attached OnceAll clears independently"
        );
    }

    #[test]
    fn once_all_objects_accumulate_across_frames() {
        let secs = sections(&[
            ("Tags", &[("obj", "1,KillAll,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,KillAll,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("10".into(), "obj".into());
        tags.insert("11".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(10, 0), (11, 0)].into_iter().collect();
        let b = battle(vec![
            unit(10, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(11, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // OwnerChanged alone raises 29 (and 48), never 7.
        let mut b = battle(vec![
            unit(10, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            unit(11, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
        ]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::OwnerChanged { id: 10 });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 29, 0, None));
        assert!(world.matches(0, 48, 0, None));
        assert!(!world.matches(0, 7, 0, None));
        assert!(!world.consume(0, &[ev(29)]));
        world.clear();

        // Consumed only satisfies 48.
        let mut b = battle(vec![unit(11, SIDE_ENEMY, KIND_INFANTRY, 2, 2)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Consumed { id: 11 });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 29, 0, None));
        assert!(world.matches(0, 48, 0, None));
        assert!(world.consume(0, &[ev(48)]));
    }

    #[test]
    fn never_lived_object_cannot_die() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Die,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Die,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("42".into(), "obj".into());
        world.configure(None, &tags);
        let owners = HashMap::new();
        // Seed with unrelated unit only.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        // Untagged / never-configured id 42: campaign event must not invent a pulse.
        let mut b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed {
            id: 99,
            attacker: 1,
        });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 29, 0, None));
        assert!(!world.matches(0, 7, 0, None));
    }

    #[test]
    fn attachment_damage_raises_attack_only_on_the_damage_tick() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Hit,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Hit,0,1,1,1,0")]),
        ]);
        let mut world = WorldEvents::new(&secs, &by_id(&[("trig", 0)]));
        world.configure(None, &BTreeMap::from([("2".into(), "obj".into())]));
        let owners = HashMap::from([(1, 4), (2, 7)]);
        let mut b = battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                kind: KIND_TANK,
                x: 0,
                y: 0,
                hp: 100,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                kind: KIND_TANK,
                x: 1,
                y: 0,
                hp: 100,
            },
        ]);
        b.warhead_hit(
            0,
            1,
            10,
            0,
            Some(rera21_sim::battle::WarheadEffects {
                parasite: true,
                ..Default::default()
            }),
        );
        assert!(b.is_infested(2));
        for _ in 0..100 {
            b.tick();
            world.observe(&b, |_| Some(("Tank", false)), &owners);
            assert!(b.hits().is_empty());
            if !b.settled_wounds().is_empty() {
                assert!(world.matches(0, 6, 0, None));
                assert!(world.matches(0, 44, 0, Some(4)));
                assert!(!world.matches(0, 44, 0, Some(7)));
                world.clear();
                b.tick();
                world.observe(&b, |_| Some(("Tank", false)), &owners);
                assert!(!world.matches(0, 6, 0, None));
                return;
            }
            assert!(!world.matches(0, 6, 0, None));
            world.clear();
        }
        panic!("attachment never damaged its host");
    }

    #[test]
    fn attack_pulse_and_sourced_destroy_from_shots() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Hit,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Hit,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("2".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0), (2, 1)].into_iter().collect();

        let mut b = battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 20,
                kind: KIND_INFANTRY,
            },
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        b.attack(&[1], 2);
        b.tick();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 6, 0, None));
        assert!(world.matches(0, 44, 0, Some(0)));
        assert!(!world.matches(0, 44, 0, Some(1)), "wrong attacker house");
        // Target still alive after one shot in this fixture.
        assert!(!world.matches(0, 7, 0, None));
        assert!(!world.matches(0, 29, 0, None));
        world.clear();

        // Finish the kill; sourced Destroyed is recorded by the campaign writer.
        for _ in 0..40 {
            if b.units().iter().all(|u| u.id != 2) {
                break;
            }
            b.attack(&[1], 2);
            b.tick();
        }
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed { id: 2, attacker: 1 });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 29, 0, None), "Destroyed raises 29");
        assert!(
            world.matches(0, 7, 0, None),
            "sourced Destroyed raises event 7"
        );
    }

    #[test]
    fn building_exists_uses_occurrence_order_not_key_value() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Build,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Build,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let rules = sections(&[(
            "BuildingTypes",
            &[
                ("0", "GAREFN"),
                ("5", "FACT"),
                ("1", "GAREFN"), // duplicate value ignored
                ("9", "PILL"),
            ],
        )]);
        world.configure(Some(&rules), &BTreeMap::new());
        // Indices: GAREFN=0, FACT=1, PILL=2 — not key numbers.
        let owners: HashMap<u32, usize> = [(10, 3)].into_iter().collect();
        let b = battle(vec![unit(10, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        world.observe(
            &b,
            |id| {
                if id == 10 {
                    Some(("FACT", false))
                } else {
                    None
                }
            },
            &owners,
        );
        assert!(world.matches(0, 32, 1, Some(3)));
        assert!(!world.matches(0, 32, 0, Some(3)));
        assert!(world.matches(0, 57, 0, Some(3)));
        assert!(!world.matches(0, 32, 1, None), "unresolved house");
        assert!(!world.matches(0, 32, 99, Some(3)), "invalid building index");
        assert!(
            !world.matches(0, 57, 99, Some(3)),
            "invalid index is not absence"
        );
        assert!(!world.matches(0, 32, 5, Some(3)), "key 5 is not index 5");
    }

    #[test]
    fn building_ordinals_index_ownerless_in_order_and_drop_on_death() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Build,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Build,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let rules = sections(&[(
            "BuildingTypes",
            &[("0", "GAREFN"), ("1", "FACT"), ("2", "PILL")],
        )]);
        world.configure(Some(&rules), &BTreeMap::new());
        // No house owners: ordinals must still follow BuildingTypes occurrence order.
        let owners = HashMap::new();
        let b = battle(vec![
            unit(20, SIDE_ENEMY, KIND_BASE, 1, 1),
            unit(21, SIDE_ENEMY, KIND_BASE, 2, 2),
            unit(22, SIDE_PLAYER, KIND_BASE, 3, 3),
        ]);
        world.observe(
            &b,
            |id| match id {
                20 => Some(("FACT", false)),
                21 => Some(("PILL", false)),
                22 => Some(("GAREFN", false)),
                _ => None,
            },
            &owners,
        );
        assert_eq!(world.building_ordinals.get(&20), Some(&1));
        assert_eq!(world.building_ordinals.get(&21), Some(&2));
        assert_eq!(world.building_ordinals.get(&22), Some(&0));
        assert_eq!(world.building_ordinals.len(), 3);
        world.clear();
        assert_eq!(
            world.building_ordinals.len(),
            3,
            "clear drops pulses only; ordinals survive for same-frame tick_teams"
        );

        let b = battle(vec![unit(22, SIDE_PLAYER, KIND_BASE, 3, 3)]);
        world.observe(
            &b,
            |id| {
                if id == 22 {
                    Some(("GAREFN", false))
                } else {
                    None
                }
            },
            &owners,
        );
        assert_eq!(world.building_ordinals.get(&22), Some(&0));
        assert!(!world.building_ordinals.contains_key(&20));
        assert!(!world.building_ordinals.contains_key(&21));
        assert_eq!(world.building_ordinals.len(), 1);
    }

    #[test]
    fn clear_drops_pulses_but_keeps_once_all_progress() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 6, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(1, 1, -1, None));
        assert!(!world.consume(1, &[ev(1)]));
        world.clear();
        assert!(!world.matches(1, 1, -1, None), "pulses cleared");
        // Progress retained: one cell still required.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 7, 7)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.consume(1, &[ev(1)]));
    }

    #[test]
    fn once_all_consume_only_debits_matching_house_pulses() {
        // Shared OnceAll tag, two cells. Sorted house keys: Greece=0, Soviets=1.
        let secs = sections(&[
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Tags", &[("shared", "1,Shared,trigG")]),
            (
                "Triggers",
                &[
                    ("trigG", "Greece,trigS,Shared,0,1,1,1,0"),
                    ("trigS", "Soviets,<none>,SharedAtt,0,1,1,1,0"),
                ],
            ),
            ("CellTags", &[("5005", "shared"), ("6006", "shared")]),
        ]);
        let ids = by_id(&[("trigG", 0), ("trigS", 1)]);
        let mut world = WorldEvents::new(&secs, &ids);
        assert_eq!(world.repeat(0), Some(RepeatMode::OnceAll));
        assert_eq!(world.repeat(1), Some(RepeatMode::OnceAll));

        let owners: HashMap<u32, usize> = [(1, 0), (2, 1)].into_iter().collect();
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // Same frame: Greece enters 5,5; Soviets enters 6,6.
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 6, 6),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 1, 0, Some(0)));
        assert!(world.matches(1, 1, 1, Some(1)));

        // House-0 consume must only clear cell 5005, leaving 6006.
        assert!(!world.consume(0, &[ev_param(1, 0)]));
        let left = world.once_all.get(&0).expect("once_all");
        assert!(left.contains(&TargetId::Cell(6006)));
        assert!(!left.contains(&TargetId::Cell(5005)));

        // House-1 consume on attached trigger only clears 6006 for its own set.
        assert!(!world.consume(1, &[ev_param(1, 1)]));
        let left1 = world.once_all.get(&1).expect("once_all");
        assert!(left1.contains(&TargetId::Cell(5005)));
        assert!(!left1.contains(&TargetId::Cell(6006)));
    }

    #[test]
    fn tag_bind_follows_ini_order_on_conflict() {
        // Two Tags rows: first claims trigX with tagA; second overwrites with tagB.
        let secs = sections(&[
            (
                "Tags",
                &[("tagA", "0,First,trigX"), ("tagB", "2,Second,trigX")],
            ),
            ("Triggers", &[("trigX", "Greece,<none>,X,0,1,1,1,0")]),
            ("CellTags", &[("5005", "tagA"), ("6006", "tagB")]),
        ]);
        let ids = by_id(&[("trigX", 0)]);
        let world = WorldEvents::new(&secs, &ids);
        assert_eq!(world.repeat(0), Some(RepeatMode::Repeat));
        assert_eq!(world.bind(0).map(|b| b.tag.as_str()), Some("TAGB"));
    }

    #[test]
    fn carried_passenger_stays_alive_for_object_removal() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Die,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Die,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("1".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0), (3, 0)].into_iter().collect();

        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        assert!(b.units().iter().all(|u| u.id != 1));
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(
            !world.matches(0, 29, 0, None),
            "boarding must not count as object removal"
        );
        assert!(!world.matches(0, 7, 0, None));
        world.clear();

        // Absence without a campaign event is not a loss pulse.
        let b = battle(vec![]);
        world.observe(&b, |_| None, &owners);
        assert!(!world.matches(0, 29, 0, None));
        assert!(!world.matches(0, 7, 0, None));
        world.clear();

        // Real combat destroy of the passenger still raises 29 / 7.
        let mut b = battle(vec![]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed { id: 1, attacker: 3 });
        world.observe(&b, |_| None, &owners);
        assert!(world.matches(0, 29, 0, None));
        assert!(world.matches(0, 7, 0, None));
    }

    #[test]
    fn carried_passenger_does_not_enter_cell_tags() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0), (3, 0)].into_iter().collect();
        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(3, SIDE_PLAYER, KIND_TANK, 1, 0),
        ]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        assert!(b.board(&[(1, 1)], 3, 4, 1));
        assert!(b.is_carried(1));
        // Move only the carrier onto a CellTag; passenger must not add a second pulse.
        b.move_to(&[3], 5, 5);
        for _ in 0..40 {
            let tank = b.units().iter().find(|u| u.id == 3).expect("carrier");
            if tank.x == 5 && tank.y == 5 {
                break;
            }
            b.tick();
        }
        let tank = b.units().iter().find(|u| u.id == 3).expect("carrier");
        assert_eq!((tank.x, tank.y), (5, 5));
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 1, -1, None));
        let pulses = world.enters.get("TAGA").expect("tagA enter");
        assert_eq!(
            pulses.len(),
            1,
            "only the carrier enters; passenger has no tile pulse"
        );
        world.clear();

        assert!(b.unload(3));
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(
            !world.matches(0, 1, -1, None),
            "unload restore is first sight, not an enter"
        );
    }

    #[test]
    fn discover_uses_object_tile_or_cell_tag_without_map_scan() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("1".into(), "tagA".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);

        // No shroud / unexplored: must not false-discover.
        world.observe_focus(&[], |_x, _y| false);
        assert!(!world.matches(0, 4, -1, None));
        world.clear();

        world.observe_focus(&[], |x, y| x == 3 && y == 3);
        assert!(
            world.matches(0, 4, -1, None),
            "object logical cell explored"
        );
        world.clear();

        // CellTag 5005 → (5,5); object elsewhere unexplored.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.observe_focus(&[], |x, y| x == 5 && y == 5);
        assert!(world.matches(0, 4, -1, None), "CellTag cell explored");
        assert!(!world.matches(3, 4, -1, None), "orphan trigger has no tag");
    }

    #[test]
    fn initial_knowledge_is_silent_and_reshrouding_does_not_rediscover() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let tags = BTreeMap::from([("1".into(), "tagA".into()), ("2".into(), "tagA".into())]);
        world.configure(None, &tags);
        let owners = HashMap::from([(1, 1), (2, 1)]);
        let b = battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 3, 3),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.discover_objects(true, |_, x, _| x == 2));
        world.observe_focus(&[], |x, _| x == 2);
        assert!(!world.matches(0, 4, -1, None));
        world.observe_focus(&[], |x, _| x == 3);
        assert!(world.matches(0, 4, -1, None));
        world.clear();
        world.observe_focus(&[], |_, _| false);
        world.observe_focus(&[], |x, _| x <= 3);
        assert!(!world.matches(0, 4, -1, None));
    }

    #[test]
    fn discover_once_all_consume_debits_units_and_cells() {
        let secs = sections(&[
            ("Tags", &[("shared", "1,Disc,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Disc,0,1,1,1,0")]),
            ("CellTags", &[("5005", "shared")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("7".into(), "shared".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(7, 0)].into_iter().collect();
        let b = battle(vec![unit(7, SIDE_ENEMY, KIND_INFANTRY, 2, 2)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.observe_focus(&[], |x, y| (x == 2 && y == 2) || (x == 5 && y == 5));
        assert!(world.matches(0, 4, -1, None));
        assert!(
            world.consume(0, &[ev(4)]),
            "OnceAll unit+cell both discovered"
        );
        world.clear();
        assert!(!world.matches(0, 4, -1, None));
    }

    #[test]
    fn selected_requires_on_field_tagged_unit() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Sel,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Sel,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("1".into(), "obj".into());
        tags.insert("2".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0), (2, 0), (3, 0)].into_iter().collect();

        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
            unit(3, SIDE_PLAYER, KIND_TANK, 3, 3),
        ]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.observe_focus(&[1], |_, _| false);
        assert!(world.matches(0, 33, -1, None));
        world.clear();

        // Board unit 2: still alive for survival, but not on-field → no select.
        assert!(b.board(&[(2, 1)], 3, 4, 1));
        assert!(b.is_carried(2));
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.observe_focus(&[2], |_, _| false);
        assert!(
            !world.matches(0, 33, -1, None),
            "passenger selection must not match"
        );
        // Selecting the on-field tagged unit still works.
        world.observe_focus(&[1], |_, _| false);
        assert!(world.matches(0, 33, -1, None));
        world.clear();
        assert!(!world.matches(0, 33, -1, None));
    }

    #[test]
    fn selected_once_all_consume_debits_units() {
        let secs = sections(&[
            ("Tags", &[("obj", "1,SelAll,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,SelAll,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("10".into(), "obj".into());
        tags.insert("11".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(10, 0), (11, 0)].into_iter().collect();
        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.observe_focus(&[10], |_, _| false);
        assert!(world.matches(0, 33, -1, None));
        assert!(!world.consume(0, &[ev(33)]), "one unit still remaining");
        world.clear();

        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.observe_focus(&[11], |_, _| false);
        assert!(world.consume(0, &[ev(33)]));
    }

    #[test]
    fn build_object_type_pulses_new_not_seed_or_transfer() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Build,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Build,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let rules = sections(&[(
            "BuildingTypes",
            &[
                ("0", "GAREFN"),
                ("5", "FACT"),
                ("1", "GAREFN"),
                ("9", "PILL"),
            ],
        )]);
        world.configure(Some(&rules), &BTreeMap::new());
        // Indices: GAREFN=0, FACT=1, PILL=2.
        let mut owners: HashMap<u32, usize> = [(10, 3)].into_iter().collect();
        let b = battle(vec![unit(10, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        world.observe(
            &b,
            |id| {
                if id == 10 {
                    Some(("FACT", false))
                } else {
                    None
                }
            },
            &owners,
        );
        assert!(
            !world.matches(0, 19, 1, Some(3)),
            "starting building must not pulse"
        );
        world.clear();

        // New building id 11 of type PILL (index 2).
        owners.insert(11, 3);
        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_BASE, 2, 2),
            unit(11, SIDE_PLAYER, KIND_BASE, 4, 4),
        ]);
        world.observe(
            &b,
            |id| match id {
                10 => Some(("FACT", false)),
                11 => Some(("PILL", false)),
                _ => None,
            },
            &owners,
        );
        assert!(world.matches(0, 19, 2, Some(3)));
        assert!(
            !world.matches(0, 19, 1, Some(3)),
            "existing FACT is not new"
        );
        assert!(!world.matches(0, 19, 2, Some(0)), "wrong house");
        assert!(!world.matches(0, 19, 2, None), "unresolved house");
        assert!(!world.matches(0, 19, 99, Some(3)), "invalid index");
        world.clear();
        assert!(!world.matches(0, 19, 2, Some(3)), "clear drops build pulse");
    }

    #[test]
    fn build_object_type_counts_mcv_transform_not_owner_transfer() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Build,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Build,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let rules = sections(&[("BuildingTypes", &[("0", "FACT"), ("1", "PILL")])]);
        world.configure(Some(&rules), &BTreeMap::new());
        let mut owners: HashMap<u32, usize> = [(5, 1)].into_iter().collect();

        // Seed as mobile (non-base): not a building yet.
        let b = battle(vec![unit(5, SIDE_PLAYER, KIND_TANK, 1, 1)]);
        world.observe(&b, |_| Some(("MCV", false)), &owners);
        assert!(!world.matches(0, 19, 0, Some(1)));
        world.clear();

        // Same id becomes KIND_BASE FACT → first building appearance.
        let b = battle(vec![unit(5, SIDE_PLAYER, KIND_BASE, 1, 1)]);
        world.observe(
            &b,
            |id| {
                if id == 5 { Some(("FACT", false)) } else { None }
            },
            &owners,
        );
        assert!(world.matches(0, 19, 0, Some(1)), "MCV→building pulses");
        world.clear();

        // Owner transfer of the same building id must not pulse again.
        owners.insert(5, 2);
        let b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        world.observe(
            &b,
            |id| {
                if id == 5 { Some(("FACT", false)) } else { None }
            },
            &owners,
        );
        assert!(
            !world.matches(0, 19, 0, Some(2)),
            "existing building transfer is not a build pulse"
        );
        assert!(!world.matches(0, 19, 0, Some(1)));
    }

    #[test]
    fn has_tag_normalizes_inherited_binding() {
        let (secs, ids) = map_enter();
        let world = WorldEvents::new(&secs, &ids);
        assert!(world.has_tag(0, "tagA"));
        assert!(world.has_tag(0, "TAGA"));
        assert!(world.has_tag(0, " tagA "));
        assert!(!world.has_tag(0, "tagB"));
        assert!(world.has_tag(1, "tagB"));
        assert!(world.has_tag(2, "tagB"), "attached inherits tag");
        assert!(!world.has_tag(3, "tagA"), "orphan has no tag");
        assert!(!world.has_tag(99, "tagA"));
    }

    #[test]
    fn cross_horizontal_and_vertical_without_landing_on_tag_cell() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // CellTag 5005 → (5,5). Enter (8,5): same y ⇒ 25, not EnterTile(1).
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 8, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 25, -1, None));
        assert!(world.matches(0, 25, -1, Some(0)));
        assert!(!world.matches(0, 25, -1, Some(1)), "wrong house");
        assert!(!world.matches(0, 1, -1, None), "not on tagged cell");
        assert!(!world.matches(0, 26, -1, None), "x differs from tag cell");
        world.clear();

        // Enter (5,8): same x ⇒ 26 only.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 8)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 26, -1, None));
        assert!(!world.matches(0, 25, -1, None));
        assert!(!world.matches(0, 1, -1, None));
        world.clear();
        assert!(!world.matches(0, 26, -1, None), "clear drops line pulses");
    }

    #[test]
    fn cross_line_rejects_air_like_enter_tile() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("ORCA", true)), &owners);
        world.clear();
        // Land on tagged (5,5): EnterTile air rejected; overflown (59) ok; lines reject air.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("ORCA", true)), &owners);
        assert!(!world.matches(0, 1, -1, None));
        assert!(!world.matches(0, 25, -1, None));
        assert!(!world.matches(0, 26, -1, None));
        assert!(
            world.matches(0, 59, -1, None),
            "air still enters tagged cell path"
        );
    }

    #[test]
    fn cross_horizontal_once_all_debits_only_entered_cells() {
        // OnceAll tagB: 6006=(6,6) and 7007=(7,7). Line match ≠ consume markers.
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        assert_eq!(world.repeat(1), Some(RepeatMode::OnceAll));
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // Enter (0,6): same y as (6,6) ⇒ matches 25, but consumes neither marker.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(1, 25, -1, None));
        assert!(
            !world.consume(1, &[ev(25)]),
            "off-cell line cross must not consume markers"
        );
        let left = world.once_all.get(&1).expect("once_all");
        assert!(left.contains(&TargetId::Cell(6006)));
        assert!(left.contains(&TargetId::Cell(7007)));
        world.clear();

        // Actually enter (6,6): debits only that real cell.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 6, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(1, 25, -1, None));
        assert!(!world.consume(1, &[ev(25)]));
        let left = world.once_all.get(&1).expect("once_all");
        assert!(!left.contains(&TargetId::Cell(6006)));
        assert!(left.contains(&TargetId::Cell(7007)));
        world.clear();

        // Second target on its own row.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 7, 7)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.consume(1, &[ev(25)]));
    }

    #[test]
    fn once_all_same_row_line_match_without_consume_then_sequential_enters() {
        // Markers (6,6) and (7,6): enter (8,6) matches the row but consumes neither.
        let secs = sections(&[
            ("Tags", &[("row", "1,RowAll,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,RowAll,0,1,1,1,0")]),
            (
                "Events",
                &[("trig", "1,25,0,-1")], // Cross Horizontal
            ),
            // (6,6)=6006, (7,6)=6007 — cell key is y*1000+x (not x*1000+y).
            ("CellTags", &[("6006", "row"), ("6007", "row")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        assert_eq!(world.repeat(0), Some(RepeatMode::OnceAll));
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 8, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 25, -1, None), "same y matches the line");
        assert!(!world.consume(0, &[ev(25)]));
        let left = world.once_all.get(&0).expect("once_all");
        assert!(left.contains(&TargetId::Cell(6006)));
        assert!(left.contains(&TargetId::Cell(6007)));
        world.clear();

        // Multi-target sequential: enter each marker cell in turn.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 6, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.consume(0, &[ev(25)]), "second marker still open");
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 7, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.consume(0, &[ev(25)]), "both real cells entered");
    }

    #[test]
    fn once_all_same_col_vertical_debits_only_entered_cell() {
        // Markers (5,5) and (5,7): enter (5,8) matches x but consumes neither.
        let secs = sections(&[
            ("Tags", &[("col", "1,ColAll,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,ColAll,0,1,1,1,0")]),
            ("Events", &[("trig", "1,26,0,-1")]),
            ("CellTags", &[("5005", "col"), ("7005", "col")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 8)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 26, -1, None));
        assert!(!world.consume(0, &[ev(26)]));
        let left = world.once_all.get(&0).expect("once_all");
        assert!(left.contains(&TargetId::Cell(5005)));
        assert!(left.contains(&TargetId::Cell(7005)));
        world.clear();

        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.consume(0, &[ev(26)]));
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 7)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.consume(0, &[ev(26)]));
    }

    #[test]
    fn restart_once_all_restores_cells_and_dead_unit_targets() {
        let secs = sections(&[
            ("Tags", &[("mix", "1,Mix,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Mix,0,1,1,1,0")]),
            ("CellTags", &[("5005", "mix"), ("6006", "mix")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("10".into(), "mix".into());
        tags.insert("11".into(), "mix".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(10, 0), (11, 0)].into_iter().collect();
        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // Drain cells via EnterTile, then remove both tagged units.
        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.consume(0, &[ev(1)]));
        world.clear();

        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 6, 6),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.consume(0, &[ev(1)]));
        world.clear();

        let mut b = battle(vec![]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed {
            id: 10,
            attacker: 1,
        });
        b.record_campaign_event(CampaignEvent::Destroyed {
            id: 11,
            attacker: 1,
        });
        world.observe(&b, |_| None, &owners);
        assert!(world.consume(0, &[ev(29)]));
        assert!(world.once_all.get(&0).expect("once_all").is_empty());

        world.restart_once_all(0);
        let left = world.once_all.get(&0).expect("once_all");
        assert!(left.contains(&TargetId::Cell(5005)));
        assert!(left.contains(&TargetId::Cell(6006)));
        assert!(
            left.contains(&TargetId::Unit(10)) && left.contains(&TargetId::Unit(11)),
            "dead units must remain in the restarted init set"
        );
    }

    #[test]
    fn health_any_multi_band_from_script_damage_not_combat() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Hp,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Hp,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("1".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();

        let mut b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // max=100: 100→20 crosses 100/50/25. Script damage is non-combat.
        b.scenario_damage(1, 1, 80);
        b.tick();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 41, -1, None));
        assert!(world.matches(0, 42, -1, None));
        assert!(world.matches(0, 43, -1, None));
        assert!(!world.matches(0, 38, -1, None), "script is not combat");
        assert!(!world.matches(0, 39, -1, None));
        assert!(!world.matches(0, 40, -1, None));
        world.clear();
        assert!(!world.matches(0, 41, -1, None), "clear drops health pulses");
    }

    #[test]
    fn health_combat_pulses_and_removal_is_not_injury() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Hp,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Hp,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("2".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0), (2, 1)].into_iter().collect();

        let mut b = battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: default_hp(KIND_INFANTRY),
                kind: KIND_INFANTRY,
            },
        ]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        b.attack(&[1], 2);
        b.tick();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 38, -1, None), "first combat damage");
        assert!(world.matches(0, 41, -1, None), "Any includes Combat");
        world.clear();

        // Pure absence without a health event must not raise 38..=43;
        // Destroyed still raises 29 without inventing injury bands.
        let mut b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed { id: 2, attacker: 1 });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 29, 0, None), "Destroyed still observed");
        assert!(!world.matches(0, 41, -1, None));
        assert!(!world.matches(0, 38, -1, None));
    }

    #[test]
    fn health_lethal_keeps_id_and_once_all_consumes_unit() {
        let secs = sections(&[
            ("Tags", &[("obj", "1,HpAll,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,HpAll,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("1".into(), "obj".into());
        tags.insert("2".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(1, 0), (2, 0)].into_iter().collect();

        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
        ]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // Drop unit 1 to 20 HP (below Quarter) via script; id remains in the event.
        b.scenario_damage(1, 1, 80);
        b.tick();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 43, -1, None));
        assert!(
            !world.consume(0, &[ev(43)]),
            "second tagged unit still open"
        );
        world.clear();

        b.scenario_damage(3, 1, 80);
        b.tick();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.consume(0, &[ev(43)]));
    }

    #[test]
    fn health_ignores_untagged_and_requires_real_campaign_events() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Hp,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Hp,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        world.configure(None, &BTreeMap::new());
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let mut b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1)]);
        b.set_campaign(true);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        b.scenario_damage(1, 1, 50);
        b.tick();
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(
            !world.matches(0, 41, -1, None),
            "untagged object must not pulse"
        );
        assert!(!world.matches(3, 41, -1, None), "orphan trigger");
    }

    #[test]
    fn events_section_filters_line_tags_and_idle_maps_skip_moves() {
        // Only vertical 26 on tagA; tagB has CellTags but no line event → ignored.
        let secs = sections(&[
            (
                "Tags",
                &[("tagA", "0,Cross,trigA"), ("tagB", "0,Other,trigB")],
            ),
            (
                "Triggers",
                &[
                    ("trigA", "Greece,<none>,Cross,0,1,1,1,0"),
                    ("trigB", "Greece,<none>,Other,0,1,1,1,0"),
                ],
            ),
            ("Events", &[("trigA", "1,26,0,-1")]),
            (
                "CellTags",
                &[("5005", "tagA"), ("6006", "tagB"), ("7007", "tagB")],
            ),
        ]);
        let ids = by_id(&[("trigA", 0), ("trigB", 1)]);
        let mut world = WorldEvents::new(&secs, &ids);
        assert!(world.line_watch);
        assert!(world.line_cells_v.contains_key("TAGA"));
        assert!(!world.line_cells_h.contains_key("TAGA"));
        assert!(!world.line_cells_v.contains_key("TAGB"));
        assert!(!world.line_cells_h.contains_key("TAGB"));

        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // Same y as tagB cells must not raise 25 (tagB not line-indexed).
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 6)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(1, 25, -1, None));
        assert!(!world.matches(0, 25, -1, None));
        world.clear();

        // Same x as tagA cell 5005=(5,5) raises 26 only.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 9)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 26, -1, None));
        assert!(!world.matches(0, 25, -1, None));
    }

    #[test]
    fn no_line_events_means_no_line_watch() {
        let secs = sections(&[
            ("Tags", &[("tagA", "0,Enter,trigA")]),
            ("Triggers", &[("trigA", "Greece,<none>,Enter,0,1,1,1,0")]),
            ("Events", &[("trigA", "1,1,0,-1")]),
            ("CellTags", &[("5005", "tagA")]),
        ]);
        let ids = by_id(&[("trigA", 0)]);
        let world = WorldEvents::new(&secs, &ids);
        assert!(!world.line_watch);
        assert!(world.line_cells_h.is_empty());
        assert!(world.line_cells_v.is_empty());
    }

    #[test]
    fn multi_unit_same_axis_and_multi_tag_cells() {
        let (secs, ids) = map_enter();
        let mut world = WorldEvents::new(&secs, &ids);
        let owners: HashMap<u32, usize> = [(1, 0), (2, 1)].into_iter().collect();
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        // Two movers onto y=5 (tagA cell) and y=6 (tagB cell) in one observe.
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 8, 5),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 3, 6),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 25, -1, Some(0)));
        assert!(!world.matches(0, 25, -1, Some(1)), "house filter");
        assert!(world.matches(1, 25, -1, Some(1)));
        assert!(!world.matches(1, 25, -1, Some(0)));
    }

    #[test]
    fn produce_pulses_by_type_table_not_seed_transfer_or_cargo() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Build,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Build,0,1,1,1,0")]),
            ("Events", &[("trig", "1,20,0,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let rules = sections(&[
            (
                "VehicleTypes",
                &[("0", "HTK"), ("7", "APC"), ("1", "HTK"), ("9", "MTNK")],
            ),
            (
                "InfantryTypes",
                &[("0", "E1"), ("3", "E2"), ("1", "ENGINEER")],
            ),
            (
                "AircraftTypes",
                &[("0", "ORCA"), ("5", "BEAG"), ("2", "ORCA")],
            ),
        ]);
        world.configure(Some(&rules), &BTreeMap::new());
        // Indices: HTK=0, APC=1, MTNK=2; E1=0, E2=1, ENGINEER=2; ORCA=0, BEAG=1.
        let mut owners: HashMap<u32, usize> = [(10, 3), (11, 3)].into_iter().collect();
        let mut b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_TANK, 1, 1),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
        ]);
        b.set_campaign(true);
        world.observe(
            &b,
            |id| match id {
                10 => Some(("HTK", false)),
                11 => Some(("E1", false)),
                _ => None,
            },
            &owners,
        );
        assert!(!world.matches(0, 20, 0, Some(3)), "seed vehicle");
        assert!(!world.matches(0, 21, 0, Some(3)), "seed infantry");
        world.clear();

        // Simultaneous new vehicle (APC idx 1) + infantry (E2 idx 1) + aircraft (BEAG idx 1).
        owners.insert(12, 3);
        owners.insert(13, 3);
        owners.insert(14, 3);
        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_TANK, 1, 1),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            unit(12, SIDE_PLAYER, KIND_TANK, 3, 1),
            unit(13, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            unit(14, SIDE_PLAYER, KIND_TANK, 5, 1),
        ]);
        world.observe(
            &b,
            |id| match id {
                10 => Some(("HTK", false)),
                11 => Some(("E1", false)),
                12 => Some(("APC", false)),
                13 => Some(("E2", false)),
                14 => Some(("BEAG", true)),
                _ => None,
            },
            &owners,
        );
        assert!(world.matches(0, 20, 1, Some(3)), "new APC");
        assert!(world.matches(0, 21, 1, Some(3)), "new E2");
        assert!(world.matches(0, 22, 1, Some(3)), "new BEAG as aircraft");
        assert!(!world.matches(0, 20, 0, Some(3)), "existing HTK is not new");
        assert!(
            !world.matches(0, 20, 1, Some(0)),
            "wrong house must not match"
        );
        assert!(!world.matches(0, 20, 99, Some(3)), "sparse/out-of-range");
        // BEAG is KIND_TANK but AircraftTypes-only → event 22, never a vehicle pulse.
        assert_eq!(
            world
                .produces
                .iter()
                .filter(|p| p.kind == 20 && p.tidx == 1)
                .count(),
            1,
            "only APC is vehicle index 1"
        );
        assert_eq!(
            world
                .produces
                .iter()
                .filter(|p| p.kind == 22 && p.tidx == 1)
                .count(),
            1,
            "only BEAG is aircraft index 1"
        );
        world.clear();
        assert!(!world.matches(0, 20, 1, Some(3)), "clear drops produce");

        // Owner transfer of existing vehicle id must not pulse.
        owners.insert(12, 7);
        let b = battle(vec![
            unit(10, SIDE_PLAYER, KIND_TANK, 1, 1),
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            unit(12, SIDE_ENEMY, KIND_TANK, 3, 1),
            unit(13, SIDE_PLAYER, KIND_INFANTRY, 4, 1),
            unit(14, SIDE_PLAYER, KIND_TANK, 5, 1),
        ]);
        world.observe(
            &b,
            |id| match id {
                10 => Some(("HTK", false)),
                11 => Some(("E1", false)),
                12 => Some(("APC", false)),
                13 => Some(("E2", false)),
                14 => Some(("BEAG", true)),
                _ => None,
            },
            &owners,
        );
        assert!(!world.matches(0, 20, 1, Some(7)), "transfer is not produce");
        assert!(!world.matches(0, 20, 1, Some(3)));
        world.clear();

        // Board then unload: cargo exit must not report new production.
        let mut b = battle(vec![
            unit(11, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            unit(10, SIDE_PLAYER, KIND_TANK, 1, 2),
        ]);
        b.set_campaign(true);
        owners.clear();
        owners.insert(10, 3);
        owners.insert(11, 3);
        world.observe(
            &b,
            |id| match id {
                10 => Some(("HTK", false)),
                11 => Some(("E1", false)),
                _ => None,
            },
            &owners,
        );
        world.clear();
        assert!(b.board(&[(11, 1)], 10, 4, 1));
        world.observe(
            &b,
            |id| match id {
                10 => Some(("HTK", false)),
                11 => Some(("E1", false)),
                _ => None,
            },
            &owners,
        );
        assert!(!world.matches(0, 21, 0, Some(3)), "board is not produce");
        world.clear();
        assert!(b.unload(10));
        world.observe(
            &b,
            |id| match id {
                10 => Some(("HTK", false)),
                11 => Some(("E1", false)),
                _ => None,
            },
            &owners,
        );
        assert!(
            !world.matches(0, 21, 0, Some(3)),
            "unload restore must not pulse BuildInfantry"
        );
    }

    #[test]
    fn comes_near_waypoint_real_enter_house_and_distance() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Near,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Near,0,1,1,1,0")]),
            ("Events", &[("trig", "1,34,0,5")]),
            // Waypoint 5 → (8,7); sparse 26 kept unused.
            ("Waypoints", &[("5", "7008"), ("26", "20030")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        assert!(world.near_watch);
        let owners: HashMap<u32, usize> = [(1, 2), (2, 9)].into_iter().collect();
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 34, 5, Some(2)), "seed is not EnterTile");
        world.clear();

        // Birth onto (8,7): no prev_pos → must not fire.
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 8, 7),
        ]);
        let mut owners = owners;
        owners.insert(3, 2);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(
            !world.matches(0, 34, 5, Some(2)),
            "birth near waypoint ignored"
        );
        world.clear();

        // Real move onto (8,7): dx=0,dy=0 → dist² 0 < 4.
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 8, 7),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 8, 7),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 34, 5, Some(2)));
        assert!(!world.matches(0, 34, 5, Some(9)), "wrong house");
        assert!(!world.matches(0, 34, 5, None), "unresolved house");
        assert!(!world.matches(0, 34, 99, Some(2)), "missing waypoint");
        world.clear();
        assert!(!world.matches(0, 34, 5, Some(2)), "clear drops tile enters");

        // Edge: (9,8) vs (8,7) → dx=1,dy=1 → dist² 2 < 4.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 9, 8)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 34, 5, Some(2)), "diagonal within range");
        world.clear();

        // Edge reject: (10,7) → dx=2 → dist² 4 not < 4.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 10, 7)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 34, 5, Some(2)), "distance 2 excluded");
    }

    #[test]
    fn no_near_events_means_no_near_watch() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Enter,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Enter,0,1,1,1,0")]),
            ("Events", &[("trig", "1,1,0,-1")]),
            ("Waypoints", &[("0", "1001")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let world = WorldEvents::new(&secs, &ids);
        assert!(!world.near_watch);
        assert!(world.enter_watch, "event 1 keeps enter_watch");
    }

    #[test]
    fn no_enter_events_means_no_enter_watch() {
        let secs = sections(&[
            ("Tags", &[("t", "0,Near,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Near,0,1,1,1,0")]),
            ("Events", &[("trig", "1,34,0,0")]),
            ("Waypoints", &[("0", "1001")]),
            ("CellTags", &[("5005", "t")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        assert!(!world.enter_watch);
        assert!(world.near_watch);
        let owners: HashMap<u32, usize> = [(1, 0)].into_iter().collect();
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();
        // Real move onto a CellTag must not build enter pulses without event 1/59.
        let b = battle(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 5, 5)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(
            world.enters.is_empty(),
            "no enter_watch → no cell enter pulses"
        );
        assert!(!world.matches(0, 1, -1, None));
    }

    #[test]
    fn object_enter_and_cell_enter_same_tick_use_real_actor_house() {
        let secs = sections(&[
            (
                "Tags",
                &[("gate", "1,EnterGate,trig"), ("pad", "0,Pad,trigPad")],
            ),
            (
                "Triggers",
                &[
                    ("trig", "Greece,<none>,EnterGate,0,1,1,1,0"),
                    ("trigPad", "Greece,<none>,Pad,0,1,1,1,0"),
                ],
            ),
            ("CellTags", &[("5005", "pad")]),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
        ]);
        let ids = by_id(&[("trig", 0), ("trigPad", 1)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("20".into(), "gate".into());
        world.configure(None, &tags);
        assert_eq!(world.repeat(0), Some(RepeatMode::OnceAll));
        // Actor house slot 0; building owner slot must not substitute.
        let owners: HashMap<u32, usize> = [(9, 0), (20, 1)].into_iter().collect();
        let b = battle(vec![
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_ENEMY, KIND_BASE, 4, 4),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let mut b = battle(vec![
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            unit(20, SIDE_ENEMY, KIND_BASE, 4, 4),
        ]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Enter {
            target: 20,
            actor: 9,
        });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(
            world.matches(0, 1, -1, Some(0)),
            "object enter uses actor house"
        );
        assert!(
            !world.matches(0, 1, -1, Some(1)),
            "building owner is not the entrant"
        );
        assert!(
            world.matches(1, 1, -1, Some(0)),
            "cell enter shares the mover house"
        );
        assert!(world.matches(0, 59, -1, Some(0)));
        // OnceAll debit for object enter targets the building unit id.
        assert!(world.consume(0, &[ev(1)]));
        assert!(world.once_all.get(&0).expect("once_all").is_empty());
    }

    #[test]
    fn loss_events_sold_owner_consumed_deleted_and_unknown() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Loss,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Loss,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("5".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(5, 0)].into_iter().collect();
        let b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        world.observe(&b, |_| Some(("FACT", false)), &owners);
        world.clear();

        // No campaign events → no 7 / 29 / 48, even if the roster shrinks.
        let b = battle(vec![]);
        world.observe(&b, |_| None, &owners);
        assert!(!world.matches(0, 7, 0, None));
        assert!(!world.matches(0, 29, 0, None));
        assert!(!world.matches(0, 48, 0, None));
        world.clear();

        let mut b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Sold { id: 5 });
        world.observe(&b, |_| Some(("FACT", false)), &owners);
        assert!(world.matches(0, 29, 0, None));
        assert!(world.matches(0, 48, 0, None));
        assert!(!world.matches(0, 7, 0, None));
        world.clear();

        // Unsourced Destroyed (attacker 0) raises 29/48, never event 7.
        let mut b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed { id: 5, attacker: 0 });
        world.observe(&b, |_| Some(("FACT", false)), &owners);
        assert!(world.matches(0, 29, 0, None));
        assert!(world.matches(0, 48, 0, None));
        assert!(
            !world.matches(0, 7, 0, None),
            "source-free removal is not 7"
        );
        world.clear();

        let mut b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Deleted { id: 5 });
        world.observe(&b, |_| Some(("FACT", false)), &owners);
        assert!(!world.matches(0, 29, 0, None), "Deleted is silent");
        assert!(!world.matches(0, 48, 0, None));
        world.clear();

        // Unknown / untagged id must not pulse the bound tag.
        let mut b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed {
            id: 77,
            attacker: 1,
        });
        b.record_campaign_event(CampaignEvent::Consumed { id: 77 });
        world.observe(&b, |_| Some(("FACT", false)), &owners);
        assert!(!world.matches(0, 7, 0, None));
        assert!(!world.matches(0, 29, 0, None));
        assert!(!world.matches(0, 48, 0, None));
        world.clear();

        // Fresh mission seed ignores pending events until after seed.
        let mut fresh = WorldEvents::new(&secs, &ids);
        fresh.configure(None, &tags);
        let mut b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 1, 1)]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed { id: 5, attacker: 1 });
        fresh.observe(&b, |_| Some(("FACT", false)), &owners);
        assert!(!fresh.matches(0, 7, 0, None), "seed frame drops pulses");
        assert!(!fresh.matches(0, 29, 0, None));
    }

    #[test]
    fn same_tick_enter_then_loss_keeps_order_without_duplicate() {
        let secs = sections(&[
            ("Tags", &[("obj", "0,Cap,trig")]),
            ("Triggers", &[("trig", "Greece,<none>,Cap,0,1,1,1,0")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("8".into(), "obj".into());
        tags.insert("9".into(), "obj".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(8, 1), (9, 0)].into_iter().collect();
        let b = battle(vec![
            unit(8, SIDE_ENEMY, KIND_BASE, 2, 2),
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let mut b = battle(vec![unit(8, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        b.set_campaign(true);
        // Real capture chain: Enter → Consumed → OwnerChanged.
        b.record_campaign_event(CampaignEvent::Enter {
            target: 8,
            actor: 9,
        });
        b.record_campaign_event(CampaignEvent::Consumed { id: 9 });
        b.record_campaign_event(CampaignEvent::OwnerChanged { id: 8 });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.matches(0, 1, -1, Some(0)));
        assert!(world.matches(0, 29, 0, None), "OwnerChanged satisfies 29");
        assert!(
            world.matches(0, 48, 0, None),
            "OwnerChanged + Consumed for 48"
        );
        assert!(!world.matches(0, 7, 0, None));
        let removed = world.removed.get("OBJ").expect("removed");
        assert_eq!(removed, &vec![8]);
        let consumed = world.consumed.get("OBJ").expect("consumed");
        assert_eq!(consumed, &vec![9]);
        // Pre-capture: Enter on 8 preceded OwnerChanged — immediate entry subject.
        assert_eq!(world.pre_loss_enters().len(), 1);
        assert_eq!(world.pre_loss_enters()[0].target, 8);
        assert_eq!(world.pre_loss_enters()[0].source, 9);
        assert!(WorldEvents::immediate_entry_events(&[ev(1)]));
        assert!(WorldEvents::compound_entry_events(&[ev(1), ev(29)]));
        world.clear();
        // Cleared buffer: re-observe with no events must not re-fire.
        let b = battle(vec![unit(8, SIDE_PLAYER, KIND_BASE, 2, 2)]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(!world.matches(0, 1, -1, None));
        assert!(!world.matches(0, 29, 0, None));
        assert!(!world.matches(0, 48, 0, None));
        assert!(world.pre_loss_enters().is_empty());
    }

    #[test]
    fn bridge_collapse_matches_cell_tag_and_dedups_loss_ids() {
        let secs = sections(&[
            ("Tags", &[("br", "0,Bridge,trig"), ("obj", "0,Obj,trigObj")]),
            (
                "Triggers",
                &[
                    ("trig", "Greece,<none>,Bridge,0,1,1,1,0"),
                    ("trigObj", "Greece,<none>,Obj,0,1,1,1,0"),
                ],
            ),
            ("CellTags", &[("3002", "br")]), // (2,3)
            ("Houses", &[("0", "Greece")]),
        ]);
        let ids = by_id(&[("trig", 0), ("trigObj", 1)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("5".into(), "obj".into());
        world.configure(None, &tags);

        let owners: HashMap<u32, usize> = [(5, 0)].into_iter().collect();
        let b = battle(vec![unit(5, SIDE_ENEMY, KIND_BASE, 0, 0)]);
        world.observe(&b, |_| Some(("FACT", false)), &owners);
        // Seed bridge piece at CellTag (2,3).
        world.observe_bridges([(2, 3, 100)].into_iter());
        world.clear();

        // Collapse the tagged bridge cell (hp → 0 wreck still listed).
        world.observe_bridges([(2, 3, 0)].into_iter());
        assert!(
            world.matches(0, 31, 0, None),
            "Collapsed CellTag bridge raises 31"
        );
        assert!(!world.matches(1, 31, 0, None), "other tag must not match");
        assert_eq!(world.bridge_pulses(), &[3002]);

        // Duplicate Destroyed + OwnerChanged on same id → one removed entry.
        world.clear();
        let mut b = battle(vec![]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Destroyed { id: 5, attacker: 0 });
        b.record_campaign_event(CampaignEvent::OwnerChanged { id: 5 });
        world.observe(&b, |_| None, &owners);
        let removed = world.removed.get("OBJ").expect("removed");
        assert_eq!(removed, &vec![5], "compound loss pulses dedup by id");
        assert!(
            !world.matches(1, 7, 0, None),
            "attacker 0 never raises event 7"
        );
        assert!(world.matches(1, 29, 0, None));
    }

    #[test]
    fn delivered_entry_skips_same_trigger_once_all_debit() {
        let secs = sections(&[
            ("Tags", &[("gate", "1,Gate,trig")]), // OnceAll
            ("Triggers", &[("trig", "Greece,<none>,Gate,0,1,1,1,0")]),
            ("Houses", &[("0", "Greece")]),
        ]);
        let ids = by_id(&[("trig", 0)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("20".into(), "gate".into());
        world.configure(None, &tags);
        let owners: HashMap<u32, usize> = [(9, 0), (20, 0)].into_iter().collect();
        let b = battle(vec![
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_ENEMY, KIND_BASE, 1, 1),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let mut b = battle(vec![
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_ENEMY, KIND_BASE, 1, 1),
        ]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Enter {
            target: 20,
            actor: 9,
        });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        assert!(world.note_delivered_entry(0, 20));
        // Same trigger already delivered → OnceAll must not re-debit.
        assert!(
            !world.consume(0, &[ev(1)]),
            "already-delivered entry leaves OnceAll open"
        );
        assert!(
            world
                .once_all
                .get(&0)
                .expect("once_all")
                .contains(&TargetId::Unit(20))
        );
    }

    #[test]
    fn delivered_entry_peer_compound_still_debits_enter() {
        // Two Tag rows share the normalized name so both triggers watch object 20.
        let secs = sections(&[
            (
                "Tags",
                &[("pad", "0,Immed,trigA"), ("pad", "1,Compound,trigB")],
            ),
            (
                "Triggers",
                &[
                    ("trigA", "Greece,<none>,Immed,0,1,1,1,0"),
                    ("trigB", "Greece,<none>,Compound,0,1,1,1,0"),
                ],
            ),
            ("Houses", &[("0", "Greece")]),
        ]);
        let ids = by_id(&[("trigA", 0), ("trigB", 1)]);
        let mut world = WorldEvents::new(&secs, &ids);
        let mut tags = BTreeMap::new();
        tags.insert("20".into(), "pad".into());
        world.configure(None, &tags);
        assert!(world.once_all.contains_key(&1), "trigB is OnceAll");
        let owners: HashMap<u32, usize> = [(9, 0), (20, 0)].into_iter().collect();
        let b = battle(vec![
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_ENEMY, KIND_BASE, 1, 1),
        ]);
        world.observe(&b, |_| Some(("E1", false)), &owners);
        world.clear();

        let mut b = battle(vec![
            unit(9, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_ENEMY, KIND_BASE, 1, 1),
        ]);
        b.set_campaign(true);
        b.record_campaign_event(CampaignEvent::Enter {
            target: 20,
            actor: 9,
        });
        world.observe(&b, |_| Some(("E1", false)), &owners);
        // Immediate trigger 0 noted; compound peer 1 must still debit enter.
        assert!(world.note_delivered_entry(0, 20));
        assert!(
            world.consume(1, &[ev(1), ev(29)]),
            "peer compound OnceAll still consumes enter"
        );
        assert!(
            !world
                .once_all
                .get(&1)
                .expect("once_all B")
                .contains(&TargetId::Unit(20))
        );
    }
}
