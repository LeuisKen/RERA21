//! Building cash wells, house self-heal, absorb-cargo headcount, Quarters binding,
//! spy infiltrate settlement, and bio-reactor ExtraPower.
//! Oil wells / InfantryGainSelfHeal / UnitsGainSelfHeal parse once at start.
//! Hospital enter-heal, grinder refund, tank bunker dock, and spy approach live in
//! `rera21_sim::battle` entry / engineers; this layer settles follow-up effects.

mod energy;
mod infiltration;
pub use infiltration::{InfiltrationCue, InfiltrationKind};

use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
use rera21_sim::battle::SIDE_ENEMY;
use rera21_sim::battle::{
    Battle, BuildingPulse, KIND_BASE, KIND_INFANTRY, KIND_TANK, Quarters, SIDE_NEUTRAL, SIDE_PLAYER,
};

use super::UnitMeta;
use crate::rules::{Sections, eq_key, parse_bool, parse_i32_floor, parse_number};

use energy::{
    CargoHeads, EnergyBonus, grid_power_adjust, index_cargo_heads, passenger_extra_power,
    scaled_power_output,
};
use infiltration::{
    InfiltrateEffects, InfiltrateTarget, SpyGlobals, apply_infiltrated, parse_build_tech,
    parse_infiltrate_target, parse_spy_globals,
};

pub(super) use energy::{
    EnergyBonus as FacilityEnergyBonus, scaled_power_output as facility_scaled_power,
};
pub(super) use infiltration::InfiltrateEffects as FacilityInfiltrateEffects;

#[derive(Clone, Copy, Debug)]
struct CashRules {
    startup: u32,
    amount: u32,
    needs_engineer: bool,
    /// A payout occurs when the countdown reaches one.
    delay: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct TypeBonus {
    cash: Option<CashRules>,
    infantry_gain: u32,
    units_gain: u32,
}

/// Rules-bound facility admission / power marks (merged into sim [`Quarters`]).
#[derive(Clone, Copy, Debug, Default)]
struct FacilityMarks {
    repairable: Option<bool>,
    too_big_to_fit_under_bridge: bool,
    spyable: bool,
    hospital: bool,
    grinding: bool,
    cloning: bool,
    bunker: bool,
    infantry_absorb: bool,
    unit_absorb: bool,
    infiltrate: bool,
    bunkerable: bool,
    refund: u32,
    extra_power: i32,
    /// Rated `Power=` for HP-scaled ExtraPower pairing.
    power: i32,
    any: bool,
}

/// Mobile type flags for house self-heal arm selection (parsed once).
/// AircraftTypes never receive house self-heal; Organic vehicles use the infantry arm.
#[derive(Clone, Copy, Debug, Default)]
struct MobileTraits {
    organic: bool,
    aircraft: bool,
}

#[derive(Clone, Copy, Debug)]
struct Well {
    side: u8,
    cooldown: u32,
    rules: CashRules,
    /// Positive startup waiting to grant after a neutral→owner transition.
    pending_startup: u32,
    /// After neutral capture, skip one periodic pass so amount waits a full delay.
    hold_periodic: bool,
    /// Last `sync_wells` epoch that observed this well (stale → retain drop).
    epoch: u32,
}

/// Copy view returned from cache resolve (storage keeps a separate type key).
#[derive(Clone, Copy, Debug)]
struct ResolvedView {
    bonus: TypeBonus,
    mobile: MobileTraits,
}

#[derive(Clone, Debug)]
struct ResolvedEntry {
    bonus: TypeBonus,
    mobile: MobileTraits,
    /// Last sync/heal epoch that touched this cache row.
    epoch: u32,
    /// Lowercased type id used to build this row (same-id morph invalidates).
    type_key: Option<Box<str>>,
}

#[derive(Clone, Copy, Debug)]
struct HealRules {
    infantry_frames: u32,
    infantry_amount: i32,
    unit_frames: u32,
    unit_amount: i32,
}

impl Default for HealRules {
    fn default() -> Self {
        Self {
            infantry_frames: 1000,
            infantry_amount: 1,
            unit_frames: 1000,
            unit_amount: 1,
        }
    }
}

/// Per-session oil income + house self-heal + facility follow-ups.
/// Built once at start; `tick` each economy frame.
pub(super) struct Facilities {
    /// Lowercased type id → building bonus fields (parsed once).
    types: HashMap<String, TypeBonus>,
    /// Lowercased type id → facility / Quarters marks (parsed once).
    facilities: HashMap<String, FacilityMarks>,
    /// Lowercased type id → infiltrate resolution marks.
    infiltrate_targets: HashMap<String, InfiltrateTarget>,
    /// Lowercased vehicle / aircraft type id → organic / aircraft flags (parsed once).
    mobile: HashMap<String, MobileTraits>,
    /// Living cash wells by unit id (BTree for stable grant order).
    wells: BTreeMap<u32, Well>,
    /// Cached bonus + mobile traits per unit id (avoids per-tick case folding).
    resolved: BTreeMap<u32, ResolvedEntry>,
    /// Reused heal target buffer (cleared after each heal pass).
    heal_targets: Vec<(u32, i32)>,
    /// Reused ExtraPower bonus buffer.
    energy_buf: Vec<EnergyBonus>,
    /// Reused carrier → cargo heads (one passenger pass per economy tick).
    cargo_heads: HashMap<u32, CargoHeads>,
    spy: SpyGlobals,
    pending: InfiltrateEffects,
    /// Per-side GetPowerOutput delta vs HP-scaled `Power=` scan (ExtraPower buildings).
    extra_power_by_side: [i32; 256],
    /// Non-player credit balances for spy money-steal (session snapshots each tick).
    side_purse: [u32; 256],
    heal: HealRules,
    healing: [[u32; 2]; 256],
    active_healing: bool,
    any_cash: bool,
    any_heal: bool,
    any_facility: bool,
    /// Shared epoch for facility coverage, wells and cached unit types.
    sync_epoch: u32,
}

impl Default for Facilities {
    fn default() -> Self {
        Self {
            types: HashMap::new(),
            facilities: HashMap::new(),
            infiltrate_targets: HashMap::new(),
            mobile: HashMap::new(),
            wells: BTreeMap::new(),
            resolved: BTreeMap::new(),
            heal_targets: Vec::new(),
            energy_buf: Vec::new(),
            cargo_heads: HashMap::new(),
            spy: SpyGlobals::default(),
            pending: InfiltrateEffects::default(),
            extra_power_by_side: [0; 256],
            side_purse: [0; 256],
            heal: HealRules::default(),
            healing: [[0; 2]; 256],
            active_healing: false,
            any_cash: false,
            any_heal: false,
            any_facility: false,
            sync_epoch: 0,
        }
    }
}

impl Facilities {
    pub(super) fn stamp_income(&self, state: &mut rera21_sim::battle::SyncStamp) {
        state.word(self.wells.len() as u32);
        for (&id, well) in &self.wells {
            state.word(id);
            state.word(u32::from(well.side));
            state.word(well.cooldown);
            state.word(well.pending_startup);
            state.word(u32::from(well.hold_periodic));
        }
    }

    /// Parse building bonus fields once; seed wells from the opening roster.
    /// Caller should run [`Self::bind_quarters`] once after construction so spy /
    /// hospital / grind marks are live before the first order.
    pub(super) fn new(
        sections: Option<&Sections>,
        battle: &Battle,
        meta: &HashMap<u32, UnitMeta>,
    ) -> Self {
        let mut fac = Self::default();
        if let Some(sections) = sections {
            fac.ingest(sections);
        }
        fac.sync_wells(battle, meta);
        fac
    }

    /// Bind rules facility marks into sim Quarters for the current roster.
    /// Safe to call after reinforce / morph; also runs each [`Self::tick_by_side`].
    pub(super) fn bind_quarters(&mut self, battle: &mut Battle, meta: &HashMap<u32, UnitMeta>) {
        self.sync_quarters(battle, meta);
    }

    /// One economy step: oil income + stacked self-heal. Returns side-1 oil credits this frame.
    /// Test / legacy adapter over [`Self::tick_by_side`].
    #[cfg(test)]
    pub(super) fn tick(&mut self, battle: &mut Battle, meta: &HashMap<u32, UnitMeta>) -> u32 {
        let mut income = [0u32; 256];
        self.tick_by_side(battle, meta, &mut income);
        income[usize::from(SIDE_ENEMY)]
    }

    /// Multi-side oil + heal + Quarters bind + infiltrate/recycle settle + ExtraPower.
    /// Player grants hit the ledger; other combatants add into `income[side]`.
    pub(super) fn tick_by_side(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        income: &mut [u32; 256],
    ) {
        // Always refresh facility Quarters from rules when any marks were parsed.
        if self.any_facility {
            self.sync_quarters(battle, meta);
        }

        let tick = battle.tick_count();
        let oil = self.any_cash;
        let heal = self.heal_due(tick);
        self.sync_wells(battle, meta);
        if oil {
            self.tick_wells(battle, income);
        }
        if heal {
            self.tick_heal(battle, meta, tick);
        }

        self.settle_building_pulses(battle, meta, income);
        self.refresh_extra_power(battle, meta);
    }

    /// Snapshot a combatant purse for spy Storage steal (player still uses the ledger).
    pub(super) fn set_side_purse(&mut self, side: u8, credits: u32) {
        if let Some(slot) = self.side_purse.get_mut(usize::from(side)) {
            *slot = credits;
        }
    }

    /// Drain pending infiltrate follow-ups for session vision / AI purse / AI unlock wiring.
    /// After [`Self::tick_with_factory`], player stolen-tech / veteran / blackout are already
    /// applied; the session must consume `shroud_reset` + remaining `side_credits` (and any
    /// AI blackout / stolen / veteran rows) each economy tick.
    pub(super) fn take_infiltrate_effects(&mut self) -> InfiltrateEffects {
        self.pending.take()
    }

    /// Push stolen-tech planning sides into the player production catalog.
    /// AI spy unlocks remain in pending for [`Self::take_infiltrate_effects`].
    pub(super) fn apply_stolen_tech(&mut self, factory: &mut super::factory::Factory) {
        let mut keep = Vec::new();
        for (spy_side, planning) in self.pending.stolen_tech.drain(..) {
            if spy_side == SIDE_PLAYER {
                factory.add_stolen_tech(planning);
            } else {
                keep.push((spy_side, planning));
            }
        }
        self.pending.stolen_tech = keep;
    }

    /// Push spy factory infiltrations into veteran production unlocks.
    pub(super) fn apply_veteran_factory(&mut self, factory: &mut super::factory::Factory) {
        let mut keep = Vec::new();
        for (spy_side, kind) in self.pending.veteran_factory.drain(..) {
            // Player production catalog owns the human arm; AI seats stay in pending.
            if spy_side == SIDE_PLAYER {
                factory.add_veteran_type(kind);
            } else {
                keep.push((spy_side, kind));
            }
        }
        self.pending.veteran_factory = keep;
    }

    /// Apply pending player-side power blackouts and fold ExtraPower into the grid.
    pub(super) fn apply_power_to_factory(&mut self, factory: &mut super::factory::Factory) {
        factory.set_extra_output(self.extra_power(SIDE_PLAYER));
        self.pending.power_blackout.retain(|&(side, frames)| {
            if side != SIDE_PLAYER {
                return true;
            }
            factory.apply_power_blackout(frames);
            false
        });
    }

    /// Full facility economy step: stolen tech, veteran unlocks, ExtraPower, blackout.
    /// Prefer this over [`Self::tick_by_side`] once the session passes `factory`.
    pub(super) fn tick_with_factory(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        income: &mut [u32; 256],
        factory: &mut super::factory::Factory,
    ) {
        self.tick_by_side(battle, meta, income);
        self.apply_stolen_tech(factory);
        self.apply_veteran_factory(factory);
        self.apply_power_to_factory(factory);
    }

    /// Grid fold for `side`: GetPowerOutput − HP-scaled `Power=` (updated each tick).
    pub(super) fn extra_power(&self, side: u8) -> i32 {
        self.extra_power_by_side
            .get(usize::from(side))
            .copied()
            .unwrap_or(0)
    }

    /// Share the settlement index. Only keyed lookups are used, so the
    /// sequence of simulation changes stays in roster order.
    pub(super) fn absorber_loaded(&self, id: u32, meta: &HashMap<u32, UnitMeta>) -> Option<bool> {
        let marks = self.lookup_facility(meta.get(&id)?.type_id.as_deref()?)?;
        (marks.infantry_absorb && marks.extra_power > 0).then(|| self.cargo_heads.contains_key(&id))
    }

    /// HP-scaled power for one absorb building: `(Power + ExtraPower×cargo) × hp/max`.
    /// Uses the last [`Self::refresh_extra_power`] / [`Self::energy_bonuses`] cargo index
    /// when present; otherwise counts that carrier once via `Battle::cargo_count`.
    pub(super) fn absorb_power_output(
        &self,
        battle: &Battle,
        meta: &HashMap<u32, UnitMeta>,
        building: u32,
    ) -> i32 {
        let Some(unit) = super::unit_by_sorted_id(battle.units(), building) else {
            return 0;
        };
        if unit.hp <= 0 || unit.kind != KIND_BASE {
            return 0;
        }
        let Some(marks) = meta
            .get(&building)
            .and_then(|m| m.type_id.as_deref())
            .and_then(|tid| self.lookup_facility(tid))
        else {
            return 0;
        };
        let passengers = self
            .cargo_heads
            .get(&building)
            .map(|h| h.total)
            .unwrap_or_else(|| battle.cargo_count(building) as u32);
        let passenger = if marks.infantry_absorb || marks.unit_absorb {
            passenger_extra_power(marks.extra_power.max(0), passengers)
        } else {
            0
        };
        let max_hp = meta
            .get(&building)
            .and_then(|m| m.max_hp)
            .filter(|&h| h > 0)
            .unwrap_or_else(|| unit.hp.max(1));
        scaled_power_output(marks.power, passenger, unit.hp, max_hp)
    }

    /// Per-building ExtraPower passenger rows for `side` (fills reusable buffer).
    pub(super) fn energy_bonuses(
        &mut self,
        battle: &Battle,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
    ) -> &[EnergyBonus] {
        index_cargo_heads(battle, &mut self.cargo_heads);
        self.fill_energy_bonuses(battle, meta, side);
        self.energy_buf.as_slice()
    }

    /// Living infantry / vehicle cargo inside kind-2 carriers of `side`.
    /// Match power grids pair this with `ExtraPower` for bio-reactor income.
    /// Enter admission (absorb vs bunker vs hospital) stays in sim `entry`.
    /// One passenger pass + id binary search — no per-rider full roster scan.
    pub(super) fn absorb_cargo_count(battle: &Battle, side: u8) -> (u32, u32) {
        let mut infantry = 0u32;
        let mut units = 0u32;
        let roster = battle.units();
        for (carrier, passenger) in battle.passengers() {
            if passenger.hp <= 0 {
                continue;
            }
            let Some(host) = super::unit_by_sorted_id(roster, carrier) else {
                continue;
            };
            if host.hp <= 0 || host.side != side || host.kind != KIND_BASE {
                continue;
            }
            if passenger.kind == KIND_INFANTRY {
                infantry = infantry.saturating_add(1);
            } else if passenger.kind == KIND_TANK {
                units = units.saturating_add(1);
            }
        }
        (infantry, units)
    }

    fn ingest(&mut self, sections: &Sections) {
        // One lowercase section index for warmup (avoids per-building linear scans).
        let mut index: HashMap<String, &[(String, String)]> = HashMap::new();
        for (k, v) in sections.iter() {
            let key = k.trim().to_ascii_lowercase();
            index.entry(key).or_insert(v.as_slice());
        }
        self.heal = parse_heal_rules_indexed(&index);
        self.spy = parse_spy_globals(&index);
        let build_tech = parse_build_tech(&index);
        let powers: HashMap<String, u32> =
            super::support::weapon_ids(index.get("superweapontypes").copied().unwrap_or_default())
                .map(|(idx, _, lower)| (lower, idx))
                .collect();
        let refund_1000 = parse_refund_percent_1000(&index);

        let mut building_ids: Vec<String> = Vec::new();
        if let Some(list) = index.get("buildingtypes") {
            for (_k, name) in *list {
                let id = name.trim();
                if id.is_empty() {
                    continue;
                }
                building_ids.push(id.to_ascii_lowercase());
            }
        }
        let mut infantry_ids: Vec<String> = Vec::new();
        if let Some(list) = index.get("infantrytypes") {
            for (_k, name) in *list {
                let id = name.trim();
                if id.is_empty() {
                    continue;
                }
                infantry_ids.push(id.to_ascii_lowercase());
            }
        }
        let mut vehicle_ids: Vec<String> = Vec::new();
        if let Some(list) = index.get("vehicletypes") {
            for (_k, name) in *list {
                let id = name.trim();
                if id.is_empty() {
                    continue;
                }
                vehicle_ids.push(id.to_ascii_lowercase());
            }
        }

        for id in &building_ids {
            let bonus = parse_type_bonus_indexed(&index, id);
            if bonus.cash.is_some() {
                self.any_cash = true;
            }
            if bonus.infantry_gain > 0 || bonus.units_gain > 0 {
                self.any_heal = true;
            }
            if bonus.cash.is_some() || bonus.infantry_gain > 0 || bonus.units_gain > 0 {
                self.types.insert(id.clone(), bonus);
            }
            let marks = parse_facility_marks_indexed(&index, id, refund_1000, false, false);
            if marks.any {
                self.any_facility = true;
                self.facilities.insert(id.clone(), marks);
            }
            let target = parse_infiltrate_target(&index, id, &build_tech, &powers);
            if target.radar
                || target.power != 0
                || target.storage > 0
                || target.factory_kind != 0
                || target.super_weapon.is_some()
                || target.build_tech
            {
                self.infiltrate_targets.insert(id.clone(), target);
            }
        }
        // Spies / recyclable mobiles: infiltrate + refund marks.
        for id in &infantry_ids {
            let marks = parse_facility_marks_indexed(&index, id, refund_1000, true, false);
            if marks.any {
                self.any_facility = true;
                self.facilities.insert(id.clone(), marks);
            }
        }
        for id in &vehicle_ids {
            let marks = parse_facility_marks_indexed(&index, id, refund_1000, true, true);
            if marks.any {
                self.any_facility = true;
                self.facilities.insert(id.clone(), marks);
            }
        }
        // Vehicle / Aircraft type flags once — house heal arms never re-scan rules.
        ingest_mobile_list(&mut self.mobile, &index, "vehicletypes", false);
        ingest_mobile_list(&mut self.mobile, &index, "aircrafttypes", true);
    }

    fn lookup_facility(&self, type_id: &str) -> Option<FacilityMarks> {
        Self::lookup_mark(&self.facilities, type_id)
    }

    fn lookup_mark<T: Copy>(table: &HashMap<String, T>, type_id: &str) -> Option<T> {
        if table.is_empty() {
            return None;
        }
        // Metadata normally keeps the authored casing. This lookup is made
        // for every changing type in the active roster, every economy step.
        if !type_id.bytes().any(|b| b.is_ascii_uppercase()) {
            return table.get(type_id).copied();
        }
        if type_id.len() > crate::rules::MAX_NAME {
            return table.get(&type_id.to_ascii_lowercase()).copied();
        }
        let mut buf = [0; crate::rules::MAX_NAME];
        let key = &mut buf[..type_id.len()];
        key.copy_from_slice(type_id.as_bytes());
        key.make_ascii_lowercase();
        table.get(std::str::from_utf8(key).ok()?).copied()
    }

    /// Merge rules facility marks into live sim Quarters (preserves shelter / claim).
    fn sync_quarters(&mut self, battle: &mut Battle, meta: &HashMap<u32, UnitMeta>) {
        if !self.any_facility {
            return;
        }
        // Reuse adjacent type lookups only within this pass. Unit types and
        // admission flags can change between ticks, including for reused ids.
        let mut last = None;
        for i in 0..battle.units().len() {
            let unit = battle.units()[i];
            if unit.hp <= 0 {
                continue;
            }
            let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let marks = match last {
                Some((key, marks)) if key == tid => marks,
                _ => {
                    let marks = self.lookup_facility(tid);
                    last = Some((tid, marks));
                    marks
                }
            };
            let Some(marks) = marks else { continue };
            let previous = battle.quarters(unit.id);
            let mut q = previous.unwrap_or_default();
            apply_marks_to_quarters(&mut q, marks);
            if previous != Some(q) {
                let _ = battle.configure_quarters(unit.id, q);
            }
        }
    }

    fn settle_building_pulses(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        income: &mut [u32; 256],
    ) {
        // Each pulse is Copy. Economy changes cannot append to this buffer.
        let end = battle.building_pulses().len();
        if end == 0 {
            return;
        }
        for index in 0..end {
            let pulse = battle.building_pulses()[index];
            match pulse {
                BuildingPulse::Infiltrated { .. } => {
                    apply_infiltrated(
                        battle,
                        meta,
                        &self.infiltrate_targets,
                        self.spy,
                        pulse,
                        &mut self.pending,
                        &mut self.side_purse,
                    );
                }
                BuildingPulse::Recycled {
                    actor: _,
                    side,
                    refund,
                    grinding: _,
                } => {
                    // Player refund already granted in sim; AI refunds land in income.
                    if side != SIDE_PLAYER && refund > 0 {
                        let i = usize::from(side);
                        if i < income.len() {
                            income[i] = income[i].saturating_add(refund);
                        }
                    }
                }
                BuildingPulse::Repaired { .. } | BuildingPulse::Healed { .. } => {}
            }
        }
        debug_assert_eq!(battle.building_pulses().len(), end);
        battle.clear_building_pulses();
        // Fold spy credit *gains* into this-frame income. Victim *losses* stay in
        // `pending.side_credits` for [`Self::take_infiltrate_effects`] so the session
        // can debit opponent purses (income alone cannot represent a full wallet).
        for (side, delta) in self.pending.side_credits.iter_mut().enumerate() {
            if *delta > 0 {
                if side < income.len() {
                    income[side] = income[side].saturating_add(*delta as u32);
                }
                *delta = 0;
            }
        }
    }

    fn refresh_extra_power(&mut self, battle: &Battle, meta: &HashMap<u32, UnitMeta>) {
        self.extra_power_by_side = [0; 256];
        // One passenger index for every absorb building — not once per side / building.
        index_cargo_heads(battle, &mut self.cargo_heads);
        self.energy_buf.clear();
        if self.cargo_heads.is_empty() {
            return;
        }
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            let Some(passengers) = self.cargo_heads.get(&unit.id).map(|heads| heads.total) else {
                continue;
            };
            if !battle.is_combatant(unit.side) || !battle.is_building_turned_on(unit.id) {
                continue;
            }
            let Some(marks) = meta
                .get(&unit.id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| self.lookup_facility(tid))
            else {
                continue;
            };
            if marks.extra_power <= 0 || !(marks.infantry_absorb || marks.unit_absorb) {
                continue;
            }
            let passenger = passenger_extra_power(marks.extra_power, passengers);
            let max_hp = meta
                .get(&unit.id)
                .and_then(|m| m.max_hp)
                .filter(|&h| h > 0)
                .unwrap_or_else(|| unit.hp.max(1));
            // Factory scan already added HP-scaled max(0, Power=); fold the GetPowerOutput delta.
            let adjust = grid_power_adjust(marks.power, passenger, unit.hp, max_hp);
            if passenger != 0 {
                self.energy_buf.push(EnergyBonus {
                    building: unit.id,
                    side: unit.side,
                    passenger_power: passenger,
                });
            }
            if adjust == 0 {
                continue;
            }
            let si = usize::from(unit.side);
            if si < self.extra_power_by_side.len() {
                self.extra_power_by_side[si] = self.extra_power_by_side[si].saturating_add(adjust);
            }
        }
    }

    fn fill_energy_bonuses(&mut self, battle: &Battle, meta: &HashMap<u32, UnitMeta>, side: u8) {
        // Caller must have refreshed `cargo_heads` (see energy_bonuses / refresh_extra_power).
        self.energy_buf.clear();
        for unit in battle.units() {
            if unit.hp <= 0 || unit.side != side || unit.kind != KIND_BASE {
                continue;
            }
            let Some(marks) = meta
                .get(&unit.id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| self.lookup_facility(tid))
            else {
                continue;
            };
            if marks.extra_power <= 0 || !(marks.infantry_absorb || marks.unit_absorb) {
                continue;
            }
            let passengers = self.cargo_heads.get(&unit.id).map(|h| h.total).unwrap_or(0);
            let passenger = passenger_extra_power(marks.extra_power, passengers);
            if passenger == 0 {
                continue;
            }
            self.energy_buf.push(EnergyBonus {
                building: unit.id,
                side,
                passenger_power: passenger,
            });
        }
    }

    fn heal_due(&self, tick: u32) -> bool {
        if !self.any_heal {
            return false;
        }
        let h = &self.heal;
        let inf = h.infantry_frames > 0 && h.infantry_amount > 0 && tick % h.infantry_frames == 0;
        let unt = h.unit_frames > 0 && h.unit_amount > 0 && tick % h.unit_frames == 0;
        inf || unt
    }

    fn lookup_bonus(&self, type_id: &str) -> Option<TypeBonus> {
        if self.types.is_empty() {
            return None;
        }
        if let Some(b) = self.types.get(type_id) {
            return Some(*b);
        }
        let key = type_id.to_ascii_lowercase();
        self.types.get(&key).copied()
    }

    fn lookup_mobile(&self, type_id: &str) -> MobileTraits {
        if self.mobile.is_empty() {
            return MobileTraits::default();
        }
        if let Some(m) = self.mobile.get(type_id) {
            return *m;
        }
        let key = type_id.to_ascii_lowercase();
        self.mobile.get(&key).copied().unwrap_or_default()
    }

    fn resolve(&mut self, id: u32, type_id: Option<&str>) -> ResolvedView {
        let epoch = self.sync_epoch;
        // Same unit id may morph (deploy.rs keeps id, swaps type_id).
        if let Some(entry) = self.resolved.get_mut(&id) {
            if type_keys_equal(entry.type_key.as_deref(), type_id) {
                entry.epoch = epoch;
                return ResolvedView {
                    bonus: entry.bonus,
                    mobile: entry.mobile,
                };
            }
        }
        let bonus = type_id
            .and_then(|tid| self.lookup_bonus(tid))
            .unwrap_or_default();
        let mobile = type_id
            .map(|tid| self.lookup_mobile(tid))
            .unwrap_or_default();
        // Allocate lowercased key only on first insert / type change.
        let type_key = type_id.map(|tid| Box::<str>::from(tid.to_ascii_lowercase()));
        self.resolved.insert(
            id,
            ResolvedEntry {
                bonus,
                mobile,
                epoch,
                type_key,
            },
        );
        ResolvedView { bonus, mobile }
    }

    pub(super) fn healing_period(&self, side: u8, organic: bool) -> Option<u32> {
        let column = usize::from(!organic);
        if self.healing[usize::from(side)][column] == 0 {
            return None;
        }
        Some(if organic {
            self.heal.infantry_frames
        } else {
            self.heal.unit_frames
        })
    }

    /// Map ownership and readiness once for both healing and resource income.
    fn sync_wells(&mut self, battle: &Battle, meta: &HashMap<u32, UnitMeta>) {
        if !self.any_cash && !self.any_heal {
            return;
        }
        if self.active_healing {
            self.healing.fill([0; 2]);
            self.active_healing = false;
        }
        let prune = self.any_cash || self.heal_due(battle.tick_count());
        let epoch = self.sync_epoch.wrapping_add(1);
        self.sync_epoch = epoch;

        // Single roster pass: living buildings resolve + sync wells; non-buildings only
        // bump cache epoch (no type compare / meta lookup) so retain drops the dead.
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            if unit.kind != KIND_BASE {
                if prune && let Some(entry) = self.resolved.get_mut(&unit.id) {
                    entry.epoch = epoch;
                }
                continue;
            }
            let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
            let bonus = self.resolve(unit.id, tid).bonus;
            if (bonus.infantry_gain > 0 || bonus.units_gain > 0)
                && battle.is_combatant(unit.side)
                && battle.buildup(unit.id).is_none()
            {
                let counts = &mut self.healing[usize::from(unit.side)];
                counts[0] = counts[0].saturating_add(bonus.infantry_gain);
                counts[1] = counts[1].saturating_add(bonus.units_gain);
                self.active_healing = true;
            }
            let Some(rules) = bonus.cash else {
                continue;
            };
            let side = unit.side;
            let well = self.wells.entry(unit.id).or_insert(Well {
                side,
                cooldown: rules.delay,
                rules,
                pending_startup: 0,
                hold_periodic: false,
                epoch,
            });
            well.epoch = epoch;
            if well.side != side {
                if well.side == SIDE_NEUTRAL && battle.is_combatant(side) && rules.startup > 0 {
                    well.pending_startup = rules.startup;
                    well.cooldown = rules.delay;
                    well.hold_periodic = true;
                } else {
                    well.pending_startup = 0;
                    well.hold_periodic = false;
                }
                well.side = side;
            }
            well.rules = rules;
        }
        self.wells.retain(|_, w| w.epoch == epoch);
        if prune {
            self.resolved.retain(|_, e| e.epoch == epoch);
        }
    }

    fn tick_wells(&mut self, battle: &mut Battle, income: &mut [u32; 256]) {
        for (&id, well) in &mut self.wells {
            if well.hold_periodic {
                well.hold_periodic = false;
                let startup = std::mem::take(&mut well.pending_startup);
                credit_side(battle, income, well.side, startup);
                continue;
            }
            let rules = well.rules;
            // Inactive structures still cycle. A missed payout cannot accrue.
            if well.cooldown <= 1 {
                continue;
            }
            well.cooldown -= 1;
            if well.cooldown == 1 {
                well.cooldown = rules.delay;
                if rules.amount != 0
                    && battle.is_combatant(well.side)
                    && battle.building_operational(id, rules.needs_engineer) == Some(true)
                {
                    credit_side(battle, income, well.side, rules.amount);
                }
            }
        }
    }

    fn tick_heal(&mut self, battle: &mut Battle, meta: &HashMap<u32, UnitMeta>, tick: u32) {
        let h = self.heal;
        // Interval 0 / amount 0 pauses that arm (RepairRules trunc defaults still apply at parse).
        let heal_inf =
            h.infantry_frames > 0 && h.infantry_amount > 0 && tick % h.infantry_frames == 0;
        let heal_unt = h.unit_frames > 0 && h.unit_amount > 0 && tick % h.unit_frames == 0;
        if !heal_inf && !heal_unt {
            return;
        }

        if !self.active_healing {
            return;
        }

        // Collect (id, amount) then apply — heal_mobile mutates; skip full-HP / dead via API.
        self.heal_targets.clear();
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            if !battle.is_combatant(unit.side) {
                continue;
            }
            let si = usize::from(unit.side);
            let amount = match unit.kind {
                KIND_INFANTRY if heal_inf && self.healing[si][0] > 0 => h
                    .infantry_amount
                    .saturating_mul(i32::try_from(self.healing[si][0]).unwrap_or(i32::MAX)),
                KIND_TANK => {
                    let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
                    let mobile = self.resolve(unit.id, tid).mobile;
                    // Aircraft types never receive house self-heal.
                    if mobile.aircraft {
                        0
                    } else if mobile.organic {
                        // Organic vehicles share the infantry arm / interval / amount.
                        if heal_inf && self.healing[si][0] > 0 {
                            h.infantry_amount.saturating_mul(
                                i32::try_from(self.healing[si][0]).unwrap_or(i32::MAX),
                            )
                        } else {
                            0
                        }
                    } else if heal_unt && self.healing[si][1] > 0 {
                        h.unit_amount
                            .saturating_mul(i32::try_from(self.healing[si][1]).unwrap_or(i32::MAX))
                    } else {
                        0
                    }
                }
                _ => 0,
            };
            if amount > 0 {
                self.heal_targets.push((unit.id, amount));
            }
        }
        for &(id, amount) in &self.heal_targets {
            // Heal adds absolute hit points, not a percent of max HP.
            // No-op at full HP, dead, or non-mobile.
            let _ = battle.heal_mobile(id, amount);
        }
        self.heal_targets.clear();
    }
}

/// Cached key is lowercased; compare to raw type id without allocating.
fn type_keys_equal(cached: Option<&str>, type_id: Option<&str>) -> bool {
    match (cached, type_id) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.len() == b.len()
                && a.bytes()
                    .zip(b.bytes())
                    .all(|(x, y)| x == y.to_ascii_lowercase())
        }
        _ => false,
    }
}

/// Player oil hits the ledger; other combatants accumulate by raw side.
fn credit_side(battle: &mut Battle, income: &mut [u32; 256], side: u8, amount: u32) {
    if amount == 0 {
        return;
    }
    if side == SIDE_PLAYER {
        battle.grant(amount);
        return;
    }
    let i = usize::from(side);
    if i < income.len() {
        income[i] = income[i].saturating_add(amount);
    }
}

fn section_value_indexed<'a>(
    index: &HashMap<String, &'a [(String, String)]>,
    section_lower: &str,
    key: &str,
) -> Option<&'a str> {
    let entries = *index.get(section_lower)?;
    entries
        .iter()
        .rev()
        .find(|(k, _)| eq_key(k, key))
        .map(|(_, v)| v.as_str())
}

fn ingest_mobile_list(
    mobile: &mut HashMap<String, MobileTraits>,
    index: &HashMap<String, &[(String, String)]>,
    list_key: &str,
    aircraft_list: bool,
) {
    let Some(list) = index.get(list_key) else {
        return;
    };
    for (_k, name) in *list {
        let id = name.trim();
        if id.is_empty() {
            continue;
        }
        let key = id.to_ascii_lowercase();
        let organic = section_value_indexed(index, &key, "Organic")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        let entry = mobile.entry(key).or_default();
        if organic {
            entry.organic = true;
        }
        if aircraft_list {
            entry.aircraft = true;
        }
    }
}

fn apply_marks_to_quarters(q: &mut Quarters, marks: FacilityMarks) {
    if let Some(repairable) = marks.repairable {
        q.repairable = repairable;
    }
    q.too_big_to_fit_under_bridge = marks.too_big_to_fit_under_bridge;
    q.spyable = marks.spyable;
    q.hospital = marks.hospital;
    q.grinding = marks.grinding;
    q.cloning = marks.cloning;
    q.bunker = marks.bunker;
    q.infantry_absorb = marks.infantry_absorb;
    q.unit_absorb = marks.unit_absorb;
    q.infiltrate = marks.infiltrate;
    q.bunkerable = marks.bunkerable;
    if marks.refund > 0 {
        q.refund = marks.refund;
    }
}

fn parse_refund_percent_1000(index: &HashMap<String, &[(String, String)]>) -> u32 {
    let Some(raw) = section_value_indexed(index, "general", "RefundPercent") else {
        return 500; // classic default half-cost when unset at facility bind
    };
    match parse_number(raw) {
        None => 500,
        Some(n) if !n.is_finite() || n < 0.0 => 0,
        Some(n) if n <= 1.0 => ((n * 1000.0).trunc() as i64).clamp(0, 1000) as u32,
        Some(n) => ((n * 10.0).trunc() as i64).clamp(0, 1000) as u32,
    }
}

fn parse_facility_marks_indexed(
    index: &HashMap<String, &[(String, String)]>,
    type_id_lower: &str,
    refund_1000: u32,
    with_refund: bool,
    vehicle_bunkerable_default: bool,
) -> FacilityMarks {
    let Some(entries) = index.get(type_id_lower).copied() else {
        return FacilityMarks::default();
    };
    let mut m = FacilityMarks::default();
    let mut cost = 0u32;
    let mut soylent = 0u32;
    let mut saw_bunkerable = false;
    for (k, v) in entries {
        if eq_key(k, "Repairable") {
            m.repairable = Some(parse_bool(v, true));
            m.any = true;
        } else if eq_key(k, "TooBigToFitUnderBridge") {
            m.too_big_to_fit_under_bridge = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Spyable") {
            m.spyable = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Hospital") {
            m.hospital = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Grinding") {
            m.grinding = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Cloning") {
            m.cloning = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Bunker") {
            m.bunker = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "InfantryAbsorb") {
            m.infantry_absorb = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "UnitAbsorb") {
            m.unit_absorb = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Infiltrate") {
            m.infiltrate = parse_bool(v, false);
            m.any = true;
        } else if eq_key(k, "Bunkerable") {
            saw_bunkerable = true;
            m.bunkerable = parse_bool(v, vehicle_bunkerable_default);
            m.any = true;
        } else if eq_key(k, "ExtraPower") {
            m.extra_power = parse_i32_floor(v).unwrap_or(0);
            if m.extra_power != 0 {
                m.any = true;
            }
        } else if eq_key(k, "Power") {
            m.power = parse_i32_floor(v).unwrap_or(0);
        } else if eq_key(k, "Cost") {
            cost = clamp_u32_trunc(v, 0, u32::MAX);
        } else if eq_key(k, "Soylent") {
            soylent = clamp_u32_trunc(v, 0, u32::MAX);
        }
    }
    if vehicle_bunkerable_default && !saw_bunkerable {
        m.bunkerable = true;
        m.any = true;
    }
    if m.bunkerable {
        let value = |key| section_value_indexed(index, type_id_lower, key);
        let weapon = value("Primary").or_else(|| value("Weapon1"));
        m.bunkerable = value("Turret").is_some_and(|v| parse_bool(v, false))
            && weapon.is_some_and(|v| !v.trim().is_empty() && !eq_key(v, "none"))
            && !value("SpeedType").is_some_and(|v| eq_key(v, "Hover"));
    }
    // Mobile refund: Soylent when set, else Cost × RefundPercent.
    if with_refund {
        m.refund = if soylent != 0 {
            soylent
        } else {
            ((u64::from(cost) * u64::from(refund_1000)) / 1000) as u32
        };
        m.any |= m.refund > 0;
    }
    m
}

fn parse_heal_rules_indexed(index: &HashMap<String, &[(String, String)]>) -> HealRules {
    let mut heal = HealRules::default();
    if let Some(v) = section_value_indexed(index, "general", "SelfHealInfantryFrames") {
        heal.infantry_frames = clamp_u32_trunc(v, 1000, u32::MAX);
    }
    if let Some(v) = section_value_indexed(index, "general", "SelfHealInfantryAmount") {
        heal.infantry_amount = clamp_i32_trunc(v, 1, i32::MAX);
    }
    if let Some(v) = section_value_indexed(index, "general", "SelfHealUnitFrames") {
        heal.unit_frames = clamp_u32_trunc(v, 1000, u32::MAX);
    }
    if let Some(v) = section_value_indexed(index, "general", "SelfHealUnitAmount") {
        heal.unit_amount = clamp_i32_trunc(v, 1, i32::MAX);
    }
    heal
}

fn parse_type_bonus_indexed(
    index: &HashMap<String, &[(String, String)]>,
    type_id_lower: &str,
) -> TypeBonus {
    let Some(entries) = index.get(type_id_lower).copied() else {
        return TypeBonus::default();
    };

    let mut startup = None;
    let mut amount = None;
    let mut delay = None;
    let mut infantry_gain = 0u32;
    let mut units_gain = 0u32;
    let mut saw_cash = false;
    let mut needs_engineer = false;
    for (k, v) in entries {
        if eq_key(k, "NeedsEngineer") {
            needs_engineer = parse_bool(v, false);
        } else if eq_key(k, "ProduceCashStartup") {
            saw_cash = true;
            startup = Some(clamp_u32_trunc(v, 0, u32::MAX));
        } else if eq_key(k, "ProduceCashAmount") {
            saw_cash = true;
            amount = Some(clamp_u32_trunc(v, 0, u32::MAX));
        } else if eq_key(k, "ProduceCashDelay") {
            saw_cash = true;
            delay = Some(clamp_u32_trunc(v, 0, u32::MAX));
        } else if eq_key(k, "InfantryGainSelfHeal") {
            infantry_gain = clamp_u32_trunc(v, 0, u32::MAX);
        } else if eq_key(k, "UnitsGainSelfHeal") {
            units_gain = clamp_u32_trunc(v, 0, u32::MAX);
        }
    }

    let cash = if saw_cash {
        Some(CashRules {
            needs_engineer,
            startup: startup.unwrap_or(0),
            amount: amount.unwrap_or(0),
            delay: delay.unwrap_or(0),
        })
    } else {
        None
    };
    TypeBonus {
        cash,
        infantry_gain,
        units_gain,
    }
}

fn clamp_u32_trunc(raw: &str, default: u32, max: u32) -> u32 {
    match parse_number(raw) {
        None => default,
        Some(n) => {
            let v = n.trunc() as i64;
            if v <= 0 {
                0
            } else if v as u64 >= u64::from(max) {
                max
            } else {
                v as u32
            }
        }
    }
}

fn clamp_i32_trunc(raw: &str, default: i32, max: i32) -> i32 {
    match parse_i32_floor(raw) {
        None => default,
        Some(v) => v.clamp(0, max),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{SIDE_ALLY, Unit, UnitSpec};
    use std::collections::BTreeMap;

    fn meta_entry(id: u32, type_id: &str) -> (u32, UnitMeta) {
        (
            id,
            UnitMeta {
                type_id: Some(type_id.to_string()),
                max_hp: None,
                sight: None,
            },
        )
    }

    fn insert_meta(map: &mut HashMap<u32, UnitMeta>, id: u32, type_id: &str) {
        let (k, v) = meta_entry(id, type_id);
        map.insert(k, v);
    }

    fn open_battle(units: Vec<Unit>) -> Battle {
        let w = 12;
        let h = 12;
        let blocked = vec![false; (w * h) as usize];
        let mut battle = Battle::new(w, h, units, blocked);
        battle.set_campaign(true);
        battle.set_economy(1000);
        battle
    }

    fn open_skirmish(units: Vec<Unit>, seats: &[(u8, u8)]) -> Battle {
        let w = 12;
        let h = 12;
        let blocked = vec![false; (w * h) as usize];
        let mut battle = Battle::new(w, h, units, blocked);
        assert!(battle.set_skirmish_teams(seats));
        battle.set_economy(1000);
        battle
    }

    fn mobile_spec(max_hp: i32) -> UnitSpec {
        UnitSpec {
            max_hp,
            targets: 1,
            range_256: 256,
            damage: 0,
            rof: 1,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    /// Hospital / heal building: legal unarmed bind so ownership transfer cannot fire.
    fn hospital_spec() -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    /// Heal buildings only — no ProduceCash* — so `any_cash` stays false.
    fn heal_only_sections() -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "HOSP".into()), ("1".into(), "FIX".into())],
        );
        sections.insert(
            "HOSP".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("InfantryGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "FIX".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("UnitsGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "MTNK".into()), ("1".into(), "DOGGIE".into())],
        );
        sections.insert("MTNK".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "DOGGIE".into(),
            vec![
                ("Strength".into(), "240".into()),
                ("Organic".into(), "yes".into()),
            ],
        );
        sections.insert("AircraftTypes".into(), vec![("0".into(), "ORCA".into())]);
        sections.insert("ORCA".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "General".into(),
            vec![
                ("SelfHealInfantryFrames".into(), "2".into()),
                ("SelfHealInfantryAmount".into(), "3".into()),
                ("SelfHealUnitFrames".into(), "2".into()),
                ("SelfHealUnitAmount".into(), "5".into()),
            ],
        );
        sections
    }

    fn cash_sections(delay: &str, amount: &str, startup: &str) -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "BuildingTypes".into(),
            vec![
                ("0".into(), "OILX".into()),
                ("1".into(), "HOSP".into()),
                ("2".into(), "FIX".into()),
            ],
        );
        sections.insert(
            "OILX".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("ProduceCashStartup".into(), startup.into()),
                ("ProduceCashAmount".into(), amount.into()),
                ("ProduceCashDelay".into(), delay.into()),
            ],
        );
        sections.insert(
            "HOSP".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("InfantryGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "FIX".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("UnitsGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "MTNK".into()), ("1".into(), "DOGGIE".into())],
        );
        sections.insert("MTNK".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "DOGGIE".into(),
            vec![
                ("Strength".into(), "240".into()),
                ("Organic".into(), "yes".into()),
            ],
        );
        sections.insert("AircraftTypes".into(), vec![("0".into(), "ORCA".into())]);
        sections.insert("ORCA".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "General".into(),
            vec![
                ("SelfHealInfantryFrames".into(), "2".into()),
                ("SelfHealInfantryAmount".into(), "3".into()),
                ("SelfHealUnitFrames".into(), "2".into()),
                ("SelfHealUnitAmount".into(), "5".into()),
            ],
        );
        sections
    }

    fn heal_sections(inf_frames: &str, unit_frames: &str) -> Sections {
        let mut sections = cash_sections("99", "0", "0");
        sections.insert(
            "General".into(),
            vec![
                ("SelfHealInfantryFrames".into(), inf_frames.into()),
                ("SelfHealInfantryAmount".into(), "3".into()),
                ("SelfHealUnitFrames".into(), unit_frames.into()),
                ("SelfHealUnitAmount".into(), "5".into()),
            ],
        );
        sections
    }

    fn hp_of(b: &Battle, id: u32) -> i32 {
        b.units().iter().find(|u| u.id == id).unwrap().hp
    }

    #[test]
    fn empty_sections_fast_path_returns_zero() {
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 5,
                y: 5,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let meta = HashMap::new();
        let mut fac = Facilities::new(None, &b, &meta);
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1000);
    }

    #[test]
    fn owned_oil_cycles_before_first_amount_without_startup() {
        let sections = cash_sections("5", "75", "1000");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let enemy = fac.tick(&mut b, &meta);
        assert_eq!(enemy, 0);
        assert_eq!(b.credits(), 1000);
        for tick in 2..=8 {
            b.tick();
            fac.tick(&mut b, &meta);
            assert_eq!(b.credits(), 1000 + tick / 4 * 75);
        }
    }

    #[test]
    fn preplaced_owner_requires_commissioning_and_cannot_bank_missed_income() {
        let mut sections = cash_sections("4", "75", "500");
        sections
            .get_mut("OILX")
            .unwrap()
            .push(("NeedsEngineer".into(), "yes".into()));
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        for _ in 0..9 {
            b.tick();
            fac.tick(&mut b, &meta);
        }
        assert_eq!(b.credits(), 1000);
        assert_eq!(b.building_operational(1, true), Some(false));
        assert!(!b.scenario_transfer(&[1], SIDE_ENEMY).is_empty());
        assert_eq!(b.building_operational(1, true), Some(true));
        for tick in 1..=3 {
            b.tick();
            let income = fac.tick(&mut b, &meta);
            assert_eq!(income, if tick == 3 { 75 } else { 0 });
            assert_eq!(b.credits(), 1000);
        }
    }

    #[test]
    fn enemy_oil_returns_income_without_player_grant() {
        let sections = cash_sections("2", "40", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let enemy = fac.tick(&mut b, &meta);
        assert_eq!(enemy, 40);
        assert_eq!(b.credits(), 1000);
    }

    #[test]
    fn illegal_delay_does_not_spam_amount() {
        let sections = cash_sections("0", "90", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        for _ in 0..4 {
            b.tick();
            let _ = fac.tick(&mut b, &meta);
        }
        assert_eq!(b.credits(), 1000, "delay 0 must not repeat amount");
    }

    #[test]
    fn neutral_capture_pays_startup_then_amount_when_one_step_remains() {
        let sections = cash_sections("3", "50", "200");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_NEUTRAL,
                x: 2,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1000, "neutral well pays nothing");

        assert!(!b.scenario_transfer(&[2], SIDE_PLAYER).is_empty());
        b.tick();
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1200, "startup on capture");

        for step in 0..2 {
            b.tick();
            let _ = fac.tick(&mut b, &meta);
            if step == 0 {
                assert_eq!(b.credits(), 1200, "no early payment");
            } else {
                assert_eq!(b.credits(), 1250, "amount on timer reaching one");
            }
        }
    }

    #[test]
    fn destroy_stops_oil_income() {
        let sections = cash_sections("2", "30", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), 1030);
        b.scenario_destroy(&[1]);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), 1030, "dead well stops");
    }

    #[test]
    fn transfer_to_ally_stops_rewards() {
        let sections = cash_sections("2", "25", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        let after_pay = b.credits();
        assert!(after_pay > 1000);
        assert!(!b.scenario_transfer(&[1], SIDE_ALLY).is_empty());
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), after_pay, "ally owner stops oil");
    }

    #[test]
    fn new_building_mid_fight_starts_oil() {
        let sections = cash_sections("4", "15", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1000);

        assert!(b.reinforce(Unit {
            id: 3,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 800,
            kind: KIND_BASE,
        }));
        insert_meta(&mut meta, 3, "OILX");
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), 1000);
        for _ in 0..2 {
            b.tick();
            fac.tick(&mut b, &meta);
        }
        assert_eq!(b.credits(), 1015);
    }

    #[test]
    fn self_heal_stacks_and_skips_neutral() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "HOSP");
        assert!(b.configure(3, mobile_spec(100)));
        assert!(b.configure(4, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick(); // tick=1 — not due
        let _ = fac.tick(&mut b, &meta);
        let hp_before = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        b.tick(); // tick=2 — due
        let _ = fac.tick(&mut b, &meta);
        let hp_after = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        assert!(hp_after > hp_before, "stacked infantry heal");
        assert_eq!(hp_after - hp_before, 6, "amount 3 × gain 2");
        let neutral_hp = b.units().iter().find(|u| u.id == 4).unwrap().hp;
        assert_eq!(neutral_hp, 40, "side 3 not healed");
    }

    #[test]
    fn heal_not_due_fast_path_with_only_heal_types() {
        let mut sections = cash_sections("99", "0", "0");
        sections.insert("OILX".into(), vec![("Strength".into(), "800".into())]);
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick(); // tick=1, frames=2 → not due
        assert_eq!(fac.tick(&mut b, &meta), 0);
    }

    #[test]
    fn multi_ai_oil_credits_raw_sides_independently() {
        let sections = cash_sections("2", "40", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 3,
                y: 3,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 6,
                y: 6,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 4,
                side: 4,
                x: 7,
                y: 6,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_skirmish(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        insert_meta(&mut meta, 3, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        let mut income = [0u32; 256];
        b.tick();
        fac.tick_by_side(&mut b, &meta, &mut income);
        assert_eq!(b.credits(), 1000, "AI oil must not grant the player");
        assert_eq!(income[1], 40);
        assert_eq!(income[4], 40);
        assert_eq!(income[0], 0);
    }

    #[test]
    fn multi_ai_heal_stacks_only_own_side() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: 4,
                x: 2,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 3,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 40,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_skirmish(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "HOSP");
        assert!(b.configure(3, mobile_spec(100)));
        assert!(b.configure(4, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        let mut income = [0u32; 256];
        b.tick(); // tick=1 — not due
        fac.tick_by_side(&mut b, &meta, &mut income);
        let side4_before = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        let side1_before = b.units().iter().find(|u| u.id == 4).unwrap().hp;
        b.tick(); // tick=2 — due
        fac.tick_by_side(&mut b, &meta, &mut income);
        let side4_after = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        let side1_after = b.units().iter().find(|u| u.id == 4).unwrap().hp;
        assert_eq!(
            side4_after - side4_before,
            3,
            "side-4 hospital heals side-4 only"
        );
        assert_eq!(side1_after, side1_before, "side-1 gains no foreign heal");
    }

    #[test]
    fn multi_ai_transfer_keeps_oil_for_new_combatant() {
        // Explicit seats reject campaign scenario_transfer; share one Facilities
        // across two reachable frames that keep oil id=2 with a real new owner.
        let sections = cash_sections("2", "25", "0");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let seats = [(0, 0), (1, 0), (4, 0)];

        let units_old = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b_old = open_skirmish(units_old, &seats);
        let mut fac = Facilities::new(Some(&sections), &b_old, &meta);
        let mut income = [0u32; 256];
        b_old.tick();
        fac.tick_by_side(&mut b_old, &meta, &mut income);
        assert_eq!(income[1], 25);
        assert_eq!(income[4], 0);

        let units_new = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: 4,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 6,
                y: 6,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b_new = open_skirmish(units_new, &seats);
        income = [0u32; 256];
        b_new.tick();
        fac.tick_by_side(&mut b_new, &meta, &mut income);
        assert_eq!(income[1], 0, "former owner stops receiving");
        assert_eq!(income[4], 25, "transfer keeps producing for side 4");
        assert_eq!(b_new.credits(), 1000);
    }

    #[test]
    fn heal_ignores_buildup_until_ready_then_heals() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.begin_buildup(1, 3));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);

        // Frames=2: due on tick 2 while hospital still expanding → no heal.
        b.tick(); // 1
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 2
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 40, "buildup hospital must not contribute");
        assert!(b.buildup(1).is_some());

        // Advance past buildup window (start T0 total 3 → ready after tick where elapsed>3).
        b.tick(); // 3, elapsed=3 still waiting
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 4, elapsed=4 > 3 → Ready; frames=2 due
        let _ = fac.tick(&mut b, &meta);
        assert!(b.buildup(1).is_none(), "hospital ready");
        assert_eq!(
            hp_of(&b, 2),
            43,
            "ready hospital heals on infantry interval"
        );
    }

    #[test]
    fn heal_follows_ownership_transfer_and_skips_foreign() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 40,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(1, hospital_spec()), "unarmed hospital bind");
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.configure(3, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick(); // 1
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 2 due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(fac.healing_period(SIDE_PLAYER, true), Some(2));
        assert_eq!(fac.healing_period(SIDE_PLAYER, false), None);
        assert_eq!(fac.healing_period(SIDE_ENEMY, true), None);
        assert_eq!(hp_of(&b, 2), 43, "own infantry healed");
        assert_eq!(hp_of(&b, 3), 40, "foreign infantry untouched");

        assert!(!b.scenario_transfer(&[1], SIDE_ENEMY).is_empty());
        b.tick(); // 3
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(fac.healing_period(SIDE_PLAYER, true), None);
        assert_eq!(fac.healing_period(SIDE_ENEMY, true), Some(2));
        b.tick(); // 4 due
        let _ = fac.tick(&mut b, &meta);
        assert!(b.shots().is_empty(), "unarmed hospital must not fire");
        assert_eq!(hp_of(&b, 2), 43, "after transfer former owner stops");
        assert_eq!(hp_of(&b, 3), 43, "new owner infantry receives heal");
    }

    #[test]
    fn heal_skips_full_hp_and_stops_when_facility_dies() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.configure(3, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 100, "full HP is a no-op");
        assert_eq!(hp_of(&b, 3), 43, "damaged still heals");

        b.scenario_destroy(&[1]);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // would be due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "dead hospital stops stacking heal");
    }

    #[test]
    fn heal_infantry_and_unit_intervals_independent() {
        let sections = heal_sections("2", "3");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 3,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "FIX");
        insert_meta(&mut meta, 4, "MTNK");
        assert!(b.configure(3, mobile_spec(100)));
        assert!(b.configure(4, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);

        // tick 1: neither due
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 40);
        assert_eq!(hp_of(&b, 4), 40);

        // tick 2: infantry due only
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "infantry interval 2");
        assert_eq!(hp_of(&b, 4), 40, "unit interval 3 not due");

        // tick 3: unit due only
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "infantry not due on 3");
        assert_eq!(hp_of(&b, 4), 45, "unit amount 5 × gain 1");
    }

    #[test]
    fn organic_vehicle_uses_infantry_arm_not_units() {
        let sections = heal_sections("2", "99");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 3,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "FIX");
        insert_meta(&mut meta, 3, "DOGGIE");
        insert_meta(&mut meta, 4, "MTNK");
        assert!(b.configure(3, mobile_spec(240)));
        assert!(b.configure(4, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // infantry due; unit frames=99 not due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "Organic tank uses infantry amount×gain");
        assert_eq!(hp_of(&b, 4), 40, "normal tank waits for unit interval");
    }

    #[test]
    fn aircraft_type_excluded_from_house_heal() {
        let sections = heal_sections("2", "2");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "FIX");
        insert_meta(&mut meta, 2, "ORCA");
        insert_meta(&mut meta, 3, "MTNK");
        assert!(b.configure(2, mobile_spec(240)));
        assert!(b.configure(3, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // both intervals due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 40, "AircraftTypes never house-heal");
        assert_eq!(hp_of(&b, 3), 45, "ordinary vehicle still healed");
    }

    /// Absolute HP step — same delta under different Strength caps.
    #[test]
    fn heal_applies_absolute_hp_not_percent_of_max() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(1, hospital_spec()));
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.configure(3, mobile_spec(200)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // due: amount 3 × gain 1
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 43, "max 100 gains absolute +3");
        assert_eq!(hp_of(&b, 3), 43, "max 200 gains the same absolute +3");
    }

    /// Same unit id morph must drop stale bonus / mobile traits (deploy keeps id).
    #[test]
    fn resolve_invalidates_cache_when_type_id_morphs() {
        let sections = heal_sections("2", "2");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "FIX");
        insert_meta(&mut meta, 3, "MTNK");
        assert!(b.configure(1, hospital_spec()));
        assert!(b.configure(2, hospital_spec()));
        assert!(b.configure(3, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // both arms due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 45, "MTNK uses units arm (+5)");

        // Same id → Organic vehicle: infantry arm only (+3), not stale units traits.
        insert_meta(&mut meta, 3, "DOGGIE");
        b.tick(); // 3 — neither interval? frames=2 due on even
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 4 due
        let before = hp_of(&b, 3);
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(
            hp_of(&b, 3) - before,
            3,
            "morphed DOGGIE must use infantry amount, not cached MTNK units arm"
        );
    }

    /// Without oil wells, heal ticks must drop resolved rows for vanished units.
    #[test]
    fn heal_only_clears_resolved_when_unit_disappears() {
        let sections = heal_only_sections();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "FIX");
        insert_meta(&mut meta, 4, "ORCA");
        assert!(b.configure(1, hospital_spec()));
        assert!(b.configure(4, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        assert!(!fac.any_cash, "fixture must exercise heal-only prune");
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // due — caches FIX + ORCA rows
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 4), 40, "aircraft excluded");
        assert!(
            fac.resolved.contains_key(&4),
            "tank row cached on heal pass"
        );

        b.scenario_destroy(&[4]);
        meta.remove(&4);
        // tick 3 not due — no prune yet; tick 4 due drops the missing id.
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert!(
            fac.resolved.contains_key(&4),
            "stale row waits for heal-due prune"
        );
        b.tick(); // 4 due
        let _ = fac.tick(&mut b, &meta);
        assert!(
            !fac.resolved.contains_key(&4),
            "heal-only due tick must drop vanished unit cache"
        );
        assert!(fac.resolved.contains_key(&1), "living hospital row kept");

        // Reuse max id 4 as ordinary tank; cleared cache must not keep aircraft flag.
        assert!(b.reinforce(Unit {
            id: 4,
            side: SIDE_PLAYER,
            x: 1,
            y: 0,
            hp: 40,
            kind: KIND_TANK,
        }));
        insert_meta(&mut meta, 4, "MTNK");
        assert!(b.configure(4, mobile_spec(240)));
        b.tick(); // 5 not due
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 6 due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 4), 45, "reused id heals as MTNK after prune");
    }

    #[test]
    fn bridge_facilities_bind_by_rule_not_type_name() {
        let mut sections: Sections = BTreeMap::new();
        sections.insert("BuildingTypes".into(), vec![("0".into(), "POST".into())]);
        sections.insert("POST".into(), vec![("Repairable".into(), "yes".into())]);
        sections.insert("VehicleTypes".into(), vec![("0".into(), "SHIP".into())]);
        sections.insert(
            "SHIP".into(),
            vec![("TooBigToFitUnderBridge".into(), "true".into())],
        );
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 1,
                hp: 200,
                kind: KIND_TANK,
            },
        ]);
        let mut meta = HashMap::new();
        // The initial type binding has already parsed the hut rule.
        assert!(b.configure_quarters(
            1,
            Quarters {
                bridge_repair_hut: true,
                ..Default::default()
            }
        ));
        insert_meta(&mut meta, 1, "POST");
        insert_meta(&mut meta, 2, "SHIP");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        fac.bind_quarters(&mut b, &meta);
        assert!(b.quarters(1).unwrap().bridge_repair_hut);
        assert!(b.quarters(2).unwrap().too_big_to_fit_under_bridge);
    }

    #[test]
    fn repeated_facility_types_keep_live_bindings_and_observe_changes() {
        let mut battle = open_battle(
            (1..=5)
                .map(|id| Unit {
                    id,
                    side: SIDE_PLAYER,
                    x: id as i32,
                    y: 1,
                    hp: 100,
                    kind: KIND_BASE,
                })
                .collect(),
        );
        let mut meta = HashMap::new();
        for (id, name) in [(1, "A"), (2, "A"), (3, "OTHER"), (4, "OTHER"), (5, "a")] {
            insert_meta(&mut meta, id, name);
        }
        let mut fac = Facilities::new(None, &battle, &meta);
        fac.any_facility = true;
        fac.facilities.insert(
            "a".into(),
            FacilityMarks {
                hospital: true,
                ..Default::default()
            },
        );
        fac.facilities.insert("b".into(), FacilityMarks::default());
        let live = Quarters {
            claim_side: SIDE_ENEMY,
            evac_at: Some(21),
            capacity: 4,
            ..Default::default()
        };
        assert!(battle.configure_quarters(2, live));
        for _ in 0..2 {
            fac.bind_quarters(&mut battle, &meta);
            assert!(battle.quarters(1).unwrap().hospital);
            assert!(battle.quarters(5).unwrap().hospital);
            assert!(battle.quarters(3).is_none() && battle.quarters(4).is_none());
            assert_eq!(
                battle.quarters(2),
                Some(Quarters {
                    hospital: true,
                    ..live
                })
            );
        }
        insert_meta(&mut meta, 2, "B");
        insert_meta(&mut meta, 3, "B");
        assert!(battle.configure_quarters(1, Quarters::default()));
        fac.bind_quarters(&mut battle, &meta);
        assert!(battle.quarters(1).unwrap().hospital);
        assert_eq!(battle.quarters(2), Some(live));
        assert_eq!(battle.quarters(3), Some(Quarters::default()));
    }

    #[test]
    fn quarters_bind_from_rules_marks_hospital_and_spy() {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "HOSP".into()), ("1".into(), "GATECH".into())],
        );
        sections.insert(
            "HOSP".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("Hospital".into(), "yes".into()),
            ],
        );
        sections.insert(
            "GATECH".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("Spyable".into(), "yes".into()),
                ("Repairable".into(), "yes".into()),
                ("Radar".into(), "yes".into()),
            ],
        );
        sections.insert("InfantryTypes".into(), vec![("0".into(), "SPY".into())]);
        sections.insert(
            "SPY".into(),
            vec![
                ("Strength".into(), "100".into()),
                ("Infiltrate".into(), "yes".into()),
                ("Cost".into(), "1000".into()),
            ],
        );
        sections.insert(
            "General".into(),
            vec![("RefundPercent".into(), "0.5".into())],
        );
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 5,
                y: 5,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 1,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "GATECH");
        insert_meta(&mut meta, 3, "SPY");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        let mut income = [0u32; 256];
        b.tick();
        fac.tick_by_side(&mut b, &meta, &mut income);
        let hosp = b.quarters(1).expect("hospital quarters");
        assert!(hosp.hospital, "Hospital=yes bound into Quarters");
        let lab = b.quarters(2).expect("lab quarters");
        assert!(lab.spyable && lab.repairable);
        let spy = b.quarters(3).expect("spy quarters");
        assert!(spy.infiltrate);
        assert_eq!(spy.refund, 500, "Cost×RefundPercent");
    }

    #[test]
    fn infiltrate_pulse_queues_power_blackout() {
        let mut sections: Sections = BTreeMap::new();
        sections.insert("BuildingTypes".into(), vec![("0".into(), "NAPOWR".into())]);
        sections.insert(
            "NAPOWR".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("Spyable".into(), "yes".into()),
                ("Power".into(), "200".into()),
            ],
        );
        sections.insert("InfantryTypes".into(), vec![("0".into(), "SPY".into())]);
        sections.insert(
            "SPY".into(),
            vec![
                ("Strength".into(), "100".into()),
                ("Infiltrate".into(), "yes".into()),
            ],
        );
        sections.insert(
            "General".into(),
            vec![
                ("SpyPowerBlackout".into(), "120".into()),
                ("SpyMoneyStealPercent".into(), "0".into()),
            ],
        );
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 2,
                y: 1,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 3,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        b.set_economy(1000);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "SPY");
        insert_meta(&mut meta, 2, "NAPOWR");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        // Bind Quarters from rules before the spy order.
        let mut income = [0u32; 256];
        fac.tick_by_side(&mut b, &meta, &mut income);
        assert!(b.infiltrate(1, 2), "spy order admitted after Quarters bind");
        b.tick(); // tick_engineers consumes spy → Infiltrated pulse
        fac.tick_by_side(&mut b, &meta, &mut income);
        let effects = fac.take_infiltrate_effects();
        assert_eq!(effects.power_blackout, &[(SIDE_ENEMY, 120)]);
        assert_eq!(
            effects.cues,
            [InfiltrationCue {
                tick: b.tick_count(),
                x: 3,
                y: 1,
                spy: SIDE_PLAYER,
                victim: SIDE_ENEMY,
                kind: InfiltrationKind::Power,
            }]
        );
        assert!(b.building_pulses().is_empty());
        fac.tick_by_side(&mut b, &meta, &mut income);
        assert!(fac.take_infiltrate_effects().cues.is_empty());
    }

    #[test]
    fn absorb_cargo_count_splits_infantry_and_vehicles() {
        // EnterBioReactor script opcode value (sim scenario FACILITY_BIO_REACTOR).
        const BIO: u8 = 62;
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 2,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 3,
                y: 2,
                hp: 200,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        assert!(b.configure_lift(1, 4, 2, 1));
        assert!(b.configure_lift(2, 0, 1, 1));
        assert!(b.configure_lift(3, 0, 1, 1));
        // bit2|bit3 = infantry + unit absorb marks for script facility enter.
        let marks = 4 | 8;
        assert!(b.script_facility_enter(SIDE_PLAYER, 2, 1, BIO, marks));
        assert!(b.script_facility_enter(SIDE_PLAYER, 3, 1, BIO, marks));
        assert!(b.is_carried(2));
        assert!(b.is_carried(3));
        let (inf, unt) = Facilities::absorb_cargo_count(&b, SIDE_PLAYER);
        assert_eq!((inf, unt), (1, 1));
        let (e_inf, e_unt) = Facilities::absorb_cargo_count(&b, SIDE_ENEMY);
        assert_eq!((e_inf, e_unt), (0, 0));
    }

    /// Legacy `tick` adapter matches `tick_by_side` side-1 slot (test-only path).
    #[test]
    fn legacy_tick_matches_side1_income_slot() {
        let sections = cash_sections("2", "40", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let via_legacy = fac.tick(&mut b, &meta);

        let mut b2 = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        let mut fac2 = Facilities::new(Some(&sections), &b2, &meta);
        let mut income = [0u32; 256];
        b2.tick();
        fac2.tick_by_side(&mut b2, &meta, &mut income);
        assert_eq!(via_legacy, income[usize::from(SIDE_ENEMY)]);
        assert_eq!(via_legacy, 40);
        assert_eq!(b.credits(), 1000);
        assert_eq!(b2.credits(), 1000);
    }
}
