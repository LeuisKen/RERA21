//! Unit ability active / passive state, lifecycle, and condition triggers.
//! Covers veterancy, self-heal, dock / auto repair, powered units, overpower,
//! cloak, disguise, health bands (残员), mutation delayed birth, crew survivors,
//! and delayed child spawns.
//!
//! # Integrator wiring (outside this card's write set)
//! In `crates/sim/src/battle.rs`:
//! - `mod abilities;`
//! - `pub use abilities::{
//!       AbilityBits, AbilityGlobals, AbilityPulse, CloakState, CrewTables,
//!       DelayedSpawn, DetectProfile, DisguiseKind, DisguiseState, HealthBand,
//!       MutationJob, OverpowerState, PowerCenter, PoweredUnitState, RepairGlobals,
//!       RepairStatus, SurvivorPlan, UnitAbilityBind, VeteranLevel, VeteranRules,
//!       VeteranState,
//!   };`
//! - field `abilities: abilities::Abilities`
//! - `abilities: abilities::Abilities::default()` in `Battle::new`
//! - keep `abilities.rows` parallel to `units` / `agents`:
//!   - on insert: `self.abilities.on_insert(pos);`
//!   - on swap-remove: `self.abilities.on_swap_remove(pos, len_after);`
//! - each tick after control / heal-related passes: `self.tick_abilities();`
//! - on damage apply (after HP drop): `self.abilities_on_damage(ui);`
//! - on destroy / sell of crewed: `self.abilities_on_crewed_destroy(...)`
//! - on infantry mutate death: `self.abilities_on_mutate_death(...)`
//!
//! # Role-type registration matrix (what the main file must expose)
//! | Role | Bind / state | Tick / trigger |
//! |---|---|---|
//! | Infantry | veteran, self-heal, cloak, disguise, house-heal arm, detect | XP on kill, cloak/disguise tick, mutation death, health band |
//! | Vehicle / tank | veteran, self-heal, cloak, disguise, powered-unit, crewed survivors | same + powered center scan, survivor eject |
//! | Aircraft (fly) | veteran (no house self-heal), cloak optional, air delayed spawn | regen / pause delayed spawn |
//! | Building / base | auto-repair, dock repair, power center, overpower, crewed survivors | dock heal pass, charger prune, survivor eject |
//! | Organic vehicle | infantry house-heal arm (match facilities); veteran bits | — |
//! | Naval dive | cloak `needs_submerge` gate via [`NavalProfile::underwater`] | cloak tick |
//!
//! Mind-control overload damage clocks live in [`super::control`]; this module
//! owns prism-style [`OverpowerState`] chargers only.
//!
//! House self-heal stacking (InfantryGainSelfHeal / UnitsGainSelfHeal) stays in
//! match `facilities`; call [`Battle::heal_mobile`] from there as today.

mod mutation;
mod prism;
mod repair;
mod stealth;
mod veterancy;

use alloc::vec::Vec;
pub use prism::{LaserProfile, LaserSplit, LaserTrace, PrismSupport};

use super::{
    Ballistics, Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_NEUTRAL, WeaponSpec,
};

pub use mutation::{
    CrewTables, DelayedSpawn, MutationJob, MutationQueue, SurvivorPlan, crew_eject_allowed,
    survivor_count,
};
pub use repair::{
    AutoRepairState, DockRepairState, OverpowerState, PowerCenter, PoweredUnitState, RepairGlobals,
    RepairStatus, SelfHealState,
};
pub use stealth::{
    CloakState, DetectProfile, DisguiseKind, DisguisePulse, DisguiseState, HealthBand,
};
pub use veterancy::{
    Q16, VeteranLevel, VeteranRules, VeteranState, fresh_passive_bits, gain_xp, kill_xp,
    mark_granted, promote, set_level,
};

/// VeteranAbility bit positions (aligned with match `rules::veteran_bit`).
pub mod AbilityBits {
    pub const FASTER: u16 = 1 << 0;
    pub const STRONGER: u16 = 1 << 1;
    pub const FIREPOWER: u16 = 1 << 2;
    pub const SCATTER: u16 = 1 << 3;
    pub const ROF: u16 = 1 << 4;
    pub const SIGHT: u16 = 1 << 5;
    pub const SELF_HEAL: u16 = 1 << 6;
    pub const CLOAK: u16 = 1 << 7;
    pub const EXPLODES: u16 = 1 << 8;
    pub const RADAR_INVISIBLE: u16 = 1 << 9;
    pub const SENSORS: u16 = 1 << 10;
    pub const FEARLESS: u16 = 1 << 11;
    pub const C4: u16 = 1 << 12;
    pub const GUARD_AREA: u16 = 1 << 13;
    pub const CRUSHER: u16 = 1 << 14;
}

/// One-shot observations for match / UI (drain via [`Battle::ability_pulses`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AbilityPulse {
    Promoted { id: u32, level: VeteranLevel },
    CloakChanged { id: u32, cloaked: bool },
    DisguiseChanged { id: u32, active: bool },
    RepairStarted { unit: u32, pad: u32 },
    RepairFinished { unit: u32, pad: u32 },
    PowerOffline { id: u32, offline: bool },
    OverpowerChanged { id: u32, active: bool },
    /// Match should spawn crew infantry from [`SurvivorPlan`] drained separately.
    SurvivorsQueued { source: u32, count: u8 },
    /// Match should spawn mutant infantry from drained mutation jobs.
    MutationReady { victim: u32, infantry_type: u16 },
    DelayedSpawnReady { parent: u32, child_type: u16 },
}

/// Battle-wide ability globals (from rules General / AudioVisual).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AbilityGlobals {
    pub veteran: VeteranRules,
    pub repair: RepairGlobals,
    /// ConditionYellow millipercent (default 500 = 50%).
    pub condition_yellow_1000: u16,
    /// ConditionRed millipercent (default 250 = 25%).
    pub condition_red_1000: u16,
    /// CloakDelay minutes already converted to ticks.
    pub cloak_delay_ticks: u16,
    /// InfantryBlinkDisguiseTime ticks.
    pub disguise_blink_ticks: u16,
    /// Default mirage terrain type indices (up to 8); unused slots 0.
    pub mirage_types: [u16; 8],
    pub mirage_len: u8,
    /// Default infantry disguise by side: [GDI, Nod, unused, unused, Third].
    pub infantry_disguise: [u16; 5],
    pub crew: CrewTables,
    /// Deterministic mirage picker seed (advanced each pick).
    mirage_cursor: u8,
}

impl Default for AbilityGlobals {
    fn default() -> Self {
        Self {
            veteran: VeteranRules::default(),
            repair: RepairGlobals::default(),
            condition_yellow_1000: 500,
            condition_red_1000: 250,
            cloak_delay_ticks: 0,
            disguise_blink_ticks: 0,
            mirage_types: [0; 8],
            mirage_len: 0,
            infantry_disguise: [0; 5],
            crew: CrewTables::default(),
            mirage_cursor: 0,
        }
    }
}

impl AbilityGlobals {
    fn next_mirage(&mut self) -> u16 {
        if self.mirage_len == 0 {
            return 0;
        }
        let i = usize::from(self.mirage_cursor % self.mirage_len);
        self.mirage_cursor = self.mirage_cursor.wrapping_add(1);
        self.mirage_types[i]
    }
}

/// Pre-resolved ElitePrimary/Secondary pack applied when rank reaches Elite.
/// Built once at match bind — never from string names on the tick path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EliteWeaponPack {
    pub primary: WeaponSpec,
    pub secondary: Option<WeaponSpec>,
    pub ballistics: [Ballistics; 2],
}

impl Default for EliteWeaponPack {
    fn default() -> Self {
        Self {
            primary: WeaponSpec {
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                verses: [1000; 11],
            },
            secondary: None,
            ballistics: [Ballistics::default(); 2],
        }
    }
}

/// Bind profile applied when a unit is configured / spawned.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UnitAbilityBind {
    pub cost: u32,
    pub purchase: u32,
    pub trainable: bool,
    pub veteran_bits: u16,
    pub elite_bits: u16,
    pub self_healing: bool,
    pub cloakable: bool,
    pub needs_submerge: bool,
    pub can_disguise: bool,
    pub disguise_when_still: bool,
    pub perma_disguise: bool,
    pub house_side: u8,
    pub type_key: u16,
    pub powered_unit: bool,
    pub powers_key: u16,
    pub unit_repair: bool,
    pub unit_reload: bool,
    pub crewed: bool,
    pub construction_yard: bool,
    pub overpower: bool,
    pub sensors: bool,
    pub sensor_range: u16,
    pub detect_disguise: bool,
    pub detect_disguise_range: u16,
    pub radar_invisible: bool,
    pub organic: bool,
    pub explodes: bool,
    pub fearless: bool,
    pub crusher: bool,
    pub c4: bool,
    pub guard_area: bool,
    /// AttackFriendlies: auto / ordered fire ignores alliance.
    pub attack_friendlies: bool,
    /// BerserkFriendly: immune to berserk auto / fire targeting.
    pub berserk_friendly: bool,
    /// DontScore: kill awards no organic XP.
    pub dont_score: bool,
    /// Insignificant: kill awards no organic XP.
    pub insignificant: bool,
    /// Scenario / country initial rank (None = rookie).
    pub initial_level: VeteranLevel,
    /// ElitePrimary/Secondary swap pack (None = no elite weapon override).
    pub elite_weapons: Option<EliteWeaponPack>,
}

impl UnitAbilityBind {
    /// Attach a once-resolved ElitePrimary/Secondary pack (no string names).
    pub fn set_elite_weapons(
        &mut self,
        primary: WeaponSpec,
        secondary: Option<WeaponSpec>,
        primary_ballistics: Ballistics,
        secondary_ballistics: Ballistics,
    ) {
        self.elite_weapons = Some(EliteWeaponPack {
            primary,
            secondary,
            ballistics: [primary_ballistics, secondary_ballistics],
        });
    }
}

/// Dense per-unit ability row (parallel to `Battle::units`).
#[derive(Clone, Copy, Debug)]
pub struct UnitAbility {
    pub veteran: VeteranState,
    pub self_heal: SelfHealState,
    pub auto_repair: AutoRepairState,
    pub dock: DockRepairState,
    pub cloak: CloakState,
    pub disguise: DisguiseState,
    pub powered: PoweredUnitState,
    pub overpower: OverpowerState,
    pub detect: DetectProfile,
    pub purchase: u32,
    /// Packed techno type key (disguise / PowersUnit match); 0 = unset.
    pub type_key: u16,
    /// First visit of this building's active animation, including restarts.
    active_since: u32,
    pub crewed: bool,
    pub construction_yard: bool,
    pub powers_key: u16,
    pub organic: bool,
    pub explodes: bool,
    pub fearless: bool,
    pub crusher: bool,
    pub c4: bool,
    pub guard_area: bool,
    pub radar_invisible: bool,
    pub attack_friendlies: bool,
    pub berserk_friendly: bool,
    pub dont_score: bool,
    pub insignificant: bool,
    /// Building poweredTrait.turnedOn (actions 61 / 62). Default on.
    pub turned_on: bool,
    /// Elite weapon override; applied once when rank first reaches Elite.
    pub elite_weapons: Option<EliteWeaponPack>,
    /// True after ElitePrimary/Secondary have been written onto the agent.
    pub elite_weapons_applied: bool,
}

impl Default for UnitAbility {
    fn default() -> Self {
        Self {
            veteran: VeteranState::default(),
            self_heal: SelfHealState::default(),
            auto_repair: AutoRepairState::default(),
            dock: DockRepairState::default(),
            cloak: CloakState::default(),
            disguise: DisguiseState::default(),
            powered: PoweredUnitState::default(),
            overpower: OverpowerState::default(),
            detect: DetectProfile::default(),
            purchase: 0,
            type_key: 0,
            active_since: 0,
            crewed: false,
            construction_yard: false,
            powers_key: 0,
            organic: false,
            explodes: false,
            fearless: false,
            crusher: false,
            c4: false,
            guard_area: false,
            radar_invisible: false,
            attack_friendlies: false,
            berserk_friendly: false,
            dont_score: false,
            insignificant: false,
            turned_on: true,
            elite_weapons: None,
            elite_weapons_applied: false,
        }
    }
}

/// Contiguous ability tables owned by [`Battle`].
#[derive(Default)]
pub(super) struct Abilities {
    pub(super) lasers: Vec<LaserProfile>,
    prism_support: Option<PrismSupport>,
    prism_charges: alloc::collections::BTreeMap<u32, prism::Charge>,
    prism_links: alloc::collections::BTreeMap<u32, u32>,
    prism_heads: Vec<prism::Head>,
    prism_candidates: Vec<(i64, u32, usize)>,
    pub rows: Vec<UnitAbility>,
    pub globals: AbilityGlobals,
    pub centers: Vec<PowerCenter>,
    pub mutation: MutationQueue,
    /// Match / detection may append cloak / disguise pulses.
    pub(super) pulses: Vec<AbilityPulse>,
    scratch_ids: Vec<u32>,
    /// One-pass dock cargo index: `(carrier_id, passenger_id)`.
    scratch_pairs: Vec<(u32, u32)>,
    scratch_mutations: Vec<MutationJob>,
    scratch_survivors: Vec<SurvivorPlan>,
    scratch_delayed: Vec<DelayedSpawn>,
    /// Victim ids already credited for kill XP this cull window (sorted, unique).
    kill_awarded: Vec<u32>,
}

impl Abilities {
    pub fn on_insert(&mut self, pos: usize) {
        if pos > self.rows.len() {
            return;
        }
        self.rows.insert(pos, UnitAbility::default());
    }

    pub fn on_swap_remove(&mut self, pos: usize, len_after: usize) {
        if pos >= self.rows.len() {
            return;
        }
        self.rows.swap_remove(pos);
        // Caller already swap-removed units; trim if we somehow overshot.
        if self.rows.len() > len_after {
            self.rows.truncate(len_after);
        }
    }

    /// Ordered remove matching `units.remove` / embark (keeps id alignment).
    pub fn take_row(&mut self, pos: usize) -> UnitAbility {
        if pos < self.rows.len() {
            self.rows.remove(pos)
        } else {
            UnitAbility::default()
        }
    }

    pub fn ensure_len(&mut self, n: usize) {
        if self.rows.len() < n {
            self.rows.resize(n, UnitAbility::default());
        } else if self.rows.len() > n {
            self.rows.truncate(n);
        }
    }
}

impl Battle {
    /// Replace battle-wide ability globals (veteran / repair / cloak / crew).
    pub fn set_ability_globals(&mut self, globals: AbilityGlobals) {
        self.abilities.globals = globals;
    }

    /// Read ability globals.
    pub fn ability_globals(&self) -> &AbilityGlobals {
        &self.abilities.globals
    }

    /// Bind ability profile on a living unit. Returns false if missing / dead.
    pub fn configure_abilities(&mut self, id: u32, bind: UnitAbilityBind) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 {
            return false;
        }
        self.abilities.ensure_len(self.units.len());
        let g = self.abilities.globals;
        let row = &mut self.abilities.rows[ui];
        row.veteran.bind(
            bind.cost,
            bind.trainable,
            bind.veteran_bits,
            bind.elite_bits,
            &g.veteran,
        );
        if bind.initial_level != VeteranLevel::None {
            set_level(&mut row.veteran, bind.initial_level, &g.veteran);
        }
        row.purchase = if bind.purchase == 0 {
            bind.cost
        } else {
            bind.purchase
        };
        let self_heal = bind.self_healing || row.veteran.has_ability(AbilityBits::SELF_HEAL);
        row.self_heal.bind(self_heal, g.repair.self_heal_period);
        let cloakable = bind.cloakable || row.veteran.has_ability(AbilityBits::CLOAK);
        row.cloak.bind(cloakable, g.cloak_delay_ticks, bind.needs_submerge);
        row.disguise.bind(
            bind.can_disguise,
            bind.disguise_when_still,
            bind.perma_disguise,
            g.disguise_blink_ticks,
            bind.house_side,
        );
        let kind = self.units[ui].kind;
        // Auto-repair: buildings use repair_step; infantry use i_repair_*; vehicles u_*.
        let (period, step) = match kind {
            KIND_INFANTRY => (g.repair.i_repair_period, g.repair.i_repair_step),
            KIND_BASE => (g.repair.self_heal_period, g.repair.repair_step),
            _ => (g.repair.u_repair_period, g.repair.repair_step),
        };
        // Baseline AutoRepairTrait(freeRepair = !isBuilding()): mobiles heal free.
        row.auto_repair.bind(
            kind != KIND_BASE,
            period,
            step,
            if kind == KIND_BASE {
                g.repair.repair_percent_1000
            } else {
                0
            },
        );
        let dock_period = if bind.unit_reload {
            g.repair.reload_period
        } else {
            g.repair.u_repair_period
        };
        row.dock.bind(
            bind.unit_repair && kind == KIND_BASE,
            bind.unit_reload,
            dock_period,
            g.repair.repair_step,
            g.repair.repair_percent_1000,
            true,
        );
        row.powered.bind(bind.powered_unit, bind.type_key);
        if kind == KIND_BASE && row.type_key != bind.type_key {
            // A newly placed building is visited for the first time next tick.
            // Refreshing the same rule binding must not rephase a live head.
            row.active_since = self.tick.saturating_add(1);
        }
        row.type_key = bind.type_key;
        row.overpower.bind(bind.overpower && kind == KIND_BASE, true);
        row.detect = DetectProfile {
            sensors: bind.sensors || row.veteran.has_ability(AbilityBits::SENSORS),
            sensor_range: bind.sensor_range,
            detect_disguise: bind.detect_disguise,
            detect_disguise_range: bind.detect_disguise_range,
            radar_invisible: bind.radar_invisible
                || row.veteran.has_ability(AbilityBits::RADAR_INVISIBLE),
        };
        row.crewed = bind.crewed;
        row.construction_yard = bind.construction_yard;
        row.powers_key = bind.powers_key;
        row.organic = bind.organic;
        row.explodes = bind.explodes || row.veteran.has_ability(AbilityBits::EXPLODES);
        row.fearless = bind.fearless || row.veteran.has_ability(AbilityBits::FEARLESS);
        row.crusher = bind.crusher || row.veteran.has_ability(AbilityBits::CRUSHER);
        row.c4 = bind.c4 || row.veteran.has_ability(AbilityBits::C4);
        row.guard_area = bind.guard_area || row.veteran.has_ability(AbilityBits::GUARD_AREA);
        row.attack_friendlies = bind.attack_friendlies;
        row.berserk_friendly = bind.berserk_friendly;
        row.dont_score = bind.dont_score;
        row.insignificant = bind.insignificant;
        row.radar_invisible = row.detect.radar_invisible;
        row.elite_weapons = bind.elite_weapons;
        row.elite_weapons_applied = false;
        // Perma disguise on spawn.
        if bind.perma_disguise && bind.can_disguise {
            let side = usize::from(bind.house_side.min(4));
            let def = g.infantry_disguise[side];
            row.disguise.on_spawn(def);
        }
        // Apply any already-ranked passive bits (scenario veteran).
        self.apply_veteran_passives(ui);
        // Scenario / country elite: swap ElitePrimary immediately.
        if self.abilities.rows[ui].veteran.is_elite() {
            self.apply_elite_weapons(ui);
        }
        true
    }

    /// Apply stored ElitePrimary/Secondary onto the living agent once.
    /// Returns true when weapons were rewritten. Safe to call repeatedly.
    pub fn apply_elite_weapons_id(&mut self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        self.apply_elite_weapons(ui)
    }

    fn apply_elite_weapons(&mut self, ui: usize) -> bool {
        if ui >= self.abilities.rows.len() || ui >= self.agents.len() {
            return false;
        }
        if self.abilities.rows[ui].elite_weapons_applied {
            return false;
        }
        let Some(pack) = self.abilities.rows[ui].elite_weapons else {
            return false;
        };
        let Some(spec) = self.agents[ui].spec.as_mut() else {
            return false;
        };
        // Keep hull / mobility; rewrite combat slots like ArmedTrait.toggleEliteWeapons.
        spec.targets = pack.primary.targets;
        spec.range_256 = pack.primary.range_256;
        spec.damage = pack.primary.damage;
        spec.rof = pack.primary.rof;
        spec.verses = pack.primary.verses;
        spec.secondary = pack.secondary;
        self.agents[ui].ballistics = pack.ballistics;
        self.agents[ui].burst = Default::default();
        self.abilities.rows[ui].elite_weapons_applied = true;
        true
    }

    /// Replace power-center list (PowersUnit= buildings). Caller rebuilds each sync.
    pub fn set_power_centers(&mut self, centers: &[PowerCenter]) {
        self.abilities.centers.clear();
        self.abilities.centers.extend_from_slice(centers);
    }

    /// Bind mutation animation (MakeInfantry type + duration ticks).
    pub fn set_mutation_animation(&mut self, infantry_type: u16, duration_ticks: u32) {
        self.abilities
            .mutation
            .bind_animation(infantry_type, duration_ticks);
    }

    /// Read-only pulses since last clear.
    pub fn ability_pulses(&self) -> &[AbilityPulse] {
        &self.abilities.pulses
    }

    /// Clear pulse buffer after observation.
    pub fn clear_ability_pulses(&mut self) {
        self.abilities.pulses.clear();
    }

    /// Drain due mutation jobs (match spawns mutants).
    pub fn drain_mutations(&mut self, out: &mut Vec<MutationJob>) {
        let now = self.tick;
        self.abilities.mutation.drain_mutations(now, out);
    }

    /// Drain survivor plans (match spawns crew).
    pub fn drain_survivors(&mut self, out: &mut Vec<SurvivorPlan>) {
        self.abilities.mutation.drain_survivors(out);
    }

    /// Drain delayed child spawns.
    pub fn drain_delayed_spawns(&mut self, out: &mut Vec<DelayedSpawn>) {
        let now = self.tick;
        self.abilities.mutation.drain_delayed(now, out);
    }

    /// Schedule a delayed child spawn (air regen / launch pause).
    pub fn queue_delayed_spawn(&mut self, job: DelayedSpawn) {
        self.abilities.mutation.enqueue_delayed(job);
    }

    /// Current health band for a living unit.
    pub fn ability_health_band(&self, id: u32) -> Option<HealthBand> {
        let ui = self.index_of(id)?;
        if self.units[ui].hp <= 0 {
            return None;
        }
        Some(self.health_band_at(ui))
    }

    /// Whether the unit is currently cloaked.
    pub fn is_cloaked(&self, id: u32) -> bool {
        self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .map(|r| r.cloak.active)
            .unwrap_or(false)
    }

    /// Whether the unit is currently disguised.
    pub fn is_disguised(&self, id: u32) -> bool {
        self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .map(|r| r.disguise.is_disguised())
            .unwrap_or(false)
    }

    /// Whether a PoweredUnit is offline.
    pub fn is_power_offline(&self, id: u32) -> bool {
        self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .map(|r| r.powered.offline)
            .unwrap_or(false)
    }

    /// Scenario TurnOffBuilding / TurnOnBuilding (actions 61 / 62).
    /// Only living buildings; returns false when missing / dead / non-building.
    pub fn set_building_turned_on(&mut self, id: u32, on: bool) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        self.abilities.ensure_len(self.units.len());
        self.abilities.rows[ui].turned_on = on;
        true
    }

    /// Batch TurnPower for tagged buildings. Returns how many buildings accepted.
    pub fn set_buildings_turned_on(&mut self, ids: &[u32], on: bool) -> u32 {
        let mut n = 0u32;
        for &id in ids {
            if self.set_building_turned_on(id, on) {
                n = n.saturating_add(1);
            }
        }
        n
    }

    /// Current poweredTrait.turnedOn (missing / non-building → true).
    pub fn is_building_turned_on(&self, id: u32) -> bool {
        self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .map(|r| r.turned_on)
            .unwrap_or(true)
    }

    /// Whether a building is overpowered (secondary weapon gate).
    pub fn is_overpowered(&self, id: u32) -> bool {
        self.index_of(id)
            .and_then(|ui| self.abilities.rows.get(ui))
            .map(|r| r.overpower.is_overpowered())
            .unwrap_or(false)
    }

    /// Veteran level for a unit.
    pub fn veteran_level(&self, id: u32) -> Option<VeteranLevel> {
        let ui = self.index_of(id)?;
        self.abilities.rows.get(ui).map(|r| r.veteran.level)
    }

    /// Q16 combat multiplier from FIREPOWER veteran ability (1.0 = [`Q16`]).
    pub fn veteran_damage_q16(&self, id: u32) -> i64 {
        self.veteran_mult(id, AbilityBits::FIREPOWER)
    }

    /// Q16 armor multiplier from STRONGER.
    pub fn veteran_armor_q16(&self, id: u32) -> i64 {
        self.veteran_mult(id, AbilityBits::STRONGER)
    }

    /// Q16 speed multiplier from FASTER.
    pub fn veteran_speed_q16(&self, id: u32) -> i64 {
        self.veteran_mult(id, AbilityBits::FASTER)
    }

    /// Q16 ROF multiplier from ROF (lower is faster fire in baseline).
    pub fn veteran_rof_q16(&self, id: u32) -> i64 {
        self.veteran_mult(id, AbilityBits::ROF)
    }

    /// Q16 sight multiplier from SIGHT.
    pub fn veteran_sight_q16(&self, id: u32) -> i64 {
        self.veteran_mult(id, AbilityBits::SIGHT)
    }

    fn veteran_mult(&self, id: u32, bit: u16) -> i64 {
        let Some(ui) = self.index_of(id) else {
            return Q16;
        };
        let Some(row) = self.abilities.rows.get(ui) else {
            return Q16;
        };
        row.veteran.multiplier(bit, &self.abilities.globals.veteran)
    }

    /// Apply an infantry / terrain disguise by type index (spy / script).
    pub fn abilities_disguise_as(&mut self, id: u32, kind: DisguiseKind, type_index: u16) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len()
            || self.units[ui].hp <= 0
            || !self.abilities.rows[ui].disguise.can_disguise
            || type_index == 0
        {
            return false;
        }
        match kind {
            DisguiseKind::Infantry => self.abilities.rows[ui].disguise.disguise_infantry(type_index),
            DisguiseKind::Terrain => self.abilities.rows[ui].disguise.disguise_terrain(type_index),
            DisguiseKind::None => return false,
        }
        self.abilities.pulses.push(AbilityPulse::DisguiseChanged {
            id,
            active: true,
        });
        true
    }

    /// Enable / disable auto-repair (wrench) on a unit.
    pub fn set_auto_repair(&mut self, id: u32, enabled: bool) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() || self.units[ui].hp <= 0 {
            return false;
        }
        self.abilities.rows[ui]
            .auto_repair
            .set_disabled(!enabled);
        true
    }

    /// Charge an overpowerable building from a charger unit.
    pub fn overpower_charge(&mut self, building: u32, charger: u32) -> bool {
        let Some(bi) = self.index_of(building) else {
            return false;
        };
        if bi >= self.abilities.rows.len() || self.units[bi].hp <= 0 {
            return false;
        }
        let before = self.abilities.rows[bi].overpower.is_overpowered();
        if !self.abilities.rows[bi].overpower.charge_from(charger) {
            return false;
        }
        let after = self.abilities.rows[bi].overpower.is_overpowered();
        if before != after {
            self.abilities.pulses.push(AbilityPulse::OverpowerChanged {
                id: building,
                active: after,
            });
        }
        true
    }

    /// Scale an integer by a Q16 multiplier (trunc toward zero).
    #[inline]
    pub fn scale_q16(value: i32, mult_q16: i64) -> i32 {
        if value == 0 || mult_q16 == Q16 {
            return value;
        }
        ((i64::from(value).saturating_mul(mult_q16)) / Q16) as i32
    }

    /// Scale an unsigned quantity by Q16 (trunc toward zero).
    #[inline]
    pub fn scale_u16_q16(value: u16, mult_q16: i64) -> u16 {
        if value == 0 || mult_q16 == Q16 {
            return value;
        }
        let scaled = (i64::from(value).saturating_mul(mult_q16)) / Q16;
        if scaled <= 0 {
            0
        } else if scaled >= i64::from(u16::MAX) {
            u16::MAX
        } else {
            scaled as u16
        }
    }

    /// Divide damage by a Q16 armor multiplier (baseline `damage / veteranArmor`).
    #[inline]
    pub fn apply_armor_q16(damage: i32, armor_q16: i64) -> i32 {
        if damage <= 0 {
            return 0;
        }
        if armor_q16 <= 0 || armor_q16 == Q16 {
            return damage;
        }
        ((i64::from(damage).saturating_mul(Q16)) / armor_q16) as i32
    }

    /// Effective radius in cells. Visibility consumers clip it to the map.
    pub fn effective_sight_cells(&self, id: u32, base: u16) -> u16 {
        if self.abilities.globals.veteran.sight_q16 == Q16 {
            return base;
        }
        Self::scale_u16_q16(base, self.veteran_sight_q16(id))
    }

    /// Effective weapon ROF delay after veteran ROF and berserk (/2).
    pub fn effective_rof_delay(&self, id: u32, base: u16) -> u16 {
        let mut rof = Self::scale_u16_q16(base, self.veteran_rof_q16(id));
        if self.is_berserk(id) {
            rof /= 2;
        }
        rof
    }

    /// Whether `attacker` may fire at `target` under alliance / berserk / AttackFriendlies.
    pub fn combat_may_target(&self, attacker: usize, target: usize) -> bool {
        if attacker >= self.units.len() || target >= self.units.len() {
            return false;
        }
        if attacker == target {
            return false;
        }
        if self.units[target].side == SIDE_NEUTRAL {
            return false;
        }
        let aid = self.units[attacker].id;
        if self.is_berserk(aid) {
            return target < self.abilities.rows.len()
                && !self.abilities.rows[target].berserk_friendly;
        }
        if attacker < self.abilities.rows.len() && self.abilities.rows[attacker].attack_friendlies
        {
            return true;
        }
        self.hostile(self.units[attacker].side, self.units[target].side)
    }

    /// Note a combat kill for organic XP. Credits each victim at most once until cull.
    /// `special` covers temporal / parasite-organic kills that may score through friendlies.
    pub fn abilities_note_kill(&mut self, killer: u32, victim: u32, special: bool) -> bool {
        if killer == 0 || victim == 0 || killer == victim {
            return false;
        }
        match self
            .abilities
            .kill_awarded
            .binary_search(&victim)
        {
            Ok(_) => return false,
            Err(i) => self.abilities.kill_awarded.insert(i, victim),
        }
        self.abilities_award_kill_inner(killer, victim, special)
    }

    /// Award kill XP to `killer` for destroying `victim`. Returns true on promotion.
    pub fn abilities_award_kill(&mut self, killer: u32, victim: u32) -> bool {
        self.abilities_note_kill(killer, victim, false)
    }

    fn abilities_award_kill_inner(&mut self, killer: u32, victim: u32, special: bool) -> bool {
        let (Some(ki), Some(vi)) = (self.index_of(killer), self.index_of(victim)) else {
            return false;
        };
        if ki >= self.abilities.rows.len() || vi >= self.abilities.rows.len() {
            return false;
        }
        if self.units[ki].hp <= 0 {
            return false;
        }
        let victim_row = self.abilities.rows[vi];
        if victim_row.dont_score || victim_row.insignificant {
            return false;
        }
        // Friendly fire yields no XP unless a special warhead (temporal / parasite-organic).
        let friendly = self.allied(self.units[ki].side, self.units[vi].side)
            || self.units[ki].side == self.units[vi].side;
        if friendly && !special {
            return false;
        }
        let cost = victim_row.veteran.cost;
        let tlevel = victim_row.veteran.level;
        let amount = kill_xp(cost, tlevel);
        if amount == 0 {
            return false;
        }
        let rules = self.abilities.globals.veteran;
        let gained = gain_xp(&mut self.abilities.rows[ki].veteran, amount, &rules);
        if gained == 0 {
            return false;
        }
        self.apply_veteran_passives(ki);
        if self.abilities.rows[ki].veteran.is_elite() {
            self.apply_elite_weapons(ki);
        }
        let id = self.units[ki].id;
        let level = self.abilities.rows[ki].veteran.level;
        self.abilities
            .pulses
            .push(AbilityPulse::Promoted { id, level });
        true
    }

    /// Drop kill-credit marks after cull so the next death of a recycled id can score.
    pub(super) fn abilities_clear_kill_awards(&mut self) {
        self.abilities.kill_awarded.clear();
    }

    /// Script / crate promote by steps.
    pub fn abilities_promote(&mut self, id: u32, steps: u8) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() || self.units[ui].hp <= 0 {
            return false;
        }
        let rules = self.abilities.globals.veteran;
        let gained = promote(&mut self.abilities.rows[ui].veteran, steps, &rules);
        if gained == 0 {
            return false;
        }
        self.apply_veteran_passives(ui);
        if self.abilities.rows[ui].veteran.is_elite() {
            self.apply_elite_weapons(ui);
        }
        let level = self.abilities.rows[ui].veteran.level;
        self.abilities
            .pulses
            .push(AbilityPulse::Promoted { id, level });
        true
    }

    /// Force decloak (damage / fire / order).
    pub fn abilities_uncloak(&mut self, id: u32) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() {
            return false;
        }
        if self.abilities.rows[ui].cloak.uncloak() {
            self.abilities.pulses.push(AbilityPulse::CloakChanged {
                id,
                cloaked: false,
            });
            true
        } else {
            false
        }
    }

    /// Damage notification by unit id: decloak + reveal disguise.
    pub fn abilities_on_damage_id(&mut self, id: u32) {
        if let Some(ui) = self.index_of(id) {
            self.abilities_on_damage(ui);
        }
    }

    /// Damage notification by unit index: decloak + reveal disguise.
    pub fn abilities_on_damage(&mut self, ui: usize) {
        if ui >= self.units.len() || ui >= self.abilities.rows.len() {
            return;
        }
        let id = self.units[ui].id;
        if self.abilities.rows[ui].cloak.uncloak() {
            self.abilities.pulses.push(AbilityPulse::CloakChanged {
                id,
                cloaked: false,
            });
        }
        if self.abilities.rows[ui].disguise.reveal() {
            self.abilities.pulses.push(AbilityPulse::DisguiseChanged {
                id,
                active: false,
            });
        }
    }

    /// Infantry death eligible for genetic mutation delayed birth.
    pub fn abilities_on_mutate_death(
        &mut self,
        id: u32,
        eligible: bool,
        sub_cell: u8,
        on_bridge: bool,
    ) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        let u = self.units[ui];
        self.abilities.mutation.enqueue_mutation(
            self.tick,
            id,
            u.side,
            u.x,
            u.y,
            sub_cell,
            on_bridge,
            eligible && u.kind == KIND_INFANTRY,
        )
    }

    /// Crewed destroy / sell → queue survivor plan when gates pass.
    pub fn abilities_on_crewed_destroy(
        &mut self,
        id: u32,
        refund: u32,
        house_side: u8,
        silent: bool,
        suicide_self: bool,
        moving: bool,
        crashable: bool,
        allow_veteran: bool,
    ) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if ui >= self.abilities.rows.len() || !self.abilities.rows[ui].crewed {
            return false;
        }
        let u = self.units[ui];
        let is_vehicle = u.kind == KIND_TANK;
        if !crew_eject_allowed(silent, suicide_self, is_vehicle, moving, crashable) {
            return false;
        }
        let divisor = self
            .abilities
            .globals
            .crew
            .divisor_for_side(house_side);
        let count = survivor_count(refund, divisor, is_vehicle);
        if count == 0 {
            return false;
        }
        let plan = SurvivorPlan {
            x: u.x,
            y: u.y,
            side: u.side,
            crew_count: count,
            last_is_engineer: self.abilities.rows[ui].construction_yard,
            veteran: allow_veteran,
            from_building: u.kind == KIND_BASE,
            source: id,
        };
        self.abilities.mutation.enqueue_survivors(plan);
        self.abilities.pulses.push(AbilityPulse::SurvivorsQueued {
            source: id,
            count,
        });
        true
    }

    /// Per-tick ability clocks: cloak, disguise, self-heal, auto-repair, dock,
    /// powered-unit, overpower prune, delayed drains (pulses only).
    pub fn tick_abilities(&mut self) {
        self.abilities.ensure_len(self.units.len());
        self.tick_powered_units();
        self.tick_overpower();
        self.tick_cloak_disguise();
        self.tick_self_heal();
        self.tick_auto_repair();
        self.tick_dock_repair();
        self.tick_ability_queues();
    }

    fn health_band_at(&self, ui: usize) -> HealthBand {
        let max = self.unit_max_hp(ui).max(1);
        let hp = self.units[ui].hp.max(0);
        let percent = ((hp as i64) * 100 / i64::from(max)) as u16;
        let g = &self.abilities.globals;
        HealthBand::from_percent(percent, g.condition_yellow_1000, g.condition_red_1000)
    }

    fn apply_veteran_passives(&mut self, ui: usize) {
        if ui >= self.abilities.rows.len() {
            return;
        }
        let fresh = fresh_passive_bits(&self.abilities.rows[ui].veteran);
        if fresh == 0 {
            return;
        }
        if fresh & AbilityBits::SELF_HEAL != 0 {
            let period = self.abilities.globals.repair.self_heal_period;
            self.abilities.rows[ui].self_heal.bind(true, period);
        }
        if fresh & AbilityBits::CLOAK != 0 {
            let delay = self.abilities.globals.cloak_delay_ticks;
            let sub = self.abilities.rows[ui].cloak.needs_submerge;
            self.abilities.rows[ui].cloak.bind(true, delay, sub);
        }
        if fresh & AbilityBits::EXPLODES != 0 {
            self.abilities.rows[ui].explodes = true;
        }
        if fresh & AbilityBits::RADAR_INVISIBLE != 0 {
            self.abilities.rows[ui].radar_invisible = true;
            self.abilities.rows[ui].detect.radar_invisible = true;
        }
        if fresh & AbilityBits::SENSORS != 0 {
            self.abilities.rows[ui].detect.sensors = true;
        }
        if fresh & AbilityBits::FEARLESS != 0 {
            self.abilities.rows[ui].fearless = true;
        }
        if fresh & AbilityBits::C4 != 0 {
            self.abilities.rows[ui].c4 = true;
        }
        if fresh & AbilityBits::GUARD_AREA != 0 {
            self.abilities.rows[ui].guard_area = true;
        }
        if fresh & AbilityBits::CRUSHER != 0 {
            self.abilities.rows[ui].crusher = true;
        }
        mark_granted(&mut self.abilities.rows[ui].veteran, fresh);
    }

    fn tick_powered_units(&mut self) {
        let n = self.units.len().min(self.abilities.rows.len());
        for ui in 0..n {
            if !self.abilities.rows[ui].powered.enabled || self.units[ui].hp <= 0 {
                continue;
            }
            let key = self.abilities.rows[ui].powered.type_key;
            let side = self.units[ui].side;
            let online = self.abilities.centers.iter().any(|c| {
                c.powers_key == key
                    && c.operational()
                    && self
                        .index_of(c.building)
                        .map(|bi| self.units[bi].hp > 0 && self.units[bi].side == side)
                        .unwrap_or(false)
            });
            let offline = !online;
            if self.abilities.rows[ui].powered.set_offline(offline) {
                let id = self.units[ui].id;
                if offline {
                    // Clear orders when going offline (baseline PoweredUnitTrait).
                    if ui < self.agents.len() {
                        self.agents[ui].order = Order::Idle;
                        self.agents[ui].maneuver = super::maneuvers::Maneuver::None;
                    }
                }
                self.abilities.pulses.push(AbilityPulse::PowerOffline {
                    id,
                    offline,
                });
            }
        }
    }

    fn tick_overpower(&mut self) {
        let n = self.units.len().min(self.abilities.rows.len());
        for ui in 0..n {
            if !self.abilities.rows[ui].overpower.enabled || self.units[ui].hp <= 0 {
                continue;
            }
            // Refresh powered_full from special.powered + control grid when building.
            let full = if self.units[ui].kind == KIND_BASE
                && self.units[ui].side == super::SIDE_PLAYER
                && ui < self.agents.len()
                && self.agents[ui].special.powered
            {
                self.weapon_powered(ui)
            } else {
                true
            };
            self.abilities.rows[ui].overpower.powered_full = full;
            let before = self.abilities.rows[ui].overpower.is_overpowered();
            let owner = self.units[ui].id;
            let owner_side = self.units[ui].side;
            // Snapshot charger ids then decide survivors without nested borrows.
            let len = self.abilities.rows[ui].overpower.charger_len as usize;
            self.abilities.scratch_ids.clear();
            for i in 0..len {
                self.abilities
                    .scratch_ids
                    .push(self.abilities.rows[ui].overpower.chargers[i]);
            }
            let mut keep: [u32; 8] = [0; 8];
            let mut w = 0u8;
            let mut changed = false;
            for &cid in &self.abilities.scratch_ids {
                let alive = self.index_of(cid).is_some_and(|ci| {
                    self.units[ci].hp > 0
                        && self.units[ci].side == owner_side
                        && ci < self.agents.len()
                        && (matches!(self.agents[ci].order, Order::Attack { target } if target == owner)
                            || matches!(self.agents[ci].order, Order::Guard { target } if target == owner))
                });
                if alive {
                    keep[w as usize] = cid;
                    w = w.saturating_add(1);
                } else {
                    changed = true;
                }
            }
            self.abilities.rows[ui].overpower.chargers = keep;
            self.abilities.rows[ui].overpower.charger_len = w;
            let after = self.abilities.rows[ui].overpower.is_overpowered();
            if changed && before != after {
                self.abilities.pulses.push(AbilityPulse::OverpowerChanged {
                    id: owner,
                    active: after,
                });
            }
        }
        self.abilities.scratch_ids.clear();
    }

    fn tick_cloak_disguise(&mut self) {
        let n = self.units.len().min(self.abilities.rows.len());
        // Collect mirage picks without holding globals mutably across row borrows.
        for ui in 0..n {
            if self.units[ui].hp <= 0 {
                continue;
            }
            let id = self.units[ui].id;
            // Cloak gate: vehicles that need submerge require naval.underwater.
            let may_cloak = if self.abilities.rows[ui].cloak.needs_submerge {
                ui < self.agents.len() && self.agents[ui].naval.underwater
            } else {
                true
            };
            // Temporal / warping not modelled here — always allow when other gates pass.
            if self.abilities.rows[ui].cloak.tick(may_cloak) {
                self.abilities.pulses.push(AbilityPulse::CloakChanged {
                    id,
                    cloaked: true,
                });
            }
            let idle = ui < self.agents.len()
                && matches!(self.agents[ui].order, Order::Idle)
                && self.agents[ui].move_cooldown == 0;
            // just_fired ≈ weapon cooldown freshly stacked; approximate via cooldown high.
            let just_fired = ui < self.agents.len() && self.agents[ui].cooldown > 0 && !idle;
            let mirage = if idle
                && self.abilities.rows[ui].disguise.can_disguise
                && self.abilities.rows[ui].disguise.when_still
                && !self.abilities.rows[ui].disguise.perma
                && !self.abilities.rows[ui].disguise.active
                && self.abilities.rows[ui].disguise.cooldown == 0
            {
                self.abilities.globals.next_mirage()
            } else {
                0
            };
            match self.abilities.rows[ui]
                .disguise
                .tick(idle, just_fired, mirage)
            {
                DisguisePulse::Engaged => {
                    self.abilities.pulses.push(AbilityPulse::DisguiseChanged {
                        id,
                        active: true,
                    });
                }
                DisguisePulse::Revealed => {
                    self.abilities.pulses.push(AbilityPulse::DisguiseChanged {
                        id,
                        active: false,
                    });
                }
                DisguisePulse::None => {}
            }
        }
    }

    fn tick_self_heal(&mut self) {
        let n = self.units.len().min(self.abilities.rows.len());
        for ui in 0..n {
            if self.units[ui].hp <= 0 {
                continue;
            }
            let max = self.unit_max_hp(ui);
            let damaged = self.units[ui].hp < max;
            let amount = self.abilities.rows[ui].self_heal.tick(damaged);
            if amount > 0 {
                let _ = self.heal_hitpoints(self.units[ui].id, amount);
            }
        }
    }

    fn tick_auto_repair(&mut self) {
        let n = self.units.len().min(self.abilities.rows.len());
        for ui in 0..n {
            if self.units[ui].hp <= 0 {
                continue;
            }
            // Skip neutrals.
            if self.units[ui].side == SIDE_NEUTRAL {
                continue;
            }
            let max = self.unit_max_hp(ui);
            let hp = self.units[ui].hp;
            let damaged = hp < max;
            if !self.abilities.rows[ui].auto_repair.tick_ready(damaged) {
                continue;
            }
            let purchase = self.abilities.rows[ui].purchase;
            // Credits: only player ledger is on Battle; other sides heal free here.
            let credits = if self.units[ui].side == super::SIDE_PLAYER {
                self.credits()
            } else {
                u32::MAX
            };
            let (heal, cost) = self.abilities.rows[ui]
                .auto_repair
                .plan_step(hp, max, purchase, credits);
            if heal <= 0 {
                if cost == 0 && self.abilities.rows[ui].auto_repair.percent_1000 > 0 {
                    self.abilities.rows[ui].auto_repair.set_disabled(true);
                }
                continue;
            }
            if cost > 0 && self.units[ui].side == super::SIDE_PLAYER {
                // spendCreditsOnRepairs — debit via grant negative path if present.
                if !self.spend_repair_credits(cost) {
                    self.abilities.rows[ui].auto_repair.set_disabled(true);
                    continue;
                }
            }
            let id = self.units[ui].id;
            let _ = self.heal_hitpoints(id, heal);
        }
    }

    fn tick_dock_repair(&mut self) {
        let n = self.units.len().min(self.abilities.rows.len());
        // One cargo scan for all pads — filter by carrier below (no per-dock full walk).
        let mut pairs = core::mem::take(&mut self.abilities.scratch_pairs);
        pairs.clear();
        self.append_dock_repair_cargo(&mut pairs);
        for ui in 0..n {
            if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
                continue;
            }
            if !self.abilities.rows[ui].dock.enabled {
                continue;
            }
            let pad = self.units[ui].id;
            let powered = self.weapon_powered(ui);
            let pad_side = self.units[ui].side;
            self.abilities.scratch_ids.clear();
            for &(carrier, pid) in &pairs {
                if carrier == pad {
                    self.abilities.scratch_ids.push(pid);
                }
            }
            let has = !self.abilities.scratch_ids.is_empty();
            if !self.abilities.rows[ui].dock.tick_ready(has, powered) {
                continue;
            }
            let mut repaired = false;
            let step = i32::from(self.abilities.rows[ui].dock.step.max(1));
            let percent = self.abilities.rows[ui].dock.percent_1000;
            let ids = core::mem::take(&mut self.abilities.scratch_ids);
            for &pid in &ids {
                // Docked units live in limbo cargo (ability row owned there).
                let Some(view) = self.cargo_repair_view(pid) else {
                    continue;
                };
                if view.hp <= 0 {
                    continue;
                }
                // Friendly only.
                if view.side != pad_side {
                    continue;
                }
                let max = view.max_hp;
                if view.hp >= max {
                    // Full → finish pulse + undock is match/transport's job.
                    self.abilities.pulses.push(AbilityPulse::RepairFinished {
                        unit: pid,
                        pad,
                    });
                    continue;
                }
                let purchase = view.purchase;
                let credits = if pad_side == super::SIDE_PLAYER {
                    self.credits()
                } else {
                    u32::MAX
                };
                let (heal, cost) = if percent == 0 {
                    (step.min(max.saturating_sub(view.hp)), 0)
                } else {
                    let plan = AutoRepairState {
                        free: false,
                        disabled: false,
                        cooldown: 0,
                        leftover_1000: 0,
                        period: 1,
                        step: step as u16,
                        percent_1000: percent,
                    };
                    plan.plan_step(view.hp, max, purchase, credits)
                };
                if heal <= 0 {
                    continue;
                }
                if cost > 0 && pad_side == super::SIDE_PLAYER {
                    if !self.spend_repair_credits(cost) {
                        continue;
                    }
                }
                if self.heal_hitpoints(pid, heal) {
                    if !repaired {
                        self.abilities.pulses.push(AbilityPulse::RepairStarted {
                            unit: pid,
                            pad,
                        });
                    }
                    repaired = true;
                }
            }
            self.abilities.scratch_ids = ids;
            self.abilities.rows[ui].dock.finish_pass(repaired);
        }
        self.abilities.scratch_pairs = pairs;
        self.abilities.scratch_pairs.clear();
        self.abilities.scratch_ids.clear();
    }

    fn tick_ability_queues(&mut self) {
        let now = self.tick;
        // Peek only — match drains via `drain_mutations` / `drain_delayed_spawns`.
        let mut due_m = core::mem::take(&mut self.abilities.scratch_mutations);
        let mut due_d = core::mem::take(&mut self.abilities.scratch_delayed);
        self.abilities
            .mutation
            .collect_due_mutations(now, &mut due_m);
        self.abilities.mutation.collect_due_delayed(now, &mut due_d);
        for job in &due_m {
            self.abilities.pulses.push(AbilityPulse::MutationReady {
                victim: job.victim,
                infantry_type: job.infantry_type,
            });
        }
        for job in &due_d {
            self.abilities.pulses.push(AbilityPulse::DelayedSpawnReady {
                parent: job.parent,
                child_type: job.child_type,
            });
        }
        due_m.clear();
        due_d.clear();
        self.abilities.scratch_mutations = due_m;
        self.abilities.scratch_delayed = due_d;
    }

    /// Heal any living unit (including buildings and limbo cargo) up to max HP.
    pub fn heal_hitpoints(&mut self, id: u32, amount: i32) -> bool {
        if amount <= 0 {
            return false;
        }
        if let Some(ui) = self.index_of(id) {
            if self.units[ui].hp <= 0 {
                return false;
            }
            let max = self.unit_max_hp(ui);
            let before = self.units[ui].hp;
            if before >= max {
                return false;
            }
            let next = before.saturating_add(amount).min(max);
            if next == before {
                return false;
            }
            self.units[ui].hp = next;
            return true;
        }
        // Docked / hospital / transport riders keep HP on the cargo entry.
        self.heal_carried(id, amount)
    }

    /// Spend player credits on repairs via the production ledger.
    fn spend_repair_credits(&mut self, amount: u32) -> bool {
        if amount == 0 {
            return true;
        }
        self.spend(amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{
        SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL, Unit, UnitSpec, default_hp,
    };
    use alloc::vec;

    fn open_map(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn gun(damage: i32, range_cells: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_ALL,
            range_256: range_cells.saturating_mul(256),
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn authored_sight_and_promotions_use_the_full_radius() {
        let mut b = Battle::new(
            2,
            1,
            vec![Unit { id: 1, side: SIDE_PLAYER, x: 0, y: 0, hp: 200, kind: KIND_TANK }],
            open_map(2, 1),
        );
        for sight in [0, 11, 12, 50, u16::MAX] {
            assert_eq!(b.effective_sight_cells(1, sight), sight);
        }
        let mut globals = AbilityGlobals::default();
        globals.veteran.sight_q16 = Q16 * 2;
        b.set_ability_globals(globals);
        assert!(b.configure_abilities(1, UnitAbilityBind {
            trainable: true,
            cost: 100,
            veteran_bits: AbilityBits::SIGHT,
            ..UnitAbilityBind::default()
        }));
        assert_eq!(b.effective_sight_cells(1, 12), 12);
        assert!(b.abilities_promote(1, 1));
        assert_eq!(b.effective_sight_cells(1, 12), 24);
        assert_eq!(b.effective_sight_cells(1, u16::MAX), u16::MAX);
    }

    #[test]
    fn elite_primary_swaps_on_promote_and_fires() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: 200,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 9,
                    side: SIDE_ENEMY,
                    x: 4,
                    y: 1,
                    hp: default_hp(KIND_INFANTRY),
                    kind: KIND_INFANTRY,
                },
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        assert!(b.configure(1, gun(30, 5, 8)));
        let mut bind = UnitAbilityBind {
            cost: 100,
            trainable: true,
            ..UnitAbilityBind::default()
        };
        bind.set_elite_weapons(
            WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 6 * 256,
                damage: 55,
                rof: 6,
                verses: [1000; 11],
            },
            None,
            Ballistics::default(),
            Ballistics::default(),
        );
        assert!(b.configure_abilities(1, bind));
        assert_eq!(
            b.agents[b.index_of(1).unwrap()].spec.as_ref().unwrap().damage,
            30,
            "rook primary until elite"
        );
        assert!(b.abilities_promote(1, 2));
        assert_eq!(b.veteran_level(1), Some(VeteranLevel::Elite));
        assert_eq!(
            b.agents[b.index_of(1).unwrap()].spec.as_ref().unwrap().damage,
            55,
            "ElitePrimary applied on promote"
        );
        let before = b.units[b.index_of(9).unwrap()].hp;
        b.attack(&[1], 9);
        let mut hit = false;
        for _ in 0..48 {
            b.tick();
            if b.shots().iter().any(|s| s.from == 1) {
                hit = true;
                break;
            }
        }
        assert!(hit, "elite pack must be live for combat");
        let after = b.units[b.index_of(9).unwrap()].hp;
        assert!(before - after >= 50, "elite damage must land; delta={}", before - after);
    }

    #[test]
    fn dont_score_and_berserk_friendly_from_bind() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: 200,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 2,
                    side: SIDE_PLAYER,
                    x: 2,
                    y: 1,
                    hp: 200,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 3,
                    side: SIDE_ENEMY,
                    x: 4,
                    y: 1,
                    hp: 200,
                    kind: KIND_TANK,
                },
            ],
            open_map(6, 4),
        );
        assert!(b.configure(1, gun(20, 5, 8)));
        assert!(b.configure(2, gun(20, 5, 8)));
        assert!(b.configure(3, gun(20, 5, 8)));
        assert!(b.configure_abilities(
            1,
            UnitAbilityBind {
                cost: 100,
                trainable: true,
                ..UnitAbilityBind::default()
            },
        ));
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                cost: 80,
                trainable: true,
                dont_score: true,
                berserk_friendly: true,
                ..UnitAbilityBind::default()
            },
        ));
        assert!(b.configure_abilities(
            3,
            UnitAbilityBind {
                cost: 90,
                trainable: true,
                ..UnitAbilityBind::default()
            },
        ));
        assert!(!b.abilities_award_kill(1, 2), "DontScore blocks XP");
        let ai = b.index_of(1).unwrap();
        assert_eq!(b.abilities.rows[ai].veteran.xp, 0);
        // The return value indicates a promotion. This kill banks 90 XP
        // toward the 301 XP threshold without advancing rank.
        assert!(!b.abilities_award_kill(1, 3));
        assert_eq!(b.abilities.rows[ai].veteran.xp, 90);
        assert!(!b.abilities_award_kill(1, 3));
        assert_eq!(b.abilities.rows[ai].veteran.xp, 90);
        // BerserkFriendly target: combat_may_target rejects when attacker is berserk.
        let ti = b.index_of(2).unwrap();
        // Without berserk, AttackFriendlies=false → friendly blocked.
        assert!(!b.combat_may_target(ai, ti));
    }

    #[test]
    fn gunner_and_rider_configure_then_fire() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: default_hp(KIND_INFANTRY),
                    kind: KIND_INFANTRY,
                },
                Unit {
                    id: 3,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 2,
                    hp: 300,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 9,
                    side: SIDE_ENEMY,
                    x: 5,
                    y: 2,
                    hp: default_hp(KIND_INFANTRY),
                    kind: KIND_INFANTRY,
                },
            ],
            open_map(8, 4),
        );
        b.set_campaign(true);
        let mode0 = (
            WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 5 * 256,
                damage: 10,
                rof: 8,
                verses: [1000; 11],
            },
            WeaponSpec {
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                verses: [1000; 11],
            },
            Ballistics::default(),
            Ballistics::default(),
        );
        let mode1 = (
            WeaponSpec {
                targets: TARGETS_ALL,
                range_256: 4 * 256,
                damage: 25,
                rof: 6,
                verses: [1000; 11],
            },
            mode0.1,
            Ballistics::default(),
            Ballistics::default(),
        );
        assert!(b.configure(3, gun(10, 5, 8)));
        assert!(b.configure(1, gun(15, 4, 5)));
        assert!(b.configure_abilities(3, UnitAbilityBind::default()));
        assert!(b.configure_abilities(1, UnitAbilityBind::default()));
        assert!(b.configure_gunner(3, &[mode0, mode1]));
        assert!(b.configure_open_topped(3, true));
        assert!(b.configure_rider(1, 1, -1, true, true));
        assert!(b.configure_lift(3, 1, 1, 1));
        assert!(b.board(&[(1, 1)], 3, 1, 1));
        assert_eq!(
            b.agents[b.index_of(3).unwrap()].spec.as_ref().unwrap().damage,
            25,
            "passenger IFVMode=1"
        );
        let before = b.units[b.index_of(9).unwrap()].hp;
        b.attack(&[3], 9);
        let mut hit = false;
        for _ in 0..48 {
            b.tick();
            if b.shots().iter().any(|s| s.from == 3) {
                hit = true;
                break;
            }
        }
        assert!(hit);
        let after = b.units[b.index_of(9).unwrap()].hp;
        assert!(before - after >= 20, "gunner mode fire; delta={}", before - after);
    }
}
