//! Campaign world-event observer: cell / object entry, line cross, tagged combat
//! loss from `CampaignEvent`, health thresholds, building presence, discovery /
//! selection focus, new-building / produce pulses (19 / 20 / 21 / 22),
//! near-waypoint (34), bridge collapse (31), and immediate-entry / compound
//! delivery helpers. Consumed by `Mission` via `matches` / `consume` /
//! `repeat` / `clear`; no snapshot output.

mod conditions;
mod health;
mod team_tags;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem;

use rera21_sim::battle::{Battle, CampaignEvent, KIND_BASE, KIND_INFANTRY, KIND_TANK};

use super::{Mission, RepeatMode, Sections, TriggerEvent};

use conditions::{BridgeState, DeliveredEntries, is_immediate_entry_set, push_unique};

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

#[derive(Default)]
struct LossPulses {
    destroy_sourced: HashMap<String, Vec<u32>>,
    removed: HashMap<String, Vec<u32>>,
    consumed: HashMap<String, Vec<u32>>,
}

impl LossPulses {
    fn clear(&mut self) {
        self.destroy_sourced.clear();
        self.removed.clear();
        self.consumed.clear();
    }

    fn reached(&self, tag: &str) -> bool {
        self.removed.contains_key(tag) || self.consumed.contains_key(tag)
    }

    fn targets(&self, tag: &str, kind: u32) -> impl Iterator<Item = u32> + '_ {
        let sources = match kind {
            7 => [self.destroy_sourced.get(tag), None],
            29 => [self.removed.get(tag), None],
            48 => [self.removed.get(tag), self.consumed.get(tag)],
            _ => [None, None],
        };
        sources.into_iter().flatten().flatten().copied()
    }
}

/// Rows of the battle stream that a tag missed because one of its own
/// triggers ran at that moment. The rows stay visible to other consumers.
#[derive(Default)]
struct Withheld {
    /// Indices into the campaign events of the current observe window.
    events: Vec<usize>,
    /// Indices into the health changes of the next step.
    health: Vec<usize>,
}

/// Loss notifications stay satisfied on the listener that received them.
/// OnceAll needs the individual targets until any other conditions also hold.
#[derive(Clone, Default)]
struct LossHistory {
    kinds: u64,
    targets: Vec<u32>,
}

#[derive(Clone)]
pub(super) struct TagBind {
    losses: Option<Box<LossHistory>>,
    /// Authored trigger slot of a team instance; absent on map bindings.
    prototype: Option<usize>,
    /// All attached triggers refer to one instance. Team copies get their own head.
    head: usize,
    /// Next listener in this tag's attachment chain.
    pub(super) next: Option<usize>,
    /// Only read on the head. Other ready listeners still run in the same step.
    finished_at: Option<u32>,
    /// A clock or a state in this chain makes the map look at the tag in every
    /// step. Other tags look at their triggers only when an event arrives.
    polled: bool,
    pub(super) tag: String,
    pub(super) repeat: RepeatMode,
}

/// Per-trigger / per-tag world pulses and OnceAll progress.
pub(super) struct WorldEvents {
    /// Trigger index → inherited tag binding (absent = no tag).
    binds: Vec<Option<TagBind>>,
    /// Last attachment per live tag in registration order. Listeners dispatch
    /// from the last attachment back to the shared lifetime owner.
    pub(super) live_tags: Vec<usize>,
    /// Cell key → normalized tag (sparse reverse index).
    cell_to_tag: HashMap<i32, String>,
    /// Event-25 tags → CellTag cells (only tags bound to triggers that list 25).
    line_cells_h: HashMap<String, Vec<i32>>,
    /// Event-26 tags → CellTag cells (only tags bound to triggers that list 26).
    line_cells_v: HashMap<String, Vec<i32>>,
    /// Any line-cross CellTag registered; gates per-tick move-pulse work.
    line_watch: bool,
    team_tags: team_tags::TeamTags,
    /// Unit id → static tag name or per-team pulse key.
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
    /// Event 49 uses the collector id even if the reward kills that unit.
    pub(super) crate_pickers: Vec<u32>,
    losses: LossPulses,
    /// The trigger whose actions run now. Its tag receives no events.
    pub(super) running: Option<usize>,
    withheld: Withheld,
    /// Combat health-band pulses: 0=100% (38), 1=50% (39), 2=25% (40).
    health_combat: [HashMap<String, Vec<u32>>; 3],
    /// Any health-band pulses: 0=100% (41), 1=50% (42), 2=25% (43).
    health_any: [HashMap<String, Vec<u32>>; 3],
    /// Tag → discovered CellTag cells / on-field object units (event 4).
    discovered: HashMap<String, Vec<TargetId>>,
    /// Tag → selected on-field object units (event 33).
    selected: HashMap<String, Vec<u32>>,
    /// The same for the step before.
    selected_before: HashMap<String, Vec<u32>>,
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
        let mut live_tags = Vec::with_capacity(tags.len());
        // Later tags win. A visited link and its entire suffix are already
        // bound, so a cycle or shared chain requires no extra traversal.
        for (tag, info) in tags.iter().rev() {
            if tag.is_empty() {
                continue;
            }
            let Some(&start) = by_id.get(&info.trigger) else {
                continue;
            };
            if binds[start].is_some() {
                continue;
            }
            let mut idx = start;
            let mut previous = None;
            loop {
                binds[idx] = Some(TagBind {
                    prototype: None,
                    head: start,
                    next: previous,
                    finished_at: None,
                    polled: false,
                    losses: None,
                    tag: tag.clone(),
                    repeat: info.repeat,
                });
                let Some(next) = links.get(&idx).and_then(|l| l.attached) else {
                    break;
                };
                if binds[next].is_some() {
                    break;
                }
                previous = Some(idx);
                idx = next;
            }
            live_tags.push(idx);
        }
        live_tags.reverse();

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
            live_tags,
            cell_to_tag,
            line_cells_h,
            line_cells_v,
            line_watch,
            team_tags: team_tags::TeamTags::default(),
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
            crate_pickers: Vec::new(),
            losses: LossPulses::default(),
            running: None,
            withheld: Withheld::default(),
            health_combat: [HashMap::new(), HashMap::new(), HashMap::new()],
            health_any: [HashMap::new(), HashMap::new(), HashMap::new()],
            discovered: HashMap::new(),
            selected: HashMap::new(),
            selected_before: HashMap::new(),
            builds: Vec::new(),
            produces: Vec::new(),
            tile_enters: Vec::new(),
            bridge: BridgeState::default(),
            delivered_entries: DeliveredEntries::default(),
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

    fn count_building(&mut self, id: u32, type_id: &str, house: Option<usize>) {
        let key;
        let type_id = if type_id.as_bytes().iter().any(u8::is_ascii_lowercase) {
            key = normalize(type_id);
            &key
        } else {
            type_id.trim()
        };
        if let Some(&bidx) = self.building_index.get(type_id) {
            self.building_ordinals.insert(id, bidx);
            if let Some(house) = house {
                *self
                    .building_counts
                    .entry(house)
                    .or_default()
                    .entry(bidx)
                    .or_default() += 1;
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
        self.losses.clear();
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
            if unit.kind == KIND_BASE
                && let Some((type_id, _)) = resolve(unit.id)
            {
                self.count_building(unit.id, type_id, owner_by_unit.get(&unit.id).copied());
                if self.building_ordinals.contains_key(&unit.id) {
                    self.next_buildings.insert(unit.id);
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
            self.withheld.events.clear();
            self.withheld.health.clear();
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
                } else if unit.kind == KIND_TANK
                    && let Some(&tidx) = self.vehicle_index.get(&key)
                {
                    self.produces.push(ProducePulse {
                        kind: 20,
                        tidx,
                        house,
                    });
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
                if self.line_watch
                    && !airborne
                    && let Some(cell) = cell_key(x, y)
                {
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

        // Health threshold pulses from real campaign HP drops (not removals).
        health::collect_health_pulses(
            battle.campaign_health_changes(),
            &self.withheld.health,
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
        // Mission fires immediate EnteredBy before evaluating linked 29 / 48.
        for (index, event) in battle.campaign_events().iter().enumerate() {
            if self.withheld.events.binary_search(&index).is_ok() {
                continue;
            }
            match *event {
                CampaignEvent::Controlled {
                    target,
                    controller,
                    controller_house,
                } => {
                    // Mind control is an attack without damage. It also takes
                    // the object from its house.
                    let Some(tag) = self.object_tags.get(&target) else {
                        continue;
                    };
                    let attacker_house = controller_house
                        .map(|slot| slot as usize)
                        .or_else(|| owner_by_unit.get(&controller).copied());
                    self.attacks
                        .entry(tag.clone())
                        .or_default()
                        .push(AttackPulse {
                            unit: target,
                            attacker_house,
                        });
                    let bucket = self.losses.removed.entry(tag.clone()).or_default();
                    push_unique(bucket, target);
                }
                CampaignEvent::Touchdown { id, x, y } => {
                    if self.enter_watch {
                        self.enter_cell(battle, id, x, y, false, owner_by_unit.get(&id).copied());
                    }
                }
                CampaignEvent::Enter { target, actor } => {
                    // No EnteredBy (1/59) bound → skip pulses.
                    if !self.enter_watch {
                        continue;
                    }
                    let Some(tag) = self.object_tags.get(&target) else {
                        continue;
                    };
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
                    let bucket = self.losses.removed.entry(tag.clone()).or_default();
                    push_unique(bucket, id);
                    if attacker != 0 {
                        let sourced = self.losses.destroy_sourced.entry(tag.clone()).or_default();
                        push_unique(sourced, id);
                    }
                }
                CampaignEvent::OwnerChanged { id } | CampaignEvent::Sold { id } => {
                    let Some(tag) = self.object_tags.get(&id) else {
                        continue;
                    };
                    let bucket = self.losses.removed.entry(tag.clone()).or_default();
                    push_unique(bucket, id);
                }
                CampaignEvent::Consumed { id } => {
                    let Some(tag) = self.object_tags.get(&id) else {
                        continue;
                    };
                    let bucket = self.losses.consumed.entry(tag.clone()).or_default();
                    push_unique(bucket, id);
                }
                CampaignEvent::Deleted { .. } => {}
            }
        }

        self.withheld.events.clear();
        self.withheld.health.clear();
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

    /// Called on eligible triggers before evaluating the whole conjunction.
    /// A timer, for example, can still be running when the object is lost.
    pub(super) fn observe_losses(&mut self, idx: usize, events: &[TriggerEvent]) {
        if self.losses.removed.is_empty() && self.losses.consumed.is_empty() {
            return;
        }
        let Some(Some(bind)) = self.binds.get_mut(idx) else {
            return;
        };
        for event in events {
            for id in self.losses.targets(&bind.tag, event.kind) {
                let losses = bind.losses.get_or_insert_with(Default::default);
                losses.kinds |= 1 << event.kind;
                if bind.repeat != RepeatMode::OnceAll {
                    break;
                }
                push_unique(&mut losses.targets, id);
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
            49 => self
                .crate_pickers
                .iter()
                .any(|id| self.object_tags.get(id) == Some(&bind.tag)),
            6 => self.attack_match(&bind.tag, None),
            44 => self.attack_match(&bind.tag, house),
            7 | 29 | 48 => {
                self.losses.targets(&bind.tag, kind).next().is_some()
                    || bind
                        .losses
                        .as_ref()
                        .is_some_and(|losses| losses.kinds & (1 << kind) != 0)
                        && (bind.polled || self.reached(&bind.tag))
            }
            38..=40 => Self::health_match(&self.health_combat, kind - 38, &bind.tag),
            41..=43 => Self::health_match(&self.health_any, kind - 41, &bind.tag),
            31 => self.bridge_match(&bind.tag),
            _ => false,
        }
    }

    /// Whether any notice came to the tag in this step, wanted by its triggers
    /// or not.
    fn reached(&self, tag: &str) -> bool {
        conditions::EVENT_KINDS
            .filter_map(conditions::notice)
            .any(|notice| self.received(notice, tag))
    }

    fn received(&self, notice: conditions::Notice, tag: &str) -> bool {
        use conditions::Notice;
        match notice {
            Notice::Entry => self.enters.contains_key(tag),
            // A visible cell is sampled in every step. Only an object is new.
            Notice::Discovery => self
                .discovered
                .get(tag)
                .is_some_and(|found| found.iter().any(|t| matches!(t, TargetId::Unit(_)))),
            Notice::Attack => self.attacks.contains_key(tag),
            Notice::Loss => self.losses.reached(tag),
            Notice::Crossing => self.line_match_h(tag, None) || self.line_match_v(tag, None),
            Notice::Collapse => self.bridge_match(tag),
            // The selection is sampled in every step as well.
            Notice::Selection => self.selected.get(tag).is_some_and(|ids| {
                let before = self.selected_before.get(tag);
                ids.iter()
                    .any(|id| !before.is_some_and(|before| before.contains(id)))
            }),
            Notice::Arrival => self.object_tags.iter().any(|(id, own)| {
                own == tag
                    && self
                        .next_pos
                        .get(id)
                        .zip(self.prev_pos.get(id))
                        .is_some_and(|(from, to)| from != to)
            }),
            Notice::Health => (0..3).any(|band| Self::health_match(&self.health_any, band, tag)),
            Notice::Crate => self
                .crate_pickers
                .iter()
                .any(|id| self.object_tags.get(id).is_some_and(|own| own == tag)),
            Notice::Unreported => false,
        }
    }

    pub(super) fn consume(&mut self, idx: usize, events: &[TriggerEvent]) -> bool {
        let Some(bind) = self.bind(idx) else {
            return true;
        };
        if bind.repeat != RepeatMode::OnceAll || !self.once_all.contains_key(&idx) {
            return true;
        }
        let tag = bind.tag.clone();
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
                            if let TargetId::Unit(uid) = p.target
                                && self.entry_was_delivered(idx, uid)
                            {
                                continue;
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
                7 | 29 | 48 if bind.losses.is_none() => {
                    debit.extend(self.losses.targets(&tag, ev.kind).map(TargetId::Unit));
                }
                4 => {
                    if let Some(targets) = self.discovered.get(&tag) {
                        debit.extend(targets.iter().copied());
                    }
                }
                49 => {
                    for &id in &self.crate_pickers {
                        if self.object_tags.get(&id) == Some(&tag) {
                            debit.push(TargetId::Unit(id));
                        }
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
        if let Some(losses) = self.binds[idx]
            .as_mut()
            .and_then(|bind| bind.losses.as_mut())
        {
            debit.extend(losses.targets.drain(..).map(TargetId::Unit));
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

    pub(super) fn finish_tag(&mut self, idx: usize, tick: u32) {
        if let Some(head) = self.bind(idx).map(|b| b.head)
            && let Some(bind) = &mut self.binds[head]
        {
            bind.finished_at = Some(tick);
        }
    }

    pub(super) fn retired(&self, idx: usize) -> bool {
        self.bind(idx)
            .and_then(|b| self.bind(b.head))
            .is_none_or(|b| b.finished_at.is_some())
    }

    pub(super) fn tag_expired(&self, idx: usize, tick: u32) -> bool {
        self.bind(idx)
            .and_then(|b| self.bind(b.head))
            .and_then(|head| head.finished_at)
            .is_some_and(|at| at < tick)
    }

    pub(super) fn clear(&mut self) {
        self.enters.clear();
        if self.line_watch {
            self.move_by_y.clear();
            self.move_by_x.clear();
        }
        self.attacks.clear();
        self.losses.clear();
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
        mem::swap(&mut self.selected, &mut self.selected_before);
        self.selected.clear();
        self.builds.clear();
        self.produces.clear();
        if self.near_watch {
            self.tile_enters.clear();
        }
        self.bridge.clear_pulses();
        self.delivered_entries.clear();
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
        let source = bind.prototype.and_then(|i| self.bind(i)).unwrap_or(bind);
        tag_eq_normalized(tag, &source.tag)
    }

    /// True when the trigger's event set is EnterObject-only (immediate capture path).
    pub(super) fn immediate_entry_events(events: &[TriggerEvent]) -> bool {
        is_immediate_entry_set(events)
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
            if let Some(pulses) = self.move_by_y.get(&cy)
                && pulses.iter().any(|p| house_ok(house, p.house))
            {
                return true;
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
            if let Some(pulses) = self.move_by_x.get(&cx)
                && pulses.iter().any(|p| house_ok(house, p.house))
            {
                return true;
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
    /// A tag receives no events while one of its own triggers runs. `events`
    /// and `health` are the lengths of the two streams before the action.
    /// Objects with another tag still report what the same action does to them.
    /// A sale only starts here. Its end is always a later event.
    pub(crate) fn withhold_from_running_tag(
        &mut self,
        battle: &Battle,
        events: usize,
        health: usize,
    ) {
        let world = &mut self.world;
        let Some(bind) = world.running.and_then(|idx| world.binds[idx].as_ref()) else {
            return;
        };
        let own = |id: u32| world.object_tags.get(&id) == Some(&bind.tag);
        world.withheld.events.extend(
            (events..)
                .zip(&battle.campaign_events()[events..])
                .filter(|(_, event)| !matches!(event, CampaignEvent::Sold { .. }))
                .filter(|(_, event)| event.subject().is_some_and(own))
                .map(|(index, _)| index),
        );
        world.withheld.health.extend(
            (health..)
                .zip(&battle.pending_health_changes()[health..])
                .filter(|(_, row)| own(row.0))
                .map(|(index, _)| index),
        );
    }

    /// Refresh level conditions without advancing entry, build, loss or
    /// movement histories a second time within the same simulation step.
    pub(crate) fn refresh_roster<'a>(
        &mut self,
        battle: &Battle,
        registered: &HashSet<u32>,
        rules: Option<&crate::rules::Rules>,
        resolve: impl Fn(u32) -> Option<&'a str>,
    ) {
        let live = || {
            battle
                .units()
                .iter()
                .chain(battle.passengers().map(|(_, u)| u))
                .filter(|u| u.hp > 0)
        };
        self.observe_population_iter(
            live().filter(|u| {
                battle.sortie_home(u.id).is_none()
                    && (registered.contains(&u.id) || !battle.is_controlled(u.id))
            }),
            battle.credits(),
            &resolve,
        );
        self.refresh_stock(live(), &resolve);
        self.observe_types(rules, live().filter_map(|u| resolve(u.id)));
        self.count_retiring_infantry(battle, rules);
        self.world.building_counts.clear();
        self.world.building_ordinals.clear();
        for u in battle.units() {
            if u.kind == KIND_BASE
                && u.hp > 0
                && let Some(name) = resolve(u.id)
            {
                self.world
                    .count_building(u.id, name, self.owner_by_unit.get(&u.id).copied());
            }
        }
    }

    pub(crate) fn bind_campaign_profile(&mut self, module: &rera21_profiles::classic::ClassicRts) {
        self.recruits
            .set_require_both_defense_teams(module.require_both_defense_teams);
        self.world.extended_cell_entry = module.extended_cell_entry;
        self.recruits.exclude_engaged = module.exclude_engaged_recruits;
    }

    /// Diff real field bridge pieces for event 31.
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
    pub(super) fn deliver_immediate_entries(
        &mut self,
        tick: u32,
        apply: &mut impl FnMut(&mut Self, &mut Vec<super::Arrival>),
    ) -> Vec<super::Arrival> {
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
            self.fire_trigger(idx, tick, &mut arrivals, apply);
        }
        arrivals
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
mod tests;
