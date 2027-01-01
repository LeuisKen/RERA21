//! Native campaign trigger scheduler: timer / variable / population gates to
//! reinforcement arrivals, scripted sight, mission text, countdown timer, and
//! win/lose outcomes.
//! Runtime wiring is out of scope; only
//! `Mission::{new,advance,drain_sight,status,register_owner,observe_population,
//! observe_types,bind_arrival,detach_orders,tick_teams}`,
//! `Arrival`, `SightEffect`, `MissionCue`, and `MissionStatus` are public.
//! `configure_world` / `observe_world` / `discover` / `observe_selection` / `bind_flashes` /
//! `flash_until` are `pub(crate)` for the match battle loop.

mod actions;
mod airlift;
mod base_defense;
pub use airlift::AirInsertion;
mod conditions;
mod construction;
mod countries;
mod delays;
mod difficulty;
mod effects;
mod flashes;
mod grid;
mod losses;
mod recruit;

/// Recruitment state travels with the mobile object, independent of ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Recruitment {
    pub group: i32,
    pub scripted: bool,
    pub automatic: bool,
}

impl Default for Recruitment {
    fn default() -> Self {
        Self {
            group: -1,
            scripted: true,
            automatic: true,
        }
    }
}

impl Mission {
    pub(crate) fn seed_recruitment(&mut self, rows: &[(u32, Recruitment)]) {
        self.scripted.seed_recruitment(rows);
    }
}

mod script_rng;
mod scripts;
pub(crate) use scripts::{Action as TeamAction, read_script_actions};
mod world;

pub(crate) use construction::{BaseNode, BasePlan, UnitProdJob};
pub(crate) use effects::WorldEffect;
pub(crate) use world::{Glimpse, Survey};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem;

use rera21_sim::battle::{KIND_BASE, SIDE_PLAYER, Unit};

/// Pre-parsed INI sections: name → ordered `(key, value)` pairs.
pub type Sections = BTreeMap<String, Vec<(String, String)>>;

pub(crate) use rera21_sim::battle::AirEdge as Edge;

/// One TaskForce line ready to spawn at a map cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival {
    pub type_id: String,
    pub owner: String,
    pub side: u8,
    pub x: i32,
    pub y: i32,
    pub count: u16,
    /// Initial vehicle heading, in clockwise 256ths of a turn.
    pub heading: u8,
    /// The trigger names the waypoint, instead of the team.
    pub at_waypoint: bool,
    /// Length of this ground reinforcement on its first line. Scriptless
    /// teams also have distinct boundaries, even when sent to the same cell.
    /// Other lines, chrono deliveries and airlifts have zero here.
    pub ground_team_lines: usize,
    /// Scripted team instance from `Teams::start_arrival`; `0` means no script.
    pub group: u32,
    /// New members only. None preserves any country bonus.
    pub veteran_percent: Option<i32>,
    /// An airborne task force stays together on one transport until release.
    pub airlift: Option<Box<AirInsertion>>,
}

/// Queued shroud change from trigger actions 16 / 17 / 18 / 51 / 101.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SightEffect {
    RevealAll,
    Reset,
    Waypoint { x: i32, y: i32, radius: i32 },
    Zone { x: i32, y: i32 },
    Reveal { x: i32, y: i32, radius: i32 },
    Hide { x: i32, y: i32, radius: i32 },
}

/// One presentation cue from a fired trigger action (sound / speech / camera / radar).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionCue {
    pub seq: u32,
    pub tick: u32,
    pub kind: u32,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    /// Team camera focus relative to the centre of (x, y), in leptons.
    /// Only the local view needs the finer position.
    #[serde(skip)]
    pub camera_offset: (i32, i32),
    /// Exclusive flash length in ticks; only action 115 sets this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
}

/// Campaign HUD / end-state snapshot. `winner`: `0` player win, `1` player lose.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionStatus {
    pub winner: Option<u8>,
    /// Whole seconds left on a running countdown. A stopped one is not shown.
    pub timer_seconds: Option<u32>,
    pub timer_label: Option<String>,
    pub texts: Vec<String>,
    pub revision: u32,
    /// End of the text history available at the start of this simulation step.
    /// Kept separate from the action log so painting never consumes a trigger.
    #[serde(skip)]
    pub draw_revision: u32,
    /// Recent presentation cues; omitted from JSON when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cues: Vec<MissionCue>,
    /// Combined mission input lock (manual 46/47 and/or chrono screen); omit when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_locked: bool,
    /// Chrono screen whiteness 0..=255 (action 127); omitted when 0.
    #[serde(skip_serializing_if = "is_u8_zero")]
    pub chrono_white: u8,
    /// Local-player radar blackout (action 139); omitted when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub radar_offline: bool,
}

/// The mission countdown, in simulation ticks. Only a running countdown is
/// shown and can expire. A stopped one keeps its remaining time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Countdown {
    /// Tick at which `ticks` was measured, or `None` while stopped.
    since: Option<u32>,
    ticks: u32,
}

impl Countdown {
    fn remaining(self, now: u32) -> u32 {
        let elapsed = self.since.map_or(0, |at| now.saturating_sub(at));
        self.ticks.saturating_sub(elapsed)
    }

    fn expired(self, now: u32) -> bool {
        self.since.is_some() && self.remaining(now) == 0
    }

    fn start(&mut self, now: u32) {
        self.since.get_or_insert(now);
    }

    fn stop(&mut self, now: u32) {
        self.ticks = self.remaining(now);
        self.since = None;
    }

    /// Setting, extending and shortening all leave the countdown running.
    fn run(&mut self, seconds: i64, base: u32, now: u32) {
        let ticks = seconds
            .saturating_mul(i64::from(TICKS_PER_SECOND))
            .saturating_add(i64::from(base));
        self.ticks = ticks.clamp(0, i64::from(u32::MAX)) as u32;
        self.since = Some(now);
    }
}

/// Variables that outlive a mission: actions 28 and 29, events 27 and 28.
const GLOBAL_VARIABLES: u32 = 50;

/// Orders of a mission house for its superweapons.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PowerTarget {
    /// Cell that a trigger prefers.
    pub preferred: Option<(i32, i32)>,
    pub quarry: i32,
    /// Slot of the enemy house.
    pub enemy: Option<u32>,
    /// Base of the enemy, or of the house itself while it has no enemy.
    pub rally: (i32, i32),
}

/// A declared result. The battle plays on for the rules' savour delay, unless
/// the action that declared it asks for an immediate end.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Ending {
    pub won: bool,
    at: u32,
    lingers: bool,
}

impl Ending {
    /// `0` for the player, `1` against.
    pub(crate) fn winner(self) -> u8 {
        u8::from(!self.won)
    }

    pub(crate) fn due(self, tick: u32, savour: u32) -> bool {
        !self.lingers || tick.wrapping_sub(self.at) >= savour
    }
}

/// Absolute 15 Hz campaign trigger clock over map INI sections.
pub struct Mission {
    pub(crate) opening: difficulty::Opening,
    trigger_radius: i32,
    triggers: Vec<TriggerInst>,
    by_id: HashMap<String, usize>,
    /// Discrete event triggers (incl. 25/26 / 38..=43) before state polls; INI order within each group.
    run_order: Vec<usize>,
    teams: HashMap<String, TeamDef>,
    task_forces: HashMap<String, Vec<TaskEntry>>,
    waypoints: HashMap<u32, (i32, i32)>,
    locals: HashMap<u32, bool>,
    /// Campaign flags (actions 28/29, events 27/28); never shared with locals.
    globals: HashMap<u32, bool>,
    /// CreateTeam / DestroyTeam recruitment queue (actions 4 / 5).
    recruits: recruit::Recruiter,
    /// Live scripted team instances; group `0` is unused.
    scripted: scripts::Teams,
    player_keys: HashSet<String>,
    ally_keys: HashSet<String>,
    /// CountryType / Houses index → normalized house key for WinnerIs / LoserIs.
    house_by_id: HashMap<i64, String>,
    /// Normalized house name → dense population slot (stable, no per-frame string clones).
    house_pop_index: HashMap<String, usize>,
    /// Map declarations are directional. Transfer them to the simulation
    /// once, before the first mission action or boarding request.
    initial_house_links: Vec<(u32, u32)>,
    /// Explicit campaign command permissions, independent of alliances and ownership.
    controlled_house_slots: Vec<u32>,
    /// Current stock by house, including passengers.
    house_pops: Vec<HousePop>,
    /// Unit id → house population slot from `register_owner` / side-0 default.
    owner_by_unit: HashMap<u32, usize>,
    /// Slot for `Basic.Player` when unregistered side-0 units appear.
    basic_player_idx: Option<usize>,
    /// Latest player credits from `observe_population` (CreditsExceed).
    player_credits: u32,
    /// Live counts for tech types referenced by events 60 / 61 only.
    tech_types: HashMap<String, TechTypeObs>,
    last_tick: Option<u32>,
    sight: Vec<SightEffect>,
    ending: Option<Ending>,
    texts: Vec<String>,
    text_revision: u32,
    draw_revision: u32,
    /// Presentation cues (actions 19/21/48/55/99/112/116), pending until presentation, seq from 1.
    cues: Vec<MissionCue>,
    /// Last issued cue seq within this mission instance (0 = none yet).
    cue_seq: u32,
    countdown: Countdown,
    timer_label: Option<String>,
    /// Cell / object tag pulses and building-exists checks (events 1/6/7/…).
    world: world::WorldEvents,
    /// Queued world mutations from trigger actions (drained by the battle loop).
    effects: Vec<WorldEffect>,
    scripted_construction: bool,
    scripted_teleport: bool,
    scripted_building_flash: bool,
    /// AI base plans and ledgers in map house order.
    pub(crate) plans: Vec<BasePlan>,
    /// Ordered campaign houses, including those without base nodes or a factory.
    pub(crate) houses: crate::battle::houses::Houses,
    /// Answers of computer houses to hits on their buildings.
    base_defense: base_defense::BaseDefense,
    /// In-flight TaskForce fills (same-house factory); deducted from production needs.
    pub(crate) recruit_jobs: Vec<UnitProdJob>,
    /// Constructed facilities awaiting FreeUnit delivery at the end of buildup.
    pub(crate) pending_free: Vec<u32>,
    /// Scratch `(house_slot, type_idx, count)` while folding [`Self::recruit_jobs`] into recruit.run.
    recruit_under_scratch: Vec<(u32, u32, u16)>,
    /// Producer ids already holding an in-flight recruit job (capacity reused).
    pub(crate) recruit_busy_scratch: Vec<u32>,
    /// Reused buffer for script TeamType outcome drains (no per-tick Vec alloc).
    team_outcome_scratch: Vec<(String, bool)>,
    /// Starting kind-2 buildings for RestoreStartingBuildings (130): house slot, type, cell.
    initial_bases: Vec<(usize, String, i32, i32)>,
    /// True after the one-shot backup (or when the map never uses action 130).
    bases_captured: bool,
    /// Per-house power / factory observation for events 17 / 30 / 58.
    grid: grid::Grid,
    /// Persistent unit/building loss & sale conditions (events 15 / 16 / 55 / 56).
    losses: losses::Losses,
    /// Deterministic relative delay windows for event 51.
    delays: delays::Delays,
    /// Manual campaign input lock from actions 46 / 47 (independent of chrono).
    input_locked: bool,
    /// Action 127 chrono screen: `(start_tick, duration_ticks)`.
    chrono_screen: Option<(u32, u32)>,
    /// Action 139 radar blackout exclusive end tick (local player only).
    radar_offline_until: Option<u32>,
    /// Fog-safe unit flashes from actions 104 / 131.
    flashes: flashes::Flashes,
    /// Selected campaign difficulty bit (`DIFF_*`); compared to each trigger's allow bits.
    difficulty_mask: u8,
    /// Condition observation buffers (spy / crate / bridge / ambient / discovery).
    conds: conditions::State,
    /// Campaign-control flags from scripted actions (alliances, AI, growth, cells).
    acts: actions::State,
    /// Weighted structure centre, independent of camera position and shroud.
    pub(crate) hunt_center: Option<(i32, i32)>,
    /// Rules-derived Power by normalized type id (House AI surplus).
    type_power: HashMap<String, i32>,
    /// Rules-derived facility marks by normalized type id (script enters 60–63).
    type_facility: HashMap<String, FacilityBits>,
}

/// Sparse AbilityProfile / CanBeOccupied bits for auto facility marks.
#[derive(Clone, Copy, Default)]
struct FacilityBits {
    grinding: bool,
    bunker: bool,
    infantry_absorb: bool,
    unit_absorb: bool,
    battle_bunker: bool,
}

#[derive(Clone, Copy, Default)]
struct TechTypeObs {
    count: u32,
    known: bool,
}

#[derive(Clone, Copy, Default)]
struct HousePop {
    edge: Edge,
    has_units: bool,
    has_buildings: bool,
}

#[derive(Clone)]
struct TeamDef {
    house: String,
    task_force: String,
    waypoint: Option<u32>,
    transport_waypoint: Option<u32>,
    drop_pod: bool,
    use_transport_origin: bool,
    veteran_percent: Option<i32>,
    generation: u64,
}

#[derive(Clone)]
struct TaskEntry {
    count: u16,
    type_id: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum RepeatMode {
    OnceAny,
    OnceAll,
    /// Tag repeat type 2: re-arm after firing (relative timer / world pulses).
    Repeat,
}

#[derive(Clone)]
pub(super) struct TriggerEvent {
    pub(super) kind: u32,
    pub(super) param: i64,
    /// Extra unit/type id when `paramKind == 2` (events 60 / 61).
    pub(super) type_name: Option<String>,
}

#[derive(Clone)]
struct TriggerAction {
    kind: u32,
    /// Seven FA2/YR action parameters (P1..P7).
    params: [String; 7],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TriggerPhase {
    Direct,
    TagClock,
    TagAndHouse,
    HouseState,
    ObservedState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Complete,
    Running,
    AwaitingHouse,
}

#[derive(Clone)]
struct TriggerInst {
    disabled: bool,
    finished: bool,
    /// Permanent remove (actions 12 / 70); EnableTrigger / ForceTrigger cannot revive.
    destroyed: bool,
    repeat: RepeatMode,
    events: Vec<TriggerEvent>,
    actions: Vec<TriggerAction>,
    /// True when any condition is a discrete entry/capture/destroy pulse (not a state poll).
    event_driven: bool,
    phase: TriggerPhase,
    /// Raw `[Triggers]` house field (fields[0]) before population resolution.
    owner_name: String,
    /// Population slot for `[Triggers]` house (field 0); used by events 32 / 57 / 19..=22 / 34.
    owner_house: Option<usize>,
    /// Tick at which the relative timer (event 13 or 51) last started.
    timer_origin: u32,
    random_ticks: u64,
    /// The map clock and the subsequent house notification are distinct visits.
    last_executed_tick: Option<u32>,
    delivery: Delivery,
    execution_count: u32,
    /// INI difficulty allow bits: `DIFF_EASY` / `DIFF_NORMAL` / `DIFF_HARD` (fields 4/5/6).
    difficulty_bits: u8,
}

impl TriggerInst {
    fn already_delivered(&self, tick: u32, on_clock: bool) -> bool {
        self.last_executed_tick == Some(tick)
            && (on_clock || self.delivery != Delivery::AwaitingHouse)
    }
}

/// Discrete transaction events: resolve before state predicates such as BuildingNotExists.
fn is_discrete_event(kind: u32) -> bool {
    matches!(
        kind,
        1 | 2 | 6 | 7 | 25 | 26 | 29 | 31 | 34 | 38..=44 | 48 | 49 | 50 | 53 | 54 | 59
    )
}

const TICKS_PER_SECOND: u32 = 15;
const MAX_STATUS_TEXTS: usize = 6;
/// Trigger / mission difficulty allow bits (INI fields 4 / 5 / 6).
const DIFF_EASY: u8 = 1 << 0;
const DIFF_NORMAL: u8 = 1 << 1;
const DIFF_HARD: u8 = 1 << 2;
impl Mission {
    /// Build with default campaign difficulty `normal`.
    pub fn new(sections: &Sections) -> Self {
        Self::from_sections(sections, None, "normal")
    }

    fn from_sections(sections: &Sections, rules: Option<&Sections>, difficulty: &str) -> Self {
        let difficulty_mask = parse_difficulty_mask(difficulty);
        let index = SectionIndex::new(sections);
        let read_radius = |fields: &[(String, String)]| {
            entry(fields, "RevealTriggerRadius").and_then(crate::rules::General::trigger_radius)
        };
        let trigger_radius = index
            .get("General")
            .and_then(read_radius)
            .or_else(|| {
                let (_, fields) = rules?
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("General"))?;
                read_radius(fields)
            })
            .unwrap_or(crate::rules::General::DEFAULT_TRIGGER_RADIUS);
        let player_house = index
            .get("Basic")
            .and_then(|e| entry(e, "Player"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let (opening, credit_delta) =
            difficulty::Opening::read(&index, rules, difficulty_mask, player_house.as_deref());
        let mut house_meta: HashMap<String, HouseMeta> = HashMap::new();
        if let Some(list) = index.get("Houses") {
            for (_, name) in list {
                let name = name.trim();
                if name.is_empty() || is_none(name) {
                    continue;
                }
                let meta = read_house(&index, name);
                house_meta.insert(normalize(name), meta);
            }
        }
        // Named house sections may exist without a [Houses] index entry.
        for sec_name in sections.keys() {
            if house_meta.contains_key(&normalize(sec_name)) {
                continue;
            }
            if index
                .get(sec_name)
                .is_some_and(|e| entry(e, "Country").is_some())
            {
                let meta = read_house(&index, sec_name);
                house_meta.insert(normalize(sec_name), meta);
            }
        }

        let mut player_keys = HashSet::new();
        let mut ally_keys = HashSet::new();
        if let Some(ref ph) = player_house {
            let key = normalize(ph);
            player_keys.insert(key.clone());
            if let Some(meta) = house_meta.get(&key) {
                for a in &meta.aliases {
                    player_keys.insert(a.clone());
                }
                for ally in &meta.allies {
                    ally_keys.insert(ally.clone());
                    if let Some(am) = house_meta.get(ally) {
                        for a in &am.aliases {
                            ally_keys.insert(a.clone());
                        }
                    }
                }
            } else {
                // Bare Basic.Player with only a Country-style name.
                player_keys.insert(key);
            }
        }
        // Player keys are not allies of themselves.
        for p in &player_keys {
            ally_keys.remove(p);
        }

        let house_by_id = build_house_id_index(&index, &house_meta);

        // One population slot per house; every alias shares the slot so register_owner
        // ("Greeks") matches house_by_id ("Greece") without per-frame string work.
        let mut house_pop_index = HashMap::new();
        let mut house_pops = Vec::new();
        let mut controlled_house_slots = Vec::new();
        let mut house_keys: Vec<&String> = house_meta.keys().collect();
        house_keys.sort();
        // Reserve every explicit house before binding country aliases. Two
        // houses using the same country still own different objects.
        for key in &house_keys {
            ensure_house_pop_slot(&mut house_pop_index, &mut house_pops, key);
        }
        for key in house_keys {
            let idx = house_pop_index[key];
            if let Some(meta) = house_meta.get(key) {
                house_pops[idx].edge = index
                    .get(key)
                    .and_then(|entries| entry(entries, "Edge"))
                    .and_then(Edge::parse)
                    .unwrap_or_default();
                if meta.player_control {
                    controlled_house_slots.push(idx as u32);
                }
                for alias in &meta.aliases {
                    house_pop_index.entry(alias.clone()).or_insert(idx);
                }
            }
        }
        let basic_player_idx = player_house.as_ref().map(|ph| {
            let key = normalize(ph);
            if let Some(&idx) = house_pop_index.get(&key) {
                idx
            } else {
                ensure_house_pop_slot(&mut house_pop_index, &mut house_pops, ph)
            }
        });

        let waypoints = waypoint_cells(index.get("Waypoints"));

        let mut task_forces = HashMap::new();
        if let Some(list) = index.get("TaskForces") {
            for (_, id) in list {
                let id = id.trim();
                if id.is_empty() || is_none(id) {
                    continue;
                }
                if let Some(entries) = read_task_force(&index, id) {
                    task_forces.insert(normalize(id), entries);
                }
            }
        }

        let mut teams = HashMap::new();
        if let Some(list) = index.get("TeamTypes") {
            for (_, id) in list {
                let id = id.trim();
                if id.is_empty() || is_none(id) {
                    continue;
                }
                if let Some(team) = read_team(&index, id) {
                    teams.insert(normalize(id), team);
                }
            }
        }

        let mut locals = HashMap::new();
        if let Some(entries) = index.get("VariableNames") {
            for (k, v) in entries {
                let Ok(idx) = k.trim().parse::<u32>() else {
                    continue;
                };
                let mut parts = v.splitn(2, ',');
                let _name = parts.next();
                let raw = parts.next().unwrap_or("0").trim();
                let value = matches!(raw, "1" | "true" | "yes" | "on");
                locals.insert(idx, value);
            }
        }

        let tags_by_id = read_tags(&index);
        let mut events_by = read_events(&index);
        let mut actions_by = read_actions(&index);

        let mut triggers = Vec::new();
        let mut by_id = HashMap::new();
        if let Some(entries) = index.get("Triggers") {
            for (id, value) in entries {
                let id = id.trim();
                if id.is_empty() || by_id.contains_key(&normalize(id)) {
                    continue;
                }
                let fields: Vec<&str> = value.split(',').map(str::trim).collect();
                // HOUSE,ATTACHED_TRIGGER_ID,NAME,DISABLED,EASY,NORMAL,HARD,_
                if fields.len() < 8 {
                    continue;
                }
                let disabled = parse_bool_flag(fields[3]);
                // Difficulty gates execution, not registration. Even a parent
                // with all three flags off can connect a tag to an active child.
                let mut difficulty_bits = 0u8;
                if parse_bool_flag(fields[4]) {
                    difficulty_bits |= DIFF_EASY;
                }
                if parse_bool_flag(fields[5]) {
                    difficulty_bits |= DIFF_NORMAL;
                }
                if parse_bool_flag(fields[6]) {
                    difficulty_bits |= DIFF_HARD;
                }
                // Tags=repeat,name,TRIGGER_ID — match the third field, not the trigger name.
                let repeat = tags_by_id
                    .get(&normalize(id))
                    .copied()
                    .unwrap_or(RepeatMode::OnceAny);
                let owner_raw = fields[0];
                let owner_house = if owner_raw.is_empty() || is_none(owner_raw) {
                    None
                } else {
                    house_pop_index.get(&normalize(owner_raw)).copied()
                };
                let key = normalize(id);
                let events = events_by.remove(&key).unwrap_or_default();
                let actions = actions_by.remove(&key).unwrap_or_default();
                let event_driven = events.iter().any(|ev| is_discrete_event(ev.kind));
                by_id.insert(key, triggers.len());
                triggers.push(TriggerInst {
                    disabled,
                    finished: false,
                    destroyed: false,
                    repeat,
                    events,
                    actions,
                    event_driven,
                    phase: TriggerPhase::Direct,
                    owner_name: owner_raw.to_string(),
                    owner_house,
                    timer_origin: 0,
                    random_ticks: 0,
                    last_executed_tick: None,
                    delivery: Delivery::Complete,
                    execution_count: 0,
                    difficulty_bits,
                });
            }
        }

        let mut world = world::WorldEvents::new(sections, &by_id);
        // [Triggers] defines types. Only a tag or a link from a tagged
        // definition creates an instance that can receive events or actions.
        by_id.retain(|_, idx| world.bind(*idx).is_some());
        for (idx, trigger) in triggers.iter_mut().enumerate() {
            if world.bind(idx).is_none() {
                trigger.destroyed = true;
            }
        }

        // Stable order once: discrete pulses before state polls; preserve INI order in each group.
        let mut run_order = Vec::with_capacity(triggers.len());
        for (i, t) in triggers.iter().enumerate() {
            if !t.destroyed && t.event_driven {
                run_order.push(i);
            }
        }
        for (i, t) in triggers.iter().enumerate() {
            if !t.destroyed && !t.event_driven {
                run_order.push(i);
            }
        }

        for trigger in &mut triggers {
            if trigger.event_driven || trigger.destroyed {
                continue;
            }
            if !trigger.events.is_empty() && trigger.events.iter().all(|e| e.kind == 8) {
                trigger.phase = TriggerPhase::TagAndHouse;
            } else if trigger
                .events
                .iter()
                .any(|e| matches!(e.kind, 13 | 14 | 27 | 28 | 36 | 37 | 45..=47 | 51))
            {
                trigger.phase = TriggerPhase::TagClock;
            } else if trigger
                .events
                .iter()
                .any(|e| matches!(e.kind, 19..=22 | 30 | 58))
            {
                trigger.phase = TriggerPhase::HouseState;
            } else {
                trigger.phase = TriggerPhase::ObservedState;
            }
        }
        // A timer or variable subscribes its entire tag to the map clock.
        // Unlinked house conditions are otherwise sampled at house visits.
        for &tail in &world.live_tags {
            let mut listener = Some(tail);
            let mut clocked = false;
            while let Some(idx) = listener {
                clocked |= triggers[idx].phase == TriggerPhase::TagClock;
                listener = world.bind(idx).and_then(|b| b.next);
            }
            if clocked {
                let mut listener = Some(tail);
                while let Some(idx) = listener {
                    if triggers[idx].phase == TriggerPhase::HouseState {
                        triggers[idx].phase = TriggerPhase::TagAndHouse;
                    }
                    listener = world.bind(idx).and_then(|b| b.next);
                }
            }
        }
        world.index_team_tags(&triggers);

        let mut recruits = recruit::Recruiter::with_rules(sections, rules);
        recruits.set_ai_difficulty(recruit::AiDifficulty::from_mask_label(difficulty));
        let mut acts = actions::State::default();
        if let Some(raw) = index
            .get("Basic")
            .and_then(|e| entry(e, "TiberiumGrowthEnabled"))
        {
            acts.tiberium_growth = crate::rules::parse_bool(raw, true);
        }
        // Map Allies= edges seed both diplomacy lookups and House AI anger resolution.
        let mut initial_house_links = Vec::new();
        for (key, meta) in &house_meta {
            for ally in &meta.allies {
                acts.seed_ally(key, ally);
                recruits.make_ally(key, ally);
                if let Some(&other) = house_pop_index.get(ally) {
                    initial_house_links.push((house_pop_index[key] as u32, other as u32));
                }
            }
        }
        let mut scripted = scripts::Teams::new(sections);
        // Recruits receive a post in their own base even if the team script
        // has no explicit gathering action. Superweapons need the enemy.
        if recruits.ai().uses_regions() || rules.is_some() {
            scripted.enable_house_sites();
        }
        if let Some(book) = scripted.rallies.as_mut() {
            book.bind_order(index.get("Houses").unwrap_or_default(), &house_pop_index);
            book.begin(house_pops.len());
        }

        // Only types named by TechTypeExists / DoesNotExist (60 / 61) are counted.
        let mut tech_types = HashMap::new();
        for trigger in &triggers {
            for ev in &trigger.events {
                if !matches!(ev.kind, 60 | 61) {
                    continue;
                }
                let Some(ref name) = ev.type_name else {
                    continue;
                };
                let key = normalize(name);
                if key.is_empty() {
                    continue;
                }
                tech_types.entry(key).or_insert(TechTypeObs::default());
            }
        }

        // Maps without RestoreStartingBuildings (130) skip the one-shot base backup.
        let needs_base_backup = triggers
            .iter()
            .any(|t| t.actions.iter().any(|a| a.kind == 130));

        Self {
            delays: delays::Delays::new(&triggers, &world, index.get("Tags").unwrap_or_default()),
            triggers,
            by_id,
            run_order,
            trigger_radius: i32::from(trigger_radius),
            teams,
            task_forces,
            waypoints,
            locals,
            globals: HashMap::new(),
            recruits,
            scripted,
            player_keys,
            ally_keys,
            house_by_id,
            house_pop_index,
            initial_house_links,
            controlled_house_slots,
            house_pops,
            owner_by_unit: HashMap::new(),
            basic_player_idx,
            player_credits: opening.credits.unwrap_or(0),
            opening,
            tech_types,
            last_tick: None,
            sight: Vec::new(),
            ending: None,
            texts: Vec::new(),
            text_revision: 0,
            draw_revision: 0,
            cues: Vec::new(),
            cue_seq: 0,
            countdown: Countdown::default(),
            timer_label: None,
            world,
            effects: Vec::new(),
            scripted_construction: rera21_profiles::classic::YURI.module.scripted_construction,
            scripted_teleport: rera21_profiles::classic::YURI.module.scripted_teleport,
            scripted_building_flash: rera21_profiles::classic::YURI
                .module
                .scripted_building_flash,
            plans: construction::read_plans(&index, credit_delta),
            houses: Default::default(),
            base_defense: base_defense::BaseDefense::default(),
            recruit_jobs: Vec::new(),
            pending_free: Vec::new(),
            recruit_under_scratch: Vec::new(),
            recruit_busy_scratch: Vec::new(),
            team_outcome_scratch: Vec::new(),
            initial_bases: Vec::new(),
            bases_captured: !needs_base_backup,
            grid: grid::Grid::default(),
            losses: losses::Losses::default(),
            input_locked: false,
            chrono_screen: None,
            radar_offline_until: None,
            flashes: flashes::Flashes::new(),
            difficulty_mask,
            conds: conditions::State::default(),
            acts,
            hunt_center: None,
            type_power: HashMap::new(),
            type_facility: HashMap::new(),
        }
    }

    /// Like `new`, with campaign `difficulty` (`easy`|`normal`|`hard`), then optionally
    /// replace `house_by_id` from rules+map Countries and rebind world house slots.
    /// Rebuilds the recruiter with rules `[AITriggerTypes]` / `[General]` and
    /// re-applies seeded alliances + campaign-control flags.
    pub(crate) fn with_rules(
        sections: &Sections,
        rule_sections: Option<&Sections>,
        difficulty: &str,
    ) -> Self {
        let mut mission = Self::from_sections(sections, rule_sections, difficulty);
        if let Some(index) = countries::resolve(sections, rule_sections) {
            mission.house_by_id = index;
        }
        mission
            .world
            .bind_house_slots(&mission.house_by_id, &mission.house_pop_index);
        if let Some(rules) = rule_sections {
            mission.load_rule_type_caches(rules);
        }
        mission.resync_recruits_control();
        mission
    }

    /// Cache Power / facility AbilityProfile bits from rules INI for AI + auto-mark.
    fn load_rule_type_caches(&mut self, rules: &Sections) {
        self.type_power.clear();
        self.type_facility.clear();
        for (section, entries) in rules {
            let key = normalize(section);
            if key.is_empty() {
                continue;
            }
            let mut power = 0i32;
            let mut bits = FacilityBits::default();
            let mut tech_level = 0i32;
            let mut saw = false;
            for (k, v) in entries {
                if k.eq_ignore_ascii_case("Power") {
                    if let Ok(p) = v.trim().parse::<i32>() {
                        power = p;
                        saw = true;
                    }
                } else if k.eq_ignore_ascii_case("Grinding") {
                    bits.grinding = parse_bool_flag(v);
                    saw = true;
                } else if k.eq_ignore_ascii_case("Bunker") {
                    bits.bunker = parse_bool_flag(v);
                    saw = true;
                } else if k.eq_ignore_ascii_case("InfantryAbsorb") {
                    bits.infantry_absorb = parse_bool_flag(v);
                    saw = true;
                } else if k.eq_ignore_ascii_case("UnitAbsorb") {
                    bits.unit_absorb = parse_bool_flag(v);
                    saw = true;
                } else if k.eq_ignore_ascii_case("CanBeOccupied") {
                    bits.battle_bunker = parse_bool_flag(v);
                    saw = true;
                } else if k.eq_ignore_ascii_case("TechLevel")
                    && let Ok(t) = v.trim().parse::<i32>()
                {
                    tech_level = t;
                }
            }
            // Battle bunker: CanBeOccupied with TechLevel > -1 (baseline EnterBattleBunker).
            if bits.battle_bunker && tech_level <= -1 {
                bits.battle_bunker = false;
            }
            if power != 0 {
                self.type_power.insert(key.clone(), power);
            }
            if saw
                && (bits.grinding
                    || bits.bunker
                    || bits.infantry_absorb
                    || bits.unit_absorb
                    || bits.battle_bunker)
            {
                self.type_facility.insert(key, bits);
            }
        }
    }

    /// Map IQ belongs to the individual house, even when several use one country.
    /// Bind both production switches before triggers or team requests can run.
    pub(crate) fn bind_house_iq(&mut self, rules: &crate::rules::Rules) {
        self.houses.bind_ore_types(rules);
        let ai = &rules.general.skirmish_ai;
        for plan in &mut self.plans {
            if ai.iq_max.is_some_and(|max| plan.iq > max) {
                // Out-of-range map values fall back to the lowest computer IQ.
                plan.iq = 1;
            }
            if plan.side != SIDE_PLAYER
                && ai
                    .iq_production
                    .is_some_and(|threshold| plan.iq >= threshold)
                && self.houses.automated(&plan.owner)
            {
                plan.enabled = true;
                self.acts.production.insert(plan.owner.clone());
                self.recruits.set_production(&plan.owner, true);
            }
        }
    }

    /// Push `acts` / Allies= seeds onto the recruiter after a rebuild.
    fn resync_recruits_control(&mut self) {
        self.recruits
            .resync_from_acts(&self.acts, &self.player_keys, &self.ally_keys);
    }

    /// Reset the campaign script RNG once per mission load / replay.
    ///
    /// Team production draws belong to the battle, not the script interpreter.
    pub(crate) fn set_script_seed(&mut self, seed: u32) {
        self.scripted.set_script_seed(seed);
    }

    pub(crate) fn visit_team_clock(
        &mut self,
        battle: &mut rera21_sim::battle::Battle,
        frame: u32,
        house: &str,
    ) {
        self.recruits
            .ai_mut()
            .visit_team_clock(battle, frame, house);
    }

    /// House-ordered fill rows `(pop_slot, type_idx, count)` after the last recruit pass.
    pub(crate) fn recruit_production_rows(&self) -> &[(u32, u32, u16)] {
        self.recruits.production_rows()
    }

    /// House names from the campaign roster are already normalized.
    pub(crate) fn production_house_slot(&self, name: &str) -> Option<usize> {
        self.house_pop_index.get(name).copied()
    }

    /// Length of [`Self::recruit_production_rows`] — index walk without holding the slice.
    pub(crate) fn recruit_production_row_count(&self) -> usize {
        self.recruits.production_rows().len()
    }

    /// Copy one fill row by index: `(pop_slot, type_idx, count)`.
    /// Short borrow only; callers must not keep a long slice into recruiter storage.
    pub(crate) fn recruit_production_row(&self, index: usize) -> Option<(u32, u32, u16)> {
        self.recruits.production_rows().get(index).copied()
    }

    /// Interned type name for an index from [`Self::recruit_production_rows`].
    pub(crate) fn recruit_type_name(&self, type_idx: u32) -> Option<&str> {
        self.recruits.type_name(type_idx)
    }

    /// The production latch that the rows above already respect.
    pub(crate) fn recruit_production_begun(&self, slot: u32) -> bool {
        self.recruit_house_for_slot(slot)
            .is_some_and(|house| self.recruits.ai().production_active(house))
    }

    /// Index of a type in the same table, for products that no team requests.
    pub(crate) fn recruit_type_index(&mut self, name: &str) -> Option<u32> {
        self.recruits.intern_type(name)
    }

    /// House key for a population slot from the latest recruiter order refresh.
    pub(crate) fn recruit_house_for_slot(&self, slot: u32) -> Option<&str> {
        self.recruits
            .house_order_slots()
            .iter()
            .zip(self.recruits.house_order_keys().iter())
            .find(|(s, _)| **s == slot as usize)
            .map(|(_, name)| name.as_str())
    }

    /// Credit the house entitled to an income or transfer, including
    /// inactive plans. Multiple map houses can share one tactical side.
    pub(crate) fn credit_house(&mut self, slot: u32, amount: u32) {
        if let Some(balance) = self.house_balance_mut(slot) {
            *balance = balance.saturating_add(amount);
        }
    }

    /// The construction ledger exists even for a house without base nodes.
    pub(crate) fn house_balance_mut(&mut self, slot: u32) -> Option<&mut u32> {
        if self.basic_player_idx == Some(slot as usize) {
            return None;
        }
        self.plans
            .iter_mut()
            .find(|plan| self.house_pop_index.get(&plan.owner) == Some(&(slot as usize)))
            .map(|plan| &mut plan.credits)
    }

    /// Fold player / base-plan credits into House AI observations before picks.
    /// Power / super-ready are refreshed by [`Self::refresh_house_ai_combat`].
    /// Index walk over house_order — no per-tick name Vec clone.
    fn refresh_house_ai_credits(&mut self) {
        let n = self.recruits.house_order_keys().len();
        for i in 0..n {
            let name = self.recruits.house_order_keys()[i].clone();
            let mut obs = self.recruits.ai().obs_snapshot(&name);
            if self.player_keys.contains(&name) {
                obs.credits = self.player_credits as i32;
            } else if let Some(plan) = self
                .plans
                .iter()
                .find(|p| p.owner.eq_ignore_ascii_case(&name))
            {
                obs.credits = plan.credits as i32;
            }
            self.recruits.observe_ai_house(&name, obs);
        }
    }

    /// Deliveries occur after world observation but before the team census.
    /// Transfer the unit out of work in progress without a one-step vacancy.
    pub(crate) fn register_delivery(&mut self, id: u32, house_slot: u32, type_idx: u32) {
        self.register_house_slot(id, house_slot);
        self.recruits.delivered(id, type_idx);
    }

    /// Aggregate in-flight recruit factory jobs by house and product.
    fn fold_recruit_under_construction(&mut self) {
        self.recruit_under_scratch.clear();
        for job in &self.recruit_jobs {
            match self
                .recruit_under_scratch
                .iter_mut()
                .find(|(s, t, _)| *s == job.house_slot && *t == job.type_idx)
            {
                Some((_, _, n)) => *n = n.saturating_add(1),
                None => self
                    .recruit_under_scratch
                    .push((job.house_slot, job.type_idx, 1)),
            }
        }
    }

    /// Refresh House AI power surplus and iron/chrono nearly from live battle + Support.
    /// Never invents ready supers; missing Support leaves nearly/ready false.
    /// One pass over buildings for power; house_order drives obs writes (stable slots).
    fn refresh_house_ai_combat(
        &mut self,
        battle: &rera21_sim::battle::Battle,
        support: Option<&crate::battle::support::Support>,
    ) {
        // slot → power surplus (one building walk)
        let mut power: HashMap<usize, i32> = HashMap::new();
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            let Some(&slot) = self.owner_by_unit.get(&unit.id) else {
                continue;
            };
            let Some(tid) = self.recruits.type_name_of(unit.id) else {
                continue;
            };
            let add = self.type_power.get(tid).copied().unwrap_or(0);
            if add <= 0
                || !self
                    .houses
                    .supply
                    .blacked_out(battle, unit.side, slot as u32)
            {
                let e = power.entry(slot).or_insert(0);
                *e = e.saturating_add(add);
            }
        }
        let houses: Vec<(String, usize)> = self
            .recruits
            .house_order_keys()
            .iter()
            .cloned()
            .zip(self.recruits.house_order_slots().iter().copied())
            .collect();
        for (name, slot) in houses {
            let mut obs = self.recruits.ai().obs_snapshot(&name);
            obs.power_surplus = power.get(&slot).copied().unwrap_or(0);
            if let Some(book) = &self.scripted.rallies {
                book.observe_base(slot, self.house_pops[slot].has_buildings, &mut obs);
            }
            if let Some(support) = support {
                let owner = (self.side_of(&name), Some(slot as u32));
                let iron = support.team_super_gate(owner, true);
                let chrono = support.team_super_gate(owner, false);
                obs.iron_nearly = iron.nearly || iron.ready;
                obs.chrono_nearly = chrono.nearly || chrono.ready;
            } else {
                // No live Support → never pretend supers are nearly ready.
                obs.iron_nearly = false;
                obs.chrono_nearly = false;
            }
            self.recruits.observe_ai_house(&name, obs);
        }
    }

    /// Mark the buildings that scripts may enter, by the ids of their types.
    fn auto_mark_script_assets(&mut self, battle: &rera21_sim::battle::Battle) {
        let mut facility: Vec<(u32, FacilityBits)> = Vec::new();
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            let Some(tid) = self.recruits.type_name_of(unit.id) else {
                continue;
            };
            if unit.kind == KIND_BASE
                && let Some(bits) = self.type_facility.get(tid).copied()
            {
                facility.push((unit.id, bits));
            }
        }
        for (id, bits) in facility {
            self.scripted.mark_facility(
                id,
                scripts::orders_facility_mark(
                    bits.grinding,
                    bits.bunker,
                    bits.infantry_absorb,
                    bits.unit_absorb,
                    bits.battle_bunker,
                ),
            );
        }
    }

    #[inline]
    fn difficulty_allows(&self, idx: usize) -> bool {
        self.triggers
            .get(idx)
            .is_some_and(|t| (t.difficulty_bits & self.difficulty_mask) != 0)
    }

    /// Bind object tags / rules indexes for world pulse events before tick 0.
    pub(crate) fn configure_world(
        &mut self,
        rule_sections: Option<&Sections>,
        object_tags: &BTreeMap<String, String>,
    ) {
        self.world.configure(rule_sections, object_tags);
        self.losses.configure(rule_sections);
        self.watch_discovery();
    }

    /// Refresh cell/object pulses from the live battle before `advance`.
    ///
    /// `resolve` returns `(type_id, is_airborne)` for a unit id when known.
    /// Also diffs field bridges for event 31 (`observe_bridges`).
    pub(crate) fn observe_world<'a>(
        &mut self,
        battle: &rera21_sim::battle::Battle,
        resolve: impl Fn(u32) -> Option<(&'a str, bool)>,
    ) {
        if !self.bases_captured {
            self.capture_initial_bases(battle, &resolve);
        }
        self.recycle_team_tags();
        self.bind_team_tags(battle);
        self.note_team_losses(battle);
        self.recruits.observe(battle, &resolve);
        self.world.observe(battle, resolve, &self.owner_by_unit);
        // Host path: bridge collapse pulses before conditions / immediate enters.
        self.observe_bridges(battle);
        // Live field ambient for events 45 / 46 (after tick_field stepped channels).
        self.sync_ambient_from_field(battle);
    }

    /// One-shot backup of living, registered kind-2 buildings (id order).
    ///
    /// Uses `owner_by_unit` slots and `resolve` type ids only — never side.
    fn capture_initial_bases<'a>(
        &mut self,
        battle: &rera21_sim::battle::Battle,
        resolve: &impl Fn(u32) -> Option<(&'a str, bool)>,
    ) {
        let mut rows: Vec<(u32, usize, String, i32, i32)> = Vec::new();
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            let Some(&slot) = self.owner_by_unit.get(&unit.id) else {
                continue;
            };
            let Some((type_id, _)) = resolve(unit.id) else {
                continue;
            };
            rows.push((unit.id, slot, type_id.to_string(), unit.x, unit.y));
        }
        rows.sort_unstable_by_key(|row| row.0);
        self.initial_bases = rows
            .into_iter()
            .map(|(_, slot, type_id, x, y)| (slot, type_id, x, y))
            .collect();
        self.bases_captured = true;
    }

    /// Starting buildings for `owner` as reverse-order `(type_id, x, y)` copies.
    pub(crate) fn starting_bases(&self, owner: &str) -> Vec<(String, i32, i32)> {
        let owner = owner.trim();
        if owner.is_empty() || is_none(owner) {
            return Vec::new();
        }
        let Some(&slot) = self.house_pop_index.get(&normalize(owner)) else {
            return Vec::new();
        };
        let mut out: Vec<(String, i32, i32)> = self
            .initial_bases
            .iter()
            .filter(|(s, ..)| *s == slot)
            .map(|(_, type_id, x, y)| (type_id.clone(), *x, *y))
            .collect();
        out.reverse();
        out
    }

    pub(crate) fn observe_selection(&mut self, selected: &[u32]) {
        self.world.observe_selection(selected);
    }

    /// A scripted reveal can raise object discovery inside the current
    /// logic step. Do not run the mission clock or unrelated triggers again.
    pub(crate) fn deliver_discovery(
        &mut self,
        tick: u32,
        apply: &mut impl FnMut(&mut Self, &mut Vec<Arrival>),
    ) -> bool {
        let mut arrivals = Vec::new();
        let mut fired = false;
        for slot in 0..self.run_order.len() {
            let idx = self.run_order[slot];
            let trigger = &self.triggers[idx];
            if trigger.last_executed_tick != Some(tick)
                && trigger.events.iter().any(|event| event.kind == 4)
                && self.conditions_met(idx, tick)
                && self.world.consume(idx, &self.triggers[idx].events)
            {
                self.fire_trigger(idx, tick, &mut arrivals, apply);
                fired = true;
            }
        }
        self.world.clear_discovery();
        fired
    }

    /// Attach a spawned unit to a scripted reinforce group (`0` is a no-op).
    pub fn bind_arrival(&mut self, group: u32, id: u32) {
        self.scripted.attach(group, id);
    }

    pub(crate) fn capture_decision(&self, id: u32) -> u8 {
        self.scripted.capture_decision(id)
    }

    /// Drop units from scripted team control (player order takeover).
    pub fn detach_orders(&mut self, ids: &[u32]) {
        self.recruits.detach(ids);
        self.scripted.detach(ids);
    }

    /// Advance scripted team orders against the campaign battle.
    pub fn tick_teams(&mut self, battle: &mut rera21_sim::battle::Battle) {
        self.tick_teams_with_deploy(battle, None);
    }

    /// Same as [`Self::tick_teams`], with optional vehicle Deploy morph context.
    pub(crate) fn tick_teams_with_deploy(
        &mut self,
        battle: &mut rera21_sim::battle::Battle,
        deploy: Option<crate::battle::ScriptDeploy<'_>>,
    ) {
        self.tick_teams_with_support(battle, deploy, None);
    }

    /// Team scripts with optional live Support (real IronCurtain / ChronoSphere).
    /// Battle loop should pass session Support when available; without it iron uses
    /// invulnerability clocks and chrono refuses the teleport substitute.
    pub(crate) fn tick_teams_with_support(
        &mut self,
        battle: &mut rera21_sim::battle::Battle,
        deploy: Option<crate::battle::ScriptDeploy<'_>>,
        mut support: Option<&mut crate::battle::support::Support>,
    ) {
        // Facility marks from rules caches + live type ids (no fog gate).
        self.auto_mark_script_assets(battle);
        // One house_order refresh for credits / combat / AI (no reentry inside run).
        self.recruits.refresh_house_order(&self.house_pop_index);
        // Power surplus + live super nearly/ready before House AI picks.
        self.refresh_house_ai_combat(battle, support.as_deref());
        self.refresh_house_ai_credits();
        self.fold_recruit_under_construction();
        self.scripted.rebuild_active_counts(battle);
        self.recruits.run_after_house_order(
            battle,
            &mut self.scripted,
            &self.owner_by_unit,
            &self.house_pop_index,
            &self.recruit_under_scratch,
        );
        self.bind_team_tags(battle);
        let tick = battle.tick_count();
        let Mission {
            scripted,
            locals,
            world,
            owner_by_unit,
            flashes,
            cues,
            cue_seq,
            house_by_id,
            house_pop_index,
            player_keys,
            ally_keys,
            effects,
            recruits,
            plans,
            team_outcome_scratch,
            ..
        } = self;
        if let Some(support) = support.as_deref_mut() {
            // One-pass superweapon gate sync (no per-side owner rescans).
            scripted.sync_support_gates_from_owners(support, battle, owner_by_unit);
        }
        scripted.tick_with_targets(
            battle,
            locals,
            &world.building_ordinals,
            &mut scripts::ScriptFx {
                owner_by_unit,
                flashes,
                cues,
                cue_seq,
                tick,
                house_by_id,
                house_pop_index,
                player_keys,
                ally_keys,
                deploy,
                support,
            },
        );
        // BeginProduction (29) → House AI production latch via numeric pop slot.
        // Rust 2024: no explicit ref patterns inside implicitly-borrowing matches.
        for slot in scripted.take_production_houses() {
            let slot_usz = slot as usize;
            let name = recruits
                .house_order_slots()
                .iter()
                .zip(recruits.house_order_keys().iter())
                .find(|(s, _)| **s == slot_usz)
                .map(|(_, n)| (*n).clone())
                .or_else(|| {
                    house_pop_index
                        .iter()
                        .find(|(_, idx)| **idx == slot_usz)
                        .map(|(n, _)| n.clone())
                });
            if let Some(name) = name {
                recruits.set_production(&name, true);
                // Enable ledger plan (NodeCount-less AI still pays recruit exits).
                enable_plan_for_production(plans, &name, house_pop_index, player_keys, ally_keys);
            }
        }
        // FireSale (30) → WorldEffect queue for battle/effects apply.
        for owner in scripted.take_fire_sales() {
            effects.push(WorldEffect::FireSale { owner });
        }
        // Instance release / cleanup → AITrigger weight feedback (Success latch).
        // Pending DestroyTeam failures are recorded inside Recruiter::apply_cancels.
        team_outcome_scratch.clear();
        scripted.drain_team_outcomes(team_outcome_scratch);
        for (team, ok) in team_outcome_scratch.iter() {
            recruits.record_team_outcome(team, *ok);
        }
        team_outcome_scratch.clear();
        let mut changes = mem::take(&mut scripted.local_changes);
        for id in changes.drain(..) {
            self.variable_changed(delays::Variable::Local(id), tick);
        }
        self.scripted.local_changes = changes;
        self.roll_delays(battle);
    }

    /// Bind a battle unit id to a map House name for DestroyedAll* conditions.
    pub fn register_owner(&mut self, id: u32, name: &str) {
        let name = name.trim();
        if name.is_empty() || is_none(name) {
            return;
        }
        let idx = ensure_house_pop_slot(&mut self.house_pop_index, &mut self.house_pops, name);
        self.owner_by_unit.insert(id, idx);
    }

    pub(crate) fn seed_battle_houses(&mut self, battle: &mut rera21_sim::battle::Battle) {
        battle.configure_mission_houses(
            self.basic_player_idx.map(|i| i as u32),
            mem::take(&mut self.initial_house_links),
        );
        battle.set_mission_controlled_houses(self.controlled_house_slots.iter().copied());
        for (&id, &slot) in &self.owner_by_unit {
            battle.assign_mission_house(id, slot as u32);
        }
    }

    pub(crate) fn bind_battle_owner(
        &mut self,
        battle: &mut rera21_sim::battle::Battle,
        id: u32,
        name: &str,
    ) {
        self.register_owner(id, name);
        if let Some(&slot) = self.owner_by_unit.get(&id) {
            battle.assign_mission_house(id, slot as u32);
        }
    }

    pub(crate) fn house_slot(&self, name: &str) -> Option<u32> {
        self.house_pop_index
            .get(&normalize(name))
            .map(|&slot| slot as u32)
    }

    pub(crate) fn forget_owner(&mut self, id: u32) {
        self.owner_by_unit.remove(&id);
    }

    /// Record an existing simulation assignment without resolving names or
    /// changing the actor's orders during observation.
    pub(crate) fn register_house_slot(&mut self, id: u32, slot: u32) {
        if (slot as usize) < self.house_pops.len() {
            self.owner_by_unit.insert(id, slot as usize);
        }
    }

    /// Whether a permanent house change should raise `OwnerChanged`.
    ///
    /// True only when `id` already has a registered House and `new_owner` resolves
    /// to a different normalized House slot (aliases of the same house do not).
    /// Unregistered old owners or empty / unknown new names yield false (no event).
    pub(crate) fn known_owner_differs(&self, id: u32, new_owner: &str) -> bool {
        let new = new_owner.trim();
        if new.is_empty() || is_none(new) {
            return false;
        }
        let Some(&old_slot) = self.owner_by_unit.get(&id) else {
            return false;
        };
        let Some(&new_slot) = self.house_pop_index.get(&normalize(new)) else {
            return false;
        };
        old_slot != new_slot
    }

    /// Refresh per-house living counts and player credits before `advance`.
    ///
    /// Unregistered side-0 units default to `Basic.Player`. Other sides are
    /// ignored unless `register_owner` named their House — never guessed.
    pub fn observe_population(&mut self, units: &[Unit], credits: u32) {
        self.observe_population_iter(units.iter(), credits, |_| None);
    }

    pub(crate) fn observe_population_iter<'a, 'b>(
        &mut self,
        units: impl Iterator<Item = &'a Unit>,
        credits: u32,
        resolve: impl Fn(u32) -> Option<&'b str>,
    ) {
        self.player_credits = credits;
        self.houses.begin_census();
        if let Some(book) = self.scripted.rallies.as_mut() {
            book.begin(self.house_pops.len());
        }
        for pop in &mut self.house_pops {
            pop.has_units = false;
            pop.has_buildings = false;
        }
        for unit in units {
            if unit.hp <= 0 {
                continue;
            }
            if unit.kind != rera21_sim::battle::KIND_INFANTRY {
                self.houses.note_ore_candidate(unit.id, || resolve(unit.id));
            }
            let idx = if let Some(&idx) = self.owner_by_unit.get(&unit.id) {
                idx
            } else if unit.side == SIDE_PLAYER {
                let Some(idx) = self.basic_player_idx else {
                    continue;
                };
                self.owner_by_unit.insert(unit.id, idx);
                idx
            } else {
                continue;
            };
            let Some(pop) = self.house_pops.get_mut(idx) else {
                continue;
            };
            if unit.kind == KIND_BASE {
                self.houses.note_building(idx, unit.id);
                if let Some(book) = self.scripted.rallies.as_mut() {
                    book.building(idx, unit.id);
                }
                if !pop.has_buildings {
                    pop.has_buildings = self.losses.counts_building(resolve(unit.id));
                }
            } else if !pop.has_units {
                pop.has_units = self.losses.counts_unit(resolve(unit.id));
            }
        }
    }

    /// Refresh global tech-type live counts before `advance` (including tick 0).
    ///
    /// `live` is the sequence of `unit_meta.type_id.as_deref()` for every living
    /// unit that has a type id — no unit/type clones. Only types named by
    /// events 60 / 61 are tallied. Types missing from `rules` stay unknown and
    /// never satisfy those conditions.
    pub fn observe_types<'a>(
        &mut self,
        rules: Option<&crate::rules::Rules>,
        live: impl Iterator<Item = &'a str>,
    ) {
        for obs in self.tech_types.values_mut() {
            obs.count = 0;
            obs.known = false;
        }
        if let Some(rules) = rules {
            for (name, obs) in &mut self.tech_types {
                obs.known = rules.get(name).is_some();
            }
        }
        if self.tech_types.is_empty() {
            return;
        }
        for tid in live {
            self.note_type(tid);
        }
    }

    fn note_type(&mut self, tid: &str) {
        let key;
        let tid = if tid.as_bytes().iter().any(u8::is_ascii_lowercase) {
            key = normalize(tid);
            &key
        } else {
            tid.trim()
        };
        if let Some(obs) = self.tech_types.get_mut(tid) {
            obs.count = obs.count.saturating_add(1);
        }
    }

    /// Take and clear scripted sight effects queued by `advance` / force chains.
    pub fn drain_sight(&mut self) -> Vec<SightEffect> {
        std::mem::take(&mut self.sight)
    }

    /// Campaign outcome / timer / recent CSF text keys for the match boundary.
    pub fn status(&self) -> MissionStatus {
        let tick = self.last_tick.unwrap_or(0);
        MissionStatus {
            winner: self.ending.map(Ending::winner),
            timer_seconds: self
                .countdown
                .since
                .map(|_| self.countdown.remaining(tick) / TICKS_PER_SECOND),
            timer_label: self.timer_label.clone(),
            texts: self.texts.clone(),
            revision: self.text_revision,
            draw_revision: self.draw_revision,
            cues: self.cues.clone(),
            input_locked: self.input_locked(),
            chrono_white: self.chrono_white_at(tick),
            radar_offline: self.radar_offline_at(tick),
        }
    }

    /// The declared result. Play goes on until [`Ending::due`].
    pub(crate) fn ending(&self) -> Option<Ending> {
        self.ending
    }

    /// Global variables set so far, one bit each, for the next mission.
    pub(crate) fn globals(&self) -> u64 {
        self.globals
            .iter()
            .filter(|&(&id, &set)| set && id < GLOBAL_VARIABLES)
            .fold(0, |bits, (&id, _)| bits | 1 << id)
    }

    /// Install the variables the previous mission of the campaign left set.
    pub(crate) fn carry_globals(&mut self, bits: u64) {
        self.globals.extend(
            (0..GLOBAL_VARIABLES)
                .filter(|id| bits >> id & 1 != 0)
                .map(|id| (id, true)),
        );
    }

    /// Whether campaign actions have locked player battle input.
    ///
    /// Manual lock (46/47) and chrono screen (127) stack independently: unlocking
    /// with 47 does not clear an active chrono lock, and chrono expiry does not
    /// clear a manual lock.
    pub(crate) fn input_locked(&self) -> bool {
        self.input_locked
            || self
                .last_tick
                .is_some_and(|tick| self.chrono_locks_at(tick))
    }

    pub fn advance(&mut self, tick: u32) -> Vec<Arrival> {
        // A standalone mission has no battle stream. It uses the seeded script
        // source for its ordered draws; the live host uses the scenario stream.
        self.advance_with(
            tick,
            &mut (),
            |_, mission, _| {
                mission
                    .delays
                    .roll(&mut mission.triggers, |n| mission.scripted.draw(n));
            },
            |_, _| {},
        )
    }

    /// The live host commits actions in their authored order. A later trigger
    /// must see only successful changes, including those in forced chains.
    pub(crate) fn advance_with<C>(
        &mut self,
        tick: u32,
        host: &mut C,
        mut commit: impl FnMut(&mut C, &mut Self, &mut Vec<Arrival>),
        deliver: impl FnOnce(&mut C, &mut Self),
    ) -> Vec<Arrival> {
        if self.last_tick.is_some_and(|last| tick < last) {
            return Vec::new();
        }
        // Tactical composition precedes trigger execution. Multiple passes
        // within one step must share the same view, even without a renderer.
        let first_visit = self.last_tick != Some(tick);
        if first_visit {
            self.draw_revision = self.text_revision;
        }
        self.last_tick = Some(tick);
        self.expire_timed_effects(tick);
        let apply = &mut |m: &mut Self, a: &mut Vec<Arrival>| commit(host, m, a);

        // EnterObject-only triggers fire immediately after observe (capture path:
        // Enter → actions → OwnerChanged) before the ordinary candidate walk.
        if !self.effects.is_empty() || self.delays.needs_draw() {
            apply(self, &mut Vec::new());
        }
        let mut arrivals = self.deliver_immediate_entries(tick, apply);

        // Object pulses have no shared clock cursor.
        for slot in 0..self.run_order.len() {
            let idx = self.run_order[slot];
            if self.triggers[idx].phase == TriggerPhase::Direct {
                self.try_trigger(idx, tick, &mut arrivals, apply);
            }
        }
        self.poll_tag_clock(tick, &mut arrivals, apply);
        // Factory exits run after map-clock actions. A delivery on a house
        // visit is already part of that visit's production history.
        if first_visit {
            deliver(host, self);
        }
        let apply = &mut |m: &mut Self, a: &mut Vec<Arrival>| commit(host, m, a);
        self.poll_houses(tick, &mut arrivals, apply);
        // House and object state observe reinforcements, transfers and losses
        // committed by the clock actions in this step.
        for slot in 0..self.run_order.len() {
            let idx = self.run_order[slot];
            if self.triggers[idx].phase == TriggerPhase::ObservedState {
                self.try_trigger(idx, tick, &mut arrivals, apply);
            }
        }

        // Every trigger has had its look at the expired countdown.
        if self.countdown.expired(tick) {
            self.countdown.stop(tick);
        }
        self.world.clear();
        self.clear_condition_pulses();
        arrivals
    }

    fn try_trigger(
        &mut self,
        idx: usize,
        tick: u32,
        arrivals: &mut Vec<Arrival>,
        apply: &mut impl FnMut(&mut Self, &mut Vec<Arrival>),
    ) {
        // OnceAll consumes only after every condition is satisfied.
        if self.conditions_met(idx, tick) && self.world.consume(idx, &self.triggers[idx].events) {
            self.fire_trigger(idx, tick, arrivals, apply);
        }
    }

    fn poll_tag_clock(
        &mut self,
        tick: u32,
        arrivals: &mut Vec<Arrival>,
        apply: &mut impl FnMut(&mut Self, &mut Vec<Arrival>),
    ) {
        // The cursor advances over live slots. Retiring a tag shifts the next
        // one into the slot just visited. Compact in one pass without removing
        // from the middle of the vector or touching the trigger-family index.
        self.grid.reading_clock = true;
        let mut cursor = 0;
        let mut kept = 0;
        let mut read = 0;
        while read < self.world.live_tags.len() {
            let tail = self.world.live_tags[read];
            read += 1;
            if self.world.retired(tail) {
                continue;
            }
            let mut listener = Some(tail);
            let mut active = false;
            while let Some(idx) = listener {
                listener = self.world.bind(idx).and_then(|b| b.next);
                if !self.triggers[idx].destroyed {
                    active = true;
                    if kept == cursor
                        && matches!(
                            self.triggers[idx].phase,
                            TriggerPhase::TagClock | TriggerPhase::TagAndHouse
                        )
                    {
                        self.try_trigger(idx, tick, arrivals, apply);
                    }
                }
            }
            if !active {
                continue;
            }
            if kept == cursor {
                cursor += 1;
            }
            if !self.world.retired(tail) {
                self.world.live_tags[kept] = tail;
                kept += 1;
            }
        }
        self.world.live_tags.truncate(kept);
        self.grid.reading_clock = false;
    }

    fn poll_houses(
        &mut self,
        tick: u32,
        arrivals: &mut Vec<Arrival>,
        apply: &mut impl FnMut(&mut Self, &mut Vec<Arrival>),
    ) {
        // House updates poll factory deliveries and power and deliver
        // event 8, in reverse registration order.
        // They use the same execution latch as clock and object notifications.
        const HOUSE_EVENT_PERIOD: u32 = 8;
        if tick.is_multiple_of(HOUSE_EVENT_PERIOD) {
            for pos in (0..self.world.live_tags.len()).rev() {
                let mut listener = Some(self.world.live_tags[pos]);
                while let Some(idx) = listener {
                    listener = self.world.bind(idx).and_then(|b| b.next);
                    if matches!(
                        self.triggers[idx].phase,
                        TriggerPhase::TagAndHouse | TriggerPhase::HouseState
                    ) {
                        self.try_trigger(idx, tick, arrivals, apply);
                    }
                }
            }
        }
    }

    fn fire_trigger(
        &mut self,
        idx: usize,
        tick: u32,
        arrivals: &mut Vec<Arrival>,
        apply: &mut impl FnMut(&mut Self, &mut Vec<Arrival>),
    ) {
        if idx >= self.triggers.len() {
            return;
        }
        {
            let t = &self.triggers[idx];
            if t.finished
                || t.disabled
                || t.destroyed
                || (t.difficulty_bits & self.difficulty_mask) == 0
                || t.already_delivered(tick, self.grid.reading_clock)
            {
                return;
            }
        }

        self.triggers[idx].execution_count = self.triggers[idx].execution_count.saturating_add(1);
        self.triggers[idx].last_executed_tick = Some(tick);
        self.triggers[idx].delivery = Delivery::Running;
        // Attached-trigger chains may inherit the parent's tag repeat mode.
        let repeat = self.world.repeat(idx).unwrap_or(self.triggers[idx].repeat);
        if repeat == RepeatMode::Repeat {
            self.restart_timer(idx, tick);
            if self.delays.needs_draw() {
                apply(self, arrivals);
            }
        }
        self.world.running = Some(idx);
        self.run_trigger_actions(idx, tick, arrivals, apply);
        self.world.running = None;
        if repeat != RepeatMode::Repeat {
            self.triggers[idx].finished = true;
            self.world.finish_tag(idx, tick);
        } else if self.grid.reading_clock
            && self.triggers[idx].phase == TriggerPhase::TagAndHouse
            && self.triggers[idx]
                .events
                .iter()
                .all(|event| matches!(event.kind, 8 | 30 | 58))
        {
            // A repeat listener may qualify again when the house publishes
            // power. Recheck its conditions and enabled state at that visit.
            self.triggers[idx].delivery = Delivery::AwaitingHouse;
        }
    }

    /// Execute nested force actions depth first. A listener already on the
    /// call stack cannot be forced recursively. Independent repeat deliveries
    /// can visit it again after it returns.
    fn run_trigger_actions(
        &mut self,
        root: usize,
        tick: u32,
        arrivals: &mut Vec<Arrival>,
        apply: &mut impl FnMut(&mut Self, &mut Vec<Arrival>),
    ) {
        let mut parents = Vec::new();
        let mut idx = root;
        let mut actions = mem::take(&mut self.triggers[idx].actions);
        let mut next = 0;
        let mut family = 0..0;
        loop {
            // Force skips conditions only. Like enable and disable, it
            // addresses the live instances of the named trigger. The tag
            // delivering this event remains the caller for loss notifications.
            if let Some(position) = family.next() {
                let child = self.run_order[position];
                if !self.difficulty_allows(child) || self.world.tag_expired(child, tick) {
                    continue;
                }
                let t = &mut self.triggers[child];
                if t.disabled
                    || t.destroyed
                    || t.finished
                    || t.delivery == Delivery::Running
                    || (t.last_executed_tick == Some(tick)
                        && self.world.repeat(child).unwrap_or(t.repeat) != RepeatMode::Repeat)
                {
                    continue;
                }
                t.delivery = Delivery::Running;
                t.last_executed_tick = Some(tick);
                t.execution_count = t.execution_count.saturating_add(1);
                parents.push((idx, actions, next, family));
                idx = child;
                actions = mem::take(&mut t.actions);
                next = 0;
                family = 0..0;
                continue;
            }
            let Some(action) = actions.get(next) else {
                self.triggers[idx].actions = actions;
                self.triggers[idx].delivery = Delivery::Complete;
                let Some(parent) = parents.pop() else {
                    break;
                };
                (idx, actions, next, family) = parent;
                continue;
            };
            next += 1;
            if action.kind != 22 {
                self.run_action(idx, action, tick, arrivals);
                if !self.effects.is_empty() || !arrivals.is_empty() || self.delays.needs_draw() {
                    apply(self, arrivals);
                }
                continue;
            }
            if let Some(child) = self.find_trigger(&action.params[1]) {
                family = self.trigger_family(child);
            }
        }
    }

    fn waypoint_xy_from_action_param(&self, raw: &str) -> Option<(i32, i32)> {
        let wp = parse_waypoint_number(raw).or_else(|| parse_alpha_waypoint(raw))?;
        self.waypoints.get(&wp).copied()
    }

    fn find_trigger(&self, raw: &str) -> Option<usize> {
        let id = raw.trim();
        if id.is_empty() || is_none(id) {
            return None;
        }
        self.by_id.get(&normalize(id)).copied()
    }

    /// Permanent destroy (DestroyTrigger / DestroyTag). Keeps index order.
    fn destroy_trigger_permanent(&mut self, idx: usize) {
        if idx >= self.triggers.len() {
            return;
        }
        let t = &mut self.triggers[idx];
        t.finished = true;
        t.disabled = true;
        t.destroyed = true;
    }

    fn reinforce(
        &mut self,
        team_raw: &str,
        action_wp: Option<u32>,
        chrono: bool,
        arrivals: &mut Vec<Arrival>,
    ) -> bool {
        let team_id = team_raw.trim();
        if team_id.is_empty() || is_none(team_id) {
            return false;
        }
        let Some(team) = self.teams.get(&normalize(team_id)) else {
            return false;
        };
        let tf_key = normalize(&team.task_force);
        let by_air = team.drop_pod && !chrono;
        let fallback = (!team.use_transport_origin && !by_air)
            .then_some(team.transport_waypoint)
            .flatten();
        let Some(wp) = action_wp.or(team.waypoint).or(fallback) else {
            return false;
        };
        let Some(&(x, y)) = self.waypoints.get(&wp) else {
            return false;
        };
        let owner = team.house.clone();
        let side = self.side_of(&owner);
        if by_air {
            let Some(entries) = self.task_forces.get(&tf_key) else {
                return false;
            };
            let Some(arrival) = self.air_insertion(team_id, team, entries, (x, y), side) else {
                return false;
            };
            arrivals.push(arrival);
            return true;
        }
        // Validate without cloning the TaskForce; re-borrow after `scripted.start_arrival`.
        match self.task_forces.get(&tf_key) {
            Some(entries) if !entries.is_empty() => {}
            _ => return false,
        }
        // One Team reinforce (all TaskForce lines) shares a single script instance.
        // Full=yes reinforcement groups preload cargo before the first script step.
        let group = self.scripted.start_arrival(team_id, side);
        let Some(entries) = self.task_forces.get(&tf_key) else {
            return false;
        };
        let heading = if chrono {
            0
        } else {
            self.house_pop_index
                .get(&normalize(&owner))
                .and_then(|&i| self.house_pops.get(i))
                .map_or(0, |house| house.edge.heading())
        };
        let before = arrivals.len();
        for entry in entries {
            if entry.count == 0 {
                continue;
            }
            arrivals.push(Arrival {
                type_id: entry.type_id.clone(),
                owner: owner.clone(),
                side,
                x,
                y,
                count: entry.count,
                heading,
                at_waypoint: action_wp.is_some(),
                ground_team_lines: 0,
                group,
                veteran_percent: team.veteran_percent,
                airlift: None,
            });
        }
        let lines = arrivals.len() - before;
        if !chrono && lines != 0 {
            arrivals[before].ground_team_lines = lines;
        }
        lines != 0
    }

    fn expire_timed_effects(&mut self, tick: u32) {
        if self.chrono_screen.is_some() && !self.chrono_locks_at(tick) {
            self.chrono_screen = None;
        }
        if self.radar_offline_until.is_some_and(|until| tick >= until) {
            self.radar_offline_until = None;
        }
    }

    fn chrono_locks_at(&self, tick: u32) -> bool {
        let Some((start, d)) = self.chrono_screen else {
            return false;
        };
        let age = u64::from(tick.saturating_sub(start));
        let total = u64::from(d).saturating_mul(2).saturating_add(45);
        age < total
    }

    fn chrono_white_at(&self, tick: u32) -> u8 {
        let Some((start, d)) = self.chrono_screen else {
            return 0;
        };
        if d == 0 {
            return 0;
        }
        let age = u64::from(tick.saturating_sub(start));
        let d64 = u64::from(d);
        let total = d64.saturating_mul(2).saturating_add(45);
        if age >= total {
            return 0;
        }
        if age < d64 {
            // Fade in over the first `d` ticks: 0 → approaching 255.
            ((age * 255) / d64) as u8
        } else if age < d64 + 45 {
            255
        } else {
            // Fade out over the last `d` ticks.
            let step = total - age;
            ((step * 255) / d64).min(255) as u8
        }
    }

    /// Host-local chrono screen phase `(start_tick, age, duration)` at `tick`.
    ///
    /// Active only for action 127 with `duration > 0` and
    /// `0 <= age < 2 * duration + 45` (wide-int upper bound). Age is
    /// `tick.saturating_sub(start)`. Does not mutate status, timers, or locks.
    pub(crate) fn chrono_screen_phase(&self, tick: u32) -> Option<(u32, u32, u32)> {
        let (start, d) = self.chrono_screen?;
        if d == 0 {
            return None;
        }
        let age = tick.saturating_sub(start);
        let total = u64::from(d).saturating_mul(2).saturating_add(45);
        if u64::from(age) >= total {
            return None;
        }
        Some((start, age, d))
    }

    fn radar_offline_at(&self, tick: u32) -> bool {
        self.radar_offline_until.is_some_and(|until| tick < until)
    }

    fn side_of(&self, owner: &str) -> u8 {
        let key = normalize(owner);
        if self.player_keys.contains(&key) {
            0
        } else if self.ally_keys.contains(&key) {
            2
        } else {
            1
        }
    }

    /// Declare the result and take the controls away. A loss replaces an earlier
    /// win while play lingers. Nothing replaces a loss.
    fn declare(&mut self, won: bool, tick: u32, lingers: bool) {
        if self.ending.is_some_and(|old| won || !old.won) {
            return;
        }
        self.ending = Some(Ending {
            won,
            at: tick,
            lingers,
        });
        self.input_locked = true;
    }

    fn apply_scenario_end(&mut self, declare_win_for_named: bool, house_id: i64, tick: u32) {
        let player_won = match self.named_side_includes_player(house_id) {
            Some(on_named) => {
                if declare_win_for_named {
                    on_named
                } else {
                    !on_named
                }
            }
            // No resolvable house (and not -1): keep the authored win/lose polarity.
            None => declare_win_for_named,
        };
        self.declare(player_won, tick, true);
    }

    /// `Some(true)` when the named house is the local player's own. An ally's
    /// victory is not the player's.
    /// `None` when the house id cannot be resolved (caller keeps raw polarity).
    fn named_side_includes_player(&self, house_id: i64) -> Option<bool> {
        if self.player_keys.is_empty() {
            return None;
        }
        if house_id == -1 {
            return Some(true);
        }
        let key = self.house_by_id.get(&house_id)?;
        Some(self.player_keys.contains(key))
    }

    /// All cues emitted since the previous presentation share a single batch.
    pub(crate) fn acknowledge_cues(&mut self, through: u32) {
        let count = self.cues.partition_point(|cue| cue.seq <= through);
        self.cues.drain(..count);
    }

    fn push_text(&mut self, raw: &str) {
        let key = raw.trim();
        if key.is_empty() || is_none(key) {
            return;
        }
        self.texts.push(key.to_string());
        while self.texts.len() > MAX_STATUS_TEXTS {
            self.texts.remove(0);
        }
        self.text_revision = self.text_revision.saturating_add(1);
    }

    fn push_cue(
        &mut self,
        tick: u32,
        kind: u32,
        value: String,
        x: Option<i32>,
        y: Option<i32>,
        duration: Option<u32>,
    ) {
        self.cue_seq = self.cue_seq.saturating_add(1);
        self.cues.push(MissionCue {
            seq: self.cue_seq,
            tick,
            kind,
            value,
            x,
            y,
            camera_offset: (0, 0),
            duration,
        });
    }

    /// Bind pending 104 / 131 flashes to living units after same-tick arrivals.
    ///
    /// `units` yields `(id, kind, typeId)`; action 131 only binds `kind == 2`
    /// registered to the trigger house.
    pub(crate) fn bind_flashes<'a>(
        &mut self,
        tick: u32,
        units: impl Iterator<Item = (u32, u8, &'a str)>,
    ) {
        let scripted = &self.scripted;
        let owners = &self.owner_by_unit;
        let units = units.map(|(id, kind, type_id)| (id, kind, type_id, owners.get(&id).copied()));
        self.flashes
            .bind(tick, units, |team_id| scripted.members_for_flash(team_id));
    }

    /// Exclusive flash end tick for `id`, or 0 when unbound / expired by caller.
    pub(crate) fn flash_until(&self, id: u32) -> u32 {
        self.flashes.flash_until(id)
    }
}

struct HouseMeta {
    aliases: Vec<String>,
    allies: Vec<String>,
    player_control: bool,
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

fn read_house(index: &SectionIndex<'_>, name: &str) -> HouseMeta {
    let mut aliases = vec![normalize(name)];
    let mut allies = Vec::new();
    let mut player_control = false;
    if let Some(entries) = index.get(name) {
        player_control = entry(entries, "PlayerControl").is_some_and(parse_bool_flag);
        if let Some(country) = entry(entries, "Country") {
            let country = country.trim();
            if !country.is_empty() && !is_none(country) {
                aliases.push(normalize(country));
            }
        }
        if let Some(parent) = entry(entries, "ParentCountry") {
            let parent = parent.trim();
            if !parent.is_empty() && !is_none(parent) {
                aliases.push(normalize(parent));
            }
        }
        if let Some(raw) = entry(entries, "Allies") {
            for part in raw.split(',') {
                let part = part.trim();
                if part.is_empty() || is_none(part) {
                    continue;
                }
                allies.push(normalize(part));
            }
        }
    }
    HouseMeta {
        aliases,
        allies,
        player_control,
    }
}

#[derive(Clone, Copy)]
enum PopCheck {
    Units,
    Buildings,
    All,
}

fn ensure_house_pop_slot(
    index: &mut HashMap<String, usize>,
    pops: &mut Vec<HousePop>,
    name: &str,
) -> usize {
    let key = normalize(name);
    if let Some(&idx) = index.get(&key) {
        return idx;
    }
    let idx = pops.len();
    pops.push(HousePop::default());
    index.insert(key, idx);
    idx
}

/// Map CountryType / Houses numeric ids to normalized house keys for ScenarioEnd.
///
/// Explicit `[Houses]` ids always win over colliding `[Countries]` slots — a custom
/// Countries.0 must not steal Houses.0 (player) for LoserIs / DestroyedAll.
fn build_house_id_index(
    index: &SectionIndex<'_>,
    house_meta: &HashMap<String, HouseMeta>,
) -> HashMap<i64, String> {
    let mut out = HashMap::new();
    let mut country_id_by_name: HashMap<String, i64> = HashMap::new();
    if let Some(list) = index.get("Countries") {
        for (slot, (k, name)) in list.iter().enumerate() {
            let name = name.trim();
            if name.is_empty() || is_none(name) {
                continue;
            }
            let id = parse_i64(k).unwrap_or(slot as i64);
            country_id_by_name.insert(normalize(name), id);
        }
    }
    // CountryType fallbacks first; walk [Houses] in authored order (not HashMap).
    if let Some(list) = index.get("Houses") {
        for (_, name) in list {
            let name = name.trim();
            if name.is_empty() || is_none(name) {
                continue;
            }
            let key = normalize(name);
            if let Some(meta) = house_meta.get(&key) {
                for alias in &meta.aliases {
                    if let Some(&cid) = country_id_by_name.get(alias) {
                        out.entry(cid).or_insert_with(|| key.clone());
                    }
                }
            }
        }
    } else {
        // Named house sections without a [Houses] list: stable BTree key order via caller.
        let mut keys: Vec<&String> = house_meta.keys().collect();
        keys.sort();
        for key in keys {
            if let Some(meta) = house_meta.get(key) {
                for alias in &meta.aliases {
                    if let Some(&cid) = country_id_by_name.get(alias) {
                        out.entry(cid).or_insert_with(|| key.clone());
                    }
                }
            }
        }
    }
    // [Houses] explicit ids overwrite any CountryType collision.
    if let Some(list) = index.get("Houses") {
        for (slot, (k, name)) in list.iter().enumerate() {
            let name = name.trim();
            if name.is_empty() || is_none(name) {
                continue;
            }
            let key = normalize(name);
            let id = parse_i64(k).unwrap_or(slot as i64);
            out.insert(id, key);
        }
    }
    out
}

fn parse_timer_seconds(raw: &str) -> i64 {
    parse_i64(raw)
        .unwrap_or(0)
        .clamp(-i64::from(u32::MAX), i64::from(u32::MAX))
}

fn read_task_force(index: &SectionIndex<'_>, id: &str) -> Option<Vec<TaskEntry>> {
    let entries = index.get(id)?;
    let mut out = Vec::new();
    for slot in 0..6 {
        let Some(raw) = entry(entries, &slot.to_string()) else {
            continue;
        };
        let mut parts = raw.splitn(2, ',');
        let count = parse_i64(parts.next().unwrap_or("")).unwrap_or(0);
        let type_id = parts.next().unwrap_or("").trim();
        if count <= 0 || type_id.is_empty() || is_none(type_id) {
            continue;
        }
        let count = count.min(u16::MAX as i64) as u16;
        out.push(TaskEntry {
            count,
            type_id: type_id.to_string(),
        });
    }
    Some(out)
}

fn read_team(index: &SectionIndex<'_>, id: &str) -> Option<TeamDef> {
    let entries = index.get(id)?;
    let house = entry(entries, "House")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_none(s))
        .unwrap_or("")
        .to_string();
    let task_force = entry(entries, "TaskForce")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_none(s))?
        .to_string();
    let waypoint = entry(entries, "Waypoint").and_then(parse_alpha_waypoint);
    let transport_waypoint = entry(entries, "TransportWaypoint").and_then(parse_alpha_waypoint);
    Some(TeamDef {
        house,
        task_force,
        waypoint,
        transport_waypoint,
        drop_pod: entry(entries, "Droppod").is_some_and(parse_bool_flag),
        use_transport_origin: entry(entries, "UseTransportOrigin").is_some_and(parse_bool_flag),
        veteran_percent: match entry(entries, "VeteranLevel").and_then(parse_i64) {
            Some(0) => Some(-25),
            Some(2) => Some(100),
            Some(3) => Some(200),
            _ => None,
        },
        generation: 0,
    })
}

fn read_tags(index: &SectionIndex<'_>) -> HashMap<String, RepeatMode> {
    let mut out = HashMap::new();
    let Some(entries) = index.get("Tags") else {
        return out;
    };
    for (_id, value) in entries {
        let fields: Vec<&str> = value.split(',').map(str::trim).collect();
        // REPEAT,NAME,TRIGGER_ID — keyed by trigger id (third field).
        if fields.len() < 3 {
            continue;
        }
        let trigger_id = fields[2];
        if trigger_id.is_empty() || is_none(trigger_id) {
            continue;
        }
        let repeat = match fields[0] {
            "1" => RepeatMode::OnceAll,
            "2" => RepeatMode::Repeat,
            _ => RepeatMode::OnceAny,
        };
        out.insert(normalize(trigger_id), repeat);
    }
    out
}

fn read_events(index: &SectionIndex<'_>) -> HashMap<String, Vec<TriggerEvent>> {
    let mut out = HashMap::new();
    let Some(entries) = index.get("Events") else {
        return out;
    };
    for (id, value) in entries {
        let Some(parsed) = parse_events(value) else {
            continue;
        };
        out.insert(normalize(id), parsed);
    }
    out
}

fn read_actions(index: &SectionIndex<'_>) -> HashMap<String, Vec<TriggerAction>> {
    let mut out = HashMap::new();
    let Some(entries) = index.get("Actions") else {
        return out;
    };
    for (id, value) in entries {
        let Some(parsed) = parse_actions(value) else {
            continue;
        };
        out.insert(normalize(id), parsed);
    }
    out
}

fn parse_events(value: &str) -> Option<Vec<TriggerEvent>> {
    let tokens: Vec<&str> = value.split(',').map(str::trim).collect();
    if tokens.is_empty() {
        return None;
    }
    let count = usize::try_from(parse_i64(tokens[0])?).ok()?;
    if count == 0 {
        return Some(Vec::new());
    }
    // Variable-length: type, paramKind, then 1 param (or 2 when paramKind == 2).
    // Lower-bound tokens before allocating; each event needs at least 3 fields.
    let rest_len = tokens.len().saturating_sub(1);
    if rest_len < count.saturating_mul(3) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut i = 1usize;
    for _ in 0..count {
        if i + 1 >= tokens.len() {
            return None;
        }
        let kind = parse_i64(tokens[i])?.max(0) as u32;
        let param_kind = parse_i64(tokens[i + 1]).unwrap_or(0);
        i += 2;
        let n_params: usize = if param_kind == 2 { 2 } else { 1 };
        if i + n_params > tokens.len() {
            return None;
        }
        // Elapsed conditions read the first data param (not paramKind).
        let param = parse_i64(tokens[i]).unwrap_or(0);
        let type_name = if n_params == 2 {
            let raw = tokens[i + 1].trim();
            if raw.is_empty() || is_none(raw) {
                None
            } else {
                Some(raw.to_string())
            }
        } else {
            None
        };
        i += n_params;
        out.push(TriggerEvent {
            kind,
            param,
            type_name,
        });
    }
    Some(out)
}

fn parse_actions(value: &str) -> Option<Vec<TriggerAction>> {
    let tokens: Vec<&str> = value.split(',').map(str::trim).collect();
    if tokens.is_empty() {
        return None;
    }
    let count = usize::try_from(parse_i64(tokens[0])?).ok()?;
    if count == 0 {
        return Some(Vec::new());
    }
    // Each action: type + 7 parameters.
    let stride = 8;
    let rest = &tokens[1..];
    if rest.len() < count.saturating_mul(stride) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * stride;
        let kind = parse_i64(rest[base])?.max(0) as u32;
        let mut params = std::array::from_fn(|_| String::new());
        for (p, slot) in params.iter_mut().enumerate() {
            *slot = rest[base + 1 + p].to_string();
        }
        out.push(TriggerAction { kind, params });
    }
    Some(out)
}

fn waypoint_cells(entries: Option<&[(String, String)]>) -> HashMap<u32, (i32, i32)> {
    let mut cells = HashMap::new();
    for (k, v) in entries.unwrap_or_default() {
        let (Ok(number), Ok(cell)) = (k.trim().parse::<u32>(), v.trim().parse::<i32>()) else {
            continue;
        };
        if (0..i32::MAX).contains(&cell) {
            cells.insert(number, (cell % 1000, cell / 1000));
        }
    }
    cells
}

fn parse_alpha_waypoint(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if s.is_empty() || is_none(s) {
        return None;
    }
    if let Ok(n) = s.parse::<u32>() {
        return Some(n);
    }
    let upper = s.to_ascii_uppercase();
    if upper.is_empty() || !upper.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut n: u32 = 0;
    for c in upper.chars() {
        let digit = (c as u32) - ('A' as u32) + 1;
        n = n.saturating_mul(26).saturating_add(digit);
    }
    Some(n.saturating_sub(1))
}

/// Positive tick count for chrono / radar durations; reject zero, negative, non-numeric.
fn parse_positive_ticks(raw: &str) -> Option<u32> {
    let n = parse_i64(raw)?;
    if n <= 0 {
        return None;
    }
    u32::try_from(n).ok()
}

fn is_u8_zero(v: &u8) -> bool {
    *v == 0
}

fn parse_waypoint_number(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if s.is_empty() || is_none(s) {
        return None;
    }
    parse_i64(s).and_then(|n| u32::try_from(n).ok())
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
    s.eq_ignore_ascii_case("none") || s.eq_ignore_ascii_case("<none>")
}

/// Enable (or insert ledger-only) base plan when ProductionBegins latches a house.
/// Player side stays disabled for rebuild; credits ledger is still present for obs.
fn enable_plan_for_production(
    plans: &mut Vec<BasePlan>,
    house: &str,
    house_pop_index: &HashMap<String, usize>,
    player_keys: &HashSet<String>,
    ally_keys: &HashSet<String>,
) {
    let key = normalize(house);
    if key.is_empty() || is_none(house) {
        return;
    }
    let side = if player_keys.contains(&key) {
        0
    } else if ally_keys.contains(&key) {
        2
    } else {
        1
    };
    if let Some(plan) = plans.iter_mut().find(|p| p.owner == key) {
        if side != 0 {
            plan.request_start(side);
        }
        return;
    }
    // Late latch for a house absent from map plans (still needs a recruit ledger).
    if !house_pop_index.contains_key(&key) && side == 0 {
        return;
    }
    plans.push(BasePlan {
        owner: key,
        side,
        iq: 0,
        enabled: side != 0,
        start_requested: false,
        nodes: Vec::new(),
        job: None,
        retry: 0,
        credits: 0,
    });
}

fn parse_bool_flag(s: &str) -> bool {
    crate::rules::ini_flag(s).unwrap_or(false)
}

/// Map campaign difficulty string to a single `DIFF_*` bit. Unknown → normal.
fn parse_difficulty_mask(raw: &str) -> u8 {
    match raw.trim() {
        "easy" => DIFF_EASY,
        "hard" => DIFF_HARD,
        _ => DIFF_NORMAL,
    }
}

fn parse_i64(s: &str) -> Option<i64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i64>().ok()
}

/// Action P2 variable index: reject non-numeric and negative values (do not write).
fn parse_variable_index(raw: &str) -> Option<u32> {
    let n = parse_i64(raw)?;
    u32::try_from(n).ok()
}

/// Preserve the full identifier for lookup.
fn sanitize_cue_value(raw: &str) -> Option<String> {
    let t = raw.trim();
    (!t.is_empty() && !is_none(t)).then(|| t.to_string())
}

#[cfg(test)]
mod tests;
