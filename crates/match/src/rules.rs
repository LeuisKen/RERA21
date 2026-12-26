//! Compact techno rules index over pre-parsed INI sections.

mod abilities;
pub(crate) mod ai_plan;
mod build_rate;
mod construction;
mod factory_lane;
mod general;
mod land;
mod missiles;
mod power_access;
mod resource_economy;
mod teams;
mod weapons;
mod wing;

pub use abilities::{AbilityProfile, CostBonus, Country, CountrySide, ProduceCash, veteran_bit};
pub use build_rate::BuildRate;
pub use construction::Construction;
pub(crate) use factory_lane::FactoryLane;
pub use factory_lane::has_factory_bib;
pub use general::{
    AudioVisualGlobals, CombatGlobals, CrewGlobals, EngineerGlobals, General, HoverGlobals,
    LightningGlobals, MineralGlobals, MutationGlobals, ParadropEntry, ParadropGlobals,
    PrereqCategory, PrismGlobals, RadarGlobals, RadiationGlobals, RepairGlobals, SlaveMinerGlobals,
    ThreatGlobals, VeteranGlobals,
};
pub(crate) use land::LAND_SECTIONS;
pub use land::buildable_terrain;
pub(crate) use resource_economy::ResourceFlags;
pub(crate) use teams::SkirmishTeam;
pub use weapons::{WarheadProfile, WeaponFlags, WeaponIndex, crew_occupy_weapon_name};
pub use wing::{effective_flight_level, is_pad_aircraft};

pub(crate) use weapons::{parse_ballistics, resolve_weapon};

use std::collections::{BTreeMap, BTreeSet};

use rera21_sim::battle::{
    Ballistics, BarracksDoor, CrateRules, InfantryDeploy, LocomotorKind, NavalProfile, Overload,
    PowerupKind, PowerupWeight, Quarters, RadiationRules, Special, WallMaterial, WeaponSpec,
};

/// Ordered INI sections: section name → `(key, value)` entries.
pub type Sections = BTreeMap<String, Vec<(String, String)>>;

/// Body sequence lengths in simulation frames for a single infantry type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct InfantryDeployTiming {
    pub deploy: u16,
    pub undeploy: u16,
    pub fire: u16,
}

const MAX_TECHNOS: usize = u16::MAX as usize;
pub(super) const MAX_NAME: usize = 256;
const MAX_VALUE: usize = 4_096;
const MAX_BURST_DELAYS: usize = 7;
const DEFAULT_CONDITION_RED: u8 = 25;
const DEFAULT_OCCUPY_RANGE_CELLS: i32 = 5;
const VERSE_SLOTS: usize = 11;

const DEFAULT_OVERLOAD_COUNT: [u16; 4] = [3, 6, 10, 50];
const DEFAULT_OVERLOAD_DAMAGE: [u16; 4] = [0, 50, 100, 500];
const DEFAULT_OVERLOAD_FRAMES: [u16; 4] = [30, 60, 60, 60];
const DEFAULT_QUEUE_CAPACITY: usize = 30;
const MIN_FOUNDATION: i32 = 1;
/// Number of empty cells permitted between foundations when Adjacent is omitted.
pub const DEFAULT_ADJACENT: i32 = 3;
const DEFAULT_ORE_VALUE: u32 = 25;
const DEFAULT_GEM_VALUE: u32 = 50;
/// General.HarvesterTooFarDistance default (rules.ini); beyond this, return waits in queue.
const DEFAULT_HARVESTER_TOO_FAR: u32 = 5;
const MAX_MINER_STORAGE: u32 = 65_535;
/// Hard / medium / easy.
const DEFAULT_HARVESTERS_PER_REFINERY: [u32; 3] = [2, 2, 1];
/// Hard / medium / easy.
const DEFAULT_AI_SLAVE_MINER_NUMBER: [u32; 3] = [4, 3, 2];
/// TODO(compat): temporary three-faction MCV ids when General.BaseUnit is empty.
const DEFAULT_BASE_UNIT_IDS: &[&str] = &["AMCV", "SMCV", "PCV"];

/// One numbered TaskForce demand, resolved against this ruleset's Techno table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkirmishMember {
    pub(crate) slot: u32,
    pub(crate) count: u32,
    pub(crate) type_id: String,
    /// Unresolved types stay in the demand list so a team cannot silently shrink.
    pub(crate) index: Option<u16>,
}

/// Map structures may have no ownership or entry interaction. Their
/// selection flag controls the UI, independently of receiving damage.
pub fn civilian_structure(rules: &crate::mission::Sections, name: &str) -> bool {
    let Some(entries) = rules.get(name).or_else(|| {
        rules
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }) else {
        return false;
    };
    let field = |key: &str| {
        entries
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map_or("", |(_, v)| v.trim())
    };
    let yes = |key| parse_bool(field(key), false);
    (yes("Insignificant")
        || yes("Nominal")
        || parse_i32_floor(field("TechLevel")).is_some_and(|n| n < 0))
        && parse_i32_floor(field("Strength")).is_some_and(|hp| hp > 0)
        && !yes("Wall")
        && !yes("Immune")
        && !yes("InvisibleInGame")
}

/// A crate drawn on the map as an overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CrateOverlay {
    /// The crate floats on water.
    pub water: bool,
    /// Bonus of this crate image in a single player mission.
    pub solo: Option<PowerupKind>,
}

/// What the rules say about the types in `[OverlayTypes]`.
#[derive(Default)]
struct OverlayTypes {
    /// One entry for each map overlay slot. Overlays that are not walls have strength 0.
    walls: Vec<WallMaterial>,
    /// Wall building index → overlay slot.
    wall_links: BTreeMap<u16, u16>,
    /// Overlay slot → crate.
    crates: BTreeMap<u16, CrateOverlay>,
}

/// Indexed techno types from Infantry / Vehicle / Aircraft / Building lists.
#[derive(Debug)]
pub struct Rules {
    pub(crate) powered_dim_256: u16,
    /// Lowercased id → techno.
    by_id: BTreeMap<String, Techno>,
    /// CombatDamage Overload*= tables (Mastermind).
    pub overload: Overload,
    /// Infantry/vehicle queue slots: General.MaximumQueuedObjects + 1 (default 30).
    pub queue_capacity: usize,
    /// Non-flying VehicleTypes miners with valid Storage (lowercased id).
    miners: BTreeMap<String, MinerDefinition>,
    /// Zero-based map overlay slots. Non-wall overlays carry no blocking HP.
    pub(crate) overlay_walls: Vec<WallMaterial>,
    pub(crate) crate_overlays: BTreeMap<u16, CrateOverlay>,
    pub(crate) crate_unit: Option<u16>,
    pub(crate) crate_candidates: Vec<(u16, bool)>,
    /// Wall building index → ToOverlay slot, resolved once at load.
    wall_links: BTreeMap<u16, u16>,
    /// Riparius.Value credits per ore unit (default 25).
    pub ore_value: u32,
    /// Cruentus.Value credits per gem unit (default 50).
    pub gem_value: u32,
    /// General.HarvesterTooFarDistance: farther than this → queue beside pad, not reserve.
    pub harvester_too_far: u32,
    /// General.BaseUnit comma list; empty → three-faction MCV fallback.
    pub base_units: Vec<String>,
    /// General.HarvestersPerRefinery shared value or hard/medium/easy list (default [2,2,1]).
    pub harvesters_per_refinery: [u32; 3],
    /// General.AISlaveMinerNumber hard/medium/easy (default [4,3,2]).
    pub ai_slave_miner_number: [u32; 3],
    /// Authored triggers and resolved primary teams in AITriggerTypes row order.
    pub(crate) skirmish_teams: Vec<SkirmishTeam>,
    /// An explicit empty AITriggerTypes section disables default teams.
    pub(crate) has_skirmish_teams: bool,
    pub(crate) ai_plan: Option<ai_plan::PlanRules>,
    /// General.BuildupTime minutes → floor(minutes × 900) blocking ticks (default 0).
    pub buildup_ticks: u32,
    /// Production charge cadence when General.BuildSpeed > 0; else None (legacy entry).
    pub build_rate: Option<BuildRate>,
    /// General.PrerequisiteProcAlternate comma vehicle names; empty → no PROC vehicle substitute.
    pub proc_alternate: Vec<String>,
    /// Normalized keys in stable Techno.index order (BTreeMap iteration).
    index_keys: Vec<String>,
    /// Ground weapons-factory exit knobs keyed by Techno.index.
    factory_lanes: BTreeMap<u16, FactoryLane>,
    pub(crate) roof_levels: BTreeMap<u16, u8>,
    refinery_aprons: BTreeSet<u16>,
    barracks: BTreeMap<u16, BarracksDoor>,
    /// Techno.index values with ConsideredAircraft=yes.
    considered_aircraft_ids: BTreeSet<u16>,
    /// Building Techno.index values with BaseNormal=no (default yes).
    non_base_normal: BTreeSet<u16>,
    /// Building Techno.index values with EligibileForAllyBuilding=yes (default no).
    /// INI key keeps the historic misspelling; sparse yes-set because default is no.
    ally_anchors: BTreeSet<u16>,
    /// ResourceDestination / ResourceGatherer keyed by Techno.index.
    resource_flags: BTreeMap<u16, ResourceFlags>,
    /// General.HarvesterUnit ordered names (standard miner candidates).
    pub(crate) harvester_units: Vec<String>,
    /// AI.BuildRefinery ordered names (plannable ore pad candidates).
    pub(crate) build_refinery: Vec<String>,
    /// Miner `Dock=` allow-lists keyed by miner `Techno.index`.
    /// Absent = unrestricted. Present (even empty) = restricted to listed building indices.
    dock_allows: BTreeMap<u16, Vec<u16>>,
    /// Building `Techno.index` → FreeUnit target `Techno.index` (Vehicle, else Infantry).
    free_units: BTreeMap<u16, u16>,
    /// `Techno.index` → Soylent credits (0 / absent → use Cost as purchase value).
    soylents: BTreeMap<u16, u32>,
    /// AircraftTypes entries — excluded from FreeUnit Vehicle resolution.
    aircraft_ids: BTreeSet<u16>,
    /// Once-parsed `[General]` / `[CombatDamage]` globals.
    pub general: General,
    pub(crate) land_speeds: rera21_sim::map::terrain::LandSpeeds,
    /// Pre-indexed warhead / weapon-flag tables.
    pub weapons: WeaponIndex,
    pub(crate) death_payloads: BTreeMap<(u16, u8), [Option<rera21_sim::battle::CrashPayload>; 2]>,
    /// Explosion of an attached charge. `None` without an `IvanWarhead` section.
    pub(crate) charge_payload: Option<rera21_sim::battle::CrashPayload>,
    /// Per-techno ability overlays keyed by `Techno.index`.
    abilities: BTreeMap<u16, AbilityProfile>,
    /// Lowercased country id → binding.
    countries: BTreeMap<String, Country>,
    /// Countries list order (lowercased keys).
    country_order: Vec<String>,
    /// Production house / stolen-tech / BuildLimit gates keyed by `Techno.index`.
    prod_gates: BTreeMap<u16, ProdGate>,
    /// Lowercased MissileSpawn id → (pause, tilt, raise) from General family.
    missile_stage: BTreeMap<String, (u16, u16, u16)>,
    /// `[Radiation]` → sim field radiation knobs (milliscale factors).
    pub radiation: RadiationRules,
    /// `Techno.index` → area-fire radiation deploy profile (Deployer + AreaFire + RadLevel).
    rad_deploys: BTreeMap<u16, RadDeploySpec>,
    /// `[CrateRules]` → sim crate generator knobs.
    pub crates: CrateRules,
    /// `[Powerups]` weighted rows (unsupported kinds retained for inspection).
    powerups: Vec<PowerupWeight>,
    pickup_art: Vec<Option<String>>,
    /// `[MultiplayerDialogSettings]` lobby defaults.
    pub mp: MpDialog,
    pub(crate) power_access: power_access::PowerAccess,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            powered_dim_256: 128,
            by_id: BTreeMap::new(),
            overload: Overload::default(),
            queue_capacity: DEFAULT_QUEUE_CAPACITY,
            miners: BTreeMap::new(),
            overlay_walls: Vec::new(),
            crate_overlays: BTreeMap::new(),
            crate_unit: None,
            crate_candidates: Vec::new(),
            wall_links: BTreeMap::new(),
            ore_value: DEFAULT_ORE_VALUE,
            gem_value: DEFAULT_GEM_VALUE,
            harvester_too_far: DEFAULT_HARVESTER_TOO_FAR,
            base_units: default_base_units(),
            harvesters_per_refinery: DEFAULT_HARVESTERS_PER_REFINERY,
            ai_slave_miner_number: DEFAULT_AI_SLAVE_MINER_NUMBER,
            skirmish_teams: Vec::new(),
            has_skirmish_teams: false,
            ai_plan: None,
            buildup_ticks: 0,
            build_rate: None,
            proc_alternate: Vec::new(),
            index_keys: Vec::new(),
            factory_lanes: BTreeMap::new(),
            roof_levels: BTreeMap::new(),
            refinery_aprons: BTreeSet::new(),
            barracks: BTreeMap::new(),
            considered_aircraft_ids: BTreeSet::new(),
            non_base_normal: BTreeSet::new(),
            ally_anchors: BTreeSet::new(),
            resource_flags: BTreeMap::new(),
            harvester_units: Vec::new(),
            build_refinery: Vec::new(),
            dock_allows: BTreeMap::new(),
            free_units: BTreeMap::new(),
            soylents: BTreeMap::new(),
            aircraft_ids: BTreeSet::new(),
            general: General::default(),
            land_speeds: Default::default(),
            weapons: WeaponIndex::default(),
            death_payloads: BTreeMap::new(),
            charge_payload: None,
            abilities: BTreeMap::new(),
            countries: BTreeMap::new(),
            country_order: Vec::new(),
            prod_gates: BTreeMap::new(),
            missile_stage: BTreeMap::new(),
            radiation: RadiationRules::default(),
            rad_deploys: BTreeMap::new(),
            crates: CrateRules::default(),
            powerups: Vec::new(),
            pickup_art: Vec::new(),
            mp: MpDialog::default(),
            power_access: Default::default(),
        }
    }
}

/// Lobby / skirmish defaults from `[MultiplayerDialogSettings]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MpDialog {
    pub min_money: u32,
    pub money: u32,
    pub max_money: u32,
    pub money_increment: u32,
    pub min_unit_count: u32,
    pub unit_count: u32,
    pub max_unit_count: u32,
    pub crates: bool,
    pub game_speed: u8,
    pub mcv_redeploys: bool,
    pub short_game: bool,
    pub super_weapons: bool,
    /// Global tech-level ceiling for multiplayer production / starting force.
    pub tech_level: i8,
    pub allies_allowed: bool,
    pub ally_change_allowed: bool,
    pub must_ally: bool,
    pub bridge_destruction: bool,
    pub multi_engineer: bool,
    pub tiberium_grows: bool,
}

impl MpDialog {
    /// Read lobby defaults without constructing the full technology catalog.
    pub fn from_sections(sections: &Sections) -> Self {
        parse_mp_dialog(&SectionIndex::build(sections))
    }
}

impl Default for MpDialog {
    fn default() -> Self {
        Self {
            min_money: 5_000,
            money: 10_000,
            max_money: 10_000,
            money_increment: 100,
            min_unit_count: 0,
            unit_count: 0,
            max_unit_count: 10,
            crates: false,
            game_speed: 0,
            mcv_redeploys: true,
            short_game: true,
            super_weapons: true,
            tech_level: 10,
            allies_allowed: false,
            ally_change_allowed: true,
            must_ally: false,
            bridge_destruction: true,
            multi_engineer: false,
            tiberium_grows: true,
        }
    }
}

/// Stolen-tech side bits (matches baseline `SideType` used by RequiresStolen*).
pub const STOLEN_ALLIED: u8 = 1 << 0;
pub const STOLEN_SOVIET: u8 = 1 << 1;
pub const STOLEN_THIRD: u8 = 1 << 2;

/// Per-type production admission overlay (house lists, stolen tech, BuildLimit).
#[derive(Clone, Debug, Default)]
pub struct ProdGate {
    pub required_houses: Vec<String>,
    pub forbidden_houses: Vec<String>,
    /// Bitmask of [`STOLEN_ALLIED`] / [`STOLEN_SOVIET`] / [`STOLEN_THIRD`].
    pub requires_stolen: u8,
    /// Missing BuildLimit → [`i32::MAX`] (unlimited). Explicit `0` → never for humans.
    pub build_limit: i32,
}

impl Rules {
    /// Build an index from INI-like sections. Malformed or oversized input is skipped or clamped.
    pub fn new(sections: &Sections) -> Self {
        Self::for_session(sections, false, false)
    }

    pub(crate) fn for_session(sections: &Sections, campaign: bool, base_game: bool) -> Self {
        let lookup = SectionIndex::build(sections);
        let mut mp = parse_mp_dialog(&lookup);
        mp.super_weapons |= campaign;
        let general = General::new(&lookup);
        let weapons = WeaponIndex::build(&lookup);
        let mut by_id = BTreeMap::new();

        // kind: 0 infantry, 1 vehicle/aircraft, 2 building
        ingest_types(&lookup, "InfantryTypes", 0, false, &mut by_id);
        ingest_types(&lookup, "VehicleTypes", 1, false, &mut by_id);
        ingest_types(&lookup, "AircraftTypes", 1, true, &mut by_id);
        ingest_types(&lookup, "BuildingTypes", 2, false, &mut by_id);

        let mut index_keys = Vec::with_capacity(by_id.len());
        for (i, (key, techno)) in by_id.iter_mut().enumerate() {
            let idx = i.min(usize::from(u16::MAX)) as u16;
            techno.index = idx;
            techno.quarters.building_reports = base_game && techno.quarters.capacity != 0;
            if techno.quarters.building_reports
                && let Some(primary) = techno.primary.as_ref()
            {
                let (spec, _, gun, _) = weapons::gunner_mode_tuple(primary, None);
                techno.quarters.weapon = Some(spec);
                techno.quarters.ballistics = gun;
            }
            index_keys.push(key.clone());
        }
        for host in by_id.values_mut() {
            missiles::bind_aircraft_type(&lookup, &index_keys, host);
        }
        let factory_tables = factory_lane::build_tables(&lookup, &by_id);
        let ally_anchors = collect_ally_anchors(&lookup, &by_id);
        let resource_tables = resource_economy::build_tables(&lookup, &by_id);
        let ability_tables = abilities::build_tables(&lookup, &by_id);
        let mut death_payloads = BTreeMap::new();
        for unit in by_id.values() {
            let ability = ability_tables.by_index.get(&unit.index);
            let armed = unit.kind == 1 && unit.naval.crashable
                || ability.is_some_and(|p| {
                    p.explodes || (p.elite | p.veteran) & abilities::veteran_bit::EXPLODES != 0
                });
            let modes = ability
                .filter(|p| p.gunner)
                .map_or(0, |p| p.gunner_modes.len());
            for mode in 0..modes.max(1) {
                let numbered = (modes > 0).then_some(mode + 1);
                let key = |elite| match (numbered, elite) {
                    (Some(i), true) => format!("EliteWeapon{i}"),
                    (Some(i), false) => format!("Weapon{i}"),
                    (None, true) => String::from("ElitePrimary"),
                    (None, false) => String::from("Primary"),
                };
                let current = [false, true].map(|elite| lookup.value(&unit.id, &key(elite)));
                if !armed
                    && !current
                        .iter()
                        .flatten()
                        .any(|name| weapons.flags(name).is_some_and(|flags| flags.suicide))
                {
                    continue;
                }
                let payload = weapons::death_payloads(&lookup, &weapons, unit, current);
                death_payloads.insert((unit.index, mode as u8), payload);
            }
        }
        let charge_payload = weapons::charge_payload(&lookup, &weapons, &general.combat);
        let dock_allows = parse_dock_allows(&lookup, &by_id);
        let aircraft_ids = collect_aircraft_ids(&lookup, &by_id);
        let (free_units, soylents) = parse_free_units_and_soylents(&lookup, &by_id, &aircraft_ids);
        let prod_gates = parse_prod_gates(&lookup, &by_id);
        let missile_stage = parse_missile_stage_table(&lookup, &by_id);
        // Prefer General.HarvesterUnit when present; resource table already parsed the same key.
        let harvester_units = if general.harvester_units.is_empty() {
            resource_tables.harvester_units
        } else {
            general.harvester_units.clone()
        };
        let (powerups, pickup_art) = parse_powerups(&lookup);
        let radiation = general.radiation.to_rules();
        let rad_deploys = collect_rad_deploys(&lookup, &by_id);
        let vehicle = |id: &str| {
            map_get_normalized(&by_id, id.trim())
                .filter(|t| t.kind == 1)
                .map(|t| t.index)
        };
        let crate_unit = lookup
            .value("CrateRules", "UnitCrateType")
            .and_then(vehicle);
        let mut seen = BTreeSet::new();
        let crate_candidates = lookup
            .get("VehicleTypes")
            .unwrap_or_default()
            .iter()
            .filter_map(|(_, name)| {
                let index = vehicle(name)?;
                if !seen.insert(index) || !is_explicit_yes(lookup.value(name.trim(), "CrateGoodie"))
                {
                    return None;
                }
                let base = general.base_units.iter().any(|id| eq_key(id, name.trim()));
                Some((index, base))
            })
            .collect();
        let overlays = parse_overlays(&lookup, &by_id);
        Self {
            skirmish_teams: teams::load(&lookup, &by_id),
            has_skirmish_teams: lookup.get("AITriggerTypes").is_some(),
            ai_plan: ai_plan::PlanRules::read(&lookup, &by_id),
            power_access: power_access::PowerAccess::read(
                &lookup,
                &by_id,
                mp.super_weapons,
                base_game,
            ),
            by_id,
            powered_dim_256: (lookup
                .value("AudioVisual", "DeactivateDimPowered")
                .and_then(parse_number)
                .unwrap_or(0.5)
                .clamp(0.0, 1.0)
                * 256.0)
                .round() as u16,
            overload: parse_overload(&lookup),
            queue_capacity: general.queue_capacity,
            miners: parse_miner_profiles(&lookup, general.chrono_harv_too_far),
            overlay_walls: overlays.walls,
            crate_overlays: overlays.crates,
            crate_unit,
            crate_candidates,
            wall_links: overlays.wall_links,
            ore_value: parse_ore_gem_value(
                lookup.value("Riparius", "Value").unwrap_or(""),
                DEFAULT_ORE_VALUE,
            ),
            gem_value: parse_ore_gem_value(
                lookup.value("Cruentus", "Value").unwrap_or(""),
                DEFAULT_GEM_VALUE,
            ),
            harvester_too_far: general.harvester_too_far,
            base_units: general.base_units.clone(),
            harvesters_per_refinery: general.harvesters_per_refinery,
            ai_slave_miner_number: general.ai_slave_miner_number,
            buildup_ticks: general.buildup_ticks,
            build_rate: BuildRate::new(&lookup),
            proc_alternate: general.proc_alternate.clone(),
            index_keys,
            factory_lanes: factory_tables.lanes,
            roof_levels: factory_tables.roof_levels,
            refinery_aprons: factory_tables.refinery_aprons,
            barracks: factory_tables.barracks,
            considered_aircraft_ids: factory_tables.considered_aircraft,
            non_base_normal: factory_tables.non_base_normal,
            ally_anchors,
            resource_flags: resource_tables.flags,
            harvester_units,
            build_refinery: resource_tables.build_refinery,
            dock_allows,
            free_units,
            soylents,
            aircraft_ids,
            general,
            land_speeds: land::read(&lookup),
            charge_payload,
            weapons,
            death_payloads,
            abilities: ability_tables.by_index,
            countries: ability_tables.countries,
            country_order: ability_tables.country_order,
            prod_gates,
            missile_stage,
            radiation,
            rad_deploys,
            crates: parse_crate_rules(&lookup),
            powerups,
            pickup_art,
            mp,
        }
    }

    pub(crate) fn wall_material(&self, techno: &Techno) -> Option<WallMaterial> {
        if !techno.wall {
            return None;
        }
        let slot = self.wall_links.get(&techno.index)?;
        let mut wall = *self.overlay_walls.get(usize::from(*slot))?;
        wall.range = (techno.guard_range_256 / 256).min(i32::from(u16::MAX)) as u16;
        Some(wall)
    }

    /// Case-insensitive techno lookup by type id.
    pub fn get(&self, id: &str) -> Option<&Techno> {
        map_get_normalized(&self.by_id, id)
    }

    /// Resolve body timing against the final catalog before spawning any units.
    pub fn bind_infantry_deploy_timing(
        &mut self,
        timings: &BTreeMap<String, InfantryDeployTiming>,
    ) {
        for (id, timing) in timings {
            if let Some(deploy) = map_get_normalized_mut(&mut self.by_id, id)
                .and_then(|techno| techno.infantry_deploy.as_mut())
            {
                deploy.deploy_frames = timing.deploy;
                deploy.pack_frames = timing.undeploy;
                deploy.fire_frames = timing.fire;
            }
        }
    }

    /// Techno at stable `Techno.index` (Rules build order by lowercased id).
    pub fn get_by_index(&self, index: u16) -> Option<&Techno> {
        self.by_id.get(self.key_by_index(index)?)
    }

    pub(crate) fn key_by_index(&self, index: u16) -> Option<&str> {
        self.index_keys.get(usize::from(index)).map(String::as_str)
    }

    /// Session TechLevel write for an existing indexed techno (action 106).
    /// Unknown ids are ignored and never invented. Returns true only when the
    /// stored level actually changes.
    pub fn set_object_tech_level(&mut self, id: &str, level: i32) -> bool {
        let Some(techno) = map_get_normalized_mut(&mut self.by_id, id) else {
            return false;
        };
        if techno.tech_level == level {
            return false;
        }
        techno.tech_level = level;
        true
    }

    /// True when `type_id` matches General.PrerequisiteProcAlternate (vehicle substitute for PROC).
    pub fn is_proc_alternate(&self, type_id: &str) -> bool {
        self.proc_alternate.iter().any(|name| eq_key(name, type_id))
    }

    /// Case-insensitive miner profile for a non-flying harvest vehicle with valid Storage.
    pub fn miner_profile(&self, id: &str) -> Option<MinerProfile> {
        self.miner_definition(id)
            .map(|definition| definition.profile)
    }

    pub(crate) fn miner_definition(&self, id: &str) -> Option<MinerDefinition> {
        map_get_normalized(&self.miners, id).copied()
    }

    /// Stable iteration over indexed technos (sorted by lowercased id).
    pub fn iter(&self) -> impl Iterator<Item = &Techno> {
        self.by_id.values()
    }

    pub(crate) fn refinery_apron(&self, index: u16) -> bool {
        self.refinery_aprons.contains(&index)
    }

    /// Exits tried before the general search. Empty for an untagged producer.
    pub(crate) fn barracks_door(&self, index: u16) -> BarracksDoor {
        self.barracks.get(&index).copied().unwrap_or_default()
    }

    /// Ground weapons-factory exit lane for `Techno.index`, if any.
    pub(crate) fn factory_lane(&self, index: u16) -> Option<FactoryLane> {
        self.factory_lanes.get(&index).copied()
    }

    pub(crate) fn aircraft_type(&self, index: u16) -> bool {
        self.aircraft_ids.contains(&index)
    }

    /// True when the techno at `index` has ConsideredAircraft=yes.
    pub(crate) fn considered_aircraft(&self, index: u16) -> bool {
        self.considered_aircraft_ids.contains(&index)
    }

    /// Whether a building at `Techno.index` may anchor placement (`BaseNormal`, default yes).
    /// Non-buildings and unknown indices never anchor.
    pub fn base_normal(&self, index: u16) -> bool {
        let Some(techno) = self.get_by_index(index) else {
            return false;
        };
        if techno.kind != 2 {
            return false;
        }
        !self.non_base_normal.contains(&index)
    }

    /// Whether a building may be an ally placement anchor (`EligibileForAllyBuilding`, default no).
    /// An independent source of reach when shared building and diplomacy permit it.
    /// Non-buildings and unknown indices are never eligible.
    pub fn allows_ally_placement(&self, index: u16) -> bool {
        let Some(techno) = self.get_by_index(index) else {
            return false;
        };
        if techno.kind != 2 {
            return false;
        }
        self.ally_anchors.contains(&index)
    }

    /// ResourceDestination / ResourceGatherer flags for `Techno.index`.
    pub(crate) fn resource_flags(&self, index: u16) -> ResourceFlags {
        self.resource_flags.get(&index).copied().unwrap_or_default()
    }

    /// First General.HarvesterUnit vehicle owned by `faction`, if any.
    pub(crate) fn standard_miner_for(&self, faction: u8) -> Option<&Techno> {
        resource_economy::standard_miner_for(
            &self.by_id,
            &self.harvester_units,
            faction,
            Some(&self.countries),
        )
    }

    /// First AI.BuildRefinery building owned by `faction`, if any.
    pub(crate) fn buildable_refinery_for(&self, faction: u8) -> Option<&Techno> {
        resource_economy::buildable_refinery_for(
            &self.by_id,
            &self.build_refinery,
            faction,
            Some(&self.countries),
        )
    }

    /// Country-aware Owner match for combatant `faction` (0/1/2).
    pub(crate) fn faction_owns(&self, faction: u8, techno: &Techno) -> bool {
        faction_owns_with_countries(faction, techno, Some(&self.countries))
    }

    /// Production house / stolen / BuildLimit gate for `Techno.index`.
    pub fn prod_gate(&self, index: u16) -> Option<&ProdGate> {
        self.prod_gates.get(&index)
    }

    /// Match options and RequiredHouses / ForbiddenHouses for an optional country id.
    /// Missing country → only ForbiddenHouses can refuse (RequiredHouses skipped).
    pub fn available_to_country(&self, techno: &Techno, country_id: Option<&str>) -> bool {
        if techno.kind == 2 && !self.power_access.buildable(techno.index) {
            return false;
        }
        let Some(gate) = self.prod_gates.get(&techno.index) else {
            return true;
        };
        available_to_country_gate(gate, country_id)
    }

    /// Stolen-tech prerequisite mask check (`stolen` uses [`STOLEN_*`] bits).
    pub fn meets_stolen_tech(&self, techno: &Techno, stolen: u8) -> bool {
        let need = self
            .prod_gates
            .get(&techno.index)
            .map(|g| g.requires_stolen)
            .unwrap_or(0);
        need & !stolen == 0
    }

    /// BuildLimit for `techno` (`i32::MAX` = unlimited when unset).
    pub fn build_limit_of(&self, techno: &Techno) -> i32 {
        self.prod_gates
            .get(&techno.index)
            .map(|g| g.build_limit)
            .unwrap_or(i32::MAX)
    }

    /// Pause / tilt / raise frames for a MissileSpawn type name (General family).
    /// Cruise (`CMisl`) maps tilt frames into `raise` (baseline raise task). Missing → `None`.
    pub fn missile_staging_for(&self, spawn_id: &str) -> Option<(u16, u16, u16)> {
        let key = normalize_key(spawn_id);
        self.missile_stage.get(&key).copied()
    }

    /// Miner `Dock=` allow-list as building [`Techno::index`] values.
    ///
    /// `None` = unrestricted (missing or empty Dock). `Some` = restricted to those
    /// indices; an empty slice means a non-empty Dock whose names were all unknown.
    pub fn dock_allow_list(&self, miner_type_id: &str) -> Option<&[u16]> {
        let techno = self.get(miner_type_id)?;
        self.dock_allows.get(&techno.index).map(Vec::as_slice)
    }

    /// FreeUnit target for a building type: Vehicle first, else Infantry.
    /// Missing / empty / aircraft / building / unknown → `None` (no grant, no refund).
    pub fn free_unit_of(&self, building_type_id: &str) -> Option<&Techno> {
        let building = self.get(building_type_id)?;
        let &target = self.free_units.get(&building.index)?;
        let techno = self.get_by_index(target)?;
        if self.aircraft_ids.contains(&techno.index) {
            return None;
        }
        Some(techno)
    }

    /// Soylent when set and non-zero; otherwise the techno Cost (purchase value).
    pub fn soylent_or_cost(&self, techno: &Techno) -> u32 {
        self.soylent(techno).unwrap_or(techno.cost)
    }

    /// An explicit nonzero return value, including one equal to the cost.
    pub(crate) fn soylent(&self, techno: &Techno) -> Option<u32> {
        self.soylents.get(&techno.index).copied()
    }

    /// Ability / facility overlay for `Techno.index`, when any sim-facing field is set.
    pub fn abilities(&self, index: u16) -> Option<&AbilityProfile> {
        self.abilities.get(&index)
    }

    /// Case-insensitive country lookup by id.
    pub fn country(&self, id: &str) -> Option<&Country> {
        map_get_normalized(&self.countries, id)
    }

    /// Stable iteration over indexed countries (Countries list order).
    pub fn countries(&self) -> impl Iterator<Item = &Country> {
        self.country_order
            .iter()
            .filter_map(|key| self.countries.get(key))
    }

    /// Case-insensitive warhead profile from the pre-built weapon index.
    pub fn warhead(&self, name: &str) -> Option<&WarheadProfile> {
        self.weapons.warhead(name)
    }

    /// Case-insensitive weapon flags from the pre-built weapon index.
    pub fn weapon_flags(&self, name: &str) -> Option<&WeaponFlags> {
        self.weapons.flags(name)
    }

    /// Action 42 / WeaponTypes ordinal → `(damage, warhead)`.
    /// Missing ordinal or warhead → `None` (baseline skips the detonation).
    pub fn weapon_by_ordinal(&self, ordinal: i32) -> Option<(i32, &WarheadProfile)> {
        self.weapons.by_ordinal(ordinal)
    }

    /// MakeInfantry mutation delay ticks (General.MutationDuration or stand-in).
    pub fn mutation_duration(&self) -> u32 {
        self.general.mutation.duration_ticks
    }

    /// Preferred mutant infantry type id (`AnimToInfantry[0]` / `BRUTE`).
    pub fn mutation_infantry(&self) -> &str {
        self.general.mutation.brute.as_str()
    }

    /// ICBM crate type / anim name from `[Powerups]` (e.g. `CHEMISLE`).
    pub fn icbm_type(&self) -> &str {
        self.pickup_animation(PowerupKind::Icbm).unwrap_or_default()
    }

    pub(crate) fn pickup_animation(&self, kind: PowerupKind) -> Option<&str> {
        self.pickup_art.get(kind as usize)?.as_deref()
    }

    /// AudioVisual AllyReveal — seed for intel-share party links.
    pub fn intel_share(&self) -> bool {
        self.general.audio_visual.ally_reveal
    }

    /// Weighted `[Powerups]` rows for the field crate generator.
    pub fn powerups(&self) -> &[PowerupWeight] {
        &self.powerups
    }

    /// Mineral growth pulse interval (Riparius.Growth / GrowthRate / 300).
    pub fn mineral_growth_interval(&self) -> u32 {
        self.general.mineral.pulse_ticks.max(1)
    }

    /// Ambient change rate / step milliscale for field lighting.
    pub fn ambient_change(&self) -> (u16, u16) {
        (
            self.general.audio_visual.ambient_change_rate_1000,
            self.general.audio_visual.ambient_change_step_1000,
        )
    }

    /// Area-fire radiation deploy profile for a techno (`None` when not a rad deployer).
    pub fn rad_deploy(&self, techno: &Techno) -> Option<RadDeploySpec> {
        self.rad_deploys.get(&techno.index).copied()
    }

    /// Area-fire radiation deploy profile by type id (`None` when missing / not a deployer).
    pub fn rad_deploy_of(&self, type_id: &str) -> Option<RadDeploySpec> {
        let techno = self.get(type_id)?;
        self.rad_deploy(techno)
    }

    #[cfg(test)]
    fn rad_hit_slots_of(&self, type_id: &str) -> [Option<RadHitSpec>; 2] {
        let Some(unit) = self.get(type_id) else {
            return [None, None];
        };
        [
            unit.primary.as_ref().and_then(|w| w.radiation),
            unit.secondary.as_ref().and_then(|w| w.radiation),
        ]
    }

    /// AllowedToStartInMultiplayer for a techno (missing ability row → true).
    pub fn allowed_to_start(&self, techno: &Techno) -> bool {
        self.abilities
            .get(&techno.index)
            .map(|a| a.allowed_to_start)
            .unwrap_or(true)
    }

    /// Effective flight level: per-type override else General.FlightLevel.
    pub fn flight_level_of(&self, techno: &Techno) -> u16 {
        let per = self
            .abilities
            .get(&techno.index)
            .map(|a| a.flight_level)
            .unwrap_or(0);
        effective_flight_level(per, self.general.flight_level)
    }

    /// True when the type is listed in General.PadAircraft.
    pub fn is_pad_aircraft(&self, type_id: &str) -> bool {
        is_pad_aircraft(&self.general.pad_aircraft, type_id)
    }

    /// Crew occupy-fire weapon name for garrison swap (`elite` = Elite rank).
    pub fn crew_occupy_weapon(&self, techno: &Techno, elite: bool) -> Option<String> {
        let ab = self.abilities.get(&techno.index)?;
        crew_occupy_weapon_name(
            &ab.occupy_weapon,
            &ab.elite_occupy_weapon,
            &ab.primary_weapon,
            &ab.elite_primary,
            elite,
        )
    }
}

/// Per-type harvester capacity / chrono recall knobs (parsed once from rules).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinerProfile {
    pub storage: u32,
    pub teleporter: bool,
    pub max_recall: u32,
}

/// Animation rates belong to the chassis and are independent of cargo pacing.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MinerDefinition {
    pub profile: MinerProfile,
    pub walk_rate: u32,
    pub idle_rate: u32,
}

/// One techno type after field extraction and weapon/warhead resolution.
#[derive(Debug, Clone)]
pub struct Techno {
    pub id: String,
    /// Construction control from the active theater's body sheet, if bound.
    pub construction: Option<Construction>,
    /// Unit delays following the inline entries shared by both weapons.
    pub burst_tail: Box<[u8]>,
    /// Stable index within one `Rules` instance (lowercased id order); set in `Rules::new`.
    pub index: u16,
    pub kind: u8,
    pub strength: i32,
    pub speed: u16,
    pub sight: u16,
    pub cost: u32,
    pub power: i32,
    pub image: String,
    pub owner: Vec<String>,
    pub prerequisites: Vec<String>,
    pub armor: String,
    pub primary: Option<Weapon>,
    pub secondary: Option<Weapon>,
    pub harvester: bool,
    pub refinery: bool,
    pub factory: String,
    /// 0 land, 1 water, 2 fly, 3 amphibious.
    pub mobility: u8,
    pub tech_level: i32,
    pub build_cat: String,
    pub deploys_into: String,
    /// Clockwise octant the deploying vehicle must face before conversion.
    pub deploy_facing: u8,
    pub undeploys_into: String,
    /// Transport capacity (Passengers). Default 0; stored as a byte.
    pub passengers: u8,
    /// Passenger footprint (Size). Default 1; positive byte.
    pub size: u8,
    /// Max passenger Size accepted (SizeLimit). Default 1; positive byte.
    pub size_limit: u8,
    /// Open-topped cargo fire (OpenTopped). Default false.
    pub open_topped: bool,
    /// DeployFire weapon swap for infantry and landing deployers.
    pub brace: bool,
    pub infantry_deploy: Option<InfantryDeploy>,
    /// Mind-control / engineer / capture flags for battle specials.
    pub special: Special,
    /// Gattling spin profile when IsGattling parses to a valid 2..=8 stage ladder.
    pub spin: Option<SpinRules>,
    /// Shelter / occupier profile from CanBeOccupied / Occupier / CombatDamage.
    pub quarters: Quarters,
    /// Land / naval weapon-routing flags for sim `configure_naval`.
    pub naval: NavalProfile,
    pub body_rates: Option<rera21_sim::battle::BodyRates>,
    /// Carrier wing deck when a Spawner launches Spawned (non-missile) aircraft.
    pub wing: Option<WingRules>,
    /// Motion scale from Locomotor: Ship/Vehicle/Chrono=65, other known=100, missing/unknown=0.
    pub movement_scale: u8,
    /// Handles sharing a scale still have different facing and terrain rules.
    pub locomotor: Option<LocomotorKind>,
    pub speed_class: Option<rera21_sim::map::terrain::SpeedClass>,
    pub jumpjet: Option<rera21_sim::battle::JumpjetProfile>,
    /// Movement controls for a temporary lift on an otherwise grounded machine.
    pub lift_motion: [u32; 7],
    /// Per-tick acceleration in thousandths, absent for constant-speed vehicles.
    pub drive_acceleration: Option<u16>,
    /// Hidden objects do not consume a marquee. Some visible objects do,
    /// even though they cannot join the selection.
    pub marquee: Option<bool>,
    /// Explicit group-selection policy; a weapon alone does not enroll a unit.
    pub selectable_combatant: bool,
    /// What automatic target searches read from the type.
    pub search: rera21_sim::battle::SearchTraits,
    pub threat_posed: Option<i32>,
    /// Player sell refused when true (Unsellable=yes).
    pub unsellable: bool,
    /// C4=yes infantry: floor(CombatDamage.C4Delay minutes × 900) ticks; else None.
    pub c4_delay: Option<u32>,
    /// Revisit a close infantry attack more frequently on approach.
    pub close_range: bool,
    /// Buildings only: CanC4 (default yes) unless Wall / InvisibleInGame / Immune.
    pub can_c4: bool,
    /// Auto-acquire radius in 1/256 cells. Zero uses the weapon profile.
    pub guard_range_256: i32,
    /// Extra weapon reach against an airborne target, in 1/256 cells.
    pub air_range_bonus_256: i32,
    /// True when CanPassiveAquire/Acquire is explicitly no — skip automatic new targets.
    pub no_passive: bool,
    /// Building footprint from rules `Foundation=WxH`. Units ignore.
    pub foundation: Option<(i32, i32)>,
    /// Water-bound structure: explicit `WaterBound` wins; else building && `Naval=yes`.
    pub water_bound: bool,
    /// Maximum clear gap in cells. Zero requires contact, negative disables placement.
    pub adjacent: i32,
    /// Insignificant=yes (stored for later win/loss; combat formulas unchanged).
    pub insignificant: bool,
    /// TickTank=yes.
    pub tick_tank: bool,
    /// Returnable explicit value, else General.ReturnStructures (default false).
    pub returnable: bool,
    /// Requires an engineer to take control. Sight is configured independently.
    pub needs_engineer: bool,
    /// Wall=yes.
    pub wall: bool,
    /// CanBeOccupied=yes (default false).
    pub can_be_occupied: bool,
    /// ConstructionYard=yes (default false).
    pub construction_yard: bool,
    /// Turret=yes building or non-aircraft vehicle: `Some(step32)` with step32 = round(ROT×45) in 1/32°.
    /// `Some(0)` means instant turn; `None` means no turret bind.
    pub turret: Option<u16>,
    /// Subscribe to mount motion only if an effect was authored.
    pub turret_rotate_sound: bool,
    pub pips_draw_for_all: bool,
    /// Hull turn for infantry / non-aircraft vehicles: `Some(round(ROT×45))` in 1/32°.
    /// Missing / zero ROT → `Some(0)` (snap). Buildings and AircraftTypes → `None`.
    pub body_turn: Option<u16>,
}

/// Once-parsed area-fire radiation deploy weapon (no type-name hardcoding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadDeploySpec {
    /// Weapon `RadLevel` epicenter strength.
    pub level: u16,
    /// Outer edge of the last irradiated cell in 1/256 cells.
    pub radius_256: u16,
    /// Weapon `FireOnce` — single pulse then idle while still deployed.
    pub fire_once: bool,
    /// Techno `UndeployDelay` ticks; `0` = stay until toggle / leave.
    pub undeploy_delay: u16,
}

/// Weapon impact radiation at the detonation cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadHitSpec {
    /// Weapon `RadLevel` epicenter strength.
    pub level: u16,
    /// Outer edge of the last irradiated cell in 1/256 cells.
    pub radius_256: u16,
}

/// Carrier hangar: which gun slots spawn craft, and reload / regen timers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WingRules {
    /// Designators call in an off-map team. Ordinary hangars keep this empty.
    pub strike: Option<StrikeTeam>,
    /// Bit0 = primary, bit1 = secondary (after weapon_pair promotion).
    pub slots: u8,
    pub aircraft: String,
    /// NoSpawnAlt selects the empty hull while no craft are on board.
    pub alternate: bool,
    /// Host hangar berths from SpawnsNumber.
    pub count: u16,
    /// Bombs per craft from Ammo (default 1).
    pub ammo: u16,
    pub reload: u16,
    pub regen: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrikeTeam {
    pub elite_count: u16,
    pub elite_aircraft: String,
    pub elite_recharge: u16,
}

/// Gattling stage ladder: threshold plus ground/air weapon pair per stage.
#[derive(Debug, Clone)]
pub struct SpinRules {
    pub stages: Vec<(u32, Weapon, Weapon)>,
    pub elite: Vec<(u32, Weapon, Weapon)>,
    pub up: u16,
    pub down: u16,
}

/// Resolved weapon with warhead verses as integer millipercent (1000 = 100%).
/// `targets`: 0 none, 1 ground(+water), 2 air, 3 both — from Projectile AA/AG.
#[derive(Debug, Clone)]
pub struct Weapon {
    pub radiation: Option<RadHitSpec>,
    /// Maximum radial scatter at nominal range, in 1/256 cells.
    pub flak_scatter_256: u32,
    pub damage: i32,
    pub range_256: i32,
    pub rof: u16,
    pub warhead: String,
    pub verses: Vec<i32>,
    pub targets: u8,
    pub ballistics: Ballistics,
    /// Projectile ROT nonzero (not ballistics style) — missile-style aim gate.
    pub guided: bool,
    /// Weapon OmniFire — skip facing gate when firing.
    pub omni: bool,
}

pub(super) struct SectionIndex<'a> {
    /// lowercased section name → entries
    map: BTreeMap<String, &'a [(String, String)]>,
    /// One-based local ids in the same order as the presentation rows.
    impact_ids: BTreeMap<String, u32>,
    /// Combat payloads also include warheads with no impact artwork.
    payload_ids: BTreeMap<String, u32>,
    muzzle_ids: BTreeMap<String, u32>,
    occupant_ids: BTreeMap<String, u32>,
    /// One-based optical weapon ids, stable across normal/elite slot binding.
    laser_ids: BTreeMap<String, u32>,
}

impl<'a> SectionIndex<'a> {
    fn build(sections: &'a Sections) -> Self {
        let mut map = BTreeMap::new();
        for (name, entries) in sections {
            if name.len() > MAX_NAME {
                continue;
            }
            map.insert(normalize_key(name), entries.as_slice());
        }
        let impact_ids = map
            .iter()
            .filter(|(_, entries)| {
                entries.iter().any(|(key, _)| {
                    eq_key(key, "AnimList")
                        || eq_key(key, "Bright")
                        || eq_key(key, "MaxDebris")
                        || eq_key(key, "MinDebris")
                })
            })
            .enumerate()
            .map(|(i, (name, _))| (name.clone(), (i + 1) as u32))
            .collect();
        let laser_ids = map
            .iter()
            .filter(|(_, entries)| {
                entries
                    .iter()
                    .rev()
                    .find(|(k, _)| eq_key(k, "IsLaser") || eq_key(k, "DiskLaser"))
                    .is_some_and(|(_, raw)| parse_bool(raw, false))
            })
            .enumerate()
            .map(|(i, (name, _))| (name.clone(), (i + 1) as u32))
            .collect();
        let muzzle_ids: BTreeMap<_, _> = map
            .iter()
            .filter(|(_, entries)| {
                entries
                    .iter()
                    .rev()
                    .find(|(k, _)| eq_key(k, "Anim"))
                    .is_some_and(|(_, value)| !value.trim().is_empty())
            })
            .enumerate()
            .map(|(i, (name, _))| (name.clone(), (i + 1) as u32))
            .collect();
        let occupant_ids = map
            .iter()
            .filter(|(_, entries)| {
                entries
                    .iter()
                    .rev()
                    .find(|(k, _)| eq_key(k, "OccupantAnim"))
                    .is_some_and(|(_, value)| !value.trim().is_empty())
            })
            .enumerate()
            .map(|(i, (name, _))| (name.clone(), (muzzle_ids.len() + i + 1) as u32))
            .collect();
        let mut payload_ids = BTreeMap::new();
        for entries in map.values() {
            for (key, value) in *entries {
                if eq_key(key, "Warhead")
                    && !value.trim().is_empty()
                    && !eq_key(value.trim(), "none")
                {
                    payload_ids.insert(normalize_key(value), 0);
                }
            }
        }
        for (i, id) in payload_ids.values_mut().enumerate() {
            *id = i as u32 + 1;
        }
        Self {
            map,
            impact_ids,
            payload_ids,
            laser_ids,
            muzzle_ids,
            occupant_ids,
        }
    }

    pub(super) fn get(&self, name: &str) -> Option<&'a [(String, String)]> {
        map_get_normalized(&self.map, name).copied()
    }

    pub(super) fn value(&self, section: &str, key: &str) -> Option<&'a str> {
        let entries = self.get(section)?;
        // Last matching key wins.
        entries
            .iter()
            .rev()
            .find(|(k, _)| eq_key(k, key))
            .map(|(_, v)| v.as_str())
    }

    /// Single numbered weapons also occur on vehicles without an IFV or
    /// staged-weapon controller. Named slots retain priority when present.
    fn primary_name(&self, section: &str, elite: bool) -> &'a str {
        let slot = if elite { "ElitePrimary" } else { "Primary" };
        if let Some(raw) = self.value(section, slot) {
            return raw.trim();
        }
        if self
            .value(section, "WeaponCount")
            .and_then(parse_u16_clamped)
            != Some(1)
            || parse_bool(self.value(section, "Gunner").unwrap_or(""), false)
            || parse_bool(self.value(section, "IsGattling").unwrap_or(""), false)
        {
            return "";
        }
        self.value(section, if elite { "EliteWeapon1" } else { "Weapon1" })
            .unwrap_or("")
            .trim()
    }
}

fn ingest_types(
    lookup: &SectionIndex<'_>,
    list_name: &str,
    kind: u8,
    from_aircraft: bool,
    out: &mut BTreeMap<String, Techno>,
) {
    let Some(list) = lookup.get(list_name) else {
        return;
    };
    let mut seen = BTreeMap::<String, ()>::new();
    for (_idx, type_name) in list {
        if out.len() >= MAX_TECHNOS {
            break;
        }
        let trimmed = type_name.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_NAME {
            continue;
        }
        let id = clamp_name(trimmed);
        if id.is_empty() {
            continue;
        }
        let key = normalize_key(&id);
        if seen.insert(key.clone(), ()).is_some() {
            continue;
        }
        let techno = parse_techno(lookup, id, kind, from_aircraft);
        out.insert(key, techno);
    }
}

/// Body timing belongs to an action, not to the weapon name. A secondary
/// weapon without a dedicated strip uses the corresponding primary action.
fn bind_infantry_action(
    lookup: &SectionIndex<'_>,
    section: &str,
    secondary: bool,
    weapon: &mut Weapon,
) {
    let release = |main, alternate, frames| {
        let own_strip = secondary
            && lookup
                .value(section, frames)
                .and_then(parse_u16_clamped)
                .is_some_and(|n| n > 0);
        lookup
            .value(section, if own_strip { alternate } else { main })
            .and_then(|raw| raw.trim().parse::<i16>().ok())
            .unwrap_or(0)
    };
    weapon.ballistics.infantry_discharge = [
        release("FireUp", "SecondaryFire", "SecondaryFireFrames"),
        release("FireProne", "SecondaryProne", "SecondaryProneFrames"),
    ];
    weapon.ballistics.contact_fire_up = lookup
        .value(section, "FireUp")
        .and_then(parse_u16_clamped)
        .unwrap_or(0);
}

fn parse_techno(lookup: &SectionIndex<'_>, id: String, kind: u8, from_aircraft: bool) -> Techno {
    let section = id.as_str();
    let strength = parse_i32_floor(lookup.value(section, "Strength").unwrap_or("")).unwrap_or(0);
    let speed = parse_u16_clamped(lookup.value(section, "Speed").unwrap_or("")).unwrap_or(0);
    let needs_engineer = parse_bool(lookup.value(section, "NeedsEngineer").unwrap_or(""), false);
    let sight_raw = parse_number(lookup.value(section, "Sight").unwrap_or(""))
        .map(|n| n.trunc() as i64)
        .unwrap_or(1);
    let sight = sight_raw.clamp(0, i64::from(u16::MAX)) as u16;
    let cost = parse_u32_clamped(lookup.value(section, "Cost").unwrap_or("")).unwrap_or(0);
    let power = parse_i32_floor(lookup.value(section, "Power").unwrap_or("")).unwrap_or(0);
    let image_raw = lookup.value(section, "Image").unwrap_or("").trim();
    let image = if image_raw.is_empty() {
        id.clone()
    } else {
        clamp_name(image_raw)
    };
    let owner = parse_list(lookup.value(section, "Owner").unwrap_or(""));
    let prerequisites = parse_list(lookup.value(section, "Prerequisite").unwrap_or(""));
    let armor = clamp_name(lookup.value(section, "Armor").unwrap_or("").trim());
    let burst_delays = parse_burst_delays(lookup, section);
    let mut primary = resolve_weapon(
        lookup,
        lookup.primary_name(section, false),
        &burst_delays,
        Some(section),
    );
    let mut secondary = resolve_weapon(
        lookup,
        lookup.value(section, "Secondary").unwrap_or(""),
        &burst_delays,
        Some(section),
    );
    // The area-fire pulse owns exactly the deploy slot. A regular weapon
    // may have the same radius and strength without being a deploy weapon.
    if parse_rad_deploy(lookup, section, kind).is_some() {
        let index = deploy_fire_weapon(lookup, section);
        if let Some(w) = (if index == 0 {
            &mut primary
        } else {
            &mut secondary
        })
        .as_mut()
        {
            w.radiation = None;
        }
    }
    let mut spin = parse_spin(lookup, section, &burst_delays);
    if let Some((_, first, second)) = spin.as_ref().and_then(|r| r.stages.first()) {
        primary = Some(first.clone());
        secondary = Some(second.clone());
    }
    for (slot, weapon) in [&mut primary, &mut secondary].into_iter().enumerate() {
        if let Some(weapon) = weapon {
            weapon.ballistics.mount = weapons::mount(lookup, section, slot != 0, kind == 2);
            if kind == rera21_sim::battle::KIND_INFANTRY {
                bind_infantry_action(lookup, section, slot != 0, weapon);
            }
        }
    }
    // A spin stage replaces both live weapon slots. Keep the building's
    // sockets and tracking requirements when the rate of fire changes.
    if let (Some(spin), Some(ground), Some(air)) = (&mut spin, &primary, &secondary) {
        for (_, first, second) in spin.stages.iter_mut().chain(&mut spin.elite) {
            first.ballistics.mount = ground.ballistics.mount;
            second.ballistics.mount = air.ballistics.mount;
        }
    }
    // Wing slots follow pre-strip weapon_pair occupancy (carriers are not Spawned).
    let wing = wing::parse_wing(lookup, section, primary.is_some(), secondary.is_some());
    // Spawned=yes non-missile craft: Primary only (no collision Secondary).
    if wing::strip_spawned_secondary(lookup, section) {
        secondary = None;
    }
    let harvester = parse_bool(lookup.value(section, "Harvester").unwrap_or(""), false)
        || parse_bool(
            lookup.value(section, "ResourceGatherer").unwrap_or(""),
            false,
        );
    let refinery = parse_bool(lookup.value(section, "Refinery").unwrap_or(""), false);
    let factory = clamp_name(lookup.value(section, "Factory").unwrap_or("").trim());
    let mobility = parse_mobility(lookup, section, from_aircraft);
    let speed_class = lookup
        .value(section, "SpeedType")
        .and_then(land::speed_class);
    let tech_level = parse_i32_floor(lookup.value(section, "TechLevel").unwrap_or("")).unwrap_or(0);
    let build_cat = clamp_name(lookup.value(section, "BuildCat").unwrap_or("").trim());
    let deploy_facing = lookup
        .value(section, "DeployFacing")
        .and_then(parse_i32_floor)
        .unwrap_or(4)
        .rem_euclid(8) as u8;
    let deploys_into = clamp_name(lookup.value(section, "DeploysInto").unwrap_or("").trim());
    let undeploys_into = clamp_name(lookup.value(section, "UndeploysInto").unwrap_or("").trim());
    let passengers = parse_u8_range(
        lookup.value(section, "Passengers").unwrap_or(""),
        0,
        0,
        u8::MAX,
    );
    let size = parse_u8_range(lookup.value(section, "Size").unwrap_or(""), 1, 1, u8::MAX);
    let size_limit = parse_u8_range(
        lookup.value(section, "SizeLimit").unwrap_or(""),
        1,
        1,
        u8::MAX,
    );
    let open_topped = parse_bool(lookup.value(section, "OpenTopped").unwrap_or(""), false);
    let brace = parse_brace(
        lookup,
        section,
        kind,
        primary.is_some(),
        secondary.is_some(),
    );
    let infantry_deploy =
        (brace && kind == rera21_sim::battle::KIND_INFANTRY).then(|| InfantryDeploy {
            weapon: deploy_fire_weapon(lookup, section),
            undeploy_delay: lookup
                .value(section, "UndeployDelay")
                .and_then(parse_i32_floor)
                .unwrap_or(-1),
            immune_to_radiation: parse_bool(
                lookup.value(section, "ImmuneToRadiation").unwrap_or(""),
                false,
            ),
            deploy_frames: 0,
            pack_frames: 0,
            fire_frames: 0,
        });
    let special = parse_special(lookup, section, kind);
    let mut quarters = parse_quarters(lookup, section, kind, &burst_delays);
    if kind == 2 && !undeploys_into.is_empty() {
        quarters.undeploys_to_vehicle = lookup.get("VehicleTypes").is_some_and(|types| {
            types
                .iter()
                .any(|(_, name)| eq_key(name.trim(), &undeploys_into))
        });
    }
    let body_rates = if kind == rera21_sim::battle::KIND_TANK {
        let walk = lookup
            .value(section, "WalkRate")
            .and_then(parse_u32_clamped);
        let idle = lookup
            .value(section, "IdleRate")
            .and_then(parse_u32_clamped);
        (walk.is_some() || idle.is_some()).then(|| rera21_sim::battle::BodyRates {
            walk: walk.unwrap_or(1).max(1),
            idle: idle.unwrap_or(0),
        })
    } else {
        None
    };
    let mut naval = parse_naval(lookup, section, &primary, &secondary);
    naval.crashable = parse_bool(
        lookup.value(section, "Crashable").unwrap_or(""),
        from_aircraft,
    );
    let motor = lookup.value(section, "Locomotor").unwrap_or("").trim();
    let (movement_scale, locomotor) = parse_locomotor(motor);
    // A miner's teleport is a refinery recall. Its normal travel uses
    // vehicle tracks, steering, terrain speed and occupancy.
    let recall_drive = harvester
        && kind == 1
        && locomotor == Some(LocomotorKind::Chrono)
        && is_explicit_yes(lookup.value(section, "Teleporter"));
    let locomotor = if recall_drive {
        Some(LocomotorKind::Drive)
    } else {
        locomotor
    };
    let throttle = || {
        let rate = |key, default| {
            let factor = lookup
                .value(section, key)
                .and_then(parse_number)
                .unwrap_or(default);
            (factor.clamp(0.0, 1.0) * 1_000_000.0).round() as u32
        };
        rera21_sim::battle::ShipRules::new(
            lookup
                .value(section, "Accelerates")
                .is_none_or(|s| parse_bool(s, true)),
            rate("AccelerationFactor", 0.03),
            rate("DeaccelerationFactor", 0.002),
            lookup
                .value(section, "SlowdownDistance")
                .and_then(parse_u32_clamped)
                .unwrap_or(500),
        )
    };
    naval.wake_period = match locomotor {
        Some(LocomotorKind::Drive) if eq_key(motor, "Ship") || eq_key(motor, SHIP_CLSID) => {
            if mobility == rera21_sim::battle::MOBILITY_WATER {
                naval.ship = Some(throttle());
            }
            if naval.underwater || naval.cloaking_speed > 0 {
                0
            } else {
                8
            }
        }
        // Ground and water drives use the same per-type acceleration keys.
        // A constant-speed ground type can use the fixed track clock.
        Some(LocomotorKind::Drive)
            if kind == 1 && mobility == rera21_sim::battle::MOBILITY_LAND =>
        {
            if harvester
                || lookup
                    .value(section, "Accelerates")
                    .is_none_or(|s| parse_bool(s, true))
            {
                naval.ship = Some(throttle());
            }
            if harvester { 0 } else { 10 }
        }
        Some(LocomotorKind::Drive | LocomotorKind::Hover) => 10,
        _ => 0,
    };
    let jumpjet = (locomotor == Some(LocomotorKind::Jumpjet)
        || (locomotor.is_none()
            && parse_bool(lookup.value(section, "JumpJet").unwrap_or(""), false)))
    .then(|| jumpjet_profile(lookup, section, kind));
    let drive_acceleration = (locomotor == Some(LocomotorKind::Drive)
        && parse_bool(lookup.value(section, "Accelerates").unwrap_or(""), false))
    .then(|| {
        let factor = lookup
            .value(section, "AccelerationFactor")
            .and_then(parse_number)
            .unwrap_or(0.03);
        (factor * 1000.0).round().clamp(0.0, u16::MAX as f64) as u16
    });
    let selectable_combatant = is_explicit_yes(lookup.value(section, "IsSelectableCombatant"));
    let marquee = (!is_explicit_yes(lookup.value(section, "InvisibleInGame")))
        .then(|| parse_bool(lookup.value(section, "Selectable").unwrap_or(""), true));
    let threat_posed = lookup
        .value(section, "ThreatPosed")
        .and_then(parse_i32_floor);
    let unsellable = is_explicit_yes(lookup.value(section, "Unsellable"));
    let c4_delay = parse_c4_delay(lookup, section, kind);
    let close_range = kind == 0 && is_explicit_yes(lookup.value(section, "CloseRange"));
    let can_c4 = parse_can_c4(lookup, section, kind);
    let guard_range_256 = parse_guard_range(lookup.value(section, "GuardRange").unwrap_or(""));
    let air_range_bonus_256 = lookup
        .value(section, "AirRangeBonus")
        .and_then(parse_number)
        .filter(|&value| value != -1.0)
        .map_or(0, |value| clamp_i32((value * 256.0).trunc() as i64));
    let no_passive = parse_no_passive(lookup, section);
    let foundation = parse_foundation(lookup.value(section, "Foundation").unwrap_or(""), kind);
    let water_bound = parse_water_bound(lookup, section, kind, &naval);
    let adjacent = lookup
        .value(section, "Adjacent")
        .and_then(parse_i32_floor)
        .unwrap_or(DEFAULT_ADJACENT);
    let insignificant = parse_bool(lookup.value(section, "Insignificant").unwrap_or(""), false);
    let tick_tank = parse_bool(lookup.value(section, "TickTank").unwrap_or(""), false);
    let returnable = parse_returnable(lookup, section);
    let wall = parse_bool(lookup.value(section, "Wall").unwrap_or(""), false);
    // A folded vehicle on a single cell counts as one, not as a building.
    let folded_vehicle = !undeploys_into.is_empty() && foundation == Some((1, 1));
    let search = rera21_sim::battle::SearchTraits {
        barred: is_explicit_no(lookup.value(section, "LegalTarget"))
            || (kind == 2
                && (wall || marquee.is_none() || is_explicit_yes(lookup.value(section, "Immune")))),
        insignificant,
        harmless: kind == 2
            && !folded_vehicle
            && (threat_posed.unwrap_or(0) == 0 || (primary.is_none() && secondary.is_none())),
        sight: Some(sight),
    };
    let can_be_occupied = parse_bool(lookup.value(section, "CanBeOccupied").unwrap_or(""), false);
    let construction_yard = parse_bool(
        lookup.value(section, "ConstructionYard").unwrap_or(""),
        false,
    );
    let turret = parse_turret_step32(lookup, section, kind, from_aircraft);
    let pips_draw_for_all =
        parse_bool(lookup.value(section, "PipsDrawForAll").unwrap_or(""), false);
    let turret_rotate_sound = turret.is_some()
        && lookup
            .value(section, "TurretRotateSound")
            .is_some_and(|value| {
                !value.trim().is_empty() && !value.trim().eq_ignore_ascii_case("none")
            });
    let body_turn = if let Some(jet) = jumpjet {
        Some(jet.turn_rate.saturating_mul(45))
    } else {
        parse_body_turn_step32(lookup, section, kind, from_aircraft)
    };

    let lift_motion = if kind == rera21_sim::battle::KIND_TANK {
        let jet = jumpjet_profile(lookup, section, kind);
        let crash = lookup
            .value(section, "JumpjetCrash")
            .and_then(parse_u32_clamped)
            .or_else(|| {
                lookup
                    .value("JumpjetControls", "Crash")
                    .and_then(parse_u32_clamped)
            })
            .unwrap_or(5);
        let deviation = if parse_bool(
            lookup.value(section, "JumpjetNoWobbles").unwrap_or(""),
            false,
        ) {
            0
        } else {
            lookup
                .value(section, "JumpjetDeviation")
                .and_then(parse_u32_clamped)
                .or_else(|| {
                    lookup
                        .value("JumpjetControls", "WobbleDeviation")
                        .and_then(parse_u32_clamped)
                })
                .unwrap_or(40)
        };
        let frequency = lookup
            .value(section, "JumpjetWobbles")
            .and_then(parse_millipercent)
            .or_else(|| {
                lookup
                    .value("JumpjetControls", "WobblesPerSecond")
                    .and_then(parse_millipercent)
            })
            .unwrap_or(150)
            .max(0) as u32;
        [
            jet.height,
            jet.climb,
            u32::from(jet.speed),
            u32::from(jet.acceleration),
            crash,
            deviation,
            frequency,
        ]
    } else {
        [0; 7]
    };
    Techno {
        lift_motion,
        construction: Construction::from_section(lookup, section, kind),
        burst_tail: split_list(lookup.value(section, "BurstDelay").unwrap_or(""))
            .skip(MAX_BURST_DELAYS)
            .take(usize::from(u8::MAX) - 1 - MAX_BURST_DELAYS)
            .map(|part| parse_u8_range(part, 0, 0, u8::MAX))
            .collect(),
        id,
        index: 0,
        kind,
        strength,
        speed,
        sight,
        cost,
        power,
        image,
        owner,
        prerequisites,
        armor,
        primary,
        secondary,
        harvester,
        refinery,
        factory,
        mobility,
        tech_level,
        build_cat,
        deploys_into,
        deploy_facing,
        undeploys_into,
        passengers,
        size,
        size_limit,
        open_topped,
        brace,
        infantry_deploy,
        special,
        spin,
        quarters,
        naval,
        body_rates,
        wing,
        movement_scale,
        locomotor,
        speed_class,
        jumpjet,
        drive_acceleration,
        marquee,
        selectable_combatant,
        search,
        threat_posed,
        unsellable,
        c4_delay,
        close_range,
        can_c4,
        guard_range_256,
        air_range_bonus_256,
        no_passive,
        foundation,
        water_bound,
        adjacent,
        insignificant,
        tick_tank,
        returnable,
        needs_engineer,
        wall,
        can_be_occupied,
        construction_yard,
        turret,
        turret_rotate_sound,
        pips_draw_for_all,
        body_turn,
    }
}

/// Vehicles and buildings: Turret=yes → round(ROT×45) as 1/32° step (default ROT 0 → step 0).
fn parse_turret_step32(
    lookup: &SectionIndex<'_>,
    section: &str,
    kind: u8,
    from_aircraft: bool,
) -> Option<u16> {
    if !matches!(kind, 1 | 2) || from_aircraft {
        return None;
    }
    if !parse_bool(lookup.value(section, "Turret").unwrap_or(""), false) {
        return None;
    }
    let rot = parse_number(lookup.value(section, "ROT").unwrap_or("")).unwrap_or(0.0);
    Some(rot_to_step32(rot))
}

/// Infantry / VehicleTypes hull ROT → `Some(round(ROT×45))`; buildings / aircraft → `None`.
/// Independent of Turret=; zero / missing ROT stays `Some(0)` (snap).
fn parse_body_turn_step32(
    lookup: &SectionIndex<'_>,
    section: &str,
    kind: u8,
    from_aircraft: bool,
) -> Option<u16> {
    if from_aircraft || kind >= 2 {
        return None;
    }
    let rot = parse_number(lookup.value(section, "ROT").unwrap_or("")).unwrap_or(0.0);
    Some(rot_to_step32(rot))
}

/// Effective round of ROT×45 into 1/32° units; non-finite / negative → 0.
fn rot_to_step32(rot: f64) -> u16 {
    if !rot.is_finite() {
        return 0;
    }
    let stepped = (rot * 45.0).round();
    if !stepped.is_finite() || stepped <= 0.0 {
        0
    } else if stepped >= f64::from(u16::MAX) {
        u16::MAX
    } else {
        stepped as u16
    }
}

/// Returnable explicit yes/no wins; otherwise General.ReturnStructures (default false).
fn parse_returnable(lookup: &SectionIndex<'_>, section: &str) -> bool {
    let raw = lookup.value(section, "Returnable");
    if is_explicit_yes(raw) {
        return true;
    }
    if is_explicit_no(raw) {
        return false;
    }
    parse_bool(
        lookup.value("General", "ReturnStructures").unwrap_or(""),
        false,
    )
}

/// LandTargeting / NavalTargeting and surface flags. Missing keys → default (0 / false).
/// `promoted` is set when only secondary resolves (lone-secondary elevation).
/// Naval + Underwater → dynamic dive (baseline SubmergibleTrait); starts surfaced.
fn cloak_delay_ticks(lookup: &SectionIndex<'_>) -> u16 {
    let minutes = lookup
        .value("General", "CloakDelay")
        .and_then(parse_number)
        .unwrap_or_default();
    (minutes * 900.0).clamp(0.0, f64::from(u16::MAX)) as u16
}

fn parse_naval(
    lookup: &SectionIndex<'_>,
    section: &str,
    primary: &Option<Weapon>,
    secondary: &Option<Weapon>,
) -> NavalProfile {
    let speed_type = lookup.value(section, "SpeedType").unwrap_or("").trim();
    let underwater_type = parse_bool(lookup.value(section, "Underwater").unwrap_or(""), false);
    let naval = parse_bool(lookup.value(section, "Naval").unwrap_or(""), false);
    // Non-exhaustive: mutate Default outside sim (no struct literal).
    let mut profile = NavalProfile::default();
    profile.land = parse_u8_range(
        lookup.value(section, "LandTargeting").unwrap_or(""),
        0,
        0,
        2,
    );
    profile.sea = parse_u8_range(
        lookup.value(section, "NavalTargeting").unwrap_or(""),
        0,
        0,
        7,
    );
    profile.underwater_type = underwater_type;
    // Static submerged only when Underwater without naval dive clocks.
    profile.underwater = underwater_type && !naval;
    profile.organic = parse_bool(lookup.value(section, "Organic").unwrap_or(""), false);
    profile.unnatural = parse_bool(lookup.value(section, "Unnatural").unwrap_or(""), false);
    profile.naval = naval;
    if naval && !underwater_type && !profile.organic {
        let weight = |section: &str, key: &str, default| {
            lookup
                .value(section, key)
                .and_then(parse_number)
                .filter(|n| n.is_finite())
                .unwrap_or(default)
        };
        profile.sinks_on_water =
            weight(section, "Weight", 1.0) >= weight("General", "ShipSinkingWeight", 3.0);
    }
    profile.floats = eq_key(speed_type, "Float");
    profile.spawned = parse_bool(lookup.value(section, "Spawned").unwrap_or(""), false);
    profile.promoted = primary.is_none() && secondary.is_some();
    // Baseline: every naval Underwater vehicle gets SubmergibleTrait(cloakingSpeed, stages).
    if naval && underwater_type {
        let speed = match parse_number(lookup.value(section, "CloakingSpeed").unwrap_or("")) {
            Some(n) if n.is_finite() && n > 0.0 => {
                let v = n.trunc() as i64;
                v.clamp(1, 255) as u8
            }
            // TechnoRules default CloakingSpeed=7 when the key is absent.
            _ => 7,
        };
        let stages = match parse_number(lookup.value("General", "CloakingStages").unwrap_or("")) {
            Some(n) if n.is_finite() && n >= 0.0 => {
                let v = n.trunc() as i64;
                v.clamp(0, 255) as u8
            }
            _ => 9,
        };
        let cloak_delay = cloak_delay_ticks(lookup);
        profile.cloaking_speed = speed;
        profile.cloaking_stages = stages;
        profile.cloak_delay = cloak_delay;
        // The delay is a re-cloak lock after exposure. A new hull starts
        // fading on its first eligible step.
        profile.underwater = false;
        profile.dive_cd = 0;
    }
    profile
}

/// Building service and shelter flags, plus infantry occupier weapons.
fn parse_quarters(
    lookup: &SectionIndex<'_>,
    section: &str,
    kind: u8,
    burst_delays: &[u8; MAX_BURST_DELAYS],
) -> Quarters {
    let mut quarters = Quarters::default();

    // Buildings: CanBeOccupied + MaxNumberOccupants in 1..=255.
    if kind == 2 {
        // Engineer repair is enabled for buildings unless explicitly disabled.
        // ClickRepairable only governs the player's paid repair tool.
        quarters.repairable = parse_bool(lookup.value(section, "Repairable").unwrap_or(""), true);
        quarters.click_repairable =
            parse_bool(lookup.value(section, "ClickRepairable").unwrap_or(""), true);
        if parse_bool(
            lookup.value(section, "IsAnimDelayedFire").unwrap_or(""),
            false,
        ) {
            quarters.delayed_fire = lookup
                .value(section, "DelayedFireDelay")
                .and_then(parse_u16_clamped)
                .unwrap_or_default();
        }
        quarters.bridge_repair_hut = parse_bool(
            lookup.value(section, "BridgeRepairHut").unwrap_or(""),
            false,
        );
        let can_be_occupied =
            parse_bool(lookup.value(section, "CanBeOccupied").unwrap_or(""), false);
        if can_be_occupied {
            let max = parse_number(lookup.value(section, "MaxNumberOccupants").unwrap_or(""))
                .map(|n| n.trunc() as i64)
                .unwrap_or(0);
            if (1..=i64::from(u8::MAX)).contains(&max) {
                quarters.capacity = max as u8;
                quarters.occupy_rof_1000 = lookup
                    .value("CombatDamage", "OccupyROFMultiplier")
                    .and_then(parse_millipercent)
                    .filter(|&v| v > 0)
                    .unwrap_or(1000) as u32;
                // Missing CanOccupyFire → RA2-compatible allow fire.
                quarters.can_fire = match lookup.value(section, "CanOccupyFire") {
                    None => true,
                    Some(raw) if raw.trim().is_empty() => true,
                    Some(raw) => parse_bool(raw, true),
                };
                quarters.red_percent = parse_condition_red(lookup);
            }
        }
    }

    // Infantry only: Occupier + OccupyWeapon (else Primary) with CombatDamage multipliers.
    if kind == 0 && parse_bool(lookup.value(section, "Occupier").unwrap_or(""), false) {
        quarters.occupier = true;
        if let Some((weapon, ballistics)) =
            parse_occupy_weapon(lookup, section, burst_delays, false)
        {
            quarters.weapon = Some(weapon);
            quarters.ballistics = ballistics;
        }
    }

    quarters
}

fn parse_condition_red(lookup: &SectionIndex<'_>) -> u8 {
    let raw = lookup
        .value("AudioVisual", "ConditionRed")
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        return DEFAULT_CONDITION_RED;
    }
    let stripped = raw.strip_suffix('%').unwrap_or(raw).trim();
    match parse_number(stripped) {
        None => DEFAULT_CONDITION_RED,
        Some(n) => n.trunc().clamp(0.0, 100.0) as u8,
    }
}

fn parse_occupy_weapon(
    lookup: &SectionIndex<'_>,
    section: &str,
    burst_delays: &[u8; MAX_BURST_DELAYS],
    elite: bool,
) -> Option<(WeaponSpec, Ballistics)> {
    let field = |name| lookup.value(section, name).unwrap_or("");
    let name = crew_occupy_weapon_name(
        field("OccupyWeapon"),
        field("EliteOccupyWeapon"),
        field("Primary"),
        field("ElitePrimary"),
        elite,
    )?;
    let mut weapon = resolve_weapon(lookup, &name, burst_delays, Some(section))?;
    weapon.ballistics.muzzle_id = map_get_normalized(&lookup.occupant_ids, &name)
        .copied()
        .unwrap_or_default();

    let range_cells = parse_number(
        lookup
            .value("CombatDamage", "OccupyWeaponRange")
            .unwrap_or(""),
    )
    .map(|n| n.trunc() as i64)
    .unwrap_or(i64::from(DEFAULT_OCCUPY_RANGE_CELLS))
    .clamp(0, i64::from(i32::MAX) / 256);
    let range_256 = clamp_i32(range_cells * 256);

    let dmg_mult = parse_number(
        lookup
            .value("CombatDamage", "OccupyDamageMultiplier")
            .unwrap_or(""),
    )
    .unwrap_or(1.0);
    let damage = clamp_i32(((weapon.damage as f64) * dmg_mult).trunc() as i64);

    // Reload jitter and the live seat count precede the occupancy multiplier.
    let rof = weapon.rof;

    let mut verses = [1000; VERSE_SLOTS];
    for (i, &v) in weapon.verses.iter().take(VERSE_SLOTS).enumerate() {
        verses[i] = v;
    }

    Some((
        WeaponSpec {
            targets: weapon.targets,
            range_256,
            damage,
            rof,
            verses,
        },
        weapon.ballistics,
    ))
}

/// IsGattling ladder from WeaponCount / WeaponStages / Weapon1..16 / Stage1..8 / RateUp|Down.
/// Requires 2..=8 stages with strictly increasing thresholds and both weapons per pair.
/// Bad or incomplete configs return None so Primary/Secondary stay as ordinary weapons.
fn parse_spin(
    lookup: &SectionIndex<'_>,
    section: &str,
    burst_delays: &[u8; MAX_BURST_DELAYS],
) -> Option<SpinRules> {
    if !parse_bool(lookup.value(section, "IsGattling").unwrap_or(""), false) {
        return None;
    }
    let weapon_count = parse_number(lookup.value(section, "WeaponCount").unwrap_or(""))
        .map(|n| n.trunc() as i64)
        .unwrap_or(0)
        .clamp(0, i64::from(u8::MAX)) as usize;
    let stage_cap = parse_number(lookup.value(section, "WeaponStages").unwrap_or(""))
        .map(|n| n.trunc() as i64)
        .unwrap_or(1)
        .clamp(0, i64::from(u8::MAX)) as usize;
    let n = (weapon_count / 2).min(stage_cap);
    if n < 2 {
        return None;
    }

    let mut stages = Vec::with_capacity(n);
    let mut prev: Option<u32> = None;
    for i in 0..n {
        let stage_key = format!("Stage{}", i + 1);
        let threshold = parse_u32_clamped(lookup.value(section, &stage_key).unwrap_or(""))?;
        if let Some(p) = prev {
            if threshold <= p {
                return None;
            }
        }
        prev = Some(threshold);

        let primary_key = format!("Weapon{}", i * 2 + 1);
        let secondary_key = format!("Weapon{}", i * 2 + 2);
        let primary = resolve_weapon(
            lookup,
            lookup.value(section, &primary_key).unwrap_or(""),
            burst_delays,
            Some(section),
        )?;
        let secondary = resolve_weapon(
            lookup,
            lookup.value(section, &secondary_key).unwrap_or(""),
            burst_delays,
            Some(section),
        )?;
        stages.push((threshold, primary, secondary));
    }

    let up = parse_u16_clamped(lookup.value(section, "RateUp").unwrap_or("")).unwrap_or(0);
    let down = parse_u16_clamped(lookup.value(section, "RateDown").unwrap_or("")).unwrap_or(0);
    let mut elite = Vec::with_capacity(n);
    for (i, (limit, ground, air)) in stages.iter().enumerate() {
        let key = format!("EliteStage{}", i + 1);
        let threshold = lookup
            .value(section, &key)
            .and_then(parse_u32_clamped)
            .unwrap_or(*limit);
        let promoted = |index, original: &Weapon| {
            let name = format!("EliteWeapon{index}");
            lookup
                .value(section, &name)
                .and_then(|id| resolve_weapon(lookup, id, burst_delays, Some(section)))
                .unwrap_or_else(|| original.clone())
        };
        elite.push((
            threshold,
            promoted(2 * i + 1, ground),
            promoted(2 * i + 2, air),
        ));
    }
    Some(SpinRules {
        stages,
        elite,
        up,
        down,
    })
}

/// The four numbered unit settings override individual entries of the
/// optional extended list. The list's remaining tail is bound separately.
fn parse_burst_delays(lookup: &SectionIndex<'_>, section: &str) -> [u8; MAX_BURST_DELAYS] {
    let mut out = [0u8; MAX_BURST_DELAYS];
    let raw = lookup.value(section, "BurstDelay").unwrap_or("");
    for (i, part) in split_list(raw).take(MAX_BURST_DELAYS).enumerate() {
        out[i] = parse_u8_range(part, 0, 0, u8::MAX);
    }
    let numbered = ["BurstDelay0", "BurstDelay1", "BurstDelay2", "BurstDelay3"];
    for (gap, key) in out.iter_mut().zip(numbered) {
        if let Some(value) = lookup.value(section, key).and_then(parse_i32_floor) {
            // -1 requests a random gap. A literal zero requests the next
            // firing opportunity, which occurs on the following tick.
            *gap = if value < 0 {
                0
            } else {
                value.clamp(1, i32::from(u8::MAX)) as u8
            };
        }
    }
    out
}

fn deploy_fire_weapon(lookup: &SectionIndex<'_>, section: &str) -> u8 {
    u8::from(
        lookup
            .value(section, "DeployFireWeapon")
            .and_then(parse_i32_floor)
            != Some(0),
    )
}

/// Weapon-switching stances exclude area deployment and mind control.
fn parse_brace(
    lookup: &SectionIndex<'_>,
    section: &str,
    kind: u8,
    has_primary: bool,
    has_secondary: bool,
) -> bool {
    if !has_primary || !has_secondary {
        return false;
    }
    let flag = |key| parse_bool(lookup.value(section, key).unwrap_or(""), false);
    let infantry = kind == 0 && flag("Deployer");
    let landing = kind == 1
        && flag("DeployToLand")
        && flag("IsSimpleDeployer")
        && (flag("JumpJet")
            || parse_locomotor(lookup.value(section, "Locomotor").unwrap_or("")).1
                == Some(LocomotorKind::Jumpjet));
    if !infantry && !landing {
        return false;
    }
    if !parse_bool(lookup.value(section, "DeployFire").unwrap_or(""), false) {
        return false;
    }
    let slot = if infantry && deploy_fire_weapon(lookup, section) == 0 {
        "Primary"
    } else {
        "Secondary"
    };
    if weapon_has_area_fire(lookup, lookup.value(section, slot).unwrap_or(""))
        || (infantry
            && lookup.value(section, "DeployFireWeapon").is_none()
            && weapon_has_area_fire(lookup, lookup.value(section, "Primary").unwrap_or("")))
    {
        return false;
    }
    if weapon_has_mind_control(lookup, lookup.value(section, "Primary").unwrap_or(""))
        || weapon_has_mind_control(lookup, lookup.value(section, "Secondary").unwrap_or(""))
    {
        return false;
    }
    true
}

fn weapon_has_area_fire(lookup: &SectionIndex<'_>, raw: &str) -> bool {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return false;
    }
    let weapon = clamp_name(name);
    parse_bool(lookup.value(&weapon, "AreaFire").unwrap_or(""), false)
}

fn weapon_has_mind_control(lookup: &SectionIndex<'_>, raw: &str) -> bool {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return false;
    }
    let weapon = clamp_name(name);
    let warhead = clamp_name(lookup.value(&weapon, "Warhead").unwrap_or("").trim());
    if warhead.is_empty() {
        return false;
    }
    parse_bool(lookup.value(&warhead, "MindControl").unwrap_or(""), false)
}

/// Mind-control capacity only when Primary warhead has MindControl=yes.
fn parse_special(lookup: &SectionIndex<'_>, section: &str, kind: u8) -> Special {
    let mut special = Special {
        // Structures resist mind control unless their rules lift the immunity.
        immune: parse_bool(
            lookup.value(section, "ImmuneToPsionics").unwrap_or(""),
            kind == rera21_sim::battle::KIND_BASE,
        ),
        powered: parse_bool(lookup.value(section, "Powered").unwrap_or(""), false),
        engineer: parse_bool(lookup.value(section, "Engineer").unwrap_or(""), false),
        capturable: parse_bool(lookup.value(section, "Capturable").unwrap_or(""), false),
        ..Default::default()
    };

    let primary = lookup.value(section, "Primary").unwrap_or("").trim();
    if primary.is_empty() || eq_key(primary, "none") {
        return special;
    }
    let weapon = clamp_name(primary);
    let warhead = clamp_name(lookup.value(&weapon, "Warhead").unwrap_or("").trim());
    if warhead.is_empty() || !parse_bool(lookup.value(&warhead, "MindControl").unwrap_or(""), false)
    {
        return special;
    }
    let damage = parse_i32_floor(lookup.value(&weapon, "Damage").unwrap_or("")).unwrap_or(0);
    special.capacity = damage.clamp(1, i32::from(u8::MAX)) as u8;
    special.infinite = parse_bool(
        lookup.value(&weapon, "InfiniteMindControl").unwrap_or(""),
        false,
    );
    special
}

/// CombatDamage OverloadCount / OverloadDamage / OverloadFrames → four u16 slots.
fn parse_overload(lookup: &SectionIndex<'_>) -> Overload {
    Overload {
        count: parse_u16_quad(
            lookup.value("CombatDamage", "OverloadCount").unwrap_or(""),
            DEFAULT_OVERLOAD_COUNT,
        ),
        damage: parse_u16_quad(
            lookup.value("CombatDamage", "OverloadDamage").unwrap_or(""),
            DEFAULT_OVERLOAD_DAMAGE,
        ),
        frames: parse_u16_quad(
            lookup.value("CombatDamage", "OverloadFrames").unwrap_or(""),
            DEFAULT_OVERLOAD_FRAMES,
        ),
    }
}

/// `[CrateRules]` → sim [`CrateRules`].
fn parse_crate_rules(lookup: &SectionIndex<'_>) -> CrateRules {
    let mut c = CrateRules::default();
    c.solo_credits = lookup
        .value("CrateRules", "SoloCrateMoney")
        .and_then(parse_i32_floor)
        .unwrap_or_default()
        .max(0);
    c.maximum = parse_u16_clamped(lookup.value("CrateRules", "CrateMaximum").unwrap_or(""))
        .unwrap_or(u16::from(c.maximum))
        .min(255) as u8;
    c.minimum = parse_u16_clamped(lookup.value("CrateRules", "CrateMinimum").unwrap_or(""))
        .unwrap_or(u16::from(c.minimum))
        .min(255) as u8;
    if c.minimum > c.maximum {
        c.minimum = c.maximum;
    }
    c.radius = match parse_number(lookup.value("CrateRules", "CrateRadius").unwrap_or("")) {
        Some(n) if n.is_finite() && n >= 0.0 => {
            let v = n.trunc() as i64;
            v.clamp(0, 255) as u8
        }
        _ => c.radius,
    };
    c.regen = parse_u16_clamped(lookup.value("CrateRules", "CrateRegen").unwrap_or(""))
        .unwrap_or(u16::from(c.regen))
        .min(255) as u8;
    c.free_mcv = parse_bool(lookup.value("CrateRules", "FreeMCV").unwrap_or("yes"), true);
    c
}

/// `[Powerups]` rows and pickup animation names. Format: `shares,anim,water[,data]`.
fn parse_powerups(lookup: &SectionIndex<'_>) -> (Vec<PowerupWeight>, Vec<Option<String>>) {
    let mut out = Vec::new();
    let mut art = Vec::new();
    let Some(entries) = lookup.get("Powerups") else {
        return (out, art);
    };
    for (key, raw) in entries {
        let Some(kind) = powerup_kind_from_name(key) else {
            continue;
        };
        let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
        if parts.is_empty() {
            continue;
        }
        let shares = match parse_number(parts[0]) {
            Some(n) if n.is_finite() && n >= 0.0 => {
                let v = n.trunc() as i64;
                v.clamp(0, i64::from(u16::MAX)) as u16
            }
            _ => 0,
        };
        let anim = parts.get(1).copied().unwrap_or("");
        let water_ok = parts.get(2).map(|w| parse_bool(w, false)).unwrap_or(false);
        let data = parts
            .get(3)
            .map(|d| parse_powerup_data(kind, d))
            .unwrap_or(0);
        let name = clamp_name(anim);
        let slot = kind as usize;
        if slot >= art.len() {
            art.resize(slot + 1, None);
        }
        art[slot] = (!name.is_empty() && !eq_key(&name, "<none>")).then_some(name);
        out.push(PowerupWeight {
            kind,
            shares,
            water_ok,
            data,
        });
    }
    (out, art)
}

fn powerup_kind_from_name(name: &str) -> Option<PowerupKind> {
    if eq_key(name, "Armor") {
        Some(PowerupKind::Armor)
    } else if eq_key(name, "Firepower") {
        Some(PowerupKind::Firepower)
    } else if eq_key(name, "HealBase") {
        Some(PowerupKind::HealBase)
    } else if eq_key(name, "Money") {
        Some(PowerupKind::Money)
    } else if eq_key(name, "Reveal") {
        Some(PowerupKind::Reveal)
    } else if eq_key(name, "Speed") {
        Some(PowerupKind::Speed)
    } else if eq_key(name, "Veteran") {
        Some(PowerupKind::Veteran)
    } else if eq_key(name, "Unit") {
        Some(PowerupKind::Unit)
    } else if eq_key(name, "Invulnerability") {
        Some(PowerupKind::Invulnerability)
    } else if eq_key(name, "IonStorm") {
        Some(PowerupKind::IonStorm)
    } else if eq_key(name, "Gas") {
        Some(PowerupKind::Gas)
    } else if eq_key(name, "Tiberium") {
        Some(PowerupKind::Tiberium)
    } else if eq_key(name, "Pod") {
        Some(PowerupKind::Pod)
    } else if eq_key(name, "Cloak") {
        Some(PowerupKind::Cloak)
    } else if eq_key(name, "Darkness") {
        Some(PowerupKind::Darkness)
    } else if eq_key(name, "Explosion") {
        Some(PowerupKind::Explosion)
    } else if eq_key(name, "ICBM") {
        Some(PowerupKind::Icbm)
    } else if eq_key(name, "Napalm") {
        Some(PowerupKind::Napalm)
    } else if eq_key(name, "Squad") {
        Some(PowerupKind::Squad)
    } else {
        None
    }
}

fn parse_powerup_data(kind: PowerupKind, raw: &str) -> i32 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0;
    }
    match parse_number(trimmed) {
        Some(n) if n.is_finite() => {
            // The prize determines the unit, regardless of decimal spelling.
            if matches!(
                kind,
                PowerupKind::Armor | PowerupKind::Firepower | PowerupKind::Speed
            ) {
                let milli = (n * 1000.0).trunc() as i64;
                milli.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
            } else {
                let v = n.trunc() as i64;
                v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
            }
        }
        _ => 0,
    }
}

/// `[MultiplayerDialogSettings]` lobby defaults.
fn parse_mp_dialog(lookup: &SectionIndex<'_>) -> MpDialog {
    let mut m = MpDialog::default();
    let section = "MultiplayerDialogSettings";
    m.min_money = trunc_u32(lookup.value(section, "MinMoney").unwrap_or(""), m.min_money);
    m.money = trunc_u32(lookup.value(section, "Money").unwrap_or(""), m.money);
    m.max_money = trunc_u32(lookup.value(section, "MaxMoney").unwrap_or(""), m.max_money);
    m.money_increment = trunc_u32(
        lookup.value(section, "MoneyIncrement").unwrap_or(""),
        m.money_increment,
    );
    m.min_unit_count = trunc_u32(
        lookup.value(section, "MinUnitCount").unwrap_or(""),
        m.min_unit_count,
    );
    m.unit_count = trunc_u32(
        lookup.value(section, "UnitCount").unwrap_or(""),
        m.unit_count,
    );
    m.max_unit_count = trunc_u32(
        lookup.value(section, "MaxUnitCount").unwrap_or(""),
        m.max_unit_count,
    );
    m.crates = parse_bool(lookup.value(section, "Crates").unwrap_or(""), m.crates);
    m.game_speed = parse_u16_clamped(lookup.value(section, "GameSpeed").unwrap_or(""))
        .unwrap_or(u16::from(m.game_speed))
        .min(255) as u8;
    m.mcv_redeploys = parse_bool(lookup.value(section, "MCVRedeploys").unwrap_or("yes"), true);
    m.short_game = parse_bool(lookup.value(section, "ShortGame").unwrap_or("yes"), true);
    m.super_weapons = parse_bool(
        lookup.value(section, "SuperWeapons").unwrap_or(""),
        m.super_weapons,
    );
    m.tech_level = parse_i32_floor(lookup.value(section, "TechLevel").unwrap_or(""))
        .unwrap_or(i32::from(m.tech_level))
        .clamp(0, 10) as i8;
    m.allies_allowed = parse_bool(lookup.value(section, "AlliesAllowed").unwrap_or(""), false);
    m.ally_change_allowed = parse_bool(
        lookup.value(section, "AllyChangeAllowed").unwrap_or("yes"),
        true,
    );
    m.must_ally = parse_bool(lookup.value(section, "MustAlly").unwrap_or(""), false);
    m.bridge_destruction = parse_bool(
        lookup
            .value("SpecialFlags", "DestroyableBridges")
            .or_else(|| lookup.value(section, "BridgeDestruction"))
            .or_else(|| lookup.value("CombatDamage", "DestroyableBridges"))
            .unwrap_or("yes"),
        true,
    );
    m.multi_engineer = parse_bool(lookup.value(section, "MultiEngineer").unwrap_or(""), false);
    m.tiberium_grows = parse_bool(
        lookup.value(section, "TiberiumGrows").unwrap_or("yes"),
        true,
    );
    m
}

fn trunc_u32(raw: &str, default: u32) -> u32 {
    match parse_number(raw) {
        Some(n) if n.is_finite() && n >= 0.0 => {
            let v = n.trunc() as i64;
            v.clamp(0, i64::from(u32::MAX)) as u32
        }
        _ => default,
    }
}

/// Collect Deployer+DeployFire area-fire + RadLevel profiles (no unit-id hardcoding).
fn collect_rad_deploys(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> BTreeMap<u16, RadDeploySpec> {
    let mut out = BTreeMap::new();
    for techno in by_id.values() {
        if let Some(spec) = parse_rad_deploy(lookup, techno.id.as_str(), techno.kind) {
            out.insert(techno.index, spec);
        }
    }
    out
}

/// Infantry/vehicle Deployer+DeployFire whose deploy-fire weapon is AreaFire with RadLevel
/// and a warhead CellSpread > 0. Default deploy weapon slot is Secondary (`DeployFireWeapon`).
fn parse_rad_deploy(lookup: &SectionIndex<'_>, section: &str, kind: u8) -> Option<RadDeploySpec> {
    // Infantry and land vehicles may rad-deploy; buildings / aircraft skip.
    if kind > 1 {
        return None;
    }
    if !parse_bool(lookup.value(section, "Deployer").unwrap_or(""), false) {
        return None;
    }
    if !parse_bool(lookup.value(section, "DeployFire").unwrap_or(""), false) {
        return None;
    }
    let slot = deploy_fire_weapon(lookup, section);
    let weapon_raw = if slot == 0 {
        lookup.value(section, "Primary").unwrap_or("")
    } else {
        lookup.value(section, "Secondary").unwrap_or("")
    };
    let weapon = clamp_name(weapon_raw.trim());
    if weapon.is_empty() || eq_key(&weapon, "none") {
        return None;
    }
    if !parse_bool(lookup.value(&weapon, "AreaFire").unwrap_or(""), false) {
        return None;
    }
    let RadHitSpec { level, radius_256 } = parse_rad_hit(lookup, &weapon)?;
    let fire_once = parse_bool(lookup.value(&weapon, "FireOnce").unwrap_or(""), false);
    let undeploy_delay =
        parse_u16_clamped(lookup.value(section, "UndeployDelay").unwrap_or("")).unwrap_or(0);
    Some(RadDeploySpec {
        level,
        radius_256,
        fire_once,
        undeploy_delay,
    })
}

/// A positive weapon level creates a site, including for a single-cell warhead.
fn parse_rad_hit(lookup: &SectionIndex<'_>, weapon_raw: &str) -> Option<RadHitSpec> {
    let weapon = clamp_name(weapon_raw.trim());
    if weapon.is_empty() || eq_key(&weapon, "none") {
        return None;
    }
    let level = match parse_number(lookup.value(&weapon, "RadLevel").unwrap_or("")) {
        Some(n) if n.is_finite() && n > 0.0 => {
            let v = n.trunc() as i64;
            if v <= 0 {
                return None;
            }
            v.min(i64::from(u16::MAX)) as u16
        }
        _ => return None,
    };
    let warhead = clamp_name(lookup.value(&weapon, "Warhead").unwrap_or("").trim());
    if warhead.is_empty() {
        return None;
    }
    let spread = weapons::cell_spread_256(lookup, &warhead);
    let radius_256 = rera21_sim::combat::rad_site_radius_256(spread);
    Some(RadHitSpec { level, radius_256 })
}

/// AircraftTypes ids present in `by_id` after ingest (FreeUnit must not treat these as Vehicle).
fn collect_aircraft_ids(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> BTreeSet<u16> {
    let mut out = BTreeSet::new();
    let Some(list) = lookup.get("AircraftTypes") else {
        return out;
    };
    for (_idx, type_name) in list {
        let id = clamp_name(type_name.trim());
        if id.is_empty() {
            continue;
        }
        if let Some(techno) = map_get_normalized(by_id, &id) {
            out.insert(techno.index);
        }
    }
    out
}

/// Resolve building FreeUnit targets and per-techno Soylent once at rules load.
///
/// FreeUnit: prefer Vehicle (non-aircraft kind 1), else Infantry (kind 0). Missing /
/// empty / building / aircraft / unknown → omitted (no grant path).
fn parse_free_units_and_soylents(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
    aircraft_ids: &BTreeSet<u16>,
) -> (BTreeMap<u16, u16>, BTreeMap<u16, u32>) {
    let mut free_units = BTreeMap::new();
    let mut soylents = BTreeMap::new();
    for techno in by_id.values() {
        let section = techno.id.as_str();
        if let Some(v) = parse_u32_clamped(lookup.value(section, "Soylent").unwrap_or("")) {
            if v > 0 {
                soylents.insert(techno.index, v);
            }
        }
        if techno.kind != 2 {
            continue;
        }
        let raw = clamp_name(lookup.value(section, "FreeUnit").unwrap_or("").trim());
        if raw.is_empty() {
            continue;
        }
        let Some(target) = map_get_normalized(by_id, &raw) else {
            continue;
        };
        let ok = match target.kind {
            0 => true,
            1 => !aircraft_ids.contains(&target.index),
            _ => false,
        };
        if ok {
            free_units.insert(techno.index, target.index);
        }
    }
    (free_units, soylents)
}

/// Riparius/Cruentus `Value`: trim, strict decimal integer in 1..=65535, else `default`.
fn parse_ore_gem_value(raw: &str, default: u32) -> u32 {
    parse_strict_u32_1_to_65535(raw).unwrap_or(default)
}

/// Map IDs index the ordered, case-insensitively deduplicated type list.
/// Numeric keys in the INI are labels and can start at one or have gaps.
fn parse_overlays(lookup: &SectionIndex<'_>, by_id: &BTreeMap<String, Techno>) -> OverlayTypes {
    let Some(types) = lookup.get("OverlayTypes") else {
        return OverlayTypes::default();
    };
    let mut seen = BTreeSet::new();
    let mut walls = Vec::with_capacity(types.len());
    let mut crates = BTreeMap::new();
    let mut slots = BTreeMap::new();
    for (key, raw) in types {
        let name = raw.trim();
        if key.trim().parse::<i32>().is_err()
            || name.is_empty()
            || !seen.insert(name.to_ascii_lowercase())
        {
            continue;
        }
        let hp = if is_explicit_yes(lookup.value(name, "Wall")) {
            lookup
                .value(name, "Strength")
                .and_then(parse_u16_clamped)
                .unwrap_or(100)
                .max(1)
        } else {
            0
        };
        let Ok(overlay) = u16::try_from(walls.len()) else {
            break;
        };
        if is_explicit_yes(lookup.value(name, "Crate")) {
            let water = lookup
                .value(name, "Land")
                .is_some_and(|v| eq_key(v, "Water"));
            // Wood and silver can share an image. The later matching entry wins.
            let mut solo = None;
            for (image, key) in [
                ("CrateImg", "SilverCrate"),
                ("WoodCrateImg", "WoodCrate"),
                ("WaterCrateImg", "WaterCrate"),
            ] {
                if lookup
                    .value("CrateRules", image)
                    .is_some_and(|v| eq_key(v.trim(), name))
                {
                    solo = lookup
                        .value("CrateRules", key)
                        .and_then(powerup_kind_from_name);
                }
            }
            crates.insert(overlay, CrateOverlay { water, solo });
        }
        if hp != 0 {
            slots.insert(name.to_ascii_lowercase(), overlay);
        }
        walls.push(WallMaterial {
            overlay,
            strength: hp,
            crushable: hp != 0 && is_explicit_yes(lookup.value(name, "Crushable")),
            wood: lookup
                .value(name, "Armor")
                .is_some_and(|a| a.trim().eq_ignore_ascii_case("wood")),
            sellable: false,
            damage_levels: lookup
                .value(name, "DamageLevels")
                .and_then(parse_u16_clamped)
                .unwrap_or(0)
                .min(16) as u8,
            range: 0,
        });
    }
    let mut wall_links = BTreeMap::new();
    let mut bound = BTreeSet::new();
    for (_, building) in lookup.get("BuildingTypes").unwrap_or_default() {
        let Some(t) = map_get_normalized(by_id, building).filter(|t| t.kind == 2 && t.wall) else {
            continue;
        };
        let Some(target) = lookup.value(&t.id, "ToOverlay") else {
            continue;
        };
        if let Some(&id) = map_get_normalized(&slots, target) {
            wall_links.insert(t.index, id);
            // Sale checks the first building that declares the overlay.
            if bound.insert(id) {
                walls[usize::from(id)].sellable = !t.unsellable;
            }
        }
    }
    OverlayTypes {
        walls,
        wall_links,
        crates,
    }
}

/// VehicleTypes-only miners: Harvester=yes or id CMIN/HARV, non-flying, Storage 1..=65535.
fn parse_miner_profiles(
    lookup: &SectionIndex<'_>,
    max_recall: u32,
) -> BTreeMap<String, MinerDefinition> {
    let mut miners = BTreeMap::new();
    let Some(list) = lookup.get("VehicleTypes") else {
        return miners;
    };
    let mut seen = BTreeMap::<String, ()>::new();
    for (_idx, type_name) in list {
        let trimmed = type_name.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_NAME {
            continue;
        }
        let id = clamp_name(trimmed);
        if id.is_empty() {
            continue;
        }
        let key = normalize_key(&id);
        if seen.insert(key.clone(), ()).is_some() {
            continue;
        }
        let section = id.as_str();
        let named = eq_key(section, "CMIN") || eq_key(section, "HARV");
        let harvester = parse_bool(lookup.value(section, "Harvester").unwrap_or(""), false);
        if !harvester && !named {
            continue;
        }
        // Aircraft list is separate; still reject MovementZone=Fly vehicles.
        if parse_mobility(lookup, section, false) == 2 {
            continue;
        }
        let Some(storage) =
            parse_strict_u32_1_to_65535(lookup.value(section, "Storage").unwrap_or(""))
        else {
            continue;
        };
        let teleporter = parse_bool(lookup.value(section, "Teleporter").unwrap_or(""), false);
        miners.insert(
            key,
            MinerDefinition {
                profile: MinerProfile {
                    storage,
                    teleporter,
                    max_recall,
                },
                walk_rate: lookup
                    .value(section, "WalkRate")
                    .and_then(parse_u32_clamped)
                    .unwrap_or(1)
                    .max(1),
                idle_rate: lookup
                    .value(section, "IdleRate")
                    .and_then(parse_u32_clamped)
                    .unwrap_or(0),
            },
        );
    }
    miners
}

/// Strict decimal digits only, value in 1..=65535 (Storage / ore / gem Value).
fn parse_strict_u32_1_to_65535(raw: &str) -> Option<u32> {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_VALUE {
        return None;
    }
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v: u32 = value.parse().ok()?;
    if (1..=MAX_MINER_STORAGE).contains(&v) {
        Some(v)
    } else {
        None
    }
}

/// Comma list into four slots; missing / bad entries keep the matching default.
fn parse_u16_quad(raw: &str, defaults: [u16; 4]) -> [u16; 4] {
    let mut out = defaults;
    for (i, part) in split_list(raw).take(4).enumerate() {
        if let Some(v) = parse_u16_clamped(part) {
            out[i] = v;
        }
    }
    out
}

fn default_base_units() -> Vec<String> {
    // TODO(compat): temporary three-faction MCV ids until General.BaseUnit is always present.
    DEFAULT_BASE_UNIT_IDS
        .iter()
        .map(|id| (*id).to_string())
        .collect()
}

const SHIP_CLSID: &str = "{2BEA74E1-7CCA-11d3-BE14-00104B62A16C}";

/// Resolve the movement class and its scale together at rules import.
fn parse_locomotor(raw: &str) -> (u8, Option<LocomotorKind>) {
    use LocomotorKind::*;
    let value = raw.trim();
    // Full CLSID strings from standard locomotor assets (match rules layer only).
    const VEHICLE: &str = "{4A582741-9839-11d1-B709-00A024DDAFD1}";
    const CHRONO: &str = "{4A582747-9839-11d1-B709-00A024DDAFD1}";
    const AIRCRAFT: &str = "{4A582746-9839-11d1-B709-00A024DDAFD1}";
    const HOVER: &str = "{4A582742-9839-11d1-B709-00A024DDAFD1}";
    const INFANTRY: &str = "{4A582744-9839-11d1-B709-00A024DDAFD1}";
    const JUMPJET: &str = "{92612C46-F71F-11d1-AC9F-006008055BB5}";
    const MISSILE: &str = "{B7B49766-E576-11d3-9BD9-00104B972FE8}";
    for (name, clsid, scale, kind) in [
        ("Vehicle", VEHICLE, 65, Drive),
        ("Ship", SHIP_CLSID, 65, Drive),
        ("Chrono", CHRONO, 65, Chrono),
        ("Infantry", INFANTRY, 100, Foot),
        ("Hover", HOVER, 100, Hover),
        ("Jumpjet", JUMPJET, 100, Jumpjet),
        ("Aircraft", AIRCRAFT, 100, Winged),
        ("Missile", MISSILE, 100, Missile),
    ] {
        if eq_key(value, name) || eq_key(value, clsid) {
            return (scale, Some(kind));
        }
    }
    if eq_key(value, "Statue") {
        return (100, None);
    }
    (0, None)
}

fn jumpjet_profile(
    lookup: &SectionIndex<'_>,
    section: &str,
    kind: u8,
) -> rera21_sim::battle::JumpjetProfile {
    let read = |field, default_field, fallback| {
        lookup
            .value(section, field)
            .and_then(parse_u32_clamped)
            .or_else(|| {
                lookup
                    .value("JumpjetControls", default_field)
                    .and_then(parse_u32_clamped)
            })
            .unwrap_or(fallback)
    };
    let flag = |field| parse_bool(lookup.value(section, field).unwrap_or(""), false);
    // Only the exact per-type key overrides the flight controller. A
    // similarly spelled JumpJetTurnRate occurs in unit data but leaves
    // the controller's rate unchanged. Body and approach must agree.
    let turn_rate = lookup
        .get(section)
        .and_then(|entries| {
            entries
                .iter()
                .rev()
                .find(|(key, _)| key == "JumpjetTurnRate")
                .and_then(|(_, value)| parse_u16_clamped(value))
        })
        .or_else(|| {
            lookup
                .value("JumpjetControls", "TurnRate")
                .and_then(parse_u16_clamped)
        })
        .unwrap_or(4);
    rera21_sim::battle::JumpjetProfile {
        // Cruise requires two terrain levels of clearance. The takeoff and
        // landing steps themselves may still pass through lower heights.
        height: read("JumpjetHeight", "CruiseHeight", 500)
            .max(rera21_sim::battle::AIR_TARGET_HEIGHT),
        climb: read("JumpjetClimb", "Climb", 5).max(1),
        crash: flag("Crashable").then(|| read("JumpjetCrash", "Crash", 5)),
        speed: read("JumpjetSpeed", "Speed", 14).min(u32::from(u16::MAX)) as u16,
        turn_rate,
        // The horizontal ramp follows the shared controls. JumpJetAccel
        // is not the lepton increment of a horizontal movement step.
        acceleration: lookup
            .value("JumpjetControls", "Acceleration")
            .and_then(parse_u16_clamped)
            .filter(|&value| value != 0)
            .unwrap_or(2),
        guard_ticks: lookup
            .value("Guard", "Rate")
            .and_then(mission_rate_ticks)
            .unwrap_or(14),
        ground_fire_up: if kind == rera21_sim::battle::KIND_INFANTRY {
            lookup
                .value(section, "FireUp")
                .and_then(parse_u16_clamped)
                .unwrap_or(0)
        } else {
            0
        },
        fire_frames: lookup
            .value(section, "FireFlyFrames")
            .and_then(parse_u16_clamped)
            .unwrap_or(0),
        hover_frames: lookup
            .value(section, "HoverFrames")
            .and_then(parse_u16_clamped)
            .unwrap_or(0),
        balloon_hover: flag("BalloonHover"),
        deploy_to_land: flag("DeployToLand"),
        deploy_frames: lookup
            .value(section, "DeployFrames")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0),
        deploy_frame_ticks: lookup
            .value(section, "DeployFrameTicks")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0),
        walk_rate: lookup
            .value(section, "WalkRate")
            .and_then(parse_u32_clamped)
            .unwrap_or(1)
            .max(1),
        idle_rate: lookup
            .value(section, "IdleRate")
            .and_then(parse_u32_clamped)
            .unwrap_or(0),
        hover_attack: flag("HoverAttack"),
    }
}

/// Mobility: 0 land, 1 water, 2 fly, 3 amphibious.
/// Flight wins, followed by amphibious and hover movement. A vessel that
/// can use beaches still belongs to the water layer.
fn parse_mobility(lookup: &SectionIndex<'_>, section: &str, from_aircraft: bool) -> u8 {
    let zone = lookup.value(section, "MovementZone").unwrap_or("").trim();
    let speed_type = lookup.value(section, "SpeedType").unwrap_or("").trim();
    let naval = parse_bool(lookup.value(section, "Naval").unwrap_or(""), false);

    if from_aircraft || eq_key(zone, "Fly") {
        return 2;
    }
    if amphibious_zone(zone)
        || eq_key(speed_type, "Amphibious")
        || eq_key(speed_type, "Hover")
        || eq_key(zone, "Hover")
    {
        return 3;
    }
    if eq_key(zone, "Water")
        || eq_key(speed_type, "Float")
        || eq_key(speed_type, "FloatBeach")
        || naval
    {
        return 1;
    }
    0
}

fn amphibious_zone(zone: &str) -> bool {
    let lower = zone.to_ascii_lowercase();
    lower == "amphibious" || lower.starts_with("amphibious")
}

fn anim_stems(raw: &str) -> impl Iterator<Item = [u8; 16]> + '_ {
    split_list(raw).filter_map(safe_shp_basename).map(|name| {
        let mut out = [0u8; 16];
        out[..name.len()].copy_from_slice(name.as_bytes());
        out
    })
}

/// An occupied firing position uses a single animation name. A list of
/// directions belongs to the field weapon and cannot name a shelter flash.
pub fn occupant_anim(raw: &str) -> Option<&str> {
    safe_shp_basename(raw).filter(|name| !eq_key(name, "none") && !eq_key(name, "null"))
}

/// First safe SHP basename, zero-padded.
pub(super) fn parse_anim_list_first(raw: &str) -> [u8; 16] {
    anim_stems(raw).next().unwrap_or_default()
}

fn safe_shp_basename(raw: &str) -> Option<&str> {
    let name = raw.trim();
    let len = name.len();
    if !(1..=16).contains(&len) {
        return None;
    }
    if !name
        .bytes()
        .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    {
        return None;
    }
    Some(name)
}

pub(super) fn parse_verses(raw: &str) -> Vec<i32> {
    let mut out = Vec::new();
    for part in split_list(raw) {
        if let Some(v) = parse_millipercent(part) {
            out.push(v);
        }
    }
    out
}

pub(super) fn parse_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in split_list(raw) {
        let item = clamp_name(part);
        if !item.is_empty() {
            out.push(item);
        }
    }
    out
}

/// Resolve each techno's `Dock=` into an ordered compact building-index list.
/// Missing/empty Dock → omit (unrestricted). Non-empty with all unknown names → empty Vec (still restricted).
fn parse_dock_allows(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> BTreeMap<u16, Vec<u16>> {
    let mut out = BTreeMap::new();
    for techno in by_id.values() {
        let Some(raw) = lookup.value(techno.id.as_str(), "Dock") else {
            continue;
        };
        let names = parse_list(raw);
        if names.is_empty() {
            continue;
        }
        let mut indices = Vec::with_capacity(names.len());
        for name in names {
            let Some(target) = map_get_normalized(by_id, &name) else {
                continue;
            };
            if !indices.contains(&target.index) {
                indices.push(target.index);
            }
        }
        out.insert(techno.index, indices);
    }
    out
}

/// These General vectors use a 128-byte INI field including the terminator.
/// Decode the field *before* splitting. A partial last identifier retains its
/// random slot, including when there is no corresponding art. Per-object
/// animation lists and the underlying INI reader keep their own semantics.
pub fn general_animations<'a>(field: &str, raw: &'a str) -> impl Iterator<Item = &'a str> + Clone {
    const PAYLOAD: usize = 128 - 1;
    let mut end = raw.len();
    if end > PAYLOAD
        && [
            "MetallicDebris",
            "BridgeExplosions",
            "WeatherConClouds",
            "WeatherConBolts",
            "DamageFireTypes",
        ]
        .iter()
        .any(|name| field.eq_ignore_ascii_case(name))
    {
        end = PAYLOAD;
        while !raw.is_char_boundary(end) {
            end -= 1;
        }
    }
    split_list(&raw[..end])
}

fn split_list(raw: &str) -> impl Iterator<Item = &str> + Clone {
    let trimmed = raw.trim().trim_end_matches(',');
    trimmed.split(',').filter_map(|part| {
        let p = part.trim();
        if p.is_empty() { None } else { Some(p) }
    })
}

/// House identity and team scheduling must resolve the same country. Unknown
/// or absent values use type zero when a country catalog is available.
pub(crate) fn house_country<'a>(
    field: Option<&'a str>,
    countries: &'a [(String, String)],
) -> &'a str {
    let value = field.unwrap_or_default().trim();
    if countries.is_empty() {
        return value;
    }
    if !value.is_empty()
        && countries
            .iter()
            .any(|(_, v)| v.trim().eq_ignore_ascii_case(value))
    {
        return value;
    }
    countries[0].1.trim()
}

pub(super) fn parse_bool(raw: &str, default: bool) -> bool {
    let value = raw.trim();
    if value.is_empty() {
        return default;
    }
    let lower = value.to_ascii_lowercase();
    if matches!(lower.as_str(), "yes" | "1" | "true" | "on") {
        return true;
    }
    if matches!(lower.as_str(), "no" | "0" | "false" | "off") {
        return false;
    }
    default
}

/// Buildings with `EligibileForAllyBuilding=yes` (misspelled INI key; default no).
fn collect_ally_anchors(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> BTreeSet<u16> {
    let mut set = BTreeSet::new();
    for techno in by_id.values() {
        if techno.kind != 2 {
            continue;
        }
        if parse_bool(
            lookup
                .value(techno.id.as_str(), "EligibileForAllyBuilding")
                .unwrap_or(""),
            false,
        ) {
            set.insert(techno.index);
        }
    }
    set
}

/// True only when the value is an explicit affirmative (case-insensitive).
fn is_explicit_yes(raw: Option<&str>) -> bool {
    let Some(value) = raw else {
        return false;
    };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "yes" | "1" | "true" | "on"
    )
}

/// True only when the value is an explicit negative (case-insensitive).
fn is_explicit_no(raw: Option<&str>) -> bool {
    let Some(value) = raw else {
        return false;
    };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "no" | "0" | "false" | "off"
    )
}

/// Infantry with C4=yes → Some(floor(CombatDamage.C4Delay × 900)); missing delay → 0.
fn parse_c4_delay(lookup: &SectionIndex<'_>, section: &str, kind: u8) -> Option<u32> {
    if kind != 0 || !is_explicit_yes(lookup.value(section, "C4")) {
        return None;
    }
    let raw = lookup.value("CombatDamage", "C4Delay").unwrap_or("");
    Some(parse_nonneg_minutes_ticks_900(raw).unwrap_or(0))
}

/// An immune bridge hut routes sabotage to its span. Explicit CanC4 still wins.
fn parse_can_c4(lookup: &SectionIndex<'_>, section: &str, kind: u8) -> bool {
    if kind != 2 {
        return false;
    }
    if is_explicit_yes(lookup.value(section, "Wall"))
        || is_explicit_yes(lookup.value(section, "InvisibleInGame"))
        || (is_explicit_yes(lookup.value(section, "Immune"))
            && !is_explicit_yes(lookup.value(section, "BridgeRepairHut")))
    {
        return false;
    }
    parse_bool(lookup.value(section, "CanC4").unwrap_or(""), true)
}

/// Buildings only: `Foundation=WxH` within map dimension bounds. Units / malformed → None.
fn parse_foundation(raw: &str, kind: u8) -> Option<(i32, i32)> {
    if kind != 2 {
        return None;
    }
    parse_foundation_size(raw)
}

/// Read rectangular cell dimensions consistently for rules, art and map objects.
pub fn parse_foundation_size(raw: &str) -> Option<(i32, i32)> {
    let text = raw.trim();
    if text.len() > MAX_VALUE {
        return None;
    }
    let (left, right) = text.split_once(['x', 'X'])?;
    let w: i32 = left.trim().parse().ok()?;
    let h: i32 = right.trim().parse().ok()?;
    if !(MIN_FOUNDATION..=crate::battle::MAX_MAP_AXIS).contains(&w)
        || !(MIN_FOUNDATION..=crate::battle::MAX_MAP_AXIS).contains(&h)
    {
        return None;
    }
    Some((w, h))
}

/// Explicit `WaterBound` yes/no wins; otherwise building && naval.naval.
fn parse_water_bound(
    lookup: &SectionIndex<'_>,
    section: &str,
    kind: u8,
    naval: &NavalProfile,
) -> bool {
    let raw = lookup.value(section, "WaterBound");
    if is_explicit_yes(raw) {
        return true;
    }
    if is_explicit_no(raw) {
        return false;
    }
    kind == 2 && naval.naval
}

/// Does any cell of a rectangular provider fall in the ring just outside
/// the proposed foundation? Occupancy is a separate placement check.
///
/// An empty gap of zero allows edge and corner contact. Use wide endpoints
/// so even the largest configured reach cannot wrap around the map.
pub fn within_build_reach(
    (x, y, w, h): (i32, i32, i32, i32),
    (px, py, pw, ph): (i32, i32, i32, i32),
    adjacent: i32,
) -> bool {
    if adjacent < 0 {
        return false;
    }
    let radius = i64::from(adjacent) + 1;
    let extent = |start, len: i32| (i64::from(start), i64::from(start) + i64::from(len.max(1)));
    let (left, right) = extent(x, w);
    let (top, bottom) = extent(y, h);
    let (a, b) = extent(px, pw);
    let (c, d) = extent(py, ph);
    a < right + radius
        && b > left - radius
        && c < bottom + radius
        && d > top - radius
        && (a < left || b > right || c < top || d > bottom)
}

/// Convert once, retaining partial cells through area and weapon calculations.
fn parse_guard_range(raw: &str) -> i32 {
    parse_number(raw)
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| (n * 256.0) as i32)
}

fn parse_no_passive(lookup: &SectionIndex<'_>, section: &str) -> bool {
    let raw = lookup
        .value(section, "CanPassiveAquire")
        .or_else(|| lookup.value(section, "CanPassiveAcquire"));
    is_explicit_no(raw)
}

/// Mission rates are loaded as single-precision minutes, then widened for
/// the multiplication. For example .030 minutes falls just short of 27 ticks.
pub(super) fn mission_rate_ticks(raw: &str) -> Option<u32> {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_VALUE {
        return None;
    }
    let minutes = value.parse::<f32>().ok()?;
    (minutes.is_finite() && minutes >= 0.0).then(|| (f64::from(minutes) * 900.0) as u32)
}

/// Non-negative decimal minutes → floor(minutes × 900) ticks without f64.
/// Accepts `.03` / `0.03`; saturates on overflow; illegal / empty → None.
pub(super) fn parse_nonneg_minutes_ticks_900(raw: &str) -> Option<u32> {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_VALUE {
        return None;
    }
    if value.starts_with('-') || value.starts_with('+') {
        return None;
    }

    let (whole_str, frac_str) = match value.split_once('.') {
        Some((whole, frac)) => (whole, frac),
        None => (value, ""),
    };
    if whole_str.is_empty() && frac_str.is_empty() {
        return None;
    }
    if !whole_str.is_empty() && !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !frac_str.is_empty() && !frac_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    // u32::MAX / 900 ≈ 4_772_183; longer wholes saturate.
    const MAX_WHOLE_DIGITS: usize = 7;
    if whole_str.len() > MAX_WHOLE_DIGITS {
        return Some(u32::MAX);
    }

    let whole: u64 = if whole_str.is_empty() {
        0
    } else {
        whole_str.parse().ok()?
    };
    let whole_ticks = match whole.checked_mul(900) {
        Some(v) => v,
        None => return Some(u32::MAX),
    };

    let frac_ticks = if frac_str.is_empty() {
        0u64
    } else {
        // Excess fractional digits: keep leading precision, ignore the tail.
        let head = if frac_str.len() > 18 {
            &frac_str[..18]
        } else {
            frac_str
        };
        let frac: u64 = head.parse().ok()?;
        let scale = 10u128.pow(head.len() as u32);
        ((u128::from(frac) * 900) / scale) as u64
    };

    let total = whole_ticks.saturating_add(frac_ticks);
    if total >= u64::from(u32::MAX) {
        Some(u32::MAX)
    } else {
        Some(total as u32)
    }
}

pub(super) fn parse_number(raw: &str) -> Option<f64> {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_VALUE {
        return None;
    }
    if let Some(rest) = value.strip_suffix('%') {
        let n: f64 = rest.trim().parse().ok()?;
        if !n.is_finite() {
            return None;
        }
        Some(n / 100.0)
    } else {
        let n: f64 = value.parse().ok()?;
        if !n.is_finite() {
            return None;
        }
        Some(n)
    }
}

/// Verses / fixed ratios as integer millipercent (100% → 1000).
pub(super) fn parse_millipercent(raw: &str) -> Option<i32> {
    let value = raw.trim();
    if value.is_empty() || value.len() > MAX_VALUE {
        return None;
    }
    let milli = if let Some(rest) = value.strip_suffix('%') {
        let n: f64 = rest.trim().parse().ok()?;
        if !n.is_finite() {
            return None;
        }
        (n * 10.0).round() as i64
    } else {
        let n: f64 = value.parse().ok()?;
        if !n.is_finite() {
            return None;
        }
        (n * 1000.0).round() as i64
    };
    Some(clamp_i32(milli))
}

pub(super) fn parse_i32_floor(raw: &str) -> Option<i32> {
    let n = parse_number(raw)?;
    Some(clamp_i32(n.floor() as i64))
}

pub(super) fn parse_u16_clamped(raw: &str) -> Option<u16> {
    let n = parse_number(raw)?;
    let v = n.trunc() as i64;
    Some(v.clamp(0, i64::from(u16::MAX)) as u16)
}

fn parse_u32_clamped(raw: &str) -> Option<u32> {
    let n = parse_number(raw)?;
    let v = n.trunc() as i64;
    if v <= 0 {
        Some(0)
    } else if v >= i64::from(u32::MAX) {
        Some(u32::MAX)
    } else {
        Some(v as u32)
    }
}

/// Truncate then clamp into `[min, max]`; empty / non-finite → `default`.
fn parse_u8_range(raw: &str, default: u8, min: u8, max: u8) -> u8 {
    match parse_number(raw) {
        None => default,
        Some(n) => {
            let v = n.trunc() as i64;
            v.clamp(i64::from(min), i64::from(max)) as u8
        }
    }
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub(super) fn clamp_name(raw: &str) -> String {
    let mut s = String::new();
    for (i, ch) in raw.chars().enumerate() {
        if i >= MAX_NAME {
            break;
        }
        if ch.is_control() {
            continue;
        }
        s.push(ch);
    }
    s
}

pub(super) fn normalize_key(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// `BTreeMap` get with `normalize_key` semantics without allocating on common ASCII ids.
///
/// Trimmed ASCII names of length `<= MAX_NAME` use a borrowed or stack-lowercased key.
/// Non-ASCII and overlong inputs keep the allocating `normalize_key` slow path.
fn map_get_normalized<'a, V>(map: &'a BTreeMap<String, V>, name: &str) -> Option<&'a V> {
    let trimmed = name.trim();
    if trimmed.len() <= MAX_NAME && trimmed.is_ascii() {
        if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) {
            return map.get::<str>(trimmed);
        }
        let mut buf = [0u8; MAX_NAME];
        let len = trimmed.len();
        buf[..len].copy_from_slice(trimmed.as_bytes());
        let lower = &mut buf[..len];
        lower.make_ascii_lowercase();
        if let Ok(key) = std::str::from_utf8(lower) {
            return map.get::<str>(key);
        }
    }
    map.get::<str>(&normalize_key(name))
}

fn map_get_normalized_mut<'a, V>(
    map: &'a mut BTreeMap<String, V>,
    name: &str,
) -> Option<&'a mut V> {
    let trimmed = name.trim();
    if trimmed.len() <= MAX_NAME && trimmed.is_ascii() {
        if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) {
            return map.get_mut::<str>(trimmed);
        }
        let mut buf = [0u8; MAX_NAME];
        let len = trimmed.len();
        buf[..len].copy_from_slice(trimmed.as_bytes());
        let lower = &mut buf[..len];
        lower.make_ascii_lowercase();
        if let Ok(key) = std::str::from_utf8(lower) {
            return map.get_mut::<str>(key);
        }
    }
    map.get_mut::<str>(&normalize_key(name))
}

pub(super) fn eq_key(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Fallback house-name lists when `Countries` is empty.
/// Combatant faction: 0 Allies/GDI, 1 Soviet/Nod, 2 Yuri/Third.
pub(crate) fn faction_houses(faction: u8) -> &'static [&'static str] {
    match faction {
        1 => &[
            "Soviets",
            "Russians",
            "Confederation",
            "Africans",
            "Arabs",
            "Latin",
        ],
        2 => &["YuriCountry", "Yuri"],
        _ => &[
            "Allies",
            "Americans",
            "Alliance",
            "British",
            "French",
            "Germans",
            "Korean",
            "Greeks",
        ],
    }
}

/// Map combatant faction index → [`CountrySide`] (Civilian/Mutant never match).
pub(crate) fn faction_side(faction: u8) -> Option<CountrySide> {
    match faction {
        0 => Some(CountrySide::Gdi),
        1 => Some(CountrySide::Nod),
        2 => Some(CountrySide::Third),
        _ => None,
    }
}

fn available_to_country_gate(gate: &ProdGate, country_id: Option<&str>) -> bool {
    if let Some(name) = country_id {
        if !gate.required_houses.is_empty() && !gate.required_houses.iter().any(|h| eq_key(h, name))
        {
            return false;
        }
        if gate.forbidden_houses.iter().any(|h| eq_key(h, name)) {
            return false;
        }
    } else if !gate.forbidden_houses.is_empty() {
        // No bound country: RequiredHouses cannot match; ForbiddenHouses alone cannot refuse.
    }
    true
}

fn parse_prod_gates(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> BTreeMap<u16, ProdGate> {
    let mut out = BTreeMap::new();
    for techno in by_id.values() {
        let section = techno.id.as_str();
        let required_houses = parse_list(lookup.value(section, "RequiredHouses").unwrap_or(""));
        let forbidden_houses = parse_list(lookup.value(section, "ForbiddenHouses").unwrap_or(""));
        let mut requires_stolen = 0u8;
        if parse_bool(
            lookup
                .value(section, "RequiresStolenAlliedTech")
                .unwrap_or(""),
            false,
        ) {
            requires_stolen |= STOLEN_ALLIED;
        }
        if parse_bool(
            lookup
                .value(section, "RequiresStolenSovietTech")
                .unwrap_or(""),
            false,
        ) {
            requires_stolen |= STOLEN_SOVIET;
        }
        if parse_bool(
            lookup
                .value(section, "RequiresStolenThirdTech")
                .unwrap_or(""),
            false,
        ) {
            requires_stolen |= STOLEN_THIRD;
        }
        let build_limit = parse_prod_build_limit(lookup.value(section, "BuildLimit").unwrap_or(""));
        if required_houses.is_empty()
            && forbidden_houses.is_empty()
            && requires_stolen == 0
            && build_limit == i32::MAX
        {
            continue;
        }
        out.insert(
            techno.index,
            ProdGate {
                required_houses,
                forbidden_houses,
                requires_stolen,
                build_limit,
            },
        );
    }
    out
}

/// Missing / non-finite → unlimited (`i32::MAX`). Explicit 0 stays 0 (never for humans).
fn parse_prod_build_limit(raw: &str) -> i32 {
    let value = raw.trim();
    if value.is_empty() {
        return i32::MAX;
    }
    match parse_number(value) {
        Some(n) if n.is_finite() => {
            let v = n.trunc() as i64;
            v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        }
        _ => i32::MAX,
    }
}

fn parse_missile_stage_table(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> BTreeMap<String, (u16, u16, u16)> {
    let mut out = BTreeMap::new();
    let families = [
        (
            "V3RocketType",
            "V3RocketPauseFrames",
            "V3RocketTiltFrames",
            false,
        ),
        ("DMislType", "DMislPauseFrames", "DMislTiltFrames", false),
        ("CMislType", "CMislPauseFrames", "CMislTiltFrames", true),
    ];
    for techno in by_id.values() {
        if !parse_bool(
            lookup
                .value(techno.id.as_str(), "MissileSpawn")
                .unwrap_or(""),
            false,
        ) {
            continue;
        }
        for &(type_key, pause_key, tilt_key, cruise) in &families {
            let typ = lookup.value("General", type_key).unwrap_or("").trim();
            if typ.is_empty() || !eq_key(typ, &techno.id) {
                continue;
            }
            let pause =
                parse_u16_clamped(lookup.value("General", pause_key).unwrap_or("")).unwrap_or(0);
            let tilt =
                parse_u16_clamped(lookup.value("General", tilt_key).unwrap_or("")).unwrap_or(0);
            let (tilt, raise) = if cruise {
                // Baseline cruise raise task uses tiltFrames as vertical raise duration.
                (0, tilt)
            } else {
                (tilt, 0)
            };
            out.insert(normalize_key(&techno.id), (pause, tilt, raise));
            break;
        }
    }
    out
}

/// Country-aware ownership: Owner id matching a `Countries` entry whose Side
/// equals the combatant faction wins; otherwise falls back to [`faction_houses`].
pub(crate) fn faction_owns_with_countries(
    faction: u8,
    techno: &Techno,
    countries: Option<&BTreeMap<String, Country>>,
) -> bool {
    if techno.owner.is_empty() {
        return true;
    }
    if let (Some(side), Some(map)) = (faction_side(faction), countries) {
        if !map.is_empty() {
            let mut matched_country = false;
            for owner in &techno.owner {
                if let Some(country) = map_get_normalized(map, owner) {
                    matched_country = true;
                    if country.side == side {
                        return true;
                    }
                }
            }
            // All Owner tokens resolved to countries of other sides → refuse.
            if matched_country
                && techno
                    .owner
                    .iter()
                    .all(|o| map_get_normalized(map, o).is_some())
            {
                return false;
            }
        }
    }
    let houses = faction_houses(faction);
    techno
        .owner
        .iter()
        .any(|o| houses.iter().any(|h| eq_key(o, h)))
}

#[cfg(test)]
mod tests {
    use super::general::{
        DEFAULT_CHRONO_HARV_TOO_FAR, MAX_CHRONO_HARV_TOO_FAR, MAX_HARVESTER_TOO_FAR,
    };
    use super::*;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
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

    #[test]
    fn multiplayer_aicm_wires_through_rules_general() {
        let missing = Rules::new(&sections(&[]));
        assert_eq!(missing.general.multiplayer_aicm, [0, 0, 0]);
        let explicit = Rules::new(&sections(&[("General", &[("MultiplayerAICM", "400,0,0")])]));
        assert_eq!(explicit.general.multiplayer_aicm, [400, 0, 0]);
    }

    #[test]
    fn allows_ally_placement_key_default_and_base_normal_split() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[("0", "YARD"), ("1", "POWER"), ("2", "WALL"), ("3", "GATE")],
            ),
            ("VehicleTypes", &[("0", "MTNK")]),
            (
                "YARD",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("ConstructionYard", "yes"),
                    // Historic misspelling is the real key; default absent → no.
                    ("EligibileForAllyBuilding", "yes"),
                ],
            ),
            (
                "POWER",
                &[
                    ("Strength", "750"),
                    ("Foundation", "2x2"),
                    ("Power", "200"),
                    // Correct spelling must not be read.
                    ("EligibleForAllyBuilding", "yes"),
                ],
            ),
            (
                "WALL",
                &[
                    ("Strength", "300"),
                    ("Foundation", "1x1"),
                    ("Wall", "yes"),
                    ("BaseNormal", "no"),
                    ("EligibileForAllyBuilding", "YES"),
                ],
            ),
            (
                "GATE",
                &[
                    ("Strength", "400"),
                    ("Foundation", "1x2"),
                    ("EligibileForAllyBuilding", "no"),
                ],
            ),
            (
                "MTNK",
                &[("Strength", "240"), ("EligibileForAllyBuilding", "yes")],
            ),
        ]);
        let rules = Rules::new(&ini);
        let yard = rules.get("YARD").unwrap().index;
        let power = rules.get("POWER").unwrap().index;
        let wall = rules.get("WALL").unwrap().index;
        let gate = rules.get("GATE").unwrap().index;
        let tank = rules.get("MTNK").unwrap().index;
        assert!(rules.allows_ally_placement(yard));
        assert!(rules.base_normal(yard));
        assert!(
            !rules.allows_ally_placement(power),
            "missing / wrong-spelling key stays no"
        );
        assert!(rules.base_normal(power), "BaseNormal still defaults yes");
        assert!(
            rules.allows_ally_placement(wall),
            "ally flag independent of BaseNormal"
        );
        assert!(!rules.base_normal(wall));
        assert!(!rules.allows_ally_placement(gate));
        assert!(rules.base_normal(gate));
        assert!(
            !rules.allows_ally_placement(tank),
            "vehicles never ally-anchor"
        );
        assert!(!rules.allows_ally_placement(u16::MAX));
    }

    #[test]
    fn jumpjet_clearance_and_guard_rate_fallback() {
        for (configured, expected) in [("100", 208), ("207", 208), ("208", 208), ("249", 249)] {
            let rules = Rules::new(&sections(&[
                ("Guard", &[("Rate", ".030"), ("AARate", "0.0")]),
                ("InfantryTypes", &[("0", "TROOPER")]),
                (
                    "TROOPER",
                    &[("Locomotor", "Jumpjet"), ("JumpjetHeight", configured)],
                ),
            ]));
            let jet = rules.get("TROOPER").unwrap().jumpjet.unwrap();
            assert_eq!(jet.height, expected);
            assert_eq!(jet.ground_fire_up, 0);
            assert_eq!(jet.crash, None);
            assert_eq!(rules.general.guard_aa_ticks, Some(26));
        }
    }

    #[test]
    fn guard_rates_distinguish_sub_tick_overrides_from_missing_values() {
        for (fields, guard, air) in [
            (&[][..], 14, Some(14)),
            (&[("Rate", ".030")][..], 26, Some(26)),
            (&[("Rate", ".030"), ("AARate", ".001")][..], 26, Some(0)),
            (&[("Rate", ".001"), ("AARate", "0")][..], 0, Some(0)),
            (&[("Rate", "0"), ("AARate", ".016")][..], 0, Some(14)),
            (&[("AARate", ".001")][..], 14, Some(0)),
            (&[("Rate", ".040")][..], 35, Some(35)),
        ] {
            let rules = Rules::new(&sections(&[
                ("Guard", fields),
                ("InfantryTypes", &[("0", "TROOPER")]),
                ("TROOPER", &[("Locomotor", "Jumpjet")]),
            ]));
            let jet = rules.get("TROOPER").unwrap().jumpjet.unwrap();
            assert_eq!(jet.guard_ticks, guard, "{fields:?}");
            assert_eq!(rules.general.guard_aa_ticks, air, "{fields:?}");
        }
    }

    #[test]
    fn flight_turn_rate_and_braking_share_the_same_authored_key() {
        let rules = Rules::new(&sections(&[
            ("JumpjetControls", &[("TurnRate", "4")]),
            ("InfantryTypes", &[("0", "GUARD"), ("1", "SCOUT")]),
            ("VehicleTypes", &[("0", "ROTOR")]),
            (
                "GUARD",
                &[("Locomotor", "Jumpjet"), ("JumpJetTurnRate", "10")],
            ),
            (
                "ROTOR",
                &[("Locomotor", "Jumpjet"), ("JumpJetTurnRate", "6")],
            ),
            (
                "SCOUT",
                &[
                    ("Locomotor", "Jumpjet"),
                    ("JumpjetTurnRate", "7"),
                    ("JumpJetTurnRate", "9"),
                ],
            ),
        ]));
        for (name, expected) in [("GUARD", 4), ("ROTOR", 4), ("SCOUT", 7)] {
            let unit = rules.get(name).unwrap();
            assert_eq!(unit.jumpjet.unwrap().turn_rate, expected, "{name}");
            assert_eq!(unit.body_turn, Some(expected * 45), "{name}");
        }
    }

    #[test]
    fn crash_payload_is_resolved_once_with_explicit_primary_and_unarmed_cases() {
        let rules = Rules::new(&sections(&[
            (
                "AircraftTypes",
                &[("0", "A"), ("1", "B"), ("2", "C"), ("3", "D")],
            ),
            ("CombatDamage", &[("DeathWeapon", "DefaultLoss")]),
            (
                "A",
                &[
                    ("Primary", "Cannon"),
                    ("ElitePrimary", "Heavy"),
                    ("DeathWeapon", "Burst"),
                    ("DeathWeaponDamageModifier", ".1"),
                ],
            ),
            ("B", &[("Primary", "Cannon"), ("ElitePrimary", "Heavy")]),
            ("C", &[("Strength", "300")]),
            ("D", &[("Crashable", "no")]),
            ("Cannon", &[("Damage", "75"), ("Warhead", "HE")]),
            ("Heavy", &[("Damage", "105"), ("Warhead", "HE")]),
            ("Burst", &[("Damage", "250"), ("Warhead", "HE")]),
            ("DefaultLoss", &[("Warhead", "HE")]),
            ("HE", &[("CellSpread", "1.5"), ("Verses", "100%,100%,100%")]),
        ]));
        for (name, damages) in [("A", [25, 25]), ("B", [75, 105]), ("C", [150, 150])] {
            let index = rules.get(name).unwrap().index;
            let payloads = rules.death_payloads[&(index, 0)];
            assert_eq!(payloads.map(|v| v.unwrap().blast.damage), damages);
            assert_eq!(payloads[0].unwrap().blast.spread_256, 384);
        }
        let grounded = rules.get("D").unwrap();
        assert!(!grounded.naval.crashable);
        assert!(!rules.death_payloads.contains_key(&(grounded.index, 0)));
    }

    #[test]
    fn death_payloads_bind_ground_units_radiation_and_numbered_suicide_modes() {
        let rules = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "Generator")]),
            (
                "VehicleTypes",
                &[("0", "Truck"), ("1", "Carrier"), ("2", "Passive")],
            ),
            (
                "Generator",
                &[
                    ("Explodes", "yes"),
                    ("DeathWeapon", "Hot"),
                    ("DeathWeaponDamageModifier", ".5"),
                ],
            ),
            ("Truck", &[("Explodes", "yes"), ("DeathWeapon", "Small")]),
            (
                "Carrier",
                &[
                    ("Gunner", "yes"),
                    ("WeaponCount", "2"),
                    ("Weapon1", "Normal"),
                    ("Weapon2", "Small"),
                    ("DeathWeapon", "Hot"),
                ],
            ),
            ("Passive", &[("DeathWeapon", "Hot"), ("Secondary", "Small")]),
            ("Normal", &[("Damage", "10"), ("Warhead", "Burst")]),
            (
                "Small",
                &[
                    ("Damage", "300"),
                    ("Suicide", "yes"),
                    ("Warhead", "Burst"),
                    ("RadLevel", "100"),
                ],
            ),
            (
                "Hot",
                &[("Damage", "600"), ("Warhead", "Fire"), ("RadLevel", "500")],
            ),
            ("Burst", &[("CellSpread", "8"), ("AnimList", "FLASH")]),
            ("Fire", &[("CellSpread", "10"), ("AnimList", "FIRE")]),
        ]));
        let key = |name, mode| (rules.get(name).unwrap().index, mode);
        let payload = |name, mode| rules.death_payloads[&key(name, mode)][0].unwrap();
        let plant = payload("Generator", 0);
        assert_eq!(plant.blast.damage, 300);
        assert_eq!(plant.blast.spread_256, 2560);
        assert_eq!(plant.radiation.unwrap().0, 500);
        assert_eq!(&plant.anim[..4], b"FIRE");
        let truck = payload("Truck", 0);
        assert_eq!(truck.blast.damage, 300);
        assert_eq!(truck.radiation.unwrap().0, 100);
        assert_eq!(&truck.anim[..5], b"FLASH");
        assert_eq!(payload("Carrier", 1).blast.damage, 600);
        assert!(!rules.death_payloads.contains_key(&key("Carrier", 0)));
        assert!(!rules.death_payloads.contains_key(&key("Passive", 0)));
    }

    #[test]
    fn attached_charges_use_the_global_warhead_instead_of_the_bombers_weapon() {
        let base = [
            ("InfantryTypes", &[("0", "Bomber")][..]),
            (
                "Bomber",
                &[
                    ("Explodes", "yes"),
                    ("Primary", "Plant"),
                    ("ElitePrimary", "PlantE"),
                ],
            ),
            ("Plant", &[("Damage", "400"), ("Warhead", "Arm")]),
            ("PlantE", &[("Damage", "600"), ("Warhead", "Arm")]),
            ("Arm", &[("IvanBomb", "yes")]),
            (
                "Boom",
                &[
                    ("Verses", "100%,50%"),
                    ("CellSpread", "1.5"),
                    ("PercentAtMax", ".25"),
                    ("InfDeath", "6"),
                    ("AffectsAllies", "no"),
                    ("AnimList", "FLASH"),
                ],
            ),
        ];
        let with = |combat: &'static [(&str, &str)]| {
            let mut list = base.to_vec();
            list.push(("CombatDamage", combat));
            Rules::new(&sections(&list))
        };
        let rules = with(&[("IvanWarhead", "boom"), ("IvanDamage", "450")]);
        // The death weapon of either rank only says that a charge is armed.
        let index = rules.get("Bomber").unwrap().index;
        for payload in rules.death_payloads[&(index, 0)] {
            let payload = payload.unwrap();
            assert!(payload.effects.ivan_bomb && payload.blast.spread_256 == 0);
        }
        let charge = rules.charge_payload.unwrap();
        assert_eq!(charge.blast.damage, 450);
        assert_eq!(
            (charge.blast.spread_256, charge.blast.edge_1000),
            (384, 250)
        );
        assert_eq!(charge.blast.verses[..3], [1000, 500, 1000]);
        assert_eq!(charge.blast.infantry_death, 6);
        assert!(!charge.blast.affects_allies);
        assert_eq!(&charge.anim[..5], b"FLASH");
        assert_ne!(charge.impact_id, 0);
        assert!(charge.radiation.is_none());

        let rules = with(&[("IvanWarhead", "Boom")]);
        assert_eq!(rules.charge_payload.unwrap().blast.damage, 100);
        assert_eq!(rules.general.combat.ivan_timed_delay, 450);
        assert!(with(&[]).charge_payload.is_none());
    }

    #[test]
    fn jumpjet_controls_are_overridden_per_airframe_only() {
        let rules = Rules::new(&sections(&[
            ("Guard", &[("Rate", ".030"), ("AARate", ".016")]),
            (
                "JumpjetControls",
                &[("Speed", "17"), ("Climb", "7"), ("CruiseHeight", "625")],
            ),
            ("InfantryTypes", &[("0", "TROOPER")]),
            ("VehicleTypes", &[("0", "COPTER")]),
            ("AircraftTypes", &[("0", "PLANE")]),
            (
                "TROOPER",
                &[
                    ("Locomotor", "Jumpjet"),
                    ("JumpJetSpeed", "30"),
                    ("JumpjetHeight", "500"),
                    ("Speed", "9"),
                    ("JumpjetClimb", "20"),
                    ("BalloonHover", "yes"),
                    ("Crashable", "yes"),
                    ("JumpjetCrash", "25"),
                    ("FireUp", "2"),
                ],
            ),
            (
                "COPTER",
                &[
                    ("Locomotor", "Jumpjet"),
                    ("HoverAttack", "yes"),
                    ("DeployToLand", "yes"),
                    ("DeployFrames", "11"),
                    ("DeployFrameTicks", "9"),
                    ("FireUp", "3"),
                    ("IsSimpleDeployer", "yes"),
                    ("DeployFire", "yes"),
                    ("Primary", "CANNON"),
                    ("Secondary", "ARTILLERY"),
                ],
            ),
            ("CANNON", &[("Damage", "8"), ("ROF", "4"), ("Range", "5")]),
            (
                "ARTILLERY",
                &[("Damage", "100"), ("ROF", "15"), ("Range", "12")],
            ),
            (
                "PLANE",
                &[("Locomotor", "Aircraft"), ("MovementZone", "Fly")],
            ),
        ]));
        let trooper = rules.get("TROOPER").unwrap();
        assert_eq!(trooper.speed, 9);
        let jet = trooper.jumpjet.unwrap();
        assert_eq!((jet.speed, jet.height, jet.climb), (30, 500, 20));
        assert_eq!(jet.crash, Some(25));
        assert_eq!(jet.guard_ticks, 26);
        assert_eq!(jet.ground_fire_up, 2);
        assert_eq!(rules.general.guard_aa_ticks, Some(14));
        assert!(jet.balloon_hover && !jet.deploy_to_land);
        assert_eq!((jet.deploy_frames, jet.deploy_frame_ticks), (0, 0));
        let rotor = rules.get("COPTER").unwrap().jumpjet.unwrap();
        assert_eq!((rotor.deploy_frames, rotor.deploy_frame_ticks), (11, 9));
        assert_eq!(rotor.ground_fire_up, 0);
        assert_eq!((rotor.speed, rotor.height, rotor.climb), (17, 625, 7));
        assert!(rotor.hover_attack && rotor.deploy_to_land && !rotor.balloon_hover);
        assert!(rules.get("COPTER").unwrap().brace);
        assert!(rules.get("COPTER").unwrap().infantry_deploy.is_none());
        assert!(rules.get("PLANE").unwrap().jumpjet.is_none());
    }

    #[test]
    fn wakes_follow_locomotor_and_static_submersible_rules() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "A"), ("1", "B"), ("2", "C"), ("3", "D"), ("4", "E")],
            ),
            ("A", &[("Locomotor", "Ship")]),
            ("B", &[("Locomotor", SHIP_CLSID)]),
            (
                "C",
                &[
                    ("Locomotor", "Ship"),
                    ("Underwater", "yes"),
                    ("Naval", "yes"),
                ],
            ),
            ("D", &[("Locomotor", "Hover")]),
            ("E", &[("Locomotor", "Jumpjet")]),
        ]);
        let rules = Rules::new(&ini);
        let periods = ["A", "B", "C", "D", "E"].map(|t| rules.get(t).unwrap().naval.wake_period);
        assert_eq!(periods, [8, 8, 0, 10, 0]);
    }

    #[test]
    fn explicit_ground_speed_overrides_preserve_fixed_drives() {
        use rera21_sim::battle::ShipRules;
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "DIRECT"), ("1", "ROLL")]),
            ("DIRECT", &[("Locomotor", "Vehicle"), ("Accelerates", "no")]),
            (
                "ROLL",
                &[
                    ("Locomotor", "Vehicle"),
                    ("AccelerationFactor", ".05"),
                    ("DeaccelerationFactor", ".01"),
                    ("SlowdownDistance", "333"),
                ],
            ),
        ]));
        assert!(rules.get("DIRECT").unwrap().naval.ship.is_none());
        assert_eq!(
            rules.get("ROLL").unwrap().naval.ship,
            Some(ShipRules::new(true, 50_000, 10_000, 333))
        );
    }

    #[test]
    fn conventional_harvester_uses_configured_throttle_without_a_teleporter() {
        use rera21_sim::battle::ShipRules;
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "TRUCK"), ("1", "CAR")]),
            (
                "TRUCK",
                &[
                    ("Harvester", "yes"),
                    ("Locomotor", "Vehicle"),
                    ("Speed", "4"),
                    ("AccelerationFactor", "0.05"),
                    ("SlowdownDistance", "400"),
                ],
            ),
            ("CAR", &[("Locomotor", "Vehicle"), ("Speed", "4")]),
        ]));
        let truck = rules.get("TRUCK").unwrap();
        assert_eq!(
            truck.naval.ship,
            Some(ShipRules::new(true, 50_000, 2_000, 400))
        );
        assert_eq!(truck.naval.wake_period, 0);
        assert_eq!(
            rules.get("CAR").unwrap().naval.ship,
            Some(ShipRules::new(true, 30_000, 2_000, 500))
        );
    }

    #[test]
    fn refinery_recall_keeps_ground_drive_for_ordinary_movement() {
        use rera21_sim::battle::ShipRules;
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "HAUL"), ("1", "WARP")]),
            (
                "HAUL",
                &[
                    ("Harvester", "yes"),
                    ("Teleporter", "yes"),
                    ("Storage", "20"),
                    ("Locomotor", "Chrono"),
                    ("Speed", "4"),
                    ("MovementZone", "Crusher"),
                ],
            ),
            ("WARP", &[("Teleporter", "yes"), ("Locomotor", "Chrono")]),
        ]));
        let hauler = rules.get("HAUL").unwrap();
        assert_eq!(hauler.locomotor, Some(LocomotorKind::Drive));
        assert!(rules.miner_profile("HAUL").unwrap().teleporter);
        assert_eq!(
            hauler.naval.ship,
            Some(ShipRules::new(true, 30_000, 2_000, 500))
        );
        assert_eq!(hauler.naval.wake_period, 0);
        let warper = rules.get("WARP").unwrap();
        assert_eq!(warper.locomotor, Some(LocomotorKind::Chrono));
        assert!(warper.naval.ship.is_none());
    }

    #[test]
    fn ship_motion_binds_only_to_a_water_drive_and_is_independent_of_wakes() {
        use rera21_sim::battle::ShipRules;
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "A"), ("1", "B"), ("2", "C"), ("3", "D"), ("4", "E")],
            ),
            ("A", &[("Locomotor", "Ship"), ("Naval", "yes")]),
            (
                "B",
                &[
                    ("Locomotor", SHIP_CLSID),
                    ("SpeedType", "Float"),
                    ("Underwater", "yes"),
                    ("AccelerationFactor", ".05"),
                    ("DeaccelerationFactor", ".005"),
                    ("SlowdownDistance", "247"),
                ],
            ),
            (
                "C",
                &[("Locomotor", "Ship"), ("MovementZone", "Amphibious")],
            ),
            ("D", &[("Locomotor", "Hover"), ("Naval", "yes")]),
            (
                "E",
                &[
                    ("Locomotor", "Ship"),
                    ("MovementZone", "Water"),
                    ("Accelerates", "no"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let ship = |id| rules.get(id).unwrap().naval.ship;
        assert_eq!(ship("A"), Some(ShipRules::new(true, 30_000, 2_000, 500)));
        assert_eq!(ship("B"), Some(ShipRules::new(true, 50_000, 5_000, 247)));
        assert_eq!(ship("C"), None);
        assert_eq!(ship("D"), None);
        assert_eq!(ship("E"), Some(ShipRules::new(false, 30_000, 2_000, 500)));
    }

    #[test]
    fn surface_speeds_bind_percentages_fractions_and_explicit_zeroes() {
        use rera21_sim::map::terrain::{LandKind, SpeedClass};
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "SCOUT")]),
            (
                "SCOUT",
                &[("Locomotor", "Vehicle"), ("SpeedType", " wheel ")],
            ),
            (
                "Rough",
                &[("Track", "100%"), ("Wheel", "0.4"), ("Foot", "invalid")],
            ),
            ("Beach", &[("Track", "0%"), ("FloatBeach", "100%")]),
        ]));
        assert_eq!(
            rules.get("SCOUT").unwrap().speed_class,
            Some(SpeedClass::Wheel)
        );
        let speeds = rules.land_speeds;
        assert_eq!(speeds.get(LandKind::Rough, SpeedClass::Track), 1000);
        assert_eq!(speeds.get(LandKind::Rough, SpeedClass::Wheel), 400);
        assert_eq!(speeds.get(LandKind::Rough, SpeedClass::Foot), 700);
        assert_eq!(speeds.get(LandKind::Beach, SpeedClass::Track), 0);
        assert_eq!(speeds.get(LandKind::Beach, SpeedClass::FloatBeach), 1000);
    }

    #[test]
    fn movement_scale_from_locomotor_names_and_clsids() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[
                    ("0", "SHIPU"),
                    ("1", "TANKU"),
                    ("2", "CHRONOU"),
                    ("3", "HOVERU"),
                    ("4", "CLSIDSHIP"),
                    ("5", "CLSIDINF"),
                    ("6", "UNKNOWNLOC"),
                    ("7", "EMPTYLOC"),
                ],
            ),
            ("InfantryTypes", &[("0", "FOOTU")]),
            ("SHIPU", &[("Locomotor", "Ship"), ("Speed", "6")]),
            (
                "TANKU",
                &[
                    ("Locomotor", "vehicle"),
                    ("Speed", "6"),
                    ("Accelerates", "yes"),
                    ("AccelerationFactor", "0.01"),
                ],
            ),
            ("CHRONOU", &[("Locomotor", "Chrono"), ("Speed", "10")]),
            ("HOVERU", &[("Locomotor", "Hover"), ("Speed", "8")]),
            ("FOOTU", &[("Locomotor", "Infantry"), ("Speed", "4")]),
            (
                "CLSIDSHIP",
                &[("Locomotor", "{2BEA74E1-7CCA-11d3-BE14-00104B62A16C}")],
            ),
            (
                "CLSIDINF",
                &[("Locomotor", "{4A582744-9839-11d1-B709-00A024DDAFD1}")],
            ),
            ("UNKNOWNLOC", &[("Locomotor", "WarpDrive"), ("Speed", "5")]),
            ("EMPTYLOC", &[("Speed", "5")]),
        ]);
        let rules = Rules::new(&ini);
        assert_eq!(rules.get("SHIPU").unwrap().movement_scale, 65);
        assert_eq!(rules.get("SHIPU").unwrap().speed, 6);
        assert_eq!(rules.get("TANKU").unwrap().movement_scale, 65);
        assert_eq!(
            rules.get("TANKU").unwrap().locomotor,
            Some(LocomotorKind::Drive)
        );
        assert_eq!(rules.get("TANKU").unwrap().drive_acceleration, Some(10));
        assert_eq!(rules.get("CLSIDSHIP").unwrap().drive_acceleration, None);
        assert_eq!(
            rules.get("CHRONOU").unwrap().locomotor,
            Some(LocomotorKind::Chrono)
        );
        assert_eq!(
            rules.get("CLSIDINF").unwrap().locomotor,
            Some(LocomotorKind::Foot)
        );
        assert_eq!(rules.get("CHRONOU").unwrap().movement_scale, 65);
        assert_eq!(rules.get("HOVERU").unwrap().movement_scale, 100);
        assert_eq!(rules.get("FOOTU").unwrap().movement_scale, 100);
        assert_eq!(rules.get("CLSIDSHIP").unwrap().movement_scale, 65);
        assert_eq!(rules.get("CLSIDINF").unwrap().movement_scale, 100);
        assert_eq!(rules.get("UNKNOWNLOC").unwrap().movement_scale, 0);
        assert_eq!(rules.get("UNKNOWNLOC").unwrap().speed, 5);
        assert_eq!(rules.get("EMPTYLOC").unwrap().movement_scale, 0);
    }

    #[test]
    fn indexes_kinds_weapons_and_millipercent_verses() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "E1"), ("1", "ENGINEER")]),
            ("VehicleTypes", &[("0", "HARV")]),
            ("AircraftTypes", &[("0", "ORCA")]),
            ("BuildingTypes", &[("0", "GAREFN"), ("1", "FACT")]),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Speed", "4"),
                    ("Sight", "5"),
                    ("Cost", "200"),
                    ("Power", "0"),
                    ("Image", "E1"),
                    ("Owner", "British,French"),
                    ("Prerequisite", "BARRACKS,PROC"),
                    ("Armor", "none"),
                    ("Primary", "M1Carbine"),
                    ("Secondary", "none"),
                ],
            ),
            (
                "ENGINEER",
                &[
                    ("Strength", "50"),
                    ("NeedsEngineer", "yes"),
                    ("Sight", "99"),
                    ("Primary", "none"),
                ],
            ),
            (
                "HARV",
                &[
                    ("Strength", "1000"),
                    ("ResourceGatherer", "yes"),
                    ("Harvester", "no"),
                    ("Speed", "3"),
                    ("Armor", "heavy"),
                ],
            ),
            (
                "ORCA",
                &[("Strength", "150"), ("Speed", "14"), ("Sight", "8")],
            ),
            (
                "GAREFN",
                &[
                    ("Strength", "1000"),
                    ("Refinery", "yes"),
                    ("Power", "-50"),
                    ("Cost", "2000"),
                    ("Factory", ""),
                ],
            ),
            (
                "FACT",
                &[
                    ("Strength", "1000"),
                    ("Factory", "BuildingType"),
                    ("Armor", "wood"),
                ],
            ),
            (
                "M1Carbine",
                &[
                    ("Damage", "25"),
                    ("Range", "5.5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%,100%,100%,50%,25%,100%")]),
        ]);

        let rules = Rules::new(&ini);
        let e1 = rules.get("e1").expect("case-insensitive get");
        assert_eq!(e1.kind, 0);
        assert_eq!(e1.strength, 125);
        assert_eq!(e1.speed, 4);
        assert_eq!(e1.sight, 5);
        assert_eq!(e1.cost, 200);
        assert_eq!(e1.owner, vec!["British", "French"]);
        assert_eq!(e1.prerequisites, vec!["BARRACKS", "PROC"]);
        assert_eq!(e1.mobility, 0);
        assert_eq!(e1.movement_scale, 0);
        assert_eq!(e1.tech_level, 0);
        assert_eq!(e1.build_cat, "");
        assert_eq!(e1.deploys_into, "");
        assert_eq!(e1.undeploys_into, "");
        assert_eq!(e1.passengers, 0);
        assert_eq!(e1.size, 1);
        assert_eq!(e1.size_limit, 1);
        assert!(!e1.open_topped);
        assert!(!e1.brace);
        assert_eq!(e1.special, Special::default());
        assert_eq!(e1.naval, NavalProfile::default());
        assert!(e1.spin.is_none());
        assert!(e1.secondary.is_none());
        let primary = e1.primary.as_ref().expect("primary");
        assert_eq!(primary.damage, 25);
        assert_eq!(primary.range_256, 1408);
        assert_eq!(primary.rof, 20);
        assert_eq!(primary.warhead, "SA");
        assert_eq!(primary.verses, vec![1000, 1000, 1000, 500, 250, 1000]);
        // Missing Projectile → AA=false, AG=true → ground.
        assert_eq!(primary.targets, 1);
        // No projectile traits → instant; warhead defaults for edge / allies.
        assert_eq!(primary.ballistics.style, 0);
        assert_eq!(primary.ballistics.speed_256, 0);
        assert_eq!(primary.ballistics.spread_256, 0);
        assert_eq!(primary.ballistics.edge_1000, 1000);
        assert!(primary.ballistics.affects_allies);
        assert_eq!(primary.ballistics.anim, [0u8; 16]);
        // Missing Burst / BurstDelay → single-shot defaults.
        assert_eq!(primary.ballistics.burst, 0);
        assert_eq!(primary.ballistics.burst_delays, [0u8; 7]);
        // Missing MinimumRange; not a missile launcher.
        assert_eq!(primary.ballistics.minimum_256, 0);
        assert_eq!(primary.ballistics.launch_ticks, 0);

        let eng = rules.get("ENGINEER").unwrap();
        assert_eq!(eng.sight, 99);
        assert!(eng.primary.is_none());
        // NeedsEngineer ≠ Engineer; no special flags without explicit keys.
        assert!(!eng.special.engineer);
        assert_eq!(
            rules.overload,
            Overload {
                count: DEFAULT_OVERLOAD_COUNT,
                damage: DEFAULT_OVERLOAD_DAMAGE,
                frames: DEFAULT_OVERLOAD_FRAMES,
            }
        );

        assert_eq!(rules.get("HARV").unwrap().kind, 1);
        assert!(rules.get("HARV").unwrap().harvester);
        assert_eq!(rules.get("ORCA").unwrap().kind, 1);
        assert_eq!(rules.get("ORCA").unwrap().mobility, 2);

        let refinery = rules.get("GAREFN").unwrap();
        assert_eq!(refinery.kind, 2);
        assert!(refinery.refinery);
        assert_eq!(refinery.power, -50);

        let fact = rules.get("FACT").unwrap();
        assert_eq!(fact.factory, "BuildingType");
        assert_eq!(fact.armor, "wood");
        assert_eq!(fact.image, "FACT");

        let ids: Vec<_> = rules.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["E1", "ENGINEER", "FACT", "GAREFN", "HARV", "ORCA"]
        );
    }

    #[test]
    fn shore_access_preserves_the_ship_layer_and_distinguishes_amphibious_movers() {
        use rera21_sim::battle::{MOBILITY_AMPHIBIOUS, MOBILITY_FLY, MOBILITY_WATER};
        use rera21_sim::map::terrain::SpeedClass;
        let rules = Rules::new(&sections(&[
            (
                "VehicleTypes",
                &[("0", "LANDER"), ("1", "AMP"), ("2", "AIR")],
            ),
            (
                "LANDER",
                &[("SpeedType", " floatBeach "), ("Locomotor", "Ship")],
            ),
            ("AMP", &[("SpeedType", "Amphibious"), ("Naval", "yes")]),
            (
                "AIR",
                &[("SpeedType", "Amphibious"), ("MovementZone", "Fly")],
            ),
        ]));
        let ship = rules.get("LANDER").unwrap();
        assert_eq!(ship.mobility, MOBILITY_WATER);
        assert_eq!(ship.speed_class, Some(SpeedClass::FloatBeach));
        assert!(ship.naval.ship.is_some());
        assert_eq!(rules.get("AMP").unwrap().mobility, MOBILITY_AMPHIBIOUS);
        assert_eq!(rules.get("AIR").unwrap().mobility, MOBILITY_FLY);
    }

    #[test]
    fn mobility_zones_and_production_fields() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "SEAL"), ("1", "FLIER")]),
            (
                "VehicleTypes",
                &[
                    ("0", "DEST"),
                    ("1", "HOVER"),
                    ("2", "AMP"),
                    ("3", "LAND"),
                    ("4", "AMPNAV"),
                ],
            ),
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "SEAL",
                &[
                    ("MovementZone", "Water"),
                    ("TechLevel", "9"),
                    ("BuildCat", "Soldier"),
                ],
            ),
            (
                "FLIER",
                &[
                    ("MovementZone", "Fly"),
                    ("SpeedType", "Hover"),
                    ("Naval", "yes"),
                ],
            ),
            ("DEST", &[("SpeedType", "Float"), ("Naval", "no")]),
            ("HOVER", &[("SpeedType", "Hover")]),
            (
                "AMP",
                &[
                    ("MovementZone", "AmphibiousDestroyer"),
                    ("DeploysInto", "FORT"),
                    ("UndeploysInto", "AMP"),
                ],
            ),
            ("LAND", &[("MovementZone", "Normal"), ("Naval", "yes")]),
            // Amphibious / Hover must beat Naval=yes.
            (
                "AMPNAV",
                &[("MovementZone", "Amphibious"), ("Naval", "yes")],
            ),
            ("ORCA", &[("MovementZone", "Normal")]),
        ]);
        let rules = Rules::new(&ini);

        assert_eq!(rules.get("SEAL").unwrap().mobility, 1);
        assert_eq!(rules.get("SEAL").unwrap().tech_level, 9);
        assert_eq!(rules.get("SEAL").unwrap().build_cat, "Soldier");

        // Explicit Fly wins over Hover / Naval.
        assert_eq!(rules.get("FLIER").unwrap().mobility, 2);

        assert_eq!(rules.get("DEST").unwrap().mobility, 1);
        assert_eq!(rules.get("HOVER").unwrap().mobility, 3);
        assert_eq!(rules.get("AMP").unwrap().mobility, 3);
        assert_eq!(rules.get("AMP").unwrap().deploys_into, "FORT");
        assert_eq!(rules.get("AMP").unwrap().undeploys_into, "AMP");

        // Naval=yes without fly/water/amphibious zone → water.
        assert_eq!(rules.get("LAND").unwrap().mobility, 1);
        assert_eq!(rules.get("AMPNAV").unwrap().mobility, 3);

        // AircraftTypes forces fly even if MovementZone is land-like.
        assert_eq!(rules.get("ORCA").unwrap().mobility, 2);

        assert_eq!(rules.iter().count(), 8);
    }

    #[test]
    fn set_object_tech_level_mutates_indexed_only_and_isolates_reparse() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "E1"), ("1", "SEAL")]),
            ("E1", &[("TechLevel", "1"), ("Cost", "200")]),
            ("SEAL", &[("TechLevel", "9"), ("Cost", "1000")]),
        ]);
        let mut rules = Rules::new(&ini);
        assert_eq!(rules.get("E1").unwrap().tech_level, 1);

        // Disable, unlock, case-insensitive id; unknown never invented.
        assert!(rules.set_object_tech_level("E1", -1));
        assert_eq!(rules.get("E1").unwrap().tech_level, -1);
        assert!(rules.set_object_tech_level("e1", 2));
        assert_eq!(rules.get("E1").unwrap().tech_level, 2);
        assert!(!rules.set_object_tech_level("E1", 2), "repeat same level");
        assert!(!rules.set_object_tech_level("NOPE", 5));
        assert!(rules.get("NOPE").is_none());
        assert_eq!(
            rules.get("SEAL").unwrap().tech_level,
            9,
            "other ids untouched"
        );

        // Fresh Rules from the same sections restores original TechLevel.
        let fresh = Rules::new(&ini);
        assert_eq!(fresh.get("E1").unwrap().tech_level, 1);
        assert_eq!(rules.get("E1").unwrap().tech_level, 2);
    }

    #[test]
    fn transport_fields_defaults_clamp_and_open_topped() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[
                    ("0", "BARE"),
                    ("1", "APC"),
                    ("2", "HUGE"),
                    ("3", "ZERO"),
                    ("4", "BAD"),
                ],
            ),
            ("BARE", &[("Strength", "100")]),
            (
                "APC",
                &[
                    ("Passengers", "5"),
                    ("Size", "2"),
                    ("SizeLimit", "3"),
                    ("OpenTopped", "yes"),
                ],
            ),
            (
                "HUGE",
                &[
                    ("Passengers", "999"),
                    ("Size", "100"),
                    ("SizeLimit", "80"),
                    ("OpenTopped", "1"),
                ],
            ),
            (
                "ZERO",
                &[
                    ("Passengers", "0"),
                    ("Size", "0"),
                    ("SizeLimit", "0"),
                    ("OpenTopped", "no"),
                ],
            ),
            (
                "BAD",
                &[
                    ("Passengers", "not-a-number"),
                    ("Size", ""),
                    ("SizeLimit", "1e309"),
                    ("OpenTopped", "maybe"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);

        let bare = rules.get("BARE").unwrap();
        assert_eq!(bare.passengers, 0);
        assert_eq!(bare.size, 1);
        assert_eq!(bare.size_limit, 1);
        assert!(!bare.open_topped);

        let apc = rules.get("APC").unwrap();
        assert_eq!(apc.passengers, 5);
        assert_eq!(apc.size, 2);
        assert_eq!(apc.size_limit, 3);
        assert!(apc.open_topped);

        let huge = rules.get("HUGE").unwrap();
        assert_eq!(huge.passengers, u8::MAX);
        assert_eq!(huge.size, 100);
        assert_eq!(huge.size_limit, 80);
        assert!(huge.open_topped);

        // Size / SizeLimit floor at 1; Passengers may be 0.
        let zero = rules.get("ZERO").unwrap();
        assert_eq!(zero.passengers, 0);
        assert_eq!(zero.size, 1);
        assert_eq!(zero.size_limit, 1);
        assert!(!zero.open_topped);

        let bad = rules.get("BAD").unwrap();
        assert_eq!(bad.passengers, 0);
        assert_eq!(bad.size, 1);
        assert_eq!(bad.size_limit, 1);
        assert!(!bad.open_topped);
    }

    #[test]
    fn defaults_infinite_range_and_decimal_verses() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "SNIPER")]),
            (
                "SNIPER",
                &[("Primary", "AWP"), ("Secondary", "None"), ("Sight", "")],
            ),
            (
                "AWP",
                &[
                    ("Damage", "125"),
                    ("Range", "-2"),
                    ("ROF", "60"),
                    ("Warhead", "HollowPoint"),
                ],
            ),
            ("HollowPoint", &[("Verses", "1,0.5,0%,200%")]),
        ]);
        let rules = Rules::new(&ini);
        let sniper = rules.get("SNIPER").unwrap();
        assert_eq!(sniper.sight, 1);
        let gun = sniper.primary.as_ref().unwrap();
        assert_eq!(gun.range_256, i32::MAX);
        assert_eq!(gun.verses, vec![1000, 500, 0, 2000]);
        assert_eq!(gun.targets, 1);
        assert!(sniper.secondary.is_none());
    }

    #[test]
    fn armor_verses_percent_and_decimal_literals() {
        // Percent form: 100% → 1000, 0% → 0. Decimal form: 0.5 → 500.
        assert_eq!(parse_millipercent("100%"), Some(1000));
        assert_eq!(parse_millipercent("0%"), Some(0));
        assert_eq!(parse_millipercent("0.5"), Some(500));

        let ini = sections(&[
            ("InfantryTypes", &[("0", "GI")]),
            ("GI", &[("Primary", "M16"), ("Armor", "none")]),
            (
                "M16",
                &[
                    ("Damage", "15"),
                    ("Range", "4"),
                    ("ROF", "15"),
                    ("Warhead", "SAArmor"),
                ],
            ),
            ("SAArmor", &[("Verses", "100%,0%,0.5")]),
        ]);
        let rules = Rules::new(&ini);
        let gi = rules.get("GI").unwrap();
        assert_eq!(gi.armor, "none");
        let gun = gi.primary.as_ref().unwrap();
        assert_eq!(gun.verses, vec![1000, 0, 500]);
    }

    #[test]
    fn clamps_malicious_values_and_skips_blank_types() {
        let huge = "X".repeat(MAX_NAME + 50);
        let owners = format!("{}B", "A,".repeat(69));
        let verses = std::iter::repeat_n("50%,", 37).collect::<String>();
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", ""), ("1", "TANK"), ("2", huge.as_str())],
            ),
            (
                "TANK",
                &[
                    ("Strength", "999999999999"),
                    ("Speed", "-3"),
                    ("Sight", "100"),
                    ("Cost", "-10"),
                    ("Owner", owners.as_str()),
                    ("Primary", "Boom"),
                ],
            ),
            (
                "Boom",
                &[
                    ("Damage", "not-a-number"),
                    ("Range", "1e309"),
                    ("ROF", "999999"),
                    ("Warhead", "WH"),
                ],
            ),
            ("WH", &[("Verses", verses.as_str())]),
        ]);
        let rules = Rules::new(&ini);
        assert!(rules.get("").is_none());
        let tank = rules.get("TANK").unwrap();
        assert_eq!(tank.strength, i32::MAX);
        assert_eq!(tank.speed, 0);
        assert_eq!(tank.sight, 100);
        assert_eq!(tank.cost, 0);
        assert_eq!(tank.owner.len(), 70);
        assert_eq!(tank.owner.last().unwrap(), "B");
        let gun = tank.primary.as_ref().unwrap();
        assert_eq!(gun.damage, 0);
        assert_eq!(gun.rof, u16::MAX);
        assert_eq!(gun.verses.len(), 37);
        assert!(gun.verses.iter().all(|&v| v == 500));
        assert!(rules.get(&huge).is_none());
        assert_eq!(rules.get("TANK").map(|t| t.id.as_str()), Some("TANK"));
    }

    #[test]
    fn dialog_reads_full_opening_count() {
        let raw = sections(&[(
            "MultiplayerDialogSettings",
            &[
                ("MinUnitCount", "12"),
                ("UnitCount", "300"),
                ("MaxUnitCount", "512"),
            ],
        )]);
        let mp = MpDialog::from_sections(&raw);
        assert_eq!(
            (mp.min_unit_count, mp.unit_count, mp.max_unit_count),
            (12, 300, 512)
        );
        assert_eq!(mp, Rules::new(&raw).mp);
    }

    #[test]
    fn empty_sections_yield_empty_index() {
        let rules = Rules::new(&Sections::new());
        assert!(rules.get("E1").is_none());
        let _ = Rules::default();
    }

    #[test]
    fn normalized_lookup_matches_normalize_key() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "HARV"), ("1", "CMIN"), ("2", "MTNK")],
            ),
            ("HARV", &[("Storage", "40"), ("Harvester", "yes")]),
            ("CMIN", &[("Storage", "20"), ("Harvester", "yes")]),
            ("MTNK", &[("Strength", "100")]),
            ("General", &[("ChronoHarvTooFar", "50")]),
        ]);
        let rules = Rules::new(&ini);
        let index = SectionIndex::build(&ini);

        let cases = [
            "HARV", "harv", "Harv", "  HARV  ", "\tCmin\n", "mtnk", "MTNK", "", "   ", "missing",
            "MISSING", "hárv", "哈RV",
        ];
        for id in cases {
            let key = normalize_key(id);
            assert_eq!(
                rules.get(id).map(|t| t.id.as_str()),
                rules.by_id.get(&key).map(|t| t.id.as_str()),
                "Rules::get({id:?})"
            );
            assert_eq!(
                rules.miner_profile(id),
                rules.miners.get(&key).map(|definition| definition.profile),
                "miner_profile({id:?})"
            );
            assert_eq!(
                index.get(id).map(|e| e.len()),
                index.map.get(&key).map(|e| e.len()),
                "SectionIndex::get({id:?})"
            );
        }

        let overlong = format!("  {}  ", "Z".repeat(MAX_NAME + 8));
        let over_key = normalize_key(&overlong);
        assert_eq!(
            rules.get(&overlong).map(|t| t.id.as_str()),
            rules.by_id.get(&over_key).map(|t| t.id.as_str())
        );
        assert_eq!(
            rules.miner_profile(&overlong),
            rules
                .miners
                .get(&over_key)
                .map(|definition| definition.profile)
        );
        assert_eq!(
            index.get(&overlong).map(|e| e.len()),
            index.map.get(&over_key).map(|e| e.len())
        );

        // Exact stack-bound ASCII length still matches normalize_key.
        let bound = "a".repeat(MAX_NAME);
        let bound_key = normalize_key(&bound);
        assert_eq!(
            rules.get(&bound).map(|t| t.id.as_str()),
            rules.by_id.get(&bound_key).map(|t| t.id.as_str())
        );
        assert_eq!(
            index.get(&bound).map(|e| e.len()),
            index.map.get(&bound_key).map(|e| e.len())
        );
    }

    #[test]
    fn queue_capacity_default_and_general_maximum() {
        assert_eq!(Rules::default().queue_capacity, 30);
        assert_eq!(Rules::new(&Sections::new()).queue_capacity, 30);
        // Both RA2/YR rules use MaximumQueuedObjects=29 → capacity 30.
        let rules = Rules::new(&sections(&[("General", &[("MaximumQueuedObjects", "29")])]));
        assert_eq!(rules.queue_capacity, 30);
    }

    #[test]
    fn queue_capacity_zero_clamp_and_illegal() {
        assert_eq!(
            Rules::new(&sections(&[("General", &[("MaximumQueuedObjects", "0")])])).queue_capacity,
            1
        );
        assert_eq!(
            Rules::new(&sections(&[(
                "General",
                &[("MaximumQueuedObjects", "100")]
            )]))
            .queue_capacity,
            101
        );
        assert_eq!(
            Rules::new(&sections(&[("General", &[("MaximumQueuedObjects", "-1")])])).queue_capacity,
            30
        );
        assert_eq!(
            Rules::new(&sections(&[(
                "General",
                &[("MaximumQueuedObjects", "bad")]
            )]))
            .queue_capacity,
            30
        );
    }

    #[test]
    fn projectile_aa_ag_defaults_and_case() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[
                    ("0", "AGONLY"),
                    ("1", "AAONLY"),
                    ("2", "BOTH"),
                    ("3", "NEITHER"),
                ],
            ),
            ("AGONLY", &[("Primary", "GroundGun")]),
            ("AAONLY", &[("Primary", "FlakGun")]),
            ("BOTH", &[("Primary", "FlexGun")]),
            ("NEITHER", &[("Primary", "DummyGun")]),
            (
                "GroundGun",
                &[
                    ("Damage", "10"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Projectile", "GroundProj"),
                ],
            ),
            (
                "FlakGun",
                &[
                    ("Damage", "15"),
                    ("Range", "8"),
                    ("ROF", "12"),
                    ("Projectile", "FlakProj"),
                ],
            ),
            (
                "FlexGun",
                &[
                    ("Damage", "20"),
                    ("Range", "6"),
                    ("ROF", "15"),
                    ("Projectile", "FlexProj"),
                ],
            ),
            (
                "DummyGun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Projectile", "DummyProj"),
                ],
            ),
            // AG omitted → default true; AA omitted → default false.
            ("GroundProj", &[]),
            // Case-insensitive AA=yes, AG=no → air only.
            ("FlakProj", &[("AA", "Yes"), ("AG", "NO")]),
            ("FlexProj", &[("aa", "1"), ("ag", "true")]),
            ("DummyProj", &[("AA", "false"), ("AG", "0")]),
        ]);
        let rules = Rules::new(&ini);
        assert_eq!(
            rules
                .get("AGONLY")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .targets,
            1
        );
        assert_eq!(
            rules
                .get("AAONLY")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .targets,
            2
        );
        assert_eq!(
            rules.get("BOTH").unwrap().primary.as_ref().unwrap().targets,
            3
        );
        assert_eq!(
            rules
                .get("NEITHER")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .targets,
            0
        );
    }

    #[test]
    fn ballistics_arcing_homing_instant_and_warhead_fields() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[
                    ("0", "ARC"),
                    ("1", "HOM"),
                    ("2", "INV"),
                    ("3", "LAS"),
                    ("4", "BOLT"),
                    ("5", "BARE"),
                    ("6", "FRAC3"),
                    ("7", "FRAC5"),
                ],
            ),
            ("ARC", &[("Primary", "ArcGun")]),
            ("HOM", &[("Primary", "HomGun")]),
            ("INV", &[("Primary", "InvGun")]),
            ("LAS", &[("Primary", "LasGun")]),
            ("BOLT", &[("Primary", "BoltGun")]),
            ("BARE", &[("Primary", "BareGun")]),
            ("FRAC3", &[("Primary", "Frac3Gun")]),
            ("FRAC5", &[("Primary", "Frac5Gun")]),
            (
                "ArcGun",
                &[
                    ("Damage", "50"),
                    ("Range", "8"),
                    ("ROF", "40"),
                    ("Speed", "100"),
                    ("Projectile", "ArcProj"),
                    ("Warhead", "SpreadWh"),
                ],
            ),
            (
                "HomGun",
                &[
                    ("Damage", "30"),
                    ("Range", "6"),
                    ("ROF", "20"),
                    ("Speed", "50"),
                    ("Projectile", "HomProj"),
                    ("Warhead", "AllyWh"),
                ],
            ),
            (
                "InvGun",
                &[
                    ("Damage", "10"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Speed", "80"),
                    ("Projectile", "InvProj"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "LasGun",
                &[
                    ("Damage", "40"),
                    ("Range", "7"),
                    ("ROF", "15"),
                    ("Speed", "100"),
                    ("IsLaser", "yes"),
                    ("Projectile", "HomProj"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "BoltGun",
                &[
                    ("Damage", "40"),
                    ("Range", "7"),
                    ("ROF", "15"),
                    ("Speed", "100"),
                    ("IsElectricBolt", "true"),
                    ("Projectile", "HomProj"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "BareGun",
                &[
                    ("Damage", "5"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Projectile", "none"),
                ],
            ),
            (
                "Frac3Gun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Projectile", "none"),
                    ("Warhead", "Frac3Wh"),
                ],
            ),
            (
                "Frac5Gun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Projectile", "none"),
                    ("Warhead", "Frac5Wh"),
                ],
            ),
            // Arcing wins over ROT; speed forced to 96.
            ("ArcProj", &[("Arcing", "yes"), ("ROT", "5"), ("AA", "no")]),
            ("HomProj", &[("ROT", "3"), ("AG", "yes")]),
            ("InvProj", &[("ROT", "8"), ("Inviso", "yes")]),
            (
                "SpreadWh",
                &[
                    ("Verses", "100%"),
                    ("CellSpread", "2.7"),
                    ("PercentAtMax", ".5"),
                    ("AffectsAllies", "no"),
                    ("AnimList", "bad name!,S_CLSN16,OTHER"),
                ],
            ),
            (
                "AllyWh",
                &[
                    ("Verses", "100%"),
                    ("CellSpread", "99"),
                    ("PercentAtMax", ""),
                    ("AnimList", "TOOLONGNAMEABCDEFG,OK-Name_1"),
                ],
            ),
            (
                "Frac3Wh",
                &[
                    ("Verses", "100%"),
                    ("CellSpread", ".3"),
                    ("PercentAtMax", ".5"),
                ],
            ),
            ("Frac5Wh", &[("Verses", "100%"), ("CellSpread", ".5")]),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);

        let arc = rules.get("ARC").unwrap().primary.as_ref().unwrap();
        assert_eq!(arc.ballistics.style, 1);
        assert_eq!(arc.ballistics.gravity, 6);
        assert_eq!(arc.ballistics.speed_256, 0, "speed is solved at launch");
        // 2.7 * 256 = 691.2 → round → 691 (must not trunc to 2 cells first).
        assert_eq!(arc.ballistics.spread_256, 691);
        // PercentAtMax=.5 → 500 millipercent.
        assert_eq!(arc.ballistics.edge_1000, 500);
        assert!(!arc.ballistics.affects_allies);
        let mut anim = [0u8; 16];
        anim[..8].copy_from_slice(b"S_CLSN16");
        assert_eq!(arc.ballistics.anim, anim);
        // ROF / verses unchanged by ballistics parsing.
        assert_eq!(arc.rof, 40);
        assert_eq!(arc.verses, vec![1000]);

        let hom = rules.get("HOM").unwrap().primary.as_ref().unwrap();
        assert_eq!(hom.ballistics.style, 2);
        // 256 * 50 / 100 = 128
        assert_eq!(hom.ballistics.speed_256, 128);
        // Authored spreads above eight cells survive weapon and warhead parsing.
        assert_eq!(hom.ballistics.spread_256, 99 * 256);
        assert_eq!(rules.warhead(&hom.warhead).unwrap().spread_256, 99 * 256);
        // Empty PercentAtMax → default 1 → 1000.
        assert_eq!(hom.ballistics.edge_1000, 1000);
        assert!(hom.ballistics.affects_allies);
        let mut anim2 = [0u8; 16];
        anim2[..9].copy_from_slice(b"OK-Name_1");
        assert_eq!(hom.ballistics.anim, anim2);

        // CellSpread uses whole leptons. The fractional part is discarded.
        let frac3 = rules.get("FRAC3").unwrap().primary.as_ref().unwrap();
        assert_eq!(frac3.ballistics.spread_256, 76);
        assert_eq!(frac3.ballistics.edge_1000, 500);
        // .5 * 256 = 128.
        let frac5 = rules.get("FRAC5").unwrap().primary.as_ref().unwrap();
        assert_eq!(frac5.ballistics.spread_256, 128);

        assert_eq!(
            rules
                .get("INV")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .ballistics
                .style,
            0
        );
        assert_eq!(
            rules
                .get("LAS")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .ballistics
                .style,
            0
        );
        assert_eq!(
            rules
                .get("BOLT")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .ballistics
                .style,
            0
        );

        let bare = rules.get("BARE").unwrap().primary.as_ref().unwrap();
        assert_eq!(bare.ballistics, Ballistics::default());
    }

    #[test]
    fn ballistics_speed_clamp_and_malformed_warhead() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "FAST"), ("1", "SLOW"), ("2", "JUNK")],
            ),
            ("FAST", &[("Primary", "FastGun")]),
            ("SLOW", &[("Primary", "SlowGun")]),
            ("JUNK", &[("Primary", "JunkGun")]),
            (
                "FastGun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Speed", "200"),
                    ("Projectile", "Track"),
                    ("Warhead", "Weird"),
                ],
            ),
            (
                "SlowGun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Speed", "0"),
                    ("Projectile", "Track"),
                    ("Warhead", "Weird"),
                ],
            ),
            (
                "JunkGun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Speed", "not-a-speed"),
                    ("Projectile", "Track"),
                    ("Warhead", "Weird"),
                ],
            ),
            ("Track", &[("ROT", "1")]),
            (
                "Weird",
                &[
                    ("CellSpread", "nope"),
                    ("PercentAtMax", "NaN"),
                    ("AffectsAllies", "maybe"),
                    ("AnimList", "..,x.shp,"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);

        let fast = rules.get("FAST").unwrap().primary.as_ref().unwrap();
        assert_eq!(fast.ballistics.style, 2);
        assert_eq!(fast.ballistics.speed_256, 256);
        assert_eq!(fast.ballistics.spread_256, 0);
        // Malformed PercentAtMax falls back to default millipercent.
        assert_eq!(fast.ballistics.edge_1000, 1000);
        // Unrecognized AffectsAllies token keeps default true.
        assert!(fast.ballistics.affects_allies);
        assert_eq!(fast.ballistics.anim, [0u8; 16]);

        let slow = rules.get("SLOW").unwrap().primary.as_ref().unwrap();
        assert_eq!(slow.ballistics.style, 2);
        assert_eq!(slow.ballistics.speed_256, 1);

        let junk = rules.get("JUNK").unwrap().primary.as_ref().unwrap();
        assert_eq!(junk.ballistics.style, 2);
        assert_eq!(junk.ballistics.speed_256, 1);
    }

    #[test]
    fn special_mind_control_capacity_flags_and_non_mc() {
        let ini = sections(&[
            (
                "InfantryTypes",
                &[
                    ("0", "YURI"),
                    ("1", "MASTER"),
                    ("2", "GI"),
                    ("3", "ENG"),
                    ("4", "WEAK"),
                    ("5", "STRONG"),
                ],
            ),
            (
                "BuildingTypes",
                &[("0", "GAGAP"), ("1", "SHED"), ("2", "PLANT")],
            ),
            ("PLANT", &[("ImmuneToPsionics", "no")]),
            (
                "YURI",
                &[
                    ("Primary", "Psychic"),
                    ("ImmuneToPsionics", "yes"),
                    ("Powered", "yes"),
                ],
            ),
            (
                "MASTER",
                &[
                    ("Primary", "InfiniteWave"),
                    ("Engineer", "no"),
                    ("Capturable", "no"),
                ],
            ),
            ("GI", &[("Primary", "M1Carbine")]),
            (
                "ENG",
                &[
                    ("Engineer", "yes"),
                    ("NeedsEngineer", "yes"),
                    ("Primary", "none"),
                ],
            ),
            ("WEAK", &[("Primary", "TinyMC")]),
            ("STRONG", &[("Primary", "HugeMC")]),
            (
                "GAGAP",
                &[
                    ("Capturable", "yes"),
                    ("Powered", "1"),
                    ("ImmuneToPsionics", "true"),
                ],
            ),
            (
                "Psychic",
                &[
                    ("Damage", "3"),
                    ("Range", "7"),
                    ("ROF", "50"),
                    ("Warhead", "Controller"),
                ],
            ),
            (
                "InfiniteWave",
                &[
                    ("Damage", "1"),
                    ("Range", "8"),
                    ("ROF", "10"),
                    ("Warhead", "Controller"),
                    ("InfiniteMindControl", "yes"),
                ],
            ),
            (
                "M1Carbine",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                    ("InfiniteMindControl", "yes"),
                ],
            ),
            (
                "TinyMC",
                &[
                    ("Damage", "0"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Warhead", "Controller"),
                ],
            ),
            (
                "HugeMC",
                &[
                    ("Damage", "999"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Warhead", "Controller"),
                    ("InfiniteMindControl", "maybe"),
                ],
            ),
            ("Controller", &[("MindControl", "yes"), ("Verses", "100%")]),
            ("SA", &[("Verses", "100%"), ("MindControl", "no")]),
        ]);
        let rules = Rules::new(&ini);

        let yuri = rules.get("YURI").unwrap();
        assert_eq!(yuri.special.capacity, 3);
        assert!(!yuri.special.infinite);
        assert!(yuri.special.immune);
        assert!(yuri.special.powered);
        assert!(!yuri.special.engineer);
        assert!(!yuri.special.capturable);

        let master = rules.get("MASTER").unwrap();
        assert_eq!(master.special.capacity, 1);
        assert!(master.special.infinite);

        // Non-MC warhead: capacity stays 0 even if InfiniteMindControl is set.
        let gi = rules.get("GI").unwrap();
        assert_eq!(gi.special, Special::default());

        let eng = rules.get("ENG").unwrap();
        assert!(eng.special.engineer);
        assert_eq!(eng.special.capacity, 0);

        // Damage 0 → clamp to 1; oversized → byte maximum; bad InfiniteMindControl → false.
        assert_eq!(rules.get("WEAK").unwrap().special.capacity, 1);
        let strong = rules.get("STRONG").unwrap();
        assert_eq!(strong.special.capacity, u8::MAX);
        assert!(!strong.special.infinite);

        let gap = rules.get("GAGAP").unwrap();
        assert!(gap.special.capturable);
        assert!(gap.special.powered);
        assert!(gap.special.immune);
        assert_eq!(gap.special.capacity, 0);
        assert!(
            rules.get("SHED").unwrap().special.immune,
            "structures default to immune"
        );
        assert!(!rules.get("PLANT").unwrap().special.immune);
        assert!(!rules.get("GI").unwrap().special.immune);
    }

    #[test]
    fn deployment_delays_preserve_difficulty_order_and_zero() {
        let rows = |raw| {
            Rules::new(&sections(&[(
                "General",
                &[("AIAutoDeployFrameDelay", raw)],
            )]))
            .general
            .ai_auto_deploy_frames
        };
        assert_eq!(
            Rules::default().general.ai_auto_deploy_frames,
            [15, 25, 100]
        );
        assert_eq!(rows("3, 0, 71"), [3, 0, 71]);
        assert_eq!(rows("7,bad"), [7, 25, 100]);
    }

    #[test]
    fn primary_deployment_slot_distinguishes_direct_and_area_fire() {
        let mut ini = sections(&[
            ("InfantryTypes", &[("0", "GUARD")]),
            (
                "GUARD",
                &[
                    ("Primary", "P"),
                    ("Secondary", "S"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                    ("DeployFireWeapon", "0"),
                    ("UndeployDelay", "49"),
                    ("ImmuneToRadiation", "yes"),
                ],
            ),
            ("P", &[("Damage", "10"), ("ROF", "10"), ("Range", "4")]),
            ("S", &[("Damage", "20"), ("ROF", "20"), ("Range", "6")]),
        ]);
        let rules = Rules::new(&ini);
        let config = rules.get("GUARD").unwrap().infantry_deploy.unwrap();
        assert_eq!((config.weapon, config.undeploy_delay), (0, 49));
        assert!(config.immune_to_radiation);
        ini.get_mut("P")
            .unwrap()
            .push(("AreaFire".into(), "yes".into()));
        let rules = Rules::new(&ini);
        let unit = rules.get("GUARD").unwrap();
        assert!(!unit.brace && unit.infantry_deploy.is_none());
        assert_eq!(rules.abilities(unit.index).unwrap().area_deploy, Some(0));
    }

    #[test]
    fn brace_deploy_fire_infantry_and_rejections() {
        let ini = sections(&[
            (
                "InfantryTypes",
                &[
                    ("0", "GI"),
                    ("1", "ggi"),
                    ("2", "NOSEc"),
                    ("3", "MCUNIT"),
                    ("4", "DESO"),
                    ("5", "NODEP"),
                    ("6", "NOFIRE"),
                ],
            ),
            ("VehicleTypes", &[("0", "TANKDEP")]),
            // Deployer + DeployFire + both weapons → brace (case / bool tokens).
            (
                "GI",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "Para"),
                    ("Deployer", "YES"),
                    ("DeployFire", "1"),
                ],
            ),
            (
                "ggi",
                &[
                    ("Primary", "GuardianGun"),
                    ("Secondary", "GuardianFlak"),
                    ("Deployer", "true"),
                    ("DeployFire", "on"),
                ],
            ),
            // Has Deployer/DeployFire but Secondary=none → no brace.
            (
                "NOSEc",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "none"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            // Mind-control primary warhead → reject.
            (
                "MCUNIT",
                &[
                    ("Primary", "Psychic"),
                    ("Secondary", "Para"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            // Secondary AreaFire (RadEruptionWeapon-style) → reject.
            (
                "DESO",
                &[
                    ("Primary", "RadBeamWeapon"),
                    ("Secondary", "RadEruptionWeapon"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            (
                "NODEP",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "Para"),
                    ("Deployer", "no"),
                    ("DeployFire", "yes"),
                ],
            ),
            (
                "NOFIRE",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "Para"),
                    ("Deployer", "yes"),
                    ("DeployFire", "false"),
                ],
            ),
            // Non-infantry with the same flags → no brace.
            (
                "TANKDEP",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "Para"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            (
                "M60",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "Para",
                &[
                    ("Damage", "15"),
                    ("Range", "6"),
                    ("ROF", "40"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "GuardianGun",
                &[
                    ("Damage", "30"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "GuardianFlak",
                &[
                    ("Damage", "20"),
                    ("Range", "8"),
                    ("ROF", "15"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "Psychic",
                &[
                    ("Damage", "3"),
                    ("Range", "7"),
                    ("ROF", "50"),
                    ("Warhead", "Controller"),
                ],
            ),
            (
                "RadBeamWeapon",
                &[
                    ("Damage", "50"),
                    ("Range", "3"),
                    ("ROF", "50"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "RadEruptionWeapon",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "100"),
                    ("Warhead", "RadSite"),
                    ("AreaFire", "yes"),
                    ("RadLevel", "500"),
                    ("FireOnce", "no"),
                ],
            ),
            ("Controller", &[("MindControl", "yes"), ("Verses", "100%")]),
            ("SA", &[("Verses", "100%"), ("MindControl", "no")]),
            (
                "RadSite",
                &[
                    ("Verses", "100%"),
                    ("CellSpread", "3"),
                    ("Radiation", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);

        assert!(rules.get("GI").unwrap().brace);
        assert!(rules.get("GGI").unwrap().brace);
        for name in ["GI", "GGI"] {
            let config = rules.get(name).unwrap().infantry_deploy.unwrap();
            assert_eq!((config.weapon, config.undeploy_delay), (1, -1));
            assert!(!config.immune_to_radiation);
        }
        assert!(rules.get("DESO").unwrap().infantry_deploy.is_none());
        assert!(!rules.get("NOSEc").unwrap().brace);
        assert!(!rules.get("MCUNIT").unwrap().brace);
        assert!(!rules.get("DESO").unwrap().brace);
        assert!(!rules.get("NODEP").unwrap().brace);
        assert!(!rules.get("NOFIRE").unwrap().brace);
        assert!(!rules.get("TANKDEP").unwrap().brace);
        assert_eq!(rules.get("TANKDEP").unwrap().kind, 1);
        // AreaFire + RadLevel deploy profile (not brace).
        let deso = rules.rad_deploy_of("DESO").expect("rad deploy");
        assert_eq!(deso.level, 500);
        assert_eq!(deso.radius_256, 3 * 256 + 128);
        assert!(!deso.fire_once);
        assert!(rules.rad_deploy_of("GI").is_none());
        assert!(rules.rad_deploy_of("TANKDEP").is_none());
        // Deploy weapon omitted from hit slots so pulses are not double-applied.
        assert_eq!(rules.rad_hit_slots_of("DESO"), [None, None]);
    }

    #[test]
    fn weapon_rad_level_hit_slots_primary_secondary_and_zero_spread() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "RADGUN"), ("1", "NOSPREAD")]),
            (
                "RADGUN",
                &[
                    ("Primary", "RadPrimary"),
                    ("Secondary", "RadSecondary"),
                    ("Strength", "100"),
                ],
            ),
            (
                "NOSPREAD",
                &[("Primary", "RadNoSpread"), ("Strength", "100")],
            ),
            (
                "RadPrimary",
                &[
                    ("Damage", "20"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "RadWh"),
                    ("RadLevel", "80"),
                ],
            ),
            (
                "RadSecondary",
                &[
                    ("Damage", "10"),
                    ("Range", "4"),
                    ("ROF", "30"),
                    ("Warhead", "RadWhSmall"),
                    ("RadLevel", "40"),
                ],
            ),
            (
                "RadNoSpread",
                &[
                    ("Damage", "5"),
                    ("Range", "3"),
                    ("ROF", "40"),
                    ("Warhead", "SA"),
                    ("RadLevel", "99"),
                ],
            ),
            ("RadWh", &[("Verses", "100%"), ("CellSpread", "1.5")]),
            ("RadWhSmall", &[("Verses", "100%"), ("CellSpread", "0.3")]),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let slots = rules.rad_hit_slots_of("RADGUN");
        assert_eq!(
            slots[0],
            Some(RadHitSpec {
                level: 80,
                radius_256: 384
            })
        );
        assert_eq!(
            slots[1],
            Some(RadHitSpec {
                level: 40,
                radius_256: 128
            })
        );
        assert_eq!(
            rules.rad_hit_slots_of("NOSPREAD"),
            [
                Some(RadHitSpec {
                    level: 99,
                    radius_256: 128
                }),
                None
            ]
        );
        assert!(rules.rad_deploy_of("RADGUN").is_none());
    }

    #[test]
    fn brace_rejects_secondary_mind_control_and_area_fire_case() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "SECMC"), ("1", "AREACASE")]),
            (
                "SECMC",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "PsiGun"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            (
                "AREACASE",
                &[
                    ("Primary", "M60"),
                    ("Secondary", "AreaGun"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            (
                "M60",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "PsiGun",
                &[
                    ("Damage", "2"),
                    ("Range", "5"),
                    ("ROF", "40"),
                    ("Warhead", "Controller"),
                ],
            ),
            // AreaFire case / alt bool token must still reject.
            (
                "AreaGun",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "10"),
                    ("Warhead", "SA"),
                    ("areafire", "TRUE"),
                ],
            ),
            ("Controller", &[("MindControl", "YES"), ("Verses", "100%")]),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        assert!(!rules.get("SECMC").unwrap().brace);
        assert!(!rules.get("AREACASE").unwrap().brace);
    }

    #[test]
    fn overload_defaults_partial_and_malformed() {
        // Missing CombatDamage → stock defaults.
        let bare = Rules::new(&sections(&[("InfantryTypes", &[("0", "E1")]), ("E1", &[])]));
        assert_eq!(bare.overload.count, DEFAULT_OVERLOAD_COUNT);
        assert_eq!(bare.overload.damage, DEFAULT_OVERLOAD_DAMAGE);
        assert_eq!(bare.overload.frames, DEFAULT_OVERLOAD_FRAMES);

        let custom = Rules::new(&sections(&[(
            "CombatDamage",
            &[
                ("OverloadCount", "1,2,3,4"),
                ("OverloadDamage", "10,20,30,40"),
                ("OverloadFrames", "5,15,25,35"),
            ],
        )]));
        assert_eq!(custom.overload.count, [1, 2, 3, 4]);
        assert_eq!(custom.overload.damage, [10, 20, 30, 40]);
        assert_eq!(custom.overload.frames, [5, 15, 25, 35]);

        // Partial list keeps trailing defaults; bad tokens keep that slot's default.
        let partial = Rules::new(&sections(&[(
            "CombatDamage",
            &[
                ("OverloadCount", "7,8"),
                ("OverloadDamage", "bad,11,12"),
                ("OverloadFrames", "9,nope,11,12,99,100"),
            ],
        )]));
        assert_eq!(partial.overload.count, [7, 8, 10, 50]);
        assert_eq!(partial.overload.damage, [0, 11, 12, 500]);
        assert_eq!(partial.overload.frames, [9, 60, 11, 12]);

        // Empty keys / non-finite → full defaults for that array.
        let junk = Rules::new(&sections(&[(
            "CombatDamage",
            &[
                ("OverloadCount", ""),
                ("OverloadDamage", "1e309,NaN"),
                ("OverloadFrames", ",,"),
            ],
        )]));
        assert_eq!(junk.overload.count, DEFAULT_OVERLOAD_COUNT);
        assert_eq!(junk.overload.damage, DEFAULT_OVERLOAD_DAMAGE);
        assert_eq!(junk.overload.frames, DEFAULT_OVERLOAD_FRAMES);

        assert_eq!(
            Rules::default().overload,
            Overload {
                count: DEFAULT_OVERLOAD_COUNT,
                damage: DEFAULT_OVERLOAD_DAMAGE,
                frames: DEFAULT_OVERLOAD_FRAMES,
            }
        );
    }

    #[test]
    fn burst_and_burst_delay_csv_on_weapons() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "BURSTER"), ("1", "CLAMP"), ("2", "BARE")],
            ),
            (
                "BURSTER",
                &[
                    ("Primary", "DoubleTap"),
                    ("Secondary", "Single"),
                    ("BurstDelay", "3,7,9"),
                ],
            ),
            (
                "CLAMP",
                &[
                    ("Primary", "HugeBurst"),
                    ("BurstDelay", "1,2,3,4,5,6,7,8,9"),
                ],
            ),
            ("BARE", &[("Primary", "Plain")]),
            (
                "DoubleTap",
                &[
                    ("Damage", "10"),
                    ("Range", "4"),
                    ("ROF", "30"),
                    ("Warhead", "SA"),
                    ("Burst", "2"),
                ],
            ),
            (
                "Single",
                &[
                    ("Damage", "5"),
                    ("Range", "3"),
                    ("ROF", "15"),
                    ("Warhead", "SA"),
                    ("Burst", "1"),
                ],
            ),
            (
                "HugeBurst",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                    ("Burst", "99"),
                ],
            ),
            (
                "Plain",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);

        let burster = rules.get("BURSTER").unwrap();
        let primary = burster.primary.as_ref().unwrap();
        assert_eq!(primary.ballistics.burst, 2);
        assert_eq!(primary.ballistics.burst_delays, [3, 7, 9, 0, 0, 0, 0]);
        let secondary = burster.secondary.as_ref().unwrap();
        assert_eq!(secondary.ballistics.burst, 1);
        assert_eq!(secondary.ballistics.burst_delays, [3, 7, 9, 0, 0, 0, 0]);

        let clamp = rules.get("CLAMP").unwrap().primary.as_ref().unwrap();
        assert_eq!(clamp.ballistics.burst, 99);
        assert_eq!(&*rules.get("CLAMP").unwrap().burst_tail, &[8, 9]);
        assert_eq!(clamp.ballistics.burst_delays, [1, 2, 3, 4, 5, 6, 7]);

        let bare = rules.get("BARE").unwrap().primary.as_ref().unwrap();
        assert_eq!(bare.ballistics.burst, 0);
        assert_eq!(bare.ballistics.burst_delays, [0u8; 7]);
        assert!(rules.get("BARE").unwrap().spin.is_none());
    }

    #[test]
    fn numbered_unit_delays_override_only_their_own_gaps_in_each_slot() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "SALVO")]),
            (
                "SALVO",
                &[
                    ("Primary", "Gun"),
                    ("Secondary", "Gun"),
                    ("ElitePrimary", "Gun"),
                    ("BurstDelay", "2,2,2,2,5,6,7,8,9"),
                    ("BurstDelay0", "3"),
                    ("burstdelay1", "7"),
                    ("BurstDelay2", "0"),
                    ("BurstDelay3", "-1"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "10"),
                    ("Range", "4"),
                    ("ROF", "30"),
                    ("Burst", "10"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let unit = rules.get("SALVO").unwrap();
        let abilities = rules.abilities(unit.index).unwrap();
        for weapon in [
            &unit.primary,
            &unit.secondary,
            &abilities.elite_primary_weapon,
        ] {
            let ballistics = weapon.as_ref().unwrap().ballistics;
            assert_eq!(ballistics.burst_delays, [3, 7, 1, 0, 5, 6, 7]);
        }
        assert_eq!(&*unit.burst_tail, &[8, 9]);
    }

    #[test]
    fn yaggun_numbered_weapons_three_stages_without_primary() {
        // YAGGUN-style: no Primary/Secondary, Weapon1..6 + Stage 200/400/600.
        let ini = sections(&[
            ("BuildingTypes", &[("0", "YAGGUN")]),
            (
                "YAGGUN",
                &[
                    ("IsGattling", "yes"),
                    ("TurretAnimIsVoxel", "true"),
                    ("TurretAnimY", "15"),
                    ("PrimaryFireFLH", "150,60,200"),
                    ("SecondaryFireFLH", "150,-60,200"),
                    ("WeaponCount", "6"),
                    ("WeaponStages", "3"),
                    ("Weapon1", "AGGun1"),
                    ("Weapon2", "AGGun1A"),
                    ("Weapon3", "AGGun2"),
                    ("Weapon4", "AGGun2A"),
                    ("Weapon5", "AGGun3"),
                    ("Weapon6", "AGGun3A"),
                    ("Stage1", "200"),
                    ("Stage2", "400"),
                    ("Stage3", "600"),
                    ("RateUp", "2"),
                    ("RateDown", "1"),
                    ("Primary", "none"),
                    ("Secondary", "none"),
                ],
            ),
            (
                "AGGun1",
                &[
                    ("Damage", "20"),
                    ("Range", "6"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                    ("Burst", "2"),
                ],
            ),
            (
                "AGGun1A",
                &[
                    ("Damage", "15"),
                    ("Range", "6"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "AGGun2",
                &[
                    ("Damage", "25"),
                    ("Range", "6"),
                    ("ROF", "15"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "AGGun2A",
                &[
                    ("Damage", "18"),
                    ("Range", "6"),
                    ("ROF", "15"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "AGGun3",
                &[
                    ("Damage", "30"),
                    ("Range", "6"),
                    ("ROF", "10"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "AGGun3A",
                &[
                    ("Damage", "22"),
                    ("Range", "6"),
                    ("ROF", "10"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let gun = rules.get("YAGGUN").unwrap();
        let spin = gun.spin.as_ref().expect("yaggun spin");
        assert_eq!(spin.stages.len(), 3);
        for (_, ground, air) in &spin.stages {
            assert!(ground.ballistics.mount.voxel && air.ballistics.mount.voxel);
            assert_eq!(ground.ballistics.mount.turret_xy, [0, 15]);
            assert_eq!(ground.ballistics.mount.flh, [150, 60, 200]);
            assert_eq!(air.ballistics.mount.flh, [150, -60, 200]);
        }
        assert_eq!(spin.up, 2);
        assert_eq!(spin.down, 1);
        assert_eq!(spin.stages[0].0, 200);
        assert_eq!(spin.stages[1].0, 400);
        assert_eq!(spin.stages[2].0, 600);
        assert_eq!(spin.stages[0].1.damage, 20);
        assert_eq!(spin.stages[0].2.damage, 15);
        assert_eq!(spin.stages[2].1.damage, 30);
        // Active primary/secondary are the first numbered pair.
        assert_eq!(gun.primary.as_ref().unwrap().damage, 20);
        assert_eq!(gun.secondary.as_ref().unwrap().damage, 15);
        assert_eq!(gun.primary.as_ref().unwrap().ballistics.burst, 2);
    }

    #[test]
    fn ytnk_prefers_numbered_weapons_over_primary_secondary() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "YTNK")]),
            (
                "YTNK",
                &[
                    ("IsGattling", "YES"),
                    ("WeaponCount", "4"),
                    ("WeaponStages", "2"),
                    ("Primary", "LegacyGun"),
                    ("Secondary", "LegacyAir"),
                    ("Weapon1", "TankGun1"),
                    ("Weapon2", "TankGun1A"),
                    ("Weapon3", "TankGun2"),
                    ("Weapon4", "TankGun2A"),
                    ("Stage1", "100"),
                    ("Stage2", "300"),
                    ("RateUp", "1"),
                    ("RateDown", "2"),
                    ("BurstDelay", "3"),
                ],
            ),
            (
                "LegacyGun",
                &[
                    ("Damage", "99"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "LegacyAir",
                &[
                    ("Damage", "88"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "TankGun1",
                &[
                    ("Damage", "40"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                    ("Burst", "2"),
                ],
            ),
            (
                "TankGun1A",
                &[
                    ("Damage", "30"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "TankGun2",
                &[
                    ("Damage", "50"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "TankGun2A",
                &[
                    ("Damage", "35"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let tank = rules.get("YTNK").unwrap();
        let spin = tank.spin.as_ref().expect("ytnk spin");
        assert_eq!(spin.stages.len(), 2);
        assert_eq!(spin.stages[0].1.damage, 40);
        assert_eq!(spin.stages[0].2.damage, 30);
        assert_eq!(spin.stages[1].0, 300);
        // Numbered pair wins over Primary/Secondary names.
        assert_eq!(tank.primary.as_ref().unwrap().damage, 40);
        assert_eq!(tank.secondary.as_ref().unwrap().damage, 30);
        assert_ne!(tank.primary.as_ref().unwrap().damage, 99);
        assert_eq!(tank.primary.as_ref().unwrap().ballistics.burst_delays[0], 3);
        assert_eq!(tank.primary.as_ref().unwrap().ballistics.burst, 2);
    }

    #[test]
    fn gattling_bad_or_non_increasing_falls_back_to_ordinary_weapons() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[
                    ("0", "BADSTAGE"),
                    ("1", "ONESLOT"),
                    ("2", "MISSING"),
                    ("3", "NOFLAG"),
                ],
            ),
            (
                "BADSTAGE",
                &[
                    ("IsGattling", "yes"),
                    ("WeaponCount", "4"),
                    ("WeaponStages", "2"),
                    ("Primary", "OrdGun"),
                    ("Secondary", "OrdAir"),
                    ("Weapon1", "G1"),
                    ("Weapon2", "G1A"),
                    ("Weapon3", "G2"),
                    ("Weapon4", "G2A"),
                    ("Stage1", "400"),
                    ("Stage2", "200"),
                ],
            ),
            (
                "ONESLOT",
                &[
                    ("IsGattling", "yes"),
                    ("WeaponCount", "2"),
                    ("WeaponStages", "1"),
                    ("Primary", "OrdGun"),
                    ("Weapon1", "G1"),
                    ("Weapon2", "G1A"),
                    ("Stage1", "100"),
                ],
            ),
            (
                "MISSING",
                &[
                    ("IsGattling", "yes"),
                    ("WeaponCount", "4"),
                    ("WeaponStages", "2"),
                    ("Primary", "OrdGun"),
                    ("Weapon1", "G1"),
                    ("Weapon2", "none"),
                    ("Weapon3", "G2"),
                    ("Weapon4", "G2A"),
                    ("Stage1", "100"),
                    ("Stage2", "200"),
                ],
            ),
            (
                "NOFLAG",
                &[
                    ("WeaponCount", "4"),
                    ("WeaponStages", "2"),
                    ("Primary", "OrdGun"),
                    ("Weapon1", "G1"),
                    ("Weapon2", "G1A"),
                    ("Weapon3", "G2"),
                    ("Weapon4", "G2A"),
                    ("Stage1", "100"),
                    ("Stage2", "200"),
                ],
            ),
            (
                "OrdGun",
                &[
                    ("Damage", "11"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "OrdAir",
                &[
                    ("Damage", "12"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "G1",
                &[
                    ("Damage", "21"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "G1A",
                &[
                    ("Damage", "22"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "G2",
                &[
                    ("Damage", "23"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "G2A",
                &[
                    ("Damage", "24"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);

        let bad = rules.get("BADSTAGE").unwrap();
        assert!(bad.spin.is_none());
        assert_eq!(bad.primary.as_ref().unwrap().damage, 11);
        assert_eq!(bad.secondary.as_ref().unwrap().damage, 12);

        assert!(rules.get("ONESLOT").unwrap().spin.is_none());
        assert_eq!(
            rules
                .get("ONESLOT")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .damage,
            11
        );

        assert!(rules.get("MISSING").unwrap().spin.is_none());
        assert_eq!(
            rules
                .get("MISSING")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .damage,
            11
        );

        assert!(rules.get("NOFLAG").unwrap().spin.is_none());
        assert_eq!(
            rules
                .get("NOFLAG")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .damage,
            11
        );
    }

    #[test]
    fn gattling_extra_stages_and_rate_defaults() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "OCTO")]),
            (
                "OCTO",
                &[
                    ("IsGattling", "true"),
                    ("WeaponCount", "20"),
                    ("WeaponStages", "9"),
                    ("RateUp", ""),
                    ("RateDown", "bad"),
                    ("Weapon1", "W1"),
                    ("Weapon2", "W2"),
                    ("Weapon3", "W3"),
                    ("Weapon4", "W4"),
                    ("Weapon5", "W5"),
                    ("Weapon6", "W6"),
                    ("Weapon7", "W7"),
                    ("Weapon8", "W8"),
                    ("Weapon9", "W9"),
                    ("Weapon10", "W10"),
                    ("Weapon11", "W11"),
                    ("Weapon12", "W12"),
                    ("Weapon13", "W13"),
                    ("Weapon14", "W14"),
                    ("Weapon15", "W15"),
                    ("Weapon16", "W16"),
                    ("Weapon17", "W1"),
                    ("Weapon18", "W2"),
                    ("Stage1", "10"),
                    ("Stage2", "20"),
                    ("Stage3", "30"),
                    ("Stage4", "40"),
                    ("Stage5", "50"),
                    ("Stage6", "60"),
                    ("Stage7", "70"),
                    ("Stage8", "80"),
                    ("Stage9", "90"),
                ],
            ),
            (
                "W1",
                &[
                    ("Damage", "1"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W2",
                &[
                    ("Damage", "2"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W3",
                &[
                    ("Damage", "3"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W4",
                &[
                    ("Damage", "4"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W5",
                &[
                    ("Damage", "5"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W6",
                &[
                    ("Damage", "6"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W7",
                &[
                    ("Damage", "7"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W8",
                &[
                    ("Damage", "8"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W9",
                &[
                    ("Damage", "9"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W10",
                &[
                    ("Damage", "10"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W11",
                &[
                    ("Damage", "11"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W12",
                &[
                    ("Damage", "12"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W13",
                &[
                    ("Damage", "13"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W14",
                &[
                    ("Damage", "14"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W15",
                &[
                    ("Damage", "15"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "W16",
                &[
                    ("Damage", "16"),
                    ("Range", "1"),
                    ("ROF", "1"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let octo = rules.get("OCTO").unwrap();
        let spin = octo.spin.as_ref().expect("9-stage spin");
        assert_eq!(spin.stages.len(), 9);
        assert_eq!(spin.stages[8].2.damage, 2);
        assert_eq!(spin.stages[7].0, 80);
        assert_eq!(spin.stages[7].1.damage, 15);
        assert_eq!(spin.stages[7].2.damage, 16);
        assert_eq!(spin.up, 0);
        assert_eq!(spin.down, 0);
        assert_eq!(octo.primary.as_ref().unwrap().damage, 1);
        assert_eq!(octo.secondary.as_ref().unwrap().damage, 2);
    }

    #[test]
    fn quarters_shelter_capacity_fire_and_condition_red() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[("0", "CIVH"), ("1", "BAD"), ("2", "NOFIRE")],
            ),
            (
                "CIVH",
                &[
                    ("CanBeOccupied", "yes"),
                    ("MaxNumberOccupants", "10"),
                    ("Strength", "400"),
                ],
            ),
            (
                "BAD",
                &[
                    ("CanBeOccupied", "yes"),
                    ("MaxNumberOccupants", "0"),
                    ("Strength", "100"),
                ],
            ),
            (
                "NOFIRE",
                &[
                    ("CanBeOccupied", "yes"),
                    ("MaxNumberOccupants", "5"),
                    ("CanOccupyFire", "no"),
                    ("Strength", "100"),
                ],
            ),
            ("AudioVisual", &[("ConditionRed", "40%")]),
        ]);
        let rules = Rules::new(&ini);
        let civ = rules.get("CIVH").unwrap();
        assert_eq!(civ.quarters.capacity, 10);
        assert!(!civ.quarters.building_reports);
        let base = Rules::for_session(&ini, false, true);
        assert!(base.get("CIVH").unwrap().quarters.building_reports);
        assert!(civ.quarters.can_fire); // missing CanOccupyFire → RA2
        assert_eq!(civ.quarters.red_percent, 40);
        assert!(!civ.quarters.occupier);
        assert!(civ.quarters.weapon.is_none());

        assert_eq!(
            rules.get("BAD").unwrap().quarters,
            Quarters {
                repairable: true,
                ..Quarters::default()
            }
        );
        let nofire = rules.get("NOFIRE").unwrap();
        assert_eq!(nofire.quarters.capacity, 5);
        assert!(!nofire.quarters.can_fire);
        assert_eq!(nofire.quarters.red_percent, 40);
    }

    #[test]
    fn quarters_occupier_prefers_occupy_weapon_and_combat_damage() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "GI"), ("1", "E1")]),
            (
                "GI",
                &[
                    ("Occupier", "yes"),
                    ("OccupyWeapon", "Para"),
                    ("Primary", "M1"),
                    ("Strength", "125"),
                ],
            ),
            (
                "E1",
                &[("Occupier", "yes"), ("Primary", "M1"), ("Strength", "125")],
            ),
            (
                "Para",
                &[
                    ("Damage", "20"),
                    ("Range", "3"),
                    ("ROF", "40"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "M1",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%,50%")]),
            (
                "CombatDamage",
                &[
                    ("OccupyWeaponRange", "7"),
                    ("OccupyDamageMultiplier", "2"),
                    ("OccupyROFMultiplier", "2"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let gi = rules.get("GI").unwrap();
        assert!(gi.quarters.occupier);
        let w = gi.quarters.weapon.as_ref().unwrap();
        assert_eq!(w.damage, 40); // 20 * 2
        assert_eq!(w.range_256, 7 * 256);
        assert_eq!(w.rof, 40); // live occupancy is applied at release
        assert_eq!(w.verses[0], 1000);
        assert_eq!(w.verses[1], 500);

        let e1 = rules.get("E1").unwrap();
        let pw = e1.quarters.weapon.as_ref().unwrap();
        assert_eq!(pw.damage, 50); // Primary 25 * 2
        assert_eq!(pw.rof, 20);
    }

    #[test]
    fn quarters_defaults_and_non_infantry_occupier() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "DOG")]),
            ("VehicleTypes", &[("0", "MTNK")]),
            ("BuildingTypes", &[("0", "GAPILE")]),
            ("DOG", &[("Strength", "50"), ("Primary", "none")]),
            (
                "MTNK",
                &[
                    ("Occupier", "yes"),
                    ("Strength", "300"),
                    ("Primary", "120mm"),
                ],
            ),
            (
                "GAPILE",
                &[("Strength", "1000"), ("Factory", "InfantryType")],
            ),
            (
                "120mm",
                &[
                    ("Damage", "100"),
                    ("Range", "5"),
                    ("ROF", "50"),
                    ("Warhead", "AP"),
                ],
            ),
            ("AP", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        assert_eq!(rules.get("DOG").unwrap().quarters, Quarters::default());
        assert_eq!(rules.get("MTNK").unwrap().quarters, Quarters::default());
        assert_eq!(
            rules.get("GAPILE").unwrap().quarters,
            Quarters {
                repairable: true,
                ..Quarters::default()
            }
        );
        // Missing AudioVisual.ConditionRed → default 25 on a valid shelter.
        let shelter = sections(&[
            ("BuildingTypes", &[("0", "CABIN")]),
            (
                "CABIN",
                &[
                    ("CanBeOccupied", "yes"),
                    ("MaxNumberOccupants", "5"),
                    ("Strength", "200"),
                ],
            ),
        ]);
        assert_eq!(
            Rules::new(&shelter)
                .get("CABIN")
                .unwrap()
                .quarters
                .red_percent,
            25
        );
    }

    #[test]
    fn prod_gates_stolen_houses_and_build_limit() {
        let ini = sections(&[
            ("Countries", &[("0", "Americans"), ("1", "Russians")]),
            (
                "Americans",
                &[("Name", "Americans"), ("Side", "GDI"), ("Multiplay", "yes")],
            ),
            (
                "Russians",
                &[("Name", "Russians"), ("Side", "Nod"), ("Multiplay", "yes")],
            ),
            (
                "InfantryTypes",
                &[("0", "SEAL"), ("1", "DESO"), ("2", "E1")],
            ),
            (
                "SEAL",
                &[
                    ("Strength", "100"),
                    ("Owner", "Americans"),
                    ("TechLevel", "9"),
                    ("RequiresStolenSovietTech", "yes"),
                    ("RequiredHouses", "Americans"),
                    ("BuildLimit", "1"),
                ],
            ),
            (
                "DESO",
                &[
                    ("Strength", "100"),
                    ("Owner", "Russians"),
                    ("TechLevel", "9"),
                    ("ForbiddenHouses", "Americans"),
                    ("BuildLimit", "0"),
                ],
            ),
            (
                "E1",
                &[
                    ("Strength", "100"),
                    ("Owner", "Americans,Russians"),
                    ("TechLevel", "1"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let seal = rules.get("SEAL").unwrap();
        assert_eq!(rules.build_limit_of(seal), 1);
        assert!(!rules.meets_stolen_tech(seal, 0));
        assert!(rules.meets_stolen_tech(seal, STOLEN_SOVIET));
        assert!(rules.available_to_country(seal, Some("Americans")));
        assert!(!rules.available_to_country(seal, Some("Russians")));

        let deso = rules.get("DESO").unwrap();
        assert_eq!(rules.build_limit_of(deso), 0);
        assert!(!rules.available_to_country(deso, Some("Americans")));
        assert!(rules.available_to_country(deso, Some("Russians")));

        let e1 = rules.get("E1").unwrap();
        assert_eq!(rules.build_limit_of(e1), i32::MAX);
        assert!(rules.meets_stolen_tech(e1, 0));
    }

    #[test]
    fn fractional_dive_delay_and_submerged_sonic_weapon_are_bound_together() {
        let ini = sections(&[
            ("General", &[("CloakDelay", ".02")]),
            ("VehicleTypes", &[("0", "SWIM")]),
            (
                "SWIM",
                &[
                    ("Strength", "120"),
                    ("Naval", "yes"),
                    ("Underwater", "yes"),
                    ("Primary", "Pulse"),
                ],
            ),
            (
                "Pulse",
                &[
                    ("Damage", "4"),
                    ("Range", "6"),
                    ("ROF", "120"),
                    ("Warhead", "Wave"),
                    ("AmbientDamage", "10"),
                    ("DecloakToFire", "no"),
                    ("IsSonic", "yes"),
                ],
            ),
            ("Wave", &[("Sonic", "yes"), ("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let u = rules.get("SWIM").unwrap();
        assert_eq!(u.naval.dive_cd, 0);
        assert_eq!(rules.general.cloak_delay, 18);
        let gun = u.primary.as_ref().unwrap().ballistics;
        assert_eq!(gun.sonic_damage, Some(10));
        assert!(gun.silent_fire);
    }

    #[test]
    fn sinking_uses_type_and_weight_even_when_a_submarine_surfaces() {
        let ini = sections(&[
            ("General", &[("ShipSinkingWeight", "2.75")]),
            (
                "VehicleTypes",
                &[
                    ("0", "HULL"),
                    ("1", "LIGHT"),
                    ("2", "DIVER"),
                    ("3", "ANIMAL"),
                ],
            ),
            ("HULL", &[("Naval", "yes"), ("Weight", "2.75")]),
            ("LIGHT", &[("Naval", "yes"), ("Weight", "2.74")]),
            (
                "DIVER",
                &[("Naval", "yes"), ("Weight", "4"), ("Underwater", "yes")],
            ),
            (
                "ANIMAL",
                &[("Naval", "yes"), ("Weight", "4"), ("Organic", "yes")],
            ),
        ]);
        let rules = Rules::new(&ini);
        assert!(rules.get("HULL").unwrap().naval.sinks_on_water);
        assert!(!rules.get("DIVER").unwrap().naval.underwater);
        for id in ["LIGHT", "DIVER", "ANIMAL"] {
            assert!(!rules.get(id).unwrap().naval.sinks_on_water, "{id}");
        }
    }

    #[test]
    fn naval_profile_parses_land_sea_flags_and_promotion() {
        let ini = sections(&[
            (
                "InfantryTypes",
                &[("0", "L2"), ("1", "SPAWN"), ("2", "BARE")],
            ),
            ("VehicleTypes", &[("0", "SUB"), ("1", "ORG"), ("2", "SEC")]),
            ("BuildingTypes", &[("0", "FLOATB")]),
            (
                "L2",
                &[
                    ("Strength", "100"),
                    ("LandTargeting", "2"),
                    ("NavalTargeting", "5"),
                    ("Primary", "Gun"),
                    ("Secondary", "Gun"),
                ],
            ),
            (
                "SPAWN",
                &[
                    ("Strength", "100"),
                    ("LandTargeting", "0"),
                    ("NavalTargeting", "1"),
                    ("Spawned", "yes"),
                    ("Primary", "Gun"),
                    ("Secondary", "Gun"),
                ],
            ),
            ("BARE", &[("Strength", "50")]),
            (
                "SUB",
                &[
                    ("Strength", "400"),
                    ("Naval", "yes"),
                    ("Underwater", "yes"),
                    ("NavalTargeting", "9"),
                    ("LandTargeting", "7"),
                    ("Primary", "Gun"),
                ],
            ),
            (
                "ORG",
                &[
                    ("Strength", "400"),
                    ("Naval", "yes"),
                    ("Organic", "yes"),
                    ("Unnatural", "yes"),
                    ("Primary", "Gun"),
                ],
            ),
            (
                "SEC",
                &[
                    ("Strength", "200"),
                    ("Secondary", "Gun"),
                    ("NavalTargeting", "4"),
                ],
            ),
            (
                "FLOATB",
                &[
                    ("Strength", "800"),
                    ("Naval", "yes"),
                    ("SpeedType", "Float"),
                    ("Primary", "none"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "10"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);

        let l2 = rules.get("L2").unwrap();
        assert_eq!(l2.naval.land, 2);
        assert_eq!(l2.naval.sea, 5);
        assert!(!l2.naval.promoted);
        assert!(!l2.naval.spawned);

        let spawn = rules.get("SPAWN").unwrap();
        assert!(spawn.naval.spawned);
        assert_eq!(spawn.naval.sea, 1);

        assert_eq!(rules.get("BARE").unwrap().naval, NavalProfile::default());

        let sub = rules.get("SUB").unwrap();
        assert!(sub.naval.naval);
        // Naval+Underwater → dynamic dive; starts surfaced (baseline Submergible isActive=false).
        assert!(sub.naval.underwater_type);
        assert!(!sub.naval.underwater);
        assert_eq!(sub.naval.cloaking_speed, 7);
        assert!(sub.naval.dive_enabled());
        // Out-of-range LandTargeting / NavalTargeting clamp into 0..=2 / 0..=7.
        assert_eq!(sub.naval.land, 2);
        assert_eq!(sub.naval.sea, 7);

        let org = rules.get("ORG").unwrap();
        assert!(org.naval.organic);
        assert!(org.naval.unnatural);
        assert!(org.naval.naval);

        let sec = rules.get("SEC").unwrap();
        assert!(sec.naval.promoted);
        assert!(sec.primary.is_none());
        assert!(sec.secondary.is_some());
        assert_eq!(sec.naval.sea, 4);

        let floatb = rules.get("FLOATB").unwrap();
        assert!(floatb.naval.floats);
        assert!(floatb.naval.naval);
        assert!(!floatb.naval.promoted);
    }

    #[test]
    fn search_traits_and_unsellable_from_ini_flags() {
        let ini = sections(&[
            (
                "InfantryTypes",
                &[("0", "BARE"), ("1", "LEGNO"), ("2", "INSIG")],
            ),
            ("VehicleTypes", &[("0", "LOWTH"), ("1", "UNSELL")]),
            (
                "BuildingTypes",
                &[
                    ("0", "STATUE"),
                    ("1", "PLANT"),
                    ("2", "BUNKER"),
                    ("3", "TOWER"),
                    ("4", "FOLDED"),
                    ("5", "FENCE"),
                    ("6", "LAMP"),
                ],
            ),
            (
                "GUN",
                &[
                    ("Damage", "10"),
                    ("ROF", "20"),
                    ("Range", "5"),
                    ("Warhead", "AP"),
                ],
            ),
            (
                "AP",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
            ("BARE", &[("Strength", "100")]),
            ("LEGNO", &[("legaltarget", "No")]),
            ("INSIG", &[("INSIGNIFICANT", "YES")]),
            ("LOWTH", &[("ThreatPosed", "0")]),
            ("STATUE", &[("Primary", "GUN")]),
            ("PLANT", &[("ThreatPosed", "1")]),
            ("BUNKER", &[("ThreatPosed", "0"), ("Primary", "GUN")]),
            ("TOWER", &[("ThreatPosed", "1"), ("Primary", "GUN")]),
            (
                "FOLDED",
                &[("UndeploysInto", "LOWTH"), ("Foundation", "1x1")],
            ),
            ("FENCE", &[("Wall", "yes")]),
            ("LAMP", &[("InvisibleInGame", "yes")]),
            ("UNSELL", &[("Unsellable", "yes")]),
        ]);
        let rules = Rules::new(&ini);
        let read = |id: &str| {
            let t = rules.get(id).unwrap().search;
            (t.barred, t.insignificant, t.harmless)
        };
        assert_eq!(read("BARE"), (false, false, false));
        assert_eq!(read("LEGNO"), (true, false, false));
        assert_eq!(read("INSIG"), (false, true, false));
        // The threat rule covers buildings only, and a missing threat is zero.
        assert_eq!(read("LOWTH"), (false, false, false));
        for harmless in ["STATUE", "PLANT", "BUNKER"] {
            assert_eq!(read(harmless), (false, false, true), "{harmless}");
        }
        assert_eq!(read("TOWER"), (false, false, false));
        assert_eq!(read("FOLDED"), (false, false, false));
        assert_eq!(read("FENCE"), (true, false, true));
        assert_eq!(read("LAMP"), (true, false, true));

        assert!(!rules.get("BARE").unwrap().unsellable);
        assert!(rules.get("UNSELL").unwrap().unsellable);
    }

    #[test]
    fn c4_delay_and_can_c4_from_ini() {
        let ini = sections(&[
            (
                "InfantryTypes",
                &[("0", "SEAL"), ("1", "TANY"), ("2", "E1")],
            ),
            ("VehicleTypes", &[("0", "TANK")]),
            (
                "BuildingTypes",
                &[
                    ("0", "GAPILE"),
                    ("1", "WALL"),
                    ("2", "INVIS"),
                    ("3", "IMMUNE"),
                    ("4", "NOC4"),
                ],
            ),
            ("CombatDamage", &[("C4Delay", ".03")]),
            (
                "SEAL",
                &[("C4", "yes"), ("Strength", "100"), ("CloseRange", "yes")],
            ),
            ("TANY", &[("C4", "yes"), ("Strength", "125")]),
            ("E1", &[("Strength", "125")]),
            ("TANK", &[("C4", "yes"), ("Strength", "300")]),
            ("GAPILE", &[("Strength", "1000")]),
            ("WALL", &[("Wall", "yes"), ("Strength", "100")]),
            ("INVIS", &[("InvisibleInGame", "yes"), ("Strength", "100")]),
            (
                "IMMUNE",
                &[("Immune", "yes"), ("CanC4", "yes"), ("Strength", "100")],
            ),
            ("NOC4", &[("CanC4", "no"), ("Strength", "100")]),
        ]);
        let rules = Rules::new(&ini);

        // .03 minutes × 900 → 27 ticks; C4 infantry only.
        assert_eq!(rules.get("SEAL").unwrap().c4_delay, Some(27));
        assert!(rules.get("SEAL").unwrap().close_range);
        assert!(!rules.get("E1").unwrap().close_range);
        assert!(!rules.get("SEAL").unwrap().can_c4);
        assert_eq!(rules.get("TANY").unwrap().c4_delay, Some(27));
        assert_eq!(rules.get("E1").unwrap().c4_delay, None);
        assert!(!rules.get("E1").unwrap().can_c4);

        // Vehicle C4=yes does not grant delay; can_c4 stays false.
        assert_eq!(rules.get("TANK").unwrap().c4_delay, None);
        assert!(!rules.get("TANK").unwrap().can_c4);

        // Buildings: CanC4 default yes; Wall / InvisibleInGame / Immune / CanC4=no → false.
        assert!(rules.get("GAPILE").unwrap().can_c4);
        assert_eq!(rules.get("GAPILE").unwrap().c4_delay, None);
        assert!(!rules.get("WALL").unwrap().can_c4);
        assert!(!rules.get("INVIS").unwrap().can_c4);
        assert!(!rules.get("IMMUNE").unwrap().can_c4);
        assert!(!rules.get("NOC4").unwrap().can_c4);

        // Illegal / negative CombatDamage.C4Delay → default 0 ticks.
        let bad = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "BADC4")]),
            ("CombatDamage", &[("C4Delay", "not-a-number")]),
            ("BADC4", &[("C4", "yes")]),
        ]));
        assert_eq!(bad.get("BADC4").unwrap().c4_delay, Some(0));

        let neg = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "NEGC4")]),
            ("CombatDamage", &[("C4Delay", "-0.03")]),
            ("NEGC4", &[("C4", "yes")]),
        ]));
        assert_eq!(neg.get("NEGC4").unwrap().c4_delay, Some(0));
    }

    #[test]
    fn c4_delay_integer_decimal_and_saturation() {
        assert_eq!(parse_nonneg_minutes_ticks_900(".03"), Some(27));
        assert_eq!(parse_nonneg_minutes_ticks_900("0.03"), Some(27));
        assert_eq!(parse_nonneg_minutes_ticks_900("0.030"), Some(27));
        assert_eq!(parse_nonneg_minutes_ticks_900("1"), Some(900));
        assert_eq!(parse_nonneg_minutes_ticks_900("0"), Some(0));
        assert_eq!(parse_nonneg_minutes_ticks_900(""), None);
        assert_eq!(parse_nonneg_minutes_ticks_900("-1"), None);
        assert_eq!(parse_nonneg_minutes_ticks_900("+1"), None);
        assert_eq!(parse_nonneg_minutes_ticks_900("."), None);
        assert_eq!(parse_nonneg_minutes_ticks_900("1.2.3"), None);
        assert_eq!(parse_nonneg_minutes_ticks_900("abc"), None);
        // Overflow saturates to u32::MAX (whole digits beyond safe range).
        assert_eq!(parse_nonneg_minutes_ticks_900("99999999"), Some(u32::MAX));

        // Long fractional tails must not saturate when the value itself is small.
        assert_eq!(
            parse_nonneg_minutes_ticks_900("0.50000000000000000"),
            Some(450)
        );
        assert_eq!(
            parse_nonneg_minutes_ticks_900("1.250000000000000000"),
            Some(1125)
        );
        assert_eq!(
            parse_nonneg_minutes_ticks_900("0.5000000000000000000"),
            Some(450)
        );

        // Missing CombatDamage.C4Delay → Some(0) for C4 infantry.
        let missing = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "SEAL")]),
            ("SEAL", &[("C4", "yes")]),
        ]));
        assert_eq!(missing.get("SEAL").unwrap().c4_delay, Some(0));

        // 0.03 form via CombatDamage.
        let dotted = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "SEAL")]),
            ("CombatDamage", &[("C4Delay", "0.03")]),
            ("SEAL", &[("C4", "yes")]),
        ]));
        assert_eq!(dotted.get("SEAL").unwrap().c4_delay, Some(27));
    }

    #[test]
    fn air_range_is_a_per_type_offset_in_fractional_cells() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "FV"), ("1", "OTHER"), ("2", "BARE"), ("3", "DEFAULT")],
            ),
            ("FV", &[("AirRangeBonus", "4"), ("Strength", "200")]),
            ("OTHER", &[("airrangebonus", "1.25"), ("Strength", "200")]),
            ("BARE", &[("Strength", "200")]),
            ("DEFAULT", &[("AirRangeBonus", "-1"), ("Strength", "200")]),
        ]);
        let rules = Rules::new(&ini);
        assert_eq!(rules.get("FV").unwrap().air_range_bonus_256, 1024);
        assert_eq!(rules.get("OTHER").unwrap().air_range_bonus_256, 320);
        assert_eq!(rules.get("BARE").unwrap().air_range_bonus_256, 0);
        assert_eq!(rules.get("DEFAULT").unwrap().air_range_bonus_256, 0);
    }

    #[test]
    fn guard_range_and_no_passive_from_ini() {
        let ini = sections(&[
            (
                "InfantryTypes",
                &[
                    ("0", "BARE"),
                    ("1", "GR10"),
                    ("2", "GRFRAC"),
                    ("3", "GRBAD"),
                    ("4", "GRZERO"),
                    ("5", "NOPASS"),
                    ("6", "PASSYES"),
                    ("7", "ACQUIRE"),
                    ("8", "MIXCASE"),
                ],
            ),
            ("BARE", &[("Strength", "100")]),
            ("GR10", &[("GuardRange", "10"), ("Strength", "100")]),
            ("GRFRAC", &[("GuardRange", "10.9"), ("Strength", "100")]),
            (
                "GRBAD",
                &[("GuardRange", "not-a-number"), ("Strength", "100")],
            ),
            ("GRZERO", &[("GuardRange", "0"), ("Strength", "100")]),
            ("NOPASS", &[("CanPassiveAquire", "no"), ("Strength", "100")]),
            (
                "PASSYES",
                &[("CanPassiveAquire", "yes"), ("Strength", "100")],
            ),
            (
                "ACQUIRE",
                &[("CanPassiveAcquire", "no"), ("Strength", "100")],
            ),
            (
                "MIXCASE",
                &[
                    ("guardrange", "25"),
                    ("canpassiveaquire", "No"),
                    ("Strength", "100"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);

        // Defaults: missing → 0 / false (keep weapon-range auto detect, allow passive).
        let bare = rules.get("BARE").unwrap();
        assert_eq!(bare.guard_range_256, 0);
        assert!(!bare.no_passive);

        // Only fractional leptons are discarded.
        assert_eq!(rules.get("GR10").unwrap().guard_range_256, 10 * 256);
        assert_eq!(rules.get("GRFRAC").unwrap().guard_range_256, 2790);
        assert_eq!(rules.get("GRBAD").unwrap().guard_range_256, 0);
        assert_eq!(rules.get("GRZERO").unwrap().guard_range_256, 0);

        // Explicit CanPassiveAquire=no; yes / missing stay false.
        assert!(rules.get("NOPASS").unwrap().no_passive);
        assert!(!rules.get("PASSYES").unwrap().no_passive);
        // Alternate spelling CanPassiveAcquire.
        assert!(rules.get("ACQUIRE").unwrap().no_passive);

        // Key / value case folded via eq_key / is_explicit_no.
        let mix = rules.get("MIXCASE").unwrap();
        assert_eq!(mix.guard_range_256, 25 * 256);
        assert!(mix.no_passive);
    }

    #[test]
    fn foundation_parses_buildings_ignores_units_and_rejects_invalid() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "OK32"),
                    ("1", "SPACED"),
                    ("2", "UPPER"),
                    ("3", "ZERO"),
                    ("4", "OVER"),
                    ("5", "BAD"),
                    ("6", "MISSING"),
                ],
            ),
            ("InfantryTypes", &[("0", "FOOT"), ("1", "FOOTF")]),
            ("VehicleTypes", &[("0", "TANKF")]),
            ("OK32", &[("Foundation", "3x2"), ("Strength", "800")]),
            ("SPACED", &[("Foundation", " 4 x 3 "), ("Strength", "800")]),
            ("UPPER", &[("Foundation", "2X2"), ("Strength", "800")]),
            ("ZERO", &[("Foundation", "0x2"), ("Strength", "800")]),
            ("OVER", &[("Foundation", "13x2"), ("Strength", "800")]),
            ("BAD", &[("Foundation", "wide"), ("Strength", "800")]),
            ("MISSING", &[("Strength", "800")]),
            ("FOOT", &[("Strength", "100")]),
            ("FOOTF", &[("Foundation", "2x2"), ("Strength", "100")]),
            ("TANKF", &[("Foundation", "3x3"), ("Strength", "240")]),
        ]);
        let rules = Rules::new(&ini);

        assert_eq!(rules.get("OK32").unwrap().foundation, Some((3, 2)));
        assert_eq!(rules.get("SPACED").unwrap().foundation, Some((4, 3)));
        assert_eq!(rules.get("UPPER").unwrap().foundation, Some((2, 2)));
        assert_eq!(rules.get("ZERO").unwrap().foundation, None);
        assert_eq!(rules.get("OVER").unwrap().foundation, Some((13, 2)));
        assert_eq!(rules.get("BAD").unwrap().foundation, None);
        assert_eq!(rules.get("MISSING").unwrap().foundation, None);
        // Infantry / vehicles ignore Foundation even when present.
        assert_eq!(rules.get("FOOT").unwrap().foundation, None);
        assert_eq!(rules.get("FOOTF").unwrap().foundation, None);
        assert_eq!(rules.get("TANKF").unwrap().foundation, None);
    }

    #[test]
    fn placement_reach_counts_empty_cells_between_foundations() {
        assert!(within_build_reach((0, 0, 2, 2), (2, 0, 2, 2), 1));
        assert!(!within_build_reach((0, 0, 1, 1), (3, 3, 1, 1), 1));
        assert!(within_build_reach((0, 0, 4, 4), (10, 10, 1, 1), 12));
        assert!(!within_build_reach((0, 0, 4, 4), (20, 20, 1, 1), 12));
        let pad = (10, 10, 4, 4);
        assert!(!within_build_reach(pad, pad, 0));
        assert!(within_build_reach((14, 14, 1, 1), pad, 0));
        assert!(!within_build_reach((15, 14, 1, 1), pad, 0));
        assert!(!within_build_reach((14, 14, 1, 1), pad, -1));
        assert!(within_build_reach((113, 10, 2, 2), pad, 99));
        assert!(!within_build_reach((114, 10, 2, 2), pad, 99));
        assert!(within_build_reach((113, 10, 2, 2), pad, i32::MAX));
    }

    #[test]
    fn adjacent_reach_four_by_four_at_ten() {
        // 4×4@(10,10) → cells [10..13]; Adjacent=2 reaches (16,16), not (17,10).
        let pad = (10, 10, 4, 4);
        assert!(within_build_reach((11, 11, 1, 1), pad, 0));
        assert!(!within_build_reach(pad, (11, 11, 1, 1), 0));
        assert!(within_build_reach((16, 16, 1, 1), pad, 2));
        assert!(!within_build_reach((17, 10, 1, 1), pad, 2));
        assert!(!within_build_reach((16, 16, 1, 1), pad, 1));
        for adjacent in -1..=3 {
            for x in 2..=21 {
                for y in 2..=21 {
                    let provider = (x, y, 3, 2);
                    let expected = (x..x + 3).any(|u| {
                        (y..y + 2).any(|v| {
                            let distance = (10 - u).max(u - 13).max(10 - v).max(v - 13);
                            (1..=adjacent + 1).contains(&distance)
                        })
                    });
                    assert_eq!(within_build_reach(pad, provider, adjacent), expected);
                }
            }
        }
    }

    #[test]
    fn water_bound_and_adjacent_parse_defaults_overrides_and_yards() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "GAYARD"),
                    ("1", "NAYARD"),
                    ("2", "YAYARD"),
                    ("3", "LANDY"),
                    ("4", "FORCEW"),
                    ("5", "FORCEL"),
                    ("6", "TOUCH"),
                    ("7", "ADJOK"),
                    ("8", "NOBUILD"),
                    ("9", "INVALID"),
                ],
            ),
            ("VehicleTypes", &[("0", "SHIP"), ("1", "HOVER")]),
            (
                "GAYARD",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("Adjacent", "12"),
                    ("Factory", "UnitType"),
                    ("Naval", "yes"),
                ],
            ),
            (
                "NAYARD",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("Adjacent", "12"),
                    ("Factory", "UnitType"),
                    ("Naval", "yes"),
                ],
            ),
            (
                "YAYARD",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("Adjacent", "12"),
                    ("Factory", "UnitType"),
                    ("Naval", "yes"),
                ],
            ),
            ("LANDY", &[("Strength", "800"), ("Foundation", "2x2")]),
            ("NOBUILD", &[("Strength", "800"), ("Adjacent", "-1")]),
            ("INVALID", &[("Strength", "800"), ("Adjacent", "bad")]),
            (
                "FORCEW",
                &[
                    ("Strength", "800"),
                    ("Foundation", "2x2"),
                    ("WaterBound", "yes"),
                ],
            ),
            (
                "FORCEL",
                &[
                    ("Strength", "800"),
                    ("Foundation", "2x2"),
                    ("Naval", "yes"),
                    ("WaterBound", "no"),
                ],
            ),
            (
                "TOUCH",
                &[("Strength", "800"), ("Naval", "yes"), ("Adjacent", "0")],
            ),
            (
                "ADJOK",
                &[("Strength", "800"), ("Naval", "yes"), ("Adjacent", "8")],
            ),
            (
                "SHIP",
                &[
                    ("Strength", "400"),
                    ("Naval", "yes"),
                    ("WaterBound", "yes"),
                    ("Adjacent", "20"),
                ],
            ),
            (
                "HOVER",
                &[
                    ("Strength", "300"),
                    ("SpeedType", "Hover"),
                    ("Adjacent", "99"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);

        for id in ["GAYARD", "NAYARD", "YAYARD"] {
            let yard = rules.get(id).unwrap();
            assert_eq!(yard.foundation, Some((4, 4)), "{id}");
            assert_eq!(yard.factory, "UnitType", "{id}");
            assert!(yard.naval.naval, "{id}");
            assert!(yard.water_bound, "{id}");
            assert_eq!(yard.adjacent, 12, "{id}");
            assert_eq!(yard.mobility, 1, "{id}");
        }

        let land = rules.get("LANDY").unwrap();
        assert!(!land.water_bound);
        assert_eq!(land.adjacent, DEFAULT_ADJACENT);

        // Explicit WaterBound=yes without Naval does not alter placement reach.
        let force_w = rules.get("FORCEW").unwrap();
        assert!(force_w.water_bound);
        assert_eq!(force_w.adjacent, DEFAULT_ADJACENT);

        // Explicit WaterBound=no overrides Naval=yes default.
        let force_l = rules.get("FORCEL").unwrap();
        assert!(!force_l.water_bound);
        assert_eq!(force_l.adjacent, DEFAULT_ADJACENT);
        assert!(force_l.naval.naval);

        // Explicit zero requires contact, including for water-bound structures.
        assert_eq!(rules.get("TOUCH").unwrap().adjacent, 0);
        assert_eq!(rules.get("NOBUILD").unwrap().adjacent, -1);
        assert_eq!(rules.get("INVALID").unwrap().adjacent, DEFAULT_ADJACENT);
        assert_eq!(rules.get("ADJOK").unwrap().adjacent, 8);

        // Explicit WaterBound on a vehicle is stored; spawn mobility still uses techno.mobility.
        let ship = rules.get("SHIP").unwrap();
        assert!(ship.water_bound);
        assert_eq!(ship.adjacent, 20);
        assert!(ship.naval.naval);
        assert_eq!(ship.mobility, 1);

        // Explicit wide ranges survive rules import.
        let hover = rules.get("HOVER").unwrap();
        assert!(!hover.water_bound);
        assert_eq!(hover.adjacent, 99);
        assert_eq!(hover.mobility, 3);
    }

    #[test]
    fn miner_animation_rates_follow_vehicle_sections() {
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "HAUL"), ("1", "CMIN")]),
            (
                "HAUL",
                &[
                    ("Harvester", "yes"),
                    ("Storage", "5"),
                    ("WalkRate", "3"),
                    ("IdleRate", "2"),
                ],
            ),
            ("CMIN", &[("Storage", "10")]),
        ]));
        let haul = rules.miner_definition("haul").unwrap();
        assert_eq!((haul.walk_rate, haul.idle_rate), (3, 2));
        let other = rules.miner_definition("cmin").unwrap();
        assert_eq!((other.walk_rate, other.idle_rate), (1, 0));
    }

    #[test]
    fn miner_profile_defaults_case_and_named_ids() {
        assert_eq!(Rules::default().ore_value, DEFAULT_ORE_VALUE);
        assert_eq!(Rules::default().gem_value, DEFAULT_GEM_VALUE);
        assert!(Rules::default().miner_profile("HARV").is_none());

        let empty = Rules::new(&Sections::new());
        assert_eq!(empty.ore_value, DEFAULT_ORE_VALUE);
        assert_eq!(empty.gem_value, DEFAULT_GEM_VALUE);
        assert!(empty.miner_profile("cmin").is_none());

        let ini = sections(&[
            ("VehicleTypes", &[("0", "HARV"), ("1", "CMIN")]),
            ("HARV", &[("Harvester", "no"), ("Storage", "28")]),
            ("CMIN", &[("Storage", "40"), ("Teleporter", "yes")]),
        ]);
        let rules = Rules::new(&ini);
        // Named CMIN/HARV qualify without Harvester=yes when Storage is valid.
        let harv = rules.miner_profile("harv").expect("case-insensitive");
        assert_eq!(
            harv,
            MinerProfile {
                storage: 28,
                teleporter: false,
                max_recall: DEFAULT_CHRONO_HARV_TOO_FAR,
            }
        );
        let cmin = rules.miner_profile("CMIN").unwrap();
        assert_eq!(cmin.storage, 40);
        assert!(cmin.teleporter);
        assert_eq!(cmin.max_recall, DEFAULT_CHRONO_HARV_TOO_FAR);
    }

    #[test]
    fn miner_profile_excludes_buildings_flyers_and_missing_storage() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[("0", "HARV"), ("1", "FLYMIN"), ("2", "NOST")],
            ),
            ("BuildingTypes", &[("0", "HARV"), ("1", "CMIN")]),
            (
                "HARV",
                &[
                    ("Harvester", "yes"),
                    ("Storage", "28"),
                    ("Foundation", "4x3"),
                    ("Refinery", "yes"),
                ],
            ),
            (
                "FLYMIN",
                &[
                    ("Harvester", "yes"),
                    ("Storage", "20"),
                    ("MovementZone", "Fly"),
                ],
            ),
            ("NOST", &[("Harvester", "yes")]),
            ("CMIN", &[("Storage", "99"), ("Harvester", "yes")]),
        ]);
        let rules = Rules::new(&ini);
        // BuildingTypes overwrite techno HARV, but miner map only scans VehicleTypes.
        assert_eq!(rules.get("HARV").unwrap().kind, 2);
        assert_eq!(
            rules.miner_profile("HARV"),
            Some(MinerProfile {
                storage: 28,
                teleporter: false,
                max_recall: DEFAULT_CHRONO_HARV_TOO_FAR,
            })
        );
        // Building-only CMIN never entered VehicleTypes → no miner profile.
        assert!(rules.miner_profile("CMIN").is_none());
        assert!(rules.miner_profile("FLYMIN").is_none());
        assert!(rules.miner_profile("NOST").is_none());
    }

    #[test]
    fn miner_profile_mixed_custom_and_malformed() {
        let ini = sections(&[
            ("General", &[("ChronoHarvTooFarDistance", "120")]),
            (
                "VehicleTypes",
                &[
                    ("0", "CUST"),
                    ("1", "BADST"),
                    ("2", "ZERO"),
                    ("3", "HUGE"),
                    ("4", "MTNK"),
                    ("5", "HARV"),
                ],
            ),
            (
                "CUST",
                &[
                    ("Harvester", "yes"),
                    ("Storage", "16"),
                    ("Teleporter", "yes"),
                ],
            ),
            ("BADST", &[("Harvester", "yes"), ("Storage", "12.5")]),
            ("ZERO", &[("Harvester", "yes"), ("Storage", "0")]),
            ("HUGE", &[("Harvester", "yes"), ("Storage", "65536")]),
            ("MTNK", &[("Storage", "10")]),
            ("HARV", &[("Storage", "28"), ("Teleporter", "no")]),
            ("Riparius", &[("Value", "30")]),
            ("Cruentus", &[("Value", "60")]),
        ]);
        let rules = Rules::new(&ini);
        assert_eq!(rules.ore_value, 30);
        assert_eq!(rules.gem_value, 60);
        assert_eq!(
            rules.miner_profile("CUST"),
            Some(MinerProfile {
                storage: 16,
                teleporter: true,
                max_recall: 120,
            })
        );
        assert_eq!(
            rules.miner_profile("HARV"),
            Some(MinerProfile {
                storage: 28,
                teleporter: false,
                max_recall: 120,
            })
        );
        assert!(rules.miner_profile("BADST").is_none());
        assert!(rules.miner_profile("ZERO").is_none());
        assert!(rules.miner_profile("HUGE").is_none());
        // Non-harvester without CMIN/HARV id → no profile even with Storage.
        assert!(rules.miner_profile("MTNK").is_none());

        let malformed = Rules::new(&sections(&[
            ("General", &[("ChronoHarvTooFarDistance", "-1")]),
            ("Riparius", &[("Value", "0")]),
            ("Cruentus", &[("Value", "65536")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            ("CMIN", &[("Storage", "bad"), ("Teleporter", "maybe")]),
        ]));
        assert_eq!(malformed.ore_value, DEFAULT_ORE_VALUE);
        assert_eq!(malformed.gem_value, DEFAULT_GEM_VALUE);
        assert!(malformed.miner_profile("CMIN").is_none());

        let clamped = Rules::new(&sections(&[
            ("General", &[("ChronoHarvTooFarDistance", "9999")]),
            ("Riparius", &[("value", " 7 ")]),
            ("Cruentus", &[("VALUE", "1")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            ("CMIN", &[("harvester", "YES"), ("storage", "65535")]),
        ]));
        assert_eq!(clamped.ore_value, 7);
        assert_eq!(clamped.gem_value, 1);
        assert_eq!(
            clamped.miner_profile("cmin"),
            Some(MinerProfile {
                storage: 65535,
                teleporter: false,
                max_recall: MAX_CHRONO_HARV_TOO_FAR,
            })
        );

        let disabled = Rules::new(&sections(&[
            ("General", &[("ChronoHarvTooFarDistance", "0")]),
            ("VehicleTypes", &[("0", "HARV")]),
            ("HARV", &[("Storage", "1")]),
        ]));
        assert_eq!(
            disabled.miner_profile("HARV").map(|p| p.max_recall),
            Some(0)
        );
    }

    #[test]
    fn general_prerequisite_proc_alternate_list() {
        assert!(Rules::default().proc_alternate.is_empty());
        assert!(Rules::new(&Sections::new()).proc_alternate.is_empty());
        assert!(
            Rules::new(&sections(&[(
                "General",
                &[("PrerequisiteProcAlternate", "")]
            )]))
            .proc_alternate
            .is_empty()
        );
        let smine = Rules::new(&sections(&[(
            "General",
            &[("PrerequisiteProcAlternate", "SMIN")],
        )]));
        assert_eq!(smine.proc_alternate, vec!["SMIN"]);
        assert!(smine.is_proc_alternate("smin"));
        assert!(!smine.is_proc_alternate("HARV"));
        let multi = Rules::new(&sections(&[(
            "General",
            &[("PrerequisiteProcAlternate", "SMIN, CustomAlt ,HARV")],
        )]));
        assert_eq!(multi.proc_alternate, vec!["SMIN", "CustomAlt", "HARV"]);
        assert!(multi.is_proc_alternate("customalt"));
        // Indexed technos expose stable get_by_index matching BTreeMap order.
        let indexed = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "GAPOWR"), ("1", "GACNST")]),
            ("GAPOWR", &[("Strength", "1")]),
            ("GACNST", &[("Strength", "1")]),
        ]));
        let a = indexed.get("GACNST").unwrap();
        let b = indexed.get("GAPOWR").unwrap();
        assert_eq!(
            indexed.get_by_index(a.index).map(|t| t.id.as_str()),
            Some("GACNST")
        );
        assert_eq!(
            indexed.get_by_index(b.index).map(|t| t.id.as_str()),
            Some("GAPOWR")
        );
        assert!(a.index != b.index);
    }

    #[test]
    fn general_buildup_time_ticks() {
        assert_eq!(Rules::default().buildup_ticks, 0);
        assert!(Rules::default().free_unit_of("GAREFN").is_none());
        assert_eq!(Rules::new(&Sections::new()).buildup_ticks, 0);

        // Actual General.BuildupTime=.06 → floor(0.06 × 900) = 54.
        let rules = Rules::new(&sections(&[("General", &[("BuildupTime", ".06")])]));
        assert_eq!(rules.buildup_ticks, 54);
        assert_eq!(
            Rules::new(&sections(&[("General", &[("BuildupTime", "0.06")])])).buildup_ticks,
            54
        );
        assert_eq!(
            Rules::new(&sections(&[("General", &[("BuildupTime", "0")])])).buildup_ticks,
            0
        );
        // Illegal / negative → default 0 (same as missing).
        assert_eq!(
            Rules::new(&sections(&[("General", &[("BuildupTime", "-1")])])).buildup_ticks,
            0
        );
        assert_eq!(
            Rules::new(&sections(&[("General", &[("BuildupTime", "abc")])])).buildup_ticks,
            0
        );
    }

    #[test]
    fn free_unit_resolves_vehicle_then_infantry_rejects_invalid() {
        let rules = Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[("0", "GAREFN"), ("1", "GAPILL"), ("2", "BADPAD")],
            ),
            ("InfantryTypes", &[("0", "E1"), ("1", "ENGINEER")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "GAREFN",
                &[("Strength", "800"), ("FreeUnit", "CMIN"), ("Cost", "2000")],
            ),
            (
                "GAPILL",
                &[("Strength", "400"), ("FreeUnit", "E1"), ("Cost", "400")],
            ),
            (
                "BADPAD",
                &[("Strength", "800"), ("FreeUnit", "ORCA"), ("Cost", "1000")],
            ),
            (
                "CMIN",
                &[("Strength", "240"), ("Cost", "1400"), ("Soylent", "700")],
            ),
            ("E1", &[("Strength", "100"), ("Cost", "200")]),
            ("ENGINEER", &[("Strength", "100"), ("Cost", "500")]),
            ("ORCA", &[("Strength", "200"), ("Cost", "1000")]),
        ]));
        assert_eq!(
            rules.free_unit_of("GAREFN").map(|t| t.id.as_str()),
            Some("CMIN")
        );
        assert_eq!(
            rules.free_unit_of("GAPILL").map(|t| t.id.as_str()),
            Some("E1")
        );
        assert!(
            rules.free_unit_of("BADPAD").is_none(),
            "aircraft FreeUnit ignored"
        );
        assert!(rules.free_unit_of("MISSING").is_none());
        let cmin = rules.get("CMIN").unwrap();
        assert_eq!(rules.soylent_or_cost(cmin), 700);
        let e1 = rules.get("E1").unwrap();
        assert_eq!(rules.soylent_or_cost(e1), 200, "missing Soylent → Cost");
    }

    #[test]
    fn harvester_too_far_distance_defaults_and_clamps() {
        assert_eq!(
            Rules::default().harvester_too_far,
            DEFAULT_HARVESTER_TOO_FAR
        );
        assert_eq!(
            Rules::new(&Sections::new()).harvester_too_far,
            DEFAULT_HARVESTER_TOO_FAR
        );
        let custom = Rules::new(&sections(&[(
            "General",
            &[("HarvesterTooFarDistance", "12")],
        )]));
        assert_eq!(custom.harvester_too_far, 12);
        let zero = Rules::new(&sections(&[(
            "General",
            &[("HarvesterTooFarDistance", "0")],
        )]));
        assert_eq!(zero.harvester_too_far, 0);
        let junk = Rules::new(&sections(&[(
            "General",
            &[("HarvesterTooFarDistance", "bad")],
        )]));
        assert_eq!(junk.harvester_too_far, DEFAULT_HARVESTER_TOO_FAR);
        let huge = Rules::new(&sections(&[(
            "General",
            &[("HarvesterTooFarDistance", "99999")],
        )]));
        assert_eq!(huge.harvester_too_far, MAX_HARVESTER_TOO_FAR);
        let neg = Rules::new(&sections(&[(
            "General",
            &[("HarvesterTooFarDistance", "-3")],
        )]));
        assert_eq!(neg.harvester_too_far, DEFAULT_HARVESTER_TOO_FAR);
    }

    #[test]
    fn scalar_refinery_quota_applies_to_all_levels_without_broadcasting_other_keys() {
        for (raw, expected) in [
            ("2", [2, 2, 2]),
            (" 4 ", [4, 4, 4]),
            ("0", [0, 0, 0]),
            ("bad", [0, 0, 0]),
            ("2,2,1", [2, 2, 1]),
            ("2,", [2, 0, 0]),
            ("3,0,1", [3, 0, 1]),
        ] {
            let rules = Rules::new(&sections(&[(
                "General",
                &[
                    ("HarvestersPerRefinery", raw),
                    ("AISlaveMinerNumber", "4"),
                    ("MultiplayerAICM", "400"),
                    ("AIVirtualPurifiers", "3"),
                ],
            )]));
            assert_eq!(rules.harvesters_per_refinery, expected, "{raw}");
            assert_eq!(rules.general.harvesters_per_refinery, expected);
            assert_eq!(rules.ai_slave_miner_number, [4, 0, 0]);
            assert_eq!(rules.general.multiplayer_aicm, [400, 0, 0]);
            assert_eq!(rules.general.ai_virtual_purifiers, [3, 0, 0]);
        }
    }

    #[test]
    fn general_base_units_and_difficulty_triples() {
        let defaults = Rules::default();
        assert_eq!(defaults.base_units, vec!["AMCV", "SMCV", "PCV"]);
        assert_eq!(
            defaults.harvesters_per_refinery,
            DEFAULT_HARVESTERS_PER_REFINERY
        );
        assert_eq!(
            defaults.ai_slave_miner_number,
            DEFAULT_AI_SLAVE_MINER_NUMBER
        );
        assert_eq!(defaults.buildup_ticks, 0);

        let empty = Rules::new(&Sections::new());
        assert_eq!(empty.base_units, vec!["AMCV", "SMCV", "PCV"]);
        assert_eq!(
            empty.harvesters_per_refinery,
            DEFAULT_HARVESTERS_PER_REFINERY
        );
        assert_eq!(empty.ai_slave_miner_number, DEFAULT_AI_SLAVE_MINER_NUMBER);
        assert_eq!(empty.buildup_ticks, 0);

        let blank = Rules::new(&sections(&[(
            "General",
            &[
                ("BaseUnit", ""),
                ("HarvestersPerRefinery", ""),
                ("AISlaveMinerNumber", ""),
            ],
        )]));
        assert_eq!(blank.base_units, vec!["AMCV", "SMCV", "PCV"]);
        assert_eq!(blank.harvesters_per_refinery, [0, 0, 0]);
        assert_eq!(blank.ai_slave_miner_number, [0, 0, 0]);

        let custom = Rules::new(&sections(&[(
            "General",
            &[
                ("BaseUnit", "amcv, CustomMCV ,SMCV"),
                ("HarvestersPerRefinery", "3,1"),
                ("AISlaveMinerNumber", "5,4,2"),
            ],
        )]));
        assert_eq!(custom.base_units, vec!["amcv", "CustomMCV", "SMCV"]);
        assert_eq!(custom.harvesters_per_refinery, [3, 1, 0]);
        assert_eq!(custom.ai_slave_miner_number, [5, 4, 2]);

        let junk = Rules::new(&sections(&[(
            "General",
            &[
                ("HarvestersPerRefinery", "2,bad,1"),
                ("AISlaveMinerNumber", "x"),
            ],
        )]));
        assert_eq!(junk.harvesters_per_refinery, [2, 0, 1]);
        assert_eq!(junk.ai_slave_miner_number, [0, 0, 0]);
        assert_eq!(junk.base_units, vec!["AMCV", "SMCV", "PCV"]);
    }

    #[test]
    fn techno_stores_insignificant_tick_tank_returnable_needs_engineer_wall() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "BARE"), ("1", "NEED")]),
            ("VehicleTypes", &[("0", "TICK"), ("1", "RET")]),
            ("BuildingTypes", &[("0", "WALL"), ("1", "INSIG")]),
            ("BARE", &[("Strength", "100")]),
            (
                "NEED",
                &[
                    ("NeedsEngineer", "yes"),
                    ("Sight", "2"),
                    ("Strength", "100"),
                ],
            ),
            ("TICK", &[("TickTank", "yes"), ("Strength", "200")]),
            ("RET", &[("Returnable", "yes"), ("Strength", "200")]),
            ("WALL", &[("Wall", "yes"), ("Strength", "100")]),
            ("INSIG", &[("Insignificant", "yes"), ("Strength", "50")]),
        ]);
        let rules = Rules::new(&ini);

        let bare = rules.get("BARE").unwrap();
        assert!(!bare.insignificant);
        assert!(!bare.tick_tank);
        assert!(!bare.returnable);
        assert!(!bare.needs_engineer);
        assert!(!bare.wall);

        let need = rules.get("NEED").unwrap();
        assert!(need.needs_engineer);
        assert_eq!(need.sight, 2);
        assert!(!need.wall);

        assert!(rules.get("TICK").unwrap().tick_tank);
        assert!(rules.get("RET").unwrap().returnable);

        let wall = rules.get("WALL").unwrap();
        assert!(wall.wall);
        assert!(!wall.can_c4);

        let insig = rules.get("INSIG").unwrap();
        assert!(insig.insignificant);
        assert!(insig.search.insignificant);
        assert!(!insig.tick_tank);
    }

    #[test]
    fn techno_can_be_occupied_construction_yard_returnable_fallback() {
        let defaults = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "BARE"), ("1", "GAPH")]),
            (
                "VehicleTypes",
                &[("0", "YARD"), ("1", "KEEP"), ("2", "FORCE")],
            ),
            ("BARE", &[("Strength", "100")]),
            (
                "GAPH",
                &[
                    ("CanBeOccupied", "yes"),
                    ("MaxNumberOccupants", "5"),
                    ("Strength", "200"),
                ],
            ),
            ("YARD", &[("ConstructionYard", "yes"), ("Strength", "1000")]),
            ("KEEP", &[("Strength", "200")]),
            ("FORCE", &[("Returnable", "no"), ("Strength", "200")]),
            ("General", &[("ReturnStructures", "yes")]),
        ]));

        let bare = defaults.get("BARE").unwrap();
        assert!(!bare.can_be_occupied);
        assert!(!bare.construction_yard);

        let gaph = defaults.get("GAPH").unwrap();
        assert!(gaph.can_be_occupied);
        assert!(!gaph.construction_yard);
        assert_eq!(gaph.quarters.capacity, 5);

        assert!(defaults.get("YARD").unwrap().construction_yard);
        assert!(!defaults.get("YARD").unwrap().can_be_occupied);

        // Missing Returnable → General.ReturnStructures=yes.
        assert!(defaults.get("KEEP").unwrap().returnable);
        // Explicit Returnable=no wins over ReturnStructures=yes.
        assert!(!defaults.get("FORCE").unwrap().returnable);

        let off = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "RET"), ("1", "PLAIN")]),
            ("RET", &[("Returnable", "yes"), ("Strength", "200")]),
            ("PLAIN", &[("Strength", "200")]),
            ("General", &[("ReturnStructures", "no")]),
        ]));
        // Explicit Returnable=yes wins over ReturnStructures=no.
        assert!(off.get("RET").unwrap().returnable);
        // Missing Returnable + ReturnStructures=no → false.
        assert!(!off.get("PLAIN").unwrap().returnable);

        let empty = Rules::new(&sections(&[
            ("BuildingTypes", &[("0", "NONE")]),
            ("NONE", &[("Strength", "50")]),
        ]));
        let none = empty.get("NONE").unwrap();
        assert!(!none.can_be_occupied);
        assert!(!none.construction_yard);
        assert!(!none.returnable);
    }

    #[test]
    fn turreted_building_uses_weapon_tracking_without_a_hull_turn() {
        let ini = sections(&[
            ("BuildingTypes", &[("0", "TOWER"), ("1", "BUNKER")]),
            (
                "TOWER",
                &[
                    ("Turret", "yes"),
                    ("TurretAnim", "GUN"),
                    ("ROT", "8"),
                    ("Primary", "Missile"),
                    ("Strength", "900"),
                ],
            ),
            ("BUNKER", &[("ROT", "8"), ("Primary", "Missile")]),
            (
                "Missile",
                &[
                    ("Damage", "25"),
                    ("Range", "8"),
                    ("ROF", "12"),
                    ("Projectile", "Track"),
                ],
            ),
            ("Track", &[("ROT", "3"), ("AA", "yes"), ("AG", "no")]),
        ]);
        let rules = Rules::new(&ini);
        let tower = rules.get("TOWER").unwrap();
        assert_eq!(tower.turret, Some(360));
        assert_eq!(tower.body_turn, None);
        assert!(tower.primary.as_ref().unwrap().guided);
        assert_eq!(rules.get("BUNKER").unwrap().turret, None);
    }

    #[test]
    fn turret_step_guided_omni_from_real_rules() {
        let ini = sections(&[
            (
                "VehicleTypes",
                &[
                    ("0", "TANK"),
                    ("1", "INST"),
                    ("2", "BARE"),
                    ("3", "FRAC"),
                    ("4", "PROM"),
                    ("5", "DUAL"),
                ],
            ),
            ("AircraftTypes", &[("0", "ORCA")]),
            ("InfantryTypes", &[("0", "E1")]),
            (
                "TANK",
                &[
                    ("Turret", "yes"),
                    ("ROT", "8"),
                    ("Primary", "Gun"),
                    ("Secondary", "none"),
                    ("Strength", "300"),
                ],
            ),
            (
                "INST",
                &[
                    ("Turret", "yes"),
                    ("Primary", "OmniGun"),
                    ("Strength", "200"),
                ],
            ),
            ("BARE", &[("Strength", "200"), ("Primary", "Gun")]),
            (
                "FRAC",
                &[
                    ("Turret", "yes"),
                    ("ROT", "1.5"),
                    ("Primary", "Gun"),
                    ("Strength", "200"),
                ],
            ),
            (
                "PROM",
                &[
                    ("Turret", "yes"),
                    ("ROT", "4"),
                    ("Primary", "none"),
                    ("Secondary", "OmniGun"),
                    ("Strength", "200"),
                ],
            ),
            (
                "DUAL",
                &[
                    ("Turret", "yes"),
                    ("ROT", "2"),
                    ("Primary", "Gun"),
                    ("Secondary", "OmniGun"),
                    ("Strength", "200"),
                ],
            ),
            (
                "ORCA",
                &[
                    ("Turret", "yes"),
                    ("ROT", "8"),
                    ("Primary", "Gun"),
                    ("Strength", "150"),
                ],
            ),
            (
                "E1",
                &[
                    ("Turret", "yes"),
                    ("ROT", "8"),
                    ("Primary", "Gun"),
                    ("Strength", "125"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Projectile", "Shell"),
                ],
            ),
            (
                "OmniGun",
                &[
                    ("Damage", "15"),
                    ("Range", "4"),
                    ("ROF", "15"),
                    ("OmniFire", "yes"),
                    ("Projectile", "Track"),
                ],
            ),
            ("Shell", &[("AG", "yes")]),
            ("Track", &[("ROT", "3"), ("AG", "yes")]),
        ]);
        let rules = Rules::new(&ini);

        let tank = rules.get("TANK").unwrap();
        assert_eq!(tank.turret, Some(360));
        assert_eq!(
            tank.body_turn,
            Some(360),
            "hull ROT independent of turret bind"
        );
        assert!(!tank.primary.as_ref().unwrap().guided);
        assert!(!tank.primary.as_ref().unwrap().omni);

        let inst = rules.get("INST").unwrap();
        assert_eq!(inst.turret, Some(0));
        assert_eq!(inst.body_turn, Some(0), "missing hull ROT stays 0");
        assert!(inst.primary.as_ref().unwrap().guided);
        assert!(inst.primary.as_ref().unwrap().omni);

        assert_eq!(rules.get("BARE").unwrap().turret, None);
        assert_eq!(
            rules.get("BARE").unwrap().body_turn,
            Some(0),
            "no-turret vehicle still reads hull ROT"
        );
        // 1.5×45 = 67.5 → effective round 68.
        assert_eq!(rules.get("FRAC").unwrap().turret, Some(68));
        assert_eq!(rules.get("FRAC").unwrap().body_turn, Some(68));

        let prom = rules.get("PROM").unwrap();
        assert_eq!(prom.turret, Some(180));
        assert_eq!(prom.body_turn, Some(180));
        assert!(prom.primary.is_none());
        assert!(prom.secondary.as_ref().unwrap().guided);
        assert!(prom.secondary.as_ref().unwrap().omni);

        let dual = rules.get("DUAL").unwrap();
        assert_eq!(dual.turret, Some(90));
        assert_eq!(dual.body_turn, Some(90));
        assert!(!dual.primary.as_ref().unwrap().guided);
        assert!(!dual.primary.as_ref().unwrap().omni);
        assert!(dual.secondary.as_ref().unwrap().guided);
        assert!(dual.secondary.as_ref().unwrap().omni);

        // Aircraft / infantry never bind turrets even with Turret=yes.
        assert_eq!(rules.get("ORCA").unwrap().turret, None);
        assert_eq!(rules.get("ORCA").unwrap().body_turn, None);
        assert_eq!(rules.get("E1").unwrap().turret, None);
        assert_eq!(
            rules.get("E1").unwrap().body_turn,
            Some(360),
            "infantry hull ROT without turret"
        );

        // Arcing / Inviso keep guided from projectile ROT, not ballistics style.
        let style = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "ARC"), ("1", "INV")]),
            ("ARC", &[("Primary", "ArcGun"), ("Strength", "100")]),
            ("INV", &[("Primary", "InvGun"), ("Strength", "100")]),
            (
                "ArcGun",
                &[
                    ("Damage", "10"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Projectile", "ArcProj"),
                ],
            ),
            (
                "InvGun",
                &[
                    ("Damage", "10"),
                    ("Range", "5"),
                    ("ROF", "10"),
                    ("Projectile", "InvProj"),
                ],
            ),
            ("ArcProj", &[("Arcing", "yes"), ("ROT", "5"), ("AA", "no")]),
            ("InvProj", &[("ROT", "8"), ("Inviso", "yes")]),
        ]));
        let arc = style.get("ARC").unwrap().primary.as_ref().unwrap();
        assert_eq!(arc.ballistics.style, 1);
        assert!(arc.guided);
        let inv = style.get("INV").unwrap().primary.as_ref().unwrap();
        assert_eq!(inv.ballistics.style, 0);
        assert!(inv.guided);
    }

    #[test]
    fn rot_to_step32_rounds_and_clamps() {
        assert_eq!(rot_to_step32(0.0), 0);
        assert_eq!(rot_to_step32(8.0), 360);
        assert_eq!(rot_to_step32(1.5), 68);
        assert_eq!(rot_to_step32(-2.0), 0);
        assert_eq!(rot_to_step32(f64::NAN), 0);
    }

    #[test]
    fn body_turn_from_real_rules_independent_of_turret() {
        let rules = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "E1"), ("1", "SNIPE")]),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "HARV")]),
            ("AircraftTypes", &[("0", "ORCA")]),
            ("BuildingTypes", &[("0", "GACNST")]),
            ("E1", &[("Strength", "125"), ("Primary", "M60")]),
            (
                "SNIPE",
                &[("Strength", "125"), ("ROT", "5"), ("Primary", "M60")],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Turret", "yes"),
                    ("ROT", "5"),
                    ("Primary", "M60"),
                ],
            ),
            (
                "HARV",
                &[("Strength", "1000"), ("ROT", "3"), ("Harvester", "yes")],
            ),
            (
                "ORCA",
                &[("Strength", "150"), ("ROT", "8"), ("Primary", "M60")],
            ),
            (
                "GACNST",
                &[
                    ("Strength", "1000"),
                    ("ROT", "8"),
                    ("ConstructionYard", "yes"),
                ],
            ),
            (
                "M60",
                &[
                    ("Damage", "15"),
                    ("Range", "4"),
                    ("ROF", "20"),
                    ("Projectile", "Bullet"),
                ],
            ),
            ("Bullet", &[("AG", "yes")]),
        ]));
        assert_eq!(rules.get("E1").unwrap().body_turn, Some(0));
        assert_eq!(rules.get("E1").unwrap().turret, None);
        assert_eq!(rules.get("SNIPE").unwrap().body_turn, Some(225));
        assert_eq!(rules.get("MTNK").unwrap().body_turn, Some(225));
        assert_eq!(rules.get("MTNK").unwrap().turret, Some(225));
        assert_eq!(rules.get("HARV").unwrap().body_turn, Some(135));
        assert_eq!(rules.get("HARV").unwrap().turret, None);
        assert_eq!(rules.get("ORCA").unwrap().body_turn, None);
        assert_eq!(rules.get("GACNST").unwrap().body_turn, None);
    }

    #[test]
    fn dock_allow_list_empty_default_unrestricted_unknown_not_empty() {
        assert!(Rules::default().dock_allow_list("HARV").is_none());

        let missing = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "HARV")]),
            ("BuildingTypes", &[("0", "GAREFN")]),
            ("HARV", &[("Harvester", "yes"), ("Storage", "20")]),
            ("GAREFN", &[("Refinery", "yes")]),
        ]));
        assert!(missing.dock_allow_list("HARV").is_none());
        assert!(missing.dock_allow_list("harv").is_none());

        let blank = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "HARV")]),
            ("BuildingTypes", &[("0", "GAREFN")]),
            (
                "HARV",
                &[("Harvester", "yes"), ("Storage", "20"), ("Dock", "")],
            ),
            ("GAREFN", &[("Refinery", "yes")]),
        ]));
        assert!(blank.dock_allow_list("HARV").is_none());

        let unknown = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "HARV")]),
            ("BuildingTypes", &[("0", "GAREFN")]),
            (
                "HARV",
                &[
                    ("Harvester", "yes"),
                    ("Storage", "20"),
                    ("Dock", "NOPE,ALSOMISSING"),
                ],
            ),
            ("GAREFN", &[("Refinery", "yes")]),
        ]));
        let allow = unknown
            .dock_allow_list("HARV")
            .expect("non-empty Dock stays restricted");
        assert!(
            allow.is_empty(),
            "all-unknown Dock must not become unrestricted"
        );
    }

    #[test]
    fn dock_allow_list_custom_mixed_case_ordered_compact() {
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "CUSTMIN"), ("1", "HARV")]),
            (
                "BuildingTypes",
                &[("0", "CUSTREF"), ("1", "GAREFN"), ("2", "NAREFN")],
            ),
            (
                "CUSTMIN",
                &[
                    ("Harvester", "yes"),
                    ("Storage", "10"),
                    ("Dock", "narefn,CUSTREF,NoPe,garefn,CUSTREF"),
                ],
            ),
            ("HARV", &[("Harvester", "yes"), ("Storage", "20")]),
            ("CUSTREF", &[("Refinery", "yes")]),
            ("GAREFN", &[("Refinery", "yes")]),
            ("NAREFN", &[("Refinery", "yes")]),
        ]));

        let allow = rules.dock_allow_list("custmin").expect("Dock present");
        let narefn = rules.get("NAREFN").unwrap().index;
        let custref = rules.get("CUSTREF").unwrap().index;
        let garefn = rules.get("GAREFN").unwrap().index;
        assert_eq!(
            allow,
            &[narefn, custref, garefn],
            "INI order, skip unknown, dedupe"
        );
        assert!(rules.dock_allow_list("HARV").is_none());
    }

    #[test]
    fn radiation_crates_powerups_mp_and_rule_readers() {
        let rules = Rules::new(&sections(&[
            (
                "Radiation",
                &[
                    ("RadDurationMultiple", "2"),
                    ("RadApplicationDelay", "16"),
                    ("RadLevelMax", "400"),
                    ("RadLevelDelay", "90"),
                    ("RadLevelFactor", "0.2"),
                ],
            ),
            (
                "CrateRules",
                &[
                    ("CrateMaximum", "10"),
                    ("CrateMinimum", "2"),
                    ("CrateRadius", "4"),
                    ("CrateRegen", "5"),
                    ("FreeMCV", "no"),
                ],
            ),
            (
                "Powerups",
                &[
                    ("Money", "20,MONEY,yes,2000"),
                    ("ICBM", "2,CHEMISLE,yes"),
                    ("Armor", "5,ARMOR,no,1.5"),
                ],
            ),
            (
                "MultiplayerDialogSettings",
                &[
                    ("Money", "8000"),
                    ("UnitCount", "6"),
                    ("MaxUnitCount", "10"),
                    ("Crates", "yes"),
                    ("TechLevel", "9"),
                    ("MustAlly", "yes"),
                    ("AllyChangeAllowed", "no"),
                    ("TiberiumGrows", "no"),
                ],
            ),
            ("AircraftTypes", &[("0", "ORCA")]),
            ("ORCA", &[("Strength", "100"), ("FlightLevel", "400")]),
            (
                "General",
                &[("FlightLevel", "900"), ("PadAircraft", "ORCA,BEAG")],
            ),
        ]));
        assert_eq!(rules.radiation.duration_multiple, 2);
        assert_eq!(rules.radiation.application_delay, 16);
        assert_eq!(rules.radiation.level_max, 400);
        assert_eq!(rules.radiation.level_factor, 200); // 0.2 → milliscale
        assert_eq!(rules.general.radiation.level_factor_1000, 200);
        assert_eq!(rules.crates.maximum, 10);
        assert_eq!(rules.crates.minimum, 2);
        assert_eq!(rules.crates.radius, 4);
        assert_eq!(rules.crates.regen, 5);
        assert!(!rules.crates.free_mcv);
        assert_eq!(rules.icbm_type(), "CHEMISLE");
        assert!(rules.powerups().iter().any(|p| p.kind == PowerupKind::Icbm));
        let money = rules
            .powerups()
            .iter()
            .find(|p| p.kind == PowerupKind::Money)
            .unwrap();
        assert_eq!(money.shares, 20);
        assert_eq!(money.data, 2000);
        assert_eq!(rules.mp.money, 8_000);
        assert_eq!(rules.mp.unit_count, 6);
        assert!(rules.mp.crates);
        assert_eq!(rules.mp.tech_level, 9);
        assert!(rules.mp.must_ally);
        assert!(!rules.mp.ally_change_allowed);
        assert!(!rules.mp.tiberium_grows);
        let orca = rules.get("ORCA").unwrap();
        assert_eq!(rules.flight_level_of(orca), 400);
        assert!(rules.is_pad_aircraft("ORCA"));
        assert!(!rules.is_pad_aircraft("BEAG2"));
    }
}
