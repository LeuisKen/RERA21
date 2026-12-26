//! Per-instance battle command surface. JSON DTOs stay outside `rera21_sim`.
mod abilities;
mod actions;
pub(crate) mod houses;
mod plan;
pub use plan::{PlanBlock, PlannedOrder};
pub use rera21_sim::battle::{ControlLoad, GrapplePose, MemberAction};
mod bindings;
pub(crate) use bindings::warhead_effects;
mod construction;
mod damage_fire;
pub use rera21_sim::battle::damage_fire::{DamageFireClip, DamageFireSample};
mod sale;
pub use sale::SaleCue;
mod camouflage;
pub use camouflage::{Camouflage, InfantryUniform, TerrainImage};
mod deploy;
mod producer_orders;
pub use producer_orders::BuildingGround;
mod control_orders;
mod effects;
mod facilities;
pub use facilities::{InfiltrationCue, InfiltrationKind};
mod factory;
mod feedback;
mod field;
pub use field::{GroundCover, SceneryAction};
mod environment;
mod radiation_light;
pub use radiation_light::{LocalLight, RadiationField};
mod radial;
mod sidebar_balance;
mod smudges;
pub use environment::SceneLight;
pub use radial::RadialIndicator;
pub use rera21_sim::battle::{
    DamageCue, DeploymentChange, DeploymentCue, FacilityCue, FragmentEffect, FragmentSample,
    GarrisonCue, GasEmitter, GasProfile, GasSample,
};
pub use rera21_sim::battle::{DeathSequence, FieldSmudge};
pub use rera21_sim::combat::debris;
pub use smudges::{GroundEffect, GroundMarks};
mod harvest;
mod home;
mod map_view;
pub use map_view::MapView;
mod opening;
mod opponent;
mod orders;
mod reinforcement;
mod score;
mod settlement;
pub use score::SkirmishResult;
pub mod support;
mod vision;
pub use vision::BridgeRepairCue;
mod wings;
pub use wings::DeckEvent;

#[cfg(test)]
mod skirmish_tests;

pub(crate) use deploy::ScriptDeploy;

use base64::Engine;
use factory::Factory;
use harvest::Harvest;
use rera21_profiles::classic;
use rera21_sim::battle::{
    Battle, CampaignEvent, KIND_BASE, MOBILITY_FLY, MOBILITY_WATER, SIDE_PLAYER, Shot, SpinProfile,
    SpinStage, Unit, UnitSpec, WeaponSpec, default_hp,
};
use rera21_sim::orders::OrderKind;
use rera21_sim::orders::admission::{Limits, QueueUpdate};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use vision::{
    RadarHud, SightSource, VisionDto, VisionState, ally_reveal_applies, ingest_sim_radar,
    shares_live_sight, sync_detection_after_tick,
};

use crate::clock::MatchClock;
use crate::mission::{Arrival, Mission, MissionStatus, Sections as MissionSections, SightEffect};
use crate::rules::{Rules, Techno};

pub use factory::{Card, Current, Power, QueueView};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StructureReadout {
    Primary,
    Grid,
}
pub use feedback::{FeedbackPulse, OrderFeedback, PingPulse};
pub use opening::{
    MapOverride, OpeningBudget, OpeningPlan, OpeningRequest, OpeningSeat, SeatDraft,
    plan_opening_at, reorder_starts_farthest,
};
pub use rera21_sim::battle::{Ballistics, FieldSpan, SonicSpan};
pub use rera21_sim::battle::{
    BridgePiece, CombatVisual, CombatVisualKind, GunMount, InfantryFall, InfantryStance,
    MissileSample, OrderTarget, PowerPhase, PowerupKind, RoundHold, WakeSample, slope_change,
};
pub use rera21_sim::map::terrain::{TerrainObject, ramp_rise};
/// Deterministic draw used by openings and local country fills.
pub use rera21_sim::time::random::Random;
pub use settlement::{ExitKind, LifeEvent};

/// Simulation age of the currently displayed tower head, in visits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrismHead {
    Rotating(u32),
    Charging(u32),
}

const MIN_SIZE: i32 = 1;
/// Largest side supported by the map planes and their serialized masks.
pub const MAX_MAP_AXIS: i32 = 2048;
const MIN_TICKS: u32 = 1;
const MAX_TICKS: u32 = 8;
const VERSE_SLOTS: usize = 11;
const SKIRMISH_ECONOMY_CREDITS: u32 = 10_000;
const MIN_FOUNDATION: i32 = 1;
const SIDE_NEUTRAL: u8 = 3;
const SIDE_PASSIVE: u8 = 2;
/// Highest skirmish owner side (computer seat 160 → side 162).
const SKIRMISH_SIDE_MAX: u8 = 162;
/// Superweapon id cap; matches rules section/techno name limit.
const MAX_SUPPORT_KEY: usize = 256;

/// Monotonic salt so two host starts in the same millisecond still diverge.
static SKIRMISH_SEED_SEQ: AtomicU64 = AtomicU64::new(1);

/// Once-per-start host seed for interactive local skirmish (wall clock + salt).
///
/// Desktop records this on `Setup.seed` so the report can reproduce the draw.
/// Simulation hot paths must keep using an already-resolved seed, never this helper.
pub fn fresh_skirmish_seed() -> u32 {
    let salt = SKIRMISH_SEED_SEQ.fetch_add(1, Ordering::Relaxed);
    #[cfg(not(target_arch = "wasm32"))]
    let stamp = {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(1)
    };
    #[cfg(target_arch = "wasm32")]
    let stamp = salt.wrapping_mul(2_654_435_769);
    Random::from_parts(salt, stamp).state()
}

/// One skirmish seat in a multi-side start. Empty `skirmishSeats` keeps legacy 0/1 mode.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct SkirmishSeat {
    pub side: u8,
    pub team: u8,
    pub cpu: u8,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct UnitDto {
    pub id: u32,
    pub side: u8,
    pub kind: u8,
    pub x: i32,
    pub y: i32,
    pub hp: i32,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "typeId")]
    pub type_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "maxHp")]
    pub max_hp: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sight: Option<u16>,
    /// Active wing sortie craft; omitted when false. Not player-orderable.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sortie: bool,
    /// Current move-stride duration in ticks while cooling down; omitted when 0.
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub stride: u16,
    /// Whole ticks already elapsed in the current stride; omitted when 0.
    /// Snapshot-only: start payloads cannot drive motion or visuals.
    #[serde(default, skip_serializing_if = "is_zero_u16", rename = "strideAge")]
    pub stride_age: u16,
    /// Flight height above the local surface, in leptons. Snapshot only.
    #[serde(default, skip_serializing_if = "is_zero_u32", rename = "airHeight")]
    pub air_height: u32,
    /// Mission flash overlay end tick (actions 104 / 131); omitted when 0.
    #[serde(default, skip_serializing_if = "is_zero_u32", rename = "flashUntil")]
    pub flash_until: u32,
    /// This unit belongs to a different house with local command authority.
    /// Presentation only. The session checks the current owner on dispatch.
    #[serde(default, skip_serializing_if = "is_false", rename = "sharedControl")]
    pub shared_control: bool,
}

impl UnitDto {
    pub fn player_commands(&self) -> bool {
        self.side == SIDE_PLAYER || self.shared_control
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

/// A smoke particle in leptons relative to the center of a refinery's
/// anchor tile. The particle remains in world space after owner loss.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RefinerySmoke<'a> {
    pub owner: u32,
    pub cell: (i32, i32),
    pub offset: [i32; 3],
    pub image: &'a str,
    /// Rendering must retain particles whose type declares a nonzero Damage.
    pub damaging: bool,
    pub frame: u16,
    pub translucency: u8,
}

/// Row-major ground admission for mineral processing. A source-only tile
/// may sustain existing ore, but cannot receive a new overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MineralSurface {
    Blocked,
    Source,
    Spread,
}

/// First overlay and total variant count (flat plus slope) for a mineral image.
pub fn mineral_image_range(image: i32) -> Option<(u8, u8)> {
    match image {
        0 | 1 => Some((102, 20)),
        2 => Some((27, 12)),
        3 => Some((127, 20)),
        4 => Some((147, 20)),
        _ => None,
    }
}

/// A non-mineral overlay between image groups does not belong to either group.
pub fn mineral_base_for_id(id: u8) -> Option<u8> {
    (1..=4)
        .filter_map(mineral_image_range)
        .find_map(|(base, count)| (id >= base && id - base < count).then_some(base))
}

fn is_zero_u16(value: &u16) -> bool {
    *value == 0
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// Cargo and presentation phase of a visible harvester.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinerView {
    pub ore: u32,
    pub gems: u32,
    pub capacity: u32,
    pub gathering: Option<u32>,
    pub unloading: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
pub struct LaserDto {
    pub duration: u16,
    pub house: Option<u8>,
    pub width: u8,
    pub support_height: Option<u16>,
    pub reflected: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ShotDto {
    /// Discrete launch velocity in map X, map Y, height and downward gravity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arc: Option<[i32; 4]>,
    /// Guided launch or physical contact point relative to the centre of cell (0,0).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projectile_position: Option<[i32; 3]>,
    pub from: u32,
    pub to: u32,
    pub x: i32,
    pub y: i32,
    pub tx: i32,
    pub ty: i32,
    /// Fire or impact tick for this event.
    pub tick: u32,
    /// Predicted ticks at launch, actual ticks on impact. Guidance can change
    /// the duration in flight. Zero is an immediate contact.
    pub flight: u16,
    /// 0 instant, 1 arcing, 2 homing.
    pub style: u8,
    /// Safe SHP base name (no extension), e.g. `S_CLSN16`.
    pub anim: String,
    /// Local flash size (1..=63), emitted once at detonation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact_light: Option<u8>,
    /// Match-local animation timer, kept off the network and replay formats.
    #[serde(skip)]
    pub animation_id: u64,
    #[serde(skip)]
    pub rotary_pair: Option<(u8, bool)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gunner_mode: Option<u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub elite: bool,
    /// Laser metadata distinguishes straight optical pulses from radiation waves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub laser: Option<LaserDto>,
    /// Authored beam RGB, before owner remap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beam: Option<[u8; 3]>,
    /// Fired weapon slot (`0` primary / `1` secondary) for presentation FLH.
    pub slot: u8,
    /// Muzzle facing in yaw32 at fire time (`0` north, CCW).
    pub yaw32: u16,
    /// Hull bearing at fire time, independent of the turret swivel.
    pub hull_yaw32: u16,
    /// Height above the ground at the time of this event, in terrain steps.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub source_lift: u8,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub target_lift: u8,
    /// Flight height in leptons, separate from the surface height in terrain steps.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub source_air_height: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub target_air_height: u32,
}

/// One carrier's limbo passengers in a snapshot. Omitted entirely when empty.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CargoDto {
    pub carrier: u32,
    /// Live presentation needs boarding order. The wire format uses ascending IDs.
    #[serde(serialize_with = "sorted_passengers")]
    pub passengers: Vec<u32>,
    /// Sum of boarded passenger `Size` values (default 1 when unresolved).
    pub used: u16,
}

fn sorted_passengers<S: serde::Serializer>(ids: &[u32], out: S) -> Result<S::Ok, S::Error> {
    if ids.is_sorted() {
        return ids.serialize(out);
    }
    let mut sorted = ids.to_vec();
    sorted.sort_unstable();
    sorted.serialize(out)
}

/// One mind-control link in a snapshot. Omitted entirely when empty.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ControlDto {
    pub controller: u32,
    pub target: u32,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum Request {
    #[serde(rename = "start")]
    Start(Box<StartRequest>),
    #[serde(rename = "step")]
    Step {
        ticks: u32,
        /// Ally unit ids for this step batch only; omitted → empty.
        #[serde(default)]
        selected: Vec<u32>,
    },
    #[serde(rename = "move")]
    Move { ids: Vec<u32>, x: i32, y: i32 },
    #[serde(rename = "gather")]
    Gather { ids: Vec<u32>, x: i32, y: i32 },
    /// Local object click. Do not expose a generic order through the wire protocol.
    #[serde(skip)]
    GroupTarget { ids: Vec<u32>, target: u32 },
    #[serde(rename = "dock")]
    Dock { ids: Vec<u32>, target: u32 },
    #[serde(rename = "attack")]
    Attack { ids: Vec<u32>, target: u32 },
    #[serde(skip)]
    ForceAttack { ids: Vec<u32>, target: u32 },
    #[serde(skip)]
    AttackGround { ids: Vec<u32>, x: i32, y: i32 },
    #[serde(rename = "attackTerrain")]
    AttackTerrain {
        ids: Vec<u32>,
        x: i32,
        y: i32,
        #[serde(default)]
        force: bool,
    },
    #[serde(rename = "produce")]
    Produce { kind: u8 },
    #[serde(rename = "cancel")]
    Cancel {},
    #[serde(rename = "repair")]
    Repair { id: u32 },
    #[serde(rename = "stop")]
    Stop { ids: Vec<u32> },
    #[serde(rename = "attackMove")]
    AttackMove { ids: Vec<u32>, x: i32, y: i32 },
    #[serde(rename = "guard")]
    Guard { ids: Vec<u32> },
    #[serde(rename = "scatter")]
    Scatter { ids: Vec<u32> },
    #[serde(rename = "state")]
    State {},
    #[serde(rename = "build")]
    Build {
        #[serde(rename = "typeId")]
        type_id: String,
    },
    #[serde(rename = "pauseBuild")]
    PauseBuild {
        #[serde(rename = "typeId")]
        type_id: String,
    },
    #[serde(rename = "place")]
    Place {
        x: i32,
        y: i32,
        #[serde(default, rename = "typeId")]
        type_id: Option<String>,
    },
    #[serde(rename = "sell")]
    Sell { id: u32 },
    #[serde(rename = "sellWall")]
    SellWall { x: i32, y: i32 },
    #[serde(rename = "cancelBuild")]
    CancelBuild {
        #[serde(default, rename = "typeId")]
        type_id: Option<String>,
    },
    #[serde(rename = "cancelAllBuild")]
    CancelAllBuild {
        #[serde(rename = "typeId")]
        type_id: String,
    },
    #[serde(rename = "deploy")]
    Deploy { id: u32 },
    #[serde(rename = "setPrimary")]
    SetPrimary { id: u32 },
    /// Multi-select deploy / unload / brace toggle in one desktop order.
    /// Match filters by living ownership, control, and live capabilities.
    #[serde(rename = "deploySelected")]
    DeploySelected { ids: Vec<u32> },
    #[serde(rename = "board")]
    Board { ids: Vec<u32>, target: u32 },
    #[serde(rename = "unload")]
    Unload { id: u32 },
    #[serde(rename = "capture")]
    Capture { id: u32, target: u32 },
    #[serde(rename = "plantCharge")]
    PlantCharge { id: u32, target: u32 },
    #[serde(rename = "disarmCharge")]
    DisarmCharge { ids: Vec<u32>, target: u32 },
    #[serde(rename = "engineerRepair")]
    EngineerRepair { id: u32, target: u32 },
    #[serde(rename = "repairTarget")]
    RepairTarget { ids: Vec<u32>, target: u32 },
    #[serde(rename = "infiltrate")]
    Infiltrate { id: u32, target: u32 },
    #[serde(rename = "enterFacility")]
    EnterFacility { ids: Vec<u32>, target: u32 },
    #[serde(rename = "demolish")]
    Demolish { id: u32, target: u32 },
    #[serde(rename = "garrison")]
    Garrison { ids: Vec<u32>, target: u32 },
    #[serde(rename = "support")]
    Support { key: String, x: i32, y: i32 },
    /// A two-click ability enters the command stream only after confirmation.
    #[serde(rename = "chronoShift")]
    ChronoShift {
        key: String,
        source: [i32; 2],
        target: [i32; 2],
    },
}

/// Optional skirmish policies chosen by the host and recorded with the start.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SkirmishAssists {
    pub miner_lane: bool,
    pub ai_exit: bool,
}

impl SkirmishAssists {
    pub fn disabled(&self) -> bool {
        !self.miner_lane && !self.ai_exit
    }
}

/// Groups `start` inputs so the handler stays within clippy's argument limit.
/// Boxed inside [`Request::Start`] for `large_enum_variant`; JSON stays flat.
#[derive(Debug, Deserialize, Serialize)]
pub struct StartRequest {
    #[serde(rename = "profileId")]
    pub profile_id: String,
    pub width: i32,
    pub height: i32,
    pub blocked: Vec<u32>,
    #[serde(default, rename = "blockedBits")]
    pub blocked_bits: String,
    /// Optional navigable water mask; same encoding as `blockedBits`.
    #[serde(default, rename = "waterBits")]
    pub water_bits: String,
    /// Optional out-of-map / void mask; same encoding as `blockedBits`.
    #[serde(default, rename = "voidBits")]
    pub void_bits: String,
    pub units: Vec<UnitDto>,
    #[serde(default)]
    pub campaign: bool,
    /// rulesmd.ini / rules.ini `meta.sections`.
    #[serde(default)]
    pub rules: Option<MissionSections>,
    /// Authored infantry sequence lengths, indexed by techno id.
    #[serde(
        default,
        rename = "infantryDeployTiming",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub infantry_deploy_timing: BTreeMap<String, crate::rules::InfantryDeployTiming>,
    /// Campaign map `meta.sections` (caller should omit bulky *Pack* blocks).
    #[serde(default)]
    pub scenario: Option<MissionSections>,
    /// Decimal unit id string → typeId.
    #[serde(default)]
    pub types: BTreeMap<String, String>,
    /// 0 Allied, 1 Soviet, 2 Yuri.
    #[serde(default)]
    pub faction: u8,
    /// Country section id, independent of the lobby row and INI ordering.
    #[serde(default, rename = "playerCountry")]
    pub player_country: Option<String>,
    /// Resolved countries by combat side, independent of slot order.
    #[serde(default, rename = "skirmishCountries")]
    pub skirmish_countries: Vec<(u8, String)>,
    /// Ore cells as `[x, y, amount]`.
    #[serde(default)]
    pub ore: Vec<[i32; 3]>,
    /// Optional gem cells as `[x, y]`. Default empty keeps legacy requests.
    #[serde(default, rename = "gemCells")]
    pub gem_cells: Vec<[i32; 2]>,
    /// Optional explored-cell shroud (FogOfWar=no). Default off keeps legacy responses.
    #[serde(default)]
    pub shroud: bool,
    /// Decimal unit id string → map House name. Required for neutral mobiles.
    #[serde(default)]
    pub owners: BTreeMap<String, String>,
    /// Decimal unit id → map Tag id. Campaign world-event seed; default empty.
    /// Never emitted on snapshots. Bad keys / empty skipped.
    #[serde(default, rename = "objectTags")]
    pub object_tags: BTreeMap<String, String>,
    /// Sleep / Harmless for campaign actors and neutral map placements.
    #[serde(default)]
    pub sleeping: Vec<u32>,
    /// Explicit opening missions, keyed by final placement id.
    #[serde(default)]
    pub hunting: Vec<u32>,
    #[serde(default)]
    pub guarding: Vec<u32>,
    #[serde(default, rename = "areaGuarding")]
    pub area_guarding: Vec<u32>,
    #[serde(default)]
    pub sticky: Vec<u32>,
    #[serde(default)]
    pub harvesting: Vec<u32>,
    /// Map infantry placement field, keyed by the final unit id.
    #[serde(default, rename = "infantrySpots")]
    pub infantry_spots: Vec<(u32, u8)>,
    /// Native placement IDs whose surface is the authored bridge.
    #[serde(skip)]
    pub bridge_units: Vec<u32>,
    /// Native map placements retain the original health fraction until
    /// type Strength is resolved. Omitted for legacy baseline-HP requests.
    #[serde(skip)]
    pub map_health: HashMap<u32, u16>,
    /// Sparse scenario experience, in hundredths of a rank per final unit id.
    #[serde(
        default,
        rename = "mapVeterancy",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub map_veterancy: Vec<(u32, u32)>,
    /// Non-default campaign recruitment fields, keyed by final placement id.
    #[serde(
        default,
        rename = "mapRecruitment",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub map_recruitment: Vec<(u32, crate::mission::Recruitment)>,
    /// Final ids and raw facings in map object creation order.
    #[serde(skip)]
    pub placement_order: Vec<(u32, u8)>,
    /// Cells under map buildings that are never shown, such as light posts.
    #[serde(default, rename = "hiddenCells", skip_serializing_if = "Vec::is_empty")]
    pub hidden_cells: Vec<[i32; 2]>,
    /// Skirmish AI. Default false; only skirmish + rules + true starts it.
    #[serde(default, rename = "skirmishAi")]
    pub skirmish_ai: bool,
    #[serde(
        default,
        rename = "skirmishAssists",
        skip_serializing_if = "SkirmishAssists::disabled"
    )]
    pub skirmish_assists: SkirmishAssists,
    /// Campaign difficulty: `easy` / `normal` / `hard`. Omitted → `normal`.
    /// Ignored for skirmish; unknown values reject before mutating the session.
    #[serde(default = "default_start_difficulty")]
    pub difficulty: String,
    /// Optional decimal unit id → `[w, h]` footprint for multi-cell starts.
    #[serde(default)]
    pub foundations: BTreeMap<String, [i32; 2]>,
    /// Skirmish opening credits when rules are present. Omitted → 10000.
    /// Campaign credits come from the scenario.
    #[serde(default, rename = "startingCredits")]
    pub starting_credits: Option<u32>,
    /// Multi-side skirmish seats. Empty → legacy 0/1 mode; non-empty rejects campaign.
    #[serde(default, rename = "skirmishSeats")]
    pub skirmish_seats: Vec<SkirmishSeat>,
    /// Short-game win/loss (buildings / base units). Omitted → false.
    #[serde(default, rename = "shortGame")]
    pub short_game: bool,
    /// An explicit lobby choice overrides the rules default for this match.
    #[serde(default, rename = "mcvRedeploys")]
    pub mcv_redeploys: Option<bool>,
    /// Pre-resolved game seed for native callers. Omitted → 0.
    #[serde(default, rename = "simulationSeed")]
    pub simulation_seed: u32,
    /// Global variables the previous mission left set, one bit each.
    #[serde(default, rename = "missionGlobals")]
    pub mission_globals: u64,
}

impl Default for StartRequest {
    fn default() -> Self {
        Self {
            profile_id: String::new(),
            width: 0,
            height: 0,
            blocked: Vec::new(),
            blocked_bits: String::new(),
            water_bits: String::new(),
            void_bits: String::new(),
            units: Vec::new(),
            campaign: false,
            rules: None,
            infantry_deploy_timing: BTreeMap::new(),
            scenario: None,
            types: BTreeMap::new(),
            faction: 0,
            player_country: None,
            skirmish_countries: Vec::new(),
            ore: Vec::new(),
            gem_cells: Vec::new(),
            shroud: false,
            owners: BTreeMap::new(),
            object_tags: BTreeMap::new(),
            sleeping: Vec::new(),
            hunting: Vec::new(),
            guarding: Vec::new(),
            area_guarding: Vec::new(),
            sticky: Vec::new(),
            harvesting: Vec::new(),
            infantry_spots: Vec::new(),
            bridge_units: Vec::new(),
            map_health: HashMap::new(),
            map_veterancy: Vec::new(),
            map_recruitment: Vec::new(),
            placement_order: Vec::new(),
            hidden_cells: Vec::new(),
            skirmish_ai: false,
            skirmish_assists: SkirmishAssists::default(),
            difficulty: default_start_difficulty(),
            foundations: BTreeMap::new(),
            starting_credits: None,
            skirmish_seats: Vec::new(),
            short_game: false,
            mcv_redeploys: None,
            simulation_seed: 0,
            mission_globals: 0,
        }
    }
}

/// Tick-0 map binds for the typed native start path only.
///
/// Applied once on a prepared battle before the first campaign script tick.
/// Not part of the JSON [`Request::Start`] ABI — callers keep using
/// [`BattleSession::set_map_ore`] for ore after a successful start.
#[derive(Debug, Clone)]
pub struct NativeOpening<'a> {
    /// Row-major playable mask (`true` = playable); length = width × height.
    pub playable: Vec<bool>,
    /// Row-major ground height (tile.z); length = width × height.
    pub ground_levels: Vec<u8>,
    /// Map facing byte per unit id → [`Battle::seed_turret`] / [`Battle::seed_body_yaw`].
    /// Map-forward degree remap is owned elsewhere; bytes are seeded as given.
    /// Borrowed so desktop / callers need not clone the full table.
    pub facings: &'a HashMap<u32, u8>,
    /// Theater terrain bytes (row-major); empty → Clear land until overlays stamp.
    pub terrain: Vec<u8>,
    /// Sparse non-flat TMP shapes in map coordinates.
    pub ramps: Vec<(i32, i32, u8)>,
    /// Terrain objects with ground occupation, independent of the surface and deck.
    pub terrain_objects: Vec<TerrainObject>,
    /// Authored overlays `(x, y, id, value)` for walls / bridges / ore marks.
    pub overlays: Vec<(i32, i32, u16, u8)>,
    /// Authored smudges `(x, y, kind, w, h, crater, burn)`.
    pub smudges: Vec<(i32, i32, u16, u8, u8, bool, bool)>,
    /// Explicit bridge pieces `(x, y, overlay_id, max_hp)` when not in overlays.
    pub bridges: Vec<(i32, i32, u16, u16)>,
}

fn default_start_difficulty() -> String {
    "normal".to_string()
}

/// Accepts only the three campaign difficulty tokens; otherwise `None`.
fn parse_start_difficulty(raw: &str) -> Option<&str> {
    match raw {
        "easy" | "normal" | "hard" => Some(raw),
        _ => None,
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum BattleResponse {
    State {
        tick: u32,
        winner: Option<u8>,
        /// Boxed to keep `large_enum_variant` down; JSON stays a bare array.
        units: Box<Vec<UnitDto>>,
        credits: u32,
        /// Boxed like other roster fields; JSON stays a bare array.
        queue: Box<Vec<u8>>,
        remaining: u32,
        stock: bool,
        shots: Box<Vec<ShotDto>>,
        /// Per-impact FX for this step batch; omitted when empty. Independent of `shots`.
        #[serde(skip_serializing_if = "Option::is_none")]
        impacts: Option<Box<Vec<ShotDto>>>,
        catalog: Box<Vec<Card>>,
        /// Boxed `Current` (owns a `String`) to shrink the variant; JSON stays a bare object.
        current: Option<Box<Current>>,
        /// Non-empty production tabs only; omitted when every queue is idle.
        #[serde(skip_serializing_if = "Option::is_none")]
        queues: Option<Box<[QueueView]>>,
        power: Power,
        depleted: Box<Vec<[i32; 2]>>,
        /// Present on every response when `start.shroud` was true.
        #[serde(skip_serializing_if = "Option::is_none")]
        vision: Option<Box<VisionDto>>,
        /// Campaign-only mission HUD / end state; omitted for skirmish.
        #[serde(skip_serializing_if = "Option::is_none")]
        mission: Option<Box<MissionStatus>>,
        /// Boarded cargo grouped by carrier id; omitted when empty.
        #[serde(skip_serializing_if = "Option::is_none")]
        cargo: Option<Box<[CargoDto]>>,
        /// Active mind-control links; omitted when empty. Both ends must be visible.
        #[serde(skip_serializing_if = "Option::is_none")]
        controls: Option<Box<[ControlDto]>>,
        /// Living visible units currently in DeployFire brace stance; omitted when empty.
        #[serde(skip_serializing_if = "Option::is_none")]
        deployed: Option<Box<[u32]>>,
        /// Owned support powers (paradrop, …); omitted when none.
        #[serde(skip_serializing_if = "Option::is_none")]
        support: Option<Box<[support::SupportView]>>,
        /// Player paradrop descents in flight; omitted when none. Legacy clients ignore.
        #[serde(skip_serializing_if = "Option::is_none")]
        descents: Option<Box<[support::DescentView]>>,
    },
    Error {
        error: &'static str,
    },
}

impl BattleResponse {
    pub(crate) fn error(code: &'static str) -> Self {
        Self::Error { error: code }
    }
}

#[derive(Clone, Default)]
struct UnitMeta {
    type_id: Option<String>,
    max_hp: Option<i32>,
    sight: Option<u16>,
}

/// A visible muzzle at release. There is no target or flight information
/// here. Later changes in visibility still apply to tracers and map objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponCue {
    pub tick: u32,
    pub from: u32,
    pub x: i32,
    pub y: i32,
    pub slot: u8,
    pub elite: bool,
    pub gunner_mode: Option<u8>,
    pub variant: u16,
    pub occupant: bool,
    type_key: u16,
}

impl WeaponCue {
    fn released(event: &Shot, visible: &ShotDto) -> Option<Self> {
        if visible.from == SHROUD_CLEARED_ID || visible.rotary_pair.is_some() {
            return None;
        }
        let (type_key, variant) = event.effect.report?;
        Some(Self {
            tick: visible.tick,
            from: visible.from,
            x: visible.x,
            y: visible.y,
            slot: visible.slot,
            elite: event.effect.occupant_elite.unwrap_or(visible.elite),
            occupant: event.effect.occupant_elite.is_some(),
            gunner_mode: visible.gunner_mode,
            variant,
            type_key,
        })
    }
}

/// Presentation samples from a step batch. A hidden round may still be
/// in flight at batch end. Never expose its coordinates or velocity.
pub struct RoundBatch<'a> {
    pub visible: &'a [MissileSample],
    pub holds: &'a [RoundHold],
    obscured: &'a [(u32, u32, u8)],
    riders: &'a [(u32, u32, u16, Option<bool>)],
    session: &'a BattleSession,
}

impl RoundBatch<'_> {
    pub fn source_house(&self, id: u32) -> Option<u32> {
        self.session.campaign_unit_house(id)
    }

    /// The firing type can differ from both the carrier and the surviving
    /// entity at this id. Resolve the captured key without a roster scan.
    pub fn weapon_cues(&self) -> impl Iterator<Item = (&WeaponCue, Option<&str>)> {
        let rules = self.session.rules.as_ref();
        self.session.weapon_cues.iter().map(move |cue| {
            let key = cue
                .type_key
                .checked_sub(1)
                .and_then(|index| rules?.key_by_index(index));
            (cue, key)
        })
    }

    /// Successful releases only. Landing or later sight must not replay one.
    pub fn chute_cues(&self) -> &[(u32, [i32; 3])] {
        &self.session.chute_cues
    }

    /// Only a shot on the current step can share the actor's live action.
    pub fn infantry_release(&self, shot: &ShotDto) -> Option<(u16, u8, bool)> {
        if shot.tick != self.session.battle.as_ref()?.tick_count() {
            return None;
        }
        self.session
            .infantry_fire_pose(shot.from)
            .filter(|&(_, slot, _)| slot == shot.slot)
    }

    /// Carried shooters have no independent world sprite. Retain their
    /// weapon type only for a visible fire event in this batch.
    pub fn rider_type(&self, shot: &ShotDto) -> Option<&str> {
        let (name, rank) = self.port_shooter(shot)?;
        rank.is_none().then_some(name)
    }

    /// Resolve the occupant at release. The carrier can rotate its firing
    /// port, unload or change owner before the client paints this batch.
    pub fn port_shooter(&self, shot: &ShotDto) -> Option<(&str, Option<bool>)> {
        let i = self
            .riders
            .binary_search_by_key(&(shot.tick, shot.from), |e| (e.0, e.1))
            .ok()?;
        let (_, _, key, rank) = self.riders[i];
        Some((&self.session.rules.as_ref()?.get_by_index(key)?.id, rank))
    }

    pub fn obscured(&self, key: (u32, u32, u8)) -> bool {
        self.obscured.binary_search(&key).is_ok()
    }
}

/// Rigid parts share a single visible chassis sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VehicleAttitude {
    pub mount: Option<(u16, u16)>,
    pub contacts: [u8; 4],
    pub pitch_mrad: i16,
    pub roll_mrad: i16,
    pub animation: VehicleAnimation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VehicleAnimation {
    /// Steps since the vehicle entered the map. Its barrel starts level.
    pub placement_age: Option<u32>,
    pub rotary_frame: Option<u32>,
    pub reentry_age: Option<u32>,
    pub frame: Option<u32>,
}

/// One live battle per match instance. Failed `start` keeps the previous fight.
pub struct BattleSession {
    battle: Option<Battle>,
    home_center: Option<[i32; 3]>,
    sidebar_balance: sidebar_balance::Balance,
    packing: Vec<producer_orders::Packing>,
    sales: Vec<sale::Sale>,
    sale_cues: Vec<SaleCue>,
    visuals: Vec<(CombatVisual, Option<String>, Option<debris::Loss>)>,
    damage_cues: Vec<DamageCue>,
    damage_fire_types: Vec<String>,
    deployment_cues: Vec<DeploymentCue>,
    facility_cues: Vec<FacilityCue>,
    infiltration_cues: Vec<InfiltrationCue>,
    missile_samples: Vec<MissileSample>,
    obscured_rounds: Vec<(u32, u32, u8)>,
    round_holds: Vec<RoundHold>,
    /// (step, visible source, unit type, occupied rank or None for a hull rider).
    rider_shots: Vec<(u32, u32, u16, Option<bool>)>,
    weapon_cues: Vec<WeaponCue>,
    chute_cues: Vec<(u32, [i32; 3])>,
    wake_samples: Vec<WakeSample>,
    fragment_effects: Vec<FragmentEffect>,
    ground_marks: GroundMarks,
    /// Profile economy flag retained for every snapshot after a successful start.
    stock: bool,
    width: i32,
    height: i32,
    /// Part of the map that is open to the players. Missions can move it.
    map_view: Option<MapView>,
    rules: Option<Rules>,
    mission: Option<Mission>,
    unit_meta: HashMap<u32, UnitMeta>,
    next_id: u32,
    factory: Factory,
    harvest: Harvest,
    /// Oil / tech cash clocks and General self-heal (see [`facilities`]).
    facilities: facilities::Facilities,
    /// Skirmish AI controllers ordered by side; empty when disabled, campaign, or no rules.
    opponents: Vec<opponent::Opponent>,
    vision: Option<VisionState>,
    screen_sight: Option<ScreenSight>,
    observer_rings: vision::ObserverRings,
    satellite: vision::SatelliteSight,
    /// Unit ids already passed to `Mission::register_owner`.
    registered_owners: HashSet<u32>,
    /// `Basic.Player` house name for side-0 defaults; campaign only.
    player_house: Option<String>,
    /// Carrier wing ammo / craft lifecycle (see [`wings`]).
    wings: wings::Wings,
    /// Player support powers (paradrop / superweapons); see [`support`].
    support: support::Support,
    /// Hosted multi-seat skirmish win/loss; default keeps campaign / legacy idle.
    settlement: settlement::Settlement,
    /// Latest successful place → primary BuildingType factory delivery mark.
    /// `(factory_id, place_tick)`; cleared on restart. Display-only.
    building_delivery: Option<(u32, u32)>,
    /// Rules → abilities / field / warhead / sensor assembly.
    bindings: bindings::SessionBindings,
    environment: environment::Environment,
    radiation_field: std::sync::OnceLock<RadiationField>,
    light_revision: u64,
    /// Queued player actions (native / LocalSkirmish path).
    actions: actions::SessionActions,
    /// Wall-delta → sim steps with pause / fast-forward.
    clock: MatchClock,
    /// Local pause single-step latch (opening / test).
    opening_sync: opening::OpeningSync,
    /// Order / ping feedback pulses for the host HUD.
    feedback: feedback::SessionFeedback,
    /// Profile / lobby allow-pause (online keeps false).
    allow_pause: bool,
    /// Reused pre-tick living-building snapshot: (id, side, wall, insignificant).
    building_snap: Vec<(u32, u8, bool, bool)>,
    /// Reused destroy notes for stalemate (owner_neutral, defeated, wall, insignificant).
    destroy_notes: Vec<(bool, bool, bool, bool)>,
    /// Reused owner-change notes: (prev_neutral, still_allied).
    owner_notes: Vec<(bool, bool)>,
    /// Per-match AI strategy scratch: prepare once per tick, share across seats.
    strategy_share: opponent::StrategyShare,
    /// Reused campaign alive roster (active + limbo passengers).
    alive_roster: Vec<Unit>,
    /// Reused skip-id set for mind-control / sortie population filter.
    crew_skip: HashSet<u32>,
    /// Reused filtered population slice when crew_skip is non-empty.
    crew_filtered: Vec<Unit>,
    /// Reused live-sight source list for shroud refresh.
    sight_scratch: Vec<SightSource>,
    /// Sorted `(lo, hi)` ally pairs already shared-vision / AllyReveal synced.
    ally_vision_pairs: Vec<(u8, u8)>,
    /// Local radar HUD (lamp + recent pulses); fed after each sim tick.
    radar_hud: RadarHud,
    /// True when the map grants radar or indexed buildings declare radar policy.
    radar_configured: bool,
}

impl Default for BattleSession {
    fn default() -> Self {
        Self {
            battle: None,
            home_center: None,
            sidebar_balance: Default::default(),
            packing: Vec::new(),
            sales: Vec::new(),
            sale_cues: Vec::new(),
            visuals: Vec::new(),
            damage_cues: Vec::new(),
            damage_fire_types: Vec::new(),
            deployment_cues: Vec::new(),
            facility_cues: Vec::new(),
            infiltration_cues: Vec::new(),
            missile_samples: Vec::new(),
            obscured_rounds: Vec::new(),
            round_holds: Vec::new(),
            rider_shots: Vec::new(),
            weapon_cues: Vec::new(),
            chute_cues: Vec::new(),
            wake_samples: Vec::new(),
            fragment_effects: Vec::new(),
            ground_marks: GroundMarks::default(),
            stock: false,
            width: 0,
            height: 0,
            map_view: None,
            rules: None,
            mission: None,
            unit_meta: HashMap::new(),
            next_id: 0,
            factory: Factory::default(),
            harvest: Harvest::default(),
            facilities: facilities::Facilities::default(),
            opponents: Vec::new(),
            vision: None,
            screen_sight: None,
            observer_rings: vision::ObserverRings::default(),
            satellite: vision::SatelliteSight::default(),
            registered_owners: HashSet::new(),
            player_house: None,
            wings: wings::Wings::default(),
            support: support::Support::default(),
            settlement: settlement::Settlement::default(),
            building_delivery: None,
            bindings: bindings::SessionBindings::default(),
            environment: Default::default(),
            radiation_field: Default::default(),
            light_revision: 1,
            actions: actions::SessionActions::new(0),
            clock: MatchClock::new(),
            opening_sync: opening::OpeningSync::default(),
            feedback: feedback::SessionFeedback::default(),
            allow_pause: false,
            building_snap: Vec::new(),
            destroy_notes: Vec::new(),
            owner_notes: Vec::new(),
            strategy_share: opponent::StrategyShare::default(),
            alive_roster: Vec::new(),
            crew_skip: HashSet::new(),
            crew_filtered: Vec::new(),
            sight_scratch: Vec::new(),
            ally_vision_pairs: Vec::new(),
            radar_hud: RadarHud::new(16),
            radar_configured: false,
        }
    }
}

/// Facility art is driven by successful entries, including units kept off the roster.
#[derive(Clone, Copy)]
pub enum FacilityPose<'a> {
    Repair(bool, u32),
    Recycle(u32),
    Absorber {
        loaded: bool,
        elapsed: Option<u32>,
    },
    SuperWeapon {
        open: bool,
        elapsed: Option<u32>,
    },
    Berth {
        vehicle: Option<&'a str>,
        hull: u16,
        mount: Option<(u16, u16)>,
        elapsed: u32,
        departing: Option<u32>,
    },
}

impl BattleSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Host wall-clock → bounded sim steps. Does not tick the battle by itself;
    /// callers issue [`Request::Step`] / [`Self::dispatch`] with the returned count.
    pub fn advance_clock(&mut self, delta_ms: f64) -> u32 {
        if self.allow_pause {
            if !self.opening_sync.should_run() {
                return 0;
            }
            // Single-step while paused: emit exactly one logic tick.
            if self.opening_sync.is_paused() {
                return 1;
            }
        }
        self.clock.advance(delta_ms)
    }

    pub fn match_clock(&self) -> &MatchClock {
        &self.clock
    }

    pub fn match_clock_mut(&mut self) -> &mut MatchClock {
        &mut self.clock
    }

    /// Local / test pause. No-op when the profile forbids pause.
    pub fn pause(&mut self) -> bool {
        if !self.allow_pause {
            return false;
        }
        self.opening_sync.pause();
        self.clock.pause();
        true
    }

    pub fn resume(&mut self) -> bool {
        if !self.allow_pause {
            return false;
        }
        self.opening_sync.resume();
        self.clock.resume();
        true
    }

    pub fn request_pause_step(&mut self) -> bool {
        if !self.allow_pause {
            return false;
        }
        self.opening_sync.request_step()
    }

    pub fn is_paused(&self) -> bool {
        self.opening_sync.is_paused() || self.clock.is_paused()
    }

    /// Deterministic skirmish opening plan (seats / budget / pause latch).
    pub fn plan_opening(
        &self,
        req: &opening::OpeningRequest,
        seed: u32,
    ) -> Result<opening::OpeningPlan, &'static str> {
        let mut rng = Random::from_seed(seed);
        opening::plan_opening(req, &mut rng)
    }

    /// Opening plan with farthest-start bias from map waypoint cells.
    ///
    /// `start_coords[i]` is the cell for 1-based start index `i + 1`.
    pub fn plan_opening_at(
        &self,
        req: &opening::OpeningRequest,
        start_coords: &[(i32, i32)],
        seed: u32,
    ) -> Result<opening::OpeningPlan, &'static str> {
        let mut rng = Random::from_seed(seed);
        opening::plan_opening_at(req, start_coords, &mut rng)
    }

    /// MP dialog flags for locked-ally asset handoff (`MustAlly` && !`AllyChangeAllowed`).
    ///
    /// Rules/[MultiplayerDialogSettings] parsing lives outside this card; the host
    /// (or a later rules path) should call this after start when the flags are known.
    pub fn set_mp_dialog(&mut self, must_ally: bool, ally_change_allowed: bool) {
        self.settlement
            .set_mp_dialog(must_ally, ally_change_allowed);
    }

    /// Apply leftover stock-economy credits after native spawn.
    ///
    /// Side-indexed table: index = seat side. Player ledger mirrors side 0 after apply.
    pub fn apply_opening_remainders(&mut self, plan: &opening::OpeningPlan) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let mut by_side = [0u32; 256];
        by_side[0] = battle.credits();
        opening::apply_budget_remainders(&mut by_side, &plan.seats, &plan.remainders);
        battle.set_economy(by_side[0]);
        for seat in &plan.seats {
            let side = usize::from(seat.side);
            if side == 0 || side >= by_side.len() {
                continue;
            }
            if by_side[side] == 0 {
                continue;
            }
            // Per-side AI opening funds: settlement ledger only until sim exposes
            // multi-side credit banks. Opponents already seed from start_credits.
            self.settlement
                .players_mut()
                .set_credits(seat.side, by_side[side]);
        }
    }

    /// Push a typed action onto the local skirmish queue.
    pub fn push_action(&mut self, action: actions::PlayerAction) -> bool {
        self.actions.push(action)
    }

    /// Drain order feedback pulses for the host HUD / audio.
    pub fn drain_feedback(&mut self) -> Vec<FeedbackPulse> {
        self.feedback.drain_orders()
    }

    /// Drain map pings.
    pub fn drain_pings(&mut self) -> Vec<PingPulse> {
        self.feedback.drain_pings()
    }

    /// Resign the local player (side 0) through settlement lifecycle.
    pub fn resign_player(&mut self) -> bool {
        let Some(battle) = self.battle.as_mut() else {
            return false;
        };
        self.settlement
            .resign(battle, self.rules.as_ref(), &self.unit_meta, 0)
    }

    /// Drop / leave a skirmish side.
    pub fn drop_player(&mut self, side: u8) -> bool {
        let Some(battle) = self.battle.as_mut() else {
            return false;
        };
        self.settlement
            .drop_player(battle, self.rules.as_ref(), &self.unit_meta, side)
    }

    /// Mutual alliance at the instant a player opens the diplomacy screen.
    pub fn skirmish_allied(&self, side: u8) -> bool {
        self.battle.as_ref().is_some_and(|battle| {
            battle.is_combatant(side)
                && battle.allied(SIDE_PLAYER, side)
                && battle.allied(side, SIDE_PLAYER)
        })
    }

    /// Current local seat, including transitions to observer during a match.
    pub fn local_is_observer(&self) -> bool {
        self.settlement.players().seat(SIDE_PLAYER).observer
    }

    /// Observe-game promotion for `side`.
    pub fn observe_player(&mut self, side: u8) -> bool {
        let Some(battle) = self.battle.as_mut() else {
            return false;
        };
        self.settlement
            .observe(battle, self.rules.as_ref(), &self.unit_meta, side)
    }

    /// Reconnect a previously dropped side.
    pub fn reconnect_player(&mut self, side: u8) -> bool {
        self.settlement.reconnect(side)
    }

    /// Drain player lifecycle events (resign / drop / stalemate warning / …).
    pub fn drain_life_events(&mut self) -> Vec<LifeEvent> {
        let players = self.settlement.players_mut();
        let events = players.drain_events().to_vec();
        players.clear_events();
        events
    }

    /// A card may already be on screen when an infiltration succeeds.
    pub fn veteran_cameo(&self, type_id: &str) -> bool {
        let mask = self.factory.veteran_types();
        mask != 0
            && self.rules.as_ref().is_some_and(|rules| {
                rules
                    .get(type_id)
                    .is_some_and(|t| factory::catalog::veteran_cameo(mask, rules, t))
            })
    }

    /// Map experience to the order used by rank navigation (highest first).
    pub fn unit_rank(&self, id: u32) -> u8 {
        self.battle
            .as_ref()
            .and_then(|b| b.veteran_level(id))
            .unwrap_or_default() as u8
    }

    /// The promotion clock is local presentation data, independent of selection.
    pub fn rank_insignia(&self, unit: &UnitDto) -> Option<(u8, Option<u32>)> {
        let battle = self.battle.as_ref()?;
        let (level, promoted) = battle.insignia_for(SIDE_PLAYER, unit.id)?;
        Some((
            level as u8,
            promoted.map(|start| battle.tick_count().wrapping_sub(start)),
        ))
    }

    pub fn can_repair_structure(&self, id: u32) -> bool {
        !self.sales.iter().any(|sale| sale.id == id)
            && self
                .battle
                .as_ref()
                .is_some_and(|b| b.can_repair_structure(id))
    }

    pub fn repairing_structure(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.repairing_structure(id))
    }

    /// The unit owner's alliance controls disclosure of shared repair capability.
    pub fn repair_indicator(&self, unit: &UnitDto) -> Option<(bool, bool)> {
        let battle = self.battle.as_ref()?;
        if unit.kind == KIND_BASE || !battle.allied(unit.side, SIDE_PLAYER) {
            return None;
        }
        let infantry = unit.kind == rera21_sim::battle::KIND_INFANTRY;
        let biological = infantry || battle.rank_display(unit.id)?.2;
        let period = self.facilities.healing_period(unit.side, biological)?;
        if !infantry
            && self.rules.as_ref().is_some_and(|rules| {
                techno_for(&self.unit_meta, rules, unit.id)
                    .is_some_and(|t| rules.aircraft_type(t.index))
            })
        {
            return None;
        }
        let damaged = unit.max_hp.is_some_and(|max| unit.hp < max);
        Some((
            biological,
            damaged && period != 0 && battle.tick_count() % period <= 5,
        ))
    }

    /// Resolve the authored selection group once, including the mobile and
    /// deployed forms. The index is local to the immutable type table.
    pub fn selection_type(&self, id: u32) -> Option<(u16, Option<u16>)> {
        let rules = self.rules.as_ref()?;
        let t = techno_for(&self.unit_meta, rules, id)?;
        let alt = if t.kind == KIND_BASE {
            &t.undeploys_into
        } else {
            &t.deploys_into
        };
        let other = if alt.is_empty() {
            None
        } else {
            rules.get(alt).map(|v| v.index)
        };
        Some((t.index, other))
    }

    pub fn selectable_combatant(&self, id: u32) -> bool {
        self.rules
            .as_ref()
            .and_then(|rules| techno_for(&self.unit_meta, rules, id))
            .is_some_and(|t| {
                t.kind != KIND_BASE && t.marquee == Some(true) && t.selectable_combatant
            })
    }

    /// Only a previously selected local unit can be restored after its attack.
    pub fn reselect_after_launch(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .and_then(|battle| battle.boarding_infantry_type(id, SIDE_PLAYER))
            .and_then(|index| self.rules.as_ref()?.abilities(index))
            .is_some_and(|profile| profile.reselect_if_limboed)
    }

    /// Preserve the logical object through door approaches, replans and arrival.
    /// A lost target must never expose its last navigation cell under the shroud.
    pub fn player_order_target(&self, id: u32) -> Option<OrderTarget> {
        let battle = self.battle.as_ref()?;
        if battle.winner().is_some() {
            return None;
        }
        let order = battle
            .player_interaction_target(id)
            .map(|target| OrderTarget::Approach { target })
            .or_else(|| self.harvest.order_target(id))
            .or_else(|| battle.player_order_target(id))?;
        if let OrderTarget::Attack { target }
        | OrderTarget::Approach { target }
        | OrderTarget::Repair { target } = order
        {
            let unit = unit_by_sorted_id(battle.units(), target)?;
            if unit.hp <= 0 || !unit_visible(unit, self.vision.as_ref(), battle) {
                return None;
            }
        }
        Some(order)
    }

    /// Bind per-cell ground height after a successful start.
    ///
    /// Forwards to [`Battle::set_ground_levels`] (exact cell-count length).
    /// Returns `false` when no battle is running or the length is rejected.
    /// Not part of the network request surface.
    pub fn set_ground_levels(&mut self, levels: Vec<u8>) -> bool {
        let Some(battle) = self.battle.as_mut() else {
            return false;
        };
        battle.set_ground_levels(levels)
    }

    /// Seed body and turret facing from map raw dirs at tick 0 only.
    ///
    /// Each `raw` is a facing byte `0..=255` already prepared for sim seed.
    /// Sim stores yaw via its map-facing helper (no second remap here). Turreted
    /// ids also seed the barrel; hull-bound non-turret ids still receive
    /// [`Battle::seed_body_yaw`]. No-op when no battle is running or tick ≠ 0.
    /// Prefer [`BattleSession::start_native`] so seeds land before tick-0 scripts.
    /// Not part of the network request surface.
    pub fn seed_turrets(&mut self, facings: &HashMap<u32, u8>) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if battle.tick_count() != 0 {
            return;
        }
        seed_opening_facings(battle, facings);
    }

    /// Typed native start: same validation / commit as [`Request::Start`], plus
    /// one atomic playable + ground-level bind and one facing seed pass before
    /// the first `tick_teams`. Rejects without mutating the prior session when
    /// mask lengths disagree with `req.width × req.height`. Ore stays on
    /// [`BattleSession::set_map_ore`]. Does not change the JSON start ABI.
    pub fn start_native(
        &mut self,
        req: StartRequest,
        opening: NativeOpening<'_>,
    ) -> BattleResponse {
        let response = self.start(req, Some(opening));
        if matches!(response, BattleResponse::State { .. })
            && let Some(rules) = &self.rules
        {
            self.settlement
                .set_savour_delay(rules.general.audio_visual.savour_ticks);
        }
        response
    }

    /// Absolute turret yaw in 1/32° (0 north, 90 west, 180 south, 270 east).
    ///
    /// Resolves the unit via [`unit_by_sorted_id`] and withholds yaw when the
    /// unit fails [`unit_visible`] under the session shroud. Missing / non-turret
    /// units return `None`. Does not allocate or mutate session / DTO state.
    pub fn turret_yaw32(&self, id: u32) -> Option<u16> {
        self.turret_pose(id).map(|(yaw, _)| yaw)
    }

    /// Public appearance only. The passenger identity remains private.
    pub fn vehicle_mount(&self, id: u32) -> Option<(u16, u16)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.vehicle_mount(id)
    }

    /// Fetch the mount and recent ground contacts under one visibility check.
    pub fn vehicle_pose(&self, id: u32) -> Option<(Option<(u16, u16)>, [u8; 4])> {
        self.vehicle_attitude(id)
            .map(|pose| (pose.mount, pose.contacts))
    }

    pub fn vehicle_attitude(&self, id: u32) -> Option<VehicleAttitude> {
        let battle = self.battle.as_ref()?;
        let i = battle
            .units()
            .binary_search_by_key(&id, |unit| unit.id)
            .ok()?;
        if !unit_visible(&battle.units()[i], self.vision.as_ref(), battle) {
            return None;
        }
        Some(VehicleAttitude {
            mount: battle.vehicle_mount(id),
            contacts: battle.vehicle_surfaces_at(i),
            pitch_mrad: battle.vehicle_pitch_mrad_at(i),
            roll_mrad: battle.grapple_pose(id).map_or(0, |grip| grip.roll_mrad),
            animation: VehicleAnimation {
                placement_age: battle.placement_age_at(i),
                rotary_frame: battle.rotary_frame_at(i),
                reentry_age: battle.reentry_age_at(i),
                frame: battle.body_frame(id),
            },
        })
    }

    /// The rotation and age are exposed only for a visible mount.
    pub fn turret_pose(&self, id: u32) -> Option<(u16, u32)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.turret_pose(id)
    }

    /// Resolve a named campaign house once when binding presentation data.
    pub fn campaign_house_slot(&self, name: &str) -> Option<u32> {
        self.mission.as_ref()?.house_slot(name)
    }

    /// Tactical sides may contain several distinct campaign houses.
    pub fn campaign_unit_house(&self, id: u32) -> Option<u32> {
        self.mission.as_ref()?;
        self.battle.as_ref()?.mission_house(id)
    }

    /// Whether a unit on this side belongs to a house that never plays.
    pub fn passive_owner(&self, id: u32, side: u8) -> bool {
        match (self.campaign_unit_house(id), self.battle.as_ref()) {
            (Some(slot), Some(battle)) => battle.passive_house(slot),
            _ => side == SIDE_NEUTRAL,
        }
    }

    /// A visible opponent may be inspected, but its cargo is private.
    pub fn can_view_capacity(&self, owner: u8) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.allied(SIDE_PLAYER, owner))
    }

    fn visible_capacity_owner(&self, id: u32) -> Option<&Battle> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        (unit.hp > 0
            && self.can_view_capacity(unit.side)
            && unit_visible(unit, self.vision.as_ref(), battle))
        .then_some(battle)
    }

    /// Fixed-wing stores, including an empty load while returning to the pad.
    pub fn aircraft_ammo(&self, id: u32) -> Option<(u16, u16)> {
        let b = self.visible_capacity_owner(id)?;
        if b.sortie_home(id).is_some() {
            b.craft_load(id)
        } else {
            b.aircraft_ammo(id)
        }
    }

    pub fn drain_deck_events(&mut self) -> impl Iterator<Item = DeckEvent> + '_ {
        self.wings.deck.drain(..)
    }

    pub fn sonic_waves(&self) -> impl Iterator<Item = (u32, u32, SonicSpan)> + '_ {
        self.battle.iter().flat_map(|b| b.sonic_waves())
    }

    /// Fields are cut off by the shroud, not by the visibility of their ends.
    pub fn magnetic_fields(&self) -> impl Iterator<Item = (u32, u32, FieldSpan)> + '_ {
        self.battle.iter().flat_map(|b| b.magnetic_fields())
    }

    pub fn attack_slot(&self, id: u32, request: &Request) -> Option<u8> {
        let battle = self.battle.as_ref()?;
        match *request {
            Request::Attack { target, .. }
            | Request::ForceAttack { target, .. }
            | Request::GroupTarget { target, .. } => battle.attack_slot(id, target),
            Request::AttackGround { x, y, .. } | Request::AttackTerrain { x, y, .. } => {
                battle.ground_attack_slot(id, x, y)
            }
            _ => None,
        }
    }

    pub fn diving(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| b.diving(id))
    }

    pub fn swimming(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| b.swimming(id))
    }

    pub fn can_sonic_rescue(&self, ids: &[u32], target: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| {
            b.is_infested(target) && ids.iter().any(|&id| b.sonic_rescue(id, target))
        })
    }

    pub fn sonic_rescue(&self, ids: &[u32], target: u32) -> Option<Request> {
        let b = self.battle.as_ref()?;
        if !b.is_infested(target) {
            return None;
        }
        let ids: Vec<_> = ids
            .iter()
            .copied()
            .filter(|&id| b.sonic_rescue(id, target))
            .collect();
        (!ids.is_empty()).then_some(Request::ForceAttack { ids, target })
    }

    /// A grip is visible on its host even while the attacker's own body
    /// is absent from the unit list.
    pub fn grapple_pose(&self, id: u32) -> Option<GrapplePose> {
        let battle = self.battle.as_ref()?;
        let grip = battle.grapple_pose(id)?;
        self.visible_body(id)?;
        Some(grip)
    }

    pub fn underwater_opacity(&self, id: u32) -> u8 {
        self.battle
            .as_ref()
            .map_or(255, |b| b.underwater_opacity(id))
    }

    pub fn is_berserk(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| b.is_berserk(id))
    }

    pub fn designated_targets(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.wings.designated_targets()
    }

    /// Empty launchers can have a different hull model until a replacement is ready.
    pub fn empty_launcher(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .and_then(|b| b.rocket_rack(id))
            .is_some_and(|(ready, _, alternate)| alternate && ready == 0)
            || self.wings.empty_hull(id)
    }

    /// Public building indicators reveal counts only while the structure is visible.
    pub fn control_load(&self, id: u32) -> Option<ControlLoad> {
        let battle = self.battle.as_ref()?;
        let u = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(u, self.vision.as_ref(), battle) {
            return None;
        }
        if !self.can_view_capacity(u.side)
            && (u.kind != KIND_BASE
                || !techno_for(&self.unit_meta, self.rules.as_ref()?, id)?.pips_draw_for_all)
        {
            return None;
        }
        battle.control_load(id)
    }

    /// Docked aircraft occupy berths even while reloading.
    pub fn docked_aircraft(&self, id: u32) -> Option<(usize, usize)> {
        let battle = self.visible_capacity_owner(id)?;
        if let Some((ready, total, _)) = battle.rocket_rack(id) {
            return Some((ready, total));
        }
        let host = techno_for(&self.unit_meta, self.rules.as_ref()?, id)?;
        let wing = host.wing.as_ref()?;
        wing.strike.is_none().then(|| self.wings.docked(id, wing))
    }

    /// Resolve type, size and vehicle status for passengers in a visible cargo row.
    /// Boarded units keep their type metadata while absent from the field.
    pub fn boarded_types<'a>(
        &'a self,
        row: &'a CargoDto,
    ) -> impl DoubleEndedIterator<Item = (&'a str, u8, bool)> + 'a {
        let rules = self
            .rules
            .as_ref()
            .filter(|_| self.visible_capacity_owner(row.carrier).is_some());
        let meta = &self.unit_meta;
        row.passengers.iter().filter_map(move |&id| {
            let ty = techno_for(meta, rules?, id)?;
            Some((
                ty.id.as_str(),
                ty.size,
                ty.kind == rera21_sim::battle::KIND_TANK,
            ))
        })
    }

    pub fn miner_view(&self, id: u32) -> Option<MinerView> {
        let battle = self.visible_capacity_owner(id)?;
        self.harvest.presentation(id, battle.tick_count())
    }

    /// Unloading changes the visible chassis even when the load is private.
    pub fn miner_unloading(&self, id: u32) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        self.harvest
            .presentation(id, battle.tick_count())
            .is_some_and(|m| m.unloading)
            && self.visible_body(id).is_some()
    }

    /// A local elimination and a final team result are distinct. A surviving
    /// ally can win, but the defeated player still observes the closing turns.
    fn observing_skirmish_defeat(&self) -> bool {
        self.mission.is_none()
            && self.settlement.announcement().is_some()
            && self.settlement.defeated(SIDE_PLAYER)
    }

    /// Local radar availability after the most recent economy change. An
    /// incomplete ruleset leaves the presentation layer's fallback intact.
    /// Scripted HUD outages remain part of the mission status.
    pub fn local_radar_online(&self) -> Option<bool> {
        if self.observing_skirmish_defeat() {
            return Some(true);
        }
        if !self.radar_configured {
            return None;
        }
        let battle = self.battle.as_ref()?;
        Some(battle.radar_enabled_with_power(0, self.factory.control_powered()))
    }

    /// Consume the current presentation batch once, in simulation tick order.
    pub fn drain_bridge_repairs(&mut self) -> impl Iterator<Item = BridgeRepairCue> + '_ {
        self.radar_hud.drain_bridge_repairs()
    }

    /// Current infantry spot used by the rendered feet and the pick target.
    pub fn infantry_sub_cell(&self, id: u32) -> Option<u8> {
        self.visible_infantry(id)?.unit_sub_cell(id)
    }

    fn visible_infantry(&self, id: u32) -> Option<&rera21_sim::battle::Battle> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.kind != rera21_sim::battle::KIND_INFANTRY
            || !unit_visible(unit, self.vision.as_ref(), battle)
        {
            return None;
        }
        Some(battle)
    }

    /// Fetch the spot and the walk clock under the same visibility check.
    pub fn infantry_step(&self, id: u32) -> Option<(u8, Option<(u32, u8)>)> {
        let battle = self.visible_infantry(id)?;
        Some((
            battle.unit_sub_cell(id).unwrap_or_default(),
            battle.walk_action(id),
        ))
    }

    /// Current and upcoming ground offsets for one visible drive track.
    pub fn drive_offsets_256(&self, id: u32) -> Option<[(i16, i16); 2]> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.drive_offsets_256(id)
    }

    pub fn drive_samples(&self, id: u32) -> Option<([(i16, i16); 2], Option<[i32; 2]>)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.drive_samples(id)
    }

    /// Falling actors have left the deck but never occupy the aircraft layer.
    pub fn visible_bridge_falls(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.battle.iter().flat_map(move |battle| {
            battle.bridge_falls().filter_map(move |id| {
                let u = unit_by_sorted_id(battle.units(), id)?;
                unit_visible(u, self.vision.as_ref(), battle)
                    .then_some((id, battle.bridge_fall_height(id)?))
            })
        })
    }

    pub fn visible_charge_flashes(&self) -> impl Iterator<Item = u32> + '_ {
        self.battle
            .iter()
            .flat_map(Battle::flashing_charges)
            .filter(|&id| self.visible_body(id).is_some())
    }

    /// Surface hover never changes which weapons can target this vehicle.
    pub fn visible_hover_clearances(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.battle.iter().flat_map(move |battle| {
            battle.hover_clearances().filter(move |&(id, height)| {
                height > 0
                    && unit_by_sorted_id(battle.units(), id)
                        .is_some_and(|u| u.hp > 0 && unit_visible(u, self.vision.as_ref(), battle))
            })
        })
    }

    pub fn bridge_shadow_at(&self, x: i32, y: i32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.bridge_shadow_at(x, y))
    }

    /// Large composites use a separate depth gradient near an elevated
    /// span. Query the drawn cell, since the simulation may reserve ahead.
    pub fn split_bridge_model(&self, id: u32, x: i32, y: i32) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        if !battle
            .quarters(id)
            .is_some_and(|q| q.too_big_to_fit_under_bridge)
        {
            return false;
        }
        let Some(grid) = battle.terrain_grid() else {
            return false;
        };
        grid.get(x, y).is_some_and(|c| c.is_high_bridge())
            || [
                (x, y - 1, true),
                (x, y + 1, true),
                (x - 1, y, false),
                (x + 1, y, false),
            ]
            .into_iter()
            .any(|(cx, cy, along_x)| {
                grid.get(cx, cy)
                    .is_some_and(|c| c.is_high_bridge() && c.bridge_along_x == Some(along_x))
            })
    }

    pub fn surface_position(&self, id: u32) -> Option<([i32; 3], bool)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.surface_position(id)
    }

    /// Visible flight action and frame. Repeated drawing and picking are read-only.
    pub fn flight_infantry_pose(&self, id: u32) -> Option<(bool, u32)> {
        let battle = self.battle.as_ref()?;
        let pose = battle.flight_infantry_pose(id)?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), battle).then_some(pose)
    }

    /// Body direction overriding a walking or idle infantry sprite.
    pub fn infantry_body_yaw32(&self, id: u32) -> Option<u16> {
        let battle = self.battle.as_ref()?;
        let yaw = battle.infantry_body_yaw32(id)?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), battle).then_some(yaw)
    }

    /// Absolute vehicle hull angle, including turns before the next movement step.
    pub fn body_yaw32(&self, id: u32) -> Option<u16> {
        let battle = self.visible_body(id)?;
        battle.airframe_yaw32(id).or_else(|| battle.body_yaw32(id))
    }

    /// Visible chassis direction shared by hit testing and drawing.
    pub fn render_body_yaw32(&self, id: u32) -> Option<u16> {
        let battle = self.visible_body(id)?;
        battle
            .airframe_yaw32(id)
            .or_else(|| battle.render_body_yaw32(id))
    }

    /// Project only visible bodies. An embarked controller uses its host's
    /// visible position without exposing a passenger identity.
    pub fn visible_permanent_control(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.battle.iter().flat_map(move |b| {
            b.permanent_control()
                .filter(move |&(id, _)| self.visible_body(id).is_some() && !b.is_controlled(id))
        })
    }

    /// An attachment belongs to its visible target. Only expose the link
    /// origin when its carrier is separately visible to this viewer.
    pub fn visible_control_markers(&self) -> impl Iterator<Item = (Option<u32>, u32, u32)> + '_ {
        self.battle.iter().flat_map(move |b| {
            b.timed_control_links()
                .filter_map(move |(owner, target, age)| {
                    self.visible_body(target)?;
                    let source = if unit_by_sorted_id(b.units(), owner).is_some() {
                        Some(owner)
                    } else {
                        b.open_transporter(owner)
                    };
                    Some((
                        source.filter(|&id| self.visible_body(id).is_some()),
                        target,
                        age,
                    ))
                })
        })
    }

    pub fn visible_control_links(&self) -> impl Iterator<Item = (u32, u32, u32)> + '_ {
        self.visible_control_markers()
            .filter_map(|(source, target, age)| Some((source?, target, age)))
    }

    pub fn visible_drains(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.battle.iter().flat_map(move |b| {
            b.drain_links().filter(move |&(owner, target)| {
                self.visible_body(owner).is_some() && self.visible_body(target).is_some()
            })
        })
    }

    pub fn has_psychic_coverage(&self) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.has_psychic_coverage(SIDE_PLAYER))
    }

    pub fn visible_psychic_aim(&self, source: u32) -> Option<[i32; 3]> {
        let point = self.battle.as_ref()?.psychic_intent(SIDE_PLAYER, source)?;
        self.visible_body(source)?;
        Some(point)
    }

    pub fn unit_offline(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| b.is_power_offline(id))
            && self.visible_body(id).is_some()
    }

    /// A new recruit that has not stepped out of its producer yet. It cannot
    /// be selected.
    pub fn recruit_inside(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| b.recruit_inside(id))
    }

    /// Visible infantry covered by the passenger and canopy animation.
    pub fn parachuting(&self, id: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| {
            b.units()
                .binary_search_by_key(&id, |u| u.id)
                .is_ok_and(|i| {
                    b.parachuting_at(i)
                        && unit_visible_at(&b.units()[i], i, self.vision.as_ref(), b)
                })
        })
    }

    pub fn aircraft_airborne(&self, id: u32) -> bool {
        self.visible_body(id)
            .is_some_and(|b| b.aircraft_airborne(id))
    }

    fn visible_body(&self, id: u32) -> Option<&Battle> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), battle).then_some(battle)
    }

    pub fn locomotion_active(&self, id: u32) -> bool {
        self.visible_body(id)
            .is_some_and(|battle| battle.locomotion_active(id))
    }

    /// Scripted hull yaw in 1/32° when a ForceFacing turn actually changed facing.
    ///
    /// Same visibility gate as [`BattleSession::turret_yaw32`]: hidden / fogged
    /// units never leak yaw. Forwards to [`Battle::scripted_body_yaw32`].
    pub fn scripted_body_yaw32(&self, id: u32) -> Option<u16> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.scripted_body_yaw32(id)
    }

    /// A reverse build and a sale release the active structure channel.
    pub fn building_operational(&self, id: u32, needs_engineer: bool) -> Option<bool> {
        let battle = self.visible_body(id)?;
        let working = battle.building_operational(id, needs_engineer)?;
        Some(working && !self.folding(id))
    }

    /// Supply of the animations attached to a visible structure. A Floating
    /// Disc stops the work of its victim but not these animations.
    pub fn structure_supplied(&self, id: u32, needs_engineer: bool) -> Option<bool> {
        let supplied = self
            .visible_body(id)?
            .building_supplied(id, needs_engineer)?;
        Some(supplied && !self.folding(id))
    }

    fn folding(&self, id: u32) -> bool {
        self.sale_animation(id).is_some() || self.packing.iter().any(|p| p.id == id)
    }

    /// The house of a visible structure lost all generator output to a spy, its
    /// own Force Shield or a drained generator. A shortage does not count.
    pub fn structure_blacked_out(&self, id: u32) -> Option<bool> {
        let battle = self.visible_body(id)?;
        let side = unit_by_sorted_id(battle.units(), id)?.side;
        let frames = if side == SIDE_PLAYER {
            self.factory.blackout_frames()
        } else {
            self.opponents
                .iter()
                .find(|o| o.side() == side)
                .map_or(0, |o| o.blackout_frames())
        };
        Some(frames > 0 || battle.grid_drained(side))
    }

    /// In-progress kind-2 buildup `(elapsed, total)` sim ticks, if any.
    ///
    /// Resolves via [`unit_by_sorted_id`] and withholds when the unit fails
    /// [`unit_visible`] under the session shroud. Forwards to [`Battle::buildup`]
    /// otherwise (preset / ready / missing → `None`). Host-local; not on the
    /// network request surface.
    pub fn buildup(&self, id: u32) -> Option<(u32, u32)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.buildup(id)
    }

    /// Active ground war-factory delivery `(vehicle_id, elapsed_ticks)` for `id`.
    ///
    /// Forwards to [`Battle::factory_delivery`]. Missing battle / idle factory →
    /// `None`. Display-only; not on the network request surface.
    pub fn factory_delivery(&self, id: u32) -> Option<(u32, u32)> {
        self.battle.as_ref()?.factory_delivery(id)
    }

    pub fn factory_roof_open(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.factory_roof_open(id))
    }

    /// Carrying a load or digging, with a deterministic per-action age.
    pub fn worker_animation(&self, id: u32) -> Option<(bool, u32)> {
        let phase = self.harvest.worker_animation(id)?;
        self.visible_body(id)?;
        Some(phase)
    }

    pub fn facility_pose(&self, id: u32) -> Option<FacilityPose<'_>> {
        let battle = self.battle.as_ref()?;
        if let Some((active, age)) = self.service_arm(id) {
            return Some(FacilityPose::Repair(active, age));
        }
        if let Some((open, elapsed)) = self.support.housing(id, battle.tick_count()) {
            let unit = unit_by_sorted_id(battle.units(), id)?;
            return unit_visible(unit, self.vision.as_ref(), battle)
                .then_some(FacilityPose::SuperWeapon { open, elapsed });
        }
        let q = battle.quarters(id)?;
        if q.infantry_absorb {
            let unit = unit_by_sorted_id(battle.units(), id)?;
            if !unit_visible(unit, self.vision.as_ref(), battle) {
                return None;
            }
            let loaded = self.facilities.absorber_loaded(id, &self.unit_meta)?;
            let now = battle.tick_count();
            let (loaded, started) = match q.empty_layer_at {
                Some(visit) if !loaded && now >= visit => (false, Some(visit)),
                Some(_) => (true, q.facility_start),
                None => (loaded, q.facility_start),
            };
            let elapsed = started.map(|start| now.saturating_sub(start));
            return Some(FacilityPose::Absorber { loaded, elapsed });
        }
        let elapsed = battle.tick_count().saturating_sub(q.facility_start?);
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        if q.grinding {
            return Some(FacilityPose::Recycle(elapsed));
        }
        if q.bunker {
            let parked = battle.bunker_wall_pose(id);
            let departing = parked
                .is_none()
                .then(|| battle.departing_vehicle(id))
                .flatten();
            let Some((passenger, hull, mount)) = parked.or(departing) else {
                return Some(FacilityPose::Berth {
                    vehicle: None,
                    hull: 0,
                    mount: None,
                    elapsed,
                    departing: None,
                });
            };
            let vehicle = self.unit_meta.get(&passenger)?.type_id.as_deref()?;
            return Some(FacilityPose::Berth {
                vehicle: Some(vehicle),
                hull,
                mount,
                elapsed,
                departing: departing.map(|p| p.0),
            });
        }
        None
    }

    pub fn vehicle_between_walls(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.vehicle_between_walls(id))
    }

    pub fn in_tank_berth(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|battle| battle.bunker_host(id).is_some())
    }

    pub fn service_arm(&self, id: u32) -> Option<(bool, u32)> {
        let battle = self.battle.as_ref()?;
        let phase = battle.service_arm(id)?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), battle).then_some(phase)
    }

    /// Windup animation age of a visible tower, including support weapons.
    pub fn prism_charge_elapsed(&self, id: u32) -> Option<u32> {
        let battle = self.battle.as_ref()?;
        let age = battle.prism_charge_elapsed(id)?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), battle).then_some(age)
    }

    /// The same local phase is used for both sprite drawing and opaque picks.
    pub fn prism_head(&self, id: u32) -> Option<PrismHead> {
        let battle = self.battle.as_ref()?;
        let head = if let Some(elapsed) = battle.prism_charge_elapsed(id) {
            PrismHead::Charging(elapsed)
        } else {
            PrismHead::Rotating(battle.prism_rotation_elapsed(id)?)
        };
        let unit = unit_by_sorted_id(battle.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), battle).then_some(head)
    }

    /// Elapsed sim ticks since the latest successful building-place delivery.
    ///
    /// A construction yard starts on placement. Naval yards enter their
    /// production sequence on the step following a launch, independently.
    pub fn building_delivery_elapsed(&self, id: u32) -> Option<u32> {
        if self
            .building_delivery
            .is_none_or(|(producer, _)| producer != id)
        {
            return self
                .factory
                .shipyard_delivery_elapsed(id, self.battle.as_ref()?.tick_count());
        }
        let &(factory_id, start_tick) = self.building_delivery.as_ref()?;
        if factory_id != id {
            return None;
        }
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.side != 0 || unit.hp <= 0 || unit.kind != 2 {
            return None;
        }
        if battle.buildup(id).is_some() {
            return None;
        }
        let tid = self.unit_meta.get(&id)?.type_id.as_deref()?;
        let techno = self.rules.as_ref()?.get(tid)?;
        if !techno.factory.eq_ignore_ascii_case("BuildingType") {
            return None;
        }
        Some(battle.tick_count().saturating_sub(start_tick))
    }

    /// Host-local chrono screen phase `(start_tick, age, duration)` for rendering.
    ///
    /// Campaign action 127 only. Age is the live sim tick minus `start_tick`.
    /// Returns `Some` solely while `duration > 0` and `0 <= age < 2 * duration + 45`
    /// (wide-int bound). Idle / skirmish / inactive / expired → `None`. Does not
    /// mutate mission status, timers, or input locks. Not on the network surface.
    pub fn chrono_screen_phase(&self) -> Option<(u32, u32, u32)> {
        let battle = self.battle.as_ref()?;
        let mission = self.mission.as_ref()?;
        mission.chrono_screen_phase(battle.tick_count())
    }

    /// Whether map cell `(x, y)` is explored for place preview / submission.
    ///
    /// No live battle, negative, or out-of-bounds → `false`. Active session with
    /// shroud off → `true` for every in-map cell. With shroud on, forwards to
    /// [`VisionState::is_explored`] without allocating.
    pub fn explored_cell(&self, x: i32, y: i32) -> bool {
        if self.battle.is_none() {
            return false;
        }
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        match self.vision.as_ref() {
            None => true,
            Some(vision) => vision.is_explored(x, y),
        }
    }

    /// Potential deck anchors omitted from the initial map overlay pack.
    pub fn bridge_gaps(&self) -> impl Iterator<Item = (i32, i32, u16, u8)> + '_ {
        self.battle
            .iter()
            .flat_map(|battle| battle.field_bridge_gaps())
    }

    pub fn live_crates(&self) -> &[rera21_sim::battle::FieldCrate] {
        self.battle.as_ref().map_or(&[], |b| b.field_crates())
    }

    pub fn bridge_overlay(&self, x: i32, y: i32) -> Option<(u16, u8, bool)> {
        self.battle.as_ref()?.field_bridge_overlay(x, y)
    }

    pub fn bridge_height(&self, x: i32, y: i32) -> Option<u8> {
        let cell = self.battle.as_ref()?.terrain_grid()?.get(x, y)?;
        cell.bridge_land.map(|_| cell.bridge_elev)
    }

    /// Render the bridge deck only for a unit actually travelling on it.
    pub fn deck_elevation(&self, id: u32, x: i32, y: i32) -> u8 {
        self.battle
            .as_ref()
            .map_or(0, |battle| deck_lift(battle, id, x, y))
    }

    pub fn radiation_revision(&self) -> u64 {
        self.battle.as_ref().map_or(0, Battle::radiation_revision)
    }

    pub fn radiation_light(&self) -> Option<([u8; 3], u16, u16)> {
        let rad = &self.rules.as_ref()?.general.radiation;
        Some((rad.color, rad.level_max.max(1), rad.light_factor_1000))
    }

    pub fn radiation_active(&self) -> bool {
        self.battle.as_ref().is_some_and(Battle::radiation_active)
    }

    pub fn radiation_at(&self, x: i32, y: i32) -> u16 {
        self.battle.as_ref().map_or(0, |b| b.rad_level_at(x, y))
    }

    pub fn charge_duration(&self) -> u32 {
        self.rules
            .as_ref()
            .map_or(0, |r| r.general.combat.ivan_timed_delay)
    }

    /// The same sight filter used by the countdown overlay, applied to the
    /// sparse charge list instead of probing every world entity each frame.
    pub fn visible_charges(&self) -> impl Iterator<Item = (u32, i32, i32)> + '_ {
        self.battle.iter().flat_map(move |b| {
            b.detected_ivan_targets().filter_map(move |id| {
                let unit = unit_by_sorted_id(b.units(), id)?;
                unit_visible(unit, self.vision.as_ref(), b).then_some((id, unit.x, unit.y))
            })
        })
    }

    pub fn charge_ticks(&self, id: u32) -> Option<u32> {
        let b = self.battle.as_ref()?;
        let ticks = b.visible_ivan_ticks(id)?;
        let unit = unit_by_sorted_id(b.units(), id)?;
        unit_visible(unit, self.vision.as_ref(), b).then_some(ticks)
    }

    /// A visible occupiable building shows its garrison to all sides. Read
    /// only real occupants, in arrival order, excluding reserved walk-in slots.
    pub fn shelter_occupants<'a>(
        &'a self,
        id: u32,
        cargo: &'a [CargoDto],
    ) -> Option<(u8, impl Iterator<Item = Option<&'a str>> + 'a)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.kind != KIND_BASE || !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        let capacity = battle.quarters(id)?.capacity;
        if capacity == 0 {
            return None;
        }
        let row = cargo
            .binary_search_by_key(&id, |row| row.carrier)
            .ok()
            .map(|i| &cargo[i]);
        let occupants = row
            .into_iter()
            .flat_map(|row| row.passengers.iter())
            .map(move |rider| {
                self.unit_meta
                    .get(rider)
                    .and_then(|meta| meta.type_id.as_deref())
            });
        Some((capacity, occupants))
    }

    pub fn occupied_shelter(&self, target: u32) -> bool {
        self.battle.as_ref().is_some_and(|b| {
            b.is_shelter(target)
                && player_owned(b, &[target])
                && b.passengers()
                    .any(|(carrier, u)| carrier == target && u.hp > 0)
        })
    }

    pub fn repair_only_selection(&self, ids: &[u32]) -> bool {
        !ids.is_empty()
            && self
                .battle
                .as_ref()
                .is_some_and(|b| ids.iter().all(|&id| b.player_repair_weapon(id)))
    }

    pub fn is_player_engineer(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.is_player_engineer(id))
    }

    /// Friendly structures, neutral shelters and bridge huts use the service
    /// cursor even when at full health. Other houses use the capture cursor.
    pub fn engineer_service_site(&self, target: u32) -> bool {
        self.battle.as_ref().is_some_and(|battle| {
            battle.engineer_service_site(target)
                && unit_by_sorted_id(battle.units(), target)
                    .is_some_and(|u| unit_visible(u, self.vision.as_ref(), battle))
        })
    }

    /// Scenery with `Selectable=no` can be a target but never an inspected object.
    pub fn inspectable(&self, target: u32) -> bool {
        self.rules
            .as_ref()
            .and_then(|rules| techno_for(&self.unit_meta, rules, target))
            .is_none_or(|techno| techno.marquee != Some(false))
    }

    pub fn mobile_selection(&self, ids: &[u32]) -> bool {
        self.battle.as_ref().is_some_and(|b| {
            ids.iter().any(|&id| {
                unit_by_sorted_id(b.units(), id).is_some_and(|u| u.kind != KIND_BASE && u.hp > 0)
            })
        })
    }

    pub fn boarding_approach(&self, ids: &[u32], target: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|battle| ids.iter().any(|&id| battle.boarding_into(id, target)))
    }

    pub fn boarding_refused(&self, ids: &[u32], target: u32) -> bool {
        let (Some(battle), Some(rules)) = (self.battle.as_ref(), self.rules.as_ref()) else {
            return false;
        };
        let Some(host) = techno_for(&self.unit_meta, rules, target) else {
            return false;
        };
        if host.passengers == 0
            || ids.contains(&target)
            || !player_owned(battle, ids)
            || !unit_by_sorted_id(battle.units(), target)
                .is_some_and(|u| unit_visible(u, self.vision.as_ref(), battle))
        {
            return false;
        }
        let riders = ids
            .iter()
            .filter_map(|&id| Some((id, techno_for(&self.unit_meta, rules, id)?.size)));
        battle.boarding_refused(target, host.passengers, host.size_limit, riders)
    }

    pub fn demolition_approach(&self, ids: &[u32], target: u32) -> bool {
        !ids.is_empty()
            && self.battle.as_ref().is_some_and(|battle| {
                ids.iter()
                    .all(|&id| battle.approaches_for_demolition(id, target))
            })
    }

    pub fn can_attack(&self, ids: &[u32], target: u32) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        unit_by_sorted_id(battle.units(), target).is_some_and(|unit| {
            unit_visible(unit, self.vision.as_ref(), battle)
                && battle.can_player_attack(ids, target)
        })
    }

    fn group_selection(&self, ids: &[u32], target: u32) -> Option<&Battle> {
        let battle = self.battle.as_ref()?;
        let tgt = unit_by_sorted_id(battle.units(), target)?;
        (valid_ids_len(ids)
            && tgt.hp > 0
            && unit_visible(tgt, self.vision.as_ref(), battle)
            && player_owned(battle, ids))
        .then_some(battle)
    }

    /// Called after resolving a valid attack action for a visible object.
    pub fn attack_in_reach(&self, ids: &[u32], target: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.attack_in_reach(ids, target))
    }

    pub fn can_move_over(&self, ids: &[u32], target: u32) -> bool {
        self.group_selection(ids, target)
            .is_some_and(|b| b.can_move_over(ids, target))
    }

    pub fn can_force_attack(&self, ids: &[u32], target: u32) -> bool {
        self.group_selection(ids, target)
            .is_some_and(|b| b.can_force_attack(ids, target))
    }

    pub fn ground_attack_reach(&self, ids: &[u32], x: i32, y: i32) -> Option<bool> {
        self.battle.as_ref()?.ground_attack_reach(ids, x, y)
    }

    fn force_attack(
        &mut self,
        mut ids: Vec<u32>,
        focus: rera21_sim::orders::OrderFocus,
    ) -> BattleResponse {
        use rera21_sim::orders::OrderFocus;
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !valid_ids_len(&ids) || !player_owned(battle, &ids) {
            return BattleResponse::error("invalid_request");
        }
        let (target, x, y) = match focus {
            OrderFocus::Unit { id }
                if unit_by_sorted_id(battle.units(), id)
                    .is_some_and(|t| unit_visible(t, self.vision.as_ref(), battle)) =>
            {
                ids.retain(|&unit| battle.can_force_attack(&[unit], id));
                (id, -1, -1)
            }
            OrderFocus::Cell { x, y } => {
                ids.retain(|&unit| battle.ground_attack_reach(&[unit], x, y).is_some());
                (0, x, y)
            }
            _ => return BattleResponse::error("invalid_request"),
        };
        let Some(&unit) = ids.first() else {
            return BattleResponse::error("invalid_request");
        };
        let result = orders::dispatch_order(
            battle,
            &ids,
            OrderKind::ForceAttack,
            focus,
            false,
            self.width,
            self.height,
        );
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        let tick = battle.tick_count();
        self.harvest.interrupt(&ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&ids);
        }
        self.feedback
            .record_order(OrderKind::ForceAttack, tick, unit, x, y, target, false);
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    pub fn group_pointer(&self, ids: &[u32], target: u32) -> Option<MemberAction> {
        self.group_selection(ids, target)?
            .group_pointer(ids, target)
    }

    fn group_target(&mut self, ids: Vec<u32>, target: u32) -> BattleResponse {
        if self.group_selection(&ids, target).is_none() {
            return BattleResponse::error("invalid_request");
        }
        let battle = self.battle.as_mut().expect("validated battle");
        // The simulation resolves the current pointer and validates each
        // recipient once, without a second ranking pass on release.
        let recipients = battle.order_group_target(ids, target);
        if let Some(&first) = recipients.first() {
            let tick = battle.tick_count();
            self.harvest.interrupt(&recipients, tick);
            if let Some(mission) = self.mission.as_mut() {
                mission.detach_orders(&recipients);
            }
            // Never acknowledge a rejected member. Mixed attacks still have
            // exactly one voice response, including mind-control weapons.
            let mut shooters = recipients.iter().copied().filter(|&id| {
                battle.player_order_target(id) == Some(OrderTarget::Attack { target })
            });
            if let Some(unit) = shooters.next() {
                let control = core::iter::once(unit).chain(shooters).any(|id| {
                    self.unit_meta
                        .get(&id)
                        .and_then(|m| m.type_id.as_deref())
                        .and_then(|tid| self.rules.as_ref().and_then(|r| r.get(tid)))
                        .is_some_and(|t| t.special.capacity > 0)
                });
                self.feedback
                    .record_order(OrderKind::Attack, tick, unit, -1, -1, target, control);
            } else if battle.player_interaction_target(first) == Some(target) {
                self.feedback
                    .record_order(OrderKind::Occupy, tick, first, -1, -1, target, false);
            }
            self.refresh_session_vision();
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    /// Resolve a special click using live rules. No path queries or order mutation here.
    pub fn contextual_order(&self, ids: &[u32], target: u32) -> Option<Request> {
        let battle = self.battle.as_ref()?;
        let tgt = unit_by_sorted_id(battle.units(), target)?;
        if !valid_ids_len(ids)
            || !player_owned(battle, ids)
            || tgt.hp <= 0
            || !unit_visible(tgt, self.vision.as_ref(), battle)
        {
            return None;
        }
        if battle.disarm_cursor(ids, target) {
            let responders: Vec<_> = ids
                .iter()
                .copied()
                .filter(|&id| battle.can_disarm_charge(id, target))
                .collect();
            return (!responders.is_empty()).then_some(Request::DisarmCharge {
                ids: responders,
                target,
            });
        }
        if ids == [target] {
            if self.occupied_shelter(target) || battle.can_exit_facility(target) {
                return Some(Request::Unload { id: target });
            }
            return (battle.bunker_host(target).is_some() || battle.can_toggle_stance(target))
                .then_some(Request::Deploy { id: target });
        }
        if let [id] = ids {
            if battle.can_plant_charge(*id, target) {
                return Some(Request::PlantCharge { id: *id, target });
            }
        }
        if tgt.kind != KIND_BASE && battle.orders_allied(0, tgt.side) {
            let repairers: Vec<_> = ids
                .iter()
                .copied()
                .filter(|&id| battle.can_repair_target(id, target))
                .collect();
            if !repairers.is_empty() {
                return Some(Request::RepairTarget {
                    ids: repairers,
                    target,
                });
            }
        }
        if tgt.kind == rera21_sim::battle::KIND_TANK && !ids.contains(&target) {
            let rules = self.rules.as_ref()?;
            let host = techno_for(&self.unit_meta, rules, target)?;
            let riders = ids
                .iter()
                .filter_map(|&id| Some((id, techno_for(&self.unit_meta, rules, id)?.size)));
            let ids = battle.boarding_candidates(target, host.passengers, host.size_limit, riders);
            return (!ids.is_empty()).then_some(Request::Board { ids, target });
        }
        if tgt.kind == KIND_BASE {
            if let Some(order) = self.mining_dock_order(ids, target) {
                return Some(order);
            }
            for &id in ids {
                if battle.visible_ivan_ticks(target).is_none() {
                    match battle.engineer_target(id, target) {
                        Some(true) => return Some(Request::Capture { id, target }),
                        Some(false) => return Some(Request::EngineerRepair { id, target }),
                        None => {}
                    }
                }
                if battle.can_infiltrate(id, target) {
                    return Some(Request::Infiltrate { id, target });
                }
                if battle.can_demolish(id, target) {
                    return Some(Request::Demolish { id, target });
                }
            }
            if let Some(ids) = battle.facility_entrants(ids, target) {
                return Some(Request::EnterFacility { ids, target });
            }
        }
        None
    }

    fn plant_timed_charge(&mut self, id: u32, target: u32) -> BattleResponse {
        if !matches!(
            self.contextual_order(&[id], target),
            Some(Request::PlantCharge { .. })
        ) {
            return BattleResponse::error("invalid_charge");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if battle.order_place_bomb(&[id], target, false) == 0 {
            return BattleResponse::error("invalid_charge");
        }
        self.harvest.interrupt(&[id], battle.tick_count());
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&[id]);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn disarm_charge(&mut self, ids: &[u32], target: u32) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !valid_ids_len(ids)
            || !player_owned(battle, ids)
            || !unit_by_sorted_id(battle.units(), target)
                .is_some_and(|unit| unit_visible(unit, self.vision.as_ref(), battle))
        {
            return BattleResponse::error("invalid_disarm");
        }
        let tick = battle.tick_count();
        let accepted = battle.order_disarm_charge(ids, target);
        if accepted.is_empty() {
            return BattleResponse::error("invalid_disarm");
        }
        self.harvest.interrupt(accepted, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(accepted);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn repair_target(&mut self, ids: &[u32], target: u32) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !valid_ids_len(ids)
            || !player_owned(battle, ids)
            || !unit_by_sorted_id(battle.units(), target)
                .is_some_and(|t| unit_visible(t, self.vision.as_ref(), battle))
        {
            return BattleResponse::error("invalid_repair");
        }
        let tick = battle.tick_count();
        let accepted = battle.order_repair_target(ids, target);
        if accepted.is_empty() {
            return BattleResponse::error("invalid_repair");
        }
        self.harvest.interrupt(accepted, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(accepted);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn service_with_engineer(&mut self, id: u32, target: u32) -> BattleResponse {
        if !matches!(
            self.contextual_order(&[id], target),
            Some(Request::EngineerRepair { .. })
        ) {
            return BattleResponse::error("invalid_repair");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !battle.repair_building(id, target) {
            return BattleResponse::error("invalid_repair");
        }
        self.harvest.interrupt(&[id], battle.tick_count());
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&[id]);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    /// Read-only garrison admission for local order UI (same static gates as sim).
    ///
    /// Requires a live battle, non-empty player-owned `ids`, a
    /// living explored target, then forwards to [`Battle::can_garrison`]. Does not
    /// mutate session / DTO state. Host-local; not on the network request surface.
    pub fn can_garrison(&self, ids: &[u32], target: u32) -> bool {
        if ids.is_empty() {
            return false;
        }
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        if !player_owned(battle, ids) {
            return false;
        }
        let Some(tgt) = battle
            .units()
            .iter()
            .find(|unit| unit.id == target && unit.hp > 0)
        else {
            return false;
        };
        if let Some(vision) = self.vision.as_ref() {
            if !unit_visible(tgt, Some(vision), battle) {
                return false;
            }
        }
        battle.can_garrison(ids, target)
    }

    /// Bind the playable-cell mask at native tick 0 only.
    ///
    /// `cells` is row-major `width × height` (`true` = playable). Rejects when
    /// no battle is running, `tick ≠ 0`, or the length does not match the map.
    /// Forwards to [`Battle::set_playable`]; does not alter terrain, void,
    /// structures, vision, or mission scripts. Not part of the network surface.
    pub fn set_playable(&mut self, cells: Vec<bool>) -> bool {
        let Some(battle) = self.battle.as_mut() else {
            return false;
        };
        if battle.tick_count() != 0 {
            return false;
        }
        let expected = (self.width as usize).saturating_mul(self.height as usize);
        if cells.len() != expected {
            return false;
        }
        battle.set_playable(cells)
    }

    /// The area that is open to the players at the current step.
    pub fn map_view(&self) -> Option<MapView> {
        self.map_view
    }

    /// Take over the area a mission action has opened.
    fn apply_map_view(&mut self) {
        let Some(rect) = self.mission.as_mut().and_then(Mission::take_map_view) else {
            return;
        };
        let (Some(view), Some(battle)) = (self.map_view.as_mut(), self.battle.as_mut()) else {
            return;
        };
        *view = MapView::new(view.map, rect);
        let grid = battle.terrain_grid();
        let mut open = Vec::with_capacity((self.width * self.height).max(0) as usize);
        for y in 0..self.height {
            open.extend((0..self.width).map(|x| {
                let (level, ramp) = grid
                    .and_then(|g| g.get(x, y))
                    .map_or((0, 0), |c| (c.z, c.ramp));
                view.contains(x, y, level, ramp)
            }));
        }
        battle.reopen_playable(open);
        self.support.reopen_edges(*view);
    }

    /// Retained footprint `(w, h)` for a living, visible kind-2 structure.
    ///
    /// Resolves via [`unit_by_sorted_id`], requires `hp > 0`, and withholds when
    /// the unit fails [`unit_visible`] under the session shroud. Forwards to
    /// [`Battle::structure_size`] otherwise. Does not invent fallbacks.
    pub fn structure_size(&self, id: u32) -> Option<(i32, i32)> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.hp <= 0 {
            return None;
        }
        if !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        battle.structure_size(id)
    }

    /// A single selected producer shows its role before its grid contribution.
    /// Inspection of another house never reveals a production or power state.
    pub fn structure_readout(&self, id: u32) -> Option<StructureReadout> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.side != rera21_sim::battle::SIDE_PLAYER
            || unit.kind != KIND_BASE
            || unit.hp <= 0
            || (battle.buildup(id).is_some() && !self.packing.iter().any(|order| order.id == id))
            || !unit_visible(unit, self.vision.as_ref(), battle)
        {
            return None;
        }
        let techno = techno_for(&self.unit_meta, self.rules.as_ref()?, id)?;
        if self.factory.is_primary(id, techno) {
            Some(StructureReadout::Primary)
        } else {
            (techno.power > 0).then_some(StructureReadout::Grid)
        }
    }

    /// Classification for an already projected object. Hidden units are not
    /// exposed. A drawn building can consume a band without joining the group.
    pub fn marquee_candidate(&self, id: u32) -> Option<bool> {
        let battle = self.battle.as_ref()?;
        let unit = unit_by_sorted_id(battle.units(), id)?;
        if unit.hp <= 0 || !unit_visible(unit, self.vision.as_ref(), battle) {
            return None;
        }
        let building = unit.kind == KIND_BASE;
        // Both visible anchors consume a marquee. Neither can join it.
        // A miss would reinterpret release over the hull as a deploy click.
        if battle.is_power_offline(id)
            || battle.bunker_host(id).is_some()
            || (building && battle.bunker_vehicle(id).is_some())
            || battle.recruit_inside(id)
        {
            return Some(false);
        }
        let Some(techno) = self
            .rules
            .as_ref()
            .and_then(|r| techno_for(&self.unit_meta, r, id))
        else {
            return Some(!building);
        };
        let selectable = techno.marquee?;
        Some(
            selectable
                && (!building
                    || (!techno.undeploys_into.is_empty()
                        && battle.structure_size(id) == Some((1, 1)))),
        )
    }

    /// Bind native map ore overlays at tick 0 only.
    ///
    /// Each row is `[rx, ry, raw_data, price_per_portion]`. Validates the whole
    /// batch first (in-bounds cells, `data` in `0..=255`, `price` in `1..=65535`,
    /// no duplicate coordinates); on success forwards to [`Harvest::set_map_ore`].
    /// Failed batches leave harvest untouched. Not part of the network surface.
    pub fn set_map_ore(&mut self, cells: &[[i32; 4]]) -> bool {
        let Some(battle) = self.battle.as_mut() else {
            return false;
        };
        if battle.tick_count() != 0 {
            return false;
        }
        let width = self.width;
        let height = self.height;
        let mut seen = HashSet::with_capacity(cells.len());
        for row in cells {
            let x = row[0];
            let y = row[1];
            let data = row[2];
            let price = row[3];
            if x < 0 || y < 0 || x >= width || y >= height {
                return false;
            }
            if !(0..=255).contains(&data) {
                return false;
            }
            if !(1..=65535).contains(&price) {
                return false;
            }
            if !seen.insert((x, y)) {
                return false;
            }
        }
        if self.harvest.minerals_configured() {
            return false;
        }
        self.harvest.replace_map_ore(battle, cells);
        true
    }

    /// Publish map-ore cell draw updates since the last drain.
    ///
    /// Proxies [`Harvest::drain_ore_updates`]: `Some(data)` is the new live frame,
    /// `None` means the overlay was removed. Host-local draw only.
    pub fn drain_ore_updates(&mut self, apply: impl FnMut(i32, i32, Option<u8>)) {
        self.harvest.drain_ore_updates(apply);
    }

    pub fn handle(&mut self, input: &[u8]) -> BattleResponse {
        if input.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return BattleResponse::error("invalid_request");
        }
        let request = match serde_json::from_slice::<Request>(input) {
            Ok(request) => request,
            Err(_) => return BattleResponse::error("invalid_request"),
        };
        self.dispatch(request)
    }

    /// Typed command entry used by the native desktop path.
    /// Retains locked-input rejection and all post-parse validation.
    pub fn dispatch(&mut self, request: Request) -> BattleResponse {
        let allow_when_locked = matches!(
            &request,
            Request::Start(_) | Request::Step { .. } | Request::State {}
        );
        if !allow_when_locked && self.mission.as_ref().is_some_and(Mission::input_locked) {
            return BattleResponse::error("input_locked");
        }
        match request {
            Request::Start(req) => self.start(*req, None),
            Request::Step { ticks, selected } => self.step(ticks, &selected),
            Request::Move { ids, x, y } => self.move_units(&ids, x, y),
            Request::Gather { ids, x, y } => self.gather_units(&ids, x, y),
            Request::Dock { ids, target } => self.dock_miners(&ids, target),
            Request::Attack { ids, target } => self.attack_units(&ids, target, false),
            Request::ForceAttack { ids, target } => {
                self.force_attack(ids, rera21_sim::orders::OrderFocus::Unit { id: target })
            }
            Request::AttackGround { ids, x, y } => {
                self.force_attack(ids, rera21_sim::orders::OrderFocus::Cell { x, y })
            }
            Request::AttackTerrain { ids, x, y, force } => self.attack_terrain(ids, x, y, force),
            Request::Produce { kind } => self.produce_unit(kind),
            Request::Cancel {} => self.cancel_produce(),
            Request::Repair { id } => self.repair_unit(id),
            Request::Stop { ids } => self.stop_units(&ids),
            Request::AttackMove { ids, x, y } => self.attack_move_units(&ids, x, y),
            Request::Guard { ids } => self.guard_units(&ids),
            Request::Scatter { ids } => self.scatter_units(&ids),
            Request::State {} => self.state(),
            Request::Build { type_id } => self.build_unit(&type_id),
            Request::PauseBuild { type_id } => self.pause_build(&type_id),
            Request::Place { x, y, type_id } => self.place_structure(x, y, type_id.as_deref()),
            Request::Sell { id } => self.sell_structure(id),
            Request::SellWall { x, y } => self.sell_wall(x, y),
            Request::CancelBuild { type_id } => self.cancel_build(type_id.as_deref(), false),
            Request::CancelAllBuild { type_id } => self.cancel_build(Some(&type_id), true),
            Request::Deploy { id } => self.deploy_unit(id),
            Request::SetPrimary { id } => self.choose_primary(id),
            Request::DeploySelected { ids } => self.deploy_selected_units(&ids),
            Request::Board { ids, target } => self.board_units(&ids, target),
            Request::Unload { id } => self.unload_unit(id),
            Request::Capture { id, target } => self.capture_building(id, target),
            Request::EngineerRepair { id, target } => self.service_with_engineer(id, target),
            Request::RepairTarget { ids, target } => self.repair_target(&ids, target),
            Request::Infiltrate { id, target } => self.infiltrate_building(id, target),
            Request::EnterFacility { ids, target } => self.enter_facility(&ids, target),
            Request::PlantCharge { id, target } => self.plant_timed_charge(id, target),
            Request::DisarmCharge { ids, target } => self.disarm_charge(&ids, target),
            Request::Demolish { id, target } => self.demolish_building(id, target),
            Request::GroupTarget { ids, target } => self.group_target(ids, target),
            Request::Garrison { ids, target } => self.garrison_units(&ids, target),
            Request::Support { key, x, y } => self.activate_support(&key, x, y),
            Request::ChronoShift {
                key,
                source,
                target,
            } => {
                let Some(idx) = self.chrono_source(&key, source) else {
                    return BattleResponse::error("invalid_support");
                };
                if !self.valid_support_cell(target) {
                    return BattleResponse::error("invalid_support");
                }
                self.support.shift_pair(idx, source, target);
                self.snapshot_shots(Vec::new(), Vec::new())
            }
        }
    }

    fn start(&mut self, req: StartRequest, opening: Option<NativeOpening<'_>>) -> BattleResponse {
        let native = opening.is_some();
        let Some(profile) = classic::builtins().resolve(&req.profile_id) else {
            return BattleResponse::error("unknown_profile");
        };
        let Some(difficulty) = parse_start_difficulty(&req.difficulty) else {
            return BattleResponse::error("invalid_request");
        };
        if let Err(code) = validate_skirmish_seats(&req) {
            return BattleResponse::error(code);
        }
        // Native opening masks must match the start grid before any session write.
        if let Some(ref open) = opening {
            let cells = (req.width as usize).saturating_mul(req.height as usize);
            if open.playable.len() != cells || open.ground_levels.len() != cells {
                return BattleResponse::error("invalid_request");
            }
            if !open.terrain.is_empty() && open.terrain.len() != cells {
                return BattleResponse::error("invalid_request");
            }
        }
        let stock = profile.module.economy == classic::Economy::StockResources;

        let mut rules = req.rules.as_ref().map(|sections| {
            Rules::for_session(
                sections,
                req.campaign,
                req.profile_id.eq_ignore_ascii_case("ra2"),
            )
        });
        if let Some(rules) = rules.as_mut() {
            rules.bind_infantry_deploy_timing(&req.infantry_deploy_timing);
            rules.mp.mcv_redeploys =
                !req.campaign && req.mcv_redeploys.unwrap_or(rules.mp.mcv_redeploys);
        }
        let free_radar = req
            .scenario
            .as_ref()
            .and_then(|map| section_entry(map, "Basic", "FreeRadar"))
            .is_some_and(|value| crate::rules::parse_bool(value, false));
        let radar_configured = free_radar
            || req
                .rules
                .as_ref()
                .zip(rules.as_ref())
                .is_some_and(|(sections, rules)| {
                    sections.iter().any(|(id, entries)| {
                        entries
                            .iter()
                            .any(|(key, _)| key.eq_ignore_ascii_case("Radar"))
                            && rules.get(id).is_some_and(|t| t.kind == KIND_BASE)
                    })
                });
        let mut unit_meta = HashMap::new();
        let mut footprints = HashMap::new();
        let share_spots = opening.is_some()
            && profile.module.uses_stock_opening_budget()
            && !req.campaign
            && !req.skirmish_seats.is_empty();
        let mut prepared = match prepare_battle(
            &req,
            rules.as_ref(),
            &mut unit_meta,
            &mut footprints,
            share_spots,
        ) {
            Ok(battle) => battle,
            Err(code) => return BattleResponse::error(code),
        };
        let mut support =
            support::Support::for_session(req.rules.as_ref(), req.faction, rules.as_ref());
        support.configure_airspace(&req, rules.as_ref());
        let campaign_houses = houses::initialize(&mut prepared, &req);
        if opening.is_some() {
            prepared.start_object_visits(&req.placement_order);
        }
        prepared.initialize_reports(&req.placement_order);
        prepared.reserve_hidden_cells(&req.hidden_cells);
        if let Err(code) = apply_skirmish_teams(&mut prepared, &req.skirmish_seats) {
            return BattleResponse::error(code);
        }
        if !req.campaign {
            prepared.set_miner_lane_assist(req.skirmish_assists.miner_lane);
            prepared.set_ai_exit_assist(req.skirmish_assists.ai_exit);
        }
        // Profile flag only — never infer from economy / filename / faction.
        prepared.set_strict_garrison(profile.module.strict_garrison);
        if let Some(rules) = &rules {
            prepared.set_aircraft_pose_dir(rules.general.audio_visual.pose_dir);
            let hover = &rules.general.hover;
            prepared.set_hover_suspension(
                hover.height_q16,
                hover.dampen_q16,
                hover.bob_ticks_q32,
                hover.gravity,
            );
            prepared.set_hover_travel(
                hover.acceleration_ticks_q32,
                hover.brake_ticks_q32,
                hover.boost_q16,
            );
            prepared.set_drive_stop_radius(rules.general.close_enough_256);
            prepared.set_ground_move_ticks(rules.general.move_ticks);
            prepared.set_chrono_rules(rules.general.chrono);
            prepared.set_cheer_cooldown(rules.general.cheer_cooldown);
            prepared.set_passive_search(
                rules.general.normal_targeting_delay,
                rules.general.guard_aa_ticks,
            );
            let general = &rules.general;
            prepared.set_infantry_guard_ticks(
                general.guard_ground_ticks,
                general.area_guard_ticks,
                general.sticky_ticks,
                general.guard_area_targeting_delay,
            );
            let delays = general.ai_auto_deploy_frames;
            let fallback = match difficulty {
                "hard" if req.campaign => delays[0],
                "easy" if req.campaign => delays[2],
                _ => delays[1],
            };
            prepared.set_default_auto_deploy_delay(fallback);
            for seat in req.skirmish_seats.iter().filter(|seat| seat.cpu != 0) {
                prepared
                    .set_auto_deploy_delay(seat.side, delays[opponent::difficulty_row(seat.cpu)]);
            }
        }
        prepared.enable_production(stock);
        if req.campaign {
            prepared.set_campaign(true);
        }
        prepared.scenario_sleep(&req.sleeping);

        apply_unit_mobility(&mut prepared, rules.as_ref(), &unit_meta);
        // Bind VTOL controllers after initial layers are known. A clear surface
        // permits grounded spawns, an occupied surface requires an air start.
        configure_known_units(&mut prepared, rules.as_ref(), &unit_meta);
        if let Some(rules_ref) = rules.as_ref() {
            prepared.set_overload(rules_ref.overload);
            prepared.enable_control_orders();
        }

        let campaign_credits = if req.campaign {
            campaign_starting_credits(req.scenario.as_ref())
        } else {
            None
        };

        let mut factory = if rules.is_some() {
            Factory::new(req.faction)
        } else {
            Factory::default()
        };
        let mut harvest = Harvest::new(&req.ore).with_gems(&req.gem_cells);
        harvest.read_minerals(req.scenario.as_ref(), req.rules.as_ref(), req.campaign);
        harvest.bind_land(&mut prepared, req.scenario.as_ref(), req.rules.as_ref());
        let damage_fire_types = damage_fire::catalog(
            profile.module.damage_fire_section,
            req.scenario.as_ref(),
            req.rules.as_ref(),
        );
        let damage_smoke = harvest.read_smoke(
            req.scenario.as_ref(),
            req.rules.as_ref(),
            rules
                .iter()
                .flat_map(|r| r.iter())
                .filter(|unit| matches!(unit.kind, rera21_sim::battle::KIND_TANK | KIND_BASE))
                .map(|unit| unit.id.as_str()),
        );

        let player_house = if req.campaign {
            campaign_player_house(req.scenario.as_ref())
        } else {
            None
        };
        // Bind the owning house and its country before building the first
        // catalog. Campaign house names need not be country identifiers.
        let country = if req.campaign {
            let field = |key| section_entry(req.scenario.as_ref()?, player_house.as_deref()?, key);
            if let Some(level) = field("TechLevel").and_then(|s| s.trim().parse::<i32>().ok()) {
                factory.set_max_tech(level);
            }
            field("Country")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(player_house.as_deref())
        } else {
            if let Some(rules) = &rules {
                factory.set_max_tech(i32::from(rules.mp.tech_level));
            }
            req.player_country.as_deref()
        };
        let country = country.map(str::to_owned);
        factory.set_country(country.as_deref());
        let mut start_credits = prepared.credits();
        if let Some(rules_ref) = rules.as_ref() {
            let credits = if req.campaign {
                campaign_credits.unwrap_or_else(|| prepared.credits())
            } else {
                req.starting_credits.unwrap_or(SKIRMISH_ECONOMY_CREDITS)
            };
            start_credits = credits;
            prepared.set_economy(credits);
            factory.refresh(&prepared, rules_ref, &unit_meta);
        }

        // Skirmish only: enabled flag + rules.
        // TODO(compat): AI opening credits currently mirror the player; replace when
        // per-seat / difficulty starting funds are configured separately.
        // Base AI (hold-and-fire) uses the same gate; campaign / no-rules stay off.
        // Multi-seat: one Opponent per computer side, ascending side order.
        let opponents = if !req.campaign && req.skirmish_ai && rules.is_some() {
            prepared.set_base_ai(true);
            if req.skirmish_seats.is_empty() {
                vec![opponent::Opponent::new(start_credits)]
            } else {
                let mut list: Vec<_> = req
                    .skirmish_seats
                    .iter()
                    .filter(|seat| seat.side != 0)
                    .map(|seat| {
                        let mut ai =
                            opponent::Opponent::for_side(start_credits, seat.side, seat.cpu);
                        if let Some((_, country)) = req
                            .skirmish_countries
                            .iter()
                            .find(|(side, _)| *side == seat.side)
                        {
                            ai.set_country(country);
                        }
                        ai
                    })
                    .collect();
                list.sort_by_key(opponent::Opponent::side);
                list
            }
        } else {
            Vec::new()
        };

        let mut registered_owners = HashSet::new();

        let environment = environment::Environment::read(req.scenario.as_ref(), req.rules.as_ref());
        let map_view = req.scenario.as_ref().and_then(MapView::from_scenario);
        let mut mission = if req.campaign {
            req.scenario.map(|sections| {
                let mut mission = Mission::with_rules(
                    &filter_pack_sections(sections),
                    req.rules.as_ref(),
                    difficulty,
                );
                mission.bind_campaign_profile(&profile.module);
                mission.seed_recruitment(&req.map_recruitment);
                mission.carry_globals(req.mission_globals);
                mission
            })
        } else {
            None
        };

        let mut next_id = prepared
            .units()
            .iter()
            .map(|unit| unit.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);

        // Reserve footprints for every living building so placement cannot crush
        // the construction yard. Terrain conflicts are ignored so campaigns start.
        reserve_starting_structures(&mut prepared, &unit_meta, &footprints, rules.as_ref());
        if let Some(rules_ref) = rules.as_ref() {
            factory::register_starting_aprons(&mut prepared, rules_ref, &unit_meta);
        }

        // Native path: playable / height / facings / terrain once after reserve,
        // before the first mission advance / script so t0 height, playable, and
        // yaw are live. Overlay / smudge / bridge packs seed after bindings.open.
        let mut pending_overlays: Vec<(i32, i32, u16, u8)> = Vec::new();
        let mut pending_smudges: Vec<(i32, i32, u16, u8, u8, bool, bool)> = Vec::new();
        let mut pending_bridges: Vec<(i32, i32, u16, u16)> = Vec::new();
        let mut pending_terrain: Vec<u8> = Vec::new();
        let mut pending_levels: Vec<u8> = Vec::new();
        let mut native_field_seed = false;
        let aircraft_facings = opening.as_ref().map(|o| o.facings);
        if let Some(open) = opening {
            let NativeOpening {
                playable,
                ground_levels,
                facings,
                terrain,
                ramps,
                terrain_objects,
                overlays,
                smudges,
                bridges,
            } = open;
            pending_overlays = overlays;
            pending_smudges = smudges;
            pending_bridges = bridges;
            pending_terrain = terrain.clone();
            pending_levels = ground_levels.clone();
            native_field_seed = true;
            apply_native_opening(
                &mut prepared,
                playable,
                ground_levels,
                facings,
                terrain,
                req.width,
                req.height,
            );
            if let Some(mut grid) = prepared.terrain_grid_mut() {
                if let Some(rules) = &rules {
                    grid.set_land_speeds(rules.land_speeds);
                }
                for (x, y, shape) in ramps {
                    if let Some(mut cell) = grid.get_mut(x, y) {
                        cell.ramp = shape;
                    }
                }
                let tree_hp = rules.as_ref().map_or(0, |r| r.general.tree_strength);
                for mut piece in terrain_objects {
                    if piece.hp == -1 {
                        piece.hp = tree_hp;
                    }
                    grid.place_object(piece);
                }
            }
        }

        // Support catalog before tick-0 effects so 129/132/133 can touch owned charges.
        support.bind_defenders(&req.skirmish_seats);
        support.configure_sky(
            environment.dominator_interval,
            environment.ambient_step_1000,
            environment.dominator.ambient,
        );
        support.sync(&prepared, &unit_meta, factory.control_powered());

        // Field + bridges before first mission observe so event 31 can seed at tick 0.
        let seat_pairs: Vec<(u8, u8)> =
            req.skirmish_seats.iter().map(|s| (s.side, s.cpu)).collect();
        let field_open = bindings::FieldOpen {
            humans: bindings::human_seat_count(&seat_pairs, req.campaign),
            crates_appear: bindings::crates_appear(rules.as_ref(), req.campaign),
            seed: req.simulation_seed,
        };
        let mut vision_sides: Vec<u8> = if req.skirmish_seats.is_empty() {
            vec![0, 1]
        } else {
            req.skirmish_seats.iter().map(|s| s.side).collect()
        };
        vision_sides.sort_unstable();
        vision_sides.dedup();
        if free_radar {
            for &side in &vision_sides {
                prepared.set_free_radar(side, true);
            }
        }
        let bind_ctx = bindings::BindContext {
            faction: req.faction,
            country,
            vision_sides,
            map_w: req.width,
            map_h: req.height,
            grid_powered: factory.control_powered(),
        };
        // Birth uniforms and country-specific ranks need the actual owner on the first bind.
        let mut abilities = abilities::SessionAbilities::from_rules(
            rules.as_ref(),
            &mut prepared,
            bind_ctx.faction,
            bind_ctx.country.as_deref(),
            bind_ctx.grid_powered,
        );
        abilities.set_seat_countries(&req.skirmish_countries);
        if let Some(mission) = mission.as_mut() {
            mission.houses = campaign_houses;
            // Campaign only: one script-RNG reset per mission load / replay.
            mission.set_script_seed(req.simulation_seed);
            if let (Some(sections), Some(catalog)) = (req.rules.as_ref(), rules.as_ref()) {
                mission.bind_patrol(sections, catalog);
            }
            seed_mission_owners(
                mission,
                &prepared,
                &req.owners,
                player_house.as_deref(),
                &mut registered_owners,
            );
            mission.seed_battle_houses(&mut prepared);
            prepared.configure_mission_sight(
                rules.as_ref().is_some_and(|r| r.intel_share()),
                mission.houses.passive_slots(mission),
            );
            if let Some(rules) = rules.as_ref() {
                abilities.bind_campaign_crew(
                    &mut prepared,
                    rules,
                    mission,
                    player_house.as_deref(),
                );
            }
        }
        if !req.campaign {
            // Every skirmish seat starts allied with this one of the passive
            // map owners. The other stays open to direct attacks.
            for (id, _) in req
                .owners
                .iter()
                .filter(|(_, owner)| owner.trim().eq_ignore_ascii_case("Special"))
            {
                if let Ok(id) = id.parse() {
                    prepared.set_common_ally(id);
                }
            }
        }
        let mut session_bindings = bindings::SessionBindings::default();
        session_bindings.open_with_context(
            &mut prepared,
            rules.as_ref(),
            &unit_meta,
            field_open,
            bind_ctx,
            abilities,
        );
        if let Some(rules) = rules.as_ref() {
            for (&(index, mode), &payloads) in &rules.death_payloads {
                if let Some(unit) = rules.get_by_index(index) {
                    prepared.bind_death_payloads(
                        session_bindings.abilities.type_key_of(&unit.id),
                        mode,
                        payloads,
                    );
                }
            }
        }
        for (name, vent) in damage_smoke {
            prepared.bind_damage_smoke(session_bindings.abilities.type_key_of(name), vent);
        }
        prepared.field_set_lighting(environment.map.state());
        if let Some(m) = mission.as_mut() {
            m.set_map_lighting_profiles(environment.map.state(), environment.storm.state());
        }
        if native_field_seed {
            let w = req.width.max(0) as u16;
            let h = req.height.max(0) as u16;
            if let Some(rules) = rules.as_ref() {
                field::seed_crate_overlays(
                    &mut prepared,
                    rules,
                    req.campaign,
                    &mut pending_overlays,
                );
            }
            session_bindings.seed_field(
                &mut prepared,
                w,
                h,
                &pending_terrain,
                &pending_levels,
                &pending_overlays,
                &pending_smudges,
                &pending_bridges,
            );
        }
        for &id in &req.bridge_units {
            let rows = prepared.units();
            let valid = rows
                .binary_search_by_key(&id, |unit| unit.id)
                .ok()
                .map(|i| &rows[i])
                .filter(|unit| unit.kind != KIND_BASE)
                .and_then(|unit| prepared.terrain_grid()?.get(unit.x, unit.y))
                .is_some_and(|cell| cell.bridge_land.is_some());
            if !valid || !prepared.set_loco_bridge(id, true) {
                return BattleResponse::error("invalid_layout");
            }
        }
        session_bindings.rebind_roster(&mut prepared, rules.as_ref(), &unit_meta);

        if let Some(rules) = rules.as_ref() {
            if !req.campaign && rules.general.veteran.initial_veteran {
                for unit in &req.units {
                    if unit.kind != KIND_BASE && unit.side != SIDE_NEUTRAL {
                        prepared.seed_veterancy(unit.id, 100);
                    }
                }
            }
            for &(id, percent) in &req.map_veterancy {
                prepared.seed_veterancy(id, percent);
            }
        }

        for &(id, facing) in &req.placement_order {
            prepared.seed_airport_heading(id, facing);
        }

        // The airport controller is bound after foundations are reserved.
        if let Some(facings) = aircraft_facings {
            for (&id, &yaw) in facings {
                if prepared.aircraft_offset_256(id).is_some() {
                    let _ = prepared.seed_body_yaw(id, yaw);
                }
            }
        }

        if !req.campaign
            && let Some(rules) = rules.as_ref()
        {
            prepared.set_approach_reset(rules.general.approach_reset_multiplier);
        }
        // Resolve authored spots after binding flight profiles and terrain,
        // before an opening mission can cause lift.
        if rules.is_some() {
            prepared.seed_infantry_spots(&req.infantry_spots);
        }
        if req.campaign
            && let Some(rules) = rules.as_ref()
        {
            // Initial orders need the real weapons and target layers, but must
            // precede tick-zero scripts so explicit mission actions may override.
            let hunters: Vec<_> = req
                .hunting
                .into_iter()
                .filter(|&id| {
                    techno_for(&unit_meta, rules, id).is_some_and(|t| {
                        !t.harvester
                            && !rules.is_pad_aircraft(&t.id)
                            && (t.mobility != MOBILITY_FLY || t.jumpjet.is_some())
                    })
                })
                .collect();
            prepared.configure_ground_hunt(
                rules.general.hunt_ticks,
                rules.general.approach_reset_multiplier,
                &req.placement_order,
            );
            prepared.scenario_hunt(&hunters);
        }
        if let Some(rules) = rules.as_ref() {
            for &id in &req.area_guarding {
                if req.campaign
                    || unit_by_sorted_id(prepared.units(), id)
                        .is_some_and(|unit| unit.side == SIDE_NEUTRAL)
                {
                    prepared.scenario_area_guard(id);
                }
            }
            if req.campaign {
                for &id in &req.sticky {
                    prepared.scenario_sticky(id);
                }
            }
            for &id in &req.guarding {
                if !req.campaign
                    && !unit_by_sorted_id(prepared.units(), id)
                        .is_some_and(|unit| unit.side == SIDE_NEUTRAL)
                {
                    continue;
                }
                if techno_for(&unit_meta, rules, id)
                    .is_some_and(|t| t.jumpjet.is_some() && !t.harvester)
                {
                    prepared.scenario_jumpjet_guard(id);
                } else {
                    prepared.scenario_ground_guard(id, rules.general.guard_ground_ticks);
                }
            }
        }

        if let Some(mission) = mission.as_mut() {
            let object_tags = registerable_object_tags(&req.object_tags);
            mission.configure_world(req.rules.as_ref(), &object_tags);
            mission.observe_population(prepared.units(), prepared.credits());
            // Bridges already seeded → observe_bridges baselines event 31 at first read.
            observe_mission_world(mission, &prepared, rules.as_ref(), &unit_meta);
            mission.observe_types(rules.as_ref(), live_type_ids(prepared.units(), &unit_meta));
            let arrivals = mission.advance(0);
            // Observe consumed prior-window events; clear before effects may record new ones.
            prepared.clear_campaign_events();
            let tech_changed = effects::apply(
                &mut prepared,
                rules.as_mut(),
                &mut unit_meta,
                &mut next_id,
                mission,
                &mut registered_owners,
                &mut support,
            );
            if tech_changed {
                if let Some(rules_ref) = rules.as_ref() {
                    factory.refresh_after_tech_change(&prepared, rules_ref, &unit_meta);
                }
            }
            spawn_bound_arrivals(
                &mut prepared,
                rules.as_ref(),
                &mut unit_meta,
                &mut next_id,
                Some(mission),
                Some(&mut registered_owners),
                &mut support,
                &mut session_bindings,
                arrivals,
            );
            // After tick-0 reinforcements: resolve pending team/building flashes.
            bind_session_flashes(mission, &prepared, &unit_meta);
            // Arrival-granted pads join ownership after spawn.
            support.sync(&prepared, &unit_meta, factory.control_powered());
        }

        if let Some(mission) = mission.as_mut() {
            // Tick 0 may already declare the result. Only a native battle lingers on it.
            let savour = rules
                .as_ref()
                .filter(|_| native)
                .map_or(0, |r| r.general.audio_visual.savour_ticks);
            if let Some(ending) = mission
                .ending()
                .filter(|e| e.due(prepared.tick_count(), savour))
            {
                prepared.end_campaign(ending.winner());
            }
            // Tick 0 team scripts after spawn + opening seeds; skip if already ended.
            if prepared.winner().is_none() {
                match rules.as_ref() {
                    Some(rules_ref) => {
                        let deploy = ScriptDeploy::new(rules_ref, &mut factory, &mut unit_meta);
                        mission.tick_teams_with_deploy(&mut prepared, Some(deploy));
                    }
                    None => mission.tick_teams_with_deploy(&mut prepared, None),
                }
            }
            if let Some(rules_ref) = rules.as_ref() {
                factory.refresh(&prepared, rules_ref, &unit_meta);
            }
        }

        let screen_sight = req.shroud.then(|| {
            ScreenSight::new(
                req.width,
                req.height,
                req.rules
                    .as_ref()
                    .and_then(|r| section_entry(r, "General", "RevealByHeight"))
                    .is_none_or(|v| {
                        !matches!(
                            v.split(';')
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase()
                                .as_str(),
                            "no" | "false" | "0"
                        )
                    }),
            )
        });
        let vision = req.shroud.then(|| VisionState::new(req.width, req.height));

        // After tick-0 mission work; borrow rules sections before `req` ends.
        let mut facilities = facilities::Facilities::new(req.rules.as_ref(), &prepared, &unit_meta);
        // Spy / hospital / grind Quarters live before the first economy tick.
        prepared.set_clone_recycling(req.profile_id.eq_ignore_ascii_case("ra2"));
        facilities.bind_quarters(&mut prepared, &unit_meta);
        // Final ownership sync (no charge advance yet on open).
        support.sync(&prepared, &unit_meta, factory.control_powered());

        // Hosted seats only: defer auto-win and (re)build settlement on commit.
        // Failures above return early so the prior session stays untouched.
        let settlement = if !req.campaign && !req.skirmish_seats.is_empty() {
            prepared.manage_skirmish_end();
            settlement::Settlement::new(&req.skirmish_seats, req.short_game)
        } else {
            settlement::Settlement::default()
        };

        // Tick-0 arrivals may have added units — rebind sensors / rad flags once.
        session_bindings.rebind_roster(&mut prepared, rules.as_ref(), &unit_meta);
        let (grow_tib, grow_vein) = if let Some(ref m) = mission {
            (m.tiberium_growth(), m.vein_growth())
        } else {
            bindings::growth_flags(rules.as_ref(), req.campaign)
        };
        harvest.set_growth_flags(grow_tib, grow_vein);
        if let Some(rules) = rules.as_ref() {
            harvest.bind_player_miners(&mut prepared, rules, &unit_meta, &req.guarding);
            if req.campaign && !req.harvesting.is_empty() {
                harvest.start_harvesting(&mut prepared, rules, &unit_meta, &req.harvesting);
            }
        }

        // Local pause only when the profile allows and this is not a campaign.
        let allow_pause = profile.module.opening.allow_pause && !req.campaign;

        // A new counter rolls up from zero. The treasury is already spendable.
        self.sidebar_balance = sidebar_balance::Balance::default();
        self.battle = Some(prepared);
        self.packing.clear();
        self.sales.clear();
        self.sale_cues.clear();
        self.ground_marks = GroundMarks::default();
        self.visuals.clear();
        self.damage_cues.clear();
        self.deployment_cues.clear();
        self.facility_cues.clear();
        self.infiltration_cues.clear();
        self.support.cues.clear();
        self.missile_samples.clear();
        self.obscured_rounds.clear();
        self.round_holds.clear();
        self.rider_shots.clear();
        self.weapon_cues.clear();
        self.chute_cues.clear();
        self.wake_samples.clear();
        self.fragment_effects.clear();
        self.damage_fire_types = damage_fire_types;
        self.stock = stock;
        self.width = req.width;
        self.height = req.height;
        self.map_view = map_view;
        self.rules = rules;
        self.mission = mission;
        self.unit_meta = unit_meta;
        self.next_id = next_id;
        self.factory = factory;
        self.harvest = harvest;
        self.facilities = facilities;
        self.opponents = opponents;
        self.vision = vision;
        self.screen_sight = screen_sight;
        self.observer_rings = vision::ObserverRings::for_profile(
            profile.id,
            self.rules
                .as_ref()
                .map_or(0, |r| r.general.leptons_per_sight_increase),
        );
        self.satellite = vision::SatelliteSight::default();
        self.registered_owners = registered_owners;
        self.player_house = player_house;
        self.wings = wings::Wings::default();
        self.support = support;
        self.settlement = settlement;
        self.building_delivery = None;
        self.environment = environment;
        self.reset_radiation_field();
        self.bindings = session_bindings;
        self.actions = actions::SessionActions::new(0);
        self.clock = MatchClock::new();
        self.opening_sync = opening::OpeningSync::default();
        self.feedback.clear();
        self.allow_pause = allow_pause;
        self.strategy_share = opponent::StrategyShare::default();
        self.alive_roster.clear();
        self.crew_skip.clear();
        self.crew_filtered.clear();
        self.sight_scratch.clear();
        self.ally_vision_pairs.clear();
        self.radar_hud = RadarHud::new(16);
        self.radar_configured = radar_configured;
        // Bind AI rule kits once at open; tick_with_share refreshes when Rules mutate.
        if let Some(rules) = self.rules.as_ref() {
            for opp in &mut self.opponents {
                opp.bind_rules(rules);
                self.settlement
                    .players_mut()
                    .set_credits(opp.side(), opp.credits());
            }
        }
        // Bind tick-zero arrivals before revealing. Mission effects override live sight.
        if self.vision.is_some() {
            self.paint_local_vision();
        }
        if let (Some(screen), Some(mission), Some(battle)) =
            (&self.screen_sight, &mut self.mission, &self.battle)
        {
            mission.seed_discovery(|x, y| screen.discovers(battle, x, y));
            let sight = mission.drain_sight();
            self.apply_mission_sight(sight);
        }
        self.apply_map_view();
        // Seed shared vision + AllyReveal for seats that already share alliances.
        self.sync_opening_shared_vision();
        self.sync_diplomacy_vision(true);
        self.refresh_home_center(true);
        self.state()
    }

    fn step(&mut self, ticks: u32, selected: &[u32]) -> BattleResponse {
        self.step_while(ticks, selected, || true)
    }

    /// Run one local presentation batch. The host can stop between complete
    /// ticks, never inside a tick. Fixed steps and network commands use step().
    pub fn step_while(
        &mut self,
        ticks: u32,
        selected: &[u32],
        mut continue_batch: impl FnMut() -> bool,
    ) -> BattleResponse {
        if !(MIN_TICKS..=MAX_TICKS).contains(&ticks) {
            return BattleResponse::error("invalid_ticks");
        }
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        // Locked at batch entry: drop selected for the whole step so unlock mid-batch
        // (action 47) cannot apply a selection injected while locked.
        let selected: &[u32] = if self.mission.as_ref().is_some_and(Mission::input_locked) {
            &[]
        } else {
            selected
        };
        let (span, shots, impacts) = self.advance_batch(ticks, selected, &mut continue_batch, true);
        // Multi-tick batches must respect both event-time and final visibility.
        if span == 1 {
            self.snapshot_visible(shots, impacts)
        } else {
            self.snapshot_shots(shots, impacts)
        }
    }

    /// Local saves record the effective mission selection at the beginning
    /// of each live batch, including lock transitions. During restoration the
    /// host may regroup those steps but must preserve each selection boundary.
    /// No clock, UI, sound or network command participates in restoration.
    pub fn advance_saved(&mut self, ticks: u32, selected: &[u32]) -> bool {
        let Some(battle) = self.battle.as_ref() else {
            return false;
        };
        let Some(end) = battle.tick_count().checked_add(ticks) else {
            return false;
        };
        self.advance_batch(ticks, selected, || true, false);
        drop(self.drain_bridge_repairs());
        drop(self.drain_sale_cues());
        self.finish_feedback_frame();
        self.battle.as_ref().is_some_and(|b| b.tick_count() == end)
    }

    pub fn saved_input_locked(&self) -> bool {
        self.mission.as_ref().is_some_and(Mission::input_locked)
    }

    /// A digest includes combatants hidden by fog. Do not expose those units
    /// or rely on a filtered renderer snapshot for save validation.
    pub fn save_stamp(&self) -> Option<u64> {
        self.battle.as_ref().map(Battle::save_stamp)
    }

    /// Simulation diagnostics include pending air service without consuming
    /// presentation events or changing the versioned save journal.
    pub fn sync_stamp(&self) -> Option<u64> {
        let battle = self.battle.as_ref()?;
        let mut state = rera21_sim::battle::SyncStamp::new(battle.sync_stamp());
        state.word(self.next_id);
        self.wings.stamp(&mut state, battle);
        self.factory.stamp_production(&mut state);
        self.facilities.stamp_income(&mut state);
        Some(state.finish())
    }

    /// State at a save boundary, independent of frame-local notification queues.
    pub fn saved_state(&self) -> BattleResponse {
        let mut state = self.state();
        if let BattleResponse::State {
            mission: Some(mission),
            ..
        } = &mut state
        {
            mission.cues.clear();
        }
        state
    }

    fn advance_batch(
        &mut self,
        ticks: u32,
        selected: &[u32],
        mut continue_batch: impl FnMut() -> bool,
        presenting: bool,
    ) -> (u32, Vec<ShotDto>, Vec<ShotDto>) {
        // Bound presentation events even when the host does not consume them.
        drop(self.drain_doorway_births());
        drop(self.drain_bridge_repairs());
        drop(self.drain_sale_cues());
        self.visuals.clear();
        self.damage_cues.clear();
        self.deployment_cues.clear();
        self.facility_cues.clear();
        self.infiltration_cues.clear();
        self.support.cues.clear();
        self.missile_samples.clear();
        self.obscured_rounds.clear();
        self.round_holds.clear();
        self.rider_shots.clear();
        self.weapon_cues.clear();
        self.chute_cues.clear();
        self.wake_samples.clear();
        self.fragment_effects.clear();
        let mut shots = Vec::new();
        let mut impacts = Vec::new();
        let mut span = ticks;
        for index in 0..ticks {
            // Let the first tick make progress even when the last paint overran.
            if index != 0 && !continue_batch() {
                span = index;
                break;
            }
            // Already ended: stop the batch; keep the terminal frame (no re-tick / shot replay).
            if self.campaign_ended() {
                break;
            }
            if let Some(battle) = &self.battle {
                self.sidebar_balance.advance(battle.credits());
            }
            // Flush queued native actions before settlement / sim (baseline processActions).
            self.flush_session_actions();
            // Hosted settlement first; a finish here skips the rest of this logic step.
            {
                let battle = self.battle.as_mut().unwrap();
                self.settlement
                    .check(battle, self.rules.as_ref(), &self.unit_meta);
            }
            if self.campaign_ended() {
                self.refresh_session_vision();
                break;
            }
            // Tick 0 only: unfold idle AI MCVs once after check, before the first sim tick.
            // Later idle retries stay on opponent's 8-tick cadence.
            let tick0 = self
                .battle
                .as_ref()
                .is_some_and(|battle| battle.tick_count() == 0);
            if tick0 && !self.opponents.is_empty() {
                if let Some(rules) = self.rules.as_ref() {
                    let sides: Vec<u8> = self
                        .opponents
                        .iter()
                        .map(opponent::Opponent::side)
                        .filter(|&side| !self.settlement.defeated(side))
                        .collect();
                    let battle = self.battle.as_mut().unwrap();
                    for side in sides {
                        deploy::deploy_idle_ai(battle, rules, &mut self.unit_meta, side);
                    }
                }
            }
            {
                // Snapshot living buildings so post-tick destroy / owner flips can
                // clear the stalemate clock (baseline NotifyDestroy / NotifyOwnerChange).
                // Reuses building_snap; marks cached at bind / first sight (no per-tick
                // rules string scan, no fresh Vec alloc).
                self.building_snap.clear();
                {
                    let battle = self.battle.as_ref().unwrap();
                    for u in battle.units() {
                        if u.hp > 0 && u.kind == KIND_BASE {
                            self.building_snap.push((u.id, u.side, false, false));
                        }
                    }
                }
                for entry in &mut self.building_snap {
                    let (wall, insignificant) = self.bindings.ensure_building_mark(
                        entry.0,
                        KIND_BASE,
                        &self.unit_meta,
                        self.rules.as_ref(),
                    );
                    entry.2 = wall;
                    entry.3 = insignificant;
                }
                let powered = self.factory.control_powered();
                self.sync_foreign_grid(true);
                if self.bindings.is_live() {
                    let battle = self.battle.as_mut().unwrap();
                    self.bindings.prepare_tick(
                        battle,
                        self.rules.as_ref(),
                        &self.unit_meta,
                        powered,
                    );
                }
                let battle = self.battle.as_mut().unwrap();
                battle.set_control_power(powered);
                self.harvest.advance_minerals(battle);
                if let Some(rules) = &self.rules {
                    self.harvest
                        .dispatch_harvest_routes(battle, rules, &self.unit_meta);
                }
                let rules = self.rules.as_ref();
                if let Some(rules) = rules {
                    self.bindings.abilities.sync_crew_prices(
                        battle,
                        rules,
                        &self.factory,
                        &self.opponents,
                    );
                }
                let explored = |side, x, y| {
                    side != SIDE_PLAYER || self.vision.as_ref().is_none_or(|v| v.is_explored(x, y))
                };
                battle.tick_with_sight(&explored, |world| {
                    self.wings.refresh_formations(world);
                    if let Some(rules) = rules {
                        self.support.discharge_clouds(world, rules);
                        // Crew escaping before the object pass can already walk this step.
                        Self::bind_crew_arrivals(
                            world,
                            rules,
                            &mut self.bindings,
                            &mut self.unit_meta,
                            &mut self.next_id,
                            &self.settlement,
                            self.mission.as_mut(),
                            &mut self.registered_owners,
                        );
                    }
                    world.sync_flight_ids(&mut self.next_id);
                });
                battle.sync_flight_ids(&mut self.next_id);
                if let Some(rules) = rules {
                    control_orders::advance(
                        battle,
                        rules,
                        self.mission.as_mut(),
                        &self.opponents,
                        &self.factory,
                        &self.facilities,
                        &self.unit_meta,
                    );
                }
                self.destroy_notes.clear();
                self.owner_notes.clear();
                // Linear merge: building_snap and units() are both id-sorted.
                {
                    let units = battle.units();
                    let mut ui = 0usize;
                    for &(id, prev_side, wall, insignificant) in &self.building_snap {
                        while ui < units.len() && units[ui].id < id {
                            ui += 1;
                        }
                        let cur = if ui < units.len() && units[ui].id == id {
                            Some(&units[ui])
                        } else {
                            None
                        };
                        match cur {
                            Some(u) if u.hp > 0 => {
                                if u.side != prev_side {
                                    let prev_neutral = prev_side == SIDE_NEUTRAL;
                                    let still_allied = battle.allied(prev_side, u.side);
                                    self.owner_notes.push((prev_neutral, still_allied));
                                }
                            }
                            _ => {
                                let owner_neutral = prev_side == SIDE_NEUTRAL;
                                let owner_defeated = self.settlement.defeated(prev_side);
                                self.destroy_notes.push((
                                    owner_neutral,
                                    owner_defeated,
                                    wall,
                                    insignificant,
                                ));
                            }
                        }
                    }
                }
                drop(battle);
                for &(owner_neutral, owner_defeated, wall, insignificant) in &self.destroy_notes {
                    self.settlement.note_destroy_building(
                        owner_neutral,
                        owner_defeated,
                        wall,
                        insignificant,
                        false,
                    );
                }
                for &(prev_neutral, still_allied) in &self.owner_notes {
                    self.settlement
                        .note_owner_change(true, prev_neutral, still_allied);
                }
            }
            if let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) {
                deploy::finish_unfolds(battle, rules, &mut self.factory, &mut self.unit_meta);
            }
            // Order effects once — produced by the single tick_order_queues inside Battle::tick.
            self.finish_packing();
            self.advance_sales();
            self.apply_session_order_effects();
            {
                let battle = self.battle.as_mut().unwrap();
                battle.capture_sinking_decks(|id, key| {
                    let alternate = self
                        .rules
                        .as_ref()
                        .and_then(|rules| self.bindings.abilities.techno_for_type_key(rules, key))
                        .and_then(|unit| unit.wing.as_ref())
                        .is_some_and(|wing| wing.alternate);
                    (self.wings.empty_hull(id), alternate)
                });
                // Spawn / recover wing craft from this tick's AirLaunch requests.
                self.wings.strike_tick(
                    battle,
                    self.rules.as_ref(),
                    &self.support,
                    &mut self.unit_meta,
                    &mut self.next_id,
                );
                self.wings.service(
                    battle,
                    self.rules.as_ref(),
                    &mut self.unit_meta,
                    &mut self.next_id,
                    &self.support,
                );
                for id in self.wings.launched.drain(..) {
                    self.bindings
                        .bind_unit(battle, self.rules.as_ref(), &self.unit_meta, id);
                }
            }
            // Drain field grants + ability pulses once (no second field/ability tick).
            self.tick_session_bindings();
            // Animation visits precede the houses' production decisions.
            // Both consume the same deterministic scenario stream.
            self.settle_ground_marks();
            // Ended this tick: skip mission + economy; keep this frame, stop the batch.
            // Later steps also no-op at the guard above (sim ticks stay frozen).
            if self.campaign_ended() {
                // Filter FX under the terminal vision for this fire tick.
                self.refresh_session_vision();
                if presenting {
                    self.collect_tick_fx(&mut shots, &mut impacts);
                } else {
                    let battle = self.battle.as_mut().unwrap();
                    battle.clear_deployment_cues();
                    battle.clear_damage_cues();
                    drop(battle.take_combat_losses());
                }
                break;
            }
            // Worker missions share the scenario stream with house decisions.
            // Only visit their timers here. Income stays in the economy pass.
            if let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules)
                && battle.winner().is_none()
            {
                self.harvest.visit_missions(battle, rules, &self.unit_meta);
                let first = self.next_id;
                self.support.visit_transports(
                    battle,
                    rules,
                    &mut self.unit_meta,
                    &mut self.next_id,
                );
                self.bind_additions(first);
                if let (Some(battle), Some(mission)) = (&mut self.battle, &mut self.mission) {
                    self.support
                        .bind_air_teams(battle, mission, &mut self.registered_owners);
                }
            }
            let sight = self.apply_mission_tick(selected);
            self.settle_campaign();
            if !self.campaign_ended() {
                // AI reads combat_wounds inside tick_economy (shared hit rebuild).
                self.tick_economy();
                // Support / SW after AI read — same-tick power wounds do not feed AI anger.
                self.drive_support();
            }
            // Only an irrevocable local defeat enters the closing spectator
            // view. Capture it before the last turn consumes the decision.
            let observe_defeat = self.observing_skirmish_defeat();
            if let Some(battle) = self.battle.as_mut() {
                self.settlement.collect_scores(battle);
                self.settlement.complete_if_due(battle);
            }
            // Live sight first; scripted drain_sight may reveal or re-cover afterward.
            self.refresh_session_vision();
            self.apply_mission_sight(sight);
            if let Some(vision) = self.vision.as_mut() {
                let battle = self.battle.as_ref().unwrap();
                for scan in self.support.drain_sight() {
                    apply_scan(
                        battle,
                        scan,
                        self.observer_rings,
                        vision,
                        self.screen_sight.as_mut(),
                        self.bindings.vision_bank_mut(),
                    );
                }
                if observe_defeat {
                    // Private playback only. Never contribute this effect to a
                    // faction's sight sources, shared bank or satellite state.
                    vision.apply_effect(SightEffect::RevealAll);
                    if let Some(screen) = self.screen_sight.as_mut() {
                        screen.plane.apply_effect(SightEffect::RevealAll);
                    }
                }
            } else {
                // An unshrouded session still consumes the one-shot exposure queue.
                drop(self.support.drain_sight());
            }
            // Accumulate after this tick's vision so shroud matches fire-time sight,
            // not a later re-cover in the same fast-forward batch.
            if presenting {
                self.collect_tick_fx(&mut shots, &mut impacts);
            } else {
                // Never let discarded combat visuals retain destruction records.
                let battle = self.battle.as_mut().unwrap();
                battle.clear_deployment_cues();
                battle.clear_damage_cues();
                drop(battle.take_combat_losses());
            }
            // Mission/rewards/texts for the ending frame are kept; stop further iterations.
            if self.campaign_ended() {
                break;
            }
        }
        self.expire_radiation_field();
        (span, shots, impacts)
    }

    /// Drain only the last step batch. Each event carries its original tick
    /// even when the client advances several ticks between presentations.
    pub fn warp_arrivals(&self) -> impl Iterator<Item = (u32, i32, i32, u32)> + '_ {
        self.visuals.iter().filter_map(|(event, _, _)| {
            matches!(event.kind, CombatVisualKind::WarpArrival { .. }).then_some((
                event.target,
                event.x,
                event.y,
                event.tick,
            ))
        })
    }

    pub fn drain_combat_visuals(
        &mut self,
    ) -> impl Iterator<Item = (CombatVisual, Option<String>)> + '_ {
        self.visuals.drain(..).map(|(event, name, _)| (event, name))
    }

    fn collect_facility_cues(&mut self) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if battle.facility_cues().is_empty() {
            return;
        }
        let sight = self.vision.as_ref();
        self.facility_cues
            .extend(battle.facility_cues().iter().copied().filter(|cue| {
                match cue {
                    FacilityCue::Garrison(g) => g.side == SIDE_PLAYER,
                    FacilityCue::Serviced { side, .. } => *side == SIDE_PLAYER,
                    FacilityCue::Recycled { side, building, .. }
                    | FacilityCue::Repaired { side, building, .. } => {
                        *side == SIDE_PLAYER
                            || unit_by_sorted_id(battle.units(), *building)
                                .is_some_and(|u| unit_visible(u, sight, battle))
                    }
                }
            }));
        battle.clear_facility_cues();
    }

    pub fn drain_infiltration_cues(&mut self) -> impl Iterator<Item = InfiltrationCue> + '_ {
        self.infiltration_cues.drain(..)
    }

    pub fn drain_facility_cues(
        &mut self,
    ) -> impl Iterator<Item = (FacilityCue, Option<&str>)> + '_ {
        self.collect_facility_cues();
        let rules = self.rules.as_ref();
        self.facility_cues.drain(..).map(move |cue| {
            let source = match cue {
                FacilityCue::Recycled {
                    source: Some(key), ..
                } => rules
                    .and_then(|r| r.get_by_index(key))
                    .map(|t| t.id.as_str()),
                _ => None,
            };
            (cue, source)
        })
    }

    pub fn drain_garrison_cues(&mut self) -> impl Iterator<Item = GarrisonCue> + '_ {
        self.drain_facility_cues().filter_map(|(cue, _)| match cue {
            FacilityCue::Garrison(garrison) => Some(garrison),
            FacilityCue::Recycled { .. }
            | FacilityCue::Repaired { .. }
            | FacilityCue::Serviced { .. } => None,
        })
    }

    fn collect_deployment_cues(&mut self) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if battle.deployment_cues().is_empty() {
            return;
        }
        let sight = self.vision.as_ref();
        self.deployment_cues
            .extend(battle.deployment_cues().iter().copied().filter(|cue| {
                cue.side == SIDE_PLAYER
                    || unit_by_sorted_id(battle.units(), cue.id)
                        .is_some_and(|u| unit_visible(u, sight, battle))
            }));
        battle.clear_deployment_cues();
    }

    /// A command may commit a form change between simulation steps.
    pub fn drain_deployment_cues(&mut self) -> impl Iterator<Item = (DeploymentCue, &str)> + '_ {
        self.collect_deployment_cues();
        let rules = self.rules.as_ref();
        self.deployment_cues.drain(..).filter_map(move |cue| {
            let name = rules?.get_by_index(cue.source)?.id.as_str();
            Some((cue, name))
        })
    }

    fn collect_damage_cues(&mut self) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if battle.damage_cues().is_empty() {
            return;
        }
        let sight = self.vision.as_ref();
        self.damage_cues
            .extend(battle.damage_cues().iter().copied().filter(|e| {
                e.side == SIDE_PLAYER
                    || unit_by_sorted_id(battle.units(), e.target)
                        .is_some_and(|u| unit_visible(u, sight, battle))
            }));
        battle.clear_damage_cues();
    }

    pub fn drain_damage_cues(&mut self) -> impl Iterator<Item = DamageCue> + '_ {
        // A command can also change HP directly between two simulation steps.
        self.collect_damage_cues();
        self.damage_cues.drain(..)
    }

    pub fn drain_combat_effects(
        &mut self,
    ) -> impl Iterator<Item = (CombatVisual, Option<String>, Option<debris::Loss>)> + '_ {
        self.visuals.drain(..)
    }

    pub fn configure_impact_timing(&mut self, mut lifetime: impl FnMut(&str) -> u32) {
        self.configure_impact_clocks(|name| (lifetime(name), 1));
    }

    /// Bind total duration and the per-frame timer for each impact image.
    pub fn configure_impact_clocks(&mut self, clock: impl FnMut(&str) -> (u32, u32)) {
        if let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) {
            battle.set_impact_clocks(rules.weapons.impact_timing(clock));
        }
    }

    pub fn configure_muzzle_timing(&mut self, lifetime: impl FnMut(&str) -> u32) {
        if let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) {
            battle.set_muzzle_timing(rules.weapons.muzzle_timing(lifetime));
        }
    }

    /// Bind the death clip's MakeInfantry index and end visit once at load.
    pub fn configure_mutation(&mut self, animation: Option<(usize, u32)>, ion_ticks: u32) {
        if let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) {
            battle.set_ion_ticks(ion_ticks);
            self.bindings
                .abilities_mut()
                .bind_mutation(battle, rules, animation);
        }
    }

    pub fn configure_death_sequence(&mut self, code: u8, sequence: DeathSequence) {
        if let Some(battle) = &mut self.battle {
            battle.set_death_sequence(code, sequence);
        }
    }

    pub fn configure_death_gas(
        &mut self,
        bind: impl FnOnce(&Rules) -> (Vec<GasProfile>, Vec<GasEmitter>),
    ) {
        if let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) {
            let (profiles, emitters) = bind(rules);
            battle.set_death_gas(profiles, emitters);
        }
    }

    pub fn visible_gas(&self) -> impl Iterator<Item = GasSample> + '_ {
        self.battle
            .iter()
            .flat_map(|b| b.active_gas())
            .filter(|sample| {
                let [x, y, _] = sample.position;
                self.vision.as_ref().is_none_or(|v| {
                    v.is_explored((x + 128).div_euclid(256), (y + 128).div_euclid(256))
                })
            })
    }

    pub fn set_infantry_blast_ticks(&mut self, ticks: u32) {
        if let Some(battle) = &mut self.battle {
            battle.set_infantry_blast_ticks(ticks);
        }
    }

    /// Bind only for a local campaign or skirmish. There is no wire
    /// option for clients to change synchronized timing using local art.
    pub fn set_local_move_flash_ticks(&mut self, ticks: u32) {
        if let Some(battle) = &mut self.battle {
            battle.set_local_move_flash_ticks(ticks);
        }
    }

    pub fn impact_age(&self, id: u64) -> Option<u32> {
        self.battle.as_ref()?.impact_age(id)
    }

    pub fn configure_vehicle_losses(
        &mut self,
        profile: impl FnMut(&str, &Rules) -> debris::Profile,
    ) {
        self.bind_loss_profiles(false, profile);
    }

    pub fn configure_combat_losses(
        &mut self,
        profile: impl FnMut(&str, &Rules) -> debris::Profile,
    ) {
        self.bind_loss_profiles(true, profile);
    }

    fn bind_loss_profiles(
        &mut self,
        buildings: bool,
        mut profile: impl FnMut(&str, &Rules) -> debris::Profile,
    ) {
        let (Some(battle), Some(rules)) = (&mut self.battle, &self.rules) else {
            return;
        };
        let mut profiles = BTreeMap::new();
        for unit in rules.iter().filter(|t| {
            t.kind == rera21_sim::battle::KIND_TANK || (buildings && t.kind == KIND_BASE)
        }) {
            let key = self.bindings.abilities.type_key_of(&unit.id);
            if key != 0 {
                profiles.insert(key, profile(&unit.id, rules));
            }
        }
        if buildings {
            battle.set_impact_debris(
                rules
                    .weapons
                    .impact_debris()
                    .map(|(index, name)| (index, profile(name, rules)))
                    .collect(),
            );
        }
        battle.set_loss_profiles(profiles);
    }

    /// Draw the simulated physical bodies without placing them back in
    /// the selectable roster or revealing trajectories through the shroud.
    pub fn visible_wrecks(&self) -> impl Iterator<Item = (&rera21_sim::battle::WreckPose, &str)> {
        self.battle
            .iter()
            .flat_map(|battle| battle.wreck_poses())
            .filter_map(|pose| {
                let [x, y, _] = pose.position;
                if self.vision.as_ref().is_some_and(|v| {
                    !v.is_explored((x + 128).div_euclid(256), (y + 128).div_euclid(256))
                }) {
                    return None;
                }
                let unit = self
                    .bindings
                    .abilities
                    .techno_for_type_key(self.rules.as_ref()?, pose.type_key)?;
                Some((pose, unit.id.as_str()))
            })
    }

    /// Keep the presentation history while a hull is off camera. A hidden
    /// hull exposes no position, ownership or type to the draw loop.
    pub fn oldest_sinking_tick(&self) -> Option<u32> {
        Some(self.battle.as_ref()?.sinking_hulls().first()?.started)
    }

    pub fn visible_sinking(
        &self,
    ) -> impl Iterator<Item = (&rera21_sim::battle::SinkingHull, &str)> {
        self.battle
            .iter()
            .flat_map(|battle| battle.sinking_hulls())
            .filter_map(|hull| {
                let [x, y, _] = hull.position;
                if self.vision.as_ref().is_some_and(|v| {
                    !v.is_explored((x + 128).div_euclid(256), (y + 128).div_euclid(256))
                }) {
                    return None;
                }
                let unit = self
                    .bindings
                    .abilities
                    .techno_for_type_key(self.rules.as_ref()?, hull.type_key)?;
                Some((hull, unit.id.as_str()))
            })
    }

    pub fn fragment_sample(&self, id: u64) -> Option<FragmentSample> {
        self.battle.as_ref()?.fragment_sample(id)
    }

    pub fn drain_fragment_effects(&mut self) -> impl Iterator<Item = FragmentEffect> + '_ {
        self.fragment_effects.drain(..)
    }

    /// Trail positions visible at their emission step.
    pub fn drain_wakes(&mut self) -> impl Iterator<Item = WakeSample> + '_ {
        self.wake_samples.drain(..)
    }

    /// Visible positions collected during the most recent batch of steps.
    pub fn visible_missiles(&self) -> &[MissileSample] {
        &self.missile_samples
    }

    /// Draw each combat step once, including the intermediate samples of a
    /// batch. The event-time shroud is authoritative for each sample.
    pub fn missile_samples(&mut self) -> &[MissileSample] {
        self.round_samples().0
    }

    pub fn round_samples(&mut self) -> (&[MissileSample], &[RoundHold]) {
        let batch = self.round_batch();
        (batch.visible, batch.holds)
    }

    pub fn round_batch(&mut self) -> RoundBatch<'_> {
        self.missile_samples
            .sort_unstable_by_key(|s| (s.key(), s.tick));
        self.round_holds.sort_unstable_by_key(|s| (s.key(), s.tick));
        self.obscured_rounds.sort_unstable();
        self.rider_shots.sort_unstable();
        RoundBatch {
            riders: &self.rider_shots,
            session: self,
            visible: &self.missile_samples,
            holds: &self.round_holds,
            obscured: &self.obscured_rounds,
        }
    }

    fn collect_tick_fx(&mut self, shots: &mut Vec<ShotDto>, impacts: &mut Vec<ShotDto>) {
        self.collect_deployment_cues();
        self.collect_facility_cues();
        self.collect_damage_cues();
        let battle = self.battle.as_mut().expect("session present");
        for (event, source, burst) in battle.drain_impact_debris() {
            if self
                .vision
                .as_ref()
                .is_some_and(|v| !v.is_explored(event.x, event.y))
            {
                continue;
            }
            let name = match source {
                debris::Source::Weapon(index) => {
                    let Some(id) = self
                        .rules
                        .as_ref()
                        .and_then(|r| r.weapons.impact_debris_name(index))
                    else {
                        continue;
                    };
                    Some(id.to_owned())
                }
                debris::Source::Metallic => None,
            };
            self.visuals.push((event, name, Some(burst)));
        }
        let mut losses = battle.take_combat_losses();
        let battle = self.battle.as_ref().expect("session present");
        let vision = self.vision.as_ref();
        for (drop, _) in self.support.released_at(battle.tick_count()) {
            if support::Support::visible_descent(drop, battle, vision) {
                self.chute_cues.push(drop.source);
            }
        }
        for &effect in battle.fragment_effects() {
            let [x, y, _] = effect.position;
            if vision
                .is_none_or(|v| v.is_explored((x + 128).div_euclid(256), (y + 128).div_euclid(256)))
            {
                self.fragment_effects.push(effect);
            }
        }
        battle.visit_wakes(|wake| {
            let [x, y, _] = wake.position;
            if vision.is_none_or(|v| {
                v.is_explored((x + 128).div_euclid(256), (y + 128).div_euclid(256))
                    && shroud_id_visible(wake.from, battle, v)
            }) {
                self.wake_samples.push(wake);
            }
        });
        // Keep every visible sample, but only the current set of hidden
        // flights. Absence from both sets on the final step ends a flight.
        self.obscured_rounds.clear();
        for sample in battle.missile_samples() {
            let x = sample.position[0].saturating_add(128).div_euclid(256);
            let y = sample.position[1].saturating_add(128).div_euclid(256);
            if vision.is_none_or(|v| {
                v.is_explored(x, y) && shroud_source_visible(sample.from, battle, v)
            }) {
                self.missile_samples.push(sample);
            } else {
                self.obscured_rounds.push(sample.key());
            }
        }
        self.round_holds.extend(
            battle
                .round_holds()
                .iter()
                .copied()
                .filter(|h| vision.is_none_or(|v| shroud_id_visible(h.from, battle, v))),
        );
        for &event in battle.combat_visuals() {
            // Weather is global. Do not trim an overhead cloud to the
            // explored footprint or expose any units beneath it.
            let overhead = matches!(
                event.kind,
                CombatVisualKind::Power(
                    PowerPhase::StormCloud { .. }
                        | PowerPhase::StormBolt { .. }
                        | PowerPhase::StormApproaching
                        | PowerPhase::StormStart
                )
            );
            // The shutter belongs to the visible aircraft. Its ground cell
            // can still be shrouded because the scan is projected at altitude.
            let own_camera = matches!(event.kind, CombatVisualKind::Power(PowerPhase::SpyCamera))
                && sight_contributor(battle, event.side);
            let global_reveal = event.kind == CombatVisualKind::CratePickup(PowerupKind::Reveal);
            if !overhead
                && !own_camera
                && !global_reveal
                && vision.is_some_and(|v| {
                    !(0..event.footprint.1).any(|dy| {
                        (0..event.footprint.0).any(|dx| v.is_explored(event.x + dx, event.y + dy))
                    })
                })
            {
                continue;
            }
            if matches!(event.kind, CombatVisualKind::TurretMotion { turning: true })
                && !unit_by_sorted_id(battle.units(), event.target)
                    .is_some_and(|u| u.hp > 0 && unit_visible(u, vision, battle))
            {
                continue;
            }
            let name = match event.kind {
                CombatVisualKind::AirLoss { type_key }
                | CombatVisualKind::WreckImpact { type_key } => self
                    .rules
                    .as_ref()
                    .and_then(|rules| self.bindings.abilities.techno_for_type_key(rules, type_key))
                    .map(|unit| unit.id.clone()),
                CombatVisualKind::BridgeBlast => self.rules.as_ref().and_then(|rules| {
                    // Cosmetic variants must not advance the scenario stream.
                    let clips = &rules.general.bridge_explosions;
                    let offset = event.x as u32 ^ (event.y as u32).rotate_left(16) ^ event.tick;
                    let mix = offset.wrapping_mul(2_654_435_761);
                    let index = (u64::from(mix) * clips.len() as u64) >> 32;
                    clips.get(index as usize).cloned()
                }),
                CombatVisualKind::CratePickup(kind) => self
                    .rules
                    .as_ref()
                    .and_then(|r| r.pickup_animation(kind))
                    .map(str::to_owned),
                CombatVisualKind::ControlReleased
                | CombatVisualKind::Crushed
                | CombatVisualKind::ShipSinking
                | CombatVisualKind::CrashStarted
                | CombatVisualKind::CrashImpact
                | CombatVisualKind::InfantryDeath { .. }
                | CombatVisualKind::InfantryDeathClip { .. }
                | CombatVisualKind::InfantryMutation { .. }
                | CombatVisualKind::AirborneInfantryDeath(_)
                | CombatVisualKind::VehicleDeath
                | CombatVisualKind::BuildingDeath => self
                    .unit_meta
                    .get(&event.target)
                    .and_then(|m| m.type_id.clone()),
                _ => None,
            };
            let loss = if matches!(
                event.kind,
                CombatVisualKind::VehicleDeath
                    | CombatVisualKind::BuildingDeath
                    | CombatVisualKind::AirLoss { .. }
                    | CombatVisualKind::WreckImpact { .. }
            ) {
                losses.remove(&event.target)
            } else {
                None
            };
            self.visuals.push((event, name, loss));
        }
        let rules = self.rules.as_ref();
        let first = shots.len();
        append_visible_fx(
            shots,
            battle.shots(),
            battle,
            vision,
            rules,
            shroud_shot,
            |event, visible| {
                if let Some(cue) = WeaponCue::released(event, visible) {
                    if cue.occupant
                        && let Some(key) = cue.type_key.checked_sub(1)
                    {
                        self.rider_shots
                            .push((cue.tick, cue.from, key, Some(cue.elite)));
                    }
                    self.weapon_cues.push(cue);
                }
            },
        );
        if battle.carried_count() != 0
            && let Some(rules) = rules
        {
            for shot in &shots[first..] {
                if shot.from != SHROUD_CLEARED_ID
                    && unit_by_sorted_id(battle.units(), shot.from).is_none()
                    && battle.open_transporter(shot.from).is_some()
                    && let Some(id) = self
                        .unit_meta
                        .get(&shot.from)
                        .and_then(|m| m.type_id.as_deref())
                    && let Some(techno) = rules.get(id)
                {
                    self.rider_shots
                        .push((shot.tick, shot.from, techno.index, None));
                }
            }
        }
        append_visible_fx(
            impacts,
            battle.impacts(),
            battle,
            vision,
            rules,
            shroud_impact,
            |_, _| {},
        );
    }

    fn campaign_ended(&self) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|battle| battle.winner().is_some())
    }

    /// End the battle once the declared result has been savoured.
    fn settle_campaign(&mut self) {
        let Some(ending) = self.mission.as_ref().and_then(Mission::ending) else {
            return;
        };
        if let Some(battle) = self.battle.as_mut()
            && ending.due(battle.tick_count(), self.settlement.savour_delay())
        {
            battle.end_campaign(ending.winner());
        }
    }

    fn apply_mission_tick(&mut self, selected: &[u32]) -> Vec<SightEffect> {
        if self.mission.is_none() || self.battle.is_none() {
            return Vec::new();
        }
        // Side-0 units produced mid-fight default to Basic.Player; never guess other sides.
        // Skip temporary mind-control victims so they are not permanently bound as player.
        // Collect ids first so observe can borrow units by immutable slice (no to_vec).
        let defaults: Vec<u32> = {
            let battle = self.battle.as_ref().expect("checked above");
            match self.player_house.as_ref() {
                Some(_) => battle
                    .units()
                    .iter()
                    .filter(|unit| {
                        if unit.side != 0
                            || unit.hp <= 0
                            || battle.is_controlled(unit.id)
                            || battle.sortie_home(unit.id).is_some()
                        {
                            return false;
                        }
                        // New side-0 ids, or permanent engineer-captured bases that still
                        // carry a prior enemy house binding → re-bind to Basic.Player.
                        !self.registered_owners.contains(&unit.id) || unit.kind == KIND_BASE
                    })
                    .map(|unit| unit.id)
                    .collect(),
                None => Vec::new(),
            }
        };
        let player = self.player_house.clone();
        // Rebuild reusable alive roster + occupant filter (no per-tick fresh tables).
        {
            let battle = self.battle.as_ref().expect("checked above");
            let active = battle.units();
            self.alive_roster.clear();
            if battle.carried_count() == 0 {
                self.alive_roster.extend_from_slice(active);
            } else {
                self.alive_roster
                    .reserve(active.len().saturating_add(battle.carried_count()));
                self.alive_roster.extend_from_slice(active);
                self.alive_roster
                    .extend(battle.passengers().map(|(_, unit)| *unit));
            }
            self.crew_skip.clear();
            for (_, target) in battle.control_links() {
                if !self.registered_owners.contains(&target) {
                    self.crew_skip.insert(target);
                }
            }
            for unit in &self.alive_roster {
                if battle.sortie_home(unit.id).is_some() {
                    self.crew_skip.insert(unit.id);
                }
            }
            self.crew_filtered.clear();
            if !self.crew_skip.is_empty() {
                self.crew_filtered.extend(
                    self.alive_roster
                        .iter()
                        .filter(|unit| !self.crew_skip.contains(&unit.id))
                        .copied(),
                );
            }
        }
        let (arrivals, sight) = {
            let vision = self.vision.as_ref();
            let battle = self.battle.as_mut().expect("checked above");
            let tick = battle.tick_count();
            let credits = battle.credits();
            let units: &[Unit] = &self.alive_roster;
            let pop_units: &[Unit] = if self.crew_skip.is_empty() {
                units
            } else {
                &self.crew_filtered
            };
            let rules = self.rules.as_ref();
            let unit_meta = &self.unit_meta;
            let mission = self.mission.as_mut().expect("checked above");
            if let Some(ref player) = player {
                for &id in &defaults {
                    mission.bind_battle_owner(battle, id, player);
                }
            }
            mission.observe_population(pop_units, credits);
            observe_mission_world(mission, battle, rules, unit_meta);
            // Prior-frame shroud only; no shroud → never pretend explored. Locked → empty.
            let focus_buf;
            let focus: &[u32] = if mission.input_locked() || selected.is_empty() {
                &[]
            } else {
                focus_buf = ally_selected_on_field(battle, selected);
                focus_buf.as_ref()
            };
            mission.observe_focus(
                focus,
                |x, y| {
                    self.screen_sight
                        .as_ref()
                        .is_some_and(|s| s.discovers(battle, x, y))
                },
                |x, y| vision.is_some_and(|v| v.is_explored(x, y)),
            );
            mission.observe_types(rules, live_type_ids(units, unit_meta));
            let arrivals = mission.advance(tick);
            let sight = mission.drain_sight();
            (arrivals, sight)
        };
        self.registered_owners.extend(defaults);
        // Only the ordinary step consumes the preceding event window.
        self.battle
            .as_mut()
            .expect("checked above")
            .clear_campaign_events();
        self.apply_map_view();
        self.apply_mission_actions(arrivals);
        // After advance + spawn: run team scripts once; stop once the campaign ended.
        if !self.campaign_ended() {
            if let (Some(battle), Some(mission), Some(rules)) = (
                self.battle.as_mut(),
                self.mission.as_mut(),
                self.rules.as_ref(),
            ) {
                let deploy = ScriptDeploy::new(rules, &mut self.factory, &mut self.unit_meta);
                // Live Support so IronCurtain / ChronoSphere use real charges.
                mission.tick_teams_with_support(battle, Some(deploy), Some(&mut self.support));
            } else if let (Some(battle), Some(mission)) =
                (self.battle.as_mut(), self.mission.as_mut())
            {
                mission.tick_teams_with_support(battle, None, Some(&mut self.support));
            }
        }
        sight
    }

    fn apply_mission_sight(&mut self, mut effects: Vec<SightEffect>) {
        if effects.is_empty() {
            return;
        }
        let (Some(vision), Some(screen), Some(battle), Some(mission)) = (
            &mut self.vision,
            &mut self.screen_sight,
            &self.battle,
            &mut self.mission,
        ) else {
            return;
        };
        let mut arrivals = Vec::new();
        let mut fired = false;
        // Nested reveals precede the next action. Each delivery retires
        // at least one object, including for cyclic trigger graphs.
        effects.reverse();
        while let Some(effect) = effects.pop() {
            let reveals = !matches!(effect, SightEffect::Hide { .. } | SightEffect::Reset);
            apply_sight_effects(vision, Some(screen), battle, [effect]);
            if reveals
                && mission.discover_revealed(
                    battle.tick_count(),
                    |x, y| screen.discovers(battle, x, y),
                    &mut arrivals,
                )
            {
                fired = true;
                effects.extend(mission.drain_sight().into_iter().rev());
            }
        }
        if fired {
            self.apply_mission_actions(arrivals);
            self.settle_campaign();
        }
    }

    fn apply_mission_actions(&mut self, arrivals: Vec<Arrival>) {
        let owner_changed: Vec<u32> = {
            let battle = self.battle.as_mut().expect("checked above");
            let mission = self.mission.as_mut().expect("checked above");
            let prior_events = battle.campaign_events().len();
            let tech_changed = effects::apply(
                battle,
                self.rules.as_mut(),
                &mut self.unit_meta,
                &mut self.next_id,
                mission,
                &mut self.registered_owners,
                &mut self.support,
            );
            if tech_changed {
                if let Some(rules) = self.rules.as_ref() {
                    self.factory
                        .refresh_after_tech_change(battle, rules, &self.unit_meta);
                }
            }
            // Occupation / transfer OwnerChanged → AllyReveal for the new owner's allies.
            battle
                .campaign_events()
                .iter()
                .skip(prior_events)
                .filter_map(|e| match *e {
                    CampaignEvent::OwnerChanged { id } => Some(id),
                    _ => None,
                })
                .collect()
        };
        for id in owner_changed {
            self.apply_ally_reveal_for_unit(id);
        }
        if !arrivals.is_empty() {
            let spawned_ids: Vec<u32> = {
                let max_before = self
                    .battle
                    .as_ref()
                    .and_then(|b| b.units().iter().map(|u| u.id).max())
                    .unwrap_or(0);
                let battle = self.battle.as_mut().expect("checked above");
                spawn_bound_arrivals(
                    battle,
                    self.rules.as_ref(),
                    &mut self.unit_meta,
                    &mut self.next_id,
                    self.mission.as_mut(),
                    Some(&mut self.registered_owners),
                    &mut self.support,
                    &mut self.bindings,
                    arrivals,
                );
                battle
                    .units()
                    .iter()
                    .filter(|u| u.id > max_before)
                    .map(|u| u.id)
                    .collect()
            };
            if self.bindings.is_live() {
                let battle = self.battle.as_mut().expect("checked above");
                self.bindings
                    .rebind_roster(battle, self.rules.as_ref(), &self.unit_meta);
            }
            // Birth AllyReveal for newly placed bases.
            for id in spawned_ids {
                self.apply_ally_reveal_for_unit(id);
            }
        }
        // Mission actions 85/86 rewrite growth gates — push into harvest once per tick.
        if let Some(mission) = self.mission.as_ref() {
            self.harvest
                .set_growth_flags(mission.tiberium_growth(), mission.vein_growth());
        }
        // Campaign MakeAlly / house diplomacy → shared fog + AllyReveal (not every tick copy).
        self.sync_diplomacy_vision(false);
        // Same-tick flash bind after reinforcements (even when none spawned).
        {
            let battle = self.battle.as_ref().expect("checked above");
            let mission = self.mission.as_mut().expect("checked above");
            bind_session_flashes(mission, battle, &self.unit_meta);
        }
    }

    fn move_units(&mut self, ids: &[u32], x: i32, y: i32) -> BattleResponse {
        if let [id] = ids
            && let Some(b) = self.battle.as_ref()
            && unit_by_sorted_id(b.units(), *id).is_some_and(|unit| unit.kind == KIND_BASE)
            && (self.building_ground(*id).is_none() || !b.cell_playable(x, y))
        {
            return BattleResponse::error("invalid_request");
        }
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return BattleResponse::error("invalid_request");
        }
        let tick = battle.tick_count();
        let width = self.width;
        let height = self.height;
        let result = orders::dispatch_move(battle, ids, x, y, false, false, width, height);
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        battle.note_player_move_flash();
        battle.cancel_boarding(ids);
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        let unit = ids.first().copied().unwrap_or(0);
        self.feedback
            .record_order(OrderKind::Move, tick, unit, x, y, 0, false);
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn attack_units(&mut self, ids: &[u32], target: u32, terrain: bool) -> BattleResponse {
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !player_owned(battle, ids) || !battle.player_opposes_target(ids, target) {
            return BattleResponse::error("invalid_request");
        }
        if !terrain
            && !unit_by_sorted_id(battle.units(), target)
                .is_some_and(|u| u.hp > 0 && unit_visible(u, self.vision.as_ref(), battle))
        {
            return BattleResponse::error("invalid_request");
        }
        let tick = battle.tick_count();
        // An enemy can be valid while every selected weapon is ineligible.
        // Return the unchanged state without replaying or acknowledging a shot.
        let ids = battle.order_attack_now(ids, target);
        if ids.is_empty() {
            return self.snapshot_shots(Vec::new(), Vec::new());
        }
        // Mind-control primary (capacity > 0) → special-attack cursor class.
        let control = ids.iter().any(|&id| {
            self.unit_meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| self.rules.as_ref().and_then(|r| r.get(tid)))
                .is_some_and(|t| t.special.capacity > 0)
        });
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        let unit = ids.first().copied().unwrap_or(0);
        if control {
            self.feedback.record_class(
                feedback::feedback_for_control(),
                tick,
                unit,
                -1,
                -1,
                target,
            );
        } else {
            self.feedback
                .record_order(OrderKind::Attack, tick, unit, -1, -1, target, false);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn produce_unit(&mut self, kind: u8) -> BattleResponse {
        if kind > 1 {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        // Real rules use factory.build / tech tree; close the legacy kind bypass.
        if self.rules.is_some() {
            return BattleResponse::error("invalid_request");
        }
        if let Err(code) = battle.produce(kind) {
            return BattleResponse::error(code);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn cancel_produce(&mut self) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if let Err(code) = battle.cancel() {
            return BattleResponse::error(code);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn repair_unit(&mut self, id: u32) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !player_owned(battle, &[id]) {
            return BattleResponse::error("invalid_request");
        }
        if self.sales.iter().any(|order| order.id == id) {
            return BattleResponse::error("invalid_request");
        }
        if let Err(code) = battle.repair(id) {
            return BattleResponse::error(code);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn stop_units(&mut self, ids: &[u32]) -> BattleResponse {
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        let pending = battle.order_effects().len();
        let width = self.width;
        let height = self.height;
        let result = orders::dispatch_stop(battle, ids, width, height);
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        battle.cancel_boarding(ids);
        // Move and Stop both interrupt mining. Only the accepted Stop batch
        // enters Guard, even when another drive was issued in this same tick.
        let mut stopped = Vec::new();
        for effect in &battle.order_effects()[pending..] {
            if let rera21_sim::battle::OrderEffect::HarvestStop { unit } = *effect {
                stopped.push(unit);
            }
        }
        stopped.sort_unstable();
        stopped.dedup();
        self.drain_session_order_effects(&stopped);
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn attack_move_units(&mut self, ids: &[u32], x: i32, y: i32) -> BattleResponse {
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return BattleResponse::error("invalid_request");
        }
        let tick = battle.tick_count();
        let width = self.width;
        let height = self.height;
        let result = orders::dispatch_attack_move(battle, ids, x, y, None, false, width, height);
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        battle.cancel_boarding(ids);
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        let unit = ids.first().copied().unwrap_or(0);
        self.feedback
            .record_order(OrderKind::AttackMove, tick, unit, x, y, 0, false);
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn guard_units(&mut self, ids: &[u32]) -> BattleResponse {
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        let tick = battle.tick_count();
        let width = self.width;
        let height = self.height;
        let result = orders::dispatch_guard(battle, ids, None, false, width, height);
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        battle.cancel_boarding(ids);
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        let unit = ids.first().copied().unwrap_or(0);
        self.feedback
            .record_order(OrderKind::Guard, tick, unit, -1, -1, 0, false);
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn scatter_units(&mut self, ids: &[u32]) -> BattleResponse {
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        let tick = battle.tick_count();
        let width = self.width;
        let height = self.height;
        let result = orders::dispatch_order(
            battle,
            ids,
            OrderKind::Scatter,
            rera21_sim::orders::OrderFocus::None,
            false,
            width,
            height,
        );
        if let Some(code) = result.err() {
            return BattleResponse::error(code);
        }
        battle.cancel_boarding(ids);
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        let unit = ids.first().copied().unwrap_or(0);
        self.feedback
            .record_order(OrderKind::Scatter, tick, unit, -1, -1, 0, false);
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn board_units(&mut self, ids: &[u32], target: u32) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        if ids.is_empty() {
            return BattleResponse::error("invalid_transport");
        }
        // Resolve Rules sizes before mutably borrowing the battle.
        let (capacity, size_limit, sized) = {
            let Some(rules) = self.rules.as_ref() else {
                return BattleResponse::error("invalid_transport");
            };
            let battle = self.battle.as_ref().expect("checked above");
            if !player_owned(battle, ids)
                || !unit_by_sorted_id(battle.units(), target)
                    .is_some_and(|u| unit_visible(u, self.vision.as_ref(), battle))
            {
                return BattleResponse::error("invalid_transport");
            }
            let Some(carrier) = techno_for(&self.unit_meta, rules, target) else {
                return BattleResponse::error("invalid_transport");
            };
            if carrier.passengers == 0 {
                return BattleResponse::error("invalid_transport");
            }
            let mut sized: Vec<(u32, u8)> = Vec::with_capacity(ids.len());
            for &id in ids {
                let Some(passenger) = techno_for(&self.unit_meta, rules, id) else {
                    return BattleResponse::error("invalid_transport");
                };
                sized.push((id, passenger.size));
            }
            (carrier.passengers, carrier.size_limit, sized)
        };
        let battle = self.battle.as_mut().expect("checked above");
        if !battle.board(&sized, target, capacity, size_limit) {
            return BattleResponse::error("invalid_transport");
        }
        let tick = battle.tick_count();
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn unload_unit(&mut self, id: u32) -> BattleResponse {
        match self.apply_unload_unit(id) {
            Ok(_) => {
                if let Some(mission) = self.mission.as_mut() {
                    mission.detach_orders(&[id]);
                }
                self.refresh_session_vision();
                self.snapshot_shots(Vec::new(), Vec::new())
            }
            Err(code) => BattleResponse::error(code),
        }
    }

    fn garrison_units(&mut self, ids: &[u32], target: u32) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        // Same static gates as [`Self::can_garrison`] before the mutating sim order.
        if !self.can_garrison(ids, target) {
            return BattleResponse::error("invalid_garrison");
        }
        let battle = self.battle.as_mut().expect("checked above");
        if !battle.garrison(ids, target) {
            return BattleResponse::error("invalid_garrison");
        }
        let tick = battle.tick_count();
        self.harvest.interrupt(ids, tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn capture_building(&mut self, id: u32, target: u32) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        {
            let battle = self.battle.as_ref().expect("checked above");
            if !player_owned(battle, &[id]) {
                return BattleResponse::error("invalid_capture");
            }
            // Hostile combatant bases or neutral capturable sites (side 3).
            // Shelters stay on garrison — never admitted here.
            let Some(tgt) = battle.units().iter().find(|unit| {
                unit.id == target
                    && unit.hp > 0
                    && (battle.hostile(0, unit.side) || unit.side == SIDE_NEUTRAL)
            }) else {
                return BattleResponse::error("invalid_capture");
            };
            if tgt.side == SIDE_NEUTRAL && battle.is_shelter(target) {
                return BattleResponse::error("invalid_capture");
            }
            if let Some(vision) = self.vision.as_ref() {
                if !unit_visible(tgt, Some(vision), battle) {
                    return BattleResponse::error("invalid_capture");
                }
            }
        }
        let battle = self.battle.as_mut().expect("checked above");
        if !battle.capture(id, target) {
            return BattleResponse::error("invalid_capture");
        }
        let tick = battle.tick_count();
        self.harvest.interrupt(&[id], tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&[id]);
        }
        // Occupation / engineer capture: AllyReveal the new owner's base footprint.
        self.apply_ally_reveal_for_unit(target);
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn infiltrate_building(&mut self, id: u32, target: u32) -> BattleResponse {
        if !matches!(
            self.contextual_order(&[id], target),
            Some(Request::Infiltrate { .. })
        ) {
            return BattleResponse::error("invalid_infiltration");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if !battle.infiltrate(id, target) {
            return BattleResponse::error("invalid_infiltration");
        }
        self.harvest.interrupt(&[id], battle.tick_count());
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&[id]);
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn enter_facility(&mut self, ids: &[u32], target: u32) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        let Some(kind) = battle.facility_kind(target) else {
            return BattleResponse::error("invalid_facility");
        };
        if !valid_ids_len(ids)
            || !player_owned(battle, ids)
            || !unit_by_sorted_id(battle.units(), target)
                .is_some_and(|u| unit_visible(u, self.vision.as_ref(), battle))
            || !battle.enter(ids, target, kind)
        {
            return BattleResponse::error("invalid_facility");
        }
        self.harvest.interrupt(ids, battle.tick_count());
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(ids);
        }
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn demolish_building(&mut self, id: u32, target: u32) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        {
            let battle = self.battle.as_ref().expect("checked above");
            if !player_owned(battle, &[id]) {
                return BattleResponse::error("invalid_request");
            }
            let Some(tgt) = battle
                .units()
                .iter()
                .find(|unit| unit.id == target && unit.side == SIDE_NEUTRAL && unit.hp > 0)
            else {
                return BattleResponse::error("invalid_request");
            };
            if !battle.can_demolish(id, target) {
                return BattleResponse::error("invalid_request");
            }
            if let Some(vision) = self.vision.as_ref() {
                if !unit_visible(tgt, Some(vision), battle) {
                    return BattleResponse::error("invalid_request");
                }
            }
        }
        let battle = self.battle.as_mut().expect("checked above");
        if !battle.demolish(id, target) {
            return BattleResponse::error("invalid_request");
        }
        let tick = battle.tick_count();
        self.harvest.interrupt(&[id], tick);
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&[id]);
        }
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn build_unit(&mut self, type_id: &str) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if self.rules.is_none() {
            return BattleResponse::error("invalid_request");
        }
        let result = self.factory.build(battle, type_id);
        match result {
            Ok(()) => self.snapshot_shots(Vec::new(), Vec::new()),
            Err(code) => BattleResponse::error(code),
        }
    }

    fn place_structure(&mut self, x: i32, y: i32, type_id: Option<&str>) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        if self.rules.is_none() {
            return BattleResponse::error("invalid_request");
        }
        // Ready building only: every footprint cell must already be explored.
        // empty_queue / not_ready / invalid_type stay with factory (higher priority).
        let mut wall = false;
        if let Some((tid, w, h)) = self.factory.ready_building(type_id) {
            if !self.placement_explored(x, y, w, h) {
                return BattleResponse::error("cannot_place");
            }
            wall = self
                .rules
                .as_ref()
                .and_then(|r| r.get(tid))
                .is_some_and(|t| t.wall);
        }
        // Delivery mark excludes the structure committed by this place only.
        let prior_next = self.next_id;
        let result = {
            let Some(battle) = self.battle.as_mut() else {
                return BattleResponse::error("no_session");
            };
            let Some(rules) = self.rules.as_ref() else {
                return BattleResponse::error("invalid_request");
            };
            match type_id {
                Some(type_id) => self.factory.place_type(
                    battle,
                    rules,
                    &mut self.unit_meta,
                    &mut self.next_id,
                    (x, y),
                    type_id,
                ),
                None => {
                    self.factory
                        .place(battle, rules, &mut self.unit_meta, &mut self.next_id, x, y)
                }
            }
        };
        match result {
            Ok(()) => {
                self.bind_additions(prior_next);
                self.settlement.note_place_building(wall);
                let exclude = self
                    .battle
                    .as_ref()
                    .and_then(|b| {
                        b.units()
                            .iter()
                            .filter(|u| {
                                u.side == 0 && u.kind == 2 && u.hp > 0 && u.id >= prior_next
                            })
                            .map(|u| u.id)
                            .min()
                    })
                    .unwrap_or(prior_next);
                self.note_building_delivery(exclude);
                self.refresh_session_vision();
                self.snapshot_shots(Vec::new(), Vec::new())
            }
            Err(code) => BattleResponse::error(code),
        }
    }

    /// Record the primary BuildingType factory after a successful place only.
    ///
    /// Queue ready / failed place / MCV unfold / cancel must not call this.
    /// Does not touch economy, production queues, durations, or wire protocol.
    fn note_building_delivery(&mut self, exclude_id: u32) {
        let Some(factory_id) = self.pick_delivery_factory(exclude_id) else {
            return;
        };
        let Some(tick) = self.battle.as_ref().map(Battle::tick_count) else {
            return;
        };
        self.building_delivery = Some((factory_id, tick));
    }

    /// Own completed BuildingType factory used for the place delivery anim.
    ///
    /// A completed primary delivers first. A yard which is folding or
    /// changing ownership cannot deliver the building it just lost.
    fn pick_delivery_factory(&self, exclude_id: u32) -> Option<u32> {
        let battle = self.battle.as_ref()?;
        let rules = self.rules.as_ref()?;
        let eligible = |u: &Unit| {
            u.id != exclude_id
                && u.side == 0
                && u.hp > 0
                && u.kind == KIND_BASE
                && battle.buildup(u.id).is_none()
                && !battle.is_controlled(u.id)
                && techno_for(&self.unit_meta, rules, u.id)
                    .is_some_and(|t| t.factory.eq_ignore_ascii_case(factory::FACTORY_BUILDING))
        };
        self.factory
            .primary_yard()
            .and_then(|id| unit_by_sorted_id(battle.units(), id))
            .filter(|u| eligible(u))
            .or_else(|| battle.units().iter().find(|u| eligible(u)))
            .map(|u| u.id)
    }

    /// A wall is sold by map coordinate. It has no unit, refund or mission tag.
    fn sell_wall(&mut self, x: i32, y: i32) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        if !self.can_sell_wall(x, y)
            || !self
                .battle
                .as_mut()
                .is_some_and(|b| b.field_clear_overlay(x, y))
        {
            return BattleResponse::error("invalid_target");
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn placement_explored(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        for dy in 0..h {
            for dx in 0..w {
                if !self.explored_cell(x.saturating_add(dx), y.saturating_add(dy)) {
                    return false;
                }
            }
        }
        true
    }

    fn pause_build(&mut self, type_id: &str) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        if self.rules.is_none() {
            return BattleResponse::error("invalid_request");
        }
        match self.factory.pause_build(type_id) {
            Ok(()) => self.snapshot_shots(Vec::new(), Vec::new()),
            Err(code) => BattleResponse::error(code),
        }
    }

    fn cancel_build(&mut self, type_id: Option<&str>, all: bool) -> BattleResponse {
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        if self.rules.is_none() {
            return BattleResponse::error("invalid_request");
        }
        let result = match type_id {
            Some(type_id) if all => self.factory.cancel_type_all(battle, type_id),
            Some(type_id) => self.factory.cancel_type(battle, type_id),
            None => self.factory.cancel(battle),
        };
        match result {
            Ok(()) => self.snapshot_shots(Vec::new(), Vec::new()),
            Err(code) => BattleResponse::error(code),
        }
    }

    fn deploy_unit(&mut self, id: u32) -> BattleResponse {
        match self.apply_deploy_unit(id) {
            Ok(need_vision) => {
                if let Some(mission) = self.mission.as_mut() {
                    mission.detach_orders(&[id]);
                }
                if need_vision {
                    self.refresh_session_vision();
                }
                self.snapshot_shots(Vec::new(), Vec::new())
            }
            Err(code) => BattleResponse::error(code),
        }
    }

    /// Single-unit deploy without snapshot: brace toggle, else MCV morph.
    /// `Ok(true)` when vision must refresh (morph); toggle leaves fog alone.
    fn apply_deploy_unit(&mut self, id: u32) -> Result<bool, &'static str> {
        let Some(battle) = self.battle.as_mut() else {
            return Err("no_session");
        };
        let Some(rules) = self.rules.as_ref() else {
            return Err("invalid_request");
        };
        if battle.is_controlled(id) {
            return Err("invalid_request");
        }
        if let Some(host) = battle.bunker_host(id) {
            return battle
                .exit_building(host)
                .then_some(true)
                .ok_or("invalid_request");
        }
        // Brace-capable infantry toggles stance first; MCV morph only when that fails.
        if battle.toggle_stance(id) {
            return Ok(false);
        }
        deploy::try_deploy(battle, rules, &mut self.factory, &mut self.unit_meta, id)
    }

    /// Unload / evacuate without snapshot. `Ok(true)` always refreshes vision on success.
    fn apply_unload_unit(&mut self, id: u32) -> Result<bool, &'static str> {
        let Some(battle) = self.battle.as_mut() else {
            return Err("no_session");
        };
        if !player_owned(battle, &[id]) {
            return Err("invalid_transport");
        }
        let ok = if let Some(host) = battle.bunker_host(id) {
            battle.exit_building(host)
        } else if battle.is_shelter(id) {
            battle.begin_shelter_exit(id)
        } else if battle.can_exit_facility(id) {
            battle.exit_building(id)
        } else {
            battle.unload(id)
        };
        if !ok {
            return Err("invalid_transport");
        }
        Ok(true)
    }

    /// Multi-select deploy: dedupe by stable order, classify from pre-exec state,
    /// keep passthrough independently, prefer undeployed toggles (else pack all),
    /// reuse single-unit apply paths, one final snapshot.
    fn deploy_selected_units(&mut self, ids: &[u32]) -> BattleResponse {
        if !valid_ids_len(ids) {
            return BattleResponse::error("invalid_request");
        }
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        if self.rules.is_none() {
            return BattleResponse::error("invalid_request");
        }

        let unique = deploy::dedupe_stable(ids);
        let plan = {
            let battle = self.battle.as_ref().expect("checked above");
            let rules = self.rules.as_ref().expect("checked above");
            // One passengers pass → membership index for loaded carriers.
            let mut loaded_carriers = HashSet::new();
            for (carrier, _) in battle.passengers() {
                loaded_carriers.insert(carrier);
            }
            let mut classified = Vec::with_capacity(unique.len());
            for &id in &unique {
                if battle.is_controlled(id) {
                    continue;
                }
                let Some(unit) = unit_by_sorted_id(battle.units(), id) else {
                    continue;
                };
                if unit.hp <= 0 || !battle.player_controls(id) || battle.sortie_home(id).is_some() {
                    continue;
                }
                if battle.bunker_host(id).is_some() || battle.can_toggle_stance(id) {
                    classified.push((id, deploy::DeploySelectedAction::Toggle));
                    continue;
                }
                // Loaded transport / shelter cargo (shared passengers index) → unload.
                if loaded_carriers.contains(&id) {
                    classified.push((id, deploy::DeploySelectedAction::Unload));
                    continue;
                }
                if deploy::can_morph_unit(battle, rules, &self.unit_meta, unit) {
                    classified.push((id, deploy::DeploySelectedAction::Morph));
                    continue;
                }
                // TODO(compat): tick-tank deploy toggle, land Deployer vehicles,
                // firesPrimaryOnDeploy, factory primary switch, non-cargo garrison
                // evacuate via DeploySelected, and bunker undock are not wired
                // here — skip rather than invent alternate deploy branches.
            }
            let undeployed = |id: u32| !battle.is_deployed(id);
            deploy::order_deploy_selected(&classified, undeployed)
        };

        if plan.is_empty() {
            return BattleResponse::error("invalid_request");
        }

        let mut succeeded = Vec::with_capacity(plan.len());
        let mut need_vision = false;
        for (id, action) in plan {
            let applied = match action {
                deploy::DeploySelectedAction::Unload => self.apply_unload_unit(id),
                deploy::DeploySelectedAction::Toggle | deploy::DeploySelectedAction::Morph => {
                    self.apply_deploy_unit(id)
                }
            };
            if let Ok(vision) = applied {
                succeeded.push(id);
                need_vision |= vision;
            }
        }

        if succeeded.is_empty() {
            return BattleResponse::error("invalid_request");
        }
        if let Some(mission) = self.mission.as_mut() {
            mission.detach_orders(&succeeded);
        }
        if need_vision {
            self.refresh_session_vision();
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    fn state(&self) -> BattleResponse {
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    /// Apply the same profiles as opening units, without rebuilding the live roster.
    /// The producer allocates increasing IDs, but reservations can leave gaps.
    fn bind_additions(&mut self, first: u32) {
        if self.next_id <= first || !self.bindings.is_live() {
            return;
        }
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let start = battle.units().partition_point(|unit| unit.id < first);
        for i in start..battle.units().len() {
            let id = battle.units()[i].id;
            if id >= self.next_id {
                break;
            }
            let _ = self
                .bindings
                .bind_unit(battle, self.rules.as_ref(), &self.unit_meta, id);
        }
    }

    fn tick_economy(&mut self) {
        let Some(rules) = self.rules.as_ref() else {
            return;
        };
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if battle.winner().is_some() {
            return;
        }
        // One house visit for all outages. Expire old timers before accepting
        // new spy events or shields, including houses with idle factories.
        self.factory.decay_blackout();
        for opponent in &mut self.opponents {
            opponent.decay_blackout();
        }
        // Snapshot combatant purses before spy settle (player ledger + AI wallets).
        self.facilities.set_side_purse(0, battle.credits());
        for opp in &self.opponents {
            self.facilities.set_side_purse(opp.side(), opp.credits());
        }
        let first_new_id = self.next_id;
        // Player + computer miners + slave spawn in one pass.
        let mut income = [0u32; 256];
        self.harvest.tick_with_slaves(
            battle,
            rules,
            &mut self.unit_meta,
            &mut self.next_id,
            &mut income,
            self.vision.as_ref(),
        );
        self.harvest
            .flush_crew_morphs(battle, rules, &mut self.factory, &mut self.unit_meta);
        // Facility cash / self-heal / spy settle + stolen-tech catalog updates.
        self.facilities
            .tick_with_factory(battle, &self.unit_meta, &mut income, &mut self.factory);
        let id_before = self.next_id;
        self.factory.tick_with_side_income(
            battle,
            rules,
            &mut self.unit_meta,
            &mut self.next_id,
            Some(factory::FreeCredit::sides(
                &mut income,
                self.bindings.abilities(),
            )),
        );
        let produced = self.next_id > id_before;
        // Feed each Opponent. Defeated seats stay skipped for the rest of the match.
        // Computer miner income already landed in `income` via tick_with_slaves.
        if !self.opponents.is_empty() {
            // Before per-AI tick: sweep every AI FreeUnit queue (including
            // defeated seats) via side income so A→B ownership refunds land on the
            // completion-time owner. Per-AI tick then sees an empty Ready set.
            for i in 0..self.opponents.len() {
                self.opponents[i].sweep_pending_into(
                    battle,
                    rules,
                    &mut self.unit_meta,
                    &mut self.next_id,
                    factory::FreeCredit::sides(&mut income, self.bindings.abilities()),
                );
            }
            // One shared base/hit rebuild per logic tick; seats reuse it.
            opponent::Opponent::prepare_strategy_share(&mut self.strategy_share, battle);
            if rules.has_skirmish_teams {
                opponent::Opponent::sample_houses(
                    &mut self.strategy_share,
                    &self.opponents,
                    battle,
                    &income,
                    &self.factory,
                    &self.support,
                );
            }
            for i in 0..self.opponents.len() {
                let side = self.opponents[i].side();
                if self.settlement.defeated(side) {
                    continue;
                }
                let gained = income[usize::from(side)];
                self.opponents[i].tick_with_share(
                    battle,
                    rules,
                    &mut self.unit_meta,
                    &mut self.next_id,
                    gained,
                    &self.strategy_share,
                    &mut self.support,
                );
                self.factory
                    .doorway_births
                    .append(&mut self.opponents[i].doorway_births);
                if let Some(producer) = self.opponents[i].ship_launch.take() {
                    self.factory.record_launch(producer, battle.tick_count());
                }
            }
        }
        let spawned = produced || self.next_id > id_before;
        drop(battle);
        drop(rules);
        self.bind_additions(first_new_id);
        // Consume infiltrate follow-ups: shroud reset, AI credit losses, AI blackouts.
        self.apply_infiltrate_effects();
        // Keep settlement purses in lockstep for stalemate factory-credit clears.
        self.sync_side_funds();
        // A newly spawned production id clears the stalemate clock (baseline onProduce).
        if spawned {
            self.settlement.note_produce();
        }
    }

    /// Apply [`facilities::Facilities::take_infiltrate_effects`] to vision + AI purses.
    fn apply_infiltrate_effects(&mut self) {
        let effects = self.facilities.take_infiltrate_effects();
        for cue in effects.cues {
            if let InfiltrationKind::SuperWeapon(rule) = cue.kind {
                self.support.sabotage(cue.victim, rule);
            }
            if cue.spy == SIDE_PLAYER || cue.victim == SIDE_PLAYER {
                self.infiltration_cues.push(cue);
            }
        }
        for side in effects.shroud_reset {
            let touch_player = self.bindings.apply_side_sight(side, false);
            if touch_player {
                if let Some(vision) = self.vision.as_mut() {
                    vision.apply_effect(SightEffect::Reset);
                    if let Some(screen) = &mut self.screen_sight {
                        screen.plane.apply_effect(SightEffect::Reset);
                    }
                }
            }
        }
        for (side_i, delta) in effects.side_credits.iter().enumerate() {
            if *delta == 0 {
                continue;
            }
            let side = side_i as u8;
            if let Some(opp) = self.opponents.iter_mut().find(|o| o.side() == side) {
                opp.apply_credit_delta(*delta);
            } else if side == 0 {
                // Player victim losses already hit the ledger inside credit_spy.
            } else {
                let cur = self.settlement.players().seat(side).credits;
                let next = if *delta >= 0 {
                    cur.saturating_add(*delta as u32)
                } else {
                    cur.saturating_sub((-*delta) as u32)
                };
                self.settlement.players_mut().set_credits(side, next);
            }
        }
        for (side, frames) in effects.power_blackout {
            if let Some(opp) = self.opponents.iter_mut().find(|o| o.side() == side) {
                opp.apply_power_blackout(frames);
            }
        }
        for (spy_side, planning) in effects.stolen_tech {
            if let Some(opp) = self.opponents.iter_mut().find(|o| o.side() == spy_side) {
                opp.note_stolen_tech(planning);
            }
        }
        for (spy_side, kind) in effects.veteran_factory {
            if let Some(opp) = self.opponents.iter_mut().find(|o| o.side() == spy_side) {
                opp.note_veteran_factory(kind);
            }
        }
    }

    /// Mirror player + AI ledgers into settlement for stalemate credit tracking.
    fn sync_side_funds(&mut self) {
        if let Some(battle) = self.battle.as_ref() {
            self.settlement
                .players_mut()
                .set_credits(0, battle.credits());
        }
        for opp in &self.opponents {
            self.settlement
                .players_mut()
                .set_credits(opp.side(), opp.credits());
        }
    }

    /// Drain SessionActions through ExternalActions + order dispatch.
    fn flush_session_actions(&mut self) {
        if self.actions.pending_len() == 0 || self.battle.is_none() {
            return;
        }
        let limits = Limits {
            total: 999,
            per_kind: 999,
            build: None,
        };
        let width = self.width;
        let height = self.height;
        let tick = self.battle.as_ref().map(|b| b.tick_count()).unwrap_or(0);
        let mut pending = ExternPending::default();
        {
            let battle = self.battle.as_mut().unwrap();
            let mut hooks = ExternBridge {
                pending: &mut pending,
                feedback: &mut self.feedback,
                tick,
            };
            let mut ctx = actions::ApplyCtx {
                battle,
                width,
                height,
                side: 0,
                production_limits: limits,
                external: &mut hooks,
            };
            let _ = self.actions.dequeue_and_apply(&mut ctx);
        }
        self.apply_extern_pending(pending);
        // Alliance intents from ToggleAlliance → shared-vision merge (form only).
        self.settle_alliance_vision();
    }

    /// Seed VisionBank shared layers for seats that start allied (team / overlay).
    fn sync_opening_shared_vision(&mut self) {
        if !self.bindings.is_live() {
            return;
        }
        let Some(battle) = self.battle.as_ref() else {
            return;
        };
        let mut sides: Vec<u8> = Vec::new();
        for side in 0..=SKIRMISH_SIDE_MAX {
            if battle.is_combatant(side) {
                sides.push(side);
            }
        }
        if sides.is_empty() {
            sides.extend_from_slice(&[0, 1]);
        }
        // Collect (viewer, peers) while battle is borrowed, then sync after drop.
        let mut jobs: Vec<(u8, Vec<u8>)> = Vec::new();
        for &viewer in &sides {
            let mut peers = Vec::new();
            for &peer in &sides {
                if battle.orders_allied(viewer, peer) {
                    peers.push(peer);
                }
            }
            if peers.len() > 1 {
                jobs.push((viewer, peers));
            }
        }
        drop(battle);
        for (viewer, peers) in jobs {
            let _ = self.bindings.sync_shared_vision(viewer, &peers);
            for &peer in &peers {
                self.remember_ally_pair(viewer, peer);
            }
        }
    }

    /// Drain sim alliance intents and merge fog for newly formed pairs.
    fn settle_alliance_vision(&mut self) {
        if !self.bindings.is_live() {
            return;
        }
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let intents: Vec<_> = battle.alliance_intents().to_vec();
        if intents.is_empty() {
            return;
        }
        battle.clear_alliance_intents();
        let formed: Vec<(u8, u8)> = intents
            .into_iter()
            .filter(|i| i.form)
            .map(|i| (i.from, i.to))
            .collect();
        if formed.is_empty() {
            return;
        }
        let mut sides: Vec<u8> = Vec::new();
        for side in 0..=SKIRMISH_SIDE_MAX {
            if battle.is_combatant(side) {
                sides.push(side);
            }
        }
        let mut jobs: Vec<(u8, Vec<u8>)> = Vec::new();
        for &(from, to) in &formed {
            for viewer in [from, to] {
                let mut peers = Vec::new();
                for &peer in &sides {
                    if battle.orders_allied(viewer, peer) {
                        peers.push(peer);
                    }
                }
                if peers.len() > 1 {
                    jobs.push((viewer, peers));
                }
            }
        }
        drop(battle);
        let mut touch_player = false;
        for (viewer, peers) in &jobs {
            if self.bindings.sync_shared_vision(*viewer, peers)
                && (*viewer == 0 || peers.contains(&0))
            {
                touch_player = true;
            }
            // Record pairs so sync_diplomacy_vision does not re-merge next tick.
            for &peer in peers {
                self.remember_ally_pair(*viewer, peer);
            }
        }
        // AllyReveal footprints at the moment the alliance forms.
        for &(from, to) in &formed {
            self.apply_ally_reveal_between(from, to);
        }
        if let Some(battle) = self.battle.as_mut() {
            battle.detection_refresh_diplomacy();
        }
        if touch_player {
            if let (Some(vision), Some(bank)) = (self.vision.as_mut(), self.bindings.vision_bank())
            {
                if let Some(layer) = bank.get(0) {
                    let _ = vision.merge_explored_from(layer);
                }
            }
        }
    }

    /// Diff current mutual alliances against [`Self::ally_vision_pairs`].
    /// On new pairs: shared-vision merge + AllyReveal base footprints.
    /// `force` re-syncs every current pair (opening seed).
    fn sync_diplomacy_vision(&mut self, force: bool) {
        if !self.bindings.is_live() {
            return;
        }
        let Some(battle) = self.battle.as_ref() else {
            return;
        };
        let mut sides: Vec<u8> = Vec::new();
        for side in 0..=SKIRMISH_SIDE_MAX {
            if battle.is_combatant(side) {
                sides.push(side);
            }
        }
        if sides.is_empty() {
            sides.extend_from_slice(&[0, 1]);
        }
        let mut current: Vec<(u8, u8)> = Vec::new();
        for i in 0..sides.len() {
            for j in (i + 1)..sides.len() {
                let a = sides[i];
                let b = sides[j];
                if battle.allied(a, b) && battle.allied(b, a) {
                    current.push(pair_key(a, b));
                }
            }
        }
        current.sort_unstable();
        current.dedup();
        let mut fresh: Vec<(u8, u8)> = Vec::new();
        if force {
            fresh.extend_from_slice(&current);
        } else {
            for &pair in &current {
                if !self.ally_vision_pairs.binary_search(&pair).is_ok() {
                    fresh.push(pair);
                }
            }
        }
        if fresh.is_empty() && !force {
            self.ally_vision_pairs = current;
            return;
        }
        drop(battle);
        for &(a, b) in &fresh {
            let peers_a = [a, b];
            let _ = self.bindings.sync_shared_vision(a, &peers_a);
            let _ = self.bindings.sync_shared_vision(b, &peers_a);
            self.apply_ally_reveal_between(a, b);
        }
        // Opening force: also merge every current peer group (teams > 2).
        if force {
            if let Some(battle) = self.battle.as_ref() {
                let mut jobs: Vec<(u8, Vec<u8>)> = Vec::new();
                for &viewer in &sides {
                    let mut peers = Vec::new();
                    for &peer in &sides {
                        if battle.orders_allied(viewer, peer) {
                            peers.push(peer);
                        }
                    }
                    if peers.len() > 1 {
                        jobs.push((viewer, peers));
                    }
                }
                drop(battle);
                for (viewer, peers) in jobs {
                    let _ = self.bindings.sync_shared_vision(viewer, &peers);
                }
            }
        }
        if let (Some(vision), Some(bank)) = (self.vision.as_mut(), self.bindings.vision_bank()) {
            if let Some(layer) = bank.get(0) {
                let _ = vision.merge_explored_from(layer);
            }
        }
        if let Some(battle) = self.battle.as_mut() {
            battle.detection_refresh_diplomacy();
        }
        self.ally_vision_pairs = current;
    }

    fn remember_ally_pair(&mut self, a: u8, b: u8) {
        if a == b {
            return;
        }
        let key = pair_key(a, b);
        if let Err(i) = self.ally_vision_pairs.binary_search(&key) {
            self.ally_vision_pairs.insert(i, key);
        }
    }

    /// AllyReveal: paint each living base of `owner` onto `viewer`'s fog (and reverse).
    fn apply_ally_reveal_between(&mut self, a: u8, b: u8) {
        let ally_reveal = self.rules.as_ref().is_some_and(|r| r.intel_share());
        if !ally_reveal {
            return;
        }
        let campaign = self.mission.is_some();
        let a_def = self.settlement.defeated(a);
        let b_def = self.settlement.defeated(b);
        let Some(battle) = self.battle.as_ref() else {
            return;
        };
        if !battle.allied(a, b) || !battle.allied(b, a) {
            return;
        }
        let reveal_a = ally_reveal_applies(ally_reveal, a, b, true, a_def, b_def, campaign);
        let reveal_b = ally_reveal_applies(ally_reveal, b, a, true, b_def, a_def, campaign);
        if !reveal_a && !reveal_b {
            return;
        }
        let mut jobs = Vec::new();
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            let radius = self.observer_rings.radius(
                battle,
                unit.id,
                self.unit_meta.get(&unit.id).and_then(|m| m.sight),
                observer_floor(battle, unit.x, unit.y),
            );
            if reveal_a && unit.side == b {
                jobs.push((a, unit.x, unit.y, radius));
            }
            if reveal_b && unit.side == a {
                jobs.push((b, unit.x, unit.y, radius));
            }
        }
        drop(battle);
        for (viewer, x, y, radius) in jobs {
            self.reveal_building_to(viewer, x, y, radius);
        }
    }

    /// AllyReveal for one living building (birth / capture / occupation).
    fn apply_ally_reveal_for_unit(&mut self, id: u32) {
        let ally_reveal = self.rules.as_ref().is_some_and(|r| r.intel_share());
        if !ally_reveal {
            return;
        }
        let campaign = self.mission.is_some();
        let Some(battle) = self.battle.as_ref() else {
            return;
        };
        let Some(unit) = battle.units().iter().find(|u| u.id == id && u.hp > 0) else {
            return;
        };
        if unit.kind != KIND_BASE {
            return;
        }
        let owner = unit.side;
        let x = unit.x;
        let y = unit.y;
        let radius = self.observer_rings.radius(
            battle,
            id,
            self.unit_meta.get(&id).and_then(|m| m.sight),
            observer_floor(battle, unit.x, unit.y),
        );
        let mut viewers: Vec<u8> = Vec::new();
        for side in 0..=SKIRMISH_SIDE_MAX {
            if side == owner || !battle.is_combatant(side) {
                continue;
            }
            if !battle.allied(side, owner) || !battle.allied(owner, side) {
                continue;
            }
            let ok = ally_reveal_applies(
                ally_reveal,
                side,
                owner,
                true,
                self.settlement.defeated(side),
                self.settlement.defeated(owner),
                campaign,
            );
            if ok {
                viewers.push(side);
            }
        }
        drop(battle);
        for viewer in viewers {
            self.reveal_building_to(viewer, x, y, radius);
        }
    }

    fn reveal_building_to(&mut self, viewer: u8, x: i32, y: i32, radius: i32) {
        if radius == 0 {
            return;
        }
        if let Some(bank) = self.bindings.vision_bank_mut() {
            let _ = bank.reveal_building_for(viewer, x, y, 1, 1, radius);
        }
        if viewer == SIDE_PLAYER {
            if let Some(vision) = self.vision.as_mut() {
                vision.reveal_building(x, y, 1, 1, radius);
                if let (Some(screen), Some(battle)) = (&mut self.screen_sight, &self.battle) {
                    let dz = ground_sight_shift(battle, x, y);
                    screen.plane.reveal_building(x - dz, y - dz, 1, 1, radius);
                }
            }
        }
    }

    fn apply_extern_pending(&mut self, pending: ExternPending) {
        for (x, y, type_key) in pending.places {
            let type_id = self
                .factory
                .view()
                .0
                .into_iter()
                .nth(type_key as usize)
                .map(|c| c.type_id);
            if let Some(tid) = type_id {
                let _ = self.place_structure(x, y, Some(tid.as_str()));
            }
        }
        for id in pending.sells {
            let _ = self.sell_structure(id);
        }
        if let Some(battle) = self.battle.as_mut() {
            for (id, enable) in pending.repairs {
                if !enable || !self.sales.iter().any(|sale| sale.id == id) {
                    battle.set_auto_repair(id, enable);
                }
            }
        }
        for (key, x, y) in pending.supports {
            // Support keys are names; numeric wire keys map via catalog later.
            let _ = (key, x, y);
        }
        for (queue_type, update, item_key, qty) in pending.production {
            let _ = (queue_type, update, item_key, qty);
            // Production admits through Factory once item_key→type_id is bound.
        }
        if pending.resign {
            let _ = self.resign_player();
        }
        for side in pending.drops {
            let _ = self.drop_player(side);
        }
        for (x, y) in pending.pings {
            let tick = self.battle.as_ref().map(|b| b.tick_count()).unwrap_or(0);
            self.feedback.record_ping(tick, x, y);
        }
        if let Some(enable) = pending.test_full_map {
            if enable {
                if let Some(vision) = self.vision.as_mut() {
                    vision.apply_effect(SightEffect::RevealAll);
                    if let Some(screen) = &mut self.screen_sight {
                        screen.plane.apply_effect(SightEffect::RevealAll);
                    }
                }
            }
        }
        let _ = pending.debug;
        let _ = pending.race;
    }

    /// Apply sim order side-effects onto harvest / board / deploy / factory hooks.
    fn apply_session_order_effects(&mut self) {
        self.drain_session_order_effects(&[]);
    }

    fn drain_session_order_effects(&mut self, stopped: &[u32]) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let tick = battle.tick_count();
        if battle.order_effects().is_empty() {
            return;
        }
        let mut gather_buf: Vec<(u32, i32, i32, u32)> = Vec::new();
        let mut dock_buf: Vec<(u32, u32)> = Vec::new();
        let mut board_buf: Vec<(u32, u32)> = Vec::new();
        let mut deploy_buf: Vec<u32> = Vec::new();
        let mut stop_buf: Vec<u32> = Vec::new();
        let mut rally_buf: Vec<(u32, i32, i32)> = Vec::new();
        let mut primary_buf: Vec<u32> = Vec::new();
        let mut reset_buf: Vec<u32> = Vec::new();
        let mut receipt_buf: Vec<(feedback::OrderFeedback, u32)> = Vec::new();
        {
            let mut gather_at = |unit: u32, x: i32, y: i32, t: u32| {
                gather_buf.push((unit, x, y, t));
            };
            let mut rearm_dock = |unit: u32, dock: u32| {
                dock_buf.push((unit, dock));
            };
            let mut board = |unit: u32, carrier: u32| {
                board_buf.push((unit, carrier));
            };
            let mut deploy = |unit: u32| {
                deploy_buf.push(unit);
            };
            let mut interrupt_harvest = |id: u32| stop_buf.push(id);
            let mut set_rally = |building: u32, x: i32, y: i32| {
                rally_buf.push((building, x, y));
            };
            let mut set_primary = |building: u32| {
                primary_buf.push(building);
            };
            let mut reset_rally = |building: u32| {
                reset_buf.push(building);
            };
            // Snapshot effects for HUD receipts before the full drain clears them.
            for effect in battle.order_effects() {
                let fb = feedback::feedback_for_effect(effect);
                if !fb.is_none() {
                    let unit = match *effect {
                        rera21_sim::battle::OrderEffect::GatherAt { unit, .. }
                        | rera21_sim::battle::OrderEffect::HarvestStop { unit }
                        | rera21_sim::battle::OrderEffect::RearmDock { unit, .. }
                        | rera21_sim::battle::OrderEffect::Board { unit, .. }
                        | rera21_sim::battle::OrderEffect::Deploy { unit }
                        | rera21_sim::battle::OrderEffect::Cheer { unit } => unit,
                        rera21_sim::battle::OrderEffect::RallyAt { building, .. }
                        | rera21_sim::battle::OrderEffect::RallyReset { building }
                        | rera21_sim::battle::OrderEffect::SetPrimary { building } => building,
                    };
                    receipt_buf.push((fb, unit));
                }
            }
            orders::apply_order_effects_full(
                battle,
                tick,
                &mut orders::OrderEffectHooks {
                    interrupt_harvest: &mut interrupt_harvest,
                    gather_at: &mut gather_at,
                    rearm_dock: &mut rearm_dock,
                    board: &mut board,
                    deploy: &mut deploy,
                    set_rally: &mut set_rally,
                    set_primary: &mut set_primary,
                    reset_rally: &mut reset_rally,
                },
            );
        }
        if !stop_buf.is_empty() {
            stop_buf.sort_unstable();
            stop_buf.dedup();
            if let Some(mission) = self.mission.as_mut() {
                mission.detach_orders(&stop_buf);
            }
            if !stopped.is_empty()
                && let Some(rules) = self.rules.as_ref()
            {
                self.harvest
                    .stop(battle, stopped, rules.general.guard_ground_ticks);
                stop_buf.retain(|id| stopped.binary_search(id).is_err());
            }
            if !stop_buf.is_empty() {
                self.harvest.interrupt_ordered(&stop_buf, tick);
            }
        }
        for &(unit, x, y, t) in &gather_buf {
            if let Some(battle) = self.battle.as_mut() {
                self.harvest.gather_at(battle, &[unit], x, y, t);
            }
        }
        if let (Some(battle), Some(rules)) = (self.battle.as_mut(), self.rules.as_ref()) {
            self.harvest
                .dock_at(battle, rules, &self.unit_meta, &dock_buf, tick);
        }
        for &(building, x, y) in &rally_buf {
            self.apply_building_ground(building, x, y);
        }
        for &building in &primary_buf {
            self.promote_factory(building);
        }
        for &building in &reset_buf {
            if let Some((x, y)) = self.default_rally_cell(building) {
                self.factory.reset_rally(building, x, y);
            }
        }
        for &(fb, unit) in &receipt_buf {
            self.feedback.record_class(fb, tick, unit, -1, -1, 0);
        }
        // Board needs Rules sizes — reuse the JSON board path per pair.
        let boards = board_buf;
        let deploys = deploy_buf;
        for (unit, carrier) in boards {
            let _ = self.board_units(&[unit], carrier);
        }
        for unit in deploys {
            let _ = self.apply_deploy_unit(unit);
        }
    }

    /// Default rally cell just outside the producer footprint.
    fn default_rally_cell(&self, building: u32) -> Option<(i32, i32)> {
        let battle = self.battle.as_ref()?;
        let unit = battle.units().iter().find(|u| u.id == building)?;
        let (w, h) = battle.structure_size(building).unwrap_or((1, 1));
        Some((unit.x.saturating_add(w), unit.y.saturating_add(h / 2)))
    }

    /// Field + ability clocks + mutation/survivor spawn drains.
    fn tick_session_bindings(&mut self) {
        if !self.bindings.is_live() {
            if let Some(battle) = self.battle.as_mut() {
                ingest_sim_radar(&mut self.radar_hud, battle, SIDE_PLAYER);
            }
            return;
        }
        if self.battle.is_none() {
            return;
        }
        let grid_powered = self.factory.control_powered();
        let mut credit_grants: Vec<(u8, i32)> = Vec::new();
        let mut reveal_sides: Vec<u8> = Vec::new();
        let mut reset_sides: Vec<u8> = Vec::new();
        let mut ore_cells = Vec::new();
        {
            let battle = self.battle.as_mut().unwrap();
            {
                let mut add_credits = |side: u8, amount: i32| {
                    credit_grants.push((side, amount));
                };
                let mut reveal_map = |side: u8| {
                    reveal_sides.push(side);
                };
                let mut reset_shroud = |side: u8| {
                    reset_sides.push(side);
                };
                let mut place_ore = |x: i32, y: i32, bail: u8| {
                    ore_cells.push([x, y, i32::from(bail), 25]);
                };
                let mut sink = field::FieldSink {
                    add_credits: &mut add_credits,
                    reveal_map: &mut reveal_map,
                    reset_shroud: &mut reset_shroud,
                    place_ore: &mut place_ore,
                };
                self.bindings.settle_after_sim(
                    battle,
                    self.rules.as_ref(),
                    &self.unit_meta,
                    &mut sink,
                    grid_powered,
                );
            }
            // Radar HUD + gap refresh on the multi-faction bank (dedicated detection channel).
            if let Some(bank) = self.bindings.vision_bank_mut() {
                let _ = sync_detection_after_tick(bank, &mut self.radar_hud, battle, 0);
            } else {
                ingest_sim_radar(&mut self.radar_hud, battle, 0);
            }
        }
        for (side, amount) in credit_grants {
            self.credit_pickup(side, amount);
        }
        for i in 0..self.bindings.grant_scratch.len() {
            let grant = self.bindings.grant_scratch[i];
            if let Some(seat) = self.settlement.players_mut().seat_mut(grant.side) {
                seat.crates_picked = seat.crates_picked.saturating_add(1);
            }
            if grant.kind == PowerupKind::Unit {
                self.award_crate_vehicle(grant);
            }
        }
        self.bindings.grant_scratch.clear();
        // Vision by picker side: bank layer + local player DTO when side 0.
        for &side in &reveal_sides {
            let touch_player = self.bindings.apply_side_sight(side, true);
            if touch_player {
                if let Some(vision) = self.vision.as_mut() {
                    vision.apply_effect(SightEffect::RevealAll);
                    if let Some(screen) = &mut self.screen_sight {
                        screen.plane.apply_effect(SightEffect::RevealAll);
                    }
                }
            }
        }
        for &side in &reset_sides {
            let touch_player = self.bindings.apply_side_sight(side, false);
            if touch_player {
                if let Some(vision) = self.vision.as_mut() {
                    vision.apply_effect(SightEffect::Reset);
                    if let Some(screen) = &mut self.screen_sight {
                        screen.plane.apply_effect(SightEffect::Reset);
                    }
                }
            }
        }
        // Single-cell ore upsert — never wipe the rest of the map layer.
        if !ore_cells.is_empty()
            && let Some(battle) = self.battle.as_mut()
        {
            self.harvest.refresh_map_ore(battle, &ore_cells);
        }
        // ICBM crate sides: gift MultiMissile when the catalog exposes that rules index.
        // Probe known SuperWeaponTypes positions; gift_by_index no-ops unknown indices.
        for side in self.bindings.drain_icbm_gifts() {
            gift_icbm_missile(&mut self.support, side);
        }
        // Mutation / survivor / delayed births once per tick (no twin immediate spawn).
        self.drain_ability_spawns();
    }

    fn bind_crew_arrivals(
        battle: &mut Battle,
        rules: &Rules,
        bindings: &mut bindings::SessionBindings,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        settlement: &settlement::Settlement,
        mut mission: Option<&mut Mission>,
        registered: &mut HashSet<u32>,
    ) {
        while battle.has_crew_arrivals() && advance_next_id(battle, meta, next_id) {
            let id = *next_id;
            let Some((key, side)) = battle.place_next_crew(id) else {
                continue;
            };
            let Some(t) = bindings.abilities.techno_for_type_key(rules, key) else {
                continue;
            };
            *next_id += 1;
            if let (Some(mission), Some(slot)) = (mission.as_deref_mut(), battle.mission_house(id))
            {
                mission.register_crew_owner(id, slot);
                registered.insert(id);
            }
            meta.insert(
                id,
                UnitMeta {
                    type_id: Some(t.id.clone()),
                    max_hp: Some(t.strength.max(1)),
                    sight: Some(t.sight),
                },
            );
            let _ = configure_techno(battle, id, t);
            if settlement.players().seat(side).is_ai() {
                let _ = battle.power_set_hunt(id, true);
            }
            let _ = bindings.bind_unit(battle, Some(rules), meta, id);
            battle.activate_survivor(id, rules.general.guard_ground_ticks);
        }
    }

    fn drain_ability_spawns(&mut self) {
        if self.battle.is_none() || !self.bindings.is_live() {
            return;
        }
        let mutations: Vec<_> = {
            let battle = self.battle.as_mut().unwrap();
            self.bindings
                .abilities_mut()
                .drain_mutations(battle)
                .to_vec()
        };
        let survivors: Vec<_> = {
            let battle = self.battle.as_mut().unwrap();
            if let Some(rules) = &self.rules {
                Self::bind_crew_arrivals(
                    battle,
                    rules,
                    &mut self.bindings,
                    &mut self.unit_meta,
                    &mut self.next_id,
                    &self.settlement,
                    self.mission.as_mut(),
                    &mut self.registered_owners,
                );
            }
            self.bindings
                .abilities_mut()
                .drain_survivors(battle)
                .to_vec()
        };
        let delayed: Vec<_> = {
            let battle = self.battle.as_mut().unwrap();
            self.bindings.abilities_mut().drain_delayed(battle).to_vec()
        };
        for job in mutations {
            self.spawn_mutation_job(job);
        }
        for plan in survivors {
            self.spawn_survivor_plan(plan);
        }
        for job in delayed {
            self.spawn_delayed_child(job);
        }
    }

    /// Spawn genetic-mutator replacement infantry after the MakeInfantry delay.
    fn spawn_mutation_job(&mut self, job: rera21_sim::battle::MutationJob) {
        let resolved = self.rules.as_ref().and_then(|rules| {
            let techno = self
                .bindings
                .abilities()
                .techno_for_type_key(rules, job.infantry_type)?;
            if techno.kind != 0 {
                return None;
            }
            Some((
                techno.id.clone(),
                techno.mobility,
                techno.strength.max(1),
                techno.sight,
            ))
        });
        let Some((type_id, mobility, hp, sight)) = resolved else {
            return;
        };
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if !advance_next_id(battle, &self.unit_meta, &mut self.next_id) {
            return;
        }
        let id = self.next_id;
        let unit = Unit {
            id,
            side: job.side,
            x: job.x,
            y: job.y,
            hp,
            kind: rera21_sim::battle::KIND_INFANTRY,
        };
        if !battle.spawn_mutant(unit, mobility, job.sub_cell, job.on_bridge) {
            return;
        }
        self.next_id += 1;
        self.unit_meta.insert(
            id,
            UnitMeta {
                type_id: Some(type_id.clone()),
                max_hp: Some(hp),
                sight: Some(sight),
            },
        );
        let hunt = self.settlement.players().seat(job.side).is_ai();
        self.finish_spawn_bind(id, &type_id, hunt);
    }

    /// Eject crew / survivors around a destroyed crewed unit.
    fn spawn_survivor_plan(&mut self, plan: rera21_sim::battle::SurvivorPlan) {
        let count = plan.crew_count.min(5);
        if count == 0 {
            return;
        }
        let sale = plan.survivor_type.is_none()
            && plan.from_building
            && self.sales.iter().any(|order| order.id == plan.source);
        let house = {
            let Some(rules) = self.rules.as_ref() else {
                return;
            };
            self.bindings.abilities().house_side_for(rules, plan.side)
        };
        let crew_key = self.bindings.abilities().crew_type_for_plan(&plan, house);
        let eng_key = self.bindings.abilities().engineer_type();
        for i in 0..count {
            let use_eng = plan.last_is_engineer && i + 1 == count;
            let key = if let Some(t) = plan.survivor_type {
                t
            } else if use_eng && eng_key > 0 {
                eng_key
            } else {
                crew_key
            };
            let resolved = self.rules.as_ref().and_then(|rules| {
                let techno = self.bindings.abilities().techno_for_type_key(rules, key)?;
                if techno.kind != 0 {
                    return None;
                }
                Some((
                    techno.id.clone(),
                    techno.mobility,
                    techno.strength.max(1),
                    techno.sight,
                ))
            });
            let Some((type_id, mobility, hp, sight)) = resolved else {
                continue;
            };
            let id = if sale {
                self.spawn_sale_crew(plan.source, plan.side, &type_id, mobility, hp, sight)
            } else {
                self.spawn_infantry_near(
                    plan.side, plan.x, plan.y, &type_id, mobility, hp, sight, false,
                )
            };
            if plan.veteran {
                if let (Some(id), Some(battle)) = (id, self.battle.as_mut()) {
                    let _ = self.bindings.abilities().promote(battle, id, 1);
                }
            }
        }
    }

    /// Delayed child birth (air regen / launch pause / generic).
    fn spawn_delayed_child(&mut self, job: rera21_sim::battle::DelayedSpawn) {
        let resolved = self.rules.as_ref().and_then(|rules| {
            let techno = self
                .bindings
                .abilities()
                .techno_for_type_key(rules, job.child_type)?;
            Some((
                techno.id.clone(),
                techno.mobility,
                techno.strength.max(1),
                techno.sight,
                techno.kind,
            ))
        });
        let Some((type_id, mobility, hp, sight, kind)) = resolved else {
            return;
        };
        let _ = (job.parent, job.kind, job.ammo);
        if kind == 0 {
            let _ = self
                .spawn_infantry_near(job.side, job.x, job.y, &type_id, mobility, hp, sight, false);
            return;
        }
        self.place_mobile(job.side, job.x, job.y, type_id, hp, sight, kind, mobility);
    }

    #[allow(clippy::too_many_arguments)]
    fn place_mobile(
        &mut self,
        side: u8,
        x: i32,
        y: i32,
        type_id: String,
        hp: i32,
        sight: u16,
        kind: u8,
        mobility: u8,
    ) -> bool {
        let id = {
            let Some(battle) = self.battle.as_mut() else {
                return false;
            };
            if !advance_next_id(battle, &self.unit_meta, &mut self.next_id) {
                return false;
            }
            let id = self.next_id;
            let unit = Unit {
                id,
                side,
                x,
                y,
                hp,
                kind,
            };
            if !battle.reinforce_as(unit, mobility) {
                return false;
            }
            self.unit_meta.insert(
                id,
                UnitMeta {
                    type_id: Some(type_id.clone()),
                    max_hp: Some(hp),
                    sight: Some(sight),
                },
            );
            self.next_id = self.next_id.saturating_add(1);
            id
        };
        self.finish_spawn_bind(id, &type_id, false);
        true
    }

    /// Place infantry near `(x, y)` walking a 3×3; returns spawned id.
    fn spawn_infantry_near(
        &mut self,
        side: u8,
        x: i32,
        y: i32,
        type_id: &str,
        mobility: u8,
        hp: i32,
        sight: u16,
        hunt: bool,
    ) -> Option<u32> {
        let id = {
            let battle = self.battle.as_mut()?;
            const CELL_3X3: [(i32, i32); 9] = [
                (0, 0),
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (1, -1),
                (-1, 1),
                (-1, -1),
            ];
            let mut placed = None;
            for &(dx, dy) in &CELL_3X3 {
                let px = x.saturating_add(dx);
                let py = y.saturating_add(dy);
                if px < 0 || py < 0 || px >= self.width || py >= self.height {
                    continue;
                }
                if !advance_next_id(battle, &self.unit_meta, &mut self.next_id) {
                    return None;
                }
                let id = self.next_id;
                let unit = Unit {
                    id,
                    side,
                    x: px,
                    y: py,
                    hp,
                    kind: 0,
                };
                if !battle.reinforce_as(unit, mobility) {
                    continue;
                }
                self.unit_meta.insert(
                    id,
                    UnitMeta {
                        type_id: Some(type_id.to_string()),
                        max_hp: Some(hp),
                        sight: Some(sight),
                    },
                );
                self.next_id = self.next_id.saturating_add(1);
                placed = Some(id);
                break;
            }
            placed
        }?;
        self.finish_spawn_bind(id, type_id, hunt);
        Some(id)
    }

    /// Configure techno + ability/sensor binds after a successful reinforce.
    fn finish_spawn_bind(&mut self, id: u32, type_id: &str, hunt: bool) {
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        if let Some(rules) = self.rules.as_ref() {
            if let Some(techno) = rules.get(type_id) {
                let _ = configure_techno(battle, id, techno);
            }
        }
        if hunt {
            let _ = battle.power_set_hunt(id, true);
        }
        let _ = self
            .bindings
            .bind_unit(battle, self.rules.as_ref(), &self.unit_meta, id);
    }

    /// After economy/power refresh: sync ownership (no charge), then one charge/flight tick.
    /// Uses `control_powered()` only — never clones the production catalog.
    ///
    /// Call site must stay after AI wound ingest (`tick_economy`) so support
    /// splash settles once without contaminating the same-tick shared hit table.
    fn drive_support(&mut self) {
        let powered = self.factory.control_powered();
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let Some(rules) = self.rules.as_ref() else {
            return;
        };
        let opponents = &self.opponents;
        self.support.sync_grid(battle, &self.unit_meta, |side| {
            if side == SIDE_PLAYER {
                powered
            } else {
                opponents
                    .iter()
                    .find(|o| o.side() == side)
                    .is_none_or(|o| o.grid_online())
            }
        });
        self.support
            .tick(battle, rules, &mut self.unit_meta, &mut self.next_id);
        for (side, id) in self.support.drain_captures() {
            if self.settlement.players().seat(side).is_ai() {
                battle.power_set_hunt(id, true);
            }
        }
        let mut grid_changed = false;
        for (side, frames) in self.support.drain_blackouts() {
            if side == SIDE_PLAYER {
                self.factory.apply_power_blackout(frames);
                self.factory.refresh(battle, rules, &self.unit_meta);
            } else if let Some(opp) = self.opponents.iter_mut().find(|o| o.side() == side) {
                opp.apply_power_blackout(frames);
            }
            grid_changed = true;
        }
        if grid_changed {
            let powered = self.factory.control_powered();
            self.support.sync_grid(battle, &self.unit_meta, |side| {
                if side == SIDE_PLAYER {
                    powered
                } else {
                    self.opponents
                        .iter()
                        .find(|o| o.side() == side)
                        .is_none_or(|o| o.grid_online())
                }
            });
        }
    }

    pub fn curtain_tint(&self, id: u32) -> Option<(bool, u16)> {
        self.battle.as_ref()?.curtain_tint(id)
    }

    pub fn configure_power_art(
        &mut self,
        clouds: &[(u32, u32)],
        bolts: usize,
        lift: u16,
        rise: (u32, u32),
        second: u32,
    ) {
        self.support
            .bind_power_art(clouds, bolts, lift, rise, second);
    }

    pub fn support_preview(&self, key: &str) -> Option<(f32, u32)> {
        self.support.support_preview(key)
    }

    /// Session-side gates for `{op:support}`; module checks readiness / placement.
    ///
    /// Order: key → session → ended → bounds → shroud → rules/activate (grant / cooldown).
    /// `input_locked` is rejected earlier in [`Self::dispatch`].
    pub fn can_target_shield(&self, x: i32, y: i32) -> bool {
        self.valid_support_cell([x, y])
    }

    fn valid_support_cell(&self, [x, y]: [i32; 2]) -> bool {
        (0..self.width).contains(&x)
            && (0..self.height).contains(&y)
            && self.vision.as_ref().is_none_or(|v| v.is_explored(x, y))
    }

    fn chrono_source(&self, key: &str, cell: [i32; 2]) -> Option<usize> {
        if key.is_empty()
            || key.len() > MAX_SUPPORT_KEY
            || self.battle.is_none()
            || self.rules.is_none()
            || self.campaign_ended()
            || self.mission.as_ref().is_some_and(Mission::input_locked)
            || !self.valid_support_cell(cell)
        {
            return None;
        }
        self.support.ready_sphere(key)
    }

    /// Source placement is local UI state and survives no cancellation or save.
    pub fn can_place_chrono_source(&self, key: &str, cell: [i32; 2]) -> bool {
        self.chrono_source(key, cell).is_some()
    }

    pub fn chrono_preview(&self, key: &str, destination: bool) -> Option<(f32, u32)> {
        self.support.chrono_preview(key, destination)
    }

    pub fn in_chrono_transition(&self, id: u32) -> bool {
        self.battle
            .as_ref()
            .is_some_and(|b| b.in_chrono_transition(id))
    }

    fn activate_support(&mut self, key: &str, x: i32, y: i32) -> BattleResponse {
        if key.is_empty() || key.len() > MAX_SUPPORT_KEY {
            return BattleResponse::error("invalid_support");
        }
        if self.battle.is_none() {
            return BattleResponse::error("no_session");
        }
        if self.campaign_ended() {
            return BattleResponse::error("invalid_support");
        }
        // Reconnaissance can target unexplored terrain. Never inspect the
        // contents of the destination when deciding whether to accept it.
        let valid = if self.support.reconnaissance(key) {
            self.battle
                .as_ref()
                .is_some_and(|b| b.power_in_bounds(x, y) && b.cell_playable(x, y))
        } else {
            self.valid_support_cell([x, y])
        };
        if !valid {
            return BattleResponse::error("invalid_support");
        }
        let Some(battle) = self.battle.as_mut() else {
            return BattleResponse::error("no_session");
        };
        let Some(rules) = self.rules.as_ref() else {
            return BattleResponse::error("invalid_support");
        };
        let ok = self.support.activate(
            key,
            x,
            y,
            battle,
            rules,
            &mut self.unit_meta,
            &mut self.next_id,
        );
        if !ok {
            return BattleResponse::error("invalid_support");
        }
        self.refresh_session_vision();
        self.snapshot_shots(Vec::new(), Vec::new())
    }

    /// Projected map for the native shroud. Rules, radar and target selection
    /// retain the original ground coordinates and visibility revision.
    pub fn projected_shroud(&self) -> Option<(u32, &[u8])> {
        let layer = &self.screen_sight.as_ref()?.plane;
        Some((layer.revision(), layer.explored_bytes()))
    }

    fn paint_local_vision(&mut self) {
        let mut order = self.sync_satellite();
        let Some(battle) = self.battle.as_ref() else {
            return;
        };
        collect_sight_sources(
            battle,
            &self.unit_meta,
            self.observer_rings,
            &mut self.sight_scratch,
            self.screen_sight.as_mut(),
            order.as_mut(),
        );
        // Leaving a transport activates the passenger in midair. Its initial
        // look uses the release height. Falling in place does not sweep a
        // column of cells; landing resumes ordinary unit observation.
        for (drop, visit) in self.support.released_at(battle.tick_count()) {
            if !battle
                .mission_sight_from(drop.house)
                .unwrap_or_else(|| sight_contributor(battle, drop.side))
            {
                continue;
            }
            let Some(unit) = self.rules.as_ref().and_then(|r| r.get(&drop.type_id)) else {
                continue;
            };
            if unit.sight == 0 {
                continue;
            }
            let floor = observer_floor(battle, drop.x, drop.y);
            let z = floor.saturating_add(i32::try_from(drop.height).unwrap_or(i32::MAX));
            let radius = self
                .observer_rings
                .ring(self.observer_rings.elevated(unit.sight, z));
            let offset = ScreenSight::height_shift(z) - ScreenSight::height_shift(floor);
            if let Some(visits) = order.as_mut() {
                visits.push((visit, self.sight_scratch.len()));
            }
            self.sight_scratch.push(SightSource::observer(
                drop.x - offset,
                drop.y - offset,
                radius,
            ));
            if let Some(layer) = self.screen_sight.as_mut() {
                layer
                    .sources
                    .push((SightSource::observer(drop.x, drop.y, radius), z));
            }
        }
        if let Some(world) = self.vision.as_mut() {
            if let (Some(order), Some(screen)) = (order, self.screen_sight.as_mut()) {
                self.satellite
                    .rebuild(battle, world, screen, &self.sight_scratch, order);
            } else {
                world.refresh_from(&self.sight_scratch);
                if let Some(layer) = self.screen_sight.as_mut() {
                    layer.refresh(battle);
                }
            }
        }
    }

    fn refresh_session_vision(&mut self) {
        self.paint_local_vision();
        self.refresh_home_center(false);
        // Multi-faction bank: share ordinary sources, not the private satellite feed.
        if let Some(bank) = self.bindings.vision_bank_mut() {
            bank.refresh_side(0, &self.sight_scratch);
        }
        if let (Some(battle), Some(world)) = (&self.battle, &mut self.vision) {
            ScreenSight::fire(
                battle,
                world,
                self.screen_sight.as_mut(),
                self.bindings.vision_bank_mut(),
            );
        }
    }

    fn snapshot_shots(&self, shots: Vec<ShotDto>, impacts: Vec<ShotDto>) -> BattleResponse {
        let battle = self.battle.as_ref().expect("session present");
        let vision = self.vision.as_ref();
        let (shots, impacts) = shroud_projectiles(shots, impacts, battle, vision);
        self.snapshot_visible(shots, impacts)
    }

    /// Build a state response from FX that were already shroud-filtered (or empty).
    fn snapshot_visible(&self, shots: Vec<ShotDto>, impacts: Vec<ShotDto>) -> BattleResponse {
        let battle = self.battle.as_ref().expect("session present");
        let (catalog, current, power) = self.factory.view();
        let queues = self.factory.queues();
        let queues = if queues.is_empty() {
            None
        } else {
            Some(queues.into_boxed_slice())
        };
        let vision = self.vision.as_ref();
        let mut deployed = Vec::new();
        let units = battle
            .units()
            .iter()
            .enumerate()
            .filter(|&(index, unit)| {
                // Released passengers already have an identity and a projected hit target.
                !battle.rocket_aircraft_at(index) && unit_visible_at(unit, index, vision, battle)
            })
            .map(|(index, unit)| {
                if unit.hp > 0 && battle.is_deployed(unit.id) {
                    deployed.push(unit.id);
                }
                // Fog-filtered roster only: never expose flashUntil for shrouded units.
                // Expire by scene tick so clients never see a stale overlay.
                let flash_until = self
                    .mission
                    .as_ref()
                    .map(|mission| mission.flash_until(unit.id))
                    .filter(|&until| until > battle.tick_count())
                    .unwrap_or(0);
                let uniform = if unit.kind == rera21_sim::battle::KIND_INFANTRY {
                    battle
                        .disclosed_infantry_type(SIDE_PLAYER, index)
                        .and_then(|key| self.rules.as_ref()?.get_by_index(key.checked_sub(1)?))
                } else {
                    None
                };
                let mut dto = unit_dto(
                    unit,
                    if uniform.is_none() {
                        self.unit_meta.get(&unit.id)
                    } else {
                        None
                    },
                    battle.sortie_home(unit.id).is_some(),
                    battle.stride_ticks(unit.id),
                    battle.stride_age(unit.id),
                    battle.air_height(unit.id),
                    flash_until,
                );
                dto.shared_control = self.mission.is_some()
                    && unit.side != SIDE_PLAYER
                    && battle.player_controls_at(index);
                if let Some(apparent) = uniform {
                    let hp = self
                        .unit_meta
                        .get(&unit.id)
                        .and_then(|meta| meta.max_hp)
                        .unwrap_or(apparent.strength)
                        .max(1);
                    dto.hp = ((i64::from(unit.hp) * i64::from(apparent.strength)) / i64::from(hp))
                        .clamp(i64::from(unit.hp > 0), i64::from(apparent.strength.max(1)))
                        as i32;
                    dto.max_hp = Some(apparent.strength);
                    dto.type_id = Some(apparent.id.clone());
                    dto.sight = Some(apparent.sight);
                }
                dto
            })
            .collect();
        let impacts = if impacts.is_empty() {
            None
        } else {
            Some(Box::new(impacts))
        };
        let mission = self
            .mission
            .as_ref()
            .map(|mission| Box::new(mission.status()));
        // Populate the native overlay only on the visible snapshot copy.
        let mut descents = self.support.descents(battle, vision);
        if let Some(drops) = descents.as_deref_mut() {
            for drop in drops {
                drop.bind_visuals(battle);
            }
        }
        BattleResponse::State {
            tick: battle.tick_count(),
            winner: battle.winner(),
            units: Box::new(units),
            credits: battle.credits(),
            queue: Box::new(battle.queue().to_vec()),
            remaining: battle.remaining(),
            stock: self.stock,
            shots: Box::new(shots),
            impacts,
            catalog: Box::new(catalog),
            current: current.map(Box::new),
            queues,
            power,
            depleted: Box::new(self.harvest.depleted()),
            vision: vision.map(|v| Box::new(v.dto())),
            mission,
            cargo: cargo_snapshot(battle, &self.unit_meta, self.rules.as_ref(), vision),
            controls: controls_snapshot(battle, vision),
            deployed: (!deployed.is_empty()).then(|| deployed.into_boxed_slice()),
            support: self.support.view(),
            descents,
        }
    }
}

/// Deferred ExternalActions payloads applied after the action queue drains.
#[derive(Default)]
struct ExternPending {
    places: Vec<(i32, i32, u32)>,
    sells: Vec<u32>,
    repairs: Vec<(u32, bool)>,
    supports: Vec<(u32, i32, i32)>,
    production: Vec<(u8, QueueUpdate, u32, u32)>,
    resign: bool,
    drops: Vec<u8>,
    pings: Vec<(i32, i32)>,
    test_full_map: Option<bool>,
    debug: Vec<u32>,
    race: Vec<u32>,
}

/// Bridges action-queue externals without borrowing the whole session.
struct ExternBridge<'a> {
    pending: &'a mut ExternPending,
    feedback: &'a mut feedback::SessionFeedback,
    tick: u32,
}

impl actions::ExternalActions for ExternBridge<'_> {
    fn place_building(&mut self, x: i32, y: i32, type_key: u32) -> bool {
        self.pending.places.push((x, y, type_key));
        true
    }

    fn sell_object(&mut self, id: u32) -> bool {
        self.pending.sells.push(id);
        true
    }

    fn toggle_repair(&mut self, id: u32, enable: bool) -> bool {
        self.pending.repairs.push((id, enable));
        true
    }

    fn activate_support(&mut self, key: u32, x: i32, y: i32) -> bool {
        self.pending.supports.push((key, x, y));
        true
    }

    fn update_production(
        &mut self,
        queue_type: u8,
        update: QueueUpdate,
        item_key: u32,
        quantity: u32,
    ) -> bool {
        self.pending
            .production
            .push((queue_type, update, item_key, quantity));
        true
    }

    fn resign(&mut self) -> bool {
        self.pending.resign = true;
        true
    }

    fn drop_player(&mut self, side: u8) -> bool {
        self.pending.drops.push(side);
        true
    }

    fn ping(&mut self, x: i32, y: i32) {
        self.pending.pings.push((x, y));
        self.feedback.record_ping(self.tick, x, y);
    }

    fn set_test_full_map(&mut self, enable: bool) {
        self.pending.test_full_map = Some(enable);
    }

    fn debug_command(&mut self, code: u32) {
        self.pending.debug.push(code);
    }

    fn race_input(&mut self, code: u32) {
        self.pending.race.push(code);
    }
}

/// Living units present in `unit_meta`, yielding each `type_id` without clones.
fn live_type_ids<'a>(
    units: &'a [Unit],
    unit_meta: &'a HashMap<u32, UnitMeta>,
) -> impl Iterator<Item = &'a str> + 'a {
    units
        .iter()
        .filter(|unit| unit.hp > 0)
        .filter_map(|unit| unit_meta.get(&unit.id)?.type_id.as_deref())
}

/// Resolve a unit's Techno via its session type id. No type / missing rules → None.
fn techno_for<'a>(
    unit_meta: &HashMap<u32, UnitMeta>,
    rules: &'a Rules,
    id: u32,
) -> Option<&'a Techno> {
    let tid = unit_meta.get(&id)?.type_id.as_deref()?;
    rules.get(tid)
}

/// Group limbo passengers by carrier id (sorted). Empty → omit from JSON.
/// Hidden carriers (and their loads) are dropped so enemy transport stays secret.
fn cargo_snapshot(
    battle: &Battle,
    unit_meta: &HashMap<u32, UnitMeta>,
    rules: Option<&Rules>,
    vision: Option<&VisionState>,
) -> Option<Box<[CargoDto]>> {
    if battle.carried_count() == 0 {
        return None;
    }
    let units = battle.units();
    let mut by_carrier: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (carrier, unit) in battle.passengers() {
        by_carrier.entry(carrier).or_default().push(unit.id);
    }
    let cargo: Box<[CargoDto]> = by_carrier
        .into_iter()
        .filter_map(|(carrier, passengers)| {
            let carrier_unit = unit_by_sorted_id(units, carrier)?;
            // An occupied shelter advertises a garrison to every observer.
            // Transports, absorbers and other private stores do not.
            if carrier_unit.hp <= 0
                || (!battle.allied(SIDE_PLAYER, carrier_unit.side)
                    && !(carrier_unit.kind == KIND_BASE && battle.is_shelter(carrier)))
                || !unit_visible(carrier_unit, vision, battle)
            {
                return None;
            }
            let used = passengers.iter().fold(0u16, |acc, &id| {
                let size = rules
                    .and_then(|rules| techno_for(unit_meta, rules, id))
                    .map(|techno| techno.size)
                    .unwrap_or(1);
                acc.saturating_add(u16::from(size))
            });
            Some(CargoDto {
                carrier,
                passengers,
                used,
            })
        })
        .collect();
    if cargo.is_empty() { None } else { Some(cargo) }
}

/// Living, visible mind-control links ordered by controller then target. Empty → omit.
fn controls_snapshot(battle: &Battle, vision: Option<&VisionState>) -> Option<Box<[ControlDto]>> {
    let units = battle.units();
    let mut links: Vec<ControlDto> = battle
        .control_links()
        .filter_map(|(controller, target)| {
            let c = unit_by_sorted_id(units, controller).filter(|unit| unit.hp > 0)?;
            let t = unit_by_sorted_id(units, target).filter(|unit| unit.hp > 0)?;
            if unit_visible(c, vision, battle) && unit_visible(t, vision, battle) {
                Some(ControlDto { controller, target })
            } else {
                None
            }
        })
        .collect();
    if links.is_empty() {
        return None;
    }
    links.sort_unstable_by_key(|link| (link.controller, link.target));
    Some(links.into_boxed_slice())
}

use vision::ScreenSight;

fn observer_floor(battle: &Battle, x: i32, y: i32) -> i32 {
    battle
        .terrain_grid()
        .and_then(|g| g.get(x, y))
        .map_or(0, |tile| tile.surface_z(false, 0, 0))
}

fn ground_sight_shift(battle: &Battle, x: i32, y: i32) -> i32 {
    battle
        .terrain_grid()
        .and_then(|grid| grid.get(x, y))
        .map_or(0, |c| i32::from(c.z) / 2)
}

fn apply_scan(
    battle: &Battle,
    scan: support::Scan,
    rings: vision::ObserverRings,
    world: &mut VisionState,
    screen: Option<&mut ScreenSight>,
    bank: Option<&mut vision::VisionBank>,
) {
    // A camera photographs the terrain under the projected aircraft. As for
    // an airborne passenger, world cells already include the floor projection.
    let support::Scan {
        x,
        y,
        radius,
        height,
        side,
    } = scan;
    let floor = observer_floor(battle, x, y);
    let projected = ScreenSight::height_shift(floor.saturating_add(height));
    let offset = projected - ScreenSight::height_shift(floor);
    // Both camera and remote viewing use the observer's discrete sight table.
    // Trigger waypoints have a separate height conversion before projection.
    let radius = rings.ring(radius.clamp(0, i32::from(u16::MAX)) as u16);
    let observe = |plane: &mut VisionState, shift: i32| {
        plane.reveal_building(x - shift, y - shift, 1, 1, radius);
    };
    let local = sight_contributor(battle, side);
    if let Some(bank) = bank {
        if let Some(layer) = bank.get_mut(side) {
            observe(layer, offset);
        }
        if local
            && side != SIDE_PLAYER
            && let Some(layer) = bank.get_mut(SIDE_PLAYER)
        {
            observe(layer, offset);
        }
    }
    if local {
        observe(world, offset);
        if let Some(layer) = screen {
            observe(&mut layer.plane, projected);
        }
    }
}

fn apply_sight_effects(
    vision: &mut VisionState,
    mut screen: Option<&mut ScreenSight>,
    battle: &Battle,
    effects: impl IntoIterator<Item = SightEffect>,
) {
    for effect in effects {
        if let Some(layer) = screen.as_deref_mut() {
            match effect {
                SightEffect::Waypoint { x, y, radius } => {
                    layer.reveal_waypoint(battle, x, y, radius)
                }
                _ => {
                    let mut projected = effect.clone();
                    if let SightEffect::Reveal { x, y, .. } | SightEffect::Hide { x, y, .. } =
                        &mut projected
                    {
                        let dz = ground_sight_shift(battle, *x, *y);
                        *x -= dz;
                        *y -= dz;
                    }
                    layer.plane.apply_effect(projected);
                }
            }
        }
        vision.apply_effect(effect);
    }
}

fn collect_sight_sources(
    battle: &Battle,
    unit_meta: &HashMap<u32, UnitMeta>,
    rings: vision::ObserverRings,
    out: &mut Vec<SightSource>,
    mut screen: Option<&mut ScreenSight>,
    mut order: Option<&mut Vec<(u64, usize)>>,
) {
    out.clear();
    if let Some(layer) = screen.as_deref_mut() {
        layer.sources.clear();
    }
    for (ui, unit) in battle.units().iter().enumerate() {
        if unit.hp <= 0
            || unit.in_parasite_limbo()
            || !unit_grants_sight(battle, ui, unit.side)
            || battle.parachuting_at(ui)
        {
            continue;
        }
        let meta = unit_meta.get(&unit.id);
        let sight = meta
            .and_then(|m| m.sight)
            .or_else(|| battle.rocket_sight_at(ui));
        if sight == Some(0) {
            continue;
        }
        let Some([x, y, height]) = battle.sight_origin(ui) else {
            continue;
        };
        let radius = rings.radius(battle, unit.id, sight, height);
        if radius == 0 {
            continue;
        }
        let source = SightSource::observer(unit.x, unit.y, radius);
        if let Some(visits) = order.as_deref_mut() {
            visits.push((battle.sight_visit_order(ui), out.len()));
        }
        out.push(source);
        if let Some(layer) = screen.as_deref_mut() {
            layer.sources.push((SightSource { x, y, ..source }, height));
        }
    }
}

fn pair_key(a: u8, b: u8) -> (u8, u8) {
    if a <= b { (a, b) } else { (b, a) }
}

#[inline]
fn unit_grants_sight(battle: &Battle, index: usize, side: u8) -> bool {
    battle
        .mission_sight_at(index)
        .unwrap_or_else(|| sight_contributor(battle, side))
}

/// Live sight for player / passive ally, or configured skirmish allies of side 0.
fn sight_contributor(battle: &Battle, side: u8) -> bool {
    if battle.skirmish_configured() {
        battle.allied(0, side)
    } else {
        shares_live_sight(side)
    }
}

fn unit_visible(unit: &Unit, vision: Option<&VisionState>, battle: &Battle) -> bool {
    let Ok(index) = battle.units().binary_search_by_key(&unit.id, |u| u.id) else {
        return false;
    };
    unit_visible_at(unit, index, vision, battle)
}

fn unit_visible_at(
    unit: &Unit,
    index: usize,
    vision: Option<&VisionState>,
    battle: &Battle,
) -> bool {
    if unit.in_parasite_limbo() {
        return false;
    }
    vision::visible_at(
        battle,
        index,
        SIDE_PLAYER,
        vision,
        unit_grants_sight(battle, index, unit.side),
    )
}

/// Reserved id for shroud-scrubbed endpoints (never a live unit).
const SHROUD_CLEARED_ID: u32 = 0;

/// Apply shroud rules to fire trails and impact FX. No vision → passthrough.
/// Unit ids must already be sorted (battle API invariant).
fn shroud_projectiles(
    shots: Vec<ShotDto>,
    impacts: Vec<ShotDto>,
    battle: &Battle,
    vision: Option<&VisionState>,
) -> (Vec<ShotDto>, Vec<ShotDto>) {
    let Some(vision) = vision else {
        return (shots, impacts);
    };
    if shots.is_empty() && impacts.is_empty() {
        return (shots, impacts);
    }
    let shots = shots
        .into_iter()
        .filter_map(|shot| shroud_shot(shot, battle, vision))
        .collect();
    let impacts = impacts
        .into_iter()
        .filter_map(|shot| shroud_impact(shot, battle, vision))
        .collect();
    (shots, impacts)
}

pub(in crate::battle) fn unit_by_sorted_id(units: &[Unit], id: u32) -> Option<&Unit> {
    units
        .binary_search_by_key(&id, |unit| unit.id)
        .ok()
        .map(|idx| &units[idx])
}

/// Fog unit ids are not visible; missing/dead ids keep their wire value.
fn shroud_id_visible(id: u32, battle: &Battle, vision: &VisionState) -> bool {
    if id == SHROUD_CLEARED_ID {
        return true;
    }
    let source = unit_by_sorted_id(battle.units(), id)
        .or_else(|| unit_by_sorted_id(battle.units(), battle.open_transporter(id)?));
    match source {
        Some(unit) => unit_visible(unit, Some(vision), battle),
        None => true,
    }
}

/// For a launched unit, the caller checks the visible round or origin cell.
/// Its absent ground position must neither hide the round nor expose the body.
fn shroud_source_visible(id: u32, battle: &Battle, vision: &VisionState) -> bool {
    let Ok(i) = battle.units().binary_search_by_key(&id, |u| u.id) else {
        return shroud_id_visible(id, battle, vision);
    };
    let unit = &battle.units()[i];
    if unit.in_parasite_limbo() {
        battle.body_visible_at(SIDE_PLAYER, i)
    } else {
        unit_visible_at(unit, i, Some(vision), battle)
    }
}

/// Fire trails: both endpoints must be explored; scrub fog unit ids.
fn shroud_shot(mut shot: ShotDto, battle: &Battle, vision: &VisionState) -> Option<ShotDto> {
    if !vision.is_explored(shot.x, shot.y) || !vision.is_explored(shot.tx, shot.ty) {
        return None;
    }
    if !shroud_source_visible(shot.from, battle, vision) {
        shot.from = SHROUD_CLEARED_ID;
        shot.elite = false;
        shot.rotary_pair = None;
        shot.gunner_mode = None;
        shot.arc = None;
        shot.projectile_position = None;
        if let Some(laser) = shot.laser.as_mut() {
            laser.house = None;
        }
        shot.slot = 0;
        shot.yaw32 = 0;
        shot.hull_yaw32 = 0;
        shot.source_lift = 0;
        shot.source_air_height = 0;
    }
    if !shroud_id_visible(shot.to, battle, vision) {
        shot.to = SHROUD_CLEARED_ID;
        shot.arc = None;
        shot.target_lift = 0;
        shot.target_air_height = 0;
    }
    Some(shot)
}

/// Impacts: explored landing may show; scrub invisible source / fog target ids.
fn shroud_impact(mut shot: ShotDto, battle: &Battle, vision: &VisionState) -> Option<ShotDto> {
    if !vision.is_explored(shot.tx, shot.ty) {
        return None;
    }
    let source_visible =
        vision.is_explored(shot.x, shot.y) && shroud_source_visible(shot.from, battle, vision);
    if !source_visible {
        shot.from = SHROUD_CLEARED_ID;
        shot.elite = false;
        shot.rotary_pair = None;
        shot.gunner_mode = None;
        shot.arc = None;
        if let Some(laser) = shot.laser.as_mut() {
            laser.house = None;
        }
        shot.slot = 0;
        shot.yaw32 = 0;
        shot.hull_yaw32 = 0;
        shot.source_lift = 0;
        shot.source_air_height = 0;
        shot.x = shot.tx;
        shot.y = shot.ty;
    }
    if !shroud_id_visible(shot.to, battle, vision) {
        shot.to = SHROUD_CLEARED_ID;
        shot.projectile_position = None;
        shot.arc = None;
        shot.target_lift = 0;
        shot.target_air_height = 0;
    }
    Some(shot)
}

fn deck_lift(battle: &Battle, id: u32, x: i32, y: i32) -> u8 {
    let Some(cell) = battle.terrain_grid().and_then(|grid| grid.get(x, y)) else {
        return 0;
    };
    if cell.has_bridge()
        && (battle.unit_on_bridge(id)
            || battle
                .open_transporter(id)
                .is_some_and(|carrier| battle.unit_on_bridge(carrier)))
    {
        cell.bridge_elev
    } else {
        0
    }
}

/// Event volume follows the simulated volley. Preserve order and allow neither
/// ordinary fire nor hidden shots to displace a later visible effect.
fn append_visible_fx(
    out: &mut Vec<ShotDto>,
    events: &[Shot],
    battle: &Battle,
    vision: Option<&VisionState>,
    rules: Option<&Rules>,
    filter: impl Fn(ShotDto, &Battle, &VisionState) -> Option<ShotDto>,
    mut accepted: impl FnMut(&Shot, &ShotDto),
) {
    out.extend(events.iter().filter_map(|event| {
        let redirected = match event.effect.contact {
            rera21_sim::battle::ShotContact::Redirected {
                intended_x,
                intended_y,
            } => {
                if vision.is_some_and(|v| !v.is_explored(intended_x, intended_y)) {
                    return None;
                }
                true
            }
            _ => false,
        };
        let mut dto = shot_dto(event, rules);
        dto.source_lift = deck_lift(battle, dto.from, dto.x, dto.y);
        if !redirected {
            dto.target_lift = deck_lift(battle, dto.to, dto.tx, dto.ty);
        }
        let visible = match vision {
            Some(vision) => filter(dto, battle, vision)?,
            None => dto,
        };
        accepted(event, &visible);
        Some(visible)
    }));
}

fn shot_dto(shot: &Shot, rules: Option<&Rules>) -> ShotDto {
    let (anim, impact_light) = rules.map_or((shot.anim, None), |r| r.weapons.shot_art(shot));
    ShotDto {
        arc: shot.effect.arc,
        projectile_position: shot.effect.projectile_position,
        from: shot.from,
        to: shot.to,
        x: shot.x,
        y: shot.y,
        tx: shot.tx,
        ty: shot.ty,
        tick: shot.tick,
        flight: shot.flight,
        style: shot.style,
        anim: anim_name(&anim),
        impact_light,
        animation_id: shot.effect.animation_id,
        rotary_pair: shot.effect.rotary_pair,
        gunner_mode: shot.effect.gunner_mode,
        elite: shot.effect.elite,
        laser: shot.effect.laser.map(|s| LaserDto {
            duration: s.duration,
            house: s.house,
            width: s.width,
            support_height: s.support_height,
            reflected: s.reflected,
        }),
        beam: shot.beam,
        slot: shot.slot,
        yaw32: shot.yaw32,
        hull_yaw32: shot.hull_yaw32,
        source_lift: 0,
        source_air_height: shot.effect.source_air_height,
        target_air_height: shot.effect.target_air_height,
        target_lift: 0,
    }
}

/// NUL-padded SHP stem → safe ASCII base name (no extension / path bytes).
fn anim_name(anim: &[u8; 16]) -> String {
    let end = anim.iter().position(|&b| b == 0).unwrap_or(anim.len());
    anim[..end]
        .iter()
        .copied()
        .filter(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        .map(char::from)
        .collect()
}

fn unit_dto(
    unit: &Unit,
    meta: Option<&UnitMeta>,
    sortie: bool,
    stride: u16,
    stride_age: u16,
    air_height: u32,
    flash_until: u32,
) -> UnitDto {
    let meta = meta.cloned().unwrap_or_default();
    UnitDto {
        id: unit.id,
        side: unit.side,
        kind: unit.kind,
        x: unit.x,
        y: unit.y,
        hp: unit.hp,
        type_id: meta.type_id,
        max_hp: meta.max_hp,
        sight: meta.sight,
        sortie,
        stride,
        stride_age,
        air_height,
        flash_until,
        shared_control: false,
    }
}

/// After spawn: feed living `(id, kind, typeId)` into mission flash resolution.
fn bind_session_flashes(
    mission: &mut Mission,
    battle: &Battle,
    unit_meta: &HashMap<u32, UnitMeta>,
) {
    let tick = battle.tick_count();
    mission.bind_flashes(
        tick,
        battle
            .units()
            .iter()
            .filter(|unit| unit.hp > 0)
            .map(|unit| {
                let type_id = unit_meta
                    .get(&unit.id)
                    .and_then(|meta| meta.type_id.as_deref())
                    .unwrap_or("");
                (unit.id, unit.kind, type_id)
            }),
    );
}

fn valid_ids_len(ids: &[u32]) -> bool {
    !ids.is_empty()
}

fn player_owned(battle: &Battle, ids: &[u32]) -> bool {
    for &id in ids {
        match unit_by_sorted_id(battle.units(), id) {
            Some(unit)
                if unit.hp > 0
                    && battle.player_controls(id)
                    && battle.sortie_home(id).is_none() => {}
            _ => return false,
        }
    }
    true
}

/// Filter focus pulses to living, locally controlled units on the field (binary id lookup).
/// All-valid slices are borrowed; unknown / non-player ids force a filtered copy.
fn ally_selected_on_field<'a>(battle: &Battle, selected: &'a [u32]) -> Cow<'a, [u32]> {
    let units = battle.units();
    let slice = selected;
    let all_valid = slice.iter().all(|&id| {
        matches!(
            unit_by_sorted_id(units, id),
            Some(unit) if unit.hp > 0 && battle.player_controls(id) && battle.sortie_home(id).is_none()
        )
    });
    if all_valid {
        return Cow::Borrowed(slice);
    }
    let mut out = Vec::new();
    for &id in slice {
        match unit_by_sorted_id(units, id) {
            Some(unit)
                if unit.hp > 0
                    && battle.player_controls(id)
                    && battle.sortie_home(id).is_none() =>
            {
                out.push(id)
            }
            _ => {}
        }
    }
    Cow::Owned(out)
}

/// Structural seat checks before `prepare_battle`. Empty seats → legacy mode.
fn validate_skirmish_seats(req: &StartRequest) -> Result<(), &'static str> {
    if req.skirmish_seats.is_empty() {
        return Ok(());
    }
    if req.campaign {
        return Err("invalid_request");
    }
    // At most one seat per allowed side (0, 1, 4..=162) → 161.
    if req.skirmish_seats.len() > 161 {
        return Err("invalid_request");
    }
    let mut seen = HashSet::with_capacity(req.skirmish_seats.len());
    let mut has_player = false;
    let mut has_enemy = false;
    for seat in &req.skirmish_seats {
        if !skirmish_side_allowed(seat.side) || seat.team > 4 {
            return Err("invalid_request");
        }
        if seat.side == 0 {
            if seat.cpu != 0 {
                return Err("invalid_request");
            }
            has_player = true;
        } else {
            if !(1..=3).contains(&seat.cpu) {
                return Err("invalid_request");
            }
            has_enemy = true;
        }
        if !seen.insert(seat.side) {
            return Err("invalid_request");
        }
    }
    if !has_player || !has_enemy {
        return Err("invalid_request");
    }
    // All seats on the same non-zero team → no hostiles; reject.
    let team0 = req.skirmish_seats[0].team;
    if team0 != 0 && req.skirmish_seats.iter().all(|seat| seat.team == team0) {
        return Err("invalid_request");
    }
    Ok(())
}

fn skirmish_side_allowed(side: u8) -> bool {
    side == 0 || side == 1 || (4..=SKIRMISH_SIDE_MAX).contains(&side)
}

/// After prepare: each seat must field a living unit; then register diplomacy.
fn apply_skirmish_teams(battle: &mut Battle, seats: &[SkirmishSeat]) -> Result<(), &'static str> {
    if seats.is_empty() {
        return Ok(());
    }
    for seat in seats {
        let present = battle
            .units()
            .iter()
            .any(|unit| unit.hp > 0 && unit.side == seat.side);
        if !present {
            return Err("invalid_request");
        }
    }
    if !battle.set_skirmish_seats(seats.iter().map(|s| (s.side, s.team, s.cpu != 0))) {
        return Err("invalid_request");
    }
    Ok(())
}

fn prepare_battle(
    req: &StartRequest,
    rules: Option<&Rules>,
    unit_meta: &mut HashMap<u32, UnitMeta>,
    footprints: &mut HashMap<u32, (i32, i32)>,
    share_spots: bool,
) -> Result<Battle, &'static str> {
    let width = req.width;
    let height = req.height;
    if !(MIN_SIZE..=MAX_MAP_AXIS).contains(&width) || !(MIN_SIZE..=MAX_MAP_AXIS).contains(&height) {
        return Err("invalid_size");
    }
    if req.units.is_empty() {
        return Err("invalid_units");
    }

    let cells = (width as usize)
        .checked_mul(height as usize)
        .ok_or("invalid_size")?;
    let blocked = resolve_blocked(cells, &req.blocked, &req.blocked_bits)?;
    let water = resolve_optional_bits(cells, &req.water_bits)?;
    let voids = resolve_optional_bits(cells, &req.void_bits)?;
    // Surfaces bound when either optional mask is present (matches Battle::set_surfaces).
    let has_surfaces = water.is_some() || voids.is_some();

    let max_side = if req.campaign { 2 } else { 1 };
    let seat_sides: Option<HashSet<u8>> = if req.skirmish_seats.is_empty() {
        None
    } else {
        Some(req.skirmish_seats.iter().map(|seat| seat.side).collect())
    };
    let mut has_player = false;
    let mut has_enemy = false;
    let mut seen_ids = HashSet::with_capacity(req.units.len());
    let mut occupied = HashSet::with_capacity(req.units.len());
    let mut infantry_spots = HashMap::<(i32, i32), (u8, usize)>::new();
    // MOBILITY_FLY mobiles only; ground (land/water/amphibious/buildings) stay in occupied.
    let mut air_occupied = HashSet::with_capacity(req.units.len());
    let mut deck_occupied = HashSet::with_capacity(req.bridge_units.len());
    let on_deck: HashSet<_> = req.bridge_units.iter().copied().collect();
    // Pre-resolve type so side-3 shelters can claim their full rectangle.
    let mut pending: Vec<(UnitDto, Option<String>)> = Vec::with_capacity(req.units.len());
    for unit in &req.units {
        let zero_structure =
            unit.kind == KIND_BASE && unit.hp == 0 && req.map_health.get(&unit.id) == Some(&0);
        if unit.kind > 2 || (unit.hp <= 0 && !zero_structure) {
            return Err("invalid_units");
        }
        if !seen_ids.insert(unit.id) {
            return Err("invalid_units");
        }
        if unit.side == 0 {
            has_player = true;
        } else if seat_sides
            .as_ref()
            .is_some_and(|seats| seats.contains(&unit.side))
            || unit.side == 1
        {
            // Registered skirmish seats or legacy side-1 enemy.
            has_enemy = true;
        }
        let type_id = req
            .types
            .get(&unit.id.to_string())
            .cloned()
            .or_else(|| unit.type_id.clone())
            .filter(|id| !id.is_empty());
        let foundation = parse_foundation_override(&req.foundations, unit.id)?;
        if unit.kind == KIND_BASE
            && foundation.is_some_and(|(w, h)| unit.x > width - w || unit.y > height - h)
        {
            return Err("invalid_layout");
        }
        if unit.side == SIDE_NEUTRAL && unit.kind == 2 {
            // Neutral buildings must expose a map interaction in their rules.
            // A bridge repair hut admits an engineer even at full health.
            let Some(rules) = rules else {
                return Err("invalid_units");
            };
            let Some(tid) = type_id.as_deref() else {
                return Err("invalid_units");
            };
            let Some(techno) = rules.get(tid) else {
                return Err("invalid_units");
            };
            if techno.kind != 2 {
                return Err("invalid_units");
            }
            let shelter = techno.quarters.capacity > 0;
            let capturable_site = techno.special.capturable && techno.quarters.capacity == 0;
            if !shelter
                && !capturable_site
                && !techno.quarters.bridge_repair_hut
                && !req
                    .rules
                    .as_ref()
                    .is_some_and(|sections| crate::rules::civilian_structure(sections, tid))
            {
                return Err("invalid_units");
            }
            let (w, h) = resolve_start_foundation(foundation, Some(techno), tid, unit.kind);
            claim_footprint(
                (unit.x, unit.y),
                (w, h),
                (width, height),
                cells,
                &blocked,
                &mut occupied,
            )?;
            footprints.insert(unit.id, (w, h));
            pending.push((unit.clone(), type_id));
        } else {
            if unit.side == SIDE_NEUTRAL {
                admit_neutral_mobile(req, rules, unit, type_id.as_deref(), foundation)?;
            } else if let Some(ref seats) = seat_sides {
                // Multi-seat skirmish: only registered combatants; side 2 stays excluded.
                if unit.side == SIDE_PASSIVE || !seats.contains(&unit.side) {
                    return Err("invalid_units");
                }
            } else if unit.side > max_side {
                return Err("invalid_units");
            }
            let air = unit_uses_air_layer(rules, type_id.as_deref(), unit.kind);
            if unit.kind == 2 {
                // Ordinary buildings: claim only the anchor here. Full (W,H) goes into
                // footprints; reserve_starting_structures paints later and tolerates crowding.
                // Do not claim_footprint — partial failure left occupied residue and blocked
                // later units on non-anchor cells of multi-cell starts.
                let techno = type_id
                    .as_deref()
                    .and_then(|tid| rules.and_then(|r| r.get(tid)));
                let (w, h) = resolve_start_foundation(
                    foundation,
                    techno,
                    type_id.as_deref().unwrap_or(""),
                    unit.kind,
                );
                claim_anchor_cell(
                    (unit.x, unit.y),
                    (width, height),
                    cells,
                    &blocked,
                    &mut occupied,
                )?;
                footprints.insert(unit.id, (w, h));
            } else if air {
                claim_air_anchor_cell(
                    (unit.x, unit.y),
                    (width, height),
                    cells,
                    &blocked,
                    has_surfaces,
                    voids.as_deref(),
                    &mut air_occupied,
                )?;
                if let Some((w, h)) = foundation {
                    footprints.insert(unit.id, (w, h));
                }
            } else if on_deck.contains(&unit.id) {
                claim_air_anchor_cell(
                    (unit.x, unit.y),
                    (width, height),
                    cells,
                    &blocked,
                    true,
                    voids.as_deref(),
                    &mut deck_occupied,
                )?;
            } else if (share_spots
                || ((req.campaign || unit.side == SIDE_NEUTRAL) && !req.infantry_spots.is_empty()))
                && unit.kind == rera21_sim::battle::KIND_INFANTRY
                && unit.id != 0
                && foundation.is_none()
                && type_id
                    .as_deref()
                    .and_then(|id| rules?.get(id))
                    .is_some_and(|t| t.kind == unit.kind)
            {
                // Validate the first anchor exactly as for other ground units.
                // Additional occupants must fit distinct spots of the same side.
                let cell = (unit.x, unit.y);
                if let Some((side, count)) = infantry_spots.get_mut(&cell) {
                    if *side != unit.side || *count >= OpeningBudget::INFANTRY_PER_CELL {
                        return Err("invalid_layout");
                    }
                    *count += 1;
                } else {
                    claim_anchor_cell(cell, (width, height), cells, &blocked, &mut occupied)?;
                    infantry_spots.insert(cell, (unit.side, 1));
                }
            } else {
                claim_anchor_cell(
                    (unit.x, unit.y),
                    (width, height),
                    cells,
                    &blocked,
                    &mut occupied,
                )?;
                if let Some((w, h)) = foundation {
                    footprints.insert(unit.id, (w, h));
                }
            }
            pending.push((unit.clone(), type_id));
        }
    }
    if !req.campaign && (!has_player || !has_enemy) {
        return Err("invalid_units");
    }

    let sim_units = pending
        .into_iter()
        .map(|(unit, type_id)| {
            let mut hp = unit.hp;
            let mut meta = UnitMeta {
                type_id: type_id.clone(),
                max_hp: None,
                sight: unit.sight,
            };
            if let (Some(rules), Some(tid)) = (rules, type_id.as_deref()) {
                if let Some(techno) = rules.get(tid) {
                    if techno.strength > 0 {
                        hp = match req.map_health.get(&unit.id) {
                            Some(&fraction) => map_hp(unit.kind, fraction, techno.strength),
                            None => scale_hp(unit.hp, unit.kind, techno.strength),
                        };
                        meta.type_id = Some(techno.id.clone());
                        meta.max_hp = Some(techno.strength);
                        meta.sight = Some(techno.sight);
                    }
                }
            }
            unit_meta.insert(unit.id, meta);
            Unit {
                id: unit.id,
                side: unit.side,
                x: unit.x,
                y: unit.y,
                hp,
                kind: unit.kind,
            }
        })
        .collect();
    let mut battle = Battle::new_with_infantry_seed(
        width,
        height,
        sim_units,
        blocked,
        share_spots.then_some(req.simulation_seed),
    );
    battle.seed_scenario(req.simulation_seed);
    if water.is_some() || voids.is_some() {
        battle.set_surfaces(
            water.unwrap_or_else(|| vec![false; cells]),
            voids.unwrap_or_else(|| vec![false; cells]),
        );
    }
    Ok(battle)
}

/// Neutral mobile rows require an explicit map house, a matching rules
/// type and no foundation. They never register a combatant seat.
fn admit_neutral_mobile(
    req: &StartRequest,
    rules: Option<&Rules>,
    unit: &UnitDto,
    type_id: Option<&str>,
    foundation: Option<(i32, i32)>,
) -> Result<(), &'static str> {
    if unit.kind > 1 {
        return Err("invalid_units");
    }
    if foundation.is_some() {
        return Err("invalid_units");
    }
    let Some(rules) = rules else {
        return Err("invalid_units");
    };
    let Some(tid) = type_id else {
        return Err("invalid_units");
    };
    let Some(techno) = rules.get(tid) else {
        return Err("invalid_units");
    };
    if techno.kind != unit.kind {
        return Err("invalid_units");
    }
    let owner = req
        .owners
        .get(&unit.id.to_string())
        .map(String::as_str)
        .unwrap_or("");
    if !is_neutral_map_owner(owner) {
        return Err("invalid_units");
    }
    Ok(())
}

/// `owners[id]` must be Neutral / Special / Civilian (trim, ASCII case-insensitive).
fn is_neutral_map_owner(name: &str) -> bool {
    let name = name.trim();
    name.eq_ignore_ascii_case("neutral")
        || name.eq_ignore_ascii_case("special")
        || name.eq_ignore_ascii_case("civilian")
}

/// Parse optional `start.foundations` entry; both axes must fit the map format.
fn parse_foundation_override(
    foundations: &BTreeMap<String, [i32; 2]>,
    id: u32,
) -> Result<Option<(i32, i32)>, &'static str> {
    let Some([w, h]) = foundations.get(&id.to_string()) else {
        return Ok(None);
    };
    if !(MIN_FOUNDATION..=MAX_MAP_AXIS).contains(w) || !(MIN_FOUNDATION..=MAX_MAP_AXIS).contains(h)
    {
        return Err("invalid_layout");
    }
    Ok(Some((*w, *h)))
}

/// Explicit start override > rules Techno foundation > hardcoded type fallback.
fn resolve_start_foundation(
    override_fh: Option<(i32, i32)>,
    techno: Option<&Techno>,
    type_id: &str,
    kind: u8,
) -> (i32, i32) {
    if let Some(fh) = override_fh {
        return fh;
    }
    if let Some(techno) = techno {
        return factory::techno_foundation(techno);
    }
    factory::foundation_of(type_id, kind)
}

/// Rules `mobility == MOBILITY_FLY` and non-building → separate air occupancy layer.
/// Missing rules / type keep the legacy single ground layer.
fn unit_uses_air_layer(rules: Option<&Rules>, type_id: Option<&str>, kind: u8) -> bool {
    if kind == 2 {
        return false;
    }
    rules
        .and_then(|rules| type_id.and_then(|tid| rules.get(tid)))
        .is_some_and(|techno| techno.mobility == MOBILITY_FLY)
}

/// Occupy a single anchor cell; reject OOB, blocked, or overlap.
fn claim_anchor_cell(
    (x, y): (i32, i32),
    (width, height): (i32, i32),
    cells: usize,
    blocked: &[bool],
    occupied: &mut HashSet<usize>,
) -> Result<(), &'static str> {
    if x < 0 || y < 0 || x >= width || y >= height {
        return Err("invalid_layout");
    }
    let cell = (y as usize)
        .checked_mul(width as usize)
        .and_then(|row| row.checked_add(x as usize))
        .ok_or("invalid_layout")?;
    if cell >= cells || blocked[cell] {
        return Err("invalid_layout");
    }
    if !occupied.insert(cell) {
        return Err("invalid_layout");
    }
    Ok(())
}

/// Air-layer anchor: OOB / void / same-air overlap reject; may sit over ground.
/// Without surfaces, blocked-only maps keep the legacy blocked rejection.
fn claim_air_anchor_cell(
    (x, y): (i32, i32),
    (width, height): (i32, i32),
    cells: usize,
    blocked: &[bool],
    has_surfaces: bool,
    voids: Option<&[bool]>,
    air_occupied: &mut HashSet<usize>,
) -> Result<(), &'static str> {
    if x < 0 || y < 0 || x >= width || y >= height {
        return Err("invalid_layout");
    }
    let cell = (y as usize)
        .checked_mul(width as usize)
        .and_then(|row| row.checked_add(x as usize))
        .ok_or("invalid_layout")?;
    if cell >= cells {
        return Err("invalid_layout");
    }
    if has_surfaces {
        if voids.is_some_and(|mask| mask.get(cell).copied().unwrap_or(false)) {
            return Err("invalid_layout");
        }
    } else if blocked[cell] {
        return Err("invalid_layout");
    }
    if !air_occupied.insert(cell) {
        return Err("invalid_layout");
    }
    Ok(())
}

/// Mark every cell of an axis-aligned footprint; reject OOB, blocked, or overlap.
fn claim_footprint(
    (x, y): (i32, i32),
    (w, h): (i32, i32),
    (width, height): (i32, i32),
    cells: usize,
    blocked: &[bool],
    occupied: &mut HashSet<usize>,
) -> Result<(), &'static str> {
    if x < 0 || y < 0 || w > width - x || h > height - y {
        return Err("invalid_layout");
    }
    for dy in 0..h {
        for dx in 0..w {
            let cx = x.checked_add(dx).ok_or("invalid_layout")?;
            let cy = y.checked_add(dy).ok_or("invalid_layout")?;
            if cx < 0 || cy < 0 || cx >= width || cy >= height {
                return Err("invalid_layout");
            }
            let cell = (cy as usize)
                .checked_mul(width as usize)
                .and_then(|row| row.checked_add(cx as usize))
                .ok_or("invalid_layout")?;
            if cell >= cells || blocked[cell] {
                return Err("invalid_layout");
            }
            if !occupied.insert(cell) {
                return Err("invalid_layout");
            }
        }
    }
    Ok(())
}

/// Paint multi-cell footprints for living kind-2 units present at start.
/// Failures (terrain / overlap) are ignored so a campaign can still begin.
/// Larger footprints (e.g. construction yards) are reserved first.
fn reserve_starting_structures(
    battle: &mut Battle,
    unit_meta: &HashMap<u32, UnitMeta>,
    footprints: &HashMap<u32, (i32, i32)>,
    rules: Option<&Rules>,
) {
    let mut reserves: Vec<(u32, i32, i32)> = battle
        .units()
        .iter()
        .filter(|unit| unit.hp > 0 && unit.kind == 2)
        .map(|unit| {
            let (w, h) = footprints.get(&unit.id).copied().unwrap_or_else(|| {
                // Prepare always records kind-2 sizes; fallback keeps old clients working.
                let type_id = unit_meta
                    .get(&unit.id)
                    .and_then(|meta| meta.type_id.as_deref())
                    .unwrap_or("");
                factory::foundation_of(type_id, unit.kind)
            });
            (unit.id, w, h)
        })
        .collect();
    reserves.sort_by(|a, b| {
        let area_a = a.1.saturating_mul(a.2);
        let area_b = b.1.saturating_mul(b.2);
        area_b.cmp(&area_a).then_with(|| a.0.cmp(&b.0))
    });
    for (id, w, h) in reserves {
        let bib = rules.is_some_and(|rules| {
            techno_for(unit_meta, rules, id)
                .and_then(|t| rules.factory_lane(t.index))
                .is_some_and(|lane| lane.apron)
        });
        if bib && w > 1 {
            battle.reserve_starting_factory(id, w, h);
        } else {
            battle.reserve_structure(id, w, h);
        }
    }
}

fn configure_known_units(
    battle: &mut Battle,
    rules: Option<&Rules>,
    unit_meta: &HashMap<u32, UnitMeta>,
) {
    let Some(rules) = rules else {
        return;
    };
    let ids: Vec<u32> = battle.units().iter().map(|unit| unit.id).collect();
    for id in ids {
        let Some(tid) = unit_meta.get(&id).and_then(|meta| meta.type_id.as_deref()) else {
            continue;
        };
        let Some(techno) = rules.get(tid) else {
            continue;
        };
        let _ = configure_techno(battle, id, techno);
    }
}

/// Bind per-unit surface mobility from techno rules (default land = 0).
/// Water-bound buildings use [`MOBILITY_WATER`] so later footprint reserve walks water cells.
/// Must run before [`reserve_starting_structures`] so flyers leave the ground layer first.
fn apply_unit_mobility(
    battle: &mut Battle,
    rules: Option<&Rules>,
    unit_meta: &HashMap<u32, UnitMeta>,
) {
    let mut modes: Vec<(u32, u8)> = battle
        .units()
        .iter()
        .map(|unit| {
            let mode = rules
                .and_then(|rules| {
                    let tid = unit_meta.get(&unit.id)?.type_id.as_deref()?;
                    Some(techno_spawn_mobility(rules.get(tid)?))
                })
                .unwrap_or(0);
            (unit.id, mode)
        })
        .collect();
    // Lift flyers first so same-cell ground marks restore before structure reserve.
    modes.sort_by(|a, b| {
        let rank = |mode: u8| if mode == MOBILITY_FLY { 0u8 } else { 1 };
        rank(a.1).cmp(&rank(b.1)).then_with(|| a.0.cmp(&b.0))
    });
    for (id, mode) in modes {
        // Failures (KIND_BASE cannot fly, void, layer conflict) leave prior mobility.
        let _ = battle.set_mobility(id, mode);
    }
}

/// Buildings with `water_bound` spawn/reserve as water; everyone else keeps techno.mobility.
fn techno_spawn_mobility(techno: &Techno) -> u8 {
    if techno.kind == KIND_BASE && techno.water_bound {
        MOBILITY_WATER
    } else {
        techno.mobility
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn spawn_arrivals(
    battle: &mut Battle,
    rules: Option<&Rules>,
    unit_meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: Option<&mut Mission>,
    registered: Option<&mut HashSet<u32>>,
    support: &mut support::Support,
    arrivals: Vec<Arrival>,
) {
    spawn_bound_arrivals(
        battle,
        rules,
        unit_meta,
        next_id,
        mission,
        registered,
        support,
        &mut bindings::SessionBindings::default(),
        arrivals,
    );
}

#[allow(clippy::too_many_arguments)]
fn spawn_bound_arrivals(
    battle: &mut Battle,
    rules: Option<&Rules>,
    unit_meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mut mission: Option<&mut Mission>,
    mut registered: Option<&mut HashSet<u32>>,
    support: &mut support::Support,
    bindings: &mut bindings::SessionBindings,
    arrivals: Vec<Arrival>,
) {
    let mut remaining = arrivals.into_iter();
    let mut previous_group = 0;
    while let Some(first) = remaining.as_slice().first() {
        let group = first.group;
        if group != 0
            && group != previous_group
            && first.airlift.is_none()
            && let (Some(rules), Some(mission)) = (rules, mission.as_deref_mut())
            && mission.pending_full_transport(group)
        {
            let lines = remaining.as_slice();
            let count = lines
                .iter()
                .take_while(|a| a.group == group && a.airlift.is_none())
                .count();
            if reinforcement::spawn_loaded(
                battle,
                rules,
                unit_meta,
                next_id,
                mission,
                registered.as_deref_mut(),
                bindings,
                &lines[..count],
            ) {
                mission.finish_full_transport(group);
                let _ = remaining.nth(count - 1);
                continue;
            }
        }
        previous_group = group;
        let mut arrival = remaining.next().expect("arrival at the front of the slice");
        if let Some(lift) = arrival.airlift.take() {
            if let (Some(rules), Some(mission)) = (rules, mission.as_deref_mut()) {
                let plane = support
                    .launch_air_team(*lift, arrival, battle, rules, unit_meta, next_id, mission);
                if let Some(id) = plane {
                    if let Some(registered) = registered.as_deref_mut() {
                        registered.insert(id);
                    }
                }
            }
            continue;
        }
        for _ in 0..arrival.count {
            if !advance_next_id(battle, unit_meta, next_id) {
                return;
            }
            let id = *next_id;
            let techno = rules.and_then(|rules| rules.get(&arrival.type_id));
            let mobility = techno.map(techno_spawn_mobility).unwrap_or(0);
            let (kind, hp, meta, bind) = match techno {
                Some(techno) if techno.strength > 0 => {
                    let meta = UnitMeta {
                        type_id: Some(techno.id.clone()),
                        max_hp: Some(techno.strength),
                        sight: Some(techno.sight),
                    };
                    (techno.kind.min(2), techno.strength, meta, Some(techno))
                }
                _ => (
                    0,
                    default_hp(0),
                    UnitMeta {
                        type_id: Some(arrival.type_id.clone()),
                        max_hp: None,
                        sight: None,
                    },
                    None,
                ),
            };
            let unit = Unit {
                id,
                side: arrival.side,
                x: arrival.x,
                y: arrival.y,
                hp,
                kind,
            };
            if !battle.reinforce_as(unit, mobility) {
                // No free cell for this arrival; try later arrivals.
                break;
            }
            // Never overwrite an existing meta/id mapping.
            unit_meta.entry(id).or_insert(meta);
            if let Some(techno) = bind {
                let _ = configure_techno(battle, id, techno);
                battle.orient_rolling_arrival(id, arrival.heading);
            }
            if let Some(mission) = mission.as_mut() {
                if !arrival.owner.is_empty() {
                    mission.bind_battle_owner(battle, id, &arrival.owner);
                    if let Some(registered) = registered.as_mut() {
                        registered.insert(id);
                    }
                }
                mission.bind_arrival(arrival.group, id);
            }
            *next_id = next_id.saturating_add(1);
        }
    }
}

/// Gift MultiMissile / Nuke to `side` after an ICBM crate pickup.
///
/// Support only exposes [`support::Support::gift_by_index`]; without a kind→index
/// lookup we must not guess (would grant Chrono/Iron instead of Nuke). When the
/// catalog later exposes `gift_by_kind(MultiMissile)`, wire it here. Until then
/// the side is drained so the field buffer does not grow.
fn gift_icbm_missile(support: &mut support::Support, side: u8) {
    let _ = (support, side);
}

/// Bump `next_id` past any id already present in the battle, cargo, or meta map.
fn advance_next_id(battle: &Battle, unit_meta: &HashMap<u32, UnitMeta>, next_id: &mut u32) -> bool {
    loop {
        if *next_id == u32::MAX {
            return false;
        }
        let taken = unit_meta.contains_key(next_id)
            || unit_by_sorted_id(battle.units(), *next_id).is_some()
            || battle.is_carried(*next_id);
        if !taken {
            return true;
        }
        *next_id = next_id.saturating_add(1);
    }
}

/// Bind native opening masks, facings, and detailed terrain once on a tick-0
/// prepared battle.
///
/// Lengths are pre-validated by [`BattleSession::start`]. Facing seeds reuse the
/// same turret + hull path as [`BattleSession::seed_turrets`]. Terrain bytes bind
/// through [`Battle::bind_terrain`] so bridge / wall overlays can stamp decks.
fn apply_native_opening(
    battle: &mut Battle,
    playable: Vec<bool>,
    levels: Vec<u8>,
    facings: &HashMap<u32, u8>,
    terrain: Vec<u8>,
    width: i32,
    height: i32,
) {
    let _ = battle.set_ground_levels(levels.clone());
    let _ = battle.set_playable(playable);
    seed_opening_facings(battle, facings);
    let w = width.max(0) as u16;
    let h = height.max(0) as u16;
    let cells = usize::from(w).saturating_mul(usize::from(h));
    if cells == 0 || levels.len() != cells {
        return;
    }
    let terrain = if terrain.len() == cells {
        terrain
    } else {
        // Missing theater plane → Clear land; overlays still stamp walls/bridges.
        vec![1u8; cells]
    };
    if let Some(grid) = rera21_sim::map::terrain::Grid::from_surface(w, h, &terrain, &levels) {
        let _ = battle.bind_terrain(grid);
    }
}

fn seed_opening_facings(battle: &mut Battle, facings: &HashMap<u32, u8>) {
    for (&id, &raw) in facings {
        let _ = battle.seed_turret(id, raw);
        let _ = battle.seed_body_yaw(id, raw);
    }
}

/// Initial value for a map placement whose type has no rules entry.
pub fn default_map_hp(kind: u8, fraction: u16) -> i32 {
    map_hp(kind, fraction, default_hp(kind))
}

fn map_hp(kind: u8, fraction: u16, strength: i32) -> i32 {
    use rera21_sim::combat::health::Health;
    let maximum = strength.max(0) as u32;
    let health = if kind == KIND_BASE {
        Health::building_from_map_health(fraction, maximum)
    } else {
        Health::from_map_health(fraction, maximum)
    };
    health.current as i32
}

/// Frontend sends baseline 100/240/800; scale into real Strength proportionally.
fn scale_hp(baseline_hp: i32, kind: u8, strength: i32) -> i32 {
    let base = default_hp(kind);
    if base <= 0 || strength <= 0 || baseline_hp <= 0 {
        return baseline_hp;
    }
    let scaled = (i64::from(baseline_hp) * i64::from(strength)) / i64::from(base);
    scaled.clamp(1, i64::from(i32::MAX)) as i32
}

/// Bind the resolved weapon pair once for every spawn and transformation.
fn configure_techno(battle: &mut Battle, id: u32, techno: &Techno) -> bool {
    if !battle.configure_catalog_unit(id, Some(techno.index), techno_to_spec(techno)) {
        return false;
    }
    let (primary, secondary) = weapon_pair(techno);
    let primary_b = primary.map(|weapon| weapon.ballistics).unwrap_or_default();
    let secondary_b = secondary
        .map(|weapon| weapon.ballistics)
        .unwrap_or_default();
    if !battle.configure_ballistics(id, primary_b, secondary_b)
        || (!techno.burst_tail.is_empty() && !battle.configure_burst_tail(id, &techno.burst_tail))
    {
        return false;
    }
    for (slot, weapon) in [(0, primary), (1, secondary)] {
        let mut profile = battle.impact_profile(id, slot);
        let next = weapon.and_then(|w| w.radiation);
        let scatter = weapon.map_or(0, |w| w.flak_scatter_256);
        if next.is_none() && profile.rad_level == 0 && profile.flak_scatter_256 == scatter {
            continue;
        }
        profile.flak_scatter_256 = scatter;
        profile.rad_level = next.map_or(0, |site| site.level);
        profile.rad_radius_256 = next.map_or(0, |site| site.radius_256);
        if !battle.configure_impact(id, slot, profile) {
            return false;
        }
    }
    battle.configure_body_rates(id, techno.body_rates);
    if !battle.configure_naval(id, techno.naval) {
        return false;
    }
    // Only a positive drain consults the owner's power ratio.
    let mut special = techno.special;
    if techno.kind == KIND_BASE {
        special.powered &= techno.power.checked_neg().is_some_and(|drain| drain > 0);
    }
    if !battle.configure_special(id, special) {
        return false;
    }
    if let Some(profile) = techno.jumpjet {
        if !battle.configure_jumpjet(id, profile) {
            return false;
        }
    }
    // After specials only; re-running each tick would drop an active brace stash.
    if !battle.configure_stance(id, techno.brace) {
        return false;
    }
    if let Some(deploy) = techno.infantry_deploy
        && !battle.configure_infantry_deploy(id, deploy)
    {
        return false;
    }
    // Spin after stance so stage-0 weapons replace the active pair without clearing brace.
    let spun = match &techno.spin {
        Some(rules) => battle.configure_spin_with_elite(
            id,
            spin_rules_to_profile(rules),
            spin_stages(&rules.elite),
        ),
        None => true,
    };
    if !spun {
        return false;
    }
    // Quarters then lift; default / non-shelter / non-transport profiles still succeed.
    // TechLevel=-1 map shelters: auto-evac at red + empty → civilian (via map_garrison).
    let mut quarters = techno.quarters;
    quarters.map_garrison = techno.tech_level == -1;
    if !battle.configure_quarters(id, quarters) {
        return false;
    }
    if !battle.configure_lift(id, techno.passengers, techno.size_limit, techno.size) {
        return false;
    }
    // Bind once per spawn or morph. A shared scale alone cannot
    // distinguish a ground drive from a teleport or hover locomotor.
    if let Some(kind) = techno.locomotor {
        if !battle.configure_locomotor(id, kind) {
            return false;
        }
        if !battle.configure_drive_accel(
            id,
            techno.drive_acceleration.is_some(),
            techno.drive_acceleration.unwrap_or(0),
        ) {
            return false;
        }
    }
    if !battle.configure_motion(id, techno.movement_scale) {
        return false;
    }
    if !battle.configure_speed_class(id, techno.speed_class) {
        return false;
    }
    // Wing launcher bits (0 clears). Match layer spawns craft from AirLaunch requests.
    let slots = techno.wing.as_ref().map(|wing| wing.slots).unwrap_or(0);
    if !battle.configure_wing(id, slots) {
        return false;
    }
    // C4 sapper delay / building CanC4; no new command — Attack path uses these flags.
    if !battle.configure_c4(id, techno.c4_delay, techno.can_c4) {
        return false;
    }
    if !battle.configure_close_range(id, techno.close_range) {
        return false;
    }
    // GuardRange / CanPassiveAquire bind before the search traits; 0 keeps weapon-range detect.
    if !battle.configure_guard_256(id, techno.guard_range_256, techno.no_passive)
        || !battle.configure_air_range_bonus(id, techno.air_range_bonus_256)
    {
        return false;
    }
    // Auto-acquire only; manual attack / script attack / capture / script sell stay open.
    if !battle.configure_search(id, techno.search) {
        return false;
    }
    // Hull turn before turret so an existing body yaw can seed a new barrel bind.
    if let Some(step32) = techno.body_turn {
        if !battle.configure_body_turn(id, step32) {
            return false;
        }
    }
    // Turret bind after weapons so guided/omni follow weapon_pair promotion.
    if let Some(step32) = techno.turret {
        let (primary, secondary) = weapon_pair(techno);
        let guided = [
            primary.is_some_and(|w| w.guided),
            secondary.is_some_and(|w| w.guided),
        ];
        let omni = [
            primary.is_some_and(|w| w.omni),
            secondary.is_some_and(|w| w.omni),
        ];
        if !battle.configure_turret(id, step32, guided, omni) {
            return false;
        }
        if techno.turret_rotate_sound {
            battle.track_turret_motion(id);
        }
    }
    true
}

/// Convert rules spin ladder into sim profile: each stage → two WeaponSpec + Ballistics.
fn spin_rules_to_profile(rules: &crate::rules::SpinRules) -> SpinProfile {
    SpinProfile {
        stages: spin_stages(&rules.stages),
        up: rules.up,
        down: rules.down,
    }
}

fn spin_stages(stages: &[(u32, crate::rules::Weapon, crate::rules::Weapon)]) -> Vec<SpinStage> {
    stages
        .iter()
        .map(|(threshold, ground, air)| SpinStage {
            threshold: *threshold,
            weapons: [weapon_to_spec(ground), weapon_to_spec(air)],
            ballistics: [ground.ballistics, air.ballistics],
        })
        .collect()
}

/// Promote lone secondary into the primary slot; never duplicate it as secondary.
/// Mind-control primary (`special.capacity > 0`) drops secondary to block attack bypass.
fn weapon_pair(techno: &Techno) -> (Option<&crate::rules::Weapon>, Option<&crate::rules::Weapon>) {
    // Shelter guns belong to the firing seats. The first occupant supplies
    // the live weapon through the port, and the last departure removes it.
    if techno.quarters.capacity != 0 {
        return (None, None);
    }
    let pair = match (&techno.primary, &techno.secondary) {
        (Some(primary), secondary) => (Some(primary), secondary.as_ref()),
        (None, Some(secondary)) => (Some(secondary), None),
        (None, None) => (None, None),
    };
    if techno.special.capacity > 0 {
        (pair.0, None)
    } else {
        pair
    }
}

fn techno_to_spec(techno: &Techno) -> UnitSpec {
    let (primary, secondary) = weapon_pair(techno);
    let (damage, range_256, rof, verses, targets) = match primary {
        Some(weapon) => (
            weapon.damage,
            weapon.range_256,
            weapon.rof,
            verses_array(&weapon.verses),
            weapon.targets,
        ),
        None => (0, 0, 0, [0; VERSE_SLOTS], 0),
    };
    UnitSpec {
        max_hp: techno.strength.max(1),
        range_256,
        damage,
        rof,
        speed: techno.speed,
        armor: armor_index(&techno.armor),
        verses,
        targets,
        secondary: secondary.map(weapon_to_spec),
    }
}

fn weapon_to_spec(weapon: &crate::rules::Weapon) -> WeaponSpec {
    WeaponSpec {
        targets: weapon.targets,
        range_256: weapon.range_256,
        damage: weapon.damage,
        rof: weapon.rof,
        verses: verses_array(&weapon.verses),
    }
}

fn verses_array(verses: &[i32]) -> [i32; VERSE_SLOTS] {
    // Missing Verses → 100% (1000 millipercent). Explicit 0 stays 0.
    let mut out = [1000; VERSE_SLOTS];
    for (i, &v) in verses.iter().take(VERSE_SLOTS).enumerate() {
        out[i] = v;
    }
    out
}

pub fn armor_index(name: &str) -> u8 {
    match name.trim().to_ascii_lowercase().as_str() {
        "flak" => 1,
        "plate" => 2,
        "light" => 3,
        "medium" => 4,
        "heavy" => 5,
        "wood" => 6,
        "steel" => 7,
        "concrete" => 8,
        "special_1" | "special1" => 9,
        "special_2" | "special2" => 10,
        _ => 0,
    }
}

fn filter_pack_sections(sections: MissionSections) -> MissionSections {
    sections
        .into_iter()
        .filter(|(name, _)| !name.to_ascii_lowercase().contains("pack"))
        .collect()
}

/// Campaign start credits: `Basic.Player` house section `Credits` × 100.
fn campaign_starting_credits(scenario: Option<&MissionSections>) -> Option<u32> {
    let sections = scenario?;
    let player = section_entry(sections, "Basic", "Player")?;
    let credits = section_entry(sections, player.trim(), "Credits")?;
    let value = credits.trim().parse::<u32>().ok()?;
    Some(value.saturating_mul(100))
}

/// `Basic.Player` house name from campaign map sections.
fn campaign_player_house(scenario: Option<&MissionSections>) -> Option<String> {
    let sections = scenario?;
    section_entry(sections, "Basic", "Player")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Keep only decimal unit-id keys with non-empty tag values for world registration.
fn registerable_object_tags(tags: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, tag) in tags {
        if tag.is_empty() {
            continue;
        }
        if key.parse::<u32>().is_err() {
            continue;
        }
        out.insert(key.clone(), tag.clone());
    }
    out
}

/// Air-capable units may be parked on the surface.
fn observe_mission_world(
    mission: &mut Mission,
    battle: &Battle,
    rules: Option<&Rules>,
    unit_meta: &HashMap<u32, UnitMeta>,
) {
    mission.observe_world(battle, |id| {
        let type_id = unit_meta.get(&id)?.type_id.as_deref()?;
        let airborne = rules
            .and_then(|rules| rules.get(type_id))
            .is_some_and(|techno| {
                if techno.jumpjet.is_some() {
                    battle.air_height(id) != 0
                } else {
                    techno.mobility == MOBILITY_FLY
                }
            });
        Some((type_id, airborne))
    });
    if let Some(rules) = rules {
        mission.observe_grid(battle, |id| techno_for(unit_meta, rules, id));
    }
    mission.observe_losses(battle, |id| unit_meta.get(&id)?.type_id.as_deref());
}

/// Register start ownership: explicit `owners` (real ids only, bounded), then
/// unregistered side-0 → `Basic.Player`. Other sides are never guessed.
fn seed_mission_owners(
    mission: &mut Mission,
    battle: &Battle,
    owners: &BTreeMap<String, String>,
    player_house: Option<&str>,
    registered: &mut HashSet<u32>,
) {
    let live: HashSet<u32> = battle
        .units()
        .iter()
        .filter(|unit| unit.hp > 0)
        .map(|unit| unit.id)
        .collect();
    for (key, name) in owners {
        if name.is_empty() {
            continue;
        }
        let Ok(id) = key.parse::<u32>() else {
            continue;
        };
        if !live.contains(&id) || registered.contains(&id) {
            continue;
        }
        mission.register_owner(id, name);
        registered.insert(id);
    }
    let Some(player) = player_house.filter(|name| !name.is_empty()) else {
        return;
    };
    for unit in battle.units() {
        if unit.side != 0
            || unit.hp <= 0
            || registered.contains(&unit.id)
            || battle.sortie_home(unit.id).is_some()
        {
            continue;
        }
        mission.register_owner(unit.id, player);
        registered.insert(unit.id);
    }
}

fn section_entry<'a>(sections: &'a MissionSections, section: &str, key: &str) -> Option<&'a str> {
    let entries = sections
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(section))
        .map(|(_, entries)| entries.as_slice())?;
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

/// Size already validated. Rejects both channels non-empty; decodes bits only after that.
fn resolve_blocked(
    cells: usize,
    blocked_indices: &[u32],
    blocked_bits: &str,
) -> Result<Vec<bool>, &'static str> {
    let indices_nonempty = !blocked_indices.is_empty();
    let bits_nonempty = !blocked_bits.is_empty();
    if indices_nonempty && bits_nonempty {
        return Err("invalid_layout");
    }
    if bits_nonempty {
        return bits_from_base64(cells, blocked_bits);
    }
    let mut blocked = vec![false; cells];
    for &index in blocked_indices {
        let index = index as usize;
        if index >= cells {
            return Err("invalid_layout");
        }
        blocked[index] = true;
    }
    Ok(blocked)
}

/// Optional surface mask: empty string → absent (compatible); else same as blockedBits.
fn resolve_optional_bits(cells: usize, bits: &str) -> Result<Option<Vec<bool>>, &'static str> {
    if bits.is_empty() {
        return Ok(None);
    }
    Ok(Some(bits_from_base64(cells, bits)?))
}

/// STANDARD base64 of exactly `ceil(cells/8)` bytes.
/// Cell `i = y * width + x` maps to bit `i % 8` (LSB-first) of byte `i / 8`.
/// Unused high bits in the final byte must be zero.
fn bits_from_base64(cells: usize, bits: &str) -> Result<Vec<bool>, &'static str> {
    let expected_bytes = cells.div_ceil(8);
    let raw = base64::engine::general_purpose::STANDARD
        .decode(bits.as_bytes())
        .map_err(|_| "invalid_layout")?;
    if raw.len() != expected_bytes {
        return Err("invalid_layout");
    }
    let rem = cells % 8;
    if rem != 0 {
        let used_mask = (1u8 << rem) - 1;
        if raw[expected_bytes - 1] & !used_mask != 0 {
            return Err("invalid_layout");
        }
    }
    let mut out = vec![false; cells];
    for (i, cell) in out.iter_mut().enumerate() {
        *cell = (raw[i / 8] >> (i % 8)) & 1 != 0;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::NavalProfile;
    use serde_json::json;

    fn start_body() -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [4, 5],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240},
                {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
            ]
        })
    }

    fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
        session.handle(&serde_json::to_vec(value).unwrap())
    }

    #[test]
    fn yielding_between_steps_preserves_state_and_resumes_at_the_next_tick() {
        for accepted in [1, 3, 8] {
            let mut full = BattleSession::new();
            let mut local = BattleSession::new();
            for session in [&mut full, &mut local] {
                assert!(matches!(
                    handle(session, &start_body()),
                    BattleResponse::State { tick: 0, .. }
                ));
                session.dispatch(Request::Move {
                    ids: vec![1],
                    x: 4,
                    y: 3,
                });
            }
            let mut checks = 0;
            let result = local.step_while(8, &[1], || {
                checks += 1;
                checks < accepted
            });
            assert_eq!(checks, accepted.min(7));
            assert!(matches!(result, BattleResponse::State { tick, .. } if tick == accepted));
            let expected = full.step(accepted, &[1]);
            assert_eq!(
                serde_json::to_value(&result).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            let resumed = local.step(3, &[1]);
            let expected = full.step(3, &[1]);
            assert_eq!(
                serde_json::to_value(resumed).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
        }
    }

    #[test]
    fn restore_steps_preserve_state_and_can_continue_without_replaying_effects() {
        let (mut live, mut restored) = (BattleSession::new(), BattleSession::new());
        assert!(!restored.advance_saved(1, &[]));
        for session in [&mut live, &mut restored] {
            handle(session, &start_body());
            session.dispatch(Request::Move {
                ids: vec![1],
                x: 3,
                y: 3,
            });
        }
        for n in [1, 2, 3, 5] {
            for _ in 0..n {
                live.step(1, &[1]);
                live.finish_feedback_frame();
            }
            assert!(restored.advance_saved(n, &[1]));
            assert_eq!(restored.saved_state(), live.saved_state());
            assert_eq!(restored.save_stamp(), live.save_stamp());
            assert!(restored.drain_feedback().is_empty());
        }
        assert_eq!(restored.step(1, &[]), live.step(1, &[]));
    }

    fn rules_sections() -> serde_json::Value {
        json!({
            "InfantryTypes": [["0", "E1"]],
            "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "GACNST"], ["1", "GAPILL"]],
            "E1": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Armor", "none"],
                ["Primary", "M1Carbine"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["Armor", "heavy"],
                ["Primary", "105mm"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Sight", "4"],
                ["Armor", "concrete"],
                ["Primary", "none"]
            ],
            "GAPILL": [
                ["Strength", "400"],
                ["Sight", "5"],
                ["Armor", "steel"],
                ["Primary", "PillboxGun"]
            ],
            "M1Carbine": [
                ["Damage", "25"],
                ["Range", "5.5"],
                ["ROF", "20"],
                ["Warhead", "SA"]
            ],
            "105mm": [
                ["Damage", "40"],
                ["Range", "4"],
                ["ROF", "40"],
                ["Warhead", "AP"]
            ],
            "PillboxGun": [
                ["Damage", "30"],
                ["Range", "5"],
                ["ROF", "15"],
                ["Warhead", "SA"]
            ],
            "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
            "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
        })
    }

    fn scenario_timer_sections() -> serde_json::Value {
        json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
            "Houses": [["0", "Greece"], ["1", "Soviets"]],
            "Waypoints": [["0", "2003"]],
            "TaskForces": [["0", "tf1"]],
            "tf1": [["0", "2,E1"]],
            "TeamTypes": [["0", "team1"]],
            "team1": [
                ["House", "Soviets"],
                ["TaskForce", "tf1"],
                ["Waypoint", "A"]
            ],
            "Tags": [["tag1", "0,Timer,trig1"]],
            "Triggers": [["trig1", "Soviets,<none>,Rein,0,1,1,1,0"]],
            // Real YR: count,type,p0,p1 — p1=1 second at 15 Hz ends at tick 15.
            "Events": [["trig1", "1,47,0,1"]],
            "Actions": [["trig1", "1,7,0,team1,0,0,0,0,A"]],
            "IsoMapPack5": [["1", "should-be-ignored"]],
            "OverlayPack": [["0", "ignored"]]
        })
    }

    #[test]
    fn placed_flight_guard_can_fire_on_an_enemy_structure_before_lift() {
        for (extra, engages) in [
            (["LegalTarget", "yes"], true),
            (["LegalTarget", "no"], false),
            // Only the owner of the map objects protects an insignificant building.
            (["Insignificant", "yes"], true),
        ] {
            let mut start = start_body();
            start["campaign"] = json!(true);
            start["blocked"] = json!([]);
            start["units"] = json!([
                {"id":1,"side":0,"kind":2,"x":1,"y":1,"hp":400},
                {"id":2,"side":1,"kind":0,"x":5,"y":1,"hp":125}
            ]);
            start["types"] = json!({"1":"GAPILL", "2":"E1"});
            start["guarding"] = json!([2]);
            start["infantrySpots"] = json!([[2, 1]]);
            let mut rules = rules_sections();
            rules["Guard"] = json!([["Rate", ".030"]]);
            rules["GAPILL"] = json!([
                ["Strength", "400"],
                ["Armor", "steel"],
                ["ThreatPosed", "0"],
                extra
            ]);
            rules["E1"] = json!([
                ["Strength", "125"],
                ["Speed", "9"],
                ["Primary", "M1Carbine"],
                ["Locomotor", "Jumpjet"],
                ["MovementZone", "Fly"],
                ["JumpjetClimb", "20"],
                ["FireUp", "2"],
                ["BalloonHover", "yes"],
                ["HoverAttack", "yes"]
            ]);
            start["rules"] = rules;
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &start),
                BattleResponse::State { .. }
            ));
            let battle = session.battle.as_mut().unwrap();
            assert_eq!(battle.unit_sub_cell(2), Some(0));
            for _ in 0..47 {
                battle.tick();
                assert!(battle.shots().is_empty());
                assert_eq!(battle.air_height(2), 0);
            }
            battle.tick();
            assert_eq!(
                battle.shots().iter().any(|s| s.from == 2 && s.to == 1),
                engages
            );
            assert_eq!(battle.air_height(2), 0);
            // Two Guard intervals of 26..=28 ticks, then the first
            // vertical step after the navigation request.
            let mut lift = None;
            for step in 49..=58 {
                battle.tick();
                if battle.air_height(2) != 0 {
                    lift.get_or_insert(step);
                }
                assert_eq!(
                    battle.air_height(2),
                    lift.map_or(0, |first| (step - first + 1) * 20)
                );
                assert_eq!(battle.drive_offsets_256(2).unwrap_or_default()[0], (0, 0));
            }
            assert_eq!(lift.is_some(), engages);
            assert!(lift.is_none_or(|step| (54..=58).contains(&step)));
        }
    }

    #[test]
    fn map_hunt_reaches_the_target_and_guard_only_engages_in_range() {
        let mut start = start_body();
        start["campaign"] = json!(true);
        start["width"] = json!(16);
        start["blocked"] = json!([]);
        start["units"] = json!([
            {"id": 1, "side": 0, "kind": 1, "x": 1, "y": 1, "hp": 240},
            {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 1, "hp": 240}
        ]);
        start["types"] = json!({"1":"ROTOR", "2":"HTK"});
        let mut rules = rules_sections();
        rules["VehicleTypes"] = json!([["0", "HTK"], ["1", "ROTOR"]]);
        rules["105mm"] = json!([
            ["Damage", "35"],
            ["Range", "6"],
            ["ROF", "40"],
            ["Warhead", "AP"],
            ["OmniFire", "yes"]
        ]);
        rules["ROTOR"] = json!([
            ["Strength", "240"],
            ["Speed", "14"],
            ["Locomotor", "Jumpjet"],
            ["MovementZone", "Fly"],
            ["JumpjetHeight", "500"],
            ["JumpjetClimb", "10"],
            ["JumpjetSpeed", "30"],
            ["HoverAttack", "yes"],
            ["Primary", "105mm"]
        ]);
        start["rules"] = rules;
        start["sleeping"] = json!([2]);
        start["guarding"] = json!([1]);
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        let battle = session.battle.as_mut().unwrap();
        for _ in 0..90 {
            battle.tick();
        }
        assert_eq!(battle.units()[0].x, 1);
        assert_eq!(battle.air_height(1), 0);
        start["guarding"] = json!([]);
        start["hunting"] = json!([1]);
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        let battle = session.battle.as_mut().unwrap();
        let hp = battle.units()[1].hp;
        for _ in 0..50 {
            battle.tick();
        }
        assert_eq!(
            battle.units()[1].hp,
            hp,
            "reserving a cell is not yet arrival"
        );
        battle.tick();
        assert_eq!(battle.air_height(1), 500);
        assert_eq!(battle.shots()[0].effect.source_air_height, 500);
        assert!(battle.units()[1].hp < hp);
        for _ in 0..40 {
            battle.tick();
        }
        assert_eq!(battle.units()[0].x, 4, "braking must not keep chasing");
    }

    #[test]
    fn start_step_and_state_round_trip() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_body());
        let BattleResponse::State {
            tick,
            winner,
            units,
            stock,
            shots,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(winner, None);
        assert_eq!(units.len(), 3);
        assert!(!stock);
        assert!(shots.is_empty());
        assert!(units.iter().any(|unit| unit.id == 1 && unit.side == 0));
        assert!(units.iter().all(|unit| unit.type_id.is_none()));

        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 3}));
        let BattleResponse::State { tick, .. } = stepped else {
            panic!("expected state, got {stepped:?}");
        };
        assert_eq!(tick, 3);
        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 3, .. }
        ));
    }

    #[test]
    fn failed_start_keeps_previous_battle() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 2}));

        let mut bad = start_body();
        bad["profileId"] = json!("missing");
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("unknown_profile")
        );

        bad = start_body();
        bad["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 1, "side": 1, "kind": 0, "x": 2, "y": 1, "hp": 100}
        ]);
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_units")
        );

        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 2, .. }
        ));
    }

    #[test]
    fn start_difficulty_rejects_unknown_and_keeps_session() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 3}));

        let mut bad = start_body();
        bad["difficulty"] = json!("lunatic");
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_request")
        );

        let mut empty = start_body();
        empty["difficulty"] = json!("");
        assert_eq!(
            handle(&mut session, &empty),
            BattleResponse::error("invalid_request")
        );

        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 3, .. }
        ));
    }

    #[test]
    fn start_difficulty_omitted_defaults_and_valid_tokens_start() {
        let mut session = BattleSession::new();
        let mut campaign = start_body();
        campaign["campaign"] = json!(true);
        campaign["scenario"] = scenario_timer_sections();
        campaign["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut session, &campaign),
            BattleResponse::State { .. }
        ));

        for token in ["easy", "normal", "hard"] {
            let mut body = campaign.clone();
            body["difficulty"] = json!(token);
            assert!(
                matches!(handle(&mut session, &body), BattleResponse::State { .. }),
                "expected start for {token}"
            );
        }

        // Skirmish still starts when a valid token is present (token unused).
        let mut skirmish = start_body();
        skirmish["difficulty"] = json!("hard");
        assert!(matches!(
            handle(&mut session, &skirmish),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn rejects_bounds_ticks_and_missing_session() {
        let mut session = BattleSession::new();
        assert_eq!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::error("no_session")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "step", "ticks": 1})),
            BattleResponse::error("no_session")
        );

        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(&mut session, &json!({"op": "step", "ticks": 0})),
            BattleResponse::error("invalid_ticks")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "step", "ticks": 9})),
            BattleResponse::error("invalid_ticks")
        );

        let mut bad = start_body();
        bad["width"] = json!(0);
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_size")
        );

        bad = start_body();
        bad["blocked"] = json!([8 * 6]);
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );

        bad = start_body();
        bad["blocked"] = json!([9]);
        bad["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 0, "x": 2, "y": 2, "hp": 100}
        ]);
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );

        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [], "x": 1, "y": 1})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!("not-an-object")),
            BattleResponse::error("invalid_request")
        );
    }

    #[test]
    fn whole_selection_replaces_queued_orders_without_a_direct_move_bypass() {
        for count in [127u32, 128, 129, 182, 512, 4097] {
            let mut session = BattleSession::new();
            let ids: Vec<_> = (1..=count).rev().collect();
            let mut units: Vec<_> = ids
                .iter()
                .map(|&id| {
                    json!({
                        "id":id,"side":0,"kind":1,"x":id%80,"y":id/80,"hp":240
                    })
                })
                .collect();
            units.push(json!({"id":count+1,"side":1,"kind":2,"x":159,"y":159,"hp":800}));
            let start = json!({"op":"start","profileId":"ra2","width":160,"height":160,"blocked":[],"units":units});
            assert!(
                matches!(handle(&mut session, &start), BattleResponse::State { .. }),
                "{count}"
            );
            let b = session.battle.as_mut().unwrap();
            assert_eq!(b.order_move(&ids, 100, 92, true), count);
            let mut bad = ids.clone();
            bad.push(count + 1);
            assert!(matches!(
                handle(&mut session, &json!({"op":"move","ids":bad,"x":90,"y":95})),
                BattleResponse::Error { .. }
            ));
            assert!(
                ids.iter()
                    .all(|&id| session.battle.as_ref().unwrap().unit_order_depth(id) == 1)
            );
            assert!(matches!(
                handle(&mut session, &json!({"op":"move","ids":ids,"x":90,"y":95})),
                BattleResponse::State { .. }
            ));
            for &id in &ids {
                assert_eq!(
                    session.battle.as_ref().unwrap().unit_order_depth(id),
                    0,
                    "{count}/{id}"
                );
                assert!(
                    matches!(
                        session.player_order_target(id),
                        Some(OrderTarget::Move { .. })
                    ),
                    "{count}/{id}"
                );
            }
            assert!(matches!(
                handle(&mut session, &json!({"op":"stop","ids":ids})),
                BattleResponse::State { .. }
            ));
            assert!(
                ids.iter()
                    .all(|&id| session.player_order_target(id).is_none())
            );
        }
    }

    #[test]
    fn large_move_changes_every_position_in_later_snapshots() {
        let mut session = BattleSession::new();
        let ids: Vec<_> = (1..=182u32).collect();
        let mut roster: Vec<_> = ids
            .iter()
            .map(|id| {
                json!({
                    "id":id, "side":0, "kind":1, "x":(id % 14)*4+1, "y":(id / 14)*4+1, "hp":240
                })
            })
            .collect();
        roster.push(json!({"id":183,"side":1,"kind":2,"x":155,"y":155,"hp":800}));
        let start = json!({
            "op":"start","profileId":"ra2","width":160,"height":160,
            "blocked":[],"units":roster
        });
        let BattleResponse::State { units: before, .. } = handle(&mut session, &start) else {
            panic!("roster rejected");
        };
        let order = json!({"op":"move","ids":ids,"x":100,"y":100});
        assert!(matches!(
            handle(&mut session, &order),
            BattleResponse::State { .. }
        ));
        let step = json!({"op":"step","ticks":8});
        let mut moved = std::collections::BTreeSet::new();
        for _ in 0..8 {
            let BattleResponse::State { units, .. } = handle(&mut session, &step) else {
                panic!("step rejected");
            };
            for (a, b) in before.iter().zip(units.iter()) {
                assert_eq!(a.id, b.id);
                if a.side == 0 && (a.x, a.y) != (b.x, b.y) {
                    moved.insert(b.id);
                }
            }
            if moved.len() == ids.len() {
                break;
            }
        }
        assert_eq!(moved.into_iter().collect::<Vec<_>>(), ids);
    }

    #[test]
    fn move_and_attack_reach_sim_without_panic() {
        let mut session = BattleSession::new();
        handle(&mut session, &start_body());
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": 2, "y": 2})
            ),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 2})
            ),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn yuri_start_marks_stock_economy() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["profileId"] = json!("yuri");
        let started = handle(&mut session, &body);
        let BattleResponse::State { stock, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(stock);
    }

    #[test]
    fn move_rejects_i32_extremes_and_foreign_ids_without_mutating() {
        let mut session = BattleSession::new();
        handle(&mut session, &start_body());
        let before = handle(&mut session, &json!({"op": "state"}));

        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": i32::MAX, "y": 1})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": 1, "y": i32::MIN})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [2], "x": 2, "y": 2})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1, 99], "x": 2, "y": 2})
            ),
            BattleResponse::error("invalid_request")
        );

        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    #[test]
    fn attack_rejects_bad_target_and_enemy_ids_without_mutating() {
        let mut session = BattleSession::new();
        handle(&mut session, &start_body());
        let before = handle(&mut session, &json!({"op": "state"}));

        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 1})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 99})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [2], "target": 1})
            ),
            BattleResponse::error("invalid_request")
        );

        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    #[test]
    fn attack_move_guard_scatter_reach_sim_without_panic() {
        let mut session = BattleSession::new();
        handle(&mut session, &start_body());
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [1], "x": 2, "y": 2})
            ),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(&mut session, &json!({"op": "guard", "ids": [1]})),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(&mut session, &json!({"op": "scatter", "ids": [1]})),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn attack_move_guard_scatter_reject_bad_ops_without_mutating() {
        let mut session = BattleSession::new();
        handle(&mut session, &start_body());
        let before = handle(&mut session, &json!({"op": "state"}));

        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [1], "x": i32::MAX, "y": 1})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [1], "x": 1, "y": i32::MIN})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [2], "x": 2, "y": 2})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [1, 99], "x": 2, "y": 2})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [], "x": 1, "y": 1})
            ),
            BattleResponse::error("invalid_request")
        );

        assert_eq!(
            handle(&mut session, &json!({"op": "guard", "ids": [2]})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "guard", "ids": [1, 99]})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "guard", "ids": []})),
            BattleResponse::error("invalid_request")
        );

        assert_eq!(
            handle(&mut session, &json!({"op": "scatter", "ids": [2]})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "scatter", "ids": [1, 99]})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "scatter", "ids": []})),
            BattleResponse::error("invalid_request")
        );

        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    #[test]
    fn produce_cancel_repair_stop_wire_and_reject_bad_ops() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 40},
            {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240},
            {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State {
            stock,
            shots,
            queue,
            remaining,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert!(!stock);
        assert!(shots.is_empty());
        assert!(queue.is_empty());
        assert_eq!(remaining, 0);

        // Well-formed ops reach sim; success or sim error both leave no_session unused.
        for value in [
            json!({"op": "produce", "kind": 0}),
            json!({"op": "cancel"}),
            json!({"op": "repair", "id": 1}),
            json!({"op": "stop", "ids": [1]}),
        ] {
            let response = handle(&mut session, &value);
            assert!(
                !matches!(
                    response,
                    BattleResponse::Error {
                        error: "no_session" | "invalid_request"
                    }
                ),
                "unexpected match-layer rejection: {response:?}"
            );
        }

        assert_eq!(
            handle(&mut session, &json!({"op": "produce", "kind": 2})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "stop", "ids": []})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "repair", "id": 2})),
            BattleResponse::error("invalid_request")
        );

        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 2}));
        let BattleResponse::State { shots, .. } = stepped else {
            panic!("expected state, got {stepped:?}");
        };
        assert!(shots.iter().all(|shot| shot.tick <= 2));
    }

    fn encode_blocked_bits(width: i32, height: i32, set: &[usize]) -> String {
        let cells = usize::try_from(width).unwrap() * usize::try_from(height).unwrap();
        let mut raw = vec![0u8; cells.div_ceil(8)];
        for &i in set {
            raw[i / 8] |= 1 << (i % 8);
        }
        base64::engine::general_purpose::STANDARD.encode(raw)
    }

    fn start_with_bits(width: i32, height: i32, set: &[usize]) -> serde_json::Value {
        let last = width * height - 1;
        let enemy_x = last % width;
        let enemy_y = last / width;
        // Keep units off blocked cells: player near (0,0) or (1,0), enemy at last free cell.
        let (px, py) = if set.contains(&0) { (1, 0) } else { (0, 0) };
        let (ex, ey) = if set.contains(&(usize::try_from(last).unwrap())) {
            (width - 2, height - 1)
        } else {
            (enemy_x, enemy_y)
        };
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": width,
            "height": height,
            "blocked": [],
            "blockedBits": encode_blocked_bits(width, height, set),
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": px, "y": py, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": ex, "y": ey, "hp": 240}
            ]
        })
    }

    #[test]
    fn blocked_bits_first_and_last_cells() {
        let mut session = BattleSession::new();
        // 8x6 → 48 cells → 6 bytes; first cell bit 0 of byte 0.
        assert!(matches!(
            handle(&mut session, &start_with_bits(8, 6, &[0])),
            BattleResponse::State { .. }
        ));
        // Unit on cell 0 must fail once bit 0 is set.
        let mut on_first = start_with_bits(8, 6, &[0]);
        on_first["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut session, &on_first),
            BattleResponse::error("invalid_layout")
        );

        // Last cell index 47 = bit 7 of byte 5.
        assert!(matches!(
            handle(&mut session, &start_with_bits(8, 6, &[47])),
            BattleResponse::State { .. }
        ));
        let mut on_last = start_with_bits(8, 6, &[47]);
        on_last["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut session, &on_last),
            BattleResponse::error("invalid_layout")
        );

        // 3x3 → 9 cells → 2 bytes; last cell uses bit 0 of byte 1 only.
        assert!(matches!(
            handle(&mut session, &start_with_bits(3, 3, &[0, 8])),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn blocked_bits_rejects_invalid_encoding_and_wrong_size() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 2}));

        let mut bad = start_with_bits(8, 6, &[0]);
        bad["blockedBits"] = json!("!!!!");
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );

        // One byte short of ceil(48/8)=6.
        bad = start_with_bits(8, 6, &[0]);
        bad["blockedBits"] = json!(base64::engine::general_purpose::STANDARD.encode([0u8; 5]));
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );

        // Excess high bits in final byte must be zero (9 cells → rem=1).
        let mut raw = [0u8; 2];
        raw[1] = 0b0000_0010; // bit 1 set while only bit 0 is in-range
        bad = start_with_bits(3, 3, &[]);
        bad["blockedBits"] = json!(base64::engine::general_purpose::STANDARD.encode(raw));
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );

        // Both channels non-empty.
        bad = start_body();
        bad["blockedBits"] = json!(encode_blocked_bits(8, 6, &[0]));
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );

        // Failed bits start must not reset the live session.
        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 2, .. }
        ));
    }

    #[test]
    fn optional_surface_bits_accept_and_reject_without_clobber() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 2}));

        // Empty optional masks stay compatible (legacy start).
        let mut body = start_body();
        body["waterBits"] = json!("");
        body["voidBits"] = json!("");
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { tick: 0, .. }
        ));

        // Valid empty water/void bitmaps (all false) for 8x6.
        body = start_body();
        body["waterBits"] = json!(encode_blocked_bits(8, 6, &[]));
        body["voidBits"] = json!(encode_blocked_bits(8, 6, &[]));
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 1}));

        // Bad waterBits must not clobber the live session.
        let mut bad = start_body();
        bad["waterBits"] = json!("!!!!");
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );
        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 1, .. }
        ));

        // Wrong-sized voidBits likewise.
        bad = start_body();
        bad["voidBits"] = json!(base64::engine::general_purpose::STANDARD.encode([0u8; 5]));
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );
        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 1, .. }
        ));
    }

    #[test]
    fn blocked_bits_accepts_max_size_and_legacy_empty_bits() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["width"] = json!(2048);
        body["height"] = json!(2048);
        body["blocked"] = json!([]);
        body["blockedBits"] = json!(encode_blocked_bits(2048, 2048, &[]));
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 2047, "y": 2047, "hp": 240}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));

        // Legacy requests omit blockedBits; empty blocked still works.
        let mut legacy = start_body();
        legacy["blocked"] = json!([]);
        assert!(matches!(
            handle(&mut session, &legacy),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn start_accepts_thousand_cell_map() {
        let mut session = BattleSession::new();
        // 40×25 = 1000 cells.
        let mut body = start_body();
        body["width"] = json!(40);
        body["height"] = json!(25);
        body["blocked"] = json!([]);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 39, "y": 24, "hp": 240}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn start_accepts_four_hundred_plus_entities() {
        let mut session = BattleSession::new();
        let width = 32;
        let height = 32;
        let mut units = Vec::new();
        for i in 0..400 {
            let x = i % width;
            let y = i / width;
            let side = if i < 200 { 0 } else { 1 };
            units.push(json!({
                "id": i + 1,
                "side": side,
                "kind": 0,
                "x": x,
                "y": y,
                "hp": 100
            }));
        }
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": width,
            "height": height,
            "blocked": [],
            "units": units
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(units.len(), 400);
    }

    #[test]
    fn campaign_allows_single_side_and_ally_rejects_orders() {
        let mut session = BattleSession::new();

        // Without campaign, missing enemy is rejected.
        let mut missing_enemy = start_body();
        missing_enemy["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        assert_eq!(
            handle(&mut session, &missing_enemy),
            BattleResponse::error("invalid_units")
        );

        // Campaign may start with only the player side.
        let mut campaign = start_body();
        campaign["campaign"] = json!(true);
        campaign["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 3, "side": 2, "kind": 0, "x": 2, "y": 1, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut session, &campaign),
            BattleResponse::State { .. }
        ));

        // Ally side=2 is not player-owned and cannot be ordered or attacked.
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [3], "x": 3, "y": 1})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 3})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "stop", "ids": [3]})),
            BattleResponse::error("invalid_request")
        );

        // Normal start still rejects side=2.
        let mut ally_skirmish = start_body();
        ally_skirmish["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240},
            {"id": 3, "side": 2, "kind": 0, "x": 2, "y": 2, "hp": 100}
        ]);
        assert_eq!(
            handle(&mut session, &ally_skirmish),
            BattleResponse::error("invalid_units")
        );

        // Campaign may also start with only the enemy side.
        let mut enemy_only = start_body();
        enemy_only["campaign"] = json!(true);
        enemy_only["units"] = json!([
            {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240}
        ]);
        assert!(matches!(
            handle(&mut session, &enemy_only),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn map_health_uses_type_strength_without_intermediate_rounding() {
        let cases = [
            (0, 1, 0),
            (1, 1, 2),
            (24, 37, 70),
            (254, 396, 744),
            (255, 400, 747),
            (256, 400, 750),
        ];
        for (fraction, tank, base) in cases {
            assert_eq!(map_hp(1, fraction, 400), tank);
            assert_eq!(map_hp(KIND_BASE, fraction, 750), base);
        }
        assert_eq!(map_hp(0, 24, 125), 11);
        assert_eq!(map_hp(1, 24, 150), 14);
        assert_eq!(map_hp(1, 0, 0), 0);
        assert_eq!(map_hp(1, 0, 2), 2);
        assert_eq!(map_hp(KIND_BASE, 128, i32::MAX), i32::MAX / 2);
    }

    #[test]
    fn mirage_mixed_group_sends_only_the_right_weapons_to_the_hidden_object() {
        for force in [false, true] {
            let mut session = BattleSession::new();
            let mut body = start_body();
            body["rules"] = rules_sections();
            body["rules"]["General"] = json!([
                ["DefaultMirageDisguises", "BUSH"],
                ["AttackCursorOnDisguise", "no"]
            ]);
            body["rules"]["VehicleTypes"] = json!([["0", "HTK"], ["1", "MASK"]]);
            body["rules"]["MASK"] = json!([
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["CanDisguise", "yes"],
                ["DisguiseWhenStill", "yes"],
                ["Primary", "none"]
            ]);
            body["rules"]["M1Carbine"]
                .as_array_mut()
                .unwrap()
                .push(json!(["TerrainFire", "yes"]));
            body["types"] = json!({"1":"E1", "2":"MASK", "3":"GACNST", "4":"HTK", "5":"MASK"});
            body["units"][1]["x"] = json!(5);
            body["units"][1]["y"] = json!(2);
            body["units"].as_array_mut().unwrap().extend([
                json!({"id":4, "side":0, "kind":1, "x":2, "y":1, "hp":210}),
                json!({"id":5, "side":0, "kind":1, "x":2, "y":3, "hp":210}),
            ]);
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            session.step(1, &[]);
            assert!(!session.can_attack_terrain(&[4, 5], 5, 2, false));
            assert!(session.can_attack_terrain(&[5, 4, 1], 5, 2, false));
            assert!(matches!(
                session.dispatch(Request::AttackTerrain {
                    ids: vec![5, 4, 1],
                    x: 5,
                    y: 2,
                    force,
                }),
                BattleResponse::State { .. }
            ));
            assert_eq!(session.terrain_attack_endpoint(1), Some((5, 2, 0)));
            assert_eq!(session.terrain_attack_endpoint(4).is_some(), force);
            assert_eq!(session.terrain_attack_endpoint(5), None);
            assert!(matches!(
                session.player_order_target(5),
                Some(OrderTarget::Move { .. })
            ));
        }
    }

    #[test]
    fn mirage_visible_terrain_has_no_inspection_or_shroud_leak() {
        for attack in [true, false] {
            let mut session = BattleSession::new();
            let mut body = start_body();
            body["rules"] = rules_sections();
            body["rules"]["General"] = json!([
                ["DefaultMirageDisguises", "BUSH,BUSH"],
                ["InfantryBlinkDisguiseTime", "21"],
                ["AttackCursorOnDisguise", if attack { "yes" } else { "no" }]
            ]);
            body["rules"]["HTK"] = json!([
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["CanDisguise", "yes"],
                ["DisguiseWhenStill", "yes"],
                ["Primary", "none"]
            ]);
            body["types"] = json!({"1":"E1", "2":"HTK", "3":"GACNST"});
            body["units"][1]["x"] = json!(4);
            body["units"][1]["y"] = json!(1);
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            let BattleResponse::State { units, .. } = session.step(1, &[]) else {
                panic!("expected live scene")
            };
            let battle = session.battle.as_ref().unwrap();
            assert_eq!(battle.ability_globals().mirage_len, 2);
            assert_eq!(battle.terrain_disguise(2).unwrap().blink_ticks, 21);
            assert!(units.iter().all(|u| u.id != 2));
            assert_eq!(
                session.terrain_images().next(),
                Some(TerrainImage {
                    x: 4,
                    y: 1,
                    lift: 0,
                    type_id: "BUSH",
                })
            );
            assert!(!session.can_attack(&[1], 2));
            assert_eq!(session.can_attack_terrain(&[1], 4, 1, false), attack);
            assert!(session.can_attack_terrain(&[1], 4, 1, true));
            assert!(!session.can_attack_terrain(&[1], 5, 1, true));
            assert!(matches!(
                session.dispatch(Request::AttackTerrain {
                    ids: vec![1],
                    x: 4,
                    y: 1,
                    force: !attack,
                }),
                BattleResponse::State { .. }
            ));
            assert_eq!(session.terrain_attack_endpoint(1), Some((4, 1, 0)));
            session.vision = Some(VisionState::new(8, 6));
            assert!(session.terrain_images().next().is_none());
            assert!(!session.can_attack_terrain(&[1], 4, 1, true));
            assert_eq!(session.terrain_attack_endpoint(1), None);
        }
    }

    #[test]
    fn fire_slots_follow_the_profile_across_restarts_and_failed_starts() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["rules"]["AudioVisual"] = json!([["DamageFireTypes", "A, B,A"]]);
        body["rules"]["General"] = json!([["DamageFireTypes", "C"]]);
        for (id, expected) in [("ra2", vec!["A", "B", "A"]), ("yuri", vec!["C"])] {
            body["profileId"] = json!(id);
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            let mut clips = Vec::new();
            session.configure_damage_fires(
                |_, _| None,
                |name| {
                    clips.push(name.to_owned());
                    DamageFireClip::default()
                },
                |_| Vec::new(),
            );
            assert_eq!(clips, expected);
            body["profileId"] = json!("invalid");
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::Error { .. }
            ));
            assert!(session.damage_fire_types().eq(expected));
        }
    }

    #[test]
    fn rules_scale_hp_and_expose_type_metadata() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["types"] = json!({
            "1": "E1",
            "2": "HTK",
            "3": "GACNST"
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let e1 = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(e1.type_id.as_deref(), Some("E1"));
        assert_eq!(e1.max_hp, Some(125));
        assert_eq!(e1.sight, Some(5));
        assert_eq!(e1.hp, 125);

        let tank = units.iter().find(|u| u.id == 2).unwrap();
        assert_eq!(tank.type_id.as_deref(), Some("HTK"));
        assert_eq!(tank.max_hp, Some(300));
        assert_eq!(tank.hp, 300);

        let yard = units.iter().find(|u| u.id == 3).unwrap();
        assert_eq!(yard.type_id.as_deref(), Some("GACNST"));
        assert_eq!(yard.max_hp, Some(1000));
        assert_eq!(yard.hp, 1000);
        assert_eq!(yard.sight, Some(4));
    }

    #[test]
    fn rules_scale_partial_baseline_hp() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["types"] = json!({ "1": "E1" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 50},
            {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let e1 = units.iter().find(|u| u.id == 1).unwrap();
        // 50/100 * 125 = 62
        assert_eq!(e1.hp, 62);
        assert_eq!(e1.max_hp, Some(125));
        let unknown = units.iter().find(|u| u.id == 2).unwrap();
        assert_eq!(unknown.hp, 240);
        assert!(unknown.type_id.is_none());
        assert!(unknown.max_hp.is_none());
    }

    #[test]
    fn unknown_type_keeps_legacy_hp_without_metadata() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["types"] = json!({ "1": "MISSING" });
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let unit = units.iter().find(|u| u.id == 1).unwrap();
        assert_eq!(unit.hp, 100);
        assert_eq!(unit.type_id.as_deref(), Some("MISSING"));
        assert!(unit.max_hp.is_none());
        assert!(unit.sight.is_none());
    }

    #[test]
    fn campaign_scenario_reinforces_on_timer_with_stable_ids() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = rules_sections();
        body["scenario"] = scenario_timer_sections();
        body["types"] = json!({ "1": "E1" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, tick, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(units.len(), 1);

        // Events=1,47,0,1 → the first second ends on tick 15.
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        handle(&mut session, &json!({"op": "step", "ticks": 6}));
        let mid = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { units, tick, .. } = mid else {
            panic!("expected state, got {mid:?}");
        };
        assert_eq!(tick, 14);
        assert_eq!(units.len(), 1);

        // Tick 15 fires once.
        handle(&mut session, &json!({"op": "step", "ticks": 1}));
        let after = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { units, tick, .. } = after else {
            panic!("expected state, got {after:?}");
        };
        assert_eq!(tick, 15);
        let reinforcements: Vec<_> = units
            .iter()
            .filter(|u| u.id > 1 && u.type_id.as_deref() == Some("E1"))
            .collect();
        assert_eq!(reinforcements.len(), 2);
        assert_eq!(reinforcements[0].id, 2);
        assert_eq!(reinforcements[1].id, 3);
        assert_eq!(reinforcements[0].side, 1);
        assert_eq!(reinforcements[0].max_hp, Some(125));
        assert_eq!(reinforcements[0].hp, 125);

        // One-shot: further time does not repeat.
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let later = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { units, tick, .. } = later else {
            panic!("expected state, got {later:?}");
        };
        assert_eq!(tick, 23);
        assert_eq!(
            units
                .iter()
                .filter(|u| u.id > 1 && u.type_id.as_deref() == Some("E1"))
                .count(),
            2
        );
    }

    #[test]
    fn verses_missing_default_full_and_explicit_zero_kept() {
        assert_eq!(verses_array(&[]), [1000; VERSE_SLOTS]);
        let mut expected = [1000; VERSE_SLOTS];
        expected[0] = 500;
        expected[1] = 0;
        expected[2] = 250;
        assert_eq!(verses_array(&[500, 0, 250]), expected);

        // Weapon with empty Verses still configures non-zero verses so damage applies.
        let techno = Techno {
            construction: None,
            burst_tail: Box::default(),
            id: "E1".into(),
            index: 0,
            kind: 0,
            strength: 125,
            speed: 4,
            sight: 5,
            cost: 0,
            power: 0,
            image: String::new(),
            owner: Vec::new(),
            prerequisites: Vec::new(),
            armor: "none".into(),
            primary: Some(crate::rules::Weapon {
                radiation: None,
                flak_scatter_256: 0,
                damage: 25,
                range_256: 5 * 256,
                rof: 20,
                warhead: String::new(),
                verses: Vec::new(),
                targets: 1,
                ballistics: rera21_sim::battle::Ballistics::default(),
                guided: false,
                omni: false,
            }),
            secondary: None,
            harvester: false,
            refinery: false,
            factory: String::new(),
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
            special: rera21_sim::battle::Special::default(),
            spin: None,
            quarters: Default::default(),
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
            search: Default::default(),
            threat_posed: None,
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
        };
        let spec = techno_to_spec(&techno);
        assert_eq!(spec.damage, 25);
        assert_eq!(spec.verses, [1000; VERSE_SLOTS]);
        assert_eq!(spec.targets, 1);
        assert!(spec.secondary.is_none());
    }

    fn sample_weapon(targets: u8, damage: i32, range_256: i32, rof: u16) -> crate::rules::Weapon {
        crate::rules::Weapon {
            radiation: None,
            flak_scatter_256: 0,
            damage,
            range_256,
            rof,
            warhead: String::new(),
            verses: vec![1000; VERSE_SLOTS],
            targets,
            ballistics: rera21_sim::battle::Ballistics::default(),
            guided: false,
            omni: false,
        }
    }

    fn sample_techno(
        primary: Option<crate::rules::Weapon>,
        secondary: Option<crate::rules::Weapon>,
    ) -> Techno {
        let promoted = primary.is_none() && secondary.is_some();
        let mut naval = NavalProfile::default();
        naval.promoted = promoted;
        Techno {
            construction: None,
            burst_tail: Box::default(),
            id: "UNIT".into(),
            index: 0,
            kind: 1,
            strength: 300,
            speed: 6,
            sight: 6,
            cost: 0,
            power: 0,
            image: String::new(),
            owner: Vec::new(),
            prerequisites: Vec::new(),
            armor: "heavy".into(),
            primary,
            secondary,
            harvester: false,
            refinery: false,
            factory: String::new(),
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
            special: rera21_sim::battle::Special::default(),
            spin: None,
            quarters: Default::default(),
            naval,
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
            search: Default::default(),
            threat_posed: None,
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

    #[test]
    fn techno_to_spec_binds_targets_and_secondary() {
        let techno = sample_techno(
            Some(sample_weapon(1, 40, 4 * 256, 40)),
            Some(sample_weapon(2, 25, 8 * 256, 15)),
        );
        let spec = techno_to_spec(&techno);
        assert_eq!(spec.targets, 1);
        assert_eq!(spec.damage, 40);
        assert_eq!(spec.range_256, 4 * 256);
        assert_eq!(spec.rof, 40);
        let secondary = spec.secondary.expect("secondary bound");
        assert_eq!(secondary.targets, 2);
        assert_eq!(secondary.damage, 25);
        assert_eq!(secondary.range_256, 8 * 256);
        assert_eq!(secondary.rof, 15);
    }

    #[test]
    fn techno_to_spec_promotes_lone_secondary_without_duplicating() {
        let techno = sample_techno(None, Some(sample_weapon(2, 30, 6 * 256, 20)));
        assert!(techno.naval.promoted);
        let spec = techno_to_spec(&techno);
        assert_eq!(spec.targets, 2);
        assert_eq!(spec.damage, 30);
        assert_eq!(spec.range_256, 6 * 256);
        assert_eq!(spec.rof, 20);
        assert!(spec.secondary.is_none());
    }

    #[test]
    fn configuring_a_new_type_replaces_air_range_without_changing_the_weapon() {
        let mut battle = Battle::new(
            16,
            4,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    kind: 1,
                    x: 1,
                    y: 1,
                    hp: 200,
                },
                Unit {
                    id: 2,
                    side: 1,
                    kind: 1,
                    x: 9,
                    y: 1,
                    hp: 200,
                },
            ],
            vec![false; 64],
        );
        assert!(battle.set_mobility(2, rera21_sim::battle::MOBILITY_FLY));
        let mut techno = sample_techno(Some(sample_weapon(3, 25, 6 * 256, 50)), None);
        techno.air_range_bonus_256 = 4 * 256;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert!(battle.in_attack_range(0, 1, 8));
        techno.air_range_bonus_256 = 0;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert!(!battle.in_attack_range(0, 1, 8));
    }

    #[test]
    fn configure_techno_binds_naval_profile() {
        let mut battle = Battle::new(
            4,
            4,
            vec![Unit {
                id: 1,
                side: 0,
                x: 1,
                y: 1,
                hp: 100,
                kind: 0,
            }],
            vec![false; 16],
        );
        let mut techno = sample_techno(
            Some(sample_weapon(1, 25, 5 * 256, 20)),
            Some(sample_weapon(1, 55, 5 * 256, 40)),
        );
        {
            let mut naval = NavalProfile::default();
            naval.land = 2;
            naval.sea = 4;
            naval.floats = true;
            naval.naval = true;
            techno.naval = naval;
        }
        assert!(configure_techno(&mut battle, 1, &techno));
        assert!(!configure_techno(&mut battle, 99, &techno));
    }

    #[test]
    fn configure_techno_binds_turret_guided_omni_and_skips_without() {
        let mut battle = Battle::new(
            4,
            4,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 1,
                    y: 1,
                    hp: 240,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 0,
                    x: 2,
                    y: 1,
                    hp: 240,
                    kind: 1,
                },
            ],
            vec![false; 16],
        );
        let mut gun = sample_weapon(1, 25, 5 * 256, 20);
        gun.guided = false;
        gun.omni = false;
        let mut missile = sample_weapon(1, 40, 6 * 256, 30);
        missile.guided = true;
        missile.omni = true;
        let mut turreted = sample_techno(Some(gun), Some(missile.clone()));
        turreted.turret = Some(360);
        turreted.body_turn = Some(360);
        assert!(configure_techno(&mut battle, 1, &turreted));
        // Map raw 64 is east → 270° after map-forward (owned in sim); no extra remap here.
        assert!(battle.seed_turret(1, 64));
        assert_eq!(battle.turret_yaw32(1), Some(270 * 32));

        let mut plain = sample_techno(Some(sample_weapon(1, 25, 5 * 256, 20)), None);
        plain.body_turn = Some(0);
        assert!(plain.turret.is_none());
        assert!(configure_techno(&mut battle, 2, &plain));
        assert!(!battle.seed_turret(2, 0));
        assert_eq!(battle.turret_yaw32(2), None);
        assert!(battle.seed_body_yaw(2, 128));
        assert_eq!(
            battle.scripted_body_yaw32(2),
            None,
            "seed alone is not scripted"
        );

        // Lone secondary promotes into primary guided/omni slot.
        let mut only_sec = sample_techno(None, Some(missile));
        only_sec.turret = Some(180);
        only_sec.body_turn = Some(180);
        assert!(only_sec.naval.promoted);
        assert!(configure_techno(&mut battle, 1, &only_sec));
        assert!(battle.seed_turret(1, 0));
        assert_eq!(battle.turret_yaw32(1), Some(0));
    }

    #[test]
    fn barred_type_skips_acquire_allows_attack_and_capture() {
        // Armed player base must not auto-hit a barred neighbor.
        let mut battle = Battle::new(
            4,
            1,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    kind: KIND_BASE,
                    x: 0,
                    y: 0,
                    hp: 400,
                },
                Unit {
                    id: 2,
                    side: 1,
                    kind: KIND_BASE,
                    x: 1,
                    y: 0,
                    hp: 400,
                },
            ],
            vec![false; 4],
        );
        let mut gun = sample_techno(Some(sample_weapon(1, 25, 5 * 256, 8)), None);
        gun.kind = KIND_BASE;
        let mut mark = sample_techno(None, None);
        mark.kind = KIND_BASE;
        mark.search.barred = true;
        assert!(configure_techno(&mut battle, 1, &gun));
        assert!(configure_techno(&mut battle, 2, &mark));
        for _ in 0..40 {
            battle.tick();
        }
        assert_eq!(battle.units().iter().find(|u| u.id == 2).unwrap().hp, 400);
        battle.attack(&[1], 2);
        for _ in 0..40 {
            battle.tick();
        }
        assert!(battle.units().iter().find(|u| u.id == 2).unwrap().hp < 400);

        // Engineer capture still consumes a barred capturable building.
        let mut battle = Battle::new(
            4,
            1,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    kind: 0,
                    x: 0,
                    y: 0,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: 1,
                    kind: KIND_BASE,
                    x: 1,
                    y: 0,
                    hp: 400,
                },
            ],
            vec![false; 4],
        );
        let mut eng = sample_techno(None, None);
        eng.special.engineer = true;
        let mut cap = sample_techno(None, None);
        cap.kind = KIND_BASE;
        cap.search.barred = true;
        cap.special.capturable = true;
        assert!(configure_techno(&mut battle, 1, &eng));
        assert!(configure_techno(&mut battle, 2, &cap));
        assert!(battle.capture(1, 2));
        for _ in 0..8 {
            battle.tick();
        }
        let owned = battle.units().iter().find(|u| u.id == 2).unwrap();
        assert_eq!(owned.side, 0);
        assert!(owned.hp > 0);
    }

    #[test]
    fn flak_scatter_follows_the_bound_slot_and_clears_on_transform() {
        let unit = Unit {
            id: 1,
            side: 0,
            kind: 1,
            x: 0,
            y: 0,
            hp: 300,
        };
        let mut battle = Battle::new(4, 1, vec![unit], vec![false; 4]);
        let mut techno = sample_techno(
            Some(sample_weapon(1, 20, 5 * 256, 15)),
            Some(sample_weapon(2, 40, 12 * 256, 20)),
        );
        techno.secondary.as_mut().unwrap().flak_scatter_256 = 512;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert_eq!(battle.impact_profile(1, 0).flak_scatter_256, 0);
        assert_eq!(battle.impact_profile(1, 1).flak_scatter_256, 512);
        techno.primary = None;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert_eq!(battle.impact_profile(1, 0).flak_scatter_256, 512);
        assert_eq!(battle.impact_profile(1, 1).flak_scatter_256, 0);
        techno.secondary.as_mut().unwrap().flak_scatter_256 = 0;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert_eq!(battle.impact_profile(1, 0).flak_scatter_256, 0);
    }

    #[test]
    fn configure_techno_binds_weapon_rad_hit_impact() {
        let mut battle = Battle::new(
            4,
            1,
            vec![Unit {
                id: 1,
                side: 0,
                kind: 1,
                x: 0,
                y: 0,
                hp: 300,
            }],
            vec![true; 4],
        );
        use crate::rules::RadHitSpec;
        let mut techno = sample_techno(
            Some(sample_weapon(1, 20, 5 * 256, 15)),
            Some(sample_weapon(1, 10, 4 * 256, 20)),
        );
        techno.primary.as_mut().unwrap().radiation = Some(RadHitSpec {
            level: 80,
            radius_256: 768,
        });
        techno.secondary.as_mut().unwrap().radiation = Some(RadHitSpec {
            level: 40,
            radius_256: 512,
        });
        assert!(configure_techno(&mut battle, 1, &techno));
        let primary = battle.impact_profile(1, 0);
        assert_eq!(primary.rad_level, 80);
        assert_eq!(primary.rad_radius_256, 768);
        let secondary = battle.impact_profile(1, 1);
        assert_eq!(secondary.rad_level, 40);
        assert_eq!(secondary.rad_radius_256, 512);
        // A lone secondary moves to slot zero on transformation.
        techno.primary = None;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert_eq!(battle.impact_profile(1, 0).rad_level, 40);
        assert_eq!(battle.impact_profile(1, 1).rad_level, 0);
        techno.secondary.as_mut().unwrap().radiation = None;
        assert!(configure_techno(&mut battle, 1, &techno));
        assert_eq!(battle.impact_profile(1, 0).rad_level, 0);
        assert_eq!(battle.impact_profile(1, 1).rad_radius_256, 0);
    }

    fn vehicle_loss_map() -> serde_json::Value {
        json!({
            "op": "start", "profileId": "ra2", "width": 8, "height": 4, "blocked": [],
            "rules": {
                "InfantryTypes": [["0", "GUNNER"]],
                "VehicleTypes": [["0", "HULL"]],
                "GUNNER": [["Strength", "200"], ["Sight", "7"], ["Primary", "Cannon"]],
                "HULL": [["Strength", "20"], ["Sight", "2"], ["Explosion", "Blast"]],
                "Cannon": [["Damage", "100"], ["Range", "6"], ["ROF", "80"],
                           ["Projectile", "Shell"], ["Warhead", "Payload"]],
                "Shell": [["Arcing", "no"]],
                "Payload": [["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
            },
            "types": {"1": "GUNNER", "2": "HULL", "3": "HULL"},
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": 3, "y": 1, "hp": 20},
                {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 3, "hp": 20}
            ]
        })
    }

    #[test]
    fn a_batched_building_loss_keeps_its_type_and_center_after_culling() {
        let mut start = vehicle_loss_map();
        start["rules"]["BuildingTypes"] = json!([["0", "WORKSHOP"]]);
        start["rules"]["WORKSHOP"] =
            json!([["Strength", "20"], ["Explosion", "Blast"], ["Sight", "2"]]);
        start["units"][1]["kind"] = json!(2);
        start["types"]["2"] = json!("WORKSHOP");
        start["foundations"] = json!({"2":[3,2]});
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        session.configure_combat_losses(|name, _| {
            if name == "WORKSHOP" {
                debris::Profile {
                    explosions: 1,
                    explosions_ticks: vec![24],
                    ..Default::default()
                }
            } else {
                debris::Profile::default()
            }
        });
        handle(&mut session, &json!({"op":"attack", "ids":[1], "target":2}));
        let response = handle(&mut session, &json!({"op":"step", "ticks":8}));
        let BattleResponse::State { units, .. } = response else {
            panic!()
        };
        assert!(!units.iter().any(|u| u.id == 2));
        let mut deaths = session.drain_combat_effects();
        let (event, kind, loss) = deaths.next().unwrap();
        assert_eq!(event.kind, CombatVisualKind::BuildingDeath);
        assert_eq!(event.footprint, (3, 2));
        assert_eq!(kind.as_deref(), Some("WORKSHOP"));
        let loss = loss.unwrap();
        assert_eq!(&loss.origin[..2], &[4 * 256, 256 + 128]);
        assert_eq!(loss.explosion, Some(0));
        assert!(deaths.next().is_none());
    }

    #[test]
    fn fragment_trails_landing_and_marks_are_independent_of_presentation_batches() {
        let start = vehicle_loss_map();
        let run = |steps: &[u32]| {
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &start),
                BattleResponse::State { .. }
            ));
            let effect = |name: &[u8]| {
                let mut e = debris::Effect {
                    ticks: 9,
                    ..Default::default()
                };
                e.name[..name.len()].copy_from_slice(name);
                e
            };
            session.configure_vehicle_losses(|_, _| debris::Profile {
                min: 1,
                max: 2,
                pieces: vec![debris::Launch {
                    horizontal: 0,
                    vertical: (0, 0),
                    spin: (0, 0),
                    voxel: false,
                    delay: (1, 1),
                }],
                materials: vec![debris::Material {
                    interval: 2,
                    trailer: effect(b"TRAIL"),
                    expire: effect(b"CONTACT"),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let mut marks = GroundMarks::new(
                8,
                vec![true; 32],
                vec![FieldSmudge {
                    x: 0,
                    y: 0,
                    kind: 4,
                    width: 1,
                    height: 1,
                    crater: false,
                    burn: true,
                }],
            );
            marks.animation(
                "CONTACT",
                GroundEffect {
                    scorch: true,
                    delay: 4,
                    ..Default::default()
                },
            );
            session.configure_ground_marks(marks);
            let order = json!({"op": "attack", "ids": [1], "target": 2});
            assert!(matches!(
                handle(&mut session, &order),
                BattleResponse::State { .. }
            ));
            let mut events = Vec::new();
            let mut effects = Vec::new();
            let mut now = 0;
            for &n in steps {
                now += n;
                let state = handle(&mut session, &json!({"op":"step", "ticks": n}));
                assert!(matches!(state, BattleResponse::State { tick, .. } if tick == now));
                events.extend(session.drain_combat_effects());
                effects.extend(session.drain_fragment_effects());
                assert_eq!(session.drain_fragment_effects().count(), 0);
            }
            assert_eq!(events.len(), 1);
            let loss = events[0].2.as_ref().unwrap();
            assert_eq!(loss.pieces.len(), 1);
            assert!(session.fragment_sample(loss.first_piece_id).is_none());
            assert!(effects.iter().any(|e| e.name == effect(b"TRAIL").name));
            let contact = effects.last().unwrap();
            assert!(contact.on_ground && contact.name == effect(b"CONTACT").name);
            assert_eq!(contact.position, [768, 256, 0]);
            let marks = session.ground_marks().to_vec();
            assert_eq!(marks.len(), 1);
            assert_eq!((marks[0].x, marks[0].y, marks[0].kind), (3, 1, 4));
            (events, effects, marks)
        };
        assert_eq!(run(&[1; 16]), run(&[3, 5, 8]));
    }

    #[test]
    fn a_batched_vehicle_loss_keeps_its_type_after_removal_and_drains_once() {
        let mut session = BattleSession::new();
        let start = vehicle_loss_map();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        let order = json!({"op": "attack", "ids": [1], "target": 2});
        assert!(matches!(
            handle(&mut session, &order),
            BattleResponse::State { .. }
        ));
        let state = handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let BattleResponse::State { units, tick, .. } = state else {
            panic!()
        };
        assert!(!units.iter().any(|u| u.id == 2));
        let events: Vec<_> = session.drain_combat_visuals().collect();
        assert_eq!(events.len(), 1);
        let (event, name) = &events[0];
        assert_eq!(event.kind, CombatVisualKind::VehicleDeath);
        assert_eq!(name.as_deref(), Some("HULL"));
        assert!(event.tick < tick);
        assert_eq!((event.target, event.x, event.y), (2, 3, 1));
        assert!(session.drain_combat_visuals().next().is_none());
    }

    #[test]
    fn renewed_battle_uses_current_impact_rules_for_instant_and_delayed_fire() {
        let mut session = BattleSession::new();
        for (arc, bright, anim, expected, light) in [
            ("no", "yes", "TINY,SMALL,MED", "MED", Some(21u8)),
            ("yes", "no", "DUST,SPARK", "SPARK", None),
        ] {
            let body = json!({
                "op": "start", "profileId": "ra2", "width": 8, "height": 4, "blocked": [],
                "rules": {
                    "InfantryTypes": [["0", "GUNNER"], ["1", "MARK"]],
                    "GUNNER": [["Strength", "200"], ["Sight", "7"], ["Primary", "Cannon"]],
                    "MARK": [["Strength", "400"], ["Sight", "2"]],
                    "Cannon": [["Damage", "65"], ["Range", "6"], ["ROF", "80"],
                               ["Projectile", "Shell"], ["Warhead", "Payload"], ["Bright", "yes"]],
                    "Shell": [["Arcing", arc]],
                    "Payload": [["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"],
                                ["AnimList", anim], ["Bright", bright]]
                },
                "types": { "1": "GUNNER", "2": "MARK" },
                "units": [
                    {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                    {"id": 2, "side": 1, "kind": 0, "x": 3, "y": 1, "hp": 100}
                ]
            });
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            let order = json!({"op": "attack", "ids": [1], "target": 2});
            assert!(matches!(
                handle(&mut session, &order),
                BattleResponse::State { .. }
            ));
            let mut shots = Vec::new();
            let mut impacts = Vec::new();
            for _ in 0..4 {
                let BattleResponse::State {
                    shots: launches,
                    impacts: contacts,
                    ..
                } = handle(&mut session, &json!({"op": "step", "ticks": 4}))
                else {
                    panic!("expected a running battle");
                };
                shots.extend(*launches);
                if let Some(rows) = contacts {
                    impacts.extend(*rows);
                }
            }
            assert_eq!(shots.len(), 1);
            assert_eq!(impacts.len(), 1);
            assert_eq!(shots[0].anim, expected);
            assert_eq!(shots[0].impact_light, None);
            assert_eq!(shots[0].flight > 0, arc == "yes");
            assert_eq!(impacts[0].tick, shots[0].tick + u32::from(shots[0].flight));
            assert_eq!(impacts[0].anim, expected);
            assert_eq!(impacts[0].impact_light, light);
            let json = serde_json::to_value(&impacts[0]).unwrap();
            assert_eq!(
                json.get("impact_light").and_then(|n| n.as_u64()),
                light.map(u64::from)
            );
        }
    }

    #[test]
    fn guard_range_limits_auto_fire_explicit_attack_still_hits() {
        // GuardRange=3 with weapon Range=8: Chebyshev 5 stays in weapon range but
        // outside auto-acquire; idle ticks must not damage; explicit attack may.
        let rules = json!({
            "InfantryTypes": [["0", "GUNNER"], ["1", "MARK"]],
            "GUNNER": [
                ["Strength", "200"],
                ["Speed", "0"],
                ["Sight", "8"],
                ["Armor", "none"],
                ["Primary", "LongGun"],
                ["GuardRange", "3"]
            ],
            "MARK": [
                ["Strength", "400"],
                ["Speed", "0"],
                ["Sight", "2"],
                ["Armor", "none"],
                ["Primary", "none"]
            ],
            "LongGun": [
                ["Damage", "25"],
                ["Range", "8"],
                ["ROF", "8"],
                ["Warhead", "SA"]
            ],
            "SA": [["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]]
        });
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 4,
            "blocked": [],
            "rules": rules,
            "types": { "1": "GUNNER", "2": "MARK" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100},
                {"id": 2, "side": 1, "kind": 0, "x": 5, "y": 0, "hp": 100}
            ]
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State { mut tick, .. } = started else {
            panic!("expected state after start");
        };
        for _ in 0..5 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 8}));
            let BattleResponse::State { tick: next, .. } = stepped else {
                panic!("expected state after idle step");
            };
            assert!(next > tick, "idle step must advance tick");
            tick = next;
        }
        let BattleResponse::State { units, .. } = handle(&mut session, &json!({"op": "state"}))
        else {
            panic!("expected state after idle");
        };
        let mark = units.iter().find(|u| u.id == 2).expect("mark present");
        assert_eq!(
            mark.hp, 400,
            "auto-acquire must not fire at dist 5 with GuardRange 3"
        );

        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 2})
            ),
            BattleResponse::State { .. }
        ));
        for _ in 0..5 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 8}));
            let BattleResponse::State { tick: next, .. } = stepped else {
                panic!("expected state after attack step");
            };
            assert!(next > tick, "attack step must advance tick");
            tick = next;
        }
        let BattleResponse::State { units, .. } = handle(&mut session, &json!({"op": "state"}))
        else {
            panic!("expected state after attack");
        };
        let mark = units.iter().find(|u| u.id == 2).expect("mark present");
        assert!(
            mark.hp < 400,
            "explicit attack must still damage within weapon range"
        );
    }

    #[test]
    fn unsellable_blocks_player_sell_script_still_sells() {
        let rules = json!({
            "InfantryTypes": [["0", "E1"]],
            "BuildingTypes": [["0", "PROP"]],
            "E1": [
                ["Strength", "100"],
                ["Speed", "4"],
                ["Sight", "5"]
            ],
            "PROP": [
                ["Strength", "200"],
                ["Cost", "400"],
                ["Sight", "2"],
                ["Unsellable", "yes"],
                ["Insignificant", "yes"]
            ]
        });
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "rules": rules,
            "types": { "1": "E1", "2": "E1", "3": "PROP" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100},
                {"id": 3, "side": 0, "kind": 2, "x": 3, "y": 2, "hp": 200}
            ]
        });
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(&mut session, &json!({"op": "sell", "id": 3})),
            BattleResponse::error("invalid_request")
        );
        let BattleResponse::State { units, .. } = handle(&mut session, &json!({"op": "state"}))
        else {
            panic!("expected state");
        };
        assert!(units.iter().any(|u| u.id == 3 && u.hp > 0));

        // Campaign action 60 sells the same unsellable id via scenario_sell.
        let mut session = BattleSession::new();
        let mut campaign = body;
        campaign["campaign"] = json!(true);
        campaign["objectTags"] = json!({ "3": "tagSell" });
        campaign["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
            "Houses": [["0", "Greece"], ["1", "Soviets"]],
            "Tags": [["tagSell", "0,Sell,sellTrig"]],
            "Triggers": [["sellTrig", "Greece,<none>,Sell,0,1,1,1,0"]],
            "Events": [["sellTrig", "1,8,0,0"]],
            "Actions": [["sellTrig", "1,60,0,0,0,0,0,0,A"]]
        });
        let BattleResponse::State { units, .. } = handle(&mut session, &campaign) else {
            panic!("expected campaign state");
        };
        assert!(!units.iter().any(|u| u.id == 3 && u.hp > 0));
    }

    #[test]
    fn techno_to_spec_unarmed_targets_zero() {
        let techno = sample_techno(None, None);
        let spec = techno_to_spec(&techno);
        assert_eq!(spec.targets, 0);
        assert_eq!(spec.damage, 0);
        assert_eq!(spec.range_256, 0);
        assert!(spec.secondary.is_none());
    }

    #[test]
    fn first_production_catalog_respects_house_level_and_country() {
        for (campaign, level) in [(true, 8), (true, 10), (false, 8), (false, 10)] {
            let mut body = start_body();
            body["rules"] = rules_sections();
            body["rules"]["VehicleTypes"] = json!([["0", "HTK"], ["1", "HEAVY"], ["2", "LIGHT"]]);
            for (name, tech) in [("LIGHT", 8), ("HEAVY", 10)] {
                body["rules"][name] = json!([
                    ["Owner", "Americans,French"],
                    ["RequiredHouses", "Americans"],
                    ["Cost", "1000"],
                    ["TechLevel", tech.to_string()]
                ]);
            }
            if campaign {
                body["campaign"] = json!(true);
                body["scenario"] = json!({
                    "Basic": [["Player", "West"]],
                    "West": [["Country", "Americans"], ["TechLevel", level.to_string()]],
                    "Houses": [["0", "West"]]
                });
            } else {
                body["playerCountry"] = json!("Americans");
                body["rules"]["MultiplayerDialogSettings"] =
                    json!([["TechLevel", level.to_string()]]);
            }
            let response = handle(&mut BattleSession::new(), &body);
            let BattleResponse::State { catalog, .. } = response else {
                panic!("start failed")
            };
            let has = |name: &str| catalog.iter().any(|c| c.type_id.eq_ignore_ascii_case(name));
            assert!(has("LIGHT"), "{campaign} {level}");
            assert_eq!(has("HEAVY"), level >= 10, "{campaign} {level}");
        }
    }

    #[test]
    fn infiltration_updates_already_visible_cards_per_factory() {
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["types"] = json!({"1":"E1","2":"HTK","3":"GACNST"});
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(!session.veteran_cameo("E1"));
        session.factory.add_veteran_type(1);
        assert!(session.veteran_cameo("E1"));
        assert!(!session.veteran_cameo("HTK"));
        session.factory.add_veteran_type(2);
        assert!(session.veteran_cameo("HTK"));
        assert!(!session.veteran_cameo("GACNST"));
        assert!(!session.veteran_cameo("unknown"));
        assert_eq!(session.unit_rank(1), 0);
    }

    #[test]
    fn factory_rank_is_idempotent_and_preserves_an_equipped_unit() {
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["types"] = json!({"1":"E1","2":"HTK","3":"GACNST"});
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        let b = session.battle.as_mut().unwrap();
        let rules = session.rules.as_ref().unwrap();
        let inf = rules.get("E1").unwrap();
        let inf_bit = factory::veteran_bit_for_factory_kind(1).unwrap();
        let veh_bit = factory::veteran_bit_for_factory_kind(2).unwrap();
        let before = b.units().to_vec();
        factory::promote_if_veteran(b, rules, inf, 1, veh_bit);
        assert_eq!(
            b.veteran_level(1),
            Some(rera21_sim::battle::VeteranLevel::None)
        );
        for _ in 0..2 {
            factory::promote_if_veteran(b, rules, inf, 1, inf_bit);
            assert_eq!(
                b.veteran_level(1),
                Some(rera21_sim::battle::VeteranLevel::Veteran)
            );
        }
        assert_eq!(before, b.units());
        assert_eq!(b.elite_promotion_tick(1), None);
    }

    #[test]
    fn scenario_rank_and_house_lists_are_independent_and_silent() {
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["rules"]["Countries"] = json!([["0", "North"], ["1", "South"]]);
        body["rules"]["North"] = json!([["Side", "GDI"], ["VeteranInfantry", "E1"]]);
        body["rules"]["South"] = json!([["Side", "Nod"], ["VeteranUnits", "HTK"]]);
        body["types"] = json!({"1":"E1","2":"HTK","3":"GACNST"});
        for (country, map, expected) in [
            ("North", json!([]), [1, 0]),
            ("South", json!([]), [0, 0]),
            ("South", json!([[1, 125], [2, 200]]), [1, 2]),
        ] {
            body["playerCountry"] = json!(country);
            body["mapVeterancy"] = map;
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            assert_eq!([session.unit_rank(1), session.unit_rank(2)], expected);
            assert_eq!(session.unit_rank(3), 0);
            assert!(
                session
                    .drain_combat_effects()
                    .all(|(e, _, _)| { !matches!(e.kind, CombatVisualKind::Promoted { .. }) })
            );
        }
    }

    #[test]
    fn skirmish_country_is_applied_before_the_first_catalog() {
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["rules"]["BuildingTypes"] = json!([["0", "GACNST"], ["1", "AMRADR"], ["2", "GAAIRC"]]);
        body["rules"]["GACNST"] = json!([["Factory", "BuildingType"], ["Strength", "1000"]]);
        body["rules"]["AMRADR"] = json!([
            ["Owner", "Americans,French"],
            ["RequiredHouses", "Americans"],
            ["Cost", "1000"],
            ["TechLevel", "3"]
        ]);
        body["rules"]["GAAIRC"] = json!([
            ["Owner", "Americans,French"],
            ["ForbiddenHouses", "Americans"],
            ["Cost", "1000"],
            ["TechLevel", "3"]
        ]);
        for (country, expected, hidden) in [
            ("Americans", "AMRADR", "GAAIRC"),
            ("French", "GAAIRC", "AMRADR"),
        ] {
            let mut session = BattleSession::new();
            body["playerCountry"] = json!(country);
            let BattleResponse::State { catalog, .. } = handle(&mut session, &body) else {
                panic!("invalid opening")
            };
            assert!(
                catalog
                    .iter()
                    .any(|c| c.type_id.eq_ignore_ascii_case(expected))
            );
            assert!(
                !catalog
                    .iter()
                    .any(|c| c.type_id.eq_ignore_ascii_case(hidden))
            );
        }
    }

    #[test]
    fn skirmish_ai_with_rules_starts_without_error() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = rules_sections();
        body["skirmishAi"] = json!(true);
        body["types"] = json!({ "1": "E1", "2": "HTK", "3": "GACNST" });
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));

        // Campaign must not enable base AI even with skirmishAi + rules.
        let mut campaign = start_body();
        campaign["campaign"] = json!(true);
        campaign["rules"] = rules_sections();
        campaign["skirmishAi"] = json!(true);
        campaign["types"] = json!({ "1": "E1" });
        campaign["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut session, &campaign),
            BattleResponse::State { .. }
        ));

        // Legacy no-rules start stays compatible with skirmishAi ignored for base AI.
        let mut legacy = start_body();
        legacy["skirmishAi"] = json!(true);
        assert!(matches!(
            handle(&mut session, &legacy),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn spawn_arrivals_limits_huge_count_skips_taken_ids_and_stops_when_full() {
        let mut battle = Battle::new(
            4,
            4,
            vec![Unit {
                id: 1,
                side: 0,
                x: 0,
                y: 0,
                hp: 100,
                kind: 0,
            }],
            vec![false; 16],
        );
        let mut unit_meta = HashMap::new();
        unit_meta.insert(1, UnitMeta::default());
        // Pretend id 2 is reserved so spawn must skip it.
        unit_meta.insert(2, UnitMeta::default());
        let mut next_id = 2;
        spawn_arrivals(
            &mut battle,
            None,
            &mut unit_meta,
            &mut next_id,
            None,
            None,
            &mut support::Support::default(),
            vec![Arrival {
                type_id: "E1".into(),
                owner: "Soviets".into(),
                side: 1,
                x: 1,
                y: 1,
                count: u16::MAX,
                heading: 0,
                group: 0,
                airlift: None,
            }],
        );
        // Map has 16 cells; one occupied → at most 15 new units, never overwrite id 1/2.
        assert!(battle.units().len() <= 16);
        assert!(battle.units().iter().any(|u| u.id == 1));
        assert!(battle.units().iter().all(|u| u.id != 2));
        assert!(unit_meta.contains_key(&1));
        let spawned: Vec<_> = battle.units().iter().filter(|u| u.id > 1).collect();
        assert!(!spawned.is_empty());
        assert!(spawned.iter().all(|u| u.id >= 3));
        assert!(battle.units().len() < 1 + usize::from(u16::MAX));
    }

    #[test]
    fn invalid_rules_payload_does_not_clobber_live_session() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 2}));

        let mut bad = start_body();
        bad["rules"] = json!("not-sections");
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_request")
        );
        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 2, .. }
        ));
    }

    #[test]
    fn legacy_start_without_rules_or_scenario_stays_compatible() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_body());
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(units.len(), 3);
        assert_eq!(units.iter().find(|u| u.id == 1).unwrap().hp, 100);
        assert_eq!(units.iter().find(|u| u.id == 2).unwrap().hp, 240);
        assert_eq!(units.iter().find(|u| u.id == 3).unwrap().hp, 800);
        assert!(
            units
                .iter()
                .all(|u| u.type_id.is_none() && u.max_hp.is_none())
        );
    }

    #[test]
    fn scale_hp_helpers_match_baseline_targets() {
        assert_eq!(scale_hp(100, 0, 125), 125);
        assert_eq!(scale_hp(50, 0, 125), 62);
        assert_eq!(scale_hp(240, 1, 300), 300);
        assert_eq!(scale_hp(800, 2, 1000), 1000);
        assert_eq!(armor_index("heavy"), 5);
        assert_eq!(armor_index("none"), 0);
        assert_eq!(armor_index("special_1"), 9);
    }

    /// WinnerIs / LoserIs house id sits in action params[1].
    fn win_lose_action(kind: u32, house_id: u32) -> String {
        format!("1,{kind},0,{house_id},0,0,0,0,A")
    }

    fn campaign_end_scenario(
        win_kind: u32,
        house_id: u32,
        reinforce_at_seconds: u32,
    ) -> serde_json::Value {
        json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"], ["Credits", "10"]],
            "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
            "Houses": [["0", "Greece"], ["1", "Soviets"]],
            "Waypoints": [["0", "2003"]],
            "TaskForces": [["0", "tf1"]],
            "tf1": [["0", "2,E1"]],
            "TeamTypes": [["0", "team1"]],
            "team1": [
                ["House", "Soviets"],
                ["TaskForce", "tf1"],
                ["Waypoint", "A"]
            ],
            "Tags": [
                ["tagWin", "0,End,winTrig"],
                ["tagRein", "0,Rein,reinTrig"]
            ],
            "Triggers": [
                ["winTrig", "Greece,<none>,End,0,1,1,1,0"],
                ["reinTrig", "Soviets,<none>,Rein,0,1,1,1,0"]
            ],
            // AnyEvent ends immediately at tick 0; reinforce later must be skipped after end.
            "Events": [
                ["winTrig", "1,8,0,0"],
                ["reinTrig", format!("1,47,0,{reinforce_at_seconds}")]
            ],
            "Actions": [
                ["winTrig", win_lose_action(win_kind, house_id)],
                ["reinTrig", "1,7,0,team1,0,0,0,0,A"]
            ]
        })
    }

    #[test]
    fn skirmish_omits_mission_field() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_body());
        let BattleResponse::State { mission, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(mission.is_none());
        let encoded = serde_json::to_value(handle(&mut session, &json!({"op": "state"}))).unwrap();
        assert!(encoded.get("mission").is_none());
    }

    #[test]
    fn campaign_snapshot_exposes_mission_and_syncs_tick0_winner() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = rules_sections();
        // WinnerIs (1) for Houses id 0 (Greece / player) → winner 0.
        body["scenario"] = campaign_end_scenario(1, 0, 1);
        body["types"] = json!({ "1": "E1" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State {
            mission,
            winner,
            units,
            tick,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(winner, Some(0));
        let mission = mission.expect("campaign responses include mission");
        assert_eq!(mission.winner, Some(0));
        assert_eq!(units.len(), 1);

        let encoded = serde_json::to_value(handle(&mut session, &json!({"op": "state"}))).unwrap();
        assert_eq!(encoded["winner"], json!(0));
        assert_eq!(encoded["mission"]["winner"], json!(0));
        assert!(encoded["mission"]["texts"].is_array());
        assert!(encoded["mission"]["revision"].is_number());
    }

    #[test]
    fn a_declared_mission_plays_on_for_the_savour_delay_with_the_controls_locked() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = rules_sections();
        let mut scenario = campaign_end_scenario(1, 0, 1);
        // Declare the result one second in.
        for row in scenario["Events"].as_array_mut().unwrap() {
            row[1] = json!("1,13,0,1");
        }
        body["scenario"] = scenario;
        body["types"] = json!({ "1": "E1" });
        body["units"] = json!([{"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}]);
        handle(&mut session, &body);
        session.settlement.set_savour_delay(5);
        let step = |session: &mut BattleSession| {
            let BattleResponse::State { tick, winner, .. } =
                handle(session, &json!({"op": "step", "ticks": 1}))
            else {
                panic!("step");
            };
            (tick, winner)
        };
        while session.mission_announcement().is_none() {
            assert_eq!(step(&mut session).1, None);
        }
        let declared = step(&mut session).0 - 1;
        assert_eq!(declared, 15);
        assert_eq!(session.mission_announcement(), Some(0));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": 2, "y": 2})
            ),
            BattleResponse::error("input_locked")
        );
        for tick in declared + 2..declared + 5 {
            assert_eq!(step(&mut session), (tick, None));
        }
        assert_eq!(step(&mut session), (declared + 5, Some(0)));
        // The battle is over and stays where it is.
        assert_eq!(step(&mut session), (declared + 5, Some(0)));
    }

    #[test]
    fn campaign_end_blocks_mission_and_economy_in_same_and_later_steps() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = rules_sections();
        // LoserIs (2) naming player house → player defeat → winner 1.
        // Reinforce would fire at scenario second 1 (tick 15) if mission kept advancing.
        body["scenario"] = campaign_end_scenario(2, 0, 1);
        body["faction"] = json!(0);
        body["types"] = json!({ "1": "E1", "3": "GACNST" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State {
            winner,
            mission,
            credits,
            units,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(winner, Some(1));
        assert_eq!(mission.as_ref().and_then(|m| m.winner), Some(1));
        let credits_at_end = credits;
        let unit_count_at_end = units.len();
        assert_eq!(unit_count_at_end, 2);

        // Same-batch and later steps must not reinforce (would add 2× E1) or spend/earn.
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let after = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State {
            winner,
            units,
            credits,
            mission,
            tick,
            ..
        } = after
        else {
            panic!("expected state, got {after:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(winner, Some(1));
        assert_eq!(mission.as_ref().and_then(|m| m.winner), Some(1));
        assert_eq!(units.len(), unit_count_at_end);
        assert!(units.iter().all(|u| u.id <= 3));
        assert_eq!(credits, credits_at_end);

        // The controls stay locked after the end.
        assert_eq!(
            handle(&mut session, &json!({"op": "step", "ticks": 0})),
            BattleResponse::error("invalid_ticks")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [], "x": 1, "y": 1})
            ),
            BattleResponse::error("input_locked")
        );
    }

    #[test]
    fn boxed_state_fields_keep_flat_json_shape() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        let started = handle(&mut session, &body);
        let encoded = serde_json::to_value(&started).unwrap();
        assert!(encoded.get("units").and_then(|v| v.as_array()).is_some());
        assert!(encoded.get("shots").and_then(|v| v.as_array()).is_some());
        assert!(encoded.get("impacts").is_none());
        assert!(encoded.get("catalog").and_then(|v| v.as_array()).is_some());
        assert!(encoded.get("depleted").and_then(|v| v.as_array()).is_some());
        // `queue` / `current` are boxed in-process but stay bare array / null in JSON.
        assert!(encoded.get("queue").and_then(|v| v.as_array()).is_some());
        assert!(encoded.get("current").is_some());
        assert!(encoded.get("current").unwrap().is_null());
        let vision = encoded.get("vision").expect("shroud on");
        assert!(vision.get("width").is_some());
        assert!(vision.get("bits").is_some());
        assert!(encoded.get("mission").is_none());
        assert!(encoded.get("cargo").is_none());
        // Optional effects disappear from the wire when absent.
        let shot = serde_json::to_value(ShotDto {
            laser: None,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 1,
            ty: 1,
            tick: 0,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: None,
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        })
        .unwrap();
        assert_eq!(shot.get("tick").and_then(|v| v.as_u64()), Some(0));
        assert_eq!(shot.get("flight").and_then(|v| v.as_u64()), Some(0));
        assert_eq!(shot.get("style").and_then(|v| v.as_u64()), Some(0));
        assert_eq!(shot.get("anim").and_then(|v| v.as_str()), Some(""));
        assert!(shot.get("beam").is_none());
        assert!(shot.get("impact_light").is_none());
        assert_eq!(shot.get("slot").and_then(|v| v.as_u64()), Some(0));
        assert_eq!(shot.get("yaw32").and_then(|v| v.as_u64()), Some(0));
        let beamed = serde_json::to_value(ShotDto {
            laser: None,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            from: 1,
            to: 2,
            x: 0,
            y: 0,
            tx: 1,
            ty: 1,
            tick: 0,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: Some([17, 190, 224]),
            slot: 1,
            yaw32: 2880,
            hull_yaw32: 0,
            source_lift: 0,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        })
        .unwrap();
        assert_eq!(
            beamed
                .get("beam")
                .and_then(|v| v.as_array())
                .map(|a| { a.iter().filter_map(|x| x.as_u64()).collect::<Vec<_>>() }),
            Some(vec![17, 190, 224])
        );
        assert_eq!(beamed.get("slot").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(beamed.get("yaw32").and_then(|v| v.as_u64()), Some(2880));
    }

    /// DestroyedAll(house 0) ∧ ElapsedScenarioTime(1s) + LoserIs(0).
    /// Player still alive at tick 16 must not settle; reply ABI omits owners.
    fn destroy_all_timer_lose_scenario() -> serde_json::Value {
        json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"], ["Credits", "10"]],
            "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
            // Countries.0 must not override Houses.0 when resolving house id 0.
            "Countries": [["0", "ExtraCountry"]],
            "ExtraCountry": [["Country", "ExtraCountry"]],
            "Houses": [["0", "Greece"], ["1", "Soviets"]],
            "Tags": [["tagLose", "0,Lose,loseTrig"]],
            "Triggers": [["loseTrig", "Greece,<none>,Lose,0,1,1,1,0"]],
            "Events": [["loseTrig", "2,11,0,0,13,0,1"]],
            "Actions": [["loseTrig", win_lose_action(2, 0)]]
        })
    }

    #[test]
    fn campaign_owners_wire_and_population_timer_does_not_early_lose() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = rules_sections();
        body["scenario"] = destroy_all_timer_lose_scenario();
        body["types"] = json!({ "1": "E1" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100}
        ]);
        // Real ids accepted; unknown id 99 ignored (bounded, real-id only).
        body["owners"] = json!({
            "1": "Greece",
            "99": "Nobody",
            "2": "Soviets"
        });

        let started = handle(&mut session, &body);
        let encoded = serde_json::to_value(&started).unwrap();
        assert!(encoded.get("owners").is_none());
        let BattleResponse::State {
            winner,
            units,
            mission,
            tick,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(winner, None);
        assert!(mission.is_some());
        assert!(units.iter().any(|u| u.id == 1 && u.side == 0 && u.hp > 0));

        // Timer half of Events=2,11,0,0,13,0,1 opens at tick 15; DestroyedAll must still block.
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let after = handle(&mut session, &json!({"op": "state"}));
        let encoded = serde_json::to_value(&after).unwrap();
        assert!(encoded.get("owners").is_none());
        let BattleResponse::State {
            winner,
            units,
            mission,
            tick,
            ..
        } = after
        else {
            panic!("expected state, got {after:?}");
        };
        assert_eq!(tick, 16);
        assert_eq!(winner, None);
        assert_eq!(mission.as_ref().and_then(|m| m.winner), None);
        assert!(units.iter().any(|u| u.id == 1 && u.side == 0 && u.hp > 0));
    }

    /// Real map form `Events=1,61,2,0,CARRIER` → reinforce when known type is absent.
    fn tech_type_absent_scenario() -> serde_json::Value {
        json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"], ["Credits", "10"]],
            "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
            "Houses": [["0", "Greece"], ["1", "Soviets"]],
            "Waypoints": [["0", "2003"]],
            "TaskForces": [["0", "tfCarrier"]],
            "tfCarrier": [["0", "2,E1"]],
            "TeamTypes": [["0", "teamCarrier"]],
            "teamCarrier": [
                ["House", "Soviets"],
                ["TaskForce", "tfCarrier"],
                ["Waypoint", "A"]
            ],
            "Tags": [["tagAbsent", "0,Absent,absentTrig"]],
            "Triggers": [["absentTrig", "Soviets,<none>,Absent,0,1,1,1,0"]],
            "Events": [["absentTrig", "1,61,2,0,CARRIER"]],
            "Actions": [["absentTrig", "1,7,0,teamCarrier,0,0,0,0,A"]]
        })
    }

    fn rules_with_carrier() -> serde_json::Value {
        let mut rules = rules_sections();
        let vehicle_types = rules["VehicleTypes"].as_array_mut().unwrap();
        vehicle_types.push(json!(["1", "CARRIER"]));
        rules["CARRIER"] = json!([
            ["Strength", "50"],
            ["Speed", "4"],
            ["Sight", "5"],
            ["Armor", "heavy"],
            ["Primary", "none"]
        ]);
        rules
    }

    #[test]
    fn observe_types_wires_absent_alive_and_last_destroyed() {
        // --- known rules type absent at tick 0 → event 61 reinforces ---
        let mut session = BattleSession::new();
        let mut absent = start_body();
        absent["campaign"] = json!(true);
        absent["rules"] = rules_with_carrier();
        absent["scenario"] = tech_type_absent_scenario();
        absent["types"] = json!({ "3": "GACNST" });
        absent["units"] = json!([
            {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]);
        let started = handle(&mut session, &absent);
        let BattleResponse::State {
            units,
            tick,
            winner,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(winner, None);
        let reinforced: Vec<_> = units
            .iter()
            .filter(|u| u.id != 3 && u.type_id.as_deref() == Some("E1"))
            .collect();
        assert_eq!(
            reinforced.len(),
            2,
            "absent CARRIER at tick 0 must fire 61 and reinforce"
        );

        // --- known type still alive → event 61 must not fire ---
        let mut session = BattleSession::new();
        let mut alive = start_body();
        alive["campaign"] = json!(true);
        alive["rules"] = rules_with_carrier();
        alive["scenario"] = tech_type_absent_scenario();
        alive["types"] = json!({ "1": "E1", "4": "CARRIER" });
        alive["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 4, "side": 1, "kind": 1, "x": 3, "y": 1, "hp": 1}
        ]);
        let started = handle(&mut session, &alive);
        let BattleResponse::State { units, tick, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert!(
            units
                .iter()
                .any(|u| u.id == 4 && u.type_id.as_deref() == Some("CARRIER"))
        );
        assert_eq!(
            units
                .iter()
                .filter(|u| u.id > 4 && u.type_id.as_deref() == Some("E1"))
                .count(),
            0,
            "living CARRIER must hold event 61"
        );
        handle(&mut session, &json!({"op": "step", "ticks": 4}));
        let mid = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { units, .. } = mid else {
            panic!("expected state, got {mid:?}");
        };
        assert!(units.iter().any(|u| u.id == 4 && u.hp > 0));
        assert_eq!(
            units
                .iter()
                .filter(|u| u.id > 4 && u.type_id.as_deref() == Some("E1"))
                .count(),
            0
        );

        // --- last CARRIER destroyed → next mission advance fires 61 ---
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 4})
            ),
            BattleResponse::State { .. }
        ));
        let mut saw_reinforce = false;
        for _ in 0..32 {
            handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let frame = handle(&mut session, &json!({"op": "state"}));
            let BattleResponse::State { units, .. } = frame else {
                panic!("expected state, got {frame:?}");
            };
            let carrier_alive = units
                .iter()
                .any(|u| u.type_id.as_deref() == Some("CARRIER") && u.hp > 0);
            let extras = units
                .iter()
                .filter(|u| u.id > 4 && u.type_id.as_deref() == Some("E1"))
                .count();
            if !carrier_alive {
                if extras >= 2 {
                    saw_reinforce = true;
                    break;
                }
            } else {
                assert_eq!(extras, 0, "must not reinforce while CARRIER still lives");
            }
        }
        assert!(
            saw_reinforce,
            "destroying the last CARRIER must let event 61 reinforce"
        );
    }

    #[test]
    fn start_gem_cells_default_compatible_and_deserializes() {
        // Legacy start JSON without gemCells → empty gem_cells.
        let Request::Start(legacy) = serde_json::from_value(start_body()).unwrap() else {
            panic!("expected start request");
        };
        assert!(legacy.gem_cells.is_empty());
        assert!(legacy.ore.is_empty());

        let mut body = start_body();
        body["ore"] = json!([[1, 2, 3]]);
        body["gemCells"] = json!([[4, 5], [6, 7]]);
        let Request::Start(req) = serde_json::from_value(body).unwrap() else {
            panic!("expected start request");
        };
        assert_eq!(req.ore, vec![[1, 2, 3]]);
        assert_eq!(req.gem_cells, vec![[4, 5], [6, 7]]);
    }

    #[test]
    fn object_tags_default_compatible_and_omitted_from_snapshot() {
        let mut session = BattleSession::new();
        // Legacy start JSON without objectTags must still deserialize.
        let started = handle(&mut session, &start_body());
        let encoded = serde_json::to_value(&started).unwrap();
        assert!(encoded.get("objectTags").is_none());
        assert!(matches!(started, BattleResponse::State { tick: 0, .. }));

        let mut campaign = start_body();
        campaign["campaign"] = json!(true);
        campaign["rules"] = rules_sections();
        campaign["scenario"] = destroy_all_timer_lose_scenario();
        campaign["types"] = json!({ "1": "E1" });
        campaign["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100}
        ]);
        campaign["objectTags"] = json!({
            "1": "tagLose",
            "not-a-id": "ignored",
            "2": "",
            "99": "nobody"
        });
        let started = handle(&mut session, &campaign);
        let encoded = serde_json::to_value(&started).unwrap();
        assert!(encoded.get("objectTags").is_none());
        assert!(encoded.get("owners").is_none());
        let BattleResponse::State {
            tick,
            winner,
            mission,
            units,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(winner, None);
        assert!(mission.is_some());
        assert!(units.iter().any(|u| u.id == 1));
        // Unit DTOs must not grow a tags field either.
        let unit = serde_json::to_value(&units[0]).unwrap();
        assert!(unit.get("objectTags").is_none());
        assert!(unit.get("tag").is_none());
    }

    #[test]
    fn object_tags_do_not_impose_a_unit_limit() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        let tags: serde_json::Map<_, _> = (0..=4096)
            .map(|i| (i.to_string(), json!(format!("tag{i}"))))
            .collect();
        body["objectTags"] = serde_json::Value::Object(tags);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { tick: 0, .. }
        ));
    }

    #[test]
    fn registerable_object_tags_keeps_decimal_nonempty_only() {
        let mut raw = BTreeMap::new();
        raw.insert("1".into(), "alpha".into());
        raw.insert("bad".into(), "x".into());
        raw.insert("2".into(), String::new());
        raw.insert("3".into(), "beta".into());
        let kept = registerable_object_tags(&raw);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept.get("1").map(String::as_str), Some("alpha"));
        assert_eq!(kept.get("3").map(String::as_str), Some("beta"));
        assert!(!kept.contains_key("bad"));
        assert!(!kept.contains_key("2"));
    }

    fn sample_shot(from: u32, to: u32, x: i32, y: i32, tx: i32, ty: i32) -> ShotDto {
        ShotDto {
            laser: None,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            from,
            to,
            x,
            y,
            tx,
            ty,
            tick: 1,
            flight: 2,
            style: 1,
            anim: String::new(),
            beam: None,
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        }
    }

    /// Sorted by id — required for `unit_by_sorted_id` binary search.
    fn fog_battle() -> Battle {
        Battle::new(
            8,
            6,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    kind: 0,
                    x: 1,
                    y: 1,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: 1,
                    kind: 0,
                    x: 7,
                    y: 5,
                    hp: 100,
                },
                Unit {
                    id: 3,
                    side: 1,
                    kind: 0,
                    x: 3,
                    y: 3,
                    hp: 100,
                },
            ],
            vec![false; 8 * 6],
        )
    }

    fn vision_revealing(cells: &[(i32, i32)]) -> VisionState {
        let mut vision = VisionState::new(8, 6);
        for &(x, y) in cells {
            vision.apply_effect(crate::mission::SightEffect::Reveal { x, y, radius: 0 });
        }
        vision
    }

    #[test]
    fn damage_cues_hide_unknown_victims_and_drain_once() {
        let mut session = BattleSession::new();
        let mut b = fog_battle();
        assert_eq!(b.power_damage(1, 3, 2, 1, true), 3);
        assert_eq!(b.power_damage(2, 7, 1, 0, true), 7);
        assert_eq!(b.power_damage(3, 4, 0, 0, true), 4);
        session.battle = Some(b);
        session.vision = Some(vision_revealing(&[(1, 1), (3, 3)]));
        for _ in 0..2 {
            session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
        }
        let hits: Vec<_> = session
            .drain_damage_cues()
            .map(|e| (e.target, e.x, e.y, e.current, e.sourced))
            .collect();
        assert_eq!(hits, [(1, 1, 1, 97, true), (3, 3, 3, 96, false)]);
        assert_eq!(session.drain_damage_cues().count(), 0);
        session
            .battle
            .as_mut()
            .unwrap()
            .power_damage(1, 2, 0, 0, true);
        assert_eq!(session.drain_damage_cues().next().unwrap().current, 95);
        session.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
        assert_eq!(session.drain_damage_cues().count(), 0);
    }

    #[test]
    fn shroud_off_leaves_shots_and_impacts_untouched() {
        let battle = fog_battle();
        let shot = sample_shot(2, 1, 7, 5, 1, 1);
        let impact = sample_shot(2, 3, 7, 5, 3, 3);
        let (shots, impacts) =
            shroud_projectiles(vec![shot.clone()], vec![impact.clone()], &battle, None);
        assert_eq!(shots, vec![shot]);
        assert_eq!(impacts, vec![impact]);
    }

    #[test]
    fn shroud_preserves_rad_beam_color() {
        let battle = fog_battle();
        let vision = vision_revealing(&[(1, 1), (3, 3)]);
        let mut beamed = sample_shot(2, 3, 1, 1, 3, 3);
        beamed.beam = Some([17, 190, 224]);
        let (shots, _) =
            shroud_projectiles(vec![beamed.clone()], Vec::new(), &battle, Some(&vision));
        assert_eq!(shots.len(), 1);
        assert_eq!(shots[0].beam, Some([17, 190, 224]));
        let dto = shot_dto(
            &Shot {
                effect: Default::default(),
                from: 1,
                to: 2,
                x: 0,
                y: 0,
                tx: 1,
                ty: 1,
                tick: 3,
                flight: 0,
                style: 0,
                anim: [0; 16],
                beam: Some([9, 8, 7]),
                slot: 1,
                yaw32: 270 * 32,
                hull_yaw32: 0,
            },
            None,
        );
        assert_eq!(dto.beam, Some([9, 8, 7]));
        assert_eq!(dto.slot, 1);
        assert_eq!(dto.yaw32, 270 * 32);
        // The trail can remain visible without disclosing a hidden firing unit.
        let mut oriented = sample_shot(2, 3, 1, 1, 3, 3);
        oriented.beam = Some([1, 2, 3]);
        oriented.slot = 1;
        oriented.source_lift = 4;
        oriented.source_air_height = 500;
        oriented.target_air_height = 320;
        oriented.yaw32 = 90 * 32;
        oriented.hull_yaw32 = 180 * 32;
        let (shots, _) = shroud_projectiles(vec![oriented], Vec::new(), &battle, Some(&vision));
        assert_eq!(shots[0].from, SHROUD_CLEARED_ID);
        assert_eq!(shots[0].slot, 0);
        assert_eq!(shots[0].yaw32, 0);
        assert_eq!(shots[0].hull_yaw32, 0);
        assert_eq!(shots[0].source_lift, 0);
        assert_eq!(shots[0].source_air_height, 0);
        assert_eq!(shots[0].target_air_height, 320);
    }

    #[test]
    fn redirected_arc_checks_both_endpoints_and_keeps_the_legacy_sprite_without_rules() {
        use rera21_sim::battle::{ShotContact, ShotEffect};
        let battle = fog_battle();
        let arc = Shot {
            effect: ShotEffect {
                laser: None,
                profile: 7,
                damage: 70,
                contact: ShotContact::Redirected {
                    intended_x: 7,
                    intended_y: 5,
                },
                ..ShotEffect::default()
            },
            from: 1,
            to: 2,
            x: 1,
            y: 1,
            tx: 3,
            ty: 3,
            tick: 2,
            flight: 6,
            style: 1,
            anim: *b"LEGACY_IMPACT_FX",
            beam: None,
            slot: 0,
            yaw32: 90 * 32,
            hull_yaw32: 0,
        };
        let mut shots = Vec::new();
        for cells in [[(1, 1), (3, 3)], [(1, 1), (7, 5)], [(3, 3), (7, 5)]] {
            let vision = vision_revealing(&cells);
            append_visible_fx(
                &mut shots,
                &[arc],
                &battle,
                Some(&vision),
                None,
                shroud_shot,
                |_, _| {},
            );
            assert!(shots.is_empty());
        }
        let vision = vision_revealing(&[(1, 1), (3, 3), (7, 5)]);
        append_visible_fx(
            &mut shots,
            &[arc],
            &battle,
            Some(&vision),
            None,
            shroud_shot,
            |_, _| {},
        );
        assert_eq!(shots.len(), 1);
        assert_eq!((shots[0].tx, shots[0].ty), (3, 3));
        assert_eq!(shots[0].anim, "LEGACY_IMPACT_FX");
        assert_eq!(shots[0].impact_light, None);
    }

    #[test]
    fn dense_mixed_volley_preserves_every_visible_event_in_order() {
        let battle = fog_battle();
        let vision = vision_revealing(&[(1, 1), (3, 3)]);
        let shot = Shot {
            effect: Default::default(),
            from: 1,
            to: 3,
            x: 1,
            y: 1,
            tx: 3,
            ty: 3,
            tick: 5,
            flight: 0,
            style: 0,
            anim: [0; 16],
            beam: None,
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
        };
        let mut events = vec![shot; 200];
        events.push(Shot {
            tx: 7,
            ty: 5,
            ..shot
        });
        events.extend((0..171).map(|i| Shot {
            beam: Some([i, 220, 40]),
            ..shot
        }));
        let mut shots = Vec::new();
        append_visible_fx(
            &mut shots,
            &events,
            &battle,
            Some(&vision),
            None,
            shroud_shot,
            |_, _| {},
        );
        assert_eq!(shots.len(), 371);
        assert!(shots[..200].iter().all(|s| s.beam.is_none()));
        for (i, effect) in shots[200..].iter().enumerate() {
            assert_eq!(effect.beam, Some([i as u8, 220, 40]));
        }
        let mut impacts = Vec::new();
        append_visible_fx(
            &mut impacts,
            &events,
            &battle,
            Some(&vision),
            None,
            shroud_impact,
            |_, _| {},
        );
        assert_eq!(impacts.len(), 371);
        let covered = VisionState::new(8, 6);
        let (shots, impacts) = shroud_projectiles(shots, impacts, &battle, Some(&covered));
        assert!(shots.is_empty() && impacts.is_empty());
    }

    #[test]
    fn visible_weapon_reports_survive_reshroud_but_hidden_fire_stays_silent() {
        use rera21_sim::battle::ShotEffect;
        let battle = fog_battle();
        let vision = vision_revealing(&[(1, 1), (3, 3)]);
        let fire = Shot {
            effect: ShotEffect {
                report: Some((12, 57)),
                elite: true,
                gunner_mode: Some(4),
                ..ShotEffect::default()
            },
            from: 1,
            to: 3,
            x: 1,
            y: 1,
            tx: 3,
            ty: 3,
            tick: 5,
            flight: 0,
            style: 0,
            anim: [0; 16],
            beam: None,
            slot: 1,
            yaw32: 0,
            hull_yaw32: 0,
        };
        let mut reports = Vec::new();
        let mut shots = Vec::new();
        let events = [
            fire,
            Shot { from: 2, ..fire },
            Shot {
                tx: 7,
                ty: 5,
                ..fire
            },
            Shot {
                effect: ShotEffect {
                    report: None,
                    ..fire.effect
                },
                ..fire
            },
            Shot {
                effect: ShotEffect {
                    rotary_pair: Some((1, true)),
                    ..fire.effect
                },
                ..fire
            },
        ];
        append_visible_fx(
            &mut shots,
            &events,
            &battle,
            Some(&vision),
            None,
            shroud_shot,
            |event, visible| reports.extend(WeaponCue::released(event, visible)),
        );
        let covered = VisionState::new(8, 6);
        let (shots, _) = shroud_projectiles(shots, vec![], &battle, Some(&covered));
        assert!(shots.is_empty());
        assert_eq!(
            reports,
            [WeaponCue {
                tick: 5,
                from: 1,
                x: 1,
                y: 1,
                slot: 1,
                elite: true,
                gunner_mode: Some(4),
                variant: 57,
                occupant: false,
                type_key: 12,
            }]
        );
    }

    #[test]
    fn shroud_shot_requires_both_endpoints_and_scrubs_fog_ids() {
        let battle = fog_battle();
        // Only friendly cell + mid explored; fog shooter at (7,5) and mid target (3,3).
        let vision = vision_revealing(&[(1, 1), (3, 3)]);
        let leak = sample_shot(2, 3, 7, 5, 3, 3);
        let both = sample_shot(2, 3, 1, 1, 3, 3);
        let (shots, impacts) =
            shroud_projectiles(vec![leak, both], Vec::new(), &battle, Some(&vision));
        assert!(impacts.is_empty());
        assert_eq!(shots.len(), 1);
        assert_eq!(shots[0].x, 1);
        assert_eq!(shots[0].y, 1);
        assert_eq!(shots[0].tx, 3);
        assert_eq!(shots[0].ty, 3);
        // Shooter still in fog → id cleared; target at explored (3,3) kept.
        assert_eq!(shots[0].from, SHROUD_CLEARED_ID);
        assert_eq!(shots[0].to, 3);
    }

    #[test]
    fn shroud_impact_keeps_explored_landing_and_scrubs_source_target() {
        let battle = fog_battle();
        // Landing (3,3) explored; muzzle (7,5) and fog target cell stay dark.
        let vision = vision_revealing(&[(1, 1), (3, 3)]);
        let impact = sample_shot(2, 2, 7, 5, 3, 3);
        let hidden_land = sample_shot(1, 2, 1, 1, 7, 5);
        let (shots, impacts) = shroud_projectiles(
            Vec::new(),
            vec![impact, hidden_land],
            &battle,
            Some(&vision),
        );
        assert!(shots.is_empty());
        assert_eq!(impacts.len(), 1);
        assert_eq!(impacts[0].from, SHROUD_CLEARED_ID);
        assert_eq!(impacts[0].to, SHROUD_CLEARED_ID);
        assert_eq!(impacts[0].x, 3);
        assert_eq!(impacts[0].y, 3);
        assert_eq!(impacts[0].tx, 3);
        assert_eq!(impacts[0].ty, 3);
    }

    #[test]
    fn queue_v2_ops_parse_and_idle_omits_queues() {
        let mut session = BattleSession::new();
        for body in [
            json!({"op": "place", "x": 1, "y": 2}),
            json!({"op": "place", "x": 1, "y": 2, "typeId": "GAPOWR"}),
            json!({"op": "cancelBuild"}),
            json!({"op": "cancelBuild", "typeId": "GAPOWR"}),
            json!({"op": "pauseBuild", "typeId": "GAPOWR"}),
        ] {
            assert_eq!(
                handle(&mut session, &body),
                BattleResponse::error("no_session"),
                "{body}"
            );
        }
        let started = handle(&mut session, &start_body());
        let encoded = serde_json::to_value(&started).unwrap();
        assert!(encoded.get("queues").is_none());
    }

    #[test]
    fn queue_v2_dispatch_pause_cancel_type_and_queues_json() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": {
                "BuildingTypes": [["0", "GACNST"], ["1", "GAPOWR"]],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Factory", "BuildingType"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["Sight", "4"]
                ],
                "GAPOWR": [
                    ["Strength", "750"],
                    ["Cost", "800"],
                    ["Power", "200"],
                    ["Prerequisite", "GACNST"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "4"],
                    ["BuildCat", "Power"]
                ]
            },
            "types": { "1": "GACNST" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        });
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        let built = handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"}));
        let BattleResponse::State {
            queues, current, ..
        } = built
        else {
            panic!("expected state after build, got {built:?}");
        };
        assert!(current.is_some());
        let queues = queues.expect("non-empty queues after build");
        assert_eq!(queues.len(), 1);
        assert_eq!(queues[0].tab, 0);
        assert_eq!(queues[0].head.type_id, "GAPOWR");
        assert!(!queues[0].paused);
        assert_eq!(queues[0].items, vec!["GAPOWR".to_string()]);

        let encoded = serde_json::to_value(handle(
            &mut session,
            &json!({"op": "pauseBuild", "typeId": "GAPOWR"}),
        ))
        .unwrap();
        assert_eq!(encoded["queues"][0]["paused"], true);
        assert_eq!(encoded["queues"][0]["head"]["typeId"], "GAPOWR");

        // Typed cancel refunds; wrong type must not clear this queue.
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "cancelBuild", "typeId": "GAPILL"})
            ),
            BattleResponse::error("invalid_type")
        );
        let after = handle(
            &mut session,
            &json!({"op": "cancelBuild", "typeId": "GAPOWR"}),
        );
        let BattleResponse::State {
            queues, current, ..
        } = after
        else {
            panic!("expected state after cancel, got {after:?}");
        };
        assert!(current.is_none());
        assert!(queues.is_none());
    }

    fn garrison_rules() -> serde_json::Value {
        json!({
            "InfantryTypes": [["0", "GI"]],
            "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "CIVH"], ["1", "GACNST"]],
            "GI": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Occupier", "yes"],
                ["Primary", "M1Carbine"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["Primary", "105mm"]
            ],
            "CIVH": [
                ["Strength", "400"],
                ["Sight", "4"],
                ["CanBeOccupied", "yes"],
                ["ClickRepairable", "no"],
                ["MaxNumberOccupants", "5"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Sight", "4"],
                ["Primary", "none"]
            ],
            "M1Carbine": [
                ["Damage", "25"],
                ["Range", "5"],
                ["ROF", "20"],
                ["Warhead", "SA"]
            ],
            "105mm": [
                ["Damage", "40"],
                ["Range", "4"],
                ["ROF", "40"],
                ["Warhead", "AP"]
            ],
            "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
            "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
        })
    }

    #[test]
    fn boarding_a_repair_gunner_changes_the_contextual_order_and_rechecks_health() {
        let mut body = start_body();
        body["rules"] = json!({
            "InfantryTypes": [["0","MECH"]],
            "VehicleTypes": [["0","RIG"],["1","TRUCK"]],
            "MECH": [["Strength","100"],["Speed","4"],["Size","1"],["IFVMode","1"]],
            "RIG": [["Strength","200"],["Speed","6"],["Sight","6"],["Gunner","yes"],
                ["Primary","Gun"],["WeaponCount","2"],["Weapon1","Gun"],["Weapon2","Tool"],
                ["Turret","yes"],["ROT","8"],["TurretCount","4"],
                ["ToolTurretWeapon","1"],["ToolTurretIndex","2"],
                ["Passengers","1"],["SizeLimit","1"]],
            "TRUCK": [["Strength","300"],["Speed","5"],["Armor","heavy"]],
            "Gun": [["Damage","15"],["Range","3"],["ROF","20"]],
            "Tool": [["Damage","-50"],["Range","1.8"],["ROF","80"],
                ["Warhead","Repair"],["Projectile","Beam"],["UseSparkParticles","yes"]],
            "Repair": [["Verses","0%,0%,0%,100%,100%,100%,0%,0%,0%,100%,100%"]],
            "Beam": [["Inviso","yes"]]
        });
        body["types"] = json!({"1":"RIG","2":"TRUCK","3":"MECH","4":"TRUCK"});
        // The session accepts vehicle health on a 240-point scale.
        body["units"] = json!([
            {"id":1,"side":0,"kind":1,"x":2,"y":3,"hp":240},
            {"id":2,"side":0,"kind":1,"x":3,"y":4,"hp":220},
            {"id":3,"side":0,"kind":0,"x":1,"y":3,"hp":100},
            {"id":4,"side":1,"kind":1,"x":7,"y":5,"hp":180}
        ]);
        let mut session = BattleSession::new();
        let start = handle(&mut session, &body);
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        let truck_hp = |s: &BattleSession| {
            s.battle
                .as_ref()
                .unwrap()
                .units()
                .iter()
                .find(|u| u.id == 2)
                .unwrap()
                .hp
        };
        assert_eq!(truck_hp(&session), 275);
        assert!(session.contextual_order(&[1], 2).is_none());
        let load = session.contextual_order(&[3], 1).unwrap();
        assert!(matches!(
            session.dispatch(load),
            BattleResponse::State { .. }
        ));
        for _ in 0..100 {
            if session.repair_only_selection(&[1]) {
                break;
            }
            session.step(1, &[]);
        }
        assert!(session.repair_only_selection(&[1]));
        assert!(!session.repair_only_selection(&[1, 2]));
        assert_eq!(session.vehicle_mount(1).map(|(_, model)| model), Some(2));
        let request = session.contextual_order(&[1, 2], 2).unwrap();
        assert!(matches!(&request, Request::RepairTarget { ids, target: 2 } if ids == &[1]));
        assert!(matches!(
            session.dispatch(request),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Repair { target: 2 })
        );
        let mut reports = 0;
        for _ in 0..64 {
            let before = truck_hp(&session);
            let BattleResponse::State { shots, tick, .. } = session.step(1, &[]) else {
                panic!()
            };
            let after = truck_hp(&session);
            let batch = session.round_batch();
            if after == before {
                assert_eq!(batch.weapon_cues().count(), 0);
                continue;
            }
            // The gunner's weapon reports from the vehicle, once per dose.
            let [(cue, source)] = batch.weapon_cues().collect::<Vec<_>>()[..] else {
                panic!()
            };
            assert_eq!((cue.tick, cue.from, cue.gunner_mode), (tick, 1, Some(1)));
            assert_eq!(source, Some("rig"));
            assert!(
                shots
                    .iter()
                    .any(|s| s.from == 1 && s.projectile_position.is_some())
            );
            reports += 1;
        }
        assert_eq!((truck_hp(&session), reports), (300, 1));
        assert!(session.contextual_order(&[1], 2).is_none());
        for target in [2, 4] {
            let value = json!({"op":"repairTarget","ids":[1],"target":target});
            assert!(!matches!(
                handle(&mut session, &value),
                BattleResponse::State { .. }
            ));
        }
    }

    fn contextual_fixture(side: u8, marks: serde_json::Value) -> BattleSession {
        contextual_fixture_with_health(side, marks, 400)
    }

    fn contextual_fixture_with_health(
        side: u8,
        marks: serde_json::Value,
        building_hp: i32,
    ) -> BattleSession {
        let mut body = start_body();
        let mut rules = garrison_rules();
        rules["GI"] = json!([
            ["Strength", "100"],
            ["Speed", "4"],
            ["Sight", "5"],
            ["Cost", "200"],
            ["Infiltrate", "yes"],
            ["C4", "yes"]
        ]);
        rules["HTK"] = json!([
            ["Strength", "300"],
            ["Speed", "6"],
            ["Sight", "6"],
            ["Size", "3"],
            ["Turret", "yes"],
            ["Primary", "105mm"]
        ]);
        rules["CIVH"] = marks;
        rules["CombatDamage"] = json!([["C4Delay", "0.1"]]);
        body["rules"] = rules;
        body["types"] = json!({"1":"GI", "2":"GI", "3":"CIVH", "4":"HTK", "5":"GI"});
        body["foundations"] = json!({"3":[2, 2]});
        body["units"] = json!([
            {"id":1, "side":0, "kind":0, "x":2, "y":2, "hp":50},
            {"id":2, "side":1, "kind":0, "x":7, "y":5, "hp":100},
            {"id":3, "side":side, "kind":2, "x":3, "y":2, "hp":building_hp},
            {"id":4, "side":0, "kind":1, "x":2, "y":3, "hp":240},
            {"id":5, "side":0, "kind":0, "x":0, "y":4, "hp":100}
        ]);
        let mut session = BattleSession::new();
        let result = handle(&mut session, &body);
        assert!(matches!(result, BattleResponse::State { .. }), "{result:?}");
        session
    }

    #[test]
    fn contextual_entry_spy_and_neutral_c4_use_distinct_orders() {
        let mut session = contextual_fixture(1, json!([["Strength", "400"], ["Spyable", "yes"]]));
        let order = session.contextual_order(&[1], 3).unwrap();
        assert!(matches!(order, Request::Infiltrate { id: 1, target: 3 }));
        assert!(matches!(
            session.dispatch(order),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            session
                .battle
                .as_ref()
                .unwrap()
                .player_interaction_target(1),
            Some(3)
        );
        session.step(1, &[]);
        assert!(
            !session
                .battle
                .as_ref()
                .unwrap()
                .units()
                .iter()
                .any(|u| u.id == 1 && u.hp > 0)
        );

        let mut shelter = contextual_fixture(
            3,
            json!([
                ["Strength", "400"],
                ["CanBeOccupied", "yes"],
                ["MaxNumberOccupants", "2"]
            ]),
        );
        assert!(shelter.contextual_order(&[4], 3).is_none());
        let order = shelter.contextual_order(&[1], 3).unwrap();
        assert!(matches!(order, Request::Demolish { id: 1, target: 3 }));
        assert!(matches!(
            shelter.dispatch(order),
            BattleResponse::State { .. }
        ));
        shelter.step(1, &[]);
        assert!(shelter.battle.as_ref().unwrap().charged(3));

        let mut own = contextual_fixture(0, json!([["Strength", "400"], ["Spyable", "yes"]]));
        assert!(own.contextual_order(&[1], 3).is_none());
        assert_eq!(
            own.dispatch(Request::Infiltrate { id: 1, target: 3 }),
            BattleResponse::error("invalid_infiltration")
        );
    }

    #[test]
    fn a_recruit_joins_a_selection_and_obeys_stop_only_outside_its_producer() {
        let mut session = contextual_fixture(0, json!([["Strength", "400"]]));
        let battle = session.battle.as_mut().unwrap();
        let recruit = Unit {
            id: 9,
            side: 0,
            x: 4,
            y: 3,
            hp: 100,
            kind: 0,
        };
        assert!(battle.spawn_barracks_infantry(recruit, 0, 3, 0));
        battle.send_recruit(9, 3, Some((4, 4)));
        assert!(session.recruit_inside(9));
        let destination = session.battle.as_ref().unwrap().player_order_target(9);
        assert!(destination.is_some());
        session.dispatch(Request::Stop { ids: vec![9] });
        session.dispatch(Request::Deploy { id: 9 });
        let battle = session.battle.as_ref().unwrap();
        assert_eq!(battle.player_order_target(9), destination);
        assert_eq!(session.marquee_candidate(9), Some(false));
        for _ in 0..80 {
            session.step(1, &[]);
        }
        assert!(!session.recruit_inside(9));
        assert_eq!(session.marquee_candidate(9), Some(true));
        let unit = unit_by_sorted_id(session.battle.as_ref().unwrap().units(), 9).unwrap();
        assert_eq!((unit.x, unit.y), (4, 4));
    }

    #[test]
    fn contextual_entry_bunker_is_one_berth_without_passenger_rules() {
        let mut session = contextual_fixture(
            0,
            json!([
                ["Strength", "400"],
                ["Bunker", "yes"],
                ["NumberImpassableRows", "0"]
            ]),
        );
        let order = session.contextual_order(&[1, 4, 4], 3).unwrap();
        assert!(matches!(&order, Request::EnterFacility { ids, target: 3 } if ids == &[4]));
        assert!(matches!(
            session.dispatch(order),
            BattleResponse::State { .. }
        ));
        assert!(!session.battle.as_ref().unwrap().is_carried(4));
        for _ in 0..160 {
            session.step(1, &[]);
            if session.in_tank_berth(4) {
                break;
            }
        }
        assert!(session.in_tank_berth(4));
        assert!(!session.battle.as_ref().unwrap().is_carried(4));
        assert!(session.contextual_order(&[3], 3).is_none());
        assert_eq!(session.marquee_candidate(4), Some(false));
        assert_eq!(session.marquee_candidate(3), Some(false));
        let exit = session.contextual_order(&[4], 4).unwrap();
        assert!(matches!(exit, Request::Deploy { id: 4 }));
        assert!(matches!(
            session.dispatch(exit),
            BattleResponse::State { .. }
        ));
        assert!(session.in_tank_berth(4));
        for _ in 0..16 {
            session.step(1, &[]);
        }
        assert!(!session.in_tank_berth(4));
        assert_eq!(session.body_yaw32(4), Some(90 * 32));
    }

    #[test]
    fn contextual_entry_reactor_reserves_space_and_stop_releases_it() {
        let mut session = contextual_fixture(
            0,
            json!([
                ["Strength", "400"],
                ["InfantryAbsorb", "yes"],
                ["Passengers", "1"]
            ]),
        );
        assert!(session.contextual_order(&[4], 3).is_none());
        let enter = session.contextual_order(&[5], 3).unwrap();
        assert!(matches!(
            session.dispatch(enter),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            session
                .battle
                .as_ref()
                .unwrap()
                .player_interaction_target(5),
            Some(3)
        );
        assert!(session.contextual_order(&[1], 3).is_none());
        session.dispatch(Request::Stop { ids: vec![5] });
        let enter = session.contextual_order(&[1], 3).unwrap();
        assert!(matches!(
            session.dispatch(enter),
            BattleResponse::State { .. }
        ));
        assert!(session.battle.as_ref().unwrap().is_carried(1));
    }

    #[test]
    fn absorber_settles_power_before_the_next_empty_layer_visit() {
        // The session accepts building health on an 800-point scale.
        for (baseline, bonus) in [(800, 100), (400, 50)] {
            let mut session = contextual_fixture_with_health(
                0,
                json!([
                    ["Strength", "400"],
                    ["InfantryAbsorb", "yes"],
                    ["Passengers", "5"],
                    ["Power", "150"],
                    ["ExtraPower", "100"]
                ]),
                baseline,
            );
            session.step(1, &[]);
            assert!(matches!(
                session.facility_pose(3),
                Some(FacilityPose::Absorber { loaded: false, .. })
            ));
            let command = session.contextual_order(&[1], 3).unwrap();
            session.dispatch(command);
            session.step(1, &[]);
            assert!(matches!(
                session.facility_pose(3),
                Some(FacilityPose::Absorber { loaded: true, .. })
            ));
            assert_eq!(session.facilities.extra_power(0), bonus);
            let command = session.contextual_order(&[3], 3).unwrap();
            assert!(matches!(command, Request::Unload { id: 3 }));
            session.dispatch(command);
            session.step(1, &[]);
            assert_eq!(session.facilities.extra_power(0), 0);
            assert!(matches!(
                session.facility_pose(3),
                Some(FacilityPose::Absorber { loaded: true, .. })
            ));
            session.step(1, &[]);
            assert!(matches!(
                session.facility_pose(3),
                Some(FacilityPose::Absorber {
                    loaded: false,
                    elapsed: Some(0)
                })
            ));
        }
    }

    #[test]
    fn contextual_entry_hospital_and_grinder_admit_different_units() {
        let mut hospital = contextual_fixture(0, json!([["Strength", "400"], ["Hospital", "yes"]]));
        assert!(hospital.contextual_order(&[5], 3).is_none());
        let enter = hospital.contextual_order(&[1], 3).unwrap();
        assert!(matches!(
            hospital.dispatch(enter),
            BattleResponse::State { .. }
        ));
        assert!(hospital.battle.as_ref().unwrap().is_carried(1));
        let mut grinder = contextual_fixture(0, json!([["Strength", "400"], ["Grinding", "yes"]]));
        let before = grinder.battle.as_ref().unwrap().credits();
        let enter = grinder.contextual_order(&[1], 3).unwrap();
        assert!(matches!(
            grinder.dispatch(enter),
            BattleResponse::State { .. }
        ));
        assert_eq!(grinder.battle.as_ref().unwrap().credits(), before + 100);
        assert!(matches!(
            grinder.drain_facility_cues().collect::<Vec<_>>().as_slice(),
            [(
                FacilityCue::Recycled {
                    building: 3,
                    side: SIDE_PLAYER,
                    grinding: true,
                    ..
                },
                _
            )]
        ));
        assert_eq!(grinder.drain_facility_cues().count(), 0);
    }

    #[test]
    fn both_modes_validate_neutral_mobile_types_and_map_owners() {
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = garrison_rules();
        body["types"] = json!({ "1": "GI", "3": "GI", "4": "HTK" });
        body["owners"] = json!({
            "3": "  Civilian ",
            "4": "Special"
        });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 3, "side": 3, "kind": 0, "x": 3, "y": 2, "hp": 100},
            {"id": 4, "side": 3, "kind": 1, "x": 5, "y": 2, "hp": 240}
        ]);
        let started = handle(&mut BattleSession::new(), &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(
            units
                .iter()
                .any(|u| u.id == 3 && u.side == 3 && u.kind == 0)
        );
        assert!(
            units
                .iter()
                .any(|u| u.id == 4 && u.side == 3 && u.kind == 1)
        );

        // Neutral mobiles coexist with both seats but cannot replace an opponent.
        let mut skirmish = body.clone();
        skirmish["campaign"] = json!(false);
        skirmish["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 0, "x": 3, "y": 2, "hp": 100}
        ]);
        skirmish["sleeping"] = json!([3]);
        let mut session = BattleSession::new();
        let BattleResponse::State { units, .. } = handle(&mut session, &skirmish) else {
            panic!("a registered civilian should enter the battle");
        };
        assert!(
            units
                .iter()
                .any(|u| u.side == SIDE_NEUTRAL && u.type_id.as_deref() == Some("GI"))
        );
        let mut without_enemy = skirmish.clone();
        without_enemy["units"].as_array_mut().unwrap().remove(1);
        assert_eq!(
            handle(&mut BattleSession::new(), &without_enemy),
            BattleResponse::error("invalid_units")
        );
        skirmish["owners"] = json!({});
        assert_eq!(
            handle(&mut BattleSession::new(), &skirmish),
            BattleResponse::error("invalid_units")
        );

        // Foundation / empty owner / kind mismatch stay invalid_units.
        let mut with_foundation = body.clone();
        with_foundation["foundations"] = json!({ "3": [1, 1] });
        assert_eq!(
            handle(&mut BattleSession::new(), &with_foundation),
            BattleResponse::error("invalid_units")
        );
        let mut bad_owner = body.clone();
        bad_owner["owners"] = json!({ "3": "Allies", "4": "Special" });
        assert_eq!(
            handle(&mut BattleSession::new(), &bad_owner),
            BattleResponse::error("invalid_units")
        );
        let mut kind_mismatch = body.clone();
        kind_mismatch["types"] = json!({ "1": "GI", "3": "HTK", "4": "HTK" });
        assert_eq!(
            handle(&mut BattleSession::new(), &kind_mismatch),
            BattleResponse::error("invalid_units")
        );

        // Overlap with another mobile uses the same layout gate.
        let mut overlap = body.clone();
        overlap["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 3, "y": 2, "hp": 100},
            {"id": 3, "side": 3, "kind": 0, "x": 3, "y": 2, "hp": 100}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &overlap),
            BattleResponse::error("invalid_layout")
        );
    }

    #[test]
    fn visible_shelter_slots_are_public_but_fog_and_non_shelters_stay_private() {
        let mut body = start_body();
        body["rules"] = garrison_rules();
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        for side in [0, 1, 3] {
            body["units"] = json!([
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
                {"id": 3, "side": side, "kind": 2, "x": 3, "y": 2, "hp": 400}
            ]);
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            session.vision = Some(vision_revealing(&[(3, 2)]));
            {
                let (slots, mut occupants) = session.shelter_occupants(3, &[]).unwrap();
                assert_eq!(slots, 5);
                assert_eq!(occupants.next(), None);
            }
            assert!(session.shelter_occupants(2, &[]).is_none());
            if side != 0 {
                session.vision = Some(VisionState::new(8, 6));
                assert!(session.shelter_occupants(3, &[]).is_none());
            }
        }
    }

    #[test]
    fn fortification_sale_closes_admission_and_preserves_the_garrison() {
        let mut body = start_body();
        body["rules"] = garrison_rules();
        body["rules"]["General"] = json!([["BuildupTime", "0.01"], ["RefundPercent", "30%"]]);
        body["rules"]["CIVH"].as_array_mut().unwrap().extend([
            json!(["Cost", "700"]),
            json!(["TechLevel", "1"]),
            json!(["Crewed", "no"]),
            json!(["BuildupFrames", "4"]),
        ]);
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH", "4": "GI" });
        body["foundations"] = json!({ "3": [2, 2] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 0, "kind": 2, "x": 3, "y": 2, "hp": 400},
            {"id": 4, "side": 0, "kind": 0, "x": 2, "y": 3, "hp": 95}
        ]);
        let mut session = BattleSession::new();
        for gate in [json!(["TechLevel", "-1"]), json!(["Unsellable", "yes"])] {
            let mut blocked = body.clone();
            blocked["rules"]["CIVH"].as_array_mut().unwrap().push(gate);
            assert!(matches!(
                handle(&mut session, &blocked),
                BattleResponse::State { .. }
            ));
            assert!(!session.can_sell_structure(3));
        }
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(session.can_sell_structure(3));
        assert!(matches!(
            handle(&mut session, &json!({"op":"garrison","ids":[1],"target":3})),
            BattleResponse::State { .. }
        ));
        for _ in 0..8 {
            handle(&mut session, &json!({"op":"step","ticks":1}));
            if session.battle.as_ref().unwrap().is_carried(1) {
                break;
            }
        }
        assert!(session.battle.as_ref().unwrap().is_carried(1));
        assert!(session.can_sell_structure(3));
        session.battle.as_mut().unwrap().set_economy(1000);
        let sell = json!({"op":"sell","id":3});
        assert!(matches!(
            handle(&mut session, &sell),
            BattleResponse::State { .. }
        ));
        assert!(!session.can_garrison(&[4], 3));
        assert_eq!(
            handle(&mut session, &sell),
            BattleResponse::error("invalid_request")
        );
        for tick in 1..=9 {
            handle(&mut session, &json!({"op":"step","ticks":1}));
            let b = session.battle.as_ref().unwrap();
            assert_eq!(b.is_carried(1), tick < 2);
            assert_eq!(unit_by_sorted_id(b.units(), 3).is_some(), tick < 8);
            assert_eq!(b.credits(), if tick < 8 { 1000 } else { 1210 });
        }
        let b = session.battle.as_ref().unwrap();
        assert!(unit_by_sorted_id(b.units(), 1).is_some_and(|u| u.side == 0 && u.hp > 0));
        assert_eq!(b.units().len(), 3);
    }

    #[test]
    fn shelter_guns_are_bound_only_while_a_firing_seat_is_occupied() {
        let mut body = start_body();
        body["rules"] = garrison_rules();
        body["rules"]["CombatDamage"] = json!([["OccupyWeaponRange", "6"]]);
        body["rules"]["CIVH"].as_array_mut().unwrap().extend([
            json!(["Primary", "105mm"]),
            json!(["Secondary", "M1Carbine"]),
        ]);
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 400}
        ]);
        let reach = |s: &BattleSession| s.battle.as_ref().unwrap().current_weapon_range_256(3);
        for (profile, cells) in [("ra2", 4), ("yuri", 6)] {
            body["profileId"] = json!(profile);
            let mut session = BattleSession::new();
            assert!(matches!(
                handle(&mut session, &body),
                BattleResponse::State { .. }
            ));
            assert_eq!(reach(&session), Some(0));
            let order = json!({"op": "garrison", "ids": [1], "target": 3});
            assert!(matches!(
                handle(&mut session, &order),
                BattleResponse::State { .. }
            ));
            for _ in 0..8 {
                handle(&mut session, &json!({"op": "step", "ticks": 1}));
                if session.occupied_shelter(3) {
                    break;
                }
            }
            assert_eq!(reach(&session), Some(cells * 256));
            let unload = json!({"op": "unload", "id": 3});
            assert!(matches!(
                handle(&mut session, &unload),
                BattleResponse::State { .. }
            ));
            assert_eq!(reach(&session), Some(0));
        }
    }

    #[test]
    fn neutral_shelter_start_garrison_sell_unload_and_rejects() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = garrison_rules();
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        body["foundations"] = json!({ "3": [2, 2] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 400}
        ]);
        // 2×2 from (3,2) covers (3,2)(4,2)(3,3)(4,3) — free of blocked [4,5].
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, cargo, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let shelter = units.iter().find(|u| u.id == 3).expect("neutral shelter");
        assert_eq!(shelter.side, 3);
        assert_eq!(shelter.kind, 2);
        assert!(cargo.is_none());

        // Side-3 without capacity and without Capturable stays invalid_units.
        let mut bad = body.clone();
        bad["types"] = json!({ "1": "GI", "2": "HTK", "3": "GACNST" });
        assert_eq!(
            handle(&mut BattleSession::new(), &bad),
            BattleResponse::error("invalid_units")
        );
        let mut bad_kind = body.clone();
        bad_kind["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 0, "x": 3, "y": 2, "hp": 100}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &bad_kind),
            BattleResponse::error("invalid_units")
        );
        // Footprint hitting blocked cells → invalid_layout.
        let mut blocked_fp = body.clone();
        blocked_fp["foundations"] = json!({ "3": [3, 1] });
        blocked_fp["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 2, "y": 0, "hp": 400}
        ]);
        // cells (2,0)(3,0)(4,0) — index 4 is blocked in start_body.
        assert_eq!(
            handle(&mut BattleSession::new(), &blocked_fp),
            BattleResponse::error("invalid_layout")
        );

        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        // Adjacent GI embarks within a few ticks; building flips to side 0.
        let mut occupied = false;
        for _ in 0..8 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let BattleResponse::State { units, cargo, .. } = stepped else {
                panic!("expected state");
            };
            if units.iter().any(|u| u.id == 3 && u.side == 0)
                && cargo.as_ref().is_some_and(|c| {
                    c.iter()
                        .any(|e| e.carrier == 3 && e.passengers.contains(&1))
                })
            {
                let rows = cargo.as_deref().unwrap();
                let (slots, occupants) = session.shelter_occupants(3, rows).unwrap();
                assert_eq!(slots, 5);
                assert!(occupants.eq([Some("GI")]));
                occupied = true;
                break;
            }
        }
        assert!(occupied, "garrison should embark adjacent occupier");

        assert_eq!(
            handle(&mut session, &json!({"op": "sell", "id": 3})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "repair", "id": 3})),
            BattleResponse::error("invalid_request")
        );

        let unloaded = handle(&mut session, &json!({"op": "unload", "id": 3}));
        let BattleResponse::State { units, cargo, .. } = unloaded else {
            panic!("expected state after unload, got {unloaded:?}");
        };
        assert!(
            cargo.is_none()
                || cargo
                    .as_ref()
                    .is_some_and(|c| !c.iter().any(|e| e.carrier == 3))
        );
        let rows = cargo.as_deref().unwrap_or_default();
        let (slots, mut occupants) = session.shelter_occupants(3, rows).unwrap();
        assert_eq!(slots, 5);
        assert_eq!(occupants.next(), None);
        let shelter = units.iter().find(|u| u.id == 3).expect("shelter remains");
        assert_eq!(shelter.side, 3);
        assert!(units.iter().any(|u| u.id == 1 && u.side == 0 && u.hp > 0));
    }

    fn capturable_site_rules() -> serde_json::Value {
        json!({
            "InfantryTypes": [["0", "ENG"], ["1", "GI"]],
            "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "GAGAP"], ["1", "CIVH"], ["2", "GACNST"]],
            "ENG": [
                ["Strength", "100"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Engineer", "yes"],
                ["Primary", "none"]
            ],
            "GI": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Occupier", "yes"],
                ["Primary", "M1Carbine"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["Primary", "105mm"]
            ],
            "GAGAP": [
                ["Strength", "400"],
                ["Sight", "4"],
                ["Capturable", "yes"]
            ],
            "CIVH": [
                ["Strength", "400"],
                ["Sight", "4"],
                ["CanBeOccupied", "yes"],
                ["MaxNumberOccupants", "5"],
                ["Capturable", "yes"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Sight", "4"],
                ["Primary", "none"]
            ],
            "M1Carbine": [
                ["Damage", "25"],
                ["Range", "5"],
                ["ROF", "20"],
                ["Warhead", "SA"]
            ],
            "105mm": [
                ["Damage", "40"],
                ["Range", "4"],
                ["ROF", "40"],
                ["Warhead", "AP"]
            ],
            "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
            "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
        })
    }

    #[test]
    fn visible_charge_precedes_engineer_repair_and_clears_without_consuming_the_unit() {
        let mut body = start_body();
        body["rules"] = capturable_site_rules();
        body["rules"]["ENG"] = json!([
            ["Strength", "100"],
            ["Speed", "4"],
            ["Sight", "6"],
            ["Engineer", "yes"],
            ["BombSight", "4"],
            ["Primary", "Kit"]
        ]);
        body["rules"]["Kit"] = json!([
            ["Damage", "1"],
            ["ROF", "20"],
            ["Range", "1.5"],
            ["CellRangefinding", "yes"],
            ["Projectile", "Beam"],
            ["Warhead", "Disarm"],
            ["FireOnce", "yes"]
        ]);
        body["rules"]["Beam"] = json!([["Inviso", "yes"]]);
        body["rules"]["Disarm"] = json!([["BombDisarm", "yes"]]);
        body["rules"]["GAGAP"] = json!([
            ["Strength", "750"],
            ["Repairable", "yes"],
            ["Bombable", "yes"]
        ]);
        body["types"] = json!({"1":"ENG","2":"GACNST","3":"GAGAP"});
        body["foundations"] = json!({"3":[2,2]});
        body["units"] = json!([
            {"id":1,"side":0,"kind":0,"x":2,"y":2,"hp":100},
            {"id":2,"side":1,"kind":2,"x":7,"y":5,"hp":800},
            {"id":3,"side":0,"kind":2,"x":3,"y":2,"hp":324}
        ]);
        let mut session = BattleSession::new();
        let start = handle(&mut session, &body);
        assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
        let b = session.battle.as_mut().unwrap();
        let hp = b.units()[2].hp;
        b.set_combat_damage(rera21_sim::battle::CombatDamage {
            ivan_timed_delay: 240,
            ..Default::default()
        });
        b.warhead_hit(
            1,
            2,
            0,
            0,
            Some(rera21_sim::battle::WarheadEffects {
                ivan_bomb: true,
                ..Default::default()
            }),
        );
        assert!(b.has_ivan_charge(3));
        assert_eq!(session.charge_ticks(3), None);
        assert!(matches!(
            session.contextual_order(&[1], 3),
            Some(Request::EngineerRepair { .. })
        ));
        session.step(2, &[]);
        assert!(session.charge_ticks(3).is_some());
        let request = session.contextual_order(&[1], 3).unwrap();
        assert!(matches!(&request, Request::DisarmCharge { ids, target: 3 } if ids == &[1]));
        assert!(matches!(
            session.dispatch(request),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Attack { target: 3 })
        );
        for _ in 0..40 {
            session.step(1, &[]);
            if session.charge_ticks(3).is_none() {
                break;
            }
        }
        let b = session.battle.as_ref().unwrap();
        assert!(!b.has_ivan_charge(3));
        assert!(b.units().iter().any(|u| u.id == 1 && u.hp > 0));
        assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap().hp, hp);
        assert!(matches!(
            session.contextual_order(&[1], 3),
            Some(Request::EngineerRepair { .. })
        ));
        assert_eq!(
            session.dispatch(Request::DisarmCharge {
                ids: vec![1],
                target: 3
            }),
            BattleResponse::error("invalid_disarm")
        );
    }

    #[test]
    fn building_repair_excludes_only_single_cell_vehicle_deployments() {
        let mut body = start_body();
        body["rules"] = capturable_site_rules();
        body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "GAGAP" });
        body["units"][2]["hp"] = json!(400);
        for (vehicle, size, allowed) in [
            ("HTK", [1, 1], false),
            ("HTK", [1, 2], true),
            ("HTK", [2, 1], true),
            ("", [1, 1], true),
        ] {
            body["rules"]["GAGAP"] = json!([
                ["Strength", "800"],
                ["Cost", "400"],
                ["UndeploysInto", vehicle]
            ]);
            body["foundations"] = json!({ "3": size });
            let mut session = BattleSession::new();
            let start = handle(&mut session, &body);
            assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
            assert_eq!(session.can_repair_structure(3), allowed);
            let response = session.dispatch(Request::Repair { id: 3 });
            assert_eq!(matches!(response, BattleResponse::State { .. }), allowed);
            assert_eq!(session.repairing_structure(3), allowed);
        }
    }

    #[test]
    fn building_repair_uses_rules_for_occupied_sites_and_explicit_order_state() {
        let mut body = start_body();
        body["rules"] = garrison_rules();
        body["rules"]["General"] = json!([
            ["RepairStep", "8"],
            ["RepairPercent", "15%"],
            ["RepairRate", ".016"]
        ]);
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        body["units"][2]["hp"] = json!(400);
        for (repairable, click, allowed) in [
            ("yes", "no", false),
            ("no", "yes", false),
            ("yes", "yes", true),
        ] {
            body["rules"]["CIVH"] = json!([
                ["Strength", "600"],
                ["Cost", "1500"],
                ["Soylent", "400"],
                ["CanBeOccupied", "yes"],
                ["MaxNumberOccupants", "5"],
                ["Repairable", repairable],
                ["ClickRepairable", click]
            ]);
            let mut session = BattleSession::new();
            let start = handle(&mut session, &body);
            assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
            assert_eq!(session.can_repair_structure(3), allowed);
            let response = session.dispatch(Request::Repair { id: 3 });
            assert_eq!(matches!(response, BattleResponse::State { .. }), allowed);
            assert_eq!(session.repairing_structure(3), allowed);
            if !allowed {
                continue;
            }
            let status = |s: &BattleSession| {
                let b = s.battle.as_ref().unwrap();
                (
                    b.units().iter().find(|u| u.id == 3).unwrap().hp,
                    b.credits(),
                )
            };
            let credits = status(&session).1;
            assert_eq!(status(&session).0, 300);
            session.apply_extern_pending(ExternPending {
                repairs: vec![(3, true), (3, true)],
                ..Default::default()
            });
            assert!(session.repairing_structure(3));
            let step = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            assert!(matches!(step, BattleResponse::State { .. }), "{step:?}");
            assert_eq!(status(&session), (308, credits - 3));
            session.apply_extern_pending(ExternPending {
                repairs: vec![(3, false), (3, false)],
                ..Default::default()
            });
            assert!(!session.repairing_structure(3));
            let _ = handle(&mut session, &json!({"op": "step", "ticks": 14}));
            assert_eq!(status(&session), (308, credits - 3));
        }
    }

    #[test]
    fn contextual_entry_engineer_repair_survives_facility_refresh() {
        for (side, explicit, allow) in [
            (0, None, true),
            (0, Some("no"), false),
            (0, Some("yes"), true),
            (2, None, true),
        ] {
            let mut body = start_body();
            body["campaign"] = json!(side == 2);
            body["rules"] = capturable_site_rules();
            let site = &mut body["rules"]["GAGAP"];
            *site = json!([
                ["Strength", "750"],
                ["Spyable", "yes"],
                ["Capturable", "yes"],
                ["ClickRepairable", "no"]
            ]);
            if let Some(value) = explicit {
                site.as_array_mut()
                    .unwrap()
                    .push(json!(["Repairable", value]));
            }
            body["types"] = json!({"1":"ENG", "2":"HTK", "3":"GAGAP"});
            body["foundations"] = json!({"3":[2, 2]});
            body["units"] = json!([
                {"id":1, "side":0, "kind":0, "x":2, "y":2, "hp":100},
                {"id":2, "side":1, "kind":1, "x":7, "y":5, "hp":240},
                {"id":3, "side":side, "kind":2, "x":3, "y":2, "hp":324}
            ]);
            let mut session = BattleSession::new();
            let start = handle(&mut session, &body);
            assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
            for _ in 0..3 {
                assert_eq!(
                    matches!(
                        session.contextual_order(&[1], 3),
                        Some(Request::EngineerRepair { id: 1, target: 3 })
                    ),
                    allow
                );
                session.step(1, &[]);
            }
            let response = session.dispatch(Request::EngineerRepair { id: 1, target: 3 });
            assert_eq!(matches!(response, BattleResponse::State { .. }), allow);
            session.step(1, &[]);
            let units = session.battle.as_ref().unwrap().units();
            let site = units.iter().find(|u| u.id == 3).unwrap();
            assert_eq!(site.side, side);
            assert_eq!(site.hp == 750, allow);
            assert_eq!(units.iter().any(|u| u.id == 1 && u.hp > 0), !allow);
        }
    }

    #[test]
    fn neutral_bridge_hut_does_not_require_garrison_or_capture_flags() {
        let mut body = start_body();
        body["rules"] = capturable_site_rules();
        body["rules"]["GAGAP"] = json!([
            ["Strength", "800"],
            ["BridgeRepairHut", "yes"],
            ["Repairable", "yes"]
        ]);
        body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "GAGAP" });
        body["owners"] = json!({ "3": "Neutral" });
        body["foundations"] = json!({ "3": [1, 1] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 800}
        ]);
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(
            session
                .battle
                .as_ref()
                .unwrap()
                .quarters(3)
                .unwrap()
                .bridge_repair_hut
        );
        body["rules"]["GAGAP"][1][1] = json!("no");
        assert_eq!(
            handle(&mut BattleSession::new(), &body),
            BattleResponse::error("invalid_units")
        );
    }

    #[test]
    fn engineer_line_keeps_the_object_until_replaced_without_exposing_the_route() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = capturable_site_rules();
        body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "GAGAP" });
        body["foundations"] = json!({ "3": [2, 2] });
        body["units"] = json!([
            {"id":1, "side":0, "kind":0, "x":1, "y":2, "hp":100},
            {"id":2, "side":1, "kind":1, "x":7, "y":5, "hp":240},
            {"id":3, "side":3, "kind":2, "x":5, "y":2, "hp":800}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        let req = session.contextual_order(&[1], 3).unwrap();
        assert!(matches!(req, Request::Capture { .. }));
        assert!(matches!(
            session.dispatch(req),
            BattleResponse::State { .. }
        ));
        let route = session.battle.as_ref().unwrap().player_order_target(1);
        assert!(matches!(route, Some(OrderTarget::Move { .. })));
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Approach { target: 3 })
        );
        session.dispatch(Request::Move {
            ids: vec![1],
            x: 0,
            y: 1,
        });
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Move { x: 0, y: 1 })
        );
    }

    #[test]
    fn neutral_capturable_site_start_capture_mission_and_rejects() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["rules"] = capturable_site_rules();
        body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Houses": [["0", "Greece"]]
        });
        body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "GAGAP" });
        body["owners"] = json!({ "3": "Neutral" });
        body["objectTags"] = json!({ "3": "capTag" });
        body["foundations"] = json!({ "3": [1, 1] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 800}
        ]);
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, winner, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(winner, None);
        let site = units.iter().find(|u| u.id == 3).expect("capturable site");
        assert_eq!(site.side, 3);
        assert_eq!(site.kind, 2);
        let neutral_house = session
            .campaign_house_slot("Neutral")
            .expect("neutral house");
        let player_house = session.campaign_house_slot("Greece").expect("player house");
        assert_ne!(neutral_house, player_house);
        assert_eq!(session.campaign_unit_house(3), Some(neutral_house));
        assert!(session.registered_owners.contains(&3));
        assert_eq!(session.player_house.as_deref(), Some("Greece"));

        // Shelter (capacity > 0) is not a capture target at the match layer.
        let mut shelter_body = body.clone();
        shelter_body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "CIVH" });
        let mut shelter_session = BattleSession::new();
        assert!(matches!(
            handle(&mut shelter_session, &shelter_body),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(
                &mut shelter_session,
                &json!({"op": "capture", "id": 1, "target": 3})
            ),
            BattleResponse::error("invalid_capture")
        );
        // Capacity-0 capturable sites are not shelters — garrison stays rejected.
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::error("invalid_garrison")
        );

        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "capture", "id": 1, "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        let mut captured = false;
        for _ in 0..8 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let BattleResponse::State { units, .. } = stepped else {
                panic!("expected state");
            };
            if let Some(site) = units.iter().find(|u| u.id == 3) {
                if site.side == 0 {
                    captured = true;
                    assert!(site.hp > 0, "building survives capture");
                    break;
                }
            }
        }
        assert!(captured, "adjacent engineer should capture within 8 steps");
        // Occupancy id unchanged; mission rebinds captured base to Basic.Player.
        assert_eq!(session.campaign_unit_house(3), Some(player_house));
        assert!(session.registered_owners.contains(&3));
        assert_eq!(session.player_house.as_deref(), Some("Greece"));
        let after = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { units, .. } = after else {
            panic!("expected state");
        };
        let site = units.iter().find(|u| u.id == 3).expect("id kept");
        assert_eq!(site.id, 3);
        assert_eq!(site.side, 0);
        assert!(
            !units.iter().any(|u| u.id == 1 && u.hp > 0),
            "engineer consumed"
        );

        // Ordinary non-capturable house still rejected at start.
        let mut ordinary = body.clone();
        ordinary["types"] = json!({ "1": "ENG", "2": "HTK", "3": "GACNST" });
        assert_eq!(
            handle(&mut BattleSession::new(), &ordinary),
            BattleResponse::error("invalid_units")
        );
        // Unknown type / forged kind stay invalid.
        let mut unknown = body.clone();
        unknown["types"] = json!({ "1": "ENG", "2": "HTK", "3": "NOPE" });
        assert_eq!(
            handle(&mut BattleSession::new(), &unknown),
            BattleResponse::error("invalid_units")
        );
    }

    #[test]
    fn capturable_site_requires_explored_target_under_shroud() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["rules"] = capturable_site_rules();
        body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "GAGAP" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100, "sight": 1},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 6, "y": 0, "hp": 800}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "capture", "id": 1, "target": 3})
            ),
            BattleResponse::error("invalid_capture")
        );
    }

    #[test]
    fn garrison_requires_explored_target_under_shroud() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["rules"] = garrison_rules();
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100, "sight": 1},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 6, "y": 0, "hp": 400}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::error("invalid_garrison")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [], "target": 3})
            ),
            BattleResponse::error("invalid_garrison")
        );
    }

    #[test]
    fn scaled_garrison_walks_inside_with_real_stride() {
        // Foot locomotor: adjacent GI stays visible, reports stride into the
        // footprint, then embarks — overlays keep the interior aim throughout.
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        let mut rules = garrison_rules();
        rules["GI"] = json!([
            ["Strength", "125"],
            ["Speed", "12"],
            ["Sight", "5"],
            ["Occupier", "yes"],
            ["Locomotor", "Infantry"],
            ["Primary", "M1Carbine"]
        ]);
        body["rules"] = rules;
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        body["foundations"] = json!({ "3": [1, 1] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 3, "y": 4, "hp": 100, "sight": 6},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 4, "y": 4, "hp": 400}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Approach { target: 3 }),
            "match overlay aims interior during Move-Inside"
        );
        let mut saw_stride = false;
        let mut embarked = false;
        for _ in 0..64 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let BattleResponse::State { units, cargo, .. } = stepped else {
                panic!("expected state");
            };
            if let Some(u) = units.iter().find(|u| u.id == 1) {
                if u.stride > 0 {
                    saw_stride = true;
                }
                assert_eq!(
                    session.player_order_target(1),
                    Some(OrderTarget::Approach { target: 3 })
                );
            }
            if cargo.as_ref().is_some_and(|c| {
                c.iter()
                    .any(|e| e.carrier == 3 && e.passengers.contains(&1))
            }) {
                embarked = true;
                break;
            }
        }
        assert!(saw_stride, "DTO must expose authoritative ingress stride");
        assert!(embarked, "embark after walking onto the footprint");
        assert_eq!(session.player_order_target(1), None);
    }

    #[test]
    fn garrison_order_target_aims_interior_not_edge_path() {
        // Multi enter: match overlays converge on the shelter interior while
        // sim Move tracks the near edge for each actor. Cancel / fog / ordinary move
        // stay gated separately (shelter death clearing covered in sim).
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["rules"] = garrison_rules();
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH", "4": "GI" });
        body["foundations"] = json!({ "3": [1, 1] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100, "sight": 6},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 4, "y": 4, "hp": 400},
            {"id": 4, "side": 0, "kind": 0, "x": 0, "y": 1, "hp": 100, "sight": 6}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));

        let ordered = handle(
            &mut session,
            &json!({"op": "garrison", "ids": [1, 4], "target": 3}),
        );
        assert!(
            matches!(ordered, BattleResponse::State { .. }),
            "expected garrison state, got {ordered:?}"
        );
        let battle = session.battle.as_ref().expect("live battle");
        let sim1 = battle.player_order_target(1);
        let sim4 = battle.player_order_target(4);
        let Some(OrderTarget::Move { x: px, y: py }) = sim1 else {
            panic!("sim must keep the door / edge Move, got {sim1:?}");
        };
        assert_eq!((px, py), (3, 3), "first actor approaches from the diagonal");
        assert_eq!(
            sim4,
            Some(OrderTarget::Move { x: 3, y: 4 }),
            "the second actor takes its own approach to the same footprint"
        );
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Approach { target: 3 }),
            "match remaps to shelter interior"
        );
        assert_eq!(
            session.player_order_target(4),
            Some(OrderTarget::Approach { target: 3 }),
            "multi-enter lines converge on the same interior"
        );

        // Cancel one unit — its overlay clears; the other keeps the interior.
        let cancelled = handle(&mut session, &json!({"op": "stop", "ids": [1]}));
        assert!(matches!(cancelled, BattleResponse::State { .. }));
        assert_eq!(session.player_order_target(1), None);
        assert_eq!(
            session.player_order_target(4),
            Some(OrderTarget::Approach { target: 3 })
        );

        // Ordinary move is unchanged (no garrison remap).
        let moved = handle(
            &mut session,
            &json!({"op": "move", "ids": [1], "x": 1, "y": 0}),
        );
        assert!(matches!(moved, BattleResponse::State { .. }));
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Move { x: 1, y: 0 })
        );

        // Move-cancel the remaining approach — overlay clears with the reservation.
        let cleared = handle(
            &mut session,
            &json!({"op": "move", "ids": [4], "x": 0, "y": 1}),
        );
        assert!(matches!(cleared, BattleResponse::State { .. }));
        assert_eq!(
            session.player_order_target(4),
            Some(OrderTarget::Move { x: 0, y: 1 })
        );
        assert!(
            session
                .battle
                .as_ref()
                .unwrap()
                .garrison_target_of(4)
                .is_none()
        );

        // Fog: hide the shelter cell after a fresh approach — match withholds.
        let mut fog = BattleSession::new();
        let mut fbody = body.clone();
        fbody["shroud"] = json!(true);
        assert!(matches!(
            handle(&mut fog, &fbody),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(
                &mut fog,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            fog.player_order_target(1),
            Some(OrderTarget::Approach { target: 3 })
        );
        fog.vision
            .as_mut()
            .expect("shroud vision")
            .apply_effect(SightEffect::Hide {
                x: 4,
                y: 4,
                radius: 0,
            });
        assert_eq!(
            fog.battle.as_ref().unwrap().garrison_display_cell(1),
            Some((4, 4)),
            "sim still holds the interior aim under fog"
        );
        assert_eq!(
            fog.player_order_target(1),
            None,
            "match must not expose an unexplored garrison shelter"
        );
    }

    #[test]
    fn garrison_query_order_cancel_owner_and_death() {
        // TechLevel=-1 map CIVH + TechLevel=1 bunker: query, order, cancel, empty owner, death.
        let mut session = BattleSession::new();
        let mut body = start_body();
        let mut rules = garrison_rules();
        rules["CIVH"] = json!([
            ["Strength", "400"],
            ["Sight", "4"],
            ["CanBeOccupied", "yes"],
            ["MaxNumberOccupants", "5"],
            ["TechLevel", "-1"]
        ]);
        rules["NABNKR"] = json!([
            ["Strength", "600"],
            ["Sight", "4"],
            ["CanBeOccupied", "yes"],
            ["MaxNumberOccupants", "5"],
            ["TechLevel", "1"]
        ]);
        rules["BuildingTypes"] = json!([["0", "CIVH"], ["1", "GACNST"], ["2", "NABNKR"]]);
        body["rules"] = rules;
        body["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH", "4": "GI" });
        body["foundations"] = json!({ "3": [1, 1] });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 400},
            {"id": 4, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(session.can_garrison(&[1], 3));
        assert!(!session.can_garrison(&[2], 3), "enemy vehicle rejected");
        assert!(!session.can_garrison(&[], 3));

        // Far GI approach then cancel via Move.
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [4], "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [4], "x": 0, "y": 0})
            ),
            BattleResponse::State { .. }
        ));

        // Adjacent GI embarks; same-owner join stays legal.
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        let mut occupied = false;
        for _ in 0..8 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let BattleResponse::State { units, cargo, .. } = stepped else {
                panic!("expected state");
            };
            if units.iter().any(|u| u.id == 3 && u.side == 0)
                && cargo.as_ref().is_some_and(|c| {
                    c.iter()
                        .any(|e| e.carrier == 3 && e.passengers.contains(&1))
                })
            {
                occupied = true;
                break;
            }
        }
        assert!(occupied, "adjacent occupier embarks");
        assert!(session.can_garrison(&[4], 3), "same-owner join still legal");

        // Unload restores civilian for TechLevel=-1.
        let unloaded = handle(&mut session, &json!({"op": "unload", "id": 3}));
        let BattleResponse::State { units, .. } = unloaded else {
            panic!("expected unload state");
        };
        let shelter = units.iter().find(|u| u.id == 3).expect("shelter");
        assert_eq!(shelter.side, 3, "map garrison empties to civilian");

        // Faction bunker (player-owned, TechLevel=1): empty keeps owner.
        let mut bunker = BattleSession::new();
        let mut bbody = start_body();
        bbody["rules"] = body["rules"].clone();
        bbody["types"] = json!({ "1": "GI", "2": "HTK", "3": "NABNKR" });
        bbody["foundations"] = json!({ "3": [1, 1] });
        bbody["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 0, "kind": 2, "x": 3, "y": 2, "hp": 600}
        ]);
        assert!(matches!(
            handle(&mut bunker, &bbody),
            BattleResponse::State { .. }
        ));
        assert!(bunker.can_garrison(&[1], 3));
        assert!(matches!(
            handle(
                &mut bunker,
                &json!({"op": "garrison", "ids": [1], "target": 3})
            ),
            BattleResponse::State { .. }
        ));
        for _ in 0..8 {
            let _ = handle(&mut bunker, &json!({"op": "step", "ticks": 1}));
        }
        let out = handle(&mut bunker, &json!({"op": "unload", "id": 3}));
        let BattleResponse::State { units, cargo, .. } = out else {
            panic!("expected bunker unload");
        };
        assert!(
            cargo
                .as_ref()
                .is_none_or(|c| !c.iter().any(|e| e.carrier == 3))
        );
        let pad = units.iter().find(|u| u.id == 3).expect("bunker");
        assert_eq!(pad.side, 0, "faction bunker keeps owner when emptied");

        // Different ownership: empty enemy base with capacity is not enterable.
        assert!(
            !session.can_garrison(&[1], 2),
            "hostile vehicle is not a shelter"
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "garrison", "ids": [1], "target": 2})
            ),
            BattleResponse::error("invalid_garrison")
        );
    }

    #[test]
    fn unit_dto_omits_zero_flash_until_and_emits_nonzero() {
        let quiet = UnitDto {
            id: 1,
            side: 0,
            kind: 0,
            x: 0,
            y: 0,
            hp: 10,
            type_id: None,
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        };
        let encoded = serde_json::to_value(&quiet).unwrap();
        assert!(encoded.get("flashUntil").is_none());
        assert!(encoded.get("strideAge").is_none());
        assert!(encoded.get("airHeight").is_none());

        let lit = UnitDto {
            air_height: 500,
            flash_until: 45,
            ..quiet.clone()
        };
        let encoded = serde_json::to_value(&lit).unwrap();
        assert_eq!(encoded.get("flashUntil"), Some(&json!(45)));
        assert_eq!(encoded.get("airHeight"), Some(&json!(500)));

        let aged = UnitDto {
            stride: 9,
            stride_age: 4,
            ..quiet
        };
        let encoded = serde_json::to_value(&aged).unwrap();
        assert_eq!(encoded.get("stride"), Some(&json!(9)));
        assert_eq!(encoded.get("strideAge"), Some(&json!(4)));
    }

    #[test]
    fn stride_age_batched_steps_and_idle_compat() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 1,
            "blocked": [],
            // start may carry strideAge; snapshots ignore it (visual/sim not start-driven).
            "rules": {
                "InfantryTypes": [["0", "E1"]],
                "VehicleTypes": [["0", "HTK"]],
                "E1": [
                    ["Strength", "100"],
                    ["Speed", "12"],
                    ["Sight", "5"],
                    ["Locomotor", "Infantry"],
                    ["Armor", "none"]
                ],
                "HTK": [
                    ["Strength", "240"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Armor", "heavy"]
                ]
            },
            "types": { "1": "E1", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100, "strideAge": 99},
                {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 0, "hp": 240}
            ]
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, winner, .. } = &started else {
            panic!("expected state, got {started:?}");
        };
        // Both sides living → no instant winner; start hp is baseline (100/240).
        assert_eq!(*winner, None);
        let u1 = units.iter().find(|u| u.id == 1).expect("unit 1");
        let u2 = units.iter().find(|u| u.id == 2).expect("unit 2");
        assert_eq!(u1.hp, 100);
        assert_eq!(u2.hp, 240);
        assert_eq!((u2.x, u2.y), (7, 0));
        assert_eq!(u1.stride, 0);
        assert_eq!(u1.stride_age, 0);
        let encoded = serde_json::to_value(u1).unwrap();
        assert!(encoded.get("strideAge").is_none());

        // One-cell goal so the unit goes Idle after landing (no second step).
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": 1, "y": 0})
            ),
            BattleResponse::State { .. }
        ));
        // First cell step: scale 100 / Speed 12 → stride 9; age 0 on the landing tick.
        // step ticks stay in 1..=8.
        let landed = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        let BattleResponse::State { units, winner, .. } = &landed else {
            panic!("expected state, got {landed:?}");
        };
        assert_eq!(*winner, None);
        let u1 = units.iter().find(|u| u.id == 1).expect("unit 1");
        assert_eq!(u1.x, 1);
        assert_eq!(u1.stride, 9);
        assert_eq!(u1.stride_age, 0);

        // Batched cooling ticks report the real elapsed stride age.
        let cooled = handle(&mut session, &json!({"op": "step", "ticks": 4}));
        let BattleResponse::State { units, winner, .. } = &cooled else {
            panic!("expected state, got {cooled:?}");
        };
        assert_eq!(*winner, None);
        let u1 = units.iter().find(|u| u.id == 1).expect("unit 1");
        let u2 = units.iter().find(|u| u.id == 2).expect("unit 2");
        assert_eq!(u1.x, 1);
        assert_eq!(u1.stride, 9);
        assert_eq!(u1.stride_age, 4);
        // Enemy stays put (no weapons / no orders) so batch age is undisturbed.
        assert_eq!((u2.x, u2.y), (7, 0));
        assert_eq!(u2.hp, 240);
        let encoded = serde_json::to_value(u1).unwrap();
        assert_eq!(encoded.get("strideAge"), Some(&json!(4)));

        // Finish cooldown while Idle → age returns to 0 (not moving).
        let idle = handle(&mut session, &json!({"op": "step", "ticks": 5}));
        let BattleResponse::State { units, winner, .. } = &idle else {
            panic!("expected state, got {idle:?}");
        };
        assert_eq!(*winner, None);
        let u1 = units.iter().find(|u| u.id == 1).expect("unit 1");
        let u2 = units.iter().find(|u| u.id == 2).expect("unit 2");
        assert_eq!(u1.x, 1);
        assert_eq!(u1.stride, 0);
        assert_eq!(u1.stride_age, 0);
        assert_eq!((u2.x, u2.y), (7, 0));
        assert_eq!(u2.hp, 240);
    }

    #[test]
    fn snapshot_omits_flash_until_without_mission() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_body());
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(!units.is_empty());
        for unit in units.iter() {
            assert_eq!(unit.flash_until, 0);
            let encoded = serde_json::to_value(unit).unwrap();
            assert!(encoded.get("flashUntil").is_none());
        }
    }

    /// Non-hardcoded building: rules Foundation paints a real multi-cell reserve.
    #[test]
    fn custom_rules_foundation_occupies_cells_at_start() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [4, 5],
            "rules": {
                "BuildingTypes": [["0", "CUSTB"]],
                "VehicleTypes": [["0", "HTK"]],
                "CUSTB": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Foundation", "3x2"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"]
                ]
            },
            "types": { "1": "CUSTB", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
            ]
        });
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected state, got {started:?}"
        );
        let battle = session.battle.as_ref().expect("battle started");
        // 3×2 from (1,1) → retained size after reserve.
        assert_eq!(battle.structure_size(1), Some((3, 2)));
        // Interior / edge cells of the footprint are occupied.
        assert!(!battle.can_place(1, 1, 1, 1));
        assert!(!battle.can_place(3, 1, 1, 1));
        assert!(!battle.can_place(2, 2, 1, 1));
        // Just outside the rectangle stays free.
        assert!(battle.can_place(4, 1, 1, 1));
        assert!(battle.can_place(1, 3, 1, 1));
    }

    /// start.foundations[id] beats rules Techno Foundation; invalid axes reject.
    #[test]
    fn explicit_foundation_override_beats_rules_size() {
        let mut body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "rules": {
                "BuildingTypes": [["0", "CUSTB"]],
                "VehicleTypes": [["0", "HTK"]],
                "CUSTB": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Foundation", "3x2"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"]
                ]
            },
            "types": { "1": "CUSTB", "2": "HTK" },
            "foundations": { "1": [2, 2] },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
            ]
        });
        let mut session = BattleSession::new();
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected state, got {started:?}"
        );
        let battle = session.battle.as_ref().expect("battle started");
        assert_eq!(battle.structure_size(1), Some((2, 2)));
        // Override 2×2 covers (1,1)..(2,2); (3,1) from rules 3×2 is free.
        assert!(!battle.can_place(2, 2, 1, 1));
        assert!(battle.can_place(3, 1, 1, 1));

        body["foundations"] = json!({ "1": [0, 2] });
        assert_eq!(
            handle(&mut BattleSession::new(), &body),
            BattleResponse::error("invalid_layout")
        );
        body["foundations"] = json!({ "1": [13, 2] });
        assert_eq!(
            handle(&mut BattleSession::new(), &body),
            BattleResponse::error("invalid_layout")
        );
        body["width"] = json!(14);
        let mut wide = BattleSession::new();
        assert!(matches!(
            handle(&mut wide, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            wide.battle.as_ref().unwrap().structure_size(1),
            Some((13, 2))
        );
    }

    /// Naval / WaterBound buildings set water mobility before reserve so footprints paint on water.
    #[test]
    fn water_bound_building_reserves_on_water_at_start() {
        // 2×2 water pad at (2,2)..(3,3) on an 8×6 map.
        let water = [2 + 2 * 8, 3 + 2 * 8, 2 + 3 * 8, 3 + 3 * 8];
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "waterBits": encode_blocked_bits(8, 6, &water),
            "voidBits": encode_blocked_bits(8, 6, &[]),
            "rules": {
                "BuildingTypes": [["0", "GAYARD"], ["1", "LANDB"]],
                "VehicleTypes": [["0", "HTK"]],
                "GAYARD": [
                    ["Strength", "1000"],
                    ["Sight", "4"],
                    ["Foundation", "2x2"],
                    ["Adjacent", "12"],
                    ["Factory", "UnitType"],
                    ["Naval", "yes"]
                ],
                "LANDB": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Foundation", "2x2"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"]
                ]
            },
            "types": { "1": "GAYARD", "2": "HTK", "3": "LANDB" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
                {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
            ]
        });
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected state, got {started:?}"
        );
        let battle = session.battle.as_ref().expect("battle started");
        assert_eq!(battle.structure_size(1), Some((2, 2)));
        assert!(!battle.can_place_water(2, 2, 1, 1));
        assert!(!battle.can_place_water(3, 3, 1, 1));
        // Land building on dry land still reserves via the original land path.
        assert_eq!(battle.structure_size(3), Some((2, 2)));
        assert!(!battle.can_place(0, 0, 1, 1));
    }

    /// Without water_bound, a building on water keeps land mobility and fails water reserve.
    #[test]
    fn land_building_on_water_skips_structure_reserve() {
        let water = [1 + 8, 2 + 8, 1 + 2 * 8, 2 + 2 * 8];
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "waterBits": encode_blocked_bits(8, 6, &water),
            "voidBits": encode_blocked_bits(8, 6, &[]),
            "rules": {
                "BuildingTypes": [["0", "LANDB"]],
                "VehicleTypes": [["0", "HTK"]],
                "LANDB": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Foundation", "2x2"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"]
                ]
            },
            "types": { "1": "LANDB", "2": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
            ]
        });
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected state, got {started:?}"
        );
        let battle = session.battle.as_ref().expect("battle started");
        assert_eq!(battle.structure_size(1), None);
        // Anchor still holds (1,1); a free water cell remains water-placeable.
        assert!(battle.can_place_water(2, 2, 1, 1));
    }

    /// Campaign reinforce of a water_bound building spirals onto water near the waypoint.
    #[test]
    fn campaign_reinforces_water_bound_building_onto_water() {
        let water = [
            4 + 2 * 8,
            5 + 2 * 8,
            4 + 3 * 8,
            5 + 3 * 8,
            4 + 4 * 8,
            5 + 4 * 8,
        ];
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": true,
            "waterBits": encode_blocked_bits(8, 6, &water),
            "voidBits": encode_blocked_bits(8, 6, &[]),
            "rules": {
                "BuildingTypes": [["0", "NAYARD"]],
                "InfantryTypes": [["0", "E1"]],
                "NAYARD": [
                    ["Strength", "1000"],
                    ["Sight", "4"],
                    ["Foundation", "2x2"],
                    ["Adjacent", "12"],
                    ["Factory", "UnitType"],
                    ["Naval", "yes"]
                ],
                "E1": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"]
                ]
            },
            "types": { "1": "E1" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
            ],
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]],
                "Waypoints": [["0", "2004"]],
                "TaskForces": [["0", "tfYard"]],
                "tfYard": [["0", "1,NAYARD"]],
                "TeamTypes": [["0", "teamYard"]],
                "teamYard": [
                    ["House", "Greece"],
                    ["TaskForce", "tfYard"],
                    ["Waypoint", "A"]
                ],
                "Tags": [["tagYard", "0,Yard,yardTrig"]],
                "Triggers": [["yardTrig", "Greece,<none>,Yard,0,1,1,1,0"]],
                "Events": [["yardTrig", "1,8,0,0"]],
                "Actions": [["yardTrig", "1,7,0,teamYard,0,0,0,0,A"]]
            }
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let yard: Vec<_> = units
            .iter()
            .filter(|u| u.type_id.as_deref() == Some("NAYARD"))
            .collect();
        assert_eq!(yard.len(), 1, "AnyEvent must reinforce the naval yard once");
        let yard = yard[0];
        assert_eq!(yard.kind, 2);
        // Strength 1000 vs baseline 800 → scaled from start hp 800 path via techno strength.
        assert_eq!(yard.hp, 1000);
        assert_eq!(yard.max_hp, Some(1000));
        assert!(
            water.contains(&usize::try_from(yard.x + yard.y * 8).unwrap()),
            "water-bound reinforce must sit on water, got ({},{})",
            yard.x,
            yard.y
        );
    }

    /// Old crowded start: a later mobile sits on a non-anchor cell of a multi-cell
    /// ordinary building. Prepare must not mark the full footprint into occupied.
    #[test]
    fn crowded_start_allows_mobile_on_ordinary_building_non_anchor() {
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "rules": {
                "BuildingTypes": [["0", "CUSTB"]],
                "InfantryTypes": [["0", "GI"]],
                "VehicleTypes": [["0", "HTK"]],
                "CUSTB": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Foundation", "3x2"]
                ],
                "GI": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"]
                ]
            },
            "types": { "1": "CUSTB", "2": "GI", "3": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
                // Non-anchor of 3×2 from (1,1): covers (1..3,1..2).
                {"id": 2, "side": 0, "kind": 0, "x": 2, "y": 1, "hp": 100},
                {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
            ]
        });
        let mut session = BattleSession::new();
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(units.iter().any(|u| u.id == 1 && u.kind == 2 && u.hp > 0));
        assert!(
            units
                .iter()
                .any(|u| u.id == 2 && u.kind == 0 && u.x == 2 && u.y == 1)
        );
        assert!(units.iter().any(|u| u.id == 3 && u.side == 1));

        // Same-cell anchor clash still rejects.
        let mut anchor_clash = body.clone();
        anchor_clash["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
            {"id": 2, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &anchor_clash),
            BattleResponse::error("invalid_layout")
        );

        // Neutral shelters remain strict: mobile on non-anchor footprint is invalid_layout.
        let mut shelter = start_body();
        shelter["rules"] = garrison_rules();
        shelter["types"] = json!({ "1": "GI", "2": "HTK", "3": "CIVH" });
        shelter["foundations"] = json!({ "3": [2, 2] });
        shelter["units"] = json!([
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 400},
            {"id": 1, "side": 0, "kind": 0, "x": 4, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &shelter),
            BattleResponse::error("invalid_layout")
        );
    }

    #[test]
    fn public_control_counts_require_a_visible_structure_and_keep_mobile_slots_private() {
        let body = json!({
            "op":"start", "profileId":"yuri", "width":16, "height":10, "blocked":[], "shroud":true,
            "rules":{
                "VehicleTypes":[["0","VAN"]], "BuildingTypes":[["0","MAST"],["1","POST"]],
                "VAN":[["Strength","100"],["Speed","5"],["Primary","Link"],["PipsDrawForAll","yes"]],
                "MAST":[["Strength","250"],["Primary","Link"],["PipsDrawForAll","yes"]],
                "POST":[["Strength","250"],["Primary","Link"]],
                "Link":[["Damage","4"],["Range","5"],["ROF","30"],["Warhead","Wave"]],
                "Wave":[["MindControl","yes"],["Verses","100%"]]
            },
            "types":{"1":"VAN","2":"MAST","3":"POST","4":"MAST","5":"VAN"},
            "units":[
                {"id":1,"kind":1,"side":0,"x":2,"y":3,"hp":100,"sight":4},
                {"id":2,"kind":2,"side":1,"x":3,"y":3,"hp":250},
                {"id":3,"kind":2,"side":1,"x":2,"y":4,"hp":250},
                {"id":4,"kind":2,"side":1,"x":14,"y":7,"hp":250},
                {"id":5,"kind":1,"side":1,"x":2,"y":2,"hp":100}
            ]
        });
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        for id in 1..=5 {
            assert_eq!(
                session
                    .battle
                    .as_ref()
                    .unwrap()
                    .control_load(id)
                    .unwrap()
                    .capacity,
                4
            );
            assert_eq!(session.control_load(id).is_some(), id <= 2, "id={id}");
        }
    }

    #[test]
    fn aircraft_capacity_uses_initial_load_and_hides_enemy_ammo() {
        let body = json!({
            "op": "start", "profileId": "ra2", "width": 8, "height": 6, "blocked": [],
            "rules": {
                "AircraftTypes": [["0", "JET"]],
                "VehicleTypes": [["0", "TRUCK"]],
                "JET": [["Strength", "200"], ["Speed", "10"], ["Sight", "6"],
                        ["AirportBound", "yes"], ["Ammo", "3"], ["InitialAmmo", "2"]],
                "TRUCK": [["Strength", "250"], ["Speed", "5"], ["Sight", "5"]]
            },
            "types": { "1": "JET", "2": "JET", "3": "TRUCK" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 2, "y": 2, "hp": 200},
                {"id": 2, "side": 1, "kind": 1, "x": 3, "y": 2, "hp": 200},
                {"id": 3, "side": 0, "kind": 1, "x": 1, "y": 3, "hp": 250}
            ]
        });
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.aircraft_ammo(1), Some((2, 3)));
        assert_eq!(
            session.battle.as_ref().unwrap().aircraft_ammo(2),
            Some((2, 3))
        );
        assert_eq!(session.aircraft_ammo(2), None);
        assert_eq!(session.aircraft_ammo(3), None);
        assert_eq!(session.docked_aircraft(1), None);
        assert_eq!(session.docked_aircraft(3), None);
    }

    /// Air + ground may share a start cell; dual-air / void / dual-ground still reject.
    #[test]
    fn air_ground_layers_share_cell_and_reject_same_layer() {
        let air_rules = json!({
            "InfantryTypes": [["0", "GI"]],
            "VehicleTypes": [["0", "HTK"]],
            "AircraftTypes": [["0", "ORCA"]],
            "BuildingTypes": [["0", "CUSTB"]],
            "GI": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"]
            ],
            "ORCA": [
                ["Strength", "200"],
                ["Speed", "10"],
                ["Sight", "6"]
            ],
            "CUSTB": [
                ["Strength", "800"],
                ["Sight", "4"],
                ["Foundation", "1x1"]
            ]
        });

        // Opening: flyer over infantry at the same coordinate (air + ground layers).
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "rules": air_rules,
            "types": { "1": "GI", "2": "ORCA", "3": "CUSTB", "4": "HTK" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 0, "kind": 1, "x": 2, "y": 2, "hp": 240},
                {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800},
                {"id": 4, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
            ]
        });
        let mut session = BattleSession::new();
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(
            units
                .iter()
                .any(|u| u.id == 1 && u.kind == 0 && u.x == 2 && u.y == 2 && u.hp > 0)
        );
        assert!(
            units
                .iter()
                .any(|u| u.id == 2 && u.kind == 1 && u.x == 2 && u.y == 2 && u.hp > 0)
        );

        // Flyer may also sit over a building anchor.
        let mut over_building = body.clone();
        over_building["types"] = json!({ "1": "ORCA", "2": "CUSTB", "3": "HTK" });
        over_building["units"] = json!([
            {"id": 1, "side": 0, "kind": 1, "x": 3, "y": 3, "hp": 240},
            {"id": 2, "side": 0, "kind": 2, "x": 3, "y": 3, "hp": 800},
            {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        let over = handle(&mut BattleSession::new(), &over_building);
        let BattleResponse::State {
            units: over_units, ..
        } = over
        else {
            panic!("expected state over building, got {over:?}");
        };
        assert!(
            over_units
                .iter()
                .any(|u| u.id == 1 && u.x == 3 && u.y == 3 && u.hp > 0)
        );
        assert!(over_units.iter().any(|u| u.id == 2
            && u.kind == 2
            && u.x == 3
            && u.y == 3
            && u.hp > 0));

        // Two flyers on the same cell → invalid_layout.
        let mut dual_air = body.clone();
        dual_air["types"] = json!({ "1": "ORCA", "2": "ORCA", "3": "HTK" });
        dual_air["units"] = json!([
            {"id": 1, "side": 0, "kind": 1, "x": 2, "y": 2, "hp": 240},
            {"id": 2, "side": 0, "kind": 1, "x": 2, "y": 2, "hp": 240},
            {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &dual_air),
            BattleResponse::error("invalid_layout")
        );

        // Flyer on a void cell → invalid_layout (surfaces bound).
        let mut on_void = body.clone();
        on_void["types"] = json!({ "1": "ORCA", "2": "HTK" });
        on_void["voidBits"] = json!(encode_blocked_bits(8, 6, &[2 + 2 * 8]));
        on_void["units"] = json!([
            {"id": 1, "side": 0, "kind": 1, "x": 2, "y": 2, "hp": 240},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &on_void),
            BattleResponse::error("invalid_layout")
        );

        // Two ground units on the same cell still reject.
        let mut dual_ground = body.clone();
        dual_ground["types"] = json!({ "1": "GI", "2": "GI", "3": "HTK" });
        dual_ground["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        assert_eq!(
            handle(&mut BattleSession::new(), &dual_ground),
            BattleResponse::error("invalid_layout")
        );
    }

    fn oil_facility_rules() -> serde_json::Value {
        json!({
            "InfantryTypes": [["0", "ENG"]],
            "VehicleTypes": [["0", "HTK"]],
            "BuildingTypes": [["0", "OIL"], ["1", "GACNST"]],
            "ENG": [
                ["Strength", "100"],
                ["Speed", "4"],
                ["Sight", "5"],
                ["Engineer", "yes"],
                ["Primary", "none"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"],
                ["Primary", "105mm"]
            ],
            "OIL": [
                ["Strength", "800"],
                ["Sight", "4"],
                ["Capturable", "yes"],
                ["ProduceCashStartup", "500"],
                ["ProduceCashAmount", "25"],
                ["ProduceCashDelay", "100"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Sight", "4"],
                ["Primary", "none"]
            ],
            "105mm": [
                ["Damage", "40"],
                ["Range", "4"],
                ["ROF", "40"],
                ["Warhead", "AP"]
            ],
            "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
        })
    }

    #[test]
    fn oil_startup_bonus_resets_on_restart_and_keeps_session_on_bad_start() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["rules"] = oil_facility_rules();
        body["types"] = json!({ "1": "ENG", "2": "HTK", "3": "OIL" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
            {"id": 2, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240},
            {"id": 3, "side": 3, "kind": 2, "x": 3, "y": 2, "hp": 800}
        ]);

        let started = handle(&mut session, &body);
        let BattleResponse::State {
            credits: start_credits,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(start_credits, SKIRMISH_ECONOMY_CREDITS);

        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "capture", "id": 1, "target": 3})
            ),
            BattleResponse::State { .. }
        ));

        let mut captured_credits = None;
        for _ in 0..8 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let BattleResponse::State { units, credits, .. } = stepped else {
                panic!("expected state");
            };
            if units.iter().any(|u| u.id == 3 && u.side == 0) {
                captured_credits = Some(credits);
                break;
            }
        }
        let after_capture = captured_credits.expect("engineer should capture oil within 8 steps");
        assert_eq!(
            after_capture,
            start_credits.saturating_add(500),
            "neutral→player pays ProduceCashStartup once"
        );

        // Successful restart rebuilds Facilities; credits return to opening stock.
        let restarted = handle(&mut session, &body);
        let BattleResponse::State {
            tick,
            credits: restart_credits,
            ..
        } = restarted
        else {
            panic!("expected state, got {restarted:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(restart_credits, SKIRMISH_ECONOMY_CREDITS);

        handle(&mut session, &json!({"op": "step", "ticks": 2}));
        let mid = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State {
            tick: mid_tick,
            credits: mid_credits,
            ..
        } = mid
        else {
            panic!("expected state");
        };
        assert_eq!(mid_tick, 2);

        let mut bad = body.clone();
        bad["profileId"] = json!("missing");
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("unknown_profile")
        );
        let kept = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State {
            tick: kept_tick,
            credits: kept_credits,
            ..
        } = kept
        else {
            panic!("expected state");
        };
        assert_eq!(kept_tick, mid_tick);
        assert_eq!(kept_credits, mid_credits);
    }

    /// Oil income must be available before the first production installment.
    #[test]
    fn same_tick_oil_funds_buildspeed_queue_before_factory_charge() {
        const OIL_AMOUNT: u32 = 25;
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "startingCredits": 0,
            "rules": {
                "General": [
                    ["BuildSpeed", ".7"],
                    ["MultipleFactory", ".8"],
                    ["WallBuildSpeedCoefficient", "3"],
                    ["LowPowerPenaltyModifier", "1"],
                    ["MinLowPowerProductionSpeed", ".5"],
                    ["MaxLowPowerProductionSpeed", ".8"]
                ],
                "BuildingTypes": [["0", "GACNST"], ["1", "GAPOWR"], ["2", "OIL"]],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "3000"],
                    ["Power", "0"],
                    ["Factory", "BuildingType"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["Sight", "4"]
                ],
                "GAPOWR": [
                    ["Strength", "750"],
                    ["Cost", "800"],
                    ["Power", "200"],
                    ["Prerequisite", "GACNST"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "4"],
                    ["BuildCat", "Power"]
                ],
                "OIL": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Capturable", "yes"],
                    ["ProduceCashStartup", "0"],
                    ["ProduceCashAmount", "25"],
                    ["ProduceCashDelay", "10"]
                ]
            },
            "types": { "1": "GACNST", "2": "OIL" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 0, "kind": 2, "x": 4, "y": 2, "hp": 800},
                {"id": 3, "side": 1, "kind": 1, "x": 9, "y": 9, "hp": 240}
            ]
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State {
            credits: start_credits,
            ..
        } = started
        else {
            panic!("expected state, got {started:?}");
        };
        assert_eq!(start_credits, 0);

        let built = handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"}));
        let BattleResponse::State {
            credits: after_build,
            queues,
            current,
            ..
        } = built
        else {
            panic!("expected state after build, got {built:?}");
        };
        assert_eq!(
            after_build, 0,
            "BuildSpeed path must not pre-deduct on enqueue"
        );
        assert!(current.is_some());
        let queues = queues.expect("queued GAPOWR");
        assert_eq!(queues[0].head.type_id, "GAPOWR");
        assert_eq!(
            queues[0].head.total, 486,
            "800 plant / single yard / full power"
        );

        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        let BattleResponse::State {
            credits,
            queues: after_queues,
            current: after_current,
            ..
        } = stepped
        else {
            panic!("expected state after step, got {stepped:?}");
        };
        assert_eq!(credits, 0, "no grant or charge before either timer expires");
        let after_queues = after_queues.expect("queue survives charge");
        assert_eq!(after_queues[0].head.type_id, "GAPOWR");
        assert!(!after_queues[0].head.ready);
        assert_eq!(after_queues[0].head.total, 486);
        assert_eq!(after_queues[0].head.remaining, 486);
        let after_current = after_current.expect("current head");
        assert_eq!(after_current.type_id, "GAPOWR");
        assert_eq!(after_current.remaining, 486);

        // First stage completes on step nine.
        let stepped2 = handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let BattleResponse::State {
            credits: credits2,
            queues: queues2,
            current: current2,
            ..
        } = stepped2
        else {
            panic!("expected state after second step, got {stepped2:?}");
        };
        assert_eq!(credits2, OIL_AMOUNT - 15);
        let queues2 = queues2.expect("queue survives first charge");
        assert_eq!(queues2[0].head.type_id, "GAPOWR");
        assert!(!queues2[0].head.ready);
        assert_eq!(queues2[0].head.remaining, 477);
        let current2 = current2.expect("current head after first charge");
        assert_eq!(current2.type_id, "GAPOWR");
        assert_eq!(current2.remaining, 477);
    }

    /// Minimal rules for session `{op:support}` paradrop tests.
    fn para_support_rules(recharge: &str) -> serde_json::Value {
        json!({
            "SuperWeaponTypes": [["0", "ParaDrop"]],
            "ParaDrop": [
                ["Type", "ParaDrop"],
                ["RechargeTime", recharge],
                ["SidebarImage", "PARAICON"],
                ["IsPowered", "no"]
            ],
            "InfantryTypes": [["0", "E1"]],
            "AircraftTypes": [["0", "PDPLANE"]],
            "BuildingTypes": [["0", "GAPAD"], ["1", "GACNST"]],
            "E1": [
                ["Strength", "125"],
                ["Speed", "4"],
                ["Sight", "5"]
            ],
            "PDPLANE": [
                ["Strength", "200"],
                ["Speed", "12"],
                ["Sight", "6"]
            ],
            "GAPAD": [
                ["Strength", "1000"],
                ["Sight", "4"],
                ["SuperWeapon", "ParaDrop"]
            ],
            "GACNST": [
                ["Strength", "1000"],
                ["Sight", "4"]
            ],
            "General": [
                ["AllyParaDropInf", "E1"],
                ["AllyParaDropNum", "1"],
                ["SovParaDropInf", "E1"],
                ["SovParaDropNum", "1"],
                ["YuriParaDropInf", "E1"],
                ["YuriParaDropNum", "1"],
                ["AmerParaDropInf", "E1"],
                ["AmerParaDropNum", "1"]
            ]
        })
    }

    fn para_support_start(recharge: &str) -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 12,
            "height": 12,
            "blocked": [],
            "faction": 0,
            "rules": para_support_rules(recharge),
            "types": { "1": "GAPAD", "2": "E1" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 1, "kind": 0, "x": 10, "y": 10, "hp": 100}
            ]
        })
    }

    #[test]
    fn chrono_shift_confirms_both_cells_and_preserves_the_group_offsets() {
        let mut s = BattleSession::new();
        let mut start = para_support_start("0");
        start["rules"]["ParaDrop"][0][1] = json!("ChronoSphere");
        start["rules"]["VehicleTypes"] = json!([["0", "V"]]);
        start["rules"]["V"] = json!([
            ["Strength", "100"],
            ["Speed", "4"],
            ["Locomotor", "Vehicle"]
        ]);
        start["rules"]["InfantryTypes"] = json!([["0", "E1"], ["1", "T"]]);
        start["rules"]["T"] = json!([
            ["Strength", "100"],
            ["Speed", "4"],
            ["Locomotor", "Chrono"],
            ["Teleporter", "yes"]
        ]);
        start["types"] = json!({"1":"GAPAD","2":"E1","3":"V","4":"T","5":"E1"});
        start["units"] = json!([
            {"id":1,"side":0,"kind":2,"x":2,"y":2,"hp":800},
            {"id":2,"side":1,"kind":0,"x":10,"y":10,"hp":100},
            {"id":3,"side":0,"kind":1,"x":4,"y":4,"hp":100},
            {"id":4,"side":0,"kind":0,"x":4,"y":5,"hp":100},
            {"id":5,"side":0,"kind":0,"x":3,"y":4,"hp":100}
        ]);
        assert!(matches!(
            handle(&mut s, &start),
            BattleResponse::State { .. }
        ));
        let step = json!({"op":"step","ticks":1});
        // Even a zero-duration grant becomes ready on the first charge update.
        handle(&mut s, &step);
        assert!(s.can_place_chrono_source("ParaDrop", [4, 4]));
        let mut shift = json!({"op":"chronoShift","key":"ParaDrop","source":[4,4],"target":[-1,7]});
        assert_eq!(
            handle(&mut s, &shift),
            BattleResponse::error("invalid_support")
        );
        assert!(s.can_place_chrono_source("ParaDrop", [4, 4]));
        shift["target"] = json!([7, 7]);
        assert!(matches!(
            handle(&mut s, &shift),
            BattleResponse::State { .. }
        ));
        handle(&mut s, &step);
        let events: Vec<_> = s
            .drain_combat_visuals()
            .map(|(event, _)| event.kind)
            .collect();
        assert!(events.contains(&CombatVisualKind::ChronoBlast { destination: false }));
        assert!(events.contains(&CombatVisualKind::ChronoBlast { destination: true }));
        assert!(s.in_chrono_transition(3) && s.in_chrono_transition(4));
        let coord = |s: &BattleSession, id| {
            unit_by_sorted_id(s.battle.as_ref().unwrap().units(), id)
                .filter(|u| u.hp > 0)
                .map(|u| (u.x, u.y))
        };
        assert_eq!(coord(&s, 5), None);
        for _ in 0..61 {
            handle(&mut s, &step);
        }
        assert_eq!(coord(&s, 3), Some((4, 4)));
        handle(&mut s, &step);
        assert_eq!(coord(&s, 3), Some((7, 7)));
        assert_eq!(coord(&s, 4), Some((7, 8)));
        assert_eq!(s.warp_arrivals().count(), 2);
        assert_eq!(
            s.drain_combat_visuals()
                .filter(|(event, _)| matches!(
                    event.kind,
                    CombatVisualKind::WarpArrival {
                        defer_ring: true,
                        ..
                    }
                ))
                .count(),
            2
        );
        handle(&mut s, &step);
        assert!(!s.in_chrono_transition(3));
    }

    #[test]
    fn airborne_camera_is_audible_without_uncovering_its_ground_cell() {
        let mut s = BattleSession::new();
        let mut start = para_support_start("0");
        start["shroud"] = json!(true);
        assert!(matches!(
            handle(&mut s, &start),
            BattleResponse::State { .. }
        ));
        let (x, y) = (11, 11);
        assert!(!s.explored_cell(x, y));
        let b = s.battle.as_mut().unwrap();
        for side in [rera21_sim::battle::SIDE_ENEMY, SIDE_PLAYER] {
            b.power_visual(side, x, y, PowerPhase::SpyCamera);
        }
        s.collect_tick_fx(&mut Vec::new(), &mut Vec::new());
        let cameras = s
            .drain_combat_effects()
            .filter_map(|(e, _, _)| {
                matches!(e.kind, CombatVisualKind::Power(PowerPhase::SpyCamera)).then_some(e.side)
            })
            .collect::<Vec<_>>();
        assert_eq!(cameras, [SIDE_PLAYER]);
        assert!(!s.explored_cell(x, y));
    }

    #[test]
    fn reconnaissance_accepts_shroud_without_reporting_unrevealed_units() {
        let mut start = para_support_start("0");
        start["shroud"] = json!(true);
        start["rules"]["ParaDrop"][0][1] = json!("PsychicReveal");
        start["rules"]["CombatDamage"] = json!([["PsychicRevealRadius", "2"]]);
        start["units"] = json!([
            {"id":1,"side":0,"kind":2,"x":0,"y":0,"hp":800,"sight":1},
            {"id":2,"side":1,"kind":0,"x":10,"y":10,"hp":100},
            {"id":3,"side":1,"kind":0,"x":10,"y":1,"hp":100}
        ]);
        start["types"]["3"] = json!("E1");
        let mut s = BattleSession::new();
        let step = json!({"op":"step","ticks":1});
        assert!(matches!(
            handle(&mut s, &start),
            BattleResponse::State { .. }
        ));
        handle(&mut s, &step);
        assert!(!s.explored_cell(10, 10));
        let mut action = json!({"op":"support","key":"ParaDrop","x":12,"y":10});
        assert_eq!(
            handle(&mut s, &action),
            BattleResponse::error("invalid_support")
        );
        action["x"] = json!(10);
        let BattleResponse::State { units, .. } = handle(&mut s, &action) else {
            panic!("reconnaissance refused an unexplored playable cell");
        };
        assert!(units.iter().all(|u| u.side == SIDE_PLAYER));
        let BattleResponse::State { units, .. } = handle(&mut s, &step) else {
            panic!("missing state after exposure");
        };
        assert!(units.iter().any(|u| u.id == 2));
        assert!(!units.iter().any(|u| u.id == 3));
        assert!(s.explored_cell(10, 10));
        assert!(!s.explored_cell(10, 1));
    }

    #[test]
    fn support_rejects_no_session_lock_end_bounds_fog_grant_and_cooldown() {
        // No live fight → dedicated no_session (not bounds-on-zero-map).
        assert_eq!(
            handle(
                &mut BattleSession::new(),
                &json!({"op": "support", "key": "ParaDrop", "x": 1, "y": 1})
            ),
            BattleResponse::error("no_session")
        );

        // Campaign AnyEvent → LockInput (46) at tick 0.
        let mut locked = BattleSession::new();
        let mut lock_body = start_body();
        lock_body["campaign"] = json!(true);
        lock_body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Houses": [["0", "Greece"]],
            "Tags": [["t", "0,n,trig"]],
            "Triggers": [["trig", "Greece,<none>,n,0,1,1,1,0"]],
            "Events": [["trig", "1,8,0,0"]],
            "Actions": [["trig", "1,46,0,0,0,0,0,0,A"]]
        });
        assert!(matches!(
            handle(&mut locked, &lock_body),
            BattleResponse::State { .. }
        ));
        let locked_mission = handle(&mut locked, &json!({"op": "state"}));
        let BattleResponse::State { mission, .. } = &locked_mission else {
            panic!("expected state");
        };
        assert!(mission.as_ref().is_some_and(|m| m.input_locked));
        assert_eq!(
            handle(
                &mut locked,
                &json!({"op": "support", "key": "ParaDrop", "x": 1, "y": 1})
            ),
            BattleResponse::error("input_locked")
        );

        // Immediate campaign winner blocks support.
        let mut ended = BattleSession::new();
        let mut end_body = start_body();
        end_body["campaign"] = json!(true);
        end_body["rules"] = rules_sections();
        end_body["scenario"] = campaign_end_scenario(1, 0, 1);
        end_body["types"] = json!({ "1": "E1" });
        end_body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut ended, &end_body),
            BattleResponse::State {
                winner: Some(0),
                ..
            }
        ));
        assert_eq!(
            handle(
                &mut ended,
                &json!({"op": "support", "key": "ParaDrop", "x": 1, "y": 1})
            ),
            BattleResponse::error("input_locked")
        );

        // Live session: out of bounds / unknown key / cooldown / missing grant.
        let mut session = BattleSession::new();
        let started = handle(&mut session, &para_support_start("1"));
        let BattleResponse::State { support, .. } = &started else {
            panic!("expected state, got {started:?}");
        };
        let support = support.as_ref().expect("GAPAD grants ParaDrop");
        assert_eq!(support.len(), 1);
        assert!(!support[0].ready);
        assert_eq!(support[0].remaining, 900);

        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "support", "key": "ParaDrop", "x": -1, "y": 2})
            ),
            BattleResponse::error("invalid_support")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "support", "key": "ParaDrop", "x": 2, "y": 99})
            ),
            BattleResponse::error("invalid_support")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "support", "key": "MissingDrop", "x": 4, "y": 4})
            ),
            BattleResponse::error("invalid_support")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "support", "key": "ParaDrop", "x": 4, "y": 4})
            ),
            BattleResponse::error("invalid_support"),
            "cooldown must reject before ready"
        );

        // Building without SuperWeapon never owns the power.
        let mut bare = BattleSession::new();
        let mut bare_body = para_support_start("0");
        bare_body["types"] = json!({ "1": "GACNST", "2": "E1" });
        assert!(matches!(
            handle(&mut bare, &bare_body),
            BattleResponse::State { support: None, .. }
        ));
        assert_eq!(
            handle(
                &mut bare,
                &json!({"op": "support", "key": "ParaDrop", "x": 4, "y": 4})
            ),
            BattleResponse::error("invalid_support")
        );

        // Shroud: ready power still cannot land on an unexplored cell.
        let mut fog = BattleSession::new();
        let mut fog_body = para_support_start("0");
        fog_body["shroud"] = json!(true);
        fog_body["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1},
            {"id": 2, "side": 1, "kind": 0, "x": 10, "y": 10, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut fog, &fog_body),
            BattleResponse::State { .. }
        ));
        handle(&mut fog, &json!({"op": "step", "ticks": 1}));
        let fog_ready = handle(&mut fog, &json!({"op": "state"}));
        let BattleResponse::State { support, .. } = &fog_ready else {
            panic!("expected state");
        };
        assert!(support.as_ref().is_some_and(|s| s[0].ready));
        assert_eq!(
            handle(
                &mut fog,
                &json!({"op": "support", "key": "ParaDrop", "x": 10, "y": 10})
            ),
            BattleResponse::error("invalid_support")
        );
    }

    #[test]
    fn campaign_129_132_133_open_and_normal_turn_charge() {
        // Open: AnyEvent → 132 overlay + 129 at 90% on player-owned ParaDrop (rules index 0).
        let mut session = BattleSession::new();
        let mut body = para_support_start("10");
        body["campaign"] = json!(true);
        body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Houses": [["0", "Greece"]],
            "Tags": [["t", "0,n,open"], ["u", "0,n,later"]],
            "Triggers": [
                ["open", "Greece,<none>,n,0,1,1,1,0"],
                ["later", "Greece,<none>,n,0,1,1,1,0"]
            ],
            "Events": [
                ["open", "1,8,0,0"],
                ["later", "1,13,0,1"]
            ],
            "Actions": [
                ["open", "2,132,0,0,0,0,0,0,4500,129,0,0,0,0,0,0,90"],
                ["later", "1,133,0,0,0,0,0,0,0"]
            ]
        });
        let opened = handle(&mut session, &body);
        let BattleResponse::State { support, .. } = &opened else {
            panic!("expected open state, got {opened:?}");
        };
        let open_view = support.as_ref().expect("GAPAD grants ParaDrop");
        assert_eq!(
            open_view[0].total, 4500,
            "132 overlays full recharge on open"
        );
        // 90% of 4500 with SetPercentage fixed-point → 451 remaining.
        assert_eq!(open_view[0].remaining, 451);
        assert!(!open_view[0].ready);

        // One second after opening, 133 restores the original duration.
        for ticks in [8, 7] {
            let state = handle(&mut session, &json!({"op": "step", "ticks": ticks}));
            assert!(matches!(state, BattleResponse::State { .. }));
        }
        let after = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { support, .. } = &after else {
            panic!("expected state after step");
        };
        let later = support.as_ref().expect("still owned");
        assert_eq!(
            later[0].total, 9000,
            "133 restores rules RechargeTime ticks"
        );
        // All 15 charge ticks are preserved across the reset.
        assert_eq!(later[0].remaining, 436);

        // Enemy-owned trigger must not rewrite player charge (side gate).
        let mut foe = BattleSession::new();
        let mut foe_body = para_support_start("1");
        foe_body["campaign"] = json!(true);
        foe_body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
            "Houses": [["0", "Greece"], ["1", "Soviets"]],
            "Tags": [["t", "0,n,enemy"]],
            "Triggers": [["enemy", "Soviets,<none>,n,0,1,1,1,0"]],
            "Events": [["enemy", "1,8,0,0"]],
            "Actions": [["enemy", "1,129,0,0,0,0,0,0,50"]]
        });
        let foe_open = handle(&mut foe, &foe_body);
        let BattleResponse::State { support, .. } = &foe_open else {
            panic!("expected state");
        };
        assert_eq!(
            support.as_ref().unwrap()[0].remaining,
            900,
            "enemy-side 129 must not touch player support"
        );
    }

    #[test]
    fn falling_passenger_keeps_one_commandable_pose_through_touchdown() {
        use rera21_sim::battle::{KIND_INFANTRY, MOBILITY_LAND, SIDE_PLAYER, Unit};
        let mut session = BattleSession::new();
        let _ = handle(&mut session, &para_support_start("0"));
        let battle = session.battle.as_mut().unwrap();
        let mut reports = battle.board_airlift(1);
        let unit = Unit {
            id: 3,
            side: SIDE_PLAYER,
            kind: KIND_INFANTRY,
            x: 4,
            y: 4,
            hp: 125,
        };
        assert!(
            battle
                .release_paratrooper(unit, MOBILITY_LAND, 1, 450, false, &mut reports)
                .is_some()
        );
        for height in [450, 0] {
            if height == 0 {
                assert!(!session.battle.as_mut().unwrap().advance_paratrooper(3, 0));
            }
            let BattleResponse::State { units, .. } = session.state() else {
                panic!("expected state")
            };
            let mut matches = units.iter().filter(|u| u.id == 3);
            let pose = matches.next().unwrap();
            assert!(matches.next().is_none());
            assert!(pose.player_commands() && !pose.sortie);
            assert_eq!(pose.air_height, height);
        }
    }

    #[test]
    fn support_launch_marks_plane_sortie_and_rejects_player_orders() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &para_support_start("0"));
        let BattleResponse::State { support, .. } = &started else {
            panic!("expected state, got {started:?}");
        };
        assert!(support.as_ref().is_some_and(|s| !s[0].ready));

        // RechargeTime=0 becomes ready after one charge tick.
        handle(&mut session, &json!({"op": "step", "ticks": 1}));
        let ready = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State { support, units, .. } = &ready else {
            panic!("expected state");
        };
        assert!(support.as_ref().is_some_and(|s| s[0].ready));
        let before_ids: HashSet<u32> = units.iter().map(|u| u.id).collect();

        let launched = handle(
            &mut session,
            &json!({"op": "support", "key": "ParaDrop", "x": 4, "y": 4}),
        );
        let BattleResponse::State { units, support, .. } = &launched else {
            panic!("expected state after launch, got {launched:?}");
        };
        assert!(
            support.as_ref().is_some_and(|s| !s[0].ready),
            "successful launch resets charge"
        );
        let plane = units
            .iter()
            .find(|u| u.sortie && !before_ids.contains(&u.id))
            .expect("paradrop plane must appear with sortie=true");
        assert_eq!(plane.type_id.as_deref(), Some("PDPLANE"));
        assert_eq!(plane.side, 0);
        assert!(plane.hp > 0);

        // Sortie craft are not player-orderable (move / stop / attack-move / guard).
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [plane.id], "x": 5, "y": 5})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "stop", "ids": [plane.id]})),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attackMove", "ids": [plane.id], "x": 5, "y": 5})
            ),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "guard", "ids": [plane.id]})),
            BattleResponse::error("invalid_request")
        );
    }

    #[test]
    fn start_request_default_is_empty_with_normal_difficulty() {
        let req = StartRequest::default();
        assert_eq!(req.profile_id, "");
        assert_eq!(req.width, 0);
        assert_eq!(req.height, 0);
        assert!(req.blocked.is_empty());
        assert!(req.blocked_bits.is_empty());
        assert!(req.water_bits.is_empty());
        assert!(req.void_bits.is_empty());
        assert!(req.units.is_empty());
        assert!(!req.campaign);
        assert!(req.rules.is_none());
        assert!(req.scenario.is_none());
        assert!(req.types.is_empty());
        assert_eq!(req.faction, 0);
        assert!(req.ore.is_empty());
        assert!(req.gem_cells.is_empty());
        assert!(!req.shroud);
        assert!(req.owners.is_empty());
        assert!(req.object_tags.is_empty());
        assert!(req.sleeping.is_empty());
        assert!(!req.skirmish_ai);
        assert_eq!(req.difficulty, "normal");
        assert!(req.foundations.is_empty());
        assert!(req.starting_credits.is_none());
        assert!(req.skirmish_seats.is_empty());
        assert!(!req.short_game);
        assert_eq!(req.simulation_seed, 0);
    }

    #[test]
    fn simulation_seed_defaults_and_accepts_json_field() {
        // Missing field → 0 (serde default + Default).
        let bare: StartRequest = serde_json::from_value(json!({
            "profileId": "",
            "width": 1,
            "height": 1,
            "blocked": [],
            "units": []
        }))
        .expect("start without simulationSeed");
        assert_eq!(bare.simulation_seed, 0);
        assert_eq!(StartRequest::default().simulation_seed, 0);

        // Explicit native seed survives typed decode.
        let seeded: StartRequest = serde_json::from_value(json!({
            "profileId": "",
            "width": 1,
            "height": 1,
            "blocked": [],
            "units": [],
            "simulationSeed": 5489
        }))
        .expect("start with simulationSeed");
        assert_eq!(seeded.simulation_seed, 5489);
    }

    #[test]
    fn fresh_skirmish_seed_is_nonzero_and_diverges() {
        let a = fresh_skirmish_seed();
        let b = fresh_skirmish_seed();
        assert_ne!(a, 0);
        assert_ne!(b, 0);
        assert_ne!(a, b);
        // Exported Random must accept the host seed for country-range draws.
        let mut rng = Random::from_seed(a);
        let draw = rng.range_inclusive(0, 9);
        assert!(draw <= 9);
        let mut again = Random::from_seed(a);
        assert_eq!(again.range_inclusive(0, 9), draw);
    }

    #[test]
    fn starting_credits_explicit_default_and_overflow_via_handle_and_dispatch() {
        fn parse(value: &serde_json::Value) -> Request {
            serde_json::from_value(value.clone()).expect("request json")
        }
        fn skirmish_with_rules() -> serde_json::Value {
            let mut body = start_body();
            body["rules"] = rules_sections();
            body["skirmishAi"] = json!(true);
            body["types"] = json!({ "1": "E1", "2": "HTK", "3": "GACNST" });
            body
        }

        // Explicit: native JSON + typed dispatch agree on custom opening credits.
        let mut explicit = skirmish_with_rules();
        explicit["startingCredits"] = json!(5_000);
        let mut via_handle = BattleSession::new();
        let mut via_dispatch = BattleSession::new();
        let started_h = handle(&mut via_handle, &explicit);
        let started_d = via_dispatch.dispatch(parse(&explicit));
        assert_eq!(started_h, started_d);
        let BattleResponse::State {
            credits: explicit_credits,
            ..
        } = started_h
        else {
            panic!("expected state, got {started_h:?}");
        };
        assert_eq!(explicit_credits, 5_000);

        // Default: omit startingCredits → skirmish 10000 on both entries.
        let omitted = skirmish_with_rules();
        let Request::Start(legacy) = parse(&omitted) else {
            panic!("expected start");
        };
        assert!(legacy.starting_credits.is_none());
        let mut default_h = BattleSession::new();
        let mut default_d = BattleSession::new();
        let def_h = handle(&mut default_h, &omitted);
        let def_d = default_d.dispatch(parse(&omitted));
        assert_eq!(def_h, def_d);
        let BattleResponse::State {
            credits: default_credits,
            ..
        } = def_h
        else {
            panic!("expected state, got {def_h:?}");
        };
        assert_eq!(default_credits, SKIRMISH_ECONOMY_CREDITS);

        for ok in [0_u32, 100_000, 100_001, u32::MAX] {
            let mut body = skirmish_with_rules();
            body["startingCredits"] = json!(ok);
            let mut h = BattleSession::new();
            let mut d = BattleSession::new();
            let resp_h = handle(&mut h, &body);
            let resp_d = d.dispatch(parse(&body));
            assert_eq!(resp_h, resp_d);
            let BattleResponse::State { credits, .. } = resp_h else {
                panic!("expected state for {ok}");
            };
            assert_eq!(credits, ok);
        }

        handle(&mut via_handle, &json!({"op": "step", "ticks": 2}));
        via_dispatch.dispatch(Request::Step {
            ticks: 2,
            selected: Vec::new(),
        });
        let mid_h = handle(&mut via_handle, &json!({"op": "state"}));
        let mid_d = via_dispatch.dispatch(Request::State {});
        assert_eq!(mid_h, mid_d);
        let BattleResponse::State {
            tick: mid_tick,
            credits: mid_credits,
            ..
        } = mid_h
        else {
            panic!("expected mid state");
        };
        assert_eq!(mid_tick, 2);

        let mut over = skirmish_with_rules();
        over["startingCredits"] = json!(u64::from(u32::MAX) + 1);
        assert_eq!(
            handle(&mut via_handle, &over),
            BattleResponse::error("invalid_request")
        );
        let kept_h = handle(&mut via_handle, &json!({"op": "state"}));
        let kept_d = via_dispatch.dispatch(Request::State {});
        assert_eq!(kept_h, kept_d);
        let BattleResponse::State {
            tick: kept_tick,
            credits: kept_credits,
            ..
        } = kept_h
        else {
            panic!("expected kept state");
        };
        assert_eq!(kept_tick, mid_tick);
        assert_eq!(kept_credits, mid_credits);

        // Campaign ignores startingCredits (no skirmish override / no range reject).
        let mut campaign = start_body();
        campaign["campaign"] = json!(true);
        campaign["rules"] = rules_sections();
        campaign["startingCredits"] = json!(100_001);
        campaign["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"], ["Credits", "42"]],
            "Houses": [["0", "Greece"]],
        });
        campaign["types"] = json!({ "1": "E1" });
        campaign["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        let camp = handle(&mut BattleSession::new(), &campaign);
        let BattleResponse::State {
            credits: camp_credits,
            ..
        } = camp
        else {
            panic!("expected campaign state, got {camp:?}");
        };
        assert_eq!(camp_credits, 4_200);
    }

    #[test]
    fn handle_and_dispatch_agree_on_normal_error_and_boundary() {
        fn parse(value: &serde_json::Value) -> Request {
            serde_json::from_value(value.clone()).expect("request json")
        }

        // Normal: start then step via both entries yield identical responses.
        let body = start_body();
        let mut via_handle = BattleSession::new();
        let mut via_dispatch = BattleSession::new();
        let started_h = handle(&mut via_handle, &body);
        let started_d = via_dispatch.dispatch(parse(&body));
        assert_eq!(started_h, started_d);
        assert!(matches!(started_h, BattleResponse::State { tick: 0, .. }));

        let step = json!({"op": "step", "ticks": 3});
        let stepped_h = handle(&mut via_handle, &step);
        let stepped_d = via_dispatch.dispatch(parse(&step));
        assert_eq!(stepped_h, stepped_d);
        assert!(matches!(stepped_h, BattleResponse::State { tick: 3, .. }));

        // Error: unknown profile rejected equally; prior fight kept on both paths.
        let mut bad = start_body();
        bad["profileId"] = json!("missing");
        let err_h = handle(&mut via_handle, &bad);
        let err_d = via_dispatch.dispatch(parse(&bad));
        assert_eq!(err_h, err_d);
        assert_eq!(err_h, BattleResponse::error("unknown_profile"));
        assert!(matches!(
            handle(&mut via_handle, &json!({"op": "state"})),
            BattleResponse::State { tick: 3, .. }
        ));
        assert!(matches!(
            via_dispatch.dispatch(Request::State {}),
            BattleResponse::State { tick: 3, .. }
        ));

        // Boundary: ticks 1 and 8 both accepted; ticks 0 / 9 rejected equally.
        for ticks in [1_u32, 8] {
            let mut h = BattleSession::new();
            let mut d = BattleSession::new();
            assert_eq!(
                handle(&mut h, &start_body()),
                d.dispatch(parse(&start_body()))
            );
            let step = json!({"op": "step", "ticks": ticks});
            assert_eq!(handle(&mut h, &step), d.dispatch(parse(&step)));
        }
        for ticks in [0_u32, 9] {
            let mut h = BattleSession::new();
            let mut d = BattleSession::new();
            handle(&mut h, &start_body());
            d.dispatch(parse(&start_body()));
            let step = json!({"op": "step", "ticks": ticks});
            let resp_h = handle(&mut h, &step);
            let resp_d = d.dispatch(parse(&step));
            assert_eq!(resp_h, resp_d);
            assert_eq!(resp_h, BattleResponse::error("invalid_ticks"));
        }

        // Boundary: locked input rejects move on both entries; start/step/state still allowed.
        let mut lock_body = start_body();
        lock_body["campaign"] = json!(true);
        lock_body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Houses": [["0", "Greece"]],
            "Tags": [["t", "0,n,trig"]],
            "Triggers": [["trig", "Greece,<none>,n,0,1,1,1,0"]],
            "Events": [["trig", "1,8,0,0"]],
            "Actions": [["trig", "1,46,0,0,0,0,0,0,A"]]
        });
        let mut locked_h = BattleSession::new();
        let mut locked_d = BattleSession::new();
        assert!(matches!(
            handle(&mut locked_h, &lock_body),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            locked_d.dispatch(parse(&lock_body)),
            BattleResponse::State { .. }
        ));
        let move_cmd = json!({"op": "move", "ids": [1], "x": 2, "y": 2});
        assert_eq!(
            handle(&mut locked_h, &move_cmd),
            BattleResponse::error("input_locked")
        );
        assert_eq!(
            locked_d.dispatch(parse(&move_cmd)),
            BattleResponse::error("input_locked")
        );
        assert!(matches!(
            handle(&mut locked_h, &json!({"op": "state"})),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            locked_d.dispatch(Request::State {}),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn skirmish_empty_seats_stay_legacy_compatible() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["skirmishSeats"] = json!([]);
        let BattleResponse::State { units, .. } = handle(&mut session, &body) else {
            panic!("empty seats must start like legacy");
        };
        assert!(units.iter().any(|u| u.side == 0));
        assert!(units.iter().any(|u| u.side == 1));

        // Skip computer seat 1: only sides 0 and 4.
        let mut skip = start_body();
        skip["width"] = json!(12);
        skip["height"] = json!(8);
        skip["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 4, "kind": 0, "x": 10, "y": 6, "hp": 100},
            {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]);
        skip["skirmishSeats"] = json!([
            {"side": 0, "team": 0, "cpu": 0},
            {"side": 4, "team": 0, "cpu": 2}
        ]);
        let BattleResponse::State { units, .. } = handle(&mut session, &skip) else {
            panic!("skipped seat 1 with side 4 must start");
        };
        assert!(units.iter().any(|u| u.side == 4));
        assert!(!units.iter().any(|u| u.side == 1));
    }

    #[test]
    fn skirmish_illegal_start_does_not_pollute_session() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start_body()),
            BattleResponse::State { tick: 0, .. }
        ));
        handle(&mut session, &json!({"op": "step", "ticks": 2}));

        let mut bad = start_body();
        bad["skirmishSeats"] = json!([
            {"side": 0, "team": 1, "cpu": 0},
            {"side": 1, "team": 1, "cpu": 2}
        ]);
        assert_eq!(
            handle(&mut session, &bad),
            BattleResponse::error("invalid_request"),
            "all-same non-zero team must reject"
        );

        let mut campaign = start_body();
        campaign["campaign"] = json!(true);
        campaign["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        campaign["skirmishSeats"] = json!([
            {"side": 0, "team": 0, "cpu": 0},
            {"side": 1, "team": 0, "cpu": 1}
        ]);
        assert_eq!(
            handle(&mut session, &campaign),
            BattleResponse::error("invalid_request")
        );

        assert!(matches!(
            handle(&mut session, &json!({"op": "state"})),
            BattleResponse::State { tick: 2, .. }
        ));
    }

    #[test]
    fn skirmish_same_team_command_boundary() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["width"] = json!(12);
        body["height"] = json!(8);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
            {"id": 2, "side": 1, "kind": 0, "x": 3, "y": 1, "hp": 100},
            {"id": 3, "side": 4, "kind": 0, "x": 10, "y": 6, "hp": 100},
            {"id": 4, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
        ]);
        body["skirmishSeats"] = json!([
            {"side": 0, "team": 1, "cpu": 0},
            {"side": 1, "team": 1, "cpu": 2},
            {"side": 4, "team": 0, "cpu": 1}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 2})
            ),
            BattleResponse::error("invalid_request"),
            "same-team ally is not a legal attack target"
        );
        assert!(
            matches!(
                handle(
                    &mut session,
                    &json!({"op": "attack", "ids": [1], "target": 3})
                ),
                BattleResponse::State { .. }
            ),
            "hostile side 4 must accept attack"
        );
    }

    #[test]
    fn skirmish_rejects_seat_list_longer_than_161() {
        let mut session = BattleSession::new();
        let mut seats = vec![
            json!({"side": 0, "team": 0, "cpu": 0}),
            json!({"side": 1, "team": 0, "cpu": 1}),
        ];
        while seats.len() < 162 {
            seats.push(json!({"side": 1, "team": 0, "cpu": 1}));
        }
        let mut body = start_body();
        body["skirmishSeats"] = json!(seats);
        assert_eq!(
            handle(&mut session, &body),
            BattleResponse::error("invalid_request"),
            "more than 161 seats must reject before seat scan"
        );
    }

    #[test]
    fn skirmish_ally_opens_vision_enemy_stays_hidden() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["width"] = json!(16);
        body["height"] = json!(12);
        body["blocked"] = json!([]);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100, "sight": 1},
            {"id": 2, "side": 1, "kind": 0, "x": 1, "y": 0, "hp": 100, "sight": 4},
            {"id": 3, "side": 4, "kind": 0, "x": 15, "y": 11, "hp": 100, "sight": 1},
            {"id": 4, "side": 0, "kind": 2, "x": 0, "y": 1, "hp": 800, "sight": 1}
        ]);
        body["skirmishSeats"] = json!([
            {"side": 0, "team": 2, "cpu": 0},
            {"side": 1, "team": 2, "cpu": 2},
            {"side": 4, "team": 0, "cpu": 1}
        ]);
        let BattleResponse::State { units, vision, .. } = handle(&mut session, &body) else {
            panic!("expected shroud skirmish start");
        };
        assert!(vision.is_some());
        assert!(
            units.iter().any(|u| u.id == 2 && u.side == 1),
            "configured ally must stay visible"
        );
        assert!(
            !units.iter().any(|u| u.id == 3),
            "far hostile must stay hidden under shroud"
        );
        // Ally sight near (1,0) should explore that cell for the player.
        let bits = vision.as_ref().expect("vision").bits.as_str();
        assert!(!bits.is_empty());
    }

    /// Player infantry-only vs enemy yard: short game ends, normal keeps fighting.
    fn seated_infantry_vs_yard(short_game: bool) -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "shortGame": short_game,
            "skirmishSeats": [
                {"side": 0, "team": 0, "cpu": 0},
                {"side": 1, "team": 0, "cpu": 2}
            ],
            "rules": rules_sections(),
            "types": { "1": "E1", "2": "GACNST" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 2, "x": 6, "y": 4, "hp": 800}
            ]
        })
    }

    #[test]
    fn only_local_defeat_opens_the_closing_world_and_projected_planes() {
        let mut session = BattleSession::new();
        let mut req = seated_infantry_vs_yard(true);
        req["shroud"] = json!(true);
        req["width"] = json!(64);
        req["height"] = json!(64);
        req["units"][1]["x"] = json!(48);
        req["units"][1]["y"] = json!(48);
        let far = |s: &BattleSession| {
            (
                s.explored_cell(32, 32),
                s.screen_sight.as_ref().unwrap().plane.is_explored(32, 32),
            )
        };
        for (local, enemy) in [(0, 1), (1, 0)] {
            req["units"][0]["side"] = json!(local);
            req["units"][1]["side"] = json!(enemy);
            let start = handle(&mut session, &req);
            assert!(matches!(start, BattleResponse::State { .. }), "{start:?}");
            session.settlement.set_savour_delay(3);
            assert!(session.skirmish_announced_defeats().is_empty());
            assert_eq!(far(&session), (false, false));
            let initial_radar = session.local_radar_online();
            assert_ne!(initial_radar, Some(true));
            for tick in 1..=3 {
                let state = handle(&mut session, &json!({"op":"step","ticks":1}));
                let BattleResponse::State { units, .. } = state else {
                    panic!()
                };
                let defeated = local == 0;
                assert_eq!(far(&session), (defeated, defeated));
                let radar = if defeated && tick < 3 {
                    Some(true)
                } else {
                    initial_radar
                };
                assert_eq!(session.local_radar_online(), radar);
                let bank = session.bindings.vision_bank().unwrap();
                assert!(!bank.get(0).unwrap().is_explored(32, 32));
                assert!(units.iter().any(|u| u.id == 2));
                if tick < 3 {
                    assert_eq!(session.skirmish_announcement(), Some(enemy));
                    assert_eq!(session.skirmish_announced_defeats(), &[local]);
                } else {
                    assert_eq!(session.skirmish_announcement(), None);
                    assert!(session.skirmish_announced_defeats().is_empty());
                }
            }
        }
    }

    #[test]
    fn skirmish_assists_are_fixed_at_start_and_part_of_sync() {
        let mut baseline = BattleSession::new();
        let req = seated_infantry_vs_yard(false);
        assert!(matches!(
            handle(&mut baseline, &req),
            BattleResponse::State { .. }
        ));
        let mut stamps = std::collections::BTreeSet::new();
        for miner in [false, true] {
            for ai in [false, true] {
                let mut start = req.clone();
                start["skirmishAssists"] = json!({"minerLane": miner, "aiExit": ai});
                let mut a = BattleSession::new();
                let mut b = BattleSession::new();
                for session in [&mut a, &mut b] {
                    assert!(matches!(
                        handle(session, &start),
                        BattleResponse::State { .. }
                    ));
                    let world = session.battle.as_ref().unwrap();
                    assert_eq!(
                        (world.miner_lane_assist(), world.ai_exit_assist()),
                        (miner, ai)
                    );
                }
                if !miner && !ai {
                    assert_eq!(a.sync_stamp(), baseline.sync_stamp());
                    assert_eq!(a.save_stamp(), baseline.save_stamp());
                }
                assert!(stamps.insert(a.sync_stamp().unwrap()));
                for _ in 0..20 {
                    for session in [&mut a, &mut b] {
                        assert!(matches!(
                            handle(session, &json!({"op":"step","ticks":1})),
                            BattleResponse::State { .. }
                        ));
                    }
                    let world = a.battle.as_mut().unwrap();
                    world.set_miner_lane_assist(!miner);
                    world.set_ai_exit_assist(!ai);
                    assert_eq!(
                        (world.miner_lane_assist(), world.ai_exit_assist()),
                        (miner, ai)
                    );
                    assert_eq!(a.sync_stamp(), b.sync_stamp());
                }
                assert!(matches!(handle(&mut a, &req), BattleResponse::State { .. }));
                assert_eq!(a.sync_stamp(), baseline.sync_stamp());
            }
        }
        let mut story = start_body();
        story["campaign"] = json!(true);
        story["skirmishAssists"] = json!({"minerLane": true, "aiExit": true});
        assert!(matches!(
            handle(&mut baseline, &story),
            BattleResponse::State { .. }
        ));
        let b = baseline.battle.as_ref().unwrap();
        assert!(!b.miner_lane_assist() && !b.ai_exit_assist());
    }

    #[test]
    fn short_game_json_settlement_differs_and_restart_clears() {
        // JSON → StartRequest.short_game.
        let Request::Start(omitted) =
            serde_json::from_value(seated_infantry_vs_yard(false)).expect("start json")
        else {
            panic!("expected start");
        };
        assert!(!omitted.short_game);
        let Request::Start(flagged) =
            serde_json::from_value(seated_infantry_vs_yard(true)).expect("start json")
        else {
            panic!("expected start");
        };
        assert!(flagged.short_game);

        // Normal: infantry alone still counts → no finish on first check.
        let mut normal = BattleSession::new();
        let started_n = handle(&mut normal, &seated_infantry_vs_yard(false));
        let BattleResponse::State {
            winner: start_n,
            units: units_n,
            ..
        } = &started_n
        else {
            panic!("expected state, got {started_n:?}");
        };
        assert_eq!(*start_n, None);
        assert!(
            units_n.iter().any(|u| u.id == 1 && u.kind == 0 && u.hp > 0),
            "start snapshot must keep living infantry"
        );
        let stepped_n = handle(&mut normal, &json!({"op": "step", "ticks": 1}));
        let BattleResponse::State {
            winner: after_n, ..
        } = stepped_n
        else {
            panic!("expected state, got {stepped_n:?}");
        };
        assert_eq!(
            after_n, None,
            "normal game keeps infantry-only player alive"
        );
        assert!(!normal.settlement.defeated(0));

        // Short: no building / base unit → player loses on tick-0 check.
        let mut short = BattleSession::new();
        let started_s = handle(&mut short, &seated_infantry_vs_yard(true));
        let BattleResponse::State {
            winner: start_s,
            units: units_s,
            ..
        } = &started_s
        else {
            panic!("expected state, got {started_s:?}");
        };
        assert_eq!(*start_s, None, "start snapshot must not settle before step");
        assert!(
            units_s.iter().any(|u| u.id == 1 && u.kind == 0 && u.hp > 0),
            "start snapshot must keep undeployed living roster"
        );
        let stepped_s = handle(&mut short, &json!({"op": "step", "ticks": 1}));
        let BattleResponse::State {
            winner: after_s, ..
        } = stepped_s
        else {
            panic!("expected state, got {stepped_s:?}");
        };
        assert_eq!(
            after_s,
            Some(1),
            "short game finishes when player has no base"
        );
        assert!(short.settlement.defeated(0));

        // Successful restart rebuilds settlement; prior defeat must not linger.
        let restarted = handle(&mut short, &seated_infantry_vs_yard(false));
        let BattleResponse::State {
            winner: again,
            tick,
            ..
        } = restarted
        else {
            panic!("expected state, got {restarted:?}");
        };
        assert_eq!(tick, 0);
        assert_eq!(again, None);
        assert!(!short.settlement.defeated(0));
        assert!(!short.settlement.defeated(1));

        // Failed start must not wipe the live session / settlement.
        let mut bad = seated_infantry_vs_yard(false);
        bad["profileId"] = json!("missing");
        assert_eq!(
            handle(&mut short, &bad),
            BattleResponse::error("unknown_profile")
        );
        let BattleResponse::State {
            winner: kept,
            tick: kept_tick,
            ..
        } = handle(&mut short, &json!({"op": "state"}))
        else {
            panic!("expected preserved state");
        };
        assert_eq!(kept_tick, 0);
        assert_eq!(kept, None);
        assert!(!short.settlement.defeated(0));
    }

    #[test]
    fn player_order_target_attack_sorted_id_lookup() {
        // Precondition: Battle::units stays strictly sorted by id so Attack
        // visibility can use unit_by_sorted_id (binary search) safely.
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100, "sight": 4},
            {"id": 5, "side": 1, "kind": 1, "x": 2, "y": 1, "hp": 240},
            {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1},
            {"id": 9, "side": 1, "kind": 0, "x": 3, "y": 1, "hp": 100}
        ]);
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start state, got {started:?}"
        );
        let units = session.battle.as_ref().unwrap().units();
        assert!(
            units.windows(2).all(|w| w[0].id < w[1].id),
            "units must be strictly sorted by id"
        );
        for unit in units {
            assert_eq!(
                unit_by_sorted_id(units, unit.id).map(|u| u.id),
                Some(unit.id)
            );
        }
        assert!(unit_by_sorted_id(units, 2).is_none());
        assert!(unit_by_sorted_id(units, 999).is_none());

        let attacked = handle(
            &mut session,
            &json!({"op": "attack", "ids": [1], "target": 5}),
        );
        assert!(
            matches!(attacked, BattleResponse::State { .. }),
            "expected attack state, got {attacked:?}"
        );
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Attack { target: 5 }),
            "visible Attack target must resolve via sorted-id lookup"
        );
        // Non-player / absent attacker id stays None (sim gates).
        assert_eq!(session.player_order_target(5), None);
        assert_eq!(session.player_order_target(99), None);
    }

    #[test]
    fn group_target_keeps_all_attackers_and_emits_one_receipt() {
        let mut units: Vec<_> = (1..=182)
            .map(|id| {
                json!({
                    "id": id, "side": 0, "kind": 1, "hp": 240,
                    "x": (id - 1) % 16, "y": (id - 1) / 16
                })
            })
            .collect();
        units.push(json!({"id": 183, "side": 1, "kind": 1, "hp": 240, "x": 16, "y": 12}));
        let mut session = BattleSession::new();
        let start = json!({"op":"start","profileId":"ra2","width":18,"height":14,
            "blocked":[],"units":units});
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        let ids = (1..=182).rev().chain([2, 40, 182]).collect();
        assert!(matches!(
            session.dispatch(Request::GroupTarget { ids, target: 183 }),
            BattleResponse::State { .. }
        ));
        for id in 1..=182 {
            assert_eq!(
                session.player_order_target(id),
                Some(OrderTarget::Attack { target: 183 })
            );
        }
        let receipts = session.drain_feedback();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].kind, feedback::OrderFeedback::Attack);
        assert_eq!(receipts[0].target, 183);
        assert!(matches!(
            session.dispatch(Request::GroupTarget {
                ids: vec![1, 183],
                target: 183
            }),
            BattleResponse::Error { .. }
        ));
        assert!(session.drain_feedback().is_empty());
    }

    #[test]
    fn local_move_feedback_is_one_object_per_accepted_order_only() {
        let mut start = start_body();
        start["units"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": 4, "side": 0, "kind": 1, "x": 2, "y": 1, "hp": 240}));
        let order = json!({"op": "move", "ids": [1, 4], "x": 4, "y": 2});
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &start),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(&mut session, &order),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.impact_age(1), None);
        session.set_local_move_flash_ticks(3);
        let bad = json!({"op": "move", "ids": [2], "x": 4, "y": 2});
        assert!(matches!(
            handle(&mut session, &bad),
            BattleResponse::Error { .. }
        ));
        assert_eq!(session.impact_age(1), None);
        assert!(matches!(
            handle(&mut session, &order),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.impact_age(1), Some(0));
        assert_eq!(session.impact_age(2), None);
        let battle = session.battle.as_mut().unwrap();
        for age in [Some(1), Some(2), None] {
            battle.tick();
            assert_eq!(battle.impact_age(1), age);
        }
        battle.set_local_move_flash_ticks(1);
        battle.note_player_move_flash();
        battle.tick();
        assert_eq!(battle.impact_age(2), Some(1));
    }

    #[test]
    fn player_order_target_after_move_stop_and_shroud() {
        // Successful move exposes the assigned cell; stop clears it.
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_body());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start state, got {started:?}"
        );
        assert_eq!(session.player_order_target(1), None);

        let moved = handle(
            &mut session,
            &json!({"op": "move", "ids": [1], "x": 4, "y": 2}),
        );
        assert!(
            matches!(moved, BattleResponse::State { .. }),
            "expected move state, got {moved:?}"
        );
        assert_eq!(
            session.player_order_target(1),
            Some(OrderTarget::Move { x: 4, y: 2 })
        );
        assert_eq!(
            session.battle.as_ref().unwrap().player_order_target(1),
            Some(OrderTarget::Move { x: 4, y: 2 }),
            "match must mirror sim Move"
        );

        let stopped = handle(&mut session, &json!({"op": "stop", "ids": [1]}));
        assert!(
            matches!(stopped, BattleResponse::State { .. }),
            "expected stop state, got {stopped:?}"
        );
        assert_eq!(session.player_order_target(1), None);

        // Attack under shroud: hide the target cell → match withholds while sim keeps it.
        let mut fog = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["blocked"] = json!([]);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100, "sight": 2},
            {"id": 2, "side": 1, "kind": 1, "x": 2, "y": 1, "hp": 240},
            {"id": 3, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800, "sight": 1}
        ]);
        let fog_started = handle(&mut fog, &body);
        assert!(
            matches!(fog_started, BattleResponse::State { .. }),
            "expected shroud start, got {fog_started:?}"
        );
        let attacked = handle(&mut fog, &json!({"op": "attack", "ids": [1], "target": 2}));
        assert!(
            matches!(attacked, BattleResponse::State { .. }),
            "expected attack state, got {attacked:?}"
        );
        assert_eq!(
            fog.player_order_target(1),
            Some(OrderTarget::Attack { target: 2 })
        );

        fog.vision
            .as_mut()
            .expect("shroud vision")
            .apply_effect(SightEffect::Hide {
                x: 2,
                y: 1,
                radius: 0,
            });
        assert_eq!(
            fog.battle.as_ref().unwrap().player_order_target(1),
            Some(OrderTarget::Attack { target: 2 }),
            "sim must still hold Attack after hide"
        );
        assert_eq!(
            fog.player_order_target(1),
            None,
            "match must not expose an unexplored Attack target"
        );
    }

    #[test]
    fn seed_turrets_and_yaw_respect_tick0_visibility_and_no_turret() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["blocked"] = json!([]);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 1, "x": 1, "y": 1, "hp": 240, "sight": 2},
            {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240},
            {"id": 3, "side": 0, "kind": 0, "x": 0, "y": 0, "hp": 100, "sight": 1}
        ]);
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start state, got {started:?}"
        );

        {
            let battle = session.battle.as_mut().unwrap();
            let mut turreted = sample_techno(Some(sample_weapon(1, 25, 5 * 256, 20)), None);
            turreted.turret = Some(360);
            turreted.body_turn = Some(360);
            assert!(configure_techno(battle, 1, &turreted));
            assert!(configure_techno(battle, 2, &turreted));
            // Infantry / no-turret: hull bind only (ROT 0 snap).
            let mut infantry = sample_techno(Some(sample_weapon(1, 10, 3 * 256, 15)), None);
            infantry.kind = 0;
            infantry.body_turn = Some(0);
            assert!(configure_techno(battle, 3, &infantry));
        }

        let mut facings = HashMap::new();
        facings.insert(1, 64u8);
        facings.insert(2, 128u8);
        facings.insert(3, 1u8);
        session.seed_turrets(&facings);
        // Friendly turret: map raw 64 → east 270° (map-forward in sim; match does not remap).
        assert_eq!(session.turret_yaw32(1), Some(270 * 32));
        // Enemy in unexplored fog must not leak yaw.
        assert_eq!(session.turret_yaw32(2), None);
        assert_eq!(
            session.battle.as_ref().unwrap().turret_yaw32(2),
            Some(180 * 32),
            "sim may hold fog turret yaw while match withholds"
        );
        // No turret → None on both surfaces; hull seed is not a scripted overlay.
        assert_eq!(session.turret_yaw32(3), None);
        assert_eq!(session.battle.as_ref().unwrap().turret_yaw32(3), None);
        assert_eq!(session.scripted_body_yaw32(3), None, "seed is not scripted");

        // After tick 0, further seeds are ignored.
        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        let BattleResponse::State { tick: 1, .. } = stepped else {
            panic!("expected step State tick=1, got {stepped:?}");
        };
        let mut again = HashMap::new();
        again.insert(1, 0u8);
        session.seed_turrets(&again);
        assert_eq!(session.turret_yaw32(1), Some(270 * 32));
        // Seeded yaw holds; fog enemy still withheld.
        assert_eq!(session.turret_yaw32(2), None);
        assert_eq!(
            session.battle.as_ref().unwrap().turret_yaw32(2),
            Some(180 * 32),
            "sim keeps fog turret yaw after tick; match must not leak it"
        );
    }

    #[test]
    fn body_turn_rules_seed_script_and_visibility_chain() {
        // Real rules → configure_techno → seed → ForceFacing → session query.
        fn secs(entries: &[(&str, &[(&str, &str)])]) -> crate::rules::Sections {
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
        let rules = Rules::new(&secs(&[
            ("InfantryTypes", &[("0", "E1")]),
            ("VehicleTypes", &[("0", "MTNK")]),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Speed", "4"),
                    ("Sight", "4"),
                    ("Primary", "M60"),
                ],
            ),
            (
                "MTNK",
                &[
                    ("Strength", "300"),
                    ("Sight", "4"),
                    ("Turret", "yes"),
                    ("ROT", "5"),
                    ("Primary", "105mm"),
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
            (
                "105mm",
                &[
                    ("Damage", "40"),
                    ("Range", "5"),
                    ("ROF", "50"),
                    ("Projectile", "Bullet"),
                ],
            ),
            ("Bullet", &[("AG", "yes")]),
        ]));
        let e1 = rules.get("E1").expect("E1").clone();
        let mtnk = rules.get("MTNK").expect("MTNK").clone();
        assert_eq!(e1.body_turn, Some(0));
        assert_eq!(e1.turret, None);
        assert_eq!(e1.speed, 4);
        assert_eq!(mtnk.body_turn, Some(225));
        assert_eq!(mtnk.turret, Some(225));
        const ROT5_STEP: u16 = 225;
        const YAW_EAST: u16 = 270 * 32;
        const YAW_CIRCLE: u16 = 360 * 32;

        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["blocked"] = json!([]);
        body["campaign"] = json!(true);
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100, "sight": 3},
            {"id": 2, "side": 0, "kind": 1, "x": 2, "y": 1, "hp": 240, "sight": 3},
            {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
        ]);
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start, got {started:?}"
        );

        {
            let battle = session.battle.as_mut().unwrap();
            assert!(configure_techno(battle, 1, &e1));
            assert!(configure_techno(battle, 2, &mtnk));
            assert!(configure_techno(battle, 3, &mtnk));
        }
        let mut facings = HashMap::new();
        facings.insert(1, 0u8);
        facings.insert(2, 0u8);
        // Seed north so ForceFacing octant 2 (east, raw 64) actually turns —
        // same-dir early return must not leave scripted unset (raw 192 is west).
        facings.insert(3, 0u8);
        session.seed_turrets(&facings);

        {
            let battle = session.battle.as_mut().unwrap();
            // Octant 6 → 90° west (CCW); infantry ROT 0 snaps immediately.
            battle.script_force_facing(0, &[1], 6);
            // Non-zero ROT vehicle turns from north toward west (scripted while turning).
            battle.script_force_facing(0, &[2], 6);
            // Fog enemy: north → east slow turn (desired 8640).
            battle.script_force_facing(1, &[3], 2);
        }

        assert_eq!(session.scripted_body_yaw32(1), Some(90 * 32));
        assert_eq!(
            session.scripted_body_yaw32(2),
            Some(0),
            "non-zero ROT vehicle is scripted before the first turn step"
        );
        assert_eq!(session.turret_yaw32(2), Some(0), "barrel not force-synced");
        assert!(!session.battle.as_ref().unwrap().body_turn_idle(2));
        // Fogged enemy: slow turn keeps seed yaw until the first tick; session withholds.
        assert_eq!(session.scripted_body_yaw32(3), None);
        {
            let battle = session.battle.as_ref().unwrap();
            assert_eq!(
                battle.scripted_body_yaw32(3),
                Some(0),
                "north→east slow turn stays at seed yaw before the first step"
            );
            assert!(
                !battle.body_turn_idle(3),
                "turn must be in progress toward east before ticks"
            );
        }

        // First tick: ROT 5 step 225; short arc toward east is clockwise → 11520-225.
        {
            let battle = session.battle.as_mut().unwrap();
            battle.tick();
            assert_eq!(
                battle.scripted_body_yaw32(3),
                Some(YAW_CIRCLE - ROT5_STEP),
                "first step of the east short arc"
            );
            assert!(!battle.body_turn_idle(3));
        }
        assert_eq!(session.scripted_body_yaw32(3), None);
        // Own reverse vehicle still scripted after the shared first tick.
        assert!(session.scripted_body_yaw32(2).is_some());

        // Finite ticks: reach east target and complete; fog stays withheld.
        let mut done = false;
        for _ in 0..20 {
            {
                let battle = session.battle.as_ref().unwrap();
                if battle.body_turn_idle(3) && battle.scripted_body_yaw32(3) == Some(YAW_EAST) {
                    done = true;
                    break;
                }
            }
            assert_eq!(session.scripted_body_yaw32(3), None);
            session.battle.as_mut().unwrap().tick();
        }
        assert!(done, "fog enemy must finish the east turn within 20 steps");
        {
            let battle = session.battle.as_ref().unwrap();
            assert_eq!(
                battle.scripted_body_yaw32(3),
                Some(YAW_EAST),
                "completed ForceFacing target is east 8640"
            );
            assert!(battle.body_turn_idle(3));
        }
        assert_eq!(session.scripted_body_yaw32(3), None);

        // Order alone does not clear; only a committed cell cross does.
        {
            let battle = session.battle.as_mut().unwrap();
            let (x0, y0) = {
                let u = battle.units().iter().find(|u| u.id == 1).unwrap();
                (u.x, u.y)
            };
            battle.script_move(0, &[1], 1, 2);
            assert_eq!(
                battle.scripted_body_yaw32(1),
                Some(90 * 32),
                "move order must not clear scripted overlay before a cell step"
            );
            assert!(battle.scripted_body_yaw32(2).is_some());
            let mut crossed = false;
            for _ in 0..8 {
                battle.tick();
                let u = battle.units().iter().find(|u| u.id == 1).unwrap();
                if (u.x, u.y) != (x0, y0) {
                    crossed = true;
                    break;
                }
            }
            assert!(
                crossed,
                "Speed-backed infantry must leave the seed cell within 8 steps"
            );
        }
        assert_eq!(
            session.scripted_body_yaw32(1),
            None,
            "cell cross clears scripted body for travel fallback"
        );
        assert!(session.scripted_body_yaw32(2).is_some());
    }

    #[test]
    fn prism_head_age_survives_hidden_visits_without_revealing_the_tower() {
        use rera21_sim::battle::{PrismSupport, UnitAbilityBind};
        let mut session = BattleSession::new();
        let mut battle = Battle::new(
            8,
            6,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    kind: KIND_BASE,
                    x: 1,
                    y: 1,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: 1,
                    kind: KIND_BASE,
                    x: 6,
                    y: 4,
                    hp: 100,
                },
            ],
            vec![false; 48],
        );
        battle.set_laser_profiles(
            &[],
            Some(PrismSupport {
                type_key: 7,
                animated_fire: true,
                ..Default::default()
            }),
        );
        assert!(battle.configure_abilities(
            2,
            UnitAbilityBind {
                type_key: 7,
                ..Default::default()
            }
        ));
        session.battle = Some(battle);
        session.vision = Some(vision_revealing(&[(1, 1)]));
        for _ in 0..6 {
            session.battle.as_mut().unwrap().tick();
            assert_eq!(session.prism_head(2), None);
        }
        session.vision = Some(vision_revealing(&[(6, 4)]));
        assert_eq!(session.prism_head(1), None);
        assert_eq!(session.prism_head(2), Some(PrismHead::Rotating(5)));
        assert_eq!(session.prism_head(3), None);
    }

    #[test]
    fn selected_structure_uses_live_producer_and_grid_rules() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["rules"] = json!({
            "BuildingTypes": [["0", "PLANT"], ["1", "SHOP"], ["2", "DRAIN"]],
            "PLANT": [["Strength", "800"], ["Power", "315"]],
            "SHOP": [["Strength", "800"], ["Power", "27"], ["Factory", "InfantryType"]],
            "DRAIN": [["Strength", "800"], ["Power", "-10"]]
        });
        body["types"] = json!({"1":"PLANT", "2":"PLANT", "3":"SHOP", "4":"DRAIN"});
        body["units"] = json!([
            {"id":1,"side":0,"kind":2,"x":1,"y":1,"hp":800},
            {"id":2,"side":1,"kind":2,"x":6,"y":4,"hp":800},
            {"id":3,"side":0,"kind":2,"x":2,"y":1,"hp":800},
            {"id":4,"side":0,"kind":2,"x":3,"y":1,"hp":800}
        ]);
        let start = handle(&mut session, &body);
        let BattleResponse::State { power, .. } = start else {
            panic!("{start:?}")
        };
        assert_eq!((power.output, power.drain), (342, 10));
        assert_eq!(session.structure_readout(1), Some(StructureReadout::Grid));
        assert_eq!(session.structure_readout(2), None);
        assert_eq!(
            session.structure_readout(3),
            Some(StructureReadout::Primary)
        );
        assert_eq!(session.structure_readout(4), None);
    }

    #[test]
    fn building_operation_uses_power_switch_and_ownership() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["rules"] = json!({
            "BuildingTypes": [["0", "DEF"], ["1", "SITE"]],
            "DEF": [["Strength", "800"], ["Powered", "yes"], ["Power", "-1"]],
            "SITE": [["Strength", "800"], ["NeedsEngineer", "yes"], ["Capturable", "yes"]]
        });
        body["types"] = json!({ "1": "DEF", "2": "SITE", "3": "DEF" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
            {"id": 2, "side": 3, "kind": 2, "x": 4, "y": 1, "hp": 800},
            {"id": 3, "side": 1, "kind": 2, "x": 7, "y": 4, "hp": 800}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.building_operational(2, true), Some(false));
        session.battle.as_mut().unwrap().set_control_power(false);
        assert_eq!(session.building_operational(1, false), Some(false));
        session.battle.as_mut().unwrap().set_control_power(true);
        assert_eq!(session.building_operational(1, false), Some(true));
        assert_eq!(session.structure_supplied(1, false), Some(true));
        assert!(
            session
                .battle
                .as_mut()
                .unwrap()
                .set_building_turned_on(1, false)
        );
        assert_eq!(session.building_operational(1, false), Some(false));
        assert_eq!(session.structure_supplied(1, false), Some(false));
        assert_eq!(session.structure_supplied(2, true), Some(false));
    }

    #[test]
    fn a_blackout_marks_every_structure_of_its_house_but_a_shortage_does_not() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["rules"] = json!({
            "BuildingTypes": [["0", "PLANT"], ["1", "DEF"]],
            "PLANT": [["Strength", "800"], ["Power", "20"]],
            "DEF": [["Strength", "800"], ["Powered", "yes"], ["Power", "-50"]]
        });
        body["types"] = json!({ "1": "PLANT", "2": "PLANT", "3": "DEF", "4": "PLANT" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
            {"id": 2, "side": 0, "kind": 2, "x": 4, "y": 1, "hp": 800},
            {"id": 3, "side": 0, "kind": 2, "x": 7, "y": 1, "hp": 800},
            {"id": 4, "side": 1, "kind": 2, "x": 7, "y": 4, "hp": 800}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        let dark =
            |session: &BattleSession| [1, 2, 3, 4].map(|id| session.structure_blacked_out(id));
        assert!(!session.factory.control_powered(), "40 of 50");
        assert_eq!(dark(&session), [Some(false); 4]);
        session.factory.apply_power_blackout(2);
        assert_eq!(
            dark(&session),
            [Some(true), Some(true), Some(true), Some(false)]
        );
        session.factory.decay_blackout();
        session.factory.decay_blackout();
        assert_eq!(dark(&session), [Some(false); 4]);
        assert_eq!(session.structure_blacked_out(99), None);
    }

    #[test]
    fn a_spy_in_one_plant_blacks_out_the_whole_computer_house_for_a_while() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["skirmishAi"] = json!(true);
        body["rules"] = json!({
            "General": [["SpyPowerBlackout", "6"]],
            "BuildingTypes": [["0", "PLANT"]],
            "InfantryTypes": [["0", "SPY"]],
            "PLANT": [["Strength", "800"], ["Power", "20"], ["Spyable", "yes"]],
            "SPY": [["Strength", "100"], ["Infiltrate", "yes"], ["Speed", "4"]]
        });
        body["types"] = json!({ "1": "PLANT", "2": "PLANT", "3": "PLANT", "4": "SPY" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
            {"id": 2, "side": 1, "kind": 2, "x": 5, "y": 3, "hp": 800},
            {"id": 3, "side": 1, "kind": 2, "x": 5, "y": 1, "hp": 800},
            {"id": 4, "side": 0, "kind": 0, "x": 4, "y": 3, "hp": 100}
        ]);
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(session.battle.as_mut().unwrap().infiltrate(4, 2));
        let dark = |session: &BattleSession| [1, 2, 3].map(|id| session.structure_blacked_out(id));
        let mut steps = 0;
        for _ in 0..40 {
            handle(&mut session, &json!({"op": "step", "ticks": 1}));
            if dark(&session) == [Some(false), Some(true), Some(true)] {
                steps += 1;
            } else {
                assert_eq!(dark(&session), [Some(false); 3]);
            }
        }
        assert!((5..=6).contains(&steps), "{steps}");
        assert_eq!(dark(&session), [Some(false); 3]);
    }

    #[test]
    fn foreign_defenses_draw_only_from_their_own_house_and_recover() {
        let mut body = start_body();
        body["blocked"] = json!([]);
        body["rules"] = json!({
            "BuildingTypes": [["0", "TOWER"], ["1", "PLANT"], ["2", "ZERO"]],
            "TOWER": [["Strength", "800"], ["Powered", "yes"], ["Power", "-50"]],
            "PLANT": [["Strength", "800"], ["Power", "100"]],
            "ZERO": [["Strength", "800"], ["Powered", "yes"], ["Power", "0"]]
        });
        body["types"] = json!({ "1": "ZERO", "2": "TOWER", "3": "PLANT", "4": "ZERO" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800},
            {"id": 2, "side": 1, "kind": 2, "x": 4, "y": 1, "hp": 800},
            {"id": 3, "side": 1, "kind": 2, "x": 6, "y": 4, "hp": 800},
            {"id": 4, "side": 1, "kind": 2, "x": 7, "y": 1, "hp": 800}
        ]);
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        session.opponents.clear();
        let b = session.battle.as_mut().unwrap();
        b.set_campaign(true);
        b.assign_mission_house(2, 11);
        b.assign_mission_house(3, 12);
        b.assign_mission_house(4, 11);
        let check = |s: &mut BattleSession, on| {
            s.step(1, &[]);
            let b = s.battle.as_ref().unwrap();
            assert_eq!(b.building_operational(2, false), Some(on));
            assert_eq!(b.building_operational(4, false), Some(true));
        };
        check(&mut session, false);
        let b = session.battle.as_mut().unwrap();
        b.assign_mission_house(3, 11);
        b.scenario_damage(6, 4, 400);
        check(&mut session, true);
        session.battle.as_mut().unwrap().scenario_damage(6, 4, 1);
        check(&mut session, false);
    }

    #[test]
    fn buildup_and_structure_size_respect_visibility() {
        let mut session = BattleSession::new();
        let mut body = start_body();
        body["shroud"] = json!(true);
        body["blocked"] = json!([]);
        body["rules"] = json!({
            "BuildingTypes": [["0", "CUSTB"]],
            "VehicleTypes": [["0", "HTK"]],
            "CUSTB": [
                ["Strength", "800"],
                ["Sight", "4"],
                ["Foundation", "2x2"]
            ],
            "HTK": [
                ["Strength", "300"],
                ["Speed", "6"],
                ["Sight", "6"]
            ]
        });
        body["types"] = json!({ "1": "CUSTB", "2": "CUSTB", "3": "HTK" });
        body["units"] = json!([
            {"id": 1, "side": 0, "kind": 2, "x": 1, "y": 1, "hp": 800, "sight": 2},
            {"id": 2, "side": 1, "kind": 2, "x": 6, "y": 4, "hp": 800},
            {"id": 3, "side": 0, "kind": 1, "x": 0, "y": 0, "hp": 240, "sight": 1}
        ]);
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start state, got {started:?}"
        );

        // Friendly footprint is visible; preset building has no buildup window.
        assert_eq!(session.structure_size(1), Some((2, 2)));
        assert!(session.buildup(1).is_none());
        assert!(session.battle.as_mut().unwrap().begin_buildup(1, 54));
        assert_eq!(session.buildup(1), Some((0, 54)));
        assert_eq!(session.building_operational(1, false), Some(false));
        assert_eq!(
            session.battle.as_ref().unwrap().buildup(1),
            Some((0, 54)),
            "match mirrors sim buildup for a visible ally"
        );

        // Enemy in unexplored fog: sim may hold size / buildup; match withholds.
        assert!(session.battle.as_mut().unwrap().begin_buildup(2, 54));
        assert_eq!(
            session.battle.as_ref().unwrap().structure_size(2),
            Some((2, 2)),
            "sim retains fog enemy footprint"
        );
        assert_eq!(
            session.battle.as_ref().unwrap().buildup(2),
            Some((0, 54)),
            "sim retains fog enemy buildup"
        );
        assert_eq!(session.structure_size(2), None);
        assert_eq!(session.buildup(2), None);
        assert_eq!(session.building_operational(2, false), None);

        // Non-structure / missing id stay None on the session surface.
        assert_eq!(session.structure_size(3), None);
        assert_eq!(session.buildup(3), None);
        assert_eq!(session.structure_size(99), None);
        assert_eq!(session.buildup(99), None);
    }

    #[test]
    fn opening_native_spots_accept_only_three_same_side_infantry() {
        let mut session = BattleSession::new();
        let mut body = json!({
            "profileId": "yuri", "width": 12, "height": 12, "blocked": [],
            "rules": rules_sections(),
            "skirmishSeats": [
                {"side": 0, "team": 0, "cpu": 0},
                {"side": 1, "team": 0, "cpu": 1}
            ],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "typeId": "E1"},
                {"id": 2, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "typeId": "E1"},
                {"id": 3, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "typeId": "E1"},
                {"id": 4, "side": 1, "kind": 1, "x": 10, "y": 10, "hp": 240, "typeId": "HTK"}
            ]
        });
        let open = |session: &mut BattleSession, data: &serde_json::Value| {
            session.start_native(
                serde_json::from_value(data.clone()).unwrap(),
                NativeOpening {
                    playable: vec![true; 144],
                    ground_levels: vec![0; 144],
                    facings: &HashMap::new(),
                    terrain: Vec::new(),
                    overlays: Vec::new(),
                    smudges: Vec::new(),
                    ramps: Vec::new(),
                    terrain_objects: Vec::new(),
                    bridges: Vec::new(),
                },
            )
        };
        let BattleResponse::State { units, .. } = open(&mut session, &body) else {
            panic!("three infantry in distinct spots should start");
        };
        assert_eq!(units.len(), 4);
        assert_eq!(units[0].hp, 125);
        assert_eq!(units[3].hp, 300);
        let mut spots = [1, 2, 3].map(|id| session.infantry_sub_cell(id).unwrap());
        spots.sort_unstable();
        assert_eq!(spots, [2, 3, 4]);
        assert_eq!(session.infantry_sub_cell(4), None);
        let mut bad = body.clone();
        bad["units"][1]["side"] = json!(1);
        assert_eq!(
            open(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );
        bad = body.clone();
        bad["units"][1]["kind"] = json!(1);
        bad["units"][1]["typeId"] = json!("HTK");
        assert_eq!(
            open(&mut session, &bad),
            BattleResponse::error("invalid_layout")
        );
        let mut fourth = body["units"][0].clone();
        fourth["id"] = json!(5);
        body["units"].as_array_mut().unwrap().push(fourth);
        assert_eq!(
            open(&mut session, &body),
            BattleResponse::error("invalid_layout")
        );
    }

    #[test]
    fn start_native_rejects_bad_masks_without_mutating_session() {
        let mut session = BattleSession::new();
        let prior = handle(&mut session, &start_body());
        assert!(
            matches!(prior, BattleResponse::State { tick: 0, .. }),
            "expected prior start, got {prior:?}"
        );
        let prior_tick = session.battle.as_ref().unwrap().tick_count();

        let req: StartRequest = serde_json::from_value(json!({
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
            ]
        }))
        .expect("typed start");
        let empty_facings = HashMap::new();
        let rejected = session.start_native(
            req,
            NativeOpening {
                playable: vec![true; 47],
                ground_levels: vec![0; 48],
                facings: &empty_facings,
                terrain: Vec::new(),
                overlays: Vec::new(),
                smudges: Vec::new(),
                ramps: Vec::new(),
                terrain_objects: Vec::new(),
                bridges: Vec::new(),
            },
        );
        assert!(
            matches!(rejected, BattleResponse::Error { .. }),
            "wrong playable length must reject, got {rejected:?}"
        );
        assert_eq!(
            session.battle.as_ref().unwrap().tick_count(),
            prior_tick,
            "failed native start must keep the prior session"
        );

        let req: StartRequest = serde_json::from_value(json!({
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
            ]
        }))
        .expect("typed start");
        let rejected_levels = session.start_native(
            req,
            NativeOpening {
                playable: vec![true; 48],
                ground_levels: vec![0; 47],
                facings: &empty_facings,
                terrain: Vec::new(),
                overlays: Vec::new(),
                smudges: Vec::new(),
                ramps: Vec::new(),
                terrain_objects: Vec::new(),
                bridges: Vec::new(),
            },
        );
        assert!(
            matches!(rejected_levels, BattleResponse::Error { .. }),
            "wrong ground length must reject, got {rejected_levels:?}"
        );
        assert_eq!(session.battle.as_ref().unwrap().tick_count(), prior_tick);
    }

    /// Real native t0: E/W seeds before CreateTeam ForceFacing; ROT0 snap + slow turn.
    #[test]
    fn native_opening_t0_non_north_force_facing_ew_asymmetric() {
        let body = json!({
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": true,
            "shroud": true,
            "rules": {
                "InfantryTypes": [["0", "E1"]],
                "VehicleTypes": [["0", "MTNK"]],
                "E1": [
                    ["Strength", "125"],
                    ["Sight", "4"],
                    ["Primary", "M60"]
                ],
                "MTNK": [
                    ["Strength", "300"],
                    ["Sight", "4"],
                    ["Turret", "yes"],
                    ["ROT", "5"],
                    ["Primary", "105mm"]
                ],
                "M60": [
                    ["Damage", "15"],
                    ["Range", "4"],
                    ["ROF", "20"],
                    ["Projectile", "Bullet"]
                ],
                "105mm": [
                    ["Damage", "40"],
                    ["Range", "5"],
                    ["ROF", "50"],
                    ["Projectile", "Bullet"]
                ],
                "Bullet": [["AG", "yes"]]
            },
            "types": { "1": "E1", "2": "MTNK", "3": "MTNK" },
            "owners": { "1": "Greece", "2": "Greece", "3": "Soviets" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100, "sight": 3},
                {"id": 2, "side": 0, "kind": 1, "x": 2, "y": 1, "hp": 240, "sight": 3},
                {"id": 3, "side": 1, "kind": 1, "x": 7, "y": 5, "hp": 240}
            ],
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]],
                "ScriptTypes": [["0", "scFace"]],
                "scFace": [["0", "42,2"]],
                "TaskForces": [["0", "tfFace"]],
                "tfFace": [["0", "1,E1"], ["1", "1,MTNK"]],
                "TeamTypes": [["0", "teamFace"]],
                "teamFace": [
                    ["House", "Greece"],
                    ["TaskForce", "tfFace"],
                    ["Script", "scFace"],
                    ["Full", "yes"]
                ],
                "Tags": [["tagFace", "0,Face,faceTrig"]],
                "Triggers": [["faceTrig", "Greece,<none>,Face,0,1,1,1,0"]],
                "Events": [["faceTrig", "1,8,0,0"]],
                "Actions": [["faceTrig", "1,4,0,teamFace,0,0,0,0,A"]]
            }
        });
        let req: StartRequest =
            serde_json::from_value(body.clone()).expect("native campaign start");

        let mut facings = HashMap::new();
        // raw 64 = east, raw 192 = west (map-forward owned in sim).
        facings.insert(1, 64u8);
        facings.insert(2, 192u8);
        facings.insert(3, 64u8);

        let mut session = BattleSession::new();
        let opening = NativeOpening {
            playable: vec![true; 48],
            ground_levels: vec![1; 48],
            facings: &facings,
            terrain: Vec::new(),
            overlays: Vec::new(),
            smudges: Vec::new(),
            ramps: Vec::new(),
            terrain_objects: Vec::new(),
            bridges: Vec::new(),
        };
        let started = session.start_native(req, opening.clone());
        assert!(
            matches!(started, BattleResponse::State { tick: 0, .. }),
            "expected tick-0 state, got {started:?}"
        );

        // Fog enemy: CreateTeam is Greece-only; seed still applied, session withholds yaw.
        assert_eq!(session.turret_yaw32(3), None);
        assert_eq!(
            session.battle.as_ref().unwrap().turret_yaw32(3),
            Some(270 * 32),
            "native opening must seed fog enemy east (raw 64) before scripts"
        );

        // A turret can track independently between recruitment and the first line.
        // Run the same opening without the trigger to isolate that movement.
        let mut control = BattleSession::new();
        let mut baseline = body;
        baseline["scenario"]["Triggers"] = json!([]);
        let baseline = serde_json::from_value(baseline).expect("control opening");
        let result = control.start_native(baseline, opening);
        assert!(matches!(result, BattleResponse::State { tick: 0, .. }));
        control.step(2, &[]);
        assert_eq!(control.scripted_body_yaw32(2), None);

        assert_eq!(session.scripted_body_yaw32(2), None, "just recruited");
        assert_eq!(session.turret_yaw32(2), Some(90 * 32));
        session.step(1, &[]);
        assert_eq!(
            session.scripted_body_yaw32(2),
            None,
            "regroup before ForceFacing"
        );
        session.step(1, &[]);

        // ROT 0 infantry: seed already east → ForceFacing east is same-dir (no scripted overlay).
        // If seeds had run after scripts (or never), ForceFacing from north would set scripted.
        assert_eq!(
            session.scripted_body_yaw32(1),
            None,
            "t0 east seed must land before ForceFacing so same-dir skips scripted"
        );

        // Slow vehicle: seed west (raw 192 → 90°), ForceFacing east → scripted turn at seed yaw.
        assert_eq!(
            session.scripted_body_yaw32(2),
            Some(90 * 32),
            "west-seeded slow vehicle starts the east turn still at west yaw"
        );
        assert!(!session.battle.as_ref().unwrap().body_turn_idle(2));
        assert_eq!(
            session.turret_yaw32(2),
            control.turret_yaw32(2),
            "ForceFacing must not overwrite the independently tracking barrel"
        );

        // JSON start ABI unchanged: dispatch Start still works without NativeOpening.
        let json_started = handle(&mut session, &start_body());
        assert!(
            matches!(json_started, BattleResponse::State { .. }),
            "JSON Start path must remain intact, got {json_started:?}"
        );
    }

    #[test]
    fn set_playable_rejects_before_start_wrong_len_and_after_tick0() {
        let mut session = BattleSession::new();
        assert!(!session.set_playable(vec![true; 48]));

        let started = handle(&mut session, &start_body());
        assert!(
            matches!(started, BattleResponse::State { tick: 0, .. }),
            "expected tick-0 state, got {started:?}"
        );
        // start_body is 8×6 → 48 cells.
        assert!(!session.set_playable(vec![true; 47]));
        assert!(!session.set_playable(vec![true; 49]));
        assert!(!session.set_playable(Vec::new()));
        assert!(session.set_playable(vec![true; 48]));
        assert!(session.set_playable(vec![false; 48]));

        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        assert!(
            matches!(stepped, BattleResponse::State { tick: 1, .. }),
            "expected tick 1, got {stepped:?}"
        );
        assert!(!session.set_playable(vec![true; 48]));

        let restarted = handle(&mut session, &start_body());
        assert!(
            matches!(restarted, BattleResponse::State { tick: 0, .. }),
            "expected restart tick 0, got {restarted:?}"
        );
        assert!(session.set_playable(vec![true; 48]));
    }

    #[test]
    fn set_ground_levels_rejects_before_start_and_wrong_len() {
        let mut session = BattleSession::new();
        // No live battle yet.
        assert!(!session.set_ground_levels(vec![0; 48]));

        let started = handle(&mut session, &start_body());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start state, got {started:?}"
        );
        // start_body is 8×6 → 48 cells; wrong length must be refused.
        assert!(!session.set_ground_levels(vec![0; 47]));
        assert!(!session.set_ground_levels(vec![0; 49]));
        assert!(!session.set_ground_levels(Vec::new()));
        assert!(session.set_ground_levels(vec![2; 48]));
    }

    #[test]
    fn set_map_ore_rejects_before_start_and_illegal_rows() {
        let mut session = BattleSession::new();
        assert!(!session.set_map_ore(&[[0, 0, 0, 1]]));

        let started = handle(&mut session, &start_body());
        assert!(
            matches!(started, BattleResponse::State { tick: 0, .. }),
            "expected tick-0 state, got {started:?}"
        );

        // data=0 is a valid live frame (clear-only stock).
        assert!(session.set_map_ore(&[[0, 0, 0, 1]]));
        // Empty bind is valid and replaces the prior map layer.
        assert!(session.set_map_ore(&[]));
        assert!(session.set_map_ore(&[[1, 1, 0, 1], [2, 2, 255, 65535]]));

        // Illegal rows: whole batch fails with no harvest write.
        assert!(!session.set_map_ore(&[[0, 0, -1, 1]]));
        assert!(!session.set_map_ore(&[[0, 0, 256, 1]]));
        assert!(!session.set_map_ore(&[[0, 0, 0, 0]]));
        assert!(!session.set_map_ore(&[[0, 0, 0, 65536]]));
        assert!(!session.set_map_ore(&[[-1, 0, 0, 1]]));
        assert!(!session.set_map_ore(&[[8, 0, 0, 1]]));
        assert!(!session.set_map_ore(&[[0, 6, 0, 1]]));
        // Duplicate coordinates are ambiguous even when values match.
        assert!(!session.set_map_ore(&[[1, 1, 0, 1], [1, 1, 0, 1]]));
        assert!(!session.set_map_ore(&[[1, 1, 0, 1], [1, 1, 2, 9]]));
        // Mixed good + bad must not apply the good half.
        assert!(!session.set_map_ore(&[[3, 3, 1, 10], [0, 0, 999, 10]]));
        // Prior successful bind still accepts a clean re-bind at tick 0.
        assert!(session.set_map_ore(&[[3, 3, 1, 10]]));
    }

    #[test]
    fn set_map_ore_requires_tick_zero_and_restart_clears_gate() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &start_body());
        assert!(
            matches!(started, BattleResponse::State { tick: 0, .. }),
            "expected tick-0 state, got {started:?}"
        );
        assert!(session.set_map_ore(&[[4, 4, 2, 20]]));

        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        assert!(
            matches!(stepped, BattleResponse::State { tick: 1, .. }),
            "expected tick 1, got {stepped:?}"
        );
        assert!(!session.set_map_ore(&[[4, 4, 2, 20]]));

        let restarted = handle(&mut session, &start_body());
        assert!(
            matches!(restarted, BattleResponse::State { tick: 0, .. }),
            "expected restart tick 0, got {restarted:?}"
        );
        assert!(session.set_map_ore(&[[4, 4, 2, 20]]));
    }

    #[test]
    fn drain_ore_updates_is_empty_until_gather_and_proxies() {
        let mut session = BattleSession::new();
        let mut n = 0;
        session.drain_ore_updates(|_, _, _| n += 1);
        assert_eq!(n, 0);

        let started = handle(&mut session, &start_body());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected start state, got {started:?}"
        );
        assert!(session.set_map_ore(&[[2, 2, 3, 15]]));
        // Binding itself does not publish draw updates.
        session.drain_ore_updates(|_, _, _| n += 1);
        assert_eq!(n, 0);

        // Second drain stays empty (proxy clears the queue).
        session.drain_ore_updates(|_, _, _| n += 1);
        assert_eq!(n, 0);
    }

    #[test]
    fn explored_cell_full_map_edges_and_shroud() {
        let idle = BattleSession::new();
        assert!(!idle.explored_cell(0, 0));
        assert!(!idle.explored_cell(-1, 0));

        // No shroud: every in-map cell is explored; edges true; OOB false.
        let mut clear = BattleSession::new();
        let started = handle(&mut clear, &start_body());
        assert!(
            matches!(started, BattleResponse::State { vision: None, .. }),
            "expected shroud-off start, got {started:?}"
        );
        assert!(clear.explored_cell(0, 0));
        assert!(clear.explored_cell(7, 0));
        assert!(clear.explored_cell(0, 5));
        assert!(clear.explored_cell(7, 5));
        assert!(clear.explored_cell(3, 3));
        assert!(!clear.explored_cell(-1, 0));
        assert!(!clear.explored_cell(0, -1));
        assert!(!clear.explored_cell(8, 0));
        assert!(!clear.explored_cell(0, 6));

        // Shroud on: sight-1 at (2,2) lights the disk; far / edge fog stays dark.
        let mut fog = BattleSession::new();
        let fog_started = handle(
            &mut fog,
            &json!({
                "op": "start",
                "profileId": "ra2",
                "shroud": true,
                "width": 12,
                "height": 10,
                "blocked": [],
                "units": [
                    {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "sight": 1},
                    {"id": 2, "side": 1, "kind": 0, "x": 11, "y": 9, "hp": 100}
                ]
            }),
        );
        assert!(
            matches!(
                fog_started,
                BattleResponse::State {
                    vision: Some(_),
                    ..
                }
            ),
            "expected shroud start, got {fog_started:?}"
        );
        assert!(fog.explored_cell(2, 2));
        assert!(fog.explored_cell(3, 2));
        assert!(!fog.explored_cell(10, 8));
        assert!(!fog.explored_cell(11, 9));
        assert!(!fog.explored_cell(0, 0));
        assert!(!fog.explored_cell(-1, 2));
        assert!(!fog.explored_cell(12, 2));
    }

    #[test]
    fn place_unexplored_footprint_keeps_ready_and_defers_to_not_ready() {
        let place_start = json!({
            "op": "start",
            "profileId": "ra2",
            "shroud": true,
            "width": 12,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": {
                "BuildingTypes": [["0", "GACNST"], ["1", "GAPOWR"]],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Factory", "BuildingType"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["Sight", "5"]
                ],
                "GAPOWR": [
                    ["Strength", "750"],
                    ["Cost", "1"],
                    ["Power", "200"],
                    ["Prerequisite", "GACNST"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "1"],
                    ["BuildCat", "Power"],
                    ["Foundation", "2x2"]
                ]
            },
            "types": { "1": "GACNST" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 11, "y": 9, "hp": 240}
            ]
        });

        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &place_start),
            BattleResponse::State { .. }
        ));

        // Empty queue still wins over shroud (typed / untyped).
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 10, "y": 8, "typeId": "GAPOWR"})
            ),
            BattleResponse::error("empty_queue")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "place", "x": 10, "y": 8})),
            BattleResponse::error("empty_queue")
        );

        assert!(matches!(
            handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"})),
            BattleResponse::State { .. }
        ));
        // In-progress head: not_ready beats shroud cannot_place.
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 10, "y": 8, "typeId": "GAPOWR"})
            ),
            BattleResponse::error("not_ready")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "place", "x": 10, "y": 8})),
            BattleResponse::error("not_ready")
        );

        // Cost 1 → 15 ticks; two steps of 8 finish the job.
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let ready = handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let BattleResponse::State {
            current: Some(current),
            ..
        } = &ready
        else {
            panic!("expected ready current, got {ready:?}");
        };
        assert!(current.ready);
        assert_eq!(current.type_id, "GAPOWR");
        assert_eq!((current.w, current.h), (2, 2));
        assert!(!session.explored_cell(10, 8));
        assert!(!session.explored_cell(11, 9));

        // Typed and untyped place on a shrouded 2×2 pad both reject without consuming.
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 10, "y": 8, "typeId": "GAPOWR"})
            ),
            BattleResponse::error("cannot_place")
        );
        assert_eq!(
            handle(&mut session, &json!({"op": "place", "x": 10, "y": 8})),
            BattleResponse::error("cannot_place")
        );
        let kept = handle(&mut session, &json!({"op": "state"}));
        let BattleResponse::State {
            current: Some(kept_current),
            queues: Some(queues),
            ..
        } = &kept
        else {
            panic!("expected retained ready queue, got {kept:?}");
        };
        assert!(kept_current.ready);
        assert_eq!(kept_current.type_id, "GAPOWR");
        assert_eq!(queues.len(), 1);
        assert_eq!(queues[0].head.type_id, "GAPOWR");
        assert!(queues[0].head.ready);

        // The pad extends five cells from the yard anchor. Both columns are explored.
        assert!(session.explored_cell(6, 2));
        assert!(session.explored_cell(7, 3));
        let placed = handle(
            &mut session,
            &json!({"op": "place", "x": 6, "y": 2, "typeId": "GAPOWR"}),
        );
        let BattleResponse::State { current, .. } = &placed else {
            panic!("expected successful place, got {placed:?}");
        };
        assert!(current.is_none());
    }

    fn delivery_place_start() -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 12,
            "height": 10,
            "blocked": [],
            "faction": 0,
            "rules": {
                "BuildingTypes": [["0", "GACNST"], ["1", "GAPOWR"]],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Factory", "BuildingType"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["Sight", "4"]
                ],
                "GAPOWR": [
                    ["Strength", "750"],
                    ["Cost", "1"],
                    ["Power", "200"],
                    ["Prerequisite", "GACNST"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "1"],
                    ["BuildCat", "Power"],
                    ["Foundation", "2x2"]
                ]
            },
            "types": { "1": "GACNST" },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 11, "y": 9, "hp": 240}
            ]
        })
    }

    #[test]
    fn yard_sight_does_not_extend_from_each_cell_of_its_foundation() {
        let mut body = delivery_place_start();
        body["shroud"] = json!(true);
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        // Sight 4 from (2,2) reaches the near edge of a 2x2 pad but not the far one.
        assert!(session.explored_cell(6, 2));
        assert!(!session.explored_cell(7, 3));
        assert!(!session.placement_explored(6, 2, 2, 2));
        assert!(session.placement_explored(0, 2, 2, 2));
    }

    #[test]
    fn satellite_loss_restores_only_the_yard_observer_on_flat_ground() {
        let mut body = delivery_place_start();
        body["shroud"] = json!(true);
        body["width"] = json!(48);
        body["height"] = json!(48);
        body["rules"]["GACNST"][6] = json!(["Sight", "8"]);
        body["units"][0]["x"] = json!(20);
        body["units"][0]["y"] = json!(20);
        body["units"][1]["x"] = json!(43);
        body["units"][1]["y"] = json!(43);
        body["rules"]["GAPOWR"]
            .as_array_mut()
            .unwrap()
            .push(json!(["SpySat", "yes"]));
        body["types"]["3"] = json!("GAPOWR");
        body["units"].as_array_mut().unwrap().push(json!(
            {"id":3, "side":0, "kind":2, "x":4, "y":4, "hp":750}
        ));
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(session.explored_cell(44, 44));
        let sold = handle(&mut session, &json!({"op":"sell", "id":3}));
        assert!(matches!(sold, BattleResponse::State { .. }));
        for _ in 0..2 {
            for layer in [
                session.vision.as_ref().unwrap(),
                &session.screen_sight.as_ref().unwrap().plane,
            ] {
                for (dy, reach) in [8, 8, 7, 7, 6, 6, 5, 3, 1].into_iter().enumerate() {
                    let y = 20 + dy as i32;
                    assert!(layer.is_explored(20 + reach, y));
                    assert!(!layer.is_explored(21 + reach, y));
                }
                assert!(!layer.is_explored(20, 29));
                assert!(!layer.is_explored(44, 44));
            }
            session.refresh_session_vision();
        }
    }

    #[test]
    fn satellite_build_reveals_both_planes_only_after_buildup_and_sell_resets() {
        let mut session = BattleSession::new();
        let mut body = delivery_place_start();
        body["shroud"] = json!(true);
        body["rules"]["GACNST"][6] = json!(["Sight", "8"]);
        body["rules"]["General"] = json!([["BuildupTime", "0.01"]]);
        let site = body["rules"]["GAPOWR"].as_array_mut().unwrap();
        site[2] = json!(["Power", "-100"]);
        site.extend([
            json!(["SpySat", "yes"]),
            json!(["Radar", "yes"]),
            json!(["Powered", "yes"]),
        ]);
        let verify = |session: &mut BattleSession, revealed: bool| {
            assert_eq!(session.explored_cell(11, 9), revealed);
            assert_eq!(
                session
                    .screen_sight
                    .as_ref()
                    .unwrap()
                    .plane
                    .is_explored(11, 9),
                revealed
            );
            assert!(session.explored_cell(2, 2));
            assert_eq!(session.local_radar_online(), Some(false));
            let BattleResponse::State { units, .. } = handle(session, &json!({"op":"state"}))
            else {
                panic!("lost session");
            };
            assert_eq!(units.iter().any(|u| u.id == 2), revealed);
        };
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        verify(&mut session, false);
        let build = json!({"op":"build", "typeId":"GAPOWR"});
        assert!(matches!(
            handle(&mut session, &build),
            BattleResponse::State { .. }
        ));
        for _ in 0..2 {
            handle(&mut session, &json!({"op":"step", "ticks":8}));
        }
        let place = json!({"op":"place", "x":6, "y":2, "typeId":"GAPOWR"});
        assert!(matches!(
            handle(&mut session, &place),
            BattleResponse::State { .. }
        ));
        assert!(session.buildup(3).is_some());
        for _ in 0..16 {
            if session.buildup(3).is_none() {
                break;
            }
            verify(&mut session, false);
            handle(&mut session, &json!({"op":"step", "ticks":1}));
        }
        assert!(session.buildup(3).is_none());
        verify(&mut session, true);
        let revision = session.projected_shroud().unwrap().0;
        handle(&mut session, &json!({"op":"step", "ticks":1}));
        assert_eq!(session.projected_shroud().unwrap().0, revision);
        let sell = json!({"op":"sell", "id":3});
        assert!(matches!(
            handle(&mut session, &sell),
            BattleResponse::State { .. }
        ));
        verify(&mut session, false);
    }

    #[test]
    fn satellite_opening_limits_coverage_to_owner_and_respects_overlapping_hostile_fields() {
        let mut session = BattleSession::new();
        let mut body = delivery_place_start();
        body["shroud"] = json!(true);
        body["width"] = json!(40);
        body["height"] = json!(24);
        body["rules"]["GACNST"]
            .as_array_mut()
            .unwrap()
            .push(json!(["SpySat", "yes"]));
        body["rules"]["BuildingTypes"]
            .as_array_mut()
            .unwrap()
            .push(json!(["2", "FIELD"]));
        body["rules"]["FIELD"] = json!([
            ["Power", "-75"],
            ["Strength", "500"],
            ["Powered", "yes"],
            ["GapGenerator", "yes"],
            ["GapRadiusInCells", "3"]
        ]);
        for (id, x, name, hp) in [
            (3, 20, "FIELD", 500),
            (4, 24, "FIELD", 500),
            (5, 32, "GAPOWR", 750),
        ] {
            body["types"][id.to_string()] = json!(name);
            body["units"].as_array_mut().unwrap().push(json!(
                {"id":id, "side":1, "kind":2, "x":x, "y":16, "hp":hp}
            ));
        }
        let check = |s: &BattleSession, x: i32, visible: bool| {
            assert_eq!(s.explored_cell(x, 16), visible);
            assert_eq!(
                s.screen_sight.as_ref().unwrap().plane.is_explored(x, 16),
                visible
            );
        };
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        check(&session, 16, true);
        check(&session, 19, false);
        check(&session, 22, false);
        assert!(
            !session
                .bindings
                .vision_bank()
                .unwrap()
                .get(0)
                .unwrap()
                .is_explored(16, 16)
        );
        assert!(
            session
                .battle
                .as_mut()
                .unwrap()
                .power_damage(3, 2000, 1, 0, true)
                > 0
        );
        session.refresh_session_vision();
        check(&session, 19, true);
        check(&session, 22, false);
        assert!(
            session
                .battle
                .as_mut()
                .unwrap()
                .power_damage(5, 2000, 1, 0, true)
                > 0
        );
        session.refresh_session_vision();
        check(&session, 22, true);
        // A new session must seed fresh satellite state even if both start online.
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        check(&session, 16, true);
        check(&session, 22, false);
    }

    fn animated_sale() -> BattleSession {
        sale_fixture(false)
    }

    fn sale_fixture(with_consumer: bool) -> BattleSession {
        let mut session = BattleSession::new();
        let mut body = delivery_place_start();
        body["rules"]["General"] = json!([["BuildupTime", "0.01"], ["RefundPercent", "50%"]]);
        body["rules"]["GAPOWR"][1] = json!(["Cost", "800"]);
        if with_consumer {
            body["rules"]["VehicleTypes"] = json!([["0", "Drone"]]);
            body["rules"]["Drone"] = json!([["Strength", "120"], ["PoweredUnit", "yes"]]);
            body["rules"]["GAPOWR"]
                .as_array_mut()
                .unwrap()
                .push(json!(["PowersUnit", "Drone"]));
            body["types"]["4"] = json!("Drone");
        }
        body["rules"]["GAPOWR"]
            .as_array_mut()
            .unwrap()
            .push(json!(["BuildupFrames", "4"]));
        body["types"]["3"] = json!("GAPOWR");
        body["units"].as_array_mut().unwrap().push(json!(
            {"id":3,"side":0,"kind":2,"x":6,"y":2,"hp":750}
        ));
        if with_consumer {
            body["units"].as_array_mut().unwrap().push(json!(
                {"id":4,"side":0,"kind":1,"x":9,"y":4,"hp":120}
            ));
        }
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        session.battle.as_mut().unwrap().set_economy(1000);
        if with_consumer {
            handle(&mut session, &json!({"op":"step","ticks":1}));
            assert!(!session.unit_offline(4));
        }
        let sell = json!({"op":"sell","id":3});
        assert!(session.can_sell_structure(3));
        assert!(matches!(
            handle(&mut session, &sell),
            BattleResponse::State { .. }
        ));
        assert!(!session.can_sell_structure(3));
        assert_eq!(
            handle(&mut session, &sell),
            BattleResponse::error("invalid_request")
        );
        session
    }

    #[test]
    fn building_repair_cancels_at_sale_and_cannot_restart_during_reversal() {
        let mut session = BattleSession::new();
        let mut body = delivery_place_start();
        body["rules"]["General"] = json!([["BuildupTime", "0.01"]]);
        body["rules"]["GAPOWR"]
            .as_array_mut()
            .unwrap()
            .push(json!(["BuildupFrames", "4"]));
        body["types"]["3"] = json!("GAPOWR");
        body["units"].as_array_mut().unwrap().push(json!(
            {"id":3, "side":0, "kind":2, "x":6, "y":2, "hp":400}
        ));
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        let repair = json!({"op": "repair", "id": 3});
        assert!(matches!(
            handle(&mut session, &repair),
            BattleResponse::State { .. }
        ));
        assert!(session.repairing_structure(3));
        let sold = handle(&mut session, &json!({"op": "sell", "id": 3}));
        assert!(matches!(sold, BattleResponse::State { .. }));
        assert!(!session.can_repair_structure(3));
        assert!(!session.repairing_structure(3));
        assert_eq!(
            handle(&mut session, &repair),
            BattleResponse::error("invalid_request")
        );
        session.apply_extern_pending(ExternPending {
            repairs: vec![(3, true)],
            ..Default::default()
        });
        assert!(!session.repairing_structure(3));
    }

    #[test]
    fn final_sale_visit_cannot_reactivate_a_powered_vehicle() {
        let mut session = sale_fixture(true);
        for _ in 0..9 {
            handle(&mut session, &json!({"op":"step","ticks":1}));
            let b = session.battle.as_ref().unwrap();
            assert!(b.is_power_offline(4), "tick {}", b.tick_count());
        }
    }

    #[test]
    fn sale_visits_hold_the_site_and_pay_once_at_the_last_reverse_frame() {
        let mut session = animated_sale();
        for tick in 0..=9 {
            if tick != 0 {
                handle(&mut session, &json!({"op":"step","ticks":1}));
            }
            let b = session.battle.as_ref().unwrap();
            assert_eq!(b.tick_count(), tick);
            assert_eq!(b.credits(), if tick < 8 { 1000 } else { 1400 });
            assert_eq!(unit_by_sorted_id(b.units(), 3).is_some(), tick < 8);
            let age = (2..8).contains(&tick).then(|| (9 - tick, 8));
            assert_eq!(session.buildup_animation(3), age);
            assert_eq!(
                session.building_operational(3, false),
                (tick < 8).then_some(false)
            );
            let mut cues = session.drain_sale_cues();
            let expected = match tick {
                2 => Some(SaleCue::Started {
                    tick,
                    id: 3,
                    x: 6,
                    y: 2,
                }),
                8 => Some(SaleCue::Completed { tick }),
                _ => None,
            };
            assert_eq!(cues.next(), expected);
            assert_eq!(cues.next(), None);
        }
    }

    #[test]
    fn sale_loss_before_completion_cancels_the_refund_and_announcement() {
        let mut session = animated_sale();
        handle(&mut session, &json!({"op":"step","ticks":3}));
        assert_eq!(session.drain_sale_cues().count(), 1);
        assert!(
            session
                .battle
                .as_mut()
                .unwrap()
                .power_damage(3, 2000, 2, 1, true)
                > 0
        );
        handle(&mut session, &json!({"op":"step","ticks":6}));
        assert_eq!(session.battle.as_ref().unwrap().credits(), 1000);
        assert_eq!(session.drain_sale_cues().count(), 0);
        assert!(session.sales.is_empty());
    }

    #[test]
    fn local_radar_build_waits_for_completion_and_sell_cuts_it_immediately() {
        let mut session = BattleSession::new();
        let mut body = delivery_place_start();
        body["rules"]["General"] = json!([["BuildupTime", "0.01"]]);
        body["rules"]["GAPOWR"]
            .as_array_mut()
            .unwrap()
            .push(json!(["Radar", "yes"]));
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.local_radar_online(), Some(false));
        let build = json!({"op":"build", "typeId":"GAPOWR"});
        assert!(matches!(
            handle(&mut session, &build),
            BattleResponse::State { .. }
        ));
        for _ in 0..2 {
            handle(&mut session, &json!({"op":"step", "ticks":8}));
        }
        assert_eq!(session.local_radar_online(), Some(false));
        let place = json!({"op":"place", "x":6, "y":2, "typeId":"GAPOWR"});
        assert!(matches!(
            handle(&mut session, &place),
            BattleResponse::State { .. }
        ));
        assert!(session.buildup(3).is_some());
        for _ in 0..16 {
            if session.buildup(3).is_none() {
                break;
            }
            assert_eq!(session.local_radar_online(), Some(false));
            handle(&mut session, &json!({"op":"step", "ticks":1}));
        }
        assert!(session.buildup(3).is_none());
        assert_eq!(session.local_radar_online(), Some(true));
        let sell = json!({"op":"sell", "id":3});
        assert!(matches!(
            handle(&mut session, &sell),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.local_radar_online(), Some(false));
    }

    #[test]
    fn local_radar_preset_loss_power_and_free_map_policy() {
        let mut session = BattleSession::new();
        assert_eq!(session.local_radar_online(), None);
        let mut body = delivery_place_start();
        let open = |session: &mut BattleSession, data: &serde_json::Value| {
            assert!(matches!(
                handle(session, data),
                BattleResponse::State { .. }
            ));
        };
        open(&mut session, &body);
        assert_eq!(session.local_radar_online(), None);
        body["rules"]["GACNST"]
            .as_array_mut()
            .unwrap()
            .push(json!(["Radar", "yes"]));
        body["rules"]["GACNST"][2] = json!(["Power", "-25"]);
        open(&mut session, &body);
        assert_eq!(session.local_radar_online(), Some(false));
        body["types"]["3"] = json!("GAPOWR");
        body["units"].as_array_mut().unwrap().push(json!(
            {"id":3, "side":0, "kind":2, "x":6, "y":2, "hp":800}
        ));
        open(&mut session, &body);
        assert_eq!(session.local_radar_online(), Some(true));
        assert!(
            session
                .battle
                .as_mut()
                .unwrap()
                .power_damage(1, 2000, 2, 1, true)
                > 0
        );
        assert_eq!(session.local_radar_online(), Some(false));
        open(&mut session, &body);
        handle(&mut session, &json!({"op":"sell", "id":3}));
        assert_eq!(session.local_radar_online(), Some(false));
        body["scenario"] = json!({"basic":[["freeradar", "Yes"]]});
        body["units"].as_array_mut().unwrap().pop().unwrap();
        body["rules"]["GACNST"]
            .as_array_mut()
            .unwrap()
            .pop()
            .unwrap();
        open(&mut session, &body);
        assert_eq!(session.local_radar_online(), Some(true));
        assert!(session.battle.as_mut().unwrap().blackout_radar(0, 2));
        assert_eq!(session.local_radar_online(), Some(false));
        handle(&mut session, &json!({"op":"step", "ticks":2}));
        assert_eq!(session.local_radar_online(), Some(true));
        open(&mut session, &delivery_place_start());
        assert_eq!(session.local_radar_online(), None);
    }

    #[test]
    fn building_delivery_elapsed_on_place_success_and_time() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &delivery_place_start()),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.building_delivery_elapsed(1), None);
        assert_eq!(session.building_delivery_elapsed(99), None);

        assert!(matches!(
            handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"})),
            BattleResponse::State { .. }
        ));
        // Queue progress / ready alone must not mark delivery.
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let ready = handle(&mut session, &json!({"op": "step", "ticks": 8}));
        let BattleResponse::State {
            current: Some(current),
            ..
        } = &ready
        else {
            panic!("expected ready current, got {ready:?}");
        };
        assert!(current.ready);
        assert_eq!(session.building_delivery_elapsed(1), None);

        let placed = handle(
            &mut session,
            &json!({"op": "place", "x": 6, "y": 2, "typeId": "GAPOWR"}),
        );
        let BattleResponse::State { current, .. } = &placed else {
            panic!("expected successful place, got {placed:?}");
        };
        assert!(current.is_none());
        assert_eq!(session.building_delivery_elapsed(1), Some(0));
        assert_eq!(session.building_delivery_elapsed(2), None);
        assert_eq!(session.building_delivery_elapsed(3), None);

        handle(&mut session, &json!({"op": "step", "ticks": 3}));
        assert_eq!(session.building_delivery_elapsed(1), Some(3));
        handle(&mut session, &json!({"op": "step", "ticks": 5}));
        assert_eq!(session.building_delivery_elapsed(1), Some(8));
    }

    #[test]
    fn building_delivery_elapsed_ignores_illegal_place_and_clears_on_restart() {
        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &delivery_place_start()),
            BattleResponse::State { .. }
        ));

        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 6, "y": 2, "typeId": "GAPOWR"})
            ),
            BattleResponse::error("empty_queue")
        );
        assert_eq!(session.building_delivery_elapsed(1), None);

        assert!(matches!(
            handle(&mut session, &json!({"op": "build", "typeId": "GAPOWR"})),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 6, "y": 2, "typeId": "GAPOWR"})
            ),
            BattleResponse::error("not_ready")
        );
        assert_eq!(session.building_delivery_elapsed(1), None);

        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        handle(&mut session, &json!({"op": "step", "ticks": 8}));
        // Far pad fails adjacency; must not mark delivery.
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 10, "y": 8, "typeId": "GAPOWR"})
            ),
            BattleResponse::error("cannot_place")
        );
        assert_eq!(session.building_delivery_elapsed(1), None);

        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "place", "x": 6, "y": 2, "typeId": "GAPOWR"})
            ),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.building_delivery_elapsed(1), Some(0));

        // Restart clears the mark; prior factory id no longer reports elapsed.
        assert!(matches!(
            handle(&mut session, &delivery_place_start()),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.building_delivery_elapsed(1), None);
        assert_eq!(session.building_delivery_elapsed(99), None);
    }

    #[test]
    fn factory_delivery_none_without_session_and_after_restart() {
        let mut session = BattleSession::new();
        assert_eq!(session.factory_delivery(1), None);
        assert!(matches!(
            handle(&mut session, &factory_delivery_start()),
            BattleResponse::State { .. }
        ));
        // Starting apron registered; idle factory reports no delivery.
        assert_eq!(session.factory_delivery(20), None);

        assert!(matches!(
            handle(&mut session, &json!({"op": "build", "typeId": "MTNK"})),
            BattleResponse::State { .. }
        ));
        // Production ticks until the land vehicle exits the war factory.
        for _ in 0..64 {
            if session.factory_delivery(20).is_some() {
                break;
            }
            handle(&mut session, &json!({"op": "step", "ticks": 8}));
        }
        let (vid, _elapsed) = session
            .factory_delivery(20)
            .expect("war factory delivery active");
        assert!(vid > 0);

        // Restart drops the battle; query must reset.
        assert!(matches!(
            handle(&mut session, &factory_delivery_start()),
            BattleResponse::State { .. }
        ));
        assert_eq!(session.factory_delivery(20), None);
        assert_eq!(session.factory_delivery(vid), None);
    }

    #[test]
    fn rally_markers_follow_manual_factory_orders_only() {
        let mut session = BattleSession::new();
        let start = factory_delivery_start();
        handle(&mut session, &start);
        for id in [11, 20] {
            assert_eq!(
                session.building_ground(id),
                Some(super::BuildingGround::Rally)
            );
            assert_eq!(session.rally_destination(id), None);
            session.apply_building_ground(id, 11, 12);
            assert_eq!(session.rally_destination(id), Some((11, 12, 0)));
            session.apply_building_ground(id, 8, 13);
            assert_eq!(session.rally_destination(id), Some((8, 13, 0)));
            session.factory.reset_rally(id, 8, 13);
            assert_eq!(session.rally_destination(id), None);
        }
        session.apply_building_ground(20, 8, 13);
        handle(&mut session, &start);
        assert_eq!(session.rally_destination(20), None);
    }

    fn factory_delivery_start() -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 16,
            "height": 16,
            "blocked": [],
            "faction": 0,
            "rules": {
                "BuildingTypes": [
                    ["0", "GACNST"],
                    ["1", "GAPOWR"],
                    ["2", "GAPILE"],
                    ["3", "GAREFN"],
                    ["4", "GAWEAP"]
                ],
                "VehicleTypes": [["0", "MTNK"]],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Factory", "BuildingType"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["Sight", "4"],
                    ["Foundation", "4x4"]
                ],
                "GAPOWR": [
                    ["Strength", "750"],
                    ["Cost", "800"],
                    ["Power", "200"],
                    ["Prerequisite", "GACNST"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "4"],
                    ["BuildCat", "Power"],
                    ["Foundation", "2x2"]
                ],
                "GAPILE": [
                    ["Strength", "500"],
                    ["Cost", "500"],
                    ["Power", "-20"],
                    ["Prerequisite", "POWER"],
                    ["Factory", "InfantryType"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "4"],
                    ["Foundation", "3x2"]
                ],
                "GAREFN": [
                    ["Strength", "1000"],
                    ["Cost", "2000"],
                    ["Power", "-50"],
                    ["Prerequisite", "POWER"],
                    ["Refinery", "yes"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "1"],
                    ["Sight", "4"],
                    ["Foundation", "4x3"]
                ],
                "GAWEAP": [
                    ["Strength", "1000"],
                    ["Cost", "2000"],
                    ["Power", "-30"],
                    ["Prerequisite", "BARRACKS,PROC"],
                    ["Factory", "UnitType"],
                    ["WeaponsFactory", "yes"],
                    ["Bib", "yes"],
                    ["ExitCoord", "512,256,0"],
                    ["DeployTime", ".044"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "2"],
                    ["Sight", "4"],
                    ["Foundation", "5x3"]
                ],
                "MTNK": [
                    ["Strength", "300"],
                    ["Cost", "1"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Prerequisite", "FACTORY"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "2"]
                ]
            },
            "types": {
                "1": "GACNST",
                "10": "GAPOWR",
                "11": "GAPILE",
                "12": "GAREFN",
                "20": "GAWEAP"
            },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 800},
                {"id": 10, "side": 0, "kind": 2, "x": 6, "y": 2, "hp": 800},
                {"id": 11, "side": 0, "kind": 2, "x": 6, "y": 4, "hp": 800},
                {"id": 12, "side": 0, "kind": 2, "x": 9, "y": 2, "hp": 800},
                {"id": 20, "side": 0, "kind": 2, "x": 2, "y": 8, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 14, "y": 14, "hp": 240}
            ]
        })
    }

    /// Action 127 via real campaign Sections → host chrono phase query.
    ///
    /// Window for duration `d`: ages `[0, 2*d+45)` = source `d` + white 45 + dest `d`.
    #[test]
    fn chrono_screen_phase_from_campaign_sections_path() {
        assert_eq!(BattleSession::new().chrono_screen_phase(), None);

        let mut skirmish = BattleSession::new();
        assert!(matches!(
            handle(&mut skirmish, &start_body()),
            BattleResponse::State { .. }
        ));
        assert_eq!(skirmish.chrono_screen_phase(), None);

        // d=2 → total 49. Second trigger (ElapsedScenarioTime 4s) restarts at tick 60.
        let mut body = start_body();
        body["campaign"] = json!(true);
        body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Houses": [["0", "Greece"]],
            "Tags": [
                ["t0", "0,Chrono,chrono"],
                ["t1", "0,Again,again"]
            ],
            "Triggers": [
                ["chrono", "Greece,<none>,Chrono,0,1,1,1,0"],
                ["again", "Greece,<none>,Again,0,1,1,1,0"]
            ],
            "Events": [
                ["chrono", "1,8,0,0"],
                ["again", "1,47,0,4"]
            ],
            "Actions": [
                ["chrono", "1,127,0,2,0,0,0,0,A"],
                ["again", "1,127,0,2,0,0,0,0,A"]
            ]
        });

        let mut session = BattleSession::new();
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { tick: 0, .. }
        ));
        // Opening: source age 0.
        assert_eq!(session.chrono_screen_phase(), Some((0, 0, 2)));

        fn step_to(session: &mut BattleSession, target: u32) {
            loop {
                let tick = session.battle.as_ref().map(Battle::tick_count).unwrap_or(0);
                if tick >= target {
                    break;
                }
                let n = (target - tick).min(MAX_TICKS);
                assert!(matches!(
                    handle(session, &json!({"op": "step", "ticks": n})),
                    BattleResponse::State { .. }
                ));
            }
            assert_eq!(
                session.battle.as_ref().map(Battle::tick_count),
                Some(target)
            );
        }

        // Source phase end: age = d - 1.
        step_to(&mut session, 1);
        assert_eq!(session.chrono_screen_phase(), Some((0, 1, 2)));

        // White hold starts at age d; lasts 45 ticks through age d + 44.
        step_to(&mut session, 2);
        assert_eq!(session.chrono_screen_phase(), Some((0, 2, 2)));
        step_to(&mut session, 46);
        assert_eq!(session.chrono_screen_phase(), Some((0, 46, 2)));

        // Destination phase end: age = 2*d + 44.
        step_to(&mut session, 48);
        assert_eq!(session.chrono_screen_phase(), Some((0, 48, 2)));

        // Expired: age = 2*d + 45.
        step_to(&mut session, 49);
        assert_eq!(session.chrono_screen_phase(), None);

        // Repeat fire takes a fresh start at the scenario-time gate.
        step_to(&mut session, 59);
        assert_eq!(session.chrono_screen_phase(), None);
        step_to(&mut session, 60);
        assert_eq!(session.chrono_screen_phase(), Some((60, 0, 2)));
        step_to(&mut session, 61);
        assert_eq!(session.chrono_screen_phase(), Some((60, 1, 2)));
    }

    /// Brace GI + AMCV + filler HTK for DeploySelected multi-order coverage.
    fn deploy_selected_start() -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 14,
            "height": 12,
            "blocked": [],
            "faction": 0,
            "rules": {
                "InfantryTypes": [["0", "GI"]],
                "VehicleTypes": [["0", "AMCV"], ["1", "HTK"]],
                "BuildingTypes": [["0", "GACNST"]],
                "GI": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Armor", "none"],
                    ["Primary", "M60"],
                    ["Secondary", "Para"],
                    ["Deployer", "yes"],
                    ["DeployFire", "yes"]
                ],
                "AMCV": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Speed", "4"],
                    ["Sight", "6"],
                    ["Armor", "light"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["DeploysInto", "GACNST"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Sight", "8"],
                    ["Armor", "concrete"],
                    ["Factory", "BuildingType"],
                    ["ConstructionYard", "yes"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["UndeploysInto", "AMCV"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Armor", "heavy"],
                    ["Primary", "105mm"]
                ],
                "M60": [
                    ["Damage", "15"],
                    ["Range", "4"],
                    ["ROF", "20"],
                    ["Warhead", "SA"]
                ],
                "Para": [
                    ["Damage", "20"],
                    ["Range", "5"],
                    ["ROF", "40"],
                    ["Warhead", "SA"]
                ],
                "105mm": [
                    ["Damage", "40"],
                    ["Range", "4"],
                    ["ROF", "40"],
                    ["Warhead", "AP"]
                ],
                "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
                "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
            },
            "types": {
                "1": "GI",
                "2": "GI",
                "3": "AMCV",
                "4": "HTK",
                "5": "HTK"
            },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 0, "kind": 0, "x": 3, "y": 2, "hp": 100},
                {"id": 3, "side": 0, "kind": 1, "x": 6, "y": 4, "hp": 240},
                {"id": 4, "side": 0, "kind": 1, "x": 4, "y": 4, "hp": 240},
                {"id": 5, "side": 1, "kind": 1, "x": 12, "y": 10, "hp": 240}
            ]
        })
    }

    fn deployed_ids(state: &BattleResponse) -> Vec<u32> {
        match state {
            BattleResponse::State {
                deployed: Some(ids),
                ..
            } => ids.to_vec(),
            BattleResponse::State { deployed: None, .. } => Vec::new(),
            other => panic!("expected state, got {other:?}"),
        }
    }

    fn unit_type(state: &BattleResponse, id: u32) -> Option<String> {
        match state {
            BattleResponse::State { units, .. } => units
                .iter()
                .find(|u| u.id == id)
                .and_then(|u| u.type_id.clone()),
            other => panic!("expected state, got {other:?}"),
        }
    }

    #[test]
    fn deploy_selected_dispatch_multi_mixed_and_guards() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &deploy_selected_start());
        assert!(matches!(started, BattleResponse::State { .. }));

        // Real typed dispatch: multi brace + MCV + non-deployable HTK + dup/illegal.
        let mixed = session.dispatch(Request::DeploySelected {
            ids: vec![1, 4, 3, 1, 99, 5, 2],
        });
        assert!(matches!(mixed, BattleResponse::State { .. }), "{mixed:?}");
        let braced = deployed_ids(&mixed);
        assert!(braced.contains(&1), "GI 1 braced: {braced:?}");
        assert!(braced.contains(&2), "GI 2 braced: {braced:?}");
        assert_eq!(unit_type(&mixed, 3).as_deref(), Some("GACNST"));
        assert_eq!(
            unit_type(&mixed, 4).as_deref(),
            Some("HTK"),
            "non-deployable must not morph"
        );
        assert_eq!(
            unit_type(&mixed, 5).as_deref(),
            Some("HTK"),
            "enemy id must not be ordered"
        );

        let mut changes: Vec<_> = session
            .drain_deployment_cues()
            .map(|(cue, name)| (cue.id, cue.change, name.to_owned()))
            .collect();
        changes.sort_unstable_by_key(|item| item.0);
        assert_eq!(
            changes,
            [
                (1, DeploymentChange::Stance(true), "GI".to_owned()),
                (2, DeploymentChange::Stance(true), "GI".to_owned()),
                (3, DeploymentChange::Unfold, "AMCV".to_owned()),
            ]
        );
        assert_eq!(session.drain_deployment_cues().count(), 0);

        // Single Deploy no regression: pack the yard back.
        let packed = session.dispatch(Request::Deploy { id: 3 });
        assert!(matches!(packed, BattleResponse::State { .. }), "{packed:?}");
        assert_eq!(unit_type(&packed, 3).as_deref(), Some("AMCV"));

        assert_eq!(
            session
                .drain_deployment_cues()
                .map(|(cue, name)| (cue.id, cue.change, name))
                .collect::<Vec<_>>(),
            [(3, DeploymentChange::Pack, "GACNST")]
        );
        // Mixed toggle: only undeployed GI toggles; already braced stays up.
        let undeploy_one = session.dispatch(Request::Deploy { id: 1 });
        assert!(
            matches!(undeploy_one, BattleResponse::State { .. }),
            "{undeploy_one:?}"
        );
        // After individual undeploy of 1, 2 still braced. Multi [1,2] → only 1 (undeployed).
        let after_one = handle(&mut session, &json!({"op": "state"}));
        let braced = deployed_ids(&after_one);
        assert!(!braced.contains(&1), "{braced:?}");
        assert!(braced.contains(&2), "{braced:?}");
        let mixed_toggle = session.dispatch(Request::DeploySelected { ids: vec![1, 2] });
        let braced = deployed_ids(&mixed_toggle);
        assert!(braced.contains(&1), "undeployed GI deploys: {braced:?}");
        assert!(braced.contains(&2), "already braced GI stays: {braced:?}");

        // A complete down/up cycle between two paints still has both edges.
        assert_eq!(
            session
                .drain_deployment_cues()
                .map(|(cue, _)| (cue.id, cue.change))
                .collect::<Vec<_>>(),
            [
                (1, DeploymentChange::Stance(false)),
                (1, DeploymentChange::Stance(true))
            ]
        );

        // All expanded → pack both.
        let packed_all = session.dispatch(Request::DeploySelected { ids: vec![2, 1] });
        let braced = deployed_ids(&packed_all);
        assert!(!braced.contains(&1), "{braced:?}");
        assert!(!braced.contains(&2), "{braced:?}");

        // Illegal-only batch errors without a snapshot mutation path succeeding.
        let before = handle(&mut session, &json!({"op": "state"}));
        assert_eq!(
            session.dispatch(Request::DeploySelected {
                ids: vec![99, 5, 4]
            }),
            BattleResponse::error("invalid_request")
        );
        assert_eq!(handle(&mut session, &json!({"op": "state"})), before);
    }

    /// Shared passenger-mix start. `amcv_x` sets AMCV #3: expand origin is (x-1,y-1)
    /// for GACNST 4×4 — x=8 occupies x7..10 (hits HTK #5 at 10,4); x=7 occupies x6..9.
    fn deploy_selected_passenger_mix_start(amcv_x: i32) -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "width": 16,
            "height": 12,
            "blocked": [],
            "faction": 0,
            "rules": {
                "InfantryTypes": [["0", "GI"], ["1", "INIT"]],
                "VehicleTypes": [["0", "AMCV"], ["1", "APC"], ["2", "HTK"]],
                "BuildingTypes": [["0", "GACNST"]],
                "GI": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Armor", "none"],
                    ["Primary", "M60"],
                    ["Secondary", "Para"],
                    ["Deployer", "yes"],
                    ["DeployFire", "yes"],
                    ["Size", "1"]
                ],
                "INIT": [
                    ["Strength", "100"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Armor", "none"],
                    ["Primary", "MindControl"],
                    ["ImmuneToPsionics", "yes"]
                ],
                "AMCV": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Speed", "4"],
                    ["Sight", "6"],
                    ["Armor", "light"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["DeploysInto", "GACNST"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Sight", "8"],
                    ["Armor", "concrete"],
                    ["Factory", "BuildingType"],
                    ["ConstructionYard", "yes"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"],
                    ["UndeploysInto", "AMCV"]
                ],
                "APC": [
                    ["Strength", "200"],
                    ["Speed", "6"],
                    ["Sight", "5"],
                    ["Armor", "heavy"],
                    ["Passengers", "5"],
                    ["Size", "3"],
                    ["SizeLimit", "1"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Armor", "heavy"],
                    ["Primary", "105mm"]
                ],
                "M60": [
                    ["Damage", "15"],
                    ["Range", "4"],
                    ["ROF", "20"],
                    ["Warhead", "SA"]
                ],
                "Para": [
                    ["Damage", "20"],
                    ["Range", "5"],
                    ["ROF", "40"],
                    ["Warhead", "SA"]
                ],
                "MindControl": [
                    ["Damage", "1"],
                    ["Range", "5"],
                    ["ROF", "10"],
                    ["Warhead", "Controller"]
                ],
                "105mm": [
                    ["Damage", "40"],
                    ["Range", "4"],
                    ["ROF", "40"],
                    ["Warhead", "AP"]
                ],
                "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
                "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]],
                "Controller": [
                    ["MindControl", "yes"],
                    ["Verses", "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%"]
                ]
            },
            "types": {
                "1": "GI",
                "2": "GI",
                "3": "AMCV",
                "4": "APC",
                "5": "HTK",
                "6": "INIT",
                "7": "GI",
                "8": "AMCV"
            },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 0, "kind": 0, "x": 5, "y": 4, "hp": 100},
                {"id": 3, "side": 0, "kind": 1, "x": amcv_x, "y": 4, "hp": 240},
                {"id": 4, "side": 0, "kind": 1, "x": 4, "y": 4, "hp": 240},
                {"id": 5, "side": 0, "kind": 1, "x": 10, "y": 4, "hp": 240},
                {"id": 6, "side": 0, "kind": 0, "x": 12, "y": 2, "hp": 100},
                {"id": 7, "side": 1, "kind": 0, "x": 13, "y": 2, "hp": 100},
                {"id": 8, "side": 1, "kind": 1, "x": 12, "y": 8, "hp": 240}
            ]
        })
    }

    /// Loaded APC unload + brace/morph mix; controlled / foreign / inert ids filtered.
    /// AMCV at x=7 → GACNST footprint x6..9 clears HTK #5 at (10,4).
    #[test]
    fn cargo_keeps_boarding_order_without_changing_wire_ids() {
        let row = CargoDto {
            carrier: 1,
            passengers: vec![11, 6, 9],
            used: 3,
        };
        let value = serde_json::to_value(&row).unwrap();
        assert_eq!(value["passengers"], serde_json::json!([6, 9, 11]));
        assert_eq!(row.passengers, [11, 6, 9]);
    }

    #[test]
    fn visible_vehicle_discloses_its_passengers_only_to_allies() {
        let mut session = BattleSession::new();
        handle(&mut session, &deploy_selected_passenger_mix_start(7));
        let battle = session.battle.as_mut().unwrap();
        battle.set_campaign(true);
        assert!(battle.board(&[(2, 1)], 4, 5, 2));
        let snapshot =
            |b: &Battle| cargo_snapshot(b, &session.unit_meta, session.rules.as_ref(), None);
        assert_eq!(snapshot(battle).unwrap()[0].passengers, [2]);
        battle.scenario_transfer(&[4], 1);
        assert_eq!(battle.cargo_count(4), 1);
        assert!(snapshot(battle).is_none());
        battle.scenario_transfer(&[4], SIDE_PLAYER);
        assert_eq!(snapshot(battle).unwrap()[0].passengers, [2]);
    }

    #[test]
    fn deploy_selected_passenger_mix_filters_controlled_and_unavailable() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &deploy_selected_passenger_mix_start(7));
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );

        // Adjacent GI boards APC immediately → loaded carrier for Unload passthrough.
        let boarded = handle(
            &mut session,
            &json!({"op": "board", "ids": [2], "target": 4}),
        );
        let BattleResponse::State { cargo, .. } = &boarded else {
            panic!("expected board state, got {boarded:?}");
        };
        assert!(
            cargo.as_ref().is_some_and(|c| {
                c.iter()
                    .any(|e| e.carrier == 4 && e.passengers.contains(&2))
            }),
            "GI 2 must embark APC 4: {cargo:?}"
        );

        let row = cargo
            .as_ref()
            .unwrap()
            .iter()
            .find(|e| e.carrier == 4)
            .unwrap();
        assert!(session.boarded_types(row).eq([("GI", 1, false)]));

        // Mind-control foreign Deployer GI → player-side but is_controlled.
        let attacked = handle(
            &mut session,
            &json!({"op": "attack", "ids": [6], "target": 7}),
        );
        assert!(
            matches!(attacked, BattleResponse::State { .. }),
            "{attacked:?}"
        );
        let mut controlled = false;
        for _ in 0..8 {
            let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
            let BattleResponse::State {
                controls, units, ..
            } = &stepped
            else {
                panic!("expected step state, got {stepped:?}");
            };
            if controls
                .as_ref()
                .is_some_and(|links| links.iter().any(|l| l.controller == 6 && l.target == 7))
                && units.iter().any(|u| u.id == 7 && u.side == 0)
            {
                controlled = true;
                break;
            }
        }
        assert!(controlled, "INIT must mind-control enemy GI within 8 steps");
        assert!(
            session.battle.as_ref().is_some_and(|b| b.is_controlled(7)),
            "victim must remain under temporary control"
        );

        // Mix: brace GI, loaded APC, AMCV, inert HTK, controlled victim, enemy, missing.
        let mixed = session.dispatch(Request::DeploySelected {
            ids: vec![1, 4, 3, 5, 7, 8, 99, 1],
        });
        assert!(matches!(mixed, BattleResponse::State { .. }), "{mixed:?}");
        let braced = deployed_ids(&mixed);
        assert!(braced.contains(&1), "brace GI deploys: {braced:?}");
        assert_eq!(unit_type(&mixed, 3).as_deref(), Some("GACNST"));
        let BattleResponse::State { cargo, units, .. } = &mixed else {
            unreachable!();
        };
        assert!(
            cargo
                .as_ref()
                .map(|c| !c.iter().any(|e| e.carrier == 4))
                .unwrap_or(true),
            "APC unload must clear cargo: {cargo:?}"
        );
        assert!(
            units.iter().any(|u| u.id == 2 && u.hp > 0 && u.side == 0),
            "unloaded passenger must return to the field"
        );
        assert_eq!(
            unit_type(&mixed, 5).as_deref(),
            Some("HTK"),
            "non-deployable must stay inert"
        );
        assert_eq!(
            unit_type(&mixed, 8).as_deref(),
            Some("AMCV"),
            "enemy expandable must not morph"
        );
        assert!(
            units
                .iter()
                .any(|u| u.id == 8 && u.side == 1 && u.x == 12 && u.y == 8 && u.hp > 0),
            "enemy 8 must remain on expandable empty (12,8), not fail via OOB: {units:?}"
        );
        // Controlled Deployer must not brace / morph via DeploySelected.
        let after_braced = deployed_ids(&mixed);
        assert!(
            !after_braced.contains(&7),
            "mind-controlled unit must be filtered: {after_braced:?}"
        );
        assert!(
            session.battle.as_ref().is_some_and(|b| b.is_controlled(7)),
            "control link must survive the filtered batch"
        );
    }

    /// AMCV #3 at (8,4) → GACNST x7..10 hits HTK #5; morph fails, brace/unload still apply.
    #[test]
    fn deploy_selected_amcv_blocked_by_adjacent_keeps_others() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &deploy_selected_passenger_mix_start(8));
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );

        let boarded = handle(
            &mut session,
            &json!({"op": "board", "ids": [2], "target": 4}),
        );
        let BattleResponse::State { cargo, .. } = &boarded else {
            panic!("expected board state, got {boarded:?}");
        };
        assert!(
            cargo.as_ref().is_some_and(|c| {
                c.iter()
                    .any(|e| e.carrier == 4 && e.passengers.contains(&2))
            }),
            "GI 2 must embark APC 4: {cargo:?}"
        );

        let mixed = session.dispatch(Request::DeploySelected {
            ids: vec![1, 4, 3, 5],
        });
        assert!(matches!(mixed, BattleResponse::State { .. }), "{mixed:?}");
        assert_eq!(
            unit_type(&mixed, 3).as_deref(),
            Some("AMCV"),
            "blocked AMCV must not morph"
        );
        let braced = deployed_ids(&mixed);
        assert!(braced.contains(&1), "brace GI still deploys: {braced:?}");
        let BattleResponse::State { cargo, units, .. } = &mixed else {
            unreachable!();
        };
        assert!(
            cargo
                .as_ref()
                .map(|c| !c.iter().any(|e| e.carrier == 4))
                .unwrap_or(true),
            "APC unload must clear cargo: {cargo:?}"
        );
        assert!(
            units.iter().any(|u| u.id == 2 && u.hp > 0 && u.side == 0),
            "unloaded passenger must return to the field"
        );
        assert_eq!(
            unit_type(&mixed, 5).as_deref(),
            Some("HTK"),
            "blocker HTK stays inert"
        );
    }

    /// JSON `deploySelected` entry: mixed batch, empty / overlong guards, input lock.
    #[test]
    fn deploy_selected_json_mixed_empty_overlong_and_input_lock() {
        let mut session = BattleSession::new();
        let started = handle(&mut session, &deploy_selected_start());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );

        // Mixed JSON op: brace GIs + morph AMCV; inert / enemy / missing filtered.
        let mixed = handle(
            &mut session,
            &json!({"op": "deploySelected", "ids": [1, 4, 3, 1, 99, 5, 2]}),
        );
        assert!(matches!(mixed, BattleResponse::State { .. }), "{mixed:?}");
        let braced = deployed_ids(&mixed);
        assert!(braced.contains(&1), "GI 1 braced via JSON: {braced:?}");
        assert!(braced.contains(&2), "GI 2 braced via JSON: {braced:?}");
        assert_eq!(unit_type(&mixed, 3).as_deref(), Some("GACNST"));
        assert_eq!(unit_type(&mixed, 4).as_deref(), Some("HTK"));
        assert_eq!(unit_type(&mixed, 5).as_deref(), Some("HTK"));

        // Empty ids → invalid_request (same gate as typed dispatch).
        assert_eq!(
            handle(&mut session, &json!({"op": "deploySelected", "ids": []})),
            BattleResponse::error("invalid_request")
        );

        // Unknown ids do not suppress the last valid member of a large selection.
        let mut ids: Vec<u32> = (100..=4296).collect();
        ids.push(1);
        let one = handle(&mut session, &json!({"op":"deploySelected","ids":ids}));
        assert!(matches!(one, BattleResponse::State { .. }));

        // Campaign LockInput rejects deploySelected on the JSON entry.
        let mut locked = BattleSession::new();
        let mut lock_body = start_body();
        lock_body["campaign"] = json!(true);
        lock_body["rules"] = deploy_selected_start()["rules"].clone();
        lock_body["types"] = json!({ "1": "GI" });
        lock_body["units"] = json!([
            {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
        ]);
        lock_body["scenario"] = json!({
            "Basic": [["Player", "Greece"]],
            "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
            "Houses": [["0", "Greece"]],
            "Tags": [["t", "0,n,trig"]],
            "Triggers": [["trig", "Greece,<none>,n,0,1,1,1,0"]],
            "Events": [["trig", "1,8,0,0"]],
            "Actions": [["trig", "1,46,0,0,0,0,0,0,A"]]
        });
        assert!(matches!(
            handle(&mut locked, &lock_body),
            BattleResponse::State { .. }
        ));
        let locked_state = handle(&mut locked, &json!({"op": "state"}));
        let BattleResponse::State { mission, .. } = &locked_state else {
            panic!("expected state");
        };
        assert!(mission.as_ref().is_some_and(|m| m.input_locked));
        assert_eq!(
            handle(&mut locked, &json!({"op": "deploySelected", "ids": [1]})),
            BattleResponse::error("input_locked")
        );
    }

    /// A map action replaces the open area for the picture and for orders. The
    /// last one of a step counts.
    #[test]
    fn a_mission_action_opens_another_part_of_the_map() {
        let mut session = BattleSession::new();
        let first = MapView::new((20, 26), [3, 2, 14, 8]);
        let mask = (0..48 * 48)
            .map(|i| first.contains(i % 48, i / 48, 0, 0))
            .collect::<Vec<_>>();
        let started = handle(
            &mut session,
            &json!({
                "op": "start",
                "profileId": "yuri",
                "width": 48,
                "height": 48,
                "blocked": [],
                "campaign": true,
                "rules": {
                    "InfantryTypes": [["0", "E1"]],
                    "E1": [["Strength", "125"], ["Sight", "4"], ["Speed", "4"], ["TechLevel", "1"]]
                },
                "types": { "1": "E1", "2": "E1" },
                "owners": { "1": "Greece", "2": "Soviets" },
                "units": [
                    {"id": 1, "side": 0, "kind": 0, "x": 14, "y": 14, "hp": 125},
                    {"id": 2, "side": 1, "kind": 0, "x": 15, "y": 19, "hp": 125}
                ],
                "scenario": {
                    "Map": [["Size", "0,0,20,26"], ["LocalSize", "3,2,14,8"]],
                    "Basic": [["Player", "Greece"]],
                    "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                    "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
                    "Houses": [["0", "Greece"], ["1", "Soviets"]],
                    "Tags": [["tagOpen", "0,Open,openTrig"]],
                    "Triggers": [["openTrig", "Greece,<none>,Open,0,1,1,1,0"]],
                    "Events": [["openTrig", "1,13,0,1"]],
                    "Actions": [["openTrig", "2,40,0,0,3,2,14,9,A,40,0,0,3,12,20,30,A"]]
                }
            }),
        );
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );
        let rect = |s: &BattleSession| s.map_view().map(|v| (v.x, v.y, v.w, v.h));
        let playable = |s: &BattleSession, x, y| s.battle.as_ref().unwrap().cell_playable(x, y);
        assert!(session.set_playable(mask));
        assert_eq!(rect(&session), Some((3, 2, 14, 8)));
        assert!(playable(&session, 14, 14) && !playable(&session, 26, 26));
        for _ in 0..40 {
            session.step(1, &[]);
        }
        // Width and height end at the usable border of the map.
        assert_eq!(rect(&session), Some((3, 12, 15, 8)));
        assert!(!playable(&session, 14, 14), "the first area is closed");
        assert!(playable(&session, 26, 26), "the second area is open");
    }

    /// Tick-0 CreateTeam → Deploy must receive live ScriptDeploy and morph AMCV.
    #[test]
    fn start_tick0_team_deploy_reaches_amcv_morph() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 16,
            "height": 16,
            "blocked": [],
            "campaign": true,
            "rules": {
                "InfantryTypes": [["0", "E1"]],
                "VehicleTypes": [["0", "AMCV"]],
                "BuildingTypes": [["0", "GACNST"]],
                "E1": [
                    ["Strength", "125"],
                    ["Sight", "4"],
                    ["TechLevel", "1"]
                ],
                "AMCV": [
                    ["Strength", "1000"],
                    ["Sight", "6"],
                    ["Speed", "4"],
                    ["DeploysInto", "GACNST"],
                    ["TechLevel", "-1"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Sight", "8"],
                    ["Foundation", "4x4"],
                    ["UndeploysInto", "AMCV"],
                    ["Factory", "BuildingType"]
                ]
            },
            "types": { "1": "AMCV", "2": "E1" },
            "owners": { "1": "Greece", "2": "Soviets" },
            "units": [
                {"id": 1, "side": 0, "kind": 1, "x": 5, "y": 5, "hp": 240},
                {"id": 2, "side": 1, "kind": 0, "x": 14, "y": 14, "hp": 100}
            ],
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]],
                "ScriptTypes": [["0", "scDeploy"]],
                "scDeploy": [["0", "9,0"]],
                "TaskForces": [["0", "tfDeploy"]],
                "tfDeploy": [["0", "1,AMCV"]],
                "TeamTypes": [["0", "teamDeploy"]],
                "teamDeploy": [
                    ["House", "Greece"],
                    ["TaskForce", "tfDeploy"],
                    ["Script", "scDeploy"],
                    ["Full", "yes"]
                ],
                "Tags": [["tagDeploy", "0,Deploy,deployTrig"]],
                "Triggers": [["deployTrig", "Greece,<none>,Deploy,0,1,1,1,0"]],
                "Events": [["deployTrig", "1,8,0,0"]],
                "Actions": [["deployTrig", "1,4,0,teamDeploy,0,0,0,0,A"]]
            }
        });
        let started = handle(&mut session, &body);
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        let mobile = |units: &[UnitDto]| {
            let unit = units.iter().find(|u| u.id == 1).expect("recruited vehicle");
            assert_eq!(unit.kind, 1);
            assert_eq!(unit.type_id.as_deref(), Some("AMCV"));
        };
        mobile(&units);
        let BattleResponse::State { units, tick: 1, .. } = session.step(1, &[]) else {
            panic!("expected regroup visit");
        };
        mobile(&units);
        let BattleResponse::State { units, tick: 2, .. } = session.step(1, &[]) else {
            panic!("expected first script visit");
        };
        let yard = units.iter().find(|u| u.id == 1).expect("amcv id survives");
        assert_eq!(yard.kind, 2, "ScriptDeploy must expand AMCV after assembly");
        assert_eq!(yard.type_id.as_deref(), Some("GACNST"));
        assert_eq!((yard.x, yard.y), (4, 4), "expand origin is live cell − 1");

        // Non-zero tick path must keep the same ScriptDeploy wiring without reverting.
        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        let BattleResponse::State { units, tick, .. } = stepped else {
            panic!("expected state after step, got {stepped:?}");
        };
        assert_eq!(tick, 3);
        let yard = units.iter().find(|u| u.id == 1).expect("yard remains");
        assert_eq!(yard.type_id.as_deref(), Some("GACNST"));
        assert_eq!(yard.kind, 2);
    }

    /// Action 106 (SetObjectTechLevel) params reach mut Rules via start→step apply.
    #[test]
    fn start_step_action_106_tech_level_reaches_rules() {
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": true,
            "rules": {
                "InfantryTypes": [["0", "E1"]],
                "VehicleTypes": [["0", "HTK"]],
                "E1": [
                    ["Strength", "125"],
                    ["Sight", "4"],
                    ["TechLevel", "1"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Sight", "4"],
                    ["Speed", "6"],
                    ["TechLevel", "2"]
                ]
            },
            "types": { "1": "E1", "2": "HTK" },
            "owners": { "1": "Greece", "2": "Soviets" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": 6, "y": 4, "hp": 240}
            ],
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]],
                "Tags": [["tagTech", "0,Tech,techTrig"]],
                "Triggers": [["techTrig", "Greece,<none>,Tech,0,1,1,1,0"]],
                "Events": [["techTrig", "1,8,0,0"]],
                // P2 = type name, P7 = tech level (auxiliary).
                "Actions": [["techTrig", "1,106,0,E1,0,0,0,0,9"]]
            }
        });
        let started = handle(&mut session, &body);
        assert!(
            matches!(started, BattleResponse::State { tick: 0, .. }),
            "expected tick-0 state, got {started:?}"
        );
        let level = session
            .rules
            .as_ref()
            .and_then(|r| r.get("E1"))
            .map(|t| t.tech_level);
        assert_eq!(
            level,
            Some(9),
            "action 106 must mutate E1 tech level at tick0"
        );

        // Step path re-enters apply with &mut Rules; level must stick.
        let stepped = handle(&mut session, &json!({"op": "step", "ticks": 1}));
        assert!(
            matches!(stepped, BattleResponse::State { tick: 1, .. }),
            "expected tick-1 state, got {stepped:?}"
        );
        let level = session
            .rules
            .as_ref()
            .and_then(|r| r.get("E1"))
            .map(|t| t.tech_level);
        assert_eq!(level, Some(9));
        assert_eq!(
            session
                .rules
                .as_ref()
                .and_then(|r| r.get("HTK"))
                .map(|t| t.tech_level),
            Some(2),
            "unrelated type must keep authored tech level"
        );
    }

    #[test]
    fn campaign_clear_after_observe_preserves_new_sale_and_player_sold() {
        // Sellable player building + enemy filler so campaign does not auto-end.
        let rules = json!({
            "InfantryTypes": [["0", "E1"]],
            "BuildingTypes": [["0", "PROP"]],
            "E1": [
                ["Strength", "100"],
                ["Speed", "4"],
                ["Sight", "5"]
            ],
            "PROP": [
                ["Strength", "200"],
                ["Cost", "400"],
                ["Sight", "2"]
            ]
        });
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": true,
            "rules": rules,
            "types": { "1": "E1", "2": "E1", "3": "PROP", "4": "PROP" },
            "owners": { "3": "Greece", "4": "Soviets" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100},
                {"id": 3, "side": 0, "kind": 2, "x": 3, "y": 2, "hp": 200},
                {"id": 4, "side": 1, "kind": 2, "x": 5, "y": 2, "hp": 200}
            ],
            "scenario": {
                "Basic": [["Player", "Greece"]],
                "Greece": [["Country", "Greeks"], ["Allies", "Greece"]],
                "Soviets": [["Country", "Russians"], ["Allies", "Soviets"]],
                "Houses": [["0", "Greece"], ["1", "Soviets"]]
            }
        });
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        // Start observe→advance→clear leaves an empty window before effects/scripts.
        assert!(
            session
                .battle
                .as_ref()
                .expect("battle")
                .campaign_events()
                .is_empty(),
            "tick-0 clear must drop observed events before effects"
        );

        // Failed sell (enemy building) must not record Sold.
        assert_eq!(
            handle(&mut session, &json!({"op": "sell", "id": 4})),
            BattleResponse::error("invalid_target")
        );
        assert!(
            session
                .battle
                .as_ref()
                .expect("battle")
                .campaign_events()
                .is_empty(),
            "failed player sell must not emit Sold"
        );

        // Successful player sell records Sold once and forgets sale tracking.
        assert!(matches!(
            handle(&mut session, &json!({"op": "sell", "id": 3})),
            BattleResponse::State { .. }
        ));
        assert_eq!(
            session.battle.as_ref().expect("battle").campaign_events(),
            &[CampaignEvent::Sold { id: 3 }]
        );

        // Next mission tick observes then clears before effects — Sold must not linger.
        assert!(matches!(
            handle(&mut session, &json!({"op": "step", "ticks": 1})),
            BattleResponse::State { .. }
        ));
        assert!(
            session
                .battle
                .as_ref()
                .expect("battle")
                .campaign_events()
                .is_empty(),
            "apply_mission_tick clear must run after observe, before new effects"
        );
    }

    #[test]
    fn non_campaign_player_sell_does_not_record_sold() {
        let rules = json!({
            "InfantryTypes": [["0", "E1"]],
            "BuildingTypes": [["0", "PROP"]],
            "E1": [["Strength", "100"], ["Speed", "4"], ["Sight", "5"]],
            "PROP": [["Strength", "200"], ["Cost", "400"], ["Sight", "2"]]
        });
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": false,
            "rules": rules,
            "types": { "1": "E1", "2": "E1", "3": "PROP" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100},
                {"id": 3, "side": 0, "kind": 2, "x": 3, "y": 2, "hp": 200}
            ]
        });
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        assert!(matches!(
            handle(&mut session, &json!({"op": "sell", "id": 3})),
            BattleResponse::State { .. }
        ));
        assert!(
            session
                .battle
                .as_ref()
                .expect("battle")
                .campaign_events()
                .is_empty(),
            "non-campaign sell must stay silent"
        );
    }

    /// Cross-tick: post-AI support-shaped power wounds clear on the next sim advance
    /// (drive_support runs after economy AI reads combat_wounds).
    #[test]
    fn support_shaped_power_wounds_clear_on_next_step() {
        let rules = json!({
            "InfantryTypes": [["0", "E1"]],
            "E1": [["Strength", "100"], ["Speed", "4"], ["Sight", "5"]]
        });
        let mut session = BattleSession::new();
        let body = json!({
            "op": "start",
            "profileId": "ra2",
            "width": 8,
            "height": 6,
            "blocked": [],
            "campaign": false,
            "rules": rules,
            "types": { "1": "E1", "2": "E1" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                {"id": 2, "side": 1, "kind": 0, "x": 4, "y": 1, "hp": 100}
            ]
        });
        assert!(matches!(
            handle(&mut session, &body),
            BattleResponse::State { .. }
        ));
        {
            let battle = session.battle.as_mut().expect("battle");
            // Mimic drive_support splash after AI wound ingest: source-free seat.
            assert!(battle.power_damage(2, 15, 0, 0, true) > 0);
            assert!(
                battle
                    .combat_wounds()
                    .iter()
                    .any(|w| w.0 == 2 && w.3 == 0 && w.5 == 15),
                "support wound present before next step: {:?}",
                battle.combat_wounds()
            );
        }
        assert!(matches!(
            handle(&mut session, &json!({"op": "step", "ticks": 1})),
            BattleResponse::State { .. }
        ));
        let battle = session.battle.as_ref().expect("battle");
        assert!(
            battle
                .combat_wounds()
                .iter()
                .all(|w| !(w.0 == 2 && w.3 == 0 && w.5 == 15)),
            "prior support wound must clear on next advance: {:?}",
            battle.combat_wounds()
        );
    }
}
