//! Real tech-tree construction / production for one battle session.
//! Wired as `battle::factory` by the integrator; calls sim placement/economy APIs directly.

mod billing;
pub(super) mod catalog;
mod exit;
mod naval;
mod pricing;
mod queues;

pub(super) use pricing::PriceBook;

use rera21_sim::map::terrain::{SpeedClass, WallPass};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};

use self::billing::Billing;
pub(super) use self::catalog::veteran_bit_for_factory_kind;
use self::catalog::{
    DEFAULT_MAX_TECH, PadBook, PrimaryState, RallyBook, admits_build_limit, air_slot_capacity,
    default_rally_for, find_air_pad, has_factory_for, is_aircraft_factory, is_aircraft_product,
    is_pad_aircraft, limit_needs_roster_tally, meets_prerequisites_with_proc, producer_slot,
    rebuild_cards, veteran_covers,
};
use self::exit::{WarExit, spawn_via_war_factory};
use self::naval::{
    MOBILITY_WATER, adjacent_to_own, find_factory_anchor, is_shipyard, is_war_factory,
    needs_shipyard,
};

pub(super) use self::exit::register_starting_aprons;
use self::queues::{
    QUEUE_COUNT, TabQueue, for_each_job, hud_tab, job_to_current, project_current,
    queue_capacity as fifo_capacity,
};
use rera21_sim::battle::{ExitRefusal, HomeBase, Trainee};

use super::abilities::SessionAbilities;
use super::{Battle, Rules, Techno, Unit, UnitMeta, configure_techno};

#[cfg(test)]
use crate::rules::within_build_reach as rects_within;

const SIDE_PLAYER: u8 = 0;
const SIDE_NEUTRAL: u8 = 3;
const KIND_INFANTRY: u8 = 0;
const KIND_VEHICLE: u8 = 1;
const KIND_BUILDING: u8 = 2;

pub(super) const TAB_STRUCTURES: u8 = 0;
pub(super) const TAB_DEFENSES: u8 = 1;
pub(super) const TAB_INFANTRY: u8 = 2;
pub(super) const TAB_VEHICLES: u8 = 3;
pub(super) const TAB_AIRCRAFT: u8 = 4;

pub(super) const FACTORY_BUILDING: &str = "BuildingType";
pub(super) const FACTORY_INFANTRY: &str = "InfantryType";
pub(super) const FACTORY_UNIT: &str = "UnitType";

fn is_false(value: &bool) -> bool {
    !*value
}

/// Sidebar production card (snapshot `catalog[]` entry).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub type_id: String,
    pub kind: u8,
    pub tab: u8,
    pub cost: u32,
    pub ticks: u32,
    pub w: i32,
    pub h: i32,
    /// Technology and producers permit this item even if the queue is busy.
    pub unlocked: bool,
    pub enabled: bool,
    /// Water-bound buildings expose placement adjacency for the UI.
    #[serde(default, skip_serializing_if = "is_false")]
    pub water_bound: bool,
    /// Placement adjacency cells; omitted when land default `1`.
    #[serde(default, skip_serializing_if = "is_default_land_adjacent")]
    pub adjacent: i32,
}

fn is_default_land_adjacent(value: &i32) -> bool {
    *value == 1
}

/// In-progress or ready production (snapshot `current`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Current {
    pub type_id: String,
    pub remaining: u32,
    pub total: u32,
    pub ready: bool,
    pub w: i32,
    pub h: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub water_bound: bool,
    #[serde(default, skip_serializing_if = "is_default_land_adjacent")]
    pub adjacent: i32,
}

/// One non-empty production tab for snapshot `queues`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QueueView {
    pub tab: u8,
    pub head: Current,
    pub paused: bool,
    pub items: Vec<String>,
}

/// Power bar totals (snapshot `power`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Power {
    pub output: i32,
    pub drain: i32,
}

#[derive(Clone)]
pub(super) struct Job {
    type_id: String,
    kind: u8,
    cost: u32,
    remaining: u32,
    total: u32,
    ready: bool,
    w: i32,
    h: i32,
    water_bound: bool,
    adjacent: i32,
    /// Progressive charge state when `Rules.build_rate` is present; unused on compat path.
    billing: Billing,
}

/// Faction-scoped build/produce state with independent production FIFOs.
/// HUD tabs: structures / defenses / infantry / vehicles / aircraft; land+naval share vehicles.
pub(super) struct Factory {
    faction: u8,
    catalog: Vec<Card>,
    /// Production FIFOs: structures, defenses, infantry, land, naval, aircraft.
    tabs: [TabQueue; QUEUE_COUNT],
    /// Parallel to `catalog`: production queue index (not HUD tab).
    prod_queue: Vec<u8>,
    power: Power,
    /// Sorted owned ready building type ids; rebuilt only when `owned_idx` changes.
    owned_sig: Vec<String>,
    prices: PriceBook,
    /// Stable `Techno.index` signature for ready own buildings (deduped).
    owned_idx: Vec<u16>,
    /// Reused each scan; compared to `owned_idx` before any String rebuild.
    owned_idx_scratch: Vec<u16>,
    /// Living player vehicle matches `Rules.proc_alternate` (PROC only; not a building unlock).
    proc_alt: bool,
    /// Own producer counts from the last world scan (includes buildup; affects T).
    producers: ProducerCounts,
    /// Stall flag for half-speed construction under low power (shared across queues).
    low_power_skip: bool,
    /// Prereq / factory gates aligned with `catalog` indices (no hot-path String keys).
    gate_ok: Vec<bool>,
    catalog_revision: u64,
    /// BuildLimit gates aligned with `catalog` indices.
    limit_ok: Vec<bool>,
    /// Parallel to `catalog`: last-seen BuildLimit (`i32::MAX` = unlimited).
    limit_caps: Vec<i32>,
    /// Reused watch list of techno indices that need owned+queued BuildLimit tallies.
    limit_watch: Vec<u16>,
    /// Reused owned counts keyed by `Techno.index` (filled once per world recompute).
    limit_owned: HashMap<u16, u32>,
    /// Reused queued counts keyed by `Techno.index` (filled on recompute / enqueue).
    limit_queued: HashMap<u16, u32>,
    /// Parallel to `catalog`: techno index when the card needs roster tally.
    limit_techno: Vec<Option<u16>>,
    /// Cached `Rules.queue_capacity` for infantry/vehicle queues (default 30).
    queue_capacity: usize,
    /// Free helipad docks (docks − pad aircraft); caps the aircraft FIFO.
    air_slots: usize,
    /// Primary producer id + counts per factory class.
    primary: PrimaryState,
    /// Per-producer rally cells (capture / loss pruned on refresh).
    rallies: RallyBook,
    /// Sorted living player factory building ids (for rally retain).
    live_factories: Vec<u32>,
    /// Refunds from factory-loss purge deferred until a `&mut Battle` call.
    pending_refund: i64,
    /// True when `Rules.build_rate` is Some — progressive charge, no upfront spend.
    progressive: bool,
    /// Sparse building ids awaiting one-shot FreeUnit on BuildUp→Ready.
    pending_free: Vec<u32>,
    /// Stolen-tech bitset ([`crate::rules::STOLEN_*`]).
    stolen: u8,
    /// Optional country id for RequiredHouses / ForbiddenHouses.
    country: Option<String>,
    /// Session tech cap (MP dialog TechLevel); default [`DEFAULT_MAX_TECH`].
    max_tech: i32,
    /// Lifetime build counts for negative BuildLimit (type id → count).
    lifetime_built: HashMap<String, u32>,
    /// Helipad dock reservations / occupations for AirportBound delivery.
    pads: PadBook,
    /// Spy-unlocked veteran factory bits ([`catalog::VET_INFANTRY`] / [`catalog::VET_UNIT`]).
    veteran_types: u8,
    /// Remaining house power-blackout frames (spy on a positive-Power plant).
    blackout_left: u32,
    /// GetPowerOutput delta (ExtraPower buildings) folded after the HP-scaled scan.
    extra_output: i32,
    /// Stolen-tech bit changed since last catalog rebuild.
    stolen_dirty: bool,
    /// Per-yard animation clocks are independent of other factories and of ship lifetime.
    launch_ticks: HashMap<u32, u32>,
    pub(super) doorway_births: Vec<(u32, i32, i32)>,
    /// Skirmish ally-build: place beside eligible allied buildings.
    ally_build: bool,
}

impl Default for Factory {
    fn default() -> Self {
        Self {
            faction: 0,
            catalog: Vec::new(),
            tabs: Default::default(),
            prod_queue: Vec::new(),
            power: Power::default(),
            owned_sig: Vec::new(),
            prices: PriceBook::default(),
            owned_idx: Vec::new(),
            owned_idx_scratch: Vec::new(),
            proc_alt: false,
            producers: ProducerCounts::default(),
            low_power_skip: false,
            gate_ok: Vec::new(),
            catalog_revision: 0,
            limit_ok: Vec::new(),
            limit_caps: Vec::new(),
            limit_watch: Vec::new(),
            limit_owned: HashMap::new(),
            limit_queued: HashMap::new(),
            limit_techno: Vec::new(),
            queue_capacity: 30,
            air_slots: 0,
            primary: PrimaryState::default(),
            rallies: RallyBook::default(),
            live_factories: Vec::new(),
            pending_refund: 0,
            progressive: false,
            pending_free: Vec::new(),
            stolen: 0,
            country: None,
            max_tech: DEFAULT_MAX_TECH,
            lifetime_built: HashMap::new(),
            pads: PadBook::default(),
            veteran_types: 0,
            blackout_left: 0,
            extra_output: 0,
            stolen_dirty: false,
            launch_ticks: HashMap::new(),
            doorway_births: Vec::new(),
            ally_build: false,
        }
    }
}

impl Factory {
    pub(super) fn stamp_production(&self, state: &mut rera21_sim::battle::SyncStamp) {
        for queue in &self.tabs {
            state.word(u32::from(queue.paused));
            state.word(queue.items.len() as u32);
            for job in &queue.items {
                state.word(job.type_id.len() as u32);
                for byte in job.type_id.bytes() {
                    state.word(u32::from(byte));
                }
                state.word(job.cost);
                state.word(job.total);
                state.word(job.remaining);
                state.word(u32::from(job.ready));
                job.billing.stamp(state);
            }
        }
    }

    pub(super) fn new(faction: u8) -> Self {
        Self {
            faction: faction.min(2),
            ..Self::default()
        }
    }

    /// Record a stolen-tech side (Allied / Soviet / Third). Idempotent.
    /// Marks the catalog dirty so the next refresh admits newly unlocked types.
    pub(super) fn add_stolen_tech(&mut self, side: u8) {
        let before = self.stolen;
        match side {
            0 => self.stolen |= crate::rules::STOLEN_ALLIED,
            1 => self.stolen |= crate::rules::STOLEN_SOVIET,
            4 | 2 => self.stolen |= crate::rules::STOLEN_THIRD,
            _ => {}
        }
        if self.stolen != before {
            self.stolen_dirty = true;
        }
    }

    /// Spy infiltrate of InfantryType / UnitType factory → veteran production unlock.
    /// `factory_kind`: 1 infantry, 2 vehicle (baseline AgentTrait).
    pub(super) fn add_veteran_type(&mut self, factory_kind: u8) {
        if let Some(bit) = veteran_bit_for_factory_kind(factory_kind) {
            self.veteran_types |= bit;
        }
    }

    /// True when spy veteran unlock covers this product class.
    pub(super) fn has_veteran_type(&self, factory_kind: u8) -> bool {
        veteran_bit_for_factory_kind(factory_kind).is_some_and(|bit| self.veteran_types & bit != 0)
    }

    /// Bind the player country id for RequiredHouses / ForbiddenHouses.
    pub(super) fn set_country(&mut self, country: Option<&str>) {
        self.country = country
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
    }

    /// Session TechLevel cap for catalog membership.
    pub(super) fn set_max_tech(&mut self, level: i32) {
        self.max_tech = level;
    }

    /// Fold bio-reactor ExtraPower×passengers into the next power scan (may be 0).
    pub(super) fn set_extra_output(&mut self, bonus: i32) {
        self.extra_output = bonus;
    }

    /// Enable / disable placing beside eligible allied buildings.
    pub(super) fn set_ally_build(&mut self, enabled: bool) {
        self.ally_build = enabled;
    }

    /// Whether ally-build placement anchors are enabled.
    pub(super) fn ally_build(&self) -> bool {
        self.ally_build
    }

    /// A power outage begins on the triggering tick, including post-production casts.
    pub(super) fn apply_power_blackout(&mut self, frames: u32) {
        if frames > self.blackout_left {
            self.blackout_left = frames;
        }
    }

    pub(super) fn blackout_frames(&self) -> u32 {
        self.blackout_left
    }

    /// Stolen-tech bitset snapshot (tests / HUD).
    pub(super) fn stolen_tech(&self) -> u8 {
        self.stolen
    }

    /// Veteran factory bitset snapshot (tests / HUD).
    pub(super) fn veteran_types(&self) -> u8 {
        self.veteran_types
    }

    pub(super) fn producer_class(&self, id: u32, techno: &Techno) -> Option<usize> {
        self.live_factories.binary_search(&id).ok()?;
        producer_slot(techno)
    }

    pub(super) fn primary_yard(&self) -> Option<u32> {
        self.primary_factory(catalog::P_BUILDING)
    }

    pub(super) fn refresh_morph(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        self.refresh(battle, rules, meta);
        self.flush_refund(battle);
    }

    /// Crown a living producer as primary for factory class `slot` (Building/Infantry/War/Ship/Air).
    pub(super) fn set_primary_factory(&mut self, slot: usize, producer: u32) -> bool {
        if slot >= catalog::PRIMARY_SLOTS {
            return false;
        }
        if self.live_factories.binary_search(&producer).is_err() {
            return false;
        }
        self.primary.set_crown(slot, Some(producer));
        true
    }

    pub(super) fn view(&self) -> (Vec<Card>, Option<Current>, Power) {
        let current = project_current(&self.tabs).map(|(_, job)| job_to_current(job));
        (self.catalog.clone(), current, self.power.clone())
    }

    pub(super) fn queues(&self) -> Vec<QueueView> {
        let mut out = Vec::new();
        // Land before naval before aircraft; land+naval share HUD vehicles tab.
        for (qi, queue) in self.tabs.iter().enumerate() {
            let Some(head) = queue.head() else {
                continue;
            };
            out.push(QueueView {
                tab: hud_tab(qi),
                head: job_to_current(head),
                paused: queue.paused,
                items: queue.items.iter().map(|j| j.type_id.clone()).collect(),
            });
        }
        out
    }

    /// True when grid power covers drain (`output >= drain`).
    /// Spy / DrainPower blackout zeroes `power.output` in [`Self::finalize_power`],
    /// so production sees low-power cadence while `blackout_left` is live.
    pub(super) fn power_balance(&self) -> i32 {
        self.power.output.saturating_sub(self.power.drain)
    }

    pub(super) fn control_powered(&self) -> bool {
        self.power.output >= self.power.drain
    }

    /// Primary producer id for a factory class slot (Building/Infantry/War/Ship/Air).
    pub(super) fn primary_factory(&self, slot: usize) -> Option<u32> {
        self.primary.get(slot)
    }

    pub(super) fn is_primary(&self, producer: u32, techno: &Techno) -> bool {
        producer_slot(techno).is_some_and(|slot| self.primary_factory(slot) == Some(producer))
    }

    /// Set rally cell for a living player factory building.
    pub(super) fn set_rally(&mut self, producer: u32, x: i32, y: i32) -> bool {
        if self.live_factories.binary_search(&producer).is_err() {
            return false;
        }
        self.rallies.set(producer, (x, y), true);
        true
    }

    pub(super) fn reset_rally(&mut self, producer: u32, x: i32, y: i32) {
        if self.live_factories.binary_search(&producer).is_ok() {
            self.rallies.set(producer, (x, y), false);
        }
    }

    pub(super) fn record_launch(&mut self, producer: u32, tick: u32) {
        self.launch_ticks.insert(producer, tick.saturating_add(1));
    }

    pub(super) fn shipyard_delivery_elapsed(&self, producer: u32, tick: u32) -> Option<u32> {
        tick.checked_sub(*self.launch_ticks.get(&producer)?)
    }

    pub(super) fn assigned_rally(&self, producer: u32) -> Option<(i32, i32)> {
        self.rallies.assigned(producer)
    }

    pub(super) fn rally_of(&self, producer: u32) -> Option<(i32, i32)> {
        self.rallies.get(producer)
    }

    pub(super) fn refresh(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        self.queue_capacity = rules.queue_capacity;
        self.progressive = rules.build_rate.is_some();
        // Pad takeoff / return before capacity scan so air FIFO tracks free docks.
        self.sync_pads(b, rules, meta);
        let scan = self.scan_world(b, rules, meta);
        let owned_changed = scan.owned_changed;
        let proc_changed = scan.proc_alt != self.proc_alt;
        let producers_changed = scan.producers != self.producers;
        let next_power = self.finalize_power(scan.power, b.grid_drained(SIDE_PLAYER));
        let power_changed = next_power != self.power;
        let air_changed = scan.air_slots != self.air_slots;
        let primary_changed = scan.primary.primary != self.primary.primary
            || scan.primary.counts != self.primary.counts;
        self.power = next_power;
        self.producers = scan.producers;
        self.proc_alt = scan.proc_alt;
        self.air_slots = scan.air_slots;
        let crowns = self.primary.crown;
        self.primary = scan.primary;
        self.primary.crown = crowns;
        self.live_factories.clear();
        self.live_factories.extend_from_slice(&scan.live_factories);
        self.primary.retain_live(&self.live_factories);
        self.rallies.retain_live(&self.live_factories);
        self.launch_ticks
            .retain(|id, _| live_unit(b, *id).is_some());
        self.pads.retain_live_pads(&self.live_factories);
        self.ensure_default_rallies(b, rules, meta);
        let stolen_changed = self.stolen_dirty;
        if owned_changed || proc_changed || self.catalog.is_empty() || stolen_changed {
            if owned_changed || self.catalog.is_empty() || stolen_changed {
                // Rebuild already charges with the just-scanned producers / power.
                // Stolen-tech unlocks change catalog membership (RequiresStolen*).
                self.rebuild_catalog(rules);
                self.stolen_dirty = false;
            } else if self.progressive && (producers_changed || power_changed) {
                // PROC/gates path without owned-type rebuild must still apply new speed.
                self.sync_catalog_ticks(rules);
            }
            self.recompute_gates(rules);
            self.pending_refund = self
                .pending_refund
                .saturating_add(self.purge_orphaned(rules));
        } else if self.progressive && (producers_changed || power_changed) {
            // Same owned types can still change producer counts (dual yards / buildup) or power.
            self.sync_catalog_ticks(rules);
        } else if air_changed || primary_changed {
            // Pad loss / capture changes aircraft FIFO capacity and exit priority only.
        }
        self.recompute_limits(b, rules, meta);
        self.apply_enabled(b);
    }

    /// Force catalog / gate / orphan purge after a session TechLevel mutation.
    /// Runs even when owned buildings are unchanged (ordinary `refresh` would skip).
    pub(super) fn refresh_after_tech_change(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        self.queue_capacity = rules.queue_capacity;
        self.progressive = rules.build_rate.is_some();
        self.sync_pads(b, rules, meta);
        let scan = self.scan_world(b, rules, meta);
        self.power = self.finalize_power(scan.power, b.grid_drained(SIDE_PLAYER));
        self.producers = scan.producers;
        self.proc_alt = scan.proc_alt;
        self.air_slots = scan.air_slots;
        let crowns = self.primary.crown;
        self.primary = scan.primary;
        self.primary.crown = crowns;
        self.live_factories.clear();
        self.live_factories.extend_from_slice(&scan.live_factories);
        self.primary.retain_live(&self.live_factories);
        self.rallies.retain_live(&self.live_factories);
        self.launch_ticks
            .retain(|id, _| live_unit(b, *id).is_some());
        self.pads.retain_live_pads(&self.live_factories);
        self.ensure_default_rallies(b, rules, meta);
        self.rebuild_catalog(rules);
        self.stolen_dirty = false;
        self.recompute_gates(rules);
        self.pending_refund = self
            .pending_refund
            .saturating_add(self.purge_orphaned(rules));
        self.recompute_limits(b, rules, meta);
        self.apply_enabled(b);
    }

    pub(super) fn build(&mut self, b: &mut Battle, type_id: &str) -> Result<(), &'static str> {
        self.flush_refund(b);
        let (card, qi) = {
            let idx = self
                .catalog
                .iter()
                .position(|c| eq_id(&c.type_id, type_id))
                .ok_or("invalid_type")?;
            let qi = self
                .prod_queue
                .get(idx)
                .copied()
                .map(|q| q as usize)
                .filter(|q| *q < QUEUE_COUNT)
                .ok_or("invalid_type")?;
            (self.catalog[idx].clone(), qi)
        };
        // Paused head of the same type: resume without charging (even if full / poor).
        if self.tabs[qi].paused {
            if let Some(head) = self.tabs[qi].head_mut() {
                if eq_id(&head.type_id, type_id) {
                    head.billing.restart_timer();
                    self.tabs[qi].paused = false;
                    self.apply_enabled(b);
                    return Ok(());
                }
            }
        }
        let cap = fifo_capacity(qi, self.queue_capacity, self.air_slots);
        if self.tabs[qi].len() >= cap {
            return Err("busy");
        }
        if !card.enabled {
            return Err("disabled");
        }
        if !self.progressive {
            // TODO(compat): bare rules without BuildSpeed keep full upfront charge;
            // replace when progressive build_rate is always present for material rules.
            if !b.spend(card.cost) {
                return Err("no_credits");
            }
        }
        self.tabs[qi].items.push_back(Job {
            type_id: card.type_id,
            kind: card.kind,
            cost: card.cost,
            remaining: card.ticks,
            total: card.ticks,
            ready: false,
            w: card.w,
            h: card.h,
            water_bound: card.water_bound,
            adjacent: card.adjacent,
            billing: Billing::default(),
        });
        // Queue changed: retally BuildLimit from cached caps (no full unit rescan).
        self.retally_limits_from_queues();
        self.apply_enabled(b);
        Ok(())
    }

    pub(super) fn pause_build(&mut self, type_id: &str) -> Result<(), &'static str> {
        let qi = self.queue_of_type(type_id).ok_or("invalid_type")?;
        let queue = &mut self.tabs[qi];
        let head = queue.head().ok_or("empty_queue")?;
        if !eq_id(&head.type_id, type_id) {
            return Err("empty_queue");
        }
        if head.ready {
            return Err("not_ready");
        }
        queue.paused = true;
        Ok(())
    }

    pub(super) fn cancel(&mut self, b: &mut Battle) -> Result<(), &'static str> {
        self.flush_refund(b);
        let qi = project_current(&self.tabs)
            .map(|(t, _)| t as usize)
            .ok_or("empty_queue")?;
        let job = self.tabs[qi].items.pop_front().ok_or("empty_queue")?;
        Self::settle(b, self.refund_for(&job, true));
        self.tabs[qi].paused = false;
        if self.tabs.iter().all(|q| q.is_empty()) {
            self.low_power_skip = false;
        }
        self.retally_limits_from_queues();
        self.apply_enabled(b);
        Ok(())
    }

    pub(super) fn cancel_type(
        &mut self,
        b: &mut Battle,
        type_id: &str,
    ) -> Result<(), &'static str> {
        self.flush_refund(b);
        let qi = self.queue_of_type(type_id).ok_or("invalid_type")?;
        let (job, was_head) = {
            let queue = &mut self.tabs[qi];
            // The active job is stored at the front, ahead of waiting copies.
            let idx = queue
                .items
                .iter()
                .skip(1)
                .position(|j| eq_id(&j.type_id, type_id))
                .map(|i| i + 1)
                .or_else(|| {
                    queue
                        .head()
                        .filter(|j| eq_id(&j.type_id, type_id))
                        .map(|_| 0)
                })
                .ok_or("empty_queue")?;
            let was_head = idx == 0;
            let job = queue.items.remove(idx).ok_or("empty_queue")?;
            (job, was_head)
        };
        Self::settle(b, self.refund_for(&job, was_head));
        if was_head {
            self.tabs[qi].paused = false;
        }
        if self.tabs.iter().all(|q| q.is_empty()) {
            self.low_power_skip = false;
        }
        self.retally_limits_from_queues();
        self.apply_enabled(b);
        Ok(())
    }

    pub(super) fn cancel_type_all(
        &mut self,
        b: &mut Battle,
        type_id: &str,
    ) -> Result<(), &'static str> {
        self.flush_refund(b);
        let qi = self.queue_of_type(type_id).ok_or("invalid_type")?;
        let head_refund = self.tabs[qi].head().map_or(0, |j| self.refund_for(j, true));
        let queue = &mut self.tabs[qi];
        let was_head = queue.head().is_some_and(|j| eq_id(&j.type_id, type_id));
        let before = queue.items.len();
        let progressive = self.progressive;
        let mut total_refund = if progressive && was_head {
            head_refund
        } else {
            0
        };
        queue.items.retain(|job| {
            if !eq_id(&job.type_id, type_id) {
                return true;
            }
            if !progressive {
                total_refund = total_refund.saturating_add(i64::from(job.cost));
            }
            false
        });
        if before == queue.items.len() {
            return Err("empty_queue");
        }
        if was_head {
            queue.paused = false;
        }
        Self::settle(b, total_refund);
        if self.tabs.iter().all(|q| q.is_empty()) {
            self.low_power_skip = false;
        }
        self.retally_limits_from_queues();
        self.apply_enabled(b);
        Ok(())
    }

    /// Test-only wrapper; production uses [`Self::tick_with_side_income`].
    #[cfg(test)]
    pub(super) fn tick(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        self.tick_with_side_income(b, rules, meta, next_id, None);
    }

    /// Session economy path: FreeUnit blocked refunds can land in `income[owner_side]`.
    pub(super) fn tick_with_side_income(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        credit: Option<FreeCredit<'_>>,
    ) {
        // Idle frames still need power / ownership / credit gates (destroy, income, base).
        // Catalog rebuilds on owned_sig change; progressive T syncs on producer/power change.
        self.refresh(b, rules, meta);
        self.flush_refund(b);
        // FreeUnit: consume sparse ready buildings after battle.tick advanced buildup.
        let mut credit = credit.unwrap_or(FreeCredit::Player(self.country.as_deref()));
        sweep_pending_free(&mut self.pending_free, b, rules, meta, next_id, &mut credit);
        let any_active = self
            .tabs
            .iter()
            .any(|q| q.head().map(|j| !j.ready && !q.paused).unwrap_or(false));
        if !any_active {
            return;
        }
        if self.progressive {
            // Low power is folded into cached catalog T; do not skip alternate ticks.
            // Land (Q_LAND) charges before naval (Q_NAVAL) on the shared balance.
            for qi in 0..QUEUE_COUNT {
                self.advance_tab_billed(b, rules, meta, next_id, qi);
            }
            return;
        }
        // TODO(compat): bare rules without BuildSpeed keep alternate-tick low-power stall.
        let powered = self.control_powered();
        let advance = if !powered {
            self.low_power_skip = !self.low_power_skip;
            !self.low_power_skip
        } else {
            self.low_power_skip = false;
            true
        };
        if !advance {
            return;
        }
        for qi in 0..QUEUE_COUNT {
            self.advance_tab(b, rules, meta, next_id, qi);
        }
    }

    /// Borrow the same job used by place / place_type. No HUD queue projection.
    pub(super) fn ready_building(&self, type_id: Option<&str>) -> Option<(&str, i32, i32)> {
        let head = match type_id {
            Some(tid) => {
                let job = self.tabs[self.queue_of_type(tid)?].head()?;
                if !eq_id(&job.type_id, tid) {
                    return None;
                }
                job
            }
            None => project_current(&self.tabs)?.1,
        };
        (head.kind == KIND_BUILDING && head.ready).then_some((&head.type_id, head.w, head.h))
    }

    pub(super) fn place(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        x: i32,
        y: i32,
    ) -> Result<(), &'static str> {
        self.flush_refund(b);
        let (qi, job) = {
            let (qi, job) = project_current(&self.tabs).ok_or("empty_queue")?;
            if job.kind != KIND_BUILDING || !job.ready {
                return Err("not_ready");
            }
            (qi as usize, job.clone())
        };
        let placed = commit_place(
            b,
            rules,
            meta,
            next_id,
            (x, y),
            &job,
            self.ally_build,
            self.veteran_types,
        )?;
        if let Some(id) = placed {
            self.note_free_unit(b, rules, meta, next_id, id);
        }
        let _ = self.tabs[qi].items.pop_front();
        self.tabs[qi].paused = false;
        if self.tabs.iter().all(|q| q.is_empty()) {
            self.low_power_skip = false;
        }
        self.refresh(b, rules, meta);
        self.flush_refund(b);
        Ok(())
    }

    pub(super) fn place_type(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        cell: (i32, i32),
        type_id: &str,
    ) -> Result<(), &'static str> {
        self.flush_refund(b);
        let qi = self.queue_of_type(type_id).ok_or("invalid_type")?;
        let job = {
            let head = self.tabs[qi].head().ok_or("empty_queue")?;
            if !eq_id(&head.type_id, type_id) {
                return Err("empty_queue");
            }
            if head.kind != KIND_BUILDING || !head.ready {
                return Err("not_ready");
            }
            head.clone()
        };
        let placed = commit_place(
            b,
            rules,
            meta,
            next_id,
            cell,
            &job,
            self.ally_build,
            self.veteran_types,
        )?;
        if let Some(id) = placed {
            self.note_free_unit(b, rules, meta, next_id, id);
        }
        *self.lifetime_built.entry(job.type_id.clone()).or_insert(0) += 1;
        let _ = self.tabs[qi].items.pop_front();
        self.tabs[qi].paused = false;
        if self.tabs.iter().all(|q| q.is_empty()) {
            self.low_power_skip = false;
        }
        self.refresh(b, rules, meta);
        self.flush_refund(b);
        Ok(())
    }

    pub(super) fn crew_prices(&self) -> PriceBook {
        self.prices
    }

    pub(super) fn structure_refund(&self, rules: &Rules, techno: &Techno) -> u32 {
        self.prices.structure_refund(rules, techno)
    }

    pub(super) fn sell(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        id: u32,
    ) -> Result<(), &'static str> {
        self.flush_refund(b);
        let unit = b
            .units()
            .iter()
            .find(|u| u.id == id)
            .copied()
            .ok_or("invalid_target")?;
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BUILDING {
            return Err("invalid_target");
        }
        let type_id = meta
            .get(&id)
            .and_then(|m| m.type_id.clone())
            .ok_or("invalid_target")?;
        let techno = rules.get(&type_id).ok_or("invalid_target")?;
        // Player sell cursor gates Unsellable; scripted scenario_sell bypasses at session.
        if techno.unsellable {
            return Err("invalid_target");
        }
        let refund = self.structure_refund(rules, techno);
        // Evacuate bio / bunker / hospital cargo onto the perimeter before the
        // hull is removed — remove_structure alone clears pending approaches
        // but does not run the facility unload path.
        let _ = b.exit_building(id);
        if !b.remove_structure(id) {
            return Err("invalid_target");
        }
        meta.remove(&id);
        // Drop dock reservations and producer-specific launch state.
        self.pads.release_pad(id);
        self.rallies.clear(id);
        self.launch_ticks.remove(&id);
        if refund > 0 {
            b.grant(refund);
        }
        self.refresh(b, rules, meta);
        self.flush_refund(b);
        Ok(())
    }

    fn advance_tab(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        tab: usize,
    ) {
        if self.tabs[tab].paused {
            return;
        }
        {
            let Some(job) = self.tabs[tab].head_mut() else {
                return;
            };
            if job.ready {
                return;
            }
            if job.remaining > 0 {
                job.remaining -= 1;
            }
            if job.remaining > 0 {
                return;
            }
            if job.kind == KIND_BUILDING {
                job.ready = true;
                return;
            }
        }
        let type_id = match self.tabs[tab].head() {
            Some(job) => job.type_id.clone(),
            None => return,
        };
        self.deliver_head(b, rules, meta, next_id, tab, type_id);
    }

    /// Hand a finished mobile to its producer. The producer makes one attempt.
    /// Money comes back at once for a product that cannot leave, and the next
    /// item takes its place. A producer that has yet to open keeps the item.
    fn deliver_head(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        tab: usize,
        type_id: String,
    ) {
        let outcome = spawn_mobile(
            b,
            rules,
            meta,
            next_id,
            &type_id,
            &self.primary,
            &self.rallies,
            &mut self.pads,
            &mut self.launch_ticks,
            &mut self.doorway_births,
            self.veteran_types,
        );
        match outcome {
            Ok(()) => {
                if let Some(techno) = rules.get(&type_id) {
                    b.score_production(SIDE_PLAYER, techno.kind);
                }
                *self.lifetime_built.entry(type_id).or_insert(0) += 1;
            }
            Err(EXIT_BUSY | EXIT_SEALED) => {
                if let Some(job) = self.tabs[tab].head() {
                    Self::settle(b, self.refund_for(job, true));
                }
            }
            Err(_) => return,
        }
        let _ = self.tabs[tab].items.pop_front();
        self.tabs[tab].paused = false;
        // Exit changed owned + queue: one roster pass, not per-card rescans.
        self.recompute_limits(b, rules, meta);
        self.apply_enabled(b);
    }

    /// Progressive path: charge from live credits each tick; ready only when fully paid.
    /// Uses catalog-cached T from the last producer/power sync — never rescans units here.
    fn advance_tab_billed(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        tab: usize,
    ) {
        if self.tabs[tab].paused {
            return;
        }
        if rules.build_rate.is_none() {
            return;
        }
        let type_id = {
            let Some(job) = self.tabs[tab].head_mut() else {
                return;
            };
            if job.ready {
                return;
            }
            let charge = job.billing.advance(job.cost, job.total, b.credits());
            if charge > 0 {
                let _ = b.spend(charge);
            }
            job.remaining = job.billing.remaining(job.total);
            if !job.billing.ready() {
                return;
            }
            job.remaining = 0;
            if job.kind == KIND_BUILDING {
                job.ready = true;
                return;
            }
            job.type_id.clone()
        };
        self.deliver_head(b, rules, meta, next_id, tab, type_id);
    }

    fn refund_for(&self, job: &Job, active: bool) -> i64 {
        if !self.progressive {
            return i64::from(job.cost);
        }
        if !active {
            return 0;
        }
        let price = self
            .catalog
            .iter()
            .find(|c| eq_id(&c.type_id, &job.type_id))
            .map_or(job.cost, |card| card.cost);
        let balance = job.cost.saturating_sub(job.billing.paid());
        i64::from(price) - i64::from(balance)
    }

    fn settle(b: &mut Battle, adjustment: i64) {
        if adjustment < 0 {
            let debit = adjustment.unsigned_abs().min(u64::from(b.credits()));
            let _ = b.spend(debit as u32);
        } else {
            b.grant(adjustment.min(i64::from(u32::MAX)) as u32);
        }
    }

    fn queue_of_type(&self, type_id: &str) -> Option<usize> {
        self.catalog
            .iter()
            .position(|c| eq_id(&c.type_id, type_id))
            .and_then(|i| self.prod_queue.get(i).copied())
            .map(|q| q as usize)
            .filter(|q| *q < QUEUE_COUNT)
    }

    fn flush_refund(&mut self, b: &mut Battle) {
        if self.pending_refund != 0 {
            Self::settle(b, self.pending_refund);
            self.pending_refund = 0;
        }
    }

    /// Drop queued jobs that fail `gate_ok` (lost factory or required prereq).
    /// Head removal clears pause, tail-only removal leaves head pause.
    fn purge_orphaned(&mut self, _rules: &Rules) -> i64 {
        let mut refund = 0i64;
        for qi in 0..QUEUE_COUNT {
            refund = refund.saturating_add(self.purge_failed_gates(qi));
        }
        refund
    }

    /// Keep jobs whose catalog gate is still true; settle any abandoned head.
    fn purge_failed_gates(&mut self, tab: usize) -> i64 {
        if self.tabs[tab].is_empty() {
            return 0;
        }
        let old_head = self.tabs[tab].head().map(|j| j.type_id.clone());
        let mut refund = 0i64;
        let mut kept = VecDeque::new();
        let mut active = true;
        while let Some(job) = self.tabs[tab].items.pop_front() {
            if self.gate_allows(&job.type_id) {
                kept.push_back(job);
            } else {
                refund = refund.saturating_add(self.refund_for(&job, active));
            }
            active = false;
        }
        self.tabs[tab].items = kept;
        let new_head = self.tabs[tab].head().map(|j| j.type_id.clone());
        // Head gone or replaced → clear pause; tail-only drop keeps head pause/progress.
        if old_head != new_head {
            self.tabs[tab].paused = false;
        }
        refund
    }

    fn gate_allows(&self, type_id: &str) -> bool {
        self.catalog
            .iter()
            .position(|c| eq_id(&c.type_id, type_id))
            .and_then(|i| self.gate_ok.get(i).copied())
            .unwrap_or(false)
    }

    fn rebuild_catalog(&mut self, rules: &Rules) {
        let producers = self.producers;
        let output = self.power.output;
        let drain = self.power.drain;
        let country = self.country.as_deref();
        let stolen = self.stolen;
        let (catalog, queues) = rebuild_cards(
            self.faction,
            rules,
            &producers,
            output,
            drain,
            self.max_tech,
            country,
            stolen,
            &self.prices,
            |techno, producers, output, drain| {
                catalog_charge_ticks(rules, techno, producers, output, drain)
            },
        );
        if self.progressive {
            // The active contract keeps its unpaid balance. Waiting copies
            // have no balance until the preceding item leaves the factory.
            for queue in &mut self.tabs {
                for (index, job) in queue.items.iter_mut().enumerate() {
                    if let Some(item) = rules.get(&job.type_id) {
                        if index != 0 {
                            job.cost = self.prices.price(rules, item);
                        }
                        job.total = catalog_charge_ticks(rules, item, &producers, output, drain);
                        job.remaining = job.billing.remaining(job.total);
                    }
                }
            }
        }
        self.catalog = catalog;
        self.prod_queue = queues;
    }

    fn sync_catalog_ticks(&mut self, rules: &Rules) {
        let producers = self.producers;
        let output = self.power.output;
        let drain = self.power.drain;
        for card in &mut self.catalog {
            let Some(techno) = rules.get(&card.type_id) else {
                continue;
            };
            card.ticks = catalog_charge_ticks(rules, techno, &producers, output, drain);
        }
        // Update queued durations when rates change, outside the per-step charge path.
        for job in self.tabs.iter_mut().flat_map(|queue| &mut queue.items) {
            if let Some(item) = rules.get(&job.type_id) {
                job.total = catalog_charge_ticks(rules, item, &producers, output, drain);
                job.remaining = job.billing.remaining(job.total);
            }
        }
    }

    fn recompute_gates(&mut self, rules: &Rules) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
        self.gate_ok.clear();
        self.gate_ok.reserve(self.catalog.len());
        let country = self.country.as_deref();
        for card in &self.catalog {
            let ok = match rules.get(&card.type_id) {
                Some(techno) => {
                    has_factory_for(&self.owned_sig, rules, techno)
                        && meets_prerequisites_with_proc(
                            &self.owned_sig,
                            rules,
                            techno,
                            self.proc_alt,
                        )
                        && rules.meets_stolen_tech(techno, self.stolen)
                        && rules.available_to_country(techno, country)
                }
                None => false,
            };
            self.gate_ok.push(ok);
        }
    }

    /// BuildLimit gates: one unit pass + one queue pass, then per-card queries.
    /// Unlimited / zero / negative limits skip roster tallies entirely.
    fn recompute_limits(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        let n = self.catalog.len();
        self.limit_ok.clear();
        self.limit_ok.reserve(n);
        self.limit_caps.clear();
        self.limit_caps.reserve(n);
        self.limit_techno.clear();
        self.limit_techno.reserve(n);
        self.limit_watch.clear();
        self.limit_owned.clear();

        for card in &self.catalog {
            match rules.get(&card.type_id) {
                Some(techno) => {
                    let limit = rules.build_limit_of(techno);
                    self.limit_caps.push(limit);
                    if limit_needs_roster_tally(limit) {
                        self.limit_watch.push(techno.index);
                        self.limit_techno.push(Some(techno.index));
                    } else {
                        self.limit_techno.push(None);
                    }
                }
                None => {
                    self.limit_caps.push(0);
                    self.limit_techno.push(None);
                }
            }
        }
        self.limit_watch.sort_unstable();
        self.limit_watch.dedup();

        if !self.limit_watch.is_empty() {
            for unit in b.units() {
                if unit.side != SIDE_PLAYER || unit.hp <= 0 {
                    continue;
                }
                let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                    continue;
                };
                let Some(techno) = rules.get(tid) else {
                    continue;
                };
                if self.limit_watch.binary_search(&techno.index).is_err() {
                    continue;
                }
                let slot = self.limit_owned.entry(techno.index).or_insert(0);
                *slot = (*slot).saturating_add(1);
            }
        }

        self.write_limit_ok_from_owned_and_queues();
    }

    /// After enqueue/cancel: recount queue jobs only; reuse last owned tallies.
    fn retally_limits_from_queues(&mut self) {
        if self.limit_caps.len() != self.catalog.len()
            || self.limit_techno.len() != self.catalog.len()
        {
            return;
        }
        self.write_limit_ok_from_owned_and_queues();
    }

    fn write_limit_ok_from_owned_and_queues(&mut self) {
        // One queue pass: only cards with positive finite BuildLimit are tallied.
        self.limit_queued.clear();
        if !self.limit_watch.is_empty() {
            let catalog = &self.catalog;
            let techno = &self.limit_techno;
            let queued = &mut self.limit_queued;
            for_each_job(&self.tabs, |job| {
                for (i, card) in catalog.iter().enumerate() {
                    let Some(idx) = techno.get(i).copied().flatten() else {
                        continue;
                    };
                    if !eq_id(&job.type_id, &card.type_id) {
                        continue;
                    }
                    let slot = queued.entry(idx).or_insert(0);
                    *slot = (*slot).saturating_add(1);
                    break;
                }
            });
        }

        self.limit_ok.clear();
        self.limit_ok.reserve(self.catalog.len());
        for i in 0..self.catalog.len() {
            let limit = self.limit_caps.get(i).copied().unwrap_or(0);
            let ok = if !limit_needs_roster_tally(limit) {
                let life = if limit < 0 {
                    self.lifetime_of(&self.catalog[i].type_id)
                } else {
                    0
                };
                admits_build_limit(limit, 0, 0, life)
            } else {
                let techno = self.limit_techno.get(i).copied().flatten();
                let owned = techno
                    .and_then(|idx| self.limit_owned.get(&idx).copied())
                    .unwrap_or(0);
                let q = techno
                    .and_then(|idx| self.limit_queued.get(&idx).copied())
                    .unwrap_or(0);
                admits_build_limit(limit, owned, q, 0)
            };
            self.limit_ok.push(ok);
        }
    }

    fn lifetime_of(&self, type_id: &str) -> u32 {
        self.lifetime_built
            .get(type_id)
            .copied()
            .or_else(|| {
                self.lifetime_built
                    .iter()
                    .find(|(k, _)| eq_id(k, type_id))
                    .map(|(_, v)| *v)
            })
            .unwrap_or(0)
    }

    fn apply_enabled(&mut self, b: &Battle) {
        let credits = b.credits();
        let cap = self.queue_capacity;
        let air = self.air_slots;
        let full = [
            self.tabs[0].len() >= fifo_capacity(0, cap, air),
            self.tabs[1].len() >= fifo_capacity(1, cap, air),
            self.tabs[2].len() >= fifo_capacity(2, cap, air),
            self.tabs[3].len() >= fifo_capacity(3, cap, air),
            self.tabs[4].len() >= fifo_capacity(4, cap, air),
            self.tabs[5].len() >= fifo_capacity(5, cap, air),
        ];
        for (i, card) in self.catalog.iter_mut().enumerate() {
            let gated = self.gate_ok.get(i).copied().unwrap_or(false);
            let limited = self.limit_ok.get(i).copied().unwrap_or(true);
            let qi = self.prod_queue.get(i).copied().unwrap_or(0) as usize;
            let queue_full = full.get(qi).copied().unwrap_or(true);
            // Progressive path: enqueue without full-balance gate; charge happens per tick.
            let funded = self.progressive || credits >= card.cost;
            card.unlocked = gated;
            card.enabled = gated && limited && !queue_full && funded;
        }
    }

    /// Seed default rallies for new producers (BuildingType / AircraftType skip per baseline).
    fn ensure_default_rallies(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        for &id in &self.live_factories {
            if self.rallies.initialized(id) {
                continue;
            }
            let Some(tid) = meta.get(&id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(techno) = rules.get(tid) else {
                continue;
            };
            // Baseline FactoryTrait: BuildingType and AircraftType do not auto-rally.
            if eq_id(&techno.factory, FACTORY_BUILDING) || is_aircraft_factory(techno) {
                continue;
            }
            let Some(idx) = b.units().binary_search_by_key(&id, |u| u.id).ok() else {
                continue;
            };
            let u = &b.units()[idx];
            let target = default_rally_for(b, rules, id, u.x, u.y, techno);
            self.rallies.store(id, target, false);
        }
    }

    /// Takeoff releases pad docks; return reclaim occupies free cells.
    fn sync_pads(&mut self, b: &Battle, rules: &Rules, meta: &HashMap<u32, UnitMeta>) {
        self.pads.retain_live_craft(b);
        self.pads.release_departed(b, rules, meta);
        self.pads.reclaim_landed(b, rules, meta);
    }

    /// Apply ExtraPower bonus then spy blackout (no frame decay — see [`Self::decay_blackout`]).
    fn finalize_power(&self, mut power: Power, drained: bool) -> Power {
        if self.extra_output > 0 {
            power.output = power.output.saturating_add(self.extra_output);
        } else if self.extra_output < 0 {
            // Exotic negative ExtraPower trims rated output (floor at 0).
            power.output = power.output.saturating_add(self.extra_output).max(0);
        }
        if drained || self.blackout_left > 0 {
            power.output = 0;
        }
        power
    }

    /// The house clock advances before this tick's new outages and grid refresh.
    pub(super) fn decay_blackout(&mut self) {
        if self.blackout_left > 0 {
            self.blackout_left = self.blackout_left.saturating_sub(1);
        }
    }
}

pub(super) fn ticks_for(cost: u32) -> u32 {
    // TODO(compat): bare rules without BuildSpeed; fixed cost→ticks only.
    // Progressive path uses BuildRate::charge_ticks instead. Replace when material
    // rules always carry General.BuildSpeed.
    (cost.saturating_mul(45) / 100).max(15)
}

/// Own producers by factory class (no type dedup; includes buildup; excludes dead/allies).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ProducerCounts {
    building: u32,
    infantry: u32,
    war: u32,
    ship: u32,
    air: u32,
}

impl ProducerCounts {
    fn for_techno(self, rules: &Rules, techno: &Techno) -> u32 {
        match techno.kind {
            KIND_BUILDING => self.building,
            KIND_INFANTRY => self.infantry,
            KIND_VEHICLE if is_aircraft_product(rules, techno) => self.air.max(1),
            KIND_VEHICLE if needs_shipyard(techno) => self.ship,
            KIND_VEHICLE => self.war,
            _ => 1,
        }
    }
}

/// One scan pass: power / producers / PROC / air slots / primary; owned idx compared in place.
struct WorldScan {
    power: Power,
    producers: ProducerCounts,
    proc_alt: bool,
    owned_changed: bool,
    air_slots: usize,
    primary: PrimaryState,
    live_factories: Vec<u32>,
}

impl Factory {
    /// Acquisition grants production capacity, prerequisites and power on the placement tick.
    /// Reuses `owned_idx_scratch`; rebuilds `owned_sig` strings only when the index set changes.
    fn scan_world(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
    ) -> WorldScan {
        self.owned_idx_scratch.clear();
        let mut prices = PriceBook::for_country(rules, self.country.as_deref());
        let mut power = Power::default();
        let mut producers = ProducerCounts::default();
        let mut primary = PrimaryState::default();
        let mut live_factories = Vec::new();
        let mut proc_alt = false;
        for unit in b.units() {
            if unit.side != SIDE_PLAYER || unit.hp <= 0 {
                continue;
            }
            let Some(info) = meta.get(&unit.id) else {
                continue;
            };
            let Some(tid) = info.type_id.as_ref() else {
                continue;
            };
            if unit.kind == KIND_VEHICLE || unit.kind == KIND_INFANTRY {
                // Alternate vehicles satisfy PROC only; never enter owned building signature.
                if unit.kind == KIND_VEHICLE && !proc_alt && rules.is_proc_alternate(tid) {
                    proc_alt = true;
                }
                continue;
            }
            if unit.kind != KIND_BUILDING {
                continue;
            }
            let Some(techno) = rules.get(tid) else {
                continue;
            };
            // Speed counts the plant as soon as it exists (including BuildUp).
            if eq_id(&techno.factory, FACTORY_BUILDING) {
                producers.building = producers.building.saturating_add(1);
            }
            if eq_id(&techno.factory, FACTORY_INFANTRY) {
                producers.infantry = producers.infantry.saturating_add(1);
            }
            if is_war_factory(techno) {
                producers.war = producers.war.saturating_add(1);
            }
            if is_shipyard(techno) {
                producers.ship = producers.ship.saturating_add(1);
            }
            if is_aircraft_factory(techno) {
                producers.air = producers.air.saturating_add(1);
            }
            if let Some(slot) = producer_slot(techno) {
                // Primary crowns any living producer, including under construction.
                primary.note(slot, unit.id);
                live_factories.push(unit.id);
            }
            // Price modifiers belong to operational facilities. The house
            // already owns the foundation while its construction art plays.
            if b.buildup(unit.id).is_none() {
                prices.consider(rules, techno);
            }
            self.owned_idx_scratch.push(techno.index);
            if techno.power > 0 {
                let max_hp = info.max_hp.filter(|&h| h > 0).unwrap_or(unit.hp);
                let output =
                    super::facilities::facility_scaled_power(techno.power, 0, unit.hp, max_hp);
                power.output = power.output.saturating_add(output);
            } else if techno.power < 0 {
                power.drain = power.drain.saturating_add(techno.power.saturating_neg());
            }
        }
        live_factories.sort_unstable();
        live_factories.dedup();
        self.owned_idx_scratch.sort_unstable();
        self.owned_idx_scratch.dedup();
        // Exact index equality — not a collision-prone hash fingerprint.
        // Multiple plants of the same type stack even when the set of type ids is unchanged.
        let owned_changed = self.owned_idx_scratch != self.owned_idx || prices != self.prices;
        self.prices = prices;
        if owned_changed {
            self.owned_idx.clear();
            self.owned_idx.extend_from_slice(&self.owned_idx_scratch);
            self.owned_sig.clear();
            self.owned_sig.reserve(self.owned_idx.len());
            for &idx in &self.owned_idx {
                if let Some(techno) = rules.get_by_index(idx) {
                    self.owned_sig.push(techno.id.clone());
                }
            }
        }
        let air_slots = air_slot_capacity(b, rules, meta, &self.pads);
        WorldScan {
            power,
            producers,
            proc_alt,
            owned_changed,
            air_slots,
            primary,
            live_factories,
        }
    }
}

fn catalog_charge_ticks(
    rules: &Rules,
    techno: &Techno,
    producers: &ProducerCounts,
    output: i32,
    drain: i32,
) -> u32 {
    match rules.build_rate.as_ref() {
        Some(rate) => rate.charge_ticks(
            &techno.id,
            techno.cost,
            producers.for_techno(rules, techno),
            output,
            drain,
        ),
        None => ticks_for(techno.cost),
    }
}

pub(super) fn foundation_of(type_id: &str, kind: u8) -> (i32, i32) {
    if kind != KIND_BUILDING {
        return (1, 1);
    }
    let id = type_id.to_ascii_uppercase();
    match id.as_str() {
        "GACNST" | "NACNST" | "YACNST" => (4, 4),
        "GAPOWR" | "YAPOWR" => (2, 2),
        "NAPOWR" => (3, 2),
        "GAPILE" => (3, 2),
        "NAHAND" => (2, 2),
        "YABRCK" => (2, 3),
        "GAREFN" | "NAREFN" => (4, 3),
        "YAREFN" => (2, 2),
        "GAWEAP" | "NAWEAP" | "YAWEAP" => (5, 3),
        "GAYARD" | "NAYARD" | "YAYARD" => (4, 4),
        "GAAIRC" | "AMRADR" => (3, 2),
        "NARADR" => (2, 2),
        "GATECH" | "YATECH" => (3, 2),
        "NATECH" => (3, 3),
        "GADEPT" | "NADEPT" | "YADEPT" => (3, 3),
        "YAPSYT" => (3, 3),
        "NANRCT" => (4, 4),
        "YAGRND" => (3, 3),
        // Explicit 1×1 defenses (also the default); kept for roster clarity.
        "NASAM" | "ATESLA" | "NAFLAK" | "TESLA" | "YAGGUN" => (1, 1),
        _ => (1, 1),
    }
}

/// Rules `Foundation` when present; else classic id/kind table.
pub(super) fn techno_foundation(techno: &Techno) -> (i32, i32) {
    techno
        .foundation
        .unwrap_or_else(|| foundation_of(&techno.id, techno.kind))
}

/// Reserved battle footprint for a living id, else classic type-id fallback.
pub(super) fn live_foundation(b: &Battle, id: u32, type_id: Option<&str>) -> (i32, i32) {
    if let Some(size) = b.structure_size(id) {
        return size;
    }
    match type_id {
        Some(tid) => foundation_of(tid, KIND_BUILDING),
        None => (1, 1),
    }
}

/// Rules FreeUnit target for a just-built building type (Vehicle, else Infantry).
pub(super) fn free_unit_for<'a>(rules: &'a Rules, building_type: &str) -> Option<&'a Techno> {
    rules.free_unit_of(building_type)
}

/// Direct placements know the producer's country. A pending grant can
/// change hands, so session settlement resolves its current owner on demand.
pub(super) enum FreeCredit<'a> {
    Player(Option<&'a str>),
    Ai {
        side: u8,
        country: Option<&'a str>,
        balance: &'a mut u32,
    },
    Sides {
        income: &'a mut [u32; 256],
        abilities: &'a SessionAbilities,
    },
}

impl<'a> FreeCredit<'a> {
    pub(super) fn sides(income: &'a mut [u32; 256], abilities: &'a SessionAbilities) -> Self {
        Self::Sides { income, abilities }
    }

    fn country(&self, b: &Battle, owner: &Unit) -> Option<&str> {
        match self {
            Self::Sides { abilities, .. } => abilities.unit_country(b, owner.id, owner.side),
            Self::Player(country) if owner.side == SIDE_PLAYER => *country,
            Self::Ai { side, country, .. } if owner.side == *side => *country,
            _ => None,
        }
    }

    fn refund(&mut self, b: &mut Battle, owner_side: u8, amount: u32) {
        if amount == 0 || owner_side == SIDE_NEUTRAL {
            return;
        }
        if owner_side == SIDE_PLAYER {
            b.grant(amount);
            return;
        }
        let balance = match self {
            Self::Ai { side, balance, .. } if *side == owner_side => &mut **balance,
            Self::Sides { income, .. } => &mut income[usize::from(owner_side)],
            _ => return,
        };
        *balance = balance.saturating_add(amount);
    }
}

/// Living unit by sorted id (binary search); hp must be > 0.
pub(super) fn live_unit(b: &Battle, id: u32) -> Option<Unit> {
    let units = b.units();
    let i = units.binary_search_by_key(&id, |u| u.id).ok()?;
    let u = units[i];
    (u.hp > 0).then_some(u)
}

/// Sparse pending FreeUnit: keep capacity, drop dead/sold/neutral, deliver Ready once.
pub(super) fn sweep_pending_free(
    pending: &mut Vec<u32>,
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    credit: &mut FreeCredit<'_>,
) {
    if pending.is_empty() {
        return;
    }
    let mut keep = 0usize;
    let end = pending.len();
    for idx in 0..end {
        let building_id = pending[idx];
        let Some(unit) = live_unit(b, building_id) else {
            continue;
        };
        if unit.side == SIDE_NEUTRAL {
            continue;
        }
        if b.buildup(building_id).is_some() {
            pending[keep] = building_id;
            keep = keep.saturating_add(1);
            continue;
        }
        deliver_free_unit(b, rules, meta, next_id, building_id, credit);
    }
    pending.truncate(keep);
}

impl Factory {
    /// Register sparse FreeUnit for a just-placed building; deliver now if already Ready.
    fn note_free_unit(
        &mut self,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        building_id: u32,
    ) {
        let Some(unit) = live_unit(b, building_id) else {
            return;
        };
        if unit.side == SIDE_NEUTRAL {
            return;
        }
        let tid = meta
            .get(&building_id)
            .and_then(|m| m.type_id.as_deref())
            .unwrap_or("");
        if free_unit_for(rules, tid).is_none() {
            return;
        }
        // Zero-length buildup is already Ready — deliver once immediately.
        if b.buildup(building_id).is_none() {
            let mut credit = FreeCredit::Player(self.country.as_deref());
            deliver_free_unit(b, rules, meta, next_id, building_id, &mut credit);
        } else {
            self.pending_free.push(building_id);
        }
    }
}

/// Deliver FreeUnit once for a Ready non-neutral building, or refund Soylent/Cost when blocked.
pub(super) fn deliver_free_unit(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    building_id: u32,
    credit: &mut FreeCredit<'_>,
) {
    let Some(unit) = live_unit(b, building_id) else {
        return;
    };
    if unit.side == SIDE_NEUTRAL || unit.kind != KIND_BUILDING {
        return;
    }
    let tid = meta
        .get(&building_id)
        .and_then(|m| m.type_id.as_deref())
        .unwrap_or("");
    let Some(free) = free_unit_for(rules, tid) else {
        return;
    };
    let foundation = live_foundation(b, building_id, Some(tid));
    let anchor = (unit.x, unit.y);
    let mut place = |battle: &mut Battle, at| {
        spawn_named_exact_side(battle, rules, meta, next_id, &free.id, at, unit.side)
    };
    if free.kind == KIND_VEHICLE && free.mobility == rera21_sim::battle::MOBILITY_LAND {
        let speed = free.speed_class.unwrap_or(match free.locomotor {
            Some(rera21_sim::battle::LocomotorKind::Drive) => SpeedClass::Track,
            _ => SpeedClass::Wheel,
        });
        let walls = match rules.abilities(free.index) {
            Some(a) if a.crusher || a.omni_crusher => {
                if a.crush_walls {
                    WallPass::All
                } else {
                    WallPass::Crushable
                }
            }
            _ => WallPass::Blocked,
        };
        // A search yields just one candidate. A refusal starts the next search
        // from the anchor, without consuming an id or spiralling from that cell.
        enum Site {
            Apron,
            BareGround,
            AnyGround,
        }
        for site in [Site::Apron, Site::BareGround, Site::AnyGround] {
            let (width, height) = foundation;
            let cell = match site {
                Site::Apron => (unit.x + width / 2, unit.y + height / 2 + 1),
                Site::BareGround | Site::AnyGround => {
                    let bare = matches!(site, Site::BareGround);
                    let Some(at) = b.nearby_free_vehicle_cell(anchor, walls, bare) else {
                        continue;
                    };
                    at
                }
            };
            if !b.free_vehicle_cell_open(cell, speed) {
                continue;
            }
            match place(b, cell) {
                Ok(id) => {
                    b.orient_free_vehicle(id, matches!(site, Site::Apron));
                    return;
                }
                Err("cannot_place") => continue,
                Err(_) => break,
            }
        }
    } else if radial_back_first_tile(b, anchor, foundation, free.mobility)
        .is_some_and(|at| place(b, at).is_ok())
    {
        return;
    }
    let prices = PriceBook::for_country(rules, credit.country(b, &unit));
    let plants = b
        .completed_structures_of(building_id)
        .filter_map(|id| super::techno_for(meta, rules, id));
    let amount = prices.free_unit_refund(rules, free, plants);
    credit.refund(b, unit.side, amount);
}

/// Infantry and non-land grants retain the perimeter order for their layer.
fn radial_back_first_tile(
    b: &mut Battle,
    (x, y): (i32, i32),
    (width, height): (i32, i32),
    mode: u8,
) -> Option<(i32, i32)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let _ = b.spawn_cell_open(x, y, mode);
    let (left, top, right, bottom) = (x - 1, y - 1, x + width, y + height);
    (y..bottom)
        .map(|row| (left, row))
        .chain((left..right).map(|col| (col, top)))
        .chain((top..bottom).rev().map(|row| (right, row)))
        .chain((left..=right).rev().map(|col| (col, bottom)))
        .find(|&(x, y)| b.spawn_cell_open_ready(x, y, mode))
}

/// AI / shared callers: building ownership only (classic category fallback, no PROC vehicle).
pub(super) fn meets_prerequisites(owned: &[String], techno: &Techno) -> bool {
    if techno.prerequisites.is_empty() {
        return true;
    }
    for req in &techno.prerequisites {
        if !classic_prereq_satisfied(owned, req, false) {
            return false;
        }
    }
    true
}

fn classic_prereq_satisfied(owned: &[String], req: &str, proc_alt: bool) -> bool {
    let upper = req.to_ascii_uppercase();
    match upper.as_str() {
        "POWER" => classic_owned_intersects(owned, &["GAPOWR", "NAPOWR", "NANRCT", "YAPOWR"]),
        "BARRACKS" => classic_owned_intersects(owned, &["NAHAND", "GAPILE", "YABRCK"]),
        "PROC" => classic_owned_intersects(owned, &["GAREFN", "NAREFN", "YAREFN"]) || proc_alt,
        "FACTORY" => classic_owned_intersects(owned, &["GAWEAP", "NAWEAP", "YAWEAP"]),
        "RADAR" => classic_owned_intersects(owned, &["GAAIRC", "NARADR", "AMRADR", "NAPSIS"]),
        "TECH" => classic_owned_intersects(owned, &["GATECH", "NATECH", "YATECH"]),
        _ => owned.iter().any(|id| eq_id(id, req)),
    }
}

fn classic_owned_intersects(owned: &[String], names: &[&str]) -> bool {
    names.iter().any(|n| owned.iter().any(|id| eq_id(id, n)))
}

/// True when foundations are within Adjacent=1 place reach (touch or one-cell gap).
#[cfg(test)]
fn rects_adjacent(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    rects_within(a, b, 1)
}

impl super::BattleSession {
    /// Changes when production prerequisites are reevaluated, independent of
    /// queue progress, funds and selection.
    pub fn catalog_revision(&self) -> u64 {
        self.factory.catalog_revision
    }

    /// Skirmish menu ally-build: place beside eligible allied buildings.
    /// Host wires this from setup flags; default off. Does not alter production queues.
    pub fn drain_doorway_births(&mut self) -> impl Iterator<Item = (u32, i32, i32)> + '_ {
        let exits = self.battle.as_mut().map(Battle::drain_shelter_exits);
        self.factory
            .doorway_births
            .drain(..)
            .chain(exits.into_iter().flatten())
    }

    pub fn set_ally_build(&mut self, enabled: bool) {
        self.factory.set_ally_build(enabled);
    }

    /// Whether ally-build placement anchors are enabled.
    pub fn ally_build(&self) -> bool {
        self.factory.ally_build()
    }

    /// Per-cell placement marker, without exposing concealed ground occupants.
    pub fn placement_cell_clear(&self, x: i32, y: i32, water: bool) -> bool {
        self.explored_cell(x, y)
            && self.battle.as_ref().is_some_and(|battle| {
                battle.placement_cell_clear(x, y, water, |u| {
                    super::unit_visible(u, self.vision.as_ref(), battle)
                })
            })
    }

    /// Shared place/preview adjacency: BaseNormal + optional ally-build eligibility.
    /// Returns false when no live battle / rules are loaded.
    pub fn placement_adjacent(&self, x: i32, y: i32, w: i32, h: i32, adjacent: i32) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        let Some(rules) = self.rules.as_ref() else {
            return false;
        };
        adjacent_to_own(
            battle,
            rules,
            &self.unit_meta,
            x,
            y,
            w,
            h,
            adjacent,
            self.factory.ally_build(),
        )
    }
}

fn commit_place(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    cell: (i32, i32),
    job: &Job,
    ally_build: bool,
    veteran_types: u8,
) -> Result<Option<u32>, &'static str> {
    let (x, y) = cell;
    let w = job.w;
    let h = job.h;
    let techno = rules.get(&job.type_id).ok_or("invalid_type")?;
    let water = techno.water_bound;
    let adjacent = techno.adjacent;
    let place_ok = if water {
        b.can_place_water(x, y, w, h)
    } else {
        b.can_build(x, y, w, h)
    };
    if !place_ok {
        return Err("cannot_place");
    }
    if !adjacent_to_own(b, rules, meta, x, y, w, h, adjacent, ally_build) {
        return Err("cannot_place");
    }
    // The queue paid once for the origin. Fillers do not allocate unit IDs,
    // activate building traits, or draw additional credits.
    if let Some(wall) = rules.wall_material(techno) {
        if !b.build_wall(wall, SIDE_PLAYER, x, y) {
            return Err("cannot_place");
        }
        b.score_production(SIDE_PLAYER, techno.kind);
        return Ok(None);
    }
    if !advance_next_id(b, meta, next_id) {
        return Err("unit_cap");
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side: SIDE_PLAYER,
        x,
        y,
        hp,
        kind: KIND_BUILDING,
    };
    let mobility = if water { MOBILITY_WATER } else { 0 };
    if !b.reinforce_as(unit, mobility) {
        return Err("cannot_place");
    }
    let placed = b.units().iter().find(|u| u.id == id);
    if placed.map(|u| u.x != x || u.y != y).unwrap_or(true) {
        let _ = b.remove_structure(id);
        meta.remove(&id);
        return Err("cannot_place");
    }
    if !b.reserve_structure(id, w, h) {
        let _ = b.remove_structure(id);
        meta.remove(&id);
        return Err("cannot_place");
    }
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(b, id, techno);
    promote_if_veteran(b, rules, techno, id, veteran_types);
    super::construction::Placement::Player.begin(b, id, rules, techno);
    b.score_production(SIDE_PLAYER, techno.kind);
    *next_id = next_id.saturating_add(1);
    Ok(Some(id))
}

/// Deliver through the same physical exit for every house. A busy
/// lane retains the paid product until the producer is available again.
fn release_aircraft(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    product: &Techno,
    side: u8,
) -> Result<u32, &'static str> {
    let allowed = rules.dock_allow_list(&product.id);
    let (_, _, _, cell) = b
        .open_airfield_slots(side)
        .find(|&(_, kind, _, _)| allowed.is_none_or(|list| list.contains(&kind)))
        .ok_or("cannot_place")?;
    spawn_named_exact_side(b, rules, meta, next_id, &product.id, cell, side)
}

fn launch_vessel(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    product: &Techno,
    side: u8,
    berth: (i32, i32),
    assigned: Option<(i32, i32)>,
    automatic: Option<(i32, i32)>,
) -> Result<u32, &'static str> {
    let id = spawn_named_exact_side(b, rules, meta, next_id, &product.id, berth, side)?;
    b.face_factory_exit(id);
    let destination =
        assigned.or_else(|| automatic.and_then(|point| b.shipyard_departure(berth, point)));
    if let Some((x, y)) = destination {
        if side == SIDE_PLAYER {
            b.move_to(&[id], x, y);
        } else {
            b.ai_move_for(side, &[id], x, y);
        }
    }
    Ok(id)
}

pub(super) fn release_computer_product(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    product: &Techno,
    side: u8,
    base: Option<HomeBase>,
    births: &mut Vec<(u32, i32, i32)>,
    launch: &mut Option<u32>,
) -> Result<u32, &'static str> {
    let slot = catalog::product_primary_slot(rules, product).ok_or("invalid_type")?;
    if slot == catalog::P_AIR {
        return release_aircraft(b, rules, meta, next_id, product, side);
    }
    if product.kind == KIND_INFANTRY {
        return computer_barracks_release(b, rules, meta, next_id, product, side, base, births);
    }
    let factory = naval::find_preferred_anchor(
        b,
        meta,
        rules,
        side,
        None,
        |t| producer_slot(t) == Some(slot),
        |unit, tid, _| {
            if slot == catalog::P_SHIP {
                let (w, h) = live_foundation(b, unit.id, Some(tid));
                b.shipyard_exit(unit.x, unit.y, w, h, None)
            } else {
                Some((unit.x, unit.y))
            }
        },
    )
    .ok_or_else(|| match slot {
        catalog::P_SHIP => naval::launch_refusal(b, meta, rules, side),
        _ => "cannot_place",
    })?;
    if slot == catalog::P_SHIP {
        let (x, y, producer) = factory;
        let yard = live_unit(b, producer).ok_or("no_factory")?;
        let rally = b.shipyard_rendezvous(producer, yard.x, yard.y);
        let id = launch_vessel(b, rules, meta, next_id, product, side, (x, y), None, rally)?;
        *launch = Some(producer);
        return Ok(id);
    }
    match spawn_via_war_factory(
        b,
        rules,
        meta,
        next_id,
        product,
        side,
        Some(factory.2),
        None,
    ) {
        WarExit::Spawned { vehicle } => Ok(vehicle),
        WarExit::Busy => Err(EXIT_BUSY),
        WarExit::Blocked => Err("cannot_place"),
        WarExit::Compat => spawn_named_near_side(
            b,
            rules,
            meta,
            next_id,
            &product.id,
            (factory.0, factory.1),
            side,
        ),
    }
}

/// A computer house trains in one queue for all its barracks. The first one,
/// in the order of their ids, that can let the recruit out delivers it.
#[allow(clippy::too_many_arguments)] // the shared context of one delivery
fn computer_barracks_release(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    techno: &Techno,
    side: u8,
    base: Option<HomeBase>,
    births: &mut Vec<(u32, i32, i32)>,
) -> Result<u32, &'static str> {
    let mut refusal = None;
    let mut after = 0;
    loop {
        let trains = |u: &&Unit| {
            let source = meta.get(&u.id).and_then(|m| m.type_id.as_deref());
            let slot = source.and_then(|id| rules.get(id)).and_then(producer_slot);
            slot == Some(catalog::P_INFANTRY) && b.buildup(u.id).is_none()
        };
        let next = b
            .units()
            .iter()
            .filter(|u| u.id > after && u.side == side && u.hp > 0 && u.kind == KIND_BUILDING)
            .find(trains);
        let Some(producer) = next.map(|u| u.id) else {
            return Err(refusal.unwrap_or("cannot_place"));
        };
        let orders = RecruitOrders::Guard(base);
        match barracks_release(
            b, rules, meta, next_id, techno, producer, side, orders, births,
        ) {
            // Waiting makes sense as long as one of them is only busy.
            Err(why @ (EXIT_BUSY | EXIT_SEALED)) => {
                if refusal != Some(EXIT_BUSY) {
                    refusal = Some(why);
                }
            }
            result => return result,
        }
        after = producer;
    }
}

/// What a recruit does once it is born.
#[derive(Clone, Copy)]
enum RecruitOrders<'a> {
    /// Go to the point assigned to the producer, or make room in front of it.
    Rally(Option<&'a RallyBook>),
    /// Guard a part of the base of a computer house.
    Guard(Option<HomeBase>),
}

fn barracks_release(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    techno: &Techno,
    producer: u32,
    side: u8,
    orders: RecruitOrders<'_>,
    doorway_births: &mut Vec<(u32, i32, i32)>,
) -> Result<u32, &'static str> {
    // Only the purchased recruit completes a queue or satisfies an AI request.
    // Commit its door first so a refusal cannot mint a set of copies.
    let recruit = release_infantry(
        b,
        rules,
        meta,
        next_id,
        techno,
        producer,
        side,
        orders,
        doorway_births,
    )?;
    let source = meta
        .get(&producer)
        .and_then(|m| m.type_id.as_deref())
        .and_then(|id| rules.get(id));
    if source.is_some_and(|t| {
        producer_slot(t) == Some(catalog::P_INFANTRY)
            && !rules.abilities(t.index).is_some_and(|a| a.cloning)
    }) {
        let mut cursor = 0;
        while let Some(site) = b.next_cloning_site(side, &mut cursor) {
            // A refused copy has no paid queue to hold or retry.
            let _ = release_infantry(
                b,
                rules,
                meta,
                next_id,
                techno,
                site.id,
                side,
                orders,
                doorway_births,
            );
        }
    }
    Ok(recruit)
}

/// The producer is still seeing off its previous product.
pub(super) const EXIT_BUSY: &str = "exit_busy";
/// Every cell around the producer is closed to the product.
pub(super) const EXIT_SEALED: &str = "exit_sealed";

fn release_infantry(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    techno: &Techno,
    producer: u32,
    side: u8,
    orders: RecruitOrders<'_>,
    doorway_births: &mut Vec<(u32, i32, i32)>,
) -> Result<u32, &'static str> {
    let source = meta
        .get(&producer)
        .and_then(|m| m.type_id.as_deref())
        .and_then(|id| rules.get(id));
    let door = source
        .map(|t| rules.barracks_door(t.index))
        .unwrap_or_default();
    let trainee = Trainee {
        mobility: techno.mobility,
        speed: techno.speed_class,
    };
    // Scenery next to a building in a map file can keep it from reserving its
    // foundation. Its rules still tell where the exits are.
    let reserved = b.structure_size(producer);
    let size = reserved
        .or_else(|| source.map(techno_foundation))
        .unwrap_or((1, 1));
    let way = b
        .barracks_exit(producer, size, door, trainee)
        .map_err(|refusal| match refusal {
            ExitRefusal::Busy => EXIT_BUSY,
            ExitRefusal::Sealed => EXIT_SEALED,
        })?;
    // A trainee is born inside and walks out. It never appears on the rim.
    // Without a reserved foundation there is no inside to walk out of.
    let (birth, placement) = if reserved.is_some() {
        (way.doorway, Placement::Door(producer, way.spot))
    } else {
        (way.outside, Placement::Exact)
    };
    let id = spawn_named_at(
        b,
        rules,
        meta,
        next_id,
        &techno.id,
        birth,
        (side, placement),
    )?;
    b.face_recruit(id, producer, way);
    if reserved.is_some() && techno.jumpjet.is_none() {
        doorway_births.push((id, birth.0, birth.1));
    }
    match orders {
        RecruitOrders::Guard(base) => {
            let copy = source
                .and_then(|t| rules.abilities(t.index))
                .is_some_and(|a| a.cloning);
            b.post_recruit(id, producer, base, copy);
        }
        RecruitOrders::Rally(book) => {
            let rally = book.and_then(|book| book.assigned(producer));
            // Whoever flies or teleports leaves the doorway straight for an
            // assigned rally. Others reach it through the exit. Without a
            // rally, a recruit only makes room in front of the building.
            let direct = techno.jumpjet.is_some()
                || rules.abilities(techno.index).is_some_and(|a| a.teleporter);
            let first = if direct {
                rally
            } else {
                rally.and(Some(way.outside))
            };
            b.send_recruit(id, producer, first);
            if let Some((x, y)) = rally.filter(|&cell| !direct && cell != way.outside) {
                b.order_move(&[id], x, y, true);
            }
        }
    }
    Ok(id)
}

fn spawn_mobile(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    primary: &PrimaryState,
    rallies: &RallyBook,
    pads: &mut PadBook,
    launch_ticks: &mut HashMap<u32, u32>,
    doorway_births: &mut Vec<(u32, i32, i32)>,
    veteran_types: u8,
) -> Result<(), &'static str> {
    let techno = rules.get(type_id).ok_or("invalid_type")?;
    // AirportBound / PadAircraft only: book a helipad dock (baseline produceAircraftAt).
    // Vertical vehicle products are released through the weapons factory roof.
    if is_pad_aircraft(rules, techno) {
        let Some((pad, dock, x, y)) = find_air_pad(b, rules, meta, primary, pads) else {
            return Err("cannot_place");
        };
        pads.occupy(pad, dock, 0);
        match spawn_named_exact_side(b, rules, meta, next_id, type_id, (x, y), SIDE_PLAYER) {
            Ok(id) => {
                pads.occupy(pad, dock, id);
                promote_if_veteran(b, rules, techno, id, veteran_types);
                // Docked craft stay on the pad (baseline AircraftType does not auto-rally).
                Ok(())
            }
            Err(e) => {
                pads.release_dock(pad, dock);
                Err(e)
            }
        }
    } else if techno.kind == KIND_VEHICLE && !needs_shipyard(techno) {
        match spawn_via_war_factory(
            b,
            rules,
            meta,
            next_id,
            techno,
            SIDE_PLAYER,
            primary.get(catalog::P_WAR),
            Some(rallies),
        ) {
            WarExit::Spawned { vehicle } => {
                promote_if_veteran(b, rules, techno, vehicle, veteran_types);
                Ok(())
            }
            WarExit::Busy => Err(EXIT_BUSY),
            WarExit::Blocked => Err("cannot_place"),
            // Non-weapons producers have no authored exit lane.
            WarExit::Compat => {
                let (fx, fy, producer) =
                    find_factory_anchor(b, meta, rules, techno, primary).ok_or("cannot_place")?;
                let id =
                    spawn_named_near_side(b, rules, meta, next_id, type_id, (fx, fy), SIDE_PLAYER)?;
                if let Some((rx, ry)) = rallies.get(producer) {
                    b.move_to(&[id], rx, ry);
                }
                promote_if_veteran(b, rules, techno, id, veteran_types);
                Ok(())
            }
        }
    } else if techno.kind == KIND_INFANTRY {
        let (_, _, producer) =
            find_factory_anchor(b, meta, rules, techno, primary).ok_or("cannot_place")?;
        let id = barracks_release(
            b,
            rules,
            meta,
            next_id,
            techno,
            producer,
            SIDE_PLAYER,
            RecruitOrders::Rally(Some(rallies)),
            doorway_births,
        )?;
        promote_if_veteran(b, rules, techno, id, veteran_types);
        Ok(())
    } else {
        // A directed launch and a rendezvous are separate decisions.
        // An automatic point can be inside the completed yard.
        let (fx, fy, producer) = naval::shipyard_anchor(b, meta, rules, primary, Some(rallies))
            .ok_or_else(|| naval::launch_refusal(b, meta, rules, SIDE_PLAYER))?;
        let id = launch_vessel(
            b,
            rules,
            meta,
            next_id,
            techno,
            SIDE_PLAYER,
            (fx, fy),
            rallies.assigned(producer),
            rallies.get(producer),
        )?;
        launch_ticks.insert(producer, b.tick_count().saturating_add(1));
        promote_if_veteran(b, rules, techno, id, veteran_types);
        Ok(())
    }
}

/// Apply a factory grant without disturbing the newly configured unit.
pub(super) fn promote_if_veteran(
    b: &mut Battle,
    rules: &Rules,
    techno: &Techno,
    id: u32,
    veteran_types: u8,
) {
    if !veteran_covers(veteran_types, rules, techno) {
        return;
    }
    // Production grants a starting rank. Keep the full loadout and skip combat announcements.
    b.seed_veterancy(id, 100);
}

fn spawn_named_near(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    x: i32,
    y: i32,
) -> Result<(), &'static str> {
    spawn_named_near_side(b, rules, meta, next_id, type_id, (x, y), SIDE_PLAYER).map(|_| ())
}

fn spawn_named_near_side(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    cell: (i32, i32),
    side: u8,
) -> Result<u32, &'static str> {
    spawn_named_at(
        b,
        rules,
        meta,
        next_id,
        type_id,
        cell,
        (side, Placement::Near),
    )
}

/// FreeUnit path: exact cell only (no reinforce spiral beyond the chosen ring cell).
fn spawn_named_exact_side(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    cell: (i32, i32),
    side: u8,
) -> Result<u32, &'static str> {
    spawn_named_at(
        b,
        rules,
        meta,
        next_id,
        type_id,
        cell,
        (side, Placement::Exact),
    )
}

enum Placement {
    Near,
    Exact,
    /// Inside this producer, on an infantry spot of the doorway cell.
    Door(u32, u8),
}

fn spawn_named_at(
    b: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    type_id: &str,
    cell: (i32, i32),
    (side, placement): (u8, Placement),
) -> Result<u32, &'static str> {
    let techno = rules.get(type_id).ok_or("invalid_type")?;
    if !advance_next_id(b, meta, next_id) {
        return Err("unit_cap");
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let kind = techno.kind.min(2);
    let (x, y) = cell;
    let unit = Unit {
        id,
        side,
        x,
        y,
        hp,
        kind,
    };
    let placed = match placement {
        Placement::Exact => b.reinforce_exact(unit, techno.mobility),
        Placement::Near => b.reinforce_as(unit, techno.mobility),
        Placement::Door(producer, spot) => {
            let layer = if techno.jumpjet.is_some() {
                rera21_sim::battle::MOBILITY_LAND
            } else {
                techno.mobility
            };
            b.spawn_barracks_infantry(unit, layer, producer, spot)
        }
    };
    if !placed {
        return Err("cannot_place");
    }
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(b, id, techno);
    *next_id = next_id.saturating_add(1);
    Ok(id)
}

fn advance_next_id(b: &Battle, meta: &HashMap<u32, UnitMeta>, next_id: &mut u32) -> bool {
    loop {
        if *next_id == u32::MAX {
            return false;
        }
        let taken =
            meta.contains_key(next_id) || super::unit_by_sorted_id(b.units(), *next_id).is_some();
        if !taken {
            return true;
        }
        *next_id = next_id.saturating_add(1);
    }
}

pub(super) fn eq_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[cfg(test)]
mod tests {
    use super::catalog::PrimaryState;
    use super::queues::{Q_INFANTRY, Q_LAND, Q_NAVAL, Q_STRUCTURES, TAB_COUNT};
    use super::*;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> crate::rules::Sections {
        let mut map = crate::rules::Sections::new();
        for (name, pairs) in entries {
            map.insert(
                (*name).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn allied_rules_sections() -> crate::rules::Sections {
        sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "GAREFN"),
                    ("4", "GAWEAP"),
                    ("5", "GAPILL"),
                ],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "CMIN")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Power", "0"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                    ("BuildCat", "Power"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("GDIBarracks", "yes"),
                    ("ExitCoord", "-64,64,0"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("FreeUnit", "CMIN"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPILL",
                &[
                    ("Strength", "400"),
                    ("Cost", "400"),
                    ("Power", "-10"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("BuildCat", "Combat"),
                    ("Sight", "5"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Cost", "200"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Locomotor", "Infantry"),
                    ("Prerequisite", "BARRACKS"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1400"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Harvester", "yes"),
                    ("Prerequisite", "PROC"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
        ])
    }

    fn allied_rules() -> Rules {
        Rules::new(&allied_rules_sections())
    }

    fn allied_buildup_rules() -> Rules {
        let mut map = allied_rules_sections();
        map.insert("General".into(), vec![("BuildupTime".into(), ".06".into())]);
        Rules::new(&map)
    }

    fn yard_battle() -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 1000,
            kind: KIND_BUILDING,
        }];
        let mut b = Battle::new(16, 16, units, vec![false; 256]);
        b.set_economy(10_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        (b, meta, 2)
    }

    #[test]
    fn conyard_unlocks_power_only_and_blocks_cross_faction() {
        let rules = allied_rules();
        let (b, meta, _) = yard_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let (catalog, current, power) = factory.view();
        assert!(current.is_none());
        assert_eq!(power, Power::default());
        let power_card = catalog
            .iter()
            .find(|c| c.type_id == "GAPOWR")
            .expect("GAPOWR listed");
        assert!(power_card.enabled);
        assert_eq!(power_card.tab, TAB_STRUCTURES);
        assert_eq!(power_card.w, 2);
        assert_eq!(power_card.h, 2);
        // Barracks needs POWER alias — still locked.
        let pile = catalog.iter().find(|c| c.type_id == "GAPILE").unwrap();
        assert!(!pile.enabled);
        // Soviet types never appear for allied faction allowlist.
        assert!(catalog.iter().all(|c| !c.type_id.starts_with('N')));
    }

    #[test]
    fn build_place_power_then_barracks_gate_and_refund_cancel() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert!(factory.build(&mut b, "GAPOWR").is_err()); // busy
        let (_, cur, _) = factory.view();
        let cur = cur.expect("building");
        assert!(!cur.ready);
        assert_eq!(cur.type_id, "GAPOWR");
        let total = cur.total;

        // Cancel refunds full cost.
        let credits_before_cancel = b.credits();
        assert!(factory.cancel(&mut b).is_ok());
        assert_eq!(b.credits(), credits_before_cancel + 800);

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let (_, cur, _) = factory.view();
        assert!(cur.unwrap().ready);

        // Place adjacent to yard (yard occupies 2..5,2..5 → place at 6,2).
        assert!(
            factory
                .place(&mut b, &rules, &mut meta, &mut next_id, 6, 2)
                .is_ok()
        );
        // place must refresh power + gates in the same response (no idle-tick wait).
        let (catalog, current, power) = factory.view();
        assert!(current.is_none());
        assert_eq!(power.output, 200);
        let pile = catalog.iter().find(|c| c.type_id == "GAPILE").unwrap();
        assert!(pile.enabled, "POWER alias should unlock barracks");
        let refn = catalog.iter().find(|c| c.type_id == "GAREFN").unwrap();
        assert!(refn.enabled, "POWER alias should unlock refinery");
    }

    #[test]
    fn wall_queue_bills_the_origin_once_and_sell_targets_only_one_segment() {
        use super::super::{BattleResponse, BattleSession, Request};
        let mut ini = allied_rules_sections();
        ini.get_mut("BuildingTypes")
            .unwrap()
            .push(("6".into(), "GAWALL".into()));
        ini.extend(sections(&[
            ("OverlayTypes", &[("5", "ROCK"), ("9", "FENCE")]),
            (
                "FENCE",
                &[("Wall", "yes"), ("Strength", "300"), ("DamageLevels", "3")],
            ),
            (
                "GAWALL",
                &[
                    ("Wall", "yes"),
                    ("ToOverlay", "fence"),
                    ("Strength", "300"),
                    ("GuardRange", "5"),
                    ("Adjacent", "8"),
                    ("Cost", "100"),
                    ("BuildCat", "Combat"),
                    ("Foundation", "1x1"),
                    ("Owner", "Americans"),
                    ("TechLevel", "1"),
                    ("Prerequisite", "GACNST"),
                ],
            ),
        ]));
        let rules = Rules::new(&ini);
        let (mut b, mut meta, mut next_id) = yard_battle();
        let mut grid = rera21_sim::map::terrain::Grid::default();
        grid.resize(16, 16);
        assert!(b.bind_terrain(grid));
        b.bind_wall_types(&rules.overlay_walls);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        for x in [6, 11] {
            factory.build(&mut b, "GAWALL").unwrap();
            let total = factory.view().1.unwrap().total;
            for _ in 0..total {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            if x == 6 {
                factory
                    .place(&mut b, &rules, &mut meta, &mut next_id, x, 2)
                    .unwrap();
            } else {
                assert_eq!(
                    factory.place_type(&mut b, &rules, &mut meta, &mut next_id, (6, 2), "GAWALL"),
                    Err("cannot_place")
                );
                assert!(factory.ready_building(Some("GAWALL")).is_some());
                factory
                    .place_type(&mut b, &rules, &mut meta, &mut next_id, (x, 2), "GAWALL")
                    .unwrap();
            }
        }
        assert_eq!((next_id, meta.len(), b.units().len()), (2, 1, 1));
        assert_eq!(b.credits(), 9800);
        let mut session = BattleSession::new();
        session.width = 16;
        session.height = 16;
        session.rules = Some(rules);
        session.battle = Some(b);
        session.factory = factory;
        session.unit_meta = meta;
        assert!(session.is_wall_type("gawall"));
        assert_eq!(session.wall_segments((6, 2), (11, 2)).count(), 6);
        assert!(!session.can_place_wall(7, 2));
        assert!(session.can_sell_wall(8, 2));
        assert!(matches!(
            session.dispatch(Request::SellWall { x: 8, y: 2 }),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.battle.as_ref().unwrap().credits(), 9800);
        assert!(session.can_place_wall(8, 2));
        assert!(!session.can_sell_wall(8, 2));
        let neighbors: Vec<_> = session.wall_segments((7, 2), (9, 2)).collect();
        assert_eq!(neighbors, [(7, 2, 1, 8, 0), (9, 2, 1, 2, 0)]);
    }

    #[test]
    fn mobile_auto_exits_and_sell_refunds_half() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        // Keep the solo production fixture ticking while the infantry walks out.
        b.set_campaign(true);
        // Seed power + barracks so E1 is gated on.
        for (id, tid, x, y, w, h, hp) in [
            (10u32, "GAPOWR", 6, 2, 2, 2, 750),
            (11u32, "GAPILE", 6, 4, 3, 2, 500),
        ] {
            let unit = Unit {
                id,
                side: SIDE_PLAYER,
                x,
                y,
                hp,
                kind: KIND_BUILDING,
            };
            assert!(b.reinforce_as(unit, 0));
            assert!(b.reserve_structure(id, w, h));
            let techno = rules.get(tid).unwrap();
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(techno.id.clone()),
                    max_hp: Some(techno.strength),
                    sight: Some(techno.sight),
                },
            );
            let _ = configure_techno(&mut b, id, techno);
            if next_id <= id {
                next_id = id + 1;
            }
        }

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let e1 = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "E1")
            .unwrap();
        assert!(e1.enabled);
        assert_eq!(e1.tab, TAB_INFANTRY);

        let before = b.units().len();
        assert!(factory.set_rally(11, 7, 6));
        assert_eq!(factory.assigned_rally(11), Some((7, 6)));
        assert!(factory.build(&mut b, "E1").is_ok());
        let total = factory.view().1.unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.view().1.is_none(), "infantry auto-exits");
        assert_eq!(b.units().len(), before + 1);
        let spawned = b.units().iter().find(|u| u.id >= 12).unwrap();
        assert_eq!(spawned.kind, KIND_INFANTRY);
        assert_eq!(
            meta.get(&spawned.id).unwrap().type_id.as_deref(),
            Some("E1")
        );
        // GAPILE@(6,4) 3×2 → mid-south exit then one south → (7,6), not NW spiral.
        let id = spawned.id;
        assert_eq!(
            (spawned.x, spawned.y),
            (7, 5),
            "appear at the barracks door"
        );
        // It faces the way out until its first step sets the heading.
        assert_eq!(b.infantry_body_yaw32(id), Some(180 * 32));
        b.tick();
        assert_eq!(b.infantry_body_yaw32(id), None);
        for _ in 0..15 {
            b.tick();
        }
        let outside = b.units().iter().find(|u| u.id == id).unwrap();
        assert_eq!((outside.x, outside.y), (7, 6), "walk to the exterior rally");
        assert!(
            !b.spawn_cell_open(7, 5, 0),
            "door must remain part of the building"
        );
        assert_eq!(
            factory.rally_of(11),
            Some((7, 6)),
            "assigned barracks rally survives delivery"
        );

        // Sell barracks → half cost; gates refresh immediately.
        let credits = b.credits();
        assert!(factory.sell(&mut b, &rules, &mut meta, 11).is_ok());
        assert_eq!(b.credits(), credits + 250);
        assert!(!meta.contains_key(&11));
        let e1_after = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "E1")
            .unwrap();
        assert!(
            !e1_after.enabled,
            "selling barracks must lock infantry gate"
        );
    }

    #[test]
    fn unassigned_recruits_share_the_delivery_frame_for_ring_selection() {
        for (frame, expected) in [(130, [(57, 68), (51, 70)]), (131, [(58, 68), (52, 70)])] {
            let rules = allied_rules();
            let mut b = Battle::new(80, 80, vec![], vec![false; 6400]);
            b.set_campaign(true);
            for _ in 0..frame {
                b.tick();
            }
            assert_eq!(b.tick_count(), frame);
            for (i, (x, y, w)) in [(56, 66, 3), (51, 68, 2)].into_iter().enumerate() {
                let producer = 1 + 2 * i as u32;
                let id = producer + 1;
                assert!(b.reinforce_exact(
                    Unit {
                        id: producer,
                        side: SIDE_PLAYER,
                        x,
                        y,
                        hp: 500,
                        kind: KIND_BUILDING
                    },
                    0
                ));
                assert!(b.reserve_structure(producer, w, 2));
                assert!(b.spawn_barracks_infantry(
                    Unit {
                        id,
                        side: SIDE_PLAYER,
                        x: x + 1,
                        y: y + 1,
                        hp: 100,
                        kind: KIND_INFANTRY,
                    },
                    0,
                    producer,
                    0
                ));
                configure_techno(&mut b, id, rules.get("E1").unwrap());
                b.send_recruit(id, producer, None);
                let (x, y) = expected[i];
                assert_eq!(
                    b.player_order_target(id),
                    Some(rera21_sim::battle::OrderTarget::Move { x, y })
                );
            }
        }
    }

    #[test]
    fn paid_infantry_fans_out_once_per_owned_site_for_either_producer() {
        for side in [SIDE_PLAYER, 1] {
            let mut sections = allied_rules_sections();
            sections
                .get_mut("BuildingTypes")
                .unwrap()
                .push(("6".into(), "VAT".into()));
            sections.insert(
                "VAT".into(),
                vec![
                    ("Strength".into(), "500".into()),
                    ("Cloning".into(), "yes".into()),
                    ("YuriBarracks".into(), "yes".into()),
                    ("Power".into(), "-200".into()),
                ],
            );
            let rules = Rules::new(&sections);
            let (mut b, mut meta, mut next_id) = yard_battle();
            b.set_campaign(true);
            for (id, name, owner, x, y) in [
                (2, "GAPILE", side, 6, 2),
                (3, "VAT", side, 2, 8),
                (4, "VAT", 1 - side, 6, 8),
                (5, "VAT", side, 10, 8),
            ] {
                let t = rules.get(name).unwrap();
                assert!(b.reinforce_exact(
                    Unit {
                        id,
                        side: owner,
                        x,
                        y,
                        hp: 500,
                        kind: KIND_BUILDING
                    },
                    0
                ));
                assert!(b.reserve_structure(id, if id == 2 { 3 } else { 2 }, 2));
                meta.insert(
                    id,
                    UnitMeta {
                        type_id: Some(t.id.clone()),
                        max_hp: Some(500),
                        sight: Some(4),
                    },
                );
                next_id = id + 1;
            }
            let mut facilities =
                super::super::facilities::Facilities::new(Some(&sections), &b, &meta);
            facilities.bind_quarters(&mut b, &meta);
            facilities.bind_quarters(&mut b, &meta);
            let mut births = Vec::new();
            let t = rules.get("E1").unwrap();
            let paid = if side == SIDE_PLAYER {
                barracks_release(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    t,
                    2,
                    side,
                    RecruitOrders::Rally(None),
                    &mut births,
                )
            } else {
                release_computer_product(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    t,
                    side,
                    None,
                    &mut births,
                    &mut None,
                )
            }
            .unwrap();
            assert_eq!(paid, 6);
            assert_eq!(next_id, 9);
            assert_eq!(births, [(6, 7, 3), (7, 3, 9), (8, 11, 9)]);
            for id in 6..9 {
                assert_eq!(meta[&id].type_id.as_deref(), Some("E1"));
                assert_eq!(live_unit(&b, id).unwrap().side, side);
            }
        }
    }

    #[test]
    fn a_walled_in_producer_refunds_each_trainee_without_stopping_its_queue() {
        for side in [SIDE_PLAYER, 1] {
            let rules = allied_rules();
            let (mut b, mut meta, mut next_id) = yard_battle();
            b.set_campaign(true);
            let pile = rules.get("GAPILE").unwrap();
            assert!(b.reinforce_exact(
                Unit {
                    id: 11,
                    side,
                    x: 6,
                    y: 4,
                    hp: 500,
                    kind: KIND_BUILDING
                },
                0
            ));
            assert!(b.reserve_structure(11, 3, 2));
            meta.insert(
                11,
                UnitMeta {
                    type_id: Some(pile.id.clone()),
                    max_hp: Some(500),
                    sight: Some(4),
                },
            );
            next_id = next_id.max(12);
            // The yard and parked vehicles close every neighbour. None of the
            // vehicles is asked to move.
            let mut ring: Vec<_> = (3..=6).flat_map(|y| (5..=9).map(move |x| (x, y))).collect();
            ring.retain(|&(x, y)| b.spawn_cell_open(x, y, 0));
            for &(x, y) in &ring {
                assert!(b.reinforce_exact(
                    Unit {
                        id: next_id,
                        side,
                        x,
                        y,
                        hp: 300,
                        kind: KIND_VEHICLE
                    },
                    0
                ));
                next_id += 1;
            }
            let e1 = rules.get("E1").unwrap();
            let mut births = Vec::new();
            if side != SIDE_PLAYER {
                assert_eq!(
                    release_computer_product(
                        &mut b,
                        &rules,
                        &mut meta,
                        &mut next_id,
                        e1,
                        side,
                        None,
                        &mut births,
                        &mut None
                    ),
                    Err(EXIT_SEALED)
                );
                continue;
            }
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                90,
                "GAPOWR",
                (12, 10),
            );
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            let credits = b.credits();
            for _ in 0..3 {
                factory.build(&mut b, "E1").unwrap();
            }
            let total = factory.view().1.unwrap().total;
            for left in [2, 1] {
                for _ in 0..total {
                    factory.tick(&mut b, &rules, &mut meta, &mut next_id);
                }
                assert_eq!(factory.tabs[Q_INFANTRY].len(), left);
                assert_eq!(b.credits(), credits - e1.cost * left as u32);
                assert!(ring.iter().all(|&(x, y)| {
                    b.units()
                        .iter()
                        .any(|u| (u.x, u.y) == (x, y) && b.order_idle(u.id))
                }));
            }
            // A side that opens before the last one is finished lets it out.
            let gate = b.units().iter().find(|u| (u.x, u.y) == (9, 3)).unwrap().id;
            b.move_to(&[gate], 12, 1);
            for _ in 0..40 {
                b.tick();
            }
            for _ in 0..total {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            assert!(factory.tabs[Q_INFANTRY].is_empty());
            assert_eq!(b.credits(), credits - e1.cost);
            assert_eq!(factory.doorway_births, [(next_id - 1, 8, 4)]);
        }
    }

    #[test]
    fn a_soldier_on_the_exit_leaves_the_door_open_and_the_recruit_stops_beside_it() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        // Keep motion ticking while the trainee walks from the door to the ring.
        b.set_campaign(true);
        for (id, tid, x, y, w, h, hp) in [
            (10u32, "GAPOWR", 6, 2, 2, 2, 750),
            (11u32, "GAPILE", 6, 4, 3, 2, 500),
        ] {
            let unit = Unit {
                id,
                side: SIDE_PLAYER,
                x,
                y,
                hp,
                kind: KIND_BUILDING,
            };
            assert!(b.reinforce_as(unit, 0));
            assert!(b.reserve_structure(id, w, h));
            let techno = rules.get(tid).unwrap();
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(techno.id.clone()),
                    max_hp: Some(techno.strength),
                    sight: Some(techno.sight),
                },
            );
            let _ = configure_techno(&mut b, id, techno);
            if next_id <= id {
                next_id = id + 1;
            }
        }
        // A soldier stands on the tagged exit (7,6). Infantry of one side shares a
        // cell, so this exit stays open. The recruit then looks for a free cell.
        let blocker_id = next_id;
        let blocker = Unit {
            id: blocker_id,
            side: SIDE_PLAYER,
            x: 7,
            y: 6,
            hp: 100,
            kind: KIND_INFANTRY,
        };
        assert!(b.reinforce_as(blocker, 0));
        next_id = next_id.saturating_add(1);

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "E1").is_ok());
        let total = factory.view().1.unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let spawned = b
            .units()
            .iter()
            .filter(|u| u.kind == KIND_INFANTRY && u.id > blocker_id)
            .max_by_key(|u| u.id)
            .expect("infantry spawned");
        // Born behind the tagged exit, at (7,5).
        assert_eq!(
            (spawned.x, spawned.y),
            (7, 5),
            "the soldier outside moved the doorway"
        );
        assert!(
            factory
                .doorway_births
                .iter()
                .any(|&(id, x, y)| id == spawned.id && (x, y) == (7, 5)),
            "doorway birth must record the real door"
        );
        let id = spawned.id;
        for _ in 0..16 {
            b.tick();
        }
        let outside = b.units().iter().find(|u| u.id == id).unwrap();
        assert_ne!(
            (outside.x, outside.y),
            (7, 6),
            "the recruit stops on a free cell"
        );
        // The free cells next to the doorway lie in front of the building.
        assert_eq!(
            outside.y, 6,
            "the recruit must stop in front of the building, got {},{}",
            outside.x, outside.y
        );
        assert!(
            matches!(outside.x, 6 | 8),
            "a cell next to the soldier, got {},{}",
            outside.x,
            outside.y
        );
        assert!(
            !b.spawn_cell_open(7, 5, 0),
            "door must remain part of the building"
        );
    }

    #[test]
    fn recruits_in_a_row_all_start_at_the_door_and_take_separate_cells() {
        // None of them moves on. Each one starts at the doorway, leaves through the
        // tagged exit and scatters to a free cell of the nearest ring.
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        for (id, tid, x, y, w, h, hp) in [
            (10u32, "GAPOWR", 6, 2, 2, 2, 750),
            (11u32, "GAPILE", 6, 4, 3, 2, 500),
        ] {
            let unit = Unit {
                id,
                side: SIDE_PLAYER,
                x,
                y,
                hp,
                kind: KIND_BUILDING,
            };
            assert!(b.reinforce_as(unit, 0));
            assert!(b.reserve_structure(id, w, h));
            let techno = rules.get(tid).unwrap();
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(techno.id.clone()),
                    max_hp: Some(techno.strength),
                    sight: Some(techno.sight),
                },
            );
            let _ = configure_techno(&mut b, id, techno);
            if next_id <= id {
                next_id = id + 1;
            }
        }
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.rally_of(11), Some((7, 6)));
        for _ in 0..3 {
            assert!(factory.build(&mut b, "E1").is_ok());
        }
        let mut births = Vec::new();
        let mut exit_cells = Vec::new();
        for _ in 0..3 {
            let total = factory.view().1.expect("queued").total;
            for _ in 0..total {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            let spawned = b
                .units()
                .iter()
                .filter(|u| u.kind == KIND_INFANTRY)
                .max_by_key(|u| u.id)
                .expect("trainee");
            assert_eq!(
                (spawned.x, spawned.y),
                (7, 5),
                "each trainee must birth on the door, got {},{}",
                spawned.x,
                spawned.y
            );
            assert!(
                factory
                    .doorway_births
                    .iter()
                    .any(|&(id, x, y)| id == spawned.id && (x, y) == (7, 5)),
                "doorway birth for {}",
                spawned.id
            );
            let born_id = spawned.id;
            births.push(born_id);
            // Clear noted births between exits so the next spawn's note is visible.
            factory.doorway_births.clear();
            // The next one is admitted once this recruit has finished its step out.
            for _ in 0..40 {
                b.tick();
            }
            let settled = b.units().iter().find(|u| u.id == born_id).unwrap();
            exit_cells.push((settled.x, settled.y));
            // It stays where it stopped, so the next one needs another cell.
            b.stop(&[born_id]);
        }
        assert_eq!(births.len(), 3);
        assert_eq!(factory.assigned_rally(11), None);
        assert_eq!(
            exit_cells[0],
            (6, 6),
            "frame zero takes the first free outer spot"
        );
        exit_cells.sort_unstable();
        assert_eq!(
            exit_cells,
            [(6, 6), (7, 6), (8, 6)],
            "fill all adjacent cells without overlap"
        );
        assert!(
            !b.spawn_cell_open(7, 5, 0),
            "door remains the barracks footprint"
        );
        assert_eq!(
            factory.rally_of(11),
            Some((7, 6)),
            "default rally unchanged"
        );
    }

    #[test]
    fn trained_jumpjets_take_off_from_the_door_and_release_the_infantry_queue() {
        use rera21_sim::battle::{MOBILITY_FLY, MOBILITY_LAND, OrderTarget};

        let mut data = allied_rules_sections();
        data.get_mut("InfantryTypes")
            .unwrap()
            .push(("1".into(), "AIRFOOT".into()));
        data.extend(sections(&[(
            "AIRFOOT",
            &[
                ("Strength", "125"),
                ("Cost", "600"),
                ("Speed", "9"),
                ("TechLevel", "3"),
                ("Owner", "Americans"),
                ("Prerequisite", "GAPILE"),
                ("JumpJet", "yes"),
                ("Locomotor", "Jumpjet"),
                ("MovementZone", "Fly"),
                ("SpeedType", "Hover"),
                ("ConsideredAircraft", "yes"),
                ("JumpjetHeight", "500"),
                ("JumpjetClimb", "20"),
                ("JumpjetSpeed", "30"),
                ("BalloonHover", "yes"),
            ],
        )]));
        let rules = Rules::new(&data);
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        for tid in ["AIRFOOT", "AIRFOOT", "AIRFOOT", "E1"] {
            factory.build(&mut b, tid).unwrap();
        }
        let first = next_id;
        let ticks = factory.view().1.unwrap().total;
        for _ in 0..ticks {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(next_id, first + 1);
        let trainee = *b.units().last().unwrap();
        assert_eq!((trainee.x, trainee.y, trainee.kind), (7, 5, KIND_INFANTRY));
        assert_eq!(b.air_height(first), 0);
        assert!(b.spawn_cell_open(7, 5, MOBILITY_FLY));
        assert!(factory.doorway_births.is_empty());
        assert!(factory.set_rally(11, 12, 12));
        // Without a movement pass the first trainee still holds the producer.
        let paid = b.credits() + 600;
        for _ in 0..ticks {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(next_id, first + 1);
        assert_eq!(b.credits(), paid, "the refused trainee is refunded");
        for _ in 0..4 {
            b.tick();
        }
        assert!((1..500).contains(&b.air_height(first)));
        assert!(!b.spawn_cell_open(7, 5, MOBILITY_FLY));
        for _ in 0..150 {
            b.tick();
        }
        assert_eq!(b.air_height(first), 500);
        let hover = *b.units().last().unwrap();
        assert_eq!(hover.x.abs_diff(7).max(hover.y.abs_diff(5)), 1);
        assert!(!b.spawn_cell_open(7, 5, MOBILITY_LAND));
        assert!(b.spawn_cell_open(7, 5, MOBILITY_FLY));
        for _ in 0..ticks {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let second = first + 1;
        assert_eq!(next_id, second + 1);
        assert_eq!(b.credits(), paid);
        assert_eq!(
            b.player_order_target(second),
            Some(OrderTarget::Move { x: 12, y: 12 })
        );
        assert_eq!(b.unit_order_depth(second), 0);
        for _ in 0..180 {
            b.tick();
        }
        let flyer = *b.units().last().unwrap();
        assert_eq!((flyer.x, flyer.y, b.air_height(second)), (12, 12, 500));
        factory.reset_rally(11, 7, 6);
        assert_eq!(factory.rallies.assigned(11), None);
        let ticks = factory.view().1.unwrap().total;
        for _ in 0..ticks {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.view().1.is_none());
        assert_eq!(factory.doorway_births, [(second + 1, 7, 5)]);
    }

    #[test]
    fn a_teleporting_recruit_leaves_the_doorway_straight_for_the_rally() {
        let mut data = allied_rules_sections();
        data.get_mut("InfantryTypes")
            .unwrap()
            .push(("1".into(), "WARPER".into()));
        data.extend(sections(&[(
            "WARPER",
            &[
                ("Strength", "125"),
                ("Cost", "600"),
                ("Speed", "4"),
                ("TechLevel", "3"),
                ("Owner", "Americans"),
                ("Prerequisite", "GAPILE"),
                ("Teleporter", "yes"),
                ("Locomotor", "{4A582747-9839-11d1-B709-00A024DDAFD1}"),
                ("MovementZone", "Infantry"),
            ],
        )]));
        let rules = Rules::new(&data);
        for rally in [Some((12, 12)), None] {
            let (mut b, mut meta, mut next_id) = yard_battle();
            b.set_campaign(true);
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "GAPILE",
                (6, 4),
            );
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            if let Some((x, y)) = rally {
                assert!(factory.set_rally(11, x, y));
            }
            let id = barracks_release(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                rules.get("WARPER").unwrap(),
                11,
                SIDE_PLAYER,
                RecruitOrders::Rally(Some(&factory.rallies)),
                &mut Vec::new(),
            )
            .unwrap();
            let mut cells = vec![(7, 5)];
            for _ in 0..200 {
                b.tick();
                let u = live_unit(&b, id).unwrap();
                if cells.last() != Some(&(u.x, u.y)) {
                    cells.push((u.x, u.y));
                }
            }
            assert_eq!(cells.len(), 2, "one jump: {cells:?}");
            match rally {
                Some(cell) => assert_eq!(cells[1], cell),
                None => assert_eq!(cells[1].1, 6, "in front of the building: {cells:?}"),
            }
        }
    }

    /// A field with barracks of a computer house at the given cells.
    fn computer_camp(rules: &Rules, sites: &[(i32, i32)]) -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let pile = rules.get("GAPILE").unwrap();
        let ids: Vec<u32> = (2..).take(sites.len()).collect();
        let mut units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 36,
            y: 36,
            hp: 1000,
            kind: KIND_BUILDING,
        }];
        let mut meta = HashMap::new();
        for (&id, &(x, y)) in ids.iter().zip(sites) {
            units.push(Unit {
                id,
                side: 1,
                x,
                y,
                hp: pile.strength,
                kind: KIND_BUILDING,
            });
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(pile.id.clone()),
                    max_hp: Some(pile.strength),
                    sight: Some(4),
                },
            );
        }
        let next_id = units.len() as u32 + 1;
        let mut b = Battle::new(40, 40, units, vec![false; 1600]);
        assert!(b.set_skirmish_seats([(SIDE_PLAYER, 1, false), (1, 2, true)]));
        b.set_base_ai(true);
        for &id in &ids {
            assert!(b.reserve_structure(id, 3, 2));
        }
        (b, meta, next_id)
    }

    fn train_for_computer(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        base: Option<HomeBase>,
    ) -> Result<(u32, (i32, i32)), &'static str> {
        let mut births = Vec::new();
        let e1 = rules.get("E1").unwrap();
        release_computer_product(b, rules, meta, next_id, e1, 1, base, &mut births, &mut None).map(
            |id| {
                assert_eq!(births.len(), 1);
                assert_eq!(births[0].0, id);
                (id, (births[0].1, births[0].2))
            },
        )
    }

    #[test]
    fn recruits_of_a_computer_house_spread_over_its_base_and_keep_the_door_free() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = computer_camp(&rules, &[(18, 18)]);
        let base = HomeBase {
            centre: (21, 21),
            radius: 0x200,
        };
        let mut recruits = Vec::new();
        for _ in 0..24 {
            let (id, _) = train_for_computer(&mut b, &rules, &mut meta, &mut next_id, Some(base))
                .expect("no recruit is in the way of the next one");
            recruits.push(id);
            for _ in 0..60 {
                b.tick();
            }
        }
        for _ in 0..200 {
            b.tick();
        }
        let mut cells: Vec<_> = recruits
            .iter()
            .map(|&id| live_unit(&b, id).map(|u| (u.x, u.y)).unwrap())
            .collect();
        for &(x, y) in &cells {
            let (dx, dy) = (x - base.centre.0, y - base.centre.1);
            assert!(
                dx * dx + dy * dy <= 36,
                "{x},{y} is far from {:?}",
                base.centre
            );
        }
        cells.sort_unstable();
        cells.dedup();
        // Two of them can head for the same free cell before either is there.
        assert!(cells.len() + 3 > recruits.len(), "spread out: {cells:?}");
    }

    #[test]
    fn another_barracks_of_a_computer_house_delivers_when_the_first_is_closed() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = computer_camp(&rules, &[(4, 4), (20, 20)]);
        let close = |b: &mut Battle, next_id: &mut u32, (x0, y0): (i32, i32)| {
            for (x, y) in (y0 - 1..=y0 + 2).flat_map(|y| (x0 - 1..=x0 + 3).map(move |x| (x, y))) {
                if b.spawn_cell_open(x, y, 0) {
                    let wall = Unit {
                        id: *next_id,
                        side: 1,
                        x,
                        y,
                        hp: 300,
                        kind: KIND_VEHICLE,
                    };
                    assert!(b.reinforce_exact(wall, 0));
                    *next_id += 1;
                }
            }
        };
        close(&mut b, &mut next_id, (4, 4));
        let base = Some(HomeBase {
            centre: (30, 8),
            radius: 0x200,
        });
        let (_, door) = train_for_computer(&mut b, &rules, &mut meta, &mut next_id, base).unwrap();
        assert_eq!(door, (21, 21));
        // The first one is still closed, and the second one is seeing off its
        // recruit. The next one can wait for that.
        assert_eq!(
            train_for_computer(&mut b, &rules, &mut meta, &mut next_id, base),
            Err(EXIT_BUSY)
        );
        for _ in 0..400 {
            b.tick();
        }
        close(&mut b, &mut next_id, (20, 20));
        assert_eq!(
            train_for_computer(&mut b, &rules, &mut meta, &mut next_id, base),
            Err(EXIT_SEALED)
        );
    }

    #[test]
    fn a_barracks_without_a_reserved_foundation_still_delivers() {
        let rules = allied_rules();
        for side in [SIDE_PLAYER, 1] {
            let mut ground = vec![false; 1600];
            ground[19 * 40 + 18] = true;
            let mut b = Battle::new(40, 40, Vec::new(), ground);
            b.set_campaign(true);
            let (mut meta, mut next_id) = (HashMap::new(), 1);
            let producer = spawn_named_exact_side(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                "GAPILE",
                (18, 18),
                side,
            )
            .unwrap();
            assert!(
                !b.reserve_structure(producer, 3, 2),
                "a rock lies under the building"
            );
            let orders = if side == SIDE_PLAYER {
                RecruitOrders::Rally(None)
            } else {
                RecruitOrders::Guard(None)
            };
            let mut births = Vec::new();
            let e1 = rules.get("E1").unwrap();
            for _ in 0..3 {
                let id = barracks_release(
                    &mut b,
                    &rules,
                    &mut meta,
                    &mut next_id,
                    e1,
                    producer,
                    side,
                    orders,
                    &mut births,
                )
                .unwrap();
                let u = live_unit(&b, id).unwrap();
                assert_eq!((u.x, u.y), (19, 20), "outside, at the tagged exit");
                for _ in 0..60 {
                    b.tick();
                }
            }
            assert!(births.is_empty(), "nobody walks through a wall");
        }
    }

    #[test]
    fn occupied_door_refunds_the_next_trainee_without_rim_teleport() {
        // Trainee still stacked on the door: the next one must not Exact-spawn onto
        // a south-ring cell (presentation would read as a flash). Its cost returns.
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        for (id, tid, x, y, w, h, hp) in [
            (10u32, "GAPOWR", 6, 2, 2, 2, 750),
            (11u32, "GAPILE", 6, 4, 3, 2, 500),
        ] {
            let unit = Unit {
                id,
                side: SIDE_PLAYER,
                x,
                y,
                hp,
                kind: KIND_BUILDING,
            };
            assert!(b.reinforce_as(unit, 0));
            assert!(b.reserve_structure(id, w, h));
            let techno = rules.get(tid).unwrap();
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(techno.id.clone()),
                    max_hp: Some(techno.strength),
                    sight: Some(techno.sight),
                },
            );
            let _ = configure_techno(&mut b, id, techno);
            if next_id <= id {
                next_id = id + 1;
            }
        }
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "E1").is_ok());
        assert!(factory.build(&mut b, "E1").is_ok());
        let total = factory.view().1.expect("queued").total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let first = b
            .units()
            .iter()
            .filter(|u| u.kind == KIND_INFANTRY)
            .max_by_key(|u| u.id)
            .expect("first trainee")
            .id;
        assert_eq!(
            b.units().iter().find(|u| u.id == first).map(|u| (u.x, u.y)),
            Some((7, 5)),
            "first still on the door before walking"
        );
        // Force the second job ready while the door is still held.
        {
            let job = factory.tabs[Q_INFANTRY].head_mut().expect("second job");
            job.remaining = 0;
        }
        let before = b.units().len();
        let credits = b.credits();
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(
            b.units().len(),
            before,
            "blocked door must not spawn a rim twin"
        );
        assert!(
            factory.view().1.is_none(),
            "the producer makes a single attempt"
        );
        assert_eq!(b.credits(), credits + rules.get("E1").unwrap().cost);
        assert!(
            !b.units().iter().any(|u| u.kind == KIND_INFANTRY
                && u.id != first
                && matches!((u.x, u.y), (6 | 8, 6))),
            "no Exact teleport onto the south ring"
        );
    }

    #[test]
    fn rejection_keeps_job_and_low_power_slows() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        // Seed a draining building so tick→refresh keeps drain > output.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.power.drain > factory.power.output);
        assert!(!factory.control_powered());
        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        // Far away / non-adjacent place while not ready.
        assert_eq!(
            factory.place(&mut b, &rules, &mut meta, &mut next_id, 14, 14),
            Err("not_ready")
        );
        assert!(factory.view().1.is_some());

        let rem0 = factory.view().1.unwrap().remaining;
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let rem1 = factory.view().1.unwrap().remaining;
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let rem2 = factory.view().1.unwrap().remaining;
        // One of the two ticks is skipped → net -1.
        assert_eq!(rem0 - rem1 + rem1 - rem2, 1);
        assert!(rem0 - rem2 == 1);
    }

    #[test]
    fn serde_catalog_uses_camel_case() {
        let card = Card {
            type_id: "GAPOWR".into(),
            kind: 2,
            tab: 0,
            cost: 800,
            ticks: 15,
            w: 2,
            h: 2,
            unlocked: true,
            enabled: true,
            water_bound: false,
            adjacent: 1,
        };
        let json = serde_json::to_value(&card).unwrap();
        assert!(json.get("typeId").is_some());
        assert!(json.get("type_id").is_none());
        assert!(json.get("waterBound").is_none());
        assert!(json.get("adjacent").is_none());
        let yard = Card {
            type_id: "GAYARD".into(),
            kind: 2,
            tab: 0,
            cost: 1000,
            ticks: 15,
            w: 4,
            h: 4,
            unlocked: true,
            enabled: true,
            water_bound: true,
            adjacent: 12,
        };
        let yard_json = serde_json::to_value(&yard).unwrap();
        assert_eq!(yard_json["waterBound"], true);
        assert_eq!(yard_json["adjacent"], 12);
        let power = Power {
            output: 200,
            drain: 50,
        };
        let json = serde_json::to_value(&power).unwrap();
        assert_eq!(json["output"], 200);
        assert_eq!(json["drain"], 50);
    }

    #[test]
    fn prerequisite_aliases_and_foundation_helpers() {
        assert!(classic_prereq_satisfied(&["GAPOWR".into()], "POWER", false));
        assert!(classic_prereq_satisfied(&["NANRCT".into()], "POWER", false));
        assert!(!classic_prereq_satisfied(
            &["GACNST".into()],
            "POWER",
            false
        ));
        assert!(classic_prereq_satisfied(
            &["GAPILE".into()],
            "BARRACKS",
            false
        ));
        assert!(classic_prereq_satisfied(
            &["NAHAND".into()],
            "BARRACKS",
            false
        ));
        assert!(!classic_prereq_satisfied(
            &["NABRCK".into()],
            "BARRACKS",
            false
        ));
        assert!(classic_prereq_satisfied(
            &["GAWEAP".into()],
            "FACTORY",
            false
        ));
        assert!(classic_prereq_satisfied(&["GAAIRC".into()], "RADAR", false));
        assert!(classic_prereq_satisfied(&["NAPSIS".into()], "RADAR", false));
        assert!(!classic_prereq_satisfied(
            &["GARADR".into()],
            "RADAR",
            false
        ));
        assert!(!classic_prereq_satisfied(
            &["YARADR".into()],
            "RADAR",
            false
        ));
        assert!(classic_prereq_satisfied(&["GAREFN".into()], "PROC", false));
        // Vehicle id in the building owned list must not unlock PROC by itself.
        assert!(!classic_prereq_satisfied(&["SMIN".into()], "PROC", false));
        assert!(classic_prereq_satisfied(&[], "PROC", true));
        assert_eq!(foundation_of("GACNST", 2), (4, 4));
        assert_eq!(foundation_of("NACNST", 2), (4, 4));
        assert_eq!(foundation_of("YACNST", 2), (4, 4));
        assert_eq!(foundation_of("GAPOWR", 2), (2, 2));
        assert_eq!(foundation_of("YAPOWR", 2), (2, 2));
        assert_eq!(foundation_of("NAPOWR", 2), (3, 2));
        assert_eq!(foundation_of("GAPILE", 2), (3, 2));
        assert_eq!(foundation_of("NAHAND", 2), (2, 2));
        assert_eq!(foundation_of("YABRCK", 2), (2, 3));
        assert_eq!(foundation_of("GAWEAP", 2), (5, 3));
        assert_eq!(foundation_of("GAYARD", 2), (4, 4));
        assert_eq!(foundation_of("NAYARD", 2), (4, 4));
        assert_eq!(foundation_of("YAYARD", 2), (4, 4));
        assert_eq!(foundation_of("GAREFN", 2), (4, 3));
        assert_eq!(foundation_of("YAREFN", 2), (2, 2));
        assert_eq!(foundation_of("GAAIRC", 2), (3, 2));
        assert_eq!(foundation_of("AMRADR", 2), (3, 2));
        assert_eq!(foundation_of("NARADR", 2), (2, 2));
        assert_eq!(foundation_of("GATECH", 2), (3, 2));
        assert_eq!(foundation_of("NATECH", 2), (3, 3));
        assert_eq!(foundation_of("YAPSYT", 2), (3, 3));
        assert_eq!(foundation_of("NANRCT", 2), (4, 4));
        assert_eq!(foundation_of("YAGRND", 2), (3, 3));
        assert_eq!(foundation_of("NASAM", 2), (1, 1));
        assert_eq!(foundation_of("ATESLA", 2), (1, 1));
        assert_eq!(foundation_of("NAFLAK", 2), (1, 1));
        assert_eq!(foundation_of("TESLA", 2), (1, 1));
        assert_eq!(foundation_of("YAGGUN", 2), (1, 1));
        assert_eq!(foundation_of("E1", 0), (1, 1));
        assert!(rects_adjacent((0, 0, 2, 2), (2, 0, 2, 2)));
        assert!(!rects_adjacent((0, 0, 1, 1), (3, 3, 1, 1)));
    }

    fn faction_core_rules(faction: u8) -> Rules {
        match faction {
            1 => Rules::new(&sections(&[
                (
                    "BuildingTypes",
                    &[
                        ("0", "NACNST"),
                        ("1", "NAPOWR"),
                        ("2", "NAHAND"),
                        ("3", "NAREFN"),
                        ("4", "NAWEAP"),
                    ],
                ),
                ("VehicleTypes", &[("0", "HTNK")]),
                (
                    "NACNST",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "5000"),
                        ("Factory", "BuildingType"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "-1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAPOWR",
                    &[
                        ("Strength", "750"),
                        ("Cost", "600"),
                        ("Power", "150"),
                        ("Prerequisite", "NACNST"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAHAND",
                    &[
                        ("Strength", "500"),
                        ("Cost", "500"),
                        ("Power", "-20"),
                        ("Prerequisite", "POWER"),
                        ("Factory", "InfantryType"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAREFN",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-50"),
                        ("Prerequisite", "POWER"),
                        ("Refinery", "yes"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAWEAP",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-30"),
                        ("Prerequisite", "BARRACKS,PROC"),
                        ("Factory", "UnitType"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "2"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "HTNK",
                    &[
                        ("Strength", "400"),
                        ("Cost", "900"),
                        ("Speed", "4"),
                        ("Sight", "6"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "2"),
                    ],
                ),
            ])),
            2 => Rules::new(&sections(&[
                (
                    "BuildingTypes",
                    &[
                        ("0", "YACNST"),
                        ("1", "YAPOWR"),
                        ("2", "YABRCK"),
                        ("3", "YAREFN"),
                        ("4", "YAWEAP"),
                    ],
                ),
                ("VehicleTypes", &[("0", "LTNK")]),
                (
                    "YACNST",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "5000"),
                        ("Factory", "BuildingType"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "-1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAPOWR",
                    &[
                        ("Strength", "750"),
                        ("Cost", "600"),
                        ("Power", "150"),
                        ("Prerequisite", "YACNST"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YABRCK",
                    &[
                        ("Strength", "500"),
                        ("Cost", "500"),
                        ("Power", "-20"),
                        ("Prerequisite", "POWER"),
                        ("Factory", "InfantryType"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAREFN",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-50"),
                        ("Prerequisite", "POWER"),
                        ("Refinery", "yes"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAWEAP",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-30"),
                        ("Prerequisite", "BARRACKS,PROC"),
                        ("Factory", "UnitType"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "2"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "LTNK",
                    &[
                        ("Strength", "300"),
                        ("Cost", "700"),
                        ("Speed", "6"),
                        ("Sight", "6"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "2"),
                    ],
                ),
            ])),
            _ => allied_rules(),
        }
    }

    fn yard_for(_faction: u8, conyard: &str) -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 1000,
            kind: KIND_BUILDING,
        }];
        let mut b = Battle::new(24, 24, units, vec![false; 576]);
        b.set_economy(20_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some(conyard.into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        (b, meta, 2)
    }

    fn seed_building(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        id: u32,
        tid: &str,
        (x, y): (i32, i32),
    ) {
        let techno = rules.get(tid).unwrap();
        let (w, h) = techno_foundation(techno);
        let unit = Unit {
            id,
            side: SIDE_PLAYER,
            x,
            y,
            hp: techno.strength.max(1),
            kind: KIND_BUILDING,
        };
        let mobility = if techno.water_bound {
            MOBILITY_WATER
        } else {
            0
        };
        assert!(b.reinforce_as(unit, mobility));
        assert!(b.reserve_structure(id, w, h));
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(techno.id.clone()),
                max_hp: Some(techno.strength),
                sight: Some(techno.sight),
            },
        );
        let _ = configure_techno(b, id, techno);
        if *next_id <= id {
            *next_id = id + 1;
        }
    }

    #[test]
    fn three_factions_power_proc_barracks_then_factory_tank() {
        // Allied: GACNST → GAPOWR → GAPILE/GAREFN → GAWEAP → MTNK
        {
            let rules = faction_core_rules(0);
            let (mut b, mut meta, mut next_id) = yard_for(0, "GACNST");
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "GAPOWR" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "GAPILE" && !c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "GAREFN" && !c.enabled));
            // Radar id is GAAIRC when rules define it — never the bogus GARADR alias.
            assert!(cat.iter().all(|c| c.type_id != "GARADR"));
            if let Some(t) = rules.get("GAAIRC") {
                assert!(super::catalog::catalog_admits(&rules, 0, t, 10, None, 0));
            }

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "GAPOWR",
                (6, 2),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "GAPILE" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "GAREFN" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "GAWEAP" && !c.enabled));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "GAPILE",
                (6, 4),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                12,
                "GAREFN",
                (9, 2),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "GAWEAP" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "MTNK" && !c.enabled));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                13,
                "GAWEAP",
                (9, 5),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "MTNK" && c.enabled)
            );
        }

        // Soviet: NACNST → NAPOWR → NAHAND/NAREFN → NAWEAP → HTNK
        {
            let rules = faction_core_rules(1);
            let (mut b, mut meta, mut next_id) = yard_for(1, "NACNST");
            let mut factory = Factory::new(1);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "NAPOWR" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "NAHAND"));
            assert!(cat.iter().all(|c| c.type_id != "NABRCK"));
            assert!(cat.iter().any(|c| c.type_id == "NAHAND" && !c.enabled));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "NAPOWR",
                (6, 2),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "NAHAND" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "NAREFN" && c.enabled));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "NAHAND",
                (6, 5),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                12,
                "NAREFN",
                (9, 2),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "NAWEAP" && c.enabled)
            );

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                13,
                "NAWEAP",
                (9, 6),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "HTNK" && c.enabled)
            );
        }

        // Yuri: YACNST → YAPOWR → YABRCK/YAREFN → YAWEAP → LTNK
        {
            let rules = faction_core_rules(2);
            let (mut b, mut meta, mut next_id) = yard_for(2, "YACNST");
            let mut factory = Factory::new(2);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "YAPOWR" && c.enabled));
            // Radar id is NAPSIS when rules define it — never the bogus YARADR alias.
            assert!(cat.iter().all(|c| c.type_id != "YARADR"));
            if let Some(t) = rules.get("NAPSIS") {
                assert!(super::catalog::catalog_admits(&rules, 2, t, 10, None, 0));
            }

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "YAPOWR",
                (6, 2),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "YABRCK" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "YAREFN" && c.enabled));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "YABRCK",
                (6, 4),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                12,
                "YAREFN",
                (9, 2),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "YAWEAP" && c.enabled)
            );

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                13,
                "YAWEAP",
                (9, 5),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "LTNK" && c.enabled)
            );
        }
    }

    #[test]
    fn catalog_house_filter_rejects_cross_faction_and_bogus_radar_ids() {
        use super::catalog::catalog_admits;
        // Each faction core rules: catalog membership follows Owner, not a fixed allowlist.
        for (faction, conyard, own_radar, foreign) in [
            (0u8, "GACNST", "GAAIRC", "NAPSIS"),
            (1u8, "NACNST", "NARADR", "GAAIRC"),
            (2u8, "YACNST", "NAPSIS", "GAAIRC"),
        ] {
            let rules = faction_core_rules(faction);
            let (b, meta, _) = yard_for(faction, conyard);
            let mut factory = Factory::new(faction);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(
                cat.iter()
                    .all(|c| c.type_id != "GARADR" && c.type_id != "YARADR"),
                "bogus radar ids must not appear"
            );
            if rules.get(own_radar).is_some() {
                assert!(
                    cat.iter().any(|c| c.type_id == own_radar),
                    "faction {faction} should list {own_radar}"
                );
            }
            // Foreign faction unit with wrong Owner must not admit.
            if let Some(t) = rules.get(foreign) {
                assert!(
                    !catalog_admits(&rules, faction, t, 10, None, 0)
                        || cat.iter().all(|c| c.type_id != foreign),
                    "foreign {foreign} must not enter faction {faction} catalog"
                );
            }
        }
        // Explicit Owner mismatch: Allied FV never admits for Soviet house.
        let soviet = faction_core_rules(1);
        let allied = Rules::new(&allied_rules_sections());
        if let Some(fv) = allied.get("FV") {
            assert!(!catalog_admits(&allied, 1, fv, 10, None, 0));
        }
        let _ = soviet;
    }

    #[test]
    fn transport_vehicles_appear_only_when_rules_define_them() {
        // Allied allowlist includes FV/BFRT, but catalog skips missing types.
        {
            let rules = allied_rules();
            let (b, meta, _) = yard_battle();
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().all(|c| c.type_id != "FV"));
            assert!(cat.iter().all(|c| c.type_id != "BFRT"));
        }

        let with_transports = Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "GAREFN"),
                    ("4", "GAWEAP"),
                ],
            ),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "FV"), ("2", "BFRT")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "FV",
                &[
                    ("Strength", "200"),
                    ("Cost", "600"),
                    ("Passengers", "1"),
                    ("SizeLimit", "1"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "BFRT",
                &[
                    ("Strength", "600"),
                    ("Cost", "2000"),
                    ("Passengers", "5"),
                    ("SizeLimit", "5"),
                    ("Prerequisite", "GATECH,FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "9"),
                ],
            ),
        ]));
        let (b, meta, _) = yard_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &with_transports, &meta);
        let cat = factory.view().0;
        let fv = cat.iter().find(|c| c.type_id == "FV").expect("FV listed");
        assert_eq!(fv.cost, 600);
        assert_eq!(fv.tab, TAB_VEHICLES);
        assert!(!fv.enabled, "needs factory gate");
        let bfrt = cat
            .iter()
            .find(|c| c.type_id == "BFRT")
            .expect("BFRT listed");
        assert_eq!(bfrt.cost, 2000);
        assert!(!bfrt.enabled);

        // Soviet HTK: listed only when rules define it; keep real prereq/cost.
        let soviet = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "NACNST"), ("1", "NAWEAP")]),
            ("VehicleTypes", &[("0", "HTK")]),
            (
                "NACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "NAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Factory", "UnitType"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "HTK",
                &[
                    ("Strength", "210"),
                    ("Cost", "500"),
                    ("Passengers", "5"),
                    ("SizeLimit", "1"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                    ("TechLevel", "2"),
                ],
            ),
        ]));
        let (b, meta, _) = yard_for(1, "NACNST");
        let mut factory = Factory::new(1);
        factory.refresh(&b, &soviet, &meta);
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "HTK" && c.cost == 500 && !c.enabled)
        );
        // Cross-faction: Allied FV must not appear for Soviets.
        assert!(factory.view().0.iter().all(|c| c.type_id != "FV"));
    }

    /// Extended roster: defenses tab, legal TechLevel/Owner gates, war-factory MCV, credits.
    #[test]
    fn three_factions_extended_roster_defense_mcv_and_gates() {
        // Allied: NASAM/ATESLA on defenses; AMCV from vehicles when FACTORY + credits.
        {
            let rules = Rules::new(&sections(&[
                (
                    "BuildingTypes",
                    &[
                        ("0", "GACNST"),
                        ("1", "GAPOWR"),
                        ("2", "GAPILE"),
                        ("3", "GAREFN"),
                        ("4", "GAWEAP"),
                        ("5", "NASAM"),
                        ("6", "ATESLA"),
                        ("7", "GAPILL"),
                    ],
                ),
                (
                    "InfantryTypes",
                    &[
                        ("0", "E1"),
                        ("1", "GGI"),
                        ("2", "ADOG"),
                        ("3", "GHOST"),
                        ("4", "JUMPJET"),
                        ("5", "TANY"),
                    ],
                ),
                (
                    "VehicleTypes",
                    &[("0", "MTNK"), ("1", "AMCV"), ("2", "SREF"), ("3", "MGTK")],
                ),
                (
                    "GACNST",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "5000"),
                        ("Factory", "BuildingType"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "-1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "GAPOWR",
                    &[
                        ("Strength", "750"),
                        ("Cost", "800"),
                        ("Power", "200"),
                        ("Prerequisite", "GACNST"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "GAPILE",
                    &[
                        ("Strength", "500"),
                        ("Cost", "500"),
                        ("Power", "-20"),
                        ("Prerequisite", "POWER"),
                        ("Factory", "InfantryType"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "GAREFN",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-50"),
                        ("Prerequisite", "POWER"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "GAWEAP",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-30"),
                        ("Prerequisite", "BARRACKS,PROC"),
                        ("Factory", "UnitType"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "2"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NASAM",
                    &[
                        ("Strength", "500"),
                        ("Cost", "1000"),
                        ("Power", "-30"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "4"),
                        ("BuildCat", "Combat"),
                        ("Sight", "5"),
                    ],
                ),
                (
                    "ATESLA",
                    &[
                        ("Strength", "600"),
                        ("Cost", "1500"),
                        ("Power", "-50"),
                        ("Prerequisite", "GATECH"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "6"),
                        ("BuildCat", "Combat"),
                        ("Sight", "5"),
                    ],
                ),
                // Allowlisted but illegal TechLevel → catalog must skip.
                (
                    "GAPILL",
                    &[
                        ("Strength", "400"),
                        ("Cost", "400"),
                        ("Power", "-10"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "-1"),
                        ("BuildCat", "Combat"),
                        ("Sight", "5"),
                    ],
                ),
                (
                    "E1",
                    &[
                        ("Strength", "125"),
                        ("Cost", "200"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "1"),
                    ],
                ),
                (
                    "GGI",
                    &[
                        ("Strength", "100"),
                        ("Cost", "400"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "ADOG",
                    &[
                        ("Strength", "100"),
                        ("Cost", "200"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "1"),
                    ],
                ),
                (
                    "GHOST",
                    &[
                        ("Strength", "125"),
                        ("Cost", "1000"),
                        ("Prerequisite", "GATECH,BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "9"),
                    ],
                ),
                (
                    "JUMPJET",
                    &[
                        ("Strength", "125"),
                        ("Cost", "600"),
                        ("Prerequisite", "BARRACKS,RADAR"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "3"),
                    ],
                ),
                (
                    "TANY",
                    &[
                        ("Strength", "125"),
                        ("Cost", "1500"),
                        ("Prerequisite", "GATECH,BARRACKS"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "9"),
                    ],
                ),
                (
                    "MTNK",
                    &[
                        ("Strength", "300"),
                        ("Cost", "700"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "AMCV",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "3000"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "10"),
                        ("DeploysInto", "GACNST"),
                    ],
                ),
                (
                    "SREF",
                    &[
                        ("Strength", "150"),
                        ("Cost", "1200"),
                        ("Prerequisite", "FACTORY,GATECH"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "8"),
                    ],
                ),
                (
                    "MGTK",
                    &[
                        ("Strength", "200"),
                        ("Cost", "1000"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "British,French,Germans,Americans,Alliance"),
                        ("TechLevel", "6"),
                    ],
                ),
            ]));
            let (mut b, mut meta, mut next_id) = yard_for(0, "GACNST");
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            // Present in rules + Owner + legal TL → listed; missing GATECH keeps ATESLA gated.
            let nasam = cat.iter().find(|c| c.type_id == "NASAM").expect("NASAM");
            assert_eq!(nasam.tab, TAB_DEFENSES);
            assert_eq!((nasam.w, nasam.h), (1, 1));
            assert!(!nasam.enabled);
            let atesla = cat.iter().find(|c| c.type_id == "ATESLA").expect("ATESLA");
            assert_eq!(atesla.tab, TAB_DEFENSES);
            assert_eq!((atesla.w, atesla.h), (1, 1));
            for id in [
                "GGI", "ADOG", "GHOST", "JUMPJET", "TANY", "AMCV", "SREF", "MGTK",
            ] {
                assert!(cat.iter().any(|c| c.type_id == id), "{id} listed");
            }
            // Allowlisted but TechLevel < 0 → absent; cross-faction MCV absent.
            assert!(cat.iter().all(|c| c.type_id != "GAPILL"));
            assert!(cat.iter().all(|c| c.type_id != "SMCV"));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "GAPOWR",
                (6, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "GAPILE",
                (6, 4),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                12,
                "GAREFN",
                (9, 2),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "NASAM" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "GGI" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "ADOG" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "GAWEAP" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "AMCV" && !c.enabled));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                13,
                "GAWEAP",
                (9, 5),
            );
            factory.refresh(&b, &rules, &meta);
            let amcv = factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "AMCV")
                .expect("AMCV");
            assert_eq!(amcv.tab, TAB_VEHICLES);
            assert_eq!(amcv.cost, 3000);
            assert!(amcv.enabled, "war factory + credits unlock AMCV");

            // Credits gate: drop below cost → disabled without losing catalog entry.
            b.set_economy(500);
            factory.refresh(&b, &rules, &meta);
            let amcv = factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "AMCV")
                .unwrap();
            assert!(!amcv.enabled);
            assert_eq!(factory.build(&mut b, "AMCV"), Err("disabled"));
        }

        // Soviet: NANRCT 4×4 power alias, NAFLAK/TESLA defenses, SMCV + APOC.
        {
            let rules = Rules::new(&sections(&[
                (
                    "BuildingTypes",
                    &[
                        ("0", "NACNST"),
                        ("1", "NAPOWR"),
                        ("2", "NAHAND"),
                        ("3", "NAREFN"),
                        ("4", "NAWEAP"),
                        ("5", "NAFLAK"),
                        ("6", "TESLA"),
                        ("7", "NANRCT"),
                    ],
                ),
                (
                    "InfantryTypes",
                    &[
                        ("0", "E2"),
                        ("1", "SHK"),
                        ("2", "FLAKT"),
                        ("3", "DOG"),
                        ("4", "BORIS"),
                    ],
                ),
                (
                    "VehicleTypes",
                    &[("0", "HTNK"), ("1", "SMCV"), ("2", "APOC")],
                ),
                (
                    "NACNST",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "5000"),
                        ("Factory", "BuildingType"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "-1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAPOWR",
                    &[
                        ("Strength", "750"),
                        ("Cost", "600"),
                        ("Power", "150"),
                        ("Prerequisite", "NACNST"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAHAND",
                    &[
                        ("Strength", "500"),
                        ("Cost", "500"),
                        ("Power", "-20"),
                        ("Prerequisite", "POWER"),
                        ("Factory", "InfantryType"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAREFN",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-50"),
                        ("Prerequisite", "POWER"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAWEAP",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-30"),
                        ("Prerequisite", "BARRACKS,PROC"),
                        ("Factory", "UnitType"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "2"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NANRCT",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "1000"),
                        ("Power", "500"),
                        ("Prerequisite", "NATECH"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "6"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "NAFLAK",
                    &[
                        ("Strength", "500"),
                        ("Cost", "1000"),
                        ("Power", "-20"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "4"),
                        ("BuildCat", "Combat"),
                        ("Sight", "5"),
                    ],
                ),
                (
                    "TESLA",
                    &[
                        ("Strength", "600"),
                        ("Cost", "1500"),
                        ("Power", "-75"),
                        ("Prerequisite", "NATECH"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "6"),
                        ("BuildCat", "Combat"),
                        ("Sight", "5"),
                    ],
                ),
                (
                    "E2",
                    &[
                        ("Strength", "125"),
                        ("Cost", "100"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                    ],
                ),
                (
                    "SHK",
                    &[
                        ("Strength", "130"),
                        ("Cost", "500"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "FLAKT",
                    &[
                        ("Strength", "125"),
                        ("Cost", "300"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "DOG",
                    &[
                        ("Strength", "100"),
                        ("Cost", "200"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "1"),
                    ],
                ),
                (
                    "BORIS",
                    &[
                        ("Strength", "200"),
                        ("Cost", "1500"),
                        ("Prerequisite", "NATECH,BARRACKS"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "9"),
                    ],
                ),
                (
                    "HTNK",
                    &[
                        ("Strength", "400"),
                        ("Cost", "900"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "SMCV",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "3000"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "10"),
                        ("DeploysInto", "NACNST"),
                    ],
                ),
                (
                    "APOC",
                    &[
                        ("Strength", "800"),
                        ("Cost", "1750"),
                        ("Prerequisite", "FACTORY,NATECH"),
                        ("Owner", "Russians,Confederation,Africans,Arabs,Latin"),
                        ("TechLevel", "9"),
                    ],
                ),
            ]));
            let (mut b, mut meta, mut next_id) = yard_for(1, "NACNST");
            let mut factory = Factory::new(1);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            let nanrct = cat.iter().find(|c| c.type_id == "NANRCT").expect("NANRCT");
            assert_eq!((nanrct.w, nanrct.h), (4, 4));
            assert_eq!(nanrct.tab, TAB_STRUCTURES);
            let naflak = cat.iter().find(|c| c.type_id == "NAFLAK").expect("NAFLAK");
            assert_eq!(naflak.tab, TAB_DEFENSES);
            assert_eq!((naflak.w, naflak.h), (1, 1));
            let tesla = cat.iter().find(|c| c.type_id == "TESLA").expect("TESLA");
            assert_eq!(tesla.tab, TAB_DEFENSES);
            assert_eq!((tesla.w, tesla.h), (1, 1));
            for id in ["SHK", "FLAKT", "DOG", "BORIS", "SMCV", "APOC"] {
                assert!(cat.iter().any(|c| c.type_id == id), "{id} listed");
            }
            assert!(cat.iter().all(|c| c.type_id != "AMCV"));
            assert!(cat.iter().all(|c| c.type_id != "NASAM"));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "NAPOWR",
                (6, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "NAHAND",
                (6, 5),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                12,
                "NAREFN",
                (9, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                13,
                "NAWEAP",
                (9, 6),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "NAFLAK" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "SHK" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "SMCV" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "APOC" && !c.enabled)); // needs NATECH
            assert!(cat.iter().any(|c| c.type_id == "TESLA" && !c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "NANRCT" && !c.enabled));
            // POWER alias still accepts nuclear reactor ownership.
            assert!(classic_prereq_satisfied(&["NANRCT".into()], "POWER", false));
        }

        // Yuri: YAGGUN 1×1 defense, YAGRND 3×3, PCV + YTNK + BRUTE/VIRUS.
        {
            let rules = Rules::new(&sections(&[
                (
                    "BuildingTypes",
                    &[
                        ("0", "YACNST"),
                        ("1", "YAPOWR"),
                        ("2", "YABRCK"),
                        ("3", "YAREFN"),
                        ("4", "YAWEAP"),
                        ("5", "YAGGUN"),
                        ("6", "YAGRND"),
                    ],
                ),
                (
                    "InfantryTypes",
                    &[("0", "INIT"), ("1", "BRUTE"), ("2", "VIRUS")],
                ),
                (
                    "VehicleTypes",
                    &[("0", "LTNK"), ("1", "YTNK"), ("2", "PCV")],
                ),
                (
                    "YACNST",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "5000"),
                        ("Factory", "BuildingType"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "-1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAPOWR",
                    &[
                        ("Strength", "750"),
                        ("Cost", "600"),
                        ("Power", "150"),
                        ("Prerequisite", "YACNST"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YABRCK",
                    &[
                        ("Strength", "500"),
                        ("Cost", "500"),
                        ("Power", "-20"),
                        ("Prerequisite", "POWER"),
                        ("Factory", "InfantryType"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAREFN",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-50"),
                        ("Prerequisite", "POWER"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAWEAP",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "2000"),
                        ("Power", "-30"),
                        ("Prerequisite", "BARRACKS,PROC"),
                        ("Factory", "UnitType"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "2"),
                        ("Sight", "4"),
                    ],
                ),
                (
                    "YAGGUN",
                    &[
                        ("Strength", "400"),
                        ("Cost", "1000"),
                        ("Power", "-20"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "4"),
                        ("BuildCat", "Combat"),
                        ("Sight", "5"),
                    ],
                ),
                (
                    "YAGRND",
                    &[
                        ("Strength", "800"),
                        ("Cost", "1500"),
                        ("Power", "-40"),
                        ("Prerequisite", "YATECH"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "7"),
                        ("BuildCat", "Combat"),
                        ("Sight", "6"),
                    ],
                ),
                (
                    "INIT",
                    &[
                        ("Strength", "125"),
                        ("Cost", "200"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "1"),
                    ],
                ),
                (
                    "BRUTE",
                    &[
                        ("Strength", "200"),
                        ("Cost", "500"),
                        ("Prerequisite", "BARRACKS"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "VIRUS",
                    &[
                        ("Strength", "100"),
                        ("Cost", "700"),
                        ("Prerequisite", "BARRACKS,YATECH"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "6"),
                    ],
                ),
                (
                    "LTNK",
                    &[
                        ("Strength", "300"),
                        ("Cost", "700"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "2"),
                    ],
                ),
                (
                    "YTNK",
                    &[
                        ("Strength", "300"),
                        ("Cost", "800"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "3"),
                    ],
                ),
                (
                    "PCV",
                    &[
                        ("Strength", "1000"),
                        ("Cost", "3000"),
                        ("Prerequisite", "FACTORY"),
                        ("Owner", "YuriCountry,Yuri"),
                        ("TechLevel", "10"),
                        ("DeploysInto", "YACNST"),
                    ],
                ),
            ]));
            let (mut b, mut meta, mut next_id) = yard_for(2, "YACNST");
            let mut factory = Factory::new(2);
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            let yaggun = cat.iter().find(|c| c.type_id == "YAGGUN").expect("YAGGUN");
            assert_eq!(yaggun.tab, TAB_DEFENSES);
            assert_eq!((yaggun.w, yaggun.h), (1, 1));
            let yagrnd = cat.iter().find(|c| c.type_id == "YAGRND").expect("YAGRND");
            assert_eq!(yagrnd.tab, TAB_DEFENSES);
            assert_eq!((yagrnd.w, yagrnd.h), (3, 3));
            for id in ["BRUTE", "VIRUS", "YTNK", "PCV"] {
                assert!(cat.iter().any(|c| c.type_id == id), "{id} listed");
            }
            assert!(cat.iter().all(|c| c.type_id != "AMCV"));
            assert!(cat.iter().all(|c| c.type_id != "SMCV"));

            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "YAPOWR",
                (6, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "YABRCK",
                (6, 4),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                12,
                "YAREFN",
                (9, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                13,
                "YAWEAP",
                (9, 5),
            );
            factory.refresh(&b, &rules, &meta);
            let cat = factory.view().0;
            assert!(cat.iter().any(|c| c.type_id == "YAGGUN" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "BRUTE" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "YTNK" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "PCV" && c.enabled));
            assert!(cat.iter().any(|c| c.type_id == "VIRUS" && !c.enabled)); // needs YATECH
            assert!(cat.iter().any(|c| c.type_id == "YAGRND" && !c.enabled));
        }
    }

    #[test]
    fn parallel_tabs_pause_resume_and_targeted_cancel() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert!(factory.build(&mut b, "E1").is_ok());
        let queues = factory.queues();
        assert_eq!(queues.len(), 2);
        assert!(queues.iter().any(|q| q.tab == TAB_STRUCTURES));
        assert!(queues.iter().any(|q| q.tab == TAB_INFANTRY));

        // Structures tab capacity 1 → busy; infantry still independent.
        assert_eq!(factory.build(&mut b, "GAREFN"), Err("busy"));

        assert!(factory.pause_build("GAPOWR").is_ok());
        assert!(factory.pause_build("GAPOWR").is_ok()); // idempotent
        let credits = b.credits();
        assert!(factory.build(&mut b, "GAPOWR").is_ok()); // resume, no charge
        assert_eq!(b.credits(), credits);
        assert!(!factory.queues().iter().find(|q| q.tab == 0).unwrap().paused);

        // Queue two infantry, cancel the last matching one.
        assert!(factory.build(&mut b, "E1").is_ok());
        let before = b.credits();
        assert!(factory.cancel_type(&mut b, "E1").is_ok());
        assert_eq!(b.credits(), before + 200);
        let inf = factory.queues().into_iter().find(|q| q.tab == 2).unwrap();
        assert_eq!(inf.items, vec!["E1".to_string()]);
    }

    #[test]
    fn ready_projection_prefers_ready_over_lower_tab() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert!(factory.build(&mut b, "E1").is_ok());
        assert!(factory.pause_build("E1").is_ok()); // hold infantry while structure finishes
        let power_total = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == 0)
            .unwrap()
            .head
            .total;
        for _ in 0..power_total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let (_, cur, _) = factory.view();
        let cur = cur.expect("projected");
        assert_eq!(cur.type_id, "GAPOWR");
        assert!(cur.ready);
        // place_type must not touch infantry queue.
        assert!(
            factory
                .place_type(&mut b, &rules, &mut meta, &mut next_id, (8, 2), "GAPOWR")
                .is_ok()
        );
        let inf = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == TAB_INFANTRY)
            .expect("infantry held");
        assert!(inf.paused);
        assert_eq!(inf.items, vec!["E1".to_string()]);
        assert!(factory.queues().iter().all(|q| q.tab != TAB_STRUCTURES));
    }

    #[test]
    fn sell_last_barracks_refunds_queued_infantry() {
        let rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "E1").is_ok());
        let credits = b.credits();
        assert!(factory.sell(&mut b, &rules, &mut meta, 11).is_ok());
        // Half barracks (250) + full E1 refund (200).
        assert_eq!(b.credits(), credits + 250 + 200);
        assert!(factory.queues().iter().all(|q| q.tab != TAB_INFANTRY));
    }

    #[test]
    fn refresh_after_tech_change_disables_unlocks_and_refunds_orphans() {
        let mut rules = allied_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "E1" && c.enabled),
            "E1 gated on with power + barracks"
        );
        assert!(factory.build(&mut b, "E1").is_ok());
        let credits = b.credits();

        // Tech disable alone must not rebuild on ordinary refresh (owned unchanged).
        assert!(rules.set_object_tech_level("E1", -1));
        factory.refresh(&b, &rules, &meta);
        assert!(
            factory.queues().iter().any(|q| q.tab == TAB_INFANTRY),
            "ordinary refresh keeps queue when ownership is unchanged"
        );
        assert!(
            factory.view().0.iter().any(|c| c.type_id == "E1"),
            "ordinary refresh must not force catalog rebuild"
        );

        // Forced path rebuilds catalog, purges orphan E1, refunds paid once.
        factory.refresh_after_tech_change(&b, &rules, &meta);
        assert!(factory.view().0.iter().all(|c| c.type_id != "E1"));
        assert!(factory.queues().iter().all(|q| q.tab != TAB_INFANTRY));
        let _ = factory.cancel(&mut b); // flush deferred orphan refund
        assert_eq!(b.credits(), credits + 200);

        // Unlock restores catalog entry without needing new buildings.
        assert!(rules.set_object_tech_level("E1", 1));
        factory.refresh_after_tech_change(&b, &rules, &meta);
        let e1 = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "E1")
            .expect("E1 unlocked");
        assert!(e1.enabled);

        // Repeat same level + refresh_after is idempotent (no extra refund).
        let credits_mid = b.credits();
        assert!(!rules.set_object_tech_level("E1", 1));
        factory.refresh_after_tech_change(&b, &rules, &meta);
        let _ = factory.cancel(&mut b);
        assert_eq!(b.credits(), credits_mid);
    }

    fn naval_rules() -> Rules {
        Rules::new(&naval_rules_sections())
    }

    /// Water map with land strip on the left and a water basin for yards/ships.
    fn naval_battle() -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let w = 24i32;
        let h = 24i32;
        let units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 1000,
            kind: KIND_BUILDING,
        }];
        let mut b = Battle::new(w, h, units, vec![false; (w * h) as usize]);
        let mut water = vec![false; (w * h) as usize];
        let voids = vec![false; (w * h) as usize];
        // Land through x=8 so GAPILE(6,4) 3×2 stays dry; water from x>=9 keeps
        // dock (10,2) and its Chebyshev-1 exit ring wet.
        for y in 0..h {
            for x in 9..w {
                water[(y * w + x) as usize] = true;
            }
        }
        b.set_surfaces(water, voids);
        b.set_economy(20_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        (b, meta, 2)
    }

    #[test]
    fn shipyard_gates_independent_of_war_factory_and_techno_foundation() {
        let rules = naval_rules();
        let gayard = rules.get("GAYARD").expect("GAYARD");
        assert!(gayard.water_bound);
        assert_eq!(gayard.adjacent, 12);
        assert_eq!(techno_foundation(gayard), (4, 4));
        assert!(needs_shipyard(rules.get("DEST").unwrap()));
        assert!(needs_shipyard(rules.get("SAPC").unwrap()));
        assert!(!needs_shipyard(rules.get("MTNK").unwrap()));

        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            12,
            "GAREFN",
            (2, 6),
        );

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let dest = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "DEST")
            .expect("DEST listed");
        assert!(!dest.enabled, "ship needs yard, not land factories alone");
        let mtnk = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "MTNK")
            .expect("MTNK listed");
        assert!(!mtnk.enabled, "tank still needs war factory");

        // Place shipyard on water within Adjacent=12 of own base.
        assert!(b.can_place_water(10, 2, 4, 4));
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAYARD",
            (10, 2),
        );
        factory.refresh(&b, &rules, &meta);
        let dest = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "DEST")
            .unwrap();
        assert!(dest.enabled, "yard unlocks ships without GAWEAP");
        assert_eq!(dest.tab, TAB_VEHICLES);
        let mtnk = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "MTNK")
            .unwrap();
        assert!(!mtnk.enabled, "yard must not unlock land tanks");

        let yard_card = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAYARD")
            .unwrap();
        assert!(yard_card.water_bound);
        assert_eq!(yard_card.adjacent, 12);
        assert_eq!(yard_card.w, 4);
        assert_eq!(yard_card.h, 4);
    }

    #[test]
    fn ship_exits_water_ring_and_passes_moored_ships() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAYARD",
            (10, 2),
        );
        // Building without meta must not abort factory lookup.
        let ghost = Unit {
            id: 99,
            side: SIDE_PLAYER,
            x: 0,
            y: 0,
            hp: 500,
            kind: KIND_BUILDING,
        };
        assert!(b.reinforce_as(ghost, 0));
        // reinforce_as rejects id <= max; ghost 99 raises max above next_id=21.
        next_id = 100;

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "DEST").is_ok());
        let total = factory.view().1.unwrap().total;
        let before = b.units().len();
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.view().1.is_none(), "ship auto-exits via water_exit");
        assert_eq!(b.units().len(), before + 1);
        let ship = b
            .units()
            .iter()
            .find(|u| meta.get(&u.id).and_then(|m| m.type_id.as_deref()) == Some("DEST"))
            .expect("ship");
        assert_eq!(meta.get(&ship.id).unwrap().type_id.as_deref(), Some("DEST"));
        // Exit sits on the Chebyshev-1 water ring around (10,2) 4×4.
        let (fx, fy, fw, fh) = (10, 2, 4, 4);
        let on_ring = rects_within((ship.x, ship.y, 1, 1), (fx, fy, fw, fh), 1)
            && !((ship.x >= fx && ship.x < fx + fw) && (ship.y >= fy && ship.y < fy + fh));
        assert!(on_ring, "spawn at ring cell {},{}", ship.x, ship.y);
        assert_eq!((ship.x, ship.y), (fx, fy + fh));
        assert_eq!(factory.shipyard_delivery_elapsed(20, b.tick_count()), None);
        assert_eq!(
            factory.shipyard_delivery_elapsed(20, b.tick_count() + 1),
            Some(0)
        );
        assert_eq!(
            factory.shipyard_delivery_elapsed(20, b.tick_count() + 9),
            Some(8)
        );

        // Moored ships fill the ring, so the next DEST starts beyond them.
        assert!(factory.build(&mut b, "DEST").is_ok());
        let total = factory.view().1.unwrap().total;
        seal_water_ring(&mut b, &mut meta, &mut next_id, (fx, fy, fw, fh));
        assert!(b.water_exit(fx, fy, fw, fh).is_none(), "ring sealed");
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.view().1.is_none());
        let ship = b.units().last().unwrap();
        assert_eq!(ship.id, next_id - 1);
        assert_eq!(
            (ship.x, ship.y),
            (fx - 1, fy + fh + 1),
            "first cell of the next ring"
        );
    }

    #[test]
    fn purge_separates_war_factory_and_shipyard_queues() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            12,
            "GAREFN",
            (2, 6),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            13,
            "GAWEAP",
            (2, 10),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAYARD",
            (10, 2),
        );

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        assert!(factory.build(&mut b, "DEST").is_ok());
        let credits = b.credits();

        // Sell shipyard → only DEST refunded; MTNK stays.
        assert!(factory.sell(&mut b, &rules, &mut meta, 20).is_ok());
        let q = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == TAB_VEHICLES)
            .expect("land vehicle remains");
        assert_eq!(q.items, vec!["MTNK".to_string()]);
        assert_eq!(b.credits(), credits + 500 + 1000); // half yard + DEST

        // Rebuild yard, queue DEST, sell war factory → only MTNK refunded.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            21,
            "GAYARD",
            (10, 2),
        );
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "DEST").is_ok());
        let credits = b.credits();
        assert!(factory.sell(&mut b, &rules, &mut meta, 13).is_ok());
        let q = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == TAB_VEHICLES)
            .expect("ship remains");
        assert_eq!(q.items, vec!["DEST".to_string()]);
        assert_eq!(b.credits(), credits + 1000 + 700); // half WEAP + MTNK
    }

    #[test]
    fn place_shipyard_rejects_land_and_accepts_water() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "GAYARD").is_ok());
        let total = factory.view().1.unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.view().1.unwrap().ready);
        assert!(factory.view().1.unwrap().water_bound);
        assert_eq!(factory.view().1.unwrap().adjacent, 12);
        // Land cell near conyard must fail and keep ready head.
        assert_eq!(
            factory.place(&mut b, &rules, &mut meta, &mut next_id, 6, 6),
            Err("cannot_place")
        );
        assert!(factory.view().1.unwrap().ready);
        // Water within Adjacent=12 succeeds.
        assert!(
            factory
                .place(&mut b, &rules, &mut meta, &mut next_id, 10, 2)
                .is_ok()
        );
        assert!(factory.view().1.is_none());
        let yard = b
            .units()
            .iter()
            .find(|u| meta.get(&u.id).and_then(|m| m.type_id.as_deref()) == Some("GAYARD"));
        assert!(yard.is_some());
    }

    #[test]
    fn catalog_includes_faction_naval_roster_when_rules_define_them() {
        let rules = naval_rules();
        let (b, meta, _) = naval_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let cat = factory.view().0;
        for id in ["GAYARD", "DEST", "AEGIS", "DLPH", "CARRIER", "LCRF"] {
            if rules.get(id).is_some() {
                assert!(
                    cat.iter().any(|c| eq_id(&c.type_id, id)),
                    "{id} must appear from rules, not a fixed allowlist"
                );
            }
        }
    }

    #[test]
    fn find_factory_anchor_skips_meta_less_buildings_and_prefers_exit() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        // Two yards with exits: stable minimum id (30) wins over 40.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GAYARD",
            (10, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            40,
            "GAYARD",
            (16, 2),
        );
        // War factory id must exceed yard max (40); 13 would be rejected by reinforce_as.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            50,
            "GAWEAP",
            (2, 10),
        );
        // Meta-less building must not abort (after all seeded ids).
        assert!(b.reinforce_as(
            Unit {
                id: 98,
                side: SIDE_PLAYER,
                x: 0,
                y: 10,
                hp: 100,
                kind: KIND_BUILDING,
            },
            0
        ));
        let dest = rules.get("DEST").unwrap();
        let primary = PrimaryState::default();
        let exit = find_factory_anchor(&b, &meta, &rules, dest, &primary).expect("exit");
        // Min id among yards with exit is 30 → ring around (10,2).
        assert!(
            rects_within((exit.0, exit.1, 1, 1), (10, 2, 4, 4), 1),
            "expected exit near yard 30, got {exit:?}"
        );
        // Land tank anchor stays at war factory when present.
        let tank = rules.get("MTNK").unwrap();
        assert_eq!(
            find_factory_anchor(&b, &meta, &rules, tank, &primary).map(|(x, y, _)| (x, y)),
            Some((2, 10))
        );
        assert_eq!(
            find_factory_anchor(&b, &meta, &rules, dest, &primary).map(|_| ()),
            Some(()),
            "shipyard still resolves with land factory present"
        );
    }

    /// Seal Chebyshev-1 water ring around a dock footprint with naval blockers.
    fn seal_water_ring(
        b: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        (fx, fy, fw, fh): (i32, i32, i32, i32),
    ) {
        let x0 = fx - 1;
        let y0 = fy - 1;
        let x1 = fx + fw;
        let y1 = fy + fh;
        for y in y0..=y1 {
            for x in x0..=x1 {
                if !rects_within((x, y, 1, 1), (fx, fy, fw, fh), 1) {
                    continue;
                }
                if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                    continue;
                }
                if !b.can_place_water(x, y, 1, 1) {
                    continue;
                }
                let id = *next_id;
                let blocker = Unit {
                    id,
                    side: SIDE_PLAYER,
                    x,
                    y,
                    hp: 100,
                    kind: KIND_VEHICLE,
                };
                if b.reinforce_as(blocker, MOBILITY_WATER) {
                    meta.insert(
                        id,
                        UnitMeta {
                            type_id: Some("DEST".into()),
                            max_hp: Some(100),
                            sight: Some(4),
                        },
                    );
                    *next_id = next_id.saturating_add(1);
                }
            }
        }
    }

    #[test]
    fn the_first_shipyard_keeps_launching_behind_moored_ships() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GAYARD",
            (10, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            40,
            "GAYARD",
            (16, 2),
        );
        assert!(b.water_exit(10, 2, 4, 4).is_some());
        assert!(b.water_exit(16, 2, 4, 4).is_some());
        seal_water_ring(&mut b, &mut meta, &mut next_id, (10, 2, 4, 4));
        assert!(b.water_exit(10, 2, 4, 4).is_none(), "min-id yard sealed");
        assert!(
            b.water_exit(16, 2, 4, 4).is_some(),
            "larger yard still open"
        );
        let dest = rules.get("DEST").unwrap();
        let primary = PrimaryState::default();
        let exit = find_factory_anchor(&b, &meta, &rules, dest, &primary).expect("outer berth");
        assert_eq!(
            exit,
            (9, 7, 30),
            "the primary yard launches beyond its ring"
        );
    }

    #[test]
    fn air_covering_water_ring_still_allows_ship_exit() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAYARD",
            (10, 2),
        );
        let (fx, fy, fw, fh) = (10, 2, 4, 4);
        let preferred = b.water_exit(fx, fy, fw, fh).expect("open exit");
        let x0 = fx - 1;
        let y0 = fy - 1;
        let x1 = fx + fw;
        let y1 = fy + fh;
        let mut covered_preferred = false;
        for y in y0..=y1 {
            for x in x0..=x1 {
                if !rects_within((x, y, 1, 1), (fx, fy, fw, fh), 1) {
                    continue;
                }
                if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                    continue;
                }
                // next_id is a local u32 here (unlike seal_water_ring's &mut).
                let id = next_id;
                let flyer = Unit {
                    id,
                    side: SIDE_PLAYER,
                    x,
                    y,
                    hp: 100,
                    kind: KIND_INFANTRY,
                };
                assert!(
                    b.reinforce_as(flyer, rera21_sim::battle::MOBILITY_FLY),
                    "flyer at ({x},{y})"
                );
                meta.insert(
                    id,
                    UnitMeta {
                        type_id: Some("E1".into()),
                        max_hp: Some(100),
                        sight: Some(4),
                    },
                );
                next_id = next_id.saturating_add(1);
                if (x, y) == preferred {
                    covered_preferred = true;
                }
            }
        }
        assert!(covered_preferred, "preferred exit cell must be air-covered");
        assert_eq!(
            b.water_exit(fx, fy, fw, fh),
            Some(preferred),
            "flyers must not seal water exit"
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "DEST").is_ok());
        let total = factory.view().1.unwrap().total;
        let before = b.units().len();
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.view().1.is_none(), "ship exits under air cover");
        assert_eq!(b.units().len(), before + 1);
        let ship = b.units().iter().find(|u| {
            meta.get(&u.id).and_then(|m| m.type_id.as_deref()) == Some("DEST")
                && u.kind == KIND_VEHICLE
        });
        assert!(ship.is_some(), "naval product spawned");
    }

    #[test]
    fn purge_vehicle_orphans_keeps_head_pause_and_progress() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            12,
            "GAREFN",
            (2, 6),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            13,
            "GAWEAP",
            (2, 10),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAYARD",
            (10, 2),
        );

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        assert!(factory.build(&mut b, "DEST").is_ok());
        // Partial progress on the land head, then pause land only.
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(factory.pause_build("MTNK").is_ok());
        let vehicle_qs: Vec<_> = factory
            .queues()
            .into_iter()
            .filter(|q| q.tab == TAB_VEHICLES)
            .collect();
        assert_eq!(vehicle_qs.len(), 2, "land then ship under same HUD tab");
        assert_eq!(vehicle_qs[0].head.type_id, "MTNK");
        assert_eq!(vehicle_qs[1].head.type_id, "DEST");
        assert!(vehicle_qs[0].paused, "land pause is independent");
        assert!(!vehicle_qs[1].paused, "ship must not inherit land pause");
        assert_eq!(vehicle_qs[0].items, vec!["MTNK".to_string()]);
        assert_eq!(vehicle_qs[1].items, vec!["DEST".to_string()]);
        let rem = vehicle_qs[0].head.remaining;
        assert!(rem < vehicle_qs[0].head.total);
        assert!(
            vehicle_qs[1].head.remaining < vehicle_qs[1].head.total,
            "ship advances on its own FIFO"
        );

        // Sell shipyard → DEST refunded; MTNK head pause + remaining must survive.
        assert!(factory.sell(&mut b, &rules, &mut meta, 20).is_ok());
        let after = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == TAB_VEHICLES)
            .expect("land head kept");
        assert_eq!(after.items, vec!["MTNK".to_string()]);
        assert!(after.paused, "kept head must stay paused");
        assert_eq!(after.head.remaining, rem, "partial progress must stay");
        assert_eq!(after.head.type_id, "MTNK");
    }

    #[test]
    fn placement_grants_power_and_tech_once_before_animation_finishes() {
        let rules = allied_buildup_rules();
        assert_eq!(rules.buildup_ticks, 54);
        // Dual camp at construction: player-only yard auto-wins and late reinforce
        // cannot clear winner, so sim ticks (and buildup) would never advance.
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 1000,
                kind: KIND_BUILDING,
            },
            Unit {
                id: 2,
                side: 1,
                x: 14,
                y: 14,
                hp: 240,
                kind: KIND_VEHICLE,
            },
        ];
        let mut b = Battle::new(16, 16, units, vec![false; 256]);
        b.set_economy(10_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GACNST".into()),
                max_hp: Some(1000),
                sight: Some(4),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("MTNK".into()),
                max_hp: Some(300),
                sight: Some(6),
            },
        );
        let _ = b.reserve_structure(1, 4, 4);
        let mut next_id = 3;
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        let (_, cur, _) = factory.view();
        let total = cur.expect("building").total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        // Yard occupies 2..5,2..5 — (6,2) is free adjacent land.
        assert!(
            factory
                .place(&mut b, &rules, &mut meta, &mut next_id, 6, 2)
                .is_ok()
        );

        let power_id = b
            .units()
            .iter()
            .find(|u| u.side == SIDE_PLAYER && u.kind == KIND_BUILDING && u.id != 1)
            .map(|u| u.id)
            .expect("placed power");
        assert_eq!(b.buildup(power_id), Some((0, 54)));
        assert_eq!(b.structure_size(power_id), Some((2, 2)));

        let (catalog, _, power) = factory.view();
        assert_eq!(power.output, 200);
        let pile = catalog.iter().find(|c| c.type_id == "GAPILE").unwrap();
        assert!(pile.enabled);
        assert!(
            factory.build(&mut b, "GAPILE").is_ok(),
            "new tech can be ordered at once"
        );
        assert!(
            factory.cancel(&mut b).is_ok(),
            "release the construction queue"
        );

        for _ in 0..54 {
            b.tick();
            factory.refresh(&b, &rules, &meta);
            assert!(b.buildup(power_id).is_some());
            assert_eq!(factory.power.output, 200);
        }
        b.tick();
        factory.refresh(&b, &rules, &meta);
        assert_eq!(b.buildup(power_id), None);

        let (catalog, _, power) = factory.view();
        assert_eq!(power.output, 200);
        let pile = catalog.iter().find(|c| c.type_id == "GAPILE").unwrap();
        assert!(pile.enabled, "POWER remains unlocked after buildup");
    }

    #[test]
    fn losing_an_expanding_generator_revokes_both_power_and_prerequisites() {
        let rules = allied_buildup_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GAPOWR",
            (6, 2),
        );
        assert!(b.begin_buildup(30, rules.buildup_ticks));
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.power.output, 200);
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "GAPILE" && c.enabled)
        );
        assert!(b.remove_structure(30));
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.power.output, 0);
        assert!(
            factory
                .view()
                .0
                .iter()
                .all(|c| c.type_id != "GAPILE" || !c.enabled)
        );
    }

    #[test]
    fn place_rejects_without_begin_buildup() {
        let rules = allied_buildup_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        let (_, cur, _) = factory.view();
        let total = cur.expect("building").total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        // Far / non-adjacent cell must fail and leave no buildup entry.
        assert_eq!(
            factory.place(&mut b, &rules, &mut meta, &mut next_id, 14, 14),
            Err("cannot_place")
        );
        assert_eq!(b.units().len(), 1, "failed place must not spawn");
        assert!(b.buildup(1).is_none());
    }

    fn allied_speed_rules() -> Rules {
        let mut map = allied_rules_sections();
        map.insert(
            "General".into(),
            vec![
                ("BuildSpeed".into(), ".7".into()),
                ("MultipleFactory".into(), ".8".into()),
                ("WallBuildSpeedCoefficient".into(), "3".into()),
                ("LowPowerPenaltyModifier".into(), "1".into()),
                ("MinLowPowerProductionSpeed".into(), ".5".into()),
                ("MaxLowPowerProductionSpeed".into(), ".8".into()),
            ],
        );
        Rules::new(&map)
    }

    #[test]
    fn changing_plant_cost_keeps_debt_and_prices_waiting_copies() {
        let mut map = allied_rules_sections();
        map.insert("General".into(), vec![("BuildSpeed".into(), ".7".into())]);
        map.get_mut("GAPOWR").unwrap().extend([
            ("FactoryPlant".into(), "yes".into()),
            ("UnitsCostBonus".into(), ".75".into()),
            ("DefensesCostBonus".into(), ".5".into()),
        ]);
        let rules = Rules::new(&map);
        let (mut b, mut meta, mut next) = yard_battle();
        seed_building(&mut b, &rules, &mut meta, &mut next, 2, "GAWEAP", (8, 2));
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let quote =
            |f: &Factory, id: &str| f.catalog.iter().find(|c| c.type_id == id).unwrap().cost;
        assert_eq!(quote(&factory, "GAREFN"), 2000);
        for _ in 0..2 {
            factory.build(&mut b, "MTNK").unwrap();
        }
        let period = factory.tabs[Q_LAND].head().unwrap().total / 54;
        for _ in 0..period {
            factory.tick(&mut b, &rules, &mut meta, &mut next);
        }
        factory.pause_build("MTNK").unwrap();
        let paid = 10_000 - b.credits();
        assert!(paid > 0 && paid < 175);
        seed_building(&mut b, &rules, &mut meta, &mut next, 3, "GAPOWR", (2, 9));
        factory.refresh(&b, &rules, &meta);
        assert_eq!(quote(&factory, "MTNK"), 525);
        assert_eq!(quote(&factory, "CMIN"), 1050);
        assert_eq!(quote(&factory, "GAREFN"), 1650);
        assert_eq!(quote(&factory, "GAPILL"), 200);
        assert_eq!(factory.tabs[Q_LAND].items[0].cost, 700);
        assert_eq!(factory.tabs[Q_LAND].items[1].cost, 525);
        assert_eq!(factory.tabs[Q_LAND].items[0].billing.paid(), paid);
        factory.cancel_type(&mut b, "MTNK").unwrap();
        assert_eq!(b.credits(), 10_000 - paid);
        factory.cancel_type_all(&mut b, "MTNK").unwrap();
        assert_eq!(b.credits(), 10_000 - 175);

        factory.build(&mut b, "MTNK").unwrap();
        factory.tick(&mut b, &rules, &mut meta, &mut next);
        factory.pause_build("MTNK").unwrap();
        assert!(b.remove_structure(3));
        factory.refresh(&b, &rules, &meta);
        assert_eq!(quote(&factory, "MTNK"), 700);
        factory.cancel(&mut b).unwrap();
        assert_eq!(b.credits(), 10_000);
    }

    #[test]
    fn progressive_no_money_order_pause_cancel_and_refund() {
        let rules = allied_speed_rules();
        assert!(rules.build_rate.is_some());
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_economy(0);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        let power = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPOWR")
            .expect("GAPOWR");
        assert!(power.enabled, "progressive path enables without full cash");
        assert_eq!(power.ticks, 486);

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert_eq!(b.credits(), 0, "enqueue must not pre-charge");
        let (_, cur, _) = factory.view();
        let cur = cur.expect("queued");
        assert_eq!(cur.total, 486);
        assert!(!cur.ready);

        for _ in 0..10 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(b.credits(), 0);
        let head = factory.tabs[TAB_STRUCTURES as usize].head().unwrap();
        assert_eq!(head.billing.paid(), 0);
        assert!(!head.ready);

        b.grant(50);
        for _ in 0..8 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let paid_after = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid_after > 0);
        assert!(paid_after < 800);
        let credits_mid = b.credits();

        assert!(factory.pause_build("GAPOWR").is_ok());
        for _ in 0..20 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let head = factory.tabs[TAB_STRUCTURES as usize].head().unwrap();
        assert_eq!(head.billing.paid(), paid_after, "pause must not charge");
        assert_eq!(b.credits(), credits_mid);

        assert!(factory.build(&mut b, "GAPOWR").is_ok(), "resume");
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let paid_more = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid_more >= paid_after);

        let before_cancel = b.credits();
        let refund = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(factory.cancel(&mut b).is_ok());
        assert_eq!(b.credits(), before_cancel + refund);
        assert!(refund < 800);
        assert!(factory.view().1.is_none());
    }

    #[test]
    fn progressive_low_power_slows_without_skip_tick() {
        let rules = allied_speed_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAPILE",
            (6, 4),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(!factory.control_powered());
        assert!(factory.power.drain > factory.power.output);

        let card = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPOWR")
            .unwrap();
        // Low power (output 0 / drain from barracks) → T972 for cost 800.
        assert_eq!(card.ticks, 972, "low power raises charge period");

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        let rem0 = factory.view().1.unwrap().remaining;
        let total0 = factory.view().1.unwrap().total;
        assert_eq!(total0, 972);
        assert_eq!(rem0, 972);

        for _ in 0..17 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            assert_eq!(factory.view().1.unwrap().remaining, 972);
        }
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let head = factory.tabs[TAB_STRUCTURES as usize].head().unwrap();
        assert_eq!(head.billing.paid(), 15);
        assert_eq!(head.remaining, 954);
        assert!(!head.ready);
    }

    #[test]
    fn progressive_multi_factory_shortens_charge_ticks() {
        let rules = allied_speed_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let one = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPOWR")
            .unwrap()
            .ticks;
        assert_eq!(one, 486);

        // Second ready construction yard (Factory=BuildingType); no type dedup.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GACNST",
            (6, 2),
        );
        factory.refresh(&b, &rules, &meta);
        let two = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPOWR")
            .unwrap()
            .ticks;
        assert_eq!(two, 378);

        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert_eq!(factory.view().1.unwrap().total, 378);
    }

    #[test]
    fn cancel_type_removes_first_waiting_not_head() {
        let mut sections = allied_rules_sections();
        let soldier = sections["E1"].clone();
        sections
            .get_mut("InfantryTypes")
            .unwrap()
            .push(("1".into(), "E2".into()));
        sections.insert("E2".into(), soldier);
        let rules = Rules::new(&sections);
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        b.set_economy(10000);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let balance = b.credits();
        for id in ["E1", "E2", "E1", "E2"] {
            factory.build(&mut b, id).unwrap();
        }
        factory.pause_build("E1").unwrap();
        factory.cancel_type(&mut b, "E2").unwrap();
        let q = &factory.tabs[TAB_INFANTRY as usize];
        assert_eq!(
            q.items
                .iter()
                .map(|j| j.type_id.as_str())
                .collect::<Vec<_>>(),
            ["E1", "E1", "E2"]
        );
        assert!(q.paused);
        factory.cancel_type_all(&mut b, "e2").unwrap();
        let q = &factory.tabs[TAB_INFANTRY as usize];
        assert!(q.paused);
        assert_eq!(q.len(), 2);
        assert_eq!(factory.cancel_type_all(&mut b, "E2"), Err("empty_queue"));
        factory.build(&mut b, "E2").unwrap();
        factory.cancel_type_all(&mut b, "E1").unwrap();
        let q = &factory.tabs[TAB_INFANTRY as usize];
        assert_eq!(q.len(), 1);
        assert_eq!(q.head().unwrap().type_id, "E2");
        assert!(!q.paused);
        factory.cancel_type(&mut b, "E2").unwrap();
        assert_eq!(b.credits(), balance);
    }

    #[test]
    fn progressive_unpaid_tail_cancels_for_zero() {
        let rules = allied_speed_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        b.set_economy(5);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        assert!(factory.build(&mut b, "E1").is_ok());
        assert!(factory.build(&mut b, "E1").is_ok());
        assert_eq!(factory.tabs[TAB_INFANTRY as usize].len(), 2);

        for _ in 0..3 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let head_paid = factory.tabs[TAB_INFANTRY as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(head_paid > 0);
        let tail_paid = factory.tabs[TAB_INFANTRY as usize].items[1].billing.paid();
        assert_eq!(tail_paid, 0);

        let before = b.credits();
        assert!(factory.cancel_type(&mut b, "E1").is_ok());
        assert_eq!(b.credits(), before, "unpaid tail refunds 0");
        assert_eq!(factory.tabs[TAB_INFANTRY as usize].len(), 1);

        let before_head = b.credits();
        assert!(factory.cancel_type(&mut b, "E1").is_ok());
        assert_eq!(b.credits(), before_head + head_paid);
    }

    #[test]
    fn purge_prereq_loss_keeps_factory_jobs_and_refunds_paid_only() {
        let rules = allied_speed_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        b.set_economy(500);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);

        // Fixture already gives GAPILL BuildCat=Combat → defenses tab (capacity 1),
        // Prerequisite=BARRACKS, and yard BuildingType production. Structures +
        // defenses are independent tabs so GAPOWR and GAPILL queue together.
        let pill = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPILL")
            .expect("GAPILL in catalog");
        assert_eq!(pill.tab, TAB_DEFENSES);
        assert!(pill.enabled, "barracks unlocks GAPILL");

        // GAPOWR only needs GACNST — survives when barracks is sold.
        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert!(factory.build(&mut b, "GAPILL").is_ok());
        assert_eq!(factory.tabs[TAB_STRUCTURES as usize].len(), 1);
        assert_eq!(factory.tabs[TAB_DEFENSES as usize].len(), 1);
        // Defense tab stays capacity-1; a second pill is busy, not a fixture gap.
        assert!(factory.build(&mut b, "GAPILL").is_err());

        let period = factory.tabs[TAB_STRUCTURES as usize].head().unwrap().total / 54;
        for _ in 0..period {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        // Both independent heads charge while active.
        let pill_paid = factory.tabs[TAB_DEFENSES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(pill_paid > 0);
        let power_paid = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(power_paid > 0);
        let credits_before = b.credits();

        // Sell barracks only — construction yard remains; GAPILL drops, GAPOWR stays.
        assert!(factory.sell(&mut b, &rules, &mut meta, 11).is_ok());
        assert!(
            factory.tabs[TAB_DEFENSES as usize].is_empty(),
            "prereq loss must purge gated defense"
        );
        assert_eq!(
            factory.tabs[TAB_STRUCTURES as usize].len(),
            1,
            "other types must not be removed"
        );
        assert_eq!(
            factory.tabs[TAB_STRUCTURES as usize]
                .head()
                .unwrap()
                .type_id,
            "GAPOWR"
        );
        assert_eq!(
            factory.tabs[TAB_STRUCTURES as usize]
                .head()
                .unwrap()
                .billing
                .paid(),
            power_paid,
            "kept job must not reset paid"
        );
        // Half barracks (500/2) + paid defense only; power job is not refunded.
        assert_eq!(b.credits(), credits_before + 250 + pill_paid);
    }

    #[test]
    fn purge_head_gate_loss_clears_pause_tail_loss_keeps_it() {
        let rules = naval_rules();
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            12,
            "GAREFN",
            (2, 6),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            13,
            "GAWEAP",
            (2, 10),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAYARD",
            (10, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        assert!(factory.build(&mut b, "DEST").is_ok());
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(factory.pause_build("MTNK").is_ok());
        let rem = factory.tabs[Q_LAND].head().unwrap().remaining;

        // Naval gate lost → land head pause and remaining stay.
        assert!(factory.sell(&mut b, &rules, &mut meta, 20).is_ok());
        let after_tail = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == TAB_VEHICLES)
            .expect("MTNK kept");
        assert_eq!(after_tail.items, vec!["MTNK".to_string()]);
        assert!(after_tail.paused);
        assert_eq!(after_tail.head.remaining, rem);

        // Re-queue DEST, pause land, lose land producer → ship queue stays independent.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            21,
            "GAYARD",
            (10, 2),
        );
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "DEST").is_ok());
        assert!(factory.pause_build("MTNK").is_ok());
        assert!(factory.sell(&mut b, &rules, &mut meta, 13).is_ok());
        let after_head = factory
            .queues()
            .into_iter()
            .find(|q| q.tab == TAB_VEHICLES)
            .expect("DEST remains");
        assert_eq!(after_head.items, vec!["DEST".to_string()]);
        assert!(!after_head.paused, "naval pause must not follow land purge");
    }

    #[test]
    fn progressive_dual_factory_and_power_billing_preserves_paid() {
        let rules = allied_speed_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "GAPOWR").is_ok());
        assert_eq!(factory.view().1.unwrap().total, 486);

        for _ in 0..9 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let paid_one = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid_one > 0);
        let credits_after_one = b.credits();

        // Second ready yard shortens T; paid/stage must continue, not reset.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GACNST",
            (6, 2),
        );
        factory.refresh(&b, &rules, &meta);
        assert_eq!(
            factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "GAPOWR")
                .unwrap()
                .ticks,
            378
        );
        let paid_after_dual = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert_eq!(
            paid_after_dual, paid_one,
            "dual factory must not reset paid"
        );

        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let paid_two = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid_two >= paid_one);
        let charged_dual = credits_after_one - b.credits();
        assert_eq!(charged_dual, paid_two - paid_one);

        // Drop second yard → T returns to 486; paid stays; next charge is not a replay.
        assert!(factory.sell(&mut b, &rules, &mut meta, 30).is_ok());
        assert_eq!(
            factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "GAPOWR")
                .unwrap()
                .ticks,
            486
        );
        let paid_after_sell = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert_eq!(paid_after_sell, paid_two);
        let credits_mid = b.credits();
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let paid_again = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid_again >= paid_two);
        assert_eq!(credits_mid - b.credits(), paid_again - paid_two);

        // Low power lengthens T without double-charging prior ticks.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            40,
            "GAPILE",
            (6, 4),
        );
        factory.refresh(&b, &rules, &meta);
        assert!(!factory.control_powered());
        let low_t = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPOWR")
            .unwrap()
            .ticks;
        assert!(low_t > 486);
        let paid_before_low = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert_eq!(paid_before_low, paid_again);
        let credits_low = b.credits();
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let paid_low = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid_low >= paid_before_low);
        assert_eq!(credits_low - b.credits(), paid_low - paid_before_low);

        // Restore power by selling the drain building.
        assert!(factory.sell(&mut b, &rules, &mut meta, 40).is_ok());
        assert!(factory.control_powered());
        assert_eq!(
            factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "GAPOWR")
                .unwrap()
                .ticks,
            486
        );
        let paid_restored = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert_eq!(paid_restored, paid_low, "power restore must not reset paid");
        let credits_restore = b.credits();
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        let paid_final = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert_eq!(credits_restore - b.credits(), paid_final - paid_restored);
    }

    fn allied_proc_alternate_rules(alternate: &str) -> Rules {
        let mut map = allied_rules_sections();
        map.insert(
            "General".into(),
            vec![("PrerequisiteProcAlternate".into(), alternate.into())],
        );
        // Slave miner / custom alternate vehicles are matched by type id string only.
        let vehicles = map.entry("VehicleTypes".into()).or_default();
        vehicles.push(("2".into(), "SMIN".into()));
        map.insert(
            "SMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "1400".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "4".into()),
                ("Harvester".into(), "yes".into()),
                ("TechLevel".into(), "-1".into()),
            ],
        );
        Rules::new(&map)
    }

    fn allied_speed_proc_rules(alternate: &str) -> Rules {
        let mut map = allied_rules_sections();
        map.insert(
            "General".into(),
            vec![
                ("BuildSpeed".into(), ".7".into()),
                ("MultipleFactory".into(), ".8".into()),
                ("WallBuildSpeedCoefficient".into(), "3".into()),
                ("LowPowerPenaltyModifier".into(), "1".into()),
                ("MinLowPowerProductionSpeed".into(), ".5".into()),
                ("MaxLowPowerProductionSpeed".into(), ".8".into()),
                ("BuildupTime".into(), ".06".into()),
                ("PrerequisiteProcAlternate".into(), alternate.into()),
            ],
        );
        let vehicles = map.entry("VehicleTypes".into()).or_default();
        vehicles.push(("2".into(), "SMIN".into()));
        map.insert(
            "SMIN".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("Cost".into(), "1400".into()),
                ("Speed".into(), "4".into()),
                ("Sight".into(), "4".into()),
                ("Harvester".into(), "yes".into()),
                ("TechLevel".into(), "-1".into()),
            ],
        );
        Rules::new(&map)
    }

    fn seed_vehicle(
        b: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        id: u32,
        tid: &str,
        side: u8,
        ((x, y), hp): ((i32, i32), i32),
    ) {
        let unit = Unit {
            id,
            side,
            x,
            y,
            hp,
            kind: KIND_VEHICLE,
        };
        assert!(b.reinforce_as(unit, 0));
        meta.insert(
            id,
            UnitMeta {
                type_id: Some(tid.into()),
                max_hp: Some(hp),
                sight: Some(4),
            },
        );
        if *next_id <= id {
            *next_id = id + 1;
        }
    }

    #[test]
    fn proc_alternate_sides_no_with_lose_and_custom() {
        // Empty alternate → living SMIN does not satisfy PROC.
        {
            let rules = allied_proc_alternate_rules("");
            assert!(rules.proc_alternate.is_empty());
            let (mut b, mut meta, mut next_id) = yard_battle();
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "GAPOWR",
                (6, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "GAPILE",
                (6, 4),
            );
            seed_vehicle(
                &mut b,
                &mut meta,
                &mut next_id,
                20,
                "SMIN",
                SIDE_PLAYER,
                ((8, 2), 240),
            );
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAWEAP" && !c.enabled),
                "no alternate list → SMIN alone cannot unlock PROC"
            );
        }

        // Real SMIN alternate: player vehicle unlocks PROC without a refinery.
        {
            let rules = allied_proc_alternate_rules("SMIN");
            let (mut b, mut meta, mut next_id) = yard_battle();
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "GAPOWR",
                (6, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "GAPILE",
                (6, 4),
            );
            // Enemy SMIN must not contribute to the player queue.
            seed_vehicle(
                &mut b,
                &mut meta,
                &mut next_id,
                19,
                "SMIN",
                1,
                ((14, 14), 240),
            );
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAWEAP" && !c.enabled),
                "enemy alternate vehicle must not satisfy player PROC"
            );

            seed_vehicle(
                &mut b,
                &mut meta,
                &mut next_id,
                20,
                "SMIN",
                SIDE_PLAYER,
                ((8, 2), 240),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAWEAP" && c.enabled),
                "player SMIN satisfies PROC without refinery"
            );
            // SMIN must not act as a building unlock for specific type prereqs.
            assert!(!factory.owned_sig.iter().any(|id| eq_id(id, "SMIN")));
            assert!(factory.proc_alt);

            // Queue PROC-gated war factory, then lose the last alternate → purge + refund.
            b.set_economy(5_000);
            assert!(factory.build(&mut b, "GAWEAP").is_ok());
            for _ in 0..8 {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            b.set_campaign(true);
            b.scenario_damage(8, 2, 10_000);
            assert!(
                b.units()
                    .iter()
                    .find(|u| u.id == 20)
                    .map(|u| u.hp <= 0)
                    .unwrap_or(true),
                "alternate vehicle destroyed"
            );
            let before = b.credits();
            factory.refresh(&b, &rules, &meta);
            factory.flush_refund(&mut b);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAWEAP" && !c.enabled),
                "losing last alternate clears PROC"
            );
            assert!(factory.tabs[TAB_STRUCTURES as usize].is_empty());
            assert!(b.credits() > before, "purged PROC job refunds");
        }

        // Custom alternate name (not SMIN) still works; SMIN does not.
        {
            let rules = allied_proc_alternate_rules("ALT1");
            let (mut b, mut meta, mut next_id) = yard_battle();
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                10,
                "GAPOWR",
                (6, 2),
            );
            seed_building(
                &mut b,
                &rules,
                &mut meta,
                &mut next_id,
                11,
                "GAPILE",
                (6, 4),
            );
            seed_vehicle(
                &mut b,
                &mut meta,
                &mut next_id,
                20,
                "SMIN",
                SIDE_PLAYER,
                ((8, 2), 240),
            );
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAWEAP" && !c.enabled)
            );
            seed_vehicle(
                &mut b,
                &mut meta,
                &mut next_id,
                21,
                "ALT1",
                SIDE_PLAYER,
                ((9, 2), 240),
            );
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAWEAP" && c.enabled),
                "custom PrerequisiteProcAlternate vehicle unlocks PROC"
            );
        }
    }

    #[test]
    fn proc_alternate_loss_refunds_progressive_paid_only() {
        let rules = allied_speed_proc_rules("SMIN");
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (6, 4),
        );
        seed_vehicle(
            &mut b,
            &mut meta,
            &mut next_id,
            20,
            "SMIN",
            SIDE_PLAYER,
            ((8, 2), 240),
        );
        b.set_economy(500);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "GAWEAP").is_ok());
        let period = factory.tabs[TAB_STRUCTURES as usize].head().unwrap().total / 54;
        for _ in 0..period {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let paid = factory.tabs[TAB_STRUCTURES as usize]
            .head()
            .unwrap()
            .billing
            .paid();
        assert!(paid > 0);
        let credits_mid = b.credits();
        b.set_campaign(true);
        b.scenario_damage(8, 2, 10_000);
        factory.refresh(&b, &rules, &meta);
        factory.flush_refund(&mut b);
        assert!(factory.tabs[TAB_STRUCTURES as usize].is_empty());
        assert_eq!(b.credits(), credits_mid + paid, "refund paid only");
    }

    #[test]
    fn buildup_second_yard_speeds_production_without_granting_generator_tech() {
        let rules = allied_speed_proc_rules("SMIN");
        assert_eq!(rules.buildup_ticks, 54);
        let (mut b, mut meta, mut next_id) = yard_battle();
        // Hostile unit keeps the match from auto-ending while we tick buildup.
        seed_vehicle(
            &mut b,
            &mut meta,
            &mut next_id,
            2,
            "MTNK",
            1,
            ((14, 14), 240),
        );
        // yard_battle is player-only, so Battle::new already set a winner; placing
        // the enemy later does not clear it. Re-run refresh_winner now that both
        // sides exist so tick() actually advances the buildup clock.
        b.set_campaign(false);
        assert_eq!(b.winner(), None);
        assert_eq!(b.tick_count(), 0);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let one = factory
            .view()
            .0
            .into_iter()
            .find(|c| c.type_id == "GAPOWR")
            .unwrap()
            .ticks;
        assert_eq!(one, 486);
        assert_eq!(factory.producers.building, 1);

        // A second yard contributes capacity immediately and shares the existing prerequisite.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GACNST",
            (6, 2),
        );
        assert!(b.begin_buildup(30, rules.buildup_ticks));
        assert_eq!(b.buildup(30), Some((0, 54)));
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.producers.building, 2);
        assert_eq!(
            factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "GAPOWR")
                .unwrap()
                .ticks,
            378,
            "buildup second factory must shorten T immediately"
        );
        assert_eq!(factory.power.output, 0, "expanding yard adds no power");
        // Owned signature still one GACNST type — no string rebuild storm.
        assert_eq!(factory.owned_sig.len(), 1);
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "GAPILE" && !c.enabled),
            "incomplete second yard must not unlock POWER tech by itself"
        );

        // Finish the expanding yard: clock +1 each tick; elapsed 1..=54; ready at 55.
        // Producer count stays 2; still no free power tech during or after buildup.
        let start = b.tick_count();
        for step in 1..=54 {
            b.tick();
            factory.refresh(&b, &rules, &meta);
            assert_eq!(b.winner(), None);
            assert_eq!(b.tick_count(), start + step, "clock advances one per tick");
            assert_eq!(b.buildup(30), Some((step, 54)));
            assert_eq!(factory.power.output, 0, "expanding yard adds no power");
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "GAPILE" && !c.enabled),
                "POWER must stay locked for the whole buildup window"
            );
        }
        assert_eq!(b.tick_count(), start + 54);
        b.tick();
        factory.refresh(&b, &rules, &meta);
        assert_eq!(b.tick_count(), start + 55, "ready on the 55th tick");
        assert_eq!(b.buildup(30), None);
        assert_eq!(b.winner(), None);
        assert_eq!(factory.producers.building, 2);
        assert_eq!(factory.owned_sig.len(), 1, "dedup keeps one GACNST id");
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "GAPILE" && !c.enabled),
            "ready second yard still does not grant POWER"
        );
    }

    #[test]
    fn proc_alt_and_second_yard_same_refresh_syncs_ticks() {
        // Bug: proc_changed took the gate path and skipped sync_catalog_ticks while
        // producers_changed was also true — GAPOWR stayed T486 until a later refresh.
        let rules = allied_speed_proc_rules("SMIN");
        let (mut b, mut meta, mut next_id) = yard_battle();
        // Power + barracks so PROC can unlock GAWEAP; keep clear of yard at (2,2)
        // and the second yard seeded at (6,2) below.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 6),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            11,
            "GAPILE",
            (8, 6),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(
            factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "GAPOWR")
                .unwrap()
                .ticks,
            486
        );
        assert!(!factory.proc_alt);
        assert_eq!(factory.producers.building, 1);
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "GAWEAP" && !c.enabled),
            "PROC still locked without alternate / refinery"
        );
        let catalog_ptr = factory.catalog.as_ptr();
        let catalog_len = factory.catalog.len();
        let sig_ptr = factory.owned_sig.as_ptr();
        let sig_len = factory.owned_sig.len();
        assert_eq!(sig_len, 3);

        // One refresh: living PROC alternate + second construction yard (same kinds).
        seed_vehicle(
            &mut b,
            &mut meta,
            &mut next_id,
            20,
            "SMIN",
            SIDE_PLAYER,
            ((12, 2), 240),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GACNST",
            (6, 2),
        );
        factory.refresh(&b, &rules, &meta);

        assert!(factory.proc_alt);
        assert_eq!(factory.producers.building, 2);
        assert_eq!(factory.owned_sig.len(), sig_len, "same building kinds");
        assert_eq!(factory.owned_sig.as_ptr(), sig_ptr, "no owned_sig rebuild");
        assert_eq!(factory.catalog.len(), catalog_len);
        assert_eq!(
            factory.catalog.as_ptr(),
            catalog_ptr,
            "must not regenerate same-kind catalog"
        );
        assert_eq!(
            factory
                .view()
                .0
                .into_iter()
                .find(|c| c.type_id == "GAPOWR")
                .unwrap()
                .ticks,
            378,
            "proc_changed path must still apply MultiFactory speed"
        );
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "GAWEAP" && c.enabled),
            "PROC alternate must unlock war factory on the same refresh"
        );
    }

    #[test]
    fn scan_world_unchanged_reuses_owned_sig_without_rebuild() {
        let rules = allied_proc_alternate_rules("SMIN");
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let sig_ptr = factory.owned_sig.as_ptr();
        let sig_cap = factory.owned_sig.capacity();
        let idx_ptr = factory.owned_idx.as_ptr();
        let idx_len = factory.owned_idx.len();
        let catalog_len = factory.catalog.len();
        assert!(idx_len >= 2);

        factory.refresh(&b, &rules, &meta);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(
            factory.owned_sig.as_ptr(),
            sig_ptr,
            "owned_sig buffer reused"
        );
        assert_eq!(factory.owned_sig.capacity(), sig_cap);
        assert_eq!(
            factory.owned_idx.as_ptr(),
            idx_ptr,
            "owned_idx buffer reused"
        );
        assert_eq!(factory.owned_idx.len(), idx_len);
        assert_eq!(factory.catalog.len(), catalog_len);
        assert!(!factory.owned_idx_scratch.is_empty() || factory.owned_idx_scratch.capacity() > 0);
    }

    fn naval_speed_rules() -> Rules {
        let mut map = naval_rules_sections();
        map.insert(
            "General".into(),
            vec![
                ("BuildSpeed".into(), ".7".into()),
                ("MultipleFactory".into(), ".8".into()),
                ("WallBuildSpeedCoefficient".into(), "3".into()),
                ("LowPowerPenaltyModifier".into(), "1".into()),
                ("MinLowPowerProductionSpeed".into(), ".5".into()),
                ("MaxLowPowerProductionSpeed".into(), ".8".into()),
            ],
        );
        Rules::new(&map)
    }

    fn naval_rules_sections() -> crate::rules::Sections {
        sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "GACNST"),
                    ("1", "GAPOWR"),
                    ("2", "GAPILE"),
                    ("3", "GAREFN"),
                    ("4", "GAWEAP"),
                    ("5", "GAYARD"),
                ],
            ),
            (
                "VehicleTypes",
                &[("0", "MTNK"), ("1", "DEST"), ("2", "SAPC")],
            ),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Prerequisite", "GACNST"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-50"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-30"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAYARD",
                &[
                    ("Strength", "1000"),
                    ("Cost", "1000"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "UnitType"),
                    ("Naval", "yes"),
                    ("Adjacent", "12"),
                    ("Foundation", "4x4"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "DEST",
                &[
                    ("Strength", "200"),
                    ("Cost", "1000"),
                    ("Speed", "6"),
                    ("Sight", "6"),
                    ("Naval", "yes"),
                    ("SpeedType", "Float"),
                    ("Prerequisite", "GAYARD"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
            (
                "SAPC",
                &[
                    ("Strength", "180"),
                    ("Cost", "900"),
                    ("Speed", "6"),
                    ("Sight", "5"),
                    ("Naval", "yes"),
                    ("Locomotor", "Hover"),
                    ("Prerequisite", "GAYARD"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
        ])
    }

    fn seed_naval_producers(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        seed_building(b, rules, meta, next_id, 10, "GAPOWR", (6, 2));
        seed_building(b, rules, meta, next_id, 11, "GAPILE", (6, 4));
        seed_building(b, rules, meta, next_id, 12, "GAREFN", (2, 6));
        seed_building(b, rules, meta, next_id, 13, "GAWEAP", (2, 10));
        seed_building(b, rules, meta, next_id, 20, "GAYARD", (10, 2));
    }

    #[test]
    fn dual_vehicle_queues_share_hud_tab_and_bill_land_then_ship() {
        let rules = naval_speed_rules();
        assert!(rules.build_rate.is_some());
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_naval_producers(&mut b, &rules, &mut meta, &mut next_id);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        assert!(factory.build(&mut b, "DEST").is_ok());
        let qs = factory.queues();
        let vehicle: Vec<_> = qs.iter().filter(|q| q.tab == TAB_VEHICLES).collect();
        assert_eq!(vehicle.len(), 2);
        assert_eq!(vehicle[0].head.type_id, "MTNK");
        assert_eq!(vehicle[1].head.type_id, "DEST");
        assert!(
            qs.iter().all(|q| (q.tab as usize) < TAB_COUNT),
            "no fifth HUD tab"
        );

        // Both timers expire together. Only the first whole installment fits.
        let installment = |i: usize| factory.tabs[i].head().unwrap().cost / 53;
        let (land, ship) = (installment(Q_LAND), installment(Q_NAVAL));
        let period = |i: usize| factory.tabs[i].head().unwrap().total / 54;
        let (land_period, ship_period) = (period(Q_LAND), period(Q_NAVAL));
        for _ in 0..land_period * ship_period - 1 {
            b.set_economy(0);
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        b.set_economy(land);
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(factory.tabs[Q_LAND].head().unwrap().billing.paid(), land);
        assert_eq!(factory.tabs[Q_NAVAL].head().unwrap().billing.paid(), 0);
        assert_eq!(b.credits(), 0);
        assert!(factory.pause_build("MTNK").is_ok());
        let ship_before = factory.tabs[Q_NAVAL].head().unwrap().billing.paid();
        let land_before = factory.tabs[Q_LAND].head().unwrap().billing.paid();
        b.set_economy(ship);
        for _ in 0..ship_period {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(
            factory.tabs[Q_LAND].head().unwrap().billing.paid(),
            land_before,
            "paused land must not charge"
        );
        assert!(
            factory.tabs[Q_NAVAL].head().unwrap().billing.paid() > ship_before,
            "unpaused ship keeps charging"
        );

        // CancelType refunds paid only on that FIFO.
        let ship_paid = factory.tabs[Q_NAVAL].head().unwrap().billing.paid();
        let credits = b.credits();
        assert!(factory.cancel_type(&mut b, "DEST").is_ok());
        assert_eq!(b.credits(), credits + ship_paid);
        assert!(factory.tabs[Q_NAVAL].is_empty());
        assert!(!factory.tabs[Q_LAND].is_empty());
    }

    #[test]
    fn dual_vehicle_queues_independent_capacity_purge_and_exit_block() {
        // Capacity 1 each: land full must not busy the ship queue.
        let mut map = naval_rules_sections();
        map.insert(
            "General".into(),
            vec![("MaximumQueuedObjects".into(), "0".into())],
        );
        let rules = Rules::new(&map);
        assert_eq!(rules.queue_capacity, 1);
        let (mut b, mut meta, mut next_id) = naval_battle();
        seed_naval_producers(&mut b, &rules, &mut meta, &mut next_id);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        assert_eq!(factory.build(&mut b, "MTNK"), Err("busy"));
        assert!(factory.build(&mut b, "DEST").is_ok());
        assert_eq!(factory.build(&mut b, "DEST"), Err("busy"));
        assert_eq!(factory.tabs[Q_LAND].len(), 1);
        assert_eq!(factory.tabs[Q_NAVAL].len(), 1);

        // Independent factory-loss refunds (compat upfront path).
        let credits = b.credits();
        assert!(factory.sell(&mut b, &rules, &mut meta, 20).is_ok());
        assert!(factory.tabs[Q_NAVAL].is_empty());
        assert_eq!(factory.tabs[Q_LAND].len(), 1);
        assert_eq!(b.credits(), credits + 500 + 1000); // half yard + DEST

        // Rebuild yard, requeue ship, fill the exit ring — both products still exit.
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            21,
            "GAYARD",
            (10, 2),
        );
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "DEST").is_ok());
        seal_water_ring(&mut b, &mut meta, &mut next_id, (10, 2, 4, 4));
        assert!(b.water_exit(10, 2, 4, 4).is_none());
        let land_total = factory.tabs[Q_LAND].head().unwrap().total;
        let ship_total = factory.tabs[Q_NAVAL].head().unwrap().total;
        let units_before = b.units().len();
        for _ in 0..land_total.max(ship_total) {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(
            factory.tabs[Q_LAND].is_empty(),
            "land must exit beside war factory"
        );
        assert!(
            b.units()
                .iter()
                .any(|u| meta.get(&u.id).and_then(|m| m.type_id.as_deref()) == Some("MTNK")),
            "land product spawned"
        );
        assert!(
            b.units().len() > units_before,
            "land spawn increases unit count"
        );
        assert!(factory.tabs[Q_NAVAL].is_empty());
        assert_eq!(b.units().len(), units_before + 2);
    }

    /// Ground WeaponsFactory rules: 5×3, ExitCoord→(2,1), Bib door, DeployTime=.044→39.
    fn war_lane_rules_sections() -> crate::rules::Sections {
        let mut map = allied_rules_sections();
        let weap = map.get_mut("GAWEAP").expect("GAWEAP");
        weap.push(("WeaponsFactory".into(), "yes".into()));
        weap.push(("Bib".into(), "yes".into()));
        weap.push(("ExitCoord".into(), "512,256,0".into()));
        weap.push(("DeployTime".into(), ".044".into()));
        weap.push(("Foundation".into(), "5x3".into()));
        map
    }

    fn war_lane_rules() -> Rules {
        Rules::new(&war_lane_rules_sections())
    }

    fn seed_war_factory(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        id: u32,
        cell: (i32, i32),
    ) {
        seed_building(b, rules, meta, next_id, id, "GAWEAP", cell);
        assert_eq!(
            b.structure_size(id),
            Some((5, 3)),
            "GAWEAP reserves real 5x3 foundation"
        );
        crate::battle::construction::register_access(b, id, rules, rules.get("GAWEAP").unwrap());
        let lane = rules
            .factory_lane(rules.get("GAWEAP").unwrap().index)
            .expect("GAWEAP factory_lane");
        assert!(lane.apron);
        assert_eq!(lane.offset, Some((2, 1)));
        assert_eq!(lane.delay, 39);
    }

    fn seed_lane_prereqs(
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        seed_building(b, rules, meta, next_id, 10, "GAPOWR", (6, 2));
        seed_building(b, rules, meta, next_id, 11, "GAPILE", (6, 4));
        seed_building(b, rules, meta, next_id, 12, "GAREFN", (9, 2));
    }

    #[test]
    fn fortress_order_keeps_its_id_and_strength_through_delivery() {
        let mut data = war_lane_rules_sections();
        for (key, name, hp, cost) in [("2", "SREF", "150", "1200"), ("3", "BFRT", "600", "2000")] {
            data.get_mut("VehicleTypes")
                .unwrap()
                .push((key.into(), name.into()));
            let mut fields = data["MTNK"].clone();
            fields.push(("Strength".into(), hp.into()));
            fields.push(("Cost".into(), cost.into()));
            data.insert(name.into(), fields);
        }
        let rules = Rules::new(&data);
        for (name, hp, cost) in [("BFRT", 600, 2000), ("SREF", 150, 1200)] {
            let (mut b, mut meta, mut next_id) = yard_battle();
            b.set_campaign(true);
            seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
            seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            let before = b.credits();
            factory.build(&mut b, name).unwrap();
            let head = factory.tabs[Q_LAND].head().unwrap();
            assert_eq!(head.type_id, name);
            for _ in 0..head.total {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            let (id, _) = b.factory_delivery(20).unwrap();
            assert_eq!(meta[&id].type_id.as_deref(), Some(name));
            assert_eq!(b.units().iter().find(|u| u.id == id).unwrap().hp, hp);
            assert_eq!(before - b.credits(), cost);
        }
    }

    #[test]
    fn vertical_product_waits_at_its_own_roof_and_climbs_before_horizontal_travel() {
        let mut data = war_lane_rules_sections();
        data.get_mut("GAWEAP")
            .unwrap()
            .push(("Height".into(), "4".into()));
        data.get_mut("VehicleTypes")
            .unwrap()
            .push(("2".into(), "ROTOR".into()));
        data.extend(sections(&[
            ("Unload", &[("Rate", ".016")]),
            (
                "ROTOR",
                &[
                    ("Strength", "175"),
                    ("Cost", "1000"),
                    ("Speed", "14"),
                    ("TechLevel", "7"),
                    ("Owner", "Americans"),
                    ("Prerequisite", "GAWEAP"),
                    ("Locomotor", "Jumpjet"),
                    ("MovementZone", "Fly"),
                    ("ConsideredAircraft", "yes"),
                    ("JumpJet", "yes"),
                    ("JumpjetHeight", "500"),
                    ("JumpjetClimb", "10"),
                    ("JumpjetSpeed", "30"),
                    ("JumpjetTurnRate", "6"),
                    ("ROT", "5"),
                    ("Landable", "yes"),
                ],
            ),
        ]));
        let rules = Rules::new(&data);
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        factory.build(&mut b, "ROTOR").unwrap();
        let total = factory.view().1.unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let (id, elapsed) = b.factory_delivery(20).unwrap();
        assert_eq!(elapsed, 0);
        assert!(b.factory_roof_open(20));
        let location = |b: &Battle| {
            let u = b.units().iter().find(|u| u.id == id).unwrap();
            (u.x, u.y)
        };
        assert_eq!(location(&b), (4, 9));
        let mut lift = 0;
        let mut peak = 0;
        for tick in 1..=240 {
            b.tick();
            let height = b.air_height(id);
            if height > 0 && lift == 0 {
                lift = tick;
            }
            peak = peak.max(height);
            if tick <= 39 {
                assert!(b.factory_roof_open(20));
                assert_eq!(height, 0);
            }
            if peak < 500 {
                assert!(
                    b.factory_roof_open(20),
                    "hatch closed below flying clearance"
                );
            }
            if peak < 666 {
                assert_eq!(location(&b), (4, 9), "moved inside the building");
            }
            if peak >= 680 {
                assert!(
                    !b.factory_roof_open(20),
                    "hatch remained open after clearance"
                );
            }
        }
        assert!((45..=51).contains(&lift), "first lift at {lift}");
        assert!(peak > 800);
        assert!(!b.factory_roof_open(20));
        assert_eq!(location(&b), (7, 8));
        assert_eq!(b.air_height(id), 0);
    }

    #[test]
    fn war_factory_lane_waits_then_clears_delivery() {
        let rules = war_lane_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        // yard_battle is player-only and auto-wins; campaign keeps tick/delivery alive.
        b.set_campaign(true);
        seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        let total = factory.tabs[Q_LAND].head().unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.tabs[Q_LAND].is_empty());
        let (vid, elapsed0) = b.factory_delivery(20).expect("delivery active");
        assert_eq!(elapsed0, 0);
        assert_eq!(
            meta.get(&vid).and_then(|m| m.type_id.as_deref()),
            Some("MTNK")
        );
        let tank = b.units().iter().find(|u| u.id == vid).unwrap();
        assert_eq!(
            (tank.x, tank.y),
            (4, 9),
            "ExitCoord relative (2,1) on (2,8)"
        );
        // Wait DeployTime then drive to door; delivery clears after the last stride.
        for _ in 0..2_000 {
            if b.factory_delivery(20).is_none() {
                break;
            }
            b.tick();
        }
        assert!(
            b.factory_delivery(20).is_none(),
            "delivery clears after exit"
        );
        let done = b.units().iter().find(|u| u.id == vid).unwrap();
        assert_eq!((done.x, done.y), (6, 9), "handoff at the end of the lane");
        assert_eq!(b.player_order_target(vid), None);
        assert!(!b.order_idle(vid));
        for _ in 0..160 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            b.tick();
            assert_eq!(b.player_order_target(vid), None);
            if b.order_idle(vid) {
                break;
            }
        }
        let parked = b.units().iter().find(|u| u.id == vid).unwrap();
        assert!(b.order_idle(vid));
        assert_eq!(parked.x, 7);
        assert!((8..=10).contains(&parked.y));
    }

    #[test]
    fn war_factory_blocked_door_retries_without_rechanging() {
        let rules = war_lane_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
        // Enemy on the door cell (relative 4,1 → absolute 6,9) — no ally yield.
        let blocker = Unit {
            id: 99,
            side: 1,
            x: 6,
            y: 9,
            hp: 200,
            kind: KIND_VEHICLE,
        };
        assert!(b.reinforce_as(blocker, 0));
        meta.insert(
            99,
            UnitMeta {
                type_id: Some("MTNK".into()),
                max_hp: Some(200),
                sight: Some(6),
            },
        );
        if next_id <= 99 {
            next_id = 100;
        }

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let credits_before = b.credits();
        assert!(factory.build(&mut b, "MTNK").is_ok());
        let spent = credits_before - b.credits();
        assert!(spent > 0);
        let total = factory.tabs[Q_LAND].head().unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(
            factory.tabs[Q_LAND].head().is_some(),
            "blocked door keeps paid head"
        );
        assert_eq!(factory.tabs[Q_LAND].head().unwrap().type_id, "MTNK");
        assert_eq!(factory.tabs[Q_LAND].head().unwrap().remaining, 0);
        let credits_blocked = b.credits();
        for _ in 0..8 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(b.credits(), credits_blocked, "retry must not charge again");
        assert!(factory.tabs[Q_LAND].head().is_some());

        // Script-move the enemy off the door and retry — still no extra charge.
        b.script_move(1, &[99], 0, 0);
        for _ in 0..64 {
            b.tick();
            if b.units().iter().find(|u| u.id == 99).map(|u| (u.x, u.y)) != Some((6, 9)) {
                break;
            }
        }
        assert_ne!(
            b.units().iter().find(|u| u.id == 99).map(|u| (u.x, u.y)),
            Some((6, 9)),
            "blocker left the door"
        );
        for _ in 0..16 {
            if factory.tabs[Q_LAND].is_empty() {
                break;
            }
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.tabs[Q_LAND].is_empty(), "unblocked door exits");
        assert_eq!(b.credits(), credits_blocked);
        assert!(b.factory_delivery(20).is_some());
    }

    #[test]
    fn war_factory_multi_picks_lowest_id_that_can_exit() {
        // Same-side idle on the lower door: spawn path must request yield, then the
        // higher-id factory can still exit while the ally occupies the lower door.
        {
            let rules = war_lane_rules();
            let (mut b, mut meta, mut next_id) = yard_battle();
            b.set_campaign(true);
            seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
            seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
            seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 30, (8, 8));
            let ally = Unit {
                id: 97,
                side: SIDE_PLAYER,
                x: 6,
                y: 9,
                hp: 200,
                kind: KIND_VEHICLE,
            };
            assert!(b.reinforce_as(ally, 0));
            meta.insert(
                97,
                UnitMeta {
                    type_id: Some("MTNK".into()),
                    max_hp: Some(200),
                    sight: Some(6),
                },
            );
            if next_id <= 97 {
                next_id = 98;
            }
            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            assert!(factory.build(&mut b, "MTNK").is_ok());
            let total = factory.tabs[Q_LAND].head().unwrap().total;
            for _ in 0..total {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            assert!(
                !b.order_idle(97),
                "idle door occupant must be ordered aside"
            );
            assert_eq!(
                b.player_order_target(97),
                None,
                "automatic clearance is not a player order"
            );
            assert!(factory.tabs[Q_LAND].is_empty());
            let (vid, _) = b.factory_delivery(30).expect("higher-id factory delivers");
            assert!(b.factory_delivery(20).is_none());
            let tank = b.units().iter().find(|u| u.id == vid).unwrap();
            assert_eq!((tank.x, tank.y), (10, 9), "spawn on factory 30 ExitCoord");
        }

        // Enemy seals lower-id door; higher-id factory must take the job.
        let rules = war_lane_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 30, (8, 8));
        let blocker = Unit {
            id: 98,
            side: 1,
            x: 6,
            y: 9,
            hp: 200,
            kind: KIND_VEHICLE,
        };
        assert!(b.reinforce_as(blocker, 0));
        meta.insert(
            98,
            UnitMeta {
                type_id: Some("MTNK".into()),
                max_hp: Some(200),
                sight: Some(6),
            },
        );
        if next_id <= 98 {
            next_id = 99;
        }

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert!(factory.build(&mut b, "MTNK").is_ok());
        let total = factory.tabs[Q_LAND].head().unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.tabs[Q_LAND].is_empty());
        let (vid, _) = b.factory_delivery(30).expect("higher-id factory delivers");
        assert!(b.factory_delivery(20).is_none());
        let tank = b.units().iter().find(|u| u.id == vid).unwrap();
        assert_eq!((tank.x, tank.y), (10, 9), "spawn on factory 30 ExitCoord");
    }

    #[test]
    fn a_vehicle_held_behind_a_blocked_apron_refunds_the_next_one() {
        let mut map = war_lane_rules_sections();
        map.insert("Unload".into(), vec![("Rate".into(), ".016".into())]);
        let rules = Rules::new(&map);
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
        assert!(b.reinforce_exact(
            Unit {
                id: 98,
                side: 1,
                x: 6,
                y: 9,
                hp: 200,
                kind: KIND_VEHICLE
            },
            0
        ));
        next_id = 99;
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let credits = b.credits();
        for _ in 0..3 {
            factory.build(&mut b, "MTNK").unwrap();
        }
        let (total, cost) = (
            factory.view().1.unwrap().total,
            rules.get("MTNK").unwrap().cost,
        );
        for (left, paid) in [(2, 3), (1, 2), (0, 1)] {
            for _ in 0..total {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            }
            assert_eq!(factory.tabs[Q_LAND].len(), left);
            assert_eq!(b.credits(), credits - paid * cost);
            assert_eq!(b.factory_delivery(20).unwrap().0, 99);
        }
        assert_eq!(next_id, 100);
    }

    #[test]
    fn war_factory_under_construction_keeps_head_no_fallback() {
        // A new factory accepts orders at placement, but its exit is still closed.
        {
            let rules = war_lane_rules();
            let (mut b, mut meta, mut next_id) = yard_battle();
            b.set_campaign(true);
            seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
            seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));
            assert!(b.begin_buildup(20, rules.buildup_ticks.max(1)));
            assert!(b.buildup(20).is_some());

            let mut factory = Factory::new(0);
            factory.refresh(&b, &rules, &meta);
            assert!(
                factory
                    .view()
                    .0
                    .iter()
                    .any(|c| c.type_id == "MTNK" && c.enabled && c.unlocked),
                "placing the war factory grants the vehicle prerequisite"
            );
            let credits_before = b.credits();
            let before = b.units().len();
            assert!(factory.build(&mut b, "MTNK").is_ok());
            let paid = b.credits();
            assert!(paid < credits_before);
            let total = factory.tabs[Q_LAND].head().unwrap().total;
            // Advance the queue independently, keeping the physical door closed.
            for _ in 0..total + 3 {
                factory.tick(&mut b, &rules, &mut meta, &mut next_id);
                assert!(b.factory_delivery(20).is_none());
                assert_eq!(b.units().len(), before, "no fallback spawn");
            }
            assert_eq!(factory.tabs[Q_LAND].head().unwrap().remaining, 0);
            assert_eq!(b.credits(), paid);
            assert!(b.begin_buildup(20, 0));
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
            assert!(b.factory_delivery(20).is_some());
            assert_eq!(b.units().len(), before + 1);
            assert_eq!(b.credits(), paid);
            assert!(factory.tabs[Q_LAND].is_empty());
        }

        // Case 2: order while ready, then expand before exit — paid head waits on
        // WarExit::Blocked (no spiral / no re-charge); clear buildup and exit once.
        // advance_tab probes exit without refresh so ownership purge does not drop
        // the already-paid job before the lane Blocked path runs.
        let rules = war_lane_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_lane_prereqs(&mut b, &rules, &mut meta, &mut next_id);
        seed_war_factory(&mut b, &rules, &mut meta, &mut next_id, 20, (2, 8));

        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let credits_before = b.credits();
        assert!(factory.build(&mut b, "MTNK").is_ok());
        let spent = credits_before - b.credits();
        assert!(spent > 0);
        let total = factory.tabs[Q_LAND].head().unwrap().total;
        assert!(total >= 1);
        for _ in 0..(total - 1) {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(factory.tabs[Q_LAND].head().unwrap().remaining, 1);
        assert!(b.begin_buildup(20, rules.buildup_ticks.max(1)));
        assert!(b.buildup(20).is_some());

        let units_before = b.units().len();
        factory.advance_tab(&mut b, &rules, &mut meta, &mut next_id, Q_LAND);
        assert!(
            factory.tabs[Q_LAND].head().is_some(),
            "under-construction factory must not drop the queue head"
        );
        assert_eq!(factory.tabs[Q_LAND].head().unwrap().type_id, "MTNK");
        assert_eq!(factory.tabs[Q_LAND].head().unwrap().remaining, 0);
        assert_eq!(b.units().len(), units_before, "no fallback spawn");
        assert!(b.factory_delivery(20).is_none());
        let credits_blocked = b.credits();
        for _ in 0..8 {
            factory.advance_tab(&mut b, &rules, &mut meta, &mut next_id, Q_LAND);
        }
        assert_eq!(b.credits(), credits_blocked, "retry must not charge again");
        assert!(factory.tabs[Q_LAND].head().is_some());
        assert_eq!(
            b.units().len(),
            units_before,
            "retries must not spiral reinforce"
        );
        assert!(b.factory_delivery(20).is_none());

        // Ready again: one exit only, still no extra charge.
        assert!(b.begin_buildup(20, 0));
        assert!(b.buildup(20).is_none());
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(factory.tabs[Q_LAND].is_empty(), "ready factory exits once");
        assert_eq!(b.credits(), credits_blocked);
        let (vid, _) = b.factory_delivery(20).expect("single delivery");
        assert_eq!(b.units().len(), units_before + 1);
        assert_eq!(
            meta.get(&vid).and_then(|m| m.type_id.as_deref()),
            Some("MTNK")
        );
        for _ in 0..8 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(factory.tabs[Q_LAND].is_empty());
        assert_eq!(b.units().len(), units_before + 1, "no second spawn");
        assert_eq!(b.credits(), credits_blocked);
    }

    fn count_type(meta: &HashMap<u32, UnitMeta>, tid: &str) -> usize {
        meta.values()
            .filter(|m| m.type_id.as_deref().is_some_and(|t| eq_id(t, tid)))
            .count()
    }

    fn place_ready_refinery(
        factory: &mut Factory,
        b: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        cell: (i32, i32),
    ) {
        assert!(factory.build(b, "GAREFN").is_ok());
        let total = factory.tabs[Q_STRUCTURES]
            .head()
            .map(|j| j.total)
            .unwrap_or(1);
        for _ in 0..total {
            factory.tick(b, rules, meta, next_id);
        }
        assert!(
            factory
                .place(b, rules, meta, next_id, cell.0, cell.1)
                .is_ok()
        );
    }

    #[test]
    fn free_unit_player_zero_buildup_delivers_once_on_place() {
        let rules = allied_rules();
        assert_eq!(rules.buildup_ticks, 0);
        assert!(rules.free_unit_of("GAREFN").is_some());
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        let before = count_type(&meta, "CMIN");
        place_ready_refinery(
            &mut factory,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            (6, 5),
        );
        assert_eq!(
            count_type(&meta, "CMIN"),
            before + 1,
            "ready path grants miner"
        );
        // Second place of another FreeUnit building would need another refinery job;
        // same building must not double-grant on later ticks.
        let mid = count_type(&meta, "CMIN");
        for _ in 0..8 {
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(count_type(&meta, "CMIN"), mid, "no repeat grant");
    }

    #[test]
    fn free_unit_waits_buildup_then_delivers_once_on_ready() {
        let rules = allied_buildup_rules();
        assert!(rules.buildup_ticks > 0);
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        place_ready_refinery(
            &mut factory,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            (6, 5),
        );
        let refn = b
            .units()
            .iter()
            .find(|u| {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, "GAREFN"))
            })
            .map(|u| u.id)
            .expect("refinery placed");
        assert!(b.buildup(refn).is_some(), "still building up");
        assert_eq!(count_type(&meta, "CMIN"), 0, "no grant during buildup");
        let wait = rules.buildup_ticks.saturating_add(1);
        for _ in 0..wait {
            b.tick();
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert!(b.buildup(refn).is_none(), "ready");
        assert_eq!(count_type(&meta, "CMIN"), 1, "single grant on ready");
        for _ in 0..8 {
            b.tick();
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        assert_eq!(count_type(&meta, "CMIN"), 1, "batch ticks do not re-grant");
    }

    #[test]
    fn free_unit_lost_during_buildup_drops_without_grant() {
        let rules = allied_buildup_rules();
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        place_ready_refinery(
            &mut factory,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            (6, 5),
        );
        let refn = b
            .units()
            .iter()
            .find(|u| {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, "GAREFN"))
            })
            .map(|u| u.id)
            .unwrap();
        assert!(factory.pending_free.contains(&refn));
        assert!(b.remove_structure(refn));
        meta.remove(&refn);
        factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert!(factory.pending_free.is_empty());
        assert_eq!(count_type(&meta, "CMIN"), 0);
        assert_eq!(b.credits(), 10_000 - 2000, "only refinery was charged");
    }

    #[test]
    fn free_unit_invalid_and_non_mining_types() {
        // Invalid FreeUnit (building target) → no grant.
        let bad = Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[("0", "GACNST"), ("1", "GAPOWR"), ("2", "BADPAD")],
            ),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "BADPAD",
                &[
                    ("Strength", "800"),
                    ("Cost", "100"),
                    ("Power", "-10"),
                    ("Prerequisite", "POWER"),
                    ("FreeUnit", "GAPOWR"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "CMIN",
                &[("Strength", "240"), ("Cost", "1400"), ("Harvester", "yes")],
            ),
        ]));
        assert!(bad.free_unit_of("BADPAD").is_none());

        // Infantry FreeUnit (non-mining) still delivers the infantry once.
        let inf = Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[("0", "GACNST"), ("1", "GAPOWR"), ("2", "GAPILE")],
            ),
            ("InfantryTypes", &[("0", "E1")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Power", "-20"),
                    ("Prerequisite", "POWER"),
                    ("Factory", "InfantryType"),
                    ("FreeUnit", "E1"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "100"),
                    ("Cost", "200"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
        ]));
        let (mut b, mut meta, mut next_id) = yard_battle();
        seed_building(&mut b, &inf, &mut meta, &mut next_id, 10, "GAPOWR", (6, 2));
        let mut factory = Factory::new(0);
        factory.refresh(&b, &inf, &meta);
        assert!(factory.build(&mut b, "GAPILE").is_ok());
        let total = factory.tabs[Q_STRUCTURES].head().unwrap().total;
        for _ in 0..total {
            factory.tick(&mut b, &inf, &mut meta, &mut next_id);
        }
        assert!(
            factory
                .place(&mut b, &inf, &mut meta, &mut next_id, 6, 5)
                .is_ok()
        );
        assert_eq!(
            count_type(&meta, "E1"),
            1,
            "non-mining FreeUnit still grants"
        );
        assert_eq!(count_type(&meta, "CMIN"), 0);
    }

    fn grant_price_rules(soylent: Option<&str>) -> Rules {
        let mut map = allied_rules_sections();
        map.insert("Countries".into(), vec![("0".into(), "British".into())]);
        map.insert(
            "British".into(),
            vec![
                ("Side".into(), "GDI".into()),
                ("CostUnitsMult".into(), "0.875".into()),
                ("CostBuildingsMult".into(), "0.5".into()),
            ],
        );
        map.get_mut("GAPOWR").unwrap().extend([
            ("FactoryPlant".into(), "yes".into()),
            ("UnitsCostBonus".into(), "0.75".into()),
        ]);
        if let Some(value) = soylent {
            map.get_mut("CMIN")
                .unwrap()
                .push(("Soylent".into(), value.into()));
        }
        Rules::new(&map)
    }

    #[test]
    fn free_unit_immediate_failed_construction_uses_full_owner_quote() {
        for (country, soylent, plants, expected) in [
            (None, None, 0, 1400),
            (None, Some("1400"), 1, 1400),
            (Some("British"), Some("1400"), 2, 1225),
            (Some("British"), None, 0, 1225),
            (Some("British"), Some("0"), 1, 918),
            (Some("British"), None, 2, 689),
        ] {
            let rules = grant_price_rules(soylent);
            let (mut b, mut meta, mut next) = yard_battle();
            seed_building(&mut b, &rules, &mut meta, &mut next, 2, "GAREFN", (8, 2));
            for i in 0..plants {
                let at = (2 + 6 * i as i32, 9);
                seed_building(&mut b, &rules, &mut meta, &mut next, 3 + i, "GAPOWR", at);
            }
            let mut factory = Factory::new(0);
            factory.set_country(country);
            next = u32::MAX;
            let before = b.credits();
            factory.note_free_unit(&mut b, &rules, &mut meta, &mut next, 2);
            assert_eq!(b.credits(), before + expected);
            assert_eq!(count_type(&meta, "CMIN"), 0);
            assert!(factory.pending_free.is_empty());
        }
    }

    #[test]
    fn free_unit_failed_after_capture_prices_only_completed_plants_of_current_house() {
        let rules = grant_price_rules(None);
        let (mut b, mut meta, mut next) = yard_battle();
        b.set_campaign(true);
        seed_building(&mut b, &rules, &mut meta, &mut next, 2, "GAREFN", (8, 2));
        seed_building(&mut b, &rules, &mut meta, &mut next, 3, "GAPOWR", (2, 9));
        seed_building(&mut b, &rules, &mut meta, &mut next, 4, "GAPOWR", (8, 9));
        seed_building(&mut b, &rules, &mut meta, &mut next, 5, "GAPOWR", (12, 9));
        assert!(b.begin_buildup_for(2, 1));
        let mut factory = Factory::new(0);
        factory.note_free_unit(&mut b, &rules, &mut meta, &mut next, 2);
        assert_eq!(factory.pending_free, [2]);
        assert_eq!(b.scenario_transfer(&[2, 3, 4, 5], 1), vec![2, 3, 4, 5]);
        for id in [2, 3, 4] {
            b.assign_mission_house(id, 7);
        }
        b.assign_mission_house(5, 8);
        assert!(b.begin_buildup_for(3, 1));
        assert!(b.begin_buildup_for(4, 2));
        b.tick();
        let mut abilities = SessionAbilities::default();
        abilities.set_seat_countries(&[(1, "British".into())]);
        let mut income = [0; 256];
        let before = b.credits();
        next = u32::MAX;
        for _ in 0..2 {
            factory.tick_with_side_income(
                &mut b,
                &rules,
                &mut meta,
                &mut next,
                Some(FreeCredit::sides(&mut income, &abilities)),
            );
            assert_eq!(income[1], 918);
            assert_eq!(b.credits(), before);
            assert!(factory.pending_free.is_empty());
        }
    }

    #[test]
    fn free_unit_blocked_ring_refunds_soylent_or_cost() {
        let rules = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "TINY")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "TINY",
                &[
                    ("Strength", "800"),
                    ("Cost", "100"),
                    ("FreeUnit", "CMIN"),
                    ("Foundation", "1x1"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Cost", "1400"),
                    ("Soylent", "777"),
                    ("Harvester", "yes"),
                ],
            ),
        ]));
        // Seal every ring cell around a 1×1 at (1,1) with living infantry.
        let mut units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 800,
            kind: KIND_BUILDING,
        }];
        let mut uid = 2u32;
        for y in 0..3 {
            for x in 0..3 {
                if x == 1 && y == 1 {
                    continue;
                }
                units.push(Unit {
                    id: uid,
                    side: SIDE_PLAYER,
                    x,
                    y,
                    hp: 100,
                    kind: KIND_INFANTRY,
                });
                uid += 1;
            }
        }
        let mut b = Battle::new(3, 3, units, vec![false; 9]);
        b.set_economy(5_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("TINY".into()),
                max_hp: Some(800),
                sight: Some(1),
            },
        );
        assert!(b.reserve_structure(1, 1, 1));
        let before = b.credits();
        let mut next_id = uid;
        let mut credit = FreeCredit::Player(None);
        deliver_free_unit(&mut b, &rules, &mut meta, &mut next_id, 1, &mut credit);
        assert_eq!(count_type(&meta, "CMIN"), 0, "sealed ring grants nothing");
        assert_eq!(b.credits(), before + 777, "Soylent refund to owner");
    }

    #[test]
    fn free_unit_capture_blocked_refunds_new_owner_not_old_queue() {
        let rules = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "TINY")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "TINY",
                &[
                    ("Strength", "800"),
                    ("Cost", "100"),
                    ("FreeUnit", "CMIN"),
                    ("Foundation", "1x1"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Cost", "1400"),
                    ("Soylent", "555"),
                    ("Harvester", "yes"),
                ],
            ),
        ]));
        // Seal ring around 1×1 at (1,1).
        let mut units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 800,
            kind: KIND_BUILDING,
        }];
        let mut uid = 2u32;
        for y in 0..3 {
            for x in 0..3 {
                if x == 1 && y == 1 {
                    continue;
                }
                units.push(Unit {
                    id: uid,
                    side: SIDE_PLAYER,
                    x,
                    y,
                    hp: 100,
                    kind: KIND_INFANTRY,
                });
                uid += 1;
            }
        }
        let mut b = Battle::new(3, 3, units, vec![false; 9]);
        b.set_economy(5_000);
        b.set_campaign(true);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("TINY".into()),
                max_hp: Some(800),
                sight: Some(1),
            },
        );
        assert!(b.reserve_structure(1, 1, 1));
        // Capture during buildup window: owner becomes AI side 1 before delivery.
        let transferred = b.scenario_transfer(&[1], 1);
        assert_eq!(transferred, vec![1]);
        assert_eq!(live_unit(&b, 1).map(|u| u.side), Some(1));
        let player_before = b.credits();
        let mut ai_bag = 100u32;
        let mut income = [0u32; 256];
        let mut next_id = uid;
        // Old player queue sink must not receive; AI bag for side 1 must.
        let mut credit = FreeCredit::Ai {
            side: 1,
            country: None,
            balance: &mut ai_bag,
        };
        deliver_free_unit(&mut b, &rules, &mut meta, &mut next_id, 1, &mut credit);
        assert_eq!(count_type(&meta, "CMIN"), 0);
        assert_eq!(b.credits(), player_before, "must not refund former owner");
        assert_eq!(ai_bag, 100 + 555, "refund follows capture owner");

        // Unknown AI side (ally) with only player sink: drop, never mispay player.
        assert!(b.scenario_transfer(&[1], 2).contains(&1));
        let mut credit_drop = FreeCredit::Player(None);
        deliver_free_unit(&mut b, &rules, &mut meta, &mut next_id, 1, &mut credit_drop);
        assert_eq!(
            b.credits(),
            player_before,
            "unknown receiver must not grant"
        );

        // Side-income route after player→AI: income[1] gets refund, player untouched.
        assert!(b.scenario_transfer(&[1], 1).contains(&1));
        let abilities = SessionAbilities::default();
        let mut credit_sides = FreeCredit::sides(&mut income, &abilities);
        deliver_free_unit(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            1,
            &mut credit_sides,
        );
        assert_eq!(income[1], 555);
        assert_eq!(b.credits(), player_before);
    }

    #[test]
    fn free_unit_capture_then_open_ring_spawns_for_new_owner() {
        let rules = Rules::new(&sections(&[
            ("General", &[("BuildupTime", ".06")]),
            (
                "BuildingTypes",
                &[("0", "GACNST"), ("1", "GAPOWR"), ("2", "GAREFN")],
            ),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                ],
            ),
            (
                "GAPOWR",
                &[
                    ("Strength", "750"),
                    ("Cost", "800"),
                    ("Power", "200"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                ],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Power", "-40"),
                    ("Prerequisite", "POWER"),
                    ("Refinery", "yes"),
                    ("FreeUnit", "CMIN"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "1"),
                    ("Foundation", "3x3"),
                ],
            ),
            (
                "CMIN",
                &[("Strength", "240"), ("Cost", "1400"), ("Harvester", "yes")],
            ),
        ]));
        let (mut b, mut meta, mut next_id) = yard_battle();
        b.set_campaign(true);
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAPOWR",
            (6, 2),
        );
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        place_ready_refinery(
            &mut factory,
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            (6, 5),
        );
        let refn = b
            .units()
            .iter()
            .find(|u| {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|t| eq_id(t, "GAREFN"))
            })
            .map(|u| u.id)
            .unwrap();
        assert!(factory.pending_free.contains(&refn));
        assert!(b.buildup(refn).is_some());
        // Transfer to AI during buildup; delivery must spawn on AI side.
        assert!(b.scenario_transfer(&[refn], 1).contains(&refn));
        let wait = rules.buildup_ticks.saturating_add(2);
        for _ in 0..wait {
            b.tick();
            factory.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let miner = b.units().iter().find(|u| {
            meta.get(&u.id)
                .and_then(|m| m.type_id.as_deref())
                .is_some_and(|t| eq_id(t, "CMIN"))
        });
        let miner = miner.expect("FreeUnit after capture");
        assert_eq!(miner.side, 1, "spawn follows new owner");
        assert_eq!(count_type(&meta, "CMIN"), 1);
    }

    fn grant_site(foundation: (i32, i32), open: &[(usize, usize)]) -> Battle {
        let refinery = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_BUILDING,
            x: 4,
            y: 4,
            hp: 1000,
        };
        let enemy = Unit {
            id: 2,
            side: 1,
            x: 11,
            y: 11,
            ..refinery
        };
        let mut blocked = vec![!open.is_empty(); 12 * 12];
        for y in 4..4 + foundation.1 as usize {
            for x in 4..4 + foundation.0 as usize {
                blocked[y * 12 + x] = false;
            }
        }
        for &(x, y) in open {
            blocked[y * 12 + x] = false;
        }
        blocked[11 * 12 + 11] = false;
        let mut b = Battle::new(12, 12, vec![refinery, enemy], blocked);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        assert!(b.reserve_structure(1, foundation.0, foundation.1));
        if foundation == (4, 3) {
            assert!(b.set_refinery_access(1, true));
        }
        b.set_economy(2_000);
        b
    }

    fn grant_miner(b: &mut Battle, rules: &Rules) -> Option<(i32, i32)> {
        let mut meta = HashMap::from([(
            1,
            UnitMeta {
                type_id: Some("GAREFN".into()),
                max_hp: Some(1000),
                sight: Some(1),
            },
        )]);
        let mut next = 3;
        deliver_free_unit(
            b,
            rules,
            &mut meta,
            &mut next,
            1,
            &mut FreeCredit::Player(None),
        );
        let vehicle = live_unit(b, 3);
        assert_eq!(next, if vehicle.is_some() { 4 } else { 3 });
        assert_eq!(count_type(&meta, "CMIN"), usize::from(vehicle.is_some()));
        vehicle.map(|m| (m.x, m.y))
    }

    #[test]
    fn free_unit_primary_is_south_of_the_center_before_overlay_preference() {
        let mut b = grant_site((3, 1), &[]);
        b.set_mineral_present(5, 5, true);
        assert_eq!(grant_miner(&mut b, &allied_rules()), Some((5, 5)));
        assert_eq!(b.body_yaw32(3), Some(90 * 32));
        assert_eq!(b.credits(), 2_000);
    }

    #[test]
    fn free_unit_search_rotates_the_first_visible_ring_by_simulation_frame() {
        let rules = allied_rules();
        let cells = [(3, 3), (3, 5), (4, 3), (5, 3), (3, 4)];
        for frame in 0..cells.len() * 2 {
            let mut b = grant_site((4, 3), &[]);
            for _ in 0..=frame {
                b.tick();
            }
            assert_eq!(
                grant_miner(&mut b, &rules),
                Some(cells[frame % cells.len()])
            );
            assert_eq!(b.body_yaw32(3), Some(135 * 32));
        }
    }

    #[test]
    fn free_unit_single_and_double_pockets_are_not_routes_to_a_resource() {
        let rules = allied_rules();
        for double in [false, true] {
            let mut open = vec![(3, 4), (6, 3), (6, 2), (6, 1)];
            if double {
                open.push((2, 4));
            }
            let mut b = grant_site((4, 3), &open);
            b.set_mineral_present(6, 1, true);
            assert_eq!(grant_miner(&mut b, &rules), Some((3, 4)));
            assert_eq!(b.credits(), 2_000);
            // The only opening from this pocket is its second cell, if present.
            assert_eq!(b.spawn_cell_open(2, 4, 0), double);
        }
    }

    #[test]
    fn free_unit_search_prefers_bare_ground_then_allows_live_overlays() {
        use rera21_sim::battle::{PowerupKind, PowerupWeight};
        let rules = allied_rules();
        for both in [false, true] {
            let mut b = grant_site((4, 3), &[(3, 4), (6, 3)]);
            b.set_mineral_present(3, 4, true);
            b.set_mineral_present(6, 3, both);
            let expected = if both { (3, 4) } else { (6, 3) };
            assert_eq!(grant_miner(&mut b, &rules), Some(expected));
        }
        let mut b = grant_site((4, 3), &[(3, 4), (6, 3)]);
        b.field_set_powerups(&[PowerupWeight {
            kind: PowerupKind::Money,
            shares: 1,
            water_ok: false,
            data: 100,
        }]);
        assert!(b.field_seed_crate(3, 4, None, false, None));
        assert_eq!(b.field_peek_crate(3, 4), None);
        assert_eq!(grant_miner(&mut b, &rules), Some((6, 3)));
        assert_eq!(b.field_crates().len(), 1);
    }

    #[test]
    fn free_unit_nearby_rejects_high_and_off_map_cells_and_bridge_decks() {
        use rera21_sim::map::terrain::{BridgeDeck, Grid, LandKind};
        let rules = allied_rules();
        for gap in [1, 2] {
            let mut b = grant_site((4, 3), &[(3, 4), (6, 3)]);
            let mut levels = vec![0; 12 * 12];
            levels[4 * 12 + 3] = gap;
            assert!(b.set_ground_levels(levels));
            let expected = if gap == 1 { (3, 4) } else { (6, 3) };
            assert_eq!(grant_miner(&mut b, &rules), Some(expected));
        }
        let mut b = grant_site((4, 3), &[(3, 4), (6, 3)]);
        let mut mask = vec![true; 12 * 12];
        mask[4 * 12 + 3] = false;
        assert!(b.set_playable(mask));
        assert_eq!(grant_miner(&mut b, &rules), Some((6, 3)));
        for (deck, rise) in [(BridgeDeck::Low, 1), (BridgeDeck::High, 4)] {
            let mut b = grant_site((4, 3), &[(3, 4), (6, 3)]);
            let mut grid = Grid::default();
            grid.resize(12, 12);
            assert!(b.bind_terrain(grid));
            assert!(b.set_terrain_bridge(3, 4, deck, rise, Some(LandKind::Road)));
            assert_eq!(grant_miner(&mut b, &rules), Some((6, 3)));
        }
    }

    #[test]
    fn free_unit_search_keeps_the_anchors_terrain_zone() {
        use rera21_sim::map::terrain::{Grid, LandKind};
        let mut b = grant_site((4, 3), &[(2, 4), (8, 4)]);
        let mut grid = Grid::default();
        grid.resize(12, 12);
        for row in grid.cells_mut().chunks_exact_mut(12) {
            row[3].land = LandKind::Water;
        }
        assert!(b.bind_terrain(grid));
        assert_eq!(grant_miner(&mut b, &allied_rules()), Some((8, 4)));
    }

    #[test]
    fn free_unit_wheel_pick_still_needs_final_admission_or_a_refund() {
        use rera21_sim::map::terrain::{Grid, LandKind, LandSpeeds};
        let mut entries = allied_rules_sections();
        entries
            .get_mut("CMIN")
            .unwrap()
            .push(("SpeedType".into(), "Track".into()));
        let rules = Rules::new(&entries);
        for overlay in [false, true] {
            let mut b = grant_site((4, 3), &[(3, 3), (3, 5)]);
            let mut grid = Grid::default();
            grid.resize(12, 12);
            let mut speeds = LandSpeeds::default();
            speeds.set(LandKind::Rough, SpeedClass::Track, 0);
            grid.set_land_speeds(speeds);
            let restricted = if overlay { 5 * 12 + 3 } else { 3 * 12 + 3 };
            grid.cells_mut()[restricted].land = LandKind::Rough;
            assert!(b.bind_terrain(grid));
            b.set_mineral_present(3, 3, overlay);
            // When the first cell has an overlay, the first search selects
            // restricted ground. The second search may select the overlay.
            if overlay {
                assert_eq!(grant_miner(&mut b, &rules), Some((3, 3)));
                assert_eq!(b.credits(), 2_000);
            } else {
                // Both searches pick the same refused cell. No extra spiral.
                assert_eq!(grant_miner(&mut b, &rules), None);
                assert_eq!(b.credits(), 2_000 + 1_400);
            }
        }
    }

    #[test]
    fn free_unit_search_reaches_second_ring_before_refund() {
        let rules = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "TINY")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "TINY",
                &[
                    ("Strength", "800"),
                    ("Cost", "100"),
                    ("FreeUnit", "CMIN"),
                    ("Foundation", "1x1"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Cost", "1400"),
                    ("Soylent", "321"),
                    ("Harvester", "yes"),
                ],
            ),
        ]));
        // 5×5 map: building at (2,2). Seal distance-1 ring; leave (0,0) open on ring 2.
        let mut units = vec![Unit {
            id: 1,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 800,
            kind: KIND_BUILDING,
        }];
        let mut uid = 2u32;
        for y in 1..4 {
            for x in 1..4 {
                if x == 2 && y == 2 {
                    continue;
                }
                units.push(Unit {
                    id: uid,
                    side: SIDE_PLAYER,
                    x,
                    y,
                    hp: 100,
                    kind: KIND_INFANTRY,
                });
                uid += 1;
            }
        }
        let mut b = Battle::new(5, 5, units, vec![false; 25]);
        b.set_economy(2_000);
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("TINY".into()),
                max_hp: Some(800),
                sight: Some(1),
            },
        );
        assert!(b.reserve_structure(1, 1, 1));
        let before = b.credits();
        let mut next_id = uid;
        let mut credit = FreeCredit::Player(None);
        deliver_free_unit(&mut b, &rules, &mut meta, &mut next_id, 1, &mut credit);
        assert_eq!(count_type(&meta, "CMIN"), 1);
        assert_eq!(b.credits(), before);
        let miner = live_unit(&b, uid).unwrap();
        assert_eq!((miner.x, miner.y), (0, 0));
    }

    #[test]
    fn aircraft_slots_primary_and_rally_follow_real_producers() {
        use super::catalog::{P_AIR, P_WAR};
        use super::queues::Q_AIRCRAFT;
        let rules = Rules::new(&sections(&[
            (
                "General",
                &[("PadAircraft", "ORCA"), ("MaximumQueuedObjects", "5")],
            ),
            (
                "BuildingTypes",
                &[("0", "GACNST"), ("1", "GAAIRC"), ("2", "GAWEAP")],
            ),
            ("AircraftTypes", &[("0", "ORCA")]),
            ("VehicleTypes", &[("0", "MTNK")]),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("Cost", "5000"),
                    ("Factory", "BuildingType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "-1"),
                    ("Sight", "4"),
                ],
            ),
            (
                "GAAIRC",
                &[
                    ("Strength", "600"),
                    ("Cost", "1000"),
                    ("Power", "-50"),
                    ("Factory", "AircraftType"),
                    ("Helipad", "yes"),
                    ("NumberOfDocks", "4"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "5"),
                ],
            ),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Cost", "2000"),
                    ("Factory", "UnitType"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                    ("Sight", "4"),
                ],
            ),
            (
                "ORCA",
                &[
                    ("Strength", "150"),
                    ("Cost", "1000"),
                    ("Prerequisite", "GAAIRC"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "3"),
                    ("AirportBound", "yes"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Cost", "700"),
                    ("Prerequisite", "FACTORY"),
                    ("Owner", "British,French,Germans,Americans,Alliance"),
                    ("TechLevel", "2"),
                ],
            ),
        ]));
        let (mut b, mut meta, mut next_id) = yard_battle();
        // scenario_transfer is campaign-gated; yard_battle is player-only.
        b.set_campaign(true);
        let mut factory = Factory::new(0);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.air_slots, 0, "no helipad yet");
        {
            let (cards, _, _) = factory.view();
            assert!(cards.iter().any(|c| c.type_id == "ORCA"));
            let orca = cards.iter().find(|c| c.type_id == "ORCA").unwrap();
            assert!(!orca.enabled, "no air factory / zero slots");
        }

        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            10,
            "GAAIRC",
            (8, 2),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            20,
            "GAWEAP",
            (2, 8),
        );
        seed_building(
            &mut b,
            &rules,
            &mut meta,
            &mut next_id,
            30,
            "GAWEAP",
            (8, 8),
        );
        assert!(b.begin_buildup(10, 20));
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.power.drain, 50);
        assert_eq!(factory.air_slots, 4);
        assert!(
            factory
                .view()
                .0
                .iter()
                .any(|c| c.type_id == "ORCA" && c.enabled)
        );
        assert!(find_air_pad(&b, &rules, &meta, &factory.primary, &factory.pads).is_none());
        for _ in 0..21 {
            b.tick();
        }
        assert_eq!(b.buildup(10), None);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.air_slots, 4);
        assert_eq!(factory.primary_factory(P_AIR), Some(10));
        // Primary war factory is min living GAWEAP id.
        assert_eq!(factory.primary_factory(P_WAR), Some(20));
        assert!(
            factory.rally_of(20).is_some(),
            "default rally on war factory"
        );
        assert!(
            factory.rally_of(10).is_none(),
            "AircraftType does not auto-rally"
        );
        assert!(factory.set_rally(20, 12, 12));
        assert_eq!(factory.rally_of(20), Some((12, 12)));

        {
            let (cards, _, _) = factory.view();
            let orca = cards.iter().find(|c| c.type_id == "ORCA").unwrap();
            assert_eq!(orca.tab, TAB_AIRCRAFT);
            assert!(orca.enabled, "helipad + slots enable aircraft");
        }
        assert!(factory.build(&mut b, "ORCA").is_ok());
        assert_eq!(factory.tabs[Q_AIRCRAFT].len(), 1);

        // Capture / lose the only airfield → slots zero, orphan queue refunds.
        assert_eq!(b.scenario_transfer(&[10], 1), vec![10]);
        factory.refresh(&b, &rules, &meta);
        assert_eq!(factory.air_slots, 0);
        assert_eq!(factory.primary_factory(P_AIR), None);
        // Gate purge drops the aircraft job once the producer is gone.
        let _ = factory.cancel(&mut b); // flush deferred orphan refund
        assert!(factory.tabs[Q_AIRCRAFT].is_empty());
    }

    #[test]
    fn base_normal_and_ally_build_gate_placement_anchors() {
        use super::super::BattleSession;
        use serde_json::json;

        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 24,
            "height": 24,
            "blocked": [],
            "rules": {
                "BuildingTypes": [
                    ["0", "GACNST"],
                    ["1", "GAPOWR"],
                    ["2", "GAWALL"],
                    ["3", "GAREFN"],
                    ["4", "GAGATE"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Foundation", "4x4"],
                    ["Factory", "BuildingType"],
                    ["ConstructionYard", "yes"],
                    ["Adjacent", "2"]
                ],
                "GAPOWR": [
                    ["Strength", "750"],
                    ["Foundation", "2x2"],
                    ["Power", "200"],
                    ["Adjacent", "2"],
                    ["EligibileForAllyBuilding", "yes"],
                    ["Owner", "British,French,Germans,Americans,Alliance"]
                ],
                "GAWALL": [
                    ["Strength", "300"],
                    ["Foundation", "1x1"],
                    ["Wall", "yes"],
                    ["BaseNormal", "no"],
                    ["Adjacent", "2"]
                ],
                "GAREFN": [
                    ["Strength", "1000"],
                    ["Foundation", "3x3"],
                    ["Adjacent", "2"],
                    ["Owner", "British,French,Germans,Americans,Alliance"]
                ],
                "GAGATE": [
                    ["Strength", "400"],
                    ["Foundation", "1x1"],
                    ["Wall", "yes"],
                    ["BaseNormal", "no"],
                    ["EligibileForAllyBuilding", "yes"],
                    ["Adjacent", "2"]
                ]
            },
            "types": {
                "1": "GACNST",
                "2": "GAWALL",
                "3": "GAPOWR",
                "4": "GAREFN",
                "5": "GAGATE",
                "6": "GAGATE"
            },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 10, "y": 10, "hp": 1000},
                {"id": 2, "side": 0, "kind": 2, "x": 20, "y": 2, "hp": 300},
                {"id": 3, "side": 1, "kind": 2, "x": 2, "y": 18, "hp": 750},
                {"id": 4, "side": 1, "kind": 2, "x": 18, "y": 18, "hp": 1000},
                {"id": 5, "side": 1, "kind": 2, "x": 2, "y": 2, "hp": 400},
                {"id": 6, "side": 0, "kind": 2, "x": 2, "y": 9, "hp": 400}
            ]
        });
        let mut session = BattleSession::new();
        let resp = session.handle(&serde_json::to_vec(&body).unwrap());
        assert!(
            matches!(resp, super::super::BattleResponse::State { .. }),
            "expected start, got {resp:?}"
        );

        // 4×4 yard@(10,10) Adjacent=2 → (16,16) ok, (17,10) out.
        assert!(session.placement_adjacent(16, 16, 1, 1, 2));
        assert!(!session.placement_adjacent(17, 10, 1, 1, 2));
        // Wall BaseNormal=no does not extend the zone around (20,2).
        assert!(
            !session.placement_adjacent(22, 2, 1, 1, 2),
            "wall must not anchor"
        );

        // An eligible own gate still needs the shared-building option.
        assert!(!session.placement_adjacent(4, 9, 1, 1, 2));
        assert!(!session.placement_adjacent(4, 18, 1, 1, 2));
        session.set_ally_build(true);
        assert!(session.ally_build());
        assert!(session.placement_adjacent(4, 9, 1, 1, 2));
        assert!(!session.placement_adjacent(4, 2, 1, 1, 2));
        assert!(
            !session.placement_adjacent(4, 18, 1, 1, 2),
            "ally-build alone does not invent alliances"
        );
        if let Some(battle) = session.battle.as_mut() {
            assert!(battle.set_campaign_alliance(0, 1, true));
        }
        assert!(
            session.placement_adjacent(4, 18, 1, 1, 2),
            "allied EligibileForAllyBuilding + BaseNormal anchors when ally-build is on"
        );
        // BaseNormal default yes but missing EligibileForAllyBuilding → no ally reach.
        assert!(
            !session.placement_adjacent(20, 18, 1, 1, 2),
            "ally BaseNormal alone is not enough"
        );
        // An eligible allied gate grants reach independently of BaseNormal.
        assert!(session.placement_adjacent(4, 2, 1, 1, 2));
        // Preview path shares adjacent_to_own with commit_place.
        assert!(session.placement_adjacent(3, 18, 1, 1, 2));
        assert!(!session.placement_adjacent(8, 18, 1, 1, 2));
        session.set_ally_build(false);
        assert!(!session.placement_adjacent(4, 18, 1, 1, 2));
        assert!(!session.placement_adjacent(4, 9, 1, 1, 2));
        assert!(!session.placement_adjacent(4, 2, 1, 1, 2));
    }
}
